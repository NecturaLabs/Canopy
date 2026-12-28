//! The staging area: conflicted, unstaged and staged files, the commit composer and the diff.

use egui::{
    Align, CornerRadius, FontId, Layout, Rect, Response, RichText, Ui, UiBuilder, pos2, vec2,
};
use egui_phosphor::regular as icon;

use canopy_core::identity::Identity;
use canopy_core::{DiffSource, FileEntry};

use crate::action::Action;
use crate::keymap::Command;
use crate::panes::{self, Pane};
use crate::tab::{ChangesPane, FileSelection, RepoTab};
use crate::ui::art;
use crate::ui::kit::anim::Flip;
use crate::ui::kit::button::Operation;
use crate::ui::kit::chip::CountBadge;
use crate::ui::kit::choice::Segmented;
use crate::ui::kit::field::{TextArea, TextField};
use crate::ui::kit::progress::Spinner;
use crate::ui::kit::row::{PAD, Roving, RowKind, Selection};
use crate::ui::kit::split::{self, SplitAxis, SplitHandle};
use crate::ui::kit::toggle::Checkbox;
use crate::ui::kit::{Button, IconButton, Size, Tone, menu, paint};
use crate::ui::motion;
use crate::ui::theme::{self, palette};
use crate::ui::widgets::head_name;
use crate::views::{commit_detail, diff, resolve, state_banner};
use crate::worker::Op;

#[derive(Clone, Copy, PartialEq, Eq)]
enum List {
    Conflicted,
    Unstaged,
    Staged,
}

/// The id of the file lists' panel, beside the diff (its size is kept under it).
const LIST_PANEL: &str = "changes-list";
/// The salt of the handle between the file lists and the diff.
const LIST_SPLIT: &str = "changes-list";

/// Draws the changes view. Returns the file lists' panel rectangle and the id of the handle
/// between them and the diff when it showed them (Deeper gives the lists and the diff a card
/// each).
pub fn show(ui: &mut Ui, tab: &mut RepoTab, actions: &mut Vec<Action>) -> Option<(Rect, egui::Id)> {
    let s = theme::surfaces(ui.ctx());
    let Some(snap) = tab.snap.clone() else {
        ui.centered_and_justified(|ui| Spinner::new().label("changes").show(ui));
        return None;
    };
    state_banner::show(ui, tab, actions);
    // Default selection: the first changed file.
    if tab
        .file
        .as_ref()
        .is_none_or(|f| matches!(f.source, DiffSource::Commit(_)))
    {
        let st = &snap.status;
        let first = st
            .conflicted
            .first()
            .map(|e| (DiffSource::Unstaged, e, true))
            .or_else(|| {
                st.unstaged
                    .first()
                    .map(|e| (DiffSource::Unstaged, e, false))
            })
            .or_else(|| st.staged.first().map(|e| (DiffSource::Staged, e, false)));
        if let Some((source, entry, conflicted)) = first {
            tab.select_file(FileSelection {
                source,
                entry: entry.clone(),
                conflicted,
            });
        } else if tab.file.is_some() {
            tab.deselect_file();
        }
    }

    if snap.status_unavailable.is_none()
        && snap.state == canopy_core::RepoState::Clean
        && snap.status.is_clean()
        && !tab.amend
    {
        tab.focus_summary = false;
        tab.blur_composer = false;
        // The next change starts at the list, not at the pane the last one ended on.
        tab.changes_layout.pane = ChangesPane::Files;
        egui::CentralPanel::default()
            .frame(egui::Frame::new().fill(s.pane))
            .show(ui, |ui| clean_home(ui, tab, &snap, actions));
        return None;
    }

    let window = ui.ctx().content_rect().size();
    tab.changes_layout.compact = window.x < COMPACT_WINDOW.x || window.y < COMPACT_WINDOW.y;
    if tab.changes_layout.compact {
        one_pane(ui, tab, &snap, actions);
        return None;
    }

    let pane_max = (ui.available_width() * 0.4).max(160.0);
    let (lo, hi, default_width) = (
        pane_max.min(220.0),
        pane_max.min(700.0),
        pane_max.min(400.0),
    );
    // The lists' width: where their handle is being dragged to, else the panel's own (kept across
    // restarts).
    let panel_id = egui::Id::new(LIST_PANEL);
    let handle_id = SplitHandle::id_in(ui, LIST_SPLIT);
    let stored = egui::containers::panel::PanelState::load(ui.ctx(), panel_id)
        .map_or(default_width, |state| state.size().x);
    let mut width = split::dragged_size(ui.ctx(), handle_id, SplitAxis::Columns, false, lo..=hi)
        .unwrap_or(stored)
        .clamp(lo, hi);
    let list = egui::Panel::left(panel_id)
        .resizable(false)
        // The seam is drawn below: a second line beside it would double it.
        .show_separator_line(false)
        .exact_size(width)
        .frame(egui::Frame::new().fill(s.pane))
        .show(ui, |ui| {
            let list_frame =
                egui::Frame::new().inner_margin(egui::Margin::same(crate::ui::points_i8(theme::SM)));
            let column = ui.available_height();
            let notice = identity_notice(tab.identity.as_ref(), tab.identity_error.is_some());
            if column < pinned_column_min(notice.is_some()) {
                // Too short for both: the lists and the composer scroll as one page.
                egui::CentralPanel::default()
                    .frame(list_frame)
                    .show(ui, |ui| {
                        egui::ScrollArea::vertical()
                            .auto_shrink([false, false])
                            .show(ui, |ui| {
                                let mut flip = list_motion(ui, tab);
                                lists(ui, tab, &snap, actions, &mut flip);
                                flip.end(ui, |key| listed(&snap.status, key));
                                ui.add_space(theme::MD);
                                composer(ui, tab, &snap, ComposerPlace::InPage, actions);
                                crate::ui::kit::surface::reveal_focus(ui);
                            });
                    });
                return;
            }
            // The composer is pinned to the bottom of the column, as tall as it needs; the lists
            // scroll above it. The panel reserves its place first, then its content is drawn after
            // the lists so Tab and screen readers meet Unstaged and Staged before the composer.
            let (default, min, max) = pinned_composer_sizes(
                ui.available_height(),
                lists_height(&snap.status),
                composer_height(ui, tab),
            );
            let margin = composer_margin(column);
            let composer_id = egui::Id::new("composer");
            let composer_rect = egui::Panel::bottom(composer_id)
                .exact_size(default.clamp(min, max))
                .resizable(false)
                // The composer draws the seam itself.
                .show_separator_line(false)
                .frame(
                    egui::Frame::new()
                        .fill(s.pane)
                        .inner_margin(egui::Margin::symmetric(
                            crate::ui::points_i8(theme::SM),
                            crate::ui::points_i8(margin),
                        )),
                )
                .show(ui, |ui| ui.max_rect())
                .inner;
            egui::CentralPanel::default()
                .frame(list_frame)
                .show(ui, |ui| {
                    panes::mark(ui.ctx(), Pane::List, ui.max_rect());
                    let lists = egui::ScrollArea::vertical()
                        .auto_shrink([false, false])
                        .show(ui, |ui| {
                            let mut flip = list_motion(ui, tab);
                            lists(ui, tab, &snap, actions, &mut flip);
                            flip.end(ui, |key| listed(&snap.status, key));
                            crate::ui::kit::surface::reveal_focus(ui);
                        });
                    // No line over the form: its fields part it from the lists, which fade out where
                    // they go on under it.
                    paint::scroll_fade(ui, &lists, s.pane);
                });
            let mut composer_ui = ui.new_child(
                UiBuilder::new()
                    .id_salt(composer_id.with("content"))
                    .max_rect(composer_rect)
                    .layout(Layout::top_down(Align::Min)),
            );
            // Focus rings are drawn in the padding.
            composer_ui.set_clip_rect(composer_rect.expand(margin).intersect(ui.clip_rect()));
            panes::mark(ui.ctx(), Pane::Commit, composer_rect);
            let place = ComposerPlace::Pinned { margin };
            composer(&mut composer_ui, tab, &snap, place, actions);
        });
    egui::CentralPanel::default()
        .frame(egui::Frame::new().fill(s.pane))
        .show(ui, |ui| {
            let loading = tab.resolver.is_none() && tab.diff_loading();
            let picture = egui::Id::new(("changes-file-picture", &tab.path));
            crate::views::steady(ui, picture, loading, |ui| {
                file_pane(ui, tab, &snap, actions);
            });
        });
    // Shown over both panes, so their scrolling cannot take the drag from it. The seam to the diff
    // runs beside the composer too, whose panel has a ground of its own.
    let rect = list.response.rect;
    let seam = paint::pane_seam(palette(ui.ctx()), s.border);
    paint::seam_line_v(
        ui.painter(),
        rect.right() - seam.width * 0.5,
        rect.y_range(),
        seam,
    );
    let handle = SplitHandle::new(LIST_SPLIT, &mut width, SplitAxis::Columns)
        .range(lo..=hi)
        .default_size(default_width)
        .label("Resize the file lists")
        .seam(false)
        .show(ui, rect.right(), rect.y_range());
    if handle.changed()
        && let Some(mut state) = egui::containers::panel::PanelState::load(ui.ctx(), panel_id)
    {
        state.outer_rect.max.x = state.outer_rect.min.x + width;
        ui.ctx()
            .data_mut(|data| data.insert_persisted(panel_id, state));
        ui.ctx().request_repaint();
    }
    Some((rect, handle.id))
}

/// A window narrower or shorter than this (in points) shows one part of Changes at a time: beside
/// each other they were one row, one field and two lines of a diff.
const COMPACT_WINDOW: egui::Vec2 = vec2(640.0, 400.0);

/// What is open beside the lists: the diff, the resolver, or the clean page.
fn file_pane(
    ui: &mut Ui,
    tab: &mut RepoTab,
    snap: &canopy_core::RepoSnapshot,
    actions: &mut Vec<Action>,
) {
    panes::mark(ui.ctx(), Pane::Detail, ui.max_rect());
    if snap.status_unavailable.is_none() && snap.status.is_clean() {
        clean_home(ui, tab, snap, actions);
    } else if tab.resolver.is_some() && tab.file.as_ref().is_some_and(|f| f.conflicted) {
        resolve::show(ui, tab, actions);
    } else {
        diff::show(ui, tab, actions);
    }
}

/// Changes in a very small window: the files, the diff or the commit form, with History's kind of
/// switch over them. The diff's header shares the switch's strip.
fn one_pane(
    ui: &mut Ui,
    tab: &mut RepoTab,
    snap: &canopy_core::RepoSnapshot,
    actions: &mut Vec<Action>,
) {
    let s = palette(ui.ctx()).s();
    if tab.focus_summary {
        tab.changes_layout.pane = ChangesPane::Commit;
    }
    egui::Panel::top("changes-panes")
        .exact_size(theme::XL + theme::SM)
        .resizable(false)
        // The strip draws its own seam.
        .show_separator_line(false)
        .frame(egui::Frame::NONE)
        .show(ui, |ui| {
            let strip = ui.max_rect();
            commit_detail::paint_header_strip(ui, strip);
            let mut row = ui.new_child(
                UiBuilder::new()
                    .max_rect(strip.shrink2(vec2(theme::SM, 0.0)))
                    .layout(Layout::left_to_right(Align::Center)),
            );
            let switch = Segmented::new(
                &mut tab.changes_layout.pane,
                &[
                    (ChangesPane::Files, "Files"),
                    (ChangesPane::Diff, "Diff"),
                    (ChangesPane::Commit, "Commit"),
                ],
            )
            // With its track it leaves the strip some air above and below.
            .size(Size::Xs)
            .label("Changes pane")
            .id_salt("changes-pane")
            .show(&mut row);
            if tab.changes_layout.pane == ChangesPane::Diff {
                diff::offer_header(ui.ctx(), strip.with_min_x(switch.rect.right()));
            }
        });
    let frame = egui::Frame::new().fill(s.pane);
    let inset = frame.inner_margin(egui::Margin::same(crate::ui::points_i8(theme::SM)));
    let page = |ui: &mut Ui, id: &str, add: &mut dyn FnMut(&mut Ui)| {
        egui::CentralPanel::default().frame(inset).show(ui, |ui| {
            egui::ScrollArea::vertical()
                .id_salt(id)
                .auto_shrink([false, false])
                .show(ui, |ui| {
                    add(ui);
                    crate::ui::kit::surface::reveal_focus(ui);
                });
        });
    };
    match tab.changes_layout.pane {
        ChangesPane::Files => page(ui, "changes-files", &mut |ui| {
            if snap.status_unavailable.is_none() && snap.status.is_clean() {
                ui.label(
                    RichText::new("No changes to add to the commit you are amending.")
                        .color(palette(ui.ctx()).text_faint),
                );
            }
            let mut flip = list_motion(ui, tab);
            lists(ui, tab, snap, actions, &mut flip);
            flip.end(ui, |key| listed(&snap.status, key));
        }),
        ChangesPane::Diff => {
            egui::CentralPanel::default()
                .frame(frame)
                .show(ui, |ui| file_pane(ui, tab, snap, actions));
            diff::withdraw_header(ui.ctx());
        }
        ChangesPane::Commit => page(ui, "changes-commit", &mut |ui| {
            composer(ui, tab, snap, ComposerPlace::Alone, actions);
        }),
    }
}

/// The usual minimum for the composer: the commit button and a little of the scrolling fields.
const PINNED_COMPOSER_MIN: f32 = 150.0;
/// Space to show the file list header and first row in a short window.
const FIRST_FILE_SPACE: f32 = 72.0;
/// The share of the column the file lists keep, at most, above the composer.
const LISTS_SHARE: f32 = 0.6;
/// The same in a column shorter than [`SHORT_COLUMN`], where the larger share would hide the
/// Amend checkbox.
const LISTS_SHARE_SHORT: f32 = 0.5;
const SHORT_COLUMN: f32 = 420.0;

/// The default, smallest and largest height of the composer under the lists, in a column
/// `available` points tall whose lists would take `lists` to show whole: the lists keep what
/// they need up to their share of the column, so every section shows its first files, and
/// the composer takes the rest up to `cap`, its fields scrolling when it is squeezed.
fn pinned_composer_sizes(available: f32, lists: f32, cap: f32) -> (f32, f32, f32) {
    let share = if available < SHORT_COLUMN {
        LISTS_SHARE_SHORT
    } else {
        LISTS_SHARE
    };
    let kept = lists.min(available * share);
    // Below the usual height, keep the file list usable and let the extra composer fields scroll.
    let minimum = (available - lists.min(FIRST_FILE_SPACE)).clamp(0.0, PINNED_COMPOSER_MIN);
    let max = (available - kept).clamp(minimum, cap);
    let default = (available * 0.60).clamp(minimum, max);
    (default, max.min(250.0), max)
}

/// Padding over and under the composer in a column `available` points tall: less where every line counts.
fn composer_margin(available: f32) -> f32 {
    if available < FIRST_FILE_SPACE + PINNED_COMPOSER_MIN {
        theme::SM
    } else {
        // The fields add the room of the subject's focus ring at the top.
        theme::MD - FOCUS_ROOM
    }
}

/// The shortest column that shows a first file, the subject field and the commit button, with
/// the identity notice above the button when there is one.
fn pinned_column_min(notice: bool) -> f32 {
    let m = theme::metrics();
    let notice = if notice { IDENTITY_NOTICE_HEIGHT } else { 0.0 };
    FIRST_FILE_SPACE + theme::SM * 3.0 + m.control * 2.0 + notice
}

/// Gap between two file lists, and the height of an empty list's placeholder line.
const LIST_GAP: f32 = theme::MD;
const EMPTY_LIST: f32 = theme::XL;
/// The clean page's action stays a proper button even with a short label.
const CTA_MIN_WIDTH: f32 = 120.0;

/// Height of the sections `lists` draws, close enough to share the column with the composer.
fn lists_height(st: &canopy_core::WorkingStatus) -> f32 {
    if st.is_clean() {
        return 0.0;
    }
    let (conflicts, unstaged, staged) = visible_lists(st);
    let header = theme::metrics().section_header_height;
    let row_h = RowKind::File.height();
    let section = |n: usize| {
        let body = if n == 0 {
            EMPTY_LIST
        } else {
            crate::ui::count_f32(n) * row_h
        };
        header + theme::XS + body + LIST_GAP
    };
    let mut h = 16.0;
    if conflicts {
        h += section(st.conflicted.len());
    }
    if unstaged {
        h += section(st.unstaged.len());
    }
    if staged {
        h += section(st.staged.len());
    }
    h
}

/// What a focused field's ring takes outside it.
const FOCUS_ROOM: f32 = 3.0;

/// Height of the composer with its fields unscrolled: what it took when last drawn, so it always
/// fits what it holds (a body that grew, a hint that wrapped, a larger control). The first frame
/// has only an estimate, settled in a discarded pass.
fn composer_height(ui: &Ui, tab: &RepoTab) -> f32 {
    if let Some(needed) = ui.data(|d| d.get_temp::<f32>(composer_height_id())) {
        return needed;
    }
    let m = theme::metrics();
    let notice = if identity_notice(tab.identity.as_ref(), tab.identity_error.is_some()).is_some() {
        IDENTITY_NOTICE_HEIGHT
    } else {
        0.0
    };
    let hints = crate::ui::count_f32(message_hints(tab).len()) * MESSAGE_HINT_HEIGHT;
    m.control * 6.0 + theme::SM * 6.0 + notice + hints
}

fn composer_height_id() -> egui::Id {
    egui::Id::new("composer-needed-height")
}

/// What the identity notice takes above the commit button: two lines and Edit identity.
const IDENTITY_NOTICE_HEIGHT: f32 = 56.0;

/// What one message hint takes in the composer: a small line and the gap under it. A hint
/// that wraps in a narrow column takes more; the composer scrolls, so none is cut off.
const MESSAGE_HINT_HEIGHT: f32 = 20.0;

/// The hints for the draft in the composer: none when the check is off. They only warn; the
/// commit button and the draft are never touched.
fn message_hints(tab: &RepoTab) -> Vec<String> {
    if !tab.check_message {
        return Vec::new();
    }
    canopy_core::message::check(&tab.commit_summary, &tab.commit_body)
        .iter()
        .map(canopy_core::message::Problem::describe)
        .collect()
}

/// How a list's header shows its count.
#[derive(Clone, Copy, PartialEq, Eq)]
enum HeaderCount {
    Plain,
    Conflicts,
}

/// A list's header: its title, how many files it holds, and `trailing` controls laid out left to
/// right at its right edge so Tab visits them in reading order. The count is a quiet number: how
/// many files changed is neither a warning nor a success. Conflicts alone keep a red badge.
fn list_header(
    ui: &mut Ui,
    title: &str,
    count: usize,
    kind: HeaderCount,
    trailing: impl FnOnce(&mut Ui),
) {
    let p = palette(ui.ctx());
    let m = theme::metrics();
    let size = vec2(ui.available_width(), m.section_header_height);
    let (rect, response) = ui.allocate_exact_size(size, egui::Sense::hover());
    let spoken = match kind {
        // The badge says its own number.
        HeaderCount::Conflicts => title.to_owned(),
        HeaderCount::Plain => format!(
            "{title}, {} {}",
            crate::number_format::count(ui, count),
            if count == 1 { "file" } else { "files" }
        ),
    };
    response.widget_info(|| egui::WidgetInfo::labeled(egui::WidgetType::Label, true, &spoken));
    let cy = rect.center().y;
    let name = commit_detail::list_title(ui, title);
    let after = rect.left() + PAD + name.size().x + theme::SM;
    ui.painter().galley(
        pos2(rect.left() + PAD, cy - name.size().y / 2.0),
        name,
        p.text,
    );
    if kind == HeaderCount::Conflicts {
        let mut badge = ui.new_child(
            UiBuilder::new()
                .max_rect(Rect::from_min_max(pos2(after, rect.top()), rect.max))
                .layout(Layout::left_to_right(Align::Center)),
        );
        CountBadge::new(count).tone(Tone::Danger).show(&mut badge);
    } else {
        let format = crate::number_format::in_view(ui);
        let count = ui.painter().layout_no_wrap(
            format.integer(count as i128),
            FontId::proportional(m.lead_size),
            p.text_faint,
        );
        ui.painter()
            .galley(pos2(after, cy - count.size().y / 2.0), count, p.text_faint);
    }
    let width_id = ui.id().with(("list-header-trailing-width", title));
    let known: f32 = ui.ctx().data(|d| d.get_temp(width_id)).unwrap_or(0.0);
    // In line with the actions of the rows under it.
    let end = rect.right() - (RowKind::File.height() - m.control_sm).max(0.0) / 2.0;
    let place = Rect::from_min_max(
        pos2((end - known).max(rect.left()), rect.top()),
        pos2(end, rect.bottom()),
    );
    let mut end = ui.new_child(
        UiBuilder::new()
            .id_salt(("list-header-trailing", title))
            .max_rect(place)
            .layout(Layout::left_to_right(Align::Center)),
    );
    end.spacing_mut().item_spacing.x = theme::XS;
    trailing(&mut end);
    let used = end.min_rect().width();
    if (used - known).abs() > 0.5 {
        ui.ctx().data_mut(|d| d.insert_temp(width_id, used));
        ui.ctx().request_discard("list header controls width");
    }
}

