//! Tests of the safety work in `canopy-core` (branch deletion and publishing, file modes and
//! type changes, large untracked folders, embedded repositories, safe paths and ignore rules),
//! against throwaway repositories built with the `git` CLI.

#![expect(
    clippy::expect_used,
    clippy::unwrap_used,
    reason = "helpers outside #[test] functions may panic too: that is a failed test"
)]

mod support;

use std::fs;
use std::path::Path;
use std::process::Command;

use support::isolate_git;

use canopy_core::image_diff::{ImageSide, ImageSides};
use canopy_core::{DiffSource, Error, MissingObjects, Repo};

fn git(dir: &Path, args: &[&str]) -> String {
    let out = run_git(dir, args);
    assert!(
        out.status.success(),
        "git {args:?}: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    String::from_utf8_lossy(&out.stdout).into_owned()
}

#[expect(
    clippy::disallowed_methods,
    reason = "tests drive git directly to build and check repositories"
)]
fn run_git(dir: &Path, args: &[&str]) -> std::process::Output {
    Command::new("git")
        .current_dir(dir)
        .args(args)
        .env("GIT_AUTHOR_NAME", "Ada Lovelace")
        .env("GIT_AUTHOR_EMAIL", "ada@example.com")
        .env("GIT_COMMITTER_NAME", "Ada Lovelace")
        .env("GIT_COMMITTER_EMAIL", "ada@example.com")
        .output()
        .expect("git runs")
}

fn configure(p: &Path) {
    git(p, &["config", "user.name", "Ada Lovelace"]);
    git(p, &["config", "user.email", "ada@example.com"]);
    git(p, &["config", "commit.gpgsign", "false"]);
    git(p, &["config", "core.autocrlf", "false"]);
    // Keep the developer's global excludes file out of ignore tests.
    let none = p.join(".git").join("no-global-excludes");
    git(p, &["config", "core.excludesFile", &none.to_string_lossy()]);
}

/// A repository with one commit holding `a.txt`.
fn fixture() -> (tempfile::TempDir, Repo) {
    let dir = tempfile::tempdir().expect("tempdir");
    let p = dir.path();
    git(p, &["init", "-q", "-b", "main"]);
    configure(p);
    fs::write(p.join("a.txt"), "one\n").expect("write");
    git(p, &["add", "."]);
    git(p, &["commit", "-q", "-m", "feat: first"]);
    let repo = Repo::open(p).expect("open");
    (dir, repo)
}

#[test]
fn ignore_templates_preserve_existing_rules_and_are_idempotent() {
    use canopy_core::IgnoreTemplate;
    isolate_git!(ignore_templates_preserve_existing_rules_and_are_idempotent);
    let (dir, repo) = fixture();
    let p = dir.path();
    fs::write(p.join(".gitignore"), "# keep my rules\nprivate/").unwrap();
    assert!(repo.add_ignore_template(IgnoreTemplate::Rust).unwrap());
    let first = fs::read(p.join(".gitignore")).unwrap();
    assert!(first.starts_with(b"# keep my rules\nprivate/\n"));
    assert!(!repo.add_ignore_template(IgnoreTemplate::Rust).unwrap());
    assert_eq!(fs::read(p.join(".gitignore")).unwrap(), first);
    fs::create_dir(p.join("target")).unwrap();
    fs::write(p.join("target").join("output"), "build output").unwrap();
    git(p, &["check-ignore", "-q", "--", "target/output"]);
    assert_eq!(fs::read_to_string(p.join("a.txt")).unwrap(), "one\n");
}

/// A folder can be new to Git as a whole and still hold ignored files.
#[test]
fn ignored_paths_inside_an_untracked_folder_match_git() {
    isolate_git!(ignored_paths_inside_an_untracked_folder_match_git);
    let (dir, repo) = fixture();
    let p = dir.path();
    fs::create_dir_all(p.join("new").join("deep")).unwrap();
    fs::write(p.join(".gitignore"), "*.log\n*.tmp\n").unwrap();
    for file in ["new/kept.txt", "new/a.log", "new/deep/b.tmp"] {
        fs::write(p.join(file), "x\n").unwrap();
    }
    let status = git(
        p,
        &[
            "status",
            "--porcelain",
            "--ignored=matching",
            "--untracked-files=all",
        ],
    );
    let mut expected: Vec<_> = status
        .lines()
        .filter_map(|line| line.strip_prefix("!! "))
        .collect();
    expected.sort_unstable();
    assert_eq!(expected, ["new/a.log", "new/deep/b.tmp"], "what git lists");
    assert_eq!(repo.ignored_paths(100).unwrap().paths, expected);
}

#[test]
fn ignored_paths_match_git_and_collapse_ignored_directories() {
    isolate_git!(ignored_paths_match_git_and_collapse_ignored_directories);
    let (dir, repo) = fixture();
    let p = dir.path();
    fs::write(p.join(".gitignore"), "build/\n*.log\n!keep.log\n").unwrap();
    fs::create_dir(p.join("build")).unwrap();
    fs::write(p.join("build").join("artifact"), "artifact").unwrap();
    fs::write(p.join("hidden.log"), "ignored").unwrap();
    fs::write(p.join("keep.log"), "visible").unwrap();
    let listing = repo.ignored_paths(100).unwrap();
    let expected = git(
        p,
        &[
            "ls-files",
            "--others",
            "--ignored",
            "--exclude-standard",
            "--directory",
        ],
    );
    assert_eq!(
        listing.paths,
        expected.lines().map(str::to_owned).collect::<Vec<_>>()
    );
    assert!(!listing.truncated);
    let limited = repo.ignored_paths(1).unwrap();
    assert_eq!(limited.paths, ["build/"]);
    assert!(limited.truncated);
}

#[cfg(unix)]
#[test]
fn ignore_templates_refuse_a_symlink_destination() {
    isolate_git!(ignore_templates_refuse_a_symlink_destination);
    let (dir, repo) = fixture();
    let victim = tempfile::NamedTempFile::new().unwrap();
    fs::write(victim.path(), "preserve").unwrap();
    std::os::unix::fs::symlink(victim.path(), dir.path().join(".gitignore")).unwrap();
    repo.add_ignore_template(canopy_core::IgnoreTemplate::Python)
        .unwrap_err();
    assert_eq!(fs::read_to_string(victim.path()).unwrap(), "preserve");
}

fn commit_file(p: &Path, name: &str, content: &str) {
    fs::write(p.join(name), content).expect("write");
    git(p, &["add", "--", name]);
    git(p, &["commit", "-q", "-m", name]);
}

#[test]
fn an_option_shaped_checkout_cannot_reset_another_branch() {
    isolate_git!(an_option_shaped_checkout_cannot_reset_another_branch);
    let (dir, repo) = fixture();
    let p = dir.path();
    let first = git(p, &["rev-parse", "HEAD"]).trim().to_owned();
    git(p, &["branch", "victim"]);
    commit_file(p, "b.txt", "second\n");
    git(p, &["update-ref", "refs/heads/-Cvictim", &first]);

    repo.checkout_branch("-Cvictim")
        .expect("switch to the stored branch");
    assert_eq!(git(p, &["rev-parse", "refs/heads/victim"]).trim(), first);
    assert_eq!(
        git(p, &["symbolic-ref", "HEAD"]).trim(),
        "refs/heads/-Cvictim"
    );
}

#[cfg(unix)]
#[test]
fn an_option_shaped_rebase_target_cannot_execute_a_shell_command() {
    isolate_git!(an_option_shaped_rebase_target_cannot_execute_a_shell_command);
    let (dir, repo) = fixture();
    let p = dir.path();
    git(p, &["branch", "base"]);
    git(p, &["branch", "--set-upstream-to=base", "main"]);
    commit_file(p, "b.txt", "second\n");
    let target = "--exec=touch${IFS}canopy-probe";
    git(p, &["update-ref", &format!("refs/heads/{target}"), "base"]);

    repo.rebase(target).expect("rebase onto the stored branch");
    assert!(
        !p.join("canopy-probe").exists(),
        "a ref name executed a command"
    );
    assert_eq!(fs::read_to_string(p.join("b.txt")).unwrap(), "second\n");
}

#[test]
fn an_option_shaped_merge_target_is_treated_as_a_reference() {
    isolate_git!(an_option_shaped_merge_target_is_treated_as_a_reference);
    let (dir, repo) = fixture();
    let p = dir.path();
    git(p, &["branch", "base"]);
    git(p, &["branch", "--set-upstream-to=base", "main"]);
    git(p, &["switch", "-q", "-c", "feature"]);
    commit_file(p, "b.txt", "feature\n");
    let target = git(p, &["rev-parse", "HEAD"]).trim().to_owned();
    git(p, &["update-ref", "refs/heads/--no-commit", &target]);
    git(p, &["switch", "-q", "main"]);

    repo.merge("--no-commit", canopy_core::ops::MergeMode::Default)
        .expect("merge the stored branch");
    assert_eq!(git(p, &["rev-parse", "HEAD"]).trim(), target);
    assert_eq!(fs::read_to_string(p.join("b.txt")).unwrap(), "feature\n");
}

