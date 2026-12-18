//! Review and plan changes to a local linear range without running Git.

use std::collections::HashMap;
use std::path::PathBuf;

use canopy_core::{
    COMMIT_REVIEW_LIMIT, CommitRange, HeadInfo, Oid, PlanAction, PlanError, PlanRow, RepoState,
    ReviewCommit, ReviewUpstream, short_id, validate_rebase_plan,
};
use crossbeam_channel::{Receiver, TryRecvError, bounded};
use egui::Ui;

use super::{DialogWidth, InitialFocus, KitDialog, Outcome, answer, note, working};
use crate::tab::RepoTab;
use crate::ui::kit::row::{ListRow, RowKind};
use crate::ui::kit::select::Select;
use crate::ui::kit::surface::Callout;
use crate::ui::kit::{Button, IconButton, Size, Tone};
use crate::ui::theme::palette;
use crate::ui::widgets::absolute_date;
use crate::worker::Job;
use egui_phosphor::regular as icon;

/// Pins a single preview to its original worktree, worker and checkout.
#[derive(Debug, Clone)]
pub struct ReviewRangeForm {
    pub repo: PathBuf,
    worker: std::sync::Weak<crate::read_limit::Lane>,
    head: HeadInfo,
    base: Oid,
    reply: Receiver<CommitRange>,
    result: Option<CommitRange>,
    plan: Option<Vec<PlanRow>>,
}

impl ReviewRangeForm {
    pub fn unavailable(tab: &RepoTab) -> Option<&'static str> {
        let Some(snap) = tab.snap.as_ref() else {
            return Some("Wait for the repository to load.");
        };
        if !tab.worker.is_alive() {
            return Some("Reopen the repository before reviewing commits.");
        }
        if !tab.worker.is_started() || tab.running.is_some() {
            return Some("Wait for the repository operation to finish.");
        }
        if snap.state == RepoState::Bisect {
            return Some("Reset bisect to review commits.");
        }
        if snap.state != RepoState::Clean {
            return Some("Wait for the repository operation to finish.");
        }
        if snap.head.detached || snap.head.branch.is_none() || snap.head.oid.is_none() {
            return Some("Check out a branch with commits first.");
        }
        None
    }

    pub fn open(tab: &RepoTab, head: HeadInfo, base: Oid) -> Option<Self> {
        if Self::unavailable(tab).is_some() || tab.snap.as_ref()?.head != head {
            return None;
        }
        let (send, reply) = bounded(1);
        tab.worker.send(Job::ReviewCommitRange {
            base,
            head: head.clone(),
            reply: send,
        });
        Some(Self {
            repo: tab.path.clone(),
            worker: tab.worker.identity(),
            head,
            base,
            reply,
            result: None,
            plan: None,
        })
    }

    fn update(&mut self, tab: Option<&RepoTab>) {
        let current = tab.is_some_and(|t| {
            t.path == self.repo
                && self.worker.ptr_eq(&t.worker.identity())
                && t.worker.is_alive()
                // An operation that starts later (a background fetch) leaves the list as it is;
                // one that moves HEAD or enters a rebase or merge makes it stale.
                && t.snap
                    .as_ref()
                    .is_some_and(|s| s.head == self.head && s.state == RepoState::Clean)
        });
        if !current {
            self.result = Some(CommitRange::Stale);
            self.plan = None;
            while self.reply.try_recv().is_ok() {}
        } else if self.result.is_none() {
            self.result = match self.reply.try_recv() {
                Ok(answer) => Some(answer),
                Err(TryRecvError::Disconnected) => Some(CommitRange::Unavailable),
                Err(TryRecvError::Empty) => None,
            };
        }
    }
}

pub(super) fn show(
    ctx: &egui::Context,
    salt: impl std::hash::Hash + std::fmt::Debug,
    form: &mut ReviewRangeForm,
    tab: Option<&RepoTab>,
) -> Outcome {
    form.update(tab);
    let branch = form.head.branch.as_deref().unwrap_or_default();
    let result = KitDialog::new(salt)
        .title("Review commits after this")
        .description(format!("On {branch}, after {}", short_id(form.base)))
        .width(DialogWidth::Wide)
        .initial_focus(InitialFocus::Cancel)
        .body(|ui| body(ui, form.result.as_ref(), &mut form.plan))
        .footer(|f| {
            f.cancel().cancel_label("Close");
        })
        .show(ctx);
    answer(result, || Outcome::Close)
}

