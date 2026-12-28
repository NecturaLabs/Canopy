//! Validate an in-memory commit edit plan without touching a repository.

use std::collections::HashSet;

use crate::{
    COMMIT_REVIEW_LIMIT, CommitRange, MAX_REVIEW_MESSAGE_BYTES, Oid, ReviewUpstream,
    supports_review_message_text,
};

/// What a plan does with one original commit. This records intent, not any Git commands.
#[derive(Clone, Copy, Debug, Hash, PartialEq, Eq)]
pub enum PlanAction {
    /// Keep the commit in the requested order with its message.
    Pick,
    /// Replace the commit message when a future editor supplies it.
    Reword,
    /// Stop so edits can be made when execution is supported.
    Edit,
    /// Fold changes into the preceding surviving commit and combine the messages.
    Squash,
    /// Fold changes into the preceding surviving commit and keep its message.
    Fixup,
    /// Omit this commit from the result.
    Drop,
}

/// A commit's exact identity and intended action, in proposed order.
#[derive(Clone, Copy, Debug, Hash, PartialEq, Eq)]
pub struct PlanRow {
    /// Full ID from the original range, not the row position or abbreviated display ID.
    pub oid: Oid,
    /// The proposed action on this commit.
    pub action: PlanAction,
}

/// A reason an in-memory plan does not describe a viable edit of its original range.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PlanError {
    /// The snapshot was stale, incomplete, empty or internally inconsistent.
    InvalidRange,
    /// Every original commit must appear, even when its action is Drop.
    WrongLength,
    /// An ID occurs more than once in the plan.
    DuplicateCommit,
    /// An ID is not in the original range.
    UnrecognisedCommit,
    /// Squash or fixup appeared before any commit that could receive it.
    FoldWithoutTarget,
    /// Every commit was marked Drop.
    NoSurvivingCommit,
}

/// The potentially affected part of the original range and what is known about its upstream.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PlanSummary {
    /// Index in the original range of its first potentially affected commit. The range length
    /// denotes an unchanged plan. Folding includes the commit receiving the changes.
    pub review_from: usize,
    /// Number of explicitly dropped commits.
    pub drops: usize,
    /// IDs in the affected suffix proven reachable from the local upstream, oldest first.
    pub proven_upstream: Vec<Oid>,
    /// The local upstream could not be checked fully. No fetch is performed.
    pub upstream_uncertain: bool,
    changed: bool,
}

impl PlanSummary {
    /// Whether any row moved or uses an action other than Pick, or all go on another base.
    pub fn changed(&self) -> bool {
        self.changed
    }
}

/// Checks that the plan uses exactly the original linear range and that every fold has a
/// preceding commit to receive it. Returns a conservative summary; this does not run the plan.
pub fn validate_rebase_plan(
    range: &CommitRange,
    planned: &[PlanRow],
) -> Result<PlanSummary, PlanError> {
    let Some((original, upstream, moving)) = range.loaded() else {
        return Err(PlanError::InvalidRange);
    };
    if original.is_empty() || original.len() > COMMIT_REVIEW_LIMIT {
        return Err(PlanError::InvalidRange);
    }
    let upstream_count = match upstream {
        ReviewUpstream::Checked { count, .. } if count > original.len() => {
            return Err(PlanError::InvalidRange);
        }
        ReviewUpstream::Checked { count, .. } => count,
        _ => 0,
    };
    let original_ids = original
        .iter()
        .map(|commit| commit.oid)
        .collect::<HashSet<_>>();
    if original_ids.len() != original.len() {
        return Err(PlanError::InvalidRange);
    }
    if planned.len() != original.len() {
        return Err(PlanError::WrongLength);
    }
    let mut seen = HashSet::with_capacity(planned.len());
    // On another base every commit is rewritten, whatever the plan does with it.
    let mut review_from = if moving { 0 } else { original.len() };
    let mut surviving = None;
    let mut drops = 0;
    for (i, row) in planned.iter().enumerate() {
        if !original_ids.contains(&row.oid) {
            return Err(PlanError::UnrecognisedCommit);
        }
        if !seen.insert(row.oid) {
            return Err(PlanError::DuplicateCommit);
        }
        if row.action != PlanAction::Pick || original[i].oid != row.oid {
            review_from = review_from.min(i);
        }
        match row.action {
            PlanAction::Pick | PlanAction::Reword | PlanAction::Edit => surviving = Some(i),
            PlanAction::Drop => drops += 1,
            PlanAction::Squash | PlanAction::Fixup => {
                let Some(target) = surviving else {
                    return Err(PlanError::FoldWithoutTarget);
                };
                review_from = review_from.min(target);
            }
        }
    }
    if surviving.is_none() {
        return Err(PlanError::NoSurvivingCommit);
    }
    Ok(PlanSummary {
        review_from,
        drops,
        proven_upstream: original
            .iter()
            .take(upstream_count)
            .skip(review_from)
            .map(|commit| commit.oid)
            .collect(),
        upstream_uncertain: matches!(
            upstream,
            ReviewUpstream::Unavailable
                | ReviewUpstream::Checked {
                    complete: false,
                    ..
                }
        ),
        changed: review_from < original.len(),
    })
}

