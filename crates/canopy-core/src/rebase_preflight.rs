//! Pure preparation of an exact rebase plan for review. Nothing executes a prepared plan.

use std::collections::HashMap;
use std::fmt;

use crate::{
    CommitRange, MAX_REVIEW_MESSAGE_BYTES, Oid, PlanAction, PlanError, PlanRow, PlanSummary,
    ReviewUpstream, SquashMessageGroup, squash_message_group, supports_review_message_text,
    validate_rebase_plan,
};

/// Maximum bytes of edited messages and receiver snapshots in one prepared plan.
const MAX_PLAN_MESSAGE_BYTES: usize = 256 * 1024;

/// Identifies the exact text that a candidate execution would need.
#[derive(Clone, Debug, Hash, PartialEq, Eq)]
pub enum RebaseMessageTarget {
    /// The replacement message of one Reword commit.
    Reword(Oid),
    /// The final message of one exact Squash group.
    Squash {
        /// Receiver and the ordered Squash contributions.
        group: SquashMessageGroup,
        /// Exact plan rows from the receiver through the last fold or drop before the next
        /// receiver. Fixup and Drop contribute no text but do invalidate a changed draft.
        span: Vec<PlanRow>,
    },
}

/// An unsaved message draft and the Reword source, if any, used to build a Squash draft.
#[derive(Clone, PartialEq, Eq)]
pub struct RebaseMessageDraft {
    /// Commit or exact ordered group the text is intended for.
    pub target: RebaseMessageTarget,
    /// The user's reviewed message, kept exactly as authored.
    pub text: String,
    /// Exact receiving Reword text the group started from, absent for a Reword draft or a
    /// Squash group whose receiver is Pick. This is compared against the current Reword draft.
    pub receiver_reword: Option<String>,
}

impl fmt::Debug for RebaseMessageDraft {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("RebaseMessageDraft")
            .field("target", &self.target)
            .finish_non_exhaustive()
    }
}

/// Why an offline plan is not ready to be considered for execution.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RebasePreparationError {
    /// The range or sequence failed the ordinary plan checks.
    Plan(PlanError),
    /// All rows have their original order and Pick action.
    Unchanged,
    /// Edit stops are outside the first execution boundary.
    EditStop,
    /// The configured upstream could not be fully checked. This does not mean unpublished.
    UpstreamNotVerified,
    /// A required Reword or Squash draft is missing, duplicated or not in the exact plan.
    DraftsDoNotMatch,
    /// The Squash draft was prepared from different receiving Reword text.
    RewordChanged,
    /// A supplied message is blank or contains text this editor cannot preserve.
    UnsupportedMessage,
    /// The draft text exceeds the per-message or aggregate byte budget.
    MessagesTooLarge,
}

/// An immutable reviewed order, message set and upstream snapshot.
///
/// This value is not authorization to run Git. A future executor must separately verify the
/// worktree, trust, ref, base and tip, check the tree state, and ask for confirmation.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PreparedRebasePlan {
    original_order: Vec<Oid>,
    rows: Vec<PlanRow>,
    messages: Vec<RebaseMessageDraft>,
    upstream: ReviewUpstream,
    summary: PlanSummary,
}

impl PreparedRebasePlan {
    /// Commit IDs as read from the pinned branch, oldest first.
    pub fn original_order(&self) -> &[Oid] {
        &self.original_order
    }

    /// Rows in execution order, tied to the original commit IDs.
    pub fn rows(&self) -> &[PlanRow] {
        &self.rows
    }

    /// Message drafts in plan order, not in the order the caller supplied them.
    pub fn messages(&self) -> &[RebaseMessageDraft] {
        &self.messages
    }

    /// Exact local upstream classification and any proven tip.
    pub fn upstream(&self) -> ReviewUpstream {
        self.upstream
    }

    /// Explicit drops and the earliest potentially affected original commit.
    pub fn summary(&self) -> &PlanSummary {
        &self.summary
    }
}

