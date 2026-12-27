//! Observes and advances Git's ordinary checkout bisect, with a stale-candidate check.

use std::collections::HashMap;
use std::fs::{self, File};
use std::io::{self, Read};
use std::path::PathBuf;
use std::time::Duration;

use sha2::{Digest, Sha256};

use crate::{Error, HeadInfo, Oid, Repo, Result, SHA1_HEX_LEN, SHA256_HEX_LEN, cli};

/// Bounds a read of the replayable log; the log is never executed or shown.
const LOG_BYTES: usize = 64 * 1024;
const START_BYTES: u64 = 4096;
const SHA256_BYTES: usize = 32;
const READ_LIMIT: Duration = Duration::from_secs(3);
const PROGRESS_LIMIT: Duration = Duration::from_millis(600);
const PATH_LIST_BYTES: u64 = 64;
const PROGRESS_BYTES: usize = 1024;

/// A checked-out candidate observed in this worktree and bisect log.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BisectCandidate {
    /// Commit Git expects the user to test.
    pub oid: Oid,
    worktree: PathBuf,
    gitdir: PathBuf,
    log: [u8; SHA256_BYTES],
}

/// An ordinary bisect session at the checkout the user saw.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BisectReset {
    /// The checkout currently in use, not the checkout to return to.
    pub head: HeadInfo,
    worktree: PathBuf,
    gitdir: PathBuf,
    log: [u8; SHA256_BYTES],
    start: [u8; SHA256_BYTES],
}

/// The trusted worker's bisect actions and result for the current checkout.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BisectSnapshot {
    /// Ends this session and leaves the return checkout to Git.
    pub reset: BisectReset,
    /// Current candidate or definite result, when Git identified one.
    pub view: Option<BisectView>,
    /// Known bad commit, if Git is waiting for the first good commit.
    pub waiting_for_good: Option<Oid>,
    /// The last logged mark per commit, including the start bounds.
    pub marks: HashMap<Oid, BisectMark>,
    /// Git can reproduce progress for this ordinary candidate without path filtering or skips.
    pub can_estimate: bool,
}

/// Git's remaining-revisions count and rough estimate after testing the current candidate.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct BisectProgress {
    /// Remaining revisions after the current candidate, if it is good.
    pub revisions: u64,
    /// Git's approximate remaining steps.
    pub steps: u64,
}

impl BisectProgress {
    /// The text shown in the bisect banner.
    pub fn label(self) -> String {
        let revisions = if self.revisions == 1 {
            "revision"
        } else {
            "revisions"
        };
        let steps = if self.steps == 1 { "step" } else { "steps" };
        format!(
            "{} {revisions} left after this (about {} {steps}).",
            self.revisions, self.steps
        )
    }
}

/// What Git reported for a supported checkout bisect.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum BisectView {
    /// Git is waiting for a mark on this checkout.
    Candidate(BisectCandidate),
    /// Git finished with this first bad commit.
    FirstBad(BisectResult),
}

/// The commit Git identified as first bad.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BisectResult {
    /// Commit Git identified, even if its object is not local.
    pub oid: Oid,
    /// Its subject, when available locally.
    pub subject: Option<String>,
    /// Its author, when available locally.
    pub author: Option<String>,
}

/// How the checked-out candidate behaved.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BisectMark {
    /// The bug is absent.
    Good,
    /// The bug is present.
    Bad,
    /// This commit could not be tested.
    Skip,
}

impl BisectMark {
    fn verb(self) -> &'static str {
        match self {
            Self::Good => "good",
            Self::Bad => "bad",
            Self::Skip => "skip",
        }
    }
}

pub(crate) fn ensure_trusted(allowed: &impl Fn() -> bool) -> Result<()> {
    if allowed() {
        Ok(())
    } else {
        Err(Error::Invalid(
            "Trust this worktree before running Git for a bisect.".into(),
        ))
    }
}

impl Repo {
    /// Offers a mark only for Git's detached, checked-out candidate, in trusted repositories.
    ///
    /// The caller checks trust before invoking this Git read. Unknown log formats, no-checkout
    /// mode, custom terms, a completed bisect and sessions waiting for a good commit have no offer.
    pub fn bisect_candidate(&self, allowed: &impl Fn() -> bool) -> Result<Option<BisectCandidate>> {
        Ok(match self.bisect_view(allowed)? {
            Some(BisectView::Candidate(candidate)) => Some(candidate),
            _ => None,
        })
    }

