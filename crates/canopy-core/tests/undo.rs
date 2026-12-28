//! Undoing an operation, against throwaway repositories, with `git` as the judge of what the
//! repository looks like before and after.

#![expect(
    clippy::expect_used,
    reason = "helpers outside #[test] functions may panic too: that is a failed test"
)]

mod support;

use std::fs;
use std::path::Path;
use std::process::Command;

use support::isolate_git;

use canopy_core::undo::{Change, MoveKind, UndoStep};
use canopy_core::{GitOptions, MergeMode, Oid, PullStrategy, Repo, RepoState, ResetMode};

#[expect(
    clippy::disallowed_methods,
    reason = "tests drive git directly to build and check repositories"
)]
fn git(dir: &Path, args: &[&str]) -> String {
    let out = Command::new("git")
        .current_dir(dir)
        .args(args)
        .output()
        .expect("git runs");
    assert!(
        out.status.success(),
        "git {args:?}: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    String::from_utf8_lossy(&out.stdout).into_owned()
}

fn write(dir: &Path, file: &str, text: &str) {
    fs::write(dir.join(file), text).expect("write");
}

fn read(dir: &Path, file: &str) -> String {
    fs::read_to_string(dir.join(file)).expect("read")
}

fn commit(dir: &Path, file: &str, text: &str, message: &str) {
    write(dir, file, text);
    git(dir, &["add", "--", file]);
    git(dir, &["commit", "-q", "-m", message]);
}

fn oid(dir: &Path, rev: &str) -> Oid {
    let id = git(dir, &["rev-parse", "--verify", rev]);
    id.trim().parse().expect("an object ID")
}

/// `main` two commits past `topic`'s start and one behind `origin/main`; `side` for a merge that
/// never conflicts; an annotated and a lightweight tag; a stash.
fn fixture() -> (tempfile::TempDir, Repo) {
    let root = tempfile::tempdir().expect("tempdir");
    let dir = root.path().join("work");
    fs::create_dir(&dir).expect("folder");
    git(&dir, &["init", "-q", "-b", "main"]);
    for (key, value) in [
        ("user.name", "Ada Lovelace"),
        ("user.email", "ada@example.com"),
        ("commit.gpgsign", "false"),
        ("tag.gpgsign", "false"),
        ("core.autocrlf", "false"),
    ] {
        git(&dir, &["config", key, value]);
    }
    commit(&dir, "a.txt", "one\n", "first");
    git(&dir, &["branch", "side"]);
    git(&dir, &["switch", "-q", "-c", "topic"]);
    commit(&dir, "topic.txt", "topic\n", "add topic");
    git(&dir, &["switch", "-q", "side"]);
    commit(&dir, "side.txt", "side\n", "add side");
    git(&dir, &["switch", "-q", "main"]);
    commit(&dir, "b.txt", "two\n", "second");
    commit(&dir, "a.txt", "three\n", "third");
    git(&dir, &["tag", "light", "topic"]);
    git(&dir, &["tag", "-a", "noted", "-m", "A note", "side"]);
    // The remote has one commit more.
    commit(&dir, "remote.txt", "remote\n", "from the remote");
    git(
        root.path(),
        &["clone", "-q", "--bare", "work", "origin.git"],
    );
    git(&dir, &["reset", "-q", "--hard", "HEAD~1"]);
    git(&dir, &["remote", "add", "origin", "../origin.git"]);
    git(&dir, &["fetch", "-q", "origin"]);
    git(&dir, &["branch", "-q", "-u", "origin/main"]);
    write(&dir, "a.txt", "stashed\n");
    git(&dir, &["stash", "push", "-q", "-m", "half done"]);
    let repo = Repo::open(&dir).expect("open");
    repo.set_options(GitOptions {
        follow_config: false,
        ..GitOptions::default()
    });
    (root, repo)
}

/// Everything an undo should bring back: `HEAD`, every ref with its object, the stashes, the
/// index and the files.
fn state(dir: &Path) -> String {
    let head = git(dir, &["rev-parse", "--symbolic-full-name", "HEAD"]);
    let parts = [
        &["rev-parse", "HEAD"][..],
        &["for-each-ref", "--format=%(refname) %(objectname)"],
        &["stash", "list", "--format=%H %gs"],
        &["ls-files", "--stage"],
        &["status", "--porcelain"],
    ];
    let mut all = head;
    for args in parts {
        all.push_str(&git(dir, args));
    }
    all
}

/// Runs `change` and returns how to undo it.
fn run(repo: &Repo, change: Change, operation: impl FnOnce(&Repo)) -> Option<UndoStep> {
    let before = repo.before(change).expect("a state to go back to");
    operation(repo);
    repo.undo_step(&before)
}

struct Case {
    name: &'static str,
    /// What to run before the operation.
    setup: fn(&Path),
    change: fn(&Path) -> Change,
    operation: fn(&Repo),
    /// A change from outside that moves what the undo is about.
    outside: &'static [&'static str],
    /// What stays different after the undo, as [`state`] shows it: `(undone, before)`.
    leaves: fn(&str) -> String,
}

