//! Undoing the last operation of a tab: which operations can be, and the words that ask about it.
//! `canopy_core::undo` records the state around an operation, checks it and goes back; the worker
//! calls it around every [`Op`], and the tab keeps the newest [`LastOperation`] until something
//! else moves what it is about.

use std::path::Path;
use std::sync::atomic::{AtomicU64, Ordering};

use canopy_core::undo::{Change, MoveKind, Place, UndoStep};
use canopy_core::{HeadInfo, RepoSnapshot, RepoState, ResetMode, short_id};

use crate::views::dialogs::Dialog;
use crate::worker::Op;

/// An operation that finished and can be undone.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LastOperation {
    /// Ties an offer to this operation, not to a later one in the same repository.
    pub id: u64,
    /// The operation in a sentence that starts with "Undo": `commit “Fix typo”`.
    pub what: String,
    pub step: UndoStep,
    effect: Effect,
    /// The message of a new commit, which goes back to an empty composer.
    pub message: Option<String>,
}

/// What the question adds to where the refs move.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Effect {
    Commit,
    Amend,
    /// Commits came in or were rewritten.
    Integrate,
    /// Like [`Self::Integrate`], and what was fetched stays.
    Pull,
    Reset(ResetMode),
    /// A checkout; `true` when it made the branch.
    Switch(bool),
    Other,
}

/// What `op` changes, when undoing it is offered at all.
pub fn change(op: &Op) -> Option<Change> {
    Some(match op {
        Op::Commit { .. } => Change::Commit,
        Op::Merge(..)
        | Op::Pull { .. }
        | Op::Rebase(_)
        | Op::EditCommits(_)
        | Op::UpdateFromBase { .. }
        | Op::CherryPick(_)
        | Op::Revert(_)
        | Op::ApplyPatches { .. }
        | Op::ContinueOrAbort { abort: false, .. } => Change::Integrate,
        Op::Reset { mode, .. } => Change::Reset(*mode),
        Op::Checkout(_)
        | Op::CheckoutRemote { .. }
        | Op::CheckoutDetached(_)
        | Op::CheckoutRequest { .. }
        | Op::CreateBranch { checkout: true, .. } => Change::Switch,
        Op::CreateBranch { name, .. } => Change::CreateBranch(name.clone()),
        Op::DeleteBranch { name, .. } => Change::DeleteBranch(name.clone()),
        Op::RenameBranch { old, new } => Change::RenameBranch {
            old: old.clone(),
            new: new.clone(),
        },
        Op::CreateTag { name, .. } => Change::CreateTag(name.clone()),
        Op::DeleteTag(name) => Change::DeleteTag(name.clone()),
        Op::StashDrop(oid) => Change::DropStash(*oid),
        _ => return None,
    })
}

/// `op` as the words after "Undo".
fn described(op: &Op) -> String {
    match op {
        Op::Commit { message, amend, .. } => {
            let subject = message.trim().lines().next().unwrap_or_default();
            let subject = canopy_core::cli::redact_known_tokens(subject);
            if *amend {
                format!("amend of “{subject}”")
            } else {
                format!("commit “{subject}”")
            }
        }
        Op::Merge(target, _) => format!("merge of {}", short(target)),
        Op::Rebase(onto) => format!("rebase onto {}", short(onto)),
        Op::Pull { .. } => "pull".into(),
        Op::UpdateFromBase { base, .. } => format!("update from {}", short(base)),
        Op::EditCommits(_) => "commit edits".into(),
        Op::ContinueOrAbort { state, .. } => match state {
            RepoState::Rebase => "rebase",
            RepoState::CherryPick => "cherry-pick",
            RepoState::Revert => "revert",
            RepoState::ApplyMailbox => "applied patches",
            _ => "merge",
        }
        .into(),
        Op::CherryPick(oid) => format!("cherry-pick of {}", short_id(*oid)),
        Op::Revert(oid) => format!("revert of {}", short_id(*oid)),
        Op::ApplyPatches { .. } => "applied patches".into(),
        Op::Reset { mode, .. } => format!("{} reset", mode.label().to_lowercase()),
        Op::Checkout(branch) | Op::CheckoutRequest { branch, .. } => {
            format!("checkout of {}", short(branch))
        }
        Op::CheckoutRemote { remote, branch } => format!("checkout of {remote}/{branch}"),
        Op::CheckoutDetached(oid) => format!("checkout of {}", short_id(*oid)),
        Op::CreateBranch { name, .. } => format!("new branch {name}"),
        Op::DeleteBranch { name, .. } => format!("deletion of branch {name}"),
        Op::RenameBranch { old, new } => format!("rename of {old} to {new}"),
        Op::CreateTag { name, .. } => format!("new tag {name}"),
        Op::DeleteTag(name) => format!("deletion of tag {name}"),
        Op::StashDrop(_) => "dropped stash".into(),
        other => other.label().to_lowercase(),
    }
}