    /// Reads the checked-out candidate or first bad commit of a trusted checkout bisect.
    pub fn bisect_view(&self, allowed: &impl Fn() -> bool) -> Result<Option<BisectView>> {
        Ok(self
            .bisect_snapshot(allowed)?
            .and_then(|snapshot| snapshot.view))
    }

    /// Reads a supported checkout bisect, including one waiting for a good or bad commit.
    pub fn bisect_snapshot(&self, allowed: &impl Fn() -> bool) -> Result<Option<BisectSnapshot>> {
        let Some(log) = self.read_bisect_log(allowed)? else {
            return Ok(None);
        };
        let text = String::from_utf8_lossy(&log);
        let Some(last) = ordinary_checkout_log(&text) else {
            return Ok(None);
        };
        let head = self.head()?;
        let checksum = Sha256::digest(&log).into();
        if head.oid.is_none() || self.resolve_bisect_ref("BISECT_HEAD", allowed)?.is_some() {
            return Ok(None);
        }
        let Some(start) = self.bisect_start_checksum(allowed)? else {
            return Ok(None);
        };
        let view = self.bisect_view_for(last, &head, checksum, allowed)?;
        // Read the refs, not the log's status line: Git translates that line, and its wording
        // differs between versions. A known bad commit with no good one is that state.
        let waiting_for_good = if view.is_none() && !self.has_bisect_good(allowed)? {
            self.resolve_bisect_ref("refs/bisect/bad", allowed)?
        } else {
            None
        };
        let can_estimate = matches!(view, Some(BisectView::Candidate(_)))
            && !text.lines().any(|line| line.starts_with("# skip: ["))
            && !self.is_partial_clone()
            && self.has_unrestricted_bisect_paths(allowed);
        if self.git().state() != git2::RepositoryState::Bisect || self.head()? != head {
            return Ok(None);
        }
        Ok(Some(BisectSnapshot {
            reset: BisectReset {
                head,
                worktree: self.workdir().to_path_buf(),
                gitdir: self.git().path().to_path_buf(),
                log: checksum,
                start,
            },
            view,
            waiting_for_good,
            marks: logged_marks(&text),
            can_estimate,
        }))
    }

    fn bisect_start_checksum(
        &self,
        allowed: &impl Fn() -> bool,
    ) -> Result<Option<[u8; SHA256_BYTES]>> {
        // Two sessions can share HEAD and the same log but return to different branches.
        Ok(self
            .bisect_state_file("BISECT_START", START_BYTES, allowed)?
            .filter(|bytes| !bytes.is_empty())
            .map(|bytes| Sha256::digest(bytes).into()))
    }

    fn has_unrestricted_bisect_paths(&self, allowed: &impl Fn() -> bool) -> bool {
        self.bisect_state_file("BISECT_NAMES", PATH_LIST_BYTES, allowed)
            .is_ok_and(|paths| paths.is_some_and(|paths| paths.iter().all(u8::is_ascii_whitespace)))
    }

    fn bisect_state_file(
        &self,
        name: &str,
        limit: u64,
        allowed: &impl Fn() -> bool,
    ) -> Result<Option<Vec<u8>>> {
        // Git keeps these files in the per-worktree Git directory, not the shared refs.
        ensure_trusted(allowed)?;
        let path = self.git().path().join(name);
        let metadata = match fs::symlink_metadata(&path) {
            Ok(metadata) => metadata,
            Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(None),
            Err(error) => return Err(error.into()),
        };
        if !metadata.is_file() || metadata.len() > limit {
            return Ok(None);
        }
        let file = File::open(path)?;
        if !file.metadata()?.is_file() {
            return Ok(None);
        }
        let mut bytes = Vec::new();
        file.take(limit + 1).read_to_end(&mut bytes)?;
        Ok(u64::try_from(bytes.len())
            .is_ok_and(|len| len <= limit)
            .then_some(bytes))
    }

