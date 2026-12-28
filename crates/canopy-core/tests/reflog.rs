//! The reflog reader, with `git reflog` as the oracle.

#![expect(
    clippy::expect_used,
    reason = "helpers outside #[test] functions may panic too: that is a failed test"
)]

mod support;

use std::fs;
use std::path::Path;
use std::process::Command;

use support::isolate_git;

use canopy_core::{Reflog, Repo};

#[expect(
    clippy::disallowed_methods,
    reason = "tests drive git directly to build and check repositories"
)]
fn git_at(dir: &Path, time: u32, args: &[&str]) -> String {
    let date = format!("{time} +0200");
    let out = Command::new("git")
        .current_dir(dir)
        .args(args)
        .env("GIT_AUTHOR_DATE", &date)
        .env("GIT_COMMITTER_DATE", &date)
        .output()
        .expect("git runs");
    assert!(
        out.status.success(),
        "git {args:?}: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    String::from_utf8_lossy(&out.stdout).into_owned()
}

fn git(dir: &Path, args: &[&str]) -> String {
    git_at(dir, 1_700_000_000, args)
}

fn configure(dir: &Path) {
    for (key, value) in [
        ("user.name", "Ada Lovelace"),
        ("user.email", "ada@example.com"),
        ("commit.gpgsign", "false"),
        ("core.autocrlf", "false"),
    ] {
        git(dir, &["config", key, value]);
    }
}

/// A repository whose `HEAD` moved in most of the ways git records, a second or more apart.
fn busy(dir: &Path) {
    git(dir, &["init", "-q", "-b", "main"]);
    configure(dir);
    fs::write(dir.join("f.txt"), "text\n").expect("write");
    let steps: &[&[&str]] = &[
        &["commit", "-q", "--allow-empty", "-m", "first: with a colon"],
        &["commit", "-q", "--allow-empty", "-m", "zweiter — ü"],
        &["commit", "-q", "--allow-empty", "--amend", "-m", "second"],
        &["switch", "-q", "-c", "feature/one", "HEAD~1"],
        &["add", "f.txt"],
        &["commit", "-q", "-m", "on the branch"],
        &["switch", "-q", "main"],
        &["merge", "-q", "--no-edit", "feature/one"],
        &["revert", "--no-edit", "-m", "1", "HEAD"],
        &["reset", "-q", "--hard", "HEAD~2"],
        &["cherry-pick", "feature/one"],
        &["rebase", "-q", "--force-rebase", "HEAD~1"],
        &["branch", "-m", "main", "trunk"],
        &["switch", "-q", "--detach", "HEAD~1"],
        &["switch", "-q", "trunk"],
    ];
    for (time, step) in (1_700_000_100..).step_by(60).zip(steps) {
        git_at(dir, time, step);
    }
}

/// `selector, commit, message, subject, time` for each entry as git lists them.
fn asked(dir: &Path, name: &str) -> Vec<[String; 5]> {
    let list = |format: &str, date: &str| {
        let format = format!("--format={format}");
        let out = git(dir, &["log", "-g", date, &format, name, "--"]);
        out.lines().map(str::to_owned).collect::<Vec<_>>()
    };
    let times = list("%gd", "--date=unix");
    let entries = git(
        dir,
        &["log", "-g", "--format=%gd%x00%H%x00%gs%x00%s", name, "--"],
    );
    entries
        .lines()
        .zip(times)
        .map(|(line, time)| {
            let mut fields = line.split('\0').map(str::to_owned);
            let mut next = || fields.next().expect("a field");
            let time = time.split(['{', '}']).nth(1).expect("a time").to_owned();
            [next(), next(), next(), next(), time]
        })
        .collect()
}

fn shown(reflog: &Reflog) -> Vec<[String; 5]> {
    reflog
        .entries
        .iter()
        .map(|entry| {
            let message = if entry.message.is_empty() {
                entry.action.clone()
            } else {
                format!("{}: {}", entry.action, entry.message)
            };
            [
                entry.selector.clone(),
                entry.oid.to_string(),
                message,
                entry.summary.clone().unwrap_or_default(),
                entry.time.to_string(),
            ]
        })
        .collect()
}

#[test]
fn entries_match_git_reflog() {
    isolate_git!(entries_match_git_reflog);
    let root = tempfile::tempdir().expect("tempdir");
    let dir = root.path().join("main");
    fs::create_dir(&dir).expect("folder");
    busy(&dir);
    let repo = Repo::open(&dir).expect("open");
    let head = repo.reflog(None, 100).expect("reflog");
    assert!(!head.truncated && !head.off);
    assert_eq!(shown(&head), asked(&dir, "HEAD"));
    for branch in ["trunk", "feature/one"] {
        let log = repo.reflog(Some(branch), 100).expect("reflog");
        assert_eq!(shown(&log), asked(&dir, branch), "{branch}");
    }
    let actions: Vec<&str> = head.entries.iter().map(|e| e.action.as_str()).collect();
    for action in [
        "commit (initial)",
        "commit",
        "commit (amend)",
        "checkout",
        "merge feature/one",
        "revert",
        "reset",
        "cherry-pick",
        "rebase (finish)",
    ] {
        assert!(actions.contains(&action), "{action}: {actions:?}");
    }

    // A linked worktree has a HEAD log of its own, and shares the branches'.
    let linked = root.path().join("linked");
    let to = linked.to_str().expect("text");
    git(&dir, &["worktree", "add", "-q", to, "feature/one"]);
    git(&linked, &["commit", "-q", "--allow-empty", "-m", "linked"]);
    let other = Repo::open(&linked).expect("open");
    let own = other.reflog(None, 100).expect("reflog");
    assert_eq!(shown(&own), asked(&linked, "HEAD"));
    assert_ne!(own.entries.len(), head.entries.len());
    assert_eq!(repo.reflog(None, 100).expect("reflog"), head);
    assert_eq!(
        repo.reflog(Some("feature/one"), 100).expect("reflog"),
        other.reflog(Some("feature/one"), 100).expect("reflog")
    );
}

/// The newest entries are kept, with the positions git gives them.
#[test]
fn a_long_reflog_is_cut_at_the_limit() {
    isolate_git!(a_long_reflog_is_cut_at_the_limit);
    let root = tempfile::tempdir().expect("tempdir");
    let dir = root.path();
    busy(dir);
    let repo = Repo::open(dir).expect("open");
    let all = repo.reflog(None, 100).expect("reflog");
    let some = repo.reflog(None, 3).expect("reflog");
    assert!(some.truncated);
    assert_eq!(some.entries, all.entries[..3]);
    let exact = repo.reflog(None, all.entries.len()).expect("reflog");
    assert_eq!(exact, all);

    // Longer than what is read from the end of the file.
    let log = dir.join(".git/logs/HEAD");
    let text = fs::read_to_string(&log).expect("log");
    let mut long = text.repeat(1 + (1 << 21) / text.len());
    fs::write(&log, &long).expect("log");
    let tail = repo.reflog(None, usize::MAX).expect("reflog");
    assert!(tail.truncated);
    assert_eq!(tail.entries[..all.entries.len()], all.entries);
    assert_eq!(shown(&tail)[..], asked(dir, "HEAD")[..tail.entries.len()]);

    // Lines git would not read are passed over.
    long = format!("{text}not a line\n");
    fs::write(&log, long).expect("log");
    assert_eq!(repo.reflog(None, 100).expect("reflog"), all);
}

/// A repository without a log reads as empty, and reading does not create one.
#[test]
fn a_missing_reflog_is_empty_and_stays_missing() {
    isolate_git!(a_missing_reflog_is_empty_and_stays_missing);
    let root = tempfile::tempdir().expect("tempdir");
    let dir = root.path();
    git(dir, &["init", "-q", "-b", "main"]);
    configure(dir);
    let repo = Repo::open(dir).expect("open");
    assert_eq!(repo.reflog(None, 10).expect("reflog"), Reflog::default());
    assert_eq!(
        repo.reflog(Some("main"), 10).expect("reflog"),
        Reflog::default()
    );
    git(dir, &["config", "core.logAllRefUpdates", "false"]);
    git(dir, &["commit", "-q", "--allow-empty", "-m", "unlogged"]);
    let off = Repo::open(dir)
        .expect("open")
        .reflog(None, 10)
        .expect("reflog");
    assert!(off.off && off.entries.is_empty());
    assert!(!dir.join(".git/logs").exists(), "nothing was written");
}

/// What cannot be read is said, and a branch name never leaves the log folder.
#[test]
fn an_unreadable_reflog_is_an_error() {
    isolate_git!(an_unreadable_reflog_is_an_error);
    let root = tempfile::tempdir().expect("tempdir");
    let dir = root.path();
    busy(dir);
    let repo = Repo::open(dir).expect("open");
    for name in ["../../config", "", "a/../b", "/etc/passwd"] {
        let error = repo.reflog(Some(name), 10).expect_err("not a branch name");
        assert!(error.to_string().contains("not a valid"), "{name}: {error}");
    }
    let log = dir.join(".git/logs/HEAD");
    fs::remove_file(&log).expect("remove");
    fs::create_dir(&log).expect("a folder in its place");
    let error = repo.reflog(None, 10).expect_err("a folder");
    assert!(error.to_string().contains("Could not read"), "{error}");
}

/// An entry whose commit git has pruned stays, without a subject; a URL loses its password.
#[test]
fn a_gone_commit_keeps_its_entry() {
    isolate_git!(a_gone_commit_keeps_its_entry);
    let root = tempfile::tempdir().expect("tempdir");
    let dir = root.path();
    busy(dir);
    let log = dir.join(".git/logs/HEAD");
    let text = fs::read_to_string(&log).expect("log");
    let last = text.lines().last().expect("a line").to_owned();
    let from = last.split(' ').nth(1).expect("an ID").to_owned();
    let gone = "1".repeat(from.len());
    let pulled = format!(
        "{from} {gone} Ada <ada@example.com> 1700009999 +0000\tpull https://ada:hunter2@example.com/r.git: Fast-forward\n"
    );
    fs::write(&log, [text, pulled].concat()).expect("log");
    let reflog = Repo::open(dir)
        .expect("open")
        .reflog(None, 100)
        .expect("reflog");
    let newest = reflog.entries.first().expect("an entry");
    assert_eq!(newest.selector, "HEAD@{0}");
    assert_eq!(newest.oid.to_string(), gone);
    assert_eq!(newest.summary, None);
    assert_eq!(newest.message, "Fast-forward");
    assert!(!newest.action.contains("hunter2"), "{}", newest.action);
}