fn ref_exists(p: &Path, name: &str) -> bool {
    run_git(p, &["rev-parse", "--verify", "-q", name])
        .status
        .success()
}

// --- Branch deletion ---------------------------------------------------------------------------

#[test]
fn merged_branch_deletes_with_dash_d() {
    isolate_git!(merged_branch_deletes_with_dash_d);
    let (dir, repo) = fixture();
    let p = dir.path();
    git(p, &["branch", "done"]);
    repo.delete_merged_branch("done")
        .expect("merged branch deletes");
    assert!(!ref_exists(p, "refs/heads/done"));
}

#[test]
fn unmerged_branch_refuses_with_gits_message() {
    isolate_git!(unmerged_branch_refuses_with_gits_message);
    let (dir, repo) = fixture();
    let p = dir.path();
    git(p, &["switch", "-q", "-c", "wip"]);
    commit_file(p, "w.txt", "w\n");
    git(p, &["switch", "-q", "main"]);

    let err = repo.delete_merged_branch("wip").expect_err("unmerged");
    match &err {
        Error::Cli { command, stderr } => {
            assert_eq!(command, "branch");
            assert!(stderr.contains("not fully merged"), "{stderr}");
        }
        other => panic!("expected git's error, got {other:?}"),
    }
    assert!(ref_exists(p, "refs/heads/wip"), "nothing deleted");
    // The compatibility entry point without force behaves the same.
    assert!(repo.delete_merged_branch("wip").is_err());

    repo.force_delete_branch("wip").expect("force deletes");
    assert!(!ref_exists(p, "refs/heads/wip"));
}

/// #267: whether `git branch -d` would refuse a branch as unmerged, read from the repository's
/// state rather than git's (translatable) message: compared with the branch's upstream when it
/// resolves, else with HEAD, and checked against what git itself does in each case.
#[test]
fn an_unmerged_branch_is_known_by_state_as_git_judges_it() {
    isolate_git!(an_unmerged_branch_is_known_by_state_as_git_judges_it);
    let (dir, repo) = fixture();
    let p = dir.path();
    // Not in HEAD, no upstream: unmerged.
    git(p, &["switch", "-q", "-c", "wip"]);
    commit_file(p, "w.txt", "w\n");
    // In HEAD, no upstream: merged.
    git(p, &["switch", "-q", "main"]);
    git(p, &["branch", "done"]);
    // In its upstream but not in HEAD: merged, as git deletes it (with a warning).
    git(p, &["switch", "-q", "-c", "pushed"]);
    commit_file(p, "p.txt", "p\n");
    git(p, &["update-ref", "refs/remotes/origin/pushed", "HEAD"]);
    git(
        p,
        &[
            "config",
            "remote.origin.url",
            "https://example.invalid/r.git",
        ],
    );
    git(
        p,
        &[
            "config",
            "remote.origin.fetch",
            "+refs/heads/*:refs/remotes/origin/*",
        ],
    );
    git(p, &["branch", "-q", "--set-upstream-to", "origin/pushed"]);
    // In HEAD but not in its upstream: unmerged, because the upstream decides.
    git(p, &["switch", "-q", "main"]);
    git(p, &["branch", "local", "main"]);
    git(p, &["update-ref", "refs/remotes/origin/local", "main~0"]);
    git(
        p,
        &["branch", "-q", "--set-upstream-to", "origin/local", "local"],
    );
    git(p, &["switch", "-q", "local"]);
    commit_file(p, "l.txt", "l\n");
    git(p, &["switch", "-q", "main"]);
    git(p, &["merge", "-q", "--ff-only", "local"]);

    let cases = [
        ("wip", true),
        ("done", false),
        ("pushed", false),
        ("local", true),
    ];
    for (name, unmerged) in cases {
        assert_eq!(
            repo.branch_unmerged(name).expect("read"),
            unmerged,
            "{name}"
        );
    }
    // The same answers git gives.
    for (name, unmerged) in cases {
        let deleted = run_git(p, &["branch", "-d", "--", name]).status.success();
        assert_eq!(deleted, !unmerged, "git branch -d {name}");
    }
    // A branch that is gone is not an unmerged one, nor is one checked out elsewhere, which git
    // refuses for that reason first.
    assert!(!repo.branch_unmerged("wip-gone").expect("read"));
    git(p, &["switch", "-q", "-c", "elsewhere"]);
    commit_file(p, "e.txt", "e\n");
    git(p, &["switch", "-q", "main"]);
    let linked = dir.path().join("linked");
    git(
        p,
        &[
            "worktree",
            "add",
            "-q",
            &linked.to_string_lossy(),
            "elsewhere",
        ],
    );
    assert!(!repo.branch_unmerged("elsewhere").expect("read"));
    assert!(
        !run_git(p, &["branch", "-d", "--", "elsewhere"])
            .status
            .success()
    );
}

#[test]
fn branch_delete_does_not_read_a_name_as_an_option() {
    isolate_git!(branch_delete_does_not_read_a_name_as_an_option);
    let (dir, repo) = fixture();
    let p = dir.path();
    git(p, &["branch", "keep"]);
    assert!(repo.delete_merged_branch("-D").is_err());
    assert!(repo.force_delete_branch("--all").is_err());
    assert!(ref_exists(p, "refs/heads/keep"));
}

#[test]
fn create_branch_does_not_read_a_name_or_start_as_an_option() {
    isolate_git!(create_branch_does_not_read_a_name_or_start_as_an_option);
    let (dir, repo) = fixture();
    let p = dir.path();
    git(p, &["branch", "other"]);
    for checkout in [false, true] {
        assert!(matches!(
            repo.create_branch("-D", Some("other"), checkout),
            Err(Error::Invalid(_))
        ));
        assert!(matches!(
            repo.create_branch("new", Some("--orphan"), checkout),
            Err(Error::Invalid(_))
        ));
    }
    assert!(ref_exists(p, "refs/heads/other"), "nothing deleted");
    assert!(!ref_exists(p, "refs/heads/new"));
    assert_eq!(repo.head().unwrap().branch.as_deref(), Some("main"));
}

// --- New branches and publishing ---------------------------------------------------------------

/// A bare "origin" with `main`, and a clone of it.
fn upstream_and_clone() -> (tempfile::TempDir, tempfile::TempDir, Repo) {
    let origin = tempfile::tempdir().expect("tempdir");
    git(origin.path(), &["init", "-q", "--bare", "-b", "main"]);
    let work = tempfile::tempdir().expect("tempdir");
    let wp = work.path();
    git(wp, &["clone", "-q", &origin.path().to_string_lossy(), "."]);
    configure(wp);
    commit_file(wp, "a.txt", "one\n");
    git(wp, &["push", "-q", "origin", "main"]);
    git(wp, &["fetch", "-q", "origin"]);
    let repo = Repo::open(wp).expect("open");
    (origin, work, repo)
}

fn upstream_of(p: &Path, branch: &str) -> Option<String> {
    let out = run_git(
        p,
        &[
            "rev-parse",
            "--abbrev-ref",
            &format!("{branch}@{{upstream}}"),
        ],
    );
    out.status
        .success()
        .then(|| String::from_utf8_lossy(&out.stdout).trim().to_owned())
}

#[test]
fn branch_from_a_remote_tracking_ref_has_no_upstream() {
    isolate_git!(branch_from_a_remote_tracking_ref_has_no_upstream);
    let (_origin, work, repo) = upstream_and_clone();
    let p = work.path();
    // Even with the setting that tracks every start point.
    git(p, &["config", "branch.autoSetupMerge", "always"]);

    repo.create_branch("topic", Some("origin/main"), false)
        .expect("create");
    assert_eq!(upstream_of(p, "topic"), None);
    repo.create_branch("topic2", Some("origin/main"), true)
        .expect("create and switch");
    assert_eq!(upstream_of(p, "topic2"), None);
    assert_eq!(repo.head().unwrap().branch.as_deref(), Some("topic2"));
    assert_eq!(rev(p, "topic2"), rev(p, "origin/main"));
}

fn rev(p: &Path, r: &str) -> String {
    git(p, &["rev-parse", r]).trim().to_owned()
}

#[test]
fn publish_branch_pushes_a_branch_that_is_not_checked_out() {
    isolate_git!(publish_branch_pushes_a_branch_that_is_not_checked_out);
    let (origin, work, repo) = upstream_and_clone();
    let p = work.path();
    repo.create_branch("feature/x", Some("origin/main"), true)
        .expect("create");
    commit_file(p, "x.txt", "x\n");
    git(p, &["switch", "-q", "main"]);

    repo.publish_branch("feature/x", "origin", |_| {})
        .expect("publish");
    assert_eq!(
        upstream_of(p, "feature/x").as_deref(),
        Some("origin/feature/x")
    );
    assert_eq!(rev(origin.path(), "feature/x"), rev(p, "feature/x"));
    assert_eq!(repo.head().unwrap().branch.as_deref(), Some("main"));
    // Pushing after publishing goes to the branch's own upstream.
    assert!(
        repo.branches()
            .unwrap()
            .iter()
            .any(|b| b.name == "feature/x" && b.upstream.as_deref() == Some("origin/feature/x"))
    );
}

