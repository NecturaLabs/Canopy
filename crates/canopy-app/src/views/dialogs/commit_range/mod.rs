//! Review a local linear range, plan changes to it, and start them once the plan is checked.

mod readiness;

use std::collections::HashMap;
use std::ops::Range;
use std::path::PathBuf;
use std::sync::{Arc, Weak};

use canopy_core::{
    COMMIT_REVIEW_LIMIT, CommitRange, HeadInfo, MAX_REVIEW_MESSAGE_BYTES, Oid, PlanAction,
    PlanError, PlanRow, RepoState, ReviewCommit, ReviewMessage, ReviewUpstream, SquashMessageError,
    SquashMessageGroup, combine_squash_messages, short_id, squash_message_group,
    supports_review_message_text, validate_rebase_plan,
};
use crossbeam_channel::{Receiver, TryRecvError, bounded};
use egui::text::CharIndex;
use egui::{TextBuffer, Ui};

use super::{DialogWidth, KitDialog, Outcome, note, working};
use crate::action::Action;
use crate::tab::RepoTab;
use crate::ui::kit::button::icon_button_side;
use crate::ui::kit::chip::Badge;
use crate::ui::kit::overlay::DialogResult;
use crate::ui::kit::row::{Disclosure, ListRow, RowKind};
use crate::ui::kit::select::Select;
use crate::ui::kit::surface::Callout;
use crate::ui::kit::{Button, IconButton, Size, Tone};
use crate::ui::theme::palette;
use crate::worker::{Job, Op};
use egui_phosphor::regular as icon;

/// Pins a single preview to its original worktree, worker and checkout.
#[derive(Debug, Clone)]
pub struct ReviewRangeForm {
    pub repo: PathBuf,
    worker: Weak<crate::read_limit::Lane>,
    head: HeadInfo,
    base: Oid,
    reply: Receiver<CommitRange>,
    result: Option<CommitRange>,
    plan: Option<Vec<PlanRow>>,
    messages: MessageEditor,
    readiness: readiness::Readiness,
    sample: bool,
}

