//! The local, read-only commit range after a chosen commit on the checked-out branch.

use std::collections::{HashMap, HashSet, VecDeque};
use std::ops::RangeInclusive;
use std::path::PathBuf;

use git2::{ErrorCode, ObjectType, Oid, RepositoryState};

use crate::{
    HeadInfo, MissingObjects, PlanRow, PreparedRebasePlan, RebaseMessageDraft,
    RebasePreparationError, Repo, prepare_rebase_plan,
};

/// Maximum complete range presented by the History preview.
pub const COMMIT_REVIEW_LIMIT: usize = 200;

/// Maximum number of UTF-8 bytes in an exact message returned to the editor.
pub const MAX_REVIEW_MESSAGE_BYTES: usize = 32 * 1024;

// Keep the local object read bounded even if most of the object is headers or a signature.
const MAX_REVIEW_COMMIT_OBJECT_BYTES: usize = 256 * 1024;

/// Result of reading one original message without fetching or running Git.
#[derive(Clone, PartialEq, Eq)]
pub enum ReviewMessage {
    /// The exact UTF-8 message, including any terminal newlines.
    Ready(String),
    /// The requested branch or tip no longer matches, or a Git operation started.
    Stale,
    /// Local objects or an incomplete or unsupported range prevent reading the message.
    Unavailable,
    /// The message encoding or contents cannot be preserved in the editor.
    Unsupported,
    /// The selected commit object or its message exceeds the editor's byte budget.
    TooLarge,
    /// The selected ID is not one of the commits after the base.
    NotInRange,
}

impl std::fmt::Debug for ReviewMessage {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str(match self {
            Self::Ready(_) => "Ready(<message>)",
            Self::Stale => "Stale",
            Self::Unavailable => "Unavailable",
            Self::Unsupported => "Unsupported",
            Self::TooLarge => "TooLarge",
            Self::NotInRange => "NotInRange",
        })
    }
}

/// Maximum number of local upstream commits examined for one preview.
const UPSTREAM_REVIEW_LIMIT: usize = 20_000;

/// What the preview verified from the local copy of the upstream, not the server.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ReviewUpstream {
    /// The branch has no configured upstream.
    NotConfigured,
    /// The configured ref or its target could not be read consistently.
    Unavailable,
    /// The local upstream was resolved. Proven ancestors form a prefix of the preview.
    Checked {
        /// The exact local upstream tip observed.
        tip: Oid,
        /// The number of oldest rows proven reachable.
        count: usize,
        /// Whether the remaining rows can be ruled out.
        complete: bool,
    },
}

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

/// Which commits of the checked-out branch an edit covers, and what they go on.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RangeStart {
    /// The commits after this one, which stays.
    After(Oid),
    /// Every commit, the first one included. Refused once a remote-tracking branch has that one.
    Root,
    /// The commits this one (another branch's tip) lacks, put on top of it.
    Onto(Oid),
}

impl From<Oid> for RangeStart {
    fn from(base: Oid) -> Self {
        Self::After(base)
    }
}

/// Only a complete, linear range is shown. Failure states never carry partial rows.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum CommitRange {
    /// Commits after the anchor, oldest first. Empty if the anchor is HEAD.
    Ready(Vec<ReviewCommit>, ReviewUpstream),
    /// Like [`Self::Ready`], for commits that go on another base: the plan rewrites them all,
    /// even one that picks each in its order.
    Moving(Vec<ReviewCommit>, ReviewUpstream),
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
    /// A remote-tracking branch has the repository's first commit, or that could not be ruled out.
    Published,
    /// The branch and the commit it should go on have no history in common.
    Unrelated,
    /// Local objects or the shallow boundary prevent a complete answer.
    Unavailable,
}

impl CommitRange {
    /// The commits, what is known of their upstream, and whether they go on another base; `None`
    /// for a range that cannot be edited.
    #[must_use]
    pub fn loaded(&self) -> Option<(&[ReviewCommit], ReviewUpstream, bool)> {
        match self {
            Self::Ready(rows, upstream) => Some((rows, *upstream, false)),
            Self::Moving(rows, upstream) => Some((rows, *upstream, true)),
            _ => None,
        }
    }
}

