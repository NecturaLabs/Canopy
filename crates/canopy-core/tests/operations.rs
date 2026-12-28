//! End-to-end tests of `canopy-core` against throwaway repositories built with the `git` CLI.

#![expect(
    clippy::expect_used,
    reason = "helpers outside #[test] functions may panic too: that is a failed test"
)]

#[path = "support/prepared.rs"]
mod prepared;
mod support;

use std::ffi::OsString;
use std::fs;
use std::path::Path;
use std::process::Command;
use std::sync::atomic::{AtomicUsize, Ordering};

use support::isolate_git;

use canopy_core::identity::{self, Scope, Source};
use canopy_core::ops::{HunkAction, MergeMode, ResetMode};
use canopy_core::{
    ChangeKind, Choice, ConfigScope, ConflictFile, ConflictKind, ConflictRegion, ConflictStyle,
    DiffSource, GitOptions, LineKind, MissingObjects, PullStrategy, PushDefault, RefKind, Repo,
    RepoState, Side, Whitespace,
};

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
        .env("GIT_COMMITTER_NAME", "Ada Lovelace")
        .env("GIT_COMMITTER_EMAIL", "ada@example.com")
        .output()
        .expect("git runs");
    assert!(
        out.status.success(),
        "git {args:?}: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    String::from_utf8_lossy(&out.stdout).into_owned()
}

/// `repo` making Canopy's own choices, whatever the git configuration of the developer running
/// the tests sets; a test of the configuration deciding turns following back on.
fn canopys_choices(repo: Repo) -> Repo {
    repo.set_options(GitOptions {
        follow_config: false,
        ..GitOptions::default()
    });
    repo
}

/// A repository with identity configured locally, so `Repo::commit` works without global config.
fn fixture() -> (tempfile::TempDir, Repo) {
    let dir = tempfile::tempdir().expect("tempdir");
    let p = dir.path();
    git(p, &["init", "-q", "-b", "main"]);
    prepared::configure(
        p,
        &[
            ("user.name", "Ada Lovelace"),
            ("user.email", "ada@example.com"),
            ("commit.gpgsign", "false"),
            ("tag.gpgsign", "false"),
            // Git for Windows sets core.autocrlf=true system-wide, which would rewrite
            // the fixtures' LF files as CRLF whenever git writes them.
            ("core.autocrlf", "false"),
        ],
    );
    fs::write(
        p.join("a.txt"),
        "one\ntwo\nthree\nfour\nfive\nsix\nseven\neight\nnine\nten\n",
    )
    .expect("write");
    git(p, &["add", "."]);
    git(p, &["commit", "-q", "-m", "feat: first"]);
    let repo = canopys_choices(Repo::open(p).expect("open"));
    (dir, repo)
}

/// A linear history in which the same tracked file changes at every candidate.
fn bisect_fixture() -> (tempfile::TempDir, Repo) {
    let (dir, repo) = fixture();
    for step in 1..=8 {
        fs::write(dir.path().join("a.txt"), format!("bisect-{step}\n")).expect("write");
        git(dir.path(), &["add", "--", "a.txt"]);
        git(
            dir.path(),
            &["commit", "-q", "-m", &format!("bisect-{step}")],
        );
    }
    (dir, repo)
}

#[test]
fn bisect_start_checks_out_gits_candidate_and_keeps_the_branch() {
    isolate_git!(bisect_start_checks_out_gits_candidate_and_keeps_the_branch);
    let (dir, repo) = bisect_fixture();
    let path = dir.path();
    let head = repo.head().expect("HEAD");
    let bad = head.oid.expect("bad");
    let good: canopy_core::Oid = git(path, &["rev-parse", "HEAD~8"])
        .trim()
        .parse()
        .expect("good");
    let candidate = git(path, &["rev-list", "--bisect", "HEAD", "^HEAD~8"]);
    repo.start_bisect(&head, Some(good), &|| true)
        .expect("start bisect");
    assert_eq!(repo.git().state(), git2::RepositoryState::Bisect);
    assert_eq!(git(path, &["rev-parse", "HEAD"]), candidate);
    assert_eq!(git(path, &["rev-parse", "main"]).trim(), bad.to_string());
    git(path, &["bisect", "reset"]);
    assert_eq!(repo.head().expect("HEAD").branch.as_deref(), Some("main"));
}

#[test]
fn bisect_start_with_only_bad_keeps_head_and_rejects_a_second_start() {
    isolate_git!(bisect_start_with_only_bad_keeps_head_and_rejects_a_second_start);
    let (dir, repo) = bisect_fixture();
    let path = dir.path();
    let head = repo.head().expect("HEAD");
    let bad = head.oid.expect("bad");
    repo.start_bisect(&head, None, &|| true)
        .expect("start bisect");
    assert_eq!(repo.git().state(), git2::RepositoryState::Bisect);
    assert_eq!(repo.head().expect("HEAD").oid, Some(bad));
    let before = git(path, &["bisect", "log"]);
    let error = repo
        .start_bisect(&head, None, &|| true)
        .expect_err("don't replace an active bisect");
    assert!(error.to_string().contains("already in progress"), "{error}");
    assert_eq!(git(path, &["bisect", "log"]), before);
    git(path, &["bisect", "good", "HEAD~8"]);
    assert_ne!(repo.head().expect("first candidate").oid, Some(bad));
}

#[test]
fn bisect_start_refuses_a_good_commit_after_the_bad_one() {
    isolate_git!(bisect_start_refuses_a_good_commit_after_the_bad_one);
    let (dir, repo) = bisect_fixture();
    let path = dir.path();
    let later: canopy_core::Oid = git(path, &["rev-parse", "HEAD"])
        .trim()
        .parse()
        .expect("later");
    git(path, &["switch", "-q", "-c", "older", "HEAD~3"]);
    let head = repo.head().expect("HEAD");
    let error = repo
        .start_bisect(&head, Some(later), &|| true)
        .expect_err("good after bad");
    assert!(error.to_string().contains("comes after"), "{error}");
    assert_eq!(repo.git().state(), git2::RepositoryState::Clean);
}

#[test]
fn bisect_first_good_from_history_reaches_gits_candidate() {
    isolate_git!(bisect_first_good_from_history_reaches_gits_candidate);
    let (dir, repo) = bisect_fixture();
    let path = dir.path();
    let head = repo.head().expect("main");
    let bad = head.oid.expect("bad");
    let good: canopy_core::Oid = git(path, &["rev-parse", "HEAD~8"])
        .trim()
        .parse()
        .expect("good");
    let expected = git(path, &["rev-list", "--bisect", "HEAD", "^HEAD~8"]);
    repo.start_bisect(&head, None, &|| true)
        .expect("start with only bad");
    let seen = repo
        .bisect_snapshot(&|| true)
        .expect("read")
        .expect("waiting session");
    assert_eq!(seen.waiting_for_good, Some(bad));
    // Git translates the log's status line; the state must not depend on its wording.
    let log_path = path.join(".git/BISECT_LOG");
    let english = fs::read_to_string(&log_path).expect("log");
    let translated: String = english
        .lines()
        .map(|line| {
            if line.starts_with("# status: ") {
                "# Status: warte auf gute Commit(s), schlechter Commit bekannt"
            } else {
                line
            }
        })
        .flat_map(|line| [line, "\n"])
        .collect();
    assert_ne!(translated, english, "the fixture logs Git's status line");
    fs::write(&log_path, &translated).expect("translated log");
    let translated_seen = repo
        .bisect_snapshot(&|| true)
        .expect("read")
        .expect("waiting session");
    assert_eq!(translated_seen.waiting_for_good, Some(bad));
    fs::write(&log_path, &english).expect("restore log");
    let before = git(path, &["bisect", "log"]);
    git(path, &["update-ref", "refs/bisect/bad", "HEAD~1"]);
    let stale = repo
        .bisect_first_good(&seen.reset, bad, good, &|| true)
        .expect_err("bad commit changed");
    assert!(stale.to_string().contains("changed"), "{stale}");
    assert_eq!(git(path, &["bisect", "log"]), before);
    git(path, &["update-ref", "refs/bisect/bad", "HEAD"]);
    repo.bisect_first_good(&seen.reset, bad, bad, &|| true)
        .expect_err("cannot use the bad commit");
    assert_eq!(git(path, &["bisect", "log"]), before);

    let message = repo
        .bisect_first_good(&seen.reset, bad, good, &|| true)
        .expect("set known good commit");
    assert!(message.contains("left after this"), "{message}");
    assert_eq!(git(path, &["rev-parse", "HEAD"]), expected);
    assert_eq!(git(path, &["rev-parse", "main"]).trim(), bad.to_string());
    let active = repo
        .bisect_snapshot(&|| true)
        .expect("read")
        .expect("active session");
    assert_eq!(active.waiting_for_good, None);
    assert!(matches!(
        active.view,
        Some(canopy_core::BisectView::Candidate(_))
    ));
    let after = git(path, &["bisect", "log"]);
    let stale = repo
        .bisect_first_good(&seen.reset, bad, good, &|| true)
        .expect_err("stale waiting session");
    assert!(stale.to_string().contains("changed"), "{stale}");
    assert_eq!(git(path, &["bisect", "log"]), after);
}

#[test]
fn bisect_first_good_works_after_terminal_start_and_keeps_edits_on_conflict() {
    isolate_git!(bisect_first_good_works_after_terminal_start_and_keeps_edits_on_conflict);
    let (dir, repo) = bisect_fixture();
    let path = dir.path();
    git(path, &["bisect", "start"]);
    let unseen_good = repo
        .bisect_snapshot(&|| true)
        .expect("read")
        .expect("bare start");
    assert_eq!(unseen_good.waiting_for_good, None);
    git(path, &["bisect", "bad"]);
    let seen = repo
        .bisect_snapshot(&|| true)
        .expect("read")
        .expect("waiting for good");
    assert_eq!(seen.waiting_for_good, repo.head().expect("HEAD").oid);
    let bad = seen.waiting_for_good.expect("known bad");
    let good = git(path, &["rev-parse", "HEAD~8"])
        .trim()
        .parse()
        .expect("good");
    fs::write(path.join("a.txt"), "local edits\n").expect("dirty fixture");
    let before = repo.head().expect("checkout");
    let error = repo
        .bisect_first_good(&seen.reset, bad, good, &|| true)
        .expect_err("Git refuses overwrite");
    assert!(matches!(error, canopy_core::Error::Cli { .. }), "{error}");
    assert_eq!(repo.head().expect("checkout"), before);
    assert_eq!(
        fs::read_to_string(path.join("a.txt")).expect("kept"),
        "local edits\n"
    );
}

#[test]
fn bisect_start_refuses_a_stale_bad_commit_and_keeps_dirty_bytes() {
    isolate_git!(bisect_start_refuses_a_stale_bad_commit_and_keeps_dirty_bytes);
    let (dir, repo) = bisect_fixture();
    let path = dir.path();
    let head = repo.head().expect("HEAD");
    let bad = head.oid.expect("bad");
    let good: canopy_core::Oid = git(path, &["rev-parse", "HEAD~8"])
        .trim()
        .parse()
        .expect("good");
    let stale = canopy_core::HeadInfo {
        oid: Some(good),
        ..head.clone()
    };
    let wrong = repo
        .start_bisect(&stale, None, &|| true)
        .expect_err("stale HEAD");
    assert!(wrong.to_string().contains("checkout changed"), "{wrong}");
    git(path, &["switch", "-q", "-c", "same-tip"]);
    let wrong = repo
        .start_bisect(&head, None, &|| true)
        .expect_err("same commit on a different branch");
    assert!(wrong.to_string().contains("checkout changed"), "{wrong}");
    git(path, &["switch", "-q", "main"]);
    assert_eq!(repo.git().state(), git2::RepositoryState::Clean);

    fs::write(path.join("a.txt"), "unsaved local bytes\n").expect("dirty fixture");
    let error = repo
        .start_bisect(&head, Some(good), &|| true)
        .expect_err("checkout would overwrite edits");
    assert!(matches!(error, canopy_core::Error::Cli { .. }), "{error}");
    assert_eq!(
        fs::read_to_string(path.join("a.txt")).expect("file kept"),
        "unsaved local bytes\n"
    );
    assert_eq!(repo.head().expect("HEAD").oid, Some(bad));
}

#[test]
fn bisect_start_is_bound_to_the_current_worktree() {
    isolate_git!(bisect_start_is_bound_to_the_current_worktree);
    let (dir, main) = bisect_fixture();
    let root = tempfile::tempdir().expect("worktree root");
    let linked = root.path().join("linked");
    git(
        dir.path(),
        &[
            "worktree",
            "add",
            "-q",
            "-b",
            "linked",
            &linked.to_string_lossy(),
        ],
    );
    let repo = Repo::open(&linked).expect("linked repository");
    let head = repo.head().expect("HEAD");
    let bad = head.oid.expect("bad");
    let good: canopy_core::Oid = git(&linked, &["rev-parse", "HEAD~8"])
        .trim()
        .parse()
        .expect("good");
    repo.start_bisect(&head, Some(good), &|| true)
        .expect("start bisect in linked folder");
    assert_eq!(repo.git().state(), git2::RepositoryState::Bisect);
    assert_eq!(main.git().state(), git2::RepositoryState::Clean);
    assert_eq!(main.head().expect("main HEAD").oid, Some(bad));
    assert_ne!(repo.head().expect("linked HEAD").oid, Some(bad));
}

#[test]
#[expect(
    clippy::disallowed_methods,
    reason = "probe the installed Git for the no-lazy-fetch capability"
)]
fn bisect_progress_matches_the_checkout_message_even_at_an_uneven_split() {
    isolate_git!(bisect_progress_matches_the_checkout_message_even_at_an_uneven_split);
    let (dir, _repo) = bisect_fixture();
    let path = dir.path();
    let supports_no_fetch = Command::new("git")
        .args(["--no-lazy-fetch", "--version"])
        .output()
        .expect("Git runs")
        .status
        .success();
    let message = git(path, &["bisect", "start", "HEAD", "HEAD~3"]);
    assert!(
        message.contains("0 revisions left to test after this (roughly 1 step)"),
        "{message}"
    );
    let repo = Repo::open(path).expect("reopen");
    let seen = repo
        .bisect_snapshot(&|| true)
        .expect("read")
        .expect("candidate");
    assert!(seen.can_estimate);
    let progress = repo
        .bisect_progress(&seen, &|| true)
        .expect("read progress");
    if supports_no_fetch {
        assert_eq!(
            progress,
            Some(canopy_core::BisectProgress {
                revisions: 0,
                steps: 1
            })
        );
    } else {
        assert_eq!(progress, None);
    }
    assert_eq!(
        repo.bisect_progress(&seen, &|| false)
            .expect("trust revoked"),
        None
    );
}

#[test]
fn bisect_progress_is_not_guessed_for_path_filters_or_skipped_commits() {
    isolate_git!(bisect_progress_is_not_guessed_for_path_filters_or_skipped_commits);
    let (dir, repo) = bisect_fixture();
    let path = dir.path();
    git(path, &["bisect", "start", "HEAD", "HEAD~8", "--", "a.txt"]);
    let filtered = repo
        .bisect_snapshot(&|| true)
        .expect("read")
        .expect("path-limited");
    assert!(!filtered.can_estimate);
    assert_eq!(
        repo.bisect_progress(&filtered, &|| true)
            .expect("no attempt"),
        None
    );
    git(path, &["bisect", "reset"]);

    git(path, &["bisect", "start", "HEAD", "HEAD~8"]);
    git(path, &["bisect", "skip"]);
    let skipped = repo
        .bisect_snapshot(&|| true)
        .expect("read")
        .expect("skipped");
    assert!(!skipped.can_estimate);
    assert_eq!(
        repo.bisect_progress(&skipped, &|| true)
            .expect("no attempt"),
        None
    );
}

#[test]
fn bisect_history_marks_are_read_from_git_after_reopening_and_clear_on_reset() {
    use canopy_core::BisectMark;
    isolate_git!(bisect_history_marks_are_read_from_git_after_reopening_and_clear_on_reset);
    let (dir, repo) = bisect_fixture();
    let path = dir.path();
    let bad = repo.head().expect("HEAD").oid.expect("bad");
    let good: canopy_core::Oid = git(path, &["rev-parse", "HEAD~8"])
        .trim()
        .parse()
        .expect("good");
    git(path, &["bisect", "start", "HEAD", "HEAD~8"]);
    let skipped = repo.head().expect("candidate").oid.expect("checked out");
    git(path, &["bisect", "skip"]);
    let reopened = Repo::open(path).expect("reopen");
    let seen = reopened
        .bisect_snapshot(&|| true)
        .expect("read")
        .expect("bisect");
    assert_eq!(seen.marks.len(), 3);
    assert_eq!(seen.marks.get(&bad), Some(&BisectMark::Bad));
    assert_eq!(seen.marks.get(&good), Some(&BisectMark::Good));
    assert_eq!(seen.marks.get(&skipped), Some(&BisectMark::Skip));
    reopened.reset_bisect(&seen.reset, &|| true).expect("reset");
    assert!(reopened.bisect_snapshot(&|| true).expect("read").is_none());
}

#[test]
fn bisect_mark_advances_gits_candidate_then_refuses_stale_confirmation() {
    use canopy_core::BisectMark;
    isolate_git!(bisect_mark_advances_gits_candidate_then_refuses_stale_confirmation);
    let (dir, repo) = bisect_fixture();
    let path = dir.path();
    git(path, &["bisect", "start", "HEAD", "HEAD~8"]);
    let seen = repo
        .bisect_candidate(&|| true)
        .expect("candidate")
        .expect("offered");
    assert_eq!(Some(seen.oid), repo.head().expect("HEAD").oid);
    let message = repo
        .mark_bisect(&seen, BisectMark::Good, &|| true)
        .expect("advance");
    assert!(message.contains("left after this"), "{message}");
    let next = repo
        .bisect_candidate(&|| true)
        .expect("candidate")
        .expect("next");
    assert_ne!(seen.oid, next.oid);
    let log = git(path, &["bisect", "log"]);
    let refusal = repo
        .mark_bisect(&seen, BisectMark::Bad, &|| true)
        .expect_err("stale");
    assert!(refusal.to_string().contains("changed"), "{refusal}");
    assert_eq!(git(path, &["bisect", "log"]), log);
    let _ = repo
        .mark_bisect(&next, BisectMark::Skip, &|| true)
        .expect("skip");
    let log = git(path, &["bisect", "log"]);
    assert!(
        log.contains(&format!("git bisect skip {}", next.oid)),
        "{log}"
    );
}

#[test]
fn bisect_reset_returns_to_the_branch_from_an_active_or_waiting_session() {
    isolate_git!(bisect_reset_returns_to_the_branch_from_an_active_or_waiting_session);
    let (dir, repo) = bisect_fixture();
    let path = dir.path();
    let start = repo.head().expect("main");
    fs::write(path.join("untracked.txt"), "keep").expect("untracked fixture");
    for bounds in [&["HEAD", "HEAD~8"][..], &["HEAD"][..]] {
        let mut args = vec!["bisect", "start"];
        args.extend_from_slice(bounds);
        git(path, &args);
        let seen = repo
            .bisect_snapshot(&|| true)
            .expect("read")
            .expect("session");
        assert_eq!(seen.view.is_some(), bounds.len() == 2);
        repo.reset_bisect(&seen.reset, &|| true).expect("return");
        assert_eq!(repo.head().expect("HEAD"), start);
        assert_eq!(repo.git().state(), git2::RepositoryState::Clean);
        assert_eq!(git(path, &["for-each-ref", "refs/bisect/"]), "");
        assert_eq!(
            fs::read_to_string(path.join("untracked.txt")).expect("kept"),
            "keep"
        );
    }
}

#[test]
fn bisect_reset_after_the_result_restores_the_original_detached_checkout() {
    isolate_git!(bisect_reset_after_the_result_restores_the_original_detached_checkout);
    let (dir, repo) = bisect_fixture();
    let path = dir.path();
    git(path, &["switch", "--detach", "main~1"]);
    let start = repo.head().expect("original detached commit");
    git(path, &["bisect", "start", "HEAD", "HEAD~2"]);
    git(path, &["bisect", "good"]);
    let seen = repo
        .bisect_snapshot(&|| true)
        .expect("read")
        .expect("session");
    assert!(
        matches!(seen.view, Some(canopy_core::BisectView::FirstBad(ref result))
        if Some(result.oid) == start.oid)
    );
    assert_ne!(repo.head().expect("testing checkout"), start);
    repo.reset_bisect(&seen.reset, &|| true).expect("return");
    assert_eq!(repo.head().expect("HEAD"), start);
    assert_eq!(repo.git().state(), git2::RepositoryState::Clean);
}

#[test]
fn bisect_reset_keeps_a_dirty_file_and_rejects_a_stale_snapshot() {
    isolate_git!(bisect_reset_keeps_a_dirty_file_and_rejects_a_stale_snapshot);
    let (dir, repo) = bisect_fixture();
    let path = dir.path();
    git(path, &["bisect", "start", "HEAD", "HEAD~8"]);
    let seen = repo
        .bisect_snapshot(&|| true)
        .expect("read")
        .expect("session");
    let log = git(path, &["bisect", "log"]);
    fs::write(
        path.join("a.txt"),
        "local edits
",
    )
    .expect("dirty fixture");
    let denied = repo
        .reset_bisect(&seen.reset, &|| true)
        .expect_err("Git refuses to overwrite");
    assert!(matches!(denied, canopy_core::Error::Cli { .. }), "{denied}");
    assert!(
        denied.to_string().contains("would overwrite local files"),
        "{denied}"
    );
    assert!(
        denied.to_string().contains("a.txt"),
        "Git's file list: {denied}"
    );
    assert!(
        !denied.to_string().contains("git bisect reset <commit>"),
        "{denied}"
    );
    assert_eq!(repo.head().expect("checkout"), seen.reset.head);
    assert_eq!(git(path, &["bisect", "log"]), log);
    assert_eq!(
        fs::read_to_string(path.join("a.txt")).expect("kept"),
        "local edits
"
    );
    git(path, &["restore", "a.txt"]);
    git(path, &["bisect", "good"]);
    let newer_log = git(path, &["bisect", "log"]);
    let stale = repo
        .reset_bisect(&seen.reset, &|| true)
        .expect_err("stale session");
    assert!(stale.to_string().contains("changed"), "{stale}");
    assert_eq!(git(path, &["bisect", "log"]), newer_log);
    assert_eq!(repo.git().state(), git2::RepositoryState::Bisect);
}

#[test]
fn bisect_reset_refuses_the_same_log_and_candidate_with_a_different_return_branch() {
    isolate_git!(bisect_reset_refuses_the_same_log_and_candidate_with_a_different_return_branch);
    let (dir, repo) = bisect_fixture();
    let path = dir.path();
    git(path, &["bisect", "start", "HEAD", "HEAD~8"]);
    let seen = repo
        .bisect_snapshot(&|| true)
        .expect("read")
        .expect("session");
    let log = git(path, &["bisect", "log"]);
    git(path, &["bisect", "reset"]);
    git(path, &["switch", "-c", "same-tip-return"]);
    git(path, &["bisect", "start", "HEAD", "HEAD~8"]);
    assert_eq!(repo.head().expect("same candidate"), seen.reset.head);
    assert_eq!(git(path, &["bisect", "log"]), log);
    let stale = repo
        .reset_bisect(&seen.reset, &|| true)
        .expect_err("return branch changed");
    assert!(stale.to_string().contains("changed"), "{stale}");
    assert_eq!(repo.git().state(), git2::RepositoryState::Bisect);
    assert_eq!(git(path, &["bisect", "log"]), log);
}

#[test]
fn bisect_reset_rechecks_trust_after_reading_the_target() {
    use std::cell::Cell;
    isolate_git!(bisect_reset_rechecks_trust_after_reading_the_target);
    let (dir, repo) = bisect_fixture();
    let path = dir.path();
    git(path, &["bisect", "start", "HEAD", "HEAD~8"]);
    let count = Cell::new(0u8);
    let seen = repo
        .bisect_snapshot(&|| {
            count.set(count.get() + 1);
            true
        })
        .expect("read")
        .expect("session");
    let before = git(path, &["bisect", "log"]);
    let allowed_reads = count.replace(0);
    let denied = repo
        .reset_bisect(&seen.reset, &|| {
            count.set(count.get() + 1);
            count.get() <= allowed_reads
        })
        .expect_err("trust withdrawn before reset");
    assert!(
        denied.to_string().contains("Trust this worktree"),
        "{denied}"
    );
    assert_eq!(git(path, &["bisect", "log"]), before);
    assert_eq!(repo.head().expect("checkout"), seen.reset.head);
}

#[test]
fn bisect_can_take_over_after_a_bare_terminal_start() {
    isolate_git!(bisect_can_take_over_after_a_bare_terminal_start);
    let (dir, repo) = bisect_fixture();
    let path = dir.path();
    git(path, &["bisect", "start"]);
    git(path, &["bisect", "bad"]);
    assert!(
        repo.bisect_candidate(&|| true)
            .expect("read while waiting")
            .is_none()
    );
    git(path, &["bisect", "good", "main~8"]);
    let candidate = repo
        .bisect_candidate(&|| true)
        .expect("read")
        .expect("a checkout to test");
    assert_eq!(Some(candidate.oid), repo.head().expect("HEAD").oid);
    repo.mark_bisect(&candidate, canopy_core::BisectMark::Good, &|| true)
        .expect("mark the candidate picked by Git");
    assert!(git(path, &["bisect", "log"]).contains(&format!("git bisect good {}", candidate.oid)));
}

#[test]
fn bisect_mark_rechecks_the_log_even_when_the_checked_out_commit_matches() {
    use canopy_core::BisectMark;
    isolate_git!(bisect_mark_rechecks_the_log_even_when_the_checked_out_commit_matches);
    let (dir, repo) = bisect_fixture();
    let path = dir.path();
    git(path, &["bisect", "start", "HEAD", "HEAD~8"]);
    let seen = repo
        .bisect_candidate(&|| true)
        .expect("candidate")
        .expect("offered");
    git(path, &["bisect", "good", "main~8"]);
    let fresh = repo
        .bisect_candidate(&|| true)
        .expect("candidate")
        .expect("offered");
    assert_eq!(fresh.oid, seen.oid, "Git kept the same candidate");
    assert_ne!(fresh, seen, "Git recorded the repeated mark");
    let before = git(path, &["bisect", "log"]);
    repo.mark_bisect(&seen, BisectMark::Bad, &|| true)
        .expect_err("the session log changed");
    assert_eq!(git(path, &["bisect", "log"]), before);
}

#[test]
fn bisect_mark_rechecks_trust_after_the_candidate_reads() {
    use canopy_core::BisectMark;
    use std::cell::Cell;
    isolate_git!(bisect_mark_rechecks_trust_after_the_candidate_reads);
    let (dir, repo) = bisect_fixture();
    let path = dir.path();
    git(path, &["bisect", "start", "HEAD", "HEAD~8"]);
    let queries = Cell::new(0u8);
    let candidate = repo
        .bisect_candidate(&|| {
            queries.set(queries.get() + 1);
            true
        })
        .expect("trusted read")
        .expect("candidate");
    let before = git(path, &["bisect", "log"]);
    let limit = queries.replace(0);
    let error = repo
        .mark_bisect(&candidate, BisectMark::Good, &|| {
            queries.set(queries.get() + 1);
            queries.get() <= limit
        })
        .expect_err("trust withdrawn before marking");
    assert!(error.to_string().contains("Trust this worktree"), "{error}");
    assert_eq!(git(path, &["bisect", "log"]), before);
    assert_eq!(repo.head().expect("HEAD").oid, Some(candidate.oid));
}

#[test]
fn bisect_mark_preserves_dirty_files_when_git_refuses_to_advance() {
    use canopy_core::BisectMark;
    isolate_git!(bisect_mark_preserves_dirty_files_when_git_refuses_to_advance);
    let (dir, repo) = bisect_fixture();
    let path = dir.path();
    git(path, &["bisect", "start", "HEAD", "HEAD~8"]);
    let seen = repo
        .bisect_candidate(&|| true)
        .expect("candidate")
        .expect("offered");
    fs::write(path.join("a.txt"), "local edits\n").expect("dirty fixture");
    let error = repo
        .mark_bisect(&seen, BisectMark::Good, &|| true)
        .expect_err("checkout would overwrite edits");
    assert!(matches!(error, canopy_core::Error::Cli { .. }), "{error}");
    assert_eq!(
        fs::read_to_string(path.join("a.txt")).expect("file kept"),
        "local edits\n"
    );
    assert_eq!(repo.head().expect("HEAD").oid, Some(seen.oid));
}

#[test]
fn bisect_mark_reports_the_first_bad_commit_without_marking_after_finish() {
    use canopy_core::BisectMark;
    isolate_git!(bisect_mark_reports_the_first_bad_commit_without_marking_after_finish);
    let (dir, repo) = bisect_fixture();
    let path = dir.path();
    let bad = repo.head().expect("HEAD").oid.expect("bad");
    git(path, &["bisect", "start", "HEAD", "HEAD~2"]);
    let seen = repo
        .bisect_candidate(&|| true)
        .expect("candidate")
        .expect("offered");
    assert_ne!(seen.oid, bad);
    assert_eq!(
        repo.mark_bisect(&seen, BisectMark::Good, &|| true)
            .expect("first bad"),
        format!("First bad commit: {}", canopy_core::short_id(bad))
    );
    assert!(
        repo.bisect_candidate(&|| true)
            .expect("finished state")
            .is_none()
    );
    let Some(canopy_core::BisectView::FirstBad(result)) =
        repo.bisect_view(&|| true).expect("read result")
    else {
        panic!("Git reported a first bad commit");
    };
    assert_eq!(result.oid, bad);
    assert_eq!(result.subject.as_deref(), Some("bisect-8"));
    assert_eq!(result.author.as_deref(), Some("Ada Lovelace"));
}