impl ReviewRangeForm {
    pub fn unavailable(tab: &RepoTab) -> Option<&'static str> {
        let Some(snap) = tab.snap.as_ref() else {
            return Some("Wait for the repository to load.");
        };
        if !tab.worker.is_alive() {
            return Some("Reopen the repository before editing commits.");
        }
        if !tab.worker.is_started() || tab.running.is_some() {
            return Some("Wait for the repository operation to finish.");
        }
        if snap.state == RepoState::Bisect {
            return Some("Reset bisect to edit commits.");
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
            messages: MessageEditor::default(),
            readiness: readiness::Readiness::default(),
            sample: false,
        })
    }

    /// For a screenshot: once the commits arrive, plan one move, one fixup and one drop.
    pub fn show_sample_plan(&mut self) {
        self.sample = true;
    }

    /// Whether the commits, and the sample plan if one was asked for, are on screen.
    pub fn is_loaded(&self) -> bool {
        self.result.is_some() && !self.sample
    }

    fn plan_sample(&mut self) {
        if self.sample
            && let Some(result) = &self.result
        {
            self.sample = false;
            // A range that cannot be edited (a merge) says why, without a plan.
            let CommitRange::Ready(rows, _) = result else {
                return;
            };
            let mut plan = start_plan(rows);
            if let [_, .., b, c, d] = plan.as_mut_slice() {
                std::mem::swap(b, c);
                c.action = PlanAction::Fixup;
                d.action = PlanAction::Drop;
            }
            self.plan = Some(plan);
        }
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
        self.messages
            .reconcile_combined(self.result.as_ref(), self.plan.as_deref());
        if !current || self.messages.poll() || self.messages.combined.poll() {
            self.result = Some(CommitRange::Stale);
            self.plan = None;
            self.messages = MessageEditor::default();
            self.readiness = readiness::Readiness::default();
            while self.reply.try_recv().is_ok() {}
        } else if self.result.is_none() {
            self.result = match self.reply.try_recv() {
                Ok(answer) => Some(answer),
                Err(TryRecvError::Disconnected) => Some(CommitRange::Unavailable),
                Err(TryRecvError::Empty) => None,
            };
        }
    }

    /// What the plan would run as it is now, or why it cannot start.
    fn candidate(&self) -> Result<readiness::Input<'_>, &'static str> {
        let (Some(range), Some(plan)) = (&self.result, self.plan.as_deref()) else {
            return Err("Wait for the commits to load.");
        };
        readiness::candidate(self.base, &self.head, range, plan, &self.messages)
    }

    /// Takes the answer to a check, or drops the check when the plan is no longer the one it was
    /// asked about. Returns why the plan cannot start.
    fn sync_readiness(&mut self) -> Option<&'static str> {
        let (stamp, blocked) = match self.candidate() {
            Ok(input) => (Some(input.stamp), None),
            Err(reason) => (None, Some(reason)),
        };
        self.readiness.sync(stamp.as_ref());
        blocked
    }

    fn begin_check(&mut self) -> Option<readiness::Request> {
        let input = self.candidate().ok()?;
        let drafts = input.drafts();
        let stamp = input.stamp;
        Some(self.readiness.begin(stamp, drafts))
    }

    fn open_combined(&mut self, selected: Oid) {
        let (Some(range), Some(plan)) = (&self.result, &self.plan) else {
            return;
        };
        self.messages.open_combined(range, plan, selected);
    }

    fn send_combined_next(&mut self, tab: &RepoTab) {
        if let Some((oid, reply, wanted)) = self.messages.combined.next() {
            tab.worker.send(Job::ReviewCommitMessage {
                base: self.base,
                expected: self.head.clone(),
                oid,
                reply,
                wanted,
            });
        }
    }

    fn open_message(&mut self, tab: &RepoTab, oid: Oid) {
        if !self.plan.as_deref().is_some_and(|plan| {
            plan.iter()
                .any(|row| row.oid == oid && row.action == PlanAction::Reword)
        }) {
            return;
        }
        if let Some((reply, wanted)) = self.messages.open(oid) {
            tab.worker.send(Job::ReviewCommitMessage {
                base: self.base,
                expected: self.head.clone(),
                oid,
                reply,
                wanted,
            });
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
    form.plan_sample();
    let branch = form.head.branch.clone().unwrap_or_default();
    let mut requested = None;
    let blocked = form.sync_readiness();
    let checking = form.readiness.checking();
    let start = form
        .result
        .as_ref()
        .zip(form.plan.as_deref())
        .map(|(range, plan)| start_label(range, plan));
    let result = KitDialog::new(salt)
        .title("Edit commits")
        .description(format!("On {branch}, after {}", short_id(form.base)))
        .width(DialogWidth::Wide)
        .destructive()
        .body(|ui| {
            requested = body(ui, form.result.as_ref(), &mut form.plan, &mut form.messages);
            form.readiness.show(ui);
        })
        .footer(|f| {
            f.cancel();
            if let Some(label) = start {
                f.confirm(label).confirm_loading(checking);
                if let Some(reason) = blocked {
                    f.confirm_disabled(reason);
                }
            }
        })
        .show(ctx);
    // Before anything else: an answer that arrives with the click on Cancel starts nothing.
    if result == DialogResult::Cancel {
        return Outcome::Close;
    }
    // Asked again: the body may have changed the plan or a message in this very frame, which
    // ends a check of what it was before.
    let _ = form.sync_readiness();
    if let Some(input) = form.readiness.passed().cloned() {
        return Outcome::Run(vec![Action::OpIn {
            repo: form.repo.clone(),
            op: Op::EditCommits(Box::new(input)),
        }]);
    }
    let Some(tab) = tab else {
        return Outcome::Keep;
    };
    if let Some(requested) = requested {
        match requested {
            MessageRequest::Reword(oid) => form.open_message(tab, oid),
            MessageRequest::Squash(oid) => form.open_combined(oid),
        }
        ctx.request_repaint();
    }
    form.send_combined_next(tab);
    if result == DialogResult::Confirm
        && let Some(request) = form.begin_check()
    {
        tab.worker.send(Job::ReviewRebaseReadiness {
            input: request.input,
            wanted: request.wanted,
            reply: request.reply,
        });
        ctx.request_repaint();
    }
    Outcome::Keep
}

/// The starting button's words: how many commits the plan rewrites and drops.
fn start_label(range: &CommitRange, plan: &[PlanRow]) -> String {
    let commits = |n: usize| {
        if n == 1 {
            "1 commit".to_owned()
        } else {
            format!("{n} commits")
        }
    };
    let Some(summary) = validate_rebase_plan(range, plan)
        .ok()
        .filter(canopy_core::PlanSummary::changed)
    else {
        return "Rewrite commits".to_owned();
    };
    match (
        plan.len() - summary.review_from - summary.drops,
        summary.drops,
    ) {
        (0, drops) => format!("Drop {}", commits(drops)),
        (kept, 0) => format!("Rewrite {}", commits(kept)),
        (kept, drops) => format!("Rewrite {}, drop {drops}", commits(kept)),
    }
}

enum MessageRequest {
    Reword(Oid),
    Squash(Oid),
}

fn body(
    ui: &mut Ui,
    range: Option<&CommitRange>,
    plan: &mut Option<Vec<PlanRow>>,
    messages: &mut MessageEditor,
) -> Option<MessageRequest> {
    let p = palette(ui.ctx());
    // Room for the whole list of actions above or below any row, however few commits there are.
    ui.set_min_height(MIN_BODY_HEIGHT);
    let problem = match range {
        None => {
            working(ui, "Reading local commits…");
            return None;
        }
        Some(CommitRange::Ready(rows, _)) if rows.is_empty() => {
            note(
                ui,
                "No commits after this one on the checked-out branch.",
                p.text_dim,
            );
            return None;
        }
        Some(range @ CommitRange::Ready(rows, upstream)) => {
            let count = match rows.len() {
                1 => "1 commit".to_owned(),
                n => format!("{} commits", crate::number_format::count(ui, n)),
            };
            note(
                ui,
                format!("{count}, oldest first. Nothing changes until you start."),
                p.text_dim,
            );
            let on_upstream = match upstream {
                ReviewUpstream::NotConfigured => 0,
                ReviewUpstream::Unavailable => {
                    note(ui, "Couldn’t check the local upstream.", p.warning);
                    0
                }
                ReviewUpstream::Checked {
                    count, complete, ..
                } => {
                    if !*complete {
                        note(
                            ui,
                            "Some commits couldn’t be checked against this snapshot.",
                            p.warning,
                        );
                    }
                    *count
                }
            };
            let current = plan.get_or_insert_with(|| start_plan(rows));
            let requested = plan_body(ui, range, rows, on_upstream, current, messages);
            let touched = current
                .iter()
                .zip(rows)
                .any(|(row, commit)| row.action != PlanAction::Pick || row.oid != commit.oid)
                || messages.draft_count() > 0;
            if touched
                && Button::new("Start over")
                    .ghost()
                    .size(Size::Sm)
                    .id_salt("commit-range-reset")
                    .tooltip("Put every commit back and discard the message drafts")
                    .show(ui)
                    .clicked()
            {
                *plan = None;
                *messages = MessageEditor::default();
                ui.ctx().request_repaint();
                return None;
            }
            return requested;
        }
        Some(CommitRange::Stale | CommitRange::NotReady) => {
            "The branch or the checkout changed, so this plan no longer fits. Close this and open it again."
                .to_owned()
        }
        Some(CommitRange::ContainsMerge) => {
            "These commits include a merge, and editing them would flatten it. Choose a commit after the merge.".to_owned()
        }
        Some(CommitRange::TooLong) => format!(
            "At most {COMMIT_REVIEW_LIMIT} commits can be edited at once. Choose a more recent commit."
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
    None
}

/// Every commit picked, in its own order: a plan that changes nothing yet.
fn start_plan(rows: &[ReviewCommit]) -> Vec<PlanRow> {
    rows.iter()
        .map(|commit| PlanRow {
            oid: commit.oid,
            action: PlanAction::Pick,
        })
        .collect()
}

const PLAN_ACTIONS: [(PlanAction, &str); 6] = [
    (PlanAction::Pick, "Pick"),
    (PlanAction::Reword, "Reword"),
    (PlanAction::Edit, "Edit"),
    (PlanAction::Squash, "Squash"),
    (PlanAction::Fixup, "Fixup"),
    (PlanAction::Drop, "Drop"),
];

/// The least height of the dialog's body: the open list of six actions stays inside the dialog.
const MIN_BODY_HEIGHT: f32 = 264.0;

/// How wide a row's action select is: its longest name, with the caret.
const ACTION_WIDTH: f32 = 96.0;

/// What an action does to its commit, for a pointer resting on it.
fn explain(action: PlanAction) -> &'static str {
    match action {
        PlanAction::Pick => "Keep the commit as it is",
        PlanAction::Reword => "Keep the changes and write a new message",
        PlanAction::Edit => "Stop at this commit so you can change its files",
        PlanAction::Squash => "Fold it into the commit above and combine the messages",
        PlanAction::Fixup => "Fold it into the commit above and drop its message",
        PlanAction::Drop => "Remove the commit and its changes from the branch",
    }
}

/// One commit of the plan on one line: subject, author, id, then its message, its action and the two
/// moves, which stand in the same columns on every row. Returns the message asked for
/// and the place to move the commit to.
fn plan_row(
    ui: &mut Ui,
    commit: &ReviewCommit,
    published: bool,
    row: &mut PlanRow,
    message: Option<MessageRequest>,
    valid: bool,
    (at, len): (usize, usize),
) -> (Option<MessageRequest>, Option<usize>) {
    let id = short_id(row.oid);
    let subject = if commit.subject.is_empty() {
        "(No subject)"
    } else {
        &commit.subject
    };
    let icon_size = crate::ui::theme::metrics().control_sm;
    let gap = crate::ui::theme::XS;
    let (mut requested, mut target) = (None, None);
    let mut line = ListRow::new(("commit-range-row", commit.oid))
        .read_only(true)
        .label(subject)
        .detail(commit.author.clone())
        .trailing(id.clone());
    if published {
        line = line
            .trailing_badge(Badge::new("On upstream"))
            .accessible_name(format!("{subject}, {id}, On recorded upstream"));
    }
    line.trailing_ui(ACTION_WIDTH + 3.0 * (icon_size + 2.0 * gap), |ui| {
        // Left to right, so Tab goes through the controls as they are read.
        ui.with_layout(egui::Layout::left_to_right(egui::Align::Center), |ui| {
            // The same room on every row, with or without a message to edit.
            let slot = egui::vec2(icon_size + gap, icon_size);
            ui.allocate_ui(slot, |ui| {
                ui.set_min_size(slot);
                let Some(message) = message else { return };
                let (name, enabled) = match message {
                    MessageRequest::Reword(_) => (format!("Edit message for {id}"), true),
                    MessageRequest::Squash(_) => {
                        (format!("Edit combined message for Squash {id}"), valid)
                    }
                };
                if IconButton::new(icon::PENCIL_SIMPLE, name)
                    .size(Size::Sm)
                    .id_salt("message")
                    .enabled(enabled)
                    .disabled_reason("Put a commit you’re keeping above it first.")
                    .show(ui)
                    .clicked()
                {
                    requested = Some(message);
                }
            });
            let before = row.action;
            Select::new(&mut row.action, &PLAN_ACTIONS)
                .name(format!("Action for {id}"))
                .tooltip(explain(before))
                .width(ACTION_WIDTH)
                .size(Size::Sm)
                .id_salt("action")
                .show(ui);
            if row.action != before {
                // Both need a message before the plan can start: open it at once.
                requested = match row.action {
                    PlanAction::Reword => Some(MessageRequest::Reword(row.oid)),
                    PlanAction::Squash => Some(MessageRequest::Squash(row.oid)),
                    _ => None,
                };
            }
            for (glyph, word, to) in [
                (icon::ARROW_UP, "earlier", at.checked_sub(1)),
                (icon::ARROW_DOWN, "later", (at + 1 < len).then_some(at + 1)),
            ] {
                // The ends of the list keep the slot and leave out the arrow that leads nowhere.
                let Some(to) = to else {
                    ui.allocate_space(egui::Vec2::splat(icon_button_side(Size::Sm)));
                    continue;
                };
                if IconButton::new(glyph, format!("Move {id} {word}"))
                    .size(Size::Sm)
                    .id_salt(word)
                    .show(ui)
                    .clicked()
                {
                    target = Some(to);
                }
            }
        });
    })
    .show(ui);
    (requested, target)
}

fn plan_body(
    ui: &mut Ui,
    range: &CommitRange,
    original: &[ReviewCommit],
    on_upstream: usize,
    plan: &mut [PlanRow],
    messages: &mut MessageEditor,
) -> Option<MessageRequest> {
    let original_by_id: HashMap<_, _> = original
        .iter()
        .enumerate()
        .map(|(index, commit)| (commit.oid, (commit, index < on_upstream)))
        .collect();
    let len = plan.len();
    let mut swap = None;
    let mut requested = None;
    let valid = validate_rebase_plan(range, plan).is_ok();
    let mut first_squashes = std::collections::HashSet::new();
    let mut first = true;
    for row in plan.iter() {
        match row.action {
            PlanAction::Pick | PlanAction::Reword | PlanAction::Edit => first = true,
            PlanAction::Squash if first => {
                first_squashes.insert(row.oid);
                first = false;
            }
            _ => {}
        }
    }
    egui::ScrollArea::vertical()
        .id_salt("commit-range-plan")
        .max_height(RowKind::List.height() * LIST_ROWS)
        .show(ui, |ui| {
            for (i, row) in plan.iter_mut().enumerate() {
                let Some(&(commit, published)) = original_by_id.get(&row.oid) else {
                    continue;
                };
                let message = match row.action {
                    PlanAction::Reword => Some(MessageRequest::Reword(row.oid)),
                    PlanAction::Squash if first_squashes.contains(&row.oid) => {
                        Some(MessageRequest::Squash(row.oid))
                    }
                    _ => None,
                };
                ui.push_id(row.oid, |ui| {
                    let (asked, to) =
                        plan_row(ui, commit, published, row, message, valid, (i, len));
                    requested = asked.or(requested.take());
                    swap = to.map(|to| (i, to)).or(swap);
                });
            }
        });
    if let Some((i, target)) = swap {
        plan.swap(i, target);
        ui.ctx().request_repaint();
    }
    messages.keep_reword_rows(plan);
    messages.reconcile_combined(Some(range), Some(plan));
    messages.show(ui);
    messages.combined.show(ui);
    messages.show_dormant_combined(ui, range, plan);
    let count = messages.draft_count();
    let no_editor = messages.active.is_none() && messages.combined.active.is_none();
    if (count > 1 || (count == 1 && no_editor))
        && Button::new(if count == 1 {
            "Discard message draft"
        } else {
            "Discard all message drafts"
        })
        .secondary()
        .size(Size::Sm)
        .show(ui)
        .clicked()
    {
        *messages = MessageEditor::default();
    }
    let summary = validate_rebase_plan(range, plan);
    if let Err(problem) = &summary {
        let message = match problem {
            PlanError::FoldWithoutTarget => "Put a commit you’re keeping before Squash or Fixup.",
            PlanError::NoSurvivingCommit => "The plan needs at least one commit to keep.",
            _ => "This plan no longer matches the commits. Start over.",
        };
        Callout::new(Tone::Warning, message).show(ui);
    }
    if let Ok(summary) = summary
        && !summary.proven_upstream.is_empty()
    {
        let count = summary.proven_upstream.len();
        let noun = if count == 1 { "commit" } else { "commits" };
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
        Callout::new(
                Tone::Warning,
                format!(
                    "{count} {noun} already on the upstream, as last fetched: {shown}{other}. The branch will diverge from it, and the next push has to be a force push with lease."
                ),
            )
            .show(ui);
    }
    requested
}

const MESSAGE_DRAFTS: usize = 4;

#[derive(Clone)]
struct MessageDraft {
    original: String,
    text: String,
    rejected: Option<&'static str>,
    revision: u64,
}

impl std::fmt::Debug for MessageDraft {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("MessageDraft").finish_non_exhaustive()
    }
}

fn message_problem(text: &str, remaining: usize) -> Option<&'static str> {
    if text.len() > remaining {
        Some("Each message can be up to 32 KiB. Your draft is unchanged.")
    } else if !supports_review_message_text(text) {
        Some("That change contains unsupported control characters. The draft was kept as it was.")
    } else {
        None
    }
}