/// One group that contributes text to a planned Squash message, in plan order.
#[derive(Clone, Debug, Hash, PartialEq, Eq)]
pub struct SquashMessageGroup {
    /// The surviving commit receiving the folded changes, with its current action.
    pub receiver: PlanRow,
    /// The Squash commit IDs only. Fixup and Drop messages do not contribute.
    pub squash: Vec<Oid>,
}

/// Find the message group containing `selected`, which must itself be marked Squash.
/// The inputs are the same pinned range and order the preview validated. Nothing is run.
pub fn squash_message_group(
    range: &CommitRange,
    plan: &[PlanRow],
    selected: Oid,
) -> Result<Option<SquashMessageGroup>, PlanError> {
    validate_rebase_plan(range, plan)?;
    let mut group = None;
    let mut found = false;
    for &row in plan {
        match row.action {
            PlanAction::Pick | PlanAction::Reword | PlanAction::Edit => {
                if found {
                    return Ok(group);
                }
                group = Some(SquashMessageGroup {
                    receiver: row,
                    squash: Vec::new(),
                });
            }
            PlanAction::Squash => {
                if let Some(group) = group.as_mut() {
                    group.squash.push(row.oid);
                    found |= row.oid == selected;
                }
            }
            PlanAction::Drop | PlanAction::Fixup => {}
        }
    }
    Ok(if found { group } else { None })
}

/// Why the unsaved combined message cannot be built from the supplied texts.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SquashMessageError {
    /// An original is missing, out of order, duplicated or no longer in the group.
    WrongMessages,
    /// One message contains characters this editor cannot preserve.
    Unsupported,
    /// The combined draft would exceed the editor's byte limit.
    TooLarge,
}

