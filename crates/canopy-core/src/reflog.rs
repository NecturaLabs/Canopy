//! The reflog of `HEAD` or of a local branch: where it has pointed, newest first.
//!
//! The log file is read directly. libgit2's reader creates a missing reflog, which a view must
//! not do, and `git reflog` leaves out the entries whose commit is gone and prints either a
//! position or a time for each. Nothing is run or written here, so the view also works in a
//! repository that is not trusted.

use std::io::{Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};

use git2::Oid;

use crate::{Error, Repo, Result, cli};

/// The most of a log read, from its end: far more than the entries a view lists.
const READ_LIMIT: u64 = 1024 * 1024;

/// One move of the ref.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReflogEntry {
    /// The entry's name in git: `HEAD@{2}`.
    pub selector: String,
    /// The commit the ref pointed at afterwards.
    pub oid: Oid,
    /// The commit's subject; `None` when the commit is no longer in the repository.
    pub summary: Option<String>,
    /// What git recorded as the cause: `commit (amend)`, `checkout`, `rebase (finish)`.
    pub action: String,
    /// The rest of git's message, which may be empty.
    pub message: String,
    /// When the ref moved, in seconds since the Unix epoch.
    pub time: i64,
}

/// The newest entries of one reflog.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Reflog {
    /// Newest first.
    pub entries: Vec<ReflogEntry>,
    /// Older entries exist.
    pub truncated: bool,
    /// `core.logAllRefUpdates` turns new entries off here.
    pub off: bool,
}

impl Repo {
    /// Up to `limit` entries of the reflog of the local branch `branch`, or of this working
    /// folder's `HEAD` without one. Empty when git keeps no log for it.
    pub fn reflog(&self, branch: Option<&str>, limit: usize) -> Result<Reflog> {
        let (name, path) = match branch {
            None => ("HEAD", self.git().path().join("logs").join("HEAD")),
            Some(branch) => (branch, self.branch_log(branch)?),
        };
        let off = self
            .git()
            .config()
            .and_then(|config| config.get_bool("core.logAllRefUpdates"))
            .is_ok_and(|on| !on);
        let (text, cut) = match tail(&path, READ_LIMIT) {
            Ok(read) => read,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                return Ok(Reflog {
                    off,
                    ..Reflog::default()
                });
            }
            Err(error) => {
                return Err(Error::invalid(format!(
                    "Could not read {}: {error}",
                    path.display()
                )));
            }
        };
        let mut entries = Vec::new();
        let mut truncated = cut;
        let lines = text.split(|&byte| byte == b'\n').rev();
        for (position, move_) in lines.filter_map(parse).enumerate() {
            if entries.len() == limit {
                truncated = true;
                break;
            }
            // Half of a branch rename: git gives it a position and lists nothing for it.
            if move_.to.is_zero() {
                continue;
            }
            let (action, message) = split_message(&move_.message);
            entries.push(ReflogEntry {
                selector: format!("{name}@{{{position}}}"),
                oid: move_.to,
                summary: self.git().find_commit(move_.to).ok().map(|commit| {
                    String::from_utf8_lossy(commit.summary_bytes().unwrap_or_default()).into_owned()
                }),
                action,
                message,
                time: move_.time,
            });
        }
        Ok(Reflog {
            entries,
            truncated,
            off,
        })
    }

    /// The log file of the local branch `branch`, which linked worktrees share.
    fn branch_log(&self, branch: &str) -> Result<PathBuf> {
        let full = format!("refs/heads/{branch}");
        // Also keeps `..` and absolute names out of the path.
        if !git2::Reference::is_valid_name(&full) {
            return Err(Error::invalid(format!(
                "'{branch}' is not a valid branch name."
            )));
        }
        let logs = self.git().commondir().join("logs");
        Ok(full.split('/').fold(logs, |path, part| path.join(part)))
    }
}

/// The last `limit` bytes of `path` from the start of a line, and whether anything came before.
fn tail(path: &Path, limit: u64) -> std::io::Result<(Vec<u8>, bool)> {
    // Opening a pipe would wait for someone to write to it.
    if !std::fs::metadata(path)?.is_file() {
        return Err(std::io::Error::other("it is not a regular file"));
    }
    let mut file = std::fs::File::open(path)?;
    let skipped = file.metadata()?.len().saturating_sub(limit);
    // One byte earlier: a line that starts right at the limit is whole.
    file.seek(SeekFrom::Start(skipped.saturating_sub(1)))?;
    let mut text = Vec::new();
    file.take(limit + 1).read_to_end(&mut text)?;
    if skipped > 0 {
        let start = text.iter().position(|&byte| byte == b'\n');
        text.drain(..start.map_or(text.len(), |at| at + 1));
    }
    Ok((text, skipped > 0))
}

/// One line of a log.
struct Move {
    to: Oid,
    time: i64,
    message: String,
}

/// `<old> <new> <name> <<email>> <seconds> <zone>\t<message>`; `None` for a line git would skip.
fn parse(line: &[u8]) -> Option<Move> {
    let line = String::from_utf8_lossy(line);
    let (head, message) = line.split_once('\t').unwrap_or((&line, ""));
    let (from, head) = head.split_once(' ')?;
    let (to, head) = head.split_once(' ')?;
    crate::parse_oid(from).ok()?;
    let to = crate::parse_oid(to).ok()?;
    let (_, when) = head.rsplit_once("> ")?;
    Some(Move {
        to,
        time: when.split(' ').next()?.parse().ok()?,
        message: message.trim_end().to_owned(),
    })
}

/// Git's `<action>: <message>`, without the credentials a URL in it may carry (`pull <url>`).
fn split_message(message: &str) -> (String, String) {
    let message = cli::redact_url(message);
    match message.split_once(": ") {
        Some((action, rest)) => (action.to_owned(), rest.to_owned()),
        None => (message.trim_end_matches(':').to_owned(), String::new()),
    }
}