fn body(ui: &mut Ui, range: Option<&CommitRange>, plan: &mut Option<Vec<PlanRow>>) {
    let p = palette(ui.ctx());
    let problem = match range {
        None => {
            working(ui, "Reading local commits…");
            return;
        }
        Some(CommitRange::Ready(rows, _)) if rows.is_empty() => {
            note(
                ui,
                "No commits after this one on the checked-out branch.",
                p.text_dim,
            );
            return;
        }
        Some(CommitRange::Ready(rows, upstream)) => {
            let count = match rows.len() {
                1 => "1 commit".to_owned(),
                n => format!("{n} commits"),
            };
            note(
                ui,
                if plan.is_some() {
                    format!("{count} in the proposed order.")
                } else {
                    format!("{count}, oldest first.")
                },
                p.text_dim,
            );
            let on_upstream = match upstream {
                ReviewUpstream::NotConfigured => {
                    note(ui, "This branch has no upstream.", p.text_dim);
                    0
                }
                ReviewUpstream::Unavailable => {
                    note(ui, "Couldn't check the local upstream.", p.text_dim);
                    0
                }
                ReviewUpstream::Checked {
                    tip,
                    count,
                    complete,
                } => {
                    let tip = short_id(*tip);
                    note(
                        ui,
                        format!("Last recorded upstream: {tip}. The server wasn’t checked."),
                        p.text_dim,
                    );
                    if !*complete {
                        note(
                            ui,
                            "Some commits couldn’t be checked against this snapshot.",
                            p.text_dim,
                        );
                    }
                    *count
                }
            };
            let label = if plan.is_some() {
                "Discard plan"
            } else {
                "Plan changes"
            };
            if Button::new(label)
                .secondary()
                .size(Size::Sm)
                .id_salt("commit-range-plan-mode")
                .show(ui)
                .clicked()
            {
                if plan.is_some() {
                    *plan = None;
                } else if let Some(range) = range {
                    *plan = start_plan(range);
                }
                // The new list and its summary use the same mode on the next frame.
                ui.ctx().request_repaint();
            }
            if let (Some(plan), Some(range)) = (plan.as_mut(), range) {
                plan_body(ui, range, rows, on_upstream, plan);
            } else {
                egui::ScrollArea::vertical()
                    .id_salt("commit-range-review")
                    .max_height(RowKind::List.height() * LIST_ROWS)
                    .show(ui, |ui| {
                        for (i, commit) in rows.iter().enumerate() {
                            commit_row(ui, commit, i < on_upstream);
                        }
                    });
            }
            return;
        }
        Some(CommitRange::Stale | CommitRange::NotReady) => {
            "The checkout changed since this review opened. Close it and open it again.".to_owned()
        }
        Some(CommitRange::ContainsMerge) => {
            "The range includes a merge. This preview shows only linear history.".to_owned()
        }
        Some(CommitRange::TooLong) => format!(
            "This preview shows at most {COMMIT_REVIEW_LIMIT} commits. Choose a more recent commit."
        ),
        Some(CommitRange::NotOnBranch) => {
            "This commit is not on the checked-out branch’s linear history.".to_owned()
        }
        Some(CommitRange::Unavailable) => {
            "Canopy couldn’t read the whole range. The history may be shallow or missing commits."
                .to_owned()
        }
    };
    Callout::new(Tone::Warning, problem).show(ui);
}

fn start_plan(range: &CommitRange) -> Option<Vec<PlanRow>> {
    let CommitRange::Ready(rows, _) = range else {
        return None;
    };
    let plan: Vec<_> = rows
        .iter()
        .map(|commit| PlanRow {
            oid: commit.oid,
            action: PlanAction::Pick,
        })
        .collect();
    validate_rebase_plan(range, &plan).ok().map(|_| plan)
}

fn commit_row(ui: &mut Ui, commit: &ReviewCommit, on_upstream: bool) {
    let subject = if commit.subject.is_empty() {
        "(No subject)"
    } else {
        &commit.subject
    };
    let id = short_id(commit.oid);
    let row = ListRow::new(("commit-range-row", commit.oid))
        .read_only(true)
        .label(subject)
        .detail(format!(
            "{} · {}",
            commit.author,
            absolute_date(commit.time)
        ));
    if on_upstream {
        row.trailing(format!("{id} · On recorded upstream"))
            .accessible_name(format!("{subject}, {id}, On recorded upstream"))
            .show(ui);
    } else {
        row.trailing(id).show(ui);
    }
}