#[test]
fn bisect_mark_is_not_offered_for_unstarted_unsupported_or_wrong_checkouts() {
    isolate_git!(bisect_mark_is_not_offered_for_unstarted_unsupported_or_wrong_checkouts);
    let (dir, repo) = bisect_fixture();
    let path = dir.path();
    assert!(repo.bisect_candidate(&|| true).expect("clean").is_none());

    git(path, &["switch", "-q", "--detach", "HEAD"]);
    git(path, &["bisect", "start", "HEAD"]);
    assert!(
        repo.bisect_candidate(&|| true)
            .expect("waiting for good")
            .is_none()
    );
    git(path, &["bisect", "reset"]);

    git(
        path,
        &["bisect", "start", "--no-checkout", "HEAD", "HEAD~8"],
    );
    assert!(
        repo.bisect_candidate(&|| true)
            .expect("no checkout")
            .is_none()
    );
    assert!(
        repo.bisect_snapshot(&|| true)
            .expect("no checkout")
            .is_none()
    );
    git(path, &["bisect", "reset"]);

    git(
        path,
        &[
            "bisect",
            "start",
            "--term-old=works",
            "--term-new=broken",
            "HEAD",
            "HEAD~8",
        ],
    );
    assert!(
        repo.bisect_candidate(&|| true)
            .expect("custom terms")
            .is_none()
    );
    assert!(
        repo.bisect_snapshot(&|| true)
            .expect("custom terms")
            .is_none()
    );
    git(path, &["bisect", "reset"]);

    git(path, &["bisect", "start", "HEAD", "HEAD~8"]);
    assert!(
        repo.bisect_candidate(&|| true)
            .expect("candidate")
            .is_some()
    );
    git(path, &["switch", "-q", "--detach", "HEAD~1"]);
    assert!(
        repo.bisect_candidate(&|| true)
            .expect("wrong checkout")
            .is_none()
    );
}

#[test]
fn bisect_candidate_cannot_be_marked_in_another_worktree() {
    use canopy_core::BisectMark;
    isolate_git!(bisect_candidate_cannot_be_marked_in_another_worktree);
    let (dir, main) = bisect_fixture();
    let path = dir.path();
    let root = tempfile::tempdir().expect("worktree root");
    let linked_path = root.path().join("linked");
    git(
        path,
        &[
            "worktree",
            "add",
            "-q",
            "-b",
            "linked",
            &linked_path.to_string_lossy(),
        ],
    );
    let linked = Repo::open(&linked_path).expect("linked repository");
    git(path, &["bisect", "start", "HEAD", "HEAD~8"]);
    git(&linked_path, &["bisect", "start", "HEAD", "HEAD~8"]);
    let target = main
        .bisect_candidate(&|| true)
        .expect("main candidate")
        .expect("offered");
    assert_eq!(Some(target.oid), linked.head().expect("linked HEAD").oid);
    let before = git(&linked_path, &["bisect", "log"]);
    linked
        .mark_bisect(&target, BisectMark::Good, &|| true)
        .expect_err("different worktree");
    assert_eq!(git(&linked_path, &["bisect", "log"]), before);
}

#[test]
fn commits_ignore_inherited_global_hooks() {
    isolate_git!(
        commits_ignore_inherited_global_hooks,
        before_isolation = check_inherited_global_hooks
    );
    let dir = hook_fixture();
    let p = dir.path();
    let repo = canopys_choices(Repo::open(p).expect("open"));
    repo.stage(&["a.txt".into()]).expect("stage");
    repo.commit("first", false, false).expect("commit");
    assert_eq!(git(p, &["log", "-1", "--format=%s"]).trim(), "first");
}

#[test]
#[expect(
    clippy::disallowed_methods,
    reason = "the command only carries an environment to inspect"
)]
fn isolation_removes_every_inherited_git_variable() {
    isolate_git!(isolation_removes_every_inherited_git_variable);
    let hostile = [
        "GIT_TEMPLATE_DIR",
        "GIT_NAMESPACE",
        "GIT_DIFF_OPTS",
        "GIT_ATTR_SOURCE",
        "GIT_SOME_FUTURE_SETTING",
        "git_lowercase",
        "EMAIL",
    ];
    let kept = ["HOME", "PATH", "NOT_GIT_SETTING", "GITHUB_TOKEN"];
    let mut child = Command::new("git");
    support::remove_inherited_git_variables(
        &mut child,
        hostile.iter().chain(&kept).map(OsString::from),
    );
    let mut removed: Vec<_> = child
        .get_envs()
        .filter(|(_, value)| value.is_none())
        .map(|(name, _)| name.to_string_lossy().into_owned())
        .collect();
    removed.sort();
    let mut expected = hostile.map(String::from);
    expected.sort();
    assert_eq!(removed, expected);
}

/// Run the control in the intermediate child before launching the isolated child.
#[expect(
    clippy::disallowed_methods,
    reason = "the control drives plain git with the inherited global config"
)]
fn check_inherited_global_hooks(test: &str) -> bool {
    const HOSTILE_CONFIG: &str = "CANOPY_TEST_HOSTILE_CONFIG";
    if std::env::var_os(HOSTILE_CONFIG).is_none() {
        let home = tempfile::tempdir().expect("private home");
        let global = home.path().join("gitconfig");
        fs::write(&global, "[core]\n\thooksPath = hooks\n").expect("global config");
        support::assert_test_passed(
            test,
            support::test_command(test, home.path()).env(HOSTILE_CONFIG, "1"),
        );
        return false;
    }

    let dir = hook_fixture();
    git(dir.path(), &["add", "a.txt"]);
    let out = Command::new("git")
        .current_dir(dir.path())
        .args(["commit", "-m", "control"])
        .output()
        .expect("git commit runs");
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(
        !out.status.success() && stderr.contains("inherited pre-commit hook ran"),
        "the control commit did not fail on the inherited pre-commit hook: either the hook could not run (a temp directory mounted noexec?) or git ignored core.hooksPath. Got {}:\n{stderr}",
        out.status,
    );
    true
}

fn hook_fixture() -> tempfile::TempDir {
    let dir = tempfile::tempdir().expect("repository");
    let p = dir.path();
    git(p, &["init", "-q", "-b", "main"]);
    configure(p);
    let hooks = p.join("hooks");
    fs::create_dir(&hooks).expect("hooks directory");
    let hook = hooks.join("pre-commit");
    fs::write(
        &hook,
        "#!/bin/sh\necho 'inherited pre-commit hook ran' >&2\nexit 1\n",
    )
    .expect("write hook");
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(&hook, fs::Permissions::from_mode(0o755)).expect("chmod hook");
    }
    fs::write(p.join("a.txt"), "first\n").expect("write file");
    dir
}

#[test]
fn snapshot_reads_head_branches_and_graph() {
    isolate_git!(snapshot_reads_head_branches_and_graph);
    let (dir, repo) = fixture();
    let p = dir.path();
    git(p, &["switch", "-q", "-c", "feature"]);
    fs::write(p.join("b.txt"), "b\n").expect("write");
    git(p, &["add", "."]);
    git(p, &["commit", "-q", "-m", "feat: b"]);
    git(p, &["switch", "-q", "main"]);
    fs::write(p.join("c.txt"), "c\n").expect("write");
    git(p, &["add", "."]);
    git(p, &["commit", "-q", "-m", "feat: c"]);
    git(p, &["merge", "-q", "--no-ff", "--no-edit", "feature"]);
    git(p, &["tag", "v1"]);

    let snap = repo.snapshot(100).expect("snapshot");
    assert_eq!(snap.head.branch.as_deref(), Some("main"));
    assert_eq!(snap.branches.len(), 2);
    assert!(snap.branches[0].is_head);
    assert_eq!(snap.commits.len(), 4);
    assert_eq!(snap.graph.len(), 4);
    assert!(snap.graph[0].is_merge);
    assert_eq!(snap.tags.len(), 1);
    let labels = &snap.refs[&snap.commits[0].oid];
    assert!(
        labels
            .iter()
            .any(|l| l.kind == RefKind::CurrentBranch && l.name == "main")
    );
    assert!(
        labels
            .iter()
            .any(|l| l.kind == RefKind::Tag && l.name == "v1")
    );
    assert!(!snap.truncated);
    assert!(repo.snapshot(2).expect("snapshot").truncated);
}

#[test]
fn stage_unstage_discard_and_commit() {
    isolate_git!(stage_unstage_discard_and_commit);
    let (dir, repo) = fixture();
    let p = dir.path();
    fs::write(p.join("a.txt"), "changed\n").expect("write");
    fs::write(p.join("new.txt"), "new\n").expect("write");

    let st = repo.snapshot(10).expect("snapshot").status;
    assert_eq!(st.unstaged.len(), 2);
    assert!(
        st.unstaged
            .iter()
            .any(|f| f.path == "new.txt" && f.kind == ChangeKind::Untracked)
    );

    repo.stage(&["a.txt".into()]).expect("stage");
    let st = repo.snapshot(10).expect("snapshot").status;
    assert_eq!(st.staged.len(), 1);
    assert_eq!(st.staged[0].kind, ChangeKind::Modified);

    repo.unstage(&["a.txt".into()]).expect("unstage");
    let staged = repo.snapshot(10).expect("snapshot").status.staged;
    assert!(staged.is_empty(), "{staged:?}");

    let untracked = repo.snapshot(10).expect("snapshot").status.unstaged;
    repo.discard(&untracked).expect("discard");
    assert!(repo.snapshot(10).expect("snapshot").status.is_clean());
    assert!(!p.join("new.txt").exists());

    fs::write(p.join("a.txt"), "again\n").expect("write");
    repo.stage_all_except_repositories().expect("stage all");
    let oid = repo
        .commit("fix: change a\n\nBody.", false, false)
        .expect("commit");
    let details = repo
        .commit_details(oid, MissingObjects::Fail)
        .expect("details");
    assert_eq!(details.message.trim(), "fix: change a\n\nBody.");
    assert_eq!(details.files.len(), 1);
    assert_eq!(details.files[0].path, "a.txt");

    repo.commit("fix: reworded", true, false).expect("amend");
    assert_eq!(
        repo.head_message().expect("message").trim(),
        "fix: reworded"
    );
}

#[test]
fn hunk_staging_stages_only_the_chosen_hunk() {
    isolate_git!(hunk_staging_stages_only_the_chosen_hunk);
    let (dir, repo) = fixture();
    let p = dir.path();
    fs::write(
        p.join("a.txt"),
        "ONE\ntwo\nthree\nfour\nfive\nsix\nseven\neight\nnine\nTEN\n",
    )
    .expect("write");

    let d = repo
        .file_diff(
            &DiffSource::Unstaged,
            "a.txt",
            None,
            1,
            Whitespace::Show,
            MissingObjects::Fail,
        )
        .expect("diff");
    assert_eq!(d.hunks.len(), 2, "{d:#?}");
    assert_eq!(d.additions, 2);
    assert!(
        d.hunks[0]
            .lines
            .iter()
            .any(|l| l.kind == LineKind::Added && l.text == "ONE")
    );

    repo.apply_hunk(HunkAction::Stage, "a.txt", 1, d.hunks[1].key(), 1)
        .expect("stage hunk");
    let staged = repo
        .file_diff(
            &DiffSource::Staged,
            "a.txt",
            None,
            1,
            Whitespace::Show,
            MissingObjects::Fail,
        )
        .expect("staged");
    assert_eq!(staged.hunks.len(), 1);
    assert!(staged.hunks[0].lines.iter().any(|l| l.text == "TEN"));
    let unstaged = repo
        .file_diff(
            &DiffSource::Unstaged,
            "a.txt",
            None,
            1,
            Whitespace::Show,
            MissingObjects::Fail,
        )
        .expect("unstaged");
    assert_eq!(unstaged.hunks.len(), 1);
    assert!(unstaged.hunks[0].lines.iter().any(|l| l.text == "ONE"));

    repo.apply_hunk(HunkAction::Unstage, "a.txt", 0, staged.hunks[0].key(), 1)
        .expect("unstage hunk");
    let hunks = repo
        .file_diff(
            &DiffSource::Staged,
            "a.txt",
            None,
            1,
            Whitespace::Show,
            MissingObjects::Fail,
        )
        .expect("staged")
        .hunks;
    assert!(hunks.is_empty(), "{hunks:?}");

    let d = repo
        .file_diff(
            &DiffSource::Unstaged,
            "a.txt",
            None,
            1,
            Whitespace::Show,
            MissingObjects::Fail,
        )
        .expect("diff");
    repo.apply_hunk(HunkAction::Discard, "a.txt", 0, d.hunks[0].key(), 1)
        .expect("discard hunk");
    let left = fs::read_to_string(p.join("a.txt")).expect("read");
    assert!(
        left.starts_with("one\n") && left.ends_with("TEN\n"),
        "{left}"
    );

    // A stale key is refused rather than applying the wrong hunk.
    let err = repo.apply_hunk(HunkAction::Stage, "a.txt", 0, (9, 9, 9, 9), 1);
    assert!(err.is_err());
}

/// The index blob of `path` (`git show :path`).
fn index_blob(dir: &Path, path: &str) -> String {
    git(dir, &["show", &format!(":{path}")])
}

#[test]
fn hunk_staging_works_without_context_lines() {
    isolate_git!(hunk_staging_works_without_context_lines);
    // With context 0 every hunk sits in the middle of the file with nothing around it to anchor
    // it; git apply needs --unidiff-zero for that (recorded with git 2.43: `git diff -U0 >p;
    // git apply --cached p` fails with "patch failed", `--unidiff-zero` applies it).
    let (dir, repo) = fixture();
    let p = dir.path();
    let original = "one\ntwo\nthree\nfour\nfive\nsix\nseven\neight\nnine\nten\n";
    fs::write(
        p.join("a.txt"),
        "ONE\ntwo\nthree\nfour\nFIVE\nsix\nseven\neight\nnine\nTEN\n",
    )
    .expect("write");
    let d = repo
        .file_diff(
            &DiffSource::Unstaged,
            "a.txt",
            None,
            0,
            Whitespace::Show,
            MissingObjects::Fail,
        )
        .expect("diff");
    assert_eq!(d.hunks.len(), 3, "{d:#?}");

    repo.apply_hunk(HunkAction::Stage, "a.txt", 1, d.hunks[1].key(), 0)
        .expect("stage the middle hunk");
    assert_eq!(
        index_blob(p, "a.txt"),
        "one\ntwo\nthree\nfour\nFIVE\nsix\nseven\neight\nnine\nten\n"
    );

    let staged = repo
        .file_diff(
            &DiffSource::Staged,
            "a.txt",
            None,
            0,
            Whitespace::Show,
            MissingObjects::Fail,
        )
        .expect("staged");
    assert_eq!(staged.hunks.len(), 1);
    repo.apply_hunk(HunkAction::Unstage, "a.txt", 0, staged.hunks[0].key(), 0)
        .expect("unstage the middle hunk");
    assert_eq!(index_blob(p, "a.txt"), original);

    let d = repo
        .file_diff(
            &DiffSource::Unstaged,
            "a.txt",
            None,
            0,
            Whitespace::Show,
            MissingObjects::Fail,
        )
        .expect("diff");
    repo.apply_hunk(HunkAction::Discard, "a.txt", 1, d.hunks[1].key(), 0)
        .expect("discard the middle hunk");
    assert_eq!(
        fs::read_to_string(p.join("a.txt")).expect("read"),
        "ONE\ntwo\nthree\nfour\nfive\nsix\nseven\neight\nnine\nTEN\n"
    );
    assert_eq!(index_blob(p, "a.txt"), original);

    // A pure insertion in the middle (`@@ -5,0 +6 @@`) and a pure deletion work too.
    fs::write(
        p.join("a.txt"),
        "one\ntwo\nthree\nfour\nfive\nNEW\nsix\nseven\nnine\nten\n",
    )
    .expect("write");
    let d = repo
        .file_diff(
            &DiffSource::Unstaged,
            "a.txt",
            None,
            0,
            Whitespace::Show,
            MissingObjects::Fail,
        )
        .expect("diff");
    assert_eq!(d.hunks.len(), 2, "{d:#?}");
    repo.apply_hunk(HunkAction::Stage, "a.txt", 0, d.hunks[0].key(), 0)
        .expect("stage the insertion");
    assert_eq!(
        index_blob(p, "a.txt"),
        "one\ntwo\nthree\nfour\nfive\nNEW\nsix\nseven\neight\nnine\nten\n"
    );
    let d = repo
        .file_diff(
            &DiffSource::Unstaged,
            "a.txt",
            None,
            0,
            Whitespace::Show,
            MissingObjects::Fail,
        )
        .expect("diff");
    repo.apply_hunk(HunkAction::Stage, "a.txt", 0, d.hunks[0].key(), 0)
        .expect("stage the deletion");
    assert_eq!(
        index_blob(p, "a.txt"),
        "one\ntwo\nthree\nfour\nfive\nNEW\nsix\nseven\nnine\nten\n"
    );
}

#[test]
fn hunk_staging_handles_unusual_paths() {
    isolate_git!(hunk_staging_handles_unusual_paths);
    // `git diff` C-quotes names with quotes, control characters or non-ASCII bytes and ends a
    // name containing a space with a tab on the ---/+++ lines; the hunk patch must do the same.
    let (dir, repo) = fixture();
    let p = dir.path();
    let mut names = vec!["my notes.txt", "caf\u{e9} \"q\".txt", "back\\slash.txt"];
    if cfg!(unix) {
        // Windows forbids tabs, backslashes and double quotes in file names.
        names.push("tab\there.txt");
    } else {
        names.retain(|n| !n.contains(['\\', '"']));
        names.push("caf\u{e9}.txt");
    }
    for name in names {
        fs::write(p.join(name), "1\n2\n3\n4\n5\n6\n7\n8\n9\n").expect("write");
        git(p, &["add", "--", name]);
        git(p, &["commit", "-q", "-m", "test: add file"]);
        fs::write(p.join(name), "1\n2\nTHREE\n4\n5\n6\n7\nEIGHT\n9\n").expect("write");
        let d = repo
            .file_diff(
                &DiffSource::Unstaged,
                name,
                None,
                1,
                Whitespace::Show,
                MissingObjects::Fail,
            )
            .expect("diff");
        assert_eq!(d.hunks.len(), 2, "{name}: {d:#?}");
        repo.apply_hunk(HunkAction::Stage, name, 1, d.hunks[1].key(), 1)
            .unwrap_or_else(|e| panic!("stage {name:?}: {e}"));
        assert_eq!(
            index_blob(p, name),
            "1\n2\n3\n4\n5\n6\n7\nEIGHT\n9\n",
            "{name}"
        );
        let staged = repo
            .file_diff(
                &DiffSource::Staged,
                name,
                None,
                1,
                Whitespace::Show,
                MissingObjects::Fail,
            )
            .expect("staged");
        repo.apply_hunk(HunkAction::Unstage, name, 0, staged.hunks[0].key(), 1)
            .unwrap_or_else(|e| panic!("unstage {name:?}: {e}"));
        assert_eq!(index_blob(p, name), "1\n2\n3\n4\n5\n6\n7\n8\n9\n", "{name}");
        let d = repo
            .file_diff(
                &DiffSource::Unstaged,
                name,
                None,
                1,
                Whitespace::Show,
                MissingObjects::Fail,
            )
            .expect("diff");
        repo.apply_hunk(HunkAction::Discard, name, 0, d.hunks[0].key(), 1)
            .unwrap_or_else(|e| panic!("discard {name:?}: {e}"));
        assert_eq!(
            fs::read_to_string(p.join(name)).expect("read"),
            "1\n2\n3\n4\n5\n6\n7\nEIGHT\n9\n",
            "{name}"
        );
    }

    // A new (untracked) file with an unusual name: its single hunk stages as a new file.
    let name = "new caf\u{e9}.txt";
    fs::write(p.join(name), "x\n").expect("write");
    let d = repo
        .file_diff(
            &DiffSource::Unstaged,
            name,
            None,
            3,
            Whitespace::Show,
            MissingObjects::Fail,
        )
        .expect("diff");
    repo.apply_hunk(HunkAction::Stage, name, 0, d.hunks[0].key(), 3)
        .expect("stage new file");
    assert_eq!(index_blob(p, name), "x\n");
}

/// A stash is acted on by its commit: one pushed after the user chose it does not shift the
/// choice onto another.
#[test]
fn the_stash_chosen_is_the_one_dropped_or_applied() {
    isolate_git!(the_stash_chosen_is_the_one_dropped_or_applied);
    let (dir, repo) = fixture();
    let p = dir.path();
    let stash = |text: &str| {
        fs::write(p.join("a.txt"), text).expect("write");
        repo.stash_save(Some(text.trim()), false).expect("stash");
    };
    stash("first\n");
    stash("second\n");
    let snap = repo.snapshot(10).expect("snapshot");
    let first = snap.stashes[1].clone();
    assert!(first.message.contains("first"), "{first:?}");
    // Meanwhile a third stash is pushed (a terminal, a refresh): `first` is now stash@{2}.
    stash("third\n");
    repo.stash_drop_commit(first.oid).expect("drop");
    let messages = || -> Vec<String> {
        repo.snapshot(10)
            .expect("snapshot")
            .stashes
            .iter()
            .map(|s| s.message.clone())
            .collect()
    };
    let left = messages();
    assert_eq!(left.len(), 2, "{left:?}");
    assert!(
        !left.iter().any(|m| m.contains("first")),
        "the stash chosen survived: {left:?}"
    );
    let err = repo.stash_drop_commit(first.oid).expect_err("gone");
    assert!(err.to_string().contains("no longer"), "{err}");

    // Popping the older one applies its change and leaves the newer.
    let second = repo.snapshot(10).expect("snapshot").stashes[1].clone();
    assert!(second.message.contains("second"), "{second:?}");
    fs::write(p.join("a.txt"), "x\n").expect("write");
    git(p, &["checkout", "--", "a.txt"]);
    repo.stash_apply_commit(second.oid, true).expect("pop");
    assert_eq!(
        fs::read_to_string(p.join("a.txt")).expect("read"),
        "second\n"
    );
    let left = messages();
    assert!(left.len() == 1 && left[0].contains("third"), "{left:?}");
}

#[test]
fn branches_tags_stash_reset() {
    isolate_git!(branches_tags_stash_reset);
    let (dir, repo) = fixture();
    let p = dir.path();
    repo.create_branch("topic", None, true).expect("branch");
    assert_eq!(repo.head().expect("head").branch.as_deref(), Some("topic"));
    repo.rename_branch("topic", "topic2").expect("rename");
    repo.checkout_branch("main").expect("checkout");
    repo.delete_merged_branch("topic2").expect("delete");
    assert_eq!(repo.branches().expect("branches").len(), 1);

    let head = repo.head().expect("head").oid.expect("oid");
    repo.create_tag("v0.1.0", head, Some("First release"))
        .expect("tag");
    let snap = repo.snapshot(10).expect("snapshot");
    assert_eq!(snap.tags[0].message.as_deref(), Some("First release"));
    repo.delete_tag("v0.1.0").expect("delete tag");

    fs::write(p.join("a.txt"), "stashed\n").expect("write");
    repo.stash_save(Some("wip"), false).expect("stash");
    let snap = repo.snapshot(10).expect("snapshot");
    assert!(snap.status.is_clean());
    assert_eq!(snap.stashes.len(), 1);
    assert!(snap.stashes[0].message.contains("wip"));
    repo.stash_apply(0, true).expect("pop");
    let snap = repo.snapshot(10).expect("snapshot");
    assert!(snap.stashes.is_empty(), "{:?}", snap.stashes);
    assert_eq!(snap.status.unstaged.len(), 1);

    repo.stage_all_except_repositories().expect("stage");
    let second = repo.commit("feat: second", false, false).expect("commit");
    repo.reset(head, ResetMode::Soft).expect("reset");
    let snap = repo.snapshot(10).expect("snapshot");
    assert_eq!(snap.head.oid, Some(head));
    assert_eq!(snap.status.staged.len(), 1);
    repo.reset(second, ResetMode::Hard).expect("reset hard");
    assert!(repo.snapshot(10).expect("snapshot").status.is_clean());
}

/// Staging or unstaging everything leaves conflicted files, and so the merge, as they are.
#[test]
fn stage_all_and_unstage_all_leave_conflicts_alone() {
    isolate_git!(stage_all_and_unstage_all_leave_conflicts_alone);
    for operation in ["merge", "cherry-pick"] {
        let (dir, repo) = fixture();
        let p = dir.path();
        fs::write(p.join("both.txt"), "base\n").unwrap();
        git(p, &["add", "."]);
        git(p, &["commit", "-qm", "base"]);
        git(p, &["switch", "-qc", "side"]);
        fs::write(p.join("both.txt"), "side\n").unwrap();
        fs::write(p.join("clean.txt"), "from side\n").unwrap();
        git(p, &["add", "."]);
        git(p, &["commit", "-qm", "side"]);
        git(p, &["switch", "-q", "-"]);
        fs::write(p.join("both.txt"), "here\n").unwrap();
        git(p, &["commit", "-qam", "here"]);
        if operation == "merge" {
            repo.merge("side", MergeMode::Default).unwrap_err();
        } else {
            let side = git(p, &["rev-parse", "side"]);
            let side = canopy_core::Oid::from_str(side.trim()).unwrap();
            repo.cherry_pick(side).unwrap_err();
        }
        let state = repo.snapshot(10).unwrap().state;
        assert_ne!(state, RepoState::Clean);

        repo.stage_all_except_repositories().unwrap();
        assert_eq!(
            git(p, &["diff", "--name-only", "--diff-filter=U"]).trim(),
            "both.txt"
        );
        repo.unstage_all().unwrap();
        let snap = repo.snapshot(10).unwrap();
        assert_eq!(snap.state, state, "the {operation} goes on");
        assert_eq!(snap.status.conflicted.len(), 1);
        assert!(snap.status.staged.is_empty(), "{:?}", snap.status.staged);
        repo.stage_all_except_repositories().unwrap();
        assert_eq!(
            repo.snapshot(10).unwrap().status.staged[0].path,
            "clean.txt"
        );
    }
}

/// During a conflict Stage all takes the names git takes: one that is not UTF-8, and a tracked
/// file in an ignored folder. A deletion and a new folder too, but no repository of its own.
#[cfg(target_os = "linux")]
#[test]
fn stage_all_during_a_conflict_takes_every_other_change() {
    use std::os::unix::ffi::OsStrExt;
    isolate_git!(stage_all_during_a_conflict_takes_every_other_change);
    let (dir, repo) = fixture();
    let p = dir.path();
    fs::create_dir(p.join("out")).unwrap();
    fs::write(p.join("out/kept.txt"), "one\n").unwrap();
    fs::write(p.join("gone.txt"), "one\n").unwrap();
    git(p, &["add", "."]);
    fs::write(p.join(".gitignore"), "out/\n").unwrap();
    git(p, &["add", "."]);
    git(p, &["commit", "-qm", "files"]);
    conflicting_branches(p);
    repo.merge("other", MergeMode::Default).unwrap_err();
    fs::write(p.join("out/kept.txt"), "two\n").unwrap();
    fs::remove_file(p.join("gone.txt")).unwrap();
    fs::write(p.join(std::ffi::OsStr::from_bytes(b"caf\xe9.txt")), "x\n").unwrap();
    fs::create_dir(p.join("new")).unwrap();
    fs::write(p.join("new/file.txt"), "x\n").unwrap();
    git(p, &["init", "-q", "nested"]);
    fs::write(p.join("nested/file.txt"), "x\n").unwrap();

    assert_eq!(repo.stage_all_except_repositories().unwrap(), ["nested/"]);
    assert_eq!(
        git(p, &["status", "--porcelain"])
            .lines()
            .collect::<Vec<_>>(),
        [
            "UU a.txt",
            "A  \"caf\\351.txt\"",
            "D  gone.txt",
            "A  new/file.txt",
            "M  out/kept.txt",
            "?? nested/",
        ]
    );
}

/// The same on a branch with no commit yet, where git needs another command.
#[test]
fn unstage_all_before_the_first_commit_leaves_conflicts_alone() {
    isolate_git!(unstage_all_before_the_first_commit_leaves_conflicts_alone);
    let (dir, repo) = fixture();
    let p = dir.path();
    conflicting_branches(p);
    let other = git(p, &["rev-parse", "other"]);
    git(p, &["switch", "-q", "--orphan", "empty"]);
    fs::write(p.join("new.txt"), "x\n").unwrap();
    let other = canopy_core::Oid::from_str(other.trim()).unwrap();
    repo.cherry_pick(other).unwrap_err();
    repo.stage_all_except_repositories().unwrap();
    assert_eq!(
        git(p, &["status", "--porcelain"]).trim(),
        "DU a.txt\nA  new.txt"
    );
    repo.unstage_all().unwrap();
    assert_eq!(
        git(p, &["status", "--porcelain"]).trim(),
        "DU a.txt\n?? new.txt"
    );
}

#[test]
fn merge_conflict_is_reported_and_abortable() {
    isolate_git!(merge_conflict_is_reported_and_abortable);
    let (dir, repo) = fixture();
    let p = dir.path();
    git(p, &["switch", "-q", "-c", "other"]);
    fs::write(p.join("a.txt"), "theirs\n").expect("write");
    git(p, &["commit", "-q", "-am", "theirs"]);
    git(p, &["switch", "-q", "main"]);
    fs::write(p.join("a.txt"), "ours\n").expect("write");
    git(p, &["commit", "-q", "-am", "ours"]);

    repo.merge("other", MergeMode::Default).unwrap_err();
    let snap = repo.snapshot(10).expect("snapshot");
    assert_eq!(snap.state, RepoState::Merge);
    assert_eq!(snap.status.conflicted.len(), 1);
    let view = repo.conflict_view("a.txt").expect("view");
    assert!(
        view.hunks[0]
            .lines
            .iter()
            .any(|l| l.text.starts_with("<<<<<<<"))
    );

    repo.continue_or_abort(RepoState::Merge, true)
        .expect("abort");
    let snap = repo.snapshot(10).expect("snapshot");
    assert_eq!(snap.state, RepoState::Clean);
    assert!(snap.status.is_clean());
}

#[test]
fn cherry_pick_and_revert() {
    isolate_git!(cherry_pick_and_revert);
    let (dir, repo) = fixture();
    let p = dir.path();
    git(p, &["switch", "-q", "-c", "side"]);
    fs::write(p.join("side.txt"), "side\n").expect("write");
    git(p, &["add", "."]);
    git(p, &["commit", "-q", "-m", "feat: side"]);
    let side = repo.head().expect("head").oid.expect("oid");
    git(p, &["switch", "-q", "main"]);

    repo.cherry_pick(side).expect("cherry-pick");
    assert!(p.join("side.txt").exists());
    let picked = repo.head().expect("head").oid.expect("oid");
    repo.revert(picked).expect("revert");
    assert!(!p.join("side.txt").exists());
}