#[test]
fn publish_branch_rejects_unknown_remotes_and_branches() {
    isolate_git!(publish_branch_rejects_unknown_remotes_and_branches);
    let (_origin, _work, repo) = upstream_and_clone();
    assert!(matches!(
        repo.publish_branch("main", "nowhere", |_| {}),
        Err(Error::Invalid(_))
    ));
    assert!(matches!(
        repo.publish_branch("main", "--mirror", |_| {}),
        Err(Error::Invalid(_))
    ));
    assert!(matches!(
        repo.publish_branch("missing", "origin", |_| {}),
        Err(Error::Invalid(_))
    ));
}

#[test]
fn push_arguments_do_not_treat_remote_names_or_refs_as_options() {
    isolate_git!(push_arguments_do_not_treat_remote_names_or_refs_as_options);
    let (origin, work, repo) = upstream_and_clone();
    let p = work.path();
    git(p, &["tag", "v1"]);
    repo.push_tag("origin", "v1", |_| {}).expect("push tag");
    assert!(ref_exists(origin.path(), "refs/tags/v1"));

    for result in [
        repo.push_tag("--mirror", "v1", |_| {}),
        repo.delete_remote_branch("origin", "--mirror", |_| {}),
    ] {
        assert!(
            result.is_err(),
            "option-shaped input must not run an option"
        );
    }
    assert!(ref_exists(origin.path(), "refs/heads/main"));
    assert!(ref_exists(origin.path(), "refs/tags/v1"));

    // The ordinary deletion works with the separator: do not delete main, which the
    // non-bare upstream has checked out (receive.denyDeleteCurrent).
    git(p, &["branch", "feature-delete"]);
    git(p, &["push", "origin", "feature-delete"]);
    assert!(ref_exists(origin.path(), "refs/heads/feature-delete"));
    repo.delete_remote_branch("origin", "feature-delete", |_| {})
        .expect("delete remote branch");
    assert!(!ref_exists(origin.path(), "refs/heads/feature-delete"));
}

#[test]
fn rename_and_checkout_refuse_option_shaped_names() {
    isolate_git!(rename_and_checkout_refuse_option_shaped_names);
    let (_origin, work, repo) = upstream_and_clone();
    assert!(repo.rename_branch("main", "--delete").is_err());
    assert!(repo.checkout_remote_branch("origin", "--orphan").is_err());
    assert_eq!(repo.head().unwrap().branch.as_deref(), Some("main"));
    assert!(ref_exists(work.path(), "refs/heads/main"));
}

// --- File modes and type changes ---------------------------------------------------------------

#[cfg(unix)]
#[test]
fn real_symlinks_never_read_the_target_when_core_symlinks_is_false() {
    use canopy_core::{DiffSource, HunkAction, LineKind, Whitespace};
    isolate_git!(real_symlinks_never_read_the_target_when_core_symlinks_is_false);
    let (dir, _) = fixture();
    let p = dir.path();
    let outside = tempfile::tempdir().unwrap();
    let before = outside.path().join("before.txt");
    let after = outside.path().join("after.txt");
    fs::write(&before, "outside contents before\n").unwrap();
    fs::write(&after, "outside contents after\n").unwrap();
    std::os::unix::fs::symlink(&before, p.join("link")).unwrap();
    git(p, &["add", "--", "link"]);
    git(p, &["commit", "-q", "-m", "feat: link"]);
    fs::remove_file(p.join("link")).unwrap();
    std::os::unix::fs::symlink(&after, p.join("link")).unwrap();

    git(p, &["config", "core.symlinks", "true"]);
    let repo = Repo::open(p).unwrap();
    let supported = repo
        .file_diff(
            &DiffSource::Unstaged,
            "link",
            None,
            3,
            Whitespace::Show,
            MissingObjects::Fail,
        )
        .unwrap();
    assert!(
        supported
            .hunks
            .iter()
            .flat_map(|h| &h.lines)
            .any(|line| { line.kind == LineKind::Added && line.text == after.to_string_lossy() })
    );
    assert!(
        supported
            .hunks
            .iter()
            .flat_map(|h| &h.lines)
            .all(|line| !line.text.contains("outside contents"))
    );

    git(p, &["config", "core.symlinks", "false"]);
    let repo = Repo::open(p).unwrap();

    let cli = git(p, &["diff", "--", "link"]);
    assert!(cli.contains(&format!("+{}", after.display())), "{cli}");
    assert!(!cli.contains("outside contents"), "{cli}");
    let err = repo
        .file_diff(
            &DiffSource::Unstaged,
            "link",
            None,
            3,
            Whitespace::Show,
            MissingObjects::Fail,
        )
        .unwrap_err();
    assert!(matches!(err, Error::UnsafePath { .. }), "{err}");
    for result in [
        repo.apply_hunk(HunkAction::Stage, "link", 0, (0, 0, 0, 0), 3),
        repo.apply_lines(HunkAction::Stage, "link", 0, (0, 0, 0, 0), &[0], 3),
    ] {
        assert!(
            matches!(result, Err(Error::UnsafePath { .. })),
            "{result:?}"
        );
    }

    // Whole-file staging still follows Git's semantics, and a staged read uses blob contents.
    repo.stage(&["link".to_owned()]).unwrap();
    let diff = repo
        .file_diff(
            &DiffSource::Staged,
            "link",
            None,
            3,
            Whitespace::Show,
            MissingObjects::Fail,
        )
        .unwrap();
    let added: Vec<_> = diff
        .hunks
        .iter()
        .flat_map(|h| &h.lines)
        .filter(|line| line.kind == LineKind::Added)
        .map(|line| line.text.as_str())
        .collect();
    assert_eq!(added, vec![after.to_str().unwrap()]);
    assert_eq!(
        fs::read_to_string(&after).unwrap(),
        "outside contents after\n"
    );

    // Broken links are refused too, without trying to open the missing target.
    fs::remove_file(p.join("link")).unwrap();
    std::os::unix::fs::symlink(outside.path().join("missing"), p.join("link")).unwrap();
    let err = repo
        .file_diff(
            &DiffSource::Unstaged,
            "link",
            None,
            3,
            Whitespace::Show,
            MissingObjects::Fail,
        )
        .unwrap_err();
    assert!(matches!(err, Error::UnsafePath { .. }), "{err}");
}

#[cfg(windows)]
#[test]
#[expect(
    clippy::disallowed_methods,
    reason = "the Windows fixture creates a directory junction with the OS"
)]
fn unstaged_diff_refuses_a_windows_directory_junction() {
    use canopy_core::{DiffSource, Whitespace};
    isolate_git!(unstaged_diff_refuses_a_windows_directory_junction);
    let scratch = tempfile::tempdir().unwrap();
    let work = scratch.path().join("worktree");
    let outside = scratch.path().join("outside");
    let folder = work.join("linked");
    fs::create_dir_all(&folder).unwrap();
    fs::create_dir(&outside).unwrap();
    git(&work, &["init", "-q", "-b", "main"]);
    configure(&work);
    git(&work, &["config", "core.symlinks", "false"]);
    fs::write(folder.join("example.txt"), "tracked text\n").unwrap();
    git(&work, &["add", "--", "linked/example.txt"]);
    git(&work, &["commit", "-qm", "Add tracked fixture"]);
    fs::write(folder.join("example.txt"), "working text\n").unwrap();
    fs::write(outside.join("example.txt"), "outside fixture text\n").unwrap();
    let repo = Repo::open(&work).unwrap();
    let diff = || {
        repo.file_diff(
            &DiffSource::Unstaged,
            "linked/example.txt",
            None,
            3,
            Whitespace::Show,
            MissingObjects::Fail,
        )
    };
    assert!(
        !diff().unwrap().hunks.is_empty(),
        "ordinary path is readable"
    );

    fs::remove_file(folder.join("example.txt")).unwrap();
    fs::remove_dir(&folder).unwrap();
    let out = Command::new("powershell.exe")
        .current_dir(scratch.path())
        .args([
            "-NoProfile",
            "-NonInteractive",
            "-Command",
            "$ErrorActionPreference = 'Stop'; New-Item -ItemType Junction -Path 'worktree/linked' -Target (Join-Path (Get-Location).Path 'outside') | Out-Null",
        ])
        .output()
        .expect("PowerShell creates a junction");
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );

    let rejected = diff();
    fs::remove_dir(folder).expect("remove the junction, not its target");
    assert!(
        matches!(rejected, Err(Error::UnsafePath { .. })),
        "the junction path should be refused"
    );
    assert_eq!(
        fs::read_to_string(outside.join("example.txt")).unwrap(),
        "outside fixture text\n"
    );
}

