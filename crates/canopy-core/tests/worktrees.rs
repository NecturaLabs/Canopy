//! Removing linked working folders and forgetting the ones that are gone (#90): what a removal
//! would delete, the checks repeated right before git runs, and the missing and locked states,
//! each compared with the `git` command line on a temporary repository.

#![expect(
    clippy::expect_used,
    reason = "helpers outside #[test] functions may panic too: that is a failed test"
)]

mod support;

use std::fs;
#[cfg(unix)]
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::Command;

use support::isolate_git;

use canopy_core::{OpenFolder, Repo, WorktreeInfo, WorktreeState};

#[expect(
    clippy::disallowed_methods,
    reason = "tests drive git directly to build and check repositories"
)]
fn git_output(dir: &Path, args: &[&str]) -> std::process::Output {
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

fn git(dir: &Path, args: &[&str]) -> String {
    let out = git_output(dir, args);
    assert!(
        out.status.success(),
        "git {args:?}: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    String::from_utf8_lossy(&out.stdout).into_owned()
}

struct Fixture {
    _root: tempfile::TempDir,
    main: PathBuf,
    /// Where linked folders go.
    beside: PathBuf,
    repo: Repo,
}

/// A repository with one commit and a `.gitignore` for `*.log` and `build/`.
fn fixture() -> Fixture {
    let root = tempfile::tempdir().expect("tempdir");
    let main = root.path().join("main");
    let beside = root.path().join("linked");
    fs::create_dir_all(&main).expect("folder");
    fs::create_dir_all(&beside).expect("folder");
    git(&main, &["init", "-q", "-b", "main"]);
    git(&main, &["config", "commit.gpgsign", "false"]);
    git(&main, &["config", "core.autocrlf", "false"]);
    fs::write(main.join("a.txt"), "one\n").expect("file");
    fs::write(main.join(".gitignore"), "*.log\nbuild/\n").expect("file");
    git(&main, &["add", "."]);
    git(&main, &["commit", "-q", "-m", "base"]);
    let repo = Repo::open(&main).expect("open");
    Fixture {
        _root: root,
        main,
        beside,
        repo,
    }
}

impl Fixture {
    /// A linked folder on a new branch `name`, in the shared parent folder.
    fn linked(&self, name: &str) -> PathBuf {
        let at = self.beside.join(name);
        git(
            &self.main,
            &["worktree", "add", "-q", "-b", name, &at.to_string_lossy()],
        );
        at
    }

    fn info(&self, folder: &Path) -> WorktreeInfo {
        let want = fs::canonicalize(folder).unwrap_or_else(|_| folder.to_path_buf());
        self.repo
            .worktrees()
            .into_iter()
            .find(|w| fs::canonicalize(&w.path).unwrap_or_else(|_| w.path.clone()) == want)
            .expect("the folder is listed")
    }

    /// `git worktree list --porcelain`, with `/` in every path whatever the platform.
    fn registered(&self) -> String {
        git(&self.main, &["worktree", "list", "--porcelain"]).replace('\\', "/")
    }

    /// Whether git lists `folder` as a working folder of this repository.
    fn is_registered(&self, folder: &Path) -> bool {
        let want = resolved(folder);
        git(&self.main, &["worktree", "list", "--porcelain"])
            .lines()
            .filter_map(|line| line.strip_prefix("worktree "))
            .any(|listed| resolved(Path::new(listed)) == want)
    }
}

/// `path` with its longest existing ancestor resolved by the file system and the rest appended as
/// written, so a folder compares equal however it is spelled (git prints the long, real name with
/// `/`; a temporary folder on Windows may be named by its short 8.3 name), deleted or not.
fn resolved(path: &Path) -> PathBuf {
    let mut missing = Vec::new();
    let mut base = path;
    loop {
        if let Ok(real) = fs::canonicalize(base) {
            return missing.iter().rev().fold(real, |at, name| at.join(name));
        }
        match (base.parent(), base.file_name()) {
            (Some(parent), Some(name)) => {
                missing.push(name);
                base = parent;
            }
            _ => return path.to_path_buf(),
        }
    }
}

fn exists(path: &Path) -> bool {
    path.symlink_metadata().is_ok()
}

#[test]
fn a_clean_worktree_is_removed_and_its_branch_stays() {
    isolate_git!(a_clean_worktree_is_removed_and_its_branch_stays);
    let f = fixture();
    let wt = f.linked("topic");
    let removal = f.repo.worktree_removal(&wt, &[]).expect("inspect");
    assert_eq!(removal.branch.as_deref(), Some("topic"));
    assert!(removal.blocked.is_none(), "{:?}", removal.blocked);
    assert_eq!(removal.changed_files(), 0);
    assert_eq!(removal.ignored.count, 0);
    assert_eq!(removal.unreachable_commits, 0);
    assert!(!removal.needs_force());

    f.repo.remove_worktree(&removal, &[]).expect("remove");
    assert!(!exists(&wt));
    assert!(!f.registered().contains("topic\n"), "{}", f.registered());
    assert!(!f.is_registered(&wt));
    let branches = git(&f.main, &["branch", "--list", "topic"]);
    assert!(branches.contains("topic"), "branch stays: {branches}");
    assert_eq!(f.repo.worktrees().len(), 1);
}

#[test]
fn each_kind_of_dirt_is_counted_and_git_refuses_it_without_force() {
    isolate_git!(each_kind_of_dirt_is_counted_and_git_refuses_it_without_force);
    let f = fixture();
    let wt = f.linked("dirty");
    fs::write(wt.join("a.txt"), "changed\n").expect("modify");
    fs::write(wt.join("staged.txt"), "new\n").expect("stage");
    git(&wt, &["add", "staged.txt"]);
    fs::create_dir_all(wt.join("notes")).expect("folder");
    fs::write(wt.join("notes/one.md"), "x").expect("untracked");
    fs::write(wt.join("notes/two.md"), "x").expect("untracked");
    fs::write(wt.join("debug.log"), "x").expect("ignored");
    fs::create_dir_all(wt.join("build/deep")).expect("folder");
    fs::write(wt.join("build/deep/out.o"), "x").expect("ignored");

    let removal = f.repo.worktree_removal(&wt, &[]).expect("inspect");
    assert_eq!(removal.modified.count, 2, "{removal:?}");
    assert!(removal.modified.first.contains(&"a.txt".to_owned()));
    assert!(removal.modified.first.contains(&"staged.txt".to_owned()));
    assert_eq!(removal.untracked.count, 2, "{removal:?}");
    assert!(removal.untracked.first.contains(&"notes/one.md".to_owned()));
    // An ignored folder is one item, not every file in it.
    assert_eq!(removal.ignored.count, 2, "{removal:?}");
    assert!(removal.ignored.first.contains(&"build/".to_owned()));
    assert!(removal.ignored.first.contains(&"debug.log".to_owned()));
    assert!(removal.needs_force());
    assert_eq!(removal.changed_files(), 4);

    // Git agrees that it needs --force.
    let plain = git_output(
        &f.main,
        &["worktree", "remove", "--", &wt.to_string_lossy()],
    );
    assert!(!plain.status.success());
    assert!(exists(&wt));

    f.repo
        .remove_worktree(&removal, &[])
        .expect("forced removal");
    assert!(!exists(&wt));
    assert!(!f.is_registered(&wt));
}

#[test]
fn ignored_files_alone_need_no_force_and_are_deleted() {
    isolate_git!(ignored_files_alone_need_no_force_and_are_deleted);
    let f = fixture();
    let wt = f.linked("cache");
    fs::write(wt.join("debug.log"), "x").expect("ignored");
    let removal = f.repo.worktree_removal(&wt, &[]).expect("inspect");
    assert_eq!(removal.ignored.count, 1);
    assert!(!removal.needs_force());
    // Git's own behaviour: a plain remove deletes ignored files.
    f.repo.remove_worktree(&removal, &[]).expect("remove");
    assert!(!exists(&wt));
}

#[test]
fn commits_only_a_detached_head_reaches_are_listed() {
    isolate_git!(commits_only_a_detached_head_reaches_are_listed);
    let f = fixture();
    let wt = f.beside.join("loose");
    git(
        &f.main,
        &["worktree", "add", "-q", "--detach", &wt.to_string_lossy()],
    );
    let at_tip = f.repo.worktree_removal(&wt, &[]).expect("inspect");
    assert_eq!(at_tip.branch, None);
    assert_eq!(at_tip.unreachable_commits, 0, "main reaches HEAD");

    fs::write(wt.join("a.txt"), "two\n").expect("edit");
    git(&wt, &["commit", "-q", "-am", "only here"]);
    fs::write(wt.join("b.txt"), "three\n").expect("edit");
    git(&wt, &["add", "b.txt"]);
    git(&wt, &["commit", "-q", "-m", "and here"]);
    let lonely = f.repo.worktree_removal(&wt, &[]).expect("inspect");
    assert_eq!(lonely.unreachable_commits, 2);
    assert!(!lonely.needs_force());
    let tip = lonely.head.expect("head");

    // Git removes it without a word; the commits lose their last reference.
    f.repo.remove_worktree(&lonely, &[]).expect("remove");
    assert!(!exists(&wt));
    let reachable = git(&f.main, &["branch", "--contains", &tip.to_string()]);
    assert!(reachable.trim().is_empty(), "no branch has it: {reachable}");

    // A branch checked out there keeps its commits: nothing is lost.
    let on_branch = f.linked("kept");
    fs::write(on_branch.join("c.txt"), "x").expect("edit");
    git(&on_branch, &["add", "c.txt"]);
    git(&on_branch, &["commit", "-q", "-m", "on a branch"]);
    assert_eq!(
        f.repo
            .worktree_removal(&on_branch, &[])
            .expect("inspect")
            .unreachable_commits,
        0
    );
}

#[test]
fn a_locked_worktree_is_listed_with_git_reason_and_never_removed() {
    isolate_git!(a_locked_worktree_is_listed_with_git_reason_and_never_removed);
    let f = fixture();
    let wt = f.linked("usb");
    git(
        &f.main,
        &[
            "worktree",
            "lock",
            "--reason",
            "on a USB drive",
            &wt.to_string_lossy(),
        ],
    );
    let listed = f.info(&wt);
    assert_eq!(listed.locked.as_deref(), Some("on a USB drive"));
    assert_eq!(listed.state, WorktreeState::Ready);

    let removal = f.repo.worktree_removal(&wt, &[]).expect("inspect");
    let reason = removal.blocked.clone().expect("blocked");
    assert!(reason.contains("on a USB drive"), "{reason}");
    let error = f.repo.remove_worktree(&removal, &[]).expect_err("refused");
    assert!(error.to_string().contains("locked"), "{error}");
    assert!(exists(&wt));
    assert!(f.registered().contains("locked on a USB drive"));

    // A lock without a reason is locked all the same.
    let bare = f.linked("bare");
    git(&f.main, &["worktree", "lock", &bare.to_string_lossy()]);
    assert_eq!(f.info(&bare).locked.as_deref(), Some(""));
    assert!(
        f.repo
            .worktree_removal(&bare, &[])
            .expect("inspect")
            .blocked
            .is_some()
    );
}

#[test]
fn the_main_and_the_open_folder_and_strangers_are_not_removable() {
    isolate_git!(the_main_and_the_open_folder_and_strangers_are_not_removable);
    let f = fixture();
    let wt = f.linked("other");
    let error = f.repo.worktree_removal(&f.main, &[]).expect_err("main");
    assert!(error.to_string().contains("main working folder"), "{error}");
    let stranger = f.beside.join("nothing");
    fs::create_dir_all(&stranger).expect("folder");
    f.repo
        .worktree_removal(&stranger, &[])
        .expect_err("not a worktree");

    // From inside the linked folder, that folder is the one open here; the main one is a
    // sibling that may go away only through its own repository.
    let inside = Repo::open(&wt).expect("open linked");
    let open_here = inside.worktree_removal(&wt, &[]).expect("inspect");
    let reason = open_here.blocked.clone().expect("blocked");
    assert!(reason.contains("open in this tab"), "{reason}");
    inside
        .remove_worktree(&open_here, &[])
        .expect_err("refused");
    assert!(exists(&wt));
    // It can remove a sibling.
    let sibling = f.linked("sibling");
    let removal = inside.worktree_removal(&sibling, &[]).expect("inspect");
    inside
        .remove_worktree(&removal, &[])
        .expect("remove sibling");
    assert!(!exists(&sibling));
}

#[test]
fn a_worktree_that_changed_after_the_confirmation_is_refused() {
    isolate_git!(a_worktree_that_changed_after_the_confirmation_is_refused);
    let f = fixture();

    // A file edited after the preview.
    let wt = f.linked("edited");
    let seen = f.repo.worktree_removal(&wt, &[]).expect("inspect");
    assert!(!seen.needs_force());
    fs::write(wt.join("a.txt"), "precious\n").expect("edit");
    let error = f.repo.remove_worktree(&seen, &[]).expect_err("refused");
    assert!(error.to_string().contains("changed since"), "{error}");
    assert_eq!(
        fs::read_to_string(wt.join("a.txt")).expect("kept"),
        "precious\n"
    );

    // One more untracked file after a forced removal was confirmed.
    fs::write(wt.join("one.txt"), "x").expect("untracked");
    let seen = f.repo.worktree_removal(&wt, &[]).expect("inspect");
    assert!(seen.needs_force());
    fs::write(wt.join("two.txt"), "y").expect("untracked");
    f.repo.remove_worktree(&seen, &[]).expect_err("refused");
    assert!(exists(&wt.join("two.txt")));

    // A new commit moves the branch.
    let moved = f.linked("moved");
    let seen = f.repo.worktree_removal(&moved, &[]).expect("inspect");
    fs::write(moved.join("n.txt"), "x").expect("file");
    git(&moved, &["add", "n.txt"]);
    git(&moved, &["commit", "-q", "-m", "more"]);
    let error = f.repo.remove_worktree(&seen, &[]).expect_err("refused");
    assert!(error.to_string().contains("branch or commit"), "{error}");
    assert!(exists(&moved));

    // A folder locked after the preview.
    let late = f.linked("late");
    let seen = f.repo.worktree_removal(&late, &[]).expect("inspect");
    git(
        &f.main,
        &[
            "worktree",
            "lock",
            "--reason",
            "now",
            &late.to_string_lossy(),
        ],
    );
    let error = f.repo.remove_worktree(&seen, &[]).expect_err("refused");
    assert!(error.to_string().contains("locked"), "{error}");
    assert!(exists(&late));
}

#[test]
fn assume_unchanged_flags_block_removal_as_they_do_stale_cleanup() {
    isolate_git!(assume_unchanged_flags_block_removal_as_they_do_stale_cleanup);
    let f = fixture();
    let wt = f.linked("hidden");
    git(&wt, &["update-index", "--assume-unchanged", "a.txt"]);
    fs::write(wt.join("a.txt"), "hidden edit\n").expect("edit");
    let removal = f.repo.worktree_removal(&wt, &[]).expect("inspect");
    let reason = removal.blocked.clone().expect("blocked");
    assert!(reason.contains("Assume-unchanged"), "{reason}");
    f.repo.remove_worktree(&removal, &[]).expect_err("refused");
    assert_eq!(
        fs::read_to_string(wt.join("a.txt")).expect("kept"),
        "hidden edit\n"
    );
}

#[test]
fn missing_worktrees_are_listed_and_forgetting_matches_git_prune() {
    isolate_git!(missing_worktrees_are_listed_and_forgetting_matches_git_prune);
    let f = fixture();
    let gone = f.linked("gone");
    let also = f.linked("also");
    let held = f.linked("held");
    let kept = f.linked("kept");
    git(
        &f.main,
        &[
            "worktree",
            "lock",
            "--reason",
            "drive",
            &held.to_string_lossy(),
        ],
    );
    for folder in [&gone, &also, &held] {
        fs::remove_dir_all(folder).expect("delete by hand");
    }

    let gone_info = f
        .repo
        .worktrees()
        .into_iter()
        .find(|w| w.path.ends_with("gone"))
        .expect("listed");
    assert_eq!(gone_info.state, WorktreeState::Missing);
    assert_eq!(gone_info.branch.as_deref(), Some("gone"));
    assert!(gone_info.head.is_some());
    assert_eq!(gone_info.locked, None);
    let held_info = f
        .repo
        .worktrees()
        .into_iter()
        .find(|w| w.path.ends_with("held"))
        .expect("listed");
    assert_eq!(held_info.state, WorktreeState::Missing);
    assert_eq!(held_info.locked.as_deref(), Some("drive"));
    assert_eq!(f.info(&kept).state, WorktreeState::Ready);
    // Not switchable: the branch of a folder that is gone does not claim a worktree.
    let branches = f.repo.branches().expect("branches");
    assert!(
        branches
            .iter()
            .find(|b| b.name == "gone")
            .expect("gone")
            .worktree
            .is_none()
    );
    assert!(
        branches
            .iter()
            .find(|b| b.name == "kept")
            .expect("kept")
            .worktree
            .is_some()
    );

    // What git would forget is exactly what Canopy lists to confirm.
    let dry = git_output(&f.main, &["worktree", "prune", "--dry-run", "-v"]);
    let dry = format!(
        "{}{}",
        String::from_utf8_lossy(&dry.stderr),
        String::from_utf8_lossy(&dry.stdout)
    );
    let listed = f.repo.forget_preview().expect("preview");
    assert_eq!(listed.blocked, None);
    assert_eq!(listed.entries.len(), 2, "{listed:?}");
    assert_eq!(dry.matches("Removing worktrees/").count(), 2, "{dry}");
    assert!(
        listed
            .entries
            .iter()
            .all(|e| e.gone && e.reason.contains("gitdir")),
        "git's own reason is kept: {listed:?}"
    );
    let ids: Vec<&str> = listed.entries.iter().map(|e| e.id.as_str()).collect();
    assert_eq!(ids, ["also", "gone"], "by folder");
    assert!(
        dry.contains("worktrees/gone") && dry.contains("worktrees/also"),
        "{dry}"
    );

    // A folder that went missing after the confirmation is refused, nothing is forgotten.
    fs::remove_dir_all(&kept).expect("delete by hand");
    f.repo
        .forget_worktrees(&listed)
        .expect_err("the set changed");
    assert!(f.is_registered(&gone));
    fs::create_dir_all(&kept).expect("put the folder back");
    // (An empty folder without `.git` is as gone as a deleted one to git.)
    let expected = f.repo.forget_preview().expect("preview");
    assert_eq!(expected.entries.len(), 3);
    f.repo.forget_worktrees(&expected).expect("forget");
    let after = f.registered();
    assert!(!f.is_registered(&gone), "{after}");
    assert!(!f.is_registered(&also), "{after}");
    assert!(!f.is_registered(&kept), "{after}");
    // The locked one stays registered, with its reason, and so do the branches.
    assert!(f.is_registered(&held), "{after}");
    assert!(after.contains("locked drive"), "{after}");
    let branches = git(&f.main, &["branch", "--list"]);
    assert!(branches.contains("gone") && branches.contains("held"));
    let nothing = f.repo.forget_preview().expect("preview");
    assert_eq!(nothing, canopy_core::WorktreeForget::default());
    // Nothing to forget is not an error.
    f.repo.forget_worktrees(&nothing).expect("nothing to do");
}

#[test]
fn removing_a_missing_worktree_is_refused_with_the_way_out() {
    isolate_git!(removing_a_missing_worktree_is_refused_with_the_way_out);
    let f = fixture();
    let wt = f.linked("vanished");
    fs::remove_dir_all(&wt).expect("delete by hand");
    let removal = f.repo.worktree_removal(&wt, &[]).expect("inspect");
    let reason = removal.blocked.clone().expect("blocked");
    assert!(reason.contains("Forget"), "{reason}");
    f.repo.remove_worktree(&removal, &[]).expect_err("refused");
    assert!(f.registered().contains("vanished"));
}

/// A missing folder cannot be resolved itself, but the folder it was in can: named through a
/// link to that folder (or, on Windows, by its short 8.3 name) it is still the registered one.
#[cfg(unix)]
#[test]
fn a_missing_worktree_named_through_a_linked_parent_is_found() {
    isolate_git!(a_missing_worktree_named_through_a_linked_parent_is_found);
    let f = fixture();
    let wt = f.linked("vanished");
    fs::remove_dir_all(&wt).expect("delete by hand");
    let link = f.main.parent().expect("root").join("link-to-linked");
    std::os::unix::fs::symlink(&f.beside, &link).expect("symlink");
    let removal = f
        .repo
        .worktree_removal(&link.join("vanished"), &[])
        .expect("found through the link");
    assert!(
        removal
            .blocked
            .as_deref()
            .is_some_and(|r| r.contains("Forget")),
        "{removal:?}"
    );
}

#[cfg(unix)]
#[test]
fn a_folder_that_cannot_be_read_is_listed_as_unreadable_not_missing() {
    isolate_git!(a_folder_that_cannot_be_read_is_listed_as_unreadable_not_missing);
    let f = fixture();
    let wt = f.linked("locked-out");
    fs::set_permissions(&wt, fs::Permissions::from_mode(0o000)).expect("chmod");
    let readable = fs::read_dir(&wt).is_ok();
    let info = f
        .repo
        .worktrees()
        .into_iter()
        .find(|w| w.path.ends_with("locked-out"));
    fs::set_permissions(&wt, fs::Permissions::from_mode(0o755)).expect("chmod back");
    if readable {
        return; // running as a user the permission does not stop
    }
    let info = info.expect("listed");
    assert_eq!(info.state, WorktreeState::Unreadable);
    assert_eq!(info.branch.as_deref(), Some("locked-out"));
}

/// Git prunes an entry when `lstat` of its `.git` fails for any reason, so a folder that merely
/// cannot be read goes with the missing ones. Forgetting must not drop what the user was not
/// told about: the preview is git's own set, says which folder Canopy does not see as gone, and
/// the forgetting is refused.
#[cfg(unix)]
#[test]
fn forgetting_does_not_prune_an_unreadable_folder_next_to_a_missing_one() {
    isolate_git!(forgetting_does_not_prune_an_unreadable_folder_next_to_a_missing_one);
    let f = fixture();
    let gone = f.linked("gone");
    let lo = f.linked("lo");
    fs::remove_dir_all(&gone).expect("delete by hand");
    fs::set_permissions(&lo, fs::Permissions::from_mode(0o000)).expect("chmod");
    let readable = fs::read_dir(&lo).is_ok();
    let preview = f.repo.forget_preview().expect("preview");
    let result = f.repo.forget_worktrees(&preview);
    let after = f.registered();
    fs::set_permissions(&lo, fs::Permissions::from_mode(0o755)).expect("chmod back");
    if readable {
        return; // running as a user the permission does not stop
    }
    assert_eq!(preview.entries.len(), 2, "git's own set: {preview:?}");
    let lo_entry = preview.entries.iter().find(|e| e.id == "lo").expect("lo");
    assert!(!lo_entry.gone, "{lo_entry:?}");
    let reason = preview.blocked.clone().expect("blocked");
    assert!(reason.contains("lo"), "{reason}");
    result.expect_err("refused");
    assert!(f.is_registered(&lo), "still registered: {after}");
    assert!(f.is_registered(&gone), "nothing was pruned: {after}");
}

/// What forgetting deletes is in the preview: a detached `HEAD` whose commits nothing else
/// reaches, a tag keeping one, a submodule repository, an operation in progress.
#[test]
fn the_forget_preview_names_what_forgetting_loses() {
    isolate_git!(the_forget_preview_names_what_forgetting_loses);
    let f = fixture();
    let lonely = f.beside.join("lonely");
    git(
        &f.main,
        &[
            "worktree",
            "add",
            "-q",
            "--detach",
            &lonely.to_string_lossy(),
        ],
    );
    fs::write(lonely.join("a.txt"), "two\n").expect("edit");
    git(&lonely, &["commit", "-q", "-am", "only here"]);
    let lonely_tip = git(&lonely, &["rev-parse", "HEAD"]).trim().to_owned();
    let tagged = f.beside.join("tagged");
    git(
        &f.main,
        &[
            "worktree",
            "add",
            "-q",
            "--detach",
            &tagged.to_string_lossy(),
        ],
    );
    fs::write(tagged.join("a.txt"), "three\n").expect("edit");
    git(&tagged, &["commit", "-q", "-am", "kept by a tag"]);
    let tagged_tip = git(&tagged, &["rev-parse", "HEAD"]);
    git(&f.main, &["tag", "keep", tagged_tip.trim()]);
    let busy = f.linked("busy");
    // A rebase stopped in that folder leaves its state in the administrative folder.
    let admin = f.main.join(".git/worktrees/busy");
    fs::create_dir_all(admin.join("rebase-merge")).expect("state");
    fs::create_dir_all(admin.join("modules/sub")).expect("modules");
    for folder in [&lonely, &tagged, &busy] {
        fs::remove_dir_all(folder).expect("delete by hand");
    }

    let preview = f.repo.forget_preview().expect("preview");
    assert_eq!(preview.blocked, None);
    let by_id = |id: &str| preview.entries.iter().find(|e| e.id == id).expect("entry");
    assert_eq!(by_id("lonely").unreachable_commits, 1, "{preview:?}");
    assert_eq!(
        by_id("lonely").head.map(|h| h.to_string()),
        Some(lonely_tip)
    );
    assert_eq!(by_id("tagged").unreachable_commits, 0, "a tag keeps it");
    assert_eq!(by_id("busy").branch.as_deref(), Some("busy"));
    assert_eq!(by_id("busy").unreachable_commits, 0);
    assert_eq!(by_id("busy").operation.as_deref(), Some("rebase"));
    assert!(by_id("busy").submodule_repositories);
    assert!(!by_id("lonely").submodule_repositories);
    assert_eq!(by_id("lonely").operation, None);

    // The deletion is real: the administrative folder goes, the commit loses its reference.
    f.repo.forget_worktrees(&preview).expect("forget");
    assert!(!admin.exists());
    let contains = git(
        &f.main,
        &[
            "branch",
            "--contains",
            &by_id("lonely").head.expect("head").to_string(),
        ],
    );
    assert!(contains.trim().is_empty(), "{contains}");
}

/// #292: removing a worktree deletes its own refs (`refs/worktree/*`, a bisect's refs) too, so
/// the commits only they reach are counted with the ones a detached `HEAD` holds, with what holds
/// them, and a ref added after the confirmation makes the removal refuse.
#[test]
fn the_removal_counts_commits_only_a_worktree_s_own_refs_hold() {
    isolate_git!(the_removal_counts_commits_only_a_worktree_s_own_refs_hold);
    let f = fixture();
    let parked = f.linked("parked");
    fs::write(parked.join("a.txt"), "parked\n").expect("edit");
    git(&parked, &["commit", "-q", "-am", "parked work"]);
    git(&parked, &["update-ref", "refs/worktree/wip", "HEAD"]);
    git(&parked, &["reset", "-q", "--hard", "HEAD~1"]);
    let removal = f.repo.worktree_removal(&parked, &[]).expect("inspect");
    assert_eq!(removal.branch.as_deref(), Some("parked"));
    assert_eq!(removal.unreachable_commits, 1, "{removal:?}");
    assert_eq!(removal.held_by, ["refs/worktree/wip"]);

    let both = f.beside.join("both");
    git(
        &f.main,
        &["worktree", "add", "-q", "--detach", &both.to_string_lossy()],
    );
    fs::write(both.join("a.txt"), "ref\n").expect("edit");
    git(&both, &["commit", "-q", "-am", "under a ref"]);
    git(&both, &["update-ref", "refs/bisect/bad", "HEAD"]);
    git(&both, &["reset", "-q", "--hard", "HEAD~1"]);
    fs::write(both.join("a.txt"), "head\n").expect("edit");
    git(&both, &["commit", "-q", "-am", "at head"]);
    let removal = f.repo.worktree_removal(&both, &[]).expect("inspect");
    assert_eq!(removal.unreachable_commits, 2, "{removal:?}");
    assert_eq!(removal.held_by, ["HEAD", "refs/bisect/bad"]);

    // A ref that holds a commit, added after the confirmation, makes the removal refuse.
    let seen = f.repo.worktree_removal(&both, &[]).expect("inspect");
    fs::write(both.join("b.txt"), "later\n").expect("edit");
    git(&both, &["add", "b.txt"]);
    git(&both, &["commit", "-q", "-m", "later"]);
    git(&both, &["update-ref", "refs/worktree/later", "HEAD"]);
    git(&both, &["reset", "-q", "--hard", "HEAD~1"]);
    let err = f
        .repo
        .remove_worktree(&seen, &[])
        .expect_err("a new ref holding a commit is a change");
    assert!(err.to_string().contains("its commits changed"), "{err}");
    assert!(exists(&both));

    // Moving a ref to another commit nothing else reaches keeps the count and the names, but
    // the commit it held is not the one the user saw: refused too.
    let seen = f.repo.worktree_removal(&parked, &[]).expect("inspect");
    fs::write(parked.join("a.txt"), "elsewhere\n").expect("edit");
    git(&parked, &["commit", "-q", "-am", "another lonely commit"]);
    git(&parked, &["update-ref", "refs/worktree/wip", "HEAD"]);
    git(&parked, &["reset", "-q", "--hard", "HEAD~1"]);
    let moved = f.repo.worktree_removal(&parked, &[]).expect("inspect");
    assert_eq!(
        (moved.unreachable_commits, &moved.held_by),
        (seen.unreachable_commits, &seen.held_by)
    );
    let err = f
        .repo
        .remove_worktree(&seen, &[])
        .expect_err("a moved ref is a change");
    assert!(err.to_string().contains("its commits changed"), "{err}");
    assert!(exists(&parked));
}

/// Git's listing passes over a ref file it cannot read, but the removal still deletes it: a
/// folder with such a file is refused rather than counted short.
#[cfg(unix)]
#[test]
fn a_worktree_whose_own_ref_cannot_be_read_is_not_removed() {
    use std::os::unix::fs::PermissionsExt;
    isolate_git!(a_worktree_whose_own_ref_cannot_be_read_is_not_removed);
    let f = fixture();
    let parked = f.linked("parked");
    fs::write(parked.join("a.txt"), "parked\n").expect("edit");
    git(&parked, &["commit", "-q", "-am", "parked work"]);
    git(&parked, &["update-ref", "refs/worktree/wip", "HEAD"]);
    git(&parked, &["reset", "-q", "--hard", "HEAD~1"]);
    let file = f.main.join(".git/worktrees/parked/refs/worktree/wip");
    fs::set_permissions(&file, fs::Permissions::from_mode(0o000)).expect("chmod");
    if fs::File::open(&file).is_ok() {
        // Running as root reads it anyway: nothing to test.
        fs::set_permissions(&file, fs::Permissions::from_mode(0o644)).expect("chmod");
        return;
    }
    let removal = f.repo.worktree_removal(&parked, &[]).expect("inspect");
    fs::set_permissions(&file, fs::Permissions::from_mode(0o644)).expect("chmod");
    assert!(
        removal
            .blocked
            .as_deref()
            .is_some_and(|reason| reason.contains("cannot read this folder's own refs")),
        "{removal:?}"
    );
}

/// #285: forgetting deletes a worktree's own refs (`refs/worktree/*`, a bisect's refs) with
/// its entry, so the commits only they reach are counted too, on a branch as well as detached,
/// and the row can say what holds them.
#[test]
fn the_forget_preview_counts_commits_only_a_worktree_s_own_refs_hold() {
    isolate_git!(the_forget_preview_counts_commits_only_a_worktree_s_own_refs_hold);
    let f = fixture();
    let parked = f.linked("parked");
    fs::write(parked.join("a.txt"), "parked\n").expect("edit");
    git(&parked, &["commit", "-q", "-am", "parked work"]);
    git(&parked, &["update-ref", "refs/worktree/wip", "HEAD"]);
    git(&parked, &["reset", "-q", "--hard", "HEAD~1"]);
    let both = f.beside.join("both");
    git(
        &f.main,
        &["worktree", "add", "-q", "--detach", &both.to_string_lossy()],
    );
    fs::write(both.join("a.txt"), "ref\n").expect("edit");
    git(&both, &["commit", "-q", "-am", "under a ref"]);
    git(&both, &["update-ref", "refs/bisect/bad", "HEAD"]);
    git(&both, &["reset", "-q", "--hard", "HEAD~1"]);
    fs::write(both.join("a.txt"), "head\n").expect("edit");
    git(&both, &["commit", "-q", "-am", "at head"]);
    // A ref of its own that only points where a branch does holds nothing extra.
    let plain = f.linked("plain");
    git(&plain, &["update-ref", "refs/worktree/same", "HEAD"]);
    for folder in [&parked, &both, &plain] {
        fs::remove_dir_all(folder).expect("delete by hand");
    }

    let preview = f.repo.forget_preview().expect("preview");
    assert_eq!(preview.blocked, None);
    let by_id = |id: &str| preview.entries.iter().find(|e| e.id == id).expect("entry");
    assert_eq!(by_id("parked").branch.as_deref(), Some("parked"));
    assert_eq!(by_id("parked").unreachable_commits, 1, "{preview:?}");
    assert_eq!(by_id("parked").held_by, ["refs/worktree/wip"]);
    assert_eq!(by_id("both").unreachable_commits, 2, "{preview:?}");
    assert_eq!(by_id("both").held_by, ["HEAD", "refs/bisect/bad"]);
    assert_eq!(by_id("plain").unreachable_commits, 0);
    assert_eq!(by_id("plain").held_by, Vec::<String>::new());

    // As git sees it: after the prune nothing reaches the parked commit.
    let wip = git(
        &f.main,
        &["rev-parse", "worktrees/parked/refs/worktree/wip"],
    );
    f.repo.forget_worktrees(&preview).expect("forget");
    let refs = git(&f.main, &["for-each-ref", "--contains", wip.trim()]);
    assert!(refs.trim().is_empty(), "{refs}");
}

impl Fixture {
    /// A repository `deps/sub` as a submodule of the main one, committed, and a linked folder
    /// `name` where it is initialized (`init`) or not.
    fn with_submodule(&self, name: &str, init: bool) -> PathBuf {
        let sub = self.beside.join("sub-origin");
        if !sub.exists() {
            fs::create_dir_all(&sub).expect("folder");
            git(&sub, &["init", "-q", "-b", "main"]);
            fs::write(sub.join("lib.txt"), "lib\n").expect("file");
            git(&sub, &["add", "."]);
            git(&sub, &["commit", "-q", "-m", "lib"]);
            git(
                &self.main,
                &[
                    "-c",
                    "protocol.file.allow=always",
                    "submodule",
                    "add",
                    "-q",
                    &sub.to_string_lossy(),
                    "deps/sub",
                ],
            );
            git(&self.main, &["commit", "-q", "-m", "add the submodule"]);
        }
        let wt = self.linked(name);
        if init {
            git(
                &wt,
                &[
                    "-c",
                    "protocol.file.allow=always",
                    "submodule",
                    "update",
                    "-q",
                    "--init",
                ],
            );
        }
        wt
    }
}

/// A plain `git worktree remove` refuses a worktree with an initialized submodule, and `--force`
/// deletes the submodule's repository (under `.git/worktrees/<n>/modules`) with any commit that
/// was never pushed. Canopy says so up front and removes nothing, whatever the submodule holds.
#[test]
fn a_worktree_with_an_initialized_submodule_is_never_removed() {
    isolate_git!(a_worktree_with_an_initialized_submodule_is_never_removed);
    let f = fixture();
    let admin_modules = |name: &str| f.main.join(".git/worktrees").join(name).join("modules");

    // An unpushed commit in the submodule.
    let unpushed = f.with_submodule("unpushed", true);
    fs::write(unpushed.join("deps/sub/new.txt"), "work\n").expect("file");
    git(&unpushed.join("deps/sub"), &["add", "new.txt"]);
    git(
        &unpushed.join("deps/sub"),
        &["commit", "-q", "-m", "never pushed"],
    );
    // Only an untracked file in the submodule.
    let untracked = f.with_submodule("untracked", true);
    fs::write(untracked.join("deps/sub/scratch.txt"), "x\n").expect("file");
    // Nothing at all: git refuses it too.
    let clean = f.with_submodule("clean", true);
    let plain = git_output(
        &f.main,
        &["worktree", "remove", "--", &clean.to_string_lossy()],
    );
    assert!(!plain.status.success(), "git itself refuses a clean one");

    for (name, folder) in [
        ("unpushed", &unpushed),
        ("untracked", &untracked),
        ("clean", &clean),
    ] {
        let removal = f.repo.worktree_removal(folder, &[]).expect("inspect");
        let reason = removal.blocked.clone().unwrap_or_default();
        assert!(
            reason.contains("submodule") && reason.contains("deps/sub"),
            "{name}: {reason}"
        );
        let error = f.repo.remove_worktree(&removal, &[]).expect_err("refused");
        assert!(error.to_string().contains("submodule"), "{name}: {error}");
        assert!(exists(folder), "{name}: folder kept");
        assert!(
            admin_modules(name).is_dir(),
            "{name}: the submodule's repository is kept"
        );
    }
    // The commit that was never pushed is still there.
    let log = git(&unpushed.join("deps/sub"), &["log", "--oneline", "-1"]);
    assert!(log.contains("never pushed"), "{log}");
}

/// `git submodule deinit` empties the submodule's folder but keeps its repository under the
/// worktree's administrative folder, so git still refuses the removal and `--force` still loses
/// the commits in it.
#[test]
fn a_deinitialized_submodule_whose_repository_is_kept_blocks_removal() {
    isolate_git!(a_deinitialized_submodule_whose_repository_is_kept_blocks_removal);
    let f = fixture();
    let wt = f.with_submodule("deinit", true);
    fs::write(wt.join("deps/sub/new.txt"), "work\n").expect("file");
    git(&wt.join("deps/sub"), &["add", "new.txt"]);
    git(
        &wt.join("deps/sub"),
        &["commit", "-q", "-m", "never pushed"],
    );
    git(&wt, &["submodule", "deinit", "-q", "-f", "deps/sub"]);
    assert!(
        !wt.join("deps/sub/.git").exists(),
        "the folder is empty after deinit"
    );
    fs::write(wt.join("dirty.txt"), "x\n").expect("file");
    let modules = f.main.join(".git/worktrees/deinit/modules");
    assert!(modules.is_dir(), "git keeps the repository");

    let removal = f.repo.worktree_removal(&wt, &[]).expect("inspect");
    let reason = removal.blocked.clone().unwrap_or_default();
    assert!(reason.contains("submodule"), "{reason}");
    let error = f.repo.remove_worktree(&removal, &[]).expect_err("refused");
    assert!(error.to_string().contains("submodule"), "{error}");
    assert!(exists(&wt), "folder kept");
    assert!(modules.is_dir(), "the repository is kept");
}

/// An administrative folder whose name libgit2 refuses as a reference name (a space) still has a
/// `HEAD` git reads: the preview and the list read the file, so the commit only that `HEAD` holds
/// is counted, and one that cannot be read blocks instead of reporting nothing.
#[test]
fn a_forgotten_worktree_with_an_unusual_id_still_shows_its_head() {
    isolate_git!(a_forgotten_worktree_with_an_unusual_id_still_shows_its_head);
    let f = fixture();
    let lonely = f.beside.join("lonely");
    git(
        &f.main,
        &[
            "worktree",
            "add",
            "-q",
            "--detach",
            &lonely.to_string_lossy(),
        ],
    );
    fs::write(lonely.join("a.txt"), "two\n").expect("edit");
    git(&lonely, &["commit", "-q", "-am", "only here"]);
    let tip = git(&lonely, &["rev-parse", "HEAD"]).trim().to_owned();
    fs::remove_dir_all(&lonely).expect("delete by hand");
    let worktrees = f.main.join(".git/worktrees");
    fs::rename(worktrees.join("lonely"), worktrees.join("old wt")).expect("rename");

    let listed = f
        .repo
        .worktrees()
        .into_iter()
        .find(|w| w.path.ends_with("lonely"))
        .expect("listed");
    assert_eq!(listed.state, WorktreeState::Missing);
    assert_eq!(listed.head.map(|h| h.to_string()), Some(tip.clone()));

    let preview = f.repo.forget_preview().expect("preview");
    assert_eq!(preview.blocked, None, "{preview:?}");
    assert_eq!(preview.entries.len(), 1, "{preview:?}");
    let entry = &preview.entries[0];
    assert_eq!(entry.id, "old wt");
    assert_eq!(entry.head.map(|h| h.to_string()), Some(tip));
    assert_eq!(entry.unreachable_commits, 1, "{preview:?}");

    // A HEAD that cannot be read is never reported as nothing to lose.
    fs::write(worktrees.join("old wt/HEAD"), "garbage\n").expect("break it");
    let preview = f.repo.forget_preview().expect("preview");
    let reason = preview.blocked.clone().unwrap_or_default();
    assert!(
        reason.contains("old wt") && reason.contains("HEAD"),
        "{reason}"
    );
    assert!(f.repo.forget_worktrees(&preview).is_err());
    assert!(worktrees.join("old wt").is_dir(), "nothing was forgotten");
}

/// Git's dry run names an entry by its folder in the repository's worktrees folder, ending at a
/// colon: folders named `a` and `a:b` (an older git, or a rename by hand) would both read as
/// `a`, and the second, holding the only reference to a commit, would be forgotten unseen.
/// Such a name blocks forgetting.
#[cfg(unix)]
#[test]
fn an_ambiguous_worktree_id_blocks_forgetting() {
    isolate_git!(an_ambiguous_worktree_id_blocks_forgetting);
    let f = fixture();
    let worktrees = f.main.join(".git/worktrees");
    for (name, id) in [("first", "a"), ("second", "a:b")] {
        let folder = f.beside.join(name);
        git(
            &f.main,
            &[
                "worktree",
                "add",
                "-q",
                "--detach",
                &folder.to_string_lossy(),
            ],
        );
        fs::write(folder.join("a.txt"), format!("{name}\n")).expect("edit");
        git(&folder, &["commit", "-q", "-am", name]);
        fs::remove_dir_all(&folder).expect("delete by hand");
        fs::rename(worktrees.join(name), worktrees.join(id)).expect("rename");
    }
    let preview = f.repo.forget_preview().expect("preview");
    let reason = preview.blocked.clone().unwrap_or_default();
    assert!(reason.contains("a:b"), "{preview:?}");
    assert!(f.repo.forget_worktrees(&preview).is_err());
    assert!(worktrees.join("a:b").is_dir(), "nothing was forgotten");
    assert!(worktrees.join("a").is_dir(), "nothing was forgotten");
}

/// A submodule that was never initialized is an empty folder: git removes the worktree, and so
/// does Canopy.
#[test]
fn a_worktree_with_an_uninitialized_submodule_is_removed() {
    isolate_git!(a_worktree_with_an_uninitialized_submodule_is_removed);
    let f = fixture();
    let wt = f.with_submodule("fresh", false);
    let removal = f.repo.worktree_removal(&wt, &[]).expect("inspect");
    assert_eq!(removal.blocked, None);
    f.repo.remove_worktree(&removal, &[]).expect("remove");
    assert!(!exists(&wt));
}

/// A repository inside the folder, or another worktree registered under it, looks like an
/// untracked file; `--force` would delete it (and leave the inner worktree registered).
#[test]
fn a_repository_or_worktree_inside_the_folder_is_never_deleted_with_it() {
    isolate_git!(a_repository_or_worktree_inside_the_folder_is_never_deleted_with_it);
    let f = fixture();

    // An unrelated repository with a commit, in an untracked folder.
    let outer = f.linked("outer");
    let inner = outer.join("vendor/inner");
    fs::create_dir_all(&inner).expect("folder");
    git(&inner, &["init", "-q", "-b", "main"]);
    fs::write(inner.join("work.txt"), "unpublished\n").expect("file");
    git(&inner, &["add", "."]);
    git(
        &inner,
        &["commit", "-q", "-m", "only in the nested repository"],
    );
    let removal = f.repo.worktree_removal(&outer, &[]).expect("inspect");
    let reason = removal.blocked.clone().unwrap_or_default();
    assert!(
        reason.contains("another repository") && reason.contains("vendor/inner"),
        "{reason}"
    );
    f.repo.remove_worktree(&removal, &[]).expect_err("refused");
    assert!(
        exists(&inner.join("work.txt")),
        "the nested repository is kept"
    );

    // Another worktree of this repository, created inside it.
    let host = f.linked("host");
    let guest = host.join("guest");
    git(
        &f.main,
        &[
            "worktree",
            "add",
            "-q",
            "-b",
            "guest",
            &guest.to_string_lossy(),
        ],
    );
    let removal = f.repo.worktree_removal(&host, &[]).expect("inspect");
    let reason = removal.blocked.clone().unwrap_or_default();
    assert!(
        reason.contains("another worktree") && reason.contains("guest"),
        "{reason}"
    );
    f.repo.remove_worktree(&removal, &[]).expect_err("refused");
    assert!(exists(&guest), "the inner worktree is kept");
    assert!(f.is_registered(&guest));

    // The inner one is removable by itself, and then the outer one is too.
    let inner_removal = f.repo.worktree_removal(&guest, &[]).expect("inspect");
    assert_eq!(inner_removal.blocked, None);
    f.repo
        .remove_worktree(&inner_removal, &[])
        .expect("remove the inner one");
    let removal = f.repo.worktree_removal(&host, &[]).expect("inspect");
    assert_eq!(removal.blocked, None);
    f.repo
        .remove_worktree(&removal, &[])
        .expect("remove the outer one");
}

/// A folder another tab has open is refused whatever way that tab spells its path, and a tab
/// opened after the confirmation counts, because the list is read when the removal runs.
#[test]
fn a_folder_open_in_another_tab_is_refused_however_it_is_spelled() {
    isolate_git!(a_folder_open_in_another_tab_is_refused_however_it_is_spelled);
    let f = fixture();
    let shared = f.linked("shared");
    let sibling = f.linked("shared2");
    let seen = f.repo.worktree_removal(&shared, &[]).expect("inspect");
    assert_eq!(seen.blocked, None);

    #[cfg(unix)]
    let alias = {
        let alias = f.beside.join("alias");
        std::os::unix::fs::symlink(&shared, &alias).expect("symlink");
        alias
    };
    let canonical = fs::canonicalize(&shared).expect("canonical worktree path");
    fs::create_dir_all(f.beside.join("elsewhere")).expect("folder");
    let dotted = f.beside.join("elsewhere/../shared");
    let spellings = [
        #[cfg(unix)]
        (&alias, "Alias"),
        (&canonical, "Canonical"),
        (&dotted, "With dots"),
        (&shared, "Same"),
    ];
    for (spelling, tab) in spellings {
        let open = [OpenFolder {
            path: spelling.clone(),
            name: tab.into(),
        }];
        let now = f.repo.worktree_removal(&shared, &open).expect("inspect");
        let reason = now.blocked.unwrap_or_default();
        assert!(
            reason.contains("open in the tab") && reason.contains(tab),
            "{reason}"
        );
        // It was confirmed before the tab opened: refused when it runs.
        let error = f.repo.remove_worktree(&seen, &open).expect_err("refused");
        assert!(error.to_string().contains(tab), "{error}");
        assert!(exists(&shared));
        assert!(f.is_registered(&shared));
    }

    // A tab on a folder whose name merely starts the same does not hold it.
    let neighbour = [OpenFolder {
        path: sibling.clone(),
        name: "Neighbour".into(),
    }];
    f.repo
        .remove_worktree(&seen, &neighbour)
        .expect("not the same folder");
    assert!(!exists(&shared));
    assert!(exists(&sibling));
}

/// The confirmation shows a count and the first few names, but what the removal deletes is every
/// one of them: a change anywhere in the list, however far down, or inside a folder git lists
/// as one ignored item, is a change since the confirmation.
#[test]
fn a_change_past_the_first_shown_names_is_a_change_since_the_confirmation() {
    isolate_git!(a_change_past_the_first_shown_names_is_a_change_since_the_confirmation);
    let f = fixture();

    // Twelve untracked files; one past the eighth is swapped for another, the count unchanged.
    let wt = f.linked("many");
    for n in 1..=12 {
        fs::write(wt.join(format!("f{n:02}.txt")), "x").expect("file");
    }
    let seen = f.repo.worktree_removal(&wt, &[]).expect("inspect");
    assert_eq!(seen.untracked.count, 12);
    assert_eq!(seen.untracked.first.len(), 8, "only the first are shown");
    fs::remove_file(wt.join("f11.txt")).expect("delete");
    fs::write(wt.join("f13.txt"), "precious").expect("file");
    let after = f.repo.worktree_removal(&wt, &[]).expect("inspect");
    assert_eq!(after.untracked.count, seen.untracked.count);
    assert_eq!(after.untracked.first, seen.untracked.first);
    let error = f.repo.remove_worktree(&seen, &[]).expect_err("refused");
    assert!(error.to_string().contains("changed since"), "{error}");
    assert_eq!(
        fs::read_to_string(wt.join("f13.txt")).expect("kept"),
        "precious"
    );

    // New content inside an ignored folder, which is listed as the folder alone.
    let cache = f.linked("cache");
    fs::create_dir_all(cache.join("build/deep")).expect("folder");
    fs::write(cache.join("build/deep/old.o"), "x").expect("file");
    let seen = f.repo.worktree_removal(&cache, &[]).expect("inspect");
    assert_eq!(seen.ignored.count, 1);
    assert!(!seen.needs_force());
    fs::write(
        cache.join("build/deep/new.o"),
        "a build artefact worth keeping",
    )
    .expect("file");
    let error = f.repo.remove_worktree(&seen, &[]).expect_err("refused");
    assert!(error.to_string().contains("changed since"), "{error}");
    assert!(exists(&cache.join("build/deep/new.o")));

    // Unchanged, it is removed.
    let again = f.repo.worktree_removal(&cache, &[]).expect("inspect");
    f.repo.remove_worktree(&again, &[]).expect("remove");
    assert!(!exists(&cache));
}

/// A bare repository (no `.git` inside, its `HEAD`, `objects` and `refs` at the top) in an
/// ignored folder is a repository too, and blocks the removal.
#[test]
fn a_bare_repository_inside_an_ignored_folder_is_never_deleted_with_it() {
    isolate_git!(a_bare_repository_inside_an_ignored_folder_is_never_deleted_with_it);
    let f = fixture();
    let outer = f.linked("bare-inside");
    fs::write(outer.join(".gitignore"), "*.bare/\n").expect("file");
    git(&outer, &["add", ".gitignore"]);
    git(&outer, &["commit", "-q", "-m", "ignore bare"]);
    let bare = outer.join("stash.bare");
    git(&outer, &["init", "-q", "--bare", &bare.to_string_lossy()]);

    let removal = f.repo.worktree_removal(&outer, &[]).expect("inspect");
    let reason = removal.blocked.clone().unwrap_or_default();
    assert!(
        reason.contains("another repository") && reason.contains("stash.bare"),
        "{reason}"
    );
    f.repo.remove_worktree(&removal, &[]).expect_err("refused");
    assert!(exists(&bare.join("HEAD")), "the repository is kept");
}

/// `git status` lists an ignored folder as the folder alone, so a repository inside it is not
/// seen as one: it is looked for inside, and blocks the removal like any other nested repository.
#[test]
fn a_repository_inside_an_ignored_folder_is_never_deleted_with_it() {
    isolate_git!(a_repository_inside_an_ignored_folder_is_never_deleted_with_it);
    let f = fixture();
    let outer = f.linked("ignoring");
    fs::write(outer.join(".gitignore"), "repos/\n").expect("file");
    git(&outer, &["add", ".gitignore"]);
    git(&outer, &["commit", "-q", "-m", "ignore repos"]);
    let inner = outer.join("repos/foo");
    fs::create_dir_all(&inner).expect("folder");
    git(&inner, &["init", "-q", "-b", "main"]);
    fs::write(inner.join("work.txt"), "unpublished\n").expect("file");
    git(&inner, &["add", "."]);
    git(
        &inner,
        &["commit", "-q", "-m", "only in the nested repository"],
    );

    let removal = f.repo.worktree_removal(&outer, &[]).expect("inspect");
    let reason = removal.blocked.clone().unwrap_or_default();
    assert!(
        reason.contains("another repository") && reason.contains("repos/foo"),
        "{reason}"
    );
    f.repo.remove_worktree(&removal, &[]).expect_err("refused");
    assert!(exists(&inner.join("work.txt")), "the repository is kept");

    // An ignored folder without one is still a plain ignored folder.
    let plain = f.linked("plain");
    fs::write(plain.join(".gitignore"), "cache/\n").expect("file");
    git(&plain, &["add", ".gitignore"]);
    git(&plain, &["commit", "-q", "-m", "ignore cache"]);
    fs::create_dir_all(plain.join("cache/deep")).expect("folder");
    fs::write(plain.join("cache/deep/x"), "x\n").expect("file");
    let removal = f.repo.worktree_removal(&plain, &[]).expect("inspect");
    assert_eq!(removal.blocked, None);
    assert_eq!(removal.ignored.count, 1);
}

/// A repository in an untracked folder whose name is not valid UTF-8 is just as much one.
// macOS file systems (APFS, HFS+) refuse a file name that is not UTF-8.
#[cfg(all(unix, not(target_os = "macos")))]
#[test]
fn a_repository_in_a_folder_that_is_not_utf8_is_never_deleted_with_it() {
    use std::ffi::OsString;
    use std::os::unix::ffi::OsStringExt;
    isolate_git!(a_repository_in_a_folder_that_is_not_utf8_is_never_deleted_with_it);
    let f = fixture();
    let outer = f.linked("odd-inside");
    let inner = outer.join(OsString::from_vec(b"odd-\xff-repo".to_vec()));
    fs::create_dir_all(&inner).expect("folder");
    git(&inner, &["init", "-q", "-b", "main"]);
    fs::write(inner.join("work.txt"), "x\n").expect("file");
    git(&inner, &["add", "."]);
    git(
        &inner,
        &["commit", "-q", "-m", "only in the nested repository"],
    );

    let removal = f.repo.worktree_removal(&outer, &[]).expect("inspect");
    let reason = removal.blocked.clone().unwrap_or_default();
    assert!(reason.contains("another repository"), "{reason}");
    f.repo.remove_worktree(&removal, &[]).expect_err("refused");
    assert!(exists(&inner.join("work.txt")), "the repository is kept");
}

/// A folder whose name is not valid UTF-8 gets an administrative folder with a name that is not
/// text either, which libgit2 cannot list. Canopy leaves it out of the list, refuses to remove
/// it, and refuses to forget it (git's prune would) without it having been shown.
// macOS file systems (APFS, HFS+) refuse a file name that is not UTF-8.
#[cfg(all(unix, not(target_os = "macos")))]
#[test]
#[expect(
    clippy::disallowed_methods,
    reason = "the folder name is bytes, which the text helper above cannot pass to git"
)]
fn a_folder_with_a_name_that_is_not_utf8_is_neither_removed_nor_forgotten() {
    use std::ffi::OsString;
    use std::os::unix::ffi::OsStringExt;
    isolate_git!(a_folder_with_a_name_that_is_not_utf8_is_neither_removed_nor_forgotten);
    let f = fixture();
    let name = OsString::from_vec(b"odd-\xff-name".to_vec());
    let bad = f.beside.join(name);
    let out = Command::new("git")
        .current_dir(&f.main)
        .args(["worktree", "add", "-q", "-b", "odd"])
        .arg("--")
        .arg(&bad)
        .output()
        .expect("git runs");
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    assert!(
        f.repo
            .worktrees()
            .iter()
            .all(|w| w.branch.as_deref() != Some("odd")),
        "not listed: libgit2 cannot name it"
    );
    f.repo
        .worktree_removal(&bad, &[])
        .expect_err("not a worktree Canopy knows");
    assert!(exists(&bad), "the folder is kept");

    // Gone, git would forget it all the same: Canopy refuses rather than hide that.
    fs::remove_dir_all(&bad).expect("delete by hand");
    let preview = f.repo.forget_preview().expect("preview");
    let reason = preview.blocked.clone().expect("blocked");
    assert!(reason.contains("odd-"), "{reason}");
    f.repo.forget_worktrees(&preview).expect_err("refused");
    let listing = git_output(&f.main, &["worktree", "list", "--porcelain"]).stdout;
    assert!(
        String::from_utf8_lossy(&listing).contains("odd"),
        "still registered"
    );
}