/// A branch as people name it, for one given as a full ref.
fn short(name: &str) -> &str {
    ["refs/heads/", "refs/remotes/", "refs/tags/"]
        .iter()
        .find_map(|at| name.strip_prefix(at))
        .unwrap_or(name)
}

/// What to say about an operation, taken from it before it runs.
#[derive(Debug, Clone)]
pub struct Named {
    what: String,
    effect: Effect,
    message: Option<String>,
}

impl Named {
    pub fn new(op: &Op) -> Self {
        let effect = match op {
            Op::Commit { amend: true, .. } => Effect::Amend,
            Op::Commit { .. } => Effect::Commit,
            Op::Pull { .. } | Op::UpdateFromBase { .. } => Effect::Pull,
            Op::Reset { mode, .. } => Effect::Reset(*mode),
            Op::CreateBranch { checkout: true, .. } | Op::CheckoutRequest { .. } => {
                Effect::Switch(true)
            }
            Op::Checkout(_) | Op::CheckoutRemote { .. } | Op::CheckoutDetached(_) => {
                Effect::Switch(false)
            }
            Op::CreateBranch { .. }
            | Op::DeleteBranch { .. }
            | Op::RenameBranch { .. }
            | Op::CreateTag { .. }
            | Op::DeleteTag(_)
            | Op::StashDrop(_) => Effect::Other,
            _ => Effect::Integrate,
        };
        Self {
            what: described(op),
            effect,
            message: match op {
                Op::Commit {
                    message,
                    amend: false,
                    ..
                } => Some(message.clone()),
                _ => None,
            },
        }
    }

    /// The finished operation, with how to undo it.
    pub fn finished(self, step: UndoStep) -> LastOperation {
        static NEXT: AtomicU64 = AtomicU64::new(1);
        // A commit that ended a merge takes the merge's commits with it: nothing stays staged.
        let merged = matches!(
            step,
            UndoStep::Move {
                kind: MoveKind::Keep,
                ..
            }
        ) && self.effect == Effect::Commit;
        LastOperation {
            id: NEXT.fetch_add(1, Ordering::Relaxed),
            what: self.what,
            step,
            effect: if merged {
                Effect::Integrate
            } else {
                self.effect
            },
            message: self.message.filter(|_| !merged),
        }
    }
}

impl LastOperation {
    /// Whether this is the commit with the short ID `id`.
    pub fn made(&self, id: &str) -> bool {
        matches!(
            self.effect,
            Effect::Commit | Effect::Amend | Effect::Integrate
        ) && matches!(&self.step, UndoStep::Move { from, .. } if short_id(*from) == id)
    }

    /// The question asked before anything changes.
    pub fn question(&self, repo: &Path, snapshot: Option<&RepoSnapshot>) -> Dialog {
        Dialog::Confirm {
            title: format!("Undo {}?", self.what),
            body: self.effect(snapshot),
            confirm: "Undo".into(),
            danger: false,
            repo: repo.to_path_buf(),
            op: Op::Undo(Box::new(self.clone())),
        }
    }

    /// Where things go back to, and what does not come back.
    fn effect(&self, snapshot: Option<&RepoSnapshot>) -> String {
        match &self.step {
            UndoStep::Move {
                branch, from, to, ..
            } => {
                let name = branch.as_deref().unwrap_or("HEAD");
                let mut text = format!(
                    "{name} moves from {} back to {}. {}",
                    short_id(*from),
                    short_id(*to),
                    self.files()
                );
                if let Some(upstream) = snapshot.and_then(|s| self.published(s)) {
                    text = format!(
                        "{text} {upstream} already has what this undoes: {name} no longer matches \
                         it, and undoing changes nothing there."
                    );
                }
                text
            }
            UndoStep::Switch { from, to } => {
                let to = match to {
                    Place::Branch(name) => name.clone(),
                    Place::Commit(oid) => format!("{} (detached HEAD)", short_id(*oid)),
                };
                let made = match &from.branch {
                    Some(name) if self.effect == Effect::Switch(true) => {
                        format!(" The branch {name} stays.")
                    }
                    _ => String::new(),
                };
                format!(
                    "Checks out {to} again, from {}. Uncommitted changes come along; Git refuses \
                     if one of them would be overwritten.{made}",
                    at(from)
                )
            }
            UndoStep::DeleteBranch { name, tip } => {
                format!("Deletes the branch {name}, which is at {}.", short_id(*tip))
            }
            UndoStep::CreateBranch { name, tip } => format!(
                "Creates the branch {name} again at {}. Its upstream setting and its reflog were \
                 deleted with it and do not come back.",
                short_id(*tip)
            ),
            UndoStep::RenameBranch { from, to, tip } => {
                format!("Renames {from}, at {}, back to {to}.", short_id(*tip))
            }
            UndoStep::DeleteTag { name, object } => {
                format!("Deletes the tag {name}, which is at {}.", short_id(*object))
            }
            UndoStep::CreateTag { name, object } => {
                format!("Creates the tag {name} again at {}.", short_id(*object))
            }
            UndoStep::StoreStash { oid, message } => format!(
                "Puts the stash “{message}” ({}) back, first in the list.",
                short_id(*oid)
            ),
        }
    }

