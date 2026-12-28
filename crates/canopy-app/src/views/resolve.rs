//! The conflict resolver, shown in Changes for a conflicted file: every conflict as a card with
//! our and their side next to each other (and the common ancestor for diff3 files), a choice per
//! conflict (ours, theirs, both in either order, the ancestor, or a hand edit), the resulting text,
//! and Save progress / Save as resolved. Files Canopy cannot show line by line (binary, deleted on
//! one side) get a whole-file choice instead.

use std::collections::HashMap;
use std::sync::Arc;

use egui::{FontId, RichText, Sense, Ui, vec2};
use egui_phosphor::regular as icon;

use canopy_core::{Choice, ConflictKind, ConflictRegion, Segment, Side};

use crate::action::Action;
use crate::highlight::{ConflictColours, LineSpans, Span};
use crate::tab::{RepoTab, RepoTrust, Resolver};
use crate::ui::kit::field::CodeArea;
use crate::ui::kit::git::ChangeBadge;
use crate::ui::kit::overlay::TooltipExt;
use crate::ui::kit::progress::Spinner;
use crate::ui::kit::{Button, IconButton, Size, menu, paint};
use crate::ui::theme::{self, palette};
use crate::ui::widgets;
use crate::views::commit_detail;
use crate::worker::Op;

/// Why nothing can be chosen in a repository that is not trusted.
const READ_ONLY: &str = "Trust this repository to resolve its conflicts";

/// Unchanged stretches longer than this are folded.
const FOLD: usize = 8;
/// Lines kept around a fold.
const KEEP: usize = 3;

fn choice_label(c: &Choice) -> &'static str {
    match c {
        Choice::Ours => "Current",
        Choice::Theirs => "Incoming",
        Choice::OursThenTheirs => "Both (current first)",
        Choice::TheirsThenOurs => "Both (incoming first)",
        Choice::Base => "Ancestor",
        Choice::Custom(_) => "Edited",
    }
}

/// Draws the resolver for the selected conflicted file.
pub fn show(ui: &mut Ui, tab: &mut RepoTab, actions: &mut Vec<Action>) {
    tab.colour_conflict();
    let rebasing = tab
        .snap
        .as_ref()
        .is_some_and(|snap| snap.state == canopy_core::RepoState::Rebase);
    let current = tab.snap.as_ref().and_then(|snap| snap.head.branch.clone());
    let read_only = tab.trust == RepoTrust::Untrusted;
    let Some(r) = tab.resolver.as_mut() else {
        return;
    };
    r.current = current;
    r.read_only = read_only;
    let abs = tab.path.join(&r.path);
    if !by_line(r) || ui.available_height() < PINNED_MIN {
        // One page, so every button can be scrolled to whatever the window's size.
        page(ui, &r.path.clone(), |ui| {
            header(ui, r, &abs, actions);
            if rebasing {
                rebase_note(ui);
            }
            if by_line(r) {
                conflicts(ui, r, |ui, r| {
                    ui.add_space(theme::SM);
                    footer_buttons(ui, r, actions);
                });
            } else {
                let margin = crate::ui::points_i8(theme::LG);
                egui::Frame::new()
                    .inner_margin(egui::Margin::symmetric(margin, 0))
                    .show(ui, |ui| whole(ui, r, actions));
            }
        });
        return;
    }
    header(ui, r, &abs, actions);
    if rebasing {
        rebase_note(ui);
    }
    let foot = reserve_footer(ui, r);
    body(ui, r);
    draw_footer(ui, foot, r, actions);
}

/// Whether the file is resolved conflict by conflict, not as a whole.
fn by_line(r: &Resolver) -> bool {
    matches!(
        r.kind,
        None | Some(ConflictKind::BothModified | ConflictKind::BothAdded)
    ) && matches!(&r.file, Some(Ok(file)) if file.conflicts() > 0)
}

fn page(ui: &mut Ui, path: &str, content: impl FnOnce(&mut Ui)) {
    egui::ScrollArea::vertical()
        .auto_shrink([false, false])
        .min_scrolled_height(0.0)
        .id_salt(("resolve", path))
        .show(ui, content);
}

fn rebase_note(ui: &mut Ui) {
    let p = palette(ui.ctx());
    let note = "During a rebase, Current is the version being rebased onto; Incoming is the commit being replayed.";
    egui::Frame::new()
        .inner_margin(egui::Margin {
            left: crate::ui::points_i8(theme::LG),
            right: crate::ui::points_i8(theme::LG),
            top: crate::ui::points_i8(theme::SM),
            bottom: 0,
        })
        .show(ui, |ui| {
            let note = RichText::new(note).size(theme::metrics().small_size);
            ui.add(egui::Label::new(note.color(p.text_dim)).wrap());
        });
}

/// The page of a file that is not resolved conflict by conflict: still loading, a choice of a
/// whole side, or nothing left to resolve.
fn whole(ui: &mut Ui, r: &Resolver, actions: &mut Vec<Action>) {
    let p = palette(ui.ctx());
    let m = theme::metrics();
    // In a short pane the message starts right under the header, where it is seen.
    let short = ui.clip_rect().height() < PINNED_MIN;
    ui.add_space(if short { theme::SM } else { theme::XXL });
    match &r.file {
        None => {
            ui.vertical_centered(|ui| Spinner::new().label("the conflicted file").show(ui));
        }
        Some(Err(e)) => whole_file(ui, r, Some(e), actions),
        Some(Ok(_))
            if !matches!(
                r.kind,
                None | Some(ConflictKind::BothModified | ConflictKind::BothAdded)
            ) =>
        {
            whole_file(ui, r, None, actions);
        }
        Some(Ok(_)) => {
            ui.vertical_centered(|ui| {
                commit_detail::without_icons(
                    ui.label(
                        RichText::new(icon::CHECK_CIRCLE)
                            .size(m.icon_hero)
                            .color(p.success),
                    ),
                );
                ui.label(
                    RichText::new("No conflict markers left").font(theme::heading(m.subtitle_size)),
                );
                ui.label(
                    RichText::new("The file looks resolved. Mark it resolved to stage it.")
                        .color(p.text_dim),
                );
                ui.add_space(theme::SM);
                let mark = Button::new("Mark resolved")
                    .primary()
                    .enabled(!r.read_only)
                    .disabled_reason(READ_ONLY);
                if mark.show(ui).clicked() {
                    actions.push(Action::Op(Op::Stage(vec![r.path.clone()])));
                }
            });
        }
    }
}

fn header(ui: &mut Ui, r: &mut Resolver, abs: &std::path::Path, actions: &mut Vec<Action>) {
    let p = palette(ui.ctx());
    let s = theme::surfaces(ui.ctx());
    let m = theme::metrics();
    let width = ui.available_width();
    let bar = egui::Frame::new()
        .fill(s.pane_header)
        .inner_margin(egui::Margin::symmetric(
            crate::ui::points_i8(theme::MD),
            crate::ui::points_i8(((m.file_header_height - m.control_sm) / 2.0).max(theme::XS)),
        ))
        .show(ui, |ui| {
            ui.set_width((width - theme::MD * 2.0).max(0.0));
            let path = r.path.clone();
            let name = |ui: &mut Ui| {
                ui.spacing_mut().item_spacing.x = theme::SM;
                ChangeBadge::new(canopy_core::ChangeKind::Conflicted).show(ui);
                let (name, dir) = widgets::split_path(&path);
                let name = RichText::new(name).font(FontId::new(m.lead_size, theme::semibold()));
                ui.add(egui::Label::new(name.color(p.text)).truncate())
                    .kit_tooltip(&path)
                    .show();
                if !dir.is_empty() {
                    let dir = RichText::new(dir).size(m.meta_size).color(p.text_faint);
                    ui.add(egui::Label::new(dir).truncate());
                }
            };
            if width >= HEADER_ONE_ROW {
                ui.horizontal(|ui| {
                    ui.set_height(m.control_sm);
                    let row = ui.max_rect();
                    let right_id = ui.id().with(("resolve-header-right", &path));
                    let right_w: f32 = ui.ctx().data(|d| d.get_temp(right_id)).unwrap_or(0.0);
                    let left_max = (row.right() - right_w - theme::SM).max(row.left());
                    let left_rect =
                        egui::Rect::from_min_max(row.min, egui::pos2(left_max, row.bottom()));
                    let mut left = ui.new_child(
                        egui::UiBuilder::new()
                            .id_salt("resolve-header-name")
                            .max_rect(left_rect)
                            .layout(egui::Layout::left_to_right(egui::Align::Center)),
                    );
                    left.set_clip_rect(left_rect.intersect(ui.clip_rect()));
                    name(&mut left);
                    // Anchored at the right edge but laid out left to right so Tab visits
                    // Ancestor before Open in editor.
                    let right_rect = egui::Rect::from_min_max(
                        egui::pos2((row.right() - right_w).max(row.left()), row.top()),
                        row.max,
                    );
                    let mut right = ui.new_child(
                        egui::UiBuilder::new()
                            .id_salt("resolve-header-controls")
                            .max_rect(right_rect)
                            .layout(egui::Layout::left_to_right(egui::Align::Center)),
                    );
                    right.spacing_mut().item_spacing.x = theme::SM;
                    progress(&mut right, r);
                    ancestor_toggle(&mut right, r);
                    open_in_editor(&mut right, abs, actions);
                    let used = right.min_rect().width();
                    if (used - right_w).abs() > 0.5 {
                        ui.ctx().data_mut(|d| d.insert_temp(right_id, used));
                        ui.ctx().request_discard("resolver header controls width");
                    }
                    ui.advance_cursor_after_rect(row);
                });
            } else {
                ui.spacing_mut().item_spacing.y = theme::XS;
                ui.horizontal(name);
                ui.horizontal(|ui| {
                    // As tall as its tallest control.
                    ui.set_height(crate::ui::kit::button::icon_button_side(Size::Sm));
                    let row = ui.max_rect();
                    let right_id = ui.id().with(("resolve-header-narrow-right", &path));
                    let right_w: f32 = ui.ctx().data(|d| d.get_temp(right_id)).unwrap_or(0.0);
                    let mut left = ui.new_child(
                        egui::UiBuilder::new()
                            .id_salt("resolve-header-progress")
                            .max_rect(egui::Rect::from_min_max(
                                row.min,
                                egui::pos2(
                                    (row.right() - right_w - theme::SM).max(row.left()),
                                    row.bottom(),
                                ),
                            ))
                            .layout(egui::Layout::left_to_right(egui::Align::Center)),
                    );
                    left.spacing_mut().item_spacing.x = theme::SM;
                    progress(&mut left, r);
                    let right_rect = egui::Rect::from_min_max(
                        egui::pos2((row.right() - right_w).max(row.left()), row.top()),
                        row.max,
                    );
                    let mut right = ui.new_child(
                        egui::UiBuilder::new()
                            .id_salt("resolve-header-narrow-controls")
                            .max_rect(right_rect)
                            .layout(egui::Layout::left_to_right(egui::Align::Center)),
                    );
                    right.spacing_mut().item_spacing.x = theme::XS;
                    ancestor_toggle(&mut right, r);
                    if IconButton::new(icon::ARROW_SQUARE_OUT, OPEN_IN_EDITOR)
                        .size(Size::Sm)
                        .show(&mut right)
                        .clicked()
                    {
                        actions.push(Action::OpenInEditor(abs.to_path_buf()));
                    }
                    let used = right.min_rect().width();
                    if (used - right_w).abs() > 0.5 {
                        ui.ctx().data_mut(|d| d.insert_temp(right_id, used));
                        ui.ctx().request_discard("resolver narrow controls width");
                    }
                    ui.advance_cursor_after_rect(row);
                });
            }
        });
    let bar = bar.response.rect;
    paint::seam_h(
        ui.painter(),
        bar.x_range(),
        bar.max.y - 0.5,
        s.pane_header_seam,
    );
}

/// The narrowest header that has the name and the controls in one row.
const HEADER_ONE_ROW: f32 = 480.0;

/// How many of the file's conflicts have a resolution.
fn progress(ui: &mut Ui, r: &Resolver) {
    let p = palette(ui.ctx());
    let count = r.conflicts();
    if count == 0 {
        return;
    }
    let done = r.resolved();
    let color = if done == count { p.success } else { p.text_dim };
    let text = RichText::new(format!(
        "{} of {} resolved",
        crate::number_format::count(ui, done),
        crate::number_format::count(ui, count)
    ));
    let text = text.size(theme::metrics().meta_size).color(color);
    ui.add(egui::Label::new(text).extend());
}

/// Shows or hides the ancestor, for a file whose markers have one.
fn ancestor_toggle(ui: &mut Ui, r: &mut Resolver) {
    let has = |f: &canopy_core::ConflictFile| f.regions().any(|c| c.base.is_some());
    if !matches!(&r.file, Some(Ok(f)) if has(f)) {
        return;
    }
    let mut toggle = Button::new("Ancestor")
        .ghost()
        .size(Size::Sm)
        .tooltip("Show the common ancestor's version of each conflict")
        .id_salt("show-ancestor");
    if r.show_base {
        toggle = toggle.icon(icon::CHECK);
    }
    let shown = toggle.show(ui);
    let on = r.show_base;
    ui.ctx().accesskit_node_builder(shown.id, |node| {
        node.set_toggled(egui::accesskit::Toggled::from(on));
    });
    if shown.clicked() {
        r.show_base = !r.show_base;
    }
}

const OPEN_IN_EDITOR: &str = "Open in editor";

fn open_in_editor(ui: &mut Ui, abs: &std::path::Path, actions: &mut Vec<Action>) {
    if Button::new(OPEN_IN_EDITOR)
        .ghost()
        .icon(icon::ARROW_SQUARE_OUT)
        .size(Size::Sm)
        .tooltip("Open the file in your editor (Settings → Integrations)")
        .show(ui)
        .clicked()
    {
        actions.push(Action::OpenInEditor(abs.to_path_buf()));
    }
}