#[test]
fn emulated_symlinks_keep_their_mode_and_diff_target_text() {
    use canopy_core::{DiffSource, LineKind, Whitespace};
    isolate_git!(emulated_symlinks_keep_their_mode_and_diff_target_text);
    let (dir, _) = fixture();
    let p = dir.path();
    fs::write(p.join("link"), "first-target").unwrap();
    let blob = git(p, &["hash-object", "-w", "link"]);
    let entry = format!("120000,{},link", blob.trim());
    git(p, &["update-index", "--add", "--cacheinfo", &entry]);
    git(p, &["commit", "-q", "-m", "feat: emulated link"]);
    git(p, &["config", "core.symlinks", "false"]);
    // Exercise Git's checkout, rather than assuming our original plain file is representative.
    fs::remove_file(p.join("link")).expect("remove the fixture file");
    git(p, &["checkout", "--", "link"]);
    let checked_out = fs::symlink_metadata(p.join("link")).expect("checked-out link");
    assert!(
        checked_out.is_file(),
        "Git should materialize a regular file"
    );
    assert_eq!(
        fs::read_to_string(p.join("link")).expect("read the Git fixture"),
        "first-target"
    );
    let repo = Repo::open(p).unwrap();
    assert_eq!(git(p, &["status", "--porcelain"]), "");
    assert!(repo.status(MissingObjects::Fail).unwrap().is_clean());

    fs::write(p.join("link"), "second-target").unwrap();
    let diff = repo
        .file_diff(
            &DiffSource::Unstaged,
            "link",
            None,
            3,
            Whitespace::Show,
            MissingObjects::Fail,
        )
        .unwrap();
    assert_eq!(diff.old_mode, Some(0o120_000));
    assert_eq!(diff.new_mode, Some(0o120_000));
    assert_eq!(diff.hunks.len(), 1);
    let lines = &diff.hunks[0].lines;
    assert_eq!(lines.len(), 2);
    assert_eq!(lines[0].kind, LineKind::Removed);
    assert_eq!(lines[0].text, "first-target");
    assert_eq!(lines[1].kind, LineKind::Added);
    assert_eq!(lines[1].text, "second-target");
    let cli = git(p, &["diff", "--", "link"]);
    assert!(cli.contains("-first-target"), "{cli}");
    assert!(cli.contains("+second-target"), "{cli}");

    repo.stage(&["link".to_owned()]).unwrap();
    let status = repo.status(MissingObjects::Fail).unwrap();
    assert!(status.unstaged.is_empty(), "{status:?}");
    assert_eq!(status.staged.len(), 1, "{status:?}");
    assert_eq!(status.staged[0].new_mode, Some(0o120_000));
    assert_eq!(git(p, &["show", ":link"]), "second-target");
    assert_eq!(
        git(p, &["diff", "--cached", "--numstat", "--", "link"]).trim_end_matches(['\r', '\n']),
        "1\t1\tlink"
    );
    let staged = repo
        .file_diff(
            &DiffSource::Staged,
            "link",
            None,
            3,
            Whitespace::Show,
            MissingObjects::Fail,
        )
        .expect("read the staged link diff");
    assert_eq!(staged.old_mode, diff.old_mode);
    assert_eq!(staged.new_mode, diff.new_mode);
    assert_eq!(staged.hunks.len(), 1);
    let staged_lines = &staged.hunks[0].lines;
    assert_eq!(staged_lines.len(), 2);
    assert_eq!(staged_lines[0].kind, LineKind::Removed);
    assert_eq!(staged_lines[0].text, "first-target");
    assert_eq!(staged_lines[1].kind, LineKind::Added);
    assert_eq!(staged_lines[1].text, "second-target");
}

#[cfg(unix)]
fn chmod(p: &Path, mode: u32) {
    use std::os::unix::fs::PermissionsExt;
    fs::set_permissions(p, fs::Permissions::from_mode(mode)).expect("chmod");
}

#[cfg(unix)]
#[test]
fn mode_only_change_shows_in_status_and_diff() {
    use canopy_core::{ChangeKind, DiffSource, Whitespace};
    isolate_git!(mode_only_change_shows_in_status_and_diff);
    let (dir, repo) = fixture();
    let p = dir.path();
    chmod(&p.join("a.txt"), 0o755);

    let st = canopy_core::status::collect(repo.git()).unwrap();
    assert_eq!(st.unstaged.len(), 1, "{st:?}");
    let e = &st.unstaged[0];
    assert_eq!(e.kind, ChangeKind::Modified);
    assert_eq!(e.mode_change(), Some((0o100_644, 0o100_755)));

    let d = repo
        .file_diff(
            &DiffSource::Unstaged,
            "a.txt",
            None,
            3,
            Whitespace::Show,
            MissingObjects::Fail,
        )
        .unwrap();
    assert!(d.hunks.is_empty(), "{:?}", d.hunks);
    assert_eq!(d.mode_change(), Some((0o100_644, 0o100_755)));

    // Staged, and then in the commit.
    repo.stage(&["a.txt".to_owned()]).unwrap();
    let st = canopy_core::status::collect(repo.git()).unwrap();
    assert!(st.unstaged.is_empty(), "{:?}", st.unstaged);
    assert_eq!(st.staged[0].mode_change(), Some((0o100_644, 0o100_755)));
    let d = repo
        .file_diff(
            &DiffSource::Staged,
            "a.txt",
            None,
            3,
            Whitespace::Show,
            MissingObjects::Fail,
        )
        .unwrap();
    assert_eq!(d.mode_change(), Some((0o100_644, 0o100_755)));
    let oid = repo
        .commit("chore: make a.txt executable", false, false)
        .unwrap();
    let details = repo.commit_details(oid, MissingObjects::Fail).unwrap();
    assert_eq!(details.files.len(), 1);
    assert_eq!(details.files[0].mode_change(), Some((0o100_644, 0o100_755)));
    let d = repo
        .file_diff(
            &DiffSource::Commit(oid),
            "a.txt",
            None,
            3,
            Whitespace::Show,
            MissingObjects::Fail,
        )
        .unwrap();
    assert_eq!(d.mode_change(), Some((0o100_644, 0o100_755)));
}

#[cfg(unix)]
#[test]
fn core_filemode_false_hides_mode_only_changes() {
    isolate_git!(core_filemode_false_hides_mode_only_changes);
    let (dir, repo) = fixture();
    let p = dir.path();
    git(p, &["config", "core.fileMode", "false"]);
    chmod(&p.join("a.txt"), 0o755);
    // Same answer as git.
    assert_eq!(git(p, &["status", "--porcelain"]), "");
    let st = canopy_core::status::collect(repo.git()).unwrap();
    assert!(st.is_clean(), "{st:?}");
}

#[cfg(unix)]
#[test]
fn file_to_symlink_is_one_typechange_entry_with_both_modes() {
    use canopy_core::{ChangeKind, DiffSource, Whitespace};
    isolate_git!(file_to_symlink_is_one_typechange_entry_with_both_modes);
    let (dir, repo) = fixture();
    let p = dir.path();
    fs::remove_file(p.join("a.txt")).unwrap();
    std::os::unix::fs::symlink("target.txt", p.join("a.txt")).unwrap();

    let st = canopy_core::status::collect(repo.git()).unwrap();
    assert_eq!(st.unstaged.len(), 1, "{st:?}");
    assert_eq!(st.unstaged[0].kind, ChangeKind::Typechange);
    assert_eq!(st.unstaged[0].mode_change(), Some((0o100_644, 0o120_000)));

    let d = repo
        .file_diff(
            &DiffSource::Unstaged,
            "a.txt",
            None,
            3,
            Whitespace::Show,
            MissingObjects::Fail,
        )
        .unwrap();
    assert_eq!(d.kind, Some(ChangeKind::Typechange));
    assert_eq!(d.mode_change(), Some((0o100_644, 0o120_000)));

    // Hunk staging refuses a type change instead of applying half of it.
    let key = d.hunks.first().map_or((0, 0, 0, 0), canopy_core::Hunk::key);
    for result in [
        repo.apply_hunk(canopy_core::HunkAction::Stage, "a.txt", 0, key, 3),
        repo.apply_lines(canopy_core::HunkAction::Stage, "a.txt", 0, key, &[0], 3),
    ] {
        match result {
            Err(Error::Invalid(msg)) => assert!(msg.contains("changed type"), "{msg}"),
            other => panic!("expected a refusal, got {other:?}"),
        }
    }

    repo.stage(&["a.txt".to_owned()]).unwrap();
    let oid = repo.commit("refactor: link a.txt", false, false).unwrap();
    let details = repo.commit_details(oid, MissingObjects::Fail).unwrap();
    assert_eq!(details.files.len(), 1, "{:?}", details.files);
    assert_eq!(details.files[0].kind, ChangeKind::Typechange);
    assert_eq!(details.files[0].mode_change(), Some((0o100_644, 0o120_000)));
    let d = repo
        .file_diff(
            &DiffSource::Commit(oid),
            "a.txt",
            None,
            3,
            Whitespace::Show,
            MissingObjects::Fail,
        )
        .unwrap();
    assert_eq!(d.kind, Some(ChangeKind::Typechange));
    assert_eq!(d.mode_change(), Some((0o100_644, 0o120_000)));
}

