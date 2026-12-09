//! Line-by-line authorship of one file (`git blame --porcelain`): which commit last changed each
//! line, and who made it.

use std::collections::HashMap;
use std::time::Duration;

use git2::Oid;

use crate::cli;
use crate::partial::{self, MissingObjects};
use crate::{Error, Repo, Result};

/// How long git may take: blame walks the history of the file.
const LIMIT: Duration = Duration::from_mins(10);

/// A commit that last changed at least one line of the blamed file.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BlameCommit {
    /// The commit; the all-zero id stands for changes that are not committed yet.
    pub oid: Oid,
    /// The author's name.
    pub author: String,
    /// The author's address, without the angle brackets.
    pub email: String,
    /// When it was authored, in seconds since the Unix epoch (UTC).
    pub time: i64,
    /// The first line of the message.
    pub summary: String,
}

impl BlameCommit {
    /// The lines of this entry are in the working tree only.
    #[must_use]
    pub fn is_uncommitted(&self) -> bool {
        self.oid.is_zero()
    }
}

/// One line of the blamed file.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BlameLine {
    /// Index into [`Blame::commits`].
    pub commit: usize,
    /// The line's text, without its line ending.
    pub text: String,
}

/// The blame of one file: its lines in order, and the commits they come from.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Blame {
    pub commits: Vec<BlameCommit>,
    pub lines: Vec<BlameLine>,
}

impl Repo {
    /// Blames `path` (relative to the working directory) as of `rev`, or as it is in the working
    /// tree when `rev` is `None`. Git follows the file through renames. Slow on long histories:
    /// call it from the worker.
    ///
    /// Git would run programs the repository's configuration names: a textconv (never run here)
    /// and, to read the working tree, the clean filter of a file that has one. That is refused
    /// unless `trusted` (the folder is one the user trusts). In a partial clone git would also
    /// download the file's old versions on its own. Downloads are disabled unless both
    /// [`MissingObjects::Download`] and `trusted` allow them.
    pub fn blame(
        &self,
        path: &str,
        rev: Option<Oid>,
        missing: MissingObjects,
        trusted: bool,
    ) -> Result<Blame> {
        if rev.is_none() && !trusted && self.has_filter(path)? {
            return Err(Error::invalid(format!(
                "Blaming uncommitted changes to {path} would run the filter this repository sets for it. Trust the folder in Settings, or blame a commit."
            )));
        }
        let offline = missing == MissingObjects::Fail || !trusted;
        let git = self.git();
        let partial = partial::is_partial_clone(git);
        if offline && partial {
            // When the starting tree is absent Git may report that the path itself does not
            // exist. Read the commit's known tree ID before trusting that diagnostic.
            let tree_is_missing = match rev {
                Some(oid) => git
                    .find_commit(oid)
                    .is_ok_and(|commit| !partial::has_object(git, commit.tree_id())),
                None => partial::missing_head_tree(git).is_some(),
            };
            if tree_is_missing {
                return Err(missing_blame_tree(rev.is_some()));
            }
        }
        let id = rev.map(|oid| oid.to_string());
        let mut args = vec!["blame", "--porcelain", "--no-textconv"];
        args.extend(id.as_deref());
        args.extend(["--", path]);
        let mut cmd = cli::command(Some(self.workdir()));
        if offline {
            cmd.env("GIT_NO_LAZY_FETCH", "1");
        }
        let out = cli::output_within(cmd, &args, LIMIT)?;
        if out.code != Some(0) {
            let error = out.error(&args);
            if offline && partial {
                let stderr = String::from_utf8_lossy(&out.stderr);
                let tree_missing = stderr.lines().any(|line| {
                    line.strip_prefix("fatal: unable to read tree (")
                        .and_then(|rest| rest.strip_suffix(')'))
                        .filter(|id| id.len() == 40)
                        .and_then(|id| Oid::from_str(id).ok())
                        .is_some_and(|id| !partial::has_object(git, id))
                });
                if tree_missing {
                    return Err(missing_blame_tree(rev.is_some()));
                }
                if stderr.contains("Cannot read") {
                    return Err(partial::not_downloaded(git, None));
                }
            }
            return Err(error);
        }
        Ok(parse(&String::from_utf8_lossy(&out.stdout)))
    }

