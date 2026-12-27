//! The local, read-only commit range after a chosen commit on the checked-out branch.

use git2::{Oid, RepositoryState};

use crate::{HeadInfo, Repo};

/// Maximum complete range presented by the History preview.
pub const COMMIT_REVIEW_LIMIT: usize = 200;

/// The fields shown in a commit range preview. No message body or email address is needed.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ReviewCommit {
    /// Commit ID.
    pub oid: Oid,
    /// First line of the message, as bounded plain text.
    pub subject: String,
    /// Author name, as bounded plain text.
    pub author: String,
    /// Author time as seconds since the Unix epoch.
    pub time: i64,
}

/// Only a complete, linear range is shown. Failure states never carry partial rows.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum CommitRange {
    /// Commits after the anchor, oldest first. Empty if the anchor is HEAD.
    Ready(Vec<ReviewCommit>),
    /// HEAD is detached or unborn, or a Git operation is in progress.
    NotReady,
    /// The checked-out branch or tip is different from the requested one.
    Stale,
    /// A merge occurs after the anchor.
    ContainsMerge,
    /// More than the preview limit is required.
    TooLong,
    /// The anchor is not on the checked-out branch's first-parent history.
    NotOnBranch,
    /// Local objects or the shallow boundary prevent a complete answer.
    Unavailable,
}

impl Repo {
    /// Review the local linear range after `base`, pinned to the caller's checked-out branch.
    /// Does not use an object download path or start a Git process.
    pub fn review_commit_range(&self, base: Oid, expected: &HeadInfo) -> CommitRange {
        let tip = match self.check_review_head(expected) {
            Ok(tip) => tip,
            Err(outcome) => return outcome,
        };
        let outcome = self.read_review_range(base, tip);
        // Never return rows collected from a checkout that visibly changed during the read.
        self.check_review_head(expected)
            .map_or_else(|e| e, |_| outcome)
    }

    fn check_review_head(&self, expected: &HeadInfo) -> Result<Oid, CommitRange> {
        let (Some(branch), Some(oid)) = (expected.branch.as_deref(), expected.oid) else {
            return Err(CommitRange::NotReady);
        };
        if expected.detached || self.git().state() != RepositoryState::Clean {
            return Err(CommitRange::NotReady);
        }
        let Ok(head) = self.git().head() else {
            return Err(CommitRange::Stale);
        };
        if !head.is_branch()
            || head.shorthand_bytes() != branch.as_bytes()
            || head.target() != Some(oid)
        {
            return Err(CommitRange::Stale);
        }
        Ok(oid)
    }

    fn read_review_range(&self, base: Oid, mut tip: Oid) -> CommitRange {
        let git = self.git();
        if (base != tip && git.is_shallow()) || git.find_commit(base).is_err() {
            return CommitRange::Unavailable;
        }
        let mut rows = Vec::new();
        loop {
            if tip == base {
                rows.reverse();
                return CommitRange::Ready(rows);
            }
            if rows.len() == COMMIT_REVIEW_LIMIT {
                return CommitRange::TooLong;
            }
            let Ok(commit) = git.find_commit(tip) else {
                return CommitRange::Unavailable;
            };
            match commit.parent_count() {
                0 => return CommitRange::NotOnBranch,
                1 => {}
                _ => return CommitRange::ContainsMerge,
            }
            let Ok(parent) = commit.parent_id(0) else {
                return CommitRange::Unavailable;
            };
            let author = commit.author();
            rows.push(ReviewCommit {
                oid: tip,
                subject: review_text(commit.summary_bytes().unwrap_or_default()),
                author: review_text(author.name_bytes()),
                time: author.when().seconds(),
            });
            tip = parent;
        }
    }
}