/// The sections of the file column: the not-available notice, the clean placeholder, or the
/// conflicted, unstaged and staged lists.
fn lists(
    ui: &mut Ui,
    tab: &mut RepoTab,
    snap: &canopy_core::RepoSnapshot,
    actions: &mut Vec<Action>,
    flip: &mut Flip,
) {
    let p = palette(ui.ctx());
    let m = theme::metrics();
    let spacing = ui.spacing().item_spacing.y;
    let row_height = ui.spacing().interact_size.y;
    ui.spacing_mut().item_spacing.y = 0.0;
    // Passive list headings and placeholders need no button-sized minimum row.
    // Actual actions keep their explicit compact-control target size.
    ui.spacing_mut().interact_size.y = theme::XL;
    let st = &snap.status;
    if let Some(u) = &snap.status_unavailable {
        // A partial clone that lacks the tree of HEAD: the list is empty because
        // it could not be read, not because nothing changed.
        ui.vertical_centered(|ui| {
            ui.add_space(40.0);
            art::show(ui, art::empty_error(), vec2(160.0, 120.0));
            ui.add_space(6.0);
            ui.label(RichText::new("Changes not available").font(theme::heading(m.subtitle_size)));
            ui.label(
                RichText::new(&u.message)
                    .color(p.text_dim)
                    .size(m.meta_size),
            );
            if u.can_download {
                ui.add_space(theme::SM);
                if Button::new("Retry")
                    .icon(icon::ARROWS_CLOCKWISE)
                    .show(ui)
                    .clicked()
                {
                    actions.push(Action::Refresh);
                }
            }
        });
    } else if !st.is_clean() {
        let (conflicts, unstaged, staged) = visible_lists(st);
        // One Tab stop for all three, in the order of `change_rows`: the arrows move through the
        // files and open each one.
        let count = st.conflicted.len() + st.unstaged.len() + st.staged.len();
        let rows = Roving::new(ui.ctx(), ("change-files", &tab.path), count, None);
        if rows.has_focus(ui.ctx())
            && ui.input_mut(|i| crate::keymap::consume(i, Command::ToggleStage))
        {
            // Not the row's own click: the key stages wherever focus is in the lists.
            actions.push(Action::Command(Command::ToggleStage));
        }
        let open = tab.open_change_row();
        if let Some(open) = open.filter(|_| tab.marked.is_empty()) {
            rows.follow(ui.ctx(), open);
        }
        let reveal = open.filter(|_| std::mem::take(&mut tab.changes_layout.reveal_file));
        let place = |first| Place {
            rows,
            first,
            reveal,
        };
        if conflicts {
            let place = place(0);
            list(
                ui,
                tab,
                List::Conflicted,
                &st.conflicted,
                place,
                actions,
                flip,
            );
            ui.add_space(LIST_GAP);
        }
        if unstaged {
            let place = place(st.conflicted.len());
            list(ui, tab, List::Unstaged, &st.unstaged, place, actions, flip);
            ui.add_space(LIST_GAP);
        }
        if staged {
            let place = place(st.conflicted.len() + st.unstaged.len());
            list(ui, tab, List::Staged, &st.staged, place, actions, flip);
        }
        if let Some((_, to)) = rows.moved(ui.ctx()) {
            let shift = ui.input(|i| i.modifiers.shift);
            let unstaged = to.checked_sub(st.conflicted.len());
            match unstaged.filter(|to| shift && *to < st.unstaged.len()) {
                // Shift marks the files from the open one to here, as Shift-click does.
                Some(to) => pick(tab, &st.unstaged, to, egui::Modifiers::SHIFT),
                None => tab.open_change(to),
            }
        }
        if !st.untracked_dirs.is_empty() {
            ui.add_space(LIST_GAP);
            untracked_folders(ui, &st.untracked_dirs, actions);
        }
    }
    ui.spacing_mut().item_spacing.y = spacing;
    ui.spacing_mut().interact_size.y = row_height;
}

/// The untracked folders the status lists as one entry each (a folder holding a repository of
/// its own, or any top-most folder when there are very many untracked files), with a Stage
/// action. A folder with a repository in it is staged only after a question: Git would record
/// the repository as a link nobody can clone.
fn untracked_folders(ui: &mut Ui, dirs: &[canopy_core::UntrackedDir], actions: &mut Vec<Action>) {
    let p = palette(ui.ctx());
    let m = theme::metrics();
    list_header(
        ui,
        "Untracked folders",
        dirs.len(),
        HeaderCount::Plain,
        |_| {},
    );
    ui.add_space(theme::XS);
    for d in dirs {
        let id = ui.id().with(("untracked-folder", &d.path));
        let detail = if d.repository {
            "repository".to_owned()
        } else if d.files == 1 {
            "1 file".to_owned()
        } else {
            format!("{} files", crate::number_format::count(ui, d.files))
        };
        let tip = if d.repository {
            format!(
                "{} holds a Git repository of its own; Stage all leaves it out.",
                d.path
            )
        } else {
            d.path.clone()
        };
        let mut clicked = false;
        let row = crate::ui::kit::row::ListRow::new(id)
            .kind(RowKind::File)
            .tooltip(tip)
            .actions(|ui| {
                let r = IconButton::new(icon::PLUS, "Stage folder")
                    .size(Size::Sm)
                    .id_salt(("stage-folder", &d.path))
                    .show(ui);
                r.widget_info(|| {
                    egui::WidgetInfo::labeled(
                        egui::WidgetType::Button,
                        true,
                        format!("Stage folder {}", d.path),
                    )
                });
                clicked = r.clicked();
            })
            .show_with(ui, |rc, painter| {
                let cy = rc.rect.center().y;
                let glyph = painter.layout_no_wrap(
                    icon::FOLDER_SIMPLE.to_owned(),
                    FontId::proportional(m.body_size),
                    p.text_dim,
                );
                let glyph_width = glyph.size().x;
                painter.galley(
                    pos2(rc.content.left(), cy - glyph.size().y / 2.0),
                    glyph,
                    p.text_dim,
                );
                let side = painter.layout_no_wrap(
                    detail.clone(),
                    FontId::proportional(m.meta_size),
                    p.text_faint,
                );
                let right =
                    rc.content.right() - commit_detail::icon_actions_width() - side.size().x;
                painter.galley(pos2(right, cy - side.size().y / 2.0), side, p.text_faint);
                commit_detail::paint_line(
                    painter,
                    rc.content.left() + glyph_width + commit_detail::ROW_GAP,
                    right - commit_detail::ROW_GAP,
                    cy,
                    &d.path,
                    FontId::new(m.body_size, theme::medium()),
                    rc.text,
                );
            });
        ui.ctx().accesskit_node_builder(row.id, |n| {
            n.set_label(format!("{}, untracked folder, {detail}", d.path));
        });
        if clicked {
            actions.push(stage_folder(d));
        }
    }
}

/// Staging an untracked folder: at once, or after a question when a repository of its own is
/// in it.
fn stage_folder(d: &canopy_core::UntrackedDir) -> Action {
    let op = Op::Stage(vec![d.path.clone()]);
    if d.repository || d.contains_repository {
        Action::Confirm {
            title: format!("Stage {}?", d.path),
            body: if d.repository {
                format!(
                    "{} is a Git repository of its own. Staging it records a link to one commit, \
                     not its files, and nobody can clone that without a submodule entry. Add it as \
                     a submodule, or ignore it, instead.",
                    d.path
                )
            } else {
                format!(
                    "{} holds a Git repository of its own. Staging the folder records that \
                     repository as a link to one commit, which nobody can clone without a \
                     submodule entry.",
                    d.path
                )
            },
            confirm: "Stage anyway".into(),
            danger: false,
            op,
        }
    } else {
        Action::Op(op)
    }
}

/// Shared entry point from the Changes header and overflow menu.
fn ignore_rules(tab: &RepoTab) -> Action {
    Action::OpenDialog(crate::views::dialogs::Dialog::Ignore(Box::new(
        crate::views::dialogs::IgnoreForm::new(tab.path.clone(), None),
    )))
}

/// A clean page's title, true in every state that has one: a repository without a commit has
/// committed nothing, and an operation in progress can leave no changed file behind.
fn clean_title(snap: &canopy_core::RepoSnapshot) -> &'static str {
    if snap.state != canopy_core::RepoState::Clean {
        "No changed files"
    } else if snap.head.oid.is_none() {
        "Nothing to commit yet"
    } else {
        "All committed"
    }
}

/// How long the receipt of a commit stays when it offers to undo it: long enough to read the ID,
/// notice a mistake and reach the button.
const UNDO_HOLD: f32 = 10.0;

/// The commit just made, while its receipt shows: on the commit button, or as the title of the
/// clean page when it left nothing to commit.
struct Receipt {
    id: String,
    /// Seconds since the commit, of the `hold` it shows for.
    since: f32,
    hold: f32,
    /// The operation to undo, while it still is the last one.
    undo: Option<u64>,
}

fn just_committed(tab: &RepoTab) -> Option<Receipt> {
    let (id, at) = tab.committed.as_ref()?;
    let undo = tab.undo.as_ref().filter(|last| last.made(id));
    let hold = if undo.is_some() {
        UNDO_HOLD
    } else {
        motion::OUTCOME_HOLD
    };
    let since = at.elapsed().as_secs_f32();
    (since < hold).then(|| Receipt {
        id: id.clone(),
        since,
        hold,
        undo: undo.map(|last| last.id),
    })
}

/// A clean tree's page. [`EmptyState`]'s action is always a primary button, which would call for
/// a fetch nobody needs, so the page lays itself out the same way with `button` as given.
struct CleanPage<'a> {
    title: &'a str,
    body: String,
    button: Button,
    /// The commit the checked-out branch ends with was just made: it can be undone.
    undo: bool,
    amend: bool,
}

/// What was clicked on the clean page.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum CleanAction {
    Sync,
    Undo,
    Amend,
}

impl CleanPage<'_> {
    /// The column is at most this wide.
    const WIDTH: f32 = 340.0;
    /// A lower page shows its icon instead of the picture.
    const ART_MIN: f32 = 260.0;
    const ART: egui::Vec2 = vec2(128.0, 96.0);
    /// How far above the middle the column sits, as a share of the page.
    const LIFT: f32 = 0.06;

    /// Fills the page; what was clicked, if anything.
    fn show(self, ui: &mut Ui) -> Option<CleanAction> {
        let p = palette(ui.ctx());
        let m = theme::metrics();
        let outer = ui.available_rect_before_wrap();
        let key = ui.id().with("clean-page-height");
        let width = outer.width().min(Self::WIDTH);
        let measured: f32 = ui.data(|d| d.get_temp(key)).unwrap_or(0.0);
        let top =
            (outer.center().y - measured / 2.0 - outer.height() * Self::LIFT).max(outer.top());
        let area = Rect::from_min_size(
            pos2(outer.center().x - width / 2.0, top),
            vec2(width, outer.bottom() - top),
        );
        let mut child = ui.new_child(
            UiBuilder::new()
                .id_salt("clean-working-tree")
                .max_rect(area)
                .layout(Layout::top_down(Align::Center)),
        );
        child.spacing_mut().item_spacing.y = theme::SM;
        if outer.height() < Self::ART_MIN {
            commit_detail::without_icons(
                child.label(
                    RichText::new(icon::CHECK_CIRCLE)
                        .size(m.icon_hero)
                        .color(p.text_faint),
                ),
            );
        } else {
            art::show(&mut child, art::empty_clean(), Self::ART);
        }
        child.add_space(theme::XS);
        child.label(
            RichText::new(self.title)
                .font(theme::heading(m.subtitle_size))
                .color(p.text),
        );
        let mut body = egui::text::LayoutJob::simple(
            self.body.clone(),
            FontId::proportional(m.body_size),
            p.text_dim,
            width,
        );
        body.wrap.max_rows = 2;
        body.halign = Align::Center;
        child.add(egui::Label::new(body));
        child.add_space(theme::XS);
        let mut clicked = None;
        let button = self.button.min_width(CTA_MIN_WIDTH.min(width));
        if button.show(&mut child).clicked() {
            clicked = Some(CleanAction::Sync);
        }
        // They do something here, so they are buttons like the one above them, quiet ones.
        if self.undo
            && Button::new("Undo commit…")
                .ghost()
                .show(&mut child)
                .clicked()
        {
            clicked = Some(CleanAction::Undo);
        }
        if self.amend
            && Button::new("Amend last commit")
                .ghost()
                .show(&mut child)
                .clicked()
        {
            clicked = Some(CleanAction::Amend);
        }
        let used = child.min_rect().height();
        if (used - measured).abs() > 0.5 {
            // Centred on last frame's height: lay out again with this one.
            ui.data_mut(|d| d.insert_temp(key, used));
            ui.ctx().request_discard("clean page measured");
        }
        let spoken = format!("{}. {}", self.title, self.body);
        ui.allocate_rect(outer, egui::Sense::hover())
            .widget_info(|| egui::WidgetInfo::labeled(egui::WidgetType::Label, true, &spoken));
        clicked
    }
}

/// A clean tree's next sync action and a quiet entry into the amend composer.
fn clean_home(
    ui: &mut Ui,
    tab: &mut RepoTab,
    snap: &canopy_core::RepoSnapshot,
    actions: &mut Vec<Action>,
) {
    let branch = snap
        .head
        .branch
        .as_ref()
        .and_then(|name| snap.branches.iter().find(|b| b.is_head && &b.name == name));
    let (status, label, action) = match (branch, snap.remotes.is_empty()) {
        // Nothing to publish yet: what is missing is a file.
        (_, true) if snap.head.oid.is_none() => (
            "Files you add to this folder show up here.".to_owned(),
            "Open folder",
            Action::OpenPath(tab.path.clone()),
        ),
        (_, true) => (
            "Local only, no remote".to_owned(),
            "Publish…",
            Action::Publish,
        ),
        (Some(b), false) if b.upstream.is_some() => {
            let upstream = b.upstream.as_deref().unwrap_or_default();
            match (b.ahead, b.behind) {
                (0, 0) => (
                    format!("Up to date with {upstream}"),
                    "Fetch",
                    Action::Fetch,
                ),
                (a, 0) => (
                    format!(
                        "{} commit{} to push to {upstream}",
                        crate::number_format::count(ui, a),
                        if a == 1 { "" } else { "s" }
                    ),
                    "Push",
                    Action::Push,
                ),
                (0, n) => (
                    format!(
                        "{} commit{} to pull from {upstream}",
                        crate::number_format::count(ui, n),
                        if n == 1 { "" } else { "s" }
                    ),
                    "Pull",
                    Action::Pull,
                ),
                (a, n) => (
                    format!(
                        "{} ahead, {} behind {upstream}",
                        crate::number_format::count(ui, a),
                        crate::number_format::count(ui, n)
                    ),
                    "Pull",
                    Action::Pull,
                ),
            }
        }
        (Some(b), false) => (
            match super::statusbar::untracked_remote(snap, b) {
                Some((there, true)) => format!("Same as {there}"),
                Some((there, false)) => format!("Not tracking {there}"),
                None => "Not published".to_owned(),
            },
            if super::statusbar::push_publishes(snap, b) {
                "Publish"
            } else {
                "Push"
            },
            Action::Push,
        ),
        (None, false) => (
            match (&snap.head.branch, snap.head.oid) {
                (Some(name), None) => format!("{name} has no commits yet"),
                (Some(name), _) => name.clone(),
                (None, Some(oid)) => format!("Detached at {}", canopy_core::short_id(oid)),
                (None, None) => "No commits yet".to_owned(),
            },
            "Fetch",
            Action::Fetch,
        ),
    };
    // Nothing waits here that a fetch would finish, so the page does not call for one.
    let button = match action {
        Action::Fetch => Button::new(label).ghost(),
        Action::OpenPath(_) => Button::new(label).secondary(),
        _ => Button::new(label).primary(),
    };
    let amendable =
        snap.head.oid.is_some() && snap.state == canopy_core::RepoState::Clean && !tab.amend;
    // A commit that took every change has its receipt here, for as long as the button would.
    let title = just_committed(tab).map_or_else(
        || clean_title(snap).to_owned(),
        |receipt| {
            ui.ctx()
                .request_repaint_after(std::time::Duration::from_secs_f32(
                    receipt.hold - receipt.since,
                ));
            format!("Committed {}", receipt.id)
        },
    );
    // The link stays while the commit can be undone, so the page does not move under the pointer.
    let undo = tab
        .undo
        .as_ref()
        .filter(|last| {
            snap.head
                .oid
                .is_some_and(|oid| last.made(&canopy_core::short_id(oid)))
        })
        .map(|last| last.id);
    let page = CleanPage {
        title: &title,
        body: status,
        button: button.id_salt("clean-page-action"),
        undo: undo.is_some(),
        amend: amendable,
    };
    let clicked = ui
        .add_enabled_ui(tab.running.is_none(), |ui| {
            if tab.running.is_some() {
                crate::ui::kit::a11y::group(
                    ui,
                    egui::accesskit::Role::Group,
                    "Wait for the current Git operation to finish.",
                );
            }
            page.show(ui)
        })
        .inner;
    match clicked {
        Some(CleanAction::Sync) => actions.push(action),
        Some(CleanAction::Undo) => actions.push(Action::UndoLast {
            repo: tab.path.clone(),
            id: undo,
        }),
        Some(CleanAction::Amend) => {
            tab.amend = true;
            tab.changes_layout.pane = ChangesPane::Commit;
            if tab.message_is_unwritten() {
                actions.push(Action::PrefillAmend);
            }
        }
        None => {}
    }
}

/// Which of the conflicted, unstaged and staged sections to draw. An empty section is left out
/// while another has content (a merge with every file conflicted has no use for "Unstaged 0");
/// with nothing to show, or only an empty staging area, it stays so the column is never blank.
fn visible_lists(st: &canopy_core::WorkingStatus) -> (bool, bool, bool) {
    let conflicts = !st.conflicted.is_empty();
    let unstaged = !st.unstaged.is_empty() || (!conflicts && st.staged.is_empty());
    let staged = !st.staged.is_empty() || (!conflicts && !st.unstaged.is_empty());
    (conflicts, unstaged, staged)
}

/// The file lists' rows as [`Flip`] items for the tab's current data: a file staged or unstaged
/// slides to its new section, new files fade in and the rest close up smoothly.
fn list_motion(ui: &Ui, tab: &RepoTab) -> Flip {
    let id = egui::Id::new(("changes-list-motion", &tab.path));
    Flip::begin(ui, id, tab.generation, ui.cursor().min).ground(theme::surfaces(ui.ctx()).pane)
}

/// Keys of the file lists' [`Flip`] items: a section's header and empty line, a file's row in a
/// section (aliased by its path, so it slides between sections).
fn header_key(which: List) -> egui::Id {
    egui::Id::new(("changes-header", which as u8))
}
fn empty_key(which: List) -> egui::Id {
    egui::Id::new(("changes-empty", which as u8))
}
fn row_key(which: List, path: &str) -> egui::Id {
    egui::Id::new(("changes-row", which as u8, path))
}
fn path_key(path: &str) -> egui::Id {
    egui::Id::new(("changes-file", path))
}

/// Whether the item `key` is still in the lists of `st` (a row out of view is, and is not faded
/// out). Asked only for rows that were on screen and are not now, when the status changed.
fn listed(st: &canopy_core::WorkingStatus, key: egui::Id) -> bool {
    if st.is_clean() {
        return false;
    }
    let (conflicts, unstaged, staged) = visible_lists(st);
    [
        (List::Conflicted, conflicts, &st.conflicted),
        (List::Unstaged, unstaged, &st.unstaged),
        (List::Staged, staged, &st.staged),
    ]
    .into_iter()
    .any(|(which, shown, files)| {
        shown
            && (key == header_key(which)
                || (files.is_empty() && key == empty_key(which))
                || files.iter().any(|f| key == row_key(which, &f.path)))
    })
}

/// What Discard does to a submodule (`Repo::discard`), keeping or deleting the untracked files
/// inside it as Settings → Git says.
pub(crate) fn submodule_discard(delete_untracked: bool) -> &'static str {
    if delete_untracked {
        "Changes to tracked files inside it are thrown away, its untracked files are deleted, and \
         it goes back to the commit this repository records. This cannot be undone."
    } else {
        "Changes to tracked files inside it are thrown away and it goes back to the commit this \
         repository records. Untracked files inside it stay. This cannot be undone."
    }
}

/// Whether Discard deletes untracked files inside a submodule, by the options the worker has.
pub(crate) fn delete_untracked(tab: &RepoTab) -> bool {
    tab.git_options
        .is_some_and(|o| o.discard_untracked_in_submodules)
}

/// The confirmation before the unstaged changes to `entry` are thrown away.
pub(crate) fn discard_one(entry: &FileEntry, delete_untracked: bool) -> Action {
    if entry.kind == canopy_core::ChangeKind::Untracked {
        return Action::Confirm {
            title: format!("Delete {}?", entry.path),
            body: "Git does not track this file, so discarding it deletes it. It cannot be \
                   recovered."
                .into(),
            confirm: "Delete file".into(),
            danger: true,
            op: Op::Discard(vec![entry.clone()]),
        };
    }
    Action::Confirm {
        title: format!("Discard changes to {}?", entry.path),
        body: if entry.is_submodule() {
            submodule_discard(delete_untracked).into()
        } else {
            "Its unstaged changes are thrown away. This cannot be undone.".into()
        },
        confirm: "Discard changes".into(),
        danger: true,
        op: Op::Discard(vec![entry.clone()]),
    }
}

/// Unstaging everything: at once, or after a question while a merge or another operation is in
/// progress, whose commit would leave out what is unstaged. A bisect stages nothing.
pub(crate) fn unstage_all(tab: &RepoTab) -> Action {
    use canopy_core::RepoState;
    let state = tab.snap.as_ref().map(|snap| snap.state);
    if matches!(state, None | Some(RepoState::Clean | RepoState::Bisect)) {
        return Action::Op(Op::UnstageAll);
    }
    Action::Confirm {
        title: "Unstage every file?".into(),
        body: "The operation in progress staged some of them. What you do not stage again is left \
               out of its commit."
            .into(),
        confirm: "Unstage all".into(),
        danger: false,
        op: Op::UnstageAll,
    }
}

/// The confirmation before git forgets a file that stays on disk.
pub(crate) fn stop_tracking(path: &str) -> Action {
    Action::Confirm {
        title: format!("Stop tracking {path}?"),
        body: "The file stays on this computer. Its removal from Git is staged; once it is \
               committed, others lose the file when they pull. To keep it out of later commits, \
               add an ignore rule too."
            .into(),
        confirm: "Stop tracking".into(),
        danger: true,
        op: Op::StopTracking(path.to_owned()),
    }
}

/// The confirmation before every unstaged change in `files` is thrown away.
pub(crate) fn discard_all(
    numbers: crate::number_format::NumberFormat,
    files: &[FileEntry],
    delete_untracked: bool,
) -> Action {
    let n = files.len();
    Action::Confirm {
        title: if n == 1 {
            "Discard changes to 1 file?".to_owned()
        } else {
            format!(
                "Discard changes to all {} files?",
                numbers.integer(n as i128)
            )
        },
        body: if !files.iter().any(FileEntry::is_submodule) {
            "Every unstaged change is thrown away, untracked files included. This cannot be \
             undone."
        } else if delete_untracked {
            "Every unstaged change is thrown away, untracked files included, inside submodules too. \
             Submodules go back to the commit this repository records. This cannot be undone."
        } else {
            "Every unstaged change is thrown away, untracked files included. Submodules go back to \
             the commit this repository records; untracked files inside them stay. This cannot be \
             undone."
        }
        .into(),
        confirm: "Discard all changes".into(),
        danger: true,
        op: Op::Discard(files.to_vec()),
    }
}