// --- Untracked folders ---------------------------------------------------------------------------

fn write_files(root: &Path, dir: &str, n: usize) {
    let d = root.join(dir);
    fs::create_dir_all(&d).unwrap();
    for i in 0..n {
        fs::write(d.join(format!("f{i}.js")), "x\n").unwrap();
    }
}

#[test]
fn small_untracked_folders_list_every_file() {
    isolate_git!(small_untracked_folders_list_every_file);
    let (dir, repo) = fixture();
    let p = dir.path();
    write_files(p, "new/deep", 3);
    fs::write(p.join("loose.txt"), "l\n").unwrap();
    let st = canopy_core::status::collect_with(repo.git(), 10).unwrap();
    let paths: Vec<&str> = st.unstaged.iter().map(|e| e.path.as_str()).collect();
    assert_eq!(
        paths,
        [
            "loose.txt",
            "new/deep/f0.js",
            "new/deep/f1.js",
            "new/deep/f2.js"
        ]
    );
    assert!(st.untracked_dirs.is_empty(), "{:?}", st.untracked_dirs);
    assert_eq!(st.unstaged[0].new_mode, Some(0o100_644));
}

#[test]
fn many_untracked_files_collapse_to_folders_and_expand_one_level() {
    isolate_git!(many_untracked_files_collapse_to_folders_and_expand_one_level);
    let (dir, repo) = fixture();
    let p = dir.path();
    write_files(p, "node_modules/a", 6);
    write_files(p, "node_modules", 2);
    write_files(p, "build", 3);
    fs::write(p.join("loose.txt"), "l\n").unwrap();
    // Ignored files are neither listed nor counted.
    fs::write(p.join(".gitignore"), "*.log\n").unwrap();
    fs::write(p.join("node_modules").join("debug.log"), "d\n").unwrap();

    let st = canopy_core::status::collect_with(repo.git(), 5).unwrap();
    let paths: Vec<&str> = st.unstaged.iter().map(|e| e.path.as_str()).collect();
    assert_eq!(paths, [".gitignore", "loose.txt"]);
    let dirs: Vec<(&str, usize, bool)> = st
        .untracked_dirs
        .iter()
        .map(|d| (d.path.as_str(), d.files, d.repository))
        .collect();
    assert_eq!(dirs, [("build/", 3, false), ("node_modules/", 8, false)]);
    assert!(!st.is_clean());

    let listing = repo.untracked_children("node_modules").unwrap();
    let files: Vec<&str> = listing.files.iter().map(|e| e.path.as_str()).collect();
    assert_eq!(files, ["node_modules/f0.js", "node_modules/f1.js"]);
    let sub: Vec<(&str, usize)> = listing
        .dirs
        .iter()
        .map(|d| (d.path.as_str(), d.files))
        .collect();
    assert_eq!(sub, [("node_modules/a/", 6)]);

    // The default limit lists them all.
    let st = canopy_core::status::collect(repo.git()).unwrap();
    assert_eq!(st.unstaged.len(), 13);
    assert!(st.untracked_dirs.is_empty(), "{:?}", st.untracked_dirs);
    assert!(matches!(
        repo.untracked_children("../outside"),
        Err(Error::UnsafePath { .. })
    ));
}

// --- Embedded repositories ---------------------------------------------------------------------

fn nested_repository(root: &Path, dir: &str) {
    let d = root.join(dir);
    fs::create_dir_all(&d).unwrap();
    git(&d, &["init", "-q", "-b", "main"]);
    configure(&d);
    commit_file(&d, "inner.txt", "inner\n");
}

#[test]
fn embedded_repositories_are_listed_and_not_staged_by_stage_all() {
    isolate_git!(embedded_repositories_are_listed_and_not_staged_by_stage_all);
    let (dir, repo) = fixture();
    let p = dir.path();
    nested_repository(p, "vendored");
    nested_repository(p, "tools/sub repo");
    fs::write(p.join("tools").join("script.sh"), "echo\n").unwrap();
    fs::write(p.join("new.txt"), "n\n").unwrap();

    let st = canopy_core::status::collect(repo.git()).unwrap();
    let repos: Vec<(&str, bool)> = st
        .untracked_dirs
        .iter()
        .map(|d| (d.path.as_str(), d.repository))
        .collect();
    assert_eq!(repos, [("tools/sub repo/", true), ("vendored/", true)]);
    let paths: Vec<&str> = st.unstaged.iter().map(|e| e.path.as_str()).collect();
    assert_eq!(paths, ["new.txt", "tools/script.sh"]);

    let skipped = repo.stage_all_except_repositories().unwrap();
    assert_eq!(skipped, ["tools/sub repo/", "vendored/"]);
    let staged = git(p, &["diff", "--cached", "--name-only"]);
    assert_eq!(staged, "new.txt\ntools/script.sh\n");
    // No gitlink anywhere in the index.
    assert!(!git(p, &["ls-files", "-s"]).contains("160000"));

    // The compatibility entry point does the same.
    git(p, &["reset", "-q"]);
    repo.stage_all_except_repositories().unwrap();
    assert!(!git(p, &["ls-files", "-s"]).contains("160000"));
    assert_eq!(
        git(p, &["diff", "--cached", "--name-only"]),
        "new.txt\ntools/script.sh\n"
    );
}

// --- Ignore rules --------------------------------------------------------------------------------

use canopy_core::{IgnoreRule, IgnoreTarget};

/// Whether two spellings name the same file, which need not exist yet. On Windows the work folder
/// comes back from libgit2 with `/` and long names, the temporary folder in its 8.3 short form.
#[track_caller]
fn assert_same_file(actual: &Path, expected: &Path) {
    let folder = |p: &Path| fs::canonicalize(p.parent().expect("a folder")).expect("canonical");
    assert!(
        actual.file_name() == expected.file_name() && folder(actual) == folder(expected),
        "{} is not {}",
        actual.display(),
        expected.display()
    );
}

#[test]
fn ignore_a_file_at_the_root_and_ask_why() {
    isolate_git!(ignore_a_file_at_the_root_and_ask_why);
    let (dir, repo) = fixture();
    let p = dir.path();
    fs::create_dir_all(p.join("dir")).unwrap();
    fs::write(p.join("dir").join("#odd [1].txt"), "x\n").unwrap();
    fs::write(p.join(".gitignore"), "# existing, no final newline").unwrap();

    let rule = IgnoreRule::File("dir/#odd [1].txt".into());
    let out = repo.add_ignore_rule(&rule, IgnoreTarget::Root).unwrap();
    assert!(out.added);
    assert_eq!(out.pattern, "/dir/#odd \\[1\\].txt");
    assert_same_file(&out.file, &p.join(".gitignore"));
    assert_eq!(
        fs::read(p.join(".gitignore")).unwrap(),
        b"# existing, no final newline\n/dir/#odd \\[1\\].txt\n"
    );
    let check = out.check.expect("now ignored");
    assert_eq!(check.source, ".gitignore");
    assert_eq!(check.line, 2);
    assert!(!check.negated());
    // git agrees, and status no longer lists it.
    git(p, &["check-ignore", "-q", "--", "dir/#odd [1].txt"]);
    let st = canopy_core::status::collect(repo.git()).unwrap();
    assert!(st.unstaged.iter().all(|e| e.path != "dir/#odd [1].txt"));

    // Adding it again writes nothing.
    let again = repo.add_ignore_rule(&rule, IgnoreTarget::Root).unwrap();
    assert!(!again.added);
    assert_eq!(
        fs::read_to_string(p.join(".gitignore"))
            .unwrap()
            .lines()
            .count(),
        2
    );
}

#[test]
fn nearest_gitignore_gets_a_pattern_relative_to_its_folder() {
    isolate_git!(nearest_gitignore_gets_a_pattern_relative_to_its_folder);
    let (dir, repo) = fixture();
    let p = dir.path();
    fs::create_dir_all(p.join("sub").join("deep")).unwrap();
    fs::write(p.join("sub").join(".gitignore"), "").unwrap();
    fs::write(p.join("sub").join("deep").join("x.log"), "x\n").unwrap();

    let file = IgnoreRule::File("sub/deep/x.log".into());
    let dest = repo
        .ignore_destination(IgnoreTarget::Nearest, file.path())
        .unwrap();
    assert_same_file(&dest.file, &p.join("sub").join(".gitignore"));
    assert_eq!(dest.base, "sub");
    let out = repo.add_ignore_rule(&file, IgnoreTarget::Nearest).unwrap();
    assert_eq!(out.pattern, "/deep/x.log");
    assert_eq!(out.check.unwrap().source, "sub/.gitignore");

    // Without a closer file, the root one.
    let top = IgnoreRule::Folder("other/".into());
    assert_same_file(
        &repo
            .ignore_destination(IgnoreTarget::Nearest, top.path())
            .unwrap()
            .file,
        &p.join(".gitignore"),
    );
}

