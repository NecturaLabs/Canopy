//! What a repository is in the middle of, shown the same way above History, Changes and the
//! request list: a kit warning [`Banner`]. A merge, rebase, cherry-pick or revert in progress has
//! Continue and Abort at its right; a bisect can reveal the checked-out commit. A repository
//! that is not trusted has Trust.

use egui::{Align, Layout, Rect, Ui, UiBuilder, pos2, vec2};
use egui_phosphor::regular as icon;

use crate::action::Action;
use crate::tab::{RepoTab, RepoTrust};
use crate::ui::kit::surface::{Banner, NoticeAction};
use crate::ui::kit::{Button, Size, Tone};
use crate::ui::theme;
use crate::views::dialogs::Dialog;
use crate::worker::Op;

/// Why Continue or Abort waits.
const WAIT: &str = "Wait for the current operation";

/// Draws the banners: the repository's trust while it has none, and the operation it is in the
/// middle of; nothing when it is trusted and clean.
pub fn show(ui: &mut Ui, tab: &RepoTab, actions: &mut Vec<Action>) {
    untrusted(ui, tab, actions);
    let Some(snap) = &tab.snap else {
        return;
    };
    if snap.state == canopy_core::RepoState::Clean {
        return;
    }
    let state = snap.state;
    if state == canopy_core::RepoState::Bisect {
        let reset = tab.bisect_reset_action();
        if let Some(canopy_core::BisectView::FirstBad(result)) = &snap.bisect {
            bisect_result(
                ui,
                result,
                tab.snap_index.bisect_result_in_history,
                reset,
                actions,
            );
            return;
        }
        bisect(
            ui,
            snap.head.oid,
            tab.snap_index.bisect_checkout_in_history,
            snap.bisect_waiting_for_good.is_some(),
            snap.bisect_progress,
            reset,
            actions,
        );
        if let Some(target) = tab.bisect_mark_target() {
            bisect_marks(ui, &tab.path, target, actions);
        }
        return;
    }
    let conflicts = snap.status.conflicted.len();
    let busy = tab.running.is_some();
    egui::Panel::top("repository-operation-state")
        .show_separator_line(false)
        .frame(egui::Frame::NONE)
        .show(ui, |ui| {
            let (title, body) = fitting_words(
                ui,
                state.label(),
                &snap.rebasing.clone().unwrap_or_else(|| snap.head.label()),
                conflicts_left(ui.ctx(), conflicts),
            );
            let mut banner =
                Banner::new(Tone::Warning, title).id_salt("repository-operation-state");
            if let Some(body) = body {
                banner = banner.body(body);
            }
            let banner = banner.show(ui);
            let Some(command) = state.command() else {
                return;
            };
            // The banner's own actions cannot be disabled or explain themselves, so Continue and
            // Abort sit over its right end, where its actions would be.
            let rect = banner.response.rect;
            if rect.height() <= 0.0 {
                return;
            }
            // The banner grows in from its top edge: its content sits on the bottom.
            let full = theme::metrics().pane_header_height;
            let row = Rect::from_min_size(
                pos2(rect.left(), rect.bottom() - full),
                vec2(rect.width(), full),
            );
            let mut child = ui.new_child(
                UiBuilder::new()
                    .max_rect(row.shrink2(vec2(theme::SM, 0.0)))
                    .layout(Layout::right_to_left(Align::Center)),
            );
            child.set_clip_rect(rect.intersect(ui.clip_rect()));
            child.spacing_mut().item_spacing.x = theme::SM;
            let abort_button = Button::new(format!("Abort {command}…"))
                .ghost()
                .size(Size::Sm)
                .icon(icon::X_CIRCLE)
                .icon_tone(Tone::Danger)
                .enabled(!busy)
                .disabled_reason(WAIT)
                .id_salt("state-abort")
                .show(&mut child);
            if crate::views::commit_detail::say_unavailable(abort_button, WAIT).clicked() {
                actions.push(abort(state, command));
            }
            let can_continue = conflicts == 0 && !busy;
            let why = if busy {
                WAIT
            } else {
                "Resolve and stage every conflicted file first"
            };
            let continue_button = Button::new("Continue")
                .ghost()
                .size(Size::Sm)
                .icon(icon::ARROW_RIGHT)
                .enabled(can_continue)
                .tooltip("Continue this operation using the staged resolutions")
                .disabled_reason(why)
                .id_salt("state-continue")
                .show(&mut child);
            let buttons = child.min_rect().width();
            let kept = egui::Id::new(BUTTONS_WIDTH);
            if child.data(|d| d.get_temp::<f32>(kept)) != Some(buttons) {
                child.data_mut(|d| d.insert_temp(kept, buttons));
                child.ctx().request_repaint();
            }
            if crate::views::commit_detail::say_unavailable(continue_button, why).clicked() {
                actions.push(Action::Op(Op::ContinueOrAbort {
                    state,
                    abort: false,
                }));
            }
        });
}