/// What a whole-file choice says for a conflict of `kind` (`error`: the file cannot be parsed):
/// its title and explanation.
fn whole_file_text(
    kind: Option<ConflictKind>,
    error: Option<&str>,
) -> (&'static str, &'static str) {
    match (kind, error) {
        (Some(ConflictKind::DeletedByThem), _) => (
            "The incoming side deleted this file; the current side changed it",
            "Keep the current version, or accept the incoming deletion.",
        ),
        (Some(ConflictKind::DeletedByUs), _) => (
            "The current side deleted this file; the incoming side changed it",
            "Keep it deleted, or restore the incoming version.",
        ),
        (Some(ConflictKind::AddedByUs), _) => (
            "Only the current side added this file",
            "Keep the current file, or accept its absence on the incoming side.",
        ),
        (Some(ConflictKind::AddedByThem), _) => (
            "Only the incoming side added this file",
            "Leave it out, or take the incoming file.",
        ),
        (Some(ConflictKind::BothDeleted), _) => (
            "Both sides deleted this file",
            "It was renamed differently on each side. Delete it here.",
        ),
        (_, Some(_)) => (
            "Canopy cannot show this file line by line",
            "It is binary, a link, or not UTF-8 text. Choose a whole side, or open it in an editor.",
        ),
        _ => ("Choose a side", ""),
    }
}

/// The sides a whole-file choice offers for a conflict of `kind`, each with its button label. A
/// file both sides deleted has one answer: either side removes it.
fn whole_file_sides(kind: Option<ConflictKind>) -> Vec<(Side, &'static str)> {
    match kind {
        Some(ConflictKind::DeletedByThem) => vec![
            (Side::Ours, "Keep current version"),
            (Side::Theirs, "Delete the file"),
        ],
        Some(ConflictKind::DeletedByUs) => vec![
            (Side::Ours, "Keep it deleted"),
            (Side::Theirs, "Restore incoming version"),
        ],
        Some(ConflictKind::AddedByUs) => {
            vec![(Side::Ours, "Keep it"), (Side::Theirs, "Leave it out")]
        }
        Some(ConflictKind::AddedByThem) => vec![
            (Side::Ours, "Leave it out"),
            (Side::Theirs, "Take incoming file"),
        ],
        Some(ConflictKind::BothDeleted) => vec![(Side::Ours, "Delete it")],
        _ => vec![
            (Side::Ours, "Keep current version"),
            (Side::Theirs, "Keep incoming version"),
        ],
    }
}

/// Whole-file choice: binary or non-UTF-8 files, and deleted-on-one-side conflicts.
fn whole_file(ui: &mut Ui, r: &Resolver, error: Option<&str>, actions: &mut Vec<Action>) {
    let p = palette(ui.ctx());
    let m = theme::metrics();
    let path = r.path.clone();
    let (title, body) = whole_file_text(r.kind, error);
    ui.vertical_centered(|ui| {
        commit_detail::without_icons(
            ui.label(RichText::new(icon::GIT_DIFF).size(m.icon_hero).color(p.warning)),
        );
        ui.label(RichText::new(title).font(theme::heading(m.subtitle_size)));
        if !body.is_empty() {
            ui.label(RichText::new(body).color(p.text_dim));
        }
        if let Some(e) = error {
            ui.label(RichText::new(e).size(m.small_size).color(p.text_faint));
        }
        ui.add_space(theme::MD);
        // The two choices side by side, centred by the width they took last frame, or under each
        // other where they do not fit.
        let width_id = ui.id().with("whole-file-choices");
        let last: f32 = ui.ctx().data(|d| d.get_temp(width_id)).unwrap_or(0.0);
        let room = ui.available_width();
        let mut used = 0.0;
        let mut choices = |ui: &mut Ui| {
            for (side, label) in whole_file_sides(r.kind) {
                let choice = Button::new(label)
                    .size(Size::Lg)
                    .enabled(!r.read_only)
                    .disabled_reason(READ_ONLY)
                    .id_salt(("whole-file", side_name(side)))
                    .show(ui);
                used += choice.rect.width() + if used > 0.0 { theme::SM } else { 0.0 };
                if choice.clicked() {
                    actions.push(Action::Confirm {
                        title: format!("{label}?"),
                        body: format!("This replaces {path} in the working tree with that version and marks it resolved. Edits you made to the file are lost."),
                        confirm: label.to_owned(),
                        danger: true,
                        op: Op::ResolveSide { path: path.clone(), side },
                    });
                }
            }
        };
        if last > room {
            ui.spacing_mut().item_spacing.y = theme::SM;
            choices(ui);
        } else {
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = theme::SM;
                ui.add_space(((room - last) / 2.0).max(0.0));
                choices(ui);
            });
        }
        if (used - last).abs() > 0.5 {
            ui.ctx().data_mut(|d| d.insert_temp(width_id, used));
            ui.ctx().request_repaint();
        }
    });
}

/// A side's name in widget ids.
fn side_name(side: Side) -> &'static str {
    match side {
        Side::Ours => "ours",
        Side::Theirs => "theirs",
    }
}

/// The shortest pane whose header and save buttons stay in place around the conflicts. In a
/// shorter one they would leave the conflicts no room: a narrow pane wraps each onto several
/// lines.
const PINNED_MIN: f32 = 360.0;

/// Reserves the bottom footer panel before [`body`] runs, returning its inner rectangle so
/// [`draw_footer`] can paint and register the save buttons after the conflicts in Tab order.
fn reserve_footer(ui: &mut Ui, r: &Resolver) -> egui::Rect {
    let s = theme::surfaces(ui.ctx());
    let height_id = egui::Id::new(("resolve-footer-height", &r.path));
    let inner_height = ui
        .ctx()
        .data(|d| d.get_temp::<f32>(height_id))
        .unwrap_or_else(|| theme::metrics().control);
    let shown = egui::Panel::bottom(egui::Id::new(("resolve-footer", &r.path)))
        .exact_size(inner_height + 2.0 * FOOTER_PAD.y)
        .resizable(false)
        .show_separator_line(false)
        .frame(egui::Frame::new().fill(s.panel).inner_margin(FOOTER_PAD))
        .show(ui, |ui| ui.max_rect());
    // The conflict notice that brought the user here must not cover Save as resolved (#253).
    crate::ui::toast::keep_clear(ui.ctx(), shown.response.rect);
    shown.inner
}

/// The padding around the footer's buttons, where their focus rings are drawn.
const FOOTER_PAD: egui::Vec2 = vec2(14.0, 10.0);

/// Draws the footer buttons inside the rectangle reserved by [`reserve_footer`].
fn draw_footer(ui: &mut Ui, rect: egui::Rect, r: &mut Resolver, actions: &mut Vec<Action>) {
    let s = theme::surfaces(ui.ctx());
    let top = rect.top() - FOOTER_PAD.y;
    paint::seam_h(
        ui.painter(),
        rect.expand2(FOOTER_PAD).x_range(),
        top + 0.5,
        s.border,
    );
    let mut foot = ui.new_child(
        egui::UiBuilder::new()
            .id_salt(("resolve-footer-content", &r.path))
            .max_rect(rect)
            .layout(egui::Layout::top_down(egui::Align::Min)),
    );
    foot.set_clip_rect(rect.expand2(FOOTER_PAD).intersect(ui.clip_rect()));
    let used = foot
        .vertical(|ui| footer_buttons(ui, r, actions))
        .response
        .rect
        .height();
    let height_id = egui::Id::new(("resolve-footer-height", &r.path));
    let known = ui
        .ctx()
        .data(|d| d.get_temp::<f32>(height_id))
        .unwrap_or_else(|| theme::metrics().control);
    if (used - known).abs() > 0.5 {
        ui.ctx().data_mut(|d| d.insert_temp(height_id, used));
        ui.ctx().request_discard("resolver footer height");
    }
}

#[cfg(test)]
fn footer(ui: &mut Ui, r: &mut Resolver, actions: &mut Vec<Action>) {
    let rect = reserve_footer(ui, r);
    draw_footer(ui, rect, r, actions);
}

fn footer_buttons(ui: &mut Ui, r: &mut Resolver, actions: &mut Vec<Action>) {
    let Some(Ok(file)) = r.file.clone() else {
        return;
    };
    let n = file.conflicts();
    let done = r.resolved();
    ui.horizontal_wrapped(|ui| {
        ui.spacing_mut().item_spacing = egui::Vec2::splat(theme::SM);
        let all = done == n;
        let why = if r.editing.is_some() {
            "Use or cancel the text you are editing first"
        } else {
            "Choose a version for every conflict first"
        };
        let save = Button::new("Save as resolved")
            .primary()
            .icon(icon::CHECK)
            .enabled(all)
            .tooltip("Write the choices to the file and stage it")
            .disabled_reason(why)
            .show(ui);
        if commit_detail::say_unavailable(save, why).clicked() {
            actions.push(Action::Op(Op::Resolve {
                path: r.path.clone(),
                content: file.render(&r.choices),
                mark: true,
                expected: file.fingerprint(),
            }));
        }
        // Of use only between the first resolution and the last.
        if (1..n).contains(&done)
            && r.editing.is_none()
            && Button::new("Save progress")
                .icon(icon::FLOPPY_DISK)
                .tooltip(
                    "Write the choices made so far to the file; the other conflicts keep their markers",
                )
                .show(ui)
                .clicked()
        {
            actions.push(Action::Op(Op::Resolve {
                path: r.path.clone(),
                content: file.render(&r.choices),
                mark: false,
                expected: file.fingerprint(),
            }));
        }
        if done > 0
            && Button::new("Undo all choices")
                .ghost()
                .tooltip("Clear every choice in this file")
                .show(ui)
                .clicked()
        {
            r.close_editor();
            r.choices.iter_mut().for_each(|c| *c = None);
        }
    });
}

/// What a conflict side is called after its title, from the `label` git wrote after its
/// marker: `HEAD`, and a stash's "Updated upstream", are the checked-out branch (`current`);
/// a stash's "Stashed changes" is the stash.
fn side_label<'a>(label: &'a str, side: &Choice, current: Option<&'a str>) -> &'a str {
    match (side, label) {
        (Choice::Ours, "HEAD" | "Updated upstream") => current.unwrap_or_default(),
        (Choice::Theirs, "Stashed changes") => "stash",
        _ => label,
    }
}

fn code_font() -> FontId {
    FontId::monospace(theme::metrics().mono_size)
}

/// The line numbers beside code lines.
fn number_font() -> FontId {
    FontId::monospace(theme::metrics().small_size)
}

/// Height of one laid-out code line: what a label of it takes (the galley's height, rounded the
/// way egui rounds rows), so the lines sit exactly where one label per line would put them.
fn code_row_height(ui: &Ui) -> f32 {
    ui.painter()
        .layout_no_wrap("M".to_owned(), code_font(), egui::Color32::PLACEHOLDER)
        .size()
        .y
}

/// Height of `n` code lines stacked `spacing` apart (`row_h` each), as [`code_lines`] lays them
/// out; an empty list shows one "(nothing)" line.
fn code_height(n: usize, row_h: f32, spacing: f32) -> f32 {
    let n = crate::ui::count_f32(n.max(1));
    n * row_h + (n - 1.0) * spacing
}

/// Columns of indentation every non-blank line of `lines` shares, tabs counted as four.
fn common_indent(lines: &[String]) -> usize {
    lines
        .iter()
        .filter(|l| !l.trim().is_empty())
        .map(|l| {
            l.chars()
                .take_while(|c| c.is_whitespace())
                .map(|c| if c == '\t' { 4 } else { 1 })
                .sum::<usize>()
        })
        .min()
        .unwrap_or(0)
}

/// `line` as painted: tabs as four spaces, its first `indent` columns dropped.
fn shown_line(line: &str, indent: usize) -> String {
    let expanded = line.replace('\t', "    ");
    let skip = expanded
        .char_indices()
        .take(indent)
        .take_while(|(_, c)| *c == ' ')
        .count();
    expanded.chars().skip(skip).collect()
}

/// `spans` of `line` as spans of what [`shown_line`] made of it, `shown`.
fn shown_spans(line: &str, spans: &[Span], shown: &str) -> Vec<Span> {
    /// What a tab is painted as takes this much more than the tab.
    const TAB_GROWS: usize = 3;
    let tabs = |part: &str| part.matches('\t').count();
    let dropped = (line.len() + TAB_GROWS * tabs(line)).saturating_sub(shown.len());
    // The spans are in order, so the tabs before each are those before the last and a few more.
    let (mut seen, mut before) = (0, 0);
    let mut at = |byte: u32| {
        let byte = byte as usize;
        before += tabs(line.get(seen..byte).unwrap_or_default());
        seen = byte.max(seen);
        let moved = (byte + TAB_GROWS * before).saturating_sub(dropped);
        u32::try_from(moved).unwrap_or(u32::MAX)
    };
    let mut moved = spans.to_vec();
    for span in &mut moved {
        span.start = at(span.start);
        span.end = at(span.end);
    }
    keep_within(&mut moved, shown.len());
    moved
}

/// Cuts `spans` to the first `len` bytes of their line.
fn keep_within(spans: &mut Vec<Span>, len: usize) {
    let len = u32::try_from(len).unwrap_or(u32::MAX);
    for span in &mut *spans {
        span.end = span.end.min(len);
    }
    spans.retain(|span| span.start < span.end);
}

/// Where a line too long for its box is cut: before the last whole word or number that fits,
/// so a cut never leaves part of a name or a number looking whole ("25…" of "250"). A word
/// longer than a quarter of what fits is cut where it must be.
fn cut_at_boundary(text: &str, fits: usize) -> usize {
    let chars: Vec<char> = text.chars().collect();
    if fits >= chars.len() {
        return chars.len();
    }
    let word = |c: char| c.is_alphanumeric() || c == '_';
    let mut at = fits;
    while at > 0 && word(chars[at - 1]) && word(chars[at]) {
        at -= 1;
    }
    if at == 0 || fits - at > fits / 4 {
        fits
    } else {
        at
    }
}

/// What a screen reader reads for a block of code lines: its first lines, and how many more.
fn spoken_block(lines: &[String]) -> String {
    const SPOKEN: usize = 100;
    let mut text = lines
        .iter()
        .take(SPOKEN)
        .map(String::as_str)
        .collect::<Vec<_>>()
        .join("\n");
    if lines.len() > SPOKEN {
        use std::fmt::Write as _;
        let _ = write!(text, "\n… and {} more lines", lines.len() - SPOKEN);
    }
    text
}

