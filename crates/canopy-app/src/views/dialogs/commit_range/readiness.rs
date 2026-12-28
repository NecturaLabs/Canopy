//! Checks a plan against the local checkout before its button can start it. The operation checks
//! everything again when it runs.

use std::sync::{Arc, Weak};

use canopy_core::{
    CommitRange, HeadInfo, Oid, PlanAction, PlanRow, RangeStart, RebaseMessageDraft,
    RebaseMessageTarget, RebasePreparationError, RebaseReadinessError, ReviewUpstream,
    validate_rebase_plan,
};
use crossbeam_channel::{Receiver, Sender, TryRecvError, bounded};
use egui::Ui;

use super::{MESSAGE_DRAFTS, MessageEditor, working};
use crate::ui::kit::{Tone, surface::Callout};
use crate::worker::{RebaseReadinessInput, RebaseReadinessOutcome};

/// Tracks the exact active selections and their immutable draft versions, not the message text.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct Stamp {
    base: RangeStart,
    head: HeadInfo,
    upstream: ReviewUpstream,
    original: Vec<Oid>,
    plan: Vec<PlanRow>,
    messages: Vec<(RebaseMessageTarget, u64, u64)>,
}

pub(super) struct Input<'a> {
    pub stamp: Stamp,
    messages: Vec<(&'a str, Option<&'a str>)>,
}

impl Input<'_> {
    pub fn drafts(&self) -> Vec<RebaseMessageDraft> {
        self.stamp
            .messages
            .iter()
            .zip(&self.messages)
            .map(|((target, _, _), (text, receiver))| RebaseMessageDraft {
                target: target.clone(),
                text: (*text).to_owned(),
                receiver_reword: receiver.map(str::to_owned),
            })
            .collect()
    }
}

fn exceeds_draft_limit(plan: &[PlanRow]) -> bool {
    let mut new_group = true;
    let mut drafts = 0;
    for row in plan {
        match row.action {
            PlanAction::Reword => {
                drafts += 1;
                new_group = true;
            }
            PlanAction::Pick | PlanAction::Edit => new_group = true,
            PlanAction::Squash if new_group => {
                drafts += 1;
                new_group = false;
            }
            PlanAction::Squash | PlanAction::Fixup | PlanAction::Drop => {}
        }
        if drafts > MESSAGE_DRAFTS {
            return true;
        }
    }
    false
}

fn input<'a>(
    base: RangeStart,
    head: &HeadInfo,
    range: &CommitRange,
    plan: &[PlanRow],
    editor: &'a MessageEditor,
) -> Result<Input<'a>, RebasePreparationError> {
    let summary = validate_rebase_plan(range, plan).map_err(RebasePreparationError::Plan)?;
    if !summary.changed() {
        return Err(RebasePreparationError::Unchanged);
    }
    if summary.upstream_uncertain {
        return Err(RebasePreparationError::UpstreamNotVerified);
    }
    let Some((original, upstream, _)) = range.loaded() else {
        return Err(RebasePreparationError::DraftsDoNotMatch);
    };
    let mut versions = Vec::new();
    let mut messages = Vec::new();
    let mut first_squash = true;
    for row in plan {
        match row.action {
            PlanAction::Pick | PlanAction::Edit => first_squash = true,
            PlanAction::Reword => {
                let draft = editor
                    .drafts
                    .get(&row.oid)
                    .ok_or(RebasePreparationError::DraftsDoNotMatch)?;
                versions.push((RebaseMessageTarget::Reword(row.oid), 0, draft.revision));
                messages.push((draft.text.as_str(), None));
                first_squash = true;
            }
            PlanAction::Squash if first_squash => {
                let key = editor
                    .combined_key(range, plan, row.oid)
                    .ok_or(RebasePreparationError::DraftsDoNotMatch)?;
                let stored = editor
                    .combined
                    .drafts
                    .get(&key)
                    .ok_or(RebasePreparationError::DraftsDoNotMatch)?;
                let source = if key.group.receiver.action == PlanAction::Reword {
                    Some(
                        editor
                            .drafts
                            .get(&key.group.receiver.oid)
                            .ok_or(RebasePreparationError::DraftsDoNotMatch)?
                            .text
                            .as_str(),
                    )
                } else {
                    None
                };
                versions.push((
                    RebaseMessageTarget::Squash {
                        group: key.group,
                        span: key.span,
                    },
                    stored.ordinal,
                    stored.draft.revision,
                ));
                messages.push((stored.draft.text.as_str(), source));
                first_squash = false;
            }
            PlanAction::Fixup | PlanAction::Drop | PlanAction::Squash => {}
        }
    }
    Ok(Input {
        stamp: Stamp {
            base,
            head: head.clone(),
            upstream,
            original: original.iter().map(|row| row.oid).collect(),
            plan: plan.to_vec(),
            messages: versions,
        },
        messages,
    })
}

