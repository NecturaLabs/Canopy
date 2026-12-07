//! Observes and advances Git's ordinary checkout bisect, with a stale-candidate check.

use std::path::PathBuf;
use std::time::Duration;

use sha2::{Digest, Sha256};

use crate::{Error, Oid, Repo, Result, cli};

/// Bounds a read of the replayable log; the log is never executed or shown.
const LOG_BYTES: usize = 64 * 1024;
const SHA1_HEX_LEN: usize = 40;
const SHA256_BYTES: usize = 32;
const READ_LIMIT: Duration = Duration::from_secs(3);

/// A checked-out candidate observed in this worktree and bisect log.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BisectCandidate {
    /// Commit Git expects the user to test.
    pub oid: Oid,
    worktree: PathBuf,
    gitdir: PathBuf,
    log: [u8; SHA256_BYTES],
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
        if self.git().state() != git2::RepositoryState::Bisect {
            return Ok(None);
        }
        let log_args = ["bisect", "log"];
        ensure_trusted(allowed)?;
        let log = cli::output_bounded(self.workdir(), &log_args, READ_LIMIT, LOG_BYTES)?;
        if log.code != Some(0) {
            return Err(log.error(&log_args));
        }
        let text = String::from_utf8_lossy(&log.stdout);
        let Some(last) = ordinary_checkout_log(&text) else {
            return Ok(None);
        };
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
        let head = self.head()?;
        let Some(oid) = head.oid.filter(|_| head.detached) else {
            return Ok(None);
        };

        // Git keeps BISECT_EXPECTED_REV for its current candidate. Do not use the shared ref DB
        // or the real HEAD alone: an external checkout can leave a bisect open at another commit.
        let full = self.resolve_bisect_ref("BISECT_EXPECTED_REV", allowed)?;
        if full != Some(oid) || self.resolve_bisect_ref("BISECT_HEAD", allowed)?.is_some() {
            return Ok(None);
        }
        // Reject a checkout that already changed while reading. The action checks again.
        if self.git().state() != git2::RepositoryState::Bisect || self.head()? != head {
            return Ok(None);
        }
        Ok(Some(BisectView::Candidate(BisectCandidate {
            oid,
            worktree: self.workdir().to_path_buf(),
            gitdir: self.git().path().to_path_buf(),
            log: Sha256::digest(&log.stdout).into(),
        })))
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
        let oid = seen.oid.to_string();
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
    (text.len() == SHA1_HEX_LEN && text.bytes().all(|b| b.is_ascii_hexdigit()))
        .then(|| text.parse().ok())
        .flatten()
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
