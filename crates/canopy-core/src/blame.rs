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
        let partial = partial::is_partial_clone(self.git());
        if partial
            && !offline
            && let Some(text) = self.download_blame_history(path, rev)?
        {
            return Ok(parse(&text));
        }
        match self.run_blame(path, rev, offline, partial)? {
            Run::Read(text) => Ok(parse(&text)),
            Run::Missing(_) => Err(partial::not_downloaded(self.git(), None)),
            Run::Failed(error) => Err(error),
        }
    }

    /// Runs `git blame`. Offline in a partial clone, it reports what is missing instead of
    /// fetching it.
    fn run_blame(&self, path: &str, rev: Option<Oid>, offline: bool, partial: bool) -> Result<Run> {
        let git = self.git();
        if offline && partial {
            // When the starting tree is absent Git may report that the path itself does not
            // exist. Read the commit's known tree ID before trusting that diagnostic.
            let start = match rev {
                Some(oid) => git
                    .find_commit(oid)
                    .ok()
                    .map(|commit| commit.tree_id())
                    .filter(|tree| !partial::has_object(git, *tree)),
                None => partial::missing_head_tree(git),
            };
            if let Some(tree) = start {
                return Ok(Run::Missing(Missing::Tree(tree)));
            }
        }
        let id = rev.map(|oid| oid.to_string());
        let mut args = vec!["blame", "--porcelain", "--no-textconv"];
        args.extend(id.as_deref());
        args.extend(["--", path]);
        let mut cmd = cli::command(Some(self.workdir()));
        if offline {
            if partial {
                cli::english(&mut cmd);
            }
            cmd.env("GIT_NO_LAZY_FETCH", "1");
        }
        let out = cli::output_within(cmd, &args, LIMIT)?;
        if out.code == Some(0) {
            return Ok(Run::Read(String::from_utf8_lossy(&out.stdout).into_owned()));
        }
        if offline && partial {
            let stderr = String::from_utf8_lossy(&out.stderr);
            let tree = stderr.lines().find_map(|line| {
                line.strip_prefix("fatal: unable to read tree (")
                    .and_then(|rest| rest.strip_suffix(')'))
                    .and_then(|id| crate::parse_oid(id).ok())
                    .filter(|id| !partial::has_object(git, *id))
            });
            if let Some(tree) = tree {
                return Ok(Run::Missing(Missing::Tree(tree)));
            }
            // Older Gits (2.43, as Ubuntu 24.04 ships) name only the object they could not
            // fetch, tree or blob alike.
            let unfetched = stderr.lines().find_map(|line| {
                line.strip_prefix("fatal: could not fetch ")
                    .and_then(|rest| rest.strip_suffix(" from promisor remote"))
                    .and_then(|id| crate::parse_oid(id).ok())
                    .filter(|id| !partial::has_object(git, *id))
            });
            if let Some(id) = unfetched {
                return Ok(Run::Missing(if is_commit_tree(git, rev, id)? {
                    Missing::Tree(id)
                } else {
                    Missing::Blob(Some(id))
                }));
            }
            if stderr.contains("Cannot read") {
                return Ok(Run::Missing(Missing::Blob(None)));
            }
        }
        Ok(Run::Failed(out.error(&args)))
    }

    /// Downloads what blame needs in a partial clone, in a few large fetches through the download
    /// gate rather than the one fetch per object Git's own lazy fetching makes: the trees of the
    /// commits it walks, newest first, then the file's versions in them (a blobless clone has the
    /// trees, so there only the versions are fetched). Stops as soon as an
    /// offline blame can read the file, so a recent file costs little. Whatever is still missing
    /// then (a renamed file's older versions) Git fetches itself.
    /// Returns the completed read so Git need not run the working-tree filter again.
    fn download_blame_history(&self, path: &str, rev: Option<Oid>) -> Result<Option<String>> {
        let git = self.git();
        let mut walk = git.revwalk()?;
        match rev {
            Some(oid) => walk.push(oid)?,
            None => walk.push_head()?,
        }
        let mut walked: Vec<Oid> = Vec::new();
        loop {
            let wanted = match self.run_blame(path, rev, true, true)? {
                Run::Read(text) => return Ok(Some(text)),
                Run::Failed(_) => return Ok(None),
                Run::Missing(Missing::Tree(tree)) => {
                    let mut trees = vec![tree];
                    for oid in walk.by_ref() {
                        let commit = git.find_commit(oid?)?;
                        walked.push(commit.id());
                        let id = commit.tree_id();
                        if !partial::has_object(git, id) && !trees.contains(&id) {
                            trees.push(id);
                        }
                        if trees.len() >= TREES_PER_DOWNLOAD {
                            break;
                        }
                    }
                    trees
                }
                Run::Missing(Missing::Blob(named)) => {
                    let mut blobs: Vec<Oid> = named.into_iter().collect();
                    let mut next = 0;
                    loop {
                        for &oid in &walked[next..] {
                            let Ok(entry) = git
                                .find_commit(oid)
                                .and_then(|c| c.tree()?.get_path(std::path::Path::new(path)))
                            else {
                                continue;
                            };
                            let id = entry.id();
                            if !partial::has_object(git, id) && !blobs.contains(&id) {
                                blobs.push(id);
                            }
                        }
                        next = walked.len();
                        if blobs.len() >= BLOBS_PER_DOWNLOAD {
                            break;
                        }
                        // A blobless clone has every tree, so blame first misses a blob and the
                        // tree rounds never walked the history: walk it here, stopping at a
                        // commit whose tree is missing (the next round downloads that first).
                        let Some(oid) = walk.next() else { break };
                        let commit = git.find_commit(oid?)?;
                        walked.push(commit.id());
                        if !partial::has_object(git, commit.tree_id()) {
                            break;
                        }
                    }
                    if blobs.is_empty() {
                        return Ok(None);
                    }
                    blobs
                }
            };
            partial::download(git, self.workdir(), &wanted)?;
        }
    }

    /// Whether the attributes name a filter driver for `path` (which `git check-attr` finds
    /// without running anything).
    fn has_filter(&self, path: &str) -> Result<bool> {
        let args = ["check-attr", "filter", "--", path];
        let mut cmd = cli::command(Some(self.workdir()));
        cli::english(&mut cmd);
        cmd.env("GIT_NO_LAZY_FETCH", "1");
        let out = cli::output_within(cmd, &args, LIMIT)?;
        if out.code != Some(0) {
            return Err(out.error(&args));
        }
        // Git still exits 0 when it cannot read the attributes (a partial clone without them),
        // and then may not name the filter that applies: refuse rather than guess, and say what
        // to do. A warning alone (an ignored pattern) changes nothing blame would apply.
        let stderr = String::from_utf8_lossy(&out.stderr);
        let only_warnings = stderr.trim_start().starts_with("warning:")
            && !stderr
                .lines()
                .any(|line| line.starts_with("error:") || line.starts_with("fatal:"));
        if !stderr.trim().is_empty() && !only_warnings {
            let warning = stderr;
            return Err(Error::invalid(format!(
                "Git could not read every attribute for {path}, so Canopy can't tell whether blaming the uncommitted file would run a filter. Trust the folder in Settings, or blame a commit.\n\n{}",
                cli::redact_diagnostic(warning.trim_end())
            )));
        }
        let stdout = String::from_utf8_lossy(&out.stdout);
        Ok(
            !stdout.trim_end().ends_with(": unspecified")
                && !stdout.trim_end().ends_with(": unset"),
        )
    }
}

