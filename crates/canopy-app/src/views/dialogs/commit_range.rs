//! Inspect a local linear range without starting an editor or updating the repository.

use std::path::PathBuf;

use canopy_core::{COMMIT_REVIEW_LIMIT, CommitRange, HeadInfo, Oid, RepoState, short_id};
use crossbeam_channel::{Receiver, TryRecvError, bounded};
use egui::Ui;

use super::{DialogWidth, InitialFocus, KitDialog, Outcome, answer, note, working};
use crate::tab::RepoTab;
use crate::ui::kit::Tone;
use crate::ui::kit::row::{ListRow, RowKind};
use crate::ui::kit::surface::Callout;
use crate::ui::theme::palette;
use crate::ui::widgets::absolute_date;
use crate::worker::Job;

/// Pins a single preview to its original worktree, worker and checkout.
#[derive(Debug, Clone)]
pub struct ReviewRangeForm {
    pub repo: PathBuf,
    worker: std::sync::Weak<crate::read_limit::Lane>,
    head: HeadInfo,
    base: Oid,
    reply: Receiver<CommitRange>,
    result: Option<CommitRange>,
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
        .body(|ui| body(ui, form.result.as_ref()))
        .footer(|f| {
            f.cancel().cancel_label("Close");
        })
        .show(ctx);
    answer(result, || Outcome::Close)
}

fn body(ui: &mut Ui, range: Option<&CommitRange>) {
    let p = palette(ui.ctx());
    let problem = match range {
        None => {
            working(ui, "Reading local commits…");
            return;
        }
        Some(CommitRange::Ready(rows)) if rows.is_empty() => {
            note(
                ui,
                "No commits after this one on the checked-out branch.",
                p.text_dim,
            );
            return;
        }
        Some(CommitRange::Ready(rows)) => {
            let count = match rows.len() {
                1 => "1 commit".to_owned(),
                n => format!("{} commits", crate::number_format::count(ui, n)),
            };
            note(ui, format!("{count}, oldest first."), p.text_dim);
            egui::ScrollArea::vertical()
                .id_salt("commit-range-review")
                .max_height(RowKind::List.height() * LIST_ROWS)
                .show(ui, |ui| {
                    for (i, commit) in rows.iter().enumerate() {
                        let subject = if commit.subject.is_empty() {
                            "(No subject)"
                        } else {
                            &commit.subject
                        };
                        ListRow::new(("commit-range-row", i))
                            .read_only(true)
                            .label(subject)
                            .detail(format!(
                                "{} · {}",
                                commit.author,
                                absolute_date(commit.time)
                            ))
                            .trailing(short_id(commit.oid))
                            .show(ui);
                    }
                });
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

/// How many commits the list shows before it scrolls.
const LIST_ROWS: f32 = 8.0;

#[cfg(test)]
mod tests {
    use canopy_core::RepoSnapshot;

    use super::*;
    use crate::worker::Worker;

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
        reply.try_send(CommitRange::Ready(vec![])).expect("reply");
        form.update(Some(&tab));
        assert_eq!(form.result, Some(CommitRange::Ready(vec![])));
        tab.running = Some("Fetching".into());
        let mut during_fetch = form.clone();
        during_fetch.update(Some(&tab));
        assert_eq!(
            during_fetch.result,
            Some(CommitRange::Ready(vec![])),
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
        assert!(reply.try_send(CommitRange::Ready(vec![])).is_err());
    }
}