fn list(
    ui: &mut Ui,
    tab: &mut RepoTab,
    which: List,
    files: &[FileEntry],
    place: Place,
    actions: &mut Vec<Action>,
    flip: &mut Flip,
) {
    let p = palette(ui.ctx());
    let m = theme::metrics();
    let title = match which {
        List::Conflicted => "Conflicts",
        List::Unstaged => "Unstaged",
        List::Staged => "Staged",
    };
    let kind = if which == List::Conflicted && !files.is_empty() {
        HeaderCount::Conflicts
    } else {
        HeaderCount::Plain
    };
    // Narrower columns drop the labels; the buttons keep their tooltips.
    let compact = ui.available_width() < 280.0;
    // Several files picked with Ctrl or Shift: the header offers to stage them together. One
    // file is staged from its row, its menu, Space or the diff header's Stage file.
    let staging = tab.stage_targets();
    let picked = staging.len() > 1;
    flip.item(ui, header_key(which), None, |ui| {
        list_header(ui, title, files.len(), kind, |ui| match which {
            List::Unstaged if !files.is_empty() => {
                // Laid out left to right at the header's right edge: More actions, a gap, Stage
                // all, and (when several files are picked) Stage N files at the far right.
                let more = IconButton::new(icon::DOTS_THREE, "More actions")
                    .size(Size::Sm)
                    .show(ui);
                menu::menu(&more, |m| {
                    if m.item(icon::EYE_SLASH, "Ignore rules…")
                        .shortcut(Command::IgnoreRules)
                        .show(m.ui)
                        .clicked()
                    {
                        actions.push(ignore_rules(tab));
                    }
                    m.separator();
                    if m.item(icon::ARROW_COUNTER_CLOCKWISE, "Discard all changes…")
                        .shortcut(Command::DiscardAll)
                        .danger()
                        .show(m.ui)
                        .clicked()
                    {
                        let numbers = crate::number_format::in_view(ui);
                        actions.push(discard_all(numbers, files, delete_untracked(tab)));
                    }
                });
                // Discarding everything lives in an overflow menu, a gap away from Stage.
                ui.add_space(theme::MD);
                let stage = if compact || picked {
                    IconButton::new(icon::PLUS, "Stage all files")
                        .size(Size::Sm)
                        .shortcut(Command::StageAll)
                        .show(ui)
                } else {
                    Button::new("Stage all")
                        .ghost()
                        .icon(icon::PLUS)
                        .size(Size::Sm)
                        .tooltip("Stage all files")
                        .shortcut(Command::StageAll)
                        .show(ui)
                };
                if stage.clicked() {
                    actions.push(Action::Op(Op::StageAll));
                }
                if picked {
                    let label = format!(
                        "Stage {} files",
                        crate::number_format::count(ui, staging.len())
                    );
                    let selected = if compact {
                        IconButton::new(icon::PLUS_CIRCLE, &label)
                            .size(Size::Sm)
                            .shortcut(Command::ToggleStage)
                            .id_salt("stage-selected")
                            .show(ui)
                    } else {
                        Button::new(&label)
                            .ghost()
                            .icon(icon::PLUS_CIRCLE)
                            .size(Size::Sm)
                            .shortcut(Command::ToggleStage)
                            .id_salt("stage-selected")
                            .show(ui)
                    };
                    if selected.clicked() {
                        actions.push(Action::Op(Op::Stage(staging.clone())));
                    }
                }
            }
            List::Staged if !files.is_empty() => {
                let unstage = if compact {
                    IconButton::new(icon::MINUS, "Unstage all files")
                        .size(Size::Sm)
                        .shortcut(Command::UnstageAll)
                        .show(ui)
                } else {
                    Button::new("Unstage all")
                        .ghost()
                        .icon(icon::MINUS)
                        .size(Size::Sm)
                        .tooltip("Unstage all files")
                        .shortcut(Command::UnstageAll)
                        .show(ui)
                };
                if unstage.clicked() {
                    actions.push(unstage_all(tab));
                }
            }
            _ => {}
        });
        ui.add_space(theme::XS);
    });
    if files.is_empty() {
        flip.item(ui, empty_key(which), None, |ui| {
            ui.horizontal(|ui| {
                ui.add_space(theme::MD);
                ui.label(
                    RichText::new(if which == List::Staged {
                        "Nothing staged"
                    } else {
                        "No unstaged changes"
                    })
                    .size(m.meta_size)
                    .color(p.text_faint),
                );
            });
        });
        return;
    }
    let row_height = RowKind::File.height();
    if let Some(at) = place
        .reveal
        .and_then(|at| at.checked_sub(place.first))
        .filter(|at| *at < files.len())
    {
        let top = ui.cursor().top() + crate::ui::count_f32(at) * row_height;
        let row = Rect::from_x_y_ranges(ui.max_rect().x_range(), top..=top + row_height);
        ui.scroll_to_rect(row, None);
    }
    commit_detail::virtual_rows(ui, files.len(), row_height, |ui, i| {
        let f = &files[i];
        let source = if which == List::Staged {
            DiffSource::Staged
        } else {
            DiffSource::Unstaged
        };
        let conflicted = which == List::Conflicted;
        let selected = tab.file.as_ref().is_some_and(|s| {
            s.entry.path == f.path && s.source == source && s.conflicted == conflicted
        }) || (which == List::Unstaged && tab.marked.contains(&f.path));
        // The row's action, revealed under the pointer and on the selected row. A conflicted
        // file's is a labelled "Resolve conflicts…": a bare icon would read as "already done".
        let ready = conflicted
            && tab
                .resolver_of(&f.path)
                .is_some_and(crate::tab::Resolver::is_ready);
        let (glyph, tip) = if which == List::Staged {
            (icon::MINUS, "Unstage")
        } else if ready {
            (icon::CHECK, "Ready to save")
        } else if conflicted {
            (icon::GIT_DIFF, "Resolve conflicts…")
        } else {
            (icon::PLUS, "Stage")
        };
        let action = RowAction {
            glyph,
            tip,
            ready,
            // The file's own name matters more than the action's in a narrow column.
            labelled: conflicted
                && ui.available_width() >= labelled_action_width(ui, tip) + NAME_MIN_WIDTH,
        };
        let missing = if tab.not_downloaded.contains(&(source, f.path.clone())) {
            commit_detail::Missing::PartialClone
        } else if f.lfs && tab.lfs.is_pointer_only(&f.path) {
            commit_detail::Missing::LfsObject
        } else {
            commit_detail::Missing::No
        };
        let (resp, acted) = flip.item(ui, row_key(which, &f.path), Some(path_key(&f.path)), |ui| {
            file_row(
                ui,
                f,
                (selected, (place.rows, place.first + i)),
                missing,
                ("change", which as u8, &f.path),
                action,
            )
        });
        if selected && std::mem::take(&mut tab.changes_layout.focus_file) {
            resp.request_focus();
        }
        // Several files are selected and this is one of them: the menu stages them all.
        let group = Some(tab.stage_targets())
            .filter(|t| which == List::Unstaged && t.len() > 1 && t.contains(&f.path));
        let toggle = || {
            if which == List::Staged {
                Op::Unstage(vec![f.path.clone()])
            } else {
                Op::Stage(vec![f.path.clone()])
            }
        };
        if acted || resp.double_clicked() {
            if conflicted {
                // Only a very small window has panes to go to.
                tab.changes_layout.pane = ChangesPane::Diff;
                tab.select_file(FileSelection {
                    source,
                    entry: f.clone(),
                    conflicted,
                });
            } else if let Some(group) = &group {
                actions.push(Action::Op(Op::Stage(group.clone())));
            } else {
                actions.push(Action::Op(toggle()));
            }
        } else if resp.secondary_clicked() && group.is_none() {
            // A right-click selects the file its menu acts on, unless it is one of several selected.
            tab.marked.clear();
            tab.select_file(FileSelection {
                source,
                entry: f.clone(),
                conflicted,
            });
        } else if resp.clicked() {
            let modifiers = ui.input(|i| i.modifiers);
            if which == List::Unstaged && (modifiers.command || modifiers.shift) {
                pick(tab, files, i, modifiers);
            } else {
                // A plain click is one file again, also when it is the one already open.
                tab.marked.clear();
                // Only a very small window has panes to go to.
                tab.changes_layout.pane = ChangesPane::Diff;
                tab.select_file(FileSelection {
                    source,
                    entry: f.clone(),
                    conflicted,
                });
            }
        }
        let entry = f.clone();
        menu::context(&resp, |m| {
            let first = match &group {
                Some(group) => {
                    let count = crate::number_format::count(m.ui, group.len());
                    m.item(glyph, format!("Stage {count} files"))
                }
                None => m.item(glyph, tip),
            };
            let first = if conflicted {
                first
            } else {
                first.shortcut(Command::ToggleStage)
            };
            if first.show(m.ui).clicked() {
                if conflicted {
                    tab.changes_layout.pane = ChangesPane::Diff;
                    tab.select_file(FileSelection {
                        source,
                        entry: f.clone(),
                        conflicted,
                    });
                } else if let Some(group) = &group {
                    actions.push(Action::Op(Op::Stage(group.clone())));
                } else {
                    actions.push(Action::Op(toggle()));
                }
            }
            m.separator();
            if m.item(icon::ARROW_SQUARE_OUT, "Open file")
                .shortcut(Command::OpenFile)
                .show(m.ui)
                .clicked()
            {
                actions.push(Action::OpenInEditor(tab.path.join(&entry.path)));
            }
            if m.item(icon::COPY, "Copy path")
                .shortcut(Command::CopyPath)
                .show(m.ui)
                .clicked()
            {
                actions.push(Action::Copy(entry.path.clone()));
            }
            // A working-tree rename is in `HEAD` under its old name.
            if entry.kind != canopy_core::ChangeKind::Untracked
                && entry.kind != canopy_core::ChangeKind::Added
                && !conflicted
                && m.item(icon::CLOCK_COUNTER_CLOCKWISE, "File history…")
                    .shortcut(Command::FileHistory)
                    .show(m.ui)
                    .clicked()
            {
                actions.push(Action::FileHistory {
                    from: None,
                    path: entry.old_path.clone().unwrap_or_else(|| entry.path.clone()),
                });
            }
            m.separator();
            if m.item(icon::EYE_SLASH, "Ignore…")
                .shortcut(Command::IgnoreFile)
                .show(m.ui)
                .clicked()
            {
                actions.push(Action::OpenDialog(crate::views::dialogs::Dialog::Ignore(
                    Box::new(crate::views::dialogs::IgnoreForm::new(
                        tab.path.clone(),
                        Some(entry.path.clone()),
                    )),
                )));
            }
            if m.item(icon::QUESTION, "Why ignored…").show(m.ui).clicked() {
                actions.push(Action::OpenDialog(crate::views::dialogs::Dialog::Ignore(
                    Box::new(
                        crate::views::dialogs::IgnoreForm::new(
                            tab.path.clone(),
                            Some(entry.path.clone()),
                        )
                        .why(),
                    ),
                )));
            }
            if !conflicted {
                m.separator();
                lfs_items(m, tab, &entry, actions);
            }
            if entry.kind != canopy_core::ChangeKind::Untracked
                && !conflicted
                && m.item(icon::MINUS_CIRCLE, "Stop tracking…")
                    .shortcut(Command::StopTracking)
                    .danger()
                    .show(m.ui)
                    .clicked()
            {
                actions.push(stop_tracking(&entry.path));
            }
            if which == List::Unstaged {
                m.separator();
                if m.item(icon::ARROW_COUNTER_CLOCKWISE, "Discard changes…")
                    .shortcut(Command::Discard)
                    .danger()
                    .show(m.ui)
                    .clicked()
                {
                    actions.push(discard_one(&entry, delete_untracked(tab)));
                }
            }
        });
    });
}

/// The Git LFS entries of a file's context menu: track what is not stored with LFS yet; lock,
/// unlock and the patterns of what is. They are disabled, with the reason, while git-lfs is
/// missing or another operation runs.
fn lfs_items(m: &mut menu::Menu<'_>, tab: &RepoTab, entry: &FileEntry, actions: &mut Vec<Action>) {
    let why = tab.lfs.unavailable().or_else(|| {
        tab.running
            .is_some()
            .then(|| "Another operation is still running".to_owned())
    });
    let can = why.is_none();
    let why = why.unwrap_or_default();
    let mut run = |m: &mut menu::Menu<'_>, glyph: &str, label: String, op: Op| {
        if m.item(glyph, label)
            .enabled(can)
            .disabled_reason(&why)
            .show(m.ui)
            .clicked()
        {
            actions.push(Action::Op(op));
        }
    };
    if entry.lfs {
        run(
            m,
            icon::LOCK_SIMPLE,
            "Lock with Git LFS".into(),
            Op::LfsLock(entry.path.clone()),
        );
        run(
            m,
            icon::LOCK_SIMPLE_OPEN,
            "Unlock with Git LFS".into(),
            Op::LfsUnlock {
                path: entry.path.clone(),
                force: false,
            },
        );
        if m.item(icon::HARD_DRIVES, "Git LFS patterns…")
            .show(m.ui)
            .clicked()
        {
            actions.push(Action::Lfs(crate::views::dialogs::LfsPage::Patterns));
        }
        return;
    }
    let name = entry.path.rsplit('/').next().unwrap_or(&entry.path);
    if let Some((stem, extension)) = name.rsplit_once('.')
        && !stem.is_empty()
        && extension.chars().all(|c| c.is_ascii_alphanumeric())
    {
        run(
            m,
            icon::HARD_DRIVES,
            format!("Track *.{extension} with Git LFS"),
            Op::LfsTrack {
                pattern: format!("*.{extension}"),
                literal: false,
            },
        );
    }
    run(
        m,
        icon::HARD_DRIVES,
        "Track this file with Git LFS".into(),
        Op::LfsTrack {
            pattern: entry.path.clone(),
            literal: true,
        },
    );
}

/// Ctrl-click or Shift-click on the unstaged file `index`: marks or unmarks it, or marks the
/// range from the open file ([`Selection::click`]). The open file stays open and always counts.
fn pick(tab: &mut RepoTab, files: &[FileEntry], index: usize, modifiers: egui::Modifiers) {
    let open = tab
        .file
        .as_ref()
        .filter(|s| s.source == DiffSource::Unstaged && !s.conflicted)
        .and_then(|s| files.iter().position(|f| f.path == s.entry.path));
    let mut selection = Selection {
        rows: files
            .iter()
            .enumerate()
            .filter(|(i, f)| Some(*i) == open || tab.marked.contains(&f.path))
            .map(|(i, _)| i)
            .collect(),
        anchor: open,
    };
    selection.click(index, modifiers);
    tab.marked = selection
        .rows
        .iter()
        .filter(|i| Some(**i) != open)
        .map(|&i| files[i].path.clone())
        .collect();
}

/// Where a list's rows stand among the rows of all the lists.
#[derive(Clone, Copy)]
struct Place {
    rows: Roving,
    /// The first row of this list.
    first: usize,
    /// The row to scroll to.
    reveal: Option<usize>,
}

/// The button a file row reveals at its right end.
#[derive(Clone, Copy)]
struct RowAction {
    glyph: &'static str,
    /// Its tooltip, and its label when `labelled`.
    tip: &'static str,
    /// A conflicted file with a choice for every conflict, not saved yet: in the success tone.
    ready: bool,
    /// A Ghost button with the label instead of an icon button.
    labelled: bool,
}

/// A changed file on the shared file-row path ([`commit_detail::file_list_row_with`]): its
/// status badge, name, folder and line counts, and `action` revealed at its right end while the
/// row is hovered, selected or focused. Returns the row and whether the action was clicked.
fn file_row(
    ui: &mut Ui,
    f: &FileEntry,
    (selected, list): (bool, (Roving, usize)),
    not_downloaded: commit_detail::Missing,
    id_salt: impl std::hash::Hash + std::fmt::Debug,
    action: RowAction,
) -> (Response, bool) {
    let id = ui.id().with(id_salt);
    let width = if action.labelled {
        labelled_action_width(ui, action.tip)
    } else {
        commit_detail::icon_actions_width()
    };
    let mut acted = false;
    let state = (selected, Some(list));
    let row = commit_detail::file_list_row_with(ui, f, state, not_downloaded, id, width, |ui| {
        let salt = ("file-row-action", &f.path);
        let r = if action.labelled {
            let mut label = RichText::new(action.tip);
            if action.ready {
                label = label.color(palette(ui.ctx()).success);
            }
            Button::new(label)
                .ghost()
                .size(Size::Sm)
                .id_salt(salt)
                .show(ui)
        } else {
            let mut button = IconButton::new(action.glyph, action.tip).size(Size::Sm);
            if action.ready {
                button = button.tone(Tone::Success);
            }
            button.id_salt(salt).show(ui)
        };
        r.widget_info(|| {
            egui::WidgetInfo::labeled(
                egui::WidgetType::Button,
                true,
                format!("{} {}", action.tip, f.path),
            )
        });
        acted = r.clicked();
    });
    (row, acted)
}

/// What a row keeps for its file's icon and name before its action may spell itself out.
const NAME_MIN_WIDTH: f32 = 100.0;

/// Room a labelled Ghost `Size::Sm` action takes at a row's end: its text, the button's side
/// padding and a gap before the line counts.
fn labelled_action_width(ui: &Ui, label: &str) -> f32 {
    let m = theme::metrics();
    let text = ui
        .painter()
        .layout_no_wrap(
            label.to_owned(),
            FontId::new(m.body_size, theme::medium()),
            egui::Color32::PLACEHOLDER,
        )
        .size()
        .x;
    text + 2.0 * m.button_pad_x_sm + theme::XS
}

/// Where the composer is drawn.
#[derive(Clone, Copy)]
enum ComposerPlace {
    /// At the bottom of the column, `margin` inside its panel: the button stays in place and the
    /// fields scroll above it when the panel is short.
    Pinned { margin: f32 },
    /// Under the lists in one scrolling page.
    InPage,
    /// A page of its own.
    Alone,
}

/// The commit composer: the message fields, then the identity notice and the commit button.
fn composer(
    ui: &mut Ui,
    tab: &mut RepoTab,
    snap: &canopy_core::RepoSnapshot,
    place: ComposerPlace,
    actions: &mut Vec<Action>,
) {
    let p = palette(ui.ctx());
    let s = theme::surfaces(ui.ctx());
    let m = theme::metrics();
    // Always-visible bars with their own room, so a handle never covers the fields' text.
    ui.spacing_mut().scroll = theme::solid_scroll();
    let staged = snap.status.staged.len();
    let merging = snap.state == canopy_core::RepoState::Merge;
    let can = tab.can_commit();
    let blocker = if can {
        None
    } else {
        commit_blocker(
            !snap.status.conflicted.is_empty(),
            tab.running.is_some(),
            staged > 0 || tab.amend || merging,
            tab.commit_summary.trim().is_empty(),
        )
    };
    let labels = commit_labels(ui.ctx(), snap, tab.amend);
    // Until the next message is begun or a file is staged for it.
    let receipt = just_committed(tab)
        .filter(|_| staged == 0 && !tab.amend)
        .filter(|_| tab.commit_summary.is_empty() && tab.commit_body.is_empty());
    let tab_path = tab.path.clone();
    let warning = identity_notice(tab.identity.as_ref(), tab.identity_error.is_some());
    let tip = warning.map(|w| format!("{w} Correct it in Settings → Git. Without a usable name and email, Git refuses the commit."));
    let footer = |ui: &mut Ui, actions: &mut Vec<Action>| {
        if let Some(warning) = warning {
            ui.horizontal_wrapped(|ui| {
                commit_detail::without_icons(
                    ui.add(
                        egui::Label::new(
                            RichText::new(format!("{}  {warning}", icon::WARNING))
                                .color(p.warning)
                                .size(m.small_size),
                        )
                        .wrap(),
                    ),
                );
                if Button::new("Edit identity")
                    .size(Size::Sm)
                    .show(ui)
                    .clicked()
                {
                    actions.push(Action::IdentitySettings);
                }
            });
            ui.add_space(theme::XS);
        }
        if let Some(receipt) = &receipt {
            if commit_receipt(ui, receipt) {
                actions.push(Action::UndoLast {
                    repo: tab_path.clone(),
                    id: receipt.undo,
                });
            }
            return;
        }
        let label = fitting_label(ui, &labels, ui.available_width());
        let mut commit = Button::new(label)
            .primary()
            .full_width()
            .enabled(can)
            .shortcut(Command::Commit);
        // A tick on a button that waits would say it is done.
        if can {
            commit = commit.icon(icon::CHECK);
        }
        if let Some(tip) = &tip {
            commit = commit.tooltip(tip.as_str());
        }
        if let Some(reason) = blocker {
            commit = commit.disabled_reason(reason);
        }
        let commit = commit.show(ui);
        if let Some(full) = labels.first().filter(|full| full.as_str() != label) {
            commit
                .ctx
                .accesskit_node_builder(commit.id, |node| node.set_label(full.as_str()));
        }
        if commit_detail::say_unavailable(commit, blocker.unwrap_or_default()).clicked() && can {
            actions.push(Action::Commit);
        }
    };
    ui.spacing_mut().item_spacing.y = theme::SM;
    let margin = match place {
        ComposerPlace::Pinned { margin } => margin,
        ComposerPlace::Alone => {
            ui.add_space(FOCUS_ROOM);
            composer_fields(ui, tab, actions);
            footer(ui, actions);
            return;
        }
        ComposerPlace::InPage => {
            // A panel or a scroll area of its own would paint and take clicks past the page's edge.
            let area = ui.available_rect_before_wrap();
            paint::seam_h(ui.painter(), area.x_range(), area.min.y, s.border);
            ui.add_space(theme::MD);
            composer_fields(ui, tab, actions);
            footer(ui, actions);
            return;
        }
    };
    let column = ui.max_rect().height();
    // The button and the identity warning sit at the bottom; the fields take the rest, so a
    // warning that wraps never pushes the button out of the panel. The footer reserves its height
    // first and is drawn after the fields so Tab moves Subject -> Body -> Amend -> Commit.
    let footer_id = ui.id().with("commit-footer-height");
    let default_footer = if warning.is_some() {
        m.control + IDENTITY_NOTICE_HEIGHT
    } else {
        m.control
    };
    let footer_height = ui
        .ctx()
        .data(|d| d.get_temp::<f32>(footer_id))
        .unwrap_or(default_footer);
    let footer_rect = egui::Panel::bottom("commit-footer")
        .exact_size(footer_height + theme::SM)
        // Apart from the fields, also when they scroll right down to it.
        .frame(egui::Frame::new().inner_margin(egui::Margin {
            top: crate::ui::points_i8(theme::SM),
            ..egui::Margin::ZERO
        }))
        .show_separator_line(false)
        .show(ui, |ui| ui.max_rect())
        .inner;
    let fields = egui::ScrollArea::vertical()
        .id_salt("commit-fields")
        .min_scrolled_height(0.0)
        .auto_shrink([false, false])
        .show(ui, |ui| {
            // The scroll area clips at its top edge, where the subject's focus ring reaches past
            // the field.
            ui.add_space(FOCUS_ROOM);
            composer_fields(ui, tab, actions);
            crate::ui::kit::surface::reveal_focus(ui);
        });
    #[cfg(test)]
    ui.data_mut(|d| {
        let over = fields.content_size.y - fields.inner_rect.height();
        d.insert_temp(egui::Id::new("commit-fields-over"), over);
    });
    // What everything takes with nothing scrolled away: the panel's height from now on.
    let over = fields.content_size.y - fields.inner_rect.height();
    let needed = column + 2.0 * margin + over;
    if ui
        .data(|d| d.get_temp::<f32>(composer_height_id()))
        .is_none_or(|known| (known - needed).abs() > 0.5)
    {
        ui.data_mut(|d| d.insert_temp(composer_height_id(), needed));
        ui.ctx()
            .request_discard("the commit composer changed height");
    }
    let mut footer_ui = ui.new_child(
        UiBuilder::new()
            .id_salt("commit-footer-content")
            .max_rect(footer_rect)
            .layout(Layout::top_down(Align::Min)),
    );
    footer_ui.set_clip_rect(footer_rect.intersect(ui.clip_rect()));
    let used = footer_ui
        .vertical(|ui| footer(ui, actions))
        .response
        .rect
        .height();
    if (used - footer_height).abs() > 0.5 {
        ui.ctx().data_mut(|d| d.insert_temp(footer_id, used));
        ui.ctx().request_discard("commit footer changed height");
    }
}