const PLAN_ACTIONS: [(PlanAction, &str); 6] = [
    (PlanAction::Pick, "Pick"),
    (PlanAction::Reword, "Reword"),
    (PlanAction::Edit, "Edit"),
    (PlanAction::Squash, "Squash"),
    (PlanAction::Fixup, "Fixup"),
    (PlanAction::Drop, "Drop"),
];

fn plan_body(
    ui: &mut Ui,
    range: &CommitRange,
    original: &[ReviewCommit],
    on_upstream: usize,
    plan: &mut [PlanRow],
) {
    let p = palette(ui.ctx());
    note(
        ui,
        "Canopy won’t run Git or save this plan. Reword and Edit only mark commits; they don’t open an editor.",
        p.text_dim,
    );
    let original_by_id: HashMap<_, _> = original
        .iter()
        .enumerate()
        .map(|(index, commit)| (commit.oid, (commit, index < on_upstream)))
        .collect();
    let len = plan.len();
    let mut swap = None;
    egui::ScrollArea::vertical()
        .id_salt("commit-range-plan")
        .max_height(RowKind::List.height() * LIST_ROWS)
        .show(ui, |ui| {
            for (i, row) in plan.iter_mut().enumerate() {
                let Some(&(commit, published)) = original_by_id.get(&row.oid) else {
                    continue;
                };
                let id = short_id(row.oid);
                ui.push_id(row.oid, |ui| {
                    commit_row(ui, commit, published);
                    ui.horizontal_wrapped(|ui| {
                        Select::new(&mut row.action, &PLAN_ACTIONS)
                            .name(format!("Action for {id}"))
                            .fit_to_options()
                            .size(Size::Sm)
                            .id_salt("action")
                            .show(ui);
                        for (glyph, direction, target) in [
                            (icon::ARROW_UP, "earlier", i.checked_sub(1)),
                            (icon::ARROW_DOWN, "later", (i + 1 < len).then_some(i + 1)),
                        ] {
                            if IconButton::new(glyph, format!("Move {id} {direction}"))
                                .size(Size::Sm)
                                .id_salt(direction)
                                .enabled(target.is_some())
                                .disabled_reason("There is no commit in that direction.")
                                .show(ui)
                                .clicked()
                                && let Some(target) = target
                            {
                                swap = Some((i, target));
                            }
                        }
                    });
                });
            }
        });
    if let Some((i, target)) = swap {
        plan.swap(i, target);
        ui.ctx().request_repaint();
    }
    let summary = validate_rebase_plan(range, plan);
    if let Err(problem) = &summary {
        let message = match problem {
            PlanError::FoldWithoutTarget => "Put a commit you’re keeping before Squash or Fixup.",
            PlanError::NoSurvivingCommit => "The plan needs at least one commit to keep.",
            _ => "This plan no longer matches the reviewed range. Discard it and plan again.",
        };
        Callout::new(Tone::Warning, message).show(ui);
    }
    let drops = plan
        .iter()
        .filter(|row| row.action == PlanAction::Drop)
        .count();
    if drops > 0 {
        let noun = if drops == 1 { "commit" } else { "commits" };
        note(ui, format!("Marked to drop: {drops} {noun}."), p.text);
    }
    if let Ok(summary) = summary {
        if !summary.changed() {
            note(ui, "No changes planned.", p.text_dim);
            return;
        }
        let affected_count = len - summary.review_from;
        let noun = if affected_count == 1 {
            "commit"
        } else {
            "commits"
        };
        note(
            ui,
            format!("This plan could affect {affected_count} {noun}."),
            p.text,
        );
        if !summary.proven_upstream.is_empty() {
            let count = summary.proven_upstream.len();
            let ids = summary
                .proven_upstream
                .iter()
                .map(|&oid| short_id(oid))
                .collect::<Vec<_>>();
            let shown = ids
                .iter()
                .take(3)
                .map(String::as_str)
                .collect::<Vec<_>>()
                .join(", ");
            let other = if count > 3 {
                format!(" and {} more", count - 3)
            } else {
                String::new()
            };
            note(
                ui,
                format!(
                    "{count} on the last recorded upstream: {shown}{other}. Running this plan later could diverge from upstream."
                ),
                p.text,
            );
        }
        if summary.upstream_uncertain {
            note(
                ui,
                "Other affected commits couldn’t be ruled out. The server wasn’t checked.",
                p.text_dim,
            );
        }
    }
}