/// The folder may be named by a link, with `..`, or with a trailing slash, and it is the same
/// folder; one whose name only starts the same is another.
#[test]
fn the_same_folder_is_found_however_it_is_spelled_and_a_name_prefix_is_not_it() {
    isolate_git!(the_same_folder_is_found_however_it_is_spelled_and_a_name_prefix_is_not_it);
    let f = fixture();
    let alpha = f.linked("alpha");
    let alpha2 = f.linked("alpha2");
    fs::write(alpha2.join("keep.txt"), "x").expect("file");

    let dotted = f.beside.join("alpha2/../alpha");
    let slashed_path = PathBuf::from(format!("{}/", alpha.display()));
    for spelling in [dotted, slashed_path] {
        let removal = f.repo.worktree_removal(&spelling, &[]).expect("found");
        assert_eq!(removal.branch.as_deref(), Some("alpha"), "{spelling:?}");
        assert_eq!(removal.untracked.count, 0, "alpha2's file is not alpha's");
        assert_eq!(removal.blocked, None);
    }
    #[cfg(unix)]
    {
        let link = f.beside.join("link-to-alpha");
        std::os::unix::fs::symlink(&alpha, &link).expect("symlink");
        let removal = f.repo.worktree_removal(&link, &[]).expect("found");
        assert_eq!(removal.branch.as_deref(), Some("alpha"));
    }

    // alpha is not "inside" alpha2, nor the reverse: no other worktree blocks the removal.
    let removal = f.repo.worktree_removal(&alpha, &[]).expect("inspect");
    f.repo.remove_worktree(&removal, &[]).expect("remove alpha");
    assert!(!exists(&alpha));
    assert!(exists(&alpha2.join("keep.txt")), "alpha2 is untouched");
    assert!(f.is_registered(&alpha2));

    // A path that is only a prefix of a registered folder is no worktree.
    let prefix = f.beside.join("alph");
    fs::create_dir_all(&prefix).expect("folder");
    f.repo
        .worktree_removal(&prefix, &[])
        .expect_err("not a worktree");
    f.repo
        .worktree_removal(&f.beside.join("alpha2x"), &[])
        .expect_err("not a worktree");
}