#[test]
fn repository_exclude_and_global_files() {
    isolate_git!(repository_exclude_and_global_files);
    let (dir, repo) = fixture();
    let p = dir.path();
    fs::write(p.join("local.tmp"), "x\n").unwrap();
    let out = repo
        .add_ignore_rule(
            &IgnoreRule::Extension("local.tmp".into()),
            IgnoreTarget::RepositoryExclude,
        )
        .unwrap();
    assert_eq!(out.pattern, "*.tmp");
    let exclude = p.join(".git").join("info").join("exclude");
    assert_same_file(&out.file, &exclude);
    assert!(fs::read_to_string(&exclude).unwrap().ends_with("*.tmp\n"));
    assert!(out.check.unwrap().source.ends_with("info/exclude"));

    let global_dir = tempfile::tempdir().unwrap();
    let global = global_dir.path().join("ignore");
    git(
        p,
        &["config", "core.excludesFile", &global.to_string_lossy()],
    );
    fs::write(p.join("notes.swp"), "x\n").unwrap();
    let out = repo
        .add_ignore_rule(
            &IgnoreRule::Custom {
                pattern: "*.swp".into(),
                near: "notes.swp".into(),
            },
            IgnoreTarget::Global,
        )
        .unwrap();
    assert_same_file(&out.file, &global);
    assert_eq!(fs::read(&global).unwrap(), b"*.swp\n");
    assert!(out.check.is_some());
}

#[cfg(unix)]
#[test]
fn ignore_files_that_are_symlinks_are_refused() {
    isolate_git!(ignore_files_that_are_symlinks_are_refused);
    let (dir, repo) = fixture();
    let p = dir.path();
    let outside = tempfile::tempdir().unwrap();
    let victim = outside.path().join("bashrc");
    fs::write(&victim, "keep\n").unwrap();
    std::os::unix::fs::symlink(&victim, p.join(".gitignore")).unwrap();
    fs::write(p.join("x.txt"), "x\n").unwrap();

    for target in [IgnoreTarget::Root, IgnoreTarget::Nearest] {
        let err = repo
            .add_ignore_rule(&IgnoreRule::File("x.txt".into()), target)
            .expect_err("symlinked .gitignore");
        assert!(matches!(err, Error::UnsafePath { .. }), "{err:?}");
    }
    let exclude = p.join(".git").join("info").join("exclude");
    let _ = fs::remove_file(&exclude);
    std::os::unix::fs::symlink(&victim, &exclude).unwrap();
    assert!(matches!(
        repo.add_ignore_rule(
            &IgnoreRule::File("x.txt".into()),
            IgnoreTarget::RepositoryExclude
        ),
        Err(Error::UnsafePath { .. })
    ));
    // A folder reached through a link is refused too.
    std::os::unix::fs::symlink(outside.path(), p.join("linked")).unwrap();
    assert!(matches!(
        repo.add_ignore_rule(
            &IgnoreRule::File("linked/y.txt".into()),
            IgnoreTarget::Nearest
        ),
        Err(Error::UnsafePath { .. })
    ));
    assert_eq!(fs::read(&victim).unwrap(), b"keep\n");
}

#[test]
fn why_ignored_covers_tracked_files_and_negation() {
    isolate_git!(why_ignored_covers_tracked_files_and_negation);
    let (dir, repo) = fixture();
    let p = dir.path();
    assert_eq!(repo.why_ignored("a.txt").unwrap(), None);
    fs::write(p.join(".gitignore"), "*.txt\n!keep.txt\n").unwrap();
    // Tracked, yet a rule matches it.
    let m = repo.why_ignored("a.txt").unwrap().expect("matches");
    assert_eq!(
        (m.source.as_str(), m.line, m.pattern.as_str()),
        (".gitignore", 1, "*.txt")
    );
    let keep = repo.why_ignored("keep.txt").unwrap().expect("negation");
    assert!(keep.negated());
    assert_eq!(keep.line, 2);
    repo.why_ignored("../x").unwrap_err();
}

#[test]
fn stop_tracking_keeps_the_file() {
    isolate_git!(stop_tracking_keeps_the_file);
    let (dir, repo) = fixture();
    let p = dir.path();
    fs::create_dir_all(p.join("gen")).unwrap();
    fs::write(p.join("gen").join("out.bin"), "o\n").unwrap();
    // Both names are valid on Windows; as a glob, `[ab].txt` would also match a.txt.
    fs::write(p.join("[ab].txt"), "glob\n").unwrap();
    git(p, &["add", "--", "gen", ":(literal)[ab].txt"]);
    git(p, &["commit", "-q", "-m", "add generated"]);

    repo.stop_tracking("gen/").unwrap();
    // A literal name, not a glob: a.txt stays tracked.
    repo.stop_tracking("[ab].txt").unwrap();
    let tracked = git(p, &["ls-files"]);
    assert_eq!(tracked, "a.txt\n");
    assert!(p.join("gen").join("out.bin").exists());
    assert!(p.join("[ab].txt").exists());
}

#[test]
fn preview_reports_what_a_rule_would_change_without_writing() {
    isolate_git!(preview_reports_what_a_rule_would_change_without_writing);
    let (dir, repo) = fixture();
    let p = dir.path();
    fs::create_dir_all(p.join("sub").join("deep")).unwrap();
    fs::write(p.join("sub").join(".gitignore"), "keep.log\n").unwrap();
    let paths: Vec<String> = [
        "top.log",
        "sub/a.log",
        "sub/deep/b.log",
        "sub/c.txt",
        "a.txt",
    ]
    .into_iter()
    .map(String::from)
    .collect();

    let rule = IgnoreRule::Extension("sub/a.log".into());
    let nearest = repo
        .preview_ignore_rule(&rule, IgnoreTarget::Nearest, &paths)
        .unwrap();
    assert_eq!(nearest.ignored, ["sub/a.log", "sub/deep/b.log"]);
    let root = repo
        .preview_ignore_rule(&rule, IgnoreTarget::Root, &paths)
        .unwrap();
    assert_eq!(root.ignored, ["top.log", "sub/a.log", "sub/deep/b.log"]);

    let neg = IgnoreRule::Custom {
        pattern: "!keep.log".into(),
        near: "sub/keep.log".into(),
    };
    let un = repo
        .preview_ignore_rule(&neg, IgnoreTarget::Nearest, &["sub/keep.log".to_owned()])
        .unwrap();
    assert_eq!(un.unignored, ["sub/keep.log"]);

    // Nothing was written, and the repository's own handle has no extra rules.
    assert!(!p.join(".gitignore").exists());
    assert_eq!(
        fs::read_to_string(p.join("sub").join(".gitignore")).unwrap(),
        "keep.log\n"
    );
    assert!(!repo.git().is_path_ignored("top.log").unwrap());
}

#[test]
fn preview_of_a_negation_follows_git_for_case_and_unfinished_classes() {
    isolate_git!(preview_of_a_negation_follows_git_for_case_and_unfinished_classes);
    let (dir, repo) = fixture();
    let p = dir.path();
    fs::write(p.join(".gitignore"), "*.log\n").unwrap();
    git(p, &["config", "core.ignorecase", "true"]);
    let paths = ["keep.log".to_owned()];
    let preview = |pattern: &str| {
        let rule = IgnoreRule::Custom {
            pattern: pattern.into(),
            near: "keep.log".into(),
        };
        repo.preview_ignore_rule(&rule, IgnoreTarget::Root, &paths)
            .unwrap()
            .unignored
    };
    // With ignorecase, git matches `*.LOG` against keep.log, so the rule makes it visible.
    assert_eq!(preview("!*.LOG"), ["keep.log"]);
    // An unfinished class matches nothing in git, so the file stays ignored.
    assert_eq!(preview("!*.lo[g"), Vec::<String>::new());
}