/// The line numbers beside a block of code.
#[derive(Clone, Copy)]
struct Numbers {
    /// The block's first line.
    first: usize,
    /// The file's last line: its width is every block's, so their code lines up.
    last: usize,
}

/// What is in front of the code of a block of lines.
#[derive(Clone, Copy)]
enum Margin {
    Numbers(Numbers),
    /// Nothing, and the first columns, which all the lines share, are dropped: a nested snippet
    /// uses the box's width for its code.
    Dropped(usize),
}

/// Code lines, one per row, truncated to the width. The block reserves its full height but only
/// the lines inside the visible area are laid out and painted, so a side with thousands of lines
/// costs no more than a short one. `spans` has their syntax colours, over `color`. `name` is what
/// a screen reader calls it. Whether the lines were clicked.
fn code_lines(
    ui: &mut Ui,
    lines: &[String],
    spans: LineSpans<'_>,
    color: egui::Color32,
    margin: Margin,
    name: &str,
) -> bool {
    if lines.is_empty() {
        ui.label(
            RichText::new("(nothing)")
                .size(theme::metrics().small_size)
                .italics()
                .color(palette(ui.ctx()).text_faint),
        );
        return false;
    }
    let (numbers, indent) = match margin {
        Margin::Numbers(numbers) => (Some(numbers), 0),
        Margin::Dropped(indent) => (None, indent),
    };
    let font = code_font();
    let syntax = &palette(ui.ctx()).syntax;
    let row_h = code_row_height(ui);
    let pitch = row_h + ui.spacing().item_spacing.y;
    let width = ui.available_width();
    let gutter = numbers.map_or(0.0, |numbers| {
        ui.painter()
            .layout_no_wrap(
                numbers.last.to_string(),
                number_font(),
                palette(ui.ctx()).text_faint,
            )
            .size()
            .x
            + theme::LG
    });
    let (rect, resp) = ui.allocate_exact_size(
        vec2(
            width,
            code_height(lines.len(), row_h, ui.spacing().item_spacing.y),
        ),
        Sense::click(),
    );
    // The lines are painted, not labels: a screen reader reads them from the block's node, and
    // copying goes through the context menu.
    resp.widget_info(|| {
        egui::WidgetInfo::labeled(egui::WidgetType::Label, true, spoken_block(lines))
    });
    ui.ctx()
        .accesskit_node_builder(resp.id, |node| node.set_label(name));
    menu::context(&resp, |m| {
        if m.item(icon::COPY, "Copy lines").show(m.ui).clicked() {
            m.ui.ctx().copy_text(lines.join("\n"));
        }
    });
    let room = (width - gutter).max(0.0);
    let clip = ui.clip_rect();
    let hover = resp.hover_pos();
    for i in commit_detail::visible_rows(lines.len(), pitch, rect.min.y, clip.min.y, clip.max.y) {
        let mut text = shown_line(&lines[i], indent);
        let mut spans = shown_spans(&lines[i], spans.line(i), &text);
        text.truncate(text.trim_end().len());
        keep_within(&mut spans, text.len());
        let layout = |text: &str, spans: &[Span]| {
            let job = super::diff::code_job(text, spans, color, syntax, &font);
            ui.painter().layout_job(job)
        };
        let full = layout(&text, &spans);
        let elided = full.size().x > room;
        let galley = if elided {
            // The characters that fit beside an ellipsis, then back to a word boundary.
            let ellipsis = ui
                .painter()
                .layout_no_wrap("…".to_owned(), font.clone(), color)
                .size()
                .x;
            let fits = full.rows.first().map_or(0, |row| {
                row.glyphs
                    .iter()
                    .take_while(|g| g.pos.x + g.advance_width <= room - ellipsis)
                    .count()
            });
            let cut = cut_at_boundary(&text, fits);
            let mut shown: String = text.chars().take(cut).collect();
            shown.truncate(shown.trim_end().len());
            keep_within(&mut spans, shown.len());
            shown.push('…');
            layout(&shown, &spans)
        } else {
            full
        };
        let top = rect.min.y + crate::ui::count_f32(i) * pitch;
        // Like a truncated label: the whole line on hover when it does not fit.
        if elided
            && hover.is_some_and(|h| (top..top + row_h).contains(&h.y))
            && let Some(line) = lines.get(i)
        {
            resp.clone().kit_tooltip(line.as_str()).show();
        }
        if let Some(Numbers { first, .. }) = numbers {
            ui.painter().text(
                egui::pos2(rect.min.x + gutter - theme::SM, top + row_h / 2.0),
                egui::Align2::RIGHT_CENTER,
                (first + i).to_string(),
                number_font(),
                palette(ui.ctx()).text_faint,
            );
        }
        ui.painter()
            .galley(egui::pos2(rect.min.x + gutter, top), galley, color);
    }
    resp.clicked()
}

/// What drawing the lines of a version needs, found once for a text.
#[derive(Debug, Clone, Default)]
struct Measure {
    indent: usize,
    /// The lines that may be the widest: the one of the most characters and the one of the most
    /// columns, a wide character taking two.
    widest: [String; 2],
}

impl Measure {
    fn of(lines: &[String]) -> Self {
        /// Where the scripts start whose characters are wider than a code font's.
        const WIDE: char = '\u{1100}';
        let indent = common_indent(lines);
        let shown = |line: &String| shown_line(line, indent).trim_end().to_owned();
        let most = |size: fn(char) -> usize| {
            let line = lines
                .iter()
                .max_by_key(|line| shown(line).chars().map(size).sum::<usize>());
            line.map(shown).unwrap_or_default()
        };
        Self {
            indent,
            widest: [most(|_| 1), most(|c| if c < WIDE { 1 } else { 2 })],
        }
    }

    /// The size of the lines in the current font.
    fn extent(&self, ui: &Ui) -> Extent {
        let width = |line: &String| {
            ui.painter()
                .layout_no_wrap(line.clone(), code_font(), egui::Color32::PLACEHOLDER)
                .size()
                .x
        };
        Extent {
            indent: self.indent,
            width: width(&self.widest[0]).max(width(&self.widest[1])),
        }
    }
}

/// The indentation a version's lines share, and the width of the widest without it.
#[derive(Debug, Clone, Copy, Default)]
struct Extent {
    indent: usize,
    width: f32,
}

/// The [`Extent`] of each version of a conflict.
#[derive(Clone, Copy)]
struct Extents {
    ours: Extent,
    theirs: Extent,
    base: Extent,
}

/// The lines a choice other than one version keeps.
#[derive(Debug, Clone)]
struct Outcome {
    choice: Choice,
    lines: Arc<[String]>,
    measure: Measure,
}

/// What a card shows besides its lines: a result, the ancestor, its sides under each other.
type Shape = (bool, bool, bool);

/// Measured heights of the resolver's conflict cards, so cards out of view are skipped instead
/// of laid out every frame. Common text between cards is always drawn: it only paints its
/// visible lines.
#[derive(Debug, Clone, Default)]
pub struct Layout {
    /// Width and code line height the heights were measured at.
    width: f32,
    row: f32,
    /// Per segment index: the card's state signature and its measured height.
    heights: HashMap<usize, (u64, f32)>,
    /// Card height minus its code lines, learned per shape.
    overhead: HashMap<Shape, f32>,
    /// Per segment index: its current, incoming and ancestor lines.
    measures: HashMap<usize, [Measure; 3]>,
    /// Per segment index: the result of its choice.
    outcomes: HashMap<usize, Outcome>,
}

impl Layout {
    /// A layout with one measured card.
    #[cfg(test)]
    pub fn with_height(segment: usize, signature: u64, height: f32) -> Self {
        let mut l = Self::default();
        l.heights.insert(segment, (signature, height));
        l
    }

    /// Nothing measured.
    #[cfg(test)]
    pub fn is_empty(&self) -> bool {
        self.heights.is_empty() && self.overhead.is_empty()
    }

    fn extents(&mut self, ui: &Ui, segment: usize, region: &ConflictRegion) -> Extents {
        let measures = self.measures.entry(segment).or_insert_with(|| {
            let base = region.base.as_deref().unwrap_or_default();
            [&region.ours, &region.theirs, base].map(Measure::of)
        });
        let [ours, theirs, base] = [0, 1, 2].map(|i| measures[i].extent(ui));
        Extents { ours, theirs, base }
    }

    /// The lines of `choice` for the conflict in `segment`, built when the choice changes.
    fn outcome(
        &mut self,
        ui: &Ui,
        segment: usize,
        region: &ConflictRegion,
        choice: &Choice,
    ) -> (Arc<[String]>, Extent) {
        let build = || {
            let lines = region.resolve(choice);
            Outcome {
                choice: choice.clone(),
                measure: Measure::of(&lines),
                lines: lines.into(),
            }
        };
        let outcome = self.outcomes.entry(segment).or_insert_with(build);
        if outcome.choice != *choice {
            *outcome = build();
        }
        (Arc::clone(&outcome.lines), outcome.measure.extent(ui))
    }

    /// Whether sides whose longest line takes `longest` go under each other: where half the
    /// width is little, or would cut a line, which is where the sides differ as often as not.
    fn stacked(&self, longest: f32) -> bool {
        self.width < SIDES_MIN_WIDTH || longest > self.width / 2.0 - 2.0 * BLOCK_PAD
    }

    /// The height a card is known to have, if it was measured in the same state.
    fn known(&self, segment: usize, signature: u64) -> Option<f32> {
        self.heights
            .get(&segment)
            .filter(|(s, _)| *s == signature)
            .map(|(_, h)| *h)
    }
}

/// The narrowest body whose cards show both sides next to each other.
const SIDES_MIN_WIDTH: f32 = 440.0;
/// Space around each card in the body.
const CARD_GAP: f32 = 8.0;
/// Cards this close to the visible area are drawn anyway.
const OVERSCAN: f32 = 200.0;

/// Lines in the result of `choice`, without building it.
fn result_len(region: &ConflictRegion, choice: &Choice) -> usize {
    let base = region.base.as_ref().map_or(0, Vec::len);
    match choice {
        Choice::Ours => region.ours.len(),
        Choice::Theirs => region.theirs.len(),
        Choice::OursThenTheirs | Choice::TheirsThenOurs => region.ours.len() + region.theirs.len(),
        Choice::Base => base,
        Choice::Custom(t) => t.lines().count(),
    }
}

/// Everything about a card that changes its height.
fn card_signature(r: &Resolver, k: usize, region: &ConflictRegion) -> u64 {
    use std::hash::{Hash, Hasher};
    let mut h = std::collections::hash_map::DefaultHasher::new();
    (r.focus == k).hash(&mut h);
    r.choices
        .get(k)
        .and_then(Option::as_ref)
        .map(|c| (choice_label(c), result_len(region, c)))
        .hash(&mut h);
    (r.show_base && region.base.is_some()).hash(&mut h);
    r.editing
        .as_ref()
        .filter(|(i, _)| *i == k)
        .map(|(_, t)| t.lines().count())
        .hash(&mut h);
    h.finish()
}

/// The code lines of a card: (lines inside the card, card shape).
fn card_lines(
    r: &Resolver,
    k: usize,
    region: &ConflictRegion,
    stacked: bool,
) -> (Vec<usize>, Shape) {
    let choice = r.choices.get(k).cloned().flatten();
    let base_shown = r.show_base && region.base.is_some();
    let mut blocks = if stacked {
        vec![region.ours.len(), region.theirs.len()]
    } else {
        vec![region.ours.len().max(region.theirs.len())]
    };
    if base_shown {
        blocks.push(region.base.as_ref().map_or(0, Vec::len));
    }
    let result = choice.as_ref().filter(|c| shows_result(c, base_shown));
    if let Some(c) = result {
        blocks.push(result_len(region, c));
    }
    (blocks, (result.is_some(), base_shown, stacked))
}

/// A card's height from its code lines and the learned overhead of its shape.
fn estimate_card(layout: &Layout, blocks: &[usize], shape: Shape, row_h: f32) -> f32 {
    let lines: f32 = blocks.iter().map(|n| code_height(*n, row_h, 0.0)).sum();
    // Each version has a strip and room around its lines; the other ways are one strip more.
    let version = strip_height() + 2.0 * theme::SM;
    let versions = crate::ui::count_f32(blocks.len());
    let default = strip_height() + version * versions;
    lines + layout.overhead.get(&shape).copied().unwrap_or(default) + 2.0 * CARD_GAP
}

/// The conflicts in a scroll area of their own.
fn body(ui: &mut Ui, r: &mut Resolver) {
    page(ui, &r.path.clone(), |ui| conflicts(ui, r, |_, _| {}));
}

