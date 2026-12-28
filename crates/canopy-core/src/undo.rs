//! Undoing one operation: what the repository looked like before it, the step that brings that
//! back, and the checks that nothing else changed since.
//!
//! The state is recorded around the operation ([`Repo::before`], then [`Repo::undo_step`]), not
//! read from a reflog afterwards: a deleted branch or tag has none. A step never discards
//! uncommitted work: `git reset --hard` is not among them, and a file whose staged version is
//! nowhere else stops it.

use git2::{ObjectType, Oid};

use crate::{Error, HeadInfo, Repo, RepoSnapshot, RepoState, ResetMode, Result, short_id};

/// What is about to run, as far as undoing it is concerned.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Change {
    /// A new commit or an amend.
    Commit,
    /// Anything that brings commits into the branch or rewrites them: a merge, pull, rebase,
    /// cherry-pick, revert, applied patches, or the end of one that had stopped.
    Integrate,
    Reset(ResetMode),
    /// Another branch or commit is checked out.
    Switch,
    CreateBranch(String),
    DeleteBranch(String),
    RenameBranch {
        old: String,
        new: String,
    },
    CreateTag(String),
    DeleteTag(String),
    DropStash(Oid),
}

/// The state a [`Change`] starts from.
#[derive(Debug, Clone)]
pub struct Before {
    change: Change,
    /// The checked-out branch and its tip; for a rebase in progress, the branch it moves and
    /// where that was.
    head: HeadInfo,
    merging: bool,
    /// What a ref that goes away points at, or the stash.
    object: Option<Oid>,
    stash_message: String,
}

/// What a [`UndoStep::Move`] does to the index and the files.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MoveKind {
    /// Neither changes: what the commits held stays staged.
    Soft,
    /// The files stay and nothing is staged.
    Mixed,
    /// The files go back too; Git refuses when one of them has uncommitted changes.
    Keep,
}

/// Where `HEAD` goes back to.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Place {
    Branch(String),
    Commit(Oid),
}

/// How to undo one operation, with what must still be so for it to apply.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum UndoStep {
    /// Move the checked-out branch (`None`: a detached `HEAD`) from one commit back to another.
    Move {
        branch: Option<String>,
        from: Oid,
        to: Oid,
        kind: MoveKind,
    },
    /// Check out what was checked out before.
    Switch {
        from: HeadInfo,
        to: Place,
    },
    DeleteBranch {
        name: String,
        tip: Oid,
    },
    CreateBranch {
        name: String,
        tip: Oid,
    },
    RenameBranch {
        from: String,
        to: String,
        tip: Oid,
    },
    DeleteTag {
        name: String,
        object: Oid,
    },
    CreateTag {
        name: String,
        object: Oid,
    },
    /// Put a dropped stash back in the list.
    StoreStash {
        oid: Oid,
        message: String,
    },
}

impl UndoStep {
    /// Whether the refs in `snapshot` are still as the operation left them. [`Repo::undo`] checks
    /// the repository itself again.
    #[must_use]
    pub fn still_applies(&self, snapshot: &RepoSnapshot) -> bool {
        let branch = |name: &str| {
            let mut branches = snapshot.branches.iter();
            branches.find(|b| b.name == name).map(|b| b.target)
        };
        let tag = |name: &str| snapshot.tags.iter().any(|t| t.name == name);
        match self {
            Self::Move { branch, from, .. } => {
                snapshot.head.branch == *branch && snapshot.head.oid == Some(*from)
            }
            Self::Switch { from, .. } => snapshot.head == *from,
            Self::DeleteBranch { name, tip } => branch(name) == Some(Some(*tip)),
            Self::CreateBranch { name, .. } => branch(name).is_none(),
            Self::RenameBranch { from, to, tip } => {
                branch(from) == Some(Some(*tip)) && branch(to).is_none()
            }
            Self::DeleteTag { name, .. } => tag(name),
            Self::CreateTag { name, .. } => !tag(name),
            Self::StoreStash { oid, .. } => snapshot.stashes.iter().all(|s| s.oid != *oid),
        }
    }