/// Git stops on a pick or revert whose change the branch already has, and refuses to continue
/// it: Canopy says so and leaves nothing in progress. A pick
/// refused for another reason keeps git's words.
#[test]
fn an_empty_cherry_pick_or_revert_leaves_nothing_in_progress() {
    isolate_git!(an_empty_cherry_pick_or_revert_leaves_nothing_in_progress);
    let (dir, repo) = fixture();
    let p = dir.path();
    fs::write(p.join("extra.txt"), "extra\n").unwrap();
    git(p, &["add", "."]);
    git(p, &["commit", "-qm", "feat: extra"]);
    let added = repo.head().unwrap().oid.unwrap();
    git(p, &["commit", "-q", "--allow-empty", "-m", "later"]);
    fs::write(p.join("untracked.txt"), "mine\n").unwrap();

    let head = repo.head().unwrap().oid;
    let error = repo.cherry_pick(added).unwrap_err().to_string();
    assert_eq!(error, "This branch already has that change.");
    assert_eq!(repo.snapshot(10).unwrap().state, RepoState::Clean);
    assert_eq!(repo.head().unwrap().oid, head);

    repo.revert(added).unwrap();
    let head = repo.head().unwrap().oid;
    let error = repo.revert(added).unwrap_err().to_string();
    assert_eq!(error, "This branch already has that change.");
    assert_eq!(repo.snapshot(10).unwrap().state, RepoState::Clean);
    assert_eq!(repo.head().unwrap().oid, head);
    assert_eq!(
        fs::read_to_string(p.join("untracked.txt")).unwrap(),
        "mine\n"
    );

    // The picked file is in the way, tracked and edited or untracked: git refuses.
    fs::write(p.join("extra.txt"), "in the way\n").unwrap();
    let error = repo.cherry_pick(added).unwrap_err().to_string();
    assert!(error.contains("extra.txt"), "{error}");
    fs::remove_file(p.join("extra.txt")).unwrap();
    repo.cherry_pick(added).unwrap();
    fs::write(p.join("extra.txt"), "edited\n").unwrap();
    let error = repo.revert(added).unwrap_err().to_string();
    assert!(error.contains("overwritten"), "{error}");
    let left = fs::read_to_string(p.join("extra.txt")).unwrap();
    assert_eq!(left, "edited\n");
}

/// A branch `side` whose one commit, returned, changes `both.txt`, which `main` changed too;
/// `main` is checked out.
fn conflicting_side(p: &Path) -> canopy_core::Oid {
    let write = |text: &str| fs::write(p.join("both.txt"), text).expect("write");
    write("base\n");
    git(p, &["add", "both.txt"]);
    git(p, &["commit", "-qm", "base"]);
    git(p, &["switch", "-qc", "side"]);
    write("side\n");
    git(p, &["commit", "-qam", "side"]);
    let id = git(p, &["rev-parse", "HEAD"]);
    git(p, &["switch", "-q", "main"]);
    write("here\n");
    git(p, &["commit", "-qam", "here"]);
    canopy_core::Oid::from_str(id.trim()).expect("id")
}

/// A sequence whose stopped commit was committed by hand is still waiting: an empty pick made
/// meanwhile must not go on with its other commits.
#[test]
fn an_empty_cherry_pick_never_resumes_an_older_sequence() {
    isolate_git!(an_empty_cherry_pick_never_resumes_an_older_sequence);
    let (dir, repo) = fixture();
    let p = dir.path();
    conflicting_side(p);
    git(p, &["switch", "-q", "side"]);
    fs::write(p.join("later.txt"), "later\n").unwrap();
    git(p, &["add", "later.txt"]);
    git(p, &["commit", "-qm", "later"]);
    git(p, &["switch", "-q", "main"]);
    let pick = ["cherry-pick", "side~1", "side"];
    canopy_core::cli::run(p, &pick).unwrap_err();
    fs::write(p.join("both.txt"), "resolved\n").unwrap();
    git(p, &["commit", "-qam", "by hand"]);
    let head = repo.head().unwrap().oid.unwrap();
    assert_eq!(repo.snapshot(10).unwrap().state, RepoState::Clean);

    repo.cherry_pick(head).unwrap_err();
    assert_eq!(
        repo.head().unwrap().oid,
        Some(head),
        "no other commit was made"
    );
}

/// A bisect in progress stays, the empty pick made during it does not.
#[test]
fn an_empty_cherry_pick_during_a_bisect_leaves_only_the_bisect() {
    isolate_git!(an_empty_cherry_pick_during_a_bisect_leaves_only_the_bisect);
    let (dir, repo) = fixture();
    let p = dir.path();
    conflicting_side(p);
    git(p, &["bisect", "start"]);
    let head = repo.head().unwrap().oid.unwrap();
    let error = repo.cherry_pick(head).unwrap_err().to_string();
    assert_eq!(error, "This branch already has that change.");
    assert_eq!(repo.snapshot(10).unwrap().state, RepoState::Bisect);
    assert!(!p.join(".git/CHERRY_PICK_HEAD").exists());
}

/// A resolution that is not staged is still work to commit: continuing keeps the operation.
#[test]
fn continuing_a_cherry_pick_with_an_unstaged_resolution_keeps_it() {
    isolate_git!(continuing_a_cherry_pick_with_an_unstaged_resolution_keeps_it);
    let (dir, repo) = fixture();
    let p = dir.path();
    let side = conflicting_side(p);
    repo.cherry_pick(side).unwrap_err();
    fs::write(p.join("both.txt"), "resolved\n").unwrap();
    git(p, &["add", "both.txt"]);
    repo.unstage_all().unwrap();
    repo.continue_or_abort(RepoState::CherryPick, false)
        .unwrap_err();
    assert_eq!(repo.snapshot(10).unwrap().state, RepoState::CherryPick);
    git(p, &["add", "both.txt"]);
    repo.continue_or_abort(RepoState::CherryPick, false)
        .unwrap();
    assert_eq!(git(p, &["log", "-1", "--format=%s"]).trim(), "side");
}

/// A submodule commit staged with the resolution is committed, also for a submodule that
/// `.gitmodules` tells git to ignore.
#[test]
fn continuing_a_cherry_pick_commits_an_ignored_submodule() {
    isolate_git!(continuing_a_cherry_pick_commits_an_ignored_submodule);
    let (dir, repo) = fixture();
    let p = dir.path();
    let first = git(p, &["rev-parse", "HEAD"]);
    let link = |id: &str| format!("160000,{},deps", id.trim());
    let modules = "[submodule \"deps\"]\n\tpath = deps\n\turl = ./deps\n\tignore = all\n";
    fs::write(p.join(".gitmodules"), modules).unwrap();
    fs::create_dir(p.join("deps")).unwrap();
    git(p, &["add", ".gitmodules"]);
    git(p, &["update-index", "--add", "--cacheinfo", &link(&first)]);
    git(p, &["commit", "-qm", "chore: add deps"]);
    let side = conflicting_side(p);
    repo.cherry_pick(side).unwrap_err();
    fs::write(p.join("both.txt"), "here\n").unwrap();
    git(p, &["add", "both.txt"]);
    let bump = side.to_string();
    git(p, &["update-index", "--cacheinfo", &link(&bump)]);
    repo.continue_or_abort(RepoState::CherryPick, false)
        .unwrap();
    assert_eq!(git(p, &["rev-parse", "HEAD:deps"]).trim(), bump);
}

/// A conflict resolved to what the branch already has leaves nothing to commit: continuing skips
/// the commit, as git asks for.
#[test]
fn continuing_a_cherry_pick_resolved_to_nothing_skips_it() {
    isolate_git!(continuing_a_cherry_pick_resolved_to_nothing_skips_it);
    let (dir, repo) = fixture();
    let p = dir.path();
    let side = conflicting_side(p);
    let head = repo.head().unwrap().oid;

    repo.cherry_pick(side).unwrap_err();
    assert_eq!(repo.snapshot(10).unwrap().state, RepoState::CherryPick);
    fs::write(p.join("both.txt"), "here\n").unwrap();
    git(p, &["add", "both.txt"]);
    repo.continue_or_abort(RepoState::CherryPick, false)
        .unwrap();
    assert_eq!(repo.snapshot(10).unwrap().state, RepoState::Clean);
    assert_eq!(repo.head().unwrap().oid, head);
}

/// `HEAD` is detached during a rebase; the snapshot still names the branch being moved.
#[test]
fn a_rebase_in_progress_names_its_branch() {
    isolate_git!(a_rebase_in_progress_names_its_branch);
    let (dir, repo) = fixture();
    let p = dir.path();
    fs::write(p.join("both.txt"), "base\n").unwrap();
    git(p, &["add", "."]);
    git(p, &["commit", "-qm", "base"]);
    git(p, &["switch", "-qc", "feat/side"]);
    fs::write(p.join("both.txt"), "side\n").unwrap();
    git(p, &["commit", "-qam", "side"]);
    git(p, &["switch", "-q", "main"]);
    fs::write(p.join("both.txt"), "here\n").unwrap();
    git(p, &["commit", "-qam", "here"]);
    git(p, &["switch", "-q", "feat/side"]);
    assert_eq!(repo.snapshot(10).unwrap().rebasing, None);
    repo.rebase("main").unwrap_err();
    let snap = repo.snapshot(10).unwrap();
    assert_eq!(snap.rebasing.as_deref(), Some("feat/side"));
}

/// The snapshot names what a merge brings in by a ref at its commit: git's message says which of
/// several, a pull's `main` is the remote's, and a bare commit has only its ID.
#[test]
fn a_merge_in_progress_names_what_it_brings_in() {
    isolate_git!(a_merge_in_progress_names_what_it_brings_in);
    let (dir, repo) = fixture();
    let p = dir.path();
    let side = conflicting_side(p);
    assert_eq!(repo.snapshot(10).unwrap().merging, None);
    git(p, &["branch", "another", "side"]);
    let merging = |target: &str| {
        repo.merge(target, MergeMode::Default).unwrap_err();
        let snap = repo.snapshot(10).unwrap();
        assert_eq!(snap.state, RepoState::Merge);
        git(p, &["merge", "--abort"]);
        snap.merging
    };
    assert_eq!(merging("side").as_deref(), Some("side"));
    assert_eq!(merging("another").as_deref(), Some("another"));

    git(p, &["branch", "-D", "another"]);
    git(p, &["branch", "-D", "side"]);
    let id = side.to_string();
    assert_eq!(merging(&id), Some(canopy_core::short_id(side)));

    // A pull's message does not name origin/main either ("branch 'main' of <address>").
    git(p, &["remote", "add", "origin", "https://example.invalid/r"]);
    git(p, &["update-ref", "refs/remotes/origin/main", &id]);
    assert_eq!(merging(&id).as_deref(), Some("origin/main"));

    // Of two branches at that commit, the one the message means is the remote's.
    git(p, &["branch", "side", &id]);
    repo.merge(&id, MergeMode::Default).unwrap_err();
    let message = "Merge branch 'main' of origin\n";
    fs::write(p.join(".git/MERGE_MSG"), message).unwrap();
    let snap = repo.snapshot(10).unwrap();
    git(p, &["merge", "--abort"]);
    assert_eq!(snap.merging.as_deref(), Some("origin/main"));
}

/// The message Canopy fills in for a merge is the one git would commit: without the conflicts git
/// lists behind the comment character, whatever character the user's configuration sets.
#[test]
fn the_merge_message_leaves_out_gits_comments() {
    isolate_git!(the_merge_message_leaves_out_gits_comments);
    let (dir, repo) = fixture();
    let p = dir.path();
    conflicting_side(p);
    assert_eq!(repo.pending_merge_message().unwrap(), None);
    for comment in ["#", ";", "auto"] {
        git(p, &["config", "core.commentChar", comment]);
        repo.merge("side", MergeMode::Default).unwrap_err();
        let message = repo.pending_merge_message().unwrap().unwrap();
        git(p, &["merge", "--abort"]);
        assert_eq!(
            message, "Merge branch 'side'",
            "core.commentChar = {comment}"
        );
    }
}

/// Only an operation that conflicts stopped has had any: one paused for another reason has not,
/// and neither has the next stop of a rebase whose conflicts are behind it.
#[test]
fn the_snapshot_says_whether_conflicts_stopped_the_operation() {
    isolate_git!(the_snapshot_says_whether_conflicts_stopped_the_operation);
    let (dir, repo) = fixture();
    let p = dir.path();
    let side = conflicting_side(p);
    let stopped = || {
        let snap = repo.snapshot(10).unwrap();
        (snap.state, snap.stopped_by_conflicts)
    };
    let resolve = || {
        fs::write(p.join("both.txt"), "resolved\n").unwrap();
        git(p, &["add", "both.txt"]);
    };
    assert_eq!(stopped(), (RepoState::Clean, false));

    repo.merge("side", MergeMode::Default).unwrap_err();
    assert_eq!(stopped(), (RepoState::Merge, true));
    resolve();
    assert_eq!(stopped(), (RepoState::Merge, true), "resolved since");
    git(p, &["merge", "--abort"]);

    repo.cherry_pick(side).unwrap_err();
    assert_eq!(stopped(), (RepoState::CherryPick, true));
    git(p, &["cherry-pick", "--abort"]);

    git(p, &["switch", "-qc", "apart", "main~1"]);
    fs::write(p.join("apart.txt"), "apart\n").unwrap();
    git(p, &["add", "apart.txt"]);
    git(p, &["commit", "-qm", "apart"]);
    git(p, &["merge", "-q", "--no-ff", "--no-commit", "main"]);
    assert_eq!(stopped(), (RepoState::Merge, false), "--no-commit");
    git(p, &["merge", "--abort"]);

    git(p, &["switch", "-q", "side"]);
    fs::write(p.join("later.txt"), "later\n").unwrap();
    git(p, &["add", "later.txt"]);
    git(p, &["commit", "-qm", "later"]);
    repo.rebase("main").unwrap_err();
    assert_eq!(stopped(), (RepoState::Rebase, true));
    git(p, &["-c", "core.editor=true", "rebase", "--edit-todo"]);
    let todo = p.join(".git/rebase-merge/git-rebase-todo");
    let list = fs::read_to_string(&todo)
        .unwrap()
        .replacen("pick", "edit", 1);
    fs::write(&todo, list).unwrap();
    resolve();
    repo.continue_or_abort(RepoState::Rebase, false).unwrap();
    assert_eq!(stopped(), (RepoState::Rebase, false), "a commit to edit");
}

#[test]
fn push_and_fetch_against_a_local_remote() {
    isolate_git!(push_and_fetch_against_a_local_remote);
    let (dir, repo) = fixture();
    let remote = tempfile::tempdir().expect("tempdir");
    git(remote.path(), &["init", "-q", "--bare", "-b", "main"]);
    let url = remote.path().to_string_lossy().into_owned();
    repo.add_remote("origin", &url).expect("remote");

    let mut lines = Vec::new();
    repo.push(|l| lines.push(l.to_owned())).expect("push");
    assert!(
        lines.iter().any(|l| l.contains("main -> main")),
        "{lines:?}"
    );
    let snap = repo.snapshot(10).expect("snapshot");
    let main = snap.current_branch().expect("main");
    assert_eq!(main.upstream.as_deref(), Some("origin/main"));
    assert_eq!((main.ahead, main.behind), (0, 0));

    fs::write(dir.path().join("a.txt"), "ahead\n").expect("write");
    repo.stage_all_except_repositories().expect("stage");
    repo.commit("feat: ahead", false, false).expect("commit");
    let snap = repo.snapshot(10).expect("snapshot");
    assert_eq!(snap.current_branch().expect("main").ahead, 1);

    repo.fetch(None, true, |_| {}).expect("fetch");
    repo.pull(PullStrategy::Merge, |_| {}).expect("pull");
    repo.push(|_| {}).expect("push again");
    assert_eq!(
        repo.snapshot(10)
            .expect("snapshot")
            .current_branch()
            .expect("main")
            .ahead,
        0
    );

    let clone_dir = tempfile::tempdir().expect("tempdir");
    let dest = clone_dir.path().join("copy");
    canopy_core::ops::clone(&url, &dest, false, |_| {}).expect("clone");
    let copy = Repo::open(&dest).expect("open clone");
    assert_eq!(copy.snapshot(10).expect("snapshot").commits.len(), 2);
}

/// Gives a repository the fixed test identity and turns off signing and automatic pruning, so
/// tests do not depend on the user's global configuration.
fn configure(p: &Path) {
    prepared::configure(
        p,
        &[
            ("user.name", "Ada Lovelace"),
            ("user.email", "ada@example.com"),
            ("commit.gpgsign", "false"),
            ("tag.gpgsign", "false"),
            ("fetch.prune", "false"),
            // As in `fixture`: Git for Windows' system-wide core.autocrlf=true would check files
            // out with CRLF.
            ("core.autocrlf", "false"),
        ],
    );
}

/// The fixture as upstream plus a clone of it made with `ops::clone`.
fn upstream_and_clone() -> (tempfile::TempDir, Repo, tempfile::TempDir, Repo) {
    let (up_dir, up) = fixture();
    let clone_dir = tempfile::tempdir().expect("tempdir");
    let dest = clone_dir.path().join("clone");
    canopy_core::ops::clone(&up_dir.path().to_string_lossy(), &dest, false, |_| {}).expect("clone");
    configure(&dest);
    // If Git for Windows checked the clone's files out as CRLF under system-wide
    // core.autocrlf=true, turning it off makes those files look edited. A pull's autostash
    // would carry that edit into the next commit.
    git(&dest, &["checkout-index", "--all", "--force", "-u"]);
    let copy = canopys_choices(Repo::open(&dest).expect("open clone"));
    (up_dir, up, clone_dir, copy)
}

/// An [`upstream_and_clone`] to copy, for a test that needs many: a copy starts one git process
/// where building the pair starts a dozen.
struct CloneTemplate {
    up_dir: tempfile::TempDir,
    clone_dir: tempfile::TempDir,
}

impl CloneTemplate {
    fn new() -> Self {
        prepared::finish_housekeeping_first();
        let (up_dir, _up, clone_dir, _clone) = upstream_and_clone();
        Self { up_dir, clone_dir }
    }

    /// An upstream and its clone of their own, as [`upstream_and_clone`] makes them.
    fn copy(&self) -> (tempfile::TempDir, tempfile::TempDir, Repo) {
        let up_dir = tempfile::tempdir().expect("tempdir");
        prepared::copy_dir(self.up_dir.path(), up_dir.path());
        let clone_dir = tempfile::tempdir().expect("tempdir");
        let dest = clone_dir.path().join("clone");
        prepared::copy_dir(&self.clone_dir.path().join("clone"), &dest);
        let url = up_dir.path().to_string_lossy();
        git(&dest, &["remote", "set-url", "origin", &url]);
        let copy = canopys_choices(Repo::open(&dest).expect("open copy"));
        (up_dir, clone_dir, copy)
    }
}

#[test]
fn identity_uses_git_scope_and_keeps_stored_history_authors() {
    isolate_git!(identity_uses_git_scope_and_keeps_stored_history_authors);
    let global = std::env::var("GIT_CONFIG_GLOBAL").expect("global path");
    fs::write(
        &global,
        "[user]\nname = Global Person\nemail = global@example.com\n",
    )
    .expect("global config");
    let dir = tempfile::tempdir().expect("tempdir");
    let p = dir.path();
    git(p, &["init", "-q", "-b", "main"]);

    let before = identity::Identity::read(p).expect("identity");
    assert_eq!(before.author.name.value, "Global Person");
    assert_eq!(before.author.email.value, "global@example.com");
    assert!(
        matches!(before.author.name.source, Some(Source::Config { ref scope, .. }) if scope == "global")
    );
    assert_eq!(before.warning(), None);

    identity::set(Some(p), Scope::Local, "t", "t@t").expect("set local");
    let placeholder = identity::Identity::read(p).expect("local identity");
    assert_eq!(placeholder.author.name.value, "t");
    assert!(
        matches!(placeholder.author.name.source, Some(Source::Config { ref scope, .. }) if scope == "local")
    );
    assert!(placeholder.warning().is_some());

    fs::write(p.join("one.txt"), "one\n").expect("write");
    git(p, &["add", "--", "one.txt"]);
    git(p, &["commit", "-q", "-m", "first"]);
    let repo = Repo::open(p).expect("repo");
    let (commits, _) = repo.commits(10).expect("commits");
    assert_eq!(commits[0].author.name, "Ada Lovelace");

    identity::set(
        Some(p),
        Scope::Local,
        "Current Person",
        "current@example.com",
    )
    .expect("replace local");
    let (commits, _) = repo.commits(10).expect("history after config edit");
    assert_eq!(
        commits[0].author.name, "Ada Lovelace",
        "stored history must not change"
    );
    assert_eq!(
        identity::Identity::read(p)
            .expect("current")
            .author
            .name
            .value,
        "Current Person"
    );

    identity::clear(Some(p), Scope::Local).expect("clear local");
    assert_eq!(
        identity::Identity::read(p)
            .expect("fallback")
            .author
            .name
            .value,
        "Global Person"
    );
}

#[test]
fn identity_follows_author_overrides_and_git_environment() {
    isolate_git!(
        identity_follows_author_overrides_and_git_environment,
        "",
        &[("GIT_AUTHOR_NAME", "Environment Author")]
    );
    let dir = tempfile::tempdir().expect("repo");
    let p = dir.path();
    git(p, &["init", "-q", "-b", "main"]);
    git(p, &["config", "user.name", "User Name"]);
    git(p, &["config", "user.email", "user@example.com"]);
    git(p, &["config", "author.name", "Configured Author"]);
    git(p, &["config", "author.email", "author@example.com"]);
    let identity = identity::Identity::read(p).expect("identity");
    assert_eq!(identity.author.name.value, "Environment Author");
    assert_eq!(identity.author.email.value, "author@example.com");
    assert!(matches!(
        identity.author.name.source,
        Some(Source::Environment("GIT_AUTHOR_NAME"))
    ));
    assert!(
        matches!(identity.author.email.source, Some(Source::Config { ref scope, .. }) if scope == "local")
    );
    assert_eq!(identity.committer.name.value, "User Name");
    assert!(
        matches!(identity.committer.name.source, Some(Source::Config { ref scope, .. }) if scope == "local")
    );
}

#[test]
fn identity_flags_missing_and_unusable_identities() {
    isolate_git!(identity_flags_missing_and_unusable_identities);
    let dir = tempfile::tempdir().expect("tempdir");
    let p = dir.path();
    git(p, &["init", "-q", "-b", "main"]);

    // Nothing configured: git either refuses or guesses from the computer, depending on the host.
    let none = identity::Identity::read(p).expect("identity");
    assert!(!none.author.explicit());
    assert!(none.warning().is_some());
    if none.author.usable {
        assert_eq!(none.author.name.source, Some(Source::Guessed));
        assert_eq!(
            none.warning(),
            Some("Git guessed part of this identity from the computer.")
        );
    } else {
        assert_eq!(
            none.warning(),
            Some("Git cannot use this identity for a commit.")
        );
    }

    // With guessing switched off, a name alone is not an identity.
    git(p, &["config", "user.useConfigOnly", "true"]);
    git(p, &["config", "user.name", "Only Name"]);
    let half = identity::Identity::read(p).expect("name only");
    assert!(!half.author.usable);
    assert_eq!(half.author.name.value, "Only Name");
    assert!(
        half.author.email.value.is_empty(),
        "{:?}",
        half.author.email
    );
    assert_eq!(
        half.warning(),
        Some("Git cannot use this identity for a commit.")
    );

    // The first-launch view sees global configuration only: the repository's name does not count.
    let global = identity::Identity::read_global().expect("global");
    assert!(!global.author.usable);
    assert!(
        global.author.name.value.is_empty(),
        "{:?}",
        global.author.name
    );
    assert!(global.warning().is_some());
}

#[test]
fn identity_writes_awkward_values_and_reads_every_scope() {
    isolate_git!(identity_writes_awkward_values_and_reads_every_scope);
    let global_file = std::path::PathBuf::from(std::env::var("GIT_CONFIG_GLOBAL").expect("global"));
    let dir = tempfile::tempdir().expect("tempdir");
    let p = dir.path();
    git(p, &["init", "-q", "-b", "main"]);

    // A value that starts with a dash is a value, and a second write replaces duplicates.
    git(p, &["config", "--add", "user.name", "Old One"]);
    git(p, &["config", "--add", "user.name", "Old Two"]);
    identity::set(Some(p), Scope::Local, "-dash", "dash@example.com").expect("dash");
    assert_eq!(
        git(p, &["config", "--local", "--get-all", "user.name"]),
        "-dash\n"
    );
    let read = identity::Identity::read(p).expect("identity");
    assert_eq!(read.author.name.value, "-dash");
    assert_eq!(read.author.email.value, "dash@example.com");
    assert_eq!(read.warning(), None);

    // Values git cannot store, or that make no sense as an address, are refused before git runs.
    for (name, email) in [
        ("", "a@example.com"),
        ("A<b>", "a@example.com"),
        ("Ada\nLovelace", "a@example.com"),
        ("Ada", "no-at-sign"),
        ("Ada", "ada@"),
        ("Ada", "a<b>@example.com"),
    ] {
        assert!(
            identity::set(Some(p), Scope::Local, name, email).is_err(),
            "{name:?} {email:?} must be refused"
        );
    }
    assert!(identity::set(None, Scope::Local, "Ada", "ada@example.com").is_err());
    assert!(identity::clear(None, Scope::Local).is_err());
    assert_eq!(
        git(p, &["config", "--local", "--get", "user.name"]),
        "-dash\n"
    );

    // A file included from the global configuration reports the global scope and its own path.
    let included = p.join("included.gitconfig");
    fs::write(
        &included,
        "[user]\n\tname = Included\n\temail = included@example.com\n",
    )
    .expect("included");
    // Forward slashes: git reads a backslash in a value as an escape.
    let included_path = included.to_string_lossy().replace('\\', "/");
    fs::write(
        &global_file,
        format!("[include]\n\tpath = {included_path}\n"),
    )
    .expect("global");
    identity::clear(Some(p), Scope::Local).expect("clear local");
    let included_read = identity::Identity::read(p).expect("included identity");
    assert_eq!(included_read.author.name.value, "Included");
    match included_read.author.name.source {
        Some(Source::Config { scope, origin }) => {
            assert_eq!(scope, "global");
            assert!(origin.ends_with("included.gitconfig"), "{origin}");
        }
        other => panic!("unexpected source {other:?}"),
    }

    // Writing and clearing the global scope without a repository.
    fs::write(&global_file, "").expect("empty global");
    assert!(
        !identity::Identity::read_global()
            .expect("empty")
            .author
            .usable
    );
    identity::set(None, Scope::Global, "Glo Bal", "glo@example.com").expect("set global");
    let global = identity::Identity::read_global().expect("global");
    assert!(global.author.usable);
    assert_eq!(global.author.name.value, "Glo Bal");
    assert_eq!(global.warning(), None);
    assert!(
        fs::read_to_string(&global_file)
            .expect("file")
            .contains("glo@example.com")
    );
    identity::clear(None, Scope::Global).expect("clear global");
    identity::clear(None, Scope::Global).expect("clearing nothing is fine");
    assert!(
        !identity::Identity::read_global()
            .expect("cleared")
            .author
            .usable
    );
}

#[test]
fn identity_takes_the_email_variable_when_nothing_else_names_an_address() {
    isolate_git!(
        identity_takes_the_email_variable_when_nothing_else_names_an_address,
        "",
        &[("EMAIL", "from-env@example.com")]
    );
    let dir = tempfile::tempdir().expect("repo");
    let p = dir.path();
    git(p, &["init", "-q", "-b", "main"]);
    git(p, &["config", "user.name", "Only Name"]);
    let read = identity::Identity::read(p).expect("identity");
    assert!(read.author.usable);
    assert_eq!(read.author.email.value, "from-env@example.com");
    assert_eq!(read.author.email.source, Some(Source::Environment("EMAIL")));
    assert_eq!(read.warning(), None);
}

#[test]
fn identity_ignores_an_empty_email_variable() {
    isolate_git!(
        identity_ignores_an_empty_email_variable,
        "",
        &[("EMAIL", "")]
    );
    let dir = tempfile::tempdir().expect("repo");
    let p = dir.path();
    git(p, &["init", "-q", "-b", "main"]);
    git(p, &["config", "user.name", "Only Name"]);
    // Git ignores an empty EMAIL: the address is then missing, or guessed on a host with a domain.
    let read = identity::Identity::read(p).expect("identity");
    assert_ne!(read.author.email.source, Some(Source::Environment("EMAIL")));
    assert!(read.warning().is_some(), "{read:?}");
}

/// Upstream and the clone each gain one commit, so their histories diverge.
fn diverge(up: &Path, copy: &Repo) {
    fs::write(up.join("up.txt"), "upstream\n").expect("write");
    git(up, &["add", "."]);
    git(up, &["commit", "-q", "-m", "feat: upstream"]);
    fs::write(copy.workdir().join("local.txt"), "local\n").expect("write");
    copy.stage_all_except_repositories().expect("stage");
    copy.commit("feat: local", false, false).expect("commit");
}

fn head_parents(repo: &Repo) -> usize {
    repo.git()
        .head()
        .expect("head")
        .peel_to_commit()
        .expect("commit")
        .parent_count()
}

#[test]
fn commit_signoff_adds_a_trailer() {
    isolate_git!(commit_signoff_adds_a_trailer);
    let (dir, repo) = fixture();
    fs::write(dir.path().join("a.txt"), "signed\n").expect("write");
    repo.stage_all_except_repositories().expect("stage");
    repo.commit("feat: signed\n\nBody.", false, true)
        .expect("commit");
    let msg = repo.head_message().expect("message");
    assert_eq!(
        msg.trim_end(),
        "feat: signed\n\nBody.\n\nSigned-off-by: Ada Lovelace <ada@example.com>"
    );

    // Amending without signoff keeps the message as given; with signoff the trailer is added
    // once, as `git commit --amend --signoff` does.
    repo.commit("feat: plain", true, false).expect("amend");
    assert!(
        !repo
            .head_message()
            .expect("message")
            .contains("Signed-off-by")
    );
    repo.commit("feat: again", true, true)
        .expect("amend signoff");
    let msg = repo.head_message().expect("message");
    assert_eq!(
        msg.matches("Signed-off-by: Ada Lovelace").count(),
        1,
        "{msg}"
    );
}