/// The commit button's label: the full one first, then shorter ones for a column too narrow for
/// it.
fn commit_labels(
    ctx: &egui::Context,
    snap: &canopy_core::RepoSnapshot,
    amend: bool,
) -> Vec<String> {
    let staged = snap.status.staged.len();
    if snap.state == canopy_core::RepoState::Merge {
        vec!["Commit merge".to_owned()]
    } else if amend {
        let which = snap
            .head
            .oid
            .map_or_else(|| "last commit".to_owned(), canopy_core::short_id);
        vec![format!("Amend {which}"), "Amend".to_owned()]
    } else if staged > 0 {
        let files = format!(
            "{} file{}",
            crate::number_format::count_in(ctx, staged),
            if staged == 1 { "" } else { "s" }
        );
        vec![
            format!("Commit {files} to {}", head_name(&snap.head)),
            format!("Commit {files}"),
            "Commit".to_owned(),
        ]
    } else if snap.status.conflicted.is_empty() {
        vec!["Stage files first".to_owned(), "Stage files".to_owned()]
    } else {
        vec![
            "Resolve conflicts first".to_owned(),
            "Resolve conflicts".to_owned(),
        ]
    }
}

/// The commit button for the moment after a commit: a tick drawn on green with the new commit's ID,
/// and Undo beside it while the commit can be undone; whether that was clicked. The green fades in
/// and out; with reduced motion it only shows.
fn commit_receipt(ui: &mut Ui, receipt: &Receipt) -> bool {
    const FADE_IN: f32 = 0.12;
    const FADE_OUT: f32 = 0.18;
    let Receipt {
        id, since, hold, ..
    } = receipt;
    let (since, hold) = (*since, *hold);
    let now = ui.input(|i| i.time);
    let light = if motion::reduced() {
        1.0
    } else {
        (since / FADE_IN)
            .min((hold - since) / FADE_OUT)
            .clamp(0.0, 1.0)
    };
    let done = |ui: &mut Ui| {
        let p = palette(ui.ctx());
        let m = theme::metrics();
        // The green a branch's pill would have, under the tick: a wash of green over the grey button
        // was a dull grey itself.
        let (green, _, ink) = p.pill(p.success, false);
        let row = ui.available_rect_before_wrap();
        let place =
            egui::Align2::LEFT_CENTER.align_size_within_rect(vec2(row.width(), m.control), row);
        ui.painter().rect_filled(
            place,
            CornerRadius::same(m.radius),
            p.s().raised.top.lerp_to_gamma(green, light),
        );
        Button::new(RichText::new(format!("Committed {id}")).color(ink))
            .ghost()
            .icon(icon::CHECK)
            .operation(Operation::Succeeded {
                at: now - f64::from(since),
            })
            .full_width()
            .id_salt("commit-receipt")
            .show(ui);
    };
    let mut undo = false;
    let size = vec2(ui.available_width(), theme::metrics().control);
    ui.allocate_ui_with_layout(size, Layout::right_to_left(Align::Center), |ui| {
        ui.spacing_mut().item_spacing.x = theme::SM;
        if receipt.undo.is_some() {
            undo = Button::new("Undo…")
                .secondary()
                .icon(icon::ARROW_COUNTER_CLOCKWISE)
                .tooltip("Undo this commit; its changes stay staged")
                .id_salt("commit-receipt-undo")
                .show(ui)
                .clicked();
        }
        done(ui);
    });
    // Drawn again while something moves, then only for the fade at the end.
    let still = if since < motion::OUTCOME_HOLD {
        0.0
    } else {
        (hold - since - FADE_OUT).max(0.0)
    };
    ui.ctx()
        .request_repaint_after(std::time::Duration::from_secs_f32(still));
    undo
}

/// The commit button's label for a column `room` points wide: the first of `labels` that fits,
/// else the last, so the button never cuts its text at a large zoom.
fn fitting_label<'a>(ui: &Ui, labels: &'a [String], room: f32) -> &'a str {
    let m = theme::metrics();
    let width = |text: &str, font: FontId| {
        ui.painter()
            .layout_no_wrap(text.to_owned(), font, egui::Color32::PLACEHOLDER)
            .size()
            .x
    };
    let font = FontId::new(m.body_size, theme::medium());
    let frame =
        2.0 * m.button_pad_x + width(icon::CHECK, FontId::proportional(m.icon_md)) + m.button_gap;
    labels
        .iter()
        .find(|l| frame + width(l, font.clone()) <= room)
        .or_else(|| labels.last())
        .map_or("", String::as_str)
}

fn composer_fields(ui: &mut Ui, tab: &mut RepoTab, actions: &mut Vec<Action>) {
    let summary = TextField::new(&mut tab.commit_summary)
        .placeholder("Subject")
        .name("Commit subject")
        .counter(true)
        .tooltip("Keep the subject under 50 characters; 72 at most.")
        .id_salt("commit-summary")
        .show(ui);
    if tab.focus_summary {
        summary.request_focus();
        tab.focus_summary = false;
    }
    let rows = if ui.ctx().content_rect().height() < 600.0 {
        2..=6
    } else {
        3..=12
    };
    let body = TextArea::new(&mut tab.commit_body)
        .placeholder("Body")
        .name("Commit body")
        .rows(rows)
        .guide(72)
        .id_salt("commit-body")
        .show(ui);
    // A single-line field lets go of focus on Enter; pass it on rather than drop it, or the next
    // keys run as bare shortcuts. Ctrl+Enter is the commit chord and stays out of it.
    if summary.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter) && !i.modifiers.command)
    {
        body.response.request_focus();
    }
    if std::mem::take(&mut tab.blur_composer) {
        ui.memory_mut(|m| {
            m.surrender_focus(summary.id);
            m.surrender_focus(body.response.id);
        });
    }
    let hints = message_hints(tab);
    if !hints.is_empty() {
        let p = palette(ui.ctx());
        let m = theme::metrics();
        for hint in &hints {
            commit_detail::without_icons(
                ui.add(
                    egui::Label::new(
                        RichText::new(format!("{}  {hint}", icon::WARNING))
                            .color(p.warning)
                            .size(m.small_size),
                    )
                    .wrap(),
                ),
            );
        }
    }
    let was = tab.amend;
    let clean = tab
        .snap
        .as_ref()
        .is_some_and(|snap| snap.state == canopy_core::RepoState::Clean);
    Checkbox::new(&mut tab.amend, "Amend last commit")
        .enabled(clean)
        .tooltip("Replace the last commit with the staged changes and this message")
        .disabled_reason("Finish or abort the operation in progress first")
        .show(ui);
    if tab.amend && !was && tab.message_is_unwritten() {
        actions.push(Action::PrefillAmend);
    } else if was && !tab.amend {
        tab.restore_message();
    }
}

/// Why the commit button is disabled, when its label does not already say ("Stage files
/// first" is its own reason).
#[expect(
    clippy::fn_params_excessive_bools,
    reason = "each flag is a separate reason the button can be disabled"
)]
fn commit_blocker(
    conflicted: bool,
    running: bool,
    has_content: bool,
    summary_empty: bool,
) -> Option<&'static str> {
    if conflicted {
        Some("Resolve the conflicts to commit")
    } else if running {
        Some("Another operation is still running")
    } else if has_content && summary_empty {
        Some("Write a subject to commit")
    } else {
        None
    }
}

/// The line above the commit button when Git's identity needs attention.
fn identity_notice(identity: Option<&Identity>, read_failed: bool) -> Option<&'static str> {
    identity
        .and_then(Identity::warning)
        .or(read_failed.then_some("Could not read Git identity."))
}

#[cfg(test)]
mod tests {
    use canopy_core::identity::{Field, Person, Source};

    use super::*;

    fn identity(name: &str, email: &str, source: Option<&Source>, usable: bool) -> Identity {
        let field = |value: &str| Field {
            value: value.into(),
            source: source.cloned(),
        };
        let person = Person {
            name: field(name),
            email: field(email),
            usable,
        };
        Identity {
            author: person.clone(),
            committer: person,
        }
    }

    fn discard_all_of(files: &[FileEntry], delete_untracked: bool) -> Action {
        discard_all(
            crate::number_format::NumberFormat::default(),
            files,
            delete_untracked,
        )
    }

    /// Mop-up D24: the titles ask a question naming what goes, the answers are verb + object.
    #[test]
    fn discarding_asks_about_the_files_by_name() {
        let confirm_of = |a: Action| match a {
            Action::Confirm { title, confirm, .. } => (title, confirm),
            other => panic!("not a confirmation: {other:?}"),
        };
        assert_eq!(
            confirm_of(discard_one(&entry("src/main.rs"), false)),
            (
                "Discard changes to src/main.rs?".to_owned(),
                "Discard changes".to_owned()
            )
        );
        assert_eq!(
            confirm_of(discard_all_of(&[entry("a"), entry("b")], false)),
            (
                "Discard changes to all 2 files?".to_owned(),
                "Discard all changes".to_owned()
            )
        );
        assert_eq!(
            confirm_of(discard_all_of(&[entry("a")], false)).0,
            "Discard changes to 1 file?"
        );
    }

    /// Git has no copy of an untracked file: the question says the file itself goes.
    #[test]
    fn discarding_an_untracked_file_says_it_is_deleted() {
        let mut new = entry("notes.txt");
        new.kind = canopy_core::ChangeKind::Untracked;
        let Action::Confirm {
            title,
            body,
            confirm,
            danger,
            ..
        } = discard_one(&new, false)
        else {
            panic!("not a confirmation");
        };
        assert_eq!(title, "Delete notes.txt?");
        assert_eq!(confirm, "Delete file");
        assert!(body.contains("deletes it") && danger, "{body}");
    }

    /// Unstaging what a merge staged changes its commit, so it is asked about first.
    #[test]
    fn unstaging_everything_asks_while_an_operation_is_in_progress() {
        let dir = tempfile::tempdir().expect("temporary tab");
        let mut tab = RepoTab::new(
            dir.path().into(),
            &egui::Context::default(),
            100,
            crate::settings::DiffPrefs::default(),
        );
        let mut snap = unstaged_snapshot();
        tab.snap = Some(std::sync::Arc::new(snap.clone()));
        assert!(matches!(unstage_all(&tab), Action::Op(Op::UnstageAll)));
        snap.state = canopy_core::RepoState::Bisect;
        tab.snap = Some(std::sync::Arc::new(snap.clone()));
        assert!(matches!(unstage_all(&tab), Action::Op(Op::UnstageAll)));
        snap.state = canopy_core::RepoState::Merge;
        tab.snap = Some(std::sync::Arc::new(snap));
        assert!(matches!(
            unstage_all(&tab),
            Action::Confirm {
                op: Op::UnstageAll,
                ..
            }
        ));
    }

    /// #185: discarding a submodule says what goes (tracked changes inside, the commit it moved
    /// to) and what stays (untracked files inside), alone or among other files.
    #[test]
    fn discarding_a_submodule_says_its_untracked_files_stay() {
        let body_of = |a: Action| match a {
            Action::Confirm { body, .. } => body,
            other => panic!("not a confirmation: {other:?}"),
        };
        let mut sub = entry("deps/lib");
        sub.old_mode = Some(0o160_000);
        sub.new_mode = Some(0o160_000);
        assert!(sub.is_submodule());
        assert_eq!(body_of(discard_one(&sub, false)), submodule_discard(false));
        assert!(body_of(discard_one(&sub, true)).contains("untracked files are deleted"));
        assert!(
            body_of(discard_all_of(&[entry("a"), sub.clone()], true))
                .contains("untracked files included, inside submodules too")
        );
        assert!(
            body_of(discard_all_of(&[entry("a"), sub], false))
                .contains("untracked files inside them stay")
        );
        assert!(!body_of(discard_one(&entry("a"), true)).contains("submodule"));
        assert!(!body_of(discard_all_of(&[entry("a")], true)).contains("Submodules"));
    }

    fn entry(path: &str) -> FileEntry {
        FileEntry {
            path: path.into(),
            old_path: None,
            kind: canopy_core::ChangeKind::Modified,
            additions: 1,
            deletions: 0,
            lfs: false,
            old_mode: None,
            new_mode: None,
        }
    }

    /// A tree with one unstaged file, so the composer is not in its quiet clean-tree form.
    fn unstaged_snapshot() -> canopy_core::RepoSnapshot {
        let mut snap = canopy_core::RepoSnapshot::default();
        snap.status.unstaged = vec![entry("src/main.rs")];
        snap
    }

    /// KP-F7: the file lists are resized with the kit's split handle. A width kept from an
    /// earlier run is the one shown, the handle sits on the lists' edge, moves from the keyboard
    /// and keeps the new width in the panel's persisted state.
    #[test]
    fn the_list_split_handle_keeps_a_saved_width_and_resizes_from_the_keyboard() {
        let ctx = egui::Context::default();
        crate::ui::fonts::install(&ctx);
        theme::apply(&ctx, theme::ThemeId::Midnight, theme::Appearance::STILL);
        let dir = tempfile::tempdir().expect("temporary tab");
        let mut tab = RepoTab::new(
            dir.path().into(),
            &ctx,
            100,
            crate::settings::DiffPrefs::default(),
        );
        tab.snap = Some(std::sync::Arc::new(unstaged_snapshot()));
        let panel = egui::Id::new(LIST_PANEL);
        // Saved by an earlier run: 300 points wide.
        ctx.data_mut(|d| {
            d.insert_persisted(
                panel,
                egui::containers::panel::PanelState {
                    outer_rect: Rect::from_min_size(egui::Pos2::ZERO, vec2(300.0, 600.0)),
                },
            );
        });
        let mut t = 0.0;
        let mut frame = |events: Vec<egui::Event>, tab: &mut RepoTab| {
            t += 0.05;
            let mut shown = None;
            let mut output = ctx.run_ui(
                egui::RawInput {
                    screen_rect: Some(Rect::from_min_size(egui::Pos2::ZERO, vec2(1200.0, 700.0))),
                    time: Some(t),
                    events,
                    ..Default::default()
                },
                |ui| {
                    shown = show(ui, tab, &mut Vec::new())
                        .map(|(list, handle)| (list, ui.ctx().read_response(handle)));
                },
            );
            output.textures_delta.clear();
            shown.expect("the lists are shown")
        };
        let (list, handle) = frame(Vec::new(), &mut tab);
        assert!((list.width() - 300.0).abs() < 1.0, "{list:?}");
        let handle = handle.expect("the handle is shown");
        assert!((handle.rect.center().x - list.right()).abs() < 1.0);

        ctx.memory_mut(|m| m.request_focus(handle.id));
        let right = vec![egui::Event::Key {
            key: egui::Key::ArrowRight,
            physical_key: None,
            pressed: true,
            repeat: false,
            modifiers: egui::Modifiers::NONE,
        }];
        frame(right, &mut tab);
        let (list, _) = frame(Vec::new(), &mut tab);
        let wanted = 300.0 + split::KEY_STEP;
        assert!((list.width() - wanted).abs() < 1.0, "{list:?}");
        let saved = egui::containers::panel::PanelState::load(&ctx, panel).expect("saved");
        assert!((saved.size().x - wanted).abs() < 1.0, "{saved:?}");
    }

    #[test]
    fn empty_sections_are_left_out_while_another_has_content() {
        let mut st = canopy_core::WorkingStatus::default();
        assert_eq!(
            visible_lists(&st),
            (false, true, false),
            "nothing: one empty list stays"
        );
        st.unstaged = vec![entry("a")];
        assert_eq!(
            visible_lists(&st),
            (false, true, true),
            "unstaged only: staged says so"
        );
        st.staged = vec![entry("b")];
        assert_eq!(visible_lists(&st), (false, true, true));
        st.unstaged.clear();
        assert_eq!(
            visible_lists(&st),
            (false, false, true),
            "staged only: no Unstaged 0"
        );
        st.conflicted = vec![entry("c")];
        st.staged.clear();
        assert_eq!(
            visible_lists(&st),
            (true, false, false),
            "a conflict hides the empties"
        );
    }

    /// Frames of `show` at 960x600 with the pointer at `pointer`; returns every painted text.
    fn painted_texts(
        ctx: &egui::Context,
        tab: &mut RepoTab,
        pointer: Option<egui::Pos2>,
    ) -> Vec<(String, Rect)> {
        let mut texts = Vec::new();
        for _ in 0..3 {
            let events = pointer.map(egui::Event::PointerMoved).into_iter().collect();
            let mut output = ctx.run_ui(
                egui::RawInput {
                    screen_rect: Some(Rect::from_min_size(egui::Pos2::ZERO, vec2(960.0, 600.0))),
                    events,
                    ..Default::default()
                },
                |ui| {
                    show(ui, tab, &mut Vec::new());
                },
            );
            output.textures_delta.clear();
            texts = output
                .shapes
                .iter()
                .filter_map(|s| match &s.shape {
                    egui::Shape::Text(t) => {
                        Some((t.galley.text().to_owned(), t.visual_bounding_rect()))
                    }
                    _ => None,
                })
                .collect();
        }
        texts
    }

    #[test]
    fn every_row_offers_its_action_under_the_pointer() {
        let ctx = egui::Context::default();
        crate::ui::fonts::install(&ctx);
        theme::apply(&ctx, theme::ThemeId::Midnight, theme::Appearance::STILL);
        let dir = tempfile::tempdir().expect("temporary tab");
        let mut tab = RepoTab::new(
            dir.path().into(),
            &ctx,
            100,
            crate::settings::DiffPrefs::default(),
        );
        let mut snap = unstaged_snapshot();
        snap.status.unstaged.push(entry("src/lib.rs"));
        snap.status.staged = vec![entry("README.md")];
        tab.snap = Some(std::sync::Arc::new(snap));
        // The first unstaged row is selected by default and shows its action; the others
        // show theirs only under the pointer.
        let rest = painted_texts(&ctx, &mut tab, None);
        // Row actions only: the list headers' "Stage all" and "Unstage all" buttons draw the
        // same glyphs as their icons, after a label rather than a file name.
        let list_right = rest
            .iter()
            .filter(|(t, _)| t == "Stage all" || t == "Stage selected" || t == icon::PLUS_CIRCLE)
            .map(|(_, r)| r.max.x + theme::LG)
            .reduce(f32::max)
            .expect("painted list header");
        let shown = |texts: &[(String, Rect)], glyph: &str| {
            texts
                .iter()
                .filter(|(t, r)| {
                    t == glyph
                        && r.max.x <= list_right
                        && texts.iter().any(|(name, at)| {
                            name.contains('.')
                                && at.max.x < r.min.x
                                && (at.center().y - r.center().y).abs() < 4.0
                        })
                })
                .count()
        };
        assert_eq!(shown(&rest, icon::PLUS), 1, "only the selected row");
        assert_eq!(shown(&rest, icon::MINUS), 0);
        for (name, glyph) in [("lib.rs", icon::PLUS), ("README.md", icon::MINUS)] {
            let (_, at) = rest
                .iter()
                .find(|(t, _)| t == name)
                .expect("painted row name");
            let pointer = pos2(at.min.x + 20.0, at.center().y);
            let hovered = painted_texts(&ctx, &mut tab, Some(pointer));
            assert!(
                hovered
                    .iter()
                    .any(|(t, r)| t == glyph && (r.center().y - at.center().y).abs() < 4.0),
                "hovering {name} must show {glyph} on its row"
            );
            painted_texts(&ctx, &mut tab, Some(pos2(5.0, 595.0)));
        }
    }

    /// Frames of `show` at 960x600 with a click (press and release in one frame) at `at`;
    /// returns what the click asked for.
    fn click_at(ctx: &egui::Context, tab: &mut RepoTab, at: egui::Pos2) -> Vec<Action> {
        click_with(ctx, tab, at, egui::Modifiers::NONE)
    }