/// Join the receiver and contributing messages without trimming or recoding their contents.
///
/// The supplied IDs must exactly follow the group's order. Between two nonempty messages,
/// add only the line feeds needed to leave a blank line. Git is not run.
pub fn combine_squash_messages(
    group: &SquashMessageGroup,
    messages: &[(Oid, &str)],
) -> Result<String, SquashMessageError> {
    let expected = std::iter::once(group.receiver.oid).chain(group.squash.iter().copied());
    if group.squash.is_empty() || !messages.iter().map(|&(oid, _)| oid).eq(expected) {
        return Err(SquashMessageError::WrongMessages);
    }
    let mut result = String::new();
    for &(_, text) in messages {
        if text.len() > MAX_REVIEW_MESSAGE_BYTES {
            return Err(SquashMessageError::TooLarge);
        }
        if !supports_review_message_text(text) {
            return Err(SquashMessageError::Unsupported);
        }
        if text.is_empty() {
            continue;
        }
        let separator = if result.is_empty() || result.ends_with("\n\n") {
            ""
        } else if result.ends_with('\n') {
            "\n"
        } else {
            "\n\n"
        };
        if result.len() + separator.len() + text.len() > MAX_REVIEW_MESSAGE_BYTES {
            return Err(SquashMessageError::TooLarge);
        }
        result.push_str(separator);
        result.push_str(text);
    }
    Ok(result)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ReviewCommit;

    fn oid(byte: u8) -> Oid {
        Oid::from_bytes(&[byte; 20]).expect("fixture ID")
    }

    fn range(upstream: ReviewUpstream) -> CommitRange {
        CommitRange::Ready(
            [1, 2, 3]
                .into_iter()
                .map(|n| ReviewCommit {
                    oid: oid(n),
                    subject: format!("Commit {n}"),
                    author: "Fixture Author".to_owned(),
                    time: 0,
                })
                .collect(),
            upstream,
        )
    }

    fn row(id: u8, action: PlanAction) -> PlanRow {
        PlanRow {
            oid: oid(id),
            action,
        }
    }

    #[test]
    fn the_unchanged_plan_has_no_commit_at_risk() {
        let range = range(ReviewUpstream::Unavailable);
        let summary = validate_rebase_plan(
            &range,
            &[
                row(1, PlanAction::Pick),
                row(2, PlanAction::Pick),
                row(3, PlanAction::Pick),
            ],
        )
        .expect("unchanged plan");
        assert!(!summary.changed());
        assert_eq!(summary.review_from, 3);
        assert_eq!(summary.drops, 0);
        assert_eq!(summary.proven_upstream, Vec::<Oid>::new());
        assert!(summary.upstream_uncertain);
    }

    #[test]
    fn identities_survive_reordering_and_the_upstream_prefix_stays_conservative() {
        let range = range(ReviewUpstream::Checked {
            tip: oid(4),
            count: 2,
            complete: false,
        });
        let summary = validate_rebase_plan(
            &range,
            &[
                row(1, PlanAction::Pick),
                row(3, PlanAction::Pick),
                row(2, PlanAction::Drop),
            ],
        )
        .expect("explicit drop");
        assert!(summary.changed());
        assert_eq!(summary.review_from, 1);
        assert_eq!(summary.drops, 1);
        assert_eq!(summary.proven_upstream, vec![oid(2)]);
        assert!(summary.upstream_uncertain);
    }

    #[test]
    fn folding_also_affects_the_previous_pick_even_if_it_was_upstream() {
        let range = range(ReviewUpstream::Checked {
            tip: oid(4),
            count: 1,
            complete: true,
        });
        for action in [PlanAction::Squash, PlanAction::Fixup] {
            let summary = validate_rebase_plan(
                &range,
                &[
                    row(1, PlanAction::Pick),
                    row(2, action),
                    row(3, PlanAction::Pick),
                ],
            )
            .expect("fold into the preceding surviving commit");
            assert_eq!(summary.review_from, 0);
            assert_eq!(summary.proven_upstream, vec![oid(1)]);
            assert!(!summary.upstream_uncertain);
        }
    }

    #[test]
    fn implicit_drops_duplicates_and_foreign_ids_are_refused() {
        let range = range(ReviewUpstream::NotConfigured);
        assert_eq!(
            validate_rebase_plan(
                &range,
                &[row(1, PlanAction::Pick), row(2, PlanAction::Pick)]
            ),
            Err(PlanError::WrongLength)
        );
        assert_eq!(
            validate_rebase_plan(
                &range,
                &[
                    row(1, PlanAction::Pick),
                    row(2, PlanAction::Pick),
                    row(2, PlanAction::Drop)
                ],
            ),
            Err(PlanError::DuplicateCommit)
        );
        assert_eq!(
            validate_rebase_plan(
                &range,
                &[
                    row(1, PlanAction::Pick),
                    row(2, PlanAction::Pick),
                    row(9, PlanAction::Drop)
                ],
            ),
            Err(PlanError::UnrecognisedCommit)
        );
    }

    #[test]
    fn leading_drops_cannot_create_a_fold_target_or_remove_the_whole_plan() {
        let range = range(ReviewUpstream::NotConfigured);
        assert_eq!(
            validate_rebase_plan(
                &range,
                &[
                    row(1, PlanAction::Drop),
                    row(2, PlanAction::Squash),
                    row(3, PlanAction::Pick)
                ],
            ),
            Err(PlanError::FoldWithoutTarget)
        );
        assert_eq!(
            validate_rebase_plan(
                &range,
                &[
                    row(1, PlanAction::Drop),
                    row(2, PlanAction::Drop),
                    row(3, PlanAction::Drop)
                ],
            ),
            Err(PlanError::NoSurvivingCommit)
        );
    }

    #[test]
    fn stale_and_empty_ranges_never_accept_a_plan() {
        assert_eq!(
            validate_rebase_plan(&CommitRange::Stale, &[]),
            Err(PlanError::InvalidRange)
        );
        let no_commits = CommitRange::Ready(Vec::new(), ReviewUpstream::NotConfigured);
        assert_eq!(
            validate_rebase_plan(&no_commits, &[]),
            Err(PlanError::InvalidRange)
        );
    }
    #[test]
    fn a_squash_group_keeps_order_and_excludes_fixup_and_drop_messages() {
        let rows = (1..=7)
            .map(|n| ReviewCommit {
                oid: oid(n),
                subject: format!("Commit {n}"),
                author: "Fixture Author".into(),
                time: 0,
            })
            .collect();
        let range = CommitRange::Ready(rows, ReviewUpstream::NotConfigured);
        let plan = [
            row(1, PlanAction::Reword),
            row(2, PlanAction::Fixup),
            row(3, PlanAction::Squash),
            row(4, PlanAction::Drop),
            row(6, PlanAction::Squash),
            row(5, PlanAction::Pick),
            row(7, PlanAction::Squash),
        ];
        let first = squash_message_group(&range, &plan, oid(6))
            .expect("plan")
            .expect("group");
        assert_eq!(first.receiver, row(1, PlanAction::Reword));
        assert_eq!(first.squash, vec![oid(3), oid(6)]);
        let next = squash_message_group(&range, &plan, oid(7))
            .expect("plan")
            .expect("group");
        assert_eq!(
            (next.receiver, next.squash),
            (row(5, PlanAction::Pick), vec![oid(7)])
        );
        assert_eq!(squash_message_group(&range, &plan, oid(2)), Ok(None));
        assert_eq!(squash_message_group(&range, &plan, oid(4)), Ok(None));
    }

    #[test]
    fn combined_message_preserves_members_bytes_and_refuses_mismatches() {
        let group = SquashMessageGroup {
            receiver: row(1, PlanAction::Pick),
            squash: vec![oid(2), oid(3)],
        };
        assert_eq!(
            combine_squash_messages(
                &group,
                &[
                    (oid(1), "One\n"),
                    (oid(2), "\tTwo\n\n\n"),
                    (oid(3), "Three")
                ],
            ),
            Ok("One\n\n\tTwo\n\n\nThree".to_owned())
        );
        assert_eq!(
            combine_squash_messages(
                &group,
                &[(oid(1), "one"), (oid(3), "three"), (oid(2), "two")]
            ),
            Err(SquashMessageError::WrongMessages)
        );
        assert_eq!(
            combine_squash_messages(&group, &[(oid(1), ""), (oid(2), "no\r"), (oid(3), "")]),
            Err(SquashMessageError::Unsupported)
        );
        let final_fragment = "a".repeat(MAX_REVIEW_MESSAGE_BYTES - "A\n\n\n".len());
        assert_eq!(
            combine_squash_messages(
                &group,
                &[(oid(1), "A"), (oid(2), "\n"), (oid(3), &final_fragment)],
            ),
            Ok(format!("A\n\n\n{final_fragment}"))
        );
        let near_limit = "a".repeat(MAX_REVIEW_MESSAGE_BYTES - 1);
        assert_eq!(
            combine_squash_messages(
                &group,
                &[(oid(1), &near_limit), (oid(2), "b"), (oid(3), "")]
            ),
            Err(SquashMessageError::TooLarge)
        );
        assert_eq!(
            combine_squash_messages(&group, &[(oid(1), &near_limit), (oid(2), ""), (oid(3), "")]),
            Ok(near_limit)
        );
    }
}