#[derive(Clone, Debug)]
enum Receipt {
    Ready,
    Blocked(&'static str),
}

#[derive(Clone, Debug, Default)]
pub(super) struct Readiness {
    stamp: Option<Stamp>,
    reply: Option<Receiver<RebaseReadinessOutcome>>,
    wanted: Option<Arc<()>>,
    receipt: Option<Receipt>,
    input: Option<Box<RebaseReadinessInput>>,
}

pub(super) struct Request {
    pub input: Box<RebaseReadinessInput>,
    pub reply: Sender<RebaseReadinessOutcome>,
    pub wanted: Weak<()>,
}

/// What the plan would run, or why it cannot start.
pub(super) fn candidate<'a>(
    base: RangeStart,
    head: &HeadInfo,
    range: &CommitRange,
    plan: &[PlanRow],
    editor: &'a MessageEditor,
) -> Result<Input<'a>, &'static str> {
    if exceeds_draft_limit(plan) {
        return Err(
            "A plan can hold four messages. Use fewer Reword commits or Squash groups, then edit the rest in a second round.",
        );
    }
    input(base, head, range, plan, editor).map_err(preparation_problem)
}

impl Readiness {
    /// The check under way, or why it refused the plan.
    pub fn show(&self, ui: &mut Ui) {
        if self.checking() {
            working(ui, "Checking the plan against this checkout…");
        } else if let Some(Receipt::Blocked(problem)) = &self.receipt {
            Callout::new(Tone::Warning, *problem).show(ui);
        }
    }

    pub fn checking(&self) -> bool {
        self.reply.is_some()
    }

    pub fn begin(&mut self, stamp: Stamp, drafts: Vec<RebaseMessageDraft>) -> Request {
        let (reply, receive) = bounded(1);
        let gate = Arc::new(());
        let wanted = Arc::downgrade(&gate);
        let input = Box::new(RebaseReadinessInput {
            base: stamp.base,
            expected: stamp.head.clone(),
            pinned_order: stamp.original.clone(),
            pinned_upstream: stamp.upstream,
            plan: stamp.plan.clone(),
            drafts,
        });
        self.stamp = Some(stamp);
        self.reply = Some(receive);
        self.wanted = Some(gate);
        self.receipt = None;
        self.input = Some(input.clone());
        Request {
            input,
            reply,
            wanted,
        }
    }

    /// The exact plan and messages that passed the check, while nothing about them changed.
    pub fn passed(&self) -> Option<&RebaseReadinessInput> {
        matches!(self.receipt, Some(Receipt::Ready))
            .then_some(self.input.as_deref())
            .flatten()
    }

    pub fn sync(&mut self, current: Option<&Stamp>) {
        if self.stamp.as_ref() != current {
            *self = Self::default();
            return;
        }
        let Some(reply) = &self.reply else { return };
        let outcome = match reply.try_recv() {
            Ok(outcome) => Some(outcome),
            Err(TryRecvError::Empty) => return,
            Err(TryRecvError::Disconnected) => None,
        };
        self.reply = None;
        self.wanted = None;
        self.receipt = Some(match outcome {
            Some(RebaseReadinessOutcome::Checked(Ok(()))) => Receipt::Ready,
            Some(RebaseReadinessOutcome::Untrusted) => {
                Receipt::Blocked("Trust this repository to edit its commits.")
            }
            Some(
                RebaseReadinessOutcome::Stale
                | RebaseReadinessOutcome::Checked(Err(RebaseReadinessError::Stale)),
            ) => Receipt::Blocked(
                "The branch or the checkout changed, so this plan no longer fits. Close this and open it again.",
            ),
            Some(RebaseReadinessOutcome::Checked(Err(RebaseReadinessError::Dirty))) => {
                Receipt::Blocked(
                    "Commit or stash your changes first. Autostash is off, so Git won’t set them aside.",
                )
            }
            Some(RebaseReadinessOutcome::Checked(Err(RebaseReadinessError::PartialClone))) => {
                Receipt::Blocked("Canopy can’t edit commits in a partial clone yet.")
            }
            Some(RebaseReadinessOutcome::Checked(Err(RebaseReadinessError::Preparation(
                error,
            )))) => Receipt::Blocked(preparation_problem(error)),
            Some(RebaseReadinessOutcome::Checked(Err(RebaseReadinessError::Unavailable)))
            | None => {
                Receipt::Blocked("Canopy couldn’t read the state of the working tree. Try again.")
            }
        });
    }
}

