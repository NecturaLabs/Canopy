//! Checks a plan against the local checkout before its button can start it. The operation checks
//! everything again when it runs.

use std::sync::{Arc, Weak};

use canopy_core::{
    CommitRange, HeadInfo, Oid, PlanAction, PlanRow, RebaseMessageDraft, RebaseMessageTarget,
    RebasePreparationError, RebaseReadinessError, ReviewUpstream, validate_rebase_plan,
};
use crossbeam_channel::{Receiver, Sender, TryRecvError, bounded};
use egui::Ui;

use super::{MESSAGE_DRAFTS, MessageEditor, note, working};
use crate::ui::kit::{Button, Size, Tone, surface::Callout};
use crate::ui::theme::palette;
use crate::worker::{RebaseReadinessInput, RebaseReadinessOutcome};

/// Tracks the exact active selections and their immutable draft versions, not the message text.
#[derive(Clone, Debug, PartialEq, Eq)]
struct Stamp {
    base: Oid,
    head: HeadInfo,
    upstream: ReviewUpstream,
    original: Vec<Oid>,
    plan: Vec<PlanRow>,
    messages: Vec<(RebaseMessageTarget, u64, u64)>,
}

struct Input<'a> {
    stamp: Stamp,
    messages: Vec<(&'a str, Option<&'a str>)>,
}

impl Input<'_> {
    fn drafts(&self) -> Vec<RebaseMessageDraft> {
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
    base: Oid,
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
    let CommitRange::Ready(original, upstream) = range else {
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
            upstream: *upstream,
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

impl Readiness {
    pub fn show(
        &mut self,
        ui: &mut Ui,
        base: Oid,
        head: &HeadInfo,
        range: Option<&CommitRange>,
        plan: Option<&[PlanRow]>,
        editor: &MessageEditor,
    ) -> Option<Request> {
        let Some((range, plan)) = range.zip(plan) else {
            *self = Self::default();
            return None;
        };
        let candidate = if exceeds_draft_limit(plan) {
            Err(
                "This plan needs more message drafts than Canopy can keep open. Use fewer Reword steps or Squash groups, then try again.",
            )
        } else {
            input(base, head, range, plan, editor).map_err(preparation_problem)
        };
        self.sync(candidate.as_ref().ok().map(|input| &input.stamp));
        let blocked = candidate.as_ref().err().copied();
        let clicked = Button::new("Check plan")
            .secondary()
            .size(Size::Sm)
            .id_salt("review-rebase-readiness")
            .enabled(blocked.is_none() && self.reply.is_none())
            .disabled_reason(blocked.unwrap_or("A check is already running."))
            .show(ui)
            .clicked();
        if clicked && let Ok(candidate) = candidate {
            let drafts = candidate.drafts();
            return Some(self.begin(candidate.stamp, drafts));
        }

        let p = palette(ui.ctx());
        if let Some(problem) = blocked {
            note(ui, problem, p.text_dim);
        } else if self.reply.is_some() {
            working(ui, "Checking the plan against this local checkout…");
        } else if let Some(receipt) = &self.receipt {
            match receipt {
                Receipt::Ready => note(ui, "The plan is ready to run.", p.text),
                Receipt::Blocked(problem) => {
                    Callout::new(Tone::Warning, *problem).show(ui);
                }
            }
        }
        None
    }

    fn begin(&mut self, stamp: Stamp, drafts: Vec<RebaseMessageDraft>) -> Request {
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

    fn sync(&mut self, current: Option<&Stamp>) {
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
                "The checkout, reviewed range, or cached upstream facts changed. Close this review and open it again.",
            ),
            Some(RebaseReadinessOutcome::Checked(Err(RebaseReadinessError::Dirty))) => {
                Receipt::Blocked(
                    "Commit or stash your changes, then check again. Autostash is off, so Git won’t set them aside.",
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
                Receipt::Blocked("Canopy couldn’t verify the local checkout or working status.")
            }
        });
    }
}

fn preparation_problem(error: RebasePreparationError) -> &'static str {
    match error {
        RebasePreparationError::Plan(_) => "Fix the plan before checking it.",
        RebasePreparationError::Unchanged => "Change an action or move a commit first.",
        RebasePreparationError::UpstreamNotVerified => {
            "The local upstream could not be fully verified. No fetch was run."
        }
        RebasePreparationError::DraftsDoNotMatch => {
            "Open the message of every Reword and Squash group before checking the plan."
        }
        RebasePreparationError::RewordChanged => {
            "Open the combined message again after changing the receiving Reword draft."
        }
        RebasePreparationError::UnsupportedMessage => {
            "Every message must be non-blank and contain only supported text."
        }
        RebasePreparationError::MessagesTooLarge => {
            "The messages exceed the preparation size limit."
        }
    }
}

#[cfg(test)]
mod tests {
    use canopy_core::{ReviewCommit, prepare_rebase_plan};

    use super::*;
    use crate::views::dialogs::commit_range::{MessageDraft, StoredCombined};

    fn fixture() -> (Oid, HeadInfo, CommitRange, Vec<PlanRow>) {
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
        (base, head, range, plan)
    }

    #[test]
    fn draft_limit_counts_rewords_and_combined_groups_not_individual_folds() {
        use PlanAction::{Drop, Fixup, Reword, Squash};

        let (oid, ..) = fixture();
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