#[test]
fn whitespace_modes_hide_whitespace_only_changes() {
    isolate_git!(whitespace_modes_hide_whitespace_only_changes);
    let (dir, repo) = fixture();
    let p = dir.path();
    // Trailing spaces on line 2, new indentation on line 9.
    fs::write(
        p.join("a.txt"),
        "one\ntwo   \nthree\nfour\nfive\nsix\nseven\neight\n    nine\nten\n",
    )
    .expect("write");

    let hunks = |ws: Whitespace| {
        repo.file_diff(
            &DiffSource::Unstaged,
            "a.txt",
            None,
            1,
            ws,
            MissingObjects::Fail,
        )
        .expect("diff")
        .hunks
        .len()
    };
    let cli_hunks = |flag: &str| {
        let mut args = vec!["diff", "-U1"];
        if !flag.is_empty() {
            args.push(flag);
        }
        git(p, &args)
            .lines()
            .filter(|l| l.starts_with("@@"))
            .count()
    };
    assert_eq!(hunks(Whitespace::Show), 2);
    assert_eq!(hunks(Whitespace::Show), cli_hunks(""));
    assert_eq!(hunks(Whitespace::IgnoreEol), 1);
    assert_eq!(
        hunks(Whitespace::IgnoreEol),
        cli_hunks("--ignore-space-at-eol")
    );
    let eol = repo
        .file_diff(
            &DiffSource::Unstaged,
            "a.txt",
            None,
            1,
            Whitespace::IgnoreEol,
            MissingObjects::Fail,
        )
        .expect("diff");
    assert!(eol.hunks[0].lines.iter().any(|l| l.text == "    nine"));
    assert_eq!(hunks(Whitespace::IgnoreAll), 0);
    assert_eq!(hunks(Whitespace::IgnoreAll), cli_hunks("-w"));

    // Staged and commit diffs honour the mode too.
    repo.stage_all_except_repositories().expect("stage");
    let staged = |ws| {
        repo.file_diff(
            &DiffSource::Staged,
            "a.txt",
            None,
            1,
            ws,
            MissingObjects::Fail,
        )
        .expect("diff")
        .hunks
        .len()
    };
    assert_eq!(
        (staged(Whitespace::Show), staged(Whitespace::IgnoreAll)),
        (2, 0)
    );
    let oid = repo
        .commit("style: whitespace", false, false)
        .expect("commit");
    let commit = |ws| {
        repo.file_diff(
            &DiffSource::Commit(oid),
            "a.txt",
            None,
            1,
            ws,
            MissingObjects::Fail,
        )
        .expect("diff")
        .hunks
        .len()
    };
    assert_eq!(
        (
            commit(Whitespace::Show),
            commit(Whitespace::IgnoreEol),
            commit(Whitespace::IgnoreAll)
        ),
        (2, 1, 0)
    );
}

#[test]
fn whitespace_labels() {
    isolate_git!(whitespace_labels);
    assert_eq!(Whitespace::default(), Whitespace::Show);
    let labels: Vec<&str> = Whitespace::ALL.iter().map(|w| w.label()).collect();
    assert_eq!(
        labels,
        ["Show whitespace", "Ignore at end of line", "Ignore all"]
    );
}

#[test]
fn pull_strategy_labels() {
    isolate_git!(pull_strategy_labels);
    assert_eq!(PullStrategy::default(), PullStrategy::Merge);
    let labels: Vec<&str> = PullStrategy::ALL.iter().map(|s| s.label()).collect();
    assert_eq!(
        labels,
        [
            "Merge",
            "Merge, always with a merge commit",
            "Rebase",
            "Rebase, keeping merges",
            "Fast-forward only"
        ]
    );
}

#[test]
fn pull_fast_forward_only_refuses_diverged_branches() {
    isolate_git!(pull_fast_forward_only_refuses_diverged_branches);
    let (up_dir, _up, _c, copy) = upstream_and_clone();
    diverge(up_dir.path(), &copy);
    let before = copy.head().expect("head").oid;
    let err = copy
        .pull(PullStrategy::FastForwardOnly, |_| {})
        .expect_err("diverged");
    match err {
        canopy_core::Error::Cli { command, stderr } => {
            assert_eq!(command, "pull");
            assert!(!stderr.is_empty(), "git explained nothing");
        }
        other => panic!("unexpected {other:?}"),
    }
    let snap = copy.snapshot(10).expect("snapshot");
    assert_eq!(snap.head.oid, before);
    assert_eq!(snap.state, RepoState::Clean);
    assert!(snap.status.is_clean());
}

#[test]
fn pull_fast_forward_only_fast_forwards() {
    isolate_git!(pull_fast_forward_only_fast_forwards);
    let (up_dir, _up, _c, copy) = upstream_and_clone();
    let up = up_dir.path();
    fs::write(up.join("up.txt"), "upstream\n").expect("write");
    git(up, &["add", "."]);
    git(up, &["commit", "-q", "-m", "feat: upstream"]);
    copy.pull(PullStrategy::FastForwardOnly, |_| {})
        .expect("pull");
    let up_head = git(up, &["rev-parse", "HEAD"]);
    assert_eq!(
        copy.head().expect("head").oid.map(|o| o.to_string()),
        Some(up_head.trim().to_owned())
    );
    assert!(copy.workdir().join("up.txt").exists());
}

#[test]
fn pull_rebase_replays_local_commits() {
    isolate_git!(pull_rebase_replays_local_commits);
    let (up_dir, _up, _c, copy) = upstream_and_clone();
    diverge(up_dir.path(), &copy);
    copy.pull(PullStrategy::Rebase, |_| {}).expect("pull");
    assert_eq!(head_parents(&copy), 1);
    let parent = git(copy.workdir(), &["rev-parse", "HEAD^"]);
    let up_head = git(up_dir.path(), &["rev-parse", "HEAD"]);
    assert_eq!(parent, up_head);
    assert_eq!(copy.head_message().expect("message").trim(), "feat: local");
    assert!(copy.workdir().join("up.txt").exists());
    assert!(copy.workdir().join("local.txt").exists());
}

#[test]
fn a_rebase_pull_reports_git_s_last_word_not_its_progress_glued_to_it() {
    isolate_git!(a_rebase_pull_reports_git_s_last_word_not_its_progress_glued_to_it);
    let (up_dir, _up, _c, copy) = upstream_and_clone();
    diverge(up_dir.path(), &copy);
    let mut progress = Vec::new();
    let out = copy
        .pull(PullStrategy::Rebase, |l| progress.push(l.to_owned()))
        .expect("pull");
    // Git writes "Rebasing (1/1)" and, after a carriage return, the result on the same line.
    assert!(
        out.lines()
            .any(|l| l.starts_with("Successfully rebased and updated")),
        "{out:?}"
    );
    assert!(!out.contains("Rebasing ("), "{out:?}");
    assert!(!out.contains('\r'), "{out:?}");
    assert!(
        progress.iter().any(|l| l.starts_with("Rebasing (")),
        "the progress still reaches the caller: {progress:?}"
    );
}

#[test]
fn a_fetch_reports_every_ref_it_updated() {
    isolate_git!(a_fetch_reports_every_ref_it_updated);
    let (up_dir, _up, _c, copy) = upstream_and_clone();
    for branch in ["one", "two", "three", "four"] {
        git(up_dir.path(), &["branch", branch]);
    }
    let out = copy.fetch(None, false, |_| {}).expect("fetch");
    for branch in ["one", "two", "three", "four"] {
        assert!(
            out.lines()
                .any(|l| l.contains("[new branch]") && l.contains(&format!("origin/{branch}"))),
            "{branch} missing from {out:?}"
        );
    }
}

#[test]
fn a_force_push_says_where_it_will_push() {
    isolate_git!(a_force_push_says_where_it_will_push);
    let (_up_dir, _up, _c, copy) = upstream_and_clone();
    let target = |repo: &Repo| repo.force_push_target().expect("a target");
    let found = target(&copy);
    assert_eq!(
        (
            found.branch.as_str(),
            found.remote.as_str(),
            found.dest.as_str()
        ),
        ("main", "origin", "main")
    );
    // No upstream: the branch goes to origin under its own name, as the push sets it up.
    git(
        copy.workdir(),
        &["checkout", "-q", "--no-track", "-b", "topic"],
    );
    let found = target(&copy);
    assert_eq!(
        (
            found.branch.as_str(),
            found.remote.as_str(),
            found.dest.as_str()
        ),
        ("topic", "origin", "topic")
    );
    // An upstream under another name: push.default says whether that is where it goes.
    git(copy.workdir(), &["push", "-q", "origin", "topic:elsewhere"]);
    git(
        copy.workdir(),
        &["branch", "-q", "--set-upstream-to=origin/elsewhere"],
    );
    let choose = |push_default| {
        copy.set_options(GitOptions {
            follow_config: false,
            push_default,
            ..GitOptions::default()
        });
    };
    choose(PushDefault::Upstream);
    assert_eq!(target(&copy).dest, "elsewhere");
    choose(PushDefault::Current);
    assert_eq!(target(&copy).dest, "topic");
    choose(PushDefault::Simple);
    let refused = copy.force_push_target().expect_err("git refuses it too");
    assert!(
        refused
            .to_string()
            .contains("Canopy's Push to choice (simple)"),
        "{refused}"
    );
    // The configuration's own single-branch value is named as the configuration's.
    git(copy.workdir(), &["config", "push.default", "simple"]);
    copy.set_options(GitOptions::default());
    let refused = copy.force_push_target().expect_err("git refuses it too");
    assert!(
        refused.to_string().contains("with push.default=simple"),
        "{refused}"
    );
    // A configured `matching` names no one branch: Canopy's own choice decided, and the message
    // does not blame the user's configuration for it.
    git(copy.workdir(), &["config", "push.default", "matching"]);
    let refused = copy.force_push_target().expect_err("git refuses it too");
    let text = refused.to_string();
    assert!(text.contains("Canopy's Push to choice (simple)"), "{text}");
    assert!(!text.contains("push.default="), "{text}");
}

#[test]
fn pull_merge_creates_a_merge_commit() {
    isolate_git!(pull_merge_creates_a_merge_commit);
    let (up_dir, _up, _c, copy) = upstream_and_clone();
    diverge(up_dir.path(), &copy);
    copy.pull(PullStrategy::Merge, |_| {}).expect("pull");
    assert_eq!(head_parents(&copy), 2);
    assert!(copy.workdir().join("up.txt").exists());
}

#[test]
fn pull_passes_the_strategy_whatever_the_configuration_says() {
    isolate_git!(pull_passes_the_strategy_whatever_the_configuration_says);
    // The strategy Canopy was given decides: neither pull.rebase nor branch.<name>.rebase may
    // turn a Merge into a rebase, nor the other way round.
    for (key, value, strategy, parents) in [
        ("pull.rebase", "true", PullStrategy::Merge, 2),
        ("pull.rebase", "false", PullStrategy::Rebase, 1),
        ("branch.main.rebase", "true", PullStrategy::Merge, 2),
        ("branch.main.rebase", "false", PullStrategy::Rebase, 1),
    ] {
        let (up_dir, _up, _c, copy) = upstream_and_clone();
        git(copy.workdir(), &["config", key, value]);
        diverge(up_dir.path(), &copy);
        copy.pull(strategy, |_| {}).expect("pull");
        assert_eq!(
            head_parents(&copy),
            parents,
            "{key}={value} with {strategy:?}"
        );
    }
}

/// What a pull did to the clone, judged from the repository.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Pulled {
    FastForward,
    MergeCommit,
    Rebased,
    /// git refused; the branch, index and working tree are as they were.
    Refused,
}

/// A clone one commit behind its upstream (`diverged` false) or one behind and one ahead, with
/// each `key=value` of `config` set in the clone's own configuration.
fn pull_scenario(config: &[&str], diverged: bool) -> (tempfile::TempDir, tempfile::TempDir, Repo) {
    let (up_dir, _up, clone_dir, copy) = upstream_and_clone();
    if diverged {
        diverge(up_dir.path(), &copy);
    } else {
        fs::write(up_dir.path().join("up.txt"), "upstream\n").expect("write");
        git(up_dir.path(), &["add", "."]);
        git(up_dir.path(), &["commit", "-q", "-m", "feat: upstream"]);
    }
    configure_pull(copy.workdir(), config);
    (up_dir, clone_dir, copy)
}

/// Sets each `key=value` of `config` in the configuration of the repository at `repo`.
fn configure_pull(repo: &Path, config: &[&str]) {
    let settings: Vec<_> = config
        .iter()
        .map(|setting| setting.split_once('=').expect("key=value"))
        .collect();
    prepared::configure(repo, &settings);
}

/// A [`pull_scenario`] that the cases of a pull matrix copy. A pull leaves the upstream as it
/// was, so the copies share it, and a matrix builds one repository for each state, not hundreds.
struct PullTemplate {
    diverged: bool,
    up_dir: tempfile::TempDir,
    /// Holds the clone, closed, so nothing holds its files while they are copied.
    clone_dir: tempfile::TempDir,
    up_head: canopy_core::Oid,
}

impl PullTemplate {
    fn new(diverged: bool) -> Self {
        prepared::finish_housekeeping_first();
        let (up_dir, clone_dir, _clone) = pull_scenario(&[], diverged);
        let up_head = rev_parse_head(up_dir.path());
        Self {
            diverged,
            up_dir,
            clone_dir,
            up_head,
        }
    }

    /// A copy of the clone with each `key=value` of `config` set in its own configuration.
    fn copy(&self, config: &[&str]) -> (tempfile::TempDir, Repo) {
        copy_clone(self.clone_dir.path(), config)
    }

    /// That no pull of the matrix changed the upstream its copies share.
    fn assert_upstream_unchanged(&self) {
        assert_eq!(
            rev_parse_head(self.up_dir.path()),
            self.up_head,
            "a pull changed its upstream"
        );
    }
}

fn rev_parse_head(repo: &Path) -> canopy_core::Oid {
    git(repo, &["rev-parse", "HEAD"])
        .trim()
        .parse()
        .expect("a commit")
}

/// A copy of the clone at `clone_dir/clone` with each `key=value` of `config` set in its own
/// configuration.
fn copy_clone(clone_dir: &Path, config: &[&str]) -> (tempfile::TempDir, Repo) {
    let dir = tempfile::tempdir().expect("tempdir");
    let dest = dir.path().join("clone");
    prepared::copy_dir(&clone_dir.join("clone"), &dest);
    configure_pull(&dest, config);
    let copy = canopys_choices(Repo::open(&dest).expect("open copy"));
    (dir, copy)
}

/// Classifies the result of a pull in `copy`, whose upstream is at `up_head`, and checks that a
/// refusal left the repository as it was.
fn pulled(
    up_head: canopy_core::Oid,
    copy: &Repo,
    before: Option<canopy_core::Oid>,
    pull_succeeded: bool,
) -> Pulled {
    if !pull_succeeded {
        let snap = copy.snapshot(10).expect("snapshot");
        assert_eq!(snap.head.oid, before, "a refused pull moved HEAD");
        assert_eq!(snap.state, RepoState::Clean);
        assert!(snap.status.is_clean());
        return Pulled::Refused;
    }
    if copy.head().expect("head").oid == Some(up_head) {
        Pulled::FastForward
    } else if head_parents(copy) == 2 {
        Pulled::MergeCommit
    } else {
        Pulled::Rebased
    }
}

/// Combinations of the settings that decide a pull, as `key=value` lists.
const PULL_SETTINGS: &[&[&str]] = &[
    &[],
    &["pull.rebase=true"],
    &["pull.rebase=false"],
    &["pull.rebase=merges"],
    &["pull.rebase=m"],
    &["pull.rebase=interactive"],
    &["pull.rebase=i"],
    &["pull.rebase=yes"],
    &["pull.rebase=2"],
    &["pull.rebase=0"],
    &["pull.rebase="],
    &["pull.ff=only"],
    &["pull.ff=false"],
    &["pull.ff=true"],
    &["pull.ff="],
    &["merge.ff=false"],
    &["merge.ff=only"],
    &["pull.rebase=true", "pull.ff=only"],
    &["pull.rebase=true", "pull.ff=false"],
    &["pull.rebase=merges", "pull.ff=false"],
    &["pull.rebase=false", "pull.ff=only"],
    &["pull.rebase=false", "pull.ff=false"],
    &["pull.rebase=false", "pull.ff=true", "merge.ff=false"],
    &["pull.rebase=false", "merge.ff=false"],
    &["pull.rebase=false", "merge.ff=only"],
    &["pull.rebase=true", "merge.ff=only"],
    &["pull.ff=false", "merge.ff=only"],
    &["pull.ff=true", "merge.ff=only"],
    &["pull.ff=true", "merge.ff=false"],
    &["branch.main.rebase=true"],
    &["branch.main.rebase=false"],
    &["branch.main.rebase=merges"],
    &["branch.main.rebase=true", "pull.rebase=false"],
    &["branch.main.rebase=false", "pull.rebase=true"],
    &["branch.main.rebase=merges", "pull.ff=false"],
    &["branch.main.rebase=true", "pull.ff=only"],
    &["branch.main.rebase=false", "merge.ff=only"],
    &["branch.main.rebase=true", "pull.rebase=sometimes"],
    &["branch.other.rebase=true"],
    &["branch.other.rebase=true", "pull.rebase=false"],
];

/// Runs `check` on every one of `combinations`, spread over the machine's cores. Each combination
/// pulls copies of its own; one after another, the matrices took minutes on Windows, where
/// starting git is slow.
fn for_each_pull_setting(combinations: &[&[&str]], check: impl Fn(&[&str]) + Sync) {
    let threads = std::thread::available_parallelism().map_or(1, std::num::NonZero::get);
    let next = AtomicUsize::new(0);
    std::thread::scope(|scope| {
        for _ in 0..threads {
            scope.spawn(|| {
                while let Some(settings) = combinations.get(next.fetch_add(1, Ordering::Relaxed)) {
                    check(settings);
                }
            });
        }
    });
}

/// For every combination of settings: a pull with the strategy the configuration asks for does
/// what a bare `git pull` does, refusals included; and where it asks for nothing, git itself
/// refuses diverged branches. One test for each state of the clone, to share out between CI jobs.
fn pull_config_matches_a_bare_git_pull(diverged: bool) {
    let template = PullTemplate::new(diverged);
    for_each_pull_setting(PULL_SETTINGS, |settings| {
        let (_copy_dir, copy) = template.copy(settings);
        let before = copy.head().expect("head").oid;
        let config = copy.pull_config().expect("pull_config");
        let bare = pulled(
            template.up_head,
            &copy,
            before,
            canopy_core::cli::run(copy.workdir(), &["pull"]).is_ok(),
        );
        let what = format!("{settings:?} diverged={diverged}: {config:?}");
        match config.strategy {
            Some(strategy) => {
                let (_copy_dir, copy) = template.copy(settings);
                let before = copy.head().expect("head").oid;
                let ours = pulled(
                    template.up_head,
                    &copy,
                    before,
                    copy.pull(strategy, |_| {}).is_ok(),
                );
                assert_eq!(ours, bare, "{what} with {strategy:?}");
                assert!(!config.sources.is_empty(), "{what}: no source named");
            }
            None if diverged => {
                assert_eq!(bare, Pulled::Refused, "{what}: git pulled on its own");
                assert!(config.sources.is_empty(), "{what}");
            }
            None => {}
        }
    });
    template.assert_upstream_unchanged();
}

#[test]
fn pull_config_matches_what_git_pull_does_when_diverged() {
    isolate_git!(pull_config_matches_what_git_pull_does_when_diverged);
    pull_config_matches_a_bare_git_pull(true);
}

#[test]
fn pull_config_matches_what_git_pull_does_when_behind() {
    isolate_git!(pull_config_matches_what_git_pull_does_when_behind);
    pull_config_matches_a_bare_git_pull(false);
}

/// What a pull with `strategy` does to a clone, whatever the configuration says.
fn pull_outcome(strategy: PullStrategy, diverged: bool) -> Pulled {
    let (on_diverged, on_behind) = match strategy {
        PullStrategy::Merge => (Pulled::MergeCommit, Pulled::FastForward),
        PullStrategy::MergeNoFastForward => (Pulled::MergeCommit, Pulled::MergeCommit),
        PullStrategy::Rebase | PullStrategy::RebaseMerges => (Pulled::Rebased, Pulled::FastForward),
        PullStrategy::FastForwardOnly => (Pulled::Refused, Pulled::FastForward),
    };
    if diverged { on_diverged } else { on_behind }
}

/// Pulls with `strategy` under every combination in [`PULL_SETTINGS`], on a diverged and on a
/// fast-forwardable clone, and checks that the strategy alone decided what happened. One test for
/// each strategy, so the slowest matrix of the suite can be shared out between CI jobs.
fn pull_passes_the_strategy_under_every_setting(strategy: PullStrategy) {
    assert_eq!(
        PullStrategy::ALL.len(),
        5,
        "give the new strategy a test of its own below"
    );
    let templates = [true, false].map(PullTemplate::new);
    for_each_pull_setting(PULL_SETTINGS, |settings| {
        for template in &templates {
            let diverged = template.diverged;
            let (_copy_dir, copy) = template.copy(settings);
            let before = copy.head().expect("head").oid;
            let got = pulled(
                template.up_head,
                &copy,
                before,
                copy.pull(strategy, |_| {}).is_ok(),
            );
            assert_eq!(
                got,
                pull_outcome(strategy, diverged),
                "{strategy:?} with {settings:?} diverged={diverged}"
            );
        }
    });
    for template in &templates {
        template.assert_upstream_unchanged();
    }
}

/// The same pulls in two steps: the fetch, then the fetched upstream brought in with each
/// strategy. The fetch takes no strategy, so the strategies start from copies of one fetched
/// clone. `combined` picks the combinations of several settings, else those of one or none: with
/// `diverged` that makes four tests, which together cover every combination.
fn pull_fetched_passes_every_strategy(diverged: bool, combined: bool) {
    let template = PullTemplate::new(diverged);
    let combinations: Vec<_> = PULL_SETTINGS
        .iter()
        .copied()
        .filter(|settings| (settings.len() > 1) == combined)
        .collect();
    for_each_pull_setting(&combinations, |settings| {
        let (fetched_dir, fetched) = template.copy(settings);
        let before = fetched.head().expect("head").oid;
        fetched.fetch(Some("origin"), false, |_| {}).expect("fetch");
        drop(fetched);
        for strategy in PullStrategy::ALL {
            let (_copy_dir, copy) = copy_clone(fetched_dir.path(), &[]);
            let got = pulled(
                template.up_head,
                &copy,
                before,
                copy.pull_fetched(strategy, None, |_| {}).is_ok(),
            );
            assert_eq!(
                got,
                pull_outcome(strategy, diverged),
                "fetched {strategy:?} with {settings:?} diverged={diverged}"
            );
        }
    });
    template.assert_upstream_unchanged();
}

#[test]
fn a_fetched_pull_when_diverged_ignores_a_single_setting() {
    isolate_git!(a_fetched_pull_when_diverged_ignores_a_single_setting);
    pull_fetched_passes_every_strategy(true, false);
}

#[test]
fn a_fetched_pull_when_diverged_ignores_combined_settings() {
    isolate_git!(a_fetched_pull_when_diverged_ignores_combined_settings);
    pull_fetched_passes_every_strategy(true, true);
}

#[test]
fn a_fetched_pull_when_behind_ignores_a_single_setting() {
    isolate_git!(a_fetched_pull_when_behind_ignores_a_single_setting);
    pull_fetched_passes_every_strategy(false, false);
}

#[test]
fn a_fetched_pull_when_behind_ignores_combined_settings() {
    isolate_git!(a_fetched_pull_when_behind_ignores_combined_settings);
    pull_fetched_passes_every_strategy(false, true);
}

#[test]
fn pull_merge_ignores_the_configuration() {
    isolate_git!(pull_merge_ignores_the_configuration);
    pull_passes_the_strategy_under_every_setting(PullStrategy::Merge);
}

#[test]
fn pull_merge_no_ff_ignores_the_configuration() {
    isolate_git!(pull_merge_no_ff_ignores_the_configuration);
    pull_passes_the_strategy_under_every_setting(PullStrategy::MergeNoFastForward);
}

#[test]
fn pull_rebase_ignores_the_configuration() {
    isolate_git!(pull_rebase_ignores_the_configuration);
    pull_passes_the_strategy_under_every_setting(PullStrategy::Rebase);
}

#[test]
fn pull_rebase_merges_ignores_the_configuration() {
    isolate_git!(pull_rebase_merges_ignores_the_configuration);
    pull_passes_the_strategy_under_every_setting(PullStrategy::RebaseMerges);
}

#[test]
fn pull_ff_only_ignores_the_configuration() {
    isolate_git!(pull_ff_only_ignores_the_configuration);
    pull_passes_the_strategy_under_every_setting(PullStrategy::FastForwardOnly);
}

#[test]
fn pull_ignores_a_value_git_rejects_when_the_strategy_is_given() {
    isolate_git!(pull_ignores_a_value_git_rejects_when_the_strategy_is_given);
    // A bare `git pull` dies on pull.rebase=sometimes; a pull with a strategy does not read it,
    // and the resolver reports it instead of guessing.
    let (up_dir, _clone, copy) = pull_scenario(&["pull.rebase=sometimes"], true);
    let config = copy.pull_config().expect("pull_config");
    assert_eq!(config.strategy, None);
    assert_eq!(config.invalid.len(), 1);
    assert_eq!(config.invalid[0].key, "pull.rebase");
    assert_eq!(config.invalid[0].value, "sometimes");
    let err = canopy_core::cli::run(copy.workdir(), &["pull"]).expect_err("bare pull dies");
    assert!(err.to_string().contains("pull.rebase"), "{err}");
    copy.pull(PullStrategy::Rebase, |_| {}).expect("pull");
    assert_eq!(head_parents(&copy), 1);
    assert!(up_dir.path().join("up.txt").exists());
}

#[test]
fn pull_config_names_the_setting_its_value_and_where_it_is_set() {
    isolate_git!(pull_config_names_the_setting_its_value_and_where_it_is_set);
    let (_up, _clone, copy) = pull_scenario(&[], true);
    let workdir = copy.workdir();

    // Nothing set anywhere.
    let config = copy.pull_config().expect("pull_config");
    assert_eq!(config.strategy, None);
    assert_eq!(config.describe(), None);

    // The user's global configuration (the file GIT_CONFIG_GLOBAL names).
    git(workdir, &["config", "--global", "pull.rebase", "merges"]);
    let config = copy.pull_config().expect("pull_config");
    assert_eq!(config.strategy, Some(PullStrategy::RebaseMerges));
    let source = &config.sources[0];
    assert_eq!(source.key, "pull.rebase");
    assert_eq!(source.value, "merges");
    assert_eq!(source.scope, ConfigScope::Global);
    assert!(source.origin.starts_with("file:"), "{}", source.origin);
    assert!(source.file.as_ref().is_some_and(|f| f.is_absolute()));
    assert_eq!(
        config.describe().as_deref(),
        Some("pull.rebase=merges (your global Git config)")
    );

    // The repository's own value is read after the global one and wins.
    git(workdir, &["config", "pull.rebase", "false"]);
    let config = copy.pull_config().expect("pull_config");
    assert_eq!(config.strategy, Some(PullStrategy::Merge));
    // The global configuration alone, read even from inside the repository, ignores it.
    let global = canopy_core::global_pull_config(workdir).expect("global_pull_config");
    assert_eq!(global.strategy, Some(PullStrategy::RebaseMerges));
    assert_eq!(global.sources[0].scope, ConfigScope::Global);
    let source = &config.sources[0];
    assert_eq!(source.scope, ConfigScope::Local);
    assert_eq!(source.value, "false");
    let file = source.file.as_ref().expect("a file");
    assert!(file.is_absolute());
    assert!(file.ends_with(".git/config"), "{}", file.display());
    assert!(file.exists());

    // A branch's own setting beats pull.rebase, wherever each is set.
    git(workdir, &["config", "branch.main.rebase", "true"]);
    let config = copy.pull_config().expect("pull_config");
    assert_eq!(config.strategy, Some(PullStrategy::Rebase));
    assert_eq!(config.sources[0].key, "branch.main.rebase");
    assert_eq!(
        config.describe().as_deref(),
        Some("branch.main.rebase=true (repository)")
    );
    assert_eq!(
        config
            .contradicted_by(PullStrategy::Merge)
            .map(|s| s.key.as_str()),
        Some("branch.main.rebase")
    );
    assert_eq!(config.contradicted_by(PullStrategy::Rebase), None);
}

#[test]
fn pull_config_follows_the_branch_it_is_asked_about() {
    isolate_git!(pull_config_follows_the_branch_it_is_asked_about);
    let (_up, _clone, copy) = pull_scenario(&["pull.rebase=false"], true);
    let workdir = copy.workdir();
    // Branch names with slashes and dots are subsections of the key as they are.
    git(workdir, &["config", "branch.feature/a.b.rebase", "merges"]);
    let on_main = copy.pull_config().expect("pull_config");
    assert_eq!(on_main.strategy, Some(PullStrategy::Merge));
    let other = copy
        .pull_config_for(Some("feature/a.b"))
        .expect("pull_config_for");
    assert_eq!(other.strategy, Some(PullStrategy::RebaseMerges));
    assert_eq!(other.sources[0].key, "branch.feature/a.b.rebase");
    // Not on a branch: only pull.rebase applies.
    let none = copy.pull_config_for(None).expect("pull_config_for");
    assert_eq!(none.strategy, Some(PullStrategy::Merge));

    git(workdir, &["checkout", "-q", "--detach"]);
    git(workdir, &["config", "branch.main.rebase", "true"]);
    let detached = copy.pull_config().expect("pull_config");
    assert_eq!(detached.strategy, Some(PullStrategy::Merge));
    assert_eq!(detached.sources[0].key, "pull.rebase");
}