    /// Whether the checked-out files can change, so submodules follow afterwards.
    #[must_use]
    pub const fn moves_files(&self) -> bool {
        matches!(
            self,
            Self::Switch { .. }
                | Self::Move {
                    kind: MoveKind::Keep,
                    ..
                }
        )
    }
}

fn changed(what: &str) -> Error {
    Error::invalid(format!("{what} Nothing was undone."))
}

impl Repo {
    /// The state `change` starts from; `None` when there is nothing to go back to.
    pub fn before(&self, change: Change) -> Option<Before> {
        let (mut object, mut stash_message) = (None, String::new());
        match &change {
            Change::DeleteBranch(name) | Change::RenameBranch { old: name, .. } => {
                object = Some(self.ref_object(&format!("refs/heads/{name}"))?);
            }
            Change::DeleteTag(name) => {
                object = Some(self.ref_object(&format!("refs/tags/{name}"))?);
            }
            Change::DropStash(oid) => {
                let stash = self.stashes().into_iter().find(|s| s.oid == *oid)?;
                object = Some(stash.oid);
                stash_message = stash.message;
            }
            _ => {}
        }
        Some(Before {
            head: self.head_before_operation()?,
            merging: self.state() == RepoState::Merge,
            change,
            object,
            stash_message,
        })
    }

    /// How to undo what ran since `before`; `None` when it changed nothing, cannot be undone, or
    /// left something in progress.
    pub fn undo_step(&self, before: &Before) -> Option<UndoStep> {
        if self.state() != RepoState::Clean || self.index_conflicted().unwrap_or(true) {
            return None;
        }
        let head = self.head().ok()?;
        let moved = |kind| {
            let (from, to) = (head.oid?, before.head.oid?);
            (from != to && head.branch == before.head.branch).then(|| UndoStep::Move {
                branch: head.branch.clone(),
                from,
                to,
                kind,
            })
        };
        match &before.change {
            // A commit that ends a merge is undone as the merge: staged again, its changes would
            // be committed without the second parent.
            Change::Commit if before.merging => moved(MoveKind::Keep),
            Change::Commit => moved(MoveKind::Soft),
            Change::Integrate => moved(MoveKind::Keep),
            Change::Reset(mode) => moved(match mode {
                ResetMode::Soft => MoveKind::Soft,
                ResetMode::Mixed => MoveKind::Mixed,
                ResetMode::Hard => MoveKind::Keep,
            }),
            Change::Switch => {
                if head == before.head {
                    return None;
                }
                let to = match &before.head {
                    HeadInfo { oid: None, .. } => return None,
                    HeadInfo {
                        branch: Some(name), ..
                    } => Place::Branch(name.clone()),
                    HeadInfo { oid: Some(oid), .. } => Place::Commit(*oid),
                };
                Some(UndoStep::Switch { from: head, to })
            }
            Change::CreateBranch(name) => Some(UndoStep::DeleteBranch {
                tip: self.ref_object(&format!("refs/heads/{name}"))?,
                name: name.clone(),
            }),
            Change::CreateTag(name) => Some(UndoStep::DeleteTag {
                object: self.ref_object(&format!("refs/tags/{name}"))?,
                name: name.clone(),
            }),
            Change::DeleteBranch(name) => Some(UndoStep::CreateBranch {
                name: name.clone(),
                tip: before.object?,
            }),
            Change::RenameBranch { old, new } => Some(UndoStep::RenameBranch {
                from: new.clone(),
                to: old.clone(),
                tip: before.object?,
            }),
            Change::DeleteTag(name) => Some(UndoStep::CreateTag {
                name: name.clone(),
                object: before.object?,
            }),
            Change::DropStash(oid) => Some(UndoStep::StoreStash {
                oid: *oid,
                message: before.stash_message.clone(),
            }),
        }
    }