/// A transaction for one edit frame. Paste first deletes selected text; if insertion is invalid,
/// restore the whole original frame before egui lays out the resulting text.
struct MessageBuffer<'a> {
    accepted: &'a str,
    text: String,
    rejected: Option<&'static str>,
}

impl<'a> MessageBuffer<'a> {
    fn new(accepted: &'a str) -> Self {
        Self {
            accepted,
            text: accepted.to_owned(),
            rejected: None,
        }
    }
}

impl TextBuffer for MessageBuffer<'_> {
    fn is_mutable(&self) -> bool {
        true
    }

    fn as_str(&self) -> &str {
        &self.text
    }

    fn insert_text(&mut self, text: &str, char_index: CharIndex) -> usize {
        if self.rejected.is_some() {
            return 0;
        }
        if let Some(problem) = message_problem(text, MAX_REVIEW_MESSAGE_BYTES - self.text.len()) {
            self.rejected = Some(problem);
            self.text.clear();
            self.text.push_str(self.accepted);
            return 0;
        }
        self.text.insert_text(text, char_index)
    }

    fn delete_char_range(&mut self, char_range: Range<CharIndex>) {
        if self.rejected.is_none() {
            self.text.delete_char_range(char_range);
        }
    }

    fn type_id(&self) -> std::any::TypeId {
        std::any::TypeId::of::<MessageBuffer<'static>>()
    }
}

#[derive(Debug, Clone, Default)]
struct MessageEditor {
    drafts: HashMap<Oid, MessageDraft>,
    active: Option<Oid>,
    reply: Option<Receiver<ReviewMessage>>,
    wanted: Option<Arc<()>>,
    focus_once: bool,
    problem: Option<&'static str>,
    revision: u64,
    combined: CombinedEditor,
}

impl MessageEditor {
    fn open(&mut self, oid: Oid) -> Option<(crossbeam_channel::Sender<ReviewMessage>, Weak<()>)> {
        if self.active == Some(oid) && (self.reply.is_some() || self.drafts.contains_key(&oid)) {
            return None;
        }
        self.close();
        self.combined.close();
        self.active = Some(oid);
        if self.drafts.contains_key(&oid) {
            self.focus_once = true;
            return None;
        }
        if self.draft_count() >= MESSAGE_DRAFTS {
            self.problem = Some(
                "This plan has four drafts, including earlier combined drafts when present. Discard one to open another.",
            );
            return None;
        }
        let (send, reply) = bounded(1);
        let wanted = Arc::new(());
        let gate = Arc::downgrade(&wanted);
        self.wanted = Some(wanted);
        self.reply = Some(reply);
        Some((send, gate))
    }

    fn draft_count(&self) -> usize {
        self.drafts.len() + self.combined.drafts.len()
    }