/// Forgetting `wt` must not be confused by `wt2` existing, and the other way round.
#[test]
fn forgetting_one_folder_leaves_a_neighbour_with_the_same_prefix() {
    isolate_git!(forgetting_one_folder_leaves_a_neighbour_with_the_same_prefix);
    let f = fixture();
    let wt = f.linked("wt");
    let wt2 = f.linked("wt2");
    fs::remove_dir_all(&wt).expect("delete by hand");
    let preview = f.repo.forget_preview().expect("preview");
    assert_eq!(preview.entries.len(), 1, "{preview:?}");
    assert_eq!(preview.entries[0].id, "wt");
    f.repo.forget_worktrees(&preview).expect("forget");
    let after = f.registered();
    assert!(!f.is_registered(&wt), "{after}");
    assert!(f.is_registered(&wt2), "{after}");
    assert!(exists(&wt2));
}

/// A rebase or bisect in progress lives in the worktree's own administrative folder and goes with
/// it: the reading says so.
#[test]
fn an_operation_in_progress_in_the_folder_is_reported() {
    isolate_git!(an_operation_in_progress_in_the_folder_is_reported);
    let f = fixture();
    let wt = f.linked("busy");
    assert_eq!(
        f.repo
            .worktree_removal(&wt, &[])
            .expect("inspect")
            .operation,
        None
    );
    let admin = f.main.join(".git/worktrees/busy");
    fs::write(admin.join("BISECT_LOG"), "git bisect start\n").expect("state");
    let removal = f.repo.worktree_removal(&wt, &[]).expect("inspect");
    assert_eq!(removal.operation.as_deref(), Some("bisect"));
    // It is part of what was confirmed.
    fs::remove_file(admin.join("BISECT_LOG")).expect("state");
    f.repo
        .remove_worktree(&removal, &[])
        .expect_err("changed since");
    assert!(exists(&wt));
}

/// Git refuses a branch checked out in a worktree whose folder is gone, as if it were there.
/// The refusal says how to get out of it.
#[test]
fn checking_out_a_branch_of_a_missing_worktree_points_to_forgetting_it() {
    isolate_git!(checking_out_a_branch_of_a_missing_worktree_points_to_forgetting_it);
    let f = fixture();
    let wt = f.linked("topic");
    fs::remove_dir_all(&wt).expect("delete by hand");
    let error = f.repo.checkout_branch("topic").expect_err("git refuses");
    let text = error.to_string();
    assert!(
        text.contains("already used by worktree") || text.contains("already checked out"),
        "{text}"
    );
    assert!(text.contains("Forget missing worktrees"), "{text}");

    // A branch checked out in a folder that is there gets git's words alone.
    let there = f.linked("there");
    let error = f.repo.checkout_branch("there").expect_err("git refuses");
    assert!(!error.to_string().contains("Forget"), "{error}");
    assert!(exists(&there));
}