/// The conflicts among the common text, then whatever `after` adds under them.
fn conflicts(ui: &mut Ui, r: &mut Resolver, after: impl FnOnce(&mut Ui, &mut Resolver)) {
    let Some(Ok(file)) = r.file.clone() else {
        return;
    };
    egui::Frame::new()
        .inner_margin(egui::Margin::symmetric(16, 12))
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.spacing_mut().item_spacing.y = 0.0;
            let width = ui.available_width();
            let row_h = code_row_height(ui);
            #[expect(
                clippy::float_cmp,
                reason = "the cached heights belong to this exact width and line height"
            )]
            let resized = r.layout.width != width || r.layout.row != row_h;
            if resized {
                r.layout.width = width;
                r.layout.row = row_h;
                r.layout.heights.clear();
                r.layout.overhead.clear();
            }
            let near = ui.clip_rect().expand2(vec2(0.0, OVERSCAN));
            let mut k = 0;
            let lines_of = |segment: &Segment| match segment {
                Segment::Common(lines) => lines.len(),
                Segment::Conflict(region) => {
                    region.ours.len()
                        + region.theirs.len()
                        + 3
                        + region.base.as_ref().map_or(0, |base| base.len() + 1)
                }
            };
            let last = file.segments.iter().map(lines_of).sum();
            let count = file.conflicts();
            let mut first = 1;
            for (i, seg) in file.segments.iter().enumerate() {
                let numbers = Numbers { first, last };
                first += lines_of(seg);
                match seg {
                    Segment::Common(lines) => {
                        // Its own id scope: ids inside must not depend on which cards
                        // above were drawn this frame.
                        ui.push_id(("common", i), |ui| {
                            common(ui, r, i, lines, i + 1 == file.segments.len(), numbers);
                        });
                    }
                    Segment::Conflict(region) => {
                        let signature = card_signature(r, k, region);
                        let extents = r.layout.extents(ui, i, region);
                        let longest = extents.ours.width.max(extents.theirs.width);
                        let stacked = r.layout.stacked(longest);
                        let (blocks, shape) = card_lines(r, k, region, stacked);
                        let known = r.layout.known(i, signature);
                        let height = known
                            .unwrap_or_else(|| estimate_card(&r.layout, &blocks, shape, row_h));
                        let top = ui.cursor().min.y;
                        let reveal = r.reveal && r.focus == k;
                        // A card being edited by hand is always drawn: egui drops the
                        // focus of a text field that is not drawn in a frame.
                        let editing = r.editing.as_ref().is_some_and(|(e, _)| *e == k);
                        if !reveal && !editing && (top + height < near.min.y || top > near.max.y) {
                            ui.allocate_space(vec2(width, height));
                        } else {
                            ui.push_id(("conflict", i), |ui| {
                                ui.add_space(CARD_GAP);
                                conflict_block(
                                    ui,
                                    r,
                                    k,
                                    region,
                                    Place {
                                        segment: i,
                                        count,
                                        stacked,
                                        extents,
                                    },
                                );
                                ui.add_space(CARD_GAP);
                            });
                            let measured = ui.cursor().min.y - top;
                            // A click inside the card can change its state while it is
                            // drawn; the height then belongs to neither state, so it is
                            // measured again next frame.
                            if card_signature(r, k, region) != signature {
                                k += 1;
                                continue;
                            }
                            r.layout.heights.insert(i, (signature, measured));
                            let editing = r.editing.as_ref().is_some_and(|(e, _)| *e == k);
                            if !editing {
                                let lines: f32 =
                                    blocks.iter().map(|n| code_height(*n, row_h, 0.0)).sum();
                                r.layout
                                    .overhead
                                    .insert(shape, measured - lines - 2.0 * CARD_GAP);
                            }
                        }
                        k += 1;
                    }
                }
            }
            after(ui, r);
        });
}

/// The name of a block of unchanged lines: which lines of the file it holds.
fn unchanged_name(first: usize, count: usize) -> String {
    if count <= 1 {
        format!("Unchanged line {first}")
    } else {
        format!("Unchanged lines {first} to {}", first + count - 1)
    }
}

/// Unchanged lines between conflicts, long stretches folded.
fn common(
    ui: &mut Ui,
    r: &mut Resolver,
    i: usize,
    lines: &[String],
    last_segment: bool,
    numbers: Numbers,
) {
    let p = palette(ui.ctx());
    let colours = r.colours.clone();
    let spans = |from: usize, count: usize| {
        let colours = colours.as_deref();
        colours.map_or_else(LineSpans::default, |c| c.common(i, from, count))
    };
    if lines.len() > FOLD && !r.expanded.contains(&i) {
        let first = if i == 0 { &[][..] } else { &lines[..KEEP] };
        let last = if last_segment {
            &[][..]
        } else {
            &lines[lines.len() - KEEP..]
        };
        if !first.is_empty() {
            code_lines(
                ui,
                first,
                spans(0, first.len()),
                p.text,
                Margin::Numbers(numbers),
                &unchanged_name(numbers.first, first.len()),
            );
        }
        let hidden = lines.len() - first.len() - last.len();
        ui.add_space(2.0);
        let hidden = crate::number_format::count(ui, hidden);
        if Button::new(format!("{hidden} unchanged lines"))
            .ghost()
            .size(Size::Sm)
            .icon(icon::DOTS_THREE)
            .tooltip("Show the unchanged lines")
            .show(ui)
            .clicked()
        {
            r.expanded.insert(i);
        }
        ui.add_space(2.0);
        if !last.is_empty() {
            let from = numbers.first + lines.len() - last.len();
            code_lines(
                ui,
                last,
                spans(lines.len() - last.len(), last.len()),
                p.text,
                Margin::Numbers(Numbers {
                    first: from,
                    ..numbers
                }),
                &unchanged_name(from, last.len()),
            );
        }
    } else if !lines.is_empty() {
        code_lines(
            ui,
            lines,
            spans(0, lines.len()),
            p.text,
            Margin::Numbers(numbers),
            &unchanged_name(numbers.first, lines.len()),
        );
    }
}

/// The button that picks (or, when it is already picked, clears) one choice: a check in front of
/// the chosen one.
fn choice_button(label: &str, on: bool, key: impl std::hash::Hash + std::fmt::Debug) -> Button {
    let b = Button::new(label).size(Size::Sm).id_salt(key);
    if on { b.icon(icon::CHECK) } else { b }
}

/// Room between a block's edge and what is in it.
const BLOCK_PAD: f32 = theme::MD;

/// Height of the strip that names a version of the conflict.
fn strip_height() -> f32 {
    theme::metrics().control_sm + theme::SM
}

/// One version of a conflict: a strip with its name, what it is (`detail`, a branch or a
/// commit) and its button at the right, then its lines, dimmed when another version was chosen.
struct Version<'a> {
    title: &'a str,
    detail: &'a str,
    lines: &'a [String],
    /// Their syntax colours, left out when dimmed.
    spans: LineSpans<'a>,
    dimmed: bool,
    extent: Extent,
    /// Another version is above it, so its strip has a line on top.
    below: bool,
    /// Rounded where the strip meets a corner of the block.
    corners: egui::CornerRadius,
    /// What a screen reader calls the lines.
    name: &'a str,
}

impl Version<'_> {
    /// Draws the version `width` wide; `button` adds the strip's button. Whether its lines were
    /// clicked.
    fn show(&self, ui: &mut Ui, width: f32, button: impl FnOnce(&mut Ui)) -> bool {
        let p = palette(ui.ctx());
        let s = theme::surfaces(ui.ctx());
        let m = theme::metrics();
        ui.vertical(|ui| {
            ui.set_width(width);
            let (strip, _) = ui.allocate_exact_size(vec2(width, strip_height()), Sense::hover());
            ui.painter().rect_filled(strip, self.corners, s.pane_header);
            if self.below {
                paint::seam_h(ui.painter(), strip.x_range(), strip.top() + 0.5, s.border);
            }
            if p.strict {
                paint::seam_h(
                    ui.painter(),
                    strip.x_range(),
                    strip.bottom() - 0.5,
                    s.border,
                );
            }
            let mut row = ui.new_child(
                egui::UiBuilder::new()
                    .max_rect(strip.shrink2(vec2(BLOCK_PAD, 0.0)))
                    .layout(egui::Layout::right_to_left(egui::Align::Center)),
            );
            button(&mut row);
            row.add_space(theme::SM);
            row.with_layout(egui::Layout::left_to_right(egui::Align::Center), |ui| {
                ui.spacing_mut().item_spacing.x = theme::SM;
                ui.label(
                    RichText::new(self.title)
                        .font(FontId::new(m.meta_size, theme::semibold()))
                        .color(p.text),
                );
                if !self.detail.is_empty() && ui.available_width() >= DETAIL_MIN_WIDTH {
                    let detail = RichText::new(self.detail).size(m.meta_size);
                    ui.add(egui::Label::new(detail.color(p.text_dim)).truncate())
                        .kit_tooltip(self.detail)
                        .show();
                }
            });
            egui::Frame::new()
                .inner_margin(egui::Margin::symmetric(
                    crate::ui::points_i8(BLOCK_PAD),
                    crate::ui::points_i8(theme::SM),
                ))
                .show(ui, |ui| {
                    let (color, spans) = if self.dimmed {
                        (p.text_faint, LineSpans::default())
                    } else {
                        (p.text, self.spans)
                    };
                    let room = ui.available_width();
                    let margin = Margin::Dropped(self.extent.indent);
                    if self.extent.width <= room {
                        ui.set_width(room);
                        return code_lines(ui, self.lines, spans, color, margin, self.name);
                    }
                    // The end of a line may be all that differs: it can be scrolled to. egui
                    // keeps the bar of a block that goes on below the view at the view's
                    // edge, so one that starts below it must have none.
                    let below = ui.cursor().top() + code_row_height(ui) > ui.clip_rect().bottom();
                    ui.spacing_mut().scroll = theme::solid_scroll();
                    let area = egui::ScrollArea::horizontal()
                        .id_salt(self.name)
                        .auto_shrink([false, true])
                        .scroll_bar_visibility(if below {
                            egui::scroll_area::ScrollBarVisibility::AlwaysHidden
                        } else {
                            egui::scroll_area::ScrollBarVisibility::VisibleWhenNeeded
                        })
                        .show(ui, |ui| {
                            ui.set_width(self.extent.width.ceil() + 1.0);
                            code_lines(ui, self.lines, spans, color, margin, self.name)
                        });
                    if below {
                        ui.add_space(ui.spacing().scroll.allocated_width());
                    }
                    // A line that goes on says so where it is cut.
                    let seen = area.inner_rect;
                    if area.state.offset.x + seen.width() < area.content_size.x - 1.0 {
                        // The area is as tall as the room below it, not as its lines.
                        let spacing = ui.spacing().item_spacing.y;
                        let lines = code_height(self.lines.len(), code_row_height(ui), spacing);
                        let rows = egui::Rangef::new(seen.top(), seen.top() + lines);
                        super::diff::fade_edge(ui.painter(), rows, seen.right(), s.pane);
                    }
                    area.inner
                })
                .inner
        })
        .inner
    }
}

/// Less room than this shows no more of a branch's name than the mark that it is cut.
const DETAIL_MIN_WIDTH: f32 = 40.0;

/// Whether the result of `choice` is shown under the versions: one that is a version already on
/// screen is not repeated.
fn shows_result(choice: &Choice, base_shown: bool) -> bool {
    match choice {
        Choice::Ours | Choice::Theirs => false,
        Choice::Base => !base_shown,
        _ => true,
    }
}

/// How a conflict is drawn among the file's others.
#[derive(Clone, Copy)]
struct Place {
    /// Which segment of the file it is.
    segment: usize,
    /// How many conflicts the file has.
    count: usize,
    /// Its sides are under each other.
    stacked: bool,
    extents: Extents,
}

/// One conflict, in the flow of the file: its versions side by side, the ancestor and the result
/// under them, and the other ways to resolve it along the bottom. Every version has its name and
/// its button in one strip, so nothing is boxed twice.
fn conflict_block(ui: &mut Ui, r: &mut Resolver, k: usize, region: &ConflictRegion, place: Place) {
    let Place {
        segment,
        count,
        stacked,
        extents,
    } = place;
    let p = palette(ui.ctx());
    let s = theme::surfaces(ui.ctx());
    let focused = r.focus == k;
    // While its text is being written, no version is the chosen one.
    let editing = r.editing.as_ref().is_some_and(|(open, _)| *open == k);
    let choice = r.choices.get(k).cloned().flatten().filter(|_| !editing);
    let colours = r.colours.clone();
    let spans = |choice: &Choice| {
        let colours: Option<&ConflictColours> = colours.as_deref();
        colours.map_or_else(LineSpans::default, |c| {
            c.version(segment, k, region, choice)
        })
    };
    // Where the keys act; with one conflict there is nothing to tell apart.
    let edge = if focused && count > 1 {
        p.accent
    } else {
        s.border
    };
    let radius = theme::metrics().radius;
    let inner = radius.saturating_sub(1);
    let mut picked: Option<Choice> = None;
    // A click anywhere but on a button makes it the conflict the keys act on. It takes no Tab
    // stop: the keys move between conflicts.
    let mut clicked = false;
    let ground = egui::UiBuilder::new()
        .id_salt(("conflict-block", k))
        .sense(Sense::CLICK);
    let block = ui.scope_builder(ground, |ui| {
        let frame = egui::Frame::new()
            .stroke(egui::Stroke::new(1.0, edge))
            .corner_radius(radius);
        frame.show(ui, |ui| {
            let whole = ui.available_width();
            ui.set_width(whole);
            ui.spacing_mut().item_spacing = egui::Vec2::ZERO;
            let (width, sides) = if stacked {
                (whole, egui::Layout::top_down(egui::Align::Min))
            } else {
                (whole / 2.0, egui::Layout::left_to_right(egui::Align::Min))
            };
            let shown = ui.with_layout(sides, |ui| {
                for (title, label, lines, extent, side, command) in [
                    (
                        "Current",
                        &region.ours_label,
                        &region.ours,
                        extents.ours,
                        Choice::Ours,
                        crate::keymap::Command::TakeOurs,
                    ),
                    (
                        "Incoming",
                        &region.theirs_label,
                        &region.theirs,
                        extents.theirs,
                        Choice::Theirs,
                        crate::keymap::Command::TakeTheirs,
                    ),
                ] {
                    let on = choice.as_ref() == Some(&side);
                    let left_out = match &choice {
                        Some(Choice::Ours | Choice::Theirs) => !on,
                        Some(Choice::Base | Choice::Custom(_)) => true,
                        _ => false,
                    };
                    clicked |= Version {
                        title,
                        detail: side_label(label, &side, r.current.as_deref()),
                        lines,
                        spans: spans(&side),
                        dimmed: left_out,
                        extent,
                        below: stacked && side == Choice::Theirs,
                        corners: if side == Choice::Ours {
                            egui::CornerRadius {
                                nw: inner,
                                ne: if stacked { inner } else { 0 },
                                sw: 0,
                                se: 0,
                            }
                        } else {
                            egui::CornerRadius {
                                ne: if stacked { 0 } else { inner },
                                ..egui::CornerRadius::ZERO
                            }
                        },
                        name: &format!("{title} version"),
                    }
                    .show(ui, width, |ui| {
                        let (accept, tip) = accept_label(title, on);
                        if choice_button(&accept, on, ("keep", title))
                            .enabled(!r.read_only)
                            .disabled_reason(READ_ONLY)
                            .tooltip(tip)
                            .shortcut(command)
                            .show_shortcut(width >= SIDE_SHORTCUT_WIDTH)
                            .show(ui)
                            .clicked()
                        {
                            picked = Some(side);
                        }
                    });
                }
            });
            if !stacked {
                let sides = shown.response.rect;
                paint::seam_v(ui.painter(), sides.center().x, sides.y_range(), s.border);
            }
            if r.show_base
                && let Some(base) = &region.base
            {
                let on = matches!(choice, Some(Choice::Base));
                clicked |= Version {
                    title: "Ancestor",
                    detail: &region.base_label,
                    lines: base,
                    spans: spans(&Choice::Base),
                    dimmed: choice.is_some() && !on,
                    extent: extents.base,
                    below: true,
                    corners: egui::CornerRadius::ZERO,
                    name: "Ancestor",
                }
                .show(ui, whole, |ui| {
                    let (accept, tip) = accept_label("Ancestor", on);
                    if choice_button(&accept, on, "keep-ancestor")
                        .enabled(!r.read_only)
                        .disabled_reason(READ_ONLY)
                        .tooltip(tip)
                        .shortcut(crate::keymap::Command::TakeBase)
                        .show(ui)
                        .clicked()
                    {
                        picked = Some(Choice::Base);
                    }
                });
            }
            hand_edit(ui, r, k);
            if let Some(c) = r.choices.get(k).cloned().flatten()
                && shows_result(&c, r.show_base && region.base.is_some())
                && r.editing.as_ref().is_none_or(|(i, _)| *i != k)
            {
                let (lines, extent) = r.layout.outcome(ui, segment, region, &c);
                clicked |= Version {
                    title: "Result",
                    detail: choice_label(&c),
                    lines: &lines,
                    spans: spans(&c),
                    dimmed: false,
                    extent,
                    below: true,
                    corners: egui::CornerRadius::ZERO,
                    name: "Result",
                }
                .show(ui, whole, |_| {});
            }
            seam_above(ui);
            other_ways(ui, r, k, count, &mut picked);
        });
    });
    if let Some(picked) = picked {
        if editing {
            r.close_editor();
        }
        if let Some(slot) = r.choices.get_mut(k) {
            // The choice that is already made is taken back.
            *slot = Some(picked).filter(|picked| editing || slot.as_ref() != Some(picked));
        }
        r.focus = k;
    }
    let response = block.response;
    ui.ctx().accesskit_node_builder(response.id, |node| {
        node.set_role(egui::accesskit::Role::Group);
        node.set_label(block_name(k, count, choice.as_ref()));
    });
    if clicked || response.clicked() {
        r.focus = k;
    }
    if focused && r.reveal {
        response.scroll_to_me(Some(egui::Align::Center));
        r.reveal = false;
    }
}