#[test]
fn pull_config_reads_a_key_without_a_value_and_included_files() {
    isolate_git!(pull_config_reads_a_key_without_a_value_and_included_files);
    let (_up, _clone, copy) = pull_scenario(&[], true);
    let git_dir = copy.workdir().join(".git");
    let mut config = fs::read_to_string(git_dir.join("config")).expect("read");
    config.push_str("[include]\n\tpath = extra.cfg\n[branch \"main\"]\n\trebase\n");
    fs::write(git_dir.join("config"), config).expect("write");
    fs::write(git_dir.join("extra.cfg"), "[pull]\n\tff = only\n").expect("write");

    // pull.ff=only (from the included file) ends every pull that cannot fast-forward ...
    let with_include = copy.pull_config().expect("pull_config");
    assert_eq!(with_include.strategy, Some(PullStrategy::FastForwardOnly));
    let source = &with_include.sources[0];
    assert_eq!(source.key, "pull.ff");
    assert_eq!(source.scope, ConfigScope::Local);
    assert!(
        source
            .file
            .as_ref()
            .is_some_and(|f| f.ends_with(".git/extra.cfg"))
    );
    // ... and without it, the valueless branch.main.rebase means true.
    git(copy.workdir(), &["config", "--unset", "include.path"]);
    let value_less = copy.pull_config().expect("pull_config");
    assert_eq!(value_less.strategy, Some(PullStrategy::Rebase));
    assert_eq!(value_less.sources[0].value, "true");
}

// macOS file systems (APFS, HFS+) refuse a file name that is not UTF-8.
#[cfg(all(unix, not(target_os = "macos")))]
#[test]
fn pull_config_names_a_file_that_is_not_utf8() {
    use std::os::unix::ffi::OsStrExt;

    isolate_git!(pull_config_names_a_file_that_is_not_utf8);

    let (_up, _clone, copy) = pull_scenario(&[], true);
    let git_dir = copy.workdir().join(".git");
    let name = std::ffi::OsStr::from_bytes(b"caf\xe9.cfg");
    let mut config = fs::read(git_dir.join("config")).expect("read");
    config.extend_from_slice(b"[include]\n\tpath = caf\xe9.cfg\n");
    fs::write(git_dir.join("config"), config).expect("write");
    fs::write(git_dir.join(name), "[pull]\n\trebase = true\n").expect("write");

    let config = copy.pull_config().expect("pull_config");
    assert_eq!(config.strategy, Some(PullStrategy::Rebase));
    let file = config.sources[0].file.as_ref().expect("a file");
    assert_eq!(file, &git_dir.join(name));
    assert!(file.exists());
}

#[test]
fn pull_config_reads_through_git_not_libgit2() {
    // libgit2 sees pull.rebase=true in $HOME, git (told to use another global file) does not.
    isolate_git!(
        pull_config_reads_through_git_not_libgit2,
        "[pull]\n\trebase = true\n",
        &[]
    );
    let (_up, _clone, copy) = pull_scenario(&[], true);
    assert_eq!(copy.pull_config().expect("pull_config").strategy, None);
}

#[test]
fn pull_strategy_follows_the_configuration_else_the_fallback() {
    isolate_git!(pull_strategy_follows_the_configuration_else_the_fallback);
    // pull.rebase=true asks for a rebase, whatever the fallback is ...
    let (_up, _clone, copy) = pull_scenario(&["pull.rebase=true"], true);
    copy.pull(copy.pull_strategy(PullStrategy::Merge), |_| {})
        .expect("pull");
    assert_eq!(head_parents(&copy), 1);

    // ... and with nothing configured the fallback is passed to git, so a diverged pull works
    // where a bare `git pull` refuses.
    let (_up, _clone, copy) = pull_scenario(&[], true);
    copy.pull(copy.pull_strategy(PullStrategy::Merge), |_| {})
        .expect("pull");
    assert_eq!(head_parents(&copy), 2);
    let (_up, _clone, copy) = pull_scenario(&[], true);
    copy.pull(copy.pull_strategy(PullStrategy::Rebase), |_| {})
        .expect("pull");
    assert_eq!(head_parents(&copy), 1);
}

#[test]
fn a_pull_reports_git_s_own_error_for_a_broken_configuration() {
    isolate_git!(a_pull_reports_git_s_own_error_for_a_broken_configuration);
    let (_up, _clone, copy) = pull_scenario(&[], true);
    let path = copy.workdir().join(".git/config");
    let mut config = fs::read_to_string(&path).expect("read");
    config.push_str("[pull\n\trebase = true\n");
    fs::write(&path, config).expect("write");
    let before = copy.head().expect("head").oid;

    copy.pull_config().expect_err("the resolver cannot read it");
    let err = copy
        .pull(copy.pull_strategy(PullStrategy::Merge), |_| {})
        .expect_err("git refuses too");
    assert!(err.to_string().contains("bad config"), "{err}");
    assert_eq!(copy.head().expect("head").oid, before);
}

#[test]
fn fetch_prunes_only_when_asked() {
    isolate_git!(fetch_prunes_only_when_asked);
    let (up_dir, _up, _c, copy) = upstream_and_clone();
    let up = up_dir.path();
    git(up, &["branch", "doomed"]);
    git(up, &["tag", "v-new"]);
    copy.fetch(Some("origin"), false, |_| {}).expect("fetch");
    let has = |name: &str| copy.git().find_reference(name).is_ok();
    assert!(has("refs/remotes/origin/doomed"));
    assert!(has("refs/tags/v-new"), "tags are fetched");

    git(up, &["branch", "-D", "doomed"]);
    copy.fetch(Some("origin"), false, |_| {}).expect("fetch");
    assert!(has("refs/remotes/origin/doomed"), "kept without prune");
    copy.fetch(None, true, |_| {}).expect("fetch --prune");
    assert!(!has("refs/remotes/origin/doomed"), "pruned");
    assert!(has("refs/remotes/origin/main"));
}

/// Canopy's choice is passed to git: with pruning off, `fetch.prune` and `remote.<name>.prune`
/// in the user's configuration do not prune anyway.
#[test]
fn fetch_without_prune_keeps_branches_even_when_the_config_prunes() {
    isolate_git!(fetch_without_prune_keeps_branches_even_when_the_config_prunes);
    let (up_dir, _up, _c, copy) = upstream_and_clone();
    let up = up_dir.path();
    let p = copy.workdir().to_path_buf();
    git(&p, &["config", "fetch.prune", "true"]);
    git(&p, &["config", "remote.origin.prune", "true"]);
    git(up, &["branch", "doomed"]);
    copy.fetch(Some("origin"), false, |_| {}).expect("fetch");
    let has = |name: &str| copy.git().find_reference(name).is_ok();
    assert!(has("refs/remotes/origin/doomed"));

    git(up, &["branch", "-D", "doomed"]);
    copy.fetch(Some("origin"), false, |_| {}).expect("fetch");
    assert!(
        has("refs/remotes/origin/doomed"),
        "the configuration pruned although Canopy asked not to"
    );
    copy.fetch(None, false, |_| {}).expect("fetch --all");
    assert!(has("refs/remotes/origin/doomed"), "--all pruned too");
    copy.fetch(None, true, |_| {}).expect("fetch --prune");
    assert!(!has("refs/remotes/origin/doomed"), "pruned when asked");
}

/// `remote.<name>.tagOpt` decides for its remote while Canopy follows the configuration; every
/// other remote still brings its tags.
#[test]
fn fetch_leaves_a_remotes_own_tag_setting_alone() {
    isolate_git!(fetch_leaves_a_remotes_own_tag_setting_alone);
    let (up_dir, _up, _c, copy) = upstream_and_clone();
    let (other_dir, _other, _d, _) = upstream_and_clone();
    let p = copy.workdir().to_path_buf();
    let other = other_dir.path().to_string_lossy().into_owned();
    // `=` is allowed in a remote's name.
    git(&p, &["remote", "add", "other=one", &other]);
    let (third_dir, _third, _e, _) = upstream_and_clone();
    let third = third_dir.path().to_string_lossy().into_owned();
    git(&p, &["remote", "add", "third", &third]);
    git(&p, &["config", "remote.origin.tagOpt", "--no-tags"]);
    // On its own line of history, where git's own default would not follow the tag either.
    let tagged = |dir: &Path, tag: &str| {
        git(dir, &["commit", "-q", "--allow-empty", "-m", tag]);
        git(dir, &["tag", tag]);
        git(dir, &["reset", "-q", "--hard", "HEAD^"]);
    };
    tagged(up_dir.path(), "v-origin");
    tagged(other_dir.path(), "v-other");
    tagged(third_dir.path(), "v-third");
    let has = |copy: &Repo, tag: &str| {
        let name = format!("refs/tags/{tag}");
        copy.git().find_reference(&name).is_ok()
    };
    copy.set_options(GitOptions {
        follow_config: true,
        ..GitOptions::default()
    });
    copy.fetch(Some("origin"), false, |_| {}).expect("fetch");
    copy.fetch(None, false, |_| {}).expect("fetch --all");
    assert!(!has(&copy, "v-origin"), "origin asks for no tags");
    assert!(has(&copy, "v-other"), "the other remote's tags");
    assert!(has(&copy, "v-third"), "and the third's");

    copy.set_options(GitOptions {
        follow_config: false,
        ..GitOptions::default()
    });
    copy.fetch(Some("origin"), false, |_| {}).expect("fetch");
    assert!(
        has(&copy, "v-origin"),
        "Canopy decides when it does not follow"
    );
}

/// A remote name that looks like an option stays a name: it cannot turn pruning back on.
#[test]
fn fetch_takes_the_remote_as_a_name_never_an_option() {
    isolate_git!(fetch_takes_the_remote_as_a_name_never_an_option);
    let (up_dir, _up, _c, copy) = upstream_and_clone();
    let up = up_dir.path();
    git(up, &["branch", "doomed"]);
    copy.fetch(Some("origin"), false, |_| {}).expect("fetch");
    git(up, &["branch", "-D", "doomed"]);
    let has = |name: &str| copy.git().find_reference(name).is_ok();
    let _ = copy.fetch(Some("--prune"), false, |_| {});
    assert!(
        has("refs/remotes/origin/doomed"),
        "the remote argument became --prune"
    );
}

#[test]
fn remotes_report_the_default_branch() {
    isolate_git!(remotes_report_the_default_branch);
    let (up_dir, _up, _c, copy) = upstream_and_clone();
    let origin = |repo: &Repo| {
        repo.snapshot(10)
            .expect("snapshot")
            .remotes
            .into_iter()
            .find(|r| r.name == "origin")
            .expect("origin")
    };
    assert_eq!(origin(&copy).default_branch.as_deref(), Some("main"));

    // `git remote set-head` moves it; deleting it clears it.
    git(up_dir.path(), &["branch", "develop"]);
    copy.fetch(Some("origin"), false, |_| {}).expect("fetch");
    git(copy.workdir(), &["remote", "set-head", "origin", "develop"]);
    assert_eq!(origin(&copy).default_branch.as_deref(), Some("develop"));
    git(copy.workdir(), &["remote", "set-head", "origin", "-d"]);
    assert_eq!(origin(&copy).default_branch, None);

    // A remote added by hand and pushed to has no HEAD of its own.
    let (_dir, repo) = fixture();
    let bare = tempfile::tempdir().expect("tempdir");
    git(bare.path(), &["init", "-q", "--bare", "-b", "main"]);
    repo.add_remote("origin", &bare.path().to_string_lossy())
        .expect("remote");
    repo.push(|_| {}).expect("push");
    let remote = origin(&repo);
    assert!(remote.url.is_some());
    assert_eq!(remote.default_branch, None);
}

#[test]
fn checkout_request_fetches_and_fast_forwards_the_request_branch() {
    isolate_git!(checkout_request_fetches_and_fast_forwards_the_request_branch);
    // A working repository pushes `main` and a request head to a bare "server".
    let (work_dir, _work) = fixture();
    let work = work_dir.path();
    let server = tempfile::tempdir().expect("tempdir");
    git(server.path(), &["init", "-q", "--bare", "-b", "main"]);
    let server_url = server.path().to_string_lossy().into_owned();
    git(work, &["push", "-q", &server_url, "main"]);
    git(work, &["switch", "-q", "-c", "contrib"]);
    fs::write(work.join("pr.txt"), "one\n").expect("write");
    git(work, &["add", "."]);
    git(work, &["commit", "-q", "-m", "feat: request"]);
    git(
        work,
        &["push", "-q", &server_url, "contrib:refs/pull/1/head"],
    );
    let rev = |dir: &Path, r: &str| git(dir, &["rev-parse", r]).trim().to_owned();
    let first = rev(work, "HEAD");

    let clone_dir = tempfile::tempdir().expect("tempdir");
    let dest = clone_dir.path().join("clone");
    canopy_core::ops::clone(&server_url, &dest, false, |_| {}).expect("clone");
    configure(&dest);
    let repo = Repo::open(&dest).expect("open");
    let head = |repo: &Repo| {
        let h = repo.head().expect("head");
        (h.branch, h.oid.map(|o| o.to_string()))
    };

    // New branch: created at the request head, with no upstream.
    repo.checkout_request("origin", "refs/pull/1/head", "pr/1", |_| {})
        .expect("checkout request");
    assert_eq!(head(&repo), (Some("pr/1".into()), Some(first.clone())));
    assert_eq!(rev(&dest, "refs/canopy/requests/origin/pull/1/head"), first);
    let has = |name: &str| repo.git().find_reference(name).is_ok();
    assert!(!has("refs/remotes/origin/pr/1"), "no remote-tracking ref");
    let pr = repo
        .branches()
        .expect("branches")
        .into_iter()
        .find(|b| b.name == "pr/1")
        .expect("pr/1");
    assert_eq!(pr.upstream, None);
    assert!(dest.join("pr.txt").exists());

    // The request advances; checking it out again from another branch fast-forwards it.
    fs::write(work.join("pr.txt"), "two\n").expect("write");
    git(work, &["commit", "-q", "-am", "feat: request update"]);
    git(
        work,
        &["push", "-q", &server_url, "contrib:refs/pull/1/head"],
    );
    let second = rev(work, "HEAD");
    repo.checkout_branch("main").expect("switch to main");
    repo.checkout_request("origin", "refs/pull/1/head", "pr/1", |_| {})
        .expect("update request");
    assert_eq!(head(&repo), (Some("pr/1".into()), Some(second)));
    assert_eq!(
        fs::read_to_string(dest.join("pr.txt")).expect("read"),
        "two\n"
    );

    // Local commits on top of the request head: checking it out again just switches to the
    // branch, like `git merge --ff-only` finding it already up to date.
    fs::write(dest.join("mine.txt"), "mine\n").expect("write");
    repo.stage_all_except_repositories().expect("stage");
    let mine = repo.commit("feat: mine", false, false).expect("commit");
    repo.checkout_branch("main").expect("switch to main");
    repo.checkout_request("origin", "refs/pull/1/head", "pr/1", |_| {})
        .expect("branch ahead of the request");
    assert_eq!(head(&repo), (Some("pr/1".into()), Some(mine.to_string())));

    // Local commits are never thrown away: once the request head is rewritten the two have
    // diverged, and nothing is switched or moved.
    fs::write(work.join("pr.txt"), "rewritten\n").expect("write");
    git(
        work,
        &["commit", "-q", "-a", "--amend", "-m", "feat: rewritten"],
    );
    git(
        work,
        &["push", "-q", "-f", &server_url, "contrib:refs/pull/1/head"],
    );
    repo.checkout_branch("main").expect("switch to main");
    let main = rev(&dest, "main");
    match repo.checkout_request("origin", "refs/pull/1/head", "pr/1", |_| {}) {
        Err(canopy_core::Error::Invalid(msg)) => assert!(msg.contains("diverged"), "{msg}"),
        other => panic!("unexpected {other:?}"),
    }
    assert_eq!(head(&repo), (Some("main".into()), Some(main)));
    assert_eq!(rev(&dest, "pr/1"), mine.to_string());
    assert!(repo.snapshot(10).expect("snapshot").status.is_clean());
    // The private ref still moved to the rewritten head (it is forced, like a fetch).
    assert_eq!(
        rev(&dest, "refs/canopy/requests/origin/pull/1/head"),
        rev(work, "HEAD")
    );
}

#[test]
fn checkout_request_leaves_a_real_remote_branch_of_the_same_name_alone() {
    isolate_git!(checkout_request_leaves_a_real_remote_branch_of_the_same_name_alone);
    // The server has a real branch `pr/1` and, separately, the request head refs/pull/1/head.
    let (work_dir, _work) = fixture();
    let work = work_dir.path();
    let server = tempfile::tempdir().expect("tempdir");
    git(server.path(), &["init", "-q", "--bare", "-b", "main"]);
    let server_url = server.path().to_string_lossy().into_owned();
    git(work, &["push", "-q", &server_url, "main"]);
    git(work, &["switch", "-q", "-c", "real"]);
    fs::write(work.join("real.txt"), "real\n").expect("write");
    git(work, &["add", "."]);
    git(work, &["commit", "-q", "-m", "feat: real branch"]);
    git(work, &["push", "-q", &server_url, "real:refs/heads/pr/1"]);
    let real = git(work, &["rev-parse", "HEAD"]).trim().to_owned();
    git(work, &["switch", "-q", "main"]);
    git(work, &["switch", "-q", "-c", "contrib"]);
    fs::write(work.join("pr.txt"), "request\n").expect("write");
    git(work, &["add", "."]);
    git(work, &["commit", "-q", "-m", "feat: request"]);
    git(
        work,
        &["push", "-q", &server_url, "contrib:refs/pull/1/head"],
    );
    let request = git(work, &["rev-parse", "HEAD"]).trim().to_owned();

    let clone_dir = tempfile::tempdir().expect("tempdir");
    let dest = clone_dir.path().join("clone");
    canopy_core::ops::clone(&server_url, &dest, false, |_| {}).expect("clone");
    configure(&dest);
    let repo = Repo::open(&dest).expect("open");
    let rev = |r: &str| git(&dest, &["rev-parse", r]).trim().to_owned();
    assert_eq!(rev("refs/remotes/origin/pr/1"), real);

    repo.checkout_request("origin", "refs/pull/1/head", "pr/1", |_| {})
        .expect("checkout request");
    assert_eq!(
        rev("refs/remotes/origin/pr/1"),
        real,
        "tracking ref untouched"
    );
    assert_eq!(rev("refs/canopy/requests/origin/pull/1/head"), request);
    assert_eq!(rev("HEAD"), request);
    let pr = repo
        .branches()
        .expect("branches")
        .into_iter()
        .find(|b| b.name == "pr/1")
        .expect("pr/1");
    assert_eq!(pr.upstream, None, "--no-track");

    // A prune keeps both the real branch's tracking ref and the private request ref.
    repo.fetch(Some("origin"), true, |_| {})
        .expect("fetch --prune");
    assert_eq!(rev("refs/remotes/origin/pr/1"), real);
    assert_eq!(rev("refs/canopy/requests/origin/pull/1/head"), request);

    // A local `pr/1` that is the real branch (tracking origin/pr/1) is unrelated to the request:
    // refused, and neither the branch nor HEAD moves.
    let (_d2, other) = {
        let d = tempfile::tempdir().expect("tempdir");
        let dest2 = d.path().join("clone");
        canopy_core::ops::clone(&server_url, &dest2, false, |_| {}).expect("clone");
        configure(&dest2);
        let r = Repo::open(&dest2).expect("open");
        (d, r)
    };
    let p2 = other.workdir().to_path_buf();
    git(&p2, &["branch", "--track", "pr/1", "origin/pr/1"]);
    match other.checkout_request("origin", "refs/pull/1/head", "pr/1", |_| {}) {
        Err(canopy_core::Error::Invalid(msg)) => assert!(msg.contains("pr/1"), "{msg}"),
        res => panic!("unexpected {res:?}"),
    }
    assert_eq!(git(&p2, &["rev-parse", "pr/1"]).trim(), real);
    assert_eq!(
        git(&p2, &["symbolic-ref", "--short", "HEAD"]).trim(),
        "main"
    );
    assert_eq!(
        git(&p2, &["rev-parse", "refs/remotes/origin/pr/1"]).trim(),
        real
    );
}

#[test]
fn checkout_request_rejects_bad_names_without_fetching() {
    isolate_git!(checkout_request_rejects_bad_names_without_fetching);
    let (_dir, repo) = fixture();
    let before = repo.head().expect("head");
    for (remote, remote_ref, branch) in [
        ("origin", "refs/pull/1/head", "bad..name"),
        ("origin", "refs/pull/1/head", "-x"),
        ("origin", "refs/pull/1/head", "@{-1}"),
        ("origin", "refs/pull/1/head", ""),
        ("origin", "refs/pull/1/head", "a b"),
        ("origin", "pull/1/head", "pr/1"),
        ("origin", "refs/pull/1/head..x", "pr/1"),
        ("origin", "--upload-pack=evil", "pr/1"),
        ("-oops", "refs/pull/1/head", "pr/1"),
        ("", "refs/pull/1/head", "pr/1"),
    ] {
        match repo.checkout_request(remote, remote_ref, branch, |_| {}) {
            Err(canopy_core::Error::Invalid(_)) => {}
            other => panic!("{remote:?} {remote_ref:?} {branch:?}: {other:?}"),
        }
    }
    assert_eq!(repo.head().expect("head"), before);
    assert_eq!(repo.branches().expect("branches").len(), 1);
}

// ---------------------------------------------------------------------------------------------
// Conflict resolution and merge modes. Expected states were recorded with git 2.43 by running the
// same commands by hand (`git checkout --ours/--theirs`, `git add`, `git rm`, `git merge --squash`
// / `--ff-only` / `--no-ff`) in a scratch repository.

/// Index entries of `path` as `(mode, blob, stage)`, from `git ls-files -s`.
fn stages(dir: &Path, path: &str) -> Vec<(String, String, u8)> {
    git(dir, &["--literal-pathspecs", "ls-files", "-s", "--", path])
        .lines()
        .map(|l| {
            let (meta, _) = l.split_once('\t').expect("tab");
            let f: Vec<&str> = meta.split(' ').collect();
            (
                f[0].to_owned(),
                f[1].to_owned(),
                f[2].parse().expect("stage"),
            )
        })
        .collect()
}

fn rev(dir: &Path, rev: &str) -> String {
    git(dir, &["rev-parse", rev]).trim().to_owned()
}

fn parents(dir: &Path, rev: &str) -> Vec<String> {
    let out = git(dir, &["rev-list", "--parents", "-n", "1", rev]);
    out.split_whitespace().skip(1).map(str::to_owned).collect()
}

/// `main` and `other` both change lines 2 and 7 of `a.txt`.
fn both_modified(dir: &Path) {
    git(dir, &["switch", "-q", "-c", "other"]);
    fs::write(
        dir.join("a.txt"),
        "one\nTHEIRS 2\nthree\nfour\nfive\nsix\nTHEIRS 7\neight\nnine\nten\n",
    )
    .expect("write");
    git(dir, &["commit", "-q", "-am", "theirs"]);
    git(dir, &["switch", "-q", "main"]);
    fs::write(
        dir.join("a.txt"),
        "one\nOURS 2\nthree\nfour\nfive\nsix\nOURS 7\neight\nnine\nten\n",
    )
    .expect("write");
    git(dir, &["commit", "-q", "-am", "ours"]);
}

#[test]
fn diff3_conflict_resolved_in_the_editor_completes_the_merge() {
    isolate_git!(diff3_conflict_resolved_in_the_editor_completes_the_merge);
    let (dir, repo) = fixture();
    let p = dir.path();
    git(p, &["config", "merge.conflictStyle", "diff3"]);
    both_modified(p);
    repo.merge("other", MergeMode::Default).unwrap_err();

    assert_eq!(
        repo.conflict_kind("a.txt").expect("kind"),
        Some(ConflictKind::BothModified)
    );
    let file = repo.conflict_file("a.txt").expect("conflict file");
    let regions: Vec<&ConflictRegion> = file.regions().collect();
    assert_eq!(regions.len(), 2);
    assert_eq!(regions[0].ours, ["OURS 2"]);
    assert_eq!(regions[0].base.as_deref(), Some(&["two".to_owned()][..]));
    assert_eq!(regions[0].theirs, ["THEIRS 2"]);
    assert_eq!(regions[0].ours_label, "HEAD");
    assert_eq!(regions[0].theirs_label, "other");
    assert_eq!(regions[1].base.as_deref(), Some(&["seven".to_owned()][..]));

    // Refused while markers remain: nothing is written or staged.
    let before = fs::read_to_string(p.join("a.txt")).expect("read");
    let partial = file.render(&[Some(Choice::Theirs), None]);
    assert!(
        repo.write_resolution("a.txt", &partial, true, file.fingerprint())
            .is_err()
    );
    assert_eq!(fs::read_to_string(p.join("a.txt")).expect("read"), before);
    assert!(repo.mark_resolved("a.txt").is_err());
    assert_eq!(stages(p, "a.txt").len(), 3);

    // Saving a partial resolution keeps the conflict open.
    repo.write_resolution("a.txt", &partial, false, file.fingerprint())
        .expect("save partial");
    assert_eq!(fs::read_to_string(p.join("a.txt")).expect("read"), partial);
    assert_eq!(stages(p, "a.txt").len(), 3);

    // The save changed the file, so the rest is resolved from a fresh parse, as the app does.
    let file = repo.conflict_file("a.txt").expect("reparse");
    assert_eq!(file.conflicts(), 1);
    let done = file.render(&[Some(Choice::Base)]);
    let expected = "one\nTHEIRS 2\nthree\nfour\nfive\nsix\nseven\neight\nnine\nten\n";
    assert_eq!(done, expected);
    repo.write_resolution("a.txt", &done, true, file.fingerprint())
        .expect("resolve");
    let st = stages(p, "a.txt");
    assert_eq!(st.len(), 1);
    assert_eq!(st[0].2, 0);
    assert_eq!(repo.conflict_kind("a.txt").expect("kind"), None);

    repo.continue_or_abort(RepoState::Merge, false)
        .expect("merge --continue");
    let snap = repo.snapshot(10).expect("snapshot");
    assert_eq!(snap.state, RepoState::Clean);
    assert!(snap.status.is_clean());
    assert_eq!(snap.commits[0].parents.len(), 2);
    assert_eq!(git(p, &["show", "HEAD:a.txt"]), expected);
}

#[test]
fn mark_resolved_stages_a_hand_edited_file() {
    isolate_git!(mark_resolved_stages_a_hand_edited_file);
    let (dir, repo) = fixture();
    let p = dir.path();
    both_modified(p);
    repo.merge("other", MergeMode::Default).unwrap_err();
    fs::write(p.join("a.txt"), "by hand\n").expect("write");
    repo.mark_resolved("a.txt").expect("mark resolved");
    let st = stages(p, "a.txt");
    assert_eq!(st.len(), 1);
    assert_eq!(st[0].2, 0);
    assert_eq!(git(p, &["show", ":a.txt"]), "by hand\n");
}

#[test]
fn write_resolution_with_the_parsed_fingerprint_resolves() {
    isolate_git!(write_resolution_with_the_parsed_fingerprint_resolves);
    let (dir, repo) = fixture();
    let p = dir.path();
    both_modified(p);
    repo.merge("other", MergeMode::Default).unwrap_err();
    let file = repo.conflict_file("a.txt").expect("parse");
    let done = file.render(&[Some(Choice::Ours), Some(Choice::Theirs)]);
    repo.write_resolution("a.txt", &done, true, file.fingerprint())
        .expect("resolve");
    assert_eq!(fs::read_to_string(p.join("a.txt")).expect("read"), done);
    let st = stages(p, "a.txt");
    assert_eq!(st.len(), 1);
    assert_eq!(st[0].2, 0);
    assert_eq!(git(p, &["show", ":a.txt"]), done);
}

/// Regression: the user hand-fixes the file in an editor and saves, then clicks "Save and mark
/// resolved" before Canopy re-reads it. The stale rendering must not replace the hand edit.
#[test]
fn write_resolution_refuses_a_file_changed_since_it_was_parsed() {
    isolate_git!(write_resolution_refuses_a_file_changed_since_it_was_parsed);
    let (dir, repo) = fixture();
    let p = dir.path();
    both_modified(p);
    repo.merge("other", MergeMode::Default).unwrap_err();
    let original = fs::read_to_string(p.join("a.txt")).expect("read");
    let file = repo.conflict_file("a.txt").expect("parse");
    let stale = file.render(&[Some(Choice::Ours), Some(Choice::Ours)]);
    let conflicted = stages(p, "a.txt");
    assert_eq!(conflicted.len(), 3);

    let edits = [
        ("hand fix", "one\nby hand\nten\n".to_owned()),
        ("same length", original.replacen("OURS 2", "MINE 2", 1)),
        ("line endings", original.replace('\n', "\r\n")),
    ];
    for (name, edit) in &edits {
        fs::write(p.join("a.txt"), edit).expect("hand edit");
        for mark in [true, false] {
            let err = repo
                .write_resolution("a.txt", &stale, mark, file.fingerprint())
                .expect_err(name);
            assert!(
                matches!(&err, canopy_core::Error::ChangedOnDisk(path) if path == "a.txt"),
                "{name} mark={mark}: {err:?}"
            );
            assert_eq!(
                fs::read_to_string(p.join("a.txt")).expect("read"),
                *edit,
                "{name} mark={mark}"
            );
            assert_eq!(stages(p, "a.txt"), conflicted, "{name} mark={mark}");
        }
    }

    // A file removed since it was parsed is not brought back.
    fs::remove_file(p.join("a.txt")).expect("rm");
    let err = repo
        .write_resolution("a.txt", &stale, true, file.fingerprint())
        .expect_err("removed");
    assert!(
        matches!(&err, canopy_core::Error::ChangedOnDisk(_)),
        "{err:?}"
    );
    assert!(!p.join("a.txt").exists());
    assert_eq!(stages(p, "a.txt"), conflicted);

    // Reloading gives the fingerprint of what is on disk now, and saving works again.
    fs::write(p.join("a.txt"), &original).expect("restore");
    let reloaded = repo.conflict_file("a.txt").expect("reparse");
    repo.write_resolution("a.txt", &stale, true, reloaded.fingerprint())
        .expect("save after reload");
    assert_eq!(git(p, &["show", ":a.txt"]), stale);
}