    /// [`click_at`] with `modifiers` held.
    fn click_with(
        ctx: &egui::Context,
        tab: &mut RepoTab,
        at: egui::Pos2,
        modifiers: egui::Modifiers,
    ) -> Vec<Action> {
        let mut actions = Vec::new();
        for events in [
            Vec::new(),
            vec![
                egui::Event::ModifiersChanged(modifiers),
                egui::Event::PointerMoved(at),
                egui::Event::PointerButton {
                    pos: at,
                    button: egui::PointerButton::Primary,
                    pressed: true,
                    modifiers,
                },
                egui::Event::PointerButton {
                    pos: at,
                    button: egui::PointerButton::Primary,
                    pressed: false,
                    modifiers,
                },
            ],
        ] {
            let mut output = ctx.run_ui(
                egui::RawInput {
                    screen_rect: Some(Rect::from_min_size(egui::Pos2::ZERO, vec2(960.0, 600.0))),
                    events,
                    ..Default::default()
                },
                |ui| {
                    show(ui, tab, &mut actions);
                },
            );
            output.textures_delta.clear();
        }
        actions
    }

    #[test]
    fn ctrl_and_shift_click_pick_several_unstaged_files_to_stage_together() {
        let ctx = egui::Context::default();
        crate::ui::fonts::install(&ctx);
        theme::apply(&ctx, theme::ThemeId::Midnight, theme::Appearance::STILL);
        let dir = tempfile::tempdir().expect("temporary tab");
        let mut tab = RepoTab::new(
            dir.path().into(),
            &ctx,
            100,
            crate::settings::DiffPrefs::default(),
        );
        let mut snap = canopy_core::RepoSnapshot::default();
        snap.status.unstaged = ["a.rs", "b.rs", "c.rs", "d.rs"].map(entry).to_vec();
        tab.snap = Some(std::sync::Arc::new(snap));
        let texts = painted_texts(&ctx, &mut tab, None);
        let row = |name: &str| {
            texts.iter().find(|(t, _)| t == name).map_or_else(
                || panic!("row {name}"),
                |(_, r)| pos2(r.min.x + 4.0, r.center().y),
            )
        };
        // The header's button for the picked files, painted as its label or, in a narrow column,
        // its icon.
        let picked_button = |tab: &mut RepoTab| {
            painted_texts(&ctx, tab, None)
                .into_iter()
                .find(|(t, _)| t == icon::PLUS_CIRCLE || t.ends_with(" files"))
                .map(|(_, r)| r.center())
        };
        let staged = |actions: &[Action]| {
            actions.iter().find_map(|a| match a {
                Action::Op(Op::Stage(paths)) => Some(paths.clone()),
                _ => None,
            })
        };
        assert!(
            picked_button(&mut tab).is_none(),
            "one file has no header button"
        );

        // a.rs is open; Ctrl-click adds d.rs to the selection.
        click_with(&ctx, &mut tab, row("d.rs"), egui::Modifiers::COMMAND);
        assert_eq!(tab.marked.iter().collect::<Vec<_>>(), ["d.rs"]);
        assert_eq!(
            tab.file.as_ref().map(|f| f.entry.path.as_str()),
            Some("a.rs"),
            "the open diff stays"
        );
        let button = picked_button(&mut tab).expect("Stage 2 files");
        let actions = click_at(&ctx, &mut tab, button);
        assert_eq!(staged(&actions), Some(vec!["a.rs".into(), "d.rs".into()]));

        // Ctrl-click again takes it out.
        click_with(&ctx, &mut tab, row("d.rs"), egui::Modifiers::COMMAND);
        assert!(tab.marked.is_empty());

        // Shift-click picks the range from the open file.
        click_with(&ctx, &mut tab, row("c.rs"), egui::Modifiers::SHIFT);
        let button = picked_button(&mut tab).expect("Stage 3 files");
        let actions = click_at(&ctx, &mut tab, button);
        assert_eq!(
            staged(&actions),
            Some(vec!["a.rs".into(), "b.rs".into(), "c.rs".into()])
        );

        // A plain click opens one file and drops the others.
        click_at(&ctx, &mut tab, row("b.rs"));
        assert!(tab.marked.is_empty());
        assert!(picked_button(&mut tab).is_none());

        // ...also when it is the file that is already open.
        click_with(&ctx, &mut tab, row("d.rs"), egui::Modifiers::COMMAND);
        assert_eq!(tab.marked.iter().collect::<Vec<_>>(), ["d.rs"]);
        click_at(&ctx, &mut tab, row("b.rs"));
        assert!(tab.marked.is_empty(), "{:?}", tab.marked);
    }

    #[test]
    fn a_picked_rows_stage_button_stages_every_picked_file() {
        let ctx = egui::Context::default();
        crate::ui::fonts::install(&ctx);
        theme::apply(&ctx, theme::ThemeId::Midnight, theme::Appearance::STILL);
        let dir = tempfile::tempdir().expect("temporary tab");
        let mut tab = RepoTab::new(
            dir.path().into(),
            &ctx,
            100,
            crate::settings::DiffPrefs::default(),
        );
        let mut snap = canopy_core::RepoSnapshot::default();
        snap.status.unstaged = ["a.rs", "b.rs", "c.rs"].map(entry).to_vec();
        tab.snap = Some(std::sync::Arc::new(snap));
        let texts = painted_texts(&ctx, &mut tab, None);
        let at = |name: &str| {
            texts
                .iter()
                .find(|(t, _)| t == name)
                .map_or_else(|| panic!("row {name}"), |(_, r)| *r)
        };
        let c = at("c.rs");
        click_with(
            &ctx,
            &mut tab,
            pos2(c.min.x + 4.0, c.center().y),
            egui::Modifiers::COMMAND,
        );
        // The row's own Stage button, revealed under the pointer at its right end.
        let hovered = painted_texts(&ctx, &mut tab, Some(c.center()));
        let plus = hovered
            .iter()
            .filter(|(t, r)| t == icon::PLUS && (r.center().y - c.center().y).abs() < 4.0)
            .map(|(_, r)| r.center())
            .next()
            .expect("the row's Stage button");
        let actions = click_at(&ctx, &mut tab, plus);
        assert!(
            actions.iter().any(|a| matches!(
                a,
                Action::Op(Op::Stage(paths)) if paths == &["a.rs".to_owned(), "c.rs".to_owned()]
            )),
            "{actions:?}"
        );
    }

    #[test]
    fn a_short_column_leaves_the_lists_room_for_every_section() {
        // 960x600: about 470 points of column, lists of 250 for three unstaged and one staged file.
        let (default, min, max) = pinned_composer_sizes(470.0, 250.0, 260.0);
        assert!(max <= 470.0 - 250.0, "the lists keep 250: {max}");
        assert!(min <= default && default <= max, "{min} {default} {max}");
        // Very many files: the lists keep their share and the composer stays usable.
        let (_, _, max) = pinned_composer_sizes(470.0, 5000.0, 260.0);
        assert!((PINNED_COMPOSER_MIN..=260.0).contains(&max), "{max}");
        // A tall window is unchanged: the composer takes its cap.
        let (default, min, max) = pinned_composer_sizes(970.0, 5000.0, 300.0);
        assert_eq!((min, max), (250.0, 300.0));
        assert!(default <= max);
    }

    fn oid(n: u8) -> canopy_core::Oid {
        canopy_core::Oid::from_bytes(&[n; 20]).expect("fixture oid")
    }

    #[test]
    fn the_commit_button_says_what_it_does_in_every_state() {
        use canopy_core::RepoState;
        let ctx = egui::Context::default();
        let label = |snap: &canopy_core::RepoSnapshot, amend: bool| {
            commit_labels(&ctx, snap, amend).remove(0)
        };
        let mut snap = canopy_core::RepoSnapshot::default();
        snap.head.branch = Some("main".into());
        snap.head.oid = Some(oid(0x12));
        assert_eq!(label(&snap, false), "Stage files first");
        assert_eq!(label(&snap, true), "Amend 1212121", "the commit, not main");

        snap.status.staged = vec![entry("a.rs")];
        assert_eq!(label(&snap, false), "Commit 1 file to main");
        snap.status.staged.push(entry("b.rs"));
        snap.head.branch = None;
        assert_eq!(label(&snap, false), "Commit 2 files to detached HEAD");

        snap.status.staged.clear();
        snap.status.conflicted = vec![entry("a.rs")];
        snap.state = RepoState::CherryPick;
        assert_eq!(label(&snap, false), "Resolve conflicts first");
        snap.state = RepoState::Merge;
        assert_eq!(label(&snap, false), "Commit merge");
    }

    #[test]
    fn a_clean_page_claims_a_commit_only_where_there_is_one() {
        let mut snap = canopy_core::RepoSnapshot::default();
        assert_eq!(clean_title(&snap), "Nothing to commit yet");
        snap.head.oid = Some(oid(1));
        assert_eq!(clean_title(&snap), "All committed");
        // Every conflict was resolved to what was already there.
        snap.state = canopy_core::RepoState::Merge;
        assert_eq!(clean_title(&snap), "No changed files");
    }

    /// Every text of the clean page for `snap`, and whether it is in the words of a primary
    /// button.
    fn clean_texts(snap: &canopy_core::RepoSnapshot) -> Vec<(String, bool)> {
        let ctx = crate::ui::kit::testkit::ctx();
        let mut tab = crate::app::test_tab(snap.clone());
        let p = palette(&ctx);
        let primary = p.tonal(p.accent, 0.0, 0.0).2;
        let mut found = Vec::new();
        for _ in 0..3 {
            let mut out = ctx.run_ui(
                egui::RawInput {
                    screen_rect: Some(Rect::from_min_size(egui::Pos2::ZERO, vec2(960.0, 600.0))),
                    ..Default::default()
                },
                |ui| clean_home(ui, &mut tab, snap, &mut Vec::new()),
            );
            out.textures_delta.clear();
            found = coloured_texts(&out.shapes, primary);
        }
        found
    }

    /// The texts in `shapes`, and whether each is drawn in `color`.
    fn coloured_texts(
        shapes: &[egui::epaint::ClippedShape],
        color: egui::Color32,
    ) -> Vec<(String, bool)> {
        shapes
            .iter()
            .filter_map(|c| match &c.shape {
                egui::Shape::Text(t) => {
                    let sections = &t.galley.job.sections;
                    let drawn = t.override_text_color == Some(color)
                        || sections.iter().any(|s| {
                            s.format.color == color
                                || (s.format.color == egui::Color32::PLACEHOLDER
                                    && t.fallback_color == color)
                        });
                    Some((t.galley.text().to_owned(), drawn))
                }
                _ => None,
            })
            .collect()
    }

    #[test]
    fn the_clean_page_offers_the_next_step_and_stays_quiet_without_one() {
        let branch = |upstream: Option<&str>, ahead| canopy_core::BranchInfo {
            name: "topic".into(),
            target: Some(oid(1)),
            is_head: true,
            upstream: upstream.map(str::to_owned),
            ahead,
            behind: 0,
            worktree: None,
        };
        let snap = |branch, there: Option<canopy_core::Oid>| {
            let mut snap = canopy_core::RepoSnapshot {
                branches: vec![branch],
                remotes: vec![canopy_core::RemoteInfo {
                    name: "origin".into(),
                    url: Some("https://example.invalid/r".into()),
                    default_branch: None,
                }],
                ..Default::default()
            };
            snap.head.branch = Some("topic".into());
            snap.head.oid = Some(oid(1));
            if there.is_some() {
                snap.remote_branches = vec![canopy_core::RemoteBranchInfo {
                    remote: "origin".into(),
                    branch: "topic".into(),
                    target: there,
                }];
            }
            snap
        };
        for (snap, body, button, primary) in [
            (
                snap(branch(Some("origin/topic"), 0), Some(oid(1))),
                "Up to date with origin/topic",
                "Fetch",
                false,
            ),
            (
                snap(branch(Some("origin/topic"), 2), Some(oid(2))),
                "2 commits to push to origin/topic",
                "Push",
                true,
            ),
            (
                snap(branch(None, 0), None),
                "Not published",
                "Publish",
                true,
            ),
            // The remote has it already: a push publishes nothing.
            (
                snap(branch(None, 0), Some(oid(1))),
                "Same as origin/topic",
                "Push",
                true,
            ),
        ] {
            let texts = clean_texts(&snap);
            for text in ["All committed", body] {
                assert!(texts.iter().any(|(t, _)| t == text), "{text}: {texts:?}");
            }
            assert!(
                texts.contains(&(button.to_owned(), primary)),
                "{button}: {texts:?}"
            );
        }
    }

    /// A conflicted file with a choice for every conflict waits to be saved; its row says so
    /// also while another file is open.
    #[test]
    fn a_row_says_when_its_conflicts_only_wait_to_be_saved() {
        let ctx = egui::Context::default();
        crate::ui::fonts::install(&ctx);
        theme::apply(&ctx, theme::ThemeId::Midnight, theme::Appearance::STILL);
        let mut tab = conflicted_tab(
            canopy_core::RepoState::Merge,
            canopy_core::ConflictKind::BothModified,
            Ok(CONFLICT),
        );
        let success = palette(&ctx).success;
        let row = |tab: &mut RepoTab| {
            let mut found = Vec::new();
            for _ in 0..3 {
                let mut out = ctx.run_ui(
                    egui::RawInput {
                        screen_rect: Some(Rect::from_min_size(
                            egui::Pos2::ZERO,
                            vec2(1200.0, 800.0),
                        )),
                        ..Default::default()
                    },
                    |ui| {
                        show(ui, tab, &mut Vec::new());
                    },
                );
                out.textures_delta.clear();
                found = coloured_texts(&out.shapes, success);
            }
            found
        };
        let waiting = row(&mut tab);
        assert!(waiting.iter().any(|(t, _)| t == "Resolve conflicts…"));
        tab.resolver
            .as_mut()
            .expect("a resolver")
            .choose(canopy_core::Choice::Ours);
        let ready = row(&mut tab);
        assert!(
            ready
                .iter()
                .any(|(t, green)| t == "Ready to save" && *green),
            "{ready:?}"
        );
        assert!(ready.iter().any(|(t, _)| t == "Current accepted"));

        let parked = tab.resolver.take().expect("a resolver");
        let path = parked.path.clone();
        tab.parked_resolvers.push(parked);
        assert!(
            tab.resolver_of(&path)
                .is_some_and(crate::tab::Resolver::is_ready)
        );
    }

    #[test]
    fn a_clean_tree_has_one_state_and_keyboard_amend() {
        let ctx = crate::ui::kit::testkit::ctx();
        ctx.enable_accesskit();
        let (worker, events, _) = crate::worker::Worker::detached();
        let mut tab = RepoTab::with_worker(
            "fixture".into(),
            100,
            crate::settings::DiffPrefs::default(),
            worker,
        );
        let mut snap = canopy_core::RepoSnapshot::default();
        snap.head.oid = Some(canopy_core::Oid::from_bytes(&[1; 20]).expect("head"));
        tab.snap = Some(std::sync::Arc::new(snap));
        let mut actions = Vec::new();
        let mut draw = |keys: Vec<egui::Event>| {
            let mut out = ctx.run_ui(
                egui::RawInput {
                    screen_rect: Some(Rect::from_min_size(egui::Pos2::ZERO, vec2(960.0, 400.0))),
                    events: keys,
                    ..Default::default()
                },
                |ui| {
                    let split = show(ui, &mut tab, &mut actions);
                    assert!(
                        split.is_none(),
                        "a clean tree has no empty file-list column"
                    );
                },
            );
            out.textures_delta.clear();
            let text = out
                .shapes
                .iter()
                .filter_map(|shape| match &shape.shape {
                    egui::Shape::Text(text) => Some(text.galley.text().to_owned()),
                    _ => None,
                })
                .collect::<Vec<_>>();
            (
                out.platform_output
                    .accesskit_update
                    .expect("accessible tree"),
                text,
            )
        };
        let (mut update, mut text) = draw(Vec::new());
        for _ in 0..3 {
            (update, text) = draw(Vec::new());
        }
        assert!(text.iter().any(|text| text == "All committed"), "{text:?}");
        assert!(
            !update
                .nodes
                .iter()
                .any(|(_, n)| n.label() == Some("Commit subject"))
        );
        let amend = update
            .nodes
            .iter()
            .filter(|(_, n)| n.label() == Some("Amend last commit"))
            .collect::<Vec<_>>();
        assert_eq!(amend.len(), 1);
        assert_eq!(amend[0].1.role(), egui::accesskit::Role::Button);
        let mut reached = false;
        for _ in 0..10 {
            let (update, _) = draw(crate::ui::kit::testkit::key(egui::Key::Tab));
            if update
                .nodes
                .iter()
                .any(|(id, n)| *id == update.focus && n.label() == Some("Amend last commit"))
            {
                draw(crate::ui::kit::testkit::key(egui::Key::Enter));
                reached = true;
                break;
            }
        }
        assert!(reached, "amend is keyboard reachable");
        assert!(tab.amend);
        assert!(actions.iter().any(|a| matches!(a, Action::PrefillAmend)));
        events
            .send(crate::worker::Event::HeadMessage(
                "Last message\n\nLast description".into(),
            ))
            .expect("message");
        tab.poll(&[]);
        assert_eq!(tab.commit_summary, "Last message");
        assert_eq!(tab.commit_body, "Last description");
        let nodes = crate::ui::kit::testkit::spoken(&ctx, |ui| {
            show(ui, &mut tab, &mut actions);
        });
        assert!(
            nodes
                .iter()
                .any(|n| n.label.as_deref() == Some("Commit subject"))
        );
    }

    #[test]
    fn number_format_applies_to_changes_folder_totals() {
        let ctx = crate::ui::kit::testkit::ctx();
        crate::number_format::set_for_frame(&ctx, crate::number_format::NumberFormat::Dot);
        let directories = [canopy_core::UntrackedDir {
            path: "generated".into(),
            files: 1_234,
            repository: false,
            contains_repository: false,
        }];
        let nodes = crate::ui::kit::testkit::spoken(&ctx, |ui| {
            egui::CentralPanel::default().show(ui, |ui| {
                untracked_folders(ui, &directories, &mut Vec::new());
            });
        });
        assert!(
            nodes
                .iter()
                .any(|node| node.label.as_deref()
                    == Some("generated, untracked folder, 1.234 files")),
            "{nodes:?}"
        );
    }

    #[test]
    fn clean_tree_actions_announce_why_they_are_unavailable() {
        use crate::ui::kit::testkit::{ctx, spoken};

        let ctx = ctx();
        let (worker, _, _) = crate::worker::Worker::detached();
        let mut tab = RepoTab::with_worker(
            "fixture".into(),
            100,
            crate::settings::DiffPrefs::default(),
            worker,
        );
        tab.running = Some("Fetching".into());
        let mut snap = canopy_core::RepoSnapshot::default();
        snap.head.oid = Some(oid(1));
        let nodes = spoken(&ctx, |ui| clean_home(ui, &mut tab, &snap, &mut Vec::new()));
        assert!(
            nodes.iter().any(|node| {
                node.role == egui::accesskit::Role::Group
                    && node.label.as_deref()
                        == Some("Wait for the current Git operation to finish.")
            }),
            "{nodes:?}"
        );
        assert!(
            nodes.iter().any(|node| {
                node.disabled
                    && node
                        .label
                        .as_deref()
                        .is_some_and(|name| name.starts_with("Publish…"))
            }),
            "{nodes:?}"
        );
    }

    #[test]
    fn clean_branches_offer_the_next_sync_action() {
        for (ahead, behind, expected) in [
            (0, 0, "Fetch"),
            (2, 0, "Push"),
            (0, 2, "Pull"),
            (2, 2, "Pull"),
        ] {
            let ctx = crate::ui::kit::testkit::ctx();
            ctx.enable_accesskit();
            let (worker, _, _) = crate::worker::Worker::detached();
            let mut tab = RepoTab::with_worker(
                "fixture".into(),
                100,
                crate::settings::DiffPrefs::default(),
                worker,
            );
            let mut snap = canopy_core::RepoSnapshot::default();
            snap.head.branch = Some("main".into());
            snap.branches.push(canopy_core::BranchInfo {
                name: "main".into(),
                target: None,
                is_head: true,
                upstream: Some("origin/main".into()),
                ahead,
                behind,
                worktree: None,
            });
            snap.remotes.push(canopy_core::RemoteInfo {
                name: "origin".into(),
                url: None,
                default_branch: Some("main".into()),
            });
            tab.snap = Some(std::sync::Arc::new(snap));
            let mut actions = Vec::new();
            let mut reached = false;
            for _ in 0..10 {
                let mut out = ctx.run_ui(
                    egui::RawInput {
                        events: crate::ui::kit::testkit::key(egui::Key::Tab),
                        ..Default::default()
                    },
                    |ui| {
                        show(ui, &mut tab, &mut actions);
                    },
                );
                out.textures_delta.clear();
                let update = out.platform_output.accesskit_update.expect("tree");
                if update
                    .nodes
                    .iter()
                    .any(|(id, n)| *id == update.focus && n.label() == Some(expected))
                {
                    crate::ui::kit::testkit::frame(
                        &ctx,
                        crate::ui::kit::testkit::key(egui::Key::Enter),
                        |ui| {
                            show(ui, &mut tab, &mut actions);
                        },
                    );
                    reached = true;
                    break;
                }
            }
            assert!(
                reached,
                "{ahead}/{behind}: {expected} is keyboard reachable"
            );
            assert!(actions.iter().any(|a| matches!(
                (expected, a),
                ("Fetch", Action::Fetch) | ("Push", Action::Push) | ("Pull", Action::Pull)
            )));
        }
    }

    /// A repository without a commit has nothing to publish: its page says where files come from
    /// and opens that folder.
    #[test]
    fn an_empty_repository_points_to_its_folder() {
        use crate::ui::kit::testkit::{click, ctx, spoken};

        let ctx = ctx();
        let (worker, _, _) = crate::worker::Worker::detached();
        let prefs = crate::settings::DiffPrefs::default();
        let mut tab = RepoTab::with_worker("fixture".into(), 100, prefs, worker);
        let snap = canopy_core::RepoSnapshot::default();
        let mut actions = Vec::new();
        let mut open = None;
        for _ in 0..3 {
            let nodes = spoken(&ctx, |ui| clean_home(ui, &mut tab, &snap, &mut actions));
            let named = |name: &str| nodes.iter().find(|n| n.label.as_deref() == Some(name));
            assert!(named("Publish…").is_none(), "{nodes:?}");
            open = named("Open folder").and_then(|n| n.bounds);
        }
        let at = open.expect("the page's button").center();
        click(&ctx, at, |ui| clean_home(ui, &mut tab, &snap, &mut actions));
        assert!(
            matches!(actions.as_slice(), [Action::OpenPath(p)] if *p == tab.path),
            "{actions:?}"
        );
    }