    fn open_combined(&mut self, range: &CommitRange, plan: &[PlanRow], selected: Oid) {
        let Some(key) = self.combined_key(range, plan, selected) else {
            return;
        };
        let source = self
            .reword_source(key.group.receiver)
            .map(|draft| draft.text.clone());
        let has_space = self.draft_count() < MESSAGE_DRAFTS;
        self.close();
        self.combined.open(key, source, has_space);
    }

    fn reword_source(&self, receiver: PlanRow) -> Option<&MessageDraft> {
        (receiver.action == PlanAction::Reword)
            .then(|| self.drafts.get(&receiver.oid))
            .flatten()
            .filter(|draft| draft.text != draft.original)
    }

    fn combined_key(
        &self,
        range: &CommitRange,
        plan: &[PlanRow],
        selected: Oid,
    ) -> Option<CombinedKey> {
        let group = squash_message_group(range, plan, selected).ok()??;
        let start = plan.iter().position(|row| row.oid == group.receiver.oid)?;
        let receiver_revision = self
            .reword_source(group.receiver)
            .map(|draft| draft.revision);
        let span = std::iter::once(plan[start])
            .chain(plan[start + 1..].iter().copied().take_while(|row| {
                matches!(
                    row.action,
                    PlanAction::Squash | PlanAction::Fixup | PlanAction::Drop
                )
            }))
            .collect();
        Some(CombinedKey {
            group,
            receiver_revision,
            span,
        })
    }

    fn reconcile_combined(&mut self, range: Option<&CommitRange>, plan: Option<&[PlanRow]>) {
        let Some(active) = &self.combined.active else {
            return;
        };
        let current = range.zip(plan).and_then(|(range, plan)| {
            active
                .group
                .squash
                .first()
                .and_then(|&oid| self.combined_key(range, plan, oid))
        });
        if current.as_ref() != Some(active) {
            self.combined.close();
        }
    }

    fn dormant_combined(&self, range: &CommitRange, plan: &[PlanRow]) -> Vec<(u64, CombinedKey)> {
        let mut dormant = self
            .combined
            .drafts
            .iter()
            .filter_map(|(key, stored)| {
                let current = key
                    .group
                    .squash
                    .first()
                    .and_then(|&oid| self.combined_key(range, plan, oid));
                (current.as_ref() != Some(key)).then(|| (stored.ordinal, key.clone()))
            })
            .collect::<Vec<_>>();
        dormant.sort_by_key(|(ordinal, _)| *ordinal);
        dormant
    }

    fn show_dormant_combined(&mut self, ui: &mut Ui, range: &CommitRange, plan: &[PlanRow]) {
        let dormant = self.dormant_combined(range, plan);
        if dormant.is_empty() {
            return;
        }
        let mut expanded = self.combined.show_dormant;
        let mut discarded = None;
        let ink = palette(ui.ctx()).text_dim;
        Disclosure::new(
            "older-combined-drafts",
            format!("Earlier combined drafts ({})", dormant.len()),
            &mut expanded,
        )
        .show(ui, |ui| {
            for (ordinal, key) in dormant {
                let receiver = short_id(key.group.receiver.oid);
                let count = key.group.squash.len();
                let noun = if count == 1 { "message" } else { "messages" };
                let name = format!("Draft {ordinal}: {receiver} + {count} Squash {noun}");
                ui.horizontal_wrapped(|ui| {
                    note(ui, &name, ink);
                    let button = Button::new("Discard")
                        .secondary()
                        .size(Size::Sm)
                        .id_salt(("discard-combined-draft", ordinal))
                        .show(ui);
                    ui.ctx().accesskit_node_builder(button.id, |node| {
                        node.set_label(format!("Discard {name}"));
                    });
                    if button.clicked() {
                        discarded = Some(key);
                    }
                });
            }
        });
        self.combined.show_dormant = expanded;
        if let Some(key) = discarded {
            self.combined.discard(&key);
        }
    }

    fn close(&mut self) {
        self.active = None;
        self.reply = None;
        self.wanted = None;
        self.focus_once = false;
        self.problem = None;
    }

    fn keep_reword_rows(&mut self, rows: &[PlanRow]) {
        let wanted = |oid| {
            rows.iter()
                .any(|row| row.oid == oid && row.action == PlanAction::Reword)
        };
        if self.active.is_some_and(|oid| !wanted(oid)) {
            self.close();
        }
    }

    /// Returns true if the worker found the checkout became stale.
    fn poll(&mut self) -> bool {
        let (Some(oid), Some(reply)) = (self.active, &self.reply) else {
            return false;
        };
        let outcome = match reply.try_recv() {
            Ok(outcome) => outcome,
            Err(TryRecvError::Empty) => return false,
            Err(TryRecvError::Disconnected) => ReviewMessage::Unavailable,
        };
        self.reply = None;
        self.wanted = None;
        self.problem = match outcome {
            ReviewMessage::Ready(original) => {
                if let Some(problem) = message_problem(&original, MAX_REVIEW_MESSAGE_BYTES) {
                    Some(problem)
                } else {
                    self.focus_once = true;
                    self.drafts.insert(
                        oid,
                        MessageDraft {
                            text: original.clone(),
                            original,
                            rejected: None,
                            revision: 0,
                        },
                    );
                    None
                }
            }
            ReviewMessage::Stale => return true,
            ReviewMessage::Unavailable => Some(
                "Canopy couldn’t read this message from local Git history. No fetch was attempted.",
            ),
            ReviewMessage::Unsupported => {
                Some("Canopy can’t edit this message without changing its encoding or characters.")
            }
            ReviewMessage::TooLarge => {
                Some("This commit’s data or message exceeds the editor’s size limit.")
            }
            ReviewMessage::NotInRange => Some("This commit is no longer in the reviewed range."),
        };
        false
    }

    fn show(&mut self, ui: &mut Ui) {
        let Some(oid) = self.active else { return };
        let p = palette(ui.ctx());
        if let Some(draft) = self.drafts.get_mut(&oid) {
            if message_field(
                ui,
                draft,
                ("reword-message", oid),
                &format!("Commit message for {}", short_id(oid)),
                &mut self.focus_once,
            ) {
                self.revision += 1;
                draft.revision = self.revision;
            }
        } else if let Some(problem) = self.problem {
            note(ui, problem, p.warning);
        } else if self.reply.is_some() {
            working(ui, "Reading the original local message…");
        }
        let ask = editor_buttons(ui, self.drafts.get_mut(&oid));
        if ask.changed
            && let Some(draft) = self.drafts.get_mut(&oid)
        {
            self.revision += 1;
            draft.revision = self.revision;
        }
        if ask.discard {
            self.drafts.remove(&oid);
        }
        if ask.close || ask.discard {
            self.close();
        }
    }
}

fn message_field(
    ui: &mut Ui,
    draft: &mut MessageDraft,
    salt: impl std::hash::Hash + std::fmt::Debug,
    label: &str,
    focus_once: &mut bool,
) -> bool {
    let mut edit = MessageBuffer::new(&draft.text);
    let before = draft.text.clone();
    let p = palette(ui.ctx());
    let label = ui.label(label);
    let id = ui.id().with(salt);
    let m = crate::ui::theme::metrics();
    let s = p.s();
    if std::mem::take(focus_once) {
        ui.memory_mut(|memory| memory.request_focus(id));
        label.scroll_to_me(Some(egui::Align::Center));
    }
    let line = ui.text_style_height(&egui::TextStyle::Body);
    egui::ScrollArea::vertical()
        .id_salt(id.with("scroll"))
        .max_height(6.0 * line + crate::ui::theme::SM)
        .show(ui, |ui| {
            ui.add(
                egui::TextEdit::multiline(&mut edit)
                    .id(id)
                    .desired_rows(3)
                    .margin(crate::ui::theme::SM)
                    .desired_width(ui.available_width())
                    .font(egui::FontId::proportional(m.body_size))
                    .text_color(p.text)
                    .background_color(s.field),
            )
            .labelled_by(label.id);
        });
    // Keep the draft, not a second collection of snapshots in egui's undo stack.
    if let Some(mut state) = egui::text_edit::TextEditState::load(ui.ctx(), id) {
        state.clear_undoer();
        state.store(ui.ctx(), id);
    }
    if let Some(problem) = edit.rejected {
        draft.rejected = Some(problem);
    } else if edit.text != draft.text {
        draft.text = edit.text.into_boxed_str().into_string();
        draft.rejected = None;
    }
    if let Some(problem) = draft.rejected {
        note(ui, problem, p.warning);
    }
    draft.text != before
}