    /// What a moving branch means for the files, the staged changes and what a hard reset threw
    /// away.
    fn files(&self) -> &'static str {
        const KEPT: &str = "Uncommitted changes stay in your files, but none stay staged; Git \
                            refuses if one of them would be overwritten.";
        match self.effect {
            Effect::Commit => "The commit's changes stay staged.",
            Effect::Amend => "What the amend added stays staged.",
            Effect::Reset(ResetMode::Soft) => "Your files and what is staged do not change.",
            Effect::Reset(ResetMode::Mixed) => {
                "Your files do not change. What was staged before the reset is not staged again."
            }
            Effect::Reset(ResetMode::Hard) => {
                "What you changed since stays in your files. Uncommitted changes the reset \
                 discarded cannot be restored."
            }
            Effect::Pull => {
                "The new commits leave the branch, and what was fetched stays. Uncommitted \
                 changes stay in your files, but none stay staged; Git refuses if one of them \
                 would be overwritten."
            }
            Effect::Integrate | Effect::Switch(_) | Effect::Other => KEPT,
        }
    }

    /// The upstream that already has the commits this takes off the branch. A pull's came from
    /// there, and a reset's undo brings commits back.
    fn published(&self, snapshot: &RepoSnapshot) -> Option<String> {
        if !matches!(
            self.effect,
            Effect::Commit | Effect::Amend | Effect::Integrate
        ) {
            return None;
        }
        let head = snapshot.branches.iter().find(|branch| branch.is_head)?;
        head.upstream.clone().filter(|_| head.ahead == 0)
    }

    /// What the notification says once it is undone.
    pub fn undone(&self) -> String {
        match &self.step {
            UndoStep::Move { branch, to, .. } => format!(
                "{} is at {} again.",
                branch.as_deref().unwrap_or("HEAD"),
                short_id(*to)
            ),
            UndoStep::Switch { to, .. } => match to {
                Place::Branch(name) => format!("{name} is checked out again."),
                Place::Commit(oid) => format!("{} is checked out again.", short_id(*oid)),
            },
            _ => String::new(),
        }
    }
}

/// What is checked out, by branch or commit.
fn at(head: &HeadInfo) -> String {
    match (&head.branch, head.oid) {
        (Some(name), _) => name.clone(),
        (None, Some(oid)) => short_id(oid),
        (None, None) => "HEAD".to_owned(),
    }
}

#[cfg(test)]
mod tests {
    use canopy_core::{BranchInfo, Oid};

    use super::*;

    fn oid(digit: u8) -> Oid {
        Oid::from_str(&char::from(b'0' + digit).to_string().repeat(40)).expect("an oid")
    }

    fn moved(kind: MoveKind) -> UndoStep {
        UndoStep::Move {
            branch: Some("main".into()),
            from: oid(1),
            to: oid(2),
            kind,
        }
    }

    /// The title and body of the question about `op`.
    fn asked(op: &Op, step: &UndoStep, snapshot: Option<&RepoSnapshot>) -> (String, String) {
        let last = Named::new(op).finished(step.clone());
        match last.question(Path::new("/work/mote"), snapshot) {
            Dialog::Confirm {
                title,
                body,
                repo,
                op: Op::Undo(undone),
                ..
            } => {
                assert_eq!(repo, Path::new("/work/mote"));
                assert_eq!(undone.step, *step);
                (title, body)
            }
            other => panic!("a confirmation: {other:?}"),
        }
    }

    fn commit(message: &str, amend: bool) -> Op {
        Op::Commit {
            message: message.into(),
            amend,
            signoff: false,
        }
    }