    /// #464: a very small window shows the files, the diff or the commit form, one at a time. A
    /// file opens its diff, with the file's name on the switch's own row and room for at least
    /// five lines under it; a larger window has every part again, with the same file and draft.
    #[test]
    fn a_very_small_window_shows_one_part_at_a_time() {
        use crate::ui::kit::testkit::{ctx, press, release};

        let ctx = ctx();
        let mut tab = crate::app::test_tab(unstaged_snapshot());
        tab.commit_summary = "A draft".into();
        let small = vec2(450.0, 166.0);
        let file = "src/main.rs";
        ctx.enable_accesskit();
        // Clicks `at`, then lets the view settle; where each named part is, if it shows.
        let look = |tab: &mut RepoTab, size: egui::Vec2, at: Option<egui::Pos2>| {
            let mut frames = at.map_or_else(Vec::new, |at| vec![press(at), release(at)]);
            frames.extend([Vec::new(), Vec::new(), Vec::new()]);
            let mut tree = None;
            for events in frames {
                let input = egui::RawInput {
                    screen_rect: Some(Rect::from_min_size(egui::Pos2::ZERO, size)),
                    events,
                    ..Default::default()
                };
                let mut out = ctx.run_ui(input, |ui| {
                    show(ui, tab, &mut Vec::new());
                });
                out.textures_delta.clear();
                tree = out.platform_output.accesskit_update;
            }
            let nodes = tree.expect("an accessible tree").nodes;
            let at = |name: &str| {
                let is = |n: &&egui::accesskit::Node| n.label().or(n.value()) == Some(name);
                let bounds = nodes
                    .iter()
                    .map(|(_, n)| n)
                    .find(is)
                    .and_then(egui::accesskit::Node::bounds);
                bounds.map(|b| {
                    let point = |x, y| pos2(nectura_ui::to_f32(x), nectura_ui::to_f32(y));
                    Rect::from_min_max(point(b.x0, b.y0), point(b.x1, b.y1))
                })
            };
            [file, "Diff options", "Commit subject", "Diff", "Commit"].map(at)
        };
        let [row, diff, subject, ..] = look(&mut tab, small, None);
        assert!(diff.is_none() && subject.is_none(), "the files alone");
        let row = row.expect("the file's row").center();
        let [_, diff, subject, switch, commit] = look(&mut tab, small, Some(row));
        let (diff, switch) = (
            diff.expect("the diff's controls"),
            switch.expect("the switch"),
        );
        assert!(subject.is_none(), "the diff alone");
        assert!(
            (diff.center().y - switch.center().y).abs() < 2.0 && diff.bottom() <= 32.0,
            "one row for the switch and the file: {diff:?} {switch:?}"
        );
        assert!(tab.changes_layout.can_go_back());
        let commit = commit.expect("the commit form's tab").center();
        let [_, diff, subject, ..] = look(&mut tab, small, Some(commit));
        assert!(diff.is_none() && subject.is_some(), "the commit form alone");
        let [row, diff, subject, ..] = look(&mut tab, vec2(1200.0, 800.0), None);
        assert!(
            row.is_some() && diff.is_some() && subject.is_some(),
            "all of it"
        );
        assert_eq!(tab.commit_summary, "A draft");
        assert_eq!(tab.file.as_ref().map(|f| f.entry.path.as_str()), Some(file));
        assert!(!tab.changes_layout.can_go_back());
    }

    #[test]
    fn compact_clean_summary_keeps_publish_reachable_by_scrolling() {
        let ctx = egui::Context::default();
        crate::ui::fonts::install(&ctx);
        theme::apply(&ctx, theme::ThemeId::Midnight, theme::Appearance::STILL);
        let (worker, _, _) = crate::worker::Worker::detached();
        let mut tab = RepoTab::with_worker(
            "fixture".into(),
            100,
            crate::settings::DiffPrefs::default(),
            worker,
        );
        let mut snap = canopy_core::RepoSnapshot::default();
        snap.head.oid = Some(oid(1));
        let mut publish_visible = false;
        for frame in 0..40 {
            let mut events = vec![egui::Event::PointerMoved(pos2(180.0, 100.0))];
            if frame > 5 {
                events.push(egui::Event::MouseWheel {
                    unit: egui::MouseWheelUnit::Point,
                    delta: vec2(0.0, -30.0),
                    phase: egui::TouchPhase::Move,
                    modifiers: egui::Modifiers::default(),
                });
            }
            let mut output = ctx.run_ui(
                egui::RawInput {
                    screen_rect: Some(Rect::from_min_size(egui::Pos2::ZERO, vec2(360.0, 200.0))),
                    events,
                    ..Default::default()
                },
                |ui| {
                    egui::CentralPanel::default()
                        .frame(egui::Frame::NONE)
                        .show(ui, |ui| {
                            clean_home(ui, &mut tab, &snap, &mut Vec::new());
                        });
                },
            );
            output.textures_delta.clear();
            publish_visible |= output.shapes.iter().any(|shape| match &shape.shape {
                egui::Shape::Text(text) if text.galley.text() == "Publish…" => {
                    shape.clip_rect.contains_rect(text.visual_bounding_rect())
                }
                _ => false,
            });
        }
        assert!(
            publish_visible,
            "the clean-state primary action must remain reachable in a short pane"
        );
    }

    /// The commit fields' scroll bar is the kit's solid bar (a thin handle at 45% of the text
    /// colour), never egui's 8-point slab in the full text colour, which read as a black bar in
    /// Daylight beside a short composer.
    #[test]
    fn the_commit_fields_scroll_bar_is_a_thin_handle() {
        for id in [theme::ThemeId::Daylight, theme::ThemeId::Midnight] {
            let ctx = egui::Context::default();
            crate::ui::fonts::install(&ctx);
            theme::apply(&ctx, id, theme::Appearance::STILL);
            let text = palette(&ctx).text;
            let (worker, _, _) = crate::worker::Worker::detached();
            let mut tab = RepoTab::with_worker(
                std::path::PathBuf::from("fixture"),
                100,
                crate::settings::DiffPrefs::default(),
                worker,
            );
            tab.commit_summary = "Add metrics".into();
            tab.commit_body = "A body long enough to scroll.\n".repeat(30);
            let mut snap = unstaged_snapshot();
            snap.status.staged = vec![entry("src/lib.rs")];
            let mut handles = Vec::new();
            for _ in 0..3 {
                let mut out = ctx.run_ui(
                    egui::RawInput {
                        screen_rect: Some(Rect::from_min_size(
                            egui::Pos2::ZERO,
                            vec2(340.0, 260.0),
                        )),
                        ..Default::default()
                    },
                    |ui| {
                        egui::CentralPanel::default().show(ui, |ui| {
                            composer(
                                ui,
                                &mut tab,
                                &snap,
                                ComposerPlace::Pinned { margin: theme::MD },
                                &mut Vec::new(),
                            );
                        });
                    },
                );
                out.textures_delta.clear();
                handles = out
                    .shapes
                    .iter()
                    .filter_map(|c| match &c.shape {
                        egui::Shape::Rect(r)
                            if r.rect.height() > 20.0 && r.rect.width() <= 10.0 =>
                        {
                            Some((r.rect, r.fill))
                        }
                        _ => None,
                    })
                    .collect();
            }
            assert!(!handles.is_empty(), "{id:?}: the fields do not scroll");
            for (rect, fill) in handles {
                assert!(
                    rect.width() <= 4.5 && fill.a() < text.a(),
                    "{id:?}: a {}-point handle in {fill:?} (text {text:?})",
                    rect.width()
                );
            }
        }
    }

    #[test]
    fn the_composer_stays_at_the_bottom_of_the_column() {
        let ctx = egui::Context::default();
        crate::ui::fonts::install(&ctx);
        theme::apply(&ctx, theme::ThemeId::Midnight, theme::Appearance::STILL);
        let dir = tempfile::tempdir().expect("temporary tab");
        let mut tab = RepoTab::new(
            dir.path().into(),
            &ctx,
            100,
            crate::settings::DiffPrefs::default(),
        );
        let summary_y = |tab: &mut RepoTab| {
            let texts = painted_texts(&ctx, tab, None);
            let (_, at) = texts
                .iter()
                .find(|(t, _)| t == "Subject")
                .expect("painted summary hint");
            at.min.y
        };
        tab.snap = Some(std::sync::Arc::new(unstaged_snapshot()));
        let one = summary_y(&mut tab);
        assert!(
            one > 300.0,
            "one file: the composer is at the bottom: {one}"
        );

        let mut snap = unstaged_snapshot();
        snap.status.unstaged = (0..40).map(|i| entry(&format!("src/f{i}.rs"))).collect();
        tab.snap = Some(std::sync::Arc::new(snap));
        let forty = summary_y(&mut tab);
        assert!(
            (forty - one).abs() < 1.0,
            "forty files: the composer stays put: {forty} against {one}"
        );
    }

    /// A11Y-19: a Commit button that cannot commit yet is disabled for a screen reader too, and
    /// says so in its name (the Linux adapter reports every button as enabled); its reason is its
    /// description.
    #[test]
    fn a_commit_that_cannot_run_is_disabled_for_screen_readers() {
        let ctx = egui::Context::default();
        crate::ui::fonts::install(&ctx);
        theme::apply(&ctx, theme::ThemeId::Midnight, theme::Appearance::STILL);
        ctx.enable_accesskit();
        let (worker, _, _) = crate::worker::Worker::detached();
        let mut tab = RepoTab::with_worker(
            std::path::PathBuf::from("fixture"),
            100,
            crate::settings::DiffPrefs::default(),
            worker,
        );
        let mut snap = unstaged_snapshot();
        snap.status.staged = vec![entry("src/lib.rs")];
        snap.head.branch = Some("main".into());
        let mut commit = None;
        for _ in 0..3 {
            let mut out = ctx.run_ui(
                egui::RawInput {
                    screen_rect: Some(Rect::from_min_size(egui::Pos2::ZERO, vec2(420.0, 700.0))),
                    ..Default::default()
                },
                |ui| {
                    egui::CentralPanel::default().show(ui, |ui| {
                        composer(
                            ui,
                            &mut tab,
                            &snap,
                            ComposerPlace::Pinned { margin: theme::MD },
                            &mut Vec::new(),
                        );
                    });
                },
            );
            out.textures_delta.clear();
            commit = out.platform_output.accesskit_update.and_then(|u| {
                u.nodes
                    .into_iter()
                    .map(|(_, n)| n)
                    .find(|n| n.label().is_some_and(|l| l.starts_with("Commit 1 file")))
            });
        }
        let commit = commit.expect("the Commit button");
        assert!(commit.is_disabled(), "no summary yet: {commit:?}");
        assert_eq!(commit.label(), Some("Commit 1 file to main, unavailable"));
        assert_eq!(commit.description(), Some("Write a subject to commit"));
        assert!(
            !commit.supports_action(egui::accesskit::Action::Click),
            "{commit:?}"
        );
    }

    #[test]
    fn a_disabled_commit_button_says_why() {
        assert_eq!(
            commit_blocker(true, false, true, false),
            Some("Resolve the conflicts to commit")
        );
        assert_eq!(
            commit_blocker(false, true, true, false),
            Some("Another operation is still running")
        );
        assert_eq!(
            commit_blocker(false, false, true, true),
            Some("Write a subject to commit")
        );
        assert_eq!(
            commit_blocker(false, false, false, true),
            None,
            "the label asks for staged files"
        );
    }

    #[test]
    fn the_commit_panel_warns_only_when_the_identity_needs_attention() {
        let configured = Some(Source::Config {
            scope: "global".into(),
            origin: "file:/home/ada/.gitconfig".into(),
        });
        let good = identity("Ada Lovelace", "ada@example.com", configured.as_ref(), true);
        assert_eq!(identity_notice(Some(&good), false), None);
        assert_eq!(
            identity_notice(None, false),
            None,
            "still reading: no warning yet"
        );

        let placeholder = identity("t", "t@t", configured.as_ref(), true);
        assert_eq!(
            identity_notice(Some(&placeholder), false),
            Some("This identity looks like a placeholder.")
        );
        let guessed = identity("ada", "ada@host.example", Some(&Source::Guessed), true);
        assert_eq!(
            identity_notice(Some(&guessed), false),
            Some("Git guessed part of this identity from the computer.")
        );
        let unusable = identity("", "", None, false);
        assert_eq!(
            identity_notice(Some(&unusable), false),
            Some("Git cannot use this identity for a commit.")
        );
        assert_eq!(
            identity_notice(None, true),
            Some("Could not read Git identity.")
        );
    }

    /// #43: an untracked folder the status lists as one entry is on the list, named, with a
    /// Stage action; one with a repository in it is staged only after the question.
    #[test]
    fn collapsed_untracked_folders_are_listed_and_staged_after_a_question_when_they_hold_a_repository()
     {
        use canopy_core::UntrackedDir;
        let dir = |path: &str, files, repository, contains_repository| UntrackedDir {
            path: path.into(),
            files,
            repository,
            contains_repository,
        };
        let ctx = egui::Context::default();
        ctx.enable_accesskit();
        crate::ui::fonts::install(&ctx);
        theme::apply(&ctx, theme::ThemeId::Midnight, theme::Appearance::STILL);
        let folders = vec![
            dir("vendor/", 0, true, false),
            dir("build/", 120, false, false),
        ];
        let mut actions = Vec::new();
        let mut nodes = Vec::new();
        for _ in 0..3 {
            nodes = crate::ui::kit::testkit::spoken(&ctx, |ui| {
                egui::CentralPanel::default().show(ui, |ui| {
                    untracked_folders(ui, &folders, &mut actions);
                });
            });
        }
        let named = |what: &str| {
            nodes
                .iter()
                .any(|n| n.label.as_deref().is_some_and(|l| l.contains(what)))
        };
        assert!(named("vendor/, untracked folder, repository"));
        assert!(named("build/, untracked folder, 120 files"));
        assert!(actions.is_empty(), "listing stages nothing");

        assert!(matches!(
            stage_folder(&folders[0]),
            Action::Confirm { confirm, op: Op::Stage(p), .. }
                if confirm == "Stage anyway" && p == ["vendor/"]
        ));
        assert!(matches!(
            stage_folder(&dir("tools/", 3, false, true)),
            Action::Confirm { .. }
        ));
        assert!(matches!(
            stage_folder(&folders[1]),
            Action::Op(Op::Stage(p)) if p == ["build/"]
        ));
    }

    /// #63: every control the Changes view draws (the lists, their buttons and the commit
    /// composer) is named for a screen reader, and the composer's message is a text field.
    #[test]
    fn every_control_in_the_changes_view_has_a_name() {
        use egui::accesskit::Role;
        let ctx = egui::Context::default();
        ctx.enable_accesskit();
        crate::ui::fonts::install(&ctx);
        theme::apply(&ctx, theme::ThemeId::Midnight, theme::Appearance::STILL);
        let dir = tempfile::tempdir().expect("temporary tab");
        let mut tab = RepoTab::new(
            dir.path().into(),
            &ctx,
            100,
            crate::settings::DiffPrefs::default(),
        );
        tab.identity = Some(identity("Ada", "ada@example.com", None, true));
        let mut snap = unstaged_snapshot();
        snap.status.staged = vec![entry("README.md")];
        tab.snap = Some(std::sync::Arc::new(snap));
        let mut nodes = Vec::new();
        for _ in 0..3 {
            nodes = crate::ui::kit::testkit::spoken(&ctx, |ui| {
                egui::Panel::top("test-actions")
                    .exact_size(84.0)
                    .show(ui, |_| {});
                show(ui, &mut tab, &mut Vec::new());
            });
        }
        let controls = [
            Role::Button,
            Role::CheckBox,
            Role::ComboBox,
            Role::Link,
            Role::ListItem,
            Role::MenuItem,
            Role::RadioButton,
            Role::Splitter,
            Role::Switch,
            Role::Tab,
            Role::TextInput,
            Role::MultilineTextInput,
        ];
        let unnamed: Vec<_> = nodes
            .iter()
            .filter(|n| controls.contains(&n.role))
            .filter(|n| n.label.as_deref().is_none_or(|l| l.trim().is_empty()))
            .map(|n| format!("{:?} at {:?}", n.role, n.bounds))
            .collect();
        assert!(unnamed.is_empty(), "controls with no name: {unnamed:?}");
        assert!(
            nodes
                .iter()
                .any(|n| matches!(n.role, Role::TextInput | Role::MultilineTextInput)),
            "the commit message field is exposed as a text field"
        );
        assert!(
            nodes
                .iter()
                .any(|n| n.label.as_deref().is_some_and(|l| l.contains("main.rs"))),
            "the files are named"
        );
    }

    #[test]
    fn wrapped_identity_notice_does_not_overlap_commit_fields() {
        let ctx = egui::Context::default();
        crate::ui::fonts::install(&ctx);
        theme::apply(&ctx, theme::ThemeId::Midnight, theme::Appearance::STILL);
        let dir = tempfile::tempdir().expect("temporary tab");
        let mut tab = RepoTab::new(
            dir.path().into(),
            &ctx,
            100,
            crate::settings::DiffPrefs::default(),
        );
        // A very small window shows the form by itself (#464).
        tab.changes_layout.pane = ChangesPane::Commit;
        let unusable = identity("", "", None, false);
        let warning = unusable.warning().expect("identity warning");
        tab.identity = Some(unusable);
        tab.snap = Some(std::sync::Arc::new(unstaged_snapshot()));
        // The smallest window at 160% and at 200% zoom.
        let sizes = [vec2(562.5, 350.0), vec2(450.0, 280.0)];
        for size in sizes.into_iter().flat_map(|size| [size; 3]) {
            let mut output = ctx.run_ui(
                egui::RawInput {
                    screen_rect: Some(Rect::from_min_size(egui::Pos2::ZERO, size)),
                    ..Default::default()
                },
                |ui| {
                    egui::Panel::top("test-actions")
                        .exact_size(84.0)
                        .show(ui, |_| {});
                    egui::Panel::bottom("test-status")
                        .exact_size(26.0)
                        .show(ui, |_| {});
                    show(ui, &mut tab, &mut Vec::new());
                },
            );
            output.textures_delta.clear();
            let warning_rect = output.shapes.iter().find_map(|shape| {
                if let egui::Shape::Text(text) = &shape.shape
                    && text.galley.text().contains(warning)
                {
                    Some(text.visual_bounding_rect())
                } else {
                    None
                }
            });
            // At 200% the notice is further down the page: looked at while it scrolls by.
            let Some(warning_rect) = warning_rect else {
                let mut seen = false;
                scroll_through(&mut tab, size, 0.1, |texts| {
                    let notice = texts.iter().find(|(text, _)| text.contains(warning));
                    let subject = texts.iter().find(|(text, _)| text == "Subject");
                    seen |= notice.is_some();
                    if let (Some((_, notice)), Some((_, subject))) = (notice, subject) {
                        assert!(!notice.intersects(*subject), "{notice:?} {subject:?}");
                    }
                    None
                });
                assert!(seen, "the identity notice is reached at {size:?}");
                continue;
            };
            let summary = output
                .shapes
                .iter()
                .find_map(|shape| {
                    if let egui::Shape::Text(text) = &shape.shape
                        && text.galley.text() == "Subject"
                    {
                        Some(text.visual_bounding_rect().intersect(shape.clip_rect))
                    } else {
                        None
                    }
                })
                .expect("painted summary hint");
            assert!(
                !summary.is_positive() || !warning_rect.intersects(summary),
                "identity notice {warning_rect:?} overlaps painted summary {summary:?}",
            );
        }
    }

    /// The smallest window at 200% zoom and small tiles of a tiling window manager.
    const SMALL_PANES: [egui::Vec2; 4] = [
        vec2(450.0, 280.0),
        vec2(480.0, 520.0),
        vec2(562.5, 350.0),
        vec2(640.0, 520.0),
    ];

    /// No two texts of the Changes view cover each other in any of [`SMALL_PANES`], and each
    /// text painted in `whole` is not cut at the window's right edge.
    fn assert_texts_apart(tab: &mut RepoTab, whole: &[&str]) {
        for size in SMALL_PANES {
            let ctx = egui::Context::default();
            crate::ui::fonts::install(&ctx);
            theme::apply(&ctx, theme::ThemeId::Midnight, theme::Appearance::STILL);
            let mut texts: Vec<(String, Rect, Rect)> = Vec::new();
            for _ in 0..4 {
                let mut output = ctx.run_ui(
                    egui::RawInput {
                        screen_rect: Some(Rect::from_min_size(egui::Pos2::ZERO, size)),
                        ..Default::default()
                    },
                    |ui| {
                        egui::Panel::top("test-actions")
                            .exact_size(100.0)
                            .show(ui, |_| {});
                        egui::Panel::bottom("test-status")
                            .exact_size(26.0)
                            .show(ui, |_| {});
                        show(ui, tab, &mut Vec::new());
                    },
                );
                output.textures_delta.clear();
                texts = output
                    .shapes
                    .iter()
                    .flat_map(|shape| match &shape.shape {
                        egui::Shape::Text(text) => text
                            .galley
                            .rows
                            .iter()
                            .filter(|row| !row.text().trim().is_empty())
                            .map(|row| {
                                let mut whole = row.rect().translate(text.pos.to_vec2());
                                // A label that continues a line starts after what is there.
                                let indent = row.glyphs.first().map_or(0.0, |glyph| glyph.pos.x);
                                whole.min.x += indent;
                                (row.text(), whole, whole.intersect(shape.clip_rect))
                            })
                            .collect(),
                        _ => Vec::new(),
                    })
                    .filter(|(_, _, seen)| seen.is_positive())
                    .collect();
            }
            for (i, (text, _, seen)) in texts.iter().enumerate() {
                for (other, _, seen_other) in &texts[i + 1..] {
                    let both = seen.intersect(*seen_other);
                    assert!(
                        both.width() < 1.0 || both.height() < 1.0,
                        "{text:?} {seen:?} covers {other:?} {seen_other:?} at {size:?}"
                    );
                }
            }
            for (text, rect, _) in &texts {
                assert!(
                    !whole.contains(&text.as_str()) || rect.right() <= size.x,
                    "{text:?} {rect:?} is cut at {size:?}"
                );
            }
        }
    }