/// How many commits the list shows before it scrolls.
const LIST_ROWS: f32 = 8.0;

#[cfg(test)]
mod tests {
    use canopy_core::RepoSnapshot;

    use super::*;
    use crate::worker::Worker;

    #[test]
    fn only_proven_rows_are_named_as_on_the_local_upstream() {
        let ctx = egui::Context::default();
        ctx.enable_accesskit();
        crate::ui::fonts::install(&ctx);
        let older = Oid::from_bytes(&[0x13; 20]).expect("first ID");
        let newer = Oid::from_bytes(&[0x14; 20]).expect("second ID");
        let commit = |oid, subject: &str| ReviewCommit {
            oid,
            subject: subject.into(),
            author: "Fixture Author".into(),
            time: 1,
        };
        let range = CommitRange::Ready(
            vec![
                commit(older, "First subject"),
                commit(newer, "Second subject"),
            ],
            ReviewUpstream::Checked {
                tip: older,
                count: 1,
                complete: false,
            },
        );
        let mut out = ctx.run_ui(egui::RawInput::default(), |ui| {
            body(ui, Some(&range), &mut None);
        });
        out.textures_delta.clear();
        let nodes = out.platform_output.accesskit_update.expect("a tree").nodes;
        let labels: Vec<_> = nodes.iter().filter_map(|(_, n)| n.label()).collect();
        let marked = format!("First subject, {}, On recorded upstream", short_id(older));
        assert!(labels.contains(&marked.as_str()), "{labels:?}");
        assert!(labels.contains(&"Second subject"), "{labels:?}");
        assert_eq!(
            labels
                .iter()
                .filter(|s| s.contains("On recorded upstream"))
                .count(),
            1
        );
        assert!(nodes.iter().any(|(_, node)| {
            node.role() == egui::accesskit::Role::Label
                && node.value().is_some_and(|s| {
                    s.contains("Some commits couldn’t be checked against this snapshot.")
                })
        }));
    }

    #[test]
    fn opening_a_plan_is_local_and_a_stale_checkout_discards_it() {
        let ctx = crate::ui::kit::testkit::ctx();
        ctx.enable_accesskit();
        let base = Oid::from_bytes(&[0x12; 20]).expect("base");
        let tip = Oid::from_bytes(&[0x13; 20]).expect("tip");
        let head = HeadInfo {
            branch: Some("main".into()),
            oid: Some(tip),
            detached: false,
        };
        let mut tab = crate::app::test_tab(RepoSnapshot {
            head: head.clone(),
            ..RepoSnapshot::default()
        });
        let (worker, _events, jobs) = Worker::detached();
        tab.worker = worker;
        let mut form = ReviewRangeForm::open(&tab, head, base).expect("ready checkout");
        let Job::ReviewCommitRange { reply, .. } = jobs.try_recv().expect("read request") else {
            panic!("only the review request may run");
        };
        reply
            .try_send(CommitRange::Ready(
                vec![ReviewCommit {
                    oid: tip,
                    subject: "Existing commit".into(),
                    author: "Fixture Author".into(),
                    time: 1,
                }],
                ReviewUpstream::NotConfigured,
            ))
            .expect("local range");
        form.update(Some(&tab));
        assert!(form.plan.is_none());

        let frame = |form: &mut ReviewRangeForm, events| {
            let mut output = ctx.run_ui(
                egui::RawInput {
                    events,
                    ..Default::default()
                },
                |ui| {
                    body(ui, form.result.as_ref(), &mut form.plan);
                },
            );
            output.textures_delta.clear();
            output
        };
        let output = frame(&mut form, Vec::new());
        let button = output
            .platform_output
            .accesskit_update
            .expect("accessibility tree")
            .nodes
            .into_iter()
            .find_map(|(_, node)| {
                (node.label() == Some("Plan changes"))
                    .then(|| node.bounds())
                    .flatten()
            })
            .expect("the plan button");
        let at = egui::pos2(
            crate::ui::to_f32(f64::midpoint(button.x0, button.x1)),
            crate::ui::to_f32(f64::midpoint(button.y0, button.y1)),
        );
        let click = std::iter::once(egui::Event::PointerMoved(at))
            .chain([true, false].map(|pressed| egui::Event::PointerButton {
                pos: at,
                button: egui::PointerButton::Primary,
                pressed,
                modifiers: egui::Modifiers::NONE,
            }))
            .collect();
        frame(&mut form, click);
        assert_eq!(
            form.plan.as_deref(),
            Some(
                [PlanRow {
                    oid: tip,
                    action: PlanAction::Pick
                }]
                .as_slice()
            )
        );
        assert!(jobs.is_empty(), "planning sends no worker jobs");
        std::sync::Arc::make_mut(tab.snap.as_mut().expect("snapshot"))
            .head
            .oid = Some(base);
        form.update(Some(&tab));
        assert!(form.plan.is_none());
        assert_eq!(form.result, Some(CommitRange::Stale));
        assert!(jobs.is_empty());
    }