    /// Whether the attributes name a filter driver for `path` (which `git check-attr` finds
    /// without running anything).
    fn has_filter(&self, path: &str) -> Result<bool> {
        let args = ["check-attr", "filter", "--", path];
        let mut cmd = cli::command(Some(self.workdir()));
        cmd.env("GIT_NO_LAZY_FETCH", "1");
        let out = cli::output_within(cmd, &args, LIMIT)?;
        if out.code != Some(0) || !out.stderr.is_empty() {
            return Err(out.error(&args));
        }
        let stdout = String::from_utf8_lossy(&out.stdout);
        Ok(
            !stdout.trim_end().ends_with(": unspecified")
                && !stdout.trim_end().ends_with(": unset"),
        )
    }
}

// Unlike a missing blob, this error does not hand a remote to the worker. An automatic
// retry must wait until the blame read can fetch named objects through the download gate.
fn missing_blame_tree(at_commit: bool) -> Error {
    let reason = if at_commit {
        "Blame needs this file's older history. Run git blame on the file at that commit in a \
         terminal to download it, then reopen the repository."
    } else {
        "Blame needs this file's older history. Run git blame on the file in a terminal to \
         download it, then reopen the repository."
    };
    Error::NotDownloaded {
        remote: None,
        reason: Some(reason.into()),
    }
}

/// Parses `git blame --porcelain`: a header (`<id> <original line> <final line> [<group size>]`)
/// per line, then, the first time a commit appears, its details, then the line as `\t<text>`.
fn parse(porcelain: &str) -> Blame {
    let mut blame = Blame::default();
    let mut index: HashMap<Oid, usize> = HashMap::new();
    let mut current = None;
    for line in porcelain.lines() {
        if let Some(text) = line.strip_prefix('\t') {
            if let Some(commit) = current {
                blame.lines.push(BlameLine {
                    commit,
                    text: text.trim_end_matches('\r').to_owned(),
                });
            }
            continue;
        }
        let (key, value) = line.split_once(' ').unwrap_or((line, ""));
        if let Ok(oid) = Oid::from_str(key) {
            let next = blame.commits.len();
            let at = *index.entry(oid).or_insert(next);
            if at == next {
                blame.commits.push(BlameCommit {
                    oid,
                    author: String::new(),
                    email: String::new(),
                    time: 0,
                    summary: String::new(),
                });
            }
            current = Some(at);
            continue;
        }
        let Some(commit) = current.and_then(|at| blame.commits.get_mut(at)) else {
            continue;
        };
        match key {
            "author" => value.clone_into(&mut commit.author),
            "author-mail" => {
                value
                    .trim_start_matches('<')
                    .trim_end_matches('>')
                    .clone_into(&mut commit.email);
            }
            "author-time" => commit.time = value.parse().unwrap_or_default(),
            "summary" => value.clone_into(&mut commit.summary),
            _ => {}
        }
    }
    blame
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn porcelain_gives_each_line_its_commit_and_details_once() {
        let a = "a".repeat(40);
        let b = "b".repeat(40);
        let text = format!(
            "{a} 1 1 1\nauthor Ada\nauthor-mail <ada@example.com>\nauthor-time 100\nauthor-tz +0000\nsummary first\nfilename f\n\tone\n\
             {b} 1 2 1\nauthor Bo\nauthor-mail <bo@example.com>\nauthor-time 200\nsummary second\nfilename f\n\ttwo\r\n\
             {a} 3 3 1\nfilename f\n\t\tthree\n"
        );
        let blame = parse(&text);
        assert_eq!(blame.commits.len(), 2);
        assert_eq!(blame.commits[0].author, "Ada");
        assert_eq!(blame.commits[0].email, "ada@example.com");
        assert_eq!(blame.commits[1].time, 200);
        assert_eq!(blame.commits[1].summary, "second");
        let lines: Vec<_> = blame.lines.iter().map(|l| (l.commit, &*l.text)).collect();
        assert_eq!(lines, [(0, "one"), (1, "two"), (0, "\tthree")]);
    }

    #[test]
    fn an_empty_file_has_no_lines() {
        assert_eq!(parse(""), Blame::default());
    }
}
