//! Repositories in the formats Git added after SHA-1 and files: references in a reftable, and
//! SHA-256 object IDs. Canopy reads them through libgit2, so every read is compared with `git`.

#![expect(
    clippy::expect_used,
    reason = "helpers outside #[test] functions may panic too: that is a failed test"
)]

mod support;

use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

use support::isolate_git;

use canopy_core::{DiffSource, MissingObjects, Repo, Whitespace, WorktreeState};

const LOCAL: MissingObjects = MissingObjects::Fail;

#[expect(
    clippy::disallowed_methods,
    reason = "tests drive git directly to build and check repositories"
)]
fn try_git(dir: &Path, args: &[&str]) -> Result<String, String> {
    let out = Command::new("git")
        .current_dir(dir)
        .args(args)
        .output()
        .expect("git runs");
    if out.status.success() {
        Ok(String::from_utf8_lossy(&out.stdout).trim_end().to_owned())
    } else {
        Err(String::from_utf8_lossy(&out.stderr).into_owned())
    }
}

fn git(dir: &Path, args: &[&str]) -> String {
    try_git(dir, args).expect("git succeeds")
}

const B_TEXT: &str = "apples\npears\nplums\n";

/// Who commits, for the isolated configuration.
const PERSON: &str =
    "[user]\nname = Ada Lovelace\nemail = ada@example.com\n[core]\nautocrlf = false\n";

/// A clone in the format `init` asks for, with an upstream, a branch, tags, a stash and a linked
/// worktree. `None` when this git is too old to make one.
fn clone_in(root: &Path, init: &[&str]) -> Option<PathBuf> {
    let global = std::env::var("GIT_CONFIG_GLOBAL").expect("global path");
    fs::write(global, PERSON).expect("global config");
    let mut args = vec!["init", "-q", "-b", "main"];
    args.extend(init);
    args.push("up");
    try_git(root, &args).ok()?;
    let up = root.join("up");
    for (file, text, subject) in [
        ("a.txt", "one\ntwo\nthree\n", "feat: first"),
        ("b.txt", B_TEXT, "feat: second"),
    ] {
        fs::write(up.join(file), text).expect("write");
        git(&up, &["add", "."]);
        git(&up, &["commit", "-q", "-m", subject]);
    }
    git(&up, &["tag", "-a", "v1", "-m", "first version"]);
    // A clone takes the object format from its source and the ref format from its options.
    let mut args = vec!["clone", "-q"];
    args.extend(init.iter().filter(|arg| arg.starts_with("--ref-format")));
    args.extend(["up", "work"]);
    git(root, &args);
    let work = root.join("work");
    git(&work, &["branch", "topic", "HEAD^"]);
    git(&work, &["worktree", "add", "-q", "../linked", "topic"]);
    fs::write(work.join("a.txt"), "one\n2\nthree\n").expect("write");
    git(&work, &["stash", "push", "-q", "-m", "later"]);
    git(
        &work,
        &["commit", "-q", "--allow-empty", "-m", "fix: ahead"],
    );
    fs::write(work.join("a.txt"), "one\ntwo\n3\n").expect("write");
    Some(work)
}

fn lines(text: &str) -> Vec<String> {
    text.lines().map(str::to_owned).collect()
}

/// Reads the repository through Canopy and compares each part with git's own answer.
fn matches_git(work: &Path) {
    let repo = Repo::open(work).expect("opens");
    let snap = repo.snapshot(100).expect("snapshot");
    let id = |name: &str| git(work, &["rev-parse", name]);

    assert_eq!(snap.head.branch.as_deref(), Some("main"));
    assert_eq!(snap.head.oid.expect("a commit").to_string(), id("HEAD"));
    let mut found: Vec<String> = snap.commits.iter().map(|c| c.oid.to_string()).collect();
    let listed = ["rev-list", "--branches", "--remotes", "--tags"];
    let mut wanted = lines(&git(work, &listed));
    wanted.sort();
    found.sort();
    assert_eq!(found, wanted);

    let of = |refs: &str| {
        let format = "--format=%(refname:lstrip=2) %(objectname)";
        lines(&git(work, &["for-each-ref", format, refs]))
    };
    let mut branches: Vec<String> = snap
        .branches
        .iter()
        .map(|b| format!("{} {}", b.name, b.target.expect("a tip")))
        .collect();
    branches.sort();
    assert_eq!(branches, of("refs/heads"));
    let main = snap.branches.iter().find(|b| b.name == "main");
    let main = main.expect("main");
    assert_eq!(main.upstream.as_deref(), Some("origin/main"));
    assert_eq!((main.ahead, main.behind), (1, 0));
    assert_eq!(snap.remote_branches.len(), 1);
    assert_eq!(snap.tags.len(), 1);
    assert_eq!(
        snap.tags[0].target.expect("a commit").to_string(),
        id("v1^{commit}")
    );

    assert_eq!(snap.stashes.len(), 1);
    assert_eq!(snap.stashes[0].oid.to_string(), id("stash@{0}"));
    assert!(snap.stashes[0].message.contains("later"));

    let changed: Vec<&str> = snap
        .status
        .unstaged
        .iter()
        .map(|f| f.path.as_str())
        .collect();
    assert_eq!(changed, ["a.txt"]);
    let diff = repo
        .file_diff(
            &DiffSource::Unstaged,
            "a.txt",
            None,
            3,
            Whitespace::Show,
            LOCAL,
        )
        .expect("diff");
    let added: Vec<&str> = diff.hunks[0]
        .lines
        .iter()
        .filter(|l| l.kind == canopy_core::LineKind::Added)
        .map(|l| l.text.as_str())
        .collect();
    assert_eq!(added, ["3"]);
    let first = snap.commits.last().expect("the first commit").oid;
    let details = repo.commit_details(first, LOCAL).expect("details");
    assert_eq!(details.files.len(), 1);

    let blame = repo
        .blame("a.txt", Some(first), LOCAL, true)
        .expect("blame");
    assert!(blame.commits.iter().all(|commit| commit.oid == first));
    let history = repo.file_history(None, "b.txt", 10).expect("history");
    assert_eq!(history.entries.len(), 1);
}