#[test]
fn conflict_fingerprint_is_stable_across_parses() {
    isolate_git!(conflict_fingerprint_is_stable_across_parses);
    let (dir, repo) = fixture();
    let p = dir.path();
    both_modified(p);
    repo.merge("other", MergeMode::Default).unwrap_err();
    let first = repo.conflict_file("a.txt").expect("parse");
    let second = repo.conflict_file("a.txt").expect("parse again");
    assert_eq!(first.fingerprint(), second.fingerprint());
    let text = fs::read_to_string(p.join("a.txt")).expect("read");
    assert_eq!(
        ConflictFile::parse(&text).fingerprint(),
        first.fingerprint()
    );
    // An editor saving identical bytes (a new file and mtime) is not a change.
    fs::remove_file(p.join("a.txt")).expect("rm");
    fs::write(p.join("a.txt"), &text).expect("rewrite");
    let resaved = repo.conflict_file("a.txt").expect("parse resaved");
    assert_eq!(resaved.fingerprint(), first.fingerprint());
    let done = first.render(&[Some(Choice::Theirs), Some(Choice::Theirs)]);
    repo.write_resolution("a.txt", &done, false, first.fingerprint())
        .expect("same bytes still match");
}

#[test]
fn resolve_with_side_takes_the_sides_mode_without_core_filemode() {
    isolate_git!(resolve_with_side_takes_the_sides_mode_without_core_filemode);
    // With core.fileMode off (Git for Windows' default) `git add` cannot see the executable bit
    // and stages the mode of our side: taking their side must still take their mode, whether
    // that adds the bit or removes it.
    for executable in ["other", "main"] {
        let (dir, repo) = fixture();
        let p = dir.path();
        git(p, &["config", "core.fileMode", "false"]);
        both_modified(p);
        git(p, &["switch", "-q", executable]);
        git(p, &["update-index", "--chmod=+x", "--", "a.txt"]);
        git(p, &["commit", "-q", "-m", "executable"]);
        git(p, &["switch", "-q", "main"]);
        repo.merge("other", MergeMode::Default).unwrap_err();
        let (mode, blob, _) = stages(p, "a.txt")
            .into_iter()
            .find(|s| s.2 == 3)
            .expect("their stage");
        let expected = if executable == "other" {
            "100755"
        } else {
            "100644"
        };
        assert_eq!(mode, expected);
        repo.resolve_with_side("a.txt", Side::Theirs)
            .expect("resolve");
        assert_eq!(stages(p, "a.txt"), [(mode, blob, 0)], "{executable}");
    }
}

#[test]
fn resolve_with_side_matches_git_checkout_ours_and_theirs() {
    isolate_git!(resolve_with_side_matches_git_checkout_ours_and_theirs);
    let (dir, repo) = fixture();
    let p = dir.path();
    // A path with spaces and glob characters, next to a file the glob would match.
    let odd = "dir x/notes [v1].txt";
    fs::create_dir_all(p.join("dir x")).expect("mkdir");
    fs::write(p.join(odd), "base\n").expect("write");
    fs::write(p.join("dir x/notes v.txt"), "bystander\n").expect("write");
    git(p, &["add", "."]);
    git(p, &["commit", "-q", "-m", "odd"]);
    both_modified(p);
    git(p, &["switch", "-q", "other"]);
    fs::write(p.join(odd), "theirs\n").expect("write");
    // Their version is also executable; taking their side must take the mode too.
    // (`commit -a` would re-stage the non-executable working copy, so stage, chmod, commit, then
    // check out to give the working copy the bit as well.)
    git(p, &["--literal-pathspecs", "add", "--", odd]);
    git(p, &["update-index", "--chmod=+x", "--", odd]);
    git(p, &["commit", "-q", "-m", "theirs odd"]);
    git(p, &["--literal-pathspecs", "checkout", "--", odd]);
    let tree = git(p, &["--literal-pathspecs", "ls-tree", "HEAD", "--", odd]);
    assert!(tree.starts_with("100755"), "{tree}");
    git(p, &["switch", "-q", "main"]);
    fs::write(p.join(odd), "ours\n").expect("write");
    git(p, &["commit", "-q", "-am", "ours odd"]);
    repo.merge("other", MergeMode::Default).unwrap_err();
    fs::write(p.join("dir x/notes v.txt"), "edited\n").expect("write");

    for (path, side, stage) in [("a.txt", Side::Ours, 2), (odd, Side::Theirs, 3)] {
        let (mode, blob, _) = stages(p, path)
            .into_iter()
            .find(|s| s.2 == stage)
            .expect("stage present");
        let content = git(p, &["cat-file", "-p", &blob]);
        repo.resolve_with_side(path, side).expect("resolve");
        assert_eq!(stages(p, path), [(mode, blob, 0)], "{path}");
        assert_eq!(
            fs::read_to_string(p.join(path)).expect("read"),
            content,
            "{path}"
        );
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mode = fs::metadata(p.join(odd))
            .expect("meta")
            .permissions()
            .mode();
        assert_ne!(mode & 0o111, 0, "executable bit from their side");
    }
    // The bystander matching the glob was neither checked out nor staged.
    assert_eq!(
        fs::read_to_string(p.join("dir x/notes v.txt")).expect("read"),
        "edited\n"
    );
    assert_eq!(
        git(
            p,
            &["diff", "--cached", "--name-only", "--", "dir x/notes v.txt"]
        ),
        ""
    );
    let conflicted = repo.snapshot(10).expect("snapshot").status.conflicted;
    assert!(conflicted.is_empty(), "{conflicted:?}");
    assert!(repo.resolve_with_side("a.txt", Side::Ours).is_err());
    assert_eq!(repo.conflict_kind("a.txt").expect("kind"), None);
}

#[test]
fn modify_delete_conflicts_resolve_by_keeping_or_removing() {
    isolate_git!(modify_delete_conflicts_resolve_by_keeping_or_removing);
    let (dir, repo) = fixture();
    let p = dir.path();
    for f in ["d1.txt", "d2.txt", "e1.txt", "e2.txt"] {
        fs::write(p.join(f), format!("{f}\n")).expect("write");
    }
    git(p, &["add", "."]);
    git(p, &["commit", "-q", "-m", "files"]);
    git(p, &["switch", "-q", "-c", "other"]);
    git(p, &["rm", "-q", "d1.txt", "d2.txt"]);
    fs::write(p.join("e1.txt"), "theirs e1\n").expect("write");
    fs::write(p.join("e2.txt"), "theirs e2\n").expect("write");
    git(p, &["commit", "-q", "-am", "theirs"]);
    git(p, &["switch", "-q", "main"]);
    git(p, &["rm", "-q", "e1.txt", "e2.txt"]);
    fs::write(p.join("d1.txt"), "ours d1\n").expect("write");
    fs::write(p.join("d2.txt"), "ours d2\n").expect("write");
    git(p, &["commit", "-q", "-am", "ours"]);
    repo.merge("other", MergeMode::Default).unwrap_err();

    for (path, kind) in [
        ("d1.txt", ConflictKind::DeletedByThem),
        ("d2.txt", ConflictKind::DeletedByThem),
        ("e1.txt", ConflictKind::DeletedByUs),
        ("e2.txt", ConflictKind::DeletedByUs),
    ] {
        assert_eq!(
            repo.conflict_kind(path).expect("kind"),
            Some(kind),
            "{path}"
        );
    }

    // Taking the deleting side removes the file; taking the other side keeps its version.
    repo.resolve_with_side("d1.txt", Side::Theirs)
        .expect("d1 theirs");
    repo.resolve_with_side("d2.txt", Side::Ours)
        .expect("d2 ours");
    repo.resolve_with_side("e1.txt", Side::Ours)
        .expect("e1 ours");
    repo.resolve_with_side("e2.txt", Side::Theirs)
        .expect("e2 theirs");

    assert!(stages(p, "d1.txt").is_empty() && !p.join("d1.txt").exists());
    assert!(stages(p, "e1.txt").is_empty() && !p.join("e1.txt").exists());
    assert_eq!(
        fs::read_to_string(p.join("d2.txt")).expect("read"),
        "ours d2\n"
    );
    assert_eq!(
        fs::read_to_string(p.join("e2.txt")).expect("read"),
        "theirs e2\n"
    );
    assert_eq!(stages(p, "d2.txt")[0].2, 0);
    assert_eq!(stages(p, "e2.txt")[0].2, 0);

    repo.continue_or_abort(RepoState::Merge, false)
        .expect("merge --continue");
    let files = git(p, &["ls-tree", "--name-only", "HEAD"]);
    let files: Vec<&str> = files.lines().collect();
    assert_eq!(files, ["a.txt", "d2.txt", "e2.txt"]);
}

#[test]
fn conflict_file_refuses_binary_content() {
    isolate_git!(conflict_file_refuses_binary_content);
    let (dir, repo) = fixture();
    let p = dir.path();
    git(p, &["switch", "-q", "-c", "other"]);
    fs::write(p.join("a.txt"), b"theirs\0binary\n").expect("write");
    git(p, &["commit", "-q", "-am", "theirs"]);
    git(p, &["switch", "-q", "main"]);
    fs::write(p.join("a.txt"), b"ours\0binary\n").expect("write");
    git(p, &["commit", "-q", "-am", "ours"]);
    repo.merge("other", MergeMode::Default).unwrap_err();
    assert_eq!(
        repo.conflict_kind("a.txt").expect("kind"),
        Some(ConflictKind::BothModified)
    );
    assert!(matches!(
        repo.conflict_file("a.txt"),
        Err(canopy_core::Error::Invalid(_))
    ));
    repo.resolve_with_side("a.txt", Side::Theirs)
        .expect("theirs");
    assert_eq!(
        fs::read(p.join("a.txt")).expect("read"),
        b"theirs\0binary\n"
    );
}

#[cfg(unix)]
#[test]
fn write_resolution_keeps_the_executable_bit() {
    use std::os::unix::fs::PermissionsExt;
    isolate_git!(write_resolution_keeps_the_executable_bit);
    let (dir, repo) = fixture();
    let p = dir.path();
    let file = p.join("a.txt");
    let mut perms = fs::metadata(&file).expect("meta").permissions();
    perms.set_mode(0o755);
    fs::set_permissions(&file, perms).expect("chmod");
    let parsed = repo.conflict_file("a.txt").expect("parse");
    repo.write_resolution("a.txt", "new\n", false, parsed.fingerprint())
        .expect("write");
    assert_eq!(fs::read_to_string(&file).expect("read"), "new\n");
    let mode = fs::metadata(&file).expect("meta").permissions().mode();
    assert_eq!(mode & 0o777, 0o755);
    let leftovers = fs::read_dir(p)
        .expect("ls")
        .filter_map(Result::ok)
        .filter(|e| e.file_name().to_string_lossy().ends_with(".tmp"))
        .count();
    assert_eq!(leftovers, 0);
}

/// Adds `feature`, one commit ahead of `main`; `diverge` also adds a commit on `main`. Returns
/// `feature`'s commit id.
fn feature_branch(dir: &Path, diverge: bool) -> String {
    git(dir, &["switch", "-q", "-c", "feature"]);
    fs::write(dir.join("f.txt"), "feature\n").expect("write");
    git(dir, &["add", "."]);
    git(dir, &["commit", "-q", "-m", "feat: f"]);
    git(dir, &["switch", "-q", "main"]);
    if diverge {
        fs::write(dir.join("m.txt"), "main\n").expect("write");
        git(dir, &["add", "."]);
        git(dir, &["commit", "-q", "-m", "feat: m"]);
    }
    rev(dir, "feature")
}

#[test]
fn merge_mode_default_fast_forwards_or_merges() {
    isolate_git!(merge_mode_default_fast_forwards_or_merges);
    let (dir, repo) = fixture();
    let p = dir.path();
    // `merge.ff=false` would make a plain `git merge` create a commit; the mode wins.
    git(p, &["config", "merge.ff", "false"]);
    let feature = feature_branch(p, false);
    repo.merge("feature", MergeMode::Default).expect("merge");
    assert_eq!(rev(p, "HEAD"), feature);

    let (dir, repo) = fixture();
    let p = dir.path();
    let feature = feature_branch(p, true);
    let main = rev(p, "HEAD");
    repo.merge("feature", MergeMode::Default).expect("merge");
    assert_eq!(parents(p, "HEAD"), [main, feature]);
}

#[test]
fn merge_mode_no_ff_creates_a_merge_commit_even_when_ff_is_possible() {
    isolate_git!(merge_mode_no_ff_creates_a_merge_commit_even_when_ff_is_possible);
    let (dir, repo) = fixture();
    let p = dir.path();
    let main = rev(p, "HEAD");
    let feature = feature_branch(p, false);
    repo.merge("feature", MergeMode::NoFastForward)
        .expect("merge");
    assert_eq!(parents(p, "HEAD"), [main, feature]);
    assert!(repo.snapshot(10).expect("snapshot").status.is_clean());
}

#[test]
fn merge_mode_ff_only_fails_on_diverged_history_without_changes() {
    isolate_git!(merge_mode_ff_only_fails_on_diverged_history_without_changes);
    let (dir, repo) = fixture();
    let p = dir.path();
    feature_branch(p, true);
    let main = rev(p, "HEAD");
    let err = repo
        .merge("feature", MergeMode::FastForwardOnly)
        .expect_err("diverged");
    assert!(matches!(err, canopy_core::Error::Cli { .. }), "{err:?}");
    assert_eq!(rev(p, "HEAD"), main);
    let snap = repo.snapshot(10).expect("snapshot");
    assert_eq!(snap.state, RepoState::Clean);
    assert!(snap.status.is_clean());

    let (dir, repo) = fixture();
    let p = dir.path();
    let feature = feature_branch(p, false);
    repo.merge("feature", MergeMode::FastForwardOnly)
        .expect("ff");
    assert_eq!(rev(p, "HEAD"), feature);
}

#[test]
fn merge_mode_squash_stages_changes_without_committing_or_merge_head() {
    isolate_git!(merge_mode_squash_stages_changes_without_committing_or_merge_head);
    for diverge in [false, true] {
        let (dir, repo) = fixture();
        let p = dir.path();
        feature_branch(p, diverge);
        let main = rev(p, "HEAD");
        repo.merge("feature", MergeMode::Squash).expect("squash");
        assert_eq!(rev(p, "HEAD"), main, "diverge={diverge}");
        let git_dir = repo.git().path().to_path_buf();
        assert!(!git_dir.join("MERGE_HEAD").exists(), "diverge={diverge}");
        assert!(git_dir.join("SQUASH_MSG").exists(), "diverge={diverge}");
        let snap = repo.snapshot(10).expect("snapshot");
        assert_eq!(snap.state, RepoState::Clean);
        assert_eq!(snap.status.staged.len(), 1);
        assert_eq!(snap.status.staged[0].path, "f.txt");
        assert_eq!(snap.status.staged[0].kind, ChangeKind::Added);

        repo.commit("feat: squashed f", false, false)
            .expect("commit");
        assert_eq!(parents(p, "HEAD"), [main], "diverge={diverge}");
    }
}

/// Staging several files at once leaves the index and the status exactly as `git add -A --` on
/// the same paths does, whatever mix the selection holds: a modified file, a deleted one, a new
/// one and a file already staged in part.
#[test]
fn staging_a_mixed_selection_matches_the_git_cli() {
    isolate_git!(staging_a_mixed_selection_matches_the_git_cli);
    let prepare = |p: &Path| {
        fs::write(p.join("gone.txt"), "gone\n").unwrap();
        fs::write(p.join("kept.txt"), "kept\n").unwrap();
        git(p, &["add", "."]);
        git(p, &["commit", "-q", "-m", "feat: more files"]);
        // Part of a.txt is staged, the rest of its change is not.
        fs::write(
            p.join("a.txt"),
            "ONE\ntwo\nthree\nfour\nfive\nsix\nseven\neight\nnine\nten\n",
        )
        .unwrap();
        git(p, &["add", "a.txt"]);
        fs::write(
            p.join("a.txt"),
            "ONE\ntwo\nthree\nfour\nfive\nsix\nseven\neight\nnine\nTEN\n",
        )
        .unwrap();
        fs::remove_file(p.join("gone.txt")).unwrap();
        fs::write(p.join("new.txt"), "new\n").unwrap();
        fs::write(p.join("kept.txt"), "changed\n").unwrap();
        fs::write(p.join("left.txt"), "not selected\n").unwrap();
    };
    let selection = ["a.txt", "gone.txt", "new.txt"];

    let (ours_dir, ours) = fixture();
    prepare(ours_dir.path());
    ours.stage(&selection.map(str::to_owned)).unwrap();

    let (cli_dir, _cli) = fixture();
    prepare(cli_dir.path());
    let mut add = vec!["add", "-A", "--"];
    add.extend(selection);
    git(cli_dir.path(), &add);

    for args in [
        &["ls-files", "-s"][..],
        &["status", "--porcelain=v1"],
        &["diff", "--name-status"],
    ] {
        assert_eq!(
            git(ours_dir.path(), args),
            git(cli_dir.path(), args),
            "git {args:?}"
        );
    }
    // The files left out stay as they were.
    let unstaged = git(ours_dir.path(), &["diff", "--name-only"]);
    assert_eq!(unstaged, "kept.txt\n");
    assert_eq!(
        git(
            ours_dir.path(),
            &["ls-files", "--others", "--exclude-standard"]
        ),
        "left.txt\n"
    );
    let status = ours.snapshot(10).unwrap().status;
    assert!(status.staged.iter().any(|f| f.path == "gone.txt"));
    assert!(status.unstaged.iter().any(|f| f.path == "left.txt"));
}

#[test]
fn stage_unstage_and_discard_treat_paths_literally() {
    isolate_git!(stage_unstage_and_discard_treat_paths_literally);
    let (dir, repo) = fixture();
    let p = dir.path();
    // `[ab].txt` as a glob also matches b.txt.
    fs::write(p.join("[ab].txt"), "glob\n").unwrap();
    fs::write(p.join("b.txt"), "b\n").unwrap();

    repo.stage(&["[ab].txt".to_owned()]).unwrap();
    assert_eq!(git(p, &["diff", "--cached", "--name-only"]), "[ab].txt\n");
    git(p, &["add", "--", "b.txt"]);
    repo.unstage(&["[ab].txt".to_owned()]).unwrap();
    assert_eq!(git(p, &["diff", "--cached", "--name-only"]), "b.txt\n");
    git(p, &["reset", "-q"]);

    let st = canopy_core::status::collect(repo.git()).unwrap();
    let glob: Vec<_> = st
        .unstaged
        .iter()
        .filter(|e| e.path == "[ab].txt")
        .cloned()
        .collect();
    assert_eq!(glob.len(), 1);
    repo.discard(&glob).unwrap();
    assert!(!p.join("[ab].txt").exists());
    assert!(p.join("b.txt").exists(), "discard must not delete b.txt");
}

#[test]
fn branches_checked_out_in_another_worktree_name_its_folder() {
    isolate_git!(branches_checked_out_in_another_worktree_name_its_folder);
    let (dir, repo) = fixture();
    let p = dir.path();
    git(p, &["branch", "feature"]);
    git(p, &["branch", "idle"]);
    let linked = tempfile::tempdir().expect("tempdir");
    let wt = linked.path().join("wt");
    git(
        p,
        &[
            "worktree",
            "add",
            "-q",
            wt.to_str().expect("utf-8"),
            "feature",
        ],
    );
    let canonical = |path: &Path| fs::canonicalize(path).expect("canonical");

    let snap = repo.snapshot(100).expect("snapshot");
    let by_name = |name: &str| {
        snap.branches
            .iter()
            .find(|b| b.name == name)
            .unwrap_or_else(|| panic!("{name}"))
            .clone()
    };
    assert!(by_name("main").is_head);
    assert_eq!(by_name("main").worktree, None, "checked out here");
    assert_eq!(
        by_name("feature").worktree.as_deref().map(canonical),
        Some(canonical(&wt))
    );
    assert_eq!(by_name("idle").worktree, None);

    // From the linked folder, main is the one checked out elsewhere.
    let from_linked = Repo::open(&wt).expect("open the linked worktree");
    let snap = from_linked.snapshot(100).expect("snapshot");
    let main = snap
        .branches
        .iter()
        .find(|b| b.name == "main")
        .expect("main");
    assert_eq!(main.worktree.as_deref().map(canonical), Some(canonical(p)));
    let feature = snap
        .branches
        .iter()
        .find(|b| b.name == "feature")
        .expect("feature");
    assert!(feature.is_head);
    assert_eq!(feature.worktree, None);
}

#[test]
fn worktrees_list_every_working_folder_main_first() {
    isolate_git!(worktrees_list_every_working_folder_main_first);
    let (dir, repo) = fixture();
    let p = dir.path();
    git(p, &["branch", "feature"]);
    let linked = tempfile::tempdir().expect("tempdir");
    let wt = linked.path().join("wt");
    let detached = linked.path().join("detached");
    git(
        p,
        &[
            "worktree",
            "add",
            "-q",
            wt.to_str().expect("utf-8"),
            "feature",
        ],
    );
    git(
        p,
        &[
            "worktree",
            "add",
            "-q",
            "--detach",
            detached.to_str().expect("utf-8"),
            "HEAD",
        ],
    );
    let canonical = |path: &Path| fs::canonicalize(path).expect("canonical");
    let head = repo.snapshot(1).expect("snapshot").head.oid;
    // What `git worktree list` says, in Canopy's order: main first, then by folder.
    let listed = |r: &Repo| {
        r.snapshot(1)
            .expect("snapshot")
            .worktrees
            .into_iter()
            .map(|w| (canonical(&w.path), w.branch, w.head, w.current, w.main))
            .collect::<Vec<_>>()
    };
    let main = (canonical(p), Some("main".to_owned()), head, true, true);
    let feature = (
        canonical(&wt),
        Some("feature".to_owned()),
        head,
        false,
        false,
    );
    let loose = (canonical(&detached), None, head, false, false);
    assert_eq!(
        listed(&repo),
        vec![main.clone(), loose.clone(), feature.clone()]
    );

    // From a linked folder: the same list, with that folder the current one.
    let from_linked = Repo::open(&wt).expect("open the linked worktree");
    assert_eq!(
        listed(&from_linked),
        vec![
            (main.0, main.1, main.2, false, true),
            loose,
            (feature.0, feature.1, feature.2, true, false),
        ]
    );

    let common = repo.snapshot(1).expect("main snapshot").common_dir;
    let linked_common = from_linked.snapshot(1).expect("linked snapshot").common_dir;
    assert_eq!(
        common, linked_common,
        "a linked worktree has the same repository identity"
    );
    let git_common = git(
        &wt,
        &["rev-parse", "--path-format=absolute", "--git-common-dir"],
    );
    assert_eq!(canonical(&common), canonical(Path::new(git_common.trim())));

    // A plain repository has only its own folder.
    let (_plain_dir, plain) = fixture();
    assert_eq!(plain.snapshot(1).expect("snapshot").worktrees.len(), 1);
}

/// F1: with `fetch.pruneTags` in the user's configuration, `fetch --tags --prune` deletes every
/// local tag the remote lacks, including ones not pushed yet. Canopy's fetch never does.
#[test]
fn fetch_keeps_local_tags_whatever_fetch_prune_tags_says() {
    isolate_git!(fetch_keeps_local_tags_whatever_fetch_prune_tags_says);
    let (_up_dir, _up, _clone_dir, copy) = upstream_and_clone();
    let p = copy.workdir().to_path_buf();
    git(&p, &["config", "fetch.pruneTags", "true"]);
    git(&p, &["tag", "local-only"]);
    copy.fetch(Some("origin"), true, |_| {})
        .expect("fetch origin");
    copy.fetch(None, true, |_| {}).expect("fetch all");
    assert_eq!(git(&p, &["tag", "--list"]).trim(), "local-only");
}

/// F2: Canopy's message box has no comment template, so a line starting with `#` is part of the
/// message (an issue number, a Markdown heading) and must survive the commit.
#[test]
fn commit_keeps_lines_that_start_with_a_hash() {
    isolate_git!(commit_keeps_lines_that_start_with_a_hash);
    let (dir, repo) = fixture();
    fs::write(dir.path().join("a.txt"), "hash\n").expect("write");
    repo.stage_all_except_repositories().expect("stage");
    repo.commit(
        "\nfix: close the stale tab   \n\n#42 was the report.\n# Notes\n\n\n",
        false,
        false,
    )
    .expect("commit");
    assert_eq!(
        repo.head_message().expect("message"),
        "fix: close the stale tab\n\n#42 was the report.\n# Notes\n",
        "only surrounding blank lines and trailing spaces go"
    );
}

/// Two branches that change the same line of `a.txt`: `main` (checked out) and `other`.
fn conflicting_branches(p: &Path) {
    git(p, &["switch", "-q", "-c", "other"]);
    fs::write(p.join("a.txt"), "theirs\n").expect("write");
    git(p, &["commit", "-q", "-am", "theirs"]);
    git(p, &["switch", "-q", "main"]);
    fs::write(p.join("a.txt"), "ours\n").expect("write");
    git(p, &["commit", "-q", "-am", "ours"]);
}

/// Canopy's conflict style is the one written into files, whatever `merge.conflictStyle` says.
#[test]
fn conflicts_are_written_in_canopys_style() {
    isolate_git!(conflicts_are_written_in_canopys_style);
    for (style, base_shown) in [
        (ConflictStyle::Zdiff3, true),
        (ConflictStyle::Diff3, true),
        (ConflictStyle::Merge, false),
    ] {
        let (dir, repo) = fixture();
        let p = dir.path();
        let configured = if base_shown { "merge" } else { "zdiff3" };
        git(p, &["config", "merge.conflictStyle", configured]);
        conflicting_branches(p);
        repo.set_options(GitOptions {
            conflict_style: style,
            follow_config: false,
            ..GitOptions::default()
        });
        repo.merge("other", MergeMode::Default).unwrap_err();
        let file = fs::read_to_string(p.join("a.txt")).expect("read");
        assert_eq!(file.contains("|||||||"), base_shown, "{style:?}:\n{file}");
    }
}

