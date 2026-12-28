//! The commits that changed one file, followed back through renames (`git log --follow`).

use git2::Oid;

use crate::cli;
use crate::{ChangeKind, Error, Repo, Result};

/// The longest a history read may take.
const TIME_LIMIT: std::time::Duration = std::time::Duration::from_secs(60);

/// One commit in a file's history.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FileHistoryEntry {
    /// The commit.
    pub oid: Oid,
    /// First line of its message.
    pub summary: String,
    /// Author name.
    pub author: String,
    /// Author time, seconds since the Unix epoch.
    pub time: i64,
    /// The file's path in this commit.
    pub path: String,
    /// The path before this commit, when it renamed or copied the file.
    pub old_path: Option<String>,
    /// What the commit did to the file; `None` where git lists no change, as for a merge.
    pub kind: Option<ChangeKind>,
}

/// A file's history, newest first.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FileHistory {
    pub entries: Vec<FileHistoryEntry>,
    /// There are older commits than `entries` holds.
    pub truncated: bool,
    /// The file was followed back through its renames. A partial clone without the old file
    /// contents lists only the commits under the present name.
    pub renames_followed: bool,
}

impl Repo {
    /// The commits reachable from `from` (`HEAD` when `None`) that changed `path` (relative to
    /// the repository root), at most `limit`, following the file back through renames. Each
    /// entry carries the path the file had in that commit, so its diff can be opened with
    /// [`crate::DiffSource::Commit`]. A partial clone downloads nothing for it.
    ///
    /// # Errors
    /// Git's own message when the history cannot be read (an unborn branch, objects a partial
    /// clone has not downloaded), or that git took over a minute.
    pub fn file_history(&self, from: Option<Oid>, path: &str, limit: usize) -> Result<FileHistory> {
        let mut renames_followed = true;
        let mut out = self.log_of(from, path, limit, true)?;
        if out.code != Some(0) && self.is_partial_clone() {
            // The names alone need no file contents, which are what a blobless clone lacks.
            renames_followed = false;
            out = self.log_of(from, path, limit, false)?;
        }
        if out.code != Some(0) {
            let stderr = String::from_utf8_lossy(&out.stderr);
            if self.is_partial_clone()
                && ["could not fetch ", "unable to read tree"]
                    .iter()
                    .any(|lacking| stderr.contains(lacking))
            {
                return Err(Error::NotDownloaded {
                    remote: self.promisor_remote(),
                    reason: None,
                });
            }
            return Err(out.error(&["log"]));
        }
        let mut entries = parse(&String::from_utf8_lossy(&out.stdout), path);
        let truncated = entries.len() > limit;
        entries.truncate(limit);
        Ok(FileHistory {
            entries,
            truncated,
            renames_followed,
        })
    }

    /// Git's log of `path`, following its renames or not, from what the repository has.
    fn log_of(
        &self,
        from: Option<Oid>,
        path: &str,
        limit: usize,
        follow: bool,
    ) -> Result<cli::Output> {
        let count = format!("-n{}", limit.saturating_add(1));
        let start = from.map_or_else(|| "HEAD".to_owned(), |oid| oid.to_string());
        let mut args = vec!["--literal-pathspecs", "log"];
        args.extend(if follow {
            ["--follow", "-M"].as_slice()
        } else {
            ["--no-renames"].as_slice()
        });
        args.extend([
            "--name-status",
            "-z",
            "--no-show-signature",
            // A repository's own textconv or external diff program must not run here, even
            // where a git release would apply one to a name-status log.
            "--no-ext-diff",
            "--no-textconv",
            &count,
            "--format=%x1e%H%x1f%an%x1f%at%x1f%s",
            &start,
            "--",
            path,
        ]);
        // Rename detection reads blobs, which a partial clone would download: not from here, and
        // not without an end, since `--follow` may walk the whole history.
        let mut cmd = cli::command(Some(self.workdir()));
        if self.is_partial_clone() {
            cli::english(&mut cmd);
        }
        cmd.env("GIT_NO_LAZY_FETCH", "1");
        cli::output_within(cmd, &args, TIME_LIMIT)
    }
}

/// Reads `log -z --name-status` records (a `\x1e`, the format's fields, a NUL, a newline, then
/// the status and its paths each ended by a NUL). The log walks newest first, so the path starts
/// as the one asked for and moves back to the old name at each rename.
fn parse(out: &str, path: &str) -> Vec<FileHistoryEntry> {
    let mut current = path.to_owned();
    let mut entries = Vec::new();
    for record in out.split('\x1e').skip(1) {
        let mut tokens = record.split('\0');
        let mut fields = tokens.next().unwrap_or_default().split('\x1f');
        let (Some(id), Some(author), Some(time), Some(summary)) =
            (fields.next(), fields.next(), fields.next(), fields.next())
        else {
            continue;
        };
        let Ok(oid) = crate::parse_oid(id) else {
            continue;
        };
        let status = tokens.next().unwrap_or_default().trim_start();
        let old_path = if status.starts_with(['R', 'C'])
            && let (Some(old), Some(new)) = (tokens.next(), tokens.next())
            && new == current
        {
            Some(old.to_owned())
        } else {
            None
        };
        let kind = match status.chars().next() {
            Some('A') => Some(ChangeKind::Added),
            Some('D') => Some(ChangeKind::Deleted),
            Some('R' | 'C') => Some(ChangeKind::Renamed),
            Some('T') => Some(ChangeKind::Typechange),
            Some(_) => Some(ChangeKind::Modified),
            None => None,
        };
        entries.push(FileHistoryEntry {
            oid,
            summary: summary.to_owned(),
            author: author.to_owned(),
            time: time.parse().unwrap_or_default(),
            path: current.clone(),
            old_path: old_path.clone(),
            kind,
        });
        if let Some(old) = old_path {
            current = old;
        }
    }
    entries
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Git lists no change for a merge: the entry has no status, rather than a made-up one.
    #[test]
    fn a_record_without_a_status_has_no_kind() {
        let id = "1".repeat(40);
        let out = format!(
            "\x1e{id}\x1fAda\x1f2\x1fmerge side\0\n\x1e{id}\x1fAda\x1f1\x1fedit\0\nM\0a.txt\0"
        );
        let kinds: Vec<_> = parse(&out, "a.txt").into_iter().map(|e| e.kind).collect();
        assert_eq!(kinds, [None, Some(ChangeKind::Modified)]);
    }
}