/// Changes the repository through Canopy, and reads its other worktree with and without its
/// folder.
fn changes_and_worktrees(work: &Path) {
    let repo = Repo::open(work).expect("opens");
    repo.stage(&["a.txt".to_owned()]).expect("stage");
    repo.commit("feat: third", false, false).expect("commit");
    repo.create_branch("next", None, true).expect("branch");
    let head = repo.head().expect("head");
    assert_eq!(head.branch.as_deref(), Some("next"));
    assert_eq!(
        head.oid.expect("a commit").to_string(),
        git(work, &["rev-parse", "main"])
    );

    let topic = git(work, &["rev-parse", "topic"]);
    let linked = |state: WorktreeState| {
        let worktrees = repo.worktrees();
        let linked = worktrees.iter().find(|w| !w.main).expect("the linked one");
        assert_eq!(linked.state, state);
        assert_eq!(linked.branch.as_deref(), Some("topic"));
        assert_eq!(linked.head.expect("its commit").to_string(), topic);
    };
    linked(WorktreeState::Ready);
    fs::remove_dir_all(work.with_file_name("linked")).expect("remove the folder");
    linked(WorktreeState::Missing);
}

#[test]
fn a_reftable_repository_reads_as_git_reads_it() {
    isolate_git!(a_reftable_repository_reads_as_git_reads_it);
    let root = tempfile::tempdir().expect("tempdir");
    // Before Git 2.45 there is none to read.
    let Some(work) = clone_in(root.path(), &["--ref-format=reftable"]) else {
        return;
    };
    assert!(work.join(".git/reftable").is_dir());
    matches_git(&work);
    changes_and_worktrees(&work);
}

#[test]
fn a_sha256_repository_reads_as_git_reads_it() {
    isolate_git!(a_sha256_repository_reads_as_git_reads_it);
    let root = tempfile::tempdir().expect("tempdir");
    let Some(work) = clone_in(root.path(), &["--object-format=sha256"]) else {
        return;
    };
    assert_eq!(git(&work, &["rev-parse", "HEAD"]).len(), 64);
    matches_git(&work);
    changes_and_worktrees(&work);
}

/// Reading never writes: libgit2 would put the times it finds into the index file, which races
/// the user's own git and wakes the file watcher.
#[test]
fn reading_leaves_the_index_file_alone() {
    isolate_git!(reading_leaves_the_index_file_alone);
    let root = tempfile::tempdir().expect("tempdir");
    let work = clone_in(root.path(), &[]).expect("a repository");
    let index = work.join(".git/index");
    // The same text with a newer time: what the index has recorded for it is out of date.
    fs::write(work.join("b.txt"), B_TEXT).expect("write");
    let later = std::time::SystemTime::now() + std::time::Duration::from_secs(60);
    let file = fs::File::options().write(true).open(work.join("b.txt"));
    file.expect("open")
        .set_modified(later)
        .expect("set its time");
    let before = fs::read(&index).expect("index");

    let repo = Repo::open(&work).expect("opens");
    let status = repo.status(LOCAL).expect("status");
    assert_eq!(status.unstaged.len(), 1, "only a.txt changed");
    for source in [DiffSource::Unstaged, DiffSource::Staged] {
        repo.file_diff(&source, "b.txt", None, 3, Whitespace::Show, LOCAL)
            .expect("diff");
    }
    repo.worktrees();
    assert!(fs::read(&index).expect("index") == before);
}