/// What the button of the version called `title` says, before and after it is chosen, and its
/// tooltip: choosing it again takes the choice back.
fn accept_label(title: &str, chosen: bool) -> (String, String) {
    if chosen {
        (format!("{title} accepted"), "Undo this choice".to_owned())
    } else {
        let accept = format!("Accept {}", title.to_lowercase());
        (accept.clone(), accept)
    }
}

/// The narrowest side whose button shows its key.
const SIDE_SHORTCUT_WIDTH: f32 = 260.0;

fn seam_above(ui: &Ui) {
    let line = theme::surfaces(ui.ctx()).border;
    paint::seam_h(
        ui.painter(),
        ui.max_rect().x_range(),
        ui.cursor().top() + 0.5,
        line,
    );
}

/// What a screen reader calls a conflict.
fn block_name(k: usize, count: usize, choice: Option<&Choice>) -> String {
    let state = choice.map_or("unresolved", choice_label);
    format!("Conflict {} of {count}, {state}", k + 1)
}

/// The strip along the bottom of a conflict: both versions, or a text of one's own, and which
/// conflict this is where the file has several.
fn other_ways(ui: &mut Ui, r: &mut Resolver, k: usize, count: usize, picked: &mut Option<Choice>) {
    let p = palette(ui.ctx());
    let m = theme::metrics();
    let editing = r.editing.as_ref().is_some_and(|(i, _)| *i == k);
    let choice = r.choices.get(k).cloned().flatten().filter(|_| !editing);
    let (row, _) =
        ui.allocate_exact_size(vec2(ui.available_width(), strip_height()), Sense::hover());
    // Ghost buttons have padding of their own: their text starts where the code does.
    let inset = (BLOCK_PAD - m.button_pad_x_sm).max(0.0);
    let mut ui = ui.new_child(
        egui::UiBuilder::new()
            .max_rect(row.shrink2(vec2(inset, 0.0)))
            .layout(egui::Layout::left_to_right(egui::Align::Center)),
    );
    let ui = &mut ui;
    ui.spacing_mut().item_spacing.x = theme::XS;
    let both = matches!(
        choice,
        Some(Choice::OursThenTheirs | Choice::TheirsThenOurs)
    );
    let mut button = Button::new("Accept both")
        .ghost()
        .size(Size::Sm)
        .enabled(!r.read_only)
        .disabled_reason(READ_ONLY)
        .caret()
        .id_salt(("both", k));
    if both {
        button = button.icon(icon::CHECK);
    }
    menu::menu(&button.show(ui), |m| {
        for (label, order, command) in [
            (
                "Current first",
                Choice::OursThenTheirs,
                crate::keymap::Command::TakeBoth,
            ),
            (
                "Incoming first",
                Choice::TheirsThenOurs,
                crate::keymap::Command::TakeBothTheirsFirst,
            ),
        ] {
            let on = choice.as_ref() == Some(&order);
            if m.item("", label)
                .shortcut(command)
                .checked(on)
                .show(m.ui)
                .clicked()
            {
                *picked = Some(order);
            }
        }
    });
    let custom = matches!(choice, Some(Choice::Custom(_)));
    let edit = Button::new("Edit")
        .ghost()
        .size(Size::Sm)
        .icon(if custom {
            icon::CHECK
        } else {
            icon::PENCIL_SIMPLE
        })
        .tooltip("Write the result by hand")
        .id_salt("edit")
        .enabled(!editing && !r.read_only)
        .disabled_reason(if editing { "Editing above" } else { READ_ONLY });
    if edit.show(ui).clicked() && !editing {
        r.edit(k);
    }
    if count > 1 {
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            ui.add_space(BLOCK_PAD - inset);
            let place = RichText::new(format!("{} of {count}", k + 1)).size(m.meta_size);
            ui.label(place.color(p.text_faint));
        });
    }
}