    /// Runs `step`, provided the repository is still as the operation left it.
    pub fn undo(&self, step: &UndoStep) -> Result<()> {
        self.check_undo(step)?;
        match step {
            UndoStep::Move { to, kind, .. } => {
                let mode = match kind {
                    MoveKind::Soft => "--soft",
                    MoveKind::Mixed => "--mixed",
                    MoveKind::Keep => "--keep",
                };
                if *kind != MoveKind::Soft {
                    self.refuse_partly_staged()?;
                }
                let options = Self::submodule_override();
                let mut args: Vec<&str> = options.iter().map(String::as_str).collect();
                let to = to.to_string();
                args.extend(["reset", "-q", mode, &to]);
                self.git_cmd(&args).map(drop)
            }
            UndoStep::Switch { to, .. } => match to {
                Place::Branch(name) => self.checkout_branch(name),
                Place::Commit(oid) => self.checkout_detached(*oid),
            },
            UndoStep::DeleteBranch { name, tip } => {
                // `-d` also refuses a branch made at another branch's commit, which loses nothing.
                if self.held_elsewhere(name, *tip)? {
                    self.force_delete_branch(name)
                } else {
                    self.delete_merged_branch(name)
                }
            }
            UndoStep::CreateBranch { name, tip } => self
                .git_cmd(&["branch", "--no-track", "--", name, &tip.to_string()])
                .map(drop),
            UndoStep::RenameBranch { from, to, .. } => self.rename_branch(from, to),
            UndoStep::DeleteTag { name, object } => self
                .git_cmd(&["update-ref", "-d", &tag_ref(name), &object.to_string()])
                .map(drop),
            // `git tag` would sign or annotate a new tag where the configuration says so.
            UndoStep::CreateTag { name, object } => {
                let unset = "0".repeat(object.to_string().len());
                self.git_cmd(&["update-ref", &tag_ref(name), &object.to_string(), &unset])
                    .map(drop)
            }
            UndoStep::StoreStash { oid, message } => self
                .git_cmd(&["stash", "store", "-q", "-m", message, &oid.to_string()])
                .map(drop),
        }
    }

    /// Refuses `step`, with the reason, once the repository is not as the operation left it.
    fn check_undo(&self, step: &UndoStep) -> Result<()> {
        let state = self.state();
        if state != RepoState::Clean {
            return Err(changed(&format!(
                "{} is in progress: finish or abort it first.",
                state.label()
            )));
        }
        if self.index_conflicted()? {
            return Err(changed("Some files have conflicts: resolve them first."));
        }
        let head = self.head()?;
        let here = |name: &Option<String>| name.clone().unwrap_or_else(|| "HEAD".to_owned());
        let branch_ref = |name: &str| self.ref_object(&format!("refs/heads/{name}"));
        let known = |oid: Oid, kind: &str| match self.git().find_object(oid, None) {
            Ok(_) => Ok(()),
            Err(_) => Err(changed(&format!(
                "The {kind} {} is no longer in this repository.",
                short_id(oid)
            ))),
        };
        match step {
            UndoStep::Move {
                branch, from, to, ..
            } => {
                if head.branch != *branch {
                    return Err(changed(&format!("{} is not checked out.", here(branch))));
                }
                if head.oid != Some(*from) {
                    return Err(changed(&format!(
                        "{} has moved from {} since.",
                        here(branch),
                        short_id(*from)
                    )));
                }
                known(*to, "commit")
            }
            UndoStep::Switch { from, .. } => {
                if head == *from {
                    Ok(())
                } else {
                    Err(changed("Something else is checked out, or it has moved."))
                }
            }
            UndoStep::DeleteBranch { name, tip } => match branch_ref(name) {
                Some(at) if at == *tip => Ok(()),
                Some(_) => Err(changed(&format!("{name} has moved since."))),
                None => Err(changed(&format!("The branch {name} is gone."))),
            },
            UndoStep::RenameBranch { from, to, tip } => {
                if branch_ref(from) != Some(*tip) {
                    return Err(changed(&format!("{from} has moved since.")));
                }
                if branch_ref(to).is_some() {
                    return Err(changed(&format!("A branch {to} exists again.")));
                }
                Ok(())
            }
            UndoStep::CreateBranch { name, tip } => {
                if branch_ref(name).is_some() {
                    return Err(changed(&format!("A branch {name} exists again.")));
                }
                known(*tip, "commit")
            }
            UndoStep::DeleteTag { name, object } => match self.ref_object(&tag_ref(name)) {
                Some(at) if at == *object => Ok(()),
                Some(_) => Err(changed(&format!("The tag {name} has moved since."))),
                None => Err(changed(&format!("The tag {name} is gone."))),
            },
            UndoStep::CreateTag { name, object } => {
                if self.ref_object(&tag_ref(name)).is_some() {
                    return Err(changed(&format!("A tag {name} exists again.")));
                }
                known(*object, "tag")
            }
            UndoStep::StoreStash { oid, .. } => {
                if self.stashes().iter().any(|stash| stash.oid == *oid) {
                    return Err(changed("The stash is in the list again."));
                }
                known(*oid, "stash")
            }
        }
    }