    /// Computes the count only when this repository's Git chooses the same current candidate.
    /// No paths or skipped revisions are allowed, and this read cannot fetch missing objects.
    pub fn bisect_progress(
        &self,
        seen: &BisectSnapshot,
        allowed: &impl Fn() -> bool,
    ) -> Result<Option<BisectProgress>> {
        let Some(BisectView::Candidate(candidate)) =
            seen.view.as_ref().filter(|_| seen.can_estimate)
        else {
            return Ok(None);
        };
        if candidate.worktree != self.workdir()
            || candidate.gitdir != self.git().path()
            || self.head()? != seen.reset.head
            || !self.has_unrestricted_bisect_paths(allowed)
        {
            return Ok(None);
        }
        let args = [
            "--no-lazy-fetch",
            "rev-list",
            "--bisect",
            "--bisect-vars",
            "--",
        ];
        ensure_trusted(allowed)?;
        let out = cli::output_bounded(self.workdir(), &args, PROGRESS_LIMIT, PROGRESS_BYTES)?;
        if out.code != Some(0) || !out.stderr.is_empty() {
            return Ok(None);
        }
        let text = String::from_utf8_lossy(&out.stdout);
        let Some(progress) = parse_bisect_vars(&text, candidate.oid) else {
            return Ok(None);
        };
        // Refuse a stale count if the checkout or the bisect changed during the walk.
        if self.head()? != seen.reset.head
            || self
                .read_bisect_log(allowed)?
                .is_none_or(|log| <[u8; SHA256_BYTES]>::from(Sha256::digest(log)) != seen.reset.log)
        {
            return Ok(None);
        }
        Ok(Some(progress))
    }

    fn read_bisect_log(&self, allowed: &impl Fn() -> bool) -> Result<Option<Vec<u8>>> {
        if self.git().state() != git2::RepositoryState::Bisect {
            return Ok(None);
        }
        let args = ["bisect", "log"];
        ensure_trusted(allowed)?;
        let log = cli::output_bounded(self.workdir(), &args, READ_LIMIT, LOG_BYTES)?;
        if log.code != Some(0) {
            return Err(log.error(&args));
        }
        Ok(Some(log.stdout))
    }

    fn bisect_view_for(
        &self,
        last: &str,
        head: &HeadInfo,
        log: [u8; SHA256_BYTES],
        allowed: &impl Fn() -> bool,
    ) -> Result<Option<BisectView>> {
        if let Some(oid) = first_bad_id(last) {
            if self.resolve_bisect_ref("refs/bisect/bad", allowed)? != Some(oid) {
                return Ok(None);
            }
            let commit = self.git().find_commit(oid).ok();
            return Ok(Some(BisectView::FirstBad(BisectResult {
                oid,
                subject: commit
                    .as_ref()
                    .and_then(|c| c.summary_bytes())
                    .map(|text| String::from_utf8_lossy(text).into_owned()),
                author: commit
                    .as_ref()
                    .map(|c| String::from_utf8_lossy(c.author().name_bytes()).into_owned()),
            })));
        }
        if ![
            "git bisect start ",
            "git bisect good ",
            "git bisect bad ",
            "git bisect skip ",
        ]
        .iter()
        .any(|prefix| last.starts_with(prefix))
        {
            return Ok(None);
        }
        let Some(oid) = head.oid.filter(|_| head.detached) else {
            return Ok(None);
        };

        // Git keeps BISECT_EXPECTED_REV for its current candidate. Do not use the shared ref DB
        // or the real HEAD alone: an external checkout can leave a bisect open at another commit.
        let full = self.resolve_bisect_ref("BISECT_EXPECTED_REV", allowed)?;
        if full != Some(oid) {
            return Ok(None);
        }
        Ok(Some(BisectView::Candidate(BisectCandidate {
            oid,
            worktree: self.workdir().to_path_buf(),
            gitdir: self.git().path().to_path_buf(),
            log,
        })))
    }

    /// Whether this worktree's bisect has a commit marked good (`refs/bisect/good-*`).
    fn has_bisect_good(&self, allowed: &impl Fn() -> bool) -> Result<bool> {
        let args = [
            "for-each-ref",
            "--count=1",
            "--format=%(refname)",
            "refs/bisect/good-*",
        ];
        ensure_trusted(allowed)?;
        let output = cli::output_bounded(self.workdir(), &args, READ_LIMIT, LOG_BYTES)?;
        if output.code != Some(0) {
            return Err(output.error(&args));
        }
        Ok(!output.stdout.iter().all(u8::is_ascii_whitespace))
    }

    fn resolve_bisect_ref(&self, name: &str, allowed: &impl Fn() -> bool) -> Result<Option<Oid>> {
        let symbolic = [
            "rev-parse",
            "--verify",
            "--quiet",
            "--symbolic-full-name",
            name,
        ];
        ensure_trusted(allowed)?;
        let full = cli::output_bounded(self.workdir(), &symbolic, READ_LIMIT, LOG_BYTES)?;
        if full.code == Some(1) {
            return Ok(None);
        }
        if full.code != Some(0) {
            return Err(full.error(&symbolic));
        }
        // A branch or tag with the same spelling is not the worktree's pseudoref.
        if !full.stderr.is_empty()
            || std::str::from_utf8(&full.stdout).ok().map(str::trim) != Some(name)
        {
            return Ok(None);
        }
        let args = ["rev-parse", "--verify", "--quiet", name];
        ensure_trusted(allowed)?;
        let output = cli::output_bounded(self.workdir(), &args, READ_LIMIT, LOG_BYTES)?;
        match output.code {
            Some(0) if output.stderr.is_empty() => {
                Ok(std::str::from_utf8(&output.stdout).ok().and_then(full_oid))
            }
            Some(0 | 1) => Ok(None),
            _ => Err(output.error(&args)),
        }
    }