/// What the row under a message asked for.
#[derive(Default)]
struct EditorAsk {
    close: bool,
    discard: bool,
    changed: bool,
}

/// The one row of buttons under a message: done with it, back to the original, or without it.
fn editor_buttons(ui: &mut Ui, draft: Option<&mut MessageDraft>) -> EditorAsk {
    let mut ask = EditorAsk::default();
    ui.horizontal_wrapped(|ui| {
        let button = |text: &str| Button::new(text).size(Size::Sm);
        ask.close = button("Done")
            .secondary()
            .tooltip("Close the message and keep it for the plan")
            .show(ui)
            .clicked();
        let Some(draft) = draft else { return };
        if button("Restore original")
            .ghost()
            .enabled(draft.text != draft.original || draft.rejected.is_some())
            .disabled_reason("The message is as it was.")
            .show(ui)
            .clicked()
        {
            ask.changed = draft.text != draft.original;
            draft.text.clone_from(&draft.original);
            draft.rejected = None;
        }
        ask.discard = button("Discard draft").ghost().show(ui).clicked();
    });
    ask
}

#[derive(Debug, Clone, Hash, PartialEq, Eq)]
struct CombinedKey {
    group: SquashMessageGroup,
    receiver_revision: Option<u64>,
    span: Vec<PlanRow>,
}

#[derive(Clone, Default)]
struct CombinedRead {
    sources: Vec<(Oid, String)>,
    joined_len: usize,
    trailing_lf: usize,
    reply: Option<Receiver<ReviewMessage>>,
    wanted: Option<Arc<()>>,
}

impl std::fmt::Debug for CombinedRead {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("CombinedRead").finish_non_exhaustive()
    }
}

#[derive(Debug, Clone)]
struct StoredCombined {
    ordinal: u64,
    draft: MessageDraft,
}

#[derive(Debug, Clone, Default)]
struct CombinedEditor {
    active: Option<CombinedKey>,
    drafts: HashMap<CombinedKey, StoredCombined>,
    next_ordinal: u64,
    show_dormant: bool,
    read: Option<CombinedRead>,
    problem: Option<String>,
    focus_once: bool,
}

impl CombinedEditor {
    fn open(&mut self, key: CombinedKey, receiver: Option<String>, has_space: bool) {
        if self.active.as_ref() == Some(&key) && self.read.is_some() {
            return;
        }
        self.close();
        let known = self.drafts.contains_key(&key);
        self.active = Some(key);
        if known {
            self.focus_once = true;
        } else if has_space {
            self.read = Some(CombinedRead::default());
            if let Some(receiver) = receiver {
                self.append(receiver);
            }
        } else {
            self.problem = Some("This plan has four drafts, including earlier combined drafts when present. Discard one to open another.".into());
        }
    }

    fn close(&mut self) {
        self.active = None;
        self.read = None;
        self.problem = None;
        self.focus_once = false;
    }

    fn source_id(key: &CombinedKey, read: &CombinedRead) -> Option<Oid> {
        std::iter::once(key.group.receiver.oid)
            .chain(key.group.squash.iter().copied())
            .nth(read.sources.len())
    }

    fn next(&mut self) -> Option<(Oid, crossbeam_channel::Sender<ReviewMessage>, Weak<()>)> {
        let key = self.active.as_ref()?;
        let read = self.read.as_mut()?;
        if read.reply.is_some() {
            return None;
        }
        let oid = Self::source_id(key, read)?;
        let (send, reply) = bounded(1);
        let wanted = Arc::new(());
        let gate = Arc::downgrade(&wanted);
        read.wanted = Some(wanted);
        read.reply = Some(reply);
        Some((oid, send, gate))
    }

    fn poll(&mut self) -> bool {
        let (Some(key), Some(read)) = (&self.active, &mut self.read) else {
            return false;
        };
        let Some(reply) = &read.reply else {
            return false;
        };
        let outcome = match reply.try_recv() {
            Ok(outcome) => outcome,
            Err(TryRecvError::Empty) => return false,
            Err(TryRecvError::Disconnected) => ReviewMessage::Unavailable,
        };
        read.reply = None;
        read.wanted = None;
        let id = Self::source_id(key, read).map(short_id).unwrap_or_default();
        let problem = match outcome {
            ReviewMessage::Ready(text) => {
                self.append(text);
                return false;
            }
            ReviewMessage::Stale => return true,
            ReviewMessage::Unavailable => {
                format!("Couldn’t read {id} from local Git history. No fetch was attempted.")
            }
            ReviewMessage::Unsupported => {
                format!("Canopy can’t preserve the encoding or characters of {id}.")
            }
            ReviewMessage::TooLarge => {
                format!("The commit data or message for {id} exceeds the size limit.")
            }
            ReviewMessage::NotInRange => format!("{id} is no longer in the reviewed range."),
        };
        self.read = None;
        self.problem = Some(problem);
        false
    }

    fn append(&mut self, text: String) {
        let (Some(key), Some(read)) = (&self.active, &mut self.read) else {
            return;
        };
        let Some(oid) = Self::source_id(key, read) else {
            return;
        };
        // Match the combiner's blank-line separator and cap partial reads too. Do not keep a
        // large list of messages while waiting for the last source or copy text from Fixup/Drop.
        let separator = if text.is_empty() || read.joined_len == 0 {
            0
        } else {
            2 - read.trailing_lf
        };
        if read.joined_len + separator + text.len() > MAX_REVIEW_MESSAGE_BYTES {
            self.read = None;
            self.problem =
                Some("The combined message exceeds 32 KiB. No draft was created.".into());
            return;
        }
        read.joined_len += separator + text.len();
        if !text.is_empty() {
            let tail = text.bytes().rev().take_while(|&byte| byte == b'\n').count();
            read.trailing_lf = if tail == text.len() {
                (read.trailing_lf + separator + tail).min(2)
            } else {
                tail.min(2)
            };
        }
        read.sources.push((oid, text));
        if Self::source_id(key, read).is_some() {
            return;
        }
        let sources = read
            .sources
            .iter()
            .map(|(oid, text)| (*oid, text.as_str()))
            .collect::<Vec<_>>();
        let result = combine_squash_messages(&key.group, &sources);
        self.read = None;
        match result {
            Ok(original) => {
                self.next_ordinal += 1;
                self.drafts.insert(
                    key.clone(),
                    StoredCombined {
                        ordinal: self.next_ordinal,
                        draft: MessageDraft {
                            text: original.clone(),
                            original,
                            rejected: None,
                            revision: 0,
                        },
                    },
                );
                self.focus_once = true;
            }
            Err(problem) => {
                self.problem = Some(
                    match problem {
                        SquashMessageError::WrongMessages => {
                            "The messages no longer match this group."
                        }
                        SquashMessageError::Unsupported => {
                            "Canopy can’t preserve the combined message as editable text."
                        }
                        SquashMessageError::TooLarge => {
                            "The combined message exceeds 32 KiB. No draft was created."
                        }
                    }
                    .into(),
                );
            }
        }
    }

    fn discard(&mut self, key: &CombinedKey) {
        self.drafts.remove(key);
        if self.active.as_ref() == Some(key) {
            self.close();
        }
    }