    #[test]
    fn a_missing_identity_covers_nothing_in_a_small_window() {
        let (worker, _, _) = crate::worker::Worker::detached();
        let mut tab = RepoTab::with_worker(
            "fixture".into(),
            100,
            crate::settings::DiffPrefs::default(),
            worker,
        );
        tab.identity = Some(identity("", "", None, false));
        let mut snap = unstaged_snapshot();
        snap.status.staged = vec![entry("src/lib.rs")];
        tab.snap = Some(std::sync::Arc::new(snap));
        assert_texts_apart(&mut tab, &["Commit", "Edit identity"]);
    }

    /// A tab with `kind` in src/retry.rs open in the resolver, during a merge or a rebase.
    fn conflicted_tab(
        state: canopy_core::RepoState,
        kind: canopy_core::ConflictKind,
        file: Result<&str, &str>,
    ) -> RepoTab {
        let (worker, _, _) = crate::worker::Worker::detached();
        let mut tab = RepoTab::with_worker(
            "fixture".into(),
            100,
            crate::settings::DiffPrefs::default(),
            worker,
        );
        let changed = entry("src/retry.rs");
        let mut snap = canopy_core::RepoSnapshot {
            state,
            ..Default::default()
        };
        snap.head.branch = Some("feature/a-long-branch-name".into());
        snap.status.conflicted = vec![changed.clone()];
        tab.snap = Some(std::sync::Arc::new(snap));
        tab.file = Some(FileSelection {
            source: DiffSource::Unstaged,
            entry: changed,
            conflicted: true,
        });
        let mut resolver = crate::tab::Resolver::new("src/retry.rs".into());
        resolver.reload(
            Some(kind),
            file.map(|text| std::sync::Arc::new(canopy_core::ConflictFile::parse(text)))
                .map_err(str::to_owned),
        );
        tab.resolver = Some(resolver);
        // A very small window shows the file's conflicts by themselves (#464).
        tab.changes_layout.pane = ChangesPane::Diff;
        tab
    }

    const CONFLICT: &str =
        "a\n<<<<<<< HEAD\nlet kept = 4;\n=======\nlet kept = 5;\n>>>>>>> topic\nb\n";

    /// Draws the view at `size` and scrolls to the end with the pointer `across` the width.
    /// `look` gets each frame's whole texts (not cut by the window or a pane) with their places,
    /// and returns what the pointer clicks before the next step; all actions come back.
    fn scroll_through(
        tab: &mut RepoTab,
        size: egui::Vec2,
        across: f32,
        mut look: impl FnMut(&[(String, Rect)]) -> Option<egui::Pos2>,
    ) -> Vec<Action> {
        const STEPS: usize = 100;
        // A longer step would be animated over the next frames.
        const STEP: f32 = 7.0;
        let ctx = egui::Context::default();
        crate::ui::fonts::install(&ctx);
        theme::apply(&ctx, theme::ThemeId::Midnight, theme::Appearance::STILL);
        let over = pos2(size.x * across, f32::midpoint(size.y, 74.0));
        let window = Rect::from_min_size(egui::Pos2::ZERO, size - vec2(0.0, 26.0));
        let mut actions = Vec::new();
        let mut draw = |events: Vec<egui::Event>| {
            let mut output = ctx.run_ui(
                egui::RawInput {
                    screen_rect: Some(Rect::from_min_size(egui::Pos2::ZERO, size)),
                    events,
                    ..Default::default()
                },
                |ui| {
                    egui::Panel::top("test-actions")
                        .exact_size(100.0)
                        .show(ui, |_| {});
                    egui::Panel::bottom("test-status")
                        .exact_size(26.0)
                        .show(ui, |_| {});
                    show(ui, tab, &mut actions);
                },
            );
            output.textures_delta.clear();
            output
                .shapes
                .iter()
                .filter_map(|shape| {
                    let egui::Shape::Text(text) = &shape.shape else {
                        return None;
                    };
                    let rect = text.galley.rect.translate(text.pos.to_vec2());
                    let seen = shape.clip_rect.intersect(window).expand(0.5);
                    seen.contains_rect(rect)
                        .then(|| (text.galley.text().to_owned(), rect))
                })
                .collect::<Vec<_>>()
        };
        for _ in 0..3 {
            draw(Vec::new());
        }
        for _ in 0..STEPS {
            let whole = draw(vec![
                egui::Event::PointerMoved(over),
                egui::Event::MouseWheel {
                    unit: egui::MouseWheelUnit::Point,
                    delta: vec2(0.0, -STEP),
                    phase: egui::TouchPhase::Move,
                    modifiers: egui::Modifiers::NONE,
                },
            ]);
            let Some(pos) = look(&whole) else { continue };
            draw(vec![egui::Event::PointerMoved(pos)]);
            for pressed in [true, false] {
                draw(vec![egui::Event::PointerButton {
                    pos,
                    button: egui::PointerButton::Primary,
                    pressed,
                    modifiers: egui::Modifiers::NONE,
                }]);
            }
        }
        actions
    }

    #[test]
    fn every_way_to_resolve_a_conflict_can_be_reached_in_a_small_window() {
        use canopy_core::{ConflictKind, RepoState};
        let lines: &[&str] = &[
            "Accept current",
            "Accept incoming",
            "Accept both",
            "Save as resolved",
        ];
        let sides: &[&str] = &["Keep current version", "Keep incoming version"];
        let deleted: &[&str] = &["Keep current version", "Delete the file"];
        let resolved: &[&str] = &["Mark resolved"];
        for state in [RepoState::Merge, RepoState::Rebase] {
            for (kind, file, buttons) in [
                (ConflictKind::BothModified, Ok(CONFLICT), lines),
                (ConflictKind::BothModified, Err("It is binary."), sides),
                (ConflictKind::DeletedByThem, Ok("a\n"), deleted),
                (ConflictKind::BothModified, Ok("a\n"), resolved),
            ] {
                for size in SMALL_PANES
                    .into_iter()
                    .chain([vec2(450.0, 300.0), vec2(480.0, 300.0)])
                {
                    let mut tab = conflicted_tab(state, kind, file);
                    let mut seen = std::collections::HashSet::new();
                    scroll_through(&mut tab, size, 0.8, |texts| {
                        seen.extend(texts.iter().map(|(text, _)| text.trim().to_owned()));
                        None
                    });
                    for button in buttons {
                        assert!(
                            seen.contains(*button),
                            "{button:?} cannot be reached at {size:?} during {state:?}: {seen:?}"
                        );
                    }
                }
            }
        }
    }

    /// Between the first resolution and the last, progress can be saved in a small window too.
    #[test]
    fn half_resolved_conflicts_can_be_saved_in_a_small_window() {
        for size in SMALL_PANES {
            let mut tab = conflicted_tab(
                canopy_core::RepoState::Merge,
                canopy_core::ConflictKind::BothModified,
                Ok(&CONFLICT.repeat(2)),
            );
            let resolver = tab.resolver.as_mut().expect("a resolver");
            resolver.choose(canopy_core::Choice::Ours);
            // From the top, not from the next conflict.
            resolver.reveal = false;
            let mut seen = std::collections::HashSet::new();
            scroll_through(&mut tab, size, 0.8, |texts| {
                seen.extend(texts.iter().map(|(text, _)| text.trim().to_owned()));
                None
            });
            for button in ["Save progress", "Save as resolved", "Undo all choices"] {
                assert!(seen.contains(button), "{button:?} at {size:?}: {seen:?}");
            }
            // Its icon alone where the header is narrow.
            assert!(
                seen.contains("Open in editor") || seen.contains(icon::ARROW_SQUARE_OUT),
                "Open in editor at {size:?}: {seen:?}"
            );
        }
    }

    /// However far the page is scrolled, the commit button takes no click outside the page.
    #[test]
    fn a_click_in_the_status_bar_never_commits() {
        let staged = || {
            let (worker, _, _) = crate::worker::Worker::detached();
            let mut tab = RepoTab::with_worker(
                "fixture".into(),
                100,
                crate::settings::DiffPrefs::default(),
                worker,
            );
            tab.identity = Some(identity("", "", None, false));
            tab.commit_summary = "Subject line".into();
            let mut snap = unstaged_snapshot();
            snap.status.staged = vec![entry("src/lib.rs")];
            tab.snap = Some(std::sync::Arc::new(snap));
            tab
        };
        let commits = |actions: &[Action]| actions.iter().any(|a| matches!(a, Action::Commit));
        for size in SMALL_PANES {
            for up in [6.0, 14.0, 22.0] {
                let actions =
                    scroll_through(&mut staged(), size, 0.1, |_| Some(pos2(60.0, size.y - up)));
                assert!(!commits(&actions), "{up} from the bottom at {size:?}");
            }
            let mut warned = false;
            let actions = scroll_through(&mut staged(), size, 0.1, |texts| {
                warned |= texts.iter().any(|(text, _)| text == "Edit identity");
                let button = texts.iter().rfind(|(text, _)| text.starts_with("Commit"));
                button.map(|(_, rect)| rect.center())
            });
            assert!(commits(&actions), "the button is reached at {size:?}");
            assert!(warned, "the identity notice is reached at {size:?}");
        }
    }

    #[test]
    fn a_merge_with_conflicts_covers_nothing_in_a_small_window() {
        let mut tab = conflicted_tab(
            canopy_core::RepoState::Merge,
            canopy_core::ConflictKind::BothModified,
            Ok(CONFLICT),
        );
        assert_texts_apart(
            &mut tab,
            &[
                "retry.rs",
                "Continue",
                "0 of 1 resolved",
                "Save as resolved",
                "Accept current",
                "Accept incoming",
                "Accept both",
            ],
        );
    }

    /// Every text the Changes view paints for `tab` in a window of `size`, after a few frames.
    fn composer_texts(ctx: &egui::Context, tab: &mut RepoTab, size: egui::Vec2) -> Vec<String> {
        let mut texts = Vec::new();
        for _ in 0..3 {
            let mut output = ctx.run_ui(
                egui::RawInput {
                    screen_rect: Some(Rect::from_min_size(egui::Pos2::ZERO, size)),
                    ..Default::default()
                },
                |ui| {
                    egui::Panel::top("test-actions")
                        .exact_size(84.0)
                        .show(ui, |_| {});
                    show(ui, tab, &mut Vec::new());
                },
            );
            output.textures_delta.clear();
            texts = output
                .shapes
                .iter()
                .filter_map(|shape| match &shape.shape {
                    egui::Shape::Text(text) => Some(text.galley.text().to_owned()),
                    _ => None,
                })
                .collect();
        }
        texts
    }

    /// Issue 92: a summary or description line that is too wide is reported under the fields
    /// while the setting is on, and the draft and the commit button are never touched.
    #[test]
    fn message_hints_follow_the_setting_and_leave_the_draft_alone() {
        let ctx = egui::Context::default();
        crate::ui::fonts::install(&ctx);
        theme::apply(&ctx, theme::ThemeId::Midnight, theme::Appearance::STILL);
        let (worker, _, _) = crate::worker::Worker::detached();
        let mut tab = RepoTab::with_worker(
            std::path::PathBuf::from("fixture"),
            100,
            crate::settings::DiffPrefs::default(),
            worker,
        );
        // A very small window shows the form by itself (#464).
        tab.changes_layout.pane = ChangesPane::Commit;
        let summary = "Rework the commit composer so that it reports every long line it finds";
        let summary = format!("{summary} before the commit");
        let body = format!("Short.\n{}", "word ".repeat(20));
        tab.commit_summary.clone_from(&summary);
        tab.commit_body.clone_from(&body);
        let mut snap = unstaged_snapshot();
        snap.status.staged = vec![entry("src/lib.rs")];
        tab.snap = Some(std::sync::Arc::new(snap));
        let can = tab.can_commit();
        let size = vec2(562.5, 700.0);
        let hinted = |texts: &[String], needle: &str| texts.iter().any(|t| t.contains(needle));

        tab.check_message = true;
        let texts = composer_texts(&ctx, &mut tab, size);
        assert!(
            hinted(
                &texts,
                &format!("Subject is {} characters", summary.chars().count())
            ),
            "summary hint missing in {texts:?}"
        );
        assert!(
            hinted(&texts, "Body line 2 is 99 characters"),
            "description hint missing in {texts:?}"
        );
        assert_eq!((&tab.commit_summary, &tab.commit_body), (&summary, &body));
        assert_eq!(tab.can_commit(), can, "a hint never blocks the commit");

        tab.check_message = false;
        let texts = composer_texts(&ctx, &mut tab, size);
        assert!(
            !hinted(&texts, "characters;"),
            "no hints when off: {texts:?}"
        );
        assert!(!hinted(&texts, "body line"), "{texts:?}");
        assert_eq!((&tab.commit_summary, &tab.commit_body), (&summary, &body));

        // A message that fits is never hinted.
        tab.check_message = true;
        tab.commit_summary = "Add metrics".into();
        tab.commit_body = "Explains why.".into();
        let texts = composer_texts(&ctx, &mut tab, size);
        assert!(!hinted(&texts, "characters;"), "{texts:?}");
    }

    /// The composer reserves room for the hints, in a short window as in a tall one.
    #[test]
    fn message_hints_make_the_composer_taller() {
        let ctx = egui::Context::default();
        crate::ui::fonts::install(&ctx);
        theme::apply(&ctx, theme::ThemeId::Midnight, theme::Appearance::STILL);
        let (worker, _, _) = crate::worker::Worker::detached();
        let mut tab = RepoTab::with_worker(
            std::path::PathBuf::from("fixture"),
            100,
            crate::settings::DiffPrefs::default(),
            worker,
        );
        let mut snap = unstaged_snapshot();
        snap.status.staged = vec![entry("src/lib.rs")];
        let snap = std::sync::Arc::new(snap);
        tab.snap = Some(std::sync::Arc::clone(&snap));
        tab.commit_summary = "x".repeat(80);
        tab.commit_body = "word ".repeat(20);
        for height in [400.0, 900.0] {
            let mut heights = Vec::new();
            for on in [false, true] {
                tab.check_message = on;
                let mut output = ctx.run_ui(
                    egui::RawInput {
                        screen_rect: Some(Rect::from_min_size(
                            egui::Pos2::ZERO,
                            vec2(562.5, height),
                        )),
                        ..Default::default()
                    },
                    |ui| heights.push(composer_height(ui, &tab)),
                );
                output.textures_delta.clear();
            }
            assert!(
                (heights[1] - heights[0] - 2.0 * MESSAGE_HINT_HEIGHT).abs() < f32::EPSILON,
                "{heights:?} at {height}"
            );
        }
    }

    /// QVIS-5: in a narrow column (a small window at a large zoom) the commit button never
    /// clips its label: it drops the branch, then the count, and the screen reader still hears
    /// the whole label.
    #[test]
    fn the_commit_button_fits_its_label_in_a_narrow_column() {
        for width in [180.0, 240.0, 300.0, 420.0] {
            let ctx = egui::Context::default();
            crate::ui::fonts::install(&ctx);
            theme::apply(&ctx, theme::ThemeId::Midnight, theme::Appearance::STILL);
            ctx.enable_accesskit();
            let (worker, _, _) = crate::worker::Worker::detached();
            let mut tab = RepoTab::with_worker(
                std::path::PathBuf::from("fixture"),
                100,
                crate::settings::DiffPrefs::default(),
                worker,
            );
            tab.commit_summary = "Add metrics".into();
            let mut snap = unstaged_snapshot();
            snap.status.staged = vec![entry("src/lib.rs"), entry("src/main.rs")];
            snap.head.branch = Some("feature/dark-mode".into());
            tab.snap = Some(std::sync::Arc::new(snap.clone()));
            let mut texts = Vec::new();
            let mut spoken = None;
            for _ in 0..3 {
                let mut out = ctx.run_ui(
                    egui::RawInput {
                        screen_rect: Some(Rect::from_min_size(
                            egui::Pos2::ZERO,
                            vec2(width, 700.0),
                        )),
                        ..Default::default()
                    },
                    |ui| {
                        egui::CentralPanel::default().show(ui, |ui| {
                            composer(
                                ui,
                                &mut tab,
                                &snap,
                                ComposerPlace::Pinned { margin: theme::MD },
                                &mut Vec::new(),
                            );
                        });
                    },
                );
                out.textures_delta.clear();
                texts = out
                    .shapes
                    .iter()
                    .filter_map(|shape| match &shape.shape {
                        egui::Shape::Text(text) if text.galley.text().starts_with("Commit") => {
                            Some((
                                text.galley.text().to_owned(),
                                shape.clip_rect,
                                text.visual_bounding_rect(),
                            ))
                        }
                        _ => None,
                    })
                    .collect();
                spoken = out.platform_output.accesskit_update.and_then(|u| {
                    u.nodes
                        .into_iter()
                        .map(|(_, n)| n)
                        .find(|n| {
                            n.role() == egui::accesskit::Role::Button
                                && n.label().is_some_and(|l| l.starts_with("Commit"))
                        })
                        .and_then(|n| n.label().map(str::to_owned))
                });
            }
            let label = texts
                .iter()
                .find(|(t, _, _)| t.starts_with("Commit"))
                .unwrap_or_else(|| panic!("no commit label at {width}: {texts:?}"));
            for (text, clip, bounds) in &texts {
                assert!(
                    bounds.right() <= clip.right().min(width) + 0.5,
                    "{text:?} at {bounds:?} is cut by {clip:?} in a {width}-point column"
                );
            }
            assert_eq!(
                spoken.as_deref(),
                Some("Commit 2 files to feature/dark-mode"),
                "at {width}, painted {:?}",
                label.0
            );
            if width >= 420.0 {
                assert_eq!(label.0, "Commit 2 files to feature/dark-mode");
            }
        }
    }

    #[test]
    fn a_short_changes_pane_keeps_room_for_the_first_file_and_commit_button() {
        let available = 160.0;
        let (default, minimum, maximum) = pinned_composer_sizes(available, 200.0, 198.0);
        assert!(available - maximum >= FIRST_FILE_SPACE);
        assert!(minimum <= default && default <= maximum);
        assert!(minimum >= 70.0, "leave room for the commit action");
    }

    #[test]
    fn commit_button_is_visible_in_default_desktop_layouts() {
        for size in [vec2(600.0, 375.0), vec2(960.0, 600.0), vec2(1440.0, 900.0)] {
            let ctx = egui::Context::default();
            crate::ui::fonts::install(&ctx);
            theme::apply(&ctx, theme::ThemeId::Midnight, theme::Appearance::STILL);
            let dir = tempfile::tempdir().expect("temporary tab");
            let mut tab = RepoTab::new(
                dir.path().into(),
                &ctx,
                100,
                crate::settings::DiffPrefs::default(),
            );
            // A very small window shows the form by itself (#464).
            tab.changes_layout.pane = ChangesPane::Commit;
            tab.snap = Some(std::sync::Arc::new(unstaged_snapshot()));
            let mut visible = false;
            for _ in 0..3 {
                let mut output = ctx.run_ui(
                    egui::RawInput {
                        screen_rect: Some(Rect::from_min_size(egui::Pos2::ZERO, size)),
                        ..Default::default()
                    },
                    |ui| {
                        egui::Panel::top("test-actions")
                            .exact_size(96.0)
                            .show(ui, |_| {});
                        egui::Panel::bottom("test-status")
                            .exact_size(26.0)
                            .show(ui, |_| {});
                        show(ui, &mut tab, &mut Vec::new());
                    },
                );
                output.textures_delta.clear();
                visible = output.shapes.iter().any(|shape| {
                    if let egui::Shape::Text(text) = &shape.shape
                        && text.galley.text() == "Stage files first"
                    {
                        return shape.clip_rect.contains_rect(text.visual_bounding_rect());
                    }
                    false
                });
            }
            assert!(visible, "Commit button must be visible at {size:?}");
        }
    }

    /// One frame at time `t`: each text painted and the top of its galley.
    fn timed_texts(ctx: &egui::Context, tab: &mut RepoTab, t: f64) -> Vec<(String, f32)> {
        let mut output = ctx.run_ui(
            egui::RawInput {
                screen_rect: Some(Rect::from_min_size(egui::Pos2::ZERO, vec2(1200.0, 800.0))),
                time: Some(t),
                ..Default::default()
            },
            |ui| {
                show(ui, tab, &mut Vec::new());
            },
        );
        output.textures_delta.clear();
        output
            .shapes
            .iter()
            .filter_map(|shape| match &shape.shape {
                // Only what shows: a sliding row's text inside its (moving) clip.
                egui::Shape::Text(text)
                    if shape.clip_rect.intersects(text.visual_bounding_rect()) =>
                {
                    Some((text.galley.text().to_owned(), text.pos.y))
                }
                _ => None,
            })
            .collect()
    }

    fn painted_at(texts: &[(String, f32)], text: &str) -> Option<f32> {
        texts.iter().find(|(t, _)| t == text).map(|(_, y)| *y)
    }

