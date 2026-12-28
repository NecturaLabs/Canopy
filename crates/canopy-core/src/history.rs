//! The ordered history a [`Repo`] has walked, kept for as long as no ref moves. libgit2 sorts by
//! walking everything reachable first, so every refresh of a large repository cost a whole walk,
//! also when only a file had changed; and every further page cost it again.

use git2::{Oid, Repository, Sort};

use crate::graph::{GraphRow, Layout};
use crate::repo::{push_refs, signature};
use crate::{CommitSummary, Repo, Result};

/// The refs History starts from, besides `HEAD`.
const REFS: [&str; 3] = ["refs/heads/*", "refs/remotes/*", "refs/tags/*"];

/// What decides which commits a walk finds, and in which order: compared, never shown.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Start {
    head: Option<Oid>,
    /// The objects the refs name, sorted.
    tips: Vec<Oid>,
    /// Where a shallow clone ends (the `shallow` file); deepening one moves no ref.
    shallow: Vec<u8>,
}

impl Start {
    fn read(git: &Repository) -> Result<Self> {
        let mut tips = Vec::new();
        for glob in REFS {
            for reference in git.references_glob(glob)? {
                // A symbolic ref (`origin/HEAD`) names a ref that is read by itself.
                tips.extend(reference?.target());
            }
        }
        tips.sort_unstable();
        tips.dedup();
        Ok(Self {
            head: git.head().ok().and_then(|h| h.target()),
            tips,
            shallow: std::fs::read(git.commondir().join("shallow")).unwrap_or_default(),
        })
    }
}

/// One walk: every commit's ID in order, and the first of them read and laid out.
#[derive(Default)]
pub struct History {
    start: Option<Start>,
    order: Vec<Oid>,
    commits: Vec<CommitSummary>,
    rows: Vec<GraphRow>,
    layout: Layout,
    /// A handle opened after a shallow clone was deepened: libgit2 keeps the parents a commit had
    /// when it was first read.
    deepened: Option<Repository>,
    /// Walks of the whole history so far, for tests and the log.
    walks: u32,
}

impl History {
    /// Reads until `wanted` commits are here, walking only when a ref has moved since.
    fn fill(&mut self, git: &Repository, wanted: usize) -> Result<()> {
        let start = Start::read(git)?;
        if self.start.as_ref() != Some(&start) {
            let ended_elsewhere = |old: &Start| old.shallow != start.shallow;
            if self.start.as_ref().is_some_and(ended_elsewhere) {
                self.deepened = Some(Repository::open(git.path())?);
            }
            let order = walk(self.deepened.as_ref().unwrap_or(git))?;
            *self = Self {
                start: Some(start),
                order,
                deepened: self.deepened.take(),
                walks: self.walks + 1,
                ..Self::default()
            };
        }
        let git = self.deepened.as_ref().unwrap_or(git);
        let have = self.commits.len();
        for &oid in self.order.iter().take(wanted).skip(have) {
            // A commit that cannot be read ends the read, not what was read before it.
            let commit = git.find_commit(oid)?;
            let summary = CommitSummary {
                oid,
                summary: String::from_utf8_lossy(commit.summary_bytes().unwrap_or_default())
                    .into_owned(),
                author: signature(&commit.author()),
                parents: commit.parent_ids().collect(),
            };
            self.rows.push(self.layout.push(oid, &summary.parents));
            self.commits.push(summary);
        }
        Ok(())
    }
}

/// Every commit reachable from `HEAD`, branches, remote branches and tags, newest first in
/// topological order.
fn walk(git: &Repository) -> Result<Vec<Oid>> {
    let mut walk = git.revwalk()?;
    walk.set_sorting(Sort::TOPOLOGICAL | Sort::TIME)?;
    // An unborn branch has nothing to start from.
    let _unborn = walk.push_head();
    push_refs(git, &mut walk, &REFS)?;
    Ok(walk.collect::<std::result::Result<_, _>>()?)
}

/// The newest commits with their graph rows, and whether more exist.
pub type Page = (Vec<CommitSummary>, Vec<GraphRow>, bool);

impl Repo {
    /// Reads up to `max_commits` commits reachable from `HEAD`, branches, remote branches and
    /// tags, newest first in topological order, and lays out their graph. While no ref moves, a
    /// further read costs only the commits it adds.
    pub fn history(&self, max_commits: usize) -> Result<Page> {
        let mut history = self.history.borrow_mut();
        history.fill(self.git(), max_commits)?;
        let shown = history.commits.len().min(max_commits);
        Ok((
            history.commits[..shown].to_vec(),
            history.rows[..shown].to_vec(),
            history.order.len() > max_commits,
        ))
    }