/// The existing preview and edited plan to check again against local repository state.
#[derive(Clone, Copy, Debug)]
pub struct RebaseReadinessRequest<'a> {
    /// Which commits the original range covers, and what they go on.
    pub base: RangeStart,
    /// Checkout used to read the original range.
    pub expected: &'a HeadInfo,
    /// The unchanged original commit IDs, oldest first.
    pub pinned_order: &'a [Oid],
    /// The upstream facts shown beside the original range.
    pub pinned_upstream: ReviewUpstream,
    /// Full original IDs and actions in the proposed order.
    pub plan: &'a [PlanRow],
    /// The reviewed drafts destined for exact Reword or Squash targets.
    pub drafts: &'a [RebaseMessageDraft],
}

/// Local facts observed by one read-only check; neither a lock nor consent to run a rebase.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RebaseReadiness {
    /// Canonical path of the worktree checked, not the current GUI tab.
    pub worktree: PathBuf,
    /// Canonical path of this worktree's private Git metadata directory, not the shared one.
    pub git_dir: PathBuf,
    /// Which commits the plan covers, and what they go on.
    pub base: RangeStart,
    /// Exact branch and tip checked against the original preview.
    pub head: HeadInfo,
    /// Checked plan, local upstream facts and edited messages.
    pub prepared: PreparedRebasePlan,
}

/// Why the local facts did not support the edited plan.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RebaseReadinessError {
    /// The preview facts changed, or the directories changed during the check.
    Stale,
    /// The current repository, range or working status could not be checked locally.
    Unavailable,
    /// A partial clone is outside this local-only boundary.
    PartialClone,
    /// There are conflicts, or uncommitted changes a rebase would not stash around itself.
    Dirty,
    /// The pure checks on plan actions, messages or upstream evidence failed.
    Preparation(RebasePreparationError),
}

#[derive(PartialEq, Eq)]
struct ReviewDirectories {
    worktree: PathBuf,
    git_dir: PathBuf,
    worktree_handle: same_file::Handle,
    git_dir_handle: same_file::Handle,
}

impl Repo {
    /// Rechecks the pinned preview, and that a rebase can start over the uncommitted changes,
    /// using local reads only.
    /// The caller owns trust checks; the result reserves neither paths nor refs.
    pub fn review_rebase_readiness(
        &self,
        request: RebaseReadinessRequest<'_>,
    ) -> Result<RebaseReadiness, RebaseReadinessError> {
        let dirs = self.review_directories()?;
        let range = self.read_pinned_rebase_range(&request)?;
        let prepared = prepare_rebase_plan(&range, request.plan, request.drafts)
            .map_err(RebaseReadinessError::Preparation)?;
        let status = self.status(MissingObjects::Fail);
        // Reopen from the original path to catch a changed .git pointer as well as moved refs.
        let reopened = Self::open(&dirs.worktree).map_err(|_error| RebaseReadinessError::Stale)?;
        if reopened.review_directories()? != dirs
            || reopened.read_pinned_rebase_range(&request)? != range
        {
            return Err(RebaseReadinessError::Stale);
        }
        // Untracked files stay where they are: git itself refuses to overwrite one.
        let status = status.map_err(|_error| RebaseReadinessError::Unavailable)?;
        let changed = !status.staged.is_empty()
            || status
                .unstaged
                .iter()
                .any(|f| f.kind != crate::ChangeKind::Untracked);
        if !status.conflicted.is_empty() || (changed && !self.rebase_autostashes()) {
            return Err(RebaseReadinessError::Dirty);
        }
        Ok(RebaseReadiness {
            worktree: dirs.worktree,
            git_dir: dirs.git_dir,
            base: request.base,
            head: request.expected.clone(),
            prepared,
        })
    }

    fn review_directories(&self) -> Result<ReviewDirectories, RebaseReadinessError> {
        let unavailable = |_error| RebaseReadinessError::Unavailable;
        let worktree = self.workdir().canonicalize().map_err(unavailable)?;
        let git_dir = self.git().path().canonicalize().map_err(unavailable)?;
        let worktree_handle = same_file::Handle::from_path(&worktree).map_err(unavailable)?;
        let git_dir_handle = same_file::Handle::from_path(&git_dir).map_err(unavailable)?;
        Ok(ReviewDirectories {
            worktree,
            git_dir,
            worktree_handle,
            git_dir_handle,
        })
    }

    fn read_pinned_rebase_range(
        &self,
        request: &RebaseReadinessRequest<'_>,
    ) -> Result<CommitRange, RebaseReadinessError> {
        if self.is_partial_clone() {
            return Err(RebaseReadinessError::PartialClone);
        }
        let range = self.review_commit_range(request.base, request.expected);
        let pinned = range.loaded().map(|(rows, upstream, _)| {
            upstream == request.pinned_upstream
                && rows
                    .iter()
                    .map(|row| row.oid)
                    .eq(request.pinned_order.iter().copied())
        });
        match (pinned, &range) {
            (Some(true), _) => Ok(range),
            (Some(false), _) | (None, CommitRange::Stale | CommitRange::NotReady) => {
                Err(RebaseReadinessError::Stale)
            }
            (None, _) => Err(RebaseReadinessError::Unavailable),
        }
    }