    /// Refuses when a file has changes on top of staged ones: `git reset` without `--soft` would
    /// drop the staged version, which nothing else holds.
    fn refuse_partly_staged(&self) -> Result<()> {
        let status = crate::status::collect_with(self.git(), usize::MAX)?;
        let partly = status
            .staged
            .iter()
            .find(|staged| status.unstaged.iter().any(|file| file.path == staged.path));
        match partly {
            Some(file) => Err(changed(&format!(
                "{} is staged and has changed again since, and undoing would lose the staged \
                 version. Stage all of it, or unstage it, first.",
                file.path
            ))),
            None => Ok(()),
        }
    }

    /// Whether `HEAD` or a ref other than the local branch `name` holds `tip`.
    fn held_elsewhere(&self, name: &str, tip: Oid) -> Result<bool> {
        if self.head()?.oid == Some(tip) {
            return Ok(true);
        }
        let own = format!("refs/heads/{name}");
        let refs = self.git_cmd(&[
            "for-each-ref",
            "--format=%(refname)",
            "--contains",
            &tip.to_string(),
            "refs/heads",
            "refs/remotes",
            "refs/tags",
        ])?;
        Ok(refs.lines().any(|line| line != own))
    }

    /// The object the ref `full` points at: for an annotated tag, the tag itself.
    fn ref_object(&self, full: &str) -> Option<Oid> {
        self.git().find_reference(full).ok()?.target()
    }

    /// `HEAD`, or where it was when the rebase or patch series in progress began: both move it
    /// before they end.
    fn head_before_operation(&self) -> Option<HeadInfo> {
        let head = self.head().ok()?;
        let (branch, oid) = match self.state() {
            RepoState::Rebase => {
                let dir = self.git().path();
                let start = ["rebase-merge", "rebase-apply"]
                    .iter()
                    .find_map(|at| std::fs::read_to_string(dir.join(at).join("orig-head")).ok())?;
                (self.rebased_branch(), crate::parse_oid(start.trim()).ok()?)
            }
            // `git am --abort` goes back to the same ref.
            RepoState::ApplyMailbox => (head.branch, self.ref_object("ORIG_HEAD")?),
            _ => return Some(head),
        };
        self.git().find_object(oid, Some(ObjectType::Commit)).ok()?;
        Some(HeadInfo {
            detached: branch.is_none(),
            branch,
            oid: Some(oid),
        })
    }
}

fn tag_ref(name: &str) -> String {
    format!("refs/tags/{name}")
}