fn nothing(_: &Path) {}

fn all_of(state: &str) -> String {
    state.to_owned()
}

/// Without the branch a checkout created and the ref a request was fetched to: both stay.
fn without_new_branch(state: &str) -> String {
    let lines = state
        .lines()
        .filter(|l| !l.contains("refs/heads/fresh") && !l.starts_with("refs/canopy/"));
    lines.collect::<Vec<_>>().join("\n")
}

/// The commits an undone commit held stay staged.
fn refs_only(state: &str) -> String {
    let lines = state.lines().filter(|l| l.starts_with("refs/"));
    lines.collect::<Vec<_>>().join("\n")
}

/// Each case: refused while an operation is in progress, then undone to the state before; and
/// refused once something else moved the ref.
fn check(cases: &[Case]) {
    for case in cases {
        let name = case.name;
        let (_root, repo) = fixture();
        let dir = repo.workdir();
        (case.setup)(dir);
        let before = state(dir);
        let step = run(&repo, (case.change)(dir), case.operation).expect(name);
        assert_ne!(
            state(dir),
            before,
            "{name}: the operation changed something"
        );
        let snapshot = repo.snapshot(10).expect("snapshot");
        assert!(step.still_applies(&snapshot), "{name}");

        // As a merge that stopped leaves it: a real one refuses what some cases have staged.
        let merge_head = dir.join(".git/MERGE_HEAD");
        fs::write(&merge_head, format!("{}\n", oid(dir, "refs/heads/side"))).expect("write");
        let merging = state(dir);
        let refused = repo.undo(&step).expect_err("an operation is in progress");
        assert!(
            refused.to_string().contains("Merging is in progress"),
            "{name}: {refused}"
        );
        assert_eq!(state(dir), merging, "{name}: the refusal changed nothing");
        fs::remove_file(&merge_head).expect("the merge ends");

        repo.undo(&step).expect(name);
        assert_eq!(
            (case.leaves)(&state(dir)),
            (case.leaves)(&before),
            "{name}: back as it was"
        );
        let snapshot = repo.snapshot(10).expect("snapshot");
        assert!(!step.still_applies(&snapshot), "{name}: it is undone");
        repo.undo(&step).expect_err("nothing is undone twice");

        let (_root, repo) = fixture();
        let dir = repo.workdir();
        (case.setup)(dir);
        let step = run(&repo, (case.change)(dir), case.operation).expect("can be undone");
        git(dir, case.outside);
        let moved = state(dir);
        let refused = repo.undo(&step).expect_err("the ref moved");
        assert!(
            refused.to_string().contains("Nothing was undone."),
            "{name}: {refused}"
        );
        assert_eq!(state(dir), moved, "{name}: the refusal changed nothing");
        // A tag's object is not in the snapshot.
        if !matches!(step, UndoStep::DeleteTag { .. }) {
            let snapshot = repo.snapshot(10).expect("snapshot");
            assert!(!step.still_applies(&snapshot), "{name}: it is dropped");
        }
    }
}

const COMMITTED_OUTSIDE: &[&str] = &["commit", "-q", "--allow-empty", "-m", "outside"];