/// The field for a text of one's own while conflict `k` is edited by hand.
fn hand_edit(ui: &mut Ui, r: &mut Resolver, k: usize) {
    let read_only = r.read_only;
    let Some((_, text)) = r.editing.as_mut().filter(|(i, _)| *i == k) else {
        return;
    };
    let focus = std::mem::take(&mut r.focus_editor);
    seam_above(ui);
    let mut apply = false;
    let mut cancel = false;
    egui::Frame::new()
        .inner_margin(crate::ui::points_i8(BLOCK_PAD))
        .show(ui, |ui| {
            ui.spacing_mut().item_spacing = egui::Vec2::splat(theme::SM);
            let area = CodeArea::new(text)
                .rows(3..=16)
                .name("Resolved text")
                .id_salt(("hand-edit", k))
                .show(ui);
            if focus {
                area.response.request_focus();
            }
            apply = area.value;
            ui.horizontal(|ui| {
                apply |= Button::new("Use this text")
                    .primary()
                    .enabled(!read_only)
                    .disabled_reason(READ_ONLY)
                    .size(Size::Sm)
                    .show(ui)
                    .clicked();
                cancel = Button::new("Cancel")
                    .ghost()
                    .size(Size::Sm)
                    .show(ui)
                    .clicked();
            });
        });
    if apply && !read_only {
        let text = text.clone();
        if let Some(slot) = r.choices.get_mut(k) {
            *slot = Some(Choice::Custom(text));
        }
    }
    if (apply && !read_only) || cancel {
        r.editing = None;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fmt::Write as _;

    use canopy_core::ConflictFile;

    /// `n` conflicts of `lines` lines a side, each after a few common lines.
    fn text(n: usize, lines: usize) -> String {
        let mut s = String::new();
        for c in 0..n {
            let _ = writeln!(s, "common {c}");
            s.push_str("<<<<<<< HEAD\n");
            for l in 0..lines {
                let _ = writeln!(s, "ours {c}.{l}");
            }
            s.push_str("=======\n");
            for l in 0..lines {
                let _ = writeln!(s, "theirs {c}.{l}");
            }
            s.push_str(">>>>>>> topic\n");
        }
        s
    }

    fn context() -> egui::Context {
        let ctx = egui::Context::default();
        crate::ui::fonts::install(&ctx);
        ctx
    }

    fn frame(ctx: &egui::Context, r: &mut Resolver) {
        let input = egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(
                egui::Pos2::ZERO,
                vec2(1000.0, 800.0),
            )),
            ..Default::default()
        };
        ctx.run_ui(input, |ui| {
            egui::CentralPanel::default().show(ui, |ui| body(ui, r));
        })
        .drop_without_applying_deltas();
    }

    #[test]
    fn compact_resolver_code_never_paints_over_its_footer() {
        let ctx = context();
        theme::apply(&ctx, theme::ThemeId::Midnight, theme::Appearance::STILL);
        let mut r = Resolver::new("f".into());
        r.reload(None, Ok(Arc::new(ConflictFile::parse(&text(1, 5)))));
        let screen = egui::Rect::from_min_size(egui::Pos2::ZERO, vec2(360.0, 200.0));
        for frame in 0..4 {
            let mut output = ctx.run_ui(
                egui::RawInput {
                    screen_rect: Some(screen),
                    ..Default::default()
                },
                |ui| {
                    egui::CentralPanel::default()
                        .frame(egui::Frame::NONE)
                        .show(ui, |ui| {
                            header(ui, &mut r, std::path::Path::new("f"), &mut Vec::new());
                            footer(ui, &mut r, &mut Vec::new());
                            body(ui, &mut r);
                        });
                },
            );
            output.textures_delta.clear();
            let footer = egui::containers::panel::PanelState::load(
                &ctx,
                egui::Id::new(("resolve-footer", &r.path)),
            )
            .expect("resolver footer");
            if frame >= 2 {
                assert!(
                    screen.contains_rect(footer.outer_rect),
                    "frame {frame}: {:?} outside {screen:?}",
                    footer.outer_rect
                );
                for shape in &output.shapes {
                    if let egui::Shape::Text(text) = &shape.shape
                        && (text.galley.text().starts_with("common ")
                            || text.galley.text().starts_with("ours ")
                            || text.galley.text().starts_with("theirs "))
                    {
                        assert!(
                            shape.clip_rect.max.y <= footer.outer_rect.min.y,
                            "code clip {:?} enters footer {:?}",
                            shape.clip_rect,
                            footer.outer_rect
                        );
                    }
                }
            }
        }
    }

    /// #253: a notification card that arrives with the resolver open (the conflict notice that
    /// took the user there) leaves Save as resolved and Save progress clickable.
    #[test]
    fn notification_cards_leave_the_resolver_footer_clear() {
        use crate::ui::toast::{ToastKind, Toasts, Topic};
        let ctx = context();
        theme::apply(&ctx, theme::ThemeId::Midnight, theme::Appearance::STILL);
        let mut r = Resolver::new("f".into());
        r.reload(None, Ok(Arc::new(ConflictFile::parse(&text(1, 2)))));
        let mut toasts = Toasts::default();
        toasts.push(
            &ctx,
            ToastKind::Attention,
            Topic::Attention,
            "Cherry-picking stopped on conflicts",
            "Resolve each conflicted file in Changes, then finish there, or abort to go back to where you were.",
        );
        for frame in 0..3 {
            let mut output = ctx.run_ui(
                egui::RawInput {
                    screen_rect: Some(egui::Rect::from_min_size(
                        egui::Pos2::ZERO,
                        vec2(1000.0, 800.0),
                    )),
                    time: Some(f64::from(frame) * 0.05),
                    ..Default::default()
                },
                |ui| {
                    egui::CentralPanel::default().show(ui, |ui| {
                        footer(ui, &mut r, &mut Vec::new());
                        body(ui, &mut r);
                    });
                    toasts.show(ui.ctx());
                },
            );
            output.textures_delta.clear();
        }
        let footer = egui::containers::panel::PanelState::load(
            &ctx,
            egui::Id::new(("resolve-footer", &r.path)),
        )
        .expect("resolver footer");
        let stack = ctx
            .memory(|m| m.area_rect(egui::Id::new("notifications")))
            .expect("the card");
        assert!(
            !stack.intersects(footer.outer_rect),
            "card {stack:?} over footer {:?}",
            footer.outer_rect
        );
    }

    /// #253: a stash applied with conflicts names its sides as other conflicts do, not by git's
    /// own labels for them ("Updated upstream", "Stashed changes").
    #[test]
    fn stash_conflict_sides_are_named_like_other_conflicts() {
        assert_eq!(
            side_label("Updated upstream", &Choice::Ours, Some("main")),
            "main"
        );
        assert_eq!(
            side_label("Stashed changes", &Choice::Theirs, Some("main")),
            "stash"
        );
        assert_eq!(side_label("Updated upstream", &Choice::Ours, None), "");
        // As before: HEAD is the checked-out branch, other labels stay as git wrote them.
        assert_eq!(side_label("HEAD", &Choice::Ours, Some("main")), "main");
        assert_eq!(
            side_label(
                "008ae4d (feat(retry): use backoff)",
                &Choice::Theirs,
                Some("main")
            ),
            "008ae4d (feat(retry): use backoff)"
        );
        assert_eq!(side_label("HEAD", &Choice::Theirs, Some("main")), "HEAD");
    }

    #[test]
    fn the_resolver_keeps_decorative_status_icons_out_of_accessibility() {
        let path = "src/conflicted.bin";
        let error = "This file is not UTF-8";
        for markers_removed in [false, true] {
            let ctx = context();
            theme::apply(&ctx, theme::ThemeId::Midnight, theme::Appearance::STILL);
            ctx.enable_accesskit();
            let (worker, _, _) = crate::worker::Worker::detached();
            let mut tab = RepoTab::with_worker(
                "resolver-fixture".into(),
                100,
                crate::settings::DiffPrefs::default(),
                worker,
            );
            let mut resolver = Resolver::new(path.into());
            resolver.reload(
                Some(ConflictKind::BothModified),
                if markers_removed {
                    Ok(Arc::new(ConflictFile::parse(
                        "Resolved in an external editor\n",
                    )))
                } else {
                    Err(error.into())
                },
            );
            tab.resolver = Some(resolver);
            let mut actions = Vec::new();
            let mut output = ctx.run_ui(
                egui::RawInput {
                    screen_rect: Some(egui::Rect::from_min_size(
                        egui::Pos2::ZERO,
                        vec2(1000.0, 800.0),
                    )),
                    ..Default::default()
                },
                |ui| show(ui, &mut tab, &mut actions),
            );
            output.textures_delta.clear();
            let painted = |glyph| {
                output
                    .shapes
                    .iter()
                    .filter(|shape| {
                        matches!(
                            &shape.shape, egui::Shape::Text(text) if text.galley.text() == glyph
                        )
                    })
                    .count()
            };
            assert_eq!(painted(icon::GIT_DIFF), usize::from(!markers_removed));
            assert_eq!(painted(icon::CHECK_CIRCLE), usize::from(markers_removed));
            let tree = output
                .platform_output
                .accesskit_update
                .expect("resolver accessibility tree");
            let exposed: Vec<_> = tree
                .nodes
                .iter()
                .map(|(_, node)| node)
                .filter(|node| !node.is_hidden())
                .collect();
            let named = |label| {
                assert!(
                    exposed
                        .iter()
                        .any(|node| node.label() == Some(label) || node.value() == Some(label)),
                    "{label:?} must remain named"
                );
            };
            named("conflicted.bin");
            named("Open in editor");
            if markers_removed {
                named("No conflict markers left");
                named("Mark resolved");
            } else {
                named("Canopy cannot show this file line by line");
                named(error);
                named("Keep current version");
                named("Keep incoming version");
            }
            let private_only: Vec<_> = exposed
                .iter()
                .flat_map(|node| [node.label(), node.value()].into_iter().flatten())
                .filter(|text| {
                    !text.trim().is_empty()
                        && text
                            .trim()
                            .chars()
                            .all(|c| ('\u{E000}'..='\u{F8FF}').contains(&c))
                })
                .collect();
            assert!(
                private_only.is_empty(),
                "decorative glyphs must not be exposed: {private_only:?}"
            );
            assert!(
                actions.is_empty(),
                "rendering the resolver makes no choices"
            );
        }
    }

    /// What a whole-file choice for a conflict of `kind` shows: the button labels painted, and
    /// the buttons a screen reader finds (one node per widget id).
    fn whole_file_buttons(kind: ConflictKind) -> (Vec<String>, usize) {
        let ctx = context();
        theme::apply(&ctx, theme::ThemeId::Midnight, theme::Appearance::STILL);
        ctx.enable_accesskit();
        let mut r = Resolver::new("f".into());
        r.reload(Some(kind), Ok(Arc::new(ConflictFile::parse("a\n"))));
        let mut painted = Vec::new();
        let mut nodes = 0;
        for _ in 0..2 {
            let mut output = ctx.run_ui(
                egui::RawInput {
                    screen_rect: Some(egui::Rect::from_min_size(
                        egui::Pos2::ZERO,
                        vec2(1000.0, 800.0),
                    )),
                    ..Default::default()
                },
                |ui| {
                    egui::CentralPanel::default().show(ui, |ui| {
                        whole_file(ui, &r, None, &mut Vec::new());
                    });
                },
            );
            output.textures_delta.clear();
            painted = output
                .shapes
                .iter()
                .filter_map(|c| match &c.shape {
                    egui::Shape::Text(t) => Some(t.galley.text().to_owned()),
                    _ => None,
                })
                .filter(|t| (t.starts_with("Delete") || t.starts_with("Keep")) && !t.ends_with('.'))
                .collect();
            nodes = output.platform_output.accesskit_update.map_or(0, |u| {
                u.nodes
                    .iter()
                    .filter(|(_, n)| n.role() == egui::accesskit::Role::Button)
                    .count()
            });
        }
        (painted, nodes)
    }

    #[test]
    fn a_file_both_sides_deleted_offers_one_delete() {
        let (painted, nodes) = whole_file_buttons(ConflictKind::BothDeleted);
        assert_eq!(painted, ["Delete it"], "one button, not two the same");
        assert_eq!(nodes, 1);
        let (painted, nodes) = whole_file_buttons(ConflictKind::DeletedByThem);
        assert_eq!(
            painted.len(),
            2,
            "a real choice keeps both sides: {painted:?}"
        );
        assert_eq!(nodes, 2, "each side its own widget");
    }

    /// QV2-4: a side's preview drops the indentation its lines share, and a line that does not
    /// fit is cut before a word or number, never inside one.
    #[test]
    fn a_reused_preview_buffer_renders_changed_indentation() {
        let ctx = context();
        theme::apply(&ctx, theme::ThemeId::Midnight, theme::Appearance::STILL);
        let render = |lines: &[String]| {
            let mut output = ctx.run_ui(
                egui::RawInput {
                    screen_rect: Some(egui::Rect::from_min_size(
                        egui::Pos2::ZERO,
                        vec2(1000.0, 800.0),
                    )),
                    ..Default::default()
                },
                |ui| {
                    egui::CentralPanel::default().show(ui, |ui| {
                        let color = palette(ui.ctx()).text;
                        let margin = Margin::Dropped(Measure::of(lines).indent);
                        code_lines(ui, lines, LineSpans::default(), color, margin, "preview");
                    });
                },
            );
            output.textures_delta.clear();
            output
                .shapes
                .into_iter()
                .filter_map(|shape| match shape.shape {
                    egui::Shape::Text(text) => Some(text.galley.text().to_owned()),
                    _ => None,
                })
                .collect::<Vec<_>>()
        };
        let mut lines = vec!["        first".to_owned(), "        second".to_owned()];
        let address = lines.as_ptr();
        assert!(render(&lines).iter().any(|text| text == "second"));
        lines[0].clear();
        lines[0].push_str("first");
        assert_eq!(lines.as_ptr(), address, "reuse the same preview allocation");
        assert!(render(&lines).iter().any(|text| text == "        second"));
    }

    #[test]
    fn previews_drop_shared_indentation_and_cut_between_words() {
        let lines: Vec<String> = [
            "        Self { attempts: 4, backoff_ms: 250 }",
            "",
            "\t    nested",
        ]
        .map(str::to_owned)
        .to_vec();
        assert_eq!(
            common_indent(&lines),
            8,
            "blank lines do not count; a tab is four"
        );
        assert_eq!(
            shown_line(&lines[0], 8),
            "Self { attempts: 4, backoff_ms: 250 }"
        );
        assert_eq!(shown_line(&lines[2], 8), "nested");
        let text = "backoff_ms: 250 }";
        // 14 characters fit: "backoff_ms: 25" would cut the number; the cut goes before it.
        assert_eq!(cut_at_boundary(text, 14), 12);
        assert_eq!(cut_at_boundary(text, 15), 15, "after the whole number");
        assert_eq!(cut_at_boundary(text, 40), text.chars().count());
        // One long word is cut where it must be.
        assert_eq!(cut_at_boundary("aaaaaaaaaaaaaaaaaaaa", 10), 10);

        // Changing the same block in place must update its indentation: pointers and
        // lengths alone are not reliable cache keys after a conflict reload.
        let mut changed = lines;
        changed[0] = "no indent".to_owned();
        assert_eq!(common_indent(&changed), 0);
    }

    /// A11Y-1: a conflict's code blocks are named and their text reaches a screen reader.
    #[test]
    fn conflict_code_blocks_are_named_and_spoken() {
        use egui::accesskit::{Action as AkAction, Role};
        let ctx = context();
        theme::apply(&ctx, theme::ThemeId::Midnight, theme::Appearance::STILL);
        ctx.enable_accesskit();
        let mut r = Resolver::new("f".into());
        r.reload(None, Ok(Arc::new(ConflictFile::parse(&text(1, 2)))));
        let mut nodes = Vec::new();
        for _ in 0..3 {
            let mut out = ctx.run_ui(
                egui::RawInput {
                    screen_rect: Some(egui::Rect::from_min_size(
                        egui::Pos2::ZERO,
                        vec2(1000.0, 800.0),
                    )),
                    ..Default::default()
                },
                |ui| {
                    egui::CentralPanel::default().show(ui, |ui| body(ui, &mut r));
                },
            );
            out.textures_delta.clear();
            nodes = out
                .platform_output
                .accesskit_update
                .map(|u| u.nodes.into_iter().map(|(_, n)| n).collect())
                .unwrap_or_default();
        }
        let block = |name: &str| {
            nodes
                .iter()
                .find(|n| n.label() == Some(name))
                .and_then(|n| n.value().map(str::to_owned))
        };
        assert_eq!(
            block("Current version").as_deref(),
            Some("ours 0.0\nours 0.1")
        );
        assert_eq!(
            block("Incoming version").as_deref(),
            Some("theirs 0.0\ntheirs 0.1")
        );
        assert_eq!(block("Unchanged line 1").as_deref(), Some("common 0"));
        let unnamed: Vec<_> = nodes
            .iter()
            .filter(|n| n.supports_action(AkAction::Click) || n.supports_action(AkAction::Focus))
            .filter(|n| !matches!(n.role(), Role::Window | Role::GenericContainer))
            .filter(|n| n.label().is_none_or(str::is_empty) && n.value().is_none())
            .map(|n| format!("{:?}", n.role()))
            .collect();
        assert!(unnamed.is_empty(), "unnamed operable nodes: {unnamed:?}");
    }

    #[test]
    fn only_cards_near_the_view_are_laid_out() {
        let ctx = context();
        let mut r = Resolver::new("f".into());
        r.reload(None, Ok(Arc::new(ConflictFile::parse(&text(300, 5)))));
        frame(&ctx, &mut r);
        frame(&ctx, &mut r);
        let measured = r.layout.heights.len();
        assert!(measured > 0 && measured < 20, "{measured} cards laid out");
        // A card far below is laid out when keyboard focus reveals it, so it can scroll there.
        r.focus = 250;
        r.reveal = true;
        frame(&ctx, &mut r);
        assert!(r.layout.heights.contains_key(&(2 * 250 + 1)));
        assert!(!r.reveal);
    }

    /// Sides are next to each other only where no line of either is cut.
    #[test]
    fn sides_go_under_each_other_when_half_the_width_would_cut_a_line() {
        let ctx = context();
        theme::apply(&ctx, theme::ThemeId::Midnight, theme::Appearance::STILL);
        let tops = |line: &str| {
            let text = format!("<<<<<<< a\n{line}4\n=======\n{line}5\n>>>>>>> b\n");
            let mut r = Resolver::new("f".into());
            r.reload(None, Ok(Arc::new(ConflictFile::parse(&text))));
            let mut output = ctx.run_ui(
                egui::RawInput {
                    screen_rect: Some(egui::Rect::from_min_size(
                        egui::Pos2::ZERO,
                        vec2(1000.0, 800.0),
                    )),
                    ..Default::default()
                },
                |ui| {
                    egui::CentralPanel::default().show(ui, |ui| body(ui, &mut r));
                },
            );
            output.textures_delta.clear();
            ["4", "5"].map(|end| {
                let whole = format!("{line}{end}");
                let drawn = output.shapes.iter().find_map(|shape| match &shape.shape {
                    egui::Shape::Text(text) if text.galley.text() == whole => Some(text.pos.y),
                    _ => None,
                });
                drawn.expect("the whole line is drawn")
            })
        };
        let [current, incoming] = tops("let tries = ");
        assert_eq!(current, incoming);
        let [current, incoming] = tops(&format!("let tries = {}", "budget + ".repeat(8)));
        assert!(current < incoming);
    }

    /// The texts drawn for `r` in a 1000 by 800 window, with their places, after `events`.
    fn drawn(
        ctx: &egui::Context,
        r: &mut Resolver,
        events: Vec<egui::Event>,
    ) -> Vec<(String, egui::Rect)> {
        let mut output = ctx.run_ui(
            egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(
                    egui::Pos2::ZERO,
                    vec2(1000.0, 800.0),
                )),
                events,
                ..Default::default()
            },
            |ui| {
                egui::CentralPanel::default().show(ui, |ui| body(ui, r));
            },
        );
        output.textures_delta.clear();
        let texts = output.shapes.iter().filter_map(|shape| match &shape.shape {
            egui::Shape::Text(text) => Some((
                text.galley.text().to_owned(),
                text.galley.rect.translate(text.pos.to_vec2()),
            )),
            _ => None,
        });
        texts.collect()
    }

    fn resolver(text: &str) -> Resolver {
        let mut r = Resolver::new("f".into());
        r.reload(None, Ok(Arc::new(ConflictFile::parse(text))));
        r
    }

    /// The ancestor and a result can be wider than both sides: neither is cut.
    #[test]
    fn a_long_ancestor_and_a_long_result_are_drawn_whole() {
        let ctx = context();
        theme::apply(&ctx, theme::ThemeId::Midnight, theme::Appearance::STILL);
        let long = |word: &str| word.repeat(60).trim_end().to_owned();
        let mut r = resolver(&format!(
            "<<<<<<< a\n4\n||||||| base\n{}  \n=======\n5\n>>>>>>> b\n",
            long("base ")
        ));
        r.show_base = true;
        r.choices = vec![Some(Choice::Custom(long("mine ")))];
        let texts = drawn(&ctx, &mut r, Vec::new());
        for whole in [long("base "), long("mine ")] {
            assert!(texts.iter().any(|(text, _)| *text == whole), "{texts:?}");
        }
        // A new choice draws its own lines, not the ones kept for the last.
        r.choices = vec![Some(Choice::OursThenTheirs)];
        let texts = drawn(&ctx, &mut r, Vec::new());
        assert_eq!(texts.iter().filter(|(text, _)| text == "4").count(), 2);
        assert!(!texts.iter().any(|(text, _)| *text == long("mine ")));
    }

    /// egui pins a sideways bar to the bottom of the view when its area ends below it: a conflict
    /// that is not on screen yet shows none there, and takes the same height without it.
    #[test]
    fn a_wide_conflict_below_the_view_shows_no_scroll_bar() {
        let ctx = context();
        theme::apply(&ctx, theme::ThemeId::Midnight, theme::Appearance::STILL);
        let long = "word ".repeat(60);
        let wide = format!("<<<<<<< a\n{long}4\n=======\n{long}5\n>>>>>>> b\n");
        let bars = |above: usize| {
            let mut r = resolver(&format!("{}{wide}", "line\n".repeat(above)));
            r.expanded.insert(0);
            for _ in 0..2 {
                drawn(&ctx, &mut r, Vec::new());
            }
            let mut output = ctx.run_ui(
                egui::RawInput {
                    screen_rect: Some(egui::Rect::from_min_size(
                        egui::Pos2::ZERO,
                        vec2(1000.0, 800.0),
                    )),
                    ..Default::default()
                },
                |ui| {
                    egui::CentralPanel::default().show(ui, |ui| body(ui, &mut r));
                },
            );
            output.textures_delta.clear();
            let handle = |shape: &&egui::epaint::ClippedShape| match &shape.shape {
                egui::Shape::Rect(bar) => {
                    let size = bar.rect.size();
                    size.y < theme::SM && size.x > 200.0 && size.x < 900.0
                }
                _ => false,
            };
            let height = r.layout.heights.values().next().map(|(_, height)| *height);
            (output.shapes.iter().filter(handle).count(), height)
        };
        let (on_screen, height) = bars(1);
        assert!(on_screen > 0, "the bars of a conflict on screen");
        // Just below the 800 points: near enough to be drawn, not to be seen.
        assert_eq!(bars(54), (0, height));
    }

    /// The fade that says a line goes on covers the lines alone, not the edge of the conflict.
    #[test]
    fn the_fade_of_a_cut_line_ends_with_the_lines() {
        let ctx = context();
        theme::apply(&ctx, theme::ThemeId::Midnight, theme::Appearance::STILL);
        let long = "word ".repeat(60);
        let mut r = resolver(&format!(
            "<<<<<<< a\n{long}4\n=======\n{long}5\n>>>>>>> b\n"
        ));
        drawn(&ctx, &mut r, Vec::new());
        let mut row = 0.0;
        let mut output = ctx.run_ui(
            egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(
                    egui::Pos2::ZERO,
                    vec2(1000.0, 800.0),
                )),
                ..Default::default()
            },
            |ui| {
                row = code_row_height(ui);
                egui::CentralPanel::default().show(ui, |ui| body(ui, &mut r));
            },
        );
        output.textures_delta.clear();
        let fades: Vec<f32> = output
            .shapes
            .iter()
            .filter_map(|shape| match &shape.shape {
                egui::Shape::Mesh(mesh) => Some(mesh.calc_bounds().height()),
                _ => None,
            })
            .collect();
        assert_eq!(fades, [row, row], "one for each side, a line high");
    }

    /// Tabs widen and the shared indentation goes, and each colour stays on its word.
    #[test]
    fn colours_follow_their_words_into_the_shown_line() {
        use crate::highlight::Token;
        let line = "\tlet\ta = 1; ";
        let span = |start, end, token| Span { start, end, token };
        let spans = [
            span(0, 1, Token::Comment),
            span(1, 4, Token::Keyword),
            span(9, 10, Token::Number),
        ];
        let on = |indent| {
            let shown = shown_line(line, indent);
            let word = |s: Span| {
                shown
                    .get(s.start as usize..s.end as usize)
                    .map(str::to_owned)
            };
            let spans = shown_spans(line, &spans, &shown);
            spans.into_iter().filter_map(word).collect::<Vec<_>>()
        };
        assert_eq!(on(0), ["    ", "let", "1"]);
        assert_eq!(on(4), ["let", "1"]);
        // A line cut in a span keeps the part that is left.
        let mut kept = vec![span(0, 3, Token::Keyword), span(3, 5, Token::Number)];
        keep_within(&mut kept, 2);
        assert_eq!(kept, [span(0, 2, Token::Keyword)]);
    }

    /// The code of a conflict has its syntax colours: the lines around it, both versions and the
    /// result. A version left out is dim and has none.
    #[test]
    fn a_conflict_is_coloured_by_language() {
        let ctx = context();
        theme::apply(&ctx, theme::ThemeId::Midnight, theme::Appearance::STILL);
        let mut r = resolver(
            "fn a() {\n<<<<<<< a\n    let b = 1; // note  \n=======\n    let c = 2;\n>>>>>>> b\n}\n",
        );
        let syntax = theme::MIDNIGHT.syntax;
        // A comment is coloured to its end, though the spaces after it are not drawn.
        let whole = |text: &egui::epaint::TextShape| {
            let last = text.galley.job.sections.last();
            !text.galley.text().ends_with("note")
                || last.is_some_and(|section| section.format.color == syntax.comment)
        };
        let coloured = |r: &mut Resolver| {
            let mut output = ctx.run_ui(
                egui::RawInput {
                    screen_rect: Some(egui::Rect::from_min_size(
                        egui::Pos2::ZERO,
                        vec2(1000.0, 800.0),
                    )),
                    ..Default::default()
                },
                |ui| {
                    egui::CentralPanel::default().show(ui, |ui| body(ui, r));
                },
            );
            output.textures_delta.clear();
            let has_keyword = |text: &egui::epaint::TextShape| {
                let mut sections = text.galley.job.sections.iter();
                sections.any(|section| section.format.color == syntax.keyword) && whole(text)
            };
            output
                .shapes
                .into_iter()
                .filter_map(|shape| match shape.shape {
                    egui::Shape::Text(text) if has_keyword(&text) => {
                        Some(text.galley.text().to_owned())
                    }
                    _ => None,
                })
                .collect::<Vec<_>>()
        };
        assert!(coloured(&mut r).is_empty(), "plain until the colours come");
        let colour = |r: &mut Resolver, edits: Vec<Option<String>>| {
            let Some(Ok(file)) = &r.file else {
                panic!("a file")
            };
            let diff = crate::highlight::conflict_file("a.rs", file, &edits);
            let highlights = Arc::new(crate::highlight::highlight(&diff).expect("rust"));
            r.colours = Some(Arc::new(ConflictColours::new(highlights, file, edits)));
        };
        colour(&mut r, Vec::new());
        assert_eq!(
            coloured(&mut r),
            ["fn a() {", "let b = 1; // note", "let c = 2;"]
        );
        r.choices = vec![Some(Choice::Ours)];
        assert_eq!(coloured(&mut r), ["fn a() {", "let b = 1; // note"]);
        let mine = "let mine = 3;\n".to_owned();
        r.choices = vec![Some(Choice::Custom(mine.clone()))];
        assert_eq!(coloured(&mut r), ["fn a() {"], "not coloured yet");
        colour(&mut r, vec![Some(mine)]);
        assert_eq!(coloured(&mut r), ["fn a() {", "let mine = 3;"]);
    }

    /// Wide characters count for what they take, not one each.
    #[test]
    fn the_widest_line_may_be_the_one_of_fewer_characters() {
        let lines = [
            "  let a = 1; ",
            "  \u{5e45}\u{5e45}\u{5e45}\u{5e45}\u{5e45}\u{5e45}",
        ]
        .map(str::to_owned);
        let measure = Measure::of(&lines);
        assert_eq!(measure.indent, 2);
        assert_eq!(measure.widest[0], "let a = 1;");
        assert_eq!(measure.widest[1], lines[1].trim_start());
    }

    #[test]
    fn the_ancestor_is_shown_once() {
        let ctx = context();
        theme::apply(&ctx, theme::ThemeId::Midnight, theme::Appearance::STILL);
        let mut r = resolver("<<<<<<< a\n4\n||||||| base\n3\n=======\n5\n>>>>>>> b\n");
        r.choices = vec![Some(Choice::Base)];
        for show_base in [false, true] {
            r.show_base = show_base;
            let texts = drawn(&ctx, &mut r, Vec::new());
            let shown = texts.iter().filter(|(text, _)| text == "3").count();
            assert_eq!(shown, 1, "ancestor shown: {show_base}");
        }
    }

    /// While a text is written for a conflict, the version chosen before is not shown as chosen,
    /// and a click on it chooses it instead of taking the choice back.
    #[test]
    fn no_version_is_chosen_while_a_text_is_written() {
        let ctx = context();
        theme::apply(&ctx, theme::ThemeId::Midnight, theme::Appearance::STILL);
        let mut r = resolver(&text(1, 1));
        r.choices = vec![Some(Choice::Ours)];
        r.edit(0);
        r.focus_editor = false;
        for choice in [Choice::Ours, Choice::OursThenTheirs, Choice::TheirsThenOurs] {
            r.choices = vec![Some(choice.clone())];
            drawn(&ctx, &mut r, Vec::new());
            let texts = drawn(&ctx, &mut r, Vec::new());
            let ticked = texts.iter().any(|(text, _)| text.contains(icon::CHECK));
            assert!(!ticked, "{choice:?} shows as chosen: {texts:?}");
        }
        r.choices = vec![Some(Choice::Ours)];
        let texts = drawn(&ctx, &mut r, Vec::new());
        let accept = texts.iter().find(|(text, _)| text == "Accept current");
        let pos = accept
            .unwrap_or_else(|| panic!("offered: {texts:?}"))
            .1
            .center();
        drawn(&ctx, &mut r, vec![egui::Event::PointerMoved(pos)]);
        for pressed in [true, false] {
            let click = egui::Event::PointerButton {
                pos,
                button: egui::PointerButton::Primary,
                pressed,
                modifiers: egui::Modifiers::NONE,
            };
            drawn(&ctx, &mut r, vec![click]);
        }
        assert!(r.editing.is_none());
        assert_eq!(r.choices, [Some(Choice::Ours)]);
    }

    /// The keys act on the conflict whose code was clicked, and a conflict is no Tab stop of its
    /// own.
    #[test]
    fn a_click_on_the_code_focuses_its_conflict() {
        let ctx = context();
        theme::apply(&ctx, theme::ThemeId::Midnight, theme::Appearance::STILL);
        let mut r = resolver(&text(2, 1));
        drawn(&ctx, &mut r, Vec::new());
        let texts = drawn(&ctx, &mut r, Vec::new());
        let line = texts.iter().find(|(text, _)| text == "theirs 1.0");
        let pos = line.expect("the second conflict is drawn").1.center();
        assert_eq!(r.focus, 0);
        drawn(&ctx, &mut r, vec![egui::Event::PointerMoved(pos)]);
        for pressed in [true, false] {
            let button = egui::PointerButton::Primary;
            let modifiers = egui::Modifiers::NONE;
            let click = egui::Event::PointerButton {
                pos,
                button,
                pressed,
                modifiers,
            };
            drawn(&ctx, &mut r, vec![click]);
        }
        assert_eq!(r.focus, 1);
    }

    /// Heights and widths follow the density, which changes the code font but not the window.
    #[test]
    fn a_change_of_density_measures_the_conflicts_again() {
        let ctx = context();
        let mut r = resolver(&text(1, 40));
        let mut heights = Vec::new();
        for density in [theme::Density::Comfortable, theme::Density::Dense] {
            let look = theme::Appearance {
                density,
                ..theme::Appearance::STILL
            };
            theme::apply(&ctx, theme::ThemeId::Midnight, look);
            frame(&ctx, &mut r);
            heights.push(r.layout.known(1, card_signature(&r, 0, first_region(&r))));
            r.layout.heights.retain(|_, (_, height)| *height > 0.0);
        }
        assert!(heights[0].expect("measured") > heights[1].expect("measured again"));
    }

    /// The code of every block starts at the same place, however many digits its numbers have.
    #[test]
    fn unchanged_lines_above_and_below_a_conflict_line_up() {
        let ctx = context();
        theme::apply(&ctx, theme::ThemeId::Midnight, theme::Appearance::STILL);
        let text = "above\nb\nc\n<<<<<<< a\n1\n2\n=======\n3\n4\n>>>>>>> b\nbelow\n";
        let mut r = Resolver::new("f".into());
        r.reload(None, Ok(Arc::new(ConflictFile::parse(text))));
        let mut output = ctx.run_ui(
            egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(
                    egui::Pos2::ZERO,
                    vec2(1000.0, 800.0),
                )),
                ..Default::default()
            },
            |ui| {
                egui::CentralPanel::default().show(ui, |ui| body(ui, &mut r));
            },
        );
        output.textures_delta.clear();
        let left = |name: &str| {
            output.shapes.iter().find_map(|shape| match &shape.shape {
                egui::Shape::Text(text) if text.galley.text() == name => Some(text.pos.x),
                _ => None,
            })
        };
        assert!(left("11").is_some(), "the block below is numbered from 11");
        assert_eq!(left("above").expect("drawn"), left("below").expect("drawn"));
    }

    #[test]
    fn huge_sides_cost_only_their_visible_lines() {
        let ctx = context();
        let mut r = Resolver::new("f".into());
        r.reload(None, Ok(Arc::new(ConflictFile::parse(&text(1, 50_000)))));
        let started = std::time::Instant::now();
        frame(&ctx, &mut r);
        frame(&ctx, &mut r);
        // The card reserves the height of all its lines.
        let height = r.layout.known(1, card_signature(&r, 0, first_region(&r)));
        assert!(height.is_some_and(|h| h > 50_000.0 * 10.0), "{height:?}");
        assert!(
            started.elapsed() < std::time::Duration::from_secs(5),
            "laid out every line"
        );
    }

    fn first_region(r: &Resolver) -> &ConflictRegion {
        match &r.file {
            Some(Ok(f)) => f.regions().next().expect("a conflict"),
            _ => panic!("no file"),
        }
    }

    #[test]
    fn card_estimates_follow_the_lines_shown() {
        assert_eq!(code_height(0, 15.0, 4.0), 15.0, "\"(nothing)\"");
        assert_eq!(code_height(3, 15.0, 4.0), 53.0);
        let f = ConflictFile::parse(&text(1, 3));
        let region = f.regions().next().expect("conflict");
        assert_eq!(result_len(region, &Choice::Ours), 3);
        assert_eq!(result_len(region, &Choice::OursThenTheirs), 6);
        assert_eq!(result_len(region, &Choice::Custom("a\nb".into())), 2);
        let mut r = Resolver::new("f".into());
        r.reload(None, Ok(Arc::new(f.clone())));
        let (blocks, _) = card_lines(&r, 0, region, true);
        assert_eq!(blocks, [3, 3], "the sides under each other");
        let before = card_signature(&r, 0, region);
        let (blocks, shape) = card_lines(&r, 0, region, false);
        assert_eq!((blocks, shape), (vec![3], (false, false, false)));
        r.choices[0] = Some(Choice::OursThenTheirs);
        assert_ne!(
            card_signature(&r, 0, region),
            before,
            "a choice changes the height"
        );
        let (blocks, shape) = card_lines(&r, 0, region, false);
        assert_eq!((blocks, shape), (vec![3, 6], (true, false, false)));
        let layout = Layout::default();
        assert!(
            estimate_card(&layout, &[3, 6], shape, 15.0)
                > estimate_card(&layout, &[3], (false, false, false), 15.0)
        );
    }

    fn diff3_text() -> String {
        let mut s = String::new();
        for i in 0..10 {
            let _ = writeln!(s, "preamble {i}");
        }
        s.push_str(
            "<<<<<<< HEAD\nours 0\n||||||| base\nbase 0\n=======\ntheirs 0\n>>>>>>> topic\n\
             middle\n\
             <<<<<<< HEAD\nours 1\n||||||| base\nbase 1\n=======\ntheirs 1\n>>>>>>> topic\n",
        );
        s
    }

    fn resolver_tab(
        kind: Option<ConflictKind>,
        file: Result<&str, &str>,
        state: canopy_core::RepoState,
    ) -> RepoTab {
        let (worker, _, _) = crate::worker::Worker::detached();
        let mut tab = RepoTab::with_worker(
            "resolver-fixture".into(),
            100,
            crate::settings::DiffPrefs::default(),
            worker,
        );
        let mut snap = canopy_core::RepoSnapshot {
            state,
            ..Default::default()
        };
        snap.head.branch = Some("main".into());
        tab.snap = Some(Arc::new(snap));
        let mut resolver = Resolver::new("src/retry.rs".into());
        resolver.reload(
            kind,
            file.map(|src| Arc::new(ConflictFile::parse(src)))
                .map_err(str::to_owned),
        );
        tab.resolver = Some(resolver);
        tab
    }

    /// #63: every control rendered by the whole conflict resolver (header, folded lines, conflict
    /// cards, hand editor, whole-file choice, markers-removed screen, and footer) has a non-empty
    /// AccessKit name and appropriate role.
    #[test]
    fn every_control_in_the_resolver_view_has_a_name() {
        use crate::ui::kit::testkit::Spoken;
        use egui::accesskit::{Action as AkAction, Role, Toggled};

        let control_roles = [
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

        let run = |tab: &mut RepoTab, size: egui::Vec2| -> Vec<Spoken> {
            let ctx = context();
            theme::apply(&ctx, theme::ThemeId::Midnight, theme::Appearance::STILL);
            ctx.enable_accesskit();
            let mut spoken = Vec::new();
            for _ in 0..3 {
                let mut out = ctx.run_ui(
                    egui::RawInput {
                        screen_rect: Some(egui::Rect::from_min_size(egui::Pos2::ZERO, size)),
                        ..Default::default()
                    },
                    |ui| {
                        egui::CentralPanel::default()
                            .frame(egui::Frame::NONE)
                            .show(ui, |ui| show(ui, tab, &mut Vec::new()));
                    },
                );
                out.textures_delta.clear();
                let update = out.platform_output.accesskit_update.expect("accesskit");
                let unnamed_operable: Vec<_> = update
                    .nodes
                    .iter()
                    .map(|(_, n)| n)
                    .filter(|n| {
                        n.supports_action(AkAction::Click) || n.supports_action(AkAction::Focus)
                    })
                    .filter(|n| !matches!(n.role(), Role::Window | Role::GenericContainer))
                    .filter(|n| {
                        n.label().is_none_or(|l| l.trim().is_empty())
                            && n.value().is_none_or(|v| v.trim().is_empty())
                    })
                    .map(|n| format!("{:?}", n.role()))
                    .collect();
                assert!(
                    unnamed_operable.is_empty(),
                    "unnamed operable nodes at {size:?}: {unnamed_operable:?}"
                );
                spoken = update
                    .nodes
                    .iter()
                    .map(|(_, n)| Spoken {
                        role: n.role(),
                        label: n.label().map(str::to_owned),
                        toggled: n.toggled(),
                        selected: n.is_selected(),
                        expanded: n.is_expanded(),
                        value: n.value().map(str::to_owned),
                        numeric: n.numeric_value(),
                        disabled: n.is_disabled(),
                        description: n.description().map(str::to_owned),
                        invalid: n.invalid().is_some(),
                        bounds: None,
                    })
                    .collect();
            }
            let unnamed: Vec<_> = spoken
                .iter()
                .filter(|n| control_roles.contains(&n.role))
                .filter(|n| n.label.as_deref().is_none_or(|l| l.trim().is_empty()))
                .map(|n| format!("{:?}", n.role))
                .collect();
            assert!(
                unnamed.is_empty(),
                "controls with no name at {size:?}: {unnamed:?}"
            );
            spoken
        };

        // 1. Line-by-line diff3 conflict with folded lines, one resolved, ancestor visible.
        let src = diff3_text();
        for size in [vec2(1000.0, 900.0), vec2(400.0, 900.0)] {
            let mut tab = resolver_tab(
                Some(ConflictKind::BothModified),
                Ok(&src),
                canopy_core::RepoState::Rebase,
            );
            if let Some(r) = tab.resolver.as_mut() {
                r.choices[0] = Some(Choice::Ours);
                r.show_base = true;
            }
            let nodes = run(&mut tab, size);
            for (role, label) in [
                (Role::Button, "Open in editor"),
                (Role::Button, "Ancestor"),
                (Role::Button, "7 unchanged lines"),
                (Role::Button, "Accept current"),
                (Role::Button, "Accept incoming"),
                (Role::Button, "Accept ancestor"),
                (Role::Button, "Accept both"),
                (Role::Button, "Edit"),
                (Role::Button, "Save progress"),
                (Role::Button, "Undo all choices"),
                (Role::Group, "Conflict 1 of 2, Current"),
                (Role::Group, "Conflict 2 of 2, unresolved"),
            ] {
                assert!(
                    nodes
                        .iter()
                        .any(|n| n.role == role && n.label.as_deref() == Some(label)),
                    "missing {role:?} named {label:?} at {size:?}"
                );
            }
            assert!(
                nodes.iter().any(|n| {
                    n.role == Role::Button
                        && n.disabled
                        && n.label
                            .as_deref()
                            .is_some_and(|l| l.starts_with("Save as resolved"))
                }),
                "disabled Save as resolved should be named with its reason at {size:?}"
            );
            assert!(
                nodes.iter().any(|n| {
                    n.role == Role::Button
                        && n.label.as_deref() == Some("Ancestor")
                        && n.toggled == Some(Toggled::True)
                }),
                "Ancestor toggle should expose toggled state at {size:?}"
            );
            // Once all conflicts are resolved, Save as resolved is enabled with its plain name.
            if let Some(r) = tab.resolver.as_mut() {
                r.choices[1] = Some(Choice::Theirs);
            }
            let ready = run(&mut tab, size);
            assert!(
                ready.iter().any(|n| {
                    n.role == Role::Button
                        && !n.disabled
                        && n.label.as_deref() == Some("Save as resolved")
                }),
                "enabled Save as resolved missing at {size:?}"
            );
        }

        // 2. Hand-edit mode open on conflict 2.
        let mut edit_tab = resolver_tab(
            Some(ConflictKind::BothModified),
            Ok(&src),
            canopy_core::RepoState::Merge,
        );
        if let Some(r) = edit_tab.resolver.as_mut() {
            r.edit(1);
            r.focus_editor = false;
        }
        let edit_nodes = run(&mut edit_tab, vec2(1000.0, 900.0));
        for (role, label) in [
            (Role::MultilineTextInput, "Resolved text"),
            (Role::Button, "Use this text"),
            (Role::Button, "Cancel"),
        ] {
            assert!(
                edit_nodes
                    .iter()
                    .any(|n| n.role == role && n.label.as_deref() == Some(label)),
                "missing hand-edit {role:?} named {label:?}"
            );
        }

        // 3. Whole-file conflict choice.
        let mut whole_tab = resolver_tab(
            Some(ConflictKind::DeletedByThem),
            Ok("clean\n"),
            canopy_core::RepoState::Merge,
        );
        let whole_nodes = run(&mut whole_tab, vec2(1000.0, 800.0));
        for (role, label) in [
            (Role::Button, "Open in editor"),
            (Role::Button, "Keep current version"),
            (Role::Button, "Delete the file"),
        ] {
            assert!(
                whole_nodes
                    .iter()
                    .any(|n| n.role == role && n.label.as_deref() == Some(label)),
                "missing whole-file {role:?} named {label:?}"
            );
        }

        // 4. No conflict markers left.
        let mut done_tab = resolver_tab(
            Some(ConflictKind::BothModified),
            Ok("resolved\n"),
            canopy_core::RepoState::Merge,
        );
        let done_nodes = run(&mut done_tab, vec2(1000.0, 800.0));
        for (role, label) in [
            (Role::Button, "Open in editor"),
            (Role::Button, "Mark resolved"),
        ] {
            assert!(
                done_nodes
                    .iter()
                    .any(|n| n.role == role && n.label.as_deref() == Some(label)),
                "missing resolved {role:?} named {label:?}"
            );
        }
    }

    /// The focus ring is drawn around its button, in the padding of the footer.
    #[test]
    fn the_footer_leaves_room_for_the_focus_ring() {
        const RING: f32 = 4.0;
        let ctx = context();
        theme::apply(&ctx, theme::ThemeId::Midnight, theme::Appearance::STILL);
        let mut r = Resolver::new("f".into());
        r.reload(None, Ok(Arc::new(ConflictFile::parse(&text(1, 2)))));
        let mut clips = Vec::new();
        for _ in 0..3 {
            let mut out = ctx.run_ui(egui::RawInput::default(), |ui| {
                egui::CentralPanel::default().show(ui, |ui| {
                    footer(ui, &mut r, &mut Vec::new());
                });
            });
            out.textures_delta.clear();
            clips = out
                .shapes
                .iter()
                .filter(|shape| match &shape.shape {
                    egui::Shape::Text(text) => text.galley.text() == "Save as resolved",
                    _ => false,
                })
                .map(|shape| shape.clip_rect)
                .collect();
        }
        let id = egui::Id::new(("resolve-footer", &r.path));
        let panel = egui::containers::panel::PanelState::load(&ctx, id).expect("the footer");
        let inner = panel.outer_rect.shrink2(vec2(FOOTER_PAD.x, FOOTER_PAD.y));
        assert!(!clips.is_empty(), "the button is drawn");
        for clip in clips {
            assert!(
                clip.contains_rect(inner.expand(RING)),
                "{clip:?} cuts {inner:?}"
            );
        }
    }

    /// #63: Tab walks the conflict resolver in reading order: header controls left to right,
    /// conflicts top to bottom, then footer save actions.
    #[test]
    fn resolver_focus_order_follows_reading_order() {
        use egui::accesskit::Role;

        let walk = |size: egui::Vec2, choices: Vec<Option<Choice>>| {
            let ctx = context();
            theme::apply(&ctx, theme::ThemeId::Midnight, theme::Appearance::STILL);
            ctx.enable_accesskit();
            let src = diff3_text();
            let mut tab = resolver_tab(
                Some(ConflictKind::BothModified),
                Ok(&src),
                canopy_core::RepoState::Merge,
            );
            if let Some(r) = tab.resolver.as_mut() {
                r.choices = choices;
                r.show_base = true;
            }
            let mut step = |events: Vec<egui::Event>| {
                let mut out = ctx.run_ui(
                    egui::RawInput {
                        screen_rect: Some(egui::Rect::from_min_size(egui::Pos2::ZERO, size)),
                        events,
                        ..Default::default()
                    },
                    |ui| {
                        egui::CentralPanel::default()
                            .frame(egui::Frame::NONE)
                            .show(ui, |ui| show(ui, &mut tab, &mut Vec::new()));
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
            stops
        };

        // Wide and narrow headers both run Ancestor -> Open in editor -> conflicts -> footer.
        for size in [vec2(1000.0, 900.0), vec2(400.0, 900.0)] {
            let stops = walk(size, vec![Some(Choice::Ours), Some(Choice::Theirs)]);
            assert_eq!(
                stops,
                vec![
                    (Role::Button, "Ancestor".into()),
                    (Role::Button, "Open in editor".into()),
                    (Role::Button, "7 unchanged lines".into()),
                    (Role::Label, "Unchanged lines 8 to 10".into()),
                    (Role::Button, "Current accepted".into()),
                    (Role::Label, "Current version".into()),
                    (Role::Button, "Accept incoming".into()),
                    (Role::Label, "Incoming version".into()),
                    (Role::Button, "Accept ancestor".into()),
                    (Role::Label, "Ancestor".into()),
                    (Role::Button, "Accept both".into()),
                    (Role::Button, "Edit".into()),
                    (Role::Label, "Unchanged line 18".into()),
                    (Role::Button, "Accept current".into()),
                    (Role::Label, "Current version".into()),
                    (Role::Button, "Incoming accepted".into()),
                    (Role::Label, "Incoming version".into()),
                    (Role::Button, "Accept ancestor".into()),
                    (Role::Label, "Ancestor".into()),
                    (Role::Button, "Accept both".into()),
                    (Role::Button, "Edit".into()),
                    (Role::Button, "Save as resolved".into()),
                    (Role::Button, "Undo all choices".into()),
                ],
                "unexpected Tab order at {size:?}"
            );
        }

        // Partial resolution exposes Save progress and Undo all choices at the end.
        let partial = walk(vec2(1000.0, 900.0), vec![Some(Choice::Ours), None]);
        let tail: Vec<_> = partial.iter().rev().take(2).cloned().collect();
        assert_eq!(
            tail,
            vec![
                (Role::Button, "Undo all choices".into()),
                (Role::Button, "Save progress".into()),
            ],
            "footer must come last with Save progress before Undo all choices: {partial:?}"
        );
    }
}