/// Validate and bind the exact action order, message drafts and local upstream to one plan.
/// Does not read a repository, start a program, or approve history changes.
pub fn prepare_rebase_plan(
    range: &CommitRange,
    plan: &[PlanRow],
    drafts: &[RebaseMessageDraft],
) -> Result<PreparedRebasePlan, RebasePreparationError> {
    let summary = validate_rebase_plan(range, plan).map_err(RebasePreparationError::Plan)?;
    if !summary.changed() {
        return Err(RebasePreparationError::Unchanged);
    }
    if summary.upstream_uncertain {
        return Err(RebasePreparationError::UpstreamNotVerified);
    }
    let CommitRange::Ready(original, upstream) = range else {
        return Err(RebasePreparationError::Plan(PlanError::InvalidRange));
    };
    let mut targets = Vec::new();
    let mut first_fold = true;
    for row in plan {
        match row.action {
            PlanAction::Pick => first_fold = true,
            PlanAction::Reword => {
                targets.push(RebaseMessageTarget::Reword(row.oid));
                first_fold = true;
            }
            PlanAction::Edit => return Err(RebasePreparationError::EditStop),
            PlanAction::Squash if first_fold => {
                let group = squash_message_group(range, plan, row.oid)
                    .map_err(RebasePreparationError::Plan)?
                    .ok_or(RebasePreparationError::DraftsDoNotMatch)?;
                let anchor = plan
                    .iter()
                    .position(|candidate| *candidate == group.receiver)
                    .ok_or(RebasePreparationError::DraftsDoNotMatch)?;
                let span = std::iter::once(plan[anchor])
                    .chain(plan[anchor + 1..].iter().copied().take_while(|row| {
                        matches!(
                            row.action,
                            PlanAction::Squash | PlanAction::Fixup | PlanAction::Drop
                        )
                    }))
                    .collect();
                targets.push(RebaseMessageTarget::Squash { group, span });
                first_fold = false;
            }
            PlanAction::Squash | PlanAction::Fixup | PlanAction::Drop => {}
        }
    }
    if drafts.len() != targets.len() {
        return Err(RebasePreparationError::DraftsDoNotMatch);
    }
    let mut bytes = 0;
    let mut by_target = HashMap::with_capacity(drafts.len());
    for draft in drafts {
        check_message(&draft.text, &mut bytes)?;
        if let Some(source) = &draft.receiver_reword {
            check_message(source, &mut bytes)?;
        }
        if by_target.insert(&draft.target, draft).is_some() {
            return Err(RebasePreparationError::DraftsDoNotMatch);
        }
    }
    let mut messages = Vec::with_capacity(targets.len());
    for target in targets {
        let draft = by_target
            .get(&target)
            .ok_or(RebasePreparationError::DraftsDoNotMatch)?;
        let source = match &target {
            RebaseMessageTarget::Squash { group, .. }
                if group.receiver.action == PlanAction::Reword =>
            {
                let target = RebaseMessageTarget::Reword(group.receiver.oid);
                Some(
                    by_target
                        .get(&target)
                        .ok_or(RebasePreparationError::DraftsDoNotMatch)?
                        .text
                        .as_str(),
                )
            }
            RebaseMessageTarget::Reword(_) | RebaseMessageTarget::Squash { .. } => None,
        };
        if draft.receiver_reword.as_deref() != source {
            return Err(RebasePreparationError::RewordChanged);
        }
        messages.push((*draft).clone());
    }
    Ok(PreparedRebasePlan {
        original_order: original.iter().map(|row| row.oid).collect(),
        rows: plan.to_vec(),
        messages,
        upstream: *upstream,
        summary,
    })
}