    /// Staging a file moves its row from Unstaged to Staged by sliding it there, the
    /// rows below close up smoothly and the composer at the bottom of the column stays put;
    /// with reduced motion everything lands at once.
    #[test]
    fn staging_a_file_slides_its_row_to_the_staged_list() {
        for reduced in [false, true] {
            let ctx = egui::Context::default();
            crate::ui::fonts::install(&ctx);
            theme::apply(
                &ctx,
                theme::ThemeId::Midnight,
                theme::Appearance {
                    reduce_motion: reduced,
                    ..theme::Appearance::STILL
                },
            );
            let dir = tempfile::tempdir().expect("temporary tab");
            let mut tab = RepoTab::new(
                dir.path().into(),
                &ctx,
                100,
                crate::settings::DiffPrefs::default(),
            );
            let mut snap = canopy_core::RepoSnapshot::default();
            snap.status.unstaged = vec![entry("a.rs"), entry("b.rs"), entry("c.rs")];
            tab.snap = Some(std::sync::Arc::new(snap.clone()));
            let mut before = Vec::new();
            for i in 0..3 {
                before = timed_texts(&ctx, &mut tab, f64::from(i) * 0.1);
            }
            let (b0, c0) = (painted_at(&before, "b.rs"), painted_at(&before, "c.rs"));
            let composer0 = painted_at(&before, "Subject");
            // b.rs is staged: the worker sends the new status.
            snap.status.unstaged = vec![entry("a.rs"), entry("c.rs")];
            snap.status.staged = vec![entry("b.rs")];
            tab.snap = Some(std::sync::Arc::new(snap));
            tab.generation += 1;
            let change = timed_texts(&ctx, &mut tab, 1.0);
            let mid = timed_texts(&ctx, &mut tab, 1.08);
            let mut rest = Vec::new();
            for i in 0..3 {
                rest = timed_texts(&ctx, &mut tab, 2.0 + f64::from(i) * 0.1);
            }
            let (b1, c1) = (painted_at(&rest, "b.rs"), painted_at(&rest, "c.rs"));
            let composer1 = painted_at(&rest, "Subject");
            let (b0, b1, c0, c1) = (
                b0.expect("b.rs before"),
                b1.expect("b.rs after"),
                c0.expect("c.rs before"),
                c1.expect("c.rs after"),
            );
            assert!(b1 > b0 && c1 < c0, "b.rs moves down to Staged, c.rs up");
            let at = |texts: &[(String, f32)], text: &str| {
                painted_at(texts, text).unwrap_or_else(|| panic!("{text} painted"))
            };
            if reduced {
                assert_eq!(at(&change, "b.rs"), b1, "reduced: b.rs lands at once");
                assert_eq!(at(&change, "c.rs"), c1);
                continue;
            }
            assert_eq!(at(&change, "b.rs"), b0, "b.rs starts where it was");
            assert_eq!(at(&change, "c.rs"), c0, "c.rs starts where it was");
            assert_eq!(
                painted_at(&change, "Subject"),
                composer0,
                "the composer does not jump"
            );
            let b = at(&mid, "b.rs");
            assert!(b > b0 && b < b1, "b.rs slides: {b0} -> {b} -> {b1}");
            let c = at(&mid, "c.rs");
            assert!(c < c0 && c > c1, "c.rs slides: {c0} -> {c} -> {c1}");
            assert!(composer1.is_some(), "the composer is there at rest");
        }
    }

    /// Draws the composer fields for one frame and names the field that has keyboard focus.
    fn composer_focus(
        ctx: &egui::Context,
        tab: &mut RepoTab,
        events: Vec<egui::Event>,
    ) -> Option<String> {
        let mut out = ctx.run_ui(
            egui::RawInput {
                events,
                screen_rect: Some(Rect::from_min_size(egui::Pos2::ZERO, vec2(420.0, 700.0))),
                ..Default::default()
            },
            |ui| {
                egui::CentralPanel::default().show(ui, |ui| {
                    composer_fields(ui, tab, &mut Vec::new());
                });
            },
        );
        out.textures_delta.clear();
        let update = out.platform_output.accesskit_update.expect("tree");
        update
            .nodes
            .iter()
            .find(|(id, _)| *id == update.focus)
            .and_then(|(_, n)| n.label().map(str::to_owned))
    }

    fn composer_ctx() -> (egui::Context, RepoTab) {
        let ctx = crate::ui::kit::testkit::ctx();
        ctx.enable_accesskit();
        let (worker, _, _) = crate::worker::Worker::detached();
        let tab = RepoTab::with_worker(
            std::path::PathBuf::from("fixture"),
            100,
            crate::settings::DiffPrefs::default(),
            worker,
        );
        (ctx, tab)
    }

    /// Usersim: Enter in the summary dropped all focus, so the next keys ran as bare shortcuts.
    /// It moves to the description; Ctrl+Enter leaves the fields to the commit shortcut.
    #[test]
    fn enter_in_the_summary_moves_focus_to_the_description() {
        let (ctx, mut tab) = composer_ctx();
        tab.focus_summary = true;
        for _ in 0..3 {
            composer_focus(&ctx, &mut tab, Vec::new());
        }
        assert_eq!(
            composer_focus(&ctx, &mut tab, Vec::new()).as_deref(),
            Some("Commit subject")
        );
        composer_focus(
            &ctx,
            &mut tab,
            crate::ui::kit::testkit::key(egui::Key::Enter),
        );
        assert_eq!(
            composer_focus(&ctx, &mut tab, Vec::new()).as_deref(),
            Some("Commit body")
        );
    }

    /// After a commit the composer is cleared and neither text field keeps focus.
    #[test]
    fn a_finished_commit_takes_focus_out_of_the_text_fields() {
        let (ctx, mut tab) = composer_ctx();
        tab.focus_summary = true;
        for _ in 0..3 {
            composer_focus(&ctx, &mut tab, Vec::new());
        }
        composer_focus(
            &ctx,
            &mut tab,
            crate::ui::kit::testkit::key(egui::Key::Enter),
        );
        composer_focus(&ctx, &mut tab, Vec::new());
        let (worker, events, _jobs) = crate::worker::Worker::detached();
        tab.worker = worker;
        events
            .send(crate::worker::Event::OpFinished {
                label: "Committing".into(),
                kind: crate::worker::OpKind::Commit,
                announce: false,
                result: Ok("a1b2c3d".into()),
            })
            .expect("commit completion");
        tab.poll(&[]);
        for _ in 0..2 {
            composer_focus(&ctx, &mut tab, Vec::new());
        }
        assert_eq!(composer_focus(&ctx, &mut tab, Vec::new()), None);
    }

    /// #63: Tab walks Changes in reading order: file lists (top of left column), commit composer
    /// (Subject -> Body -> Amend -> Commit), diff pane (right column), then the split handle.
    #[test]
    fn changes_and_composer_focus_order_follows_reading_order() {
        use egui::accesskit::Role;

        let ctx = crate::ui::kit::testkit::ctx();
        ctx.enable_accesskit();
        let (worker, _, _) = crate::worker::Worker::detached();
        let mut tab = RepoTab::with_worker(
            "changes-focus-fixture".into(),
            100,
            crate::settings::DiffPrefs::default(),
            worker,
        );
        let configured = Source::Config {
            scope: "global".into(),
            origin: "file:/home/ada/.gitconfig".into(),
        };
        tab.identity = Some(identity("Ada", "ada@example.com", Some(&configured), true));
        tab.commit_summary = "feat: stage and commit".into();
        let mut snap = unstaged_snapshot();
        snap.head.branch = Some("main".into());
        snap.status.staged = vec![entry("README.md")];
        tab.snap = Some(std::sync::Arc::new(snap));
        tab.file = Some(FileSelection {
            source: DiffSource::Unstaged,
            entry: entry("src/main.rs"),
            conflicted: false,
        });
        tab.diff = Some(std::sync::Arc::new(canopy_core::FileDiff {
            path: "src/main.rs".into(),
            kind: Some(canopy_core::ChangeKind::Modified),
            additions: 1,
            deletions: 1,
            hunks: vec![canopy_core::Hunk {
                header: "@@ -1,2 +1,2 @@".into(),
                old_start: 1,
                old_lines: 2,
                new_start: 1,
                new_lines: 2,
                lines: vec![
                    canopy_core::DiffLine {
                        kind: canopy_core::LineKind::Context,
                        old_no: Some(1),
                        new_no: Some(1),
                        text: "fn main() {".into(),
                    },
                    canopy_core::DiffLine {
                        kind: canopy_core::LineKind::Removed,
                        old_no: Some(2),
                        new_no: None,
                        text: "    old();".into(),
                    },
                    canopy_core::DiffLine {
                        kind: canopy_core::LineKind::Added,
                        old_no: None,
                        new_no: Some(2),
                        text: "    new();".into(),
                    },
                ],
            }],
            ..Default::default()
        }));
        let mut step = |events: Vec<egui::Event>| {
            let mut out = ctx.run_ui(
                egui::RawInput {
                    screen_rect: Some(Rect::from_min_size(egui::Pos2::ZERO, vec2(1200.0, 800.0))),
                    events,
                    ..Default::default()
                },
                |ui| {
                    show(ui, &mut tab, &mut Vec::new());
                },
            );
            out.textures_delta.clear();
            let update = out.platform_output.accesskit_update.expect("accesskit");
            update
                .nodes
                .iter()
                .find(|(id, _)| *id == update.focus)
                .map(|(id, n)| (*id, n.role(), n.label().unwrap_or("").to_owned()))
        };
        for _ in 0..3 {
            step(Vec::new());
        }
        let mut stops = Vec::new();
        let mut seen = Vec::new();
        for _ in 0..40 {
            step(crate::ui::kit::testkit::key(egui::Key::Tab));
            let Some((id, role, label)) = step(Vec::new()) else {
                break;
            };
            if seen.contains(&id) {
                break;
            }
            seen.push(id);
            stops.push((role, label));
        }
        assert_eq!(
            stops,
            vec![
                (Role::Button, "More actions".into()),
                (Role::Button, "Stage all".into()),
                (Role::ListItem, "src/main.rs".into()),
                (Role::Button, "Stage src/main.rs".into()),
                (Role::Button, "Unstage all".into()),
                (Role::TextInput, "Commit subject".into()),
                (Role::MultilineTextInput, "Commit body".into()),
                (Role::CheckBox, "Amend last commit".into()),
                (Role::Button, "Commit 1 file to main".into()),
                (Role::Button, "Diff options".into()),
                (Role::RadioButton, "Unified".into()),
                (Role::Button, "Blame".into()),
                (Role::Button, "Stage file".into()),
                (Role::Button, "Stage hunk".into()),
                (Role::Button, "Discard hunk…".into()),
                (Role::Button, "Removed line 2:     old();".into()),
                (Role::Splitter, "Resize the file lists".into()),
            ],
            "unexpected Changes & composer Tab order"
        );
        // The changed files are one Tab stop, and so are the lines of the diff (#176): the arrows
        // reach the rest of each, from one list of files into the next.
        for (from, to) in [
            ("Removed line 2:     old();", "Added line 2:     new();"),
            ("src/main.rs", "README.md"),
        ] {
            let mut at = None;
            for _ in 0..40 {
                step(crate::ui::kit::testkit::key(egui::Key::Tab));
                at = step(Vec::new());
                if at.as_ref().is_some_and(|(_, _, label)| label == from) {
                    break;
                }
            }
            assert!(at.is_some_and(|(_, _, label)| label == from), "{from}");
            step(crate::ui::kit::testkit::key(egui::Key::ArrowDown));
            let at = step(Vec::new());
            assert_eq!(at.map(|(_, _, label)| label).as_deref(), Some(to));
            step(crate::ui::kit::testkit::key(egui::Key::ArrowUp));
            step(Vec::new());
        }
    }

    /// The focus ring is drawn around its control, in the padding of the composer.
    #[test]
    fn the_composer_leaves_room_for_the_focus_ring() {
        const RING: f32 = 4.0;
        const NAME: &str = "Amend last commit";
        let ctx = crate::ui::kit::testkit::ctx();
        ctx.enable_accesskit();
        let (worker, _, _) = crate::worker::Worker::detached();
        let mut tab = RepoTab::with_worker(
            "composer-ring-fixture".into(),
            100,
            crate::settings::DiffPrefs::default(),
            worker,
        );
        tab.snap = Some(std::sync::Arc::new(unstaged_snapshot()));
        let mut left = None;
        let mut clips = Vec::new();
        for _ in 0..3 {
            let input = egui::RawInput {
                screen_rect: Some(Rect::from_min_size(egui::Pos2::ZERO, vec2(1200.0, 800.0))),
                ..Default::default()
            };
            let mut out = ctx.run_ui(input, |ui| {
                show(ui, &mut tab, &mut Vec::new());
            });
            out.textures_delta.clear();
            let tree = out.platform_output.accesskit_update.expect("a tree");
            left = tree
                .nodes
                .iter()
                .find_map(|(_, n)| (n.label() == Some(NAME)).then(|| n.bounds()).flatten())
                .map(|bounds| crate::ui::to_f32(bounds.x0));
            clips = out
                .shapes
                .iter()
                .filter(|shape| match &shape.shape {
                    egui::Shape::Text(text) => text.galley.text() == NAME,
                    _ => false,
                })
                .map(|shape| shape.clip_rect)
                .collect();
        }
        let left = left.expect("the checkbox");
        assert!(!clips.is_empty(), "its label is drawn");
        for clip in clips {
            assert!(
                clip.left() <= left - RING,
                "{clip:?} cuts the ring at {left}"
            );
        }
    }

    /// The empty commit form shows whole: no scroll bar at rest in any style or density.
    #[test]
    fn the_commit_form_fits_its_place_in_every_style_and_density() {
        for style in theme::Style::ALL {
            for density in theme::Density::ALL {
                for size in [vec2(1200.0, 800.0), vec2(900.0, 560.0)] {
                    let ctx =
                        crate::ui::kit::testkit::ctx_with(theme::ThemeId::Midnight, style, density);
                    let mut tab = crate::app::test_tab(unstaged_snapshot());
                    for _ in 0..4 {
                        let input = egui::RawInput {
                            screen_rect: Some(Rect::from_min_size(egui::Pos2::ZERO, size)),
                            ..Default::default()
                        };
                        let mut out = ctx.run_ui(input, |ui| {
                            show(ui, &mut tab, &mut Vec::new());
                        });
                        out.textures_delta.clear();
                    }
                    let over = ctx.data(|d| d.get_temp::<f32>(egui::Id::new("commit-fields-over")));
                    assert!(
                        over.is_some_and(|over| over <= 0.5),
                        "{style:?} {density:?} at {size:?}: {over:?} points too tall"
                    );
                }
            }
        }
    }

    /// The receipt of a commit that can be undone stays long enough to reach its Undo, on the
    /// button and on the clean page; without one it is as short as any other outcome.
    #[test]
    fn a_commit_that_can_be_undone_offers_it_beside_its_receipt() {
        let ctx = crate::ui::kit::testkit::ctx();
        let (worker, _, _) = crate::worker::Worker::detached();
        let mut tab = RepoTab::with_worker(
            "receipt-fixture".into(),
            100,
            crate::settings::DiffPrefs::default(),
            worker,
        );
        let op = Op::Commit {
            message: "Fix typo".into(),
            amend: false,
            signoff: false,
        };
        let last = crate::undo::Named::new(&op).finished(canopy_core::undo::UndoStep::Move {
            branch: Some("main".into()),
            from: oid(1),
            to: oid(2),
            kind: canopy_core::undo::MoveKind::Soft,
        });
        let id = canopy_core::short_id(oid(1));
        let past = std::time::Duration::from_secs_f32(motion::OUTCOME_HOLD + 0.5);
        let at = std::time::Instant::now().checked_sub(past).expect("later");
        let labels = |tab: &mut RepoTab| -> Vec<String> {
            crate::ui::kit::testkit::spoken(&ctx, |ui| {
                show(ui, tab, &mut Vec::new());
            })
            .into_iter()
            .flat_map(|node| [node.label, node.value])
            .flatten()
            .collect()
        };
        let has = |labels: &[String], text: &str| labels.iter().any(|label| label.contains(text));
        let receipt = format!("Committed {id}");
        for (snapshot, undo) in [
            (unstaged_snapshot(), "Undo…"),
            (canopy_core::RepoSnapshot::default(), "Undo commit…"),
        ] {
            let mut snapshot = snapshot;
            snapshot.head.oid = Some(oid(1));
            tab.snap = Some(std::sync::Arc::new(snapshot));
            tab.committed = Some((id.clone(), at));
            tab.undo = None;
            let shown = labels(&mut tab);
            assert!(!has(&shown, &receipt) && !has(&shown, undo), "{shown:?}");
            tab.undo = Some(last.clone());
            let shown = labels(&mut tab);
            assert!(has(&shown, &receipt) && has(&shown, undo), "{shown:?}");
        }
    }

    /// A commit is answered on its button, until the next one is begun.
    #[test]
    fn the_commit_button_is_the_receipt_of_a_commit() {
        let ctx = crate::ui::kit::testkit::ctx();
        ctx.enable_accesskit();
        let (worker, _, _) = crate::worker::Worker::detached();
        let mut tab = RepoTab::with_worker(
            "receipt-fixture".into(),
            100,
            crate::settings::DiffPrefs::default(),
            worker,
        );
        tab.snap = Some(std::sync::Arc::new(unstaged_snapshot()));
        let says = |tab: &mut RepoTab| {
            let input = egui::RawInput {
                screen_rect: Some(Rect::from_min_size(egui::Pos2::ZERO, vec2(1200.0, 800.0))),
                ..Default::default()
            };
            let mut out = ctx.run_ui(input, |ui| {
                show(ui, tab, &mut Vec::new());
            });
            out.textures_delta.clear();
            let tree = out.platform_output.accesskit_update.expect("a tree");
            tree.nodes.iter().any(|(_, n)| {
                [n.label(), n.value()]
                    .into_iter()
                    .flatten()
                    .any(|text| text.contains("Committed 4493e18"))
            })
        };
        assert!(!says(&mut tab));
        tab.committed = Some(("4493e18".into(), std::time::Instant::now()));
        assert!(says(&mut tab));
        tab.commit_summary = "fix: the next one".into();
        assert!(!says(&mut tab), "a new message takes the button back");
        tab.commit_summary.clear();
        tab.commit_body = "Begun with the description".into();
        assert!(!says(&mut tab), "so does a description");
        tab.commit_body.clear();
        // Everything was committed: the clean page has the receipt.
        let changed = tab.snap.take();
        let mut clean = canopy_core::RepoSnapshot::default();
        clean.head.oid = Some(oid(1));
        tab.snap = Some(std::sync::Arc::new(clean));
        assert!(says(&mut tab), "on the clean page");
        tab.snap = changed;
        let past = std::time::Duration::from_secs_f32(motion::OUTCOME_HOLD + 0.1);
        tab.committed = std::time::Instant::now()
            .checked_sub(past)
            .map(|at| ("4493e18".into(), at));
        assert!(!says(&mut tab), "it is over after a moment");
    }

    /// Draws Changes in a very small window, once for each of `events`; what is spoken at the end.
    fn small_frames(
        ctx: &egui::Context,
        tab: &mut RepoTab,
        events: impl IntoIterator<Item = Vec<egui::Event>>,
    ) -> Vec<(String, Rect)> {
        ctx.enable_accesskit();
        let mut tree = None;
        for events in events.into_iter().chain([Vec::new(), Vec::new()]) {
            let input = egui::RawInput {
                screen_rect: Some(Rect::from_min_size(egui::Pos2::ZERO, vec2(450.0, 280.0))),
                events,
                ..Default::default()
            };
            let mut out = ctx.run_ui(input, |ui| {
                show(ui, tab, &mut Vec::new());
            });
            out.textures_delta.clear();
            tree = out.platform_output.accesskit_update;
        }
        let point = |x, y| pos2(nectura_ui::to_f32(x), nectura_ui::to_f32(y));
        tree.expect("an accessible tree")
            .nodes
            .iter()
            .filter_map(|(_, n)| {
                let b = n.bounds()?;
                let name = n.label().or_else(|| n.value())?.to_owned();
                Some((
                    name,
                    Rect::from_min_max(point(b.x0, b.y0), point(b.x1, b.y1)),
                ))
            })
            .collect()
    }

    fn place_of(nodes: &[(String, Rect)], name: &str) -> egui::Pos2 {
        let found = nodes.iter().find(|(n, _)| n == name);
        found
            .unwrap_or_else(|| panic!("{name} in {nodes:?}"))
            .1
            .center()
    }

    /// In a very small window the button on a conflicted file's row leads to its conflicts, as a
    /// click on the row does.
    #[test]
    fn resolve_conflicts_opens_the_file_in_a_very_small_window() {
        use crate::ui::kit::testkit::{ctx, press, release};

        let ctx = ctx();
        let mut tab = conflicted_tab(
            canopy_core::RepoState::Merge,
            canopy_core::ConflictKind::BothModified,
            Ok(CONFLICT),
        );
        tab.changes_layout.pane = ChangesPane::Files;
        let nodes = small_frames(&ctx, &mut tab, []);
        let at = place_of(&nodes, "Resolve conflicts… src/retry.rs");
        small_frames(&ctx, &mut tab, [press(at), release(at)]);
        assert_eq!(tab.changes_layout.pane, ChangesPane::Diff);
    }

    /// Amending from the clean page leads to the commit form, also where it has a pane of its own;
    /// the list of files says why it is empty.
    #[test]
    fn amending_from_the_clean_page_shows_the_form_in_a_very_small_window() {
        use crate::ui::kit::testkit::{ctx, press, release};

        let ctx = ctx();
        let mut snap = canopy_core::RepoSnapshot::default();
        snap.head.oid = canopy_core::Oid::from_bytes(&[1; 20]).ok();
        snap.head.branch = Some("main".into());
        let mut tab = crate::app::test_tab(snap);
        tab.changes_layout.pane = ChangesPane::Commit;
        let nodes = small_frames(&ctx, &mut tab, []);
        assert_eq!(
            tab.changes_layout.pane,
            ChangesPane::Files,
            "a clean tree starts over"
        );
        let at = place_of(&nodes, "Amend last commit");
        let nodes = small_frames(&ctx, &mut tab, [press(at), release(at)]);
        assert!(tab.amend);
        place_of(&nodes, "Commit subject");
        tab.changes_layout.pane = ChangesPane::Files;
        let nodes = small_frames(&ctx, &mut tab, []);
        place_of(&nodes, "No changes to add to the commit you are amending.");
    }

    /// Escape leads back to the open file's row, which has the keyboard again; the lists say how
    /// many files they hold.
    #[test]
    fn going_back_to_the_files_gives_the_open_row_the_keyboard() {
        let ctx = crate::ui::kit::testkit::ctx();
        let mut tab = crate::app::test_tab(unstaged_snapshot());
        let nodes = small_frames(&ctx, &mut tab, []);
        assert!(ctx.memory(egui::Memory::focused).is_none());
        place_of(&nodes, "Unstaged, 1 file");
        tab.changes_layout.focus_file = true;
        small_frames(&ctx, &mut tab, []);
        assert!(ctx.memory(egui::Memory::focused).is_some());
        assert!(!tab.changes_layout.focus_file, "once");
    }
}