    /// Reads the original message of one commit in the pinned, complete linear range.
    /// Reads only local commit objects; neither trees, blobs, nor a Git process are needed.
    #[must_use]
    pub fn read_review_message(
        &self,
        base: impl Into<RangeStart>,
        expected: &HeadInfo,
        oid: Oid,
    ) -> ReviewMessage {
        let Ok(tip) = self.check_review_head(expected) else {
            return ReviewMessage::Stale;
        };
        let Ok(base) = self.excluded(base.into(), tip) else {
            return ReviewMessage::Unavailable;
        };
        let result = self.read_message_in_range(base, tip, oid);
        if self.check_review_head(expected) != Ok(tip) {
            return ReviewMessage::Stale;
        }
        result
    }

    /// The commit right before the range, which stays; `None` when the range begins with the
    /// first commit of all.
    pub(crate) fn excluded(&self, start: RangeStart, tip: Oid) -> Result<Option<Oid>, CommitRange> {
        match start {
            RangeStart::After(base) => Ok(Some(base)),
            RangeStart::Root => Ok(None),
            RangeStart::Onto(onto) => match self.git().merge_base(tip, onto) {
                Ok(fork) => Ok(Some(fork)),
                Err(e) if e.code() == ErrorCode::NotFound && !self.git().is_shallow() => {
                    Err(CommitRange::Unrelated)
                }
                Err(_) => Err(CommitRange::Unavailable),
            },
        }
    }

    fn read_message_in_range(&self, base: Option<Oid>, mut tip: Oid, oid: Oid) -> ReviewMessage {
        let git = self.git();
        if base != Some(tip) && git.is_shallow() {
            return ReviewMessage::Unavailable;
        }
        let Ok(odb) = git.odb() else {
            return ReviewMessage::Unavailable;
        };
        if base.is_some_and(|base| !matches!(odb.read_header(base), Ok((_, ObjectType::Commit)))) {
            return ReviewMessage::Unavailable;
        }
        let mut selected_size = None;
        // The first commit of all was read: nothing is left before it.
        let mut ended = false;
        for visited in 0..=COMMIT_REVIEW_LIMIT {
            if ended || base == Some(tip) {
                let Some(size) = selected_size else {
                    return ReviewMessage::NotInRange;
                };
                let Ok(object) = odb.read(oid) else {
                    return ReviewMessage::Unavailable;
                };
                if object.kind() != ObjectType::Commit || object.data().len() != size {
                    return ReviewMessage::Unavailable;
                }
                return exact_commit_message(object.data());
            }
            if visited == COMMIT_REVIEW_LIMIT {
                break;
            }
            let Ok((size, ObjectType::Commit)) = odb.read_header(tip) else {
                return ReviewMessage::Unavailable;
            };
            if size > MAX_REVIEW_COMMIT_OBJECT_BYTES {
                return if tip == oid {
                    ReviewMessage::TooLarge
                } else {
                    ReviewMessage::Unavailable
                };
            }
            let Ok(commit) = git.find_commit(tip) else {
                return ReviewMessage::Unavailable;
            };
            ended = commit.parent_count() == 0 && base.is_none();
            if commit.parent_count() != 1 && !ended {
                return ReviewMessage::Unavailable;
            }
            if tip == oid {
                selected_size = Some(size);
            }
            if ended {
                continue;
            }
            let Ok(parent) = commit.parent_id(0) else {
                return ReviewMessage::Unavailable;
            };
            tip = parent;
        }
        ReviewMessage::Unavailable
    }

    /// Review the local linear range that `start` names, pinned to the caller's checked-out branch.
    /// Does not use an object download path or start a Git process.
    pub fn review_commit_range(
        &self,
        start: impl Into<RangeStart>,
        expected: &HeadInfo,
    ) -> CommitRange {
        let start = start.into();
        let tip = match self.check_review_head(expected) {
            Ok(tip) => tip,
            Err(outcome) => return outcome,
        };
        let outcome = self.read_range_from(start, tip, expected);
        // Never return rows collected from a checkout that visibly changed during the read.
        self.check_review_head(expected)
            .map_or_else(|e| e, |_| outcome)
    }