    /// [`Repo::history`] without the graph.
    pub fn commits(&self, max_commits: usize) -> Result<(Vec<CommitSummary>, bool)> {
        let (commits, _, truncated) = self.history(max_commits)?;
        Ok((commits, truncated))
    }

    /// How many times the whole history was walked.
    #[cfg(test)]
    fn history_walks(&self) -> u32 {
        self.history.borrow().walks
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_support::isolate_git;
    use crate::{cli, graph};

    fn git(repo: &Repo, args: &[&str]) -> String {
        cli::run(repo.workdir(), args).expect("git")
    }

    fn commit(repo: &Repo, subject: &str) {
        git(repo, &["commit", "-q", "--allow-empty", "-m", subject]);
    }

    fn fixture() -> (tempfile::TempDir, Repo) {
        let dir = tempfile::tempdir().expect("folder");
        let repo = Repo::init(dir.path(), "main", true).expect("repository");
        for (key, value) in [("user.name", "Ada"), ("user.email", "ada@example.com")] {
            git(&repo, &["config", key, value]);
        }
        for subject in ["one", "two", "three"] {
            commit(&repo, subject);
        }
        git(&repo, &["switch", "-q", "-c", "topic", "HEAD~1"]);
        commit(&repo, "topic");
        git(&repo, &["switch", "-q", "main"]);
        git(&repo, &["merge", "-q", "--no-ff", "-m", "merge", "topic"]);
        (dir, repo)
    }

    /// What a handle that has read nothing yet sees.
    fn fresh(repo: &Repo, limit: usize) -> Page {
        Repo::open(repo.workdir())
            .expect("open")
            .history(limit)
            .expect("history")
    }

    /// A refresh with unchanged refs reads nothing again, and a page after the first reads only
    /// its own commits; what they give is what one whole read gives.
    #[test]
    fn unchanged_refs_are_not_walked_again() {
        isolate_git!(unchanged_refs_are_not_walked_again);
        let (_dir, repo) = fixture();
        assert_eq!(repo.history(2).expect("page"), fresh(&repo, 2));
        std::fs::write(repo.workdir().join("a.txt"), "changed").expect("file");
        for limit in [2, 3, 50, 1] {
            let page = repo.history(limit).expect("page");
            assert_eq!(page, fresh(&repo, limit), "{limit}");
            let ids = page.0.iter().map(|c| (c.oid, c.parents.as_slice()));
            assert_eq!(page.1, graph::layout(ids), "{limit}");
        }
        assert_eq!(repo.history_walks(), 1);
    }

    /// Whatever moves a ref is seen: a commit, a branch moved, made or deleted, a checkout of a
    /// commit no ref names, and a deepened shallow clone.
    #[test]
    fn a_moved_ref_reads_the_history_again() {
        isolate_git!(a_moved_ref_reads_the_history_again);
        let (dir, repo) = fixture();
        let mut walks = 0;
        let mut seen = |what: &str| {
            assert_eq!(repo.history(50).expect("page"), fresh(&repo, 50), "{what}");
            assert!(repo.history_walks() > walks, "{what}: not read again");
            walks = repo.history_walks();
        };
        seen("the first read");
        commit(&repo, "four");
        seen("a commit");
        git(&repo, &["branch", "-f", "topic", "HEAD~2"]);
        seen("a moved branch");
        git(&repo, &["branch", "old", "HEAD~1"]);
        git(&repo, &["reset", "-q", "--hard", "HEAD~1"]);
        seen("a reset");
        git(&repo, &["switch", "-q", "--detach"]);
        commit(&repo, "nameless");
        seen("a commit on a detached HEAD");
        git(&repo, &["switch", "-q", "main"]);
        seen("the way back");

        let shallow = dir.path().join("shallow");
        let url = format!("file://{}", repo.workdir().display());
        let to = shallow.display().to_string();
        git(&repo, &["clone", "-q", "--depth", "1", &url, &to]);
        let clone = Repo::open(&shallow).expect("clone");
        let few = clone.history(50).expect("page").0.len();
        cli::run(clone.workdir(), &["fetch", "-q", "--unshallow"]).expect("deepen");
        let page = clone.history(50).expect("page");
        assert!(page.0.len() > few, "the deepened history shows");
        assert_eq!(page, fresh(&clone, 50));
    }
}