fn preparation_problem(error: RebasePreparationError) -> &'static str {
    match error {
        RebasePreparationError::Plan(_) => {
            "Put a commit you’re keeping before Squash or Fixup, and keep at least one commit."
        }
        RebasePreparationError::Unchanged => "Change an action or move a commit first.",
        RebasePreparationError::UpstreamNotVerified => {
            "Canopy couldn’t tell which commits are already on the upstream. Fetch, then open this again."
        }
        RebasePreparationError::DraftsDoNotMatch => {
            "Open the message of every Reword and Squash group first."
        }
        RebasePreparationError::RewordChanged => {
            "Open the combined message again after changing the receiving Reword draft."
        }
        RebasePreparationError::UnsupportedMessage => {
            "Every message must be non-blank and contain only supported text."
        }
        RebasePreparationError::MessagesTooLarge => {
            "The messages are too long together. Shorten one."
        }
    }
}

#[cfg(test)]
mod tests {
    use canopy_core::{ReviewCommit, prepare_rebase_plan};

    use super::*;
    use crate::views::dialogs::commit_range::{MessageDraft, StoredCombined};

    fn fixture() -> (RangeStart, HeadInfo, CommitRange, Vec<PlanRow>) {
        let [base, receiver, squash] =
            [1, 2, 3].map(|byte| Oid::from_bytes(&[byte; 20]).expect("fixture ID"));
        let head = HeadInfo {
            branch: Some("main".into()),
            oid: Some(squash),
            detached: false,
        };
        let range = CommitRange::Ready(
            [receiver, squash]
                .into_iter()
                .map(|oid| ReviewCommit {
                    oid,
                    subject: "Fixture commit".into(),
                    author: "Fixture Author".into(),
                    time: 1,
                })
                .collect(),
            ReviewUpstream::NotConfigured,
        );
        let plan = vec![
            PlanRow {
                oid: receiver,
                action: PlanAction::Reword,
            },
            PlanRow {
                oid: squash,
                action: PlanAction::Squash,
            },
        ];
        (base.into(), head, range, plan)
    }

    #[test]
    fn draft_limit_counts_rewords_and_combined_groups_not_individual_folds() {
        use PlanAction::{Drop, Fixup, Reword, Squash};

        let oid = Oid::from_bytes(&[1; 20]).expect("fixture ID");
        let rows = |actions: &[PlanAction]| {
            actions
                .iter()
                .map(|&action| PlanRow { oid, action })
                .collect::<Vec<_>>()
        };
        assert!(!exceeds_draft_limit(&rows(&[
            Reword, Fixup, Squash, Drop, Squash, Reword, Squash
        ])));
        assert!(exceeds_draft_limit(&rows(&[
            Reword, Fixup, Squash, Drop, Squash, Reword, Squash, Reword
        ])));
        assert!(exceeds_draft_limit(&rows(&[Reword; MESSAGE_DRAFTS + 1])));
    }

    #[test]
    fn readiness_uses_exact_active_messages_including_an_unedited_reword_receiver() {
        let (base, head, range, mut plan) = fixture();
        let mut editor = MessageEditor::default();
        assert!(matches!(
            input(base, &head, &range, &plan, &editor),
            Err(RebasePreparationError::DraftsDoNotMatch)
        ));
        let receiver = plan[0].oid;
        let original = "Receiver\n\n\tBody\n";
        editor.drafts.insert(
            receiver,
            MessageDraft {
                original: original.into(),
                text: original.into(),
                rejected: None,
                revision: 0,
            },
        );

        let current = editor
            .combined_key(&range, &plan, plan[1].oid)
            .expect("ready group");
        let mut dormant = current.clone();
        dormant.receiver_revision = Some(3);
        for (ordinal, key, text) in [
            (1, current, "Edited combination\n"),
            (2, dormant, "Dormant draft"),
        ] {
            editor.combined.drafts.insert(
                key,
                StoredCombined {
                    ordinal,
                    draft: MessageDraft {
                        original: "Combined original\n".into(),
                        text: text.into(),
                        rejected: None,
                        revision: 0,
                    },
                },
            );
        }
        let candidate = input(base, &head, &range, &plan, &editor).expect("active drafts");
        let drafts = candidate.drafts();
        assert_eq!(drafts.len(), 2);
        assert_eq!(drafts[0].text, original);
        assert_eq!(drafts[1].receiver_reword.as_deref(), Some(original));
        assert_eq!(drafts[1].text, "Edited combination\n");
        let _ = prepare_rebase_plan(&range, &plan, &drafts).expect("exact active messages");
        plan[1].action = PlanAction::Fixup;
        let candidate = input(base, &head, &range, &plan, &editor).expect("Reword only");
        assert_eq!(candidate.drafts(), [drafts[0].clone()]);
    }