    fn read_range_from(&self, start: RangeStart, tip: Oid, expected: &HeadInfo) -> CommitRange {
        let base = match self.excluded(start, tip) {
            Ok(base) => base,
            Err(outcome) => return outcome,
        };
        let rows = match self.read_review_range(base, tip) {
            CommitRange::Ready(rows, _) if !rows.is_empty() => rows,
            other => return other,
        };
        if start == RangeStart::Root && rows.first().is_none_or(|row| self.on_a_remote(row.oid)) {
            return CommitRange::Published;
        }
        let upstream = self.review_upstream(expected, base, &rows);
        match start {
            // Already on it: only the plan itself can change something.
            RangeStart::Onto(onto) if base != Some(onto) => CommitRange::Moving(rows, upstream),
            _ => CommitRange::Ready(rows, upstream),
        }
    }

    /// Whether a remote-tracking branch has `first`, the repository's first commit. True also
    /// when the walk is too long to say.
    fn on_a_remote(&self, first: Oid) -> bool {
        let walk = || -> crate::Result<bool> {
            let mut walk = self.git().revwalk()?;
            crate::repo::push_refs(self.git(), &mut walk, &["refs/remotes/*"])?;
            for (visited, oid) in walk.enumerate() {
                if oid? == first || visited >= UPSTREAM_REVIEW_LIMIT {
                    return Ok(true);
                }
            }
            Ok(false)
        };
        walk().unwrap_or(true)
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

    fn review_upstream(
        &self,
        head: &HeadInfo,
        base: Option<Oid>,
        rows: &[ReviewCommit],
    ) -> ReviewUpstream {
        let git = self.git();
        let resolve = || {
            let branch = head.branch.as_deref().ok_or(ReviewUpstream::Unavailable)?;
            let config = git.config().map_err(|_error| ReviewUpstream::Unavailable)?;
            let has_entry = |key| match config.get_entry(&format!("branch.{branch}.{key}")) {
                Ok(_) => Ok(true),
                Err(e) if e.code() == ErrorCode::NotFound => Ok(false),
                Err(_) => Err(ReviewUpstream::Unavailable),
            };
            match (has_entry("remote")?, has_entry("merge")?) {
                (false, false) => return Err(ReviewUpstream::NotConfigured),
                (true, true) => {}
                _ => return Err(ReviewUpstream::Unavailable),
            }
            let name = git
                .branch_upstream_name(&format!("refs/heads/{branch}"))
                .map_err(|_error| ReviewUpstream::Unavailable)?;
            let name = name
                .as_str()
                .map_err(|_error| ReviewUpstream::Unavailable)?;
            let tip = git
                .find_reference(name)
                .and_then(|reference| reference.peel_to_commit())
                .map_err(|_error| ReviewUpstream::Unavailable)?
                .id();
            Ok((name.to_owned(), tip))
        };
        let (name, tip) = match resolve() {
            Ok(resolved) => resolved,
            Err(state) => return state,
        };
        let (count, complete) = walk_review_upstream(git, tip, base, rows, UPSTREAM_REVIEW_LIMIT);
        if resolve() != Ok((name, tip)) {
            return ReviewUpstream::Unavailable;
        }
        ReviewUpstream::Checked {
            tip,
            count,
            complete,
        }
    }

    fn read_review_range(&self, base: Option<Oid>, mut tip: Oid) -> CommitRange {
        let git = self.git();
        if (base != Some(tip) && git.is_shallow())
            || base.is_some_and(|base| git.find_commit(base).is_err())
        {
            return CommitRange::Unavailable;
        }
        let mut rows = Vec::new();
        // The first commit of all is in the rows: nothing is left before it.
        let mut ended = false;
        loop {
            if ended || base == Some(tip) {
                rows.reverse();
                return CommitRange::Ready(rows, ReviewUpstream::NotConfigured);
            }
            if rows.len() == COMMIT_REVIEW_LIMIT {
                return CommitRange::TooLong;
            }
            let Ok(commit) = git.find_commit(tip) else {
                return CommitRange::Unavailable;
            };
            match commit.parent_count() {
                0 if base.is_none() => ended = true,
                0 => return CommitRange::NotOnBranch,
                1 => {}
                _ => return CommitRange::ContainsMerge,
            }
            let parent = match commit.parent_id(0) {
                Ok(parent) => parent,
                Err(_) if ended => tip,
                Err(_) => return CommitRange::Unavailable,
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

fn exact_commit_message(object: &[u8]) -> ReviewMessage {
    const MESSAGE_SEPARATOR: &[u8] = b"\n\n";
    let Some(separator) = object
        .windows(MESSAGE_SEPARATOR.len())
        .position(|bytes| bytes == MESSAGE_SEPARATOR)
    else {
        return ReviewMessage::Unsupported;
    };
    let (headers, rest) = object.split_at(separator);
    let message = rest.strip_prefix(MESSAGE_SEPARATOR).unwrap_or_default();
    if message.len() > MAX_REVIEW_MESSAGE_BYTES {
        return ReviewMessage::TooLarge;
    }
    let mut encodings = headers
        .split(|&byte| byte == b'\n')
        .filter_map(|line| line.strip_prefix(b"encoding "));
    if encodings
        .next()
        .is_some_and(|name| !name.eq_ignore_ascii_case(b"UTF-8") || encodings.next().is_some())
    {
        return ReviewMessage::Unsupported;
    }
    let Ok(text) = std::str::from_utf8(message) else {
        return ReviewMessage::Unsupported;
    };
    if !supports_review_message_text(text) {
        return ReviewMessage::Unsupported;
    }
    ReviewMessage::Ready(text.to_owned())
}

/// The invisible characters that set or override the direction of text, as code points: Arabic
/// letter mark, the two direction marks, the embeddings and overrides, and the isolates.
const BIDI_CONTROLS: [RangeInclusive<u32>; 4] = [
    0x061c..=0x061c,
    0x200e..=0x200f,
    0x202a..=0x202e,
    0x2066..=0x2069,
];

/// Whether the offline message editor can represent the text without changing its characters.
/// Newlines and tabs are allowed. Other control characters and explicit bidi controls are not.
#[must_use]
pub fn supports_review_message_text(text: &str) -> bool {
    !text.chars().any(|ch| {
        (ch.is_control() && !matches!(ch, '\n' | '\t'))
            || BIDI_CONTROLS
                .iter()
                .any(|range| range.contains(&u32::from(ch)))
    })
}

/// Walk all upstream parents. A row proves every earlier row in this linear preview,
/// so stop walking a path when it reaches either a row or the excluded base.
fn walk_review_upstream(
    git: &git2::Repository,
    tip: Oid,
    base: Option<Oid>,
    rows: &[ReviewCommit],
    limit: usize,
) -> (usize, bool) {
    let mut queue = VecDeque::from([tip]);
    let mut seen = HashSet::from([tip]);
    let slots: HashMap<_, _> = rows
        .iter()
        .enumerate()
        .map(|(index, row)| (row.oid, index + 1))
        .collect();
    let mut count = 0;
    let mut complete = true;
    while let Some(oid) = queue.pop_front() {
        if let Some(&matched) = slots.get(&oid) {
            count = count.max(matched);
            if count == rows.len() {
                return (count, true);
            }
        } else if Some(oid) != base {
            let Ok(commit) = git.find_commit(oid) else {
                complete = false;
                continue;
            };
            for parent in commit.parent_ids() {
                if seen.contains(&parent) {
                    continue;
                }
                if seen.len() >= limit {
                    complete = false;
                    break;
                }
                seen.insert(parent);
                queue.push_back(parent);
            }
        }
    }
    (count, complete)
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
    fn rebase_readiness_pins_the_checkout_and_refuses_changes_it_cannot_stash() {
        isolate_git!(rebase_readiness_pins_the_checkout_and_refuses_changes_it_cannot_stash);
        let (_dir, repo) = fixture();
        let base = commit(&repo, &[], "base", 100);
        let first = commit(&repo, &[base], "first", 200);
        let tip = commit(&repo, &[first], "tip", 300);
        let head = checkout(&repo, "main", tip);
        let plan = [
            PlanRow {
                oid: first,
                action: crate::PlanAction::Pick,
            },
            PlanRow {
                oid: tip,
                action: crate::PlanAction::Drop,
            },
        ];
        let check = || {
            repo.review_rebase_readiness(RebaseReadinessRequest {
                base: base.into(),
                expected: &head,
                pinned_order: &[first, tip],
                pinned_upstream: ReviewUpstream::NotConfigured,
                plan: &plan,
                drafts: &[],
            })
        };
        let ready = check().expect("clean, pinned worktree");
        assert_eq!(ready.worktree, repo.workdir().canonicalize().unwrap());
        assert_eq!(ready.git_dir, repo.git().path().canonicalize().unwrap());
        assert_eq!(ready.head, head);
        assert_eq!(ready.base, RangeStart::After(base));
        assert_eq!(ready.prepared.summary().drops, 1);
        assert_eq!(repo.head().unwrap(), head);
        // An untracked file is left alone by a rebase, and a tracked change is stashed around it
        // unless autostash is off.
        std::fs::write(repo.workdir().join("untracked.txt"), "local fixture").unwrap();
        let _ = check().expect("an untracked file does not stop a rebase");
        cli::run(repo.workdir(), &["add", "untracked.txt"]).expect("stage");
        let _ = check().expect("autostash is on");
        cli::run(repo.workdir(), &["config", "rebase.autoStash", "false"]).expect("config");
        assert_eq!(check(), Err(RebaseReadinessError::Dirty));
    }

    #[test]
    fn rebase_readiness_refuses_upstream_or_checkout_changes() {
        isolate_git!(rebase_readiness_refuses_upstream_or_checkout_changes);
        let (_dir, repo) = fixture();
        let base = commit(&repo, &[], "base", 100);
        let first = commit(&repo, &[base], "first", 200);
        let tip = commit(&repo, &[first], "tip", 300);
        let head = checkout(&repo, "main", tip);
        for (key, value) in [
            ("branch.main.remote", "."),
            ("branch.main.merge", "refs/heads/shared"),
        ] {
            cli::run(repo.workdir(), &["config", key, value]).expect("upstream config");
        }
        let upstream = |oid: Oid| {
            cli::run(
                repo.workdir(),
                &["update-ref", "refs/heads/shared", &oid.to_string()],
            )
            .expect("fixture upstream");
        };
        upstream(first);
        let CommitRange::Ready(_, pinned_upstream) = repo.review_commit_range(base, &head) else {
            panic!("expected complete range");
        };
        let plan = [
            PlanRow {
                oid: first,
                action: crate::PlanAction::Drop,
            },
            PlanRow {
                oid: tip,
                action: crate::PlanAction::Pick,
            },
        ];
        let check = || {
            repo.review_rebase_readiness(RebaseReadinessRequest {
                base: base.into(),
                expected: &head,
                pinned_order: &[first, tip],
                pinned_upstream,
                plan: &plan,
                drafts: &[],
            })
        };
        let _ = check().expect("pinned upstream and checkout");
        upstream(tip);
        assert_eq!(check(), Err(RebaseReadinessError::Stale));
        upstream(first);
        let _ = checkout(&repo, "another", tip);
        assert_eq!(check(), Err(RebaseReadinessError::Stale));
    }

    #[test]
    fn review_message_keeps_exact_text_and_rejects_unsupported_bytes() {
        isolate_git!(review_message_keeps_exact_text_and_rejects_unsupported_bytes);
        assert_eq!(
            exact_commit_message(
                "tree fixture\nencoding utf-8\n\nSubject\n\n\tBody 日本語\n\n".as_bytes()
            ),
            ReviewMessage::Ready("Subject\n\n\tBody 日本語\n\n".to_owned())
        );
        for object in [
            &b"tree fixture\nno separator"[..],
            &b"encoding ISO-8859-1\n\ntext"[..],
            &b"encoding UTF-8\nencoding UTF-8\n\ntext"[..],
            &b"tree fixture\n\n\xff"[..],
            &b"tree fixture\n\ntext\r\n"[..],
            &b"tree fixture\n\ntext\0"[..],
            "tree fixture\n\ntext\u{202e}".as_bytes(),
        ] {
            assert_eq!(exact_commit_message(object), ReviewMessage::Unsupported);
        }
        let mut object = b"tree fixture\n\n".to_vec();
        object.extend(std::iter::repeat_n(b'x', MAX_REVIEW_MESSAGE_BYTES));
        assert!(matches!(
            exact_commit_message(&object),
            ReviewMessage::Ready(_)
        ));
        object.push(b'x');
        assert_eq!(exact_commit_message(&object), ReviewMessage::TooLarge);
    }

    #[test]
    fn a_review_message_belongs_to_its_complete_range_and_pinned_head() {
        isolate_git!(a_review_message_belongs_to_its_complete_range_and_pinned_head);
        let (_dir, repo) = fixture();
        let base = commit(&repo, &[], "base", 100);
        let selected = commit(&repo, &[base], "subject\n\nbody", 200);
        let tip = commit(&repo, &[selected], "tip", 300);
        let other = commit(&repo, &[base], "other", 400);
        let head = checkout(&repo, "main", tip);
        assert_eq!(
            repo.read_review_message(base, &head, selected),
            ReviewMessage::Ready("subject\n\nbody\n".to_owned())
        );
        for oid in [base, other] {
            assert_eq!(
                repo.read_review_message(base, &head, oid),
                ReviewMessage::NotInRange
            );
        }
        assert_eq!(
            repo.read_review_message(other, &head, selected),
            ReviewMessage::Unavailable
        );
        let _ = checkout(&repo, "another", tip);
        assert_eq!(
            repo.read_review_message(base, &head, selected),
            ReviewMessage::Stale
        );
    }

    /// The first commit is in the range only when asked for from the root, and only while no
    /// remote-tracking branch has it.
    #[test]
    fn the_first_commit_is_offered_until_it_is_published() {
        isolate_git!(the_first_commit_is_offered_until_it_is_published);
        let (_dir, repo) = fixture();
        let first = commit(&repo, &[], "first", 100);
        let tip = commit(&repo, &[first], "tip", 200);
        let head = checkout(&repo, "main", tip);
        let CommitRange::Ready(rows, ReviewUpstream::NotConfigured) =
            repo.review_commit_range(RangeStart::Root, &head)
        else {
            panic!("the whole branch");
        };
        assert_eq!(
            rows.iter().map(|row| row.oid).collect::<Vec<_>>(),
            [first, tip]
        );
        for oid in [first, tip] {
            assert!(matches!(
                repo.read_review_message(RangeStart::Root, &head, oid),
                ReviewMessage::Ready(_)
            ));
        }
        assert_eq!(
            repo.read_review_message(RangeStart::Root, &head, Oid::ZERO_SHA1),
            ReviewMessage::NotInRange
        );
        // Another branch was pushed: it holds the first commit too.
        let topic = commit(&repo, &[first], "topic", 300);
        cli::run(
            repo.workdir(),
            &[
                "update-ref",
                "refs/remotes/origin/topic",
                &topic.to_string(),
            ],
        )
        .expect("remote branch");
        assert_eq!(
            repo.review_commit_range(RangeStart::Root, &head),
            CommitRange::Published
        );
        assert!(matches!(
            repo.review_commit_range(first, &head),
            CommitRange::Ready(..)
        ));
    }

    /// The commits another branch lacks, and whether they would move.
    #[test]
    fn the_range_onto_a_branch_is_what_that_branch_lacks() {
        isolate_git!(the_range_onto_a_branch_is_what_that_branch_lacks);
        let (_dir, repo) = fixture();
        let base = commit(&repo, &[], "base", 100);
        let mine = commit(&repo, &[base], "mine", 200);
        let theirs = commit(&repo, &[base], "theirs", 300);
        let elsewhere = commit(&repo, &[], "elsewhere", 400);
        let head = checkout(&repo, "main", mine);
        let onto = |oid| repo.review_commit_range(RangeStart::Onto(oid), &head);
        let CommitRange::Moving(rows, _) = onto(theirs) else {
            panic!("one commit moves");
        };
        assert_eq!(rows.iter().map(|row| row.oid).collect::<Vec<_>>(), [mine]);
        assert!(matches!(
            repo.read_review_message(RangeStart::Onto(theirs), &head, mine),
            ReviewMessage::Ready(_)
        ));
        let CommitRange::Ready(rows, _) = onto(base) else {
            panic!("already on it");
        };
        assert_eq!(rows.len(), 1);
        assert_eq!(
            onto(mine),
            CommitRange::Ready(Vec::new(), ReviewUpstream::NotConfigured)
        );
        assert_eq!(onto(elsewhere), CommitRange::Unrelated);
        assert_eq!(onto(Oid::ZERO_SHA1), CommitRange::Unavailable);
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
        let CommitRange::Ready(rows, _) = repo.review_commit_range(root, &expected) else {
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
            CommitRange::Ready(vec![], ReviewUpstream::NotConfigured)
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
    fn review_marks_upstream_ancestors_including_a_merge_side() {
        isolate_git!(review_marks_upstream_ancestors_including_a_merge_side);
        let (_dir, repo) = fixture();
        let root = commit(&repo, &[], "root", 100);
        let first = commit(&repo, &[root], "first", 200);
        let last = commit(&repo, &[first], "second", 300);
        let unrelated = commit(&repo, &[root], "second", 300);
        let upstream = commit(&repo, &[unrelated, first], "upstream merge", 400);
        let head = checkout(&repo, "main", last);
        assert!(matches!(
            repo.review_commit_range(root, &head),
            CommitRange::Ready(_, ReviewUpstream::NotConfigured)
        ));

        let git = |args: &[&str]| cli::run(repo.workdir(), args).expect("fixture Git");
        git(&["config", "branch.main.remote", "."]);
        assert!(matches!(
            repo.review_commit_range(root, &head),
            CommitRange::Ready(_, ReviewUpstream::Unavailable)
        ));
        git(&["config", "branch.main.merge", "refs/heads/shared"]);
        assert!(matches!(
            repo.review_commit_range(root, &head),
            CommitRange::Ready(_, ReviewUpstream::Unavailable)
        ));

        for (tip, expected) in [(upstream, 1), (last, 2), (unrelated, 0)] {
            git(&["update-ref", "refs/heads/shared", &tip.to_string()]);
            let CommitRange::Ready(rows, actual) = repo.review_commit_range(root, &head) else {
                panic!("linear fixture");
            };
            assert_eq!(
                actual,
                ReviewUpstream::Checked {
                    tip,
                    count: expected,
                    complete: true
                }
            );
            for (index, row) in rows.iter().enumerate() {
                let status = cli::output_within(
                    cli::command(Some(repo.workdir())),
                    &[
                        "merge-base",
                        "--is-ancestor",
                        &row.oid.to_string(),
                        &tip.to_string(),
                    ],
                    std::time::Duration::from_secs(10),
                )
                .expect("Git ancestry oracle");
                assert_eq!(status.code, Some(i32::from(index >= expected)));
            }
        }
        assert_eq!(repo.head().unwrap(), head);
    }

    #[test]
    fn bounded_upstream_walk_keeps_only_proven_ancestors() {
        isolate_git!(bounded_upstream_walk_keeps_only_proven_ancestors);
        let (_dir, repo) = fixture();
        let root = commit(&repo, &[], "root", 100);
        let first = commit(&repo, &[root], "first", 200);
        let last = commit(&repo, &[first], "last", 300);
        let side = commit(&repo, &[root], "side", 400);
        let shared = commit(&repo, &[first, side], "shared", 500);
        let head = checkout(&repo, "main", last);
        let CommitRange::Ready(rows, _) = repo.review_commit_range(root, &head) else {
            panic!("linear fixture");
        };
        assert_eq!(
            walk_review_upstream(repo.git(), shared, Some(root), &rows, 2),
            (1, false)
        );
        assert_eq!(
            walk_review_upstream(repo.git(), shared, Some(root), &rows, 4),
            (1, true)
        );
        assert_eq!(
            walk_review_upstream(repo.git(), last, Some(root), &rows, 1),
            (2, true)
        );
    }

    #[test]
    fn missing_upstream_parent_does_not_make_unchecked_rows_local_only() {
        isolate_git!(missing_upstream_parent_does_not_make_unchecked_rows_local_only);
        let (_dir, repo) = fixture();
        let root = commit(&repo, &[], "root", 100);
        let first = commit(&repo, &[root], "first", 200);
        let last = commit(&repo, &[first], "last", 300);
        let absent = commit(&repo, &[last], "unavailable parent", 400);
        let shared = commit(&repo, &[first, absent], "upstream merge", 500);
        let head = checkout(&repo, "main", last);
        let git = |args: &[&str]| cli::run(repo.workdir(), args).expect("fixture Git");
        git(&["remote", "add", "origin", "no-fetch-fixture"]);
        git(&[
            "update-ref",
            "refs/remotes/origin/main",
            &shared.to_string(),
        ]);
        git(&["config", "branch.main.remote", "origin"]);
        git(&["config", "branch.main.merge", "refs/heads/main"]);
        let id = absent.to_string();
        let (directory, file) = id.split_at_checked(2).expect("hex commit ID");
        let object = repo.git().path().join("objects").join(directory).join(file);
        std::fs::remove_file(object).expect("remove loose fixture object");
        let repo = Repo::open(repo.workdir()).expect("reopen fixture");
        let CommitRange::Ready(_, actual) = repo.review_commit_range(root, &head) else {
            panic!("local range is complete");
        };
        assert_eq!(
            actual,
            ReviewUpstream::Checked {
                tip: shared,
                count: 1,
                complete: false
            }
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
        let CommitRange::Ready(rows, _) = repo.review_commit_range(merge, &head) else {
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
            matches!(repo.review_commit_range(root, &head), CommitRange::Ready(rows, _) if rows.len() == COMMIT_REVIEW_LIMIT)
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