/// Where the banner of an operation keeps the room its buttons took, for the next frame's words.
const BUTTONS_WIDTH: &str = "state-buttons-width";

/// The banner's title and body for `operation` on `branch`: in a narrow window the body goes
/// first, then the branch, so no word runs under the buttons. The file list and the status bar
/// still show both.
fn fitting_words(ui: &Ui, operation: &str, branch: &str, body: String) -> (String, Option<String>) {
    let m = theme::metrics();
    let width = |text: &str, font: egui::FontId| {
        ui.painter()
            .layout_no_wrap(text.to_owned(), font, egui::Color32::PLACEHOLDER)
            .size()
            .x
    };
    let title = |text: &str| width(text, egui::FontId::new(m.body_size, theme::semibold()));
    let buttons: f32 = ui
        .data(|d| d.get_temp(egui::Id::new(BUTTONS_WIDTH)))
        .unwrap_or_default();
    let room = ui.available_width() - buttons - m.icon_lg - theme::MD - theme::SM * 3.0;
    let long = format!("{operation} in progress on {branch}");
    let body_width = theme::SM + width(&body, egui::FontId::proportional(m.body_size));
    if title(&long) + body_width <= room {
        (long, Some(body))
    } else if title(&long) <= room {
        (long, None)
    } else {
        (format!("{operation} in progress"), None)
    }
}

/// Report the checkout, not the bisect candidate: Git can wait for a good commit, test without
/// checkout, or finish while leaving a different commit checked out.
fn bisect(
    ui: &mut Ui,
    head: Option<canopy_core::Oid>,
    in_history: bool,
    waiting_for_good: bool,
    progress: Option<canopy_core::BisectProgress>,
    reset: Option<Action>,
    actions: &mut Vec<Action>,
) {
    let (title, mut body) = if waiting_for_good {
        (
            "Bisect needs a good commit",
            "In History, open the menu for a known good commit.".to_owned(),
        )
    } else {
        (
            "Git bisect is active",
            head.map_or_else(
                || "No commit is checked out.".to_owned(),
                |oid| format!("Checked-out commit {}", canopy_core::short_id(oid)),
            ),
        )
    };
    if let Some(progress) = progress {
        body.push_str(" · ");
        body.push_str(&progress.label());
    }
    bisect_notice(
        ui,
        Banner::new(Tone::Warning, title).body(body),
        head.filter(|_| in_history),
        reset,
        actions,
    );
}

fn bisect_result(
    ui: &mut Ui,
    result: &canopy_core::BisectResult,
    in_history: bool,
    reset: Option<Action>,
    actions: &mut Vec<Action>,
) {
    let body = match (&result.subject, &result.author) {
        (Some(subject), Some(author)) => format!("{subject} · {author}"),
        (Some(subject), None) => subject.clone(),
        (None, _) => "Commit details are not available locally.".to_owned(),
    };
    bisect_notice(
        ui,
        Banner::new(
            Tone::Success,
            format!("First bad commit {}", canopy_core::short_id(result.oid)),
        )
        .body(body),
        // Only a loaded row can be selected and scrolled to.
        (in_history && result.subject.is_some()).then_some(result.oid),
        reset,
        actions,
    );
}

pub(crate) const RESET_BISECT: &str = "Reset bisect";