/// `git check-ignore --stdin` answers while it still reads, so a preview of thousands of long
/// paths fills both pipes at once. Feeding it must not wait on the answer (issue #196).
#[test]
fn preview_of_thousands_of_long_paths_does_not_deadlock() {
    use std::sync::mpsc;
    use std::time::Duration;

    /// Far more than the pipe buffers hold (64 KiB on Linux) in each direction.
    const PATHS: usize = 4_000;
    /// Generous for a slow machine; a hung git never answers.
    const LIMIT: Duration = Duration::from_secs(60);
    isolate_git!(preview_of_thousands_of_long_paths_does_not_deadlock);

    let (_dir, repo) = fixture();
    let long = "x".repeat(150);
    let paths: Vec<String> = (0..PATHS)
        .map(|i| format!("dir{i}/{long}{i}.tmp"))
        .collect();
    let expected = paths.clone();
    let (tx, rx) = mpsc::channel();
    // Not joined: a deadlocked run must fail the test, not hang it.
    std::thread::spawn(move || {
        let rule = IgnoreRule::Extension("a.tmp".into());
        let _ = tx.send(repo.preview_ignore_rule(&rule, IgnoreTarget::Root, &paths));
    });
    let preview = rx
        .recv_timeout(LIMIT)
        .expect("git check-ignore answered within the limit")
        .unwrap();
    assert_eq!(preview.ignored, expected);
    assert_eq!(preview.unignored, Vec::<String>::new());
}

#[test]
fn ignore_case_setting_decides_duplicates() {
    isolate_git!(ignore_case_setting_decides_duplicates);
    let (dir, repo) = fixture();
    let p = dir.path();
    fs::write(p.join(".gitignore"), "/README.MD\n").unwrap();
    git(p, &["config", "core.ignorecase", "true"]);
    let out = repo
        .add_ignore_rule(&IgnoreRule::File("readme.md".into()), IgnoreTarget::Root)
        .unwrap();
    assert!(!out.added);
    git(p, &["config", "core.ignorecase", "false"]);
    let out = repo
        .add_ignore_rule(&IgnoreRule::File("readme.md".into()), IgnoreTarget::Root)
        .unwrap();
    assert!(out.added);
}

// --- Safe paths in existing readers ------------------------------------------------------------

#[cfg(unix)]
#[test]
fn conflict_view_refuses_a_path_through_a_symlink() {
    isolate_git!(conflict_view_refuses_a_path_through_a_symlink);
    let (dir, repo) = fixture();
    let p = dir.path();
    let outside = tempfile::tempdir().unwrap();
    fs::write(outside.path().join("secret"), "s\n").unwrap();
    std::os::unix::fs::symlink(outside.path(), p.join("out")).unwrap();
    assert!(matches!(
        repo.conflict_view("out/secret"),
        Err(Error::UnsafePath { .. })
    ));
    assert!(matches!(
        repo.conflict_view("../x"),
        Err(Error::UnsafePath { .. })
    ));
}

#[test]
fn preview_follows_gits_precedence() {
    isolate_git!(preview_follows_gits_precedence);
    let (dir, repo) = fixture();
    let p = dir.path();
    fs::create_dir_all(p.join("build")).unwrap();
    fs::write(p.join("build").join(".gitignore"), "!a.o\n").unwrap();
    fs::write(p.join(".gitignore"), "!keep.tmp\n").unwrap();
    let paths: Vec<String> = ["build/a.o", "b.o", "keep.tmp", "x.tmp"]
        .into_iter()
        .map(String::from)
        .collect();

    // A closer .gitignore's negation beats a root rule.
    let root = repo
        .preview_ignore_rule(
            &IgnoreRule::Extension("b.o".into()),
            IgnoreTarget::Root,
            &paths,
        )
        .unwrap();
    assert_eq!(root.ignored, ["b.o"]);
    // Every .gitignore beats the exclude file.
    let exclude = repo
        .preview_ignore_rule(
            &IgnoreRule::Extension("x.tmp".into()),
            IgnoreTarget::RepositoryExclude,
            &paths,
        )
        .unwrap();
    assert_eq!(exclude.ignored, ["x.tmp"]);

    // And the preview agrees with git after writing.
    repo.add_ignore_rule(&IgnoreRule::Extension("b.o".into()), IgnoreTarget::Root)
        .unwrap();
    assert!(repo.why_ignored("build/a.o").unwrap().unwrap().negated());
    assert!(!repo.why_ignored("b.o").unwrap().unwrap().negated());
}

#[test]
fn preview_of_a_root_negation_lists_the_file_it_makes_visible() {
    isolate_git!(preview_of_a_root_negation_lists_the_file_it_makes_visible);
    let (dir, repo) = fixture();
    let p = dir.path();
    fs::write(p.join(".gitignore"), "*.log\n").unwrap();
    let neg = IgnoreRule::Custom {
        pattern: "!keep.log".into(),
        near: ".gitignore".into(),
    };
    let paths = ["keep.log".to_owned(), "other.log".to_owned()];
    let preview = repo
        .preview_ignore_rule(&neg, IgnoreTarget::Root, &paths)
        .unwrap();
    assert_eq!(preview.unignored, ["keep.log"]);
    assert_eq!(preview.ignored, Vec::<String>::new());
}

#[test]
fn literal_negation_previews_agree_with_git_for_punctuation_and_case() {
    isolate_git!(literal_negation_previews_agree_with_git_for_punctuation_and_case);
    for (pattern, path, ignore_case) in [("!foo@", "foo@", false), ("!keep.log", "keep.LOG", true)]
    {
        let (dir, repo) = fixture();
        let p = dir.path();
        git(
            p,
            &[
                "config",
                "core.ignorecase",
                if ignore_case { "true" } else { "false" },
            ],
        );
        fs::write(p.join(".gitignore"), "*\n").unwrap();
        fs::write(p.join(path), "kept\n").unwrap();
        let rule = IgnoreRule::Custom {
            pattern: pattern.into(),
            near: ".gitignore".into(),
        };
        let preview = repo
            .preview_ignore_rule(&rule, IgnoreTarget::Root, &[path.into()])
            .unwrap();
        repo.add_ignore_rule(&rule, IgnoreTarget::Root).unwrap();
        assert!(
            repo.why_ignored(path)
                .unwrap()
                .is_some_and(|matched| matched.negated()),
            "git exposes {path}"
        );
        assert_eq!(
            preview.unignored,
            [path],
            "{pattern} must preview Git's outcome"
        );
    }
}

#[test]
fn negation_previews_preserve_gits_trailing_space_rules() {
    isolate_git!(negation_previews_preserve_gits_trailing_space_rules);
    for (pattern, included) in [("!foo ", false), ("!foo\\ ", true)] {
        let (dir, repo) = fixture();
        let p = dir.path();
        fs::write(p.join(".gitignore"), "*\n").unwrap();
        let rule = IgnoreRule::Custom {
            pattern: pattern.into(),
            near: ".gitignore".into(),
        };
        let preview = repo
            .preview_ignore_rule(&rule, IgnoreTarget::Root, &["foo ".into()])
            .unwrap();
        repo.add_ignore_rule(&rule, IgnoreTarget::Root).unwrap();
        assert_eq!(
            repo.why_ignored("foo ")
                .unwrap()
                .is_some_and(|matched| matched.negated()),
            included,
            "Git's trailing-space semantics: {pattern:?}"
        );
        assert_eq!(
            preview.unignored.contains(&"foo ".into()),
            included,
            "preview follows Git: {pattern:?}"
        );
    }
}

#[test]
fn preview_escapes_the_nearest_folder() {
    isolate_git!(preview_escapes_the_nearest_folder);
    let (dir, repo) = fixture();
    let p = dir.path();
    fs::create_dir_all(p.join("app[1]").join("x")).unwrap();
    fs::write(p.join("app[1]").join(".gitignore"), "").unwrap();
    let rule = IgnoreRule::Extension("app[1]/x/y.log".into());
    let preview = repo
        .preview_ignore_rule(&rule, IgnoreTarget::Nearest, &["app[1]/x/y.log".to_owned()])
        .unwrap();
    assert_eq!(preview.ignored, ["app[1]/x/y.log"]);
}

#[test]
fn ignore_rule_with_a_bad_path_writes_nothing() {
    isolate_git!(ignore_rule_with_a_bad_path_writes_nothing);
    let (dir, repo) = fixture();
    let p = dir.path();
    for near in ["", "../x", "."] {
        let rule = IgnoreRule::Custom {
            pattern: "*.zzz".into(),
            near: near.into(),
        };
        for target in [IgnoreTarget::Root, IgnoreTarget::RepositoryExclude] {
            assert!(repo.add_ignore_rule(&rule, target).is_err(), "{near:?}");
        }
    }
    assert!(!p.join(".gitignore").exists());
    let exclude =
        fs::read_to_string(p.join(".git").join("info").join("exclude")).unwrap_or_default();
    assert!(!exclude.contains("zzz"));
}

#[test]
fn stop_tracking_refuses_the_whole_tree() {
    isolate_git!(stop_tracking_refuses_the_whole_tree);
    let (dir, repo) = fixture();
    let p = dir.path();
    for root in [".", "./", ""] {
        assert!(repo.stop_tracking(root).is_err(), "{root:?}");
    }
    assert_eq!(git(p, &["ls-files"]), "a.txt\n");
}