fn stage_a_file(dir: &Path) {
    write(dir, "new.txt", "new\n");
    git(dir, &["add", "new.txt"]);
}

#[test]
fn commits_and_resets_are_undone() {
    isolate_git!(commits_and_resets_are_undone);
    check(&[
        Case {
            name: "commit",
            setup: stage_a_file,
            change: |_| Change::Commit,
            operation: |repo| {
                repo.commit("add new", false, false).expect("commit");
            },
            outside: COMMITTED_OUTSIDE,
            // Exactly: the new file is staged again.
            leaves: all_of,
        },
        Case {
            name: "amend",
            setup: stage_a_file,
            change: |_| Change::Commit,
            operation: |repo| {
                repo.commit("third, again", true, false).expect("amend");
            },
            outside: COMMITTED_OUTSIDE,
            leaves: all_of,
        },
        Case {
            name: "soft reset",
            setup: nothing,
            change: |_| Change::Reset(ResetMode::Soft),
            operation: |repo| {
                let to = oid(repo.workdir(), "HEAD~1");
                repo.reset(to, ResetMode::Soft).expect("reset");
            },
            outside: COMMITTED_OUTSIDE,
            leaves: all_of,
        },
        Case {
            name: "mixed reset",
            setup: nothing,
            change: |_| Change::Reset(ResetMode::Mixed),
            operation: |repo| {
                let to = oid(repo.workdir(), "HEAD~2");
                repo.reset(to, ResetMode::Mixed).expect("reset");
            },
            outside: COMMITTED_OUTSIDE,
            leaves: all_of,
        },
        Case {
            name: "hard reset",
            setup: nothing,
            change: |_| Change::Reset(ResetMode::Hard),
            operation: |repo| {
                let to = oid(repo.workdir(), "HEAD~2");
                repo.reset(to, ResetMode::Hard).expect("reset");
            },
            outside: COMMITTED_OUTSIDE,
            leaves: all_of,
        },
    ]);
}

#[test]
fn integrations_are_undone() {
    isolate_git!(integrations_are_undone);
    check(&[
        Case {
            name: "merge",
            setup: nothing,
            change: |_| Change::Integrate,
            operation: |repo| drop(repo.merge("topic", MergeMode::Default).expect("merge")),
            outside: COMMITTED_OUTSIDE,
            leaves: all_of,
        },
        Case {
            name: "fast-forward pull",
            setup: nothing,
            change: |_| Change::Integrate,
            operation: |repo| {
                drop(
                    repo.pull(PullStrategy::FastForwardOnly, |_| ())
                        .expect("pull"),
                );
            },
            outside: COMMITTED_OUTSIDE,
            leaves: all_of,
        },
        Case {
            name: "merging pull",
            setup: |dir| commit(dir, "mine.txt", "mine\n", "mine"),
            change: |_| Change::Integrate,
            operation: |repo| drop(repo.pull(PullStrategy::Merge, |_| ()).expect("pull")),
            outside: COMMITTED_OUTSIDE,
            leaves: all_of,
        },
        Case {
            name: "rebase",
            setup: nothing,
            change: |_| Change::Integrate,
            operation: |repo| drop(repo.rebase("topic").expect("rebase")),
            outside: COMMITTED_OUTSIDE,
            leaves: all_of,
        },
        Case {
            name: "cherry-pick",
            setup: nothing,
            change: |_| Change::Integrate,
            operation: |repo| {
                drop(
                    repo.cherry_pick(oid(repo.workdir(), "topic"))
                        .expect("pick"),
                );
            },
            outside: COMMITTED_OUTSIDE,
            leaves: all_of,
        },
        Case {
            name: "revert",
            setup: nothing,
            change: |_| Change::Integrate,
            operation: |repo| drop(repo.revert(oid(repo.workdir(), "HEAD")).expect("revert")),
            outside: COMMITTED_OUTSIDE,
            leaves: all_of,
        },
        Case {
            name: "patches",
            setup: nothing,
            change: |_| Change::Integrate,
            operation: |repo| {
                let out = repo.workdir().parent().expect("root").join("patches");
                let topic = oid(repo.workdir(), "topic");
                let files = repo.export_patches(&[topic], &out).expect("export");
                repo.apply_patches(&files).expect("apply");
            },
            outside: COMMITTED_OUTSIDE,
            leaves: all_of,
        },
    ]);
}

