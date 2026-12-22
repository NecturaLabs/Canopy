//! Rechecking the worktree and exact ref tips named in a merge or rebase confirmation.

use git2::{Oid, RepositoryState};
use same_file::Handle;

use crate::{Error, Repo, Result};

#[derive(Debug, PartialEq, Eq)]
struct WorktreeIdentity {
    workdir: Handle,
    common: Handle,
    private: Handle,
}

impl WorktreeIdentity {
    fn read(repo: &Repo) -> Result<Self> {
        let git = repo.git();
        Ok(Self {
            workdir: Handle::from_path(repo.workdir())?,
            common: Handle::from_path(git.commondir())?,
            private: Handle::from_path(git.path())?,
        })
    }
}

/// The worktree and two branch tips an integration confirmation was based on. Keep this
/// on the worker that prepared the confirmation, not in the view.
#[derive(Debug)]
pub struct IntegrationApproval {
    worktree: WorktreeIdentity,
    head_ref: String,
    head_tip: Oid,
    other_ref: String,
    other_tip: Oid,
}

impl IntegrationApproval {
    /// Captures the open worktree's identity only if its branch and both tips still match
    /// the values shown by the caller. Ref names are full and are never passed to Git as
    /// revision expressions.
    pub fn capture(
        repo: &Repo,
        head_ref: String,
        head_tip: Oid,
        other_ref: String,
        other_tip: Oid,
    ) -> Result<Self> {
        let approval = Self {
            worktree: WorktreeIdentity::read(repo)?,
            head_ref,
            head_tip,
            other_ref,
            other_tip,
        };
        approval.verify(repo)?;
        Ok(approval)
    }

    /// What to pass to the merge or rebase that follows [`Self::verify`]: the branch's own name,
    /// so Git writes "Merge branch 'topic'" rather than a commit ID or a full ref. The full ref
    /// when that name means another commit here (a tag with the same name).
    pub fn target(&self, repo: &Repo) -> String {
        let short = ["refs/heads/", "refs/remotes/"]
            .iter()
            .find_map(|prefix| self.other_ref.strip_prefix(prefix))
            .unwrap_or(&self.other_ref);
        let same = repo
            .git()
            .revparse_single(short)
            .and_then(|object| object.peel_to_commit())
            .is_ok_and(|commit| commit.id() == self.other_tip);
        if same { short } else { &self.other_ref }.to_owned()
    }

    /// Rechecks a freshly opened worktree and returns the other branch's commit. The worker
    /// also checks trust before acting. This is a recheck, not a lock against Git running in
    /// another process.
    pub fn verify(&self, repo: &Repo) -> Result<Oid> {
        if WorktreeIdentity::read(repo)? != self.worktree {
            return Err(Error::invalid(
                "The worktree changed. Open the confirmation again.",
            ));
        }
        let git = repo.git();
        if git.state() != RepositoryState::Clean {
            return Err(Error::invalid(
                "Finish the Git operation in progress before merging or rebasing.",
            ));
        }
        if !self.head_ref.starts_with("refs/heads/")
            || self.head_ref == self.other_ref
            || !(self.other_ref.starts_with("refs/heads/")
                || self.other_ref.starts_with("refs/remotes/"))
        {
            return Err(Error::invalid("Choose two different branches."));
        }
        let head = git.find_reference("HEAD")?;
        if head.symbolic_target_bytes() != Some(self.head_ref.as_bytes())
            || !has_tip(repo, &self.head_ref, self.head_tip)
        {
            return Err(Error::invalid(
                "The checked-out branch or its tip changed. Open the confirmation again.",
            ));
        }
        if !has_tip(repo, &self.other_ref, self.other_tip) {
            return Err(Error::invalid(
                "The other branch moved. Open the confirmation again.",
            ));
        }
        Ok(self.other_tip)
    }
}