fn bisect_notice(
    ui: &mut Ui,
    mut banner: Banner,
    reveal: Option<canopy_core::Oid>,
    reset: Option<Action>,
    actions: &mut Vec<Action>,
) {
    banner = banner.id_salt("repository-operation-state");
    if reveal.is_some() {
        banner = banner.action(NoticeAction::new("Show in History").icon(icon::GIT_COMMIT));
    }
    if reset.is_some() {
        banner = banner.action(NoticeAction::new(RESET_BISECT).icon(icon::ARROW_COUNTER_CLOCKWISE));
    }
    egui::Panel::top("repository-operation-state")
        .show_separator_line(false)
        .frame(egui::Frame::NONE)
        .show(ui, |ui| {
            if let Some(index) = banner.show(ui).value {
                match (index, reveal, reset) {
                    (0, Some(oid), _) => actions.push(Action::Reveal(oid)),
                    (0, None, Some(reset)) | (1, Some(_), Some(reset)) => actions.push(reset),
                    _ => {}
                }
            }
        });
}

pub(crate) const BISECT_MARKS: [(canopy_core::BisectMark, &str, &str); 3] = [
    (
        canopy_core::BisectMark::Good,
        "Mark good",
        "The bug is absent",
    ),
    (
        canopy_core::BisectMark::Bad,
        "Mark bad",
        "The bug is present",
    ),
    (
        canopy_core::BisectMark::Skip,
        "Skip commit",
        "This commit cannot be tested",
    ),
];

pub(crate) fn bisect_mark_command(mark: canopy_core::BisectMark) -> crate::keymap::Command {
    use crate::keymap::Command;
    match mark {
        canopy_core::BisectMark::Good => Command::BisectMarkGood,
        canopy_core::BisectMark::Bad => Command::BisectMarkBad,
        canopy_core::BisectMark::Skip => Command::BisectSkip,
    }
}

pub(crate) fn mark_bisect(
    repo: &std::path::Path,
    target: &canopy_core::BisectCandidate,
    mark: canopy_core::BisectMark,
) -> Action {
    Action::OpIn {
        repo: repo.to_path_buf(),
        op: Op::MarkBisect {
            candidate: target.clone(),
            mark,
        },
    }
}

fn bisect_marks(
    ui: &mut Ui,
    repo: &std::path::Path,
    target: &canopy_core::BisectCandidate,
    actions: &mut Vec<Action>,
) {
    egui::Panel::top("bisect-mark-actions")
        .frame(egui::Frame::NONE.inner_margin(egui::Margin::symmetric(
            crate::ui::points_i8(theme::MD),
            crate::ui::points_i8(theme::XS),
        )))
        .show(ui, |ui| {
            ui.horizontal_wrapped(|ui| {
                ui.label("Test result");
                for (mark, label, tip) in BISECT_MARKS {
                    if Button::new(label)
                        .size(Size::Sm)
                        .tooltip(tip)
                        .shortcut(bisect_mark_command(mark))
                        .show(ui)
                        .clicked()
                    {
                        actions.push(mark_bisect(repo, target, mark));
                    }
                }
            });
        });
}

/// The banner over a repository that is not trusted: it is read-only until the user trusts it.
/// Dismiss hides it for this repository until Canopy restarts (no notice is forced to stay).
fn untrusted(ui: &mut Ui, tab: &RepoTab, actions: &mut Vec<Action>) {
    if tab.trust != RepoTrust::Untrusted {
        return;
    }
    let dismissed = egui::Id::new(("repository-untrusted-dismissed", &tab.path));
    if ui.data(|d| d.get_temp::<bool>(dismissed)).unwrap_or(false) {
        return;
    }
    egui::Panel::top("repository-untrusted")
        .show_separator_line(false)
        .frame(egui::Frame::NONE)
        .show(ui, |ui| {
            let clicked = Banner::new(Tone::Warning, "Read-only: this repository is not trusted")
                .icon(icon::SHIELD_WARNING)
                .body("Canopy changes nothing in it and runs nothing from it.")
                .action(NoticeAction::new("Trust…").icon(icon::SHIELD_CHECK))
                .action(NoticeAction::new("Dismiss").icon(icon::X))
                .id_salt("repository-untrusted")
                .show(ui)
                .value;
            if clicked == Some(1) {
                ui.data_mut(|d| d.insert_temp(dismissed, true));
            }
            if clicked == Some(0) {
                actions.push(Action::OpenDialog(Dialog::Trust {
                    repo: tab.trust_folders.first().unwrap_or(&tab.path).clone(),
                    folders: tab.trust_folders.clone(),
                }));
            }
        });
}