#[test]
fn checkouts_are_undone() {
    isolate_git!(checkouts_are_undone);
    check(&[
        Case {
            name: "checkout",
            setup: nothing,
            change: |_| Change::Switch,
            operation: |repo| repo.checkout_branch("topic").expect("checkout"),
            outside: COMMITTED_OUTSIDE,
            leaves: all_of,
        },
        Case {
            name: "checkout from a detached HEAD",
            setup: |dir| drop(git(dir, &["switch", "-q", "--detach", "HEAD~1"])),
            change: |_| Change::Switch,
            operation: |repo| repo.checkout_branch("main").expect("checkout"),
            outside: COMMITTED_OUTSIDE,
            leaves: all_of,
        },
        Case {
            name: "detached checkout",
            setup: nothing,
            change: |_| Change::Switch,
            operation: |repo| {
                let to = oid(repo.workdir(), "topic");
                repo.checkout_detached(to).expect("checkout");
            },
            outside: COMMITTED_OUTSIDE,
            leaves: all_of,
        },
        Case {
            name: "remote branch",
            setup: |dir| {
                git(dir, &["push", "-q", "origin", "topic:fresh"]);
            },
            change: |_| Change::Switch,
            operation: |repo| {
                repo.checkout_remote_branch("origin", "fresh")
                    .expect("checkout");
            },
            outside: COMMITTED_OUTSIDE,
            leaves: without_new_branch,
        },
        Case {
            name: "new branch, checked out",
            setup: nothing,
            change: |_| Change::Switch,
            operation: |repo| {
                repo.create_branch("fresh", Some("topic"), true)
                    .expect("branch");
            },
            outside: COMMITTED_OUTSIDE,
            leaves: without_new_branch,
        },
        Case {
            name: "request",
            setup: |dir| {
                git(dir, &["push", "-q", "origin", "topic:refs/pull/7/head"]);
            },
            change: |_| Change::Switch,
            operation: |repo| {
                repo.checkout_request("origin", "refs/pull/7/head", "fresh", |_| ())
                    .expect("checkout");
            },
            outside: COMMITTED_OUTSIDE,
            leaves: without_new_branch,
        },
    ]);
}

#[test]
fn branches_and_tags_are_undone() {
    isolate_git!(branches_and_tags_are_undone);
    let moved: &[&str] = &["branch", "-f", "fresh", "main"];
    check(&[
        Case {
            name: "new branch",
            setup: nothing,
            change: |_| Change::CreateBranch("fresh".into()),
            // On a commit `main` does not have: `git branch -d` alone would refuse it.
            operation: |repo| {
                repo.create_branch("fresh", Some("topic"), false)
                    .expect("branch");
            },
            outside: moved,
            leaves: all_of,
        },
        Case {
            name: "branch deletion",
            setup: |dir| drop(git(dir, &["branch", "fresh", "main~1"])),
            change: |_| Change::DeleteBranch("fresh".into()),
            operation: |repo| repo.delete_merged_branch("fresh").expect("delete"),
            outside: moved,
            leaves: all_of,
        },
        Case {
            name: "forced branch deletion",
            setup: nothing,
            change: |_| Change::DeleteBranch("topic".into()),
            operation: |repo| repo.force_delete_branch("topic").expect("delete"),
            outside: &["branch", "topic", "main"],
            leaves: all_of,
        },
        Case {
            name: "rename",
            setup: |dir| drop(git(dir, &["branch", "old", "topic"])),
            change: |_| Change::RenameBranch {
                old: "old".into(),
                new: "fresh".into(),
            },
            operation: |repo| repo.rename_branch("old", "fresh").expect("rename"),
            outside: moved,
            leaves: all_of,
        },
        Case {
            name: "new tag",
            setup: nothing,
            change: |_| Change::CreateTag("v1".into()),
            operation: |repo| {
                let at = oid(repo.workdir(), "main");
                repo.create_tag("v1", at, None).expect("tag");
            },
            outside: &["tag", "-f", "v1", "topic"],
            leaves: all_of,
        },
        Case {
            name: "new annotated tag",
            setup: nothing,
            change: |_| Change::CreateTag("v1".into()),
            operation: |repo| {
                let at = oid(repo.workdir(), "main");
                repo.create_tag("v1", at, Some("One")).expect("tag");
            },
            outside: &["tag", "-f", "v1", "main"],
            leaves: all_of,
        },
        Case {
            name: "tag deletion",
            setup: nothing,
            change: |_| Change::DeleteTag("light".into()),
            operation: |repo| repo.delete_tag("light").expect("delete"),
            outside: &["tag", "light", "main"],
            leaves: all_of,
        },
        Case {
            name: "annotated tag deletion",
            // Git would sign a tag it makes itself.
            setup: |dir| drop(git(dir, &["config", "tag.gpgsign", "true"])),
            change: |_| Change::DeleteTag("noted".into()),
            operation: |repo| repo.delete_tag("noted").expect("delete"),
            outside: &["-c", "tag.gpgsign=false", "tag", "noted", "main"],
            leaves: all_of,
        },
    ]);
}