/// How many commits' trees one download asks for at most.
const TREES_PER_DOWNLOAD: usize = 1000;

/// The most file versions one blame download asks for.
const BLOBS_PER_DOWNLOAD: usize = 1000;

/// What `git blame` did.
enum Run {
    /// It read the file: its `--porcelain` output.
    Read(String),
    /// It stopped on an object a partial clone has not downloaded.
    Missing(Missing),
    /// It failed for another reason.
    Failed(Error),
}

/// The object a blame stopped on.
enum Missing {
    /// A commit's tree (a treeless clone).
    Tree(Oid),
    /// One of the file's versions, by its ID when Git named it.
    Blob(Option<Oid>),
}

/// Whether `id` is the tree of a commit in the history blame reads (from `rev`, or `HEAD`). Only
/// asked when Git names an object it could not fetch without saying what kind it is.
fn is_commit_tree(git: &git2::Repository, rev: Option<Oid>, id: Oid) -> Result<bool> {
    let mut walk = git.revwalk()?;
    match rev {
        Some(oid) => walk.push(oid)?,
        None => walk.push_head()?,
    }
    for oid in walk {
        if git.find_commit(oid?)?.tree_id() == id {
            return Ok(true);
        }
    }
    Ok(false)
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
        if let Ok(oid) = crate::parse_oid(key) {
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