    #[test]
    fn planning_keeps_the_local_upstream_badge_attached_to_the_commit_id() {
        let ctx = crate::ui::kit::testkit::ctx();
        ctx.enable_accesskit();
        let older = Oid::from_bytes(&[0x13; 20]).expect("first ID");
        let newer = Oid::from_bytes(&[0x14; 20]).expect("second ID");
        let commit = |oid, subject: &str| ReviewCommit {
            oid,
            subject: subject.into(),
            author: "Fixture Author".into(),
            time: 1,
        };
        let range = CommitRange::Ready(
            vec![commit(older, "Older commit"), commit(newer, "Newer commit")],
            ReviewUpstream::Checked {
                tip: older,
                count: 1,
                complete: false,
            },
        );
        let mut plan = start_plan(&range).expect("a plan");
        plan.swap(0, 1);
        let mut plan = Some(plan);
        let mut output = ctx.run_ui(egui::RawInput::default(), |ui| {
            body(ui, Some(&range), &mut plan);
        });
        output.textures_delta.clear();
        let tree = output
            .platform_output
            .accesskit_update
            .expect("accessibility tree");
        let labels: Vec<_> = tree
            .nodes
            .iter()
            .filter_map(|(_, node)| node.label())
            .collect();
        let known = format!("Older commit, {}, On recorded upstream", short_id(older));
        assert!(labels.contains(&known.as_str()), "{labels:?}");
        assert!(labels.contains(&"Newer commit"), "{labels:?}");
        assert_eq!(
            labels
                .iter()
                .filter(|label| label.contains("On recorded upstream"))
                .count(),
            1
        );
        assert!(tree.nodes.iter().any(|(_, node)| {
            node.value()
                .is_some_and(|value| value.contains("Canopy won’t run Git or save this plan."))
        }));
    }

    #[test]
    fn the_keyboard_moves_the_named_commit_and_keeps_focus_on_it() {
        use crate::ui::kit::testkit::{ctx, key};

        let ctx = ctx();
        ctx.enable_accesskit();
        let ids = [0x11, 0x22, 0x33].map(|n| Oid::from_bytes(&[n; 20]).expect("ID"));
        let rows = ids
            .into_iter()
            .enumerate()
            .map(|(i, oid)| ReviewCommit {
                oid,
                subject: format!("Commit {i}"),
                author: "Fixture Author".into(),
                time: 1,
            })
            .collect();
        let range = CommitRange::Ready(rows, ReviewUpstream::NotConfigured);
        let mut plan = start_plan(&range);
        let frame = |plan: &mut Option<Vec<PlanRow>>, events| {
            let mut output = ctx.run_ui(
                egui::RawInput {
                    events,
                    ..Default::default()
                },
                |ui| body(ui, Some(&range), plan),
            );
            output.textures_delta.clear();
            output.platform_output.accesskit_update.expect("tree")
        };
        let target = format!("Move {} earlier", short_id(ids[1]));
        let move_id = frame(&mut plan, Vec::new())
            .nodes
            .into_iter()
            .find_map(|(id, n)| (n.label() == Some(target.as_str())).then_some(id))
            .expect("commit-specific name");
        let mut reached = false;
        for _ in 0..16 {
            if frame(&mut plan, key(egui::Key::Tab)).focus == move_id {
                reached = true;
                break;
            }
        }
        assert!(reached, "Tab can reach the middle commit’s move button");
        frame(&mut plan, key(egui::Key::Enter));
        assert_eq!(
            plan.as_ref()
                .expect("plan")
                .iter()
                .map(|row| row.oid)
                .collect::<Vec<_>>(),
            vec![ids[1], ids[0], ids[2]]
        );
        // The earlier button is now disabled at the boundary. The same commit’s
        // other direction is still identifiable and can be reached by Tab.
        let target = format!("Move {} later", short_id(ids[1]));
        ctx.enable_accesskit();
        let tree = frame(&mut plan, Vec::new());
        assert!(
            tree.nodes
                .iter()
                .any(|(_, n)| n.label() == Some(target.as_str()))
        );
    }