/// A dropped stash comes back with its message, once.
#[test]
fn a_dropped_stash_is_put_back() {
    isolate_git!(a_dropped_stash_is_put_back);
    let (_root, repo) = fixture();
    let dir = repo.workdir();
    let stash = oid(dir, "stash@{0}");
    let before = state(dir);
    let step = run(&repo, Change::DropStash(stash), |repo| {
        repo.stash_drop_commit(stash).expect("drop");
    })
    .expect("can be undone");
    assert_ne!(state(dir), before);
    assert!(step.still_applies(&repo.snapshot(10).expect("snapshot")));
    git(dir, &["merge", "-q", "--no-ff", "--no-commit", "side"]);
    repo.undo(&step).expect_err("a merge is in progress");
    git(dir, &["merge", "--abort"]);
    repo.undo(&step).expect("undo");
    assert_eq!(state(dir), before);
    assert!(!step.still_applies(&repo.snapshot(10).expect("snapshot")));
    let twice = repo.undo(&step).expect_err("it is in the list");
    assert!(twice.to_string().contains("in the list again"), "{twice}");
    assert_eq!(state(dir), before);
}

/// What was changed and never committed is still there after an undo that moves files, and one
/// that would overwrite it is refused in git's words.
#[test]
fn uncommitted_changes_survive_an_undo() {
    isolate_git!(uncommitted_changes_survive_an_undo);
    let (_root, repo) = fixture();
    let dir = repo.workdir();
    let start = oid(dir, "HEAD");
    let step = run(&repo, Change::Integrate, |repo| {
        repo.merge("topic", MergeMode::Default).expect("merge");
    })
    .expect("can be undone");
    let merged = oid(dir, "HEAD");

    // In a file the merge brought in: git refuses.
    write(dir, "topic.txt", "mine\n");
    let refused = repo
        .undo(&step)
        .expect_err("topic.txt would be overwritten");
    assert!(refused.to_string().contains("topic.txt"), "{refused}");
    assert_eq!(oid(dir, "HEAD"), merged);
    assert_eq!(read(dir, "topic.txt"), "mine\n");
    git(dir, &["restore", "topic.txt"]);

    // Staged, then changed again: the reset would lose the staged version.
    write(dir, "b.txt", "staged\n");
    git(dir, &["add", "b.txt"]);
    write(dir, "b.txt", "changed again\n");
    let index = git(dir, &["ls-files", "--stage"]);
    let refused = repo.undo(&step).expect_err("b.txt is partly staged");
    assert!(
        refused
            .to_string()
            .contains("b.txt is staged and has changed"),
        "{refused}"
    );
    assert_eq!(git(dir, &["ls-files", "--stage"]), index);
    git(dir, &["add", "b.txt"]);

    // Staged, unstaged and untracked changes to other files stay in the files.
    write(dir, "a.txt", "unstaged\n");
    write(dir, "untracked.txt", "untracked\n");
    repo.undo(&step).expect("undo");
    assert_eq!(oid(dir, "HEAD"), start);
    assert_eq!(read(dir, "a.txt"), "unstaged\n");
    assert_eq!(read(dir, "b.txt"), "changed again\n");
    assert_eq!(read(dir, "untracked.txt"), "untracked\n");
    assert!(!dir.join("topic.txt").exists());
}