    fn show(&mut self, ui: &mut Ui) {
        let Some(key) = self.active.as_ref() else {
            return;
        };
        let receiver = short_id(key.group.receiver.oid);
        let p = palette(ui.ctx());
        if let Some(stored) = self.drafts.get_mut(key) {
            note(
                ui,
                "Starts with the receiving commit’s message, using its Reword draft if edited. Adds only messages marked Squash. Fixup and Drop messages are left out.",
                p.text_dim,
            );
            if message_field(
                ui,
                &mut stored.draft,
                ("combined-message", key),
                &format!("Combined message for {receiver}"),
                &mut self.focus_once,
            ) {
                stored.draft.revision += 1;
            }
        } else if let Some(problem) = &self.problem {
            note(ui, problem, p.warning);
        } else if let Some(read) = &self.read {
            working(
                ui,
                &format!(
                    "Reading local messages for {receiver} ({}/{} ready)…",
                    read.sources.len(),
                    key.group.squash.len() + 1
                ),
            );
        }
        let ask = editor_buttons(ui, self.drafts.get_mut(key).map(|stored| &mut stored.draft));
        if ask.changed
            && let Some(stored) = self.drafts.get_mut(key)
        {
            stored.draft.revision += 1;
        }
        if ask.discard {
            self.drafts.remove(key);
        }
        if ask.close || ask.discard {
            self.close();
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

    fn picks(range: &CommitRange) -> Vec<PlanRow> {
        let CommitRange::Ready(rows, _) = range else {
            panic!("a range");
        };
        start_plan(rows)
    }

    #[test]
    fn squash_reads_only_contributing_oids_one_at_a_time() {
        let ids = [1, 2, 3, 4, 5].map(|b| Oid::from_bytes(&[b; 20]).expect("fixture ID"));
        let [receiver, fixup, first, drop, last] = ids;
        let range = CommitRange::Ready(
            ids.into_iter()
                .map(|oid| ReviewCommit {
                    oid,
                    subject: "Fixture".into(),
                    author: "Author".into(),
                    time: 1,
                })
                .collect(),
            ReviewUpstream::NotConfigured,
        );
        let mut plan = picks(&range);
        for (row, action) in plan.iter_mut().zip([
            PlanAction::Reword,
            PlanAction::Fixup,
            PlanAction::Squash,
            PlanAction::Drop,
            PlanAction::Squash,
        ]) {
            row.action = action;
        }
        let mut messages = MessageEditor::default();
        messages.drafts.insert(
            receiver,
            MessageDraft {
                original: "Original receiver".into(),
                text: "Edited receiver\n".into(),
                rejected: None,
                revision: 1,
            },
        );
        messages.open_combined(&range, &plan, first);
        let key = messages.combined.active.clone().expect("combined group");
        assert_eq!(key.group.squash, [first, last]);
        for (expected, text) in [(first, "\tFirst squash"), (last, "Last squash\n")] {
            let (oid, reply, wanted) = messages.combined.next().expect("next local read");
            assert_eq!(oid, expected);
            assert!(![receiver, fixup, drop].contains(&oid));
            assert!(wanted.upgrade().is_some());
            assert!(
                messages.combined.next().is_none(),
                "only one request in flight"
            );
            reply
                .try_send(ReviewMessage::Ready(text.into()))
                .expect("same local read");
            assert!(!messages.combined.poll());
        }
        assert!(messages.combined.next().is_none());
        assert_eq!(messages.draft_count(), 2);
        let combined = &mut messages
            .combined
            .drafts
            .get_mut(&key)
            .expect("combined draft")
            .draft;
        assert_eq!(
            combined.original,
            "Edited receiver\n\n\tFirst squash\n\nLast squash\n"
        );
        combined.text = "Edited combination".into();

        // Reordering hides this draft; reopening an exact key keeps its edits.
        plan.swap(2, 4);
        messages.reconcile_combined(Some(&range), Some(&plan));
        assert!(messages.combined.active.is_none());
        plan.swap(2, 4);
        messages.open_combined(&range, &plan, last);
        assert_eq!(messages.combined.active.as_ref(), Some(&key));
        assert!(messages.combined.next().is_none());
        assert_eq!(
            messages.combined.drafts[&key].draft.text,
            "Edited combination"
        );

        // A new Reword revision invalidates the old combination and cancels a pending read
        // when its group changes again.
        messages.drafts.get_mut(&receiver).expect("reword").revision = 2;
        messages.reconcile_combined(Some(&range), Some(&plan));
        assert!(messages.combined.active.is_none());
        messages.open_combined(&range, &plan, first);
        let (_, reply, wanted) = messages.combined.next().expect("new revision");
        plan[2].action = PlanAction::Fixup;
        messages.reconcile_combined(Some(&range), Some(&plan));
        assert!(wanted.upgrade().is_none());
        assert!(
            reply
                .try_send(ReviewMessage::Ready("Late text".into()))
                .is_err()
        );
        assert_eq!(
            messages.combined.drafts[&key].draft.text,
            "Edited combination"
        );
    }

    #[test]
    fn one_dormant_combined_draft_can_free_a_full_shared_budget() {
        let ids = [1, 2].map(|b| Oid::from_bytes(&[b; 20]).expect("fixture ID"));
        let [receiver, squash] = ids;
        let range = CommitRange::Ready(
            ids.into_iter()
                .map(|oid| ReviewCommit {
                    oid,
                    subject: "Commit".into(),
                    author: "Fixture".into(),
                    time: 1,
                })
                .collect(),
            ReviewUpstream::NotConfigured,
        );
        let mut plan = picks(&range);
        plan[0].action = PlanAction::Reword;
        plan[1].action = PlanAction::Squash;
        let make_draft = |revision| MessageDraft {
            original: "Original".into(),
            text: format!("Edited {revision}"),
            rejected: None,
            revision,
        };
        let mut messages = MessageEditor::default();
        messages.drafts.insert(receiver, make_draft(3));
        let current = messages.combined_key(&range, &plan, squash).expect("group");
        let mut expected = Vec::new();
        for revision in 1..=3 {
            let mut key = current.clone();
            key.receiver_revision = Some(revision);
            messages.combined.drafts.insert(
                key.clone(),
                StoredCombined {
                    ordinal: revision,
                    draft: make_draft(revision),
                },
            );
            if revision != 3 {
                expected.push((revision, key));
            }
        }
        assert_eq!(messages.draft_count(), MESSAGE_DRAFTS);
        assert_eq!(messages.dormant_combined(&range, &plan), expected);
        messages.combined.discard(&expected[0].1);
        assert_eq!(messages.dormant_combined(&range, &plan), expected[1..]);
        assert_eq!(messages.draft_count(), MESSAGE_DRAFTS - 1);
        assert_eq!(messages.combined.drafts[&current].draft.text, "Edited 3");
        assert_eq!(
            messages.combined.drafts[&expected[1].1].draft.text,
            "Edited 2"
        );
        assert_eq!(messages.drafts[&receiver].text, "Edited 3");
    }

    #[test]
    fn squash_counts_the_joined_tail_at_the_exact_byte_limit() {
        let [a, b, c] = [1, 2, 3].map(|byte| Oid::from_bytes(&[byte; 20]).expect("fixture ID"));
        let receiver = PlanRow {
            oid: a,
            action: PlanAction::Pick,
        };
        let key = CombinedKey {
            group: SquashMessageGroup {
                receiver,
                squash: vec![b, c],
            },
            receiver_revision: None,
            span: vec![
                receiver,
                PlanRow {
                    oid: b,
                    action: PlanAction::Squash,
                },
                PlanRow {
                    oid: c,
                    action: PlanAction::Squash,
                },
            ],
        };
        let mut editor = CombinedEditor::default();
        editor.open(key.clone(), Some("A".into()), true);
        editor.append("\n".into());
        editor.append("x".repeat(MAX_REVIEW_MESSAGE_BYTES - 4));
        let stored = editor.drafts.get(&key).expect("exact limit is allowed");
        assert_eq!(stored.draft.original.len(), MAX_REVIEW_MESSAGE_BYTES);
        assert!(stored.draft.original.starts_with("A\n\n\nx"));
    }

    #[test]
    fn squash_stops_at_the_shared_byte_cap_without_a_partial_draft() {
        let receiver = Oid::from_bytes(&[1; 20]).expect("receiver");
        let squash = Oid::from_bytes(&[2; 20]).expect("squash");
        let receiver = PlanRow {
            oid: receiver,
            action: PlanAction::Pick,
        };
        let key = CombinedKey {
            group: SquashMessageGroup {
                receiver,
                squash: vec![squash],
            },
            receiver_revision: None,
            span: vec![
                receiver,
                PlanRow {
                    oid: squash,
                    action: PlanAction::Squash,
                },
            ],
        };
        let mut editor = CombinedEditor::default();
        editor.open(key.clone(), None, false);
        assert!(
            editor.next().is_none(),
            "a full shared budget performs no reads"
        );
        editor.open(key, Some("x".repeat(MAX_REVIEW_MESSAGE_BYTES - 1)), true);
        let (_, reply, _) = editor.next().expect("squash read");
        reply
            .try_send(ReviewMessage::Ready("y".into()))
            .expect("reply");
        assert!(!editor.poll());
        assert!(editor.drafts.is_empty());
        assert!(editor.next().is_none());
        assert!(
            editor
                .problem
                .as_deref()
                .is_some_and(|text| text.contains("32 KiB"))
        );
    }

    #[test]
    fn reword_asks_for_only_the_selected_local_message_and_ignores_old_replies() {
        let base = Oid::from_bytes(&[0x12; 20]).expect("base");
        let first = Oid::from_bytes(&[0x13; 20]).expect("first");
        let tip = Oid::from_bytes(&[0x14; 20]).expect("tip");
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
        let mut form = ReviewRangeForm::open(&tab, head.clone(), base).expect("ready checkout");
        let Job::ReviewCommitRange { reply, .. } = jobs.try_recv().expect("one range read") else {
            panic!("expected range preview");
        };
        reply
            .try_send(CommitRange::Ready(
                [first, tip]
                    .into_iter()
                    .map(|oid| ReviewCommit {
                        oid,
                        subject: "Commit".into(),
                        author: "Fixture".into(),
                        time: 1,
                    })
                    .collect(),
                ReviewUpstream::NotConfigured,
            ))
            .expect("range reply");
        form.update(Some(&tab));
        form.plan = Some(picks(form.result.as_ref().expect("local range")));
        form.open_message(&tab, first);
        assert!(jobs.is_empty(), "Pick never requests a message");
        for row in form.plan.as_mut().expect("plan") {
            row.action = PlanAction::Reword;
        }
        form.open_message(&tab, first);
        let Job::ReviewCommitMessage {
            base: sent_base,
            expected,
            oid,
            reply: old,
            wanted: old_wanted,
        } = jobs.try_recv().expect("one message read")
        else {
            panic!("expected a local message read");
        };
        assert_eq!((sent_base, expected, oid), (base, head, first));
        form.open_message(&tab, tip);
        assert!(old_wanted.upgrade().is_none());
        let Job::ReviewCommitMessage { oid, reply, .. } =
            jobs.try_recv().expect("the new message read")
        else {
            panic!("expected a local message read");
        };
        assert_eq!(oid, tip);
        assert!(
            old.try_send(ReviewMessage::Ready("Old message".into()))
                .is_err()
        );
        let original = "Subject\n\n\tBody\n\n";
        reply
            .try_send(ReviewMessage::Ready(original.into()))
            .expect("current reply");
        form.update(Some(&tab));
        assert!(!form.messages.drafts.contains_key(&first));
        let draft = form
            .messages
            .drafts
            .get(&tip)
            .expect("only the chosen message");
        assert_eq!(draft.original, original);
        assert_eq!(draft.text, original);
        form.open_message(&tab, tip);
        assert!(jobs.is_empty(), "reopening an existing draft sends no job");

        Arc::make_mut(tab.snap.as_mut().expect("snapshot")).head.oid = Some(first);
        form.update(Some(&tab));
        assert!(form.plan.is_none());
        assert!(form.messages.drafts.is_empty());
        assert!(form.messages.active.is_none());
    }

    #[test]
    fn a_reword_rejects_invalid_paste_before_the_galley_and_restores_selected_text() {
        let ctx = crate::ui::kit::testkit::ctx();
        let original = "Subject\n\n\tBody\n";
        let id = egui::Id::new("bounded-paste-fixture");
        for paste in [
            "é".repeat(MAX_REVIEW_MESSAGE_BYTES / 2 + 1),
            "text\r\n".into(),
        ] {
            let mut state = egui::text_edit::TextEditState::default();
            state
                .cursor
                .set_char_range(Some(egui::text::CCursorRange::two(
                    egui::text::CCursor::new(0),
                    egui::text::CCursor::new(7),
                )));
            state.store(&ctx, id);
            ctx.memory_mut(|memory| memory.request_focus(id));
            let mut edit = MessageBuffer::new(original);
            let mut frame = ctx.run_ui(
                egui::RawInput {
                    events: vec![egui::Event::Paste(paste)],
                    ..Default::default()
                },
                |ui| {
                    let output = egui::TextEdit::multiline(&mut edit).id(id).show(ui);
                    assert_eq!(output.galley.text(), original);
                },
            );
            frame.textures_delta.clear();
            assert!(
                edit.rejected.is_some(),
                "the actual paste must reach the buffer"
            );
            assert_eq!(edit.text, original);
        }
    }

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
            body(ui, Some(&range), &mut None, &mut MessageEditor::default());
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
                    body(ui, form.result.as_ref(), &mut form.plan, &mut form.messages);
                },
            );
            output.textures_delta.clear();
            output
        };
        frame(&mut form, Vec::new());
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
        Arc::make_mut(tab.snap.as_mut().expect("snapshot")).head.oid = Some(base);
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
        let mut plan = picks(&range);
        plan.swap(0, 1);
        let mut plan = Some(plan);
        let mut output = ctx.run_ui(egui::RawInput::default(), |ui| {
            body(ui, Some(&range), &mut plan, &mut MessageEditor::default());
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
                .is_some_and(|value| value.contains("Nothing changes until you start."))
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
        let mut plan = Some(picks(&range));
        let frame = |plan: &mut Option<Vec<PlanRow>>, events| {
            let mut output = ctx.run_ui(
                egui::RawInput {
                    events,
                    ..Default::default()
                },
                |ui| {
                    body(ui, Some(&range), plan, &mut MessageEditor::default());
                },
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
            Some("Reset bisect to edit commits.")
        );
        Arc::make_mut(tab.snap.as_mut().expect("snapshot")).state = RepoState::Merge;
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
        Arc::make_mut(tab.snap.as_mut().expect("snapshot")).head.oid = Some(base);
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

    /// Whether `node` is the control `name`; the kit says when one is unavailable.
    fn named(node: &egui::accesskit::Node, name: &str) -> bool {
        node.label()
            .and_then(|label| label.strip_prefix(name))
            .is_some_and(|rest| rest.is_empty() || rest == ", unavailable")
    }

    /// A form on `main` whose five commits have arrived, and the worker's job queue.
    fn five_commits() -> (RepoTab, ReviewRangeForm, Receiver<Job>, Vec<Oid>) {
        let ids: Vec<_> = (0x21..0x26)
            .map(|n| Oid::from_bytes(&[n; 20]).expect("ID"))
            .collect();
        let head = HeadInfo {
            branch: Some("main".into()),
            oid: ids.last().copied(),
            detached: false,
        };
        let mut tab = crate::app::test_tab(RepoSnapshot {
            head: head.clone(),
            ..RepoSnapshot::default()
        });
        let (worker, _events, jobs) = Worker::detached();
        tab.worker = worker;
        let base = Oid::from_bytes(&[0x20; 20]).expect("base");
        let form = ReviewRangeForm::open(&tab, head, base).expect("ready checkout");
        let Ok(Job::ReviewCommitRange { reply, .. }) = jobs.try_recv() else {
            panic!("the commits are asked for");
        };
        let rows = ids
            .iter()
            .map(|&oid| ReviewCommit {
                oid,
                subject:
                    "A subject that is far longer than the room one line of this list has for it"
                        .into(),
                author: "Fixture Author With A Long Name".into(),
                time: 1,
            })
            .collect();
        let upstream = ReviewUpstream::Checked {
            tip: ids[1],
            count: 2,
            complete: true,
        };
        reply
            .try_send(CommitRange::Ready(rows, upstream))
            .expect("the commits");
        (tab, form, jobs, ids)
    }

    #[test]
    fn one_button_checks_the_plan_and_then_starts_it() {
        let ctx = crate::ui::kit::testkit::ctx();
        ctx.enable_accesskit();
        let (tab, mut form, jobs, ids) = five_commits();
        let frame = |form: &mut ReviewRangeForm, events| {
            let mut outcome = Outcome::Keep;
            let mut output = ctx.run_ui(
                egui::RawInput {
                    events,
                    ..Default::default()
                },
                |ui| outcome = show(ui.ctx(), &tab.path, form, Some(&tab)),
            );
            output.textures_delta.clear();
            let tree = output.platform_output.accesskit_update.expect("a tree");
            (outcome, tree.nodes)
        };
        let press = |form: &mut ReviewRangeForm, name: &str| {
            // The dialog grows in: click where its button ends up.
            let nodes = (0..30).fold(Vec::new(), |_, _| frame(form, Vec::new()).1);
            let b = nodes
                .iter()
                .find_map(|(_, n)| named(n, name).then(|| n.bounds()).flatten())
                .unwrap_or_else(|| panic!("no {name}"));
            let at = egui::pos2(
                crate::ui::to_f32(f64::midpoint(b.x0, b.x1)),
                crate::ui::to_f32(f64::midpoint(b.y0, b.y1)),
            );
            let button = |pressed| egui::Event::PointerButton {
                pos: at,
                button: egui::PointerButton::Primary,
                pressed,
                modifiers: egui::Modifiers::NONE,
            };
            frame(form, vec![egui::Event::PointerMoved(at)]);
            frame(form, vec![button(true)]);
            frame(form, vec![button(false)]).0
        };
        // Nothing planned yet: the button does nothing.
        assert!(matches!(press(&mut form, "Rewrite commits"), Outcome::Keep));
        assert!(jobs.is_empty(), "an unchanged plan starts no check");

        form.plan.as_mut().expect("a plan")[4].action = PlanAction::Drop;
        assert!(matches!(press(&mut form, "Drop 1 commit"), Outcome::Keep));
        let Ok(Job::ReviewRebaseReadiness { input, reply, .. }) = jobs.try_recv() else {
            panic!("the button checks first");
        };
        assert_eq!(input.plan[4].oid, ids[4]);
        reply
            .try_send(crate::worker::RebaseReadinessOutcome::Checked(Err(
                canopy_core::RebaseReadinessError::Dirty,
            )))
            .expect("an answer");
        assert!(matches!(frame(&mut form, Vec::new()).0, Outcome::Keep));
        let (_, nodes) = frame(&mut form, Vec::new());
        assert!(
            nodes.iter().any(|(_, n)| [n.label(), n.value()]
                .into_iter()
                .flatten()
                .any(|t| t.contains("Commit or stash your changes first."))),
            "a refusal is said in the dialog, which keeps the plan"
        );

        assert!(matches!(press(&mut form, "Drop 1 commit"), Outcome::Keep));
        let Ok(Job::ReviewRebaseReadiness { input, reply, .. }) = jobs.try_recv() else {
            panic!("it can be tried again");
        };
        reply
            .try_send(crate::worker::RebaseReadinessOutcome::Checked(Ok(())))
            .expect("an answer");
        // The answer and Esc in one frame: Esc wins.
        let mut answered = form.clone();
        let esc = crate::ui::kit::testkit::key(egui::Key::Escape);
        assert!(matches!(frame(&mut answered, esc).0, Outcome::Close));
        // (The copy took the answer.)
        reply
            .try_send(crate::worker::RebaseReadinessOutcome::Checked(Ok(())))
            .expect("the answer again");
        let (Outcome::Run(actions), _) = frame(&mut form, Vec::new()) else {
            panic!("a plan that passed starts");
        };
        let [
            Action::OpIn {
                repo,
                op: Op::EditCommits(started),
            },
        ] = actions.as_slice()
        else {
            panic!("only this operation");
        };
        assert_eq!(repo, &tab.path);
        assert_eq!(started, &input);
        assert!(jobs.is_empty());
    }

    #[test]
    fn a_commit_and_its_controls_share_one_line_in_steady_columns() {
        let ctx = crate::ui::kit::testkit::ctx();
        ctx.enable_accesskit();
        let (tab, mut form, _jobs, ids) = five_commits();
        form.update(Some(&tab));
        let mut plan = picks(form.result.as_ref().expect("the commits"));
        plan[1].action = PlanAction::Reword;
        let mut plan = Some(plan);
        let width = crate::ui::theme::metrics().dialog_width_wide;
        let mut output = ctx.run_ui(egui::RawInput::default(), |ui| {
            ui.set_max_width(width);
            body(
                ui,
                form.result.as_ref(),
                &mut plan,
                &mut MessageEditor::default(),
            );
        });
        output.textures_delta.clear();
        let nodes = output
            .platform_output
            .accesskit_update
            .expect("a tree")
            .nodes;
        let bounds = |name: String| {
            nodes
                .iter()
                .find_map(|(_, n)| named(n, &name).then(|| n.bounds()).flatten())
                .unwrap_or_else(|| {
                    let all: Vec<_> = nodes.iter().filter_map(|(_, n)| n.label()).collect();
                    panic!("no {name} in {all:?}")
                })
        };
        let mut columns = Vec::new();
        for &oid in &ids {
            let id = short_id(oid);
            let action = bounds(format!("Action for {id}"));
            // The first has no way up and the last none down: those arrows are left out, and the
            // other keeps its column.
            let arrow = |word: &str, there: bool| {
                let name = format!("Move {id} {word}");
                let shown = nodes.iter().any(|(_, n)| named(n, &name));
                assert_eq!(shown, there, "{name}");
                there.then(|| bounds(name))
            };
            let up = arrow("earlier", oid != ids[0]);
            let down = arrow("later", oid != ids[4]);
            if let (Some(up), Some(down)) = (up, down) {
                assert!(up.x1 <= down.x0, "{id} overlaps");
            }
            for arrow in [up, down].into_iter().flatten() {
                assert!(action.x1 <= arrow.x0, "{id} overlaps");
                assert!(
                    arrow.x1 <= f64::from(width) + 16.0,
                    "{id} leaves the dialog"
                );
            }
            let middle = |b: egui::accesskit::Rect| f64::midpoint(b.y0, b.y1);
            assert!(
                (middle(action) - middle(up.or(down).expect("one of them"))).abs() < 1.0,
                "{id} is on two lines"
            );
            columns.push([Some(action.x0), up.map(|b| b.x0), down.map(|b| b.x0)]);
        }
        for column in 0..3 {
            let mut at: Vec<_> = columns.iter().filter_map(|row| row[column]).collect();
            at.dedup();
            assert_eq!(at.len(), 1, "column {column}: {columns:?}");
        }
        let pencil = bounds(format!("Edit message for {}", short_id(ids[1])));
        assert!(pencil.x1 <= bounds(format!("Action for {}", short_id(ids[1]))).x0);
    }
}