    /// The question names the operation, the branch and both commits.
    #[test]
    fn the_question_names_the_operation_the_ref_and_both_commits() {
        let (title, body) = asked(
            &commit("Fix typo\n\nIn the README.", false),
            &moved(MoveKind::Soft),
            None,
        );
        assert_eq!(title, "Undo commit “Fix typo”?");
        assert_eq!(
            body,
            "main moves from 1111111 back to 2222222. The commit's changes stay staged."
        );
        let (title, body) = asked(
            &Op::Merge(
                "refs/heads/topic".into(),
                canopy_core::MergeMode::NoFastForward,
            ),
            &moved(MoveKind::Keep),
            None,
        );
        assert_eq!(title, "Undo merge of topic?");
        assert!(
            body.starts_with("main moves from 1111111 back to 2222222."),
            "{body}"
        );
        assert!(body.contains("none stay staged"), "{body}");
        let detached = UndoStep::Move {
            branch: None,
            from: oid(1),
            to: oid(2),
            kind: MoveKind::Soft,
        };
        let (_, body) = asked(&commit("x", true), &detached, None);
        assert!(body.starts_with("HEAD moves from 1111111"), "{body}");
        let (title, body) = asked(
            &Op::DeleteBranch {
                name: "topic".into(),
                force: true,
            },
            &UndoStep::CreateBranch {
                name: "topic".into(),
                tip: oid(3),
            },
            None,
        );
        assert_eq!(title, "Undo deletion of branch topic?");
        assert!(
            body.starts_with("Creates the branch topic again at 3333333."),
            "{body}"
        );
        assert!(body.contains("do not come back"), "{body}");
    }

    /// A hard reset's question says what is lost for good, and no question offers to bring back
    /// what was never committed.
    #[test]
    fn no_question_promises_discarded_changes() {
        let reset = |mode| Op::Reset { oid: oid(1), mode };
        let (_, body) = asked(&reset(ResetMode::Hard), &moved(MoveKind::Keep), None);
        assert!(
            body.ends_with("Uncommitted changes the reset discarded cannot be restored."),
            "{body}"
        );
        for (op, step) in [
            (commit("x", false), moved(MoveKind::Soft)),
            (commit("x", true), moved(MoveKind::Soft)),
            (reset(ResetMode::Soft), moved(MoveKind::Soft)),
            (reset(ResetMode::Mixed), moved(MoveKind::Mixed)),
            (reset(ResetMode::Hard), moved(MoveKind::Keep)),
            (Op::Rebase("topic".into()), moved(MoveKind::Keep)),
            (Op::Revert(oid(1)), moved(MoveKind::Keep)),
        ] {
            let (_, body) = asked(&op, &step, None);
            for promise in ["restores", "bring back", "discarded changes come back"] {
                assert!(!body.contains(promise), "{body}");
            }
        }
        for op in [
            Op::Discard(Vec::new()),
            Op::StageAll,
            Op::UnstageAll,
            Op::Push,
            Op::StashSave {
                message: None,
                untracked: true,
            },
            Op::StashApply {
                index: 0,
                pop: true,
            },
            Op::ContinueOrAbort {
                state: RepoState::Merge,
                abort: true,
            },
        ] {
            assert_eq!(change(&op), None, "{op:?}");
        }
    }

    /// An undone commit the upstream already has is said to be there, and a pull's is not: that
    /// is where it came from.
    #[test]
    fn a_published_commit_is_named_as_published() {
        let head = |ahead| RepoSnapshot {
            branches: vec![BranchInfo {
                name: "main".into(),
                target: Some(oid(1)),
                is_head: true,
                upstream: Some("origin/main".into()),
                ahead,
                behind: 0,
                worktree: None,
            }],
            ..RepoSnapshot::default()
        };
        let body = |op: &Op, kind, ahead| asked(op, &moved(kind), Some(&head(ahead))).1;
        let op = commit("x", false);
        assert!(body(&op, MoveKind::Soft, 0).contains("origin/main already has"));
        assert!(!body(&op, MoveKind::Soft, 1).contains("origin/main"));
        let pull = Op::Pull {
            strategy: canopy_core::PullStrategy::Merge,
            follow_config: false,
            prune: false,
            checked: None,
        };
        let said = body(&pull, MoveKind::Keep, 0);
        assert!(!said.contains("origin/main"), "{said}");
        assert!(said.contains("what was fetched stays"), "{said}");
    }

    /// The message goes back to the composer for a commit, not for one that ended a merge.
    #[test]
    fn a_new_commit_keeps_its_message() {
        let message = |op: &Op, kind| Named::new(op).finished(moved(kind)).message;
        assert_eq!(
            message(&commit("Fix typo\n\nBody", false), MoveKind::Soft).as_deref(),
            Some("Fix typo\n\nBody")
        );
        assert_eq!(message(&commit("Fix typo", true), MoveKind::Soft), None);
        assert_eq!(message(&commit("Merge x", false), MoveKind::Keep), None);
    }
}