/// A file the undone merge deleted, written again meanwhile and not tracked.
#[test]
fn an_untracked_file_in_the_way_stops_an_undo() {
    isolate_git!(an_untracked_file_in_the_way_stops_an_undo);
    let (_root, repo) = fixture();
    let dir = repo.workdir();
    git(dir, &["switch", "-q", "topic"]);
    git(dir, &["rm", "-q", "a.txt"]);
    git(dir, &["commit", "-q", "-m", "remove a"]);
    git(dir, &["switch", "-q", "side"]);
    let step = run(&repo, Change::Integrate, |repo| {
        repo.merge("topic", MergeMode::Default).expect("merge");
    })
    .expect("can be undone");
    write(dir, "a.txt", "written again\n");
    let refused = repo.undo(&step).expect_err("a.txt is in the way");
    assert!(refused.to_string().contains("a.txt"), "{refused}");
    assert_eq!(read(dir, "a.txt"), "written again\n");
}

/// A checkout goes back with the uncommitted changes it carried.
#[test]
fn a_checkout_is_undone_with_uncommitted_changes() {
    isolate_git!(a_checkout_is_undone_with_uncommitted_changes);
    let (_root, repo) = fixture();
    let dir = repo.workdir();
    let step = run(&repo, Change::Switch, |repo| {
        repo.checkout_branch("topic").expect("checkout");
    })
    .expect("can be undone");
    write(dir, "untracked.txt", "untracked\n");
    write(dir, "topic.txt", "edited\n");
    let refused = repo.undo(&step).expect_err("main has no topic.txt");
    assert!(refused.to_string().contains("topic.txt"), "{refused}");
    assert_eq!(read(dir, "topic.txt"), "edited\n");
    git(dir, &["restore", "topic.txt"]);
    repo.undo(&step).expect("undo");
    assert_eq!(repo.head().expect("head").branch.as_deref(), Some("main"));
    assert_eq!(read(dir, "untracked.txt"), "untracked\n");
}

/// `other` has a commit that applies and one that conflicts with `main`.
fn conflicting() -> (tempfile::TempDir, Repo) {
    let (root, repo) = fixture();
    let dir = repo.workdir();
    git(dir, &["switch", "-q", "-c", "other", "topic"]);
    commit(dir, "a.txt", "other\n", "conflicts");
    git(dir, &["switch", "-q", "main"]);
    (root, repo)
}

/// A merge, rebase or patch series that stopped on conflicts is undone as a whole once it is
/// finished, however far git had moved before it stopped.
#[test]
fn an_operation_finished_after_conflicts_is_undone_as_a_whole() {
    isolate_git!(an_operation_finished_after_conflicts_is_undone_as_a_whole);
    let resolve = |dir: &Path| {
        write(dir, "a.txt", "resolved\n");
        git(dir, &["add", "a.txt"]);
    };

    // A merge ends with a commit.
    let (_root, repo) = conflicting();
    let dir = repo.workdir();
    let before = state(dir);
    assert_eq!(
        run(&repo, Change::Integrate, |repo| {
            repo.merge("other", MergeMode::Default)
                .expect_err("conflict");
        }),
        None,
        "nothing to undo while it is in progress"
    );
    resolve(dir);
    let step = run(&repo, Change::Commit, |repo| {
        repo.commit("Merge other", false, false).expect("commit");
    })
    .expect("can be undone");
    assert!(
        matches!(
            step,
            UndoStep::Move {
                kind: MoveKind::Keep,
                ..
            }
        ),
        "{step:?}"
    );
    repo.undo(&step).expect("undo");
    assert_eq!(state(dir), before, "merge");

    // A rebase detaches HEAD and had moved it past the first commit.
    let (_root, repo) = conflicting();
    let dir = repo.workdir();
    git(dir, &["switch", "-q", "other"]);
    let before = state(dir);
    assert_eq!(
        run(&repo, Change::Integrate, |repo| {
            repo.rebase("main").expect_err("conflict");
        }),
        None
    );
    resolve(dir);
    let step = run(&repo, Change::Integrate, |repo| {
        repo.continue_or_abort(RepoState::Rebase, false)
            .expect("continue");
    })
    .expect("can be undone");
    repo.undo(&step).expect("undo");
    assert_eq!(state(dir), before, "rebase");

    // A patch series had committed its first patch.
    let (_root, repo) = conflicting();
    let dir = repo.workdir();
    let before = state(dir);
    let out = dir.parent().expect("root").join("patches");
    let series = [oid(dir, "topic"), oid(dir, "other")];
    let files = repo.export_patches(&series, &out).expect("export");
    assert_eq!(
        run(&repo, Change::Integrate, |repo| {
            repo.apply_patches(&files).expect_err("conflict");
        }),
        None
    );
    assert_ne!(state(dir), before);
    resolve(dir);
    let step = run(&repo, Change::Integrate, |repo| {
        repo.continue_or_abort(RepoState::ApplyMailbox, false)
            .expect("continue");
    })
    .expect("can be undone");
    repo.undo(&step).expect("undo");
    assert_eq!(state(dir), before, "patches");
}