fn has_tip(repo: &Repo, name: &str, expected: Oid) -> bool {
    let git = repo.git();
    git.find_reference(name)
        .is_ok_and(|r| r.target() == Some(expected))
        && git.find_commit(expected).is_ok()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{cli, test_support::isolate_git};
    use std::path::Path;

    fn git(path: &Path, args: &[&str]) {
        assert!(cli::run(path, args).is_ok(), "{args:?}");
    }

    #[test]
    fn approval_is_bound_to_the_worktree_branch_and_exact_tips() {
        isolate_git!(approval_is_bound_to_the_worktree_branch_and_exact_tips);
        check_approval().expect("worktree approval fixture");
    }

    fn check_approval() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let main = dir.path().join("main");
        let linked = dir.path().join("linked");
        std::fs::create_dir(&main)?;
        git(&main, &["init", "-q", "-b", "main"]);
        git(&main, &["config", "user.name", "Canopy test"]);
        git(&main, &["config", "user.email", "fixture@example.invalid"]);
        git(&main, &["commit", "-qm", "first", "--allow-empty"]);
        git(&main, &["branch", "other"]);
        let linked_path = linked
            .to_str()
            .ok_or_else(|| Error::invalid("fixture path is not UTF-8"))?;
        git(&main, &["worktree", "add", "-qb", "linked", linked_path]);
        let repo = Repo::open(&linked)?;
        let start = repo.git().refname_to_id("refs/heads/linked")?;
        let approval = IntegrationApproval::capture(
            &repo,
            "refs/heads/linked".into(),
            start,
            "refs/heads/other".into(),
            start,
        )?;
        assert_eq!(approval.verify(&repo)?, start);
        assert_eq!(approval.target(&repo), "other");
        git(&main, &["commit", "-qm", "tagged", "--allow-empty"]);
        git(&main, &["tag", "other"]);
        assert_eq!(
            approval.target(&Repo::open(&linked)?),
            "refs/heads/other",
            "a tag with the branch's name is not the reviewed branch"
        );
        git(&main, &["tag", "-d", "other"]);
        approval
            .verify(&Repo::open(&main)?)
            .expect_err("approval no longer matches");

        let copy = dir.path().join("copy");
        let copy_path = copy
            .to_str()
            .ok_or_else(|| Error::invalid("fixture path is not UTF-8"))?;
        git(&linked, &["clone", "-q", ".", copy_path]);
        git(&copy, &["branch", "other"]);
        let twin = Repo::open(&copy)?;
        assert_eq!(twin.git().refname_to_id("refs/heads/linked")?, start);
        approval
            .verify(&twin)
            .expect_err("the same branches and tips in another folder");

        git(&linked, &["checkout", "-qb", "same-tip"]);
        assert_eq!(repo.git().refname_to_id("HEAD")?, start);
        approval
            .verify(&Repo::open(&linked)?)
            .expect_err("approval no longer matches");
        git(&linked, &["checkout", "-q", "linked"]);
        assert_eq!(approval.verify(&Repo::open(&linked)?)?, start);

        // Git merges a branch that another worktree has checked out, and rebases onto it.
        git(&main, &["checkout", "-q", "other"]);
        assert_eq!(approval.verify(&Repo::open(&linked)?)?, start);
        git(&main, &["checkout", "-q", "main"]);
        let merge_marker = repo.git().path().join("MERGE_HEAD");
        std::fs::write(&merge_marker, format!("{start}\n"))?;
        approval
            .verify(&Repo::open(&linked)?)
            .expect_err("approval no longer matches");
        std::fs::remove_file(merge_marker)?;
        git(&linked, &["commit", "-qm", "linked edit", "--allow-empty"]);
        approval
            .verify(&Repo::open(&linked)?)
            .expect_err("approval no longer matches");
        git(&linked, &["reset", "--soft", &start.to_string()]);
        assert_eq!(approval.verify(&Repo::open(&linked)?)?, start);
        git(&main, &["commit", "-qm", "second", "--allow-empty"]);
        git(&main, &["branch", "-f", "other", "main"]);
        let moved = Repo::open(&linked)?;
        assert_ne!(moved.git().refname_to_id("refs/heads/other")?, start);
        approval
            .verify(&moved)
            .expect_err("approval no longer matches");
        assert_eq!(moved.git().refname_to_id("HEAD")?, start);
        Ok(())
    }
}