    /// Ends the observed bisect. Git refuses to overwrite edits when returning to its starting checkout.
    pub fn reset_bisect(&self, seen: &BisectReset, allowed: &impl Fn() -> bool) -> Result<()> {
        if self
            .bisect_snapshot(allowed)?
            .as_ref()
            .map(|snapshot| &snapshot.reset)
            != Some(seen)
        {
            return Err(Error::Invalid(
                "The bisect or checkout changed. Refresh before resetting the bisect.".into(),
            ));
        }
        let options = Self::submodule_override();
        let mut args: Vec<&str> = options.iter().map(String::as_str).collect();
        args.extend(["bisect", "reset"]);
        ensure_trusted(allowed)?;
        let out = cli::run_unchecked_english(self.workdir(), &args)?;
        if out.code != Some(0) {
            // Git ends this error by suggesting a different reset commit. Keep Git's reason and
            // its list of files, and drop only that generic fallback.
            let stderr = String::from_utf8_lossy(&out.stderr);
            if stderr.lines().any(|line| matches!(
                line.trim(),
                "error: Your local changes to the following files would be overwritten by checkout:"
                    | "error: The following untracked working tree files would be overwritten by checkout:"
            )) {
                let reason: Vec<&str> = stderr
                    .lines()
                    .filter(|line| !line.contains("git bisect reset <commit>"))
                    .collect();
                return Err(Error::Cli {
                    command: "bisect reset".into(),
                    stderr: format!(
                        "Git refused to reset because it would overwrite local files.\n{}",
                        reason.join("\n").trim_end()
                    ),
                });
            }
            return Err(out.error(&args));
        }
        Ok(())
    }

    /// Supplies a known good commit for the observed bisect once Git has a bad commit.
    pub fn bisect_first_good(
        &self,
        seen: &BisectReset,
        bad: Oid,
        oid: Oid,
        allowed: &impl Fn() -> bool,
    ) -> Result<String> {
        let Some(snapshot) = self.bisect_snapshot(allowed)? else {
            return Err(stale_good());
        };
        if snapshot.reset != *seen || snapshot.waiting_for_good != Some(bad) {
            return Err(stale_good());
        }
        if oid == bad {
            return Err(Error::Invalid(
                "Choose a commit other than the known bad commit.".into(),
            ));
        }
        self.git().find_commit(oid)?;
        refuse_good_after_bad(self.git(), oid, bad)?;
        self.run_bisect_mark(oid, BisectMark::Good, allowed)
    }

    /// Marks exactly the candidate it was offered for; Git may check out the next one.
    pub fn mark_bisect(
        &self,
        seen: &BisectCandidate,
        mark: BisectMark,
        allowed: &impl Fn() -> bool,
    ) -> Result<String> {
        if self.bisect_candidate(allowed)?.as_ref() != Some(seen) {
            return Err(Error::Invalid(
                "The bisect or checkout changed. Refresh before marking a commit.".to_owned(),
            ));
        }
        self.run_bisect_mark(seen.oid, mark, allowed)
    }

    fn run_bisect_mark(
        &self,
        oid: Oid,
        mark: BisectMark,
        allowed: &impl Fn() -> bool,
    ) -> Result<String> {
        let oid = oid.to_string();
        let options = Self::submodule_override();
        let mut args: Vec<&str> = options.iter().map(String::as_str).collect();
        args.extend(["bisect", mark.verb(), oid.as_str()]);
        ensure_trusted(allowed)?;
        let out = cli::run_unchecked_english(self.workdir(), &args)?;
        if out.code != Some(0) {
            return Err(out.error(&args));
        }
        let text = String::from_utf8_lossy(&out.stdout);
        // Do not put commit messages or other Git stdout in notifications.
        for line in text.lines() {
            if let Some(oid) = line
                .strip_suffix(" is the first 'bad' commit")
                .or_else(|| line.strip_suffix(" is the first bad commit"))
                .and_then(full_oid)
            {
                return Ok(format!("First bad commit: {}", crate::short_id(oid)));
            }
            if let Some((left, steps)) = progress_counts(line) {
                let revisions = if left == 1 { "revision" } else { "revisions" };
                let steps_word = if steps == 1 { "step" } else { "steps" };
                return Ok(format!(
                    "{left} {revisions} left after this (about {steps} {steps_word})."
                ));
            }
        }
        Ok(String::new())
    }
}