/// Following the git configuration (the default), a choice it sets is git's to make: Canopy
/// passes nothing for it, and its own choice applies only to what the configuration leaves unset.
#[test]
fn the_git_configuration_decides_what_it_sets_while_canopy_follows_it() {
    isolate_git!(the_git_configuration_decides_what_it_sets_while_canopy_follows_it);
    let follow = |repo: &Repo| {
        repo.set_options(GitOptions {
            follow_config: true,
            ..GitOptions::default()
        });
    };
    let template = CloneTemplate::new();

    // Conflict style: Canopy's zdiff3 shows the base; the configuration's merge style does not.
    for (configured, base_shown) in [(None, true), (Some("merge"), false)] {
        let (dir, repo) = fixture();
        follow(&repo);
        if let Some(style) = configured {
            git(dir.path(), &["config", "merge.conflictStyle", style]);
        }
        conflicting_branches(dir.path());
        repo.merge("other", MergeMode::Default).unwrap_err();
        let file = fs::read_to_string(dir.path().join("a.txt")).expect("read");
        assert_eq!(
            file.contains("|||||||"),
            base_shown,
            "{configured:?}:\n{file}"
        );
    }

    // Message cleanup: Canopy keeps lines starting with #; commit.cleanup=strip drops them.
    for (configured, kept) in [(None, true), (Some("strip"), false)] {
        let (dir, repo) = fixture();
        follow(&repo);
        if let Some(mode) = configured {
            git(dir.path(), &["config", "commit.cleanup", mode]);
        }
        fs::write(dir.path().join("a.txt"), "hash\n").expect("write");
        repo.stage_all_except_repositories().expect("stage");
        repo.commit("fix: tab\n\n# Notes\n", false, false)
            .expect("commit");
        let message = repo.head_message().expect("message");
        assert_eq!(
            message.contains("# Notes"),
            kept,
            "{configured:?}: {message:?}"
        );
    }

    // Tags: Canopy never prunes local tags; fetch.pruneTags=true does, on a pruning fetch (the
    // clone's fetch.prune=false would decide against that).
    for (configured, kept) in [(None, true), (Some("true"), false)] {
        let (_up_dir, _clone_dir, copy) = template.copy();
        follow(&copy);
        git(copy.workdir(), &["config", "fetch.prune", "true"]);
        if let Some(value) = configured {
            git(copy.workdir(), &["config", "fetch.pruneTags", value]);
        }
        git(copy.workdir(), &["tag", "local-only"]);
        copy.fetch(Some("origin"), true, |_| {}).expect("fetch");
        let tags = git(copy.workdir(), &["tag", "--list", "local-only"]);
        assert_eq!(!tags.trim().is_empty(), kept, "{configured:?}");
    }

    // Autostash: Canopy's lets a rebase run over changes; rebase.autoStash=false refuses.
    for (configured, runs) in [(None, true), (Some("false"), false)] {
        let (up_dir, _clone_dir, copy) = template.copy();
        follow(&copy);
        if let Some(value) = configured {
            git(copy.workdir(), &["config", "rebase.autoStash", value]);
        }
        diverge(up_dir.path(), &copy);
        copy.fetch(Some("origin"), false, |_| {}).expect("fetch");
        fs::write(copy.workdir().join("a.txt"), "dirty\n").expect("write");
        assert_eq!(copy.rebase("origin/main").is_ok(), runs, "{configured:?}");
    }

    // Tags, per remote: remote.origin.pruneTags=true prunes them for origin.
    {
        let (_up_dir, _clone_dir, copy) = template.copy();
        follow(&copy);
        git(copy.workdir(), &["config", "fetch.prune", "true"]);
        git(
            copy.workdir(),
            &["config", "remote.origin.pruneTags", "true"],
        );
        git(copy.workdir(), &["tag", "local-only"]);
        copy.fetch(Some("origin"), true, |_| {}).expect("fetch");
        let tags = git(copy.workdir(), &["tag", "--list", "local-only"]);
        assert!(tags.trim().is_empty(), "remote.origin.pruneTags: {tags:?}");
    }

    // Pruning branches: Canopy's choice applies to every remote whose own setting is unset;
    // remote.origin.prune=false keeps origin's, another remote's setting does not.
    for (key, kept) in [
        (None, false),
        (Some("remote.origin.prune"), true),
        (Some("remote.mirror.prune"), false),
    ] {
        let (up_dir, _clone_dir, copy) = template.copy();
        follow(&copy);
        git(copy.workdir(), &["config", "--unset", "fetch.prune"]);
        git(up_dir.path(), &["branch", "gone"]);
        copy.fetch(Some("origin"), false, |_| {}).expect("fetch");
        git(up_dir.path(), &["branch", "-D", "gone"]);
        git(
            copy.workdir(),
            &["remote", "add", "mirror", &up_dir.path().to_string_lossy()],
        );
        if let Some(key) = key {
            git(copy.workdir(), &["config", key, "false"]);
        }
        copy.fetch(Some("origin"), true, |_| {}).expect("fetch");
        let left = git(copy.workdir(), &["branch", "-r", "--list", "origin/gone"]);
        assert_eq!(!left.trim().is_empty(), kept, "{key:?}");
    }

    // Autostash for merges: Canopy's lets a merge run over changes; merge.autoStash=false
    // refuses.
    for (configured, runs) in [(None, true), (Some("false"), false)] {
        let (up_dir, _clone_dir, copy) = template.copy();
        follow(&copy);
        if let Some(value) = configured {
            git(copy.workdir(), &["config", "merge.autoStash", value]);
        }
        fs::write(up_dir.path().join("a.txt"), "upstream\n").expect("write");
        git(up_dir.path(), &["commit", "-q", "-am", "feat: upstream"]);
        copy.fetch(Some("origin"), false, |_| {}).expect("fetch");
        fs::write(copy.workdir().join("a.txt"), "dirty\n").expect("write");
        let pulled = copy.pull_fetched(PullStrategy::FastForwardOnly, None, |_| {});
        assert_eq!(pulled.is_ok(), runs, "{configured:?}: {pulled:?}");
    }

    // Pushing: push.followTags=false keeps the tag back; push.default=upstream pushes to an
    // upstream of another name, which Canopy's simple refuses.
    for (key, value, tag_sent, pushed) in [
        (None, "", true, false),
        (Some("push.followTags"), "false", false, false),
        (Some("push.default"), "upstream", true, true),
    ] {
        let (up_dir, _clone_dir, copy) = template.copy();
        follow(&copy);
        let p = copy.workdir();
        git(up_dir.path(), &["checkout", "-q", "--detach"]);
        git(
            p,
            &["checkout", "-q", "-b", "topic", "--track", "origin/main"],
        );
        if let Some(key) = key {
            git(p, &["config", key, value]);
        }
        fs::write(p.join("a.txt"), "tagged\n").expect("write");
        git(p, &["commit", "-q", "-am", "feat: tagged"]);
        git(p, &["tag", "-a", "v1.0.0", "-m", "First release"]);
        let result = copy.push(|_| {});
        assert_eq!(result.is_ok(), pushed, "{key:?}: {result:?}");
        if pushed {
            let tags = git(up_dir.path(), &["tag", "--list", "v1.0.0"]);
            assert_eq!(!tags.trim().is_empty(), tag_sent, "{key:?}: {tags:?}");
        }
        if key.is_none() || key == Some("push.followTags") {
            git(p, &["push", "-q", "origin", "topic"]);
            git(p, &["branch", "-q", "--set-upstream-to", "origin/topic"]);
            copy.push(|_| {}).expect("push to topic");
            let tags = git(up_dir.path(), &["tag", "--list", "v1.0.0"]);
            assert_eq!(!tags.trim().is_empty(), tag_sent, "{key:?}: {tags:?}");
        }
    }

    // A force push sends the current branch alone, even under push.default=matching or a push
    // refspec for every branch.
    for (key, value) in [
        ("push.default", "matching"),
        ("remote.origin.push", "refs/heads/*:refs/heads/*"),
    ] {
        let (up_dir, _clone_dir, copy) = template.copy();
        follow(&copy);
        let p = copy.workdir();
        git(up_dir.path(), &["checkout", "-q", "-b", "feature"]);
        git(up_dir.path(), &["checkout", "-q", "--detach"]);
        fs::write(up_dir.path().join("up.txt"), "upstream\n").expect("write");
        git(up_dir.path(), &["add", "."]);
        git(up_dir.path(), &["commit", "-q", "-m", "feat: upstream"]);
        git(up_dir.path(), &["branch", "-q", "-f", "main"]);
        let remote_main = git(up_dir.path(), &["rev-parse", "main"]);
        copy.fetch(Some("origin"), false, |_| {}).expect("fetch");
        git(p, &["config", key, value]);
        git(
            p,
            &[
                "checkout",
                "-q",
                "-b",
                "feature",
                "--track",
                "origin/feature",
            ],
        );
        fs::write(p.join("a.txt"), "rewritten\n").expect("write");
        git(p, &["commit", "-q", "-am", "feat: rewritten"]);
        let asked = copy.force_push_target().expect("a target");
        copy.force_push(&asked, |_| {}).expect("force push");
        assert_eq!(
            git(up_dir.path(), &["rev-parse", "main"]),
            remote_main,
            "{key}: main on the remote was not rewound"
        );
        assert_eq!(
            git(up_dir.path(), &["rev-parse", "feature"]),
            git(p, &["rev-parse", "feature"])
        );
    }
}

/// The remote branch moves after the user confirmed the force push and a fetch (the background
/// one, say) brings the new commit into the remote-tracking ref: a bare lease would then match
/// and overwrite a commit nobody saw. The lease is pinned to what the question showed.
#[test]
fn a_force_push_is_refused_when_the_remote_moved_after_the_question() {
    isolate_git!(a_force_push_is_refused_when_the_remote_moved_after_the_question);
    let (up_dir, _up, _clone_dir, copy) = upstream_and_clone();
    let p = copy.workdir();
    git(up_dir.path(), &["checkout", "-q", "--detach"]);
    git(p, &["commit", "-q", "--amend", "-m", "feat: rewritten"]);
    // What the confirmation dialog was built from.
    let asked = copy.force_push_target().expect("a target");

    // Someone else pushes, and an automatic fetch brings it in before the push runs.
    git(
        up_dir.path(),
        &["commit", "-q", "--allow-empty", "-m", "feat: theirs"],
    );
    git(up_dir.path(), &["branch", "-q", "-f", "main", "HEAD"]);
    let theirs = git(up_dir.path(), &["rev-parse", "main"]);
    copy.fetch(None, false, |_| {}).expect("fetch");

    let refused = copy
        .force_push(&asked, |_| {})
        .expect_err("the unseen commit must not be overwritten");
    assert!(
        refused.to_string().contains("stale info"),
        "git's own message reaches the user: {refused}"
    );
    assert_eq!(git(up_dir.path(), &["rev-parse", "main"]), theirs);
}

/// A branch the remote does not have yet is pinned as absent: if someone creates it before the
/// push, the push is refused instead of replacing it.
#[test]
fn a_force_push_of_a_new_branch_is_refused_when_the_remote_created_it() {
    isolate_git!(a_force_push_of_a_new_branch_is_refused_when_the_remote_created_it);
    let (up_dir, _up, _clone_dir, copy) = upstream_and_clone();
    let p = copy.workdir();
    git(up_dir.path(), &["checkout", "-q", "--detach"]);
    git(p, &["checkout", "-q", "--no-track", "-b", "topic"]);
    git(p, &["commit", "-q", "--allow-empty", "-m", "feat: mine"]);
    let asked = copy.force_push_target().expect("a target");
    assert_eq!(asked.seen, None, "the remote has no topic yet");

    git(
        up_dir.path(),
        &["commit", "-q", "--allow-empty", "-m", "feat: theirs"],
    );
    git(up_dir.path(), &["branch", "-q", "topic", "HEAD"]);
    let theirs = git(up_dir.path(), &["rev-parse", "topic"]);
    // The fetch (the background one, say) brings it into the remote-tracking ref, where a bare
    // lease would then match it.
    copy.fetch(None, false, |_| {}).expect("fetch");
    let refused = copy
        .force_push(&asked, |_| {})
        .expect_err("the branch someone else created must not be replaced");
    assert!(refused.to_string().contains("stale info"), "{refused}");
    assert_eq!(git(up_dir.path(), &["rev-parse", "topic"]), theirs);
}

/// A remote's push refspec can send the branch outside `refs/heads/`. The lease names that ref
/// as the push does (git drops a lease for a ref the push does not touch and falls back to the
/// fast-forward check, which refuses a rewrite), and what the question saw is read from the
/// remote-tracking ref the remote's fetch settings keep it in.
#[test]
fn a_force_push_to_a_ref_outside_heads_is_pinned_to_that_ref() {
    isolate_git!(a_force_push_to_a_ref_outside_heads_is_pinned_to_that_ref);
    let (up_dir, _up, _clone_dir, copy) = upstream_and_clone();
    let p = copy.workdir();
    git(up_dir.path(), &["checkout", "-q", "--detach"]);
    git(
        p,
        &[
            "config",
            "--add",
            "remote.origin.fetch",
            "+refs/other/*:refs/remotes/origin/other/*",
        ],
    );
    git(
        p,
        &["config", "remote.origin.push", "refs/heads/*:refs/other/*"],
    );
    git(
        p,
        &["push", "-q", "origin", "refs/heads/main:refs/other/main"],
    );
    git(p, &["fetch", "-q", "origin"]);

    // Rewriting what the remote has under that ref: allowed, the remote is where it was seen.
    git(
        p,
        &[
            "commit",
            "-q",
            "--amend",
            "--allow-empty",
            "-m",
            "feat: rewritten",
        ],
    );
    let asked = copy.force_push_target().expect("a target");
    assert_eq!(asked.dest, "refs/other/main");
    assert!(
        asked.seen.is_some(),
        "the tracking ref holds the pushed tip"
    );
    copy.force_push(&asked, |_| {}).expect("force push");
    assert_eq!(
        git(up_dir.path(), &["rev-parse", "refs/other/main"]),
        git(p, &["rev-parse", "HEAD"])
    );

    // The remote moves and a fetch brings it in: refused, whatever the lease says elsewhere.
    git(
        p,
        &[
            "commit",
            "-q",
            "--amend",
            "--allow-empty",
            "-m",
            "feat: rewritten again",
        ],
    );
    let asked = copy.force_push_target().expect("a target");
    git(
        up_dir.path(),
        &["commit", "-q", "--allow-empty", "-m", "feat: theirs"],
    );
    git(up_dir.path(), &["update-ref", "refs/other/main", "HEAD"]);
    let theirs = git(up_dir.path(), &["rev-parse", "refs/other/main"]);
    copy.fetch(None, false, |_| {}).expect("fetch");
    let refused = copy.force_push(&asked, |_| {}).expect_err("refused");
    assert!(refused.to_string().contains("stale info"), "{refused}");
    assert_eq!(
        git(up_dir.path(), &["rev-parse", "refs/other/main"]),
        theirs
    );
}

/// A remote whose fetch settings keep its branches somewhere other than `refs/remotes/<name>/`:
/// what the question saw is read from there, not from a ref that no longer follows the remote.
#[test]
fn a_force_push_reads_the_tracking_ref_from_the_remotes_fetch_settings() {
    isolate_git!(a_force_push_reads_the_tracking_ref_from_the_remotes_fetch_settings);
    let (up_dir, _up, _clone_dir, copy) = upstream_and_clone();
    let p = copy.workdir();
    git(up_dir.path(), &["checkout", "-q", "--detach"]);
    git(
        p,
        &[
            "config",
            "remote.origin.fetch",
            "+refs/heads/*:refs/remotes/mirror/*",
        ],
    );
    // The remote moves; only the mirror ref follows it, `refs/remotes/origin/main` is left behind.
    git(
        up_dir.path(),
        &["commit", "-q", "--allow-empty", "-m", "feat: theirs"],
    );
    git(up_dir.path(), &["branch", "-q", "-f", "main", "HEAD"]);
    let theirs = git(up_dir.path(), &["rev-parse", "main"]).trim().to_owned();
    git(p, &["fetch", "-q", "origin"]);
    git(p, &["reset", "-q", "--hard", &theirs]);
    git(
        p,
        &[
            "commit",
            "-q",
            "--amend",
            "--allow-empty",
            "-m",
            "feat: rewritten",
        ],
    );

    let asked = copy.force_push_target().expect("a target");
    assert_eq!(
        asked.seen.map(|oid| oid.to_string()),
        Some(theirs),
        "the mirror ref, not refs/remotes/origin/main"
    );
    copy.force_push(&asked, |_| {}).expect("force push");
    assert_eq!(
        git(up_dir.path(), &["rev-parse", "main"]),
        git(p, &["rev-parse", "HEAD"])
    );
}

/// With no fetch setting that keeps the destination in a remote-tracking ref, Canopy cannot say
/// what the remote held when it asked, so it refuses before the question instead of pinning to
/// nothing and failing later with a lease message.
#[test]
fn a_force_push_is_refused_up_front_when_no_fetch_setting_tracks_the_destination() {
    isolate_git!(a_force_push_is_refused_up_front_when_no_fetch_setting_tracks_the_destination);
    let (_up_dir, _up, _clone_dir, copy) = upstream_and_clone();
    let p = copy.workdir();
    git(
        p,
        &[
            "config",
            "remote.origin.fetch",
            "+refs/heads/other/*:refs/remotes/origin/other/*",
        ],
    );
    let refused = copy.force_push_target().expect_err("nothing tracks main");
    let text = refused.to_string();
    assert!(
        text.contains(
            "`git config --add remote.origin.fetch +refs/heads/main:refs/remotes/origin/main`"
        ),
        "{text}"
    );
    assert!(
        !text.contains("Push or Publish"),
        "main has an upstream: {text}"
    );
    // A branch without an upstream is told Push or Publish sends it without force, unless the
    // remote already has it.
    git(p, &["checkout", "-q", "--no-track", "-b", "topic"]);
    let text = copy
        .force_push_target()
        .expect_err("nothing tracks topic")
        .to_string();
    assert!(
        text.contains("remote.origin.fetch +refs/heads/topic:refs/remotes/origin/topic")
            && text
                .contains(
                "topic has no upstream yet; if the remote does not have it, Push or Publish sends it without force"
            ),
        "{text}"
    );
}

/// A negative fetch refspec leaves the other branches tracked: the question is still asked, and
/// nothing blames the remote for it.
#[test]
fn a_negative_fetch_refspec_does_not_stop_a_force_push() {
    isolate_git!(a_negative_fetch_refspec_does_not_stop_a_force_push);
    let (up_dir, _up, _clone_dir, copy) = upstream_and_clone();
    let p = copy.workdir();
    git(up_dir.path(), &["checkout", "-q", "--detach"]);
    git(
        p,
        &["config", "--add", "remote.origin.fetch", "^refs/heads/x"],
    );
    git(
        p,
        &[
            "commit",
            "-q",
            "--amend",
            "--allow-empty",
            "-m",
            "feat: rewritten",
        ],
    );
    let asked = copy.force_push_target().expect("a target");
    assert!(asked.seen.is_some(), "main is still tracked");
    copy.force_push(&asked, |_| {}).expect("force push");
    assert_eq!(
        git(up_dir.path(), &["rev-parse", "main"]),
        git(p, &["rev-parse", "HEAD"])
    );
}

/// A branch with no upstream is created on the remote, which becomes its upstream.
#[test]
fn a_force_push_of_a_branch_without_an_upstream_creates_it_and_sets_the_upstream() {
    isolate_git!(a_force_push_of_a_branch_without_an_upstream_creates_it_and_sets_the_upstream);
    let (up_dir, _up, _clone_dir, copy) = upstream_and_clone();
    let p = copy.workdir();
    git(up_dir.path(), &["checkout", "-q", "--detach"]);
    git(p, &["checkout", "-q", "--no-track", "-b", "topic"]);
    git(p, &["commit", "-q", "--allow-empty", "-m", "feat: mine"]);
    let asked = copy.force_push_target().expect("a target");
    assert_eq!(asked.seen, None);
    copy.force_push(&asked, |_| {}).expect("force push");
    assert_eq!(
        git(up_dir.path(), &["rev-parse", "topic"]),
        git(p, &["rev-parse", "HEAD"])
    );
    assert_eq!(git(p, &["config", "branch.topic.remote"]).trim(), "origin");
    assert_eq!(
        git(p, &["config", "branch.topic.merge"]).trim(),
        "refs/heads/topic"
    );
}

/// With the remote where the question saw it, the pinned force push goes through, and the
/// target remembers the tip it saw.
#[test]
fn a_pinned_force_push_goes_through_when_the_remote_is_unchanged() {
    isolate_git!(a_pinned_force_push_goes_through_when_the_remote_is_unchanged);
    let (up_dir, _up, _clone_dir, copy) = upstream_and_clone();
    let p = copy.workdir();
    git(up_dir.path(), &["checkout", "-q", "--detach"]);
    let before = git(up_dir.path(), &["rev-parse", "main"]).trim().to_owned();
    git(p, &["commit", "-q", "--amend", "-m", "feat: rewritten"]);
    let asked = copy.force_push_target().expect("a target");
    assert_eq!(
        asked.seen.map(|oid| oid.to_string()),
        Some(before),
        "the question carries the remote-tracking tip"
    );
    copy.force_push(&asked, |_| {}).expect("force push");
    assert_eq!(
        git(up_dir.path(), &["rev-parse", "main"]),
        git(p, &["rev-parse", "HEAD"])
    );
}

/// A force push goes where a plain push of the branch would: to its upstream of another name
/// under `upstream`, to the branch of the same name under `current`; `simple` refuses, as git
/// does.
#[test]
fn a_force_push_goes_where_a_push_would() {
    isolate_git!(a_force_push_goes_where_a_push_would);
    for (mode, dest) in [
        (PushDefault::Upstream, Some("main")),
        (PushDefault::Current, Some("topic")),
        (PushDefault::Simple, None),
    ] {
        let (up_dir, _up, _clone_dir, copy) = upstream_and_clone();
        copy.set_options(GitOptions {
            follow_config: false,
            push_default: mode,
            ..GitOptions::default()
        });
        let p = copy.workdir();
        git(up_dir.path(), &["checkout", "-q", "--detach"]);
        git(
            p,
            &["checkout", "-q", "-b", "topic", "--track", "origin/main"],
        );
        fs::write(p.join("a.txt"), "forced\n").expect("write");
        git(p, &["commit", "-q", "-am", "feat: forced"]);
        let pushed = copy
            .force_push_target()
            .and_then(|asked| copy.force_push(&asked, |_| {}));
        let ours = git(p, &["rev-parse", "HEAD"]);
        match dest {
            Some(dest) => {
                pushed.expect("force push");
                assert_eq!(git(up_dir.path(), &["rev-parse", dest]), ours, "{mode:?}");
            }
            None => {
                pushed.unwrap_err();
            }
        }
    }
}

/// With autostash on (the default) a rebase and a pull work over uncommitted changes, which come
/// back afterwards; with it off git refuses, as without Canopy.
#[test]
fn autostash_lets_rebase_and_pull_run_over_local_changes() {
    isolate_git!(autostash_lets_rebase_and_pull_run_over_local_changes);
    for autostash in [true, false] {
        let (up_dir, _up, _clone_dir, copy) = upstream_and_clone();
        let p = copy.workdir().to_path_buf();
        git(
            &p,
            &[
                "config",
                "rebase.autoStash",
                if autostash { "false" } else { "true" },
            ],
        );
        diverge(up_dir.path(), &copy);
        copy.set_options(GitOptions {
            autostash,
            follow_config: false,
            ..GitOptions::default()
        });
        fs::write(p.join("a.txt"), "dirty\n").expect("write");
        let pulled = copy.pull(PullStrategy::Rebase, |_| {});
        assert_eq!(
            pulled.is_ok(),
            autostash,
            "pull, autostash {autostash}: {pulled:?}"
        );
        if autostash {
            assert_eq!(
                fs::read_to_string(p.join("a.txt")).expect("read"),
                "dirty\n"
            );
            assert!(p.join("up.txt").exists(), "the upstream commit arrived");
            git(&p, &["reset", "-q", "--hard", "HEAD~1"]);
            fs::write(p.join("a.txt"), "dirty again\n").expect("write");
            copy.rebase("origin/main").expect("rebase");
            assert_eq!(
                fs::read_to_string(p.join("a.txt")).expect("read"),
                "dirty again\n"
            );
        } else {
            copy.rebase("origin/main").unwrap_err();
        }
    }
}

/// A push sends the annotated tags on the commits it pushes when follow-tags is on (the default),
/// and works whatever `push.default` says.
#[test]
fn push_follows_tags_and_ignores_push_default() {
    isolate_git!(push_follows_tags_and_ignores_push_default);
    for follow_tags in [true, false] {
        let (dir, repo) = fixture();
        let p = dir.path();
        let remote = tempfile::tempdir().expect("tempdir");
        git(remote.path(), &["init", "-q", "--bare", "-b", "main"]);
        repo.add_remote("origin", &remote.path().to_string_lossy())
            .expect("remote");
        repo.push(|_| {}).expect("first push");
        git(p, &["config", "push.default", "nothing"]);
        git(
            p,
            &[
                "config",
                "push.followTags",
                if follow_tags { "false" } else { "true" },
            ],
        );
        repo.set_options(GitOptions {
            follow_tags,
            follow_config: false,
            ..GitOptions::default()
        });
        fs::write(p.join("a.txt"), "tagged\n").expect("write");
        git(p, &["commit", "-q", "-am", "feat: tagged"]);
        git(p, &["tag", "-a", "v1.0.0", "-m", "First release"]);
        repo.push(|_| {}).expect("push with push.default=nothing");
        let tags = git(remote.path(), &["tag", "--list"]);
        assert_eq!(
            tags.trim() == "v1.0.0",
            follow_tags,
            "follow_tags {follow_tags}: {tags:?}"
        );
        assert_eq!(
            git(remote.path(), &["rev-parse", "main"]),
            git(p, &["rev-parse", "main"])
        );
    }
}

/// A new repository starts on the branch Canopy names, unless Canopy follows the git
/// configuration and `init.defaultBranch` names one.
#[test]
fn init_starts_on_the_branch_canopy_names_or_the_configured_one() {
    isolate_git!(init_starts_on_the_branch_canopy_names_or_the_configured_one);
    let dir = tempfile::tempdir().expect("tempdir");
    let head = |follow: bool, name: &str| {
        let repo = Repo::init(&dir.path().join(name), "trunk", follow).expect("init");
        git(repo.workdir(), &["symbolic-ref", "HEAD"])
            .trim()
            .to_owned()
    };
    assert_eq!(head(true, "nothing-set"), "refs/heads/trunk");
    let global = std::env::var("GIT_CONFIG_GLOBAL").expect("global path");
    fs::write(global, "[init]\n\tdefaultBranch = develop\n").expect("write");
    assert_eq!(head(true, "followed"), "refs/heads/develop");
    assert_eq!(head(false, "not-followed"), "refs/heads/trunk");
}

/// A branch name that git would not accept is refused before anything is created, with git's
/// own message: on a git older than 2.28 the name would otherwise go to `symbolic-ref HEAD`.
#[test]
fn init_refuses_an_invalid_branch_name_and_creates_nothing() {
    isolate_git!(init_refuses_an_invalid_branch_name_and_creates_nothing);
    let dir = tempfile::tempdir().expect("tempdir");
    for bad in ["../../x", "a b", "-x", "a..b", "@{-1}", "", "x.lock"] {
        let target = dir.path().join("repo");
        let err = Repo::init(&target, bad, false)
            .err()
            .unwrap_or_else(|| panic!("{bad:?} must be refused"))
            .to_string();
        assert!(
            err.contains("not a valid branch name"),
            "{bad:?}: git's message expected, got {err}"
        );
        assert!(!target.exists(), "{bad:?}: nothing may be created");
    }
    let repo = Repo::init(&dir.path().join("ok"), "release/1.x", false).expect("valid name");
    assert_eq!(
        git(repo.workdir(), &["symbolic-ref", "HEAD"]).trim(),
        "refs/heads/release/1.x"
    );
}

/// Inside an existing repository git expands `@{-1}` and `@{upstream}` against it: such a name is
/// still no branch name, and nothing is created (no `sub/.git` left behind by a failed init).
#[test]
fn init_inside_a_repository_refuses_names_that_git_expands() {
    isolate_git!(init_inside_a_repository_refuses_names_that_git_expands);
    let (_up_dir, _up, _clone_dir, copy) = upstream_and_clone();
    let outer = copy.workdir();
    git(outer, &["checkout", "-q", "-b", "other"]);
    git(outer, &["checkout", "-q", "-"]);
    for bad in ["@{-1}", "@{upstream}", "@{u}"] {
        let target = outer.join("sub");
        let err = Repo::init(&target, bad, false)
            .err()
            .unwrap_or_else(|| panic!("{bad:?} must be refused"))
            .to_string();
        assert!(
            err.contains("not a valid branch name"),
            "{bad:?}: expected the refusal, got {err}"
        );
        assert!(!target.exists(), "{bad:?}: nothing may be created");
    }
}

/// When the changes set aside for a pull conflict with what came in, git still succeeds and
/// leaves conflicted files with nothing in progress; a merge stopped on conflicts is not that.
#[test]
fn an_autostash_that_conflicts_is_recognised() {
    isolate_git!(an_autostash_that_conflicts_is_recognised);
    let (up_dir, _up, _clone_dir, copy) = upstream_and_clone();
    let up = up_dir.path();
    fs::write(up.join("a.txt"), "upstream\n").expect("write");
    git(up, &["commit", "-q", "-am", "feat: upstream"]);
    fs::write(copy.workdir().join("a.txt"), "dirty\n").expect("write");
    assert!(!copy.autostash_conflicted().expect("check"));
    copy.pull(PullStrategy::Rebase, |_| {})
        .expect("pull succeeds");
    assert!(copy.autostash_conflicted().expect("check"));
    assert!(git(copy.workdir(), &["stash", "list"]).contains("autostash"));

    let (dir, repo) = fixture();
    conflicting_branches(dir.path());
    repo.merge("other", MergeMode::Default).unwrap_err();
    assert!(
        !repo.autostash_conflicted().expect("check"),
        "a merge in progress"
    );
}

/// With Canopy's own choices, neither step of a pull deletes a tag that was never pushed,
/// whatever `fetch.prune`, `fetch.pruneTags` and `remote.<name>.pruneTags` say.
#[test]
fn a_pull_never_prunes_local_tags() {
    isolate_git!(a_pull_never_prunes_local_tags);
    for fetched in [false, true] {
        let (up_dir, _up, _clone_dir, copy) = upstream_and_clone();
        for setting in ["fetch.prune", "fetch.pruneTags", "remote.origin.pruneTags"] {
            git(copy.workdir(), &["config", setting, "true"]);
        }
        git(copy.workdir(), &["tag", "local-only"]);
        fs::write(up_dir.path().join("up.txt"), "upstream\n").expect("write");
        git(up_dir.path(), &["add", "."]);
        git(up_dir.path(), &["commit", "-q", "-m", "feat: upstream"]);
        if fetched {
            copy.pull_preview(true, |_| {})
                .expect("preview")
                .expect("upstream");
            copy.pull_fetched(PullStrategy::FastForwardOnly, None, |_| {})
                .expect("pull");
        } else {
            copy.pull(PullStrategy::FastForwardOnly, |_| {})
                .expect("pull");
        }
        assert_eq!(
            git(copy.workdir(), &["rev-parse", "HEAD"]),
            git(up_dir.path(), &["rev-parse", "HEAD"]),
            "fetched={fetched}: pulled"
        );
        assert_eq!(
            git(copy.workdir(), &["tag", "--list", "local-only"]).trim(),
            "local-only",
            "fetched={fetched}: the tag survives"
        );
    }
}

/// The second step brings in what the preview fetched and does not ask the remote again.
#[test]
fn a_fetched_pull_does_not_fetch_again() {
    isolate_git!(a_fetched_pull_does_not_fetch_again);
    let (up_dir, _up, _clone_dir, copy) = upstream_and_clone();
    diverge(up_dir.path(), &copy);
    let p = copy
        .pull_preview(false, |_| {})
        .expect("preview")
        .expect("upstream");
    assert!(p.diverged());
    let seen = git(copy.workdir(), &["rev-parse", "origin/main"]);
    fs::write(up_dir.path().join("later.txt"), "later\n").expect("write");
    git(up_dir.path(), &["add", "."]);
    git(up_dir.path(), &["commit", "-q", "-m", "feat: later"]);

    copy.pull_fetched(PullStrategy::Merge, None, |_| {})
        .expect("merge");
    assert_eq!(head_parents(&copy), 2);
    assert_eq!(
        git(copy.workdir(), &["rev-parse", "HEAD^2"]),
        seen,
        "merged the commit the preview saw"
    );
    assert_eq!(
        git(copy.workdir(), &["rev-parse", "origin/main"]),
        seen,
        "no second fetch"
    );
}

/// What a checked pull brings in is the commit the preview showed, even where an outside `git
/// fetch` moved the upstream between the check and the pull.
#[test]
fn a_fetched_pull_brings_in_the_commit_that_was_checked() {
    isolate_git!(a_fetched_pull_brings_in_the_commit_that_was_checked);
    for strategy in [PullStrategy::Merge, PullStrategy::Rebase] {
        let (up_dir, _up, _clone_dir, copy) = upstream_and_clone();
        diverge(up_dir.path(), &copy);
        let p = copy
            .pull_preview(false, |_| {})
            .expect("preview")
            .expect("upstream");
        let seen = p.tip.expect("the preview names its commit");
        let before = git(copy.workdir(), &["rev-parse", "HEAD"]);
        fs::write(up_dir.path().join("later.txt"), "later\n").expect("write");
        git(up_dir.path(), &["add", "."]);
        git(up_dir.path(), &["commit", "-q", "-m", "feat: later"]);
        git(copy.workdir(), &["fetch", "-q"]);
        assert_ne!(
            git(copy.workdir(), &["rev-parse", "origin/main"]).trim(),
            seen.to_string(),
            "the upstream moved after the check"
        );

        copy.pull_fetched(strategy, Some(seen), |_| {})
            .expect("pull");
        let seen = seen.to_string();
        match strategy {
            PullStrategy::Merge => {
                assert_eq!(git(copy.workdir(), &["rev-parse", "HEAD^1"]), before);
                assert_eq!(git(copy.workdir(), &["rev-parse", "HEAD^2"]).trim(), seen);
                assert_eq!(
                    git(copy.workdir(), &["log", "-1", "--format=%s"]).trim(),
                    "Merge branch 'main' of origin"
                );
            }
            _ => assert_eq!(git(copy.workdir(), &["rev-parse", "HEAD~1"]).trim(), seen),
        }
        assert!(
            !copy.workdir().join("later.txt").exists(),
            "{strategy:?}: the commit nobody was shown stays out"
        );
    }
}