/// Operations that leave nothing to go back to offer no undo.
#[test]
fn what_changed_nothing_or_has_no_before_is_not_undone() {
    isolate_git!(what_changed_nothing_or_has_no_before_is_not_undone);
    let (_root, repo) = fixture();
    let head = oid(repo.workdir(), "HEAD");
    let up_to_date = run(&repo, Change::Integrate, |repo| {
        repo.merge("HEAD~1", MergeMode::Default).expect("merge");
    });
    assert_eq!(up_to_date, None);
    let squash = run(&repo, Change::Integrate, |repo| {
        repo.merge("side", MergeMode::Squash).expect("merge");
    });
    assert_eq!(squash, None, "a squash only stages");
    let in_place = run(&repo, Change::Reset(ResetMode::Hard), |repo| {
        repo.reset(head, ResetMode::Hard).expect("reset");
    });
    assert_eq!(in_place, None);
    let same = run(&repo, Change::Switch, |repo| {
        repo.checkout_branch("main").expect("checkout");
    });
    assert_eq!(same, None);

    // The first commit of a branch has no parent to go back to.
    let dir = tempfile::tempdir().expect("tempdir");
    git(dir.path(), &["init", "-q", "-b", "main"]);
    for (key, value) in [("user.name", "Ada"), ("user.email", "ada@example.com")] {
        git(dir.path(), &["config", key, value]);
    }
    stage_a_file(dir.path());
    let repo = Repo::open(dir.path()).expect("open");
    let first = run(&repo, Change::Commit, |repo| {
        repo.commit("first", false, false).expect("commit");
    });
    assert_eq!(first, None);
}

/// A detached `HEAD` moves back too, and only while it is still detached there.
#[test]
fn a_commit_on_a_detached_head_is_undone() {
    isolate_git!(a_commit_on_a_detached_head_is_undone);
    let (_root, repo) = fixture();
    let dir = repo.workdir();
    git(dir, &["switch", "-q", "--detach"]);
    let refs = refs_only(&state(dir));
    let start = oid(dir, "HEAD");
    stage_a_file(dir);
    let step = run(&repo, Change::Commit, |repo| {
        repo.commit("add new", false, false).expect("commit");
    })
    .expect("can be undone");
    git(dir, &["switch", "-q", "-c", "kept"]);
    let refused = repo.undo(&step).expect_err("a branch is checked out");
    assert!(refused.to_string().contains("HEAD"), "{refused}");
    git(dir, &["switch", "-q", "--detach"]);
    git(dir, &["branch", "-D", "kept"]);
    repo.undo(&step).expect("undo");
    assert_eq!(oid(dir, "HEAD"), start);
    assert_eq!(refs_only(&state(dir)), refs);
    assert_eq!(git(dir, &["status", "--porcelain"]), "A  new.txt\n");
}