fn full_oid(text: &str) -> Option<Oid> {
    let text = text.trim();
    (matches!(text.len(), SHA1_HEX_LEN | SHA256_HEX_LEN)
        && text.bytes().all(|b| b.is_ascii_hexdigit()))
    .then(|| crate::parse_oid(text).ok())
    .flatten()
}

fn parse_bisect_vars(text: &str, expected: Oid) -> Option<BisectProgress> {
    // Despite Git's shell-assignment format, read three fixed values as data. Its bisect
    // checkout message uses bisect_good (all - reaches - 1), not the worst-case bisect_nr.
    let mut revision = None;
    let mut revisions = None;
    let mut steps = None;
    for line in text.lines() {
        let (key, value) = line.split_once('=')?;
        match key {
            "bisect_rev" if revision.is_none() => {
                revision = Some(full_oid(value.strip_prefix('\'')?.strip_suffix('\'')?)?);
            }
            "bisect_good" if revisions.is_none() => revisions = Some(value.parse().ok()?),
            "bisect_steps" if steps.is_none() => steps = Some(value.parse().ok()?),
            "bisect_nr" | "bisect_bad" | "bisect_all" => {}
            _ => return None,
        }
    }
    if revision != Some(expected) {
        return None;
    }
    Some(BisectProgress {
        revisions: revisions?,
        steps: steps?,
    })
}

fn logged_marks(text: &str) -> HashMap<Oid, BisectMark> {
    let mut marks = HashMap::new();
    for line in text.lines() {
        let Some((mark, rest)) = line
            .strip_prefix("# ")
            .and_then(|line| line.split_once(": ["))
        else {
            continue;
        };
        let mark = match mark {
            "good" => BisectMark::Good,
            "bad" => BisectMark::Bad,
            "skip" => BisectMark::Skip,
            _ => continue,
        };
        if let Some(oid) = rest.split_once(']').and_then(|(id, _)| full_oid(id)) {
            marks.insert(oid, mark);
        }
    }
    marks
}

fn stale_good() -> Error {
    Error::Invalid("The bisect changed. Refresh before choosing a good commit.".into())
}

fn progress_counts(line: &str) -> Option<(u64, u64)> {
    let rest = line.strip_prefix("Bisecting: ")?;
    let (left, rest) = rest.split_at(rest.find(' ')?);
    let (_, rough) = rest.split_once(" (roughly ")?;
    let (steps, unit) = rough.split_once(' ')?;
    if !matches!(unit, "step)" | "steps)") {
        return None;
    }
    Some((left.parse().ok()?, steps.parse().ok()?))
}

/// Git cannot bisect toward a good commit that comes after the bad one: their merge base is the
/// bad commit itself, and Git stops once it has been asked. Say so before Git starts. Other good
/// commits that are not ancestors are Git's to handle (it tests their merge base first), and an
/// unreadable history (a shallow clone) is left to Git as well.
pub(crate) fn refuse_good_after_bad(git: &git2::Repository, good: Oid, bad: Oid) -> Result<()> {
    if git.graph_descendant_of(good, bad).unwrap_or(false) {
        return Err(Error::Invalid(format!(
            "{} comes after the bad commit {}, so it cannot be the known good commit. Choose an older commit.",
            crate::short_id(good),
            crate::short_id(bad),
        )));
    }
    Ok(())
}

fn first_bad_id(line: &str) -> Option<Oid> {
    let rest = line
        .strip_prefix("# first 'bad' commit: [")
        .or_else(|| line.strip_prefix("# first bad commit: ["))?;
    full_oid(rest.split_once(']')?.0)
}

/// Git logs start options with shell quoting. We never evaluate them. Accept one start
/// command with default terms and no optional mode, then examine its last recorded line.
fn ordinary_checkout_log(text: &str) -> Option<&str> {
    let mut starts = text.lines().filter_map(|line| {
        if line == "git bisect start" {
            Some("")
        } else {
            line.strip_prefix("git bisect start ")
        }
    });
    let start = starts.next()?;
    if starts.next().is_some()
        || start.split_ascii_whitespace().any(|word| {
            let word = word.trim_matches('\'');
            word.starts_with('-') && word != "--"
        })
    {
        return None;
    }
    text.lines().rev().find(|line| !line.trim().is_empty())
}
