//! A file's history across renames, against throwaway repositories with `git log --follow` as the
//! oracle.

#![expect(
    clippy::expect_used,
    reason = "helpers outside #[test] functions may panic too: that is a failed test"
)]

mod support;

use std::fs;
use std::path::Path;
use std::process::Command;

use support::isolate_git;

use canopy_core::{ChangeKind, DiffSource, MissingObjects, Repo, Whitespace};

#[expect(
    clippy::disallowed_methods,
    reason = "tests drive git directly to build and check repositories"
)]
fn git(dir: &Path, args: &[&str]) -> String {
    let out = Command::new("git")
        .current_dir(dir)
        .args(args)
        .env("GIT_AUTHOR_NAME", "Ada Lovelace")
        .env("GIT_AUTHOR_EMAIL", "ada@example.com")
        .env("GIT_COMMITTER_NAME", "Grace Hopper")
        .env("GIT_COMMITTER_EMAIL", "grace@example.com")
        .output()
        .expect("git runs");
    assert!(
        out.status.success(),
        "git {args:?}: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    String::from_utf8_lossy(&out.stdout).into_owned()
}

fn write(p: &Path, file: &str, text: &str) {
    let full = p.join(file);
    fs::create_dir_all(full.parent().expect("parent")).expect("dirs");
    fs::write(full, text).expect("write");
}

/// `a.txt` created, edited, renamed to `b.txt`, edited, moved to `docs/c d.txt` and edited; an
/// unrelated file changes in between.
fn renamed_twice(p: &Path) {
    git(p, &["init", "-q", "-b", "main"]);
    for (key, value) in [("commit.gpgsign", "false"), ("core.autocrlf", "false")] {
        git(p, &["config", key, value]);
    }
    let lines = |n: usize| {
        let rows: Vec<String> = (1..=n).map(|i| format!("line {i}")).collect();
        format!("{}\n", rows.join("\n"))
    };
    write(p, "a.txt", &lines(20));
    git(p, &["add", "."]);
    git(p, &["commit", "-q", "-m", "add a"]);
    write(p, "a.txt", &lines(21));
    git(p, &["commit", "-q", "-am", "edit a"]);
    git(p, &["mv", "a.txt", "b.txt"]);
    git(p, &["commit", "-q", "-m", "rename to b"]);
    write(p, "other.txt", "x\n");
    git(p, &["add", "."]);
    git(p, &["commit", "-q", "-m", "unrelated"]);
    write(p, "b.txt", &lines(22));
    git(p, &["commit", "-q", "-am", "edit b"]);
    fs::create_dir_all(p.join("docs")).expect("dir");
    git(p, &["mv", "b.txt", "docs/c d.txt"]);
    git(p, &["commit", "-q", "-m", "move to docs"]);
    write(p, "docs/c d.txt", &lines(23));
    git(p, &["commit", "-q", "-am", "edit c"]);
}

/// What `git log --follow` lists for `path`, newest first.
fn oracle(p: &Path, path: &str) -> Vec<String> {
    git(p, &["log", "--follow", "--format=%H", "--", path])
        .lines()
        .map(str::to_owned)
        .collect()
}

#[test]
fn history_follows_a_file_through_renames_like_git() {
    isolate_git!(history_follows_a_file_through_renames_like_git);
    let dir = tempfile::tempdir().expect("tmp");
    renamed_twice(dir.path());
    let repo = Repo::open(dir.path()).expect("repo");

    let history = repo
        .file_history(None, "docs/c d.txt", 100)
        .expect("history");
    let ids: Vec<String> = history.entries.iter().map(|e| e.oid.to_string()).collect();
    assert_eq!(ids, oracle(dir.path(), "docs/c d.txt"));
    assert_eq!(ids.len(), 6, "the unrelated commit is not in it: {ids:?}");
    assert!(!history.truncated);

    let rows: Vec<(&str, &str, Option<&str>, Option<ChangeKind>)> = history
        .entries
        .iter()
        .map(|e| {
            (
                e.summary.as_str(),
                e.path.as_str(),
                e.old_path.as_deref(),
                e.kind,
            )
        })
        .collect();
    assert_eq!(
        rows,
        [
            ("edit c", "docs/c d.txt", None, Some(ChangeKind::Modified)),
            (
                "move to docs",
                "docs/c d.txt",
                Some("b.txt"),
                Some(ChangeKind::Renamed)
            ),
            ("edit b", "b.txt", None, Some(ChangeKind::Modified)),
            (
                "rename to b",
                "b.txt",
                Some("a.txt"),
                Some(ChangeKind::Renamed)
            ),
            ("edit a", "a.txt", None, Some(ChangeKind::Modified)),
            ("add a", "a.txt", None, Some(ChangeKind::Added)),
        ]
    );
    assert!(history.entries.iter().all(|e| e.author == "Ada Lovelace"));
}

#[test]
fn a_historical_diff_opens_without_touching_the_working_tree() {
    isolate_git!(a_historical_diff_opens_without_touching_the_working_tree);
    let dir = tempfile::tempdir().expect("tmp");
    renamed_twice(dir.path());
    let repo = Repo::open(dir.path()).expect("repo");
    let history = repo
        .file_history(None, "docs/c d.txt", 100)
        .expect("history");
    let before = git(dir.path(), &["status", "--porcelain=v2", "--branch"]);

    let edit_b = &history.entries[2];
    let diff = repo
        .file_diff(
            &DiffSource::Commit(edit_b.oid),
            &edit_b.path,
            edit_b.old_path.as_deref(),
            3,
            Whitespace::Show,
            MissingObjects::Fail,
        )
        .expect("diff");
    let added: Vec<&str> = diff
        .hunks
        .iter()
        .flat_map(|h| &h.lines)
        .filter(|l| l.kind == canopy_core::LineKind::Added)
        .map(|l| l.text.trim_end())
        .collect();
    assert_eq!(added, ["line 22"]);
    assert_eq!(
        git(dir.path(), &["status", "--porcelain=v2", "--branch"]),
        before
    );
    assert!(dir.path().join("docs/c d.txt").is_file());
    assert!(!dir.path().join("b.txt").exists());
}

#[test]
fn a_limit_keeps_the_newest_commits_and_says_there_are_more() {
    isolate_git!(a_limit_keeps_the_newest_commits_and_says_there_are_more);
    let dir = tempfile::tempdir().expect("tmp");
    renamed_twice(dir.path());
    let repo = Repo::open(dir.path()).expect("repo");
    let all = repo
        .file_history(None, "docs/c d.txt", 100)
        .expect("history");

    let part = repo.file_history(None, "docs/c d.txt", 3).expect("history");
    assert_eq!(part.entries, all.entries[..3]);
    assert!(part.truncated);
    let exact = repo.file_history(None, "docs/c d.txt", 6).expect("history");
    assert!(!exact.truncated);
}

#[test]
fn a_path_is_literal_and_an_unknown_file_has_no_history() {
    isolate_git!(a_path_is_literal_and_an_unknown_file_has_no_history);
    let dir = tempfile::tempdir().expect("tmp");
    renamed_twice(dir.path());
    let repo = Repo::open(dir.path()).expect("repo");
    for path in ["docs/*", "missing.txt"] {
        let history = repo.file_history(None, path, 10).expect("history");
        assert!(history.entries.is_empty(), "{path}");
    }
}

#[test]
fn an_unborn_branch_reports_gits_message() {
    isolate_git!(an_unborn_branch_reports_gits_message);
    let dir = tempfile::tempdir().expect("tmp");
    git(dir.path(), &["init", "-q", "-b", "main"]);
    let repo = Repo::open(dir.path()).expect("repo");
    let error = repo
        .file_history(None, "a.txt", 10)
        .expect_err("no commits");
    assert!(error.to_string().contains("bad revision"), "{error}");
}

#[test]
fn history_can_start_at_an_older_commit_under_its_old_name() {
    isolate_git!(history_can_start_at_an_older_commit_under_its_old_name);
    let dir = tempfile::tempdir().expect("tmp");
    renamed_twice(dir.path());
    let repo = Repo::open(dir.path()).expect("repo");
    let all = repo
        .file_history(None, "docs/c d.txt", 100)
        .expect("history");
    // "edit b": the file was b.txt then, and is not at HEAD under that name.
    let edit_b = all.entries[2].oid;
    let from = repo
        .file_history(Some(edit_b), "b.txt", 100)
        .expect("history");
    assert_eq!(from.entries, all.entries[2..]);
}

/// Blobs a clone does not have (`git rev-list --missing=print` prefixes them with `?`).
fn missing_objects(p: &Path) -> usize {
    git(p, &["rev-list", "--objects", "--all", "--missing=print"])
        .lines()
        .filter(|l| l.starts_with('?'))
        .count()
}

/// A clone made with `filter`, without a checkout, of a source where `a.txt` was renamed to `b.txt`
/// and edited in one commit: finding the rename means reading both files.
fn partial_clone_of_a_rename(dir: &Path, filter: &str) -> std::path::PathBuf {
    let source = dir.join("source");
    fs::create_dir(&source).expect("dir");
    git(&source, &["init", "-q", "-b", "main"]);
    git(&source, &["config", "uploadpack.allowFilter", "true"]);
    let text = |n: usize| {
        let rows: Vec<String> = (1..=n).map(|i| format!("line {i}")).collect();
        format!("{}\n", rows.join("\n"))
    };
    write(&source, "a.txt", &text(30));
    git(&source, &["add", "."]);
    git(&source, &["commit", "-q", "-m", "add a"]);
    git(&source, &["mv", "a.txt", "b.txt"]);
    write(&source, "b.txt", &text(31));
    git(&source, &["commit", "-q", "-am", "rename and edit"]);
    write(&source, "b.txt", &text(32));
    git(&source, &["commit", "-q", "-am", "edit b"]);
    let url = format!("file://{}", source.display());
    let filter = format!("--filter={filter}");
    git(
        dir,
        &[
            "-c",
            "protocol.file.allow=always",
            "clone",
            "-q",
            &filter,
            "--no-checkout",
            &url,
            "clone",
        ],
    );
    dir.join("clone")
}

/// Without the old contents a blobless clone cannot tell a rename from an added file. It still
/// has every folder listing, so the history under the file's present name is complete.
#[test]
fn a_blobless_clone_lists_the_history_without_renames_and_downloads_nothing() {
    isolate_git!(a_blobless_clone_lists_the_history_without_renames_and_downloads_nothing);
    let dir = tempfile::tempdir().expect("tmp");
    let clone = partial_clone_of_a_rename(dir.path(), "blob:none");
    let before = missing_objects(&clone);
    assert!(before > 0, "the clone has every blob");
    let history = Repo::open(&clone)
        .expect("repo")
        .file_history(None, "b.txt", 10)
        .expect("a history");
    let said: Vec<_> = history.entries.iter().map(|e| e.summary.as_str()).collect();
    assert_eq!(said, ["edit b", "rename and edit"]);
    assert!(!history.renames_followed);
    assert_eq!(missing_objects(&clone), before);
}

/// A treeless clone has no folder listings to walk: the error says so, not in git's words about
/// fetching one object.
#[test]
fn a_treeless_clone_says_the_history_is_not_downloaded() {
    isolate_git!(a_treeless_clone_says_the_history_is_not_downloaded);
    let dir = tempfile::tempdir().expect("tmp");
    let clone = partial_clone_of_a_rename(dir.path(), "tree:0");
    let before = missing_objects(&clone);
    let error = Repo::open(&clone)
        .expect("repo")
        .file_history(None, "b.txt", 10)
        .expect_err("no trees");
    assert!(
        matches!(error, canopy_core::Error::NotDownloaded { .. }),
        "{error}"
    );
    assert_eq!(missing_objects(&clone), before);
}

#[test]
fn a_deleted_file_lists_its_deletion_first() {
    isolate_git!(a_deleted_file_lists_its_deletion_first);
    let dir = tempfile::tempdir().expect("tmp");
    renamed_twice(dir.path());
    git(dir.path(), &["rm", "-q", "docs/c d.txt"]);
    git(dir.path(), &["commit", "-q", "-m", "remove c"]);
    let repo = Repo::open(dir.path()).expect("repo");
    let history = repo
        .file_history(None, "docs/c d.txt", 100)
        .expect("history");
    assert_eq!(history.entries[0].summary, "remove c");
    assert_eq!(history.entries[0].kind, Some(ChangeKind::Deleted));
    let ids: Vec<String> = history.entries.iter().map(|e| e.oid.to_string()).collect();
    assert_eq!(ids, oracle(dir.path(), "docs/c d.txt"));
}