/// A rebase pinned to the checked commit still drops what the upstream rewrote, as `git pull
/// --rebase` does with its fork point: the local commit is replayed alone.
#[test]
fn a_pinned_rebase_drops_commits_the_upstream_rewrote_like_git_pull() {
    isolate_git!(a_pinned_rebase_drops_commits_the_upstream_rewrote_like_git_pull);
    let (up_dir, _up, clone_dir, copy) = upstream_and_clone();
    let up = up_dir.path();
    let write =
        |dir: &Path, name: &str, text: &str| fs::write(dir.join(name), text).expect("write");
    write(up, "a.txt", "upstream\n");
    git(up, &["commit", "-q", "-am", "feat: upstream"]);
    copy.pull(PullStrategy::FastForwardOnly, |_| {})
        .expect("pull");
    let twin = clone_dir.path().join("twin");
    git(
        clone_dir.path(),
        &["clone", "-q", &up.to_string_lossy(), "twin"],
    );
    configure(&twin);
    for dir in [copy.workdir(), twin.as_path()] {
        write(dir, "local.txt", "local\n");
        git(dir, &["add", "."]);
        git(dir, &["commit", "-q", "-m", "feat: local"]);
    }
    // The upstream rewrites the commit both have.
    write(up, "a.txt", "rewritten\n");
    git(up, &["commit", "-q", "--amend", "-am", "feat: rewritten"]);
    git(copy.workdir(), &["fetch", "-q"]);
    let seen =
        canopy_core::Oid::from_str(git(copy.workdir(), &["rev-parse", "origin/main"]).trim())
            .expect("oid");

    copy.pull_fetched(PullStrategy::Rebase, Some(seen), |_| {})
        .expect("pull");
    git(&twin, &["pull", "-q", "--rebase"]);
    let shape = |dir: &Path| {
        (
            git(dir, &["log", "--format=%s", "origin/main..HEAD"]),
            git(dir, &["rev-list", "--count", "HEAD"]),
            git(dir, &["rev-parse", "HEAD^{tree}"]),
        )
    };
    assert_eq!(shape(copy.workdir()), shape(&twin));
    assert_eq!(
        git(copy.workdir(), &["log", "--format=%s", "origin/main..HEAD"]).trim(),
        "feat: local"
    );
}

/// The preview fetches first, then says what a pull would bring and where it would conflict,
/// without changing the branch or any file.
#[test]
fn a_pull_preview_finds_conflicts_before_the_pull() {
    isolate_git!(a_pull_preview_finds_conflicts_before_the_pull);
    // Up to date: nothing to bring.
    let (up_dir, _up, _clone_dir, copy) = upstream_and_clone();
    let p = copy
        .pull_preview(false, |_| {})
        .expect("preview")
        .expect("upstream");
    assert_eq!((p.ahead, p.behind, p.risky()), (0, 0, false));
    assert_eq!(p.upstream, "origin/main");

    // Behind, with an uncommitted change to a file the incoming commit changes too.
    let up = up_dir.path();
    fs::write(up.join("a.txt"), "upstream\n").expect("write");
    git(up, &["commit", "-q", "-am", "feat: upstream"]);
    fs::write(copy.workdir().join("a.txt"), "dirty\n").expect("write");
    fs::write(copy.workdir().join("b.txt"), "unrelated\n").expect("write");
    let head = git(copy.workdir(), &["rev-parse", "HEAD"]);
    let p = copy
        .pull_preview(false, |_| {})
        .expect("preview")
        .expect("upstream");
    assert_eq!((p.ahead, p.behind), (0, 1), "the fetch ran first");
    assert_eq!(p.overlap, ["a.txt"]);
    assert_eq!(
        p.tip.map(|t| t.to_string()),
        Some(
            git(copy.workdir(), &["rev-parse", "origin/main"])
                .trim()
                .to_owned()
        ),
        "the preview names the upstream commit it compared"
    );
    assert_eq!(
        p.conflicts, None,
        "a fast-forward cannot conflict by itself"
    );
    assert!(p.risky() && !p.diverged());
    assert_eq!(
        git(copy.workdir(), &["rev-parse", "HEAD"]),
        head,
        "nothing moved"
    );
    assert_eq!(
        fs::read_to_string(copy.workdir().join("a.txt")).expect("read"),
        "dirty\n"
    );

    // Diverged, both changing the same line: a conflict, named before the pull.
    git(copy.workdir(), &["commit", "-q", "-am", "feat: local"]);
    let p = copy
        .pull_preview(false, |_| {})
        .expect("preview")
        .expect("upstream");
    assert!(p.diverged());
    assert!(p.overlap.is_empty(), "b.txt is untouched upstream");
    assert_eq!(p.conflicts, Some(vec!["a.txt".to_owned()]));

    // Diverged without touching the same lines: no conflict.
    let (up_dir, _up, _clone_dir, copy) = upstream_and_clone();
    diverge(up_dir.path(), &copy);
    let p = copy
        .pull_preview(false, |_| {})
        .expect("preview")
        .expect("upstream");
    assert!(p.diverged() && !p.risky(), "{p:?}");
    assert_eq!(p.conflicts, Some(Vec::new()));

    // No upstream: nothing to preview.
    let (_dir, repo) = fixture();
    assert_eq!(repo.pull_preview(false, |_| {}).expect("preview"), None);
}

/// Commits with a deterministic committer and author date for the stale-cleanup tests.
fn stale_commit(p: &Path, date: &str) {
    let out = canopy_core::cli::command(Some(p))
        .args(["commit", "-q", "--allow-empty", "-m", "dated"])
        .env("GIT_AUTHOR_NAME", "Ada Lovelace")
        .env("GIT_AUTHOR_EMAIL", "ada@example.com")
        .env("GIT_COMMITTER_NAME", "Ada Lovelace")
        .env("GIT_COMMITTER_EMAIL", "ada@example.com")
        .env("GIT_AUTHOR_DATE", date)
        .env("GIT_COMMITTER_DATE", date)
        .output()
        .expect("dated commit runs");
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
}

const STALE_NOW: i64 = 1_767_225_600; // 2026-01-01 UTC.
const STALE_OLD_DATE: &str = "2020-01-01T00:00:00Z";
const STALE_DAYS: u32 = 90;

fn stale_fixture() -> (tempfile::TempDir, Repo) {
    let (dir, repo) = fixture();
    let hooks = dir.path().join("disabled-hooks");
    fs::create_dir(&hooks).expect("hooks folder");
    git(
        dir.path(),
        &["config", "core.hooksPath", hooks.to_str().expect("UTF8")],
    );
    stale_commit(dir.path(), STALE_OLD_DATE);
    (dir, repo)
}

#[test]
fn stale_candidates_preview_age_and_unique_commit_protection() {
    isolate_git!(stale_candidates_preview_age_and_unique_commit_protection);
    let (dir, repo) = stale_fixture();
    let p = dir.path();
    git(p, &["branch", "old-merged"]);
    git(p, &["switch", "-q", "-c", "unique"]);
    stale_commit(p, STALE_OLD_DATE);
    git(p, &["switch", "-q", "main"]);
    git(p, &["switch", "-q", "-c", "recent"]);
    stale_commit(p, "2025-12-31T00:00:00Z");
    git(p, &["switch", "-q", "main"]);
    let candidates = repo.stale_candidates(STALE_DAYS, STALE_NOW).expect("scan");
    assert_eq!(candidates.len(), 2);
    let merged = candidates
        .iter()
        .find(|c| c.name == "old-merged")
        .expect("merged");
    assert!(merged.protected.is_none());
    assert!(!merged.dirty);
    assert_eq!(merged.author.name, "Ada Lovelace");
    assert_eq!(
        merged.last_commit_time.to_string(),
        git(p, &["show", "-s", "--format=%ct", "old-merged"]).trim()
    );
    let unique = candidates
        .iter()
        .find(|c| c.name == "unique")
        .expect("unique");
    assert_eq!(
        unique.unmerged.to_string(),
        git(
            p,
            &[
                "rev-list",
                "--count",
                "unique",
                "--not",
                "main",
                "old-merged",
                "recent"
            ]
        )
        .trim()
    );
    assert_eq!(unique.unmerged, 1);
    assert!(unique.protected.is_some());
    assert!(
        repo.remove_stale_candidates(std::slice::from_ref(unique), STALE_DAYS, STALE_NOW)
            .is_err()
    );
    repo.remove_stale_candidates(std::slice::from_ref(merged), STALE_DAYS, STALE_NOW)
        .expect("remove merged");
    assert!(
        repo.git()
            .find_branch("old-merged", git2::BranchType::Local)
            .is_err()
    );
    repo.git()
        .find_branch("unique", git2::BranchType::Local)
        .expect("branch retained");
    assert_eq!(
        repo.stale_candidates(u32::MAX, STALE_NOW)
            .expect("long period"),
        []
    );
}

#[test]
fn stale_candidates_worktrees_protect_dirty_locked_current_and_unique() {
    isolate_git!(stale_candidates_worktrees_protect_dirty_locked_current_and_unique);
    let (dir, repo) = stale_fixture();
    let p = dir.path();
    let clean = p.join("clean folder");
    let dirty = p.join("dirty");
    let locked = p.join("locked");
    let unique = p.join("unique-folder");
    for (path, branch) in [
        (&clean, "clean"),
        (&dirty, "dirty"),
        (&locked, "locked"),
        (&unique, "unique-wt"),
    ] {
        git(
            p,
            &[
                "worktree",
                "add",
                "-q",
                "-b",
                branch,
                path.to_str().expect("UTF8"),
            ],
        );
    }
    fs::write(dirty.join("untracked"), "keep me").expect("untracked");
    git(p, &["worktree", "lock", locked.to_str().expect("UTF8")]);
    stale_commit(&unique, STALE_OLD_DATE);
    let candidates = repo.stale_candidates(STALE_DAYS, STALE_NOW).expect("scan");
    assert_eq!(candidates.len(), 3);
    let canonical = |path: &Path| fs::canonicalize(path).expect("canonical");
    assert!(
        candidates
            .iter()
            .all(|c| c.kind == canopy_core::StaleKind::Worktree)
    );
    let clean_row = candidates
        .iter()
        .find(|c| c.path.as_deref().map(canonical) == Some(canonical(&clean)))
        .expect("clean row");
    assert!(clean_row.protected.is_none());
    let dirty_row = candidates
        .iter()
        .find(|c| c.path.as_deref().map(canonical) == Some(canonical(&dirty)))
        .expect("dirty row");
    assert!(dirty_row.dirty && dirty_row.protected.is_some());
    let unique_row = candidates
        .iter()
        .find(|c| c.path.as_deref().map(canonical) == Some(canonical(&unique)))
        .expect("unique row");
    assert_eq!(unique_row.unmerged, 1);
    assert!(unique_row.protected.is_some());
    let linked_repo = Repo::open(&clean).expect("linked open");
    assert!(
        !linked_repo
            .stale_candidates(STALE_DAYS, STALE_NOW)
            .expect("linked scan")
            .iter()
            .any(|c| c.path.as_deref().map(canonical) == Some(canonical(&clean)))
    );
    repo.remove_stale_candidates(std::slice::from_ref(clean_row), STALE_DAYS, STALE_NOW)
        .expect("remove worktree");
    assert!(!clean.exists());
    assert!(dirty.join("untracked").is_file());
    assert!(locked.is_dir());
    repo.git()
        .find_branch("clean", git2::BranchType::Local)
        .expect("branch retained");
}

#[test]
fn stale_removal_rechecks_dirty_worktree_and_branch_tip() {
    isolate_git!(stale_removal_rechecks_dirty_worktree_and_branch_tip);
    let (dir, repo) = stale_fixture();
    let p = dir.path();
    let linked = p.join("linked");
    git(
        p,
        &[
            "worktree",
            "add",
            "-q",
            "-b",
            "linked",
            linked.to_str().expect("UTF8"),
        ],
    );
    git(p, &["branch", "old"]);
    let candidates = repo.stale_candidates(STALE_DAYS, STALE_NOW).expect("scan");
    let worktree = candidates
        .iter()
        .find(|c| c.kind == canopy_core::StaleKind::Worktree)
        .expect("worktree");
    fs::write(linked.join("a.txt"), "changed").expect("dirty");
    assert!(
        repo.remove_stale_candidates(std::slice::from_ref(worktree), STALE_DAYS, STALE_NOW)
            .is_err()
    );
    assert_eq!(
        fs::read_to_string(linked.join("a.txt")).expect("read"),
        "changed"
    );
    let branch = candidates.iter().find(|c| c.name == "old").expect("branch");
    stale_commit(p, STALE_OLD_DATE);
    git(p, &["branch", "-f", "old", "HEAD"]);
    assert!(
        repo.remove_stale_candidates(std::slice::from_ref(branch), STALE_DAYS, STALE_NOW)
            .is_err()
    );
    repo.git()
        .find_branch("old", git2::BranchType::Local)
        .expect("branch retained");
}

#[test]
fn stale_candidates_exclude_ahead_upstream_and_remote_default_branch() {
    isolate_git!(stale_candidates_exclude_ahead_upstream_and_remote_default_branch);
    let (dir, repo) = stale_fixture();
    let p = dir.path();
    git(p, &["branch", "trunk"]);
    git(p, &["update-ref", "refs/remotes/origin/trunk", "trunk"]);
    git(
        p,
        &[
            "symbolic-ref",
            "refs/remotes/origin/HEAD",
            "refs/remotes/origin/trunk",
        ],
    );
    git(p, &["config", "remote.origin.url", "../unused"]);
    git(
        p,
        &[
            "config",
            "remote.origin.fetch",
            "+refs/heads/*:refs/remotes/origin/*",
        ],
    );
    git(p, &["switch", "-q", "-c", "ahead"]);
    git(p, &["branch", "--set-upstream-to", "origin/trunk"]);
    stale_commit(p, STALE_OLD_DATE);
    git(p, &["switch", "-q", "main"]);
    git(p, &["branch", "eligible"]);
    let names: Vec<_> = repo
        .stale_candidates(STALE_DAYS, STALE_NOW)
        .expect("scan")
        .into_iter()
        .map(|c| c.name)
        .collect();
    assert_eq!(names, ["eligible"]);
}

#[test]
fn stale_candidates_detached_worktree_and_unknown_default_fail_safe() {
    isolate_git!(stale_candidates_detached_worktree_and_unknown_default_fail_safe);
    let (dir, repo) = stale_fixture();
    let p = dir.path();
    let detached = p.join("detached");
    git(
        p,
        &[
            "worktree",
            "add",
            "-q",
            "--detach",
            detached.to_str().expect("UTF8"),
        ],
    );
    stale_commit(&detached, STALE_OLD_DATE);
    let candidates = repo.stale_candidates(STALE_DAYS, STALE_NOW).expect("scan");
    assert_eq!(candidates.len(), 1);
    assert!(candidates[0].protected.is_some());
    assert_eq!(candidates[0].unmerged, 1);
    git(p, &["branch", "-m", "main", "trunk"]);
    git(p, &["branch", "old"]);
    assert!(
        repo.stale_candidates(STALE_DAYS, STALE_NOW)
            .expect("scan")
            .iter()
            .all(|c| c.protected.is_some())
    );
}

#[test]
fn stale_candidates_unborn_repository_has_nothing_to_remove() {
    isolate_git!(stale_candidates_unborn_repository_has_nothing_to_remove);
    let dir = tempfile::tempdir().expect("tempdir");
    git(dir.path(), &["init", "-q", "-b", "main"]);
    let repo = Repo::open(dir.path()).expect("open");
    assert_eq!(
        repo.stale_candidates(STALE_DAYS, STALE_NOW).expect("scan"),
        []
    );
}

#[test]
fn stale_removal_rejects_mutually_retained_branch_selection_before_deleting() {
    isolate_git!(stale_removal_rejects_mutually_retained_branch_selection_before_deleting);
    let (dir, repo) = stale_fixture();
    let p = dir.path();
    git(p, &["switch", "-q", "-c", "one"]);
    stale_commit(p, STALE_OLD_DATE);
    git(p, &["branch", "two"]);
    git(p, &["config", "branch.one.remote", "."]);
    git(p, &["config", "branch.one.merge", "refs/heads/two"]);
    git(p, &["config", "branch.two.remote", "."]);
    git(p, &["config", "branch.two.merge", "refs/heads/one"]);
    git(p, &["switch", "-q", "main"]);
    let candidates = repo.stale_candidates(STALE_DAYS, STALE_NOW).expect("scan");
    assert_eq!(candidates.len(), 2);
    assert!(
        candidates
            .iter()
            .all(|c| c.unmerged == 0 && c.protected.is_none())
    );
    let before = git(p, &["for-each-ref", "--format=%(refname) %(objectname)"]);
    assert!(
        repo.remove_stale_candidates(&candidates, STALE_DAYS, STALE_NOW)
            .is_err()
    );
    assert_eq!(
        git(p, &["for-each-ref", "--format=%(refname) %(objectname)"]),
        before
    );
    // A single removal is safe because the other branch keeps the commits.
    repo.remove_stale_candidates(&candidates[..1], STALE_DAYS, STALE_NOW)
        .expect("one removal");
    repo.git()
        .find_branch("two", git2::BranchType::Local)
        .expect("branch retained");
}

#[test]
fn stale_candidates_period_uses_strict_committer_time_cutoff() {
    isolate_git!(stale_candidates_period_uses_strict_committer_time_cutoff);
    let (dir, repo) = stale_fixture();
    let p = dir.path();
    git(p, &["branch", "old"]);
    let tip_time = git(p, &["show", "-s", "--format=%ct", "old"])
        .trim()
        .parse::<i64>()
        .expect("time");
    let now = tip_time + i64::from(STALE_DAYS) * 86_400;
    assert_eq!(
        repo.stale_candidates(STALE_DAYS, now).expect("at boundary"),
        []
    );
    assert_eq!(
        repo.stale_candidates(STALE_DAYS, now + 1)
            .expect("past boundary")
            .len(),
        1
    );
    assert_eq!(
        repo.stale_candidates(STALE_DAYS + 1, now + 1)
            .expect("longer period"),
        []
    );
}

// macOS file systems (APFS, HFS+) refuse a file name that is not UTF-8.
#[cfg(all(unix, not(target_os = "macos")))]
#[test]
fn stale_candidates_non_utf8_worktree_path_is_protected_without_lossy_removal() {
    use std::os::unix::ffi::OsStringExt as _;
    isolate_git!(stale_candidates_non_utf8_worktree_path_is_protected_without_lossy_removal);

    let (dir, repo) = stale_fixture();
    let parent = dir.path().join(OsString::from_vec(b"parent-\xff".to_vec()));
    fs::create_dir(&parent).expect("non-UTF8 parent");
    let path = parent.join("linked");
    let out = canopy_core::cli::command(Some(dir.path()))
        .args(["worktree", "add", "-q", "-b", "non-utf8", "--"])
        .arg(&path)
        .output()
        .expect("worktree add");
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    let candidates = repo.stale_candidates(STALE_DAYS, STALE_NOW).expect("scan");
    assert_eq!(candidates.len(), 1);
    assert_eq!(candidates[0].path.as_ref(), Some(&path));
    assert!(candidates[0].protected.is_some());
    assert!(
        repo.remove_stale_candidates(&candidates, STALE_DAYS, STALE_NOW)
            .is_err()
    );
    assert!(path.is_dir());
}

#[test]
fn stale_candidates_protect_index_flags_that_hide_worktree_edits() {
    isolate_git!(stale_candidates_protect_index_flags_that_hide_worktree_edits);
    for flag in ["--assume-unchanged", "--skip-worktree"] {
        let (dir, repo) = stale_fixture();
        let p = dir.path();
        let linked = p.join("linked");
        git(
            p,
            &[
                "worktree",
                "add",
                "-q",
                "-b",
                "linked",
                linked.to_str().expect("UTF8"),
            ],
        );
        git(&linked, &["update-index", flag, "--", "a.txt"]);
        fs::write(linked.join("a.txt"), "valuable hidden changes\n").expect("hidden edit");
        assert_eq!(git(&linked, &["status", "--porcelain"]), "");
        let candidates = repo.stale_candidates(STALE_DAYS, STALE_NOW).expect("scan");
        assert_eq!(candidates.len(), 1);
        assert!(
            candidates[0].protected.is_some(),
            "{flag} must be protected"
        );
        assert!(
            repo.remove_stale_candidates(&candidates, STALE_DAYS, STALE_NOW)
                .is_err()
        );
        assert_eq!(
            fs::read_to_string(linked.join("a.txt")).expect("preserved"),
            "valuable hidden changes\n"
        );
    }
}

#[test]
fn stale_candidates_protect_clean_index_flags_and_revalidate_new_flags() {
    isolate_git!(stale_candidates_protect_clean_index_flags_and_revalidate_new_flags);
    for flag in ["--assume-unchanged", "--skip-worktree"] {
        let (dir, repo) = stale_fixture();
        let p = dir.path();
        let linked = p.join("linked");
        git(
            p,
            &[
                "worktree",
                "add",
                "-q",
                "-b",
                "linked",
                linked.to_str().expect("UTF8"),
            ],
        );
        let preview = repo
            .stale_candidates(STALE_DAYS, STALE_NOW)
            .expect("preview");
        assert_eq!(preview.len(), 1);
        assert!(preview[0].protected.is_none());
        git(&linked, &["update-index", flag, "--", "a.txt"]);
        let candidates = repo.stale_candidates(STALE_DAYS, STALE_NOW).expect("scan");
        assert!(!candidates[0].dirty);
        assert!(
            candidates[0].protected.is_some(),
            "{flag} cannot establish a clean worktree"
        );
        assert!(
            repo.remove_stale_candidates(&preview, STALE_DAYS, STALE_NOW)
                .is_err()
        );
        assert!(linked.join("a.txt").is_file());
    }
}

#[test]
fn stale_candidates_skip_unavailable_locked_worktree_but_keep_its_branch_excluded() {
    isolate_git!(stale_candidates_skip_unavailable_locked_worktree_but_keep_its_branch_excluded);
    let (dir, repo) = stale_fixture();
    let p = dir.path();
    let locked = p.join("locked");
    git(
        p,
        &[
            "worktree",
            "add",
            "-q",
            "-b",
            "locked",
            locked.to_str().expect("UTF8"),
        ],
    );
    git(p, &["worktree", "lock", locked.to_str().expect("UTF8")]);
    git(p, &["branch", "eligible"]);
    // This disposable test owns the folder; removal simulates an unplugged worktree disk.
    fs::remove_dir_all(&locked).expect("unavailable folder");
    let candidates = repo
        .stale_candidates(STALE_DAYS, STALE_NOW)
        .expect("locked folder is irrelevant");
    assert_eq!(candidates.len(), 1);
    assert_eq!(candidates[0].name, "eligible");
    assert!(candidates[0].protected.is_none());
    // The same registry must protect branches when Canopy is opened in a linked folder.
    let current = p.join("current");
    git(
        p,
        &[
            "worktree",
            "add",
            "-q",
            "-b",
            "current",
            current.to_str().expect("UTF8"),
        ],
    );
    let linked_repo = Repo::open(&current).expect("linked repo");
    let candidates = linked_repo
        .stale_candidates(STALE_DAYS, STALE_NOW)
        .expect("linked scan");
    assert_eq!(candidates.len(), 1);
    assert_eq!(candidates[0].name, "eligible");
}

#[test]
fn pull_autostash_overrides_strategy_settings_and_matches_fetched_pull() {
    isolate_git!(pull_autostash_overrides_strategy_settings_and_matches_fetched_pull);
    for fetched in [false, true] {
        for autostash in [false, true] {
            let (up_dir, _up, _clone_dir, copy) = upstream_and_clone();
            let path = copy.workdir();
            diverge(up_dir.path(), &copy);
            git(
                path,
                &[
                    "config",
                    "pull.autoStash",
                    if autostash { "true" } else { "false" },
                ],
            );
            git(
                path,
                &[
                    "config",
                    "rebase.autoStash",
                    if autostash { "false" } else { "true" },
                ],
            );
            copy.set_options(GitOptions::default());
            fs::write(path.join("a.txt"), "dirty\n").expect("dirty file");
            let result = if fetched {
                copy.fetch(Some("origin"), false, |_| {}).expect("fetch");
                copy.pull_fetched(PullStrategy::Rebase, None, |_| {})
            } else {
                copy.pull(PullStrategy::Rebase, |_| {})
            };
            assert_eq!(
                result.is_ok(),
                autostash,
                "fetched={fetched} autostash={autostash}: {result:?}"
            );
            assert_eq!(
                fs::read_to_string(path.join("a.txt")).expect("dirty file"),
                "dirty\n"
            );
            assert_eq!(path.join("up.txt").exists(), autostash);
        }
    }
}

/// What `git worktree list --porcelain` names, as `(folder, branch)` pairs.
fn listed_worktrees(dir: &Path) -> Vec<(std::path::PathBuf, Option<String>)> {
    let out = git(dir, &["worktree", "list", "--porcelain"]);
    let mut found = Vec::new();
    for block in out.split("\n\n").filter(|b| !b.trim().is_empty()) {
        let value = |key: &str| {
            block
                .lines()
                .find_map(|l| l.strip_prefix(key))
                .map(str::to_owned)
        };
        let folder = value("worktree ").expect("a worktree line");
        found.push((
            fs::canonicalize(folder).expect("canonical"),
            value("branch refs/heads/"),
        ));
    }
    found
}

#[test]
fn a_worktree_on_a_new_branch_starts_where_asked_and_tracks_nothing() {
    isolate_git!(a_worktree_on_a_new_branch_starts_where_asked_and_tracks_nothing);
    let (dir, repo) = fixture();
    let p = dir.path();
    git(p, &["branch", "base"]);
    fs::write(p.join("later.txt"), "later\n").expect("write");
    git(p, &["add", "."]);
    git(p, &["commit", "-q", "-m", "feat: later"]);
    let linked = tempfile::tempdir().expect("tempdir");
    let wt = linked.path().join("wt");

    repo.add_worktree(&wt, "topic", true, Some("base"))
        .expect("add");

    let canonical = fs::canonicalize(&wt).expect("canonical");
    assert!(
        listed_worktrees(p).contains(&(canonical, Some("topic".into()))),
        "git lists the new folder on the new branch"
    );
    assert_eq!(
        git(&wt, &["rev-parse", "HEAD"]),
        git(p, &["rev-parse", "base"]),
        "started at the branch asked for, not at HEAD"
    );
    assert!(!wt.join("later.txt").exists());
    assert_eq!(
        git(
            p,
            &["for-each-ref", "--format=%(upstream)", "refs/heads/topic"]
        )
        .trim(),
        "",
        "no upstream is set"
    );
    let snap = repo.snapshot(100).expect("snapshot");
    assert_eq!(snap.worktrees.len(), 2);
}

#[test]
fn a_worktree_on_an_existing_branch_checks_it_out() {
    isolate_git!(a_worktree_on_an_existing_branch_checks_it_out);
    let (dir, repo) = fixture();
    let p = dir.path();
    git(p, &["branch", "feature"]);
    let linked = tempfile::tempdir().expect("tempdir");
    let wt = linked.path().join("wt");

    repo.add_worktree(&wt, "feature", false, None).expect("add");

    assert_eq!(
        git(&wt, &["rev-parse", "--abbrev-ref", "HEAD"]).trim(),
        "feature"
    );
    assert!(wt.join("a.txt").exists(), "the files are checked out");
}

#[test]
fn a_worktree_refuses_in_gits_words_what_git_refuses() {
    isolate_git!(a_worktree_refuses_in_gits_words_what_git_refuses);
    let (dir, repo) = fixture();
    let p = dir.path();
    git(p, &["branch", "feature"]);
    git(p, &["branch", "taken"]);
    let linked = tempfile::tempdir().expect("tempdir");
    git(
        p,
        &[
            "worktree",
            "add",
            "-q",
            linked.path().join("first").to_str().expect("utf-8"),
            "taken",
        ],
    );
    let stderr = |result: canopy_core::Result<()>| match result {
        Err(canopy_core::Error::Cli { stderr, .. }) => stderr,
        other => panic!("expected git's refusal, got {other:?}"),
    };

    let checked_out = stderr(repo.add_worktree(&linked.path().join("again"), "taken", false, None));
    assert!(checked_out.contains("taken"), "{checked_out}");
    assert!(!linked.path().join("again").exists());

    let busy = linked.path().join("busy");
    fs::create_dir(&busy).expect("mkdir");
    fs::write(busy.join("file.txt"), "x").expect("write");
    let not_empty = stderr(repo.add_worktree(&busy, "feature", false, None));
    assert!(not_empty.contains("already exists"), "{not_empty}");

    let exists = stderr(repo.add_worktree(&linked.path().join("new"), "main", true, None));
    assert!(exists.contains("main"), "{exists}");

    assert!(
        repo.add_worktree(&linked.path().join("x"), "-b", true, None)
            .is_err()
    );
    assert!(
        repo.add_worktree(&linked.path().join("y"), "ok", true, Some("--detach"))
            .is_err()
    );
    assert_eq!(listed_worktrees(p).len(), 2, "only the first one exists");
}

/// A commit's subject is the first line of its message, as `git log --format=%s` gives it for a
/// one-line first paragraph.
#[test]
fn a_commit_s_subject_is_the_first_line_of_its_message() {
    isolate_git!(a_commit_s_subject_is_the_first_line_of_its_message);
    let (dir, repo) = fixture();
    let p = dir.path();
    fs::write(p.join("b.txt"), "b\n").expect("write");
    git(p, &["add", "b.txt"]);
    git(
        p,
        &[
            "commit",
            "-q",
            "-m",
            "fix(retry): tune defaults",
            "-m",
            "Body text.",
        ],
    );
    let head = repo.head().expect("head").oid.expect("a commit");
    assert_eq!(
        repo.subject(head).expect("subject"),
        "fix(retry): tune defaults"
    );
    assert_eq!(
        repo.subject(head).expect("subject"),
        git(p, &["log", "-1", "--format=%s"]).trim_end()
    );
}