/// At most 160 characters of `bytes`, with control characters shown as spaces. Cuts the bytes
/// first (enough for that many characters) so a huge message costs little, without splitting one.
fn review_text(bytes: &[u8]) -> String {
    const DISPLAY_CHARS: usize = 160;
    let mut cut = &bytes[..bytes.len().min(DISPLAY_CHARS * char::MAX_LEN_UTF8)];
    if let Err(error) = std::str::from_utf8(cut)
        && error.error_len().is_none()
    {
        cut = &cut[..error.valid_up_to()];
    }
    String::from_utf8_lossy(cut)
        .chars()
        .take(DISPLAY_CHARS)
        .map(|c| if c.is_control() { ' ' } else { c })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::cli;
    use crate::test_support::isolate_git;

    fn commit(repo: &Repo, parents: &[Oid], message: &str, time: i64) -> Oid {
        let tree = cli::run(repo.workdir(), &["write-tree"]).expect("fixture tree");
        let parent_ids: Vec<_> = parents.iter().map(ToString::to_string).collect();
        let mut args = vec![
            "-c",
            "user.name=Fixture",
            "-c",
            "user.email=author@example.invalid",
            "-c",
            "commit.gpgsign=false",
            "commit-tree",
            tree.trim(),
            "-m",
            message,
        ];
        for parent in &parent_ids {
            args.extend(["-p", parent]);
        }
        let date = format!("@{time} +0000");
        let mut command = cli::command(Some(repo.workdir()));
        command
            .env("GIT_AUTHOR_DATE", &date)
            .env("GIT_COMMITTER_DATE", date);
        let output = cli::output_within(command, &args, std::time::Duration::from_secs(10))
            .expect("fixture commit");
        assert_eq!(output.code, Some(0));
        String::from_utf8(output.stdout)
            .expect("fixture ID")
            .trim()
            .parse()
            .expect("commit ID")
    }

    fn checkout(repo: &Repo, branch: &str, oid: Oid) -> HeadInfo {
        let name = format!("refs/heads/{branch}");
        cli::run(repo.workdir(), &["update-ref", &name, &oid.to_string()]).expect("fixture branch");
        cli::run(repo.workdir(), &["symbolic-ref", "HEAD", &name]).expect("fixture checkout");
        repo.head().unwrap()
    }

    fn fixture() -> (tempfile::TempDir, Repo) {
        let dir = tempfile::tempdir().unwrap();
        let repo = Repo::init(dir.path(), "main", false).expect("fixture repository");
        (dir, repo)
    }

    #[test]
    fn review_text_keeps_whole_characters_and_a_short_limit() {
        isolate_git!(review_text_keeps_whole_characters_and_a_short_limit);
        let long = "日本語の件名".repeat(40);
        let shown = review_text(long.as_bytes());
        assert_eq!(shown.chars().count(), 160);
        assert!(!shown.contains('\u{FFFD}'), "{shown}");
        assert!(long.starts_with(&shown));
        assert_eq!(review_text(b"tab\there"), "tab here");
    }

    #[test]
    fn review_lists_exact_linear_range_in_parent_order_and_pins_checkout() {
        isolate_git!(review_lists_exact_linear_range_in_parent_order_and_pins_checkout);
        let (_dir, repo) = fixture();
        let root = commit(&repo, &[], "root", 100);
        let first = commit(&repo, &[root], "first\n\nbody", 900);
        let second = commit(&repo, &[first], "second", 200);
        let expected = checkout(&repo, "main", second);
        let CommitRange::Ready(rows) = repo.review_commit_range(root, &expected) else {
            panic!("complete local range");
        };
        assert_eq!(
            rows.iter()
                .map(|r| (r.oid, r.subject.as_str(), r.time))
                .collect::<Vec<_>>(),
            [(first, "first", 900), (second, "second", 200)]
        );
        assert_eq!(
            repo.review_commit_range(second, &expected),
            CommitRange::Ready(vec![])
        );
        assert_eq!(repo.head().unwrap(), expected);
        checkout(&repo, "main", first);
        assert_eq!(
            repo.review_commit_range(root, &expected),
            CommitRange::Stale
        );
        checkout(&repo, "same-tip-different-branch", second);
        assert_eq!(
            repo.review_commit_range(root, &expected),
            CommitRange::Stale
        );
    }

    #[test]
    fn review_refuses_included_merge_but_not_the_anchor_itself() {
        isolate_git!(review_refuses_included_merge_but_not_the_anchor_itself);
        let (_dir, repo) = fixture();
        let root = commit(&repo, &[], "root", 100);
        let side = commit(&repo, &[], "other root", 100);
        let merge = commit(&repo, &[root, side], "merge", 300);
        let end = commit(&repo, &[merge], "end", 400);
        let head = checkout(&repo, "main", end);
        assert_eq!(
            repo.review_commit_range(root, &head),
            CommitRange::ContainsMerge
        );
        let CommitRange::Ready(rows) = repo.review_commit_range(merge, &head) else {
            panic!("the excluded anchor may be a merge");
        };
        assert_eq!(rows[0].oid, end);
        let head = checkout(&repo, "main", root);
        assert_eq!(
            repo.review_commit_range(side, &head),
            CommitRange::NotOnBranch
        );
        let missing = Oid::from_bytes(&[0x54; 20]).unwrap();
        assert_eq!(
            repo.review_commit_range(missing, &head),
            CommitRange::Unavailable
        );
        cli::run(
            repo.workdir(),
            &["update-ref", "--no-deref", "HEAD", &root.to_string()],
        )
        .expect("detached fixture");
        assert_eq!(
            repo.review_commit_range(root, &repo.head().unwrap()),
            CommitRange::NotReady
        );
    }

    #[test]
    fn review_never_returns_incomplete_rows_at_the_limit() {
        isolate_git!(review_never_returns_incomplete_rows_at_the_limit);
        let (_dir, repo) = fixture();
        let root = commit(&repo, &[], "root", 100);
        let mut tip = root;
        for index in 0..COMMIT_REVIEW_LIMIT {
            tip = commit(&repo, &[tip], "row", 200 + i64::try_from(index).unwrap());
        }
        let head = checkout(&repo, "main", tip);
        assert!(
            matches!(repo.review_commit_range(root, &head), CommitRange::Ready(rows) if rows.len() == COMMIT_REVIEW_LIMIT)
        );
        let tip = commit(&repo, &[tip], "one more", 500);
        let head = checkout(&repo, "main", tip);
        assert_eq!(repo.review_commit_range(root, &head), CommitRange::TooLong);
    }

    #[test]
    fn review_does_not_infer_a_range_across_shallow_metadata() {
        isolate_git!(review_does_not_infer_a_range_across_shallow_metadata);
        let (dir, repo) = fixture();
        let root = commit(&repo, &[], "root", 100);
        let tip = commit(&repo, &[root], "tip", 200);
        let head = checkout(&repo, "main", tip);
        std::fs::write(repo.git().path().join("shallow"), format!("{tip}\n")).unwrap();
        let repo = Repo::open(dir.path()).unwrap();
        assert!(repo.git().is_shallow());
        assert_eq!(
            repo.review_commit_range(root, &head),
            CommitRange::Unavailable
        );
    }

    #[test]
    fn review_refuses_an_operation_in_progress() {
        isolate_git!(review_refuses_an_operation_in_progress);
        let (_dir, repo) = fixture();
        let root = commit(&repo, &[], "root", 100);
        let tip = commit(&repo, &[root], "tip", 200);
        let head = checkout(&repo, "main", tip);
        std::fs::write(repo.git().path().join("MERGE_HEAD"), format!("{root}\n")).unwrap();
        assert_eq!(repo.git().state(), RepositoryState::Merge);
        assert_eq!(repo.review_commit_range(root, &head), CommitRange::NotReady);
    }
}