/// The banner's body: how many conflicted files are left.
fn conflicts_left(ctx: &egui::Context, conflicts: usize) -> String {
    match conflicts {
        0 => "No conflicts left".to_owned(),
        1 => "1 conflict left".to_owned(),
        n => format!("{} conflicts left", crate::number_format::count_in(ctx, n)),
    }
}

/// The confirmation before the operation in progress, git's `command`, is aborted.
fn abort(state: canopy_core::RepoState, command: &str) -> Action {
    Action::Confirm {
        title: format!("Abort the {command}?"),
        body: "The repository returns to where it was before the operation started. Resolved \
               conflicts are discarded."
            .into(),
        confirm: format!("Abort {command}"),
        danger: true,
        op: Op::ContinueOrAbort { state, abort: true },
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bisect_banner_names_the_checkout_and_only_reveals_loaded_history() {
        use crate::ui::kit::testkit;
        use egui::accesskit::Role;

        let oid = canopy_core::Oid::from_bytes(&[0x12; 20]).expect("fixture oid");
        for (head, loaded) in [(Some(oid), true), (Some(oid), false), (None, false)] {
            let mut snap = canopy_core::RepoSnapshot {
                state: canopy_core::RepoState::Bisect,
                ..Default::default()
            };
            // HEAD may stay attached in a bisect; the banner must not call it the candidate.
            snap.head.branch = Some("main".into());
            snap.head.oid = head;
            if loaded {
                snap.commits.push(canopy_core::CommitSummary {
                    oid,
                    summary: "Synthetic checkout".into(),
                    author: canopy_core::Signature {
                        name: "Fixture".into(),
                        email: "fixture@example.com".into(),
                        time: 0,
                        offset_minutes: 0,
                    },
                    parents: Vec::new(),
                });
            }
            let tab = crate::app::test_tab(snap);
            let ctx = testkit::ctx();
            let mut actions = Vec::new();
            let draw = |ui: &mut Ui, actions: &mut Vec<Action>| show(ui, &tab, actions);
            let mut nodes = Vec::new();
            for _ in 0..3 {
                nodes = testkit::spoken(&ctx, |ui| draw(ui, &mut actions));
            }
            let contains = |needle| {
                nodes
                    .iter()
                    .any(|n| n.label.as_deref().or(n.value.as_deref()) == Some(needle))
            };
            assert!(
                contains(if head.is_some() {
                    "Git bisect is active: Checked-out commit 1212121"
                } else {
                    "Git bisect is active: No commit is checked out."
                }),
                "the banner announces its title and checkout together: {nodes:?}"
            );
            assert!(!contains(
                "Bisecting in progress on main: No conflicts left"
            ));
            let reveal = nodes
                .iter()
                .find(|n| n.role == Role::Button && n.label.as_deref() == Some("Show in History"));
            assert_eq!(reveal.is_some(), loaded);
            if let Some(reveal) = reveal {
                let at = reveal.bounds.expect("reveal button bounds").center();
                testkit::click(&ctx, at, |ui| draw(ui, &mut actions));
                assert!(matches!(actions.as_slice(), [Action::Reveal(target)] if *target == oid));
            } else {
                assert!(actions.is_empty());
            }
        }
    }

    #[test]
    fn first_bad_commit_is_revealed_only_when_history_has_its_row() {
        use crate::ui::kit::testkit;
        use egui::accesskit::Role;

        let oid = canopy_core::Oid::from_bytes(&[0x34; 20]).expect("fixture oid");
        for loaded in [true, false] {
            let mut snap = canopy_core::RepoSnapshot {
                state: canopy_core::RepoState::Bisect,
                bisect: Some(canopy_core::BisectView::FirstBad(
                    canopy_core::BisectResult {
                        oid,
                        subject: Some("Break the parser".into()),
                        author: Some("Fixture".into()),
                    },
                )),
                ..Default::default()
            };
            if loaded {
                snap.commits.push(canopy_core::CommitSummary {
                    oid,
                    summary: "Break the parser".into(),
                    author: canopy_core::Signature {
                        name: "Fixture".into(),
                        email: "fixture@example.com".into(),
                        time: 0,
                        offset_minutes: 0,
                    },
                    parents: Vec::new(),
                });
            }
            let tab = crate::app::test_tab(snap);
            let ctx = testkit::ctx();
            let mut actions = Vec::new();
            let mut nodes = Vec::new();
            for _ in 0..3 {
                nodes = testkit::spoken(&ctx, |ui| show(ui, &tab, &mut actions));
            }
            let reveal = nodes
                .iter()
                .any(|n| n.role == Role::Button && n.label.as_deref() == Some("Show in History"));
            assert_eq!(reveal, loaded, "{nodes:?}");
        }
    }

    /// Mop-up D24: the title asks a question naming what goes, the answer is verb + object.
    #[test]
    fn aborting_asks_about_the_operation_by_name() {
        let Action::Confirm { title, confirm, .. } =
            abort(canopy_core::RepoState::Rebase, "rebase")
        else {
            panic!("not a confirmation");
        };
        assert_eq!(title, "Abort the rebase?");
        assert_eq!(confirm, "Abort rebase");
    }

    /// Whether `tip` is painted after the pointer rests on the banner's Continue button.
    fn continue_tip_shown(level: crate::ui::kit::overlay::TooltipLevel, tip: &str) -> bool {
        let mut snap = canopy_core::RepoSnapshot {
            state: canopy_core::RepoState::Merge,
            ..Default::default()
        };
        snap.status.conflicted.push(canopy_core::FileEntry {
            path: "a.txt".into(),
            old_path: None,
            kind: canopy_core::ChangeKind::Modified,
            additions: 0,
            deletions: 0,
            lfs: false,
            old_mode: None,
            new_mode: None,
        });
        let tab = crate::app::test_tab(snap);
        let ctx = egui::Context::default();
        ctx.enable_accesskit();
        crate::ui::fonts::install(&ctx);
        theme::apply(&ctx, theme::ThemeId::Midnight, theme::Appearance::STILL);
        crate::ui::kit::overlay::set_tooltip_level(level);
        let mut at = egui::Pos2::ZERO;
        let mut found = false;
        for i in 0..16 {
            let events = if i == 1 {
                vec![egui::Event::PointerMoved(at)]
            } else {
                Vec::new()
            };
            let mut out = ctx.run_ui(
                egui::RawInput {
                    screen_rect: Some(Rect::from_min_size(pos2(0.0, 0.0), vec2(900.0, 400.0))),
                    time: Some(f64::from(i) * 0.2),
                    events,
                    ..Default::default()
                },
                |ui| show(ui, &tab, &mut Vec::new()),
            );
            out.textures_delta.clear();
            if let Some(update) = out.platform_output.accesskit_update {
                for (_, node) in update.nodes {
                    if node.label().is_some_and(|l| l.starts_with("Continue"))
                        && let Some(b) = node.bounds()
                    {
                        at = pos2(
                            crate::ui::to_f32(f64::midpoint(b.x0, b.x1)),
                            crate::ui::to_f32(f64::midpoint(b.y0, b.y1)),
                        );
                    }
                }
            }
            found = out
                .shapes
                .iter()
                .any(|c| matches!(&c.shape, egui::Shape::Text(t) if t.galley.text() == tip));
        }
        crate::ui::kit::overlay::set_tooltip_level(crate::ui::kit::overlay::TooltipLevel::Helpful);
        found
    }

    /// F18: a disabled Continue says why on hover at every tooltip level.
    #[test]
    fn a_disabled_continue_says_why_at_every_tooltip_level() {
        use crate::ui::kit::overlay::TooltipLevel;
        let shown: Vec<bool> = [TooltipLevel::Off, TooltipLevel::Helpful, TooltipLevel::All]
            .into_iter()
            .map(|l| continue_tip_shown(l, "Resolve and stage every conflicted file first"))
            .collect();
        assert_eq!(shown, [true, true, true], "Off, Helpful, All");
    }

    #[test]
    fn the_body_counts_the_conflicts_left() {
        let ctx = egui::Context::default();
        assert_eq!(conflicts_left(&ctx, 0), "No conflicts left");
        assert_eq!(conflicts_left(&ctx, 1), "1 conflict left");
        assert_eq!(conflicts_left(&ctx, 1234), "1,234 conflicts left");
    }
}