fn check_message(text: &str, bytes: &mut usize) -> Result<(), RebasePreparationError> {
    if text.len() > MAX_REVIEW_MESSAGE_BYTES
        || text.len() > MAX_PLAN_MESSAGE_BYTES.saturating_sub(*bytes)
    {
        return Err(RebasePreparationError::MessagesTooLarge);
    }
    if text.trim().is_empty() || !supports_review_message_text(text) {
        return Err(RebasePreparationError::UnsupportedMessage);
    }
    *bytes += text.len();
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ReviewCommit;

    fn oid(n: u8) -> Oid {
        Oid::from_bytes(&[n; 20]).expect("fixture ID")
    }

    fn fixture(upstream: ReviewUpstream) -> CommitRange {
        CommitRange::Ready(
            (1..=3)
                .map(|n| ReviewCommit {
                    oid: oid(n),
                    subject: format!("Commit {n}"),
                    author: "Fixture".into(),
                    time: 0,
                })
                .collect(),
            upstream,
        )
    }

    fn plan() -> [PlanRow; 3] {
        [PlanAction::Reword, PlanAction::Squash, PlanAction::Drop]
            .into_iter()
            .enumerate()
            .map(|(i, action)| PlanRow {
                oid: oid(u8::try_from(i + 1).expect("small fixture")),
                action,
            })
            .collect::<Vec<_>>()
            .try_into()
            .expect("three rows")
    }

    fn drafts(range: &CommitRange, plan: &[PlanRow]) -> [RebaseMessageDraft; 2] {
        let group = squash_message_group(range, plan, oid(2))
            .expect("plan")
            .expect("group");
        [
            RebaseMessageDraft {
                target: RebaseMessageTarget::Squash {
                    group,
                    span: plan.to_vec(),
                },
                text: "Combined\n\n\tFinal text\n".into(),
                receiver_reword: Some("Reworded\n\n".into()),
            },
            RebaseMessageDraft {
                target: RebaseMessageTarget::Reword(oid(1)),
                text: "Reworded\n\n".into(),
                receiver_reword: None,
            },
        ]
    }

    #[test]
    fn preparation_binds_exact_messages_order_and_local_upstream() {
        let upstream = |tip| ReviewUpstream::Checked {
            tip,
            count: 1,
            complete: true,
        };
        let range = fixture(upstream(oid(10)));
        let plan = plan();
        let edits = drafts(&range, &plan);
        let prepared = prepare_rebase_plan(&range, &plan, &edits).expect("eligible plan");
        assert_eq!(prepared.original_order(), [oid(1), oid(2), oid(3)]);
        assert_eq!(prepared.rows(), plan);
        assert_eq!(prepared.messages(), [edits[1].clone(), edits[0].clone()]);
        assert_eq!(prepared.summary().drops, 1);
        assert_eq!(prepared.summary().proven_upstream, [oid(1)]);
        assert_eq!(prepared.upstream(), upstream(oid(10)));
        assert_ne!(
            prepared,
            prepare_rebase_plan(&fixture(upstream(oid(11))), &plan, &edits).expect("new snapshot")
        );
        assert!(!format!("{prepared:?}").contains("Final text"));
    }

    #[test]
    fn a_stale_or_wrong_message_set_cannot_be_prepared() {
        let range = fixture(ReviewUpstream::NotConfigured);
        let plan = plan();
        let mut edits = drafts(&range, &plan);
        edits[1].text = "Different receiver".into();
        assert_eq!(
            prepare_rebase_plan(&range, &plan, &edits),
            Err(RebasePreparationError::RewordChanged)
        );
        assert_eq!(
            prepare_rebase_plan(&range, &plan, &edits[1..]),
            Err(RebasePreparationError::DraftsDoNotMatch)
        );
        assert_eq!(
            prepare_rebase_plan(&range, &plan, &[edits[1].clone(), edits[1].clone()]),
            Err(RebasePreparationError::DraftsDoNotMatch)
        );
    }

    #[test]
    fn preparation_refuses_uncertain_upstream_edit_pauses_and_invalid_messages() {
        let plan = plan();
        let range = fixture(ReviewUpstream::NotConfigured);
        let mut edits = drafts(&range, &plan);
        assert_eq!(
            prepare_rebase_plan(&fixture(ReviewUpstream::Unavailable), &plan, &edits),
            Err(RebasePreparationError::UpstreamNotVerified)
        );
        let mut needs_edit = plan;
        needs_edit[0].action = PlanAction::Edit;
        assert_eq!(
            prepare_rebase_plan(&range, &needs_edit, &edits),
            Err(RebasePreparationError::EditStop)
        );
        edits[0].text = "   \n".into();
        assert_eq!(
            prepare_rebase_plan(&range, &plan, &edits),
            Err(RebasePreparationError::UnsupportedMessage)
        );
        edits[0].text = "a".repeat(MAX_REVIEW_MESSAGE_BYTES + 1);
        assert_eq!(
            prepare_rebase_plan(&range, &plan, &edits),
            Err(RebasePreparationError::MessagesTooLarge)
        );
    }
    #[test]
    fn the_aggregate_budget_includes_receiver_source_text() {
        let mut total = MAX_PLAN_MESSAGE_BYTES - MAX_REVIEW_MESSAGE_BYTES;
        let at_limit = "t".repeat(MAX_REVIEW_MESSAGE_BYTES);
        assert_eq!(check_message(&at_limit, &mut total), Ok(()));
        assert_eq!(total, MAX_PLAN_MESSAGE_BYTES);
        assert_eq!(
            check_message("another receiver snapshot", &mut total),
            Err(RebasePreparationError::MessagesTooLarge)
        );
        assert_eq!(total, MAX_PLAN_MESSAGE_BYTES);
    }
    #[test]
    fn changed_non_message_folds_invalidate_the_combined_draft() {
        let original = (1..=4)
            .map(|n| ReviewCommit {
                oid: oid(n),
                subject: format!("Commit {n}"),
                author: "Fixture".into(),
                time: 0,
            })
            .collect();
        let range = CommitRange::Ready(original, ReviewUpstream::NotConfigured);
        let mut plan = [
            PlanAction::Reword,
            PlanAction::Squash,
            PlanAction::Fixup,
            PlanAction::Drop,
        ]
        .into_iter()
        .enumerate()
        .map(|(i, action)| PlanRow {
            oid: oid(u8::try_from(i + 1).expect("fixture ID")),
            action,
        })
        .collect::<Vec<_>>();
        let edits = drafts(&range, &plan);
        let _ = prepare_rebase_plan(&range, &plan, &edits).expect("original folds");
        plan.swap(2, 3);
        assert_eq!(
            prepare_rebase_plan(&range, &plan, &edits),
            Err(RebasePreparationError::DraftsDoNotMatch)
        );
    }

    #[test]
    fn the_public_preparation_counts_receiver_snapshots_in_its_aggregate_budget() {
        let original = (1..=6)
            .map(|n| ReviewCommit {
                oid: oid(n),
                subject: format!("Commit {n}"),
                author: "Fixture".into(),
                time: 0,
            })
            .collect();
        let range = CommitRange::Ready(original, ReviewUpstream::NotConfigured);
        let plan = (1..=6)
            .map(|n| PlanRow {
                oid: oid(n),
                action: if n % 2 == 1 {
                    PlanAction::Reword
                } else {
                    PlanAction::Squash
                },
            })
            .collect::<Vec<_>>();
        let text = "x".repeat(MAX_REVIEW_MESSAGE_BYTES);
        let mut edits = Vec::new();
        for pair in plan.as_chunks::<2>().0 {
            let group = squash_message_group(&range, &plan, pair[1].oid)
                .expect("plan")
                .expect("group");
            edits.push(RebaseMessageDraft {
                target: RebaseMessageTarget::Reword(pair[0].oid),
                text: text.clone(),
                receiver_reword: None,
            });
            edits.push(RebaseMessageDraft {
                target: RebaseMessageTarget::Squash {
                    group,
                    span: pair.to_vec(),
                },
                text: text.clone(),
                receiver_reword: Some(text.clone()),
            });
        }
        assert_eq!(
            prepare_rebase_plan(&range, &plan, &edits),
            Err(RebasePreparationError::MessagesTooLarge)
        );
    }
}