    #[test]
    fn only_a_passed_check_of_this_exact_plan_can_start_it() {
        let (base, head, range, mut plan) = fixture();
        plan[0].action = PlanAction::Edit;
        plan[1].action = PlanAction::Drop;
        let editor = MessageEditor::default();
        let stamp = |plan: &[PlanRow]| {
            input(base, &head, &range, plan, &editor)
                .expect("a plan")
                .stamp
        };
        let mut readiness = Readiness::default();
        let request = readiness.begin(stamp(&plan), Vec::new());
        assert!(readiness.passed().is_none(), "still checking");
        request
            .reply
            .try_send(RebaseReadinessOutcome::Checked(Ok(())))
            .expect("the answer");
        readiness.sync(Some(&stamp(&plan)));
        assert_eq!(readiness.passed().expect("passed").plan, plan);
        plan[1].action = PlanAction::Fixup;
        readiness.sync(Some(&stamp(&plan)));
        assert!(readiness.passed().is_none(), "the plan changed");

        let request = readiness.begin(stamp(&plan), Vec::new());
        request
            .reply
            .try_send(RebaseReadinessOutcome::Checked(Err(
                RebaseReadinessError::Dirty,
            )))
            .expect("the answer");
        readiness.sync(Some(&stamp(&plan)));
        assert!(readiness.passed().is_none(), "the check failed");
    }

    #[test]
    fn the_starting_button_counts_what_it_rewrites_and_drops() {
        use crate::views::dialogs::commit_range::start_label;
        let (_, _, range, mut plan) = fixture();
        plan[0].action = PlanAction::Pick;
        plan[1].action = PlanAction::Pick;
        assert_eq!(start_label(&range, &plan), "Rewrite commits");
        plan[1].action = PlanAction::Drop;
        assert_eq!(start_label(&range, &plan), "Drop 1 commit");
        plan[0].action = PlanAction::Reword;
        assert_eq!(start_label(&range, &plan), "Rewrite 1 commit, drop 1");
        plan[1].action = PlanAction::Pick;
        assert_eq!(start_label(&range, &plan), "Rewrite 2 commits");
    }

    #[test]
    fn changing_a_draft_version_cancels_the_bound_readiness_receipt() {
        let (base, head, range, mut plan) = fixture();
        plan[1].action = PlanAction::Pick;
        let receiver = plan[0].oid;
        let mut editor = MessageEditor::default();
        editor.drafts.insert(
            receiver,
            MessageDraft {
                original: "Original".into(),
                text: "Edited".into(),
                rejected: None,
                revision: 1,
            },
        );
        let candidate = input(base, &head, &range, &plan, &editor).expect("candidate");
        let drafts = candidate.drafts();
        let mut readiness = Readiness::default();
        let request = readiness.begin(candidate.stamp, drafts);
        assert!(request.wanted.upgrade().is_some());
        assert_eq!(request.input.drafts[0].text, "Edited");
        assert!(!format!("{readiness:?}").contains("Edited"));
        let draft = editor.drafts.get_mut(&receiver).expect("draft");
        draft.text = "Different".into();
        draft.revision += 1;
        let new = input(base, &head, &range, &plan, &editor).expect("edited candidate");
        readiness.sync(Some(&new.stamp));
        assert!(request.wanted.upgrade().is_none());
        assert!(
            request
                .reply
                .try_send(RebaseReadinessOutcome::Untrusted)
                .is_err()
        );
        assert!(readiness.receipt.is_none());
    }
}