    #[test]
    fn a_bisect_explains_how_to_review_commits() {
        let head = HeadInfo {
            branch: Some("main".into()),
            oid: Some(Oid::from_bytes(&[0x13; 20]).expect("tip")),
            detached: false,
        };
        let snap = RepoSnapshot {
            head,
            state: RepoState::Bisect,
            ..RepoSnapshot::default()
        };
        let mut tab = crate::app::test_tab(snap);
        let (worker, _events, _jobs) = Worker::detached();
        tab.worker = worker;
        assert_eq!(
            ReviewRangeForm::unavailable(&tab),
            Some("Reset bisect to review commits.")
        );
        std::sync::Arc::make_mut(tab.snap.as_mut().expect("snapshot")).state = RepoState::Merge;
        assert_eq!(
            ReviewRangeForm::unavailable(&tab),
            Some("Wait for the repository operation to finish.")
        );
    }

    #[test]
    fn a_range_reply_belongs_only_to_the_original_worker_and_checkout() {
        let base = Oid::from_bytes(&[0x12; 20]).expect("base");
        let tip = Oid::from_bytes(&[0x13; 20]).expect("tip");
        let head = HeadInfo {
            branch: Some("main".into()),
            oid: Some(tip),
            detached: false,
        };
        let snap = RepoSnapshot {
            head: head.clone(),
            ..RepoSnapshot::default()
        };
        let mut tab = crate::app::test_tab(snap.clone());
        let (worker, _events, jobs) = Worker::detached();
        tab.worker = worker;
        let mut invalid = head.clone();
        invalid.oid = Some(base);
        assert!(ReviewRangeForm::open(&tab, invalid, base).is_none());
        assert!(jobs.is_empty());

        let mut form = ReviewRangeForm::open(&tab, head.clone(), base).expect("ready checkout");
        form.update(Some(&tab));
        assert!(form.result.is_none());
        let Job::ReviewCommitRange {
            head: sent_head,
            base: sent_base,
            reply,
        } = jobs.try_recv().expect("one review request")
        else {
            panic!("not the narrow review job");
        };
        assert_eq!(sent_head, head);
        assert_eq!(sent_base, base);
        assert!(jobs.is_empty());
        reply
            .try_send(CommitRange::Ready(vec![], ReviewUpstream::NotConfigured))
            .expect("reply");
        form.update(Some(&tab));
        assert_eq!(
            form.result,
            Some(CommitRange::Ready(vec![], ReviewUpstream::NotConfigured))
        );
        tab.running = Some("Fetching".into());
        let mut during_fetch = form.clone();
        during_fetch.update(Some(&tab));
        assert_eq!(
            during_fetch.result,
            Some(CommitRange::Ready(vec![], ReviewUpstream::NotConfigured)),
            "a background fetch keeps the list"
        );
        tab.running = None;

        let mut wrong_path = form.clone();
        let original_path = tab.path.clone();
        tab.path.push("different-worktree");
        wrong_path.update(Some(&tab));
        assert_eq!(wrong_path.result, Some(CommitRange::Stale));
        tab.path = original_path;

        let mut moved_tip = form.clone();
        let original_snap = tab.snap.clone();
        std::sync::Arc::make_mut(tab.snap.as_mut().expect("snapshot"))
            .head
            .oid = Some(base);
        moved_tip.update(Some(&tab));
        assert_eq!(moved_tip.result, Some(CommitRange::Stale));
        tab.snap = original_snap;

        let mut reopened = crate::app::test_tab(snap);
        reopened.path.clone_from(&tab.path);
        form.update(Some(&reopened));
        assert_eq!(form.result, Some(CommitRange::Stale));
        form.update(Some(&tab));
        assert_eq!(form.result, Some(CommitRange::Stale));

        let form = ReviewRangeForm::open(&tab, head, base).expect("ready checkout");
        let Job::ReviewCommitRange { reply, .. } = jobs.try_recv().expect("one review request")
        else {
            panic!("not the narrow review job");
        };
        drop(form);
        assert!(
            reply
                .try_send(CommitRange::Ready(vec![], ReviewUpstream::NotConfigured))
                .is_err()
        );
    }
}