#[test]
fn collapsed_folders_flag_repositories_inside() {
    isolate_git!(collapsed_folders_flag_repositories_inside);
    let (dir, repo) = fixture();
    let p = dir.path();
    write_files(p, "top/files", 4);
    nested_repository(p, "top/inner");
    let st = canopy_core::status::collect_with(repo.git(), 2).unwrap();
    let top: Vec<_> = st
        .untracked_dirs
        .iter()
        .map(|d| {
            (
                d.path.as_str(),
                d.files,
                d.repository,
                d.contains_repository,
            )
        })
        .collect();
    assert_eq!(top, [("top/", 4, false, true)]);

    let listing = repo.untracked_children("top").unwrap();
    let dirs: Vec<_> = listing
        .dirs
        .iter()
        .map(|d| (d.path.as_str(), d.files, d.repository))
        .collect();
    assert_eq!(dirs, [("top/files/", 4, false), ("top/inner/", 0, true)]);
    assert!(matches!(
        repo.untracked_children("top/inner"),
        Err(Error::Invalid(_))
    ));
}

/// Linux file systems accept names that are not UTF-8 (macOS and Windows do not).
#[cfg(target_os = "linux")]
#[test]
fn non_utf8_folders_are_listed_and_never_staged_as_gitlinks() {
    use std::ffi::OsStr;
    use std::os::unix::ffi::OsStrExt;
    isolate_git!(non_utf8_folders_are_listed_and_never_staged_as_gitlinks);

    let create_non_utf8_dir = |path: &Path| {
        fs::create_dir(path).unwrap_or_else(|error| {
            panic!(
                "cannot create non-UTF-8 test directory at {} (TMPDIR may be on NTFS or another filesystem that rejects this name): {error}",
                path.display()
            )
        });
    };
    let (dir, repo) = fixture();
    let p = dir.path();
    let odd = p.join(OsStr::from_bytes(b"odd\xffdir"));
    create_non_utf8_dir(&odd);
    fs::write(odd.join("f.txt"), "f\n").unwrap();

    // The folder's file is listed, not lost.
    let st = canopy_core::status::collect(repo.git()).unwrap();
    assert_eq!(st.unstaged.len(), 1, "{st:?}");
    assert!(st.unstaged[0].path.ends_with("/f.txt"));
    let st = canopy_core::status::collect_with(repo.git(), 0).unwrap();
    assert_eq!(st.untracked_dirs.len(), 1, "{st:?}");
    assert_eq!(st.untracked_dirs[0].files, 1);

    // A repository with such a name is found, and Stage all refuses rather than adding it.
    fs::remove_dir_all(&odd).unwrap();
    let nested = p.join(OsStr::from_bytes(b"repo\xff"));
    create_non_utf8_dir(&nested);
    git(&nested, &["init", "-q", "-b", "main"]);
    configure(&nested);
    commit_file(&nested, "inner.txt", "inner\n");
    let st = canopy_core::status::collect(repo.git()).unwrap();
    assert!(st.untracked_dirs.iter().any(|d| d.repository), "{st:?}");
    assert!(matches!(
        repo.stage_all_except_repositories(),
        Err(Error::Invalid(_))
    ));
    assert!(!git(p, &["ls-files", "-s"]).contains("160000"));
}

#[test]
fn local_image_sides_follow_worktree_index_head_and_renamed_commits() {
    isolate_git!(local_image_sides_follow_worktree_index_head_and_renamed_commits);

    let (dir, repo) = fixture();
    let root = dir.path();
    let png = include_bytes!("../../../assets/icon-64.png");
    let next = include_bytes!("../../../assets/icon-256.png");
    let bytes = |file: &[u8]| ImageSide::Bytes(file.to_vec());
    let both = |source, path, old| {
        repo.image_sides(source, path, old, MissingObjects::Fail)
            .unwrap()
            .unwrap()
    };
    let image = root.join("logo.png");
    fs::write(&image, png).unwrap();
    assert_eq!(
        both(DiffSource::Unstaged, "logo.png", None),
        ImageSides {
            old: ImageSide::Absent,
            new: bytes(png),
        }
    );
    git(root, &["add", "logo.png"]);
    assert_eq!(
        both(DiffSource::Staged, "logo.png", None),
        ImageSides {
            old: ImageSide::Absent,
            new: bytes(png),
        }
    );
    git(root, &["commit", "-qm", "Add logo"]);
    fs::write(&image, next).unwrap();
    assert_eq!(
        both(DiffSource::Unstaged, "logo.png", None),
        ImageSides {
            old: bytes(png),
            new: bytes(next),
        }
    );
    git(root, &["mv", "logo.png", "renamed.png"]);
    git(root, &["add", "renamed.png"]);
    assert_eq!(
        both(DiffSource::Staged, "renamed.png", Some("logo.png")),
        ImageSides {
            old: bytes(png),
            new: bytes(next),
        }
    );
    git(root, &["commit", "-qm", "Rename and update logo"]);
    let head = canopy_core::Oid::from_str(git(root, &["rev-parse", "HEAD"]).trim()).unwrap();
    assert_eq!(
        both(DiffSource::Commit(head), "renamed.png", Some("logo.png")),
        ImageSides {
            old: bytes(png),
            new: bytes(next),
        }
    );
    fs::remove_file(root.join("renamed.png")).unwrap();
    assert_eq!(
        both(DiffSource::Unstaged, "renamed.png", None),
        ImageSides {
            old: bytes(next),
            new: ImageSide::Absent,
        }
    );
}

#[test]
fn local_image_reads_bound_large_files_and_leave_lfs_to_its_pointer_diff() {
    isolate_git!(local_image_reads_bound_large_files_and_leave_lfs_to_its_pointer_diff);

    let (dir, repo) = fixture();
    let root = dir.path();
    let path = root.join("huge.png");
    fs::File::create(&path)
        .unwrap()
        .set_len(21 * 1024 * 1024)
        .unwrap();
    assert_eq!(
        repo.image_sides(DiffSource::Unstaged, "huge.png", None, MissingObjects::Fail)
            .unwrap()
            .unwrap()
            .new,
        ImageSide::TooLarge
    );
    git(root, &["add", "huge.png"]);
    assert_eq!(
        repo.image_sides(DiffSource::Staged, "huge.png", None, MissingObjects::Fail)
            .unwrap()
            .unwrap()
            .new,
        ImageSide::TooLarge
    );
    fs::write(root.join(".gitattributes"), "*.png filter=lfs\n").unwrap();
    assert!(
        repo.image_sides(DiffSource::Staged, "huge.png", None, MissingObjects::Fail)
            .unwrap()
            .is_none()
    );
}

#[cfg(unix)]
#[test]
fn local_image_reads_refuse_link_files_and_directories() {
    isolate_git!(local_image_reads_refuse_link_files_and_directories);

    let (dir, repo) = fixture();
    let root = dir.path();
    let outside = tempfile::tempdir().unwrap();
    let image = outside.path().join("external.png");
    fs::write(&image, include_bytes!("../../../assets/icon-64.png")).unwrap();
    std::os::unix::fs::symlink(image, root.join("link.png")).unwrap();
    std::os::unix::fs::symlink(outside.path(), root.join("external")).unwrap();
    // A link is never followed: its own diff shows where it points.
    assert_eq!(
        repo.image_sides(DiffSource::Unstaged, "link.png", None, MissingObjects::Fail)
            .unwrap(),
        None
    );
    assert_eq!(
        repo.image_sides(
            DiffSource::Unstaged,
            "external/external.png",
            None,
            MissingObjects::Fail
        )
        .unwrap()
        .unwrap()
        .new,
        ImageSide::Unreadable
    );
    git(root, &["add", "link.png"]);
    assert_eq!(
        repo.image_sides(DiffSource::Staged, "link.png", None, MissingObjects::Fail)
            .unwrap(),
        None
    );
    let diff = repo
        .file_diff(
            &DiffSource::Staged,
            "link.png",
            None,
            3,
            canopy_core::Whitespace::default(),
            MissingObjects::Fail,
        )
        .unwrap();
    assert!(format!("{diff:?}").contains("external.png"), "{diff:?}");
}

/// `git add -N` records an image Git does not have yet: the old side is absent, as `git diff`
/// shows a new file.
#[test]
fn an_intent_to_add_image_has_no_old_side() {
    isolate_git!(an_intent_to_add_image_has_no_old_side);

    let (dir, repo) = fixture();
    fs::write(
        dir.path().join("new.png"),
        include_bytes!("../../../assets/icon-64.png"),
    )
    .unwrap();
    git(dir.path(), &["add", "-N", "new.png"]);
    let sides = repo
        .image_sides(DiffSource::Unstaged, "new.png", None, MissingObjects::Fail)
        .unwrap()
        .unwrap();
    assert_eq!(sides.old, ImageSide::Absent);
    assert!(matches!(sides.new, ImageSide::Bytes(_)));
}
