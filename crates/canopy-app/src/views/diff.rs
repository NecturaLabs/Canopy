//! The diff viewer: hunks with old/new line numbers, coloured additions and removals, syntax
//! highlighting, unified or side-by-side layout, and stage / unstage / discard per hunk or per
//! selected lines. Rows are virtualised so huge diffs stay fast.

use std::sync::{Arc, Weak};

use egui::text::{LayoutJob, TextFormat};
use egui::{
    Align, Align2, Color32, CornerRadius, FontId, Layout, Rect, RichText, Sense, Ui, UiBuilder,
    pos2, vec2,
};
use egui_phosphor::regular as icon;

use canopy_core::ops::HunkAction;
use canopy_core::{ChangeKind, DiffLine, DiffSource, FileDiff, Hunk, LineKind};

use crate::action::Action;
use crate::highlight::{Highlights, Span, Token};
use crate::settings::WhitespaceMode;
use crate::tab::{LineSelection, RepoTab};
use crate::ui::kit::choice::Segmented;
use crate::ui::kit::git::{ChangeBadge, diff_counts_galley, show_diff_counts};
use crate::ui::kit::overlay::Popover;
use crate::ui::kit::overlay::TooltipExt;
use crate::ui::kit::progress::Spinner;
use crate::ui::kit::range::Slider;
use crate::ui::kit::row::Roving;
use crate::ui::kit::surface::EmptyState;
use crate::ui::kit::{Button, IconButton, Size, Tone, paint};
use crate::ui::theme::{self, Palette, Syntax, palette};
use crate::ui::widgets;
use crate::worker::Op;

/// Below this pane width the hunk actions show their icons only.
const HUNK_ACTIONS_ICON_ONLY: f32 = 420.0;

/// Heights of a diff line and of a hunk header in the active density.
fn row_heights() -> (f32, f32) {
    let m = theme::metrics();
    (m.diff_line_height, m.hunk_header_height)
}

/// Bounds the initial inspector height without walking the lines of a large diff.
pub(super) fn inspector_height(d: &FileDiff, limit: f32) -> f32 {
    let (line_h, hunk_h) = row_heights();
    let mut height = theme::XL * 4.0;
    for hunk in &d.hunks {
        height += hunk_h + crate::ui::count_f32(hunk.lines.len()) * line_h;
        if height >= limit {
            return limit;
        }
    }
    height.min(limit)
}
/// The id of the diff options popup, which `--overlay diff-options` keeps open for screenshots.
pub const OPTIONS_POPUP: &str = "diff-options";

/// One row of the diff as laid out.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Row {
    /// A hunk header.
    Hunk(usize),
    /// Unified: one line of a hunk.
    Line(usize, usize),
    /// Side by side: the old line (left) and the new line (right) shown on one row.
    Pair(usize, Option<usize>, Option<usize>),
}

/// Lines of a hunk paired for the side-by-side view: context lines face themselves, and each
/// block of removals is matched line by line with the additions that follow it, leaving blanks
/// where one side is longer.
fn pair_lines(hunk: &Hunk) -> Vec<(Option<usize>, Option<usize>)> {
    let mut out = Vec::with_capacity(hunk.lines.len());
    let mut removed = Vec::new();
    let mut added = Vec::new();
    let flush = |out: &mut Vec<(Option<usize>, Option<usize>)>,
                 removed: &mut Vec<usize>,
                 added: &mut Vec<usize>| {
        for i in 0..removed.len().max(added.len()) {
            out.push((removed.get(i).copied(), added.get(i).copied()));
        }
        removed.clear();
        added.clear();
    };
    for (i, line) in hunk.lines.iter().enumerate() {
        match line.kind {
            LineKind::Context => {
                flush(&mut out, &mut removed, &mut added);
                out.push((Some(i), Some(i)));
            }
            LineKind::Removed => {
                // A removal after additions starts a new block.
                if !added.is_empty() {
                    flush(&mut out, &mut removed, &mut added);
                }
                removed.push(i);
            }
            LineKind::Added => added.push(i),
        }
    }
    flush(&mut out, &mut removed, &mut added);
    out
}

fn rows(d: &FileDiff, split: bool) -> Vec<Row> {
    let mut v = Vec::new();
    for (h, hunk) in d.hunks.iter().enumerate() {
        v.push(Row::Hunk(h));
        if split {
            v.extend(
                pair_lines(hunk)
                    .into_iter()
                    .map(|(l, r)| Row::Pair(h, l, r)),
            );
        } else {
            v.extend((0..hunk.lines.len()).map(|l| Row::Line(h, l)));
        }
    }
    v
}

/// A diff's rows and their positions, built once per diff and layout (unified or side by side)
/// instead of every frame. A frame then finds the visible rows by binary search and lays out only
/// those, so its cost does not depend on the diff's size. Galleys are not kept here: egui's own
/// galley cache reuses them while they stay on screen and survives font-atlas rebuilds.
#[derive(Debug)]
pub struct DiffLayout {
    /// The diff this layout is for (compared by pointer).
    diff: Arc<FileDiff>,
    split: bool,
    /// Line and hunk header heights the rows were placed with (they follow the density).
    line_h: f32,
    hunk_h: f32,
    rows: Vec<Row>,
    first_change: Option<(usize, usize, usize)>,
    /// Top of each row, plus the total height as the last entry.
    tops: Vec<f32>,
    /// The widest line in monospace columns, tabs counted as four.
    columns: usize,
    /// Digits of the largest line number (at least three).
    digits: usize,
}

impl DiffLayout {
    pub fn new(diff: Arc<FileDiff>, split: bool) -> Self {
        let rows = rows(&diff, split);
        let (line_h, hunk_h) = row_heights();
        let mut tops = Vec::with_capacity(rows.len() + 1);
        let mut y = 0.0;
        let mut first_change = None;
        for (row, r) in rows.iter().enumerate() {
            if first_change.is_none() {
                let changed = |h: usize, l: usize| diff.hunks[h].lines[l].kind != LineKind::Context;
                let line = match *r {
                    Row::Line(h, l) if changed(h, l) => Some((h, l)),
                    Row::Pair(h, Some(l), _) if changed(h, l) => Some((h, line_id(l, 0))),
                    Row::Pair(h, _, Some(l)) if changed(h, l) => Some((h, line_id(l, 1))),
                    _ => None,
                };
                first_change = line.map(|(h, l)| (row, h, l));
            }
            tops.push(y);
            y += if matches!(r, Row::Hunk(_)) {
                hunk_h
            } else {
                line_h
            };
        }
        tops.push(y);
        let columns = diff
            .hunks
            .iter()
            .flat_map(|h| h.lines.iter())
            .map(|l| l.text.chars().count() + l.text.matches('\t').count() * 3)
            .max()
            .unwrap_or(0);
        let max_no = diff
            .hunks
            .iter()
            .map(|h| (h.old_start + h.old_lines).max(h.new_start + h.new_lines))
            .max()
            .unwrap_or(1);
        Self {
            digits: max_no.to_string().len().max(3),
            diff,
            split,
            line_h,
            hunk_h,
            rows,
            first_change,
            tops,
            columns,
        }
    }

    /// Still valid for this diff and layout in the active density.
    fn is_for(&self, diff: &Arc<FileDiff>, split: bool) -> bool {
        Arc::ptr_eq(&self.diff, diff)
            && self.split == split
            && (self.line_h, self.hunk_h) == row_heights()
    }

    fn total_height(&self) -> f32 {
        self.tops.last().copied().unwrap_or(0.0)
    }

    /// The column of the first character that differs between the halves of `row`, tabs counted
    /// as four; `None` for a row with one half.
    fn differs_at(&self, row: usize) -> Option<usize> {
        let Row::Pair(h, Some(left), Some(right)) = self.rows[row] else {
            return None;
        };
        let lines = &self.diff.hunks[h].lines;
        Some(
            lines[left]
                .text
                .chars()
                .zip(lines[right].text.chars())
                .take_while(|(old, new)| old == new)
                .map(|(c, _)| if c == '\t' { 4 } else { 1 })
                .sum(),
        )
    }

    fn reveal_offset(&self, row: usize, viewport_height: f32) -> f32 {
        let top = self.tops[row];
        let bottom = self.tops[row + 1];
        if let Some(header) = self.rows[..row]
            .iter()
            .rposition(|r| matches!(r, Row::Hunk(_)))
            && bottom - self.tops[header] <= viewport_height
        {
            return self.tops[header];
        }
        // If the hunk header is too far away, keep just one line of context when it fits.
        let margin = (viewport_height - (bottom - top)).clamp(0.0, self.line_h);
        (top - margin).max(0.0)
    }

    /// The row intersecting the viewport's top and the distance already scrolled into it.
    fn anchor_at(&self, offset: f32) -> Option<(Row, f32)> {
        let last = self.rows.len().checked_sub(1)?;
        let row = self.tops[1..]
            .partition_point(|end| *end <= offset)
            .min(last);
        let within = (offset - self.tops[row]).clamp(0.0, self.tops[row + 1] - self.tops[row]);
        Some((self.rows[row], within))
    }

    /// The same change in the other layout; paired rows can cover two separate unified rows.
    fn offset_at(&self, (anchor, within): (Row, f32)) -> Option<f32> {
        let (hunk, line) = match anchor {
            Row::Hunk(h) => (h, None),
            Row::Line(h, l) => (h, Some(l)),
            Row::Pair(h, left, right) => (h, left.or(right)),
        };
        let row = self.rows.iter().position(|row| match *row {
            Row::Hunk(h) => h == hunk && line.is_none(),
            Row::Line(h, l) => h == hunk && line == Some(l),
            Row::Pair(h, left, right) => {
                h == hunk && line.is_some() && (line == left || line == right)
            }
        })?;
        Some(self.tops[row] + within.min(self.tops[row + 1] - self.tops[row]))
    }

    /// Indices of the rows that intersect `min_y..max_y` (content coordinates).
    fn visible(&self, min_y: f32, max_y: f32) -> std::ops::Range<usize> {
        let n = self.rows.len();
        // Row i spans tops[i]..tops[i + 1].
        let start = self.tops[1..].partition_point(|&bottom| bottom <= min_y);
        let end = self.tops[..n].partition_point(|&top| top < max_y);
        start.min(n)..end.max(start).min(n)
    }
}

fn token_color(s: &Syntax, t: Token) -> Color32 {
    match t {
        Token::Keyword => s.keyword,
        Token::String => s.string,
        Token::Comment => s.comment,
        Token::Number => s.number,
        Token::Function => s.function,
        Token::Type => s.type_,
        Token::Constant => s.constant,
    }
}

/// The line's text as a layout job, coloured by `spans` (byte ranges), tabs as four spaces.
pub(crate) fn code_job(
    text: &str,
    spans: &[Span],
    base: Color32,
    syntax: &Syntax,
    font: &FontId,
) -> LayoutJob {
    let mut job = LayoutJob::default();
    let mut add = |piece: &str, color: Color32| {
        if !piece.is_empty() {
            job.append(
                &piece.replace('\t', "    "),
                0.0,
                TextFormat::simple(font.clone(), color),
            );
        }
    };
    let mut pos = 0;
    for s in spans {
        let (a, b) = (s.start as usize, s.end as usize);
        let (Some(before), Some(inside)) = (text.get(pos..a), text.get(a..b)) else {
            continue;
        };
        add(before, base);
        add(inside, token_color(syntax, s.token));
        pos = b;
    }
    add(text.get(pos..).unwrap_or(""), base);
    job
}

/// What can be done with lines and hunks of this diff.
struct Ctx<'a> {
    p: &'static Palette,
    source: &'a DiffSource,
    path: &'a str,
    /// Git does not track the file: discarding all of it deletes it.
    untracked: bool,
    conflicted: bool,
    /// Every line is on one side (a new or deleted file): the tint is softened so the whole file
    /// is not one solid slab of colour.
    one_sided: bool,
    /// Hunk and line actions are possible (working copy, whitespace shown).
    editable: bool,
    focus_line: Option<((usize, usize), &'a FocusChangedLine)>,
    revealed_line: Option<egui::Id>,
    /// The file changed type: only the whole file can be staged or discarded, so the hunks
    /// offer no actions.
    whole_file: bool,
    context: u32,
    highlights: Option<&'a Highlights>,
    mono: FontId,
}

impl Ctx<'_> {
    fn spans(&self, h: usize, l: usize) -> &[Span] {
        self.highlights
            .and_then(|x| x.lines.get(h))
            .and_then(|x| x.get(l))
            .map_or(&[], Vec::as_slice)
    }

    fn selectable(&self, line: &DiffLine) -> bool {
        self.editable && line.kind != LineKind::Context
    }
}

/// Updates the line selection after a click on line `l` of hunk `h`.
fn click_line(
    sel: &mut Option<LineSelection>,
    hunk: &Hunk,
    h: usize,
    l: usize,
    m: egui::Modifiers,
) {
    let changed = |i: &usize| {
        hunk.lines
            .get(*i)
            .is_some_and(|x| x.kind != LineKind::Context)
    };
    match sel {
        Some(s) if s.hunk == h && m.shift => {
            let (a, b) = (s.anchor.min(l), s.anchor.max(l));
            s.lines = (a..=b).filter(changed).collect();
        }
        Some(s) if s.hunk == h && m.command => {
            if !s.lines.remove(&l) {
                s.lines.insert(l);
            }
            s.anchor = l;
            if s.lines.is_empty() {
                *sel = None;
            }
        }
        Some(s) if s.hunk == h && s.lines.len() == 1 && s.lines.contains(&l) => *sel = None,
        _ => {
            *sel = Some(LineSelection {
                hunk: h,
                lines: std::iter::once(l).collect(),
                anchor: l,
            });
        }
    }
}

/// The selected writable text diff this palette entry was built for. Weak identities avoid
/// retaining an old diff or a closed repository while the palette is open.
#[derive(Debug, Clone)]
pub struct FocusChangedLine {
    worker: Weak<crate::read_limit::Lane>,
    path: String,
    source: DiffSource,
    diff: Weak<FileDiff>,
}

fn editable(sel: &crate::tab::FileSelection, diff: &FileDiff, whitespace: WhitespaceMode) -> bool {
    // A whitespace-insensitive diff cannot be applied as a patch. A hunk of the working file
    // is not a change to the pointer Git stores.
    !sel.conflicted
        && !matches!(sel.source, DiffSource::Commit(_))
        && diff.kind != Some(ChangeKind::Typechange)
        && diff.lfs.is_none()
        && whitespace == WhitespaceMode::Show
}

fn focusable_diff(tab: &RepoTab) -> Option<(&crate::tab::FileSelection, &Arc<FileDiff>)> {
    let sel = tab.file.as_ref()?;
    let diff = tab.diff.as_ref()?;
    let layout = tab.diff_layout.as_ref()?;
    (tab.view == crate::tab::View::Changes
        && !tab.diff_is_pending()
        && tab.diff_error.is_none()
        && tab.snap.as_ref().is_some_and(|s| !s.status.is_clean())
        && super::blame::shown(tab, sel).is_none()
        && editable(sel, diff, tab.diff_prefs.whitespace)
        && diff.path == sel.entry.path
        && diff.submodule.is_none()
        && !diff.too_large
        && !diff.binary
        && Arc::ptr_eq(&layout.diff, diff)
        && layout.first_change.is_some())
    .then_some((sel, diff))
}

impl FocusChangedLine {
    pub(crate) fn for_tab(tab: &RepoTab) -> Option<Self> {
        let (sel, diff) = focusable_diff(tab)?;
        Some(Self {
            worker: tab.worker.identity(),
            path: sel.entry.path.clone(),
            source: sel.source,
            diff: Arc::downgrade(diff),
        })
    }

    /// State used by the palette's live entry cache, including diffs that arrive during it.
    pub(crate) fn input(tab: &RepoTab) -> Option<(DiffSource, &str, *const FileDiff)> {
        let (sel, diff) = focusable_diff(tab)?;
        Some((sel.source, &sel.entry.path, Arc::as_ptr(diff)))
    }

    fn matches(&self, tab: &RepoTab) -> bool {
        focusable_diff(tab).is_some_and(|(sel, diff)| {
            self.worker.ptr_eq(&tab.worker.identity())
                && self.path == sel.entry.path
                && self.source == sel.source
                && std::ptr::eq(self.diff.as_ptr(), Arc::as_ptr(diff))
        })
    }

    pub(crate) fn request(self, ctx: &egui::Context, tab: &RepoTab) {
        if self.matches(tab) {
            let frame = ctx.cumulative_frame_nr();
            ctx.data_mut(|d| d.insert_temp(focus_request_id(), Some((frame, self))));
            ctx.request_repaint();
        }
    }

    fn take(ctx: &egui::Context, tab: &RepoTab) -> Option<Self> {
        let pending = ctx
            .data_mut(|d| d.remove_temp::<Option<(u64, Self)>>(focus_request_id()))
            .flatten();
        pending
            .filter(|(frame, target)| {
                ctx.cumulative_frame_nr().saturating_sub(*frame) <= 1 && target.matches(tab)
            })
            .map(|(_, target)| target)
    }
}

/// Clicking the palette command shows the focus ring even in pointer mode.
/// Keep its outline local to the
/// actual cell response and discard it once focus or the displayed diff changes.
fn revealed_line(ctx: &egui::Context, tab: &RepoTab) -> Option<egui::Id> {
    let key = reveal_id();
    let (line, target) = ctx.data(|d| d.get_temp::<(egui::Id, FocusChangedLine)>(key))?;
    if ctx.memory(egui::Memory::focused) == Some(line) && target.matches(tab) {
        Some(line)
    } else {
        ctx.data_mut(|d| d.remove::<(egui::Id, FocusChangedLine)>(key));
        None
    }
}

fn reveal_id() -> egui::Id {
    egui::Id::new("revealed-changed-line")
}

fn focus_request_id() -> egui::Id {
    egui::Id::new("focus-first-changed-line")
}

/// Keep the IDs of the two split cells distinct, even when they display the same context line.
fn line_id(line: usize, side: usize) -> usize {
    line + side * 1_000_000
}

/// Draws the diff of the selected file.
pub fn show(ui: &mut Ui, tab: &mut RepoTab, actions: &mut Vec<Action>) {
    let jump = FocusChangedLine::take(ui.ctx(), tab);
    let revealed_line = revealed_line(ui.ctx(), tab);
    let p = palette(ui.ctx());
    let s = p.s();
    let m = theme::metrics();
    let Some(sel) = tab.file.clone() else {
        // A clean tree has nothing to select: the list beside this already says so.
        let empty_commit = tab.view == crate::tab::View::History
            && tab.details.as_ref().is_some_and(|d| d.files.is_empty());
        let text = if empty_commit {
            "No files changed"
        } else if tab.snap.as_ref().is_some_and(|s| s.status.is_clean()) {
            return;
        } else {
            "Select a file to see its diff"
        };
        ui.centered_and_justified(|ui| ui.label(RichText::new(text).color(p.text_faint)));
        return;
    };
    if super::blame::shown(tab, &sel).is_some() {
        super::blame::show(ui, tab, &sel, actions);
        return;
    }
    let pane = ui.available_width();
    // The first hunk's band starts at the header's seam: a gap there left the band afloat.
    let gap = std::mem::replace(&mut ui.spacing_mut().item_spacing.y, 0.0);
    header(ui, tab, &sel, actions);
    ui.spacing_mut().item_spacing.y = gap;

    if let Some(e) = tab.diff_error.clone() {
        let refused = e.contains(crate::worker::NOT_TRUSTED);
        let message = if refused {
            e.replace(crate::worker::TRUST_IN_STATUS_BAR, "")
        } else {
            e
        };
        super::read_failed(ui, "Could not show the diff", &message, |ui| {
            if refused {
                if Button::new("Trust…")
                    .icon(icon::SHIELD_CHECK)
                    .id_salt("diff-trust")
                    .show(ui)
                    .clicked()
                {
                    actions.push(Action::OpenDialog(crate::views::dialogs::Dialog::Trust {
                        repo: tab.trust_folders.first().unwrap_or(&tab.path).clone(),
                        folders: tab.trust_folders.clone(),
                    }));
                }
            // A partial clone that could not download the file: asked again only on request.
            } else if tab.failed_diff.is_some()
                && Button::new("Retry")
                    .secondary()
                    .icon(icon::ARROWS_CLOCKWISE)
                    .show(ui)
                    .clicked()
            {
                tab.retry_diff();
            }
        });
        return;
    }
    let current = tab.diff_patch_options_match();
    let Some(d) = tab.diff.clone().filter(|_| current) else {
        tab.diff_layout = None;
        ui.add_space(20.0);
        ui.vertical_centered(|ui| {
            Spinner::new().label("the diff").active(true).show(ui);
        });
        return;
    };
    if let Some(change) = &d.submodule
        && d.kind != Some(ChangeKind::Typechange)
    {
        submodule_card(ui, change);
        return;
    }
    if let Some(lfs) = &d.lfs {
        lfs_card(ui, tab, lfs, actions);
        if d.hunks.is_empty() {
            return;
        }
    }
    if let Some(text) = metadata_note(&d) {
        ui.add_space(theme::SM);
        ui.horizontal_wrapped(|ui| {
            ui.add_space(theme::MD);
            ui.label(RichText::new(text).size(m.meta_size).color(p.text_dim));
        });
        ui.add_space(theme::SM);
    }
    if d.too_large {
        empty(
            ui,
            icon::FILE_DASHED,
            "Diff too large",
            "One side exceeds the preview limit.",
        );
        return;
    }
    if let Some((preview, textures)) = &mut tab.image_diff {
        if preview.has_picture() {
            crate::image_diff::show(ui, preview, textures);
        } else {
            empty(ui, icon::FILE_DASHED, "Binary file", preview.omission());
        }
        return;
    }
    if d.binary {
        empty(
            ui,
            icon::FILE_DASHED,
            "Binary file",
            "Git does not show line changes for binary files.",
        );
        return;
    }
    if d.hunks.is_empty() {
        let body = d
            .mode_change()
            .map_or("Only the file mode or metadata changed.", |(old, new)| {
                mode_note(old, new)
            });
        empty(ui, icon::EQUALS, "No line changes", body);
        return;
    }

    let (show_old, show_new) = gutters(&d);
    // A new or deleted file has nothing to set beside its lines: one column, whatever the toggle.
    let split = shows_split(tab, pane) && !sel.conflicted && show_old && show_new;
    let scroll_key = ("diff", &tab.path, &sel.entry.path);
    let anchor = tab
        .diff_layout
        .as_ref()
        .filter(|layout| layout.split != split && Arc::ptr_eq(&layout.diff, &d))
        .and_then(|layout| {
            let id = ui.make_persistent_id(egui::IdSalt::new(scroll_key));
            let state = egui::scroll_area::State::load(ui.ctx(), id)?;
            layout.anchor_at(state.offset.y)
        });
    if !tab
        .diff_layout
        .as_ref()
        .is_some_and(|l| l.is_for(&d, split))
    {
        tab.diff_layout = Some(DiffLayout::new(Arc::clone(&d), split));
    }
    let Some(layout) = tab.diff_layout.as_ref() else {
        return;
    };
    let num_w = crate::ui::count_f32(layout.digits) * 7.6 + 12.0;
    let gutter_w = num_w * crate::ui::count_f32(usize::from(show_old) + usize::from(show_new));
    let mono = FontId::monospace(m.mono_size);
    let char_w = ui.fonts_mut(|f| f.glyph_width(&mono, 'm'));
    let longest = crate::ui::count_f32(layout.columns);
    let pane_left = ui.available_rect_before_wrap().left();
    let pane_width = ui.available_width();
    let content_w = if split {
        // Both halves stay in view. Scrolling pans their code together, so only the
        // extra width one half needs contributes to the shared scroll range.
        let line_width = num_w + 24.0 + longest * char_w + theme::MD;
        pane_width + (line_width - pane_width / 2.0).max(0.0)
    } else {
        (gutter_w + 24.0 + longest * char_w + 40.0).max(pane_width)
    };

    let highlights = if tab.highlight_diff {
        tab.highlights.clone()
    } else {
        None
    };
    let cx = Ctx {
        p,
        source: &sel.source,
        path: &sel.entry.path,
        untracked: sel.entry.kind == ChangeKind::Untracked,
        conflicted: sel.conflicted,
        one_sided: !(show_old && show_new),
        editable: editable(&sel, &d, tab.diff_prefs.whitespace),
        focus_line: jump
            .as_ref()
            .zip(layout.first_change)
            .map(|(target, (_, h, l))| ((h, l), target)),
        revealed_line,
        whole_file: d.kind == Some(ChangeKind::Typechange) || d.lfs.is_some(),
        context: tab.diff_prefs.context,
        highlights: highlights.as_deref(),
        mono,
    };
    // One Tab stop for the code: the arrows go through its lines, and through both halves.
    let halves = if split { 2 } else { 1 };
    let lines = Roving::new(
        ui.ctx(),
        (
            "diff-lines",
            scroll_key,
            matches!(sel.source, DiffSource::Staged),
        ),
        layout.rows.len() * halves,
        layout
            .first_change
            .map(|(row, _, line)| row * halves + usize::from(split && line >= line_id(0, 1))),
    )
    .columns(halves);
    let line_sel = &mut tab.line_sel;
    let scroll = egui::ScrollArea::both().hscroll(!split || content_w > pane_width);
    // The line focus is moving to, when it is out of view.
    let scroll = match lines.pending(ui.ctx()).map(|line| line / halves) {
        Some(row) if row < layout.rows.len() => {
            let id = ui.make_persistent_id(egui::IdSalt::new(scroll_key));
            let offset = egui::scroll_area::State::load(ui.ctx(), id).map_or(0.0, |s| s.offset.y);
            let view = ui.available_rect_before_wrap().intersect(ui.clip_rect());
            let (top, bottom) = (
                layout.tops[row] - layout.line_h,
                layout.tops[row + 1] + layout.line_h,
            );
            if top < offset {
                scroll.vertical_scroll_offset(top.max(0.0))
            } else if bottom > offset + view.height() {
                scroll.vertical_scroll_offset(bottom - view.height())
            } else {
                scroll
            }
        }
        _ => scroll,
    };
    // Pixel offsets are not equivalent when several unified rows become one pair.
    let scroll = if let Some(offset) = anchor.and_then(|anchor| layout.offset_at(anchor)) {
        scroll.scroll_offset(vec2(0.0, offset))
    } else {
        scroll
    };
    let scroll = if let Some((row, _, _)) = layout.first_change.filter(|_| jump.is_some()) {
        let visible = ui.available_rect_before_wrap().intersect(ui.clip_rect());
        let bar_space = if split && content_w <= pane_width {
            0.0
        } else {
            ui.spacing().scroll.allocated_width()
        };
        let scroll =
            scroll.vertical_scroll_offset(layout.reveal_offset(row, visible.height() - bar_space));
        if let Some(column) = layout.differs_at(row).filter(|_| split) {
            // Both halves from their beginning when the change shows there, else from just
            // before it.
            let half = pane_width / 2.0 - num_w - 24.0;
            let shown = crate::ui::count_f32(column + JUMP_LEAD) * char_w <= half;
            let from = if shown {
                0
            } else {
                column.saturating_sub(JUMP_LEAD)
            };
            scroll.horizontal_scroll_offset(crate::ui::count_f32(from) * char_w)
        } else {
            scroll
        }
    } else {
        scroll
    };
    scroll
        .min_scrolled_height(0.0)
        .auto_shrink([false, false])
        .id_salt(scroll_key)
        .show_viewport(ui, |ui, viewport| {
            ui.set_min_size(vec2(content_w, layout.total_height() + 16.0));
            let origin = ui.min_rect().min;
            let (row_x, row_w, split_pan) = if split {
                // A resize can leave the previous offset in the viewport for one frame.
                let max_pan = if content_w > pane_width {
                    (content_w - viewport.width()).max(0.0)
                } else {
                    0.0
                };
                (
                    pane_left,
                    viewport.width().min(pane_width),
                    Some(viewport.min.x.clamp(0.0, max_pan)),
                )
            } else {
                (origin.x, content_w, None)
            };
            let visible_x = if split {
                egui::Rangef::new(row_x, row_x + row_w)
            } else {
                egui::Rangef::new(origin.x + viewport.min.x, origin.x + viewport.max.x)
            };
            let seen = layout.visible(viewport.min.y, viewport.max.y);
            // The hunk before and the one after, out of sight, for Tab to reach their buttons.
            let is_hunk = |row: &Row| matches!(row, Row::Hunk(_));
            let before = layout.rows[..seen.start].iter().rposition(is_hunk);
            let after = layout.rows[seen.end..]
                .iter()
                .position(is_hunk)
                .map(|at| seen.end + at);
            for i in before.into_iter().chain(seen).chain(after) {
                let y = layout.tops[i];
                let rh = layout.tops[i + 1] - y;
                let rect = Rect::from_min_size(pos2(row_x, origin.y + y), vec2(row_w, rh));
                match layout.rows[i] {
                    Row::Hunk(h) => {
                        for half in 0..halves {
                            lines.skip(ui.ctx(), i * halves + half);
                        }
                        hunk_header(ui, &cx, &d, h, rect, visible_x, line_sel, actions);
                    }
                    Row::Line(h, l) => {
                        let hunk = &d.hunks[h];
                        let line = &hunk.lines[l];
                        let picked = line_sel
                            .as_ref()
                            .is_some_and(|s| s.hunk == h && s.lines.contains(&l));
                        if let Some(m) = line_cell(
                            ui,
                            &cx,
                            line,
                            cx.spans(h, l),
                            rect,
                            num_w,
                            (show_old, show_new),
                            picked,
                            (h, l),
                            (lines, i, visible_x),
                            None,
                        ) {
                            click_line(line_sel, hunk, h, l, m);
                        }
                    }
                    Row::Pair(h, left, right) => {
                        let hunk = &d.hunks[h];
                        let half = rect.width() / 2.0;
                        let lrect = Rect::from_min_size(rect.min, vec2(half, rh));
                        let rrect = Rect::from_min_size(rect.min + vec2(half, 0.0), vec2(half, rh));
                        for (side, slot, r, nums) in [
                            (0, left, lrect, (true, false)),
                            (1, right, rrect, (false, true)),
                        ] {
                            if let Some(l) = slot {
                                let line = &hunk.lines[l];
                                let picked = line_sel
                                    .as_ref()
                                    .is_some_and(|s| s.hunk == h && s.lines.contains(&l));
                                let clip = ui.painter().clip_rect().intersect(r);
                                let mut cell = ui.new_child(UiBuilder::new().max_rect(r));
                                cell.set_clip_rect(clip);
                                if let Some(m) = line_cell(
                                    &cell,
                                    &cx,
                                    line,
                                    cx.spans(h, l),
                                    r,
                                    num_w,
                                    nums,
                                    picked,
                                    (h, line_id(l, side)),
                                    (lines, i * 2 + side, r.x_range()),
                                    split_pan,
                                ) {
                                    click_line(line_sel, hunk, h, l, m);
                                }
                            } else {
                                lines.skip(ui.ctx(), i * 2 + side);
                                // Filler for the shorter side of a change block.
                                ui.painter()
                                    .rect_filled(r, CornerRadius::ZERO, p.hover_strong());
                            }
                        }
                        paint::seam_v(ui.painter(), rrect.left(), rect.y_range(), s.border);
                    }
                }
            }
            if !lines.has_focus(ui.ctx()) {
                crate::ui::kit::surface::reveal_focus(ui);
            }
        });
    // Shift with an arrow picks the lines it passes, as Shift-click does.
    if let Some(moved) = lines.moved(ui.ctx())
        && ui.input(|i| i.modifiers.shift)
    {
        for at in <[usize; 2]>::from(moved) {
            let line = match layout.rows.get(at / halves) {
                Some(&Row::Line(h, l)) => Some((h, l)),
                Some(&Row::Pair(h, left, right)) => {
                    if at % 2 == 0 { left } else { right }.map(|l| (h, l))
                }
                _ => None,
            };
            if let Some((h, l)) = line
                && cx.selectable(&d.hunks[h].lines[l])
                && !line_sel
                    .as_ref()
                    .is_some_and(|sel| sel.hunk == h && sel.lines.contains(&l))
            {
                click_line(line_sel, &d.hunks[h], h, l, egui::Modifiers::SHIFT);
            }
        }
    }
}

/// Which line-number columns a diff shows: a new file has no old numbers and a deleted one no new
/// numbers, so that column is dropped. Hunks alone cannot tell: without context lines a modified
/// file's hunks can all be insertions.
fn gutters(d: &FileDiff) -> (bool, bool) {
    match d.kind {
        Some(ChangeKind::Added | ChangeKind::Untracked) => (false, true),
        Some(ChangeKind::Deleted) => (true, false),
        _ => (true, true),
    }
}

/// The narrowest pane that shows a diff side by side by itself: under it, each half cuts most
/// lines before what changed in them.
const SPLIT_MIN_WIDTH: f32 = 760.0;
/// How many characters a jump keeps visible on either side of the first one that differs.
const JUMP_LEAD: usize = 8;

/// Whether a diff in a pane `width` wide shows side by side ([`RepoTab::shows_split_diff`]).
fn shows_split(tab: &mut RepoTab, width: f32) -> bool {
    tab.split_has_room = width >= SPLIT_MIN_WIDTH;
    tab.shows_split_diff()
}

/// From this width the diff header's buttons keep their labels.
const HEADER_LABELS_WIDTH: f32 = 520.0;

/// A strip over a pane of code ([`theme::Metrics::pane_header_height`]) with the seam under it: what
/// is shown at the left, cut to leave the controls at the right edge their room. The controls lay
/// out left to right, so Tab meets them in reading order; the room they need is learnt from the
/// frame before.
pub(super) fn code_header(
    ui: &mut Ui,
    salt: impl std::hash::Hash + std::fmt::Debug,
    identity: impl FnOnce(&mut Ui),
    controls: impl FnOnce(&mut Ui),
) {
    let m = theme::metrics();
    let offered = ui.data(|d| d.get_temp::<Rect>(header_place_id()));
    withdraw_header(ui.ctx());
    let strip = offered.unwrap_or_else(|| {
        ui.allocate_space(vec2(ui.available_width(), m.pane_header_height))
            .1
    });
    // A strip of its own is inside the pane's clip; an offered one is above it.
    let clip = if offered.is_some() {
        strip
    } else {
        ui.clip_rect()
    };
    let inner = Rect::from_min_max(
        pos2(strip.left() + theme::MD, strip.top()),
        pos2(
            (strip.right() - theme::SM).max(strip.left() + theme::MD),
            strip.bottom(),
        ),
    );
    let width_id = ui.id().with(("code-header-controls", egui::Id::new(salt)));
    let known: f32 = ui.data(|d| d.get_temp(width_id)).unwrap_or(0.0);
    let split = (inner.right() - known).max(inner.left());
    let place = |id: &str, rect: Rect| {
        UiBuilder::new()
            .id_salt(("code-header", id.to_owned()))
            .max_rect(rect)
            .layout(Layout::left_to_right(Align::Center))
    };
    let left = Rect::from_min_max(
        inner.min,
        pos2((split - theme::MD).max(inner.left()), inner.bottom()),
    );
    let mut left_ui = ui.new_child(place("identity", left));
    left_ui.set_clip_rect(left.expand2(vec2(FOCUS_ROOM, 0.0)).intersect(clip));
    left_ui.spacing_mut().item_spacing.x = theme::SM;
    identity(&mut left_ui);
    let mut right_ui = ui.new_child(place(
        "controls",
        Rect::from_min_max(pos2(split, inner.top()), inner.max),
    ));
    right_ui.set_clip_rect(clip);
    right_ui.spacing_mut().item_spacing.x = theme::SM;
    controls(&mut right_ui);
    let used = right_ui.min_rect().width();
    if (used - known).abs() > 0.5 {
        ui.data_mut(|d| d.insert_temp(width_id, used));
        ui.ctx()
            .request_discard("the code header's controls changed width");
    }
    if offered.is_none() {
        paint::seam_h(
            ui.painter(),
            strip.x_range(),
            strip.bottom() - paint::SEAM * 0.5,
            palette(ui.ctx()).s().border,
        );
    }
}

fn header_place_id() -> egui::Id {
    egui::Id::new("code-header-place")
}

/// Gives the next [`code_header`] of this frame `place`, the free end of a strip already on screen,
/// instead of a row of its own: a very small window has no room for both. [`withdraw_header`] takes
/// back what nothing used.
pub(super) fn offer_header(ctx: &egui::Context, place: Rect) {
    ctx.data_mut(|d| d.insert_temp(header_place_id(), place));
}

pub(super) fn withdraw_header(ctx: &egui::Context) {
    ctx.data_mut(|d| d.remove::<Rect>(header_place_id()));
}

/// The room a folder needs beside its file's name: less shows only its first letter and dots.
pub(super) const DIR_MIN_WIDTH: f32 = 36.0;

/// What a focus ring takes outside its control.
const FOCUS_ROOM: f32 = 3.0;

/// What a code pane's header says a file is: its status letter, its name, its folder and the name it
/// had, each cut before the next one is.
pub(super) fn file_identity(ui: &mut Ui, entry: &canopy_core::FileEntry) {
    let p = palette(ui.ctx());
    let m = theme::metrics();
    ChangeBadge::new(entry.kind).show(ui);
    let (name, dir) = widgets::split_path(&entry.path);
    let name = RichText::new(name).font(FontId::new(m.lead_size, theme::semibold()));
    ui.add(egui::Label::new(name.color(p.text)).truncate())
        .kit_tooltip(&entry.path)
        .show();
    let faint = |ui: &mut Ui, text: String, tip: &str| {
        if ui.available_width() > DIR_MIN_WIDTH {
            let text = RichText::new(text).size(m.meta_size).color(p.text_faint);
            ui.add(egui::Label::new(text).truncate())
                .kit_tooltip(tip)
                .show();
        }
    };
    if !dir.is_empty() {
        faint(ui, dir.to_owned(), dir);
    }
    if let Some(old) = &entry.old_path {
        faint(ui, format!("← {old}"), old);
    }
}

/// A button of the diff header, with its name or without.
struct HeaderButton<'a> {
    label: &'a str,
    glyph: &'a str,
    tip: Option<&'a str>,
    tone: Option<Tone>,
    /// Why it is off.
    off: Option<&'a str>,
    id: egui::Id,
}

/// The file header: name, counts, layout and options, and the file-level action.
fn header(
    ui: &mut Ui,
    tab: &mut RepoTab,
    sel: &crate::tab::FileSelection,
    actions: &mut Vec<Action>,
) {
    let raster = tab.image_diff.is_some();
    let gitlink = sel.entry.kind != ChangeKind::Typechange
        && (sel.entry.old_mode == Some(0o160_000) || sel.entry.new_mode == Some(0o160_000));
    // A file without lines has nothing to lay out, give context to or blame.
    let lines = !gitlink && !raster && !tab.diff.as_deref().is_some_and(|d| d.binary);
    let pane = ui.available_width();
    let labels = pane >= HEADER_LABELS_WIDTH;
    let stat = tab
        .diff
        .as_deref()
        .filter(|d| {
            // A file without a line diff (binary, or an LFS pointer card) has no counts.
            let no_lines = (d.binary || d.lfs.is_some()) && d.additions + d.deletions == 0;
            !gitlink && !raster && !d.too_large && !no_lines
        })
        .map(|d| {
            (
                d.additions,
                d.deletions,
                diff_counts_galley(ui, d.additions, d.deletions),
            )
        })
        // A commit's list knows the counts already: they stay up while the diff loads.
        .or_else(|| {
            let e = &sel.entry;
            (tab.diff.is_none() && lines && e.additions + e.deletions > 0).then(|| {
                (
                    e.additions,
                    e.deletions,
                    diff_counts_galley(ui, e.additions, e.deletions),
                )
            })
        });
    let identity = |ui: &mut Ui| {
        let Some((added, removed, counts)) = &stat else {
            file_identity(ui, &sel.entry);
            return;
        };
        // Leave a complete count pair even if the path and rename need ellipsis.
        let mut text = ui.available_rect_before_wrap();
        text.max.x =
            (text.right() - counts.size().x - ui.spacing().item_spacing.x).max(text.left());
        if text.width() > 0.0 {
            let mut path =
                ui.new_child(UiBuilder::new().id_salt("diff-path-labels").max_rect(text));
            path.set_clip_rect(text.intersect(ui.clip_rect()));
            file_identity(&mut path, &sel.entry);
            // The child may report a minimum wider than its clip for several path
            // labels. Only advance across the space reserved for it.
            ui.advance_cursor_after_rect(path.min_rect().intersect(text));
        }
        show_diff_counts(ui, *added, *removed, Arc::clone(counts));
    };
    // The buttons keep their names while the pane has room; their tooltips name them always.
    let button = |ui: &mut Ui, spec: HeaderButton<'_>| {
        if labels {
            let mut b = Button::new(spec.label)
                .secondary()
                .size(Size::Sm)
                .icon(spec.glyph)
                .enabled(spec.off.is_none())
                .id_salt(spec.id);
            if let Some(tip) = spec.tip {
                b = b.tooltip(tip);
            }
            if let Some(tone) = spec.tone {
                b = b.icon_tone(tone);
            }
            if let Some(why) = spec.off {
                b = b.disabled_reason(why);
            }
            b.show(ui)
        } else {
            let mut b = IconButton::new(spec.glyph, spec.label)
                .size(Size::Sm)
                .enabled(spec.off.is_none())
                .id_salt(spec.id);
            if let Some(why) = spec.off {
                b = b.disabled_reason(why);
            }
            b.show(ui)
        }
    };
    let controls = |ui: &mut Ui| {
        if lines {
            diff_options(ui, tab, actions);
            if !sel.conflicted {
                let one_column = tab
                    .diff
                    .as_deref()
                    .is_some_and(|d| gutters(d) != (true, true));
                let split = shows_split(tab, pane);
                if let Some(split) = layout_toggle(ui, split, one_column) {
                    tab.split_anyway = split && pane < SPLIT_MIN_WIDTH;
                    actions.push(Action::SetSplitDiff(split));
                }
            }
            let blame = HeaderButton {
                label: "Blame",
                glyph: icon::USER_LIST,
                tip: Some("Show who last changed each line"),
                tone: None,
                off: (!sel.can_blame()).then_some("This file has no commits yet"),
                id: egui::Id::new("diff-blame"),
            };
            if button(ui, blame).clicked() {
                actions.push(Action::BlameFile);
            }
        }
        let path = sel.entry.path.clone();
        let (label, glyph, tone) = match (&sel.source, sel.conflicted) {
            (_, true) => ("Mark resolved", icon::CHECK, Some(Tone::Success)),
            // A commit's files have no action.
            (DiffSource::Commit(_), _) => return,
            (DiffSource::Unstaged, false) => ("Stage file", icon::PLUS, None),
            (DiffSource::Staged, false) => ("Unstage file", icon::MINUS, None),
        };
        let action = HeaderButton {
            label,
            glyph,
            tip: None,
            tone,
            off: None,
            // Keyed by the file too: a press that began on one file's button and ends after a
            // refresh selected another file clicks neither.
            id: egui::Id::new(("diff-file-action", label, &path)),
        };
        if button(ui, action).clicked() {
            actions.push(Action::Op(
                if sel.source == DiffSource::Staged && !sel.conflicted {
                    Op::Unstage(vec![path])
                } else {
                    Op::Stage(vec![path])
                },
            ));
        }
    };
    code_header(
        ui,
        (
            "diff",
            matches!(sel.source, DiffSource::Commit(_)),
            sel.conflicted,
        ),
        identity,
        controls,
    );
}

/// Unified / side-by-side switch, in icons: the diff under it shows which one is on. For a new or
/// deleted file, which is always one column, it is shown off on Unified and the choice is kept
/// for the next modified file.
fn layout_toggle(ui: &mut Ui, split: bool, one_column: bool) -> Option<bool> {
    const OPTIONS: [(bool, &str, &str); 2] = [
        (false, icon::ROWS, "Unified"),
        (true, icon::COLUMNS, "Side by side"),
    ];
    let mut value = split && !one_column;
    // A new or deleted file stays on Unified, chosen and lit; only Side by side is off.
    let changed = Segmented::icons(&mut value, &OPTIONS)
        // With its track it is as tall as the small buttons beside it.
        .size(Size::Xs)
        .label("Diff layout")
        .id_salt("diff-layout")
        .option_enabled(
            1,
            !one_column,
            Some("A new or deleted file has only one side, so it shows in one column."),
        )
        .show(ui)
        .changed();
    changed.then_some(value)
}

/// Paints one line (or one side of a pair). Returns the click modifiers when the user picked it.
#[expect(
    clippy::too_many_arguments,
    reason = "a cell needs its line, spans, rectangle, gutter, sides, selection and id"
)]
fn line_cell(
    ui: &Ui,
    cx: &Ctx<'_>,
    line: &DiffLine,
    spans: &[Span],
    rect: Rect,
    num_w: f32,
    (show_old, show_new): (bool, bool),
    picked: bool,
    id: (usize, usize),
    (list, index, seen): (Roving, usize, egui::Rangef),
    code_pan: Option<f32>,
) -> Option<egui::Modifiers> {
    let p = cx.p;
    let s = p.s();
    let marker = cx.conflicted
        && ["<<<<<<<", "=======", ">>>>>>>", "|||||||"]
            .iter()
            .any(|m| line.text.starts_with(m));
    // The line's ground, its line-number gutter's ground, and the sign's colour.
    let (bg, gutter, fg, sign) = match line.kind {
        LineKind::Added => (Some(s.added_bg), s.added_gutter, p.diff_added, "+"),
        LineKind::Removed => (Some(s.removed_bg), s.removed_gutter, p.diff_removed, "−"),
        LineKind::Context if marker => {
            // Neutral, with the tone in the sign: a row-wide wash of amber is mud on a dark theme.
            let ground = p.hover_strong();
            (Some(ground), ground, p.warning, "!")
        }
        LineKind::Context => (None, Color32::TRANSPARENT, p.text_faint, " "),
    };
    let selectable = cx.selectable(line);
    // The part in view, so that moving to a long line does not pan the code.
    let shown = Rect::from_x_y_ranges(seen.intersection(rect.x_range()), rect.y_range());
    let resp = list.interact(ui, shown, ui.id().with(("line", id)), index);
    let resp = if selectable {
        resp.on_hover_cursor(egui::CursorIcon::PointingHand)
    } else {
        resp
    };
    // The code is painted, so each visible line is also a node a screen reader reads: a line
    // that can be picked as a toggle (picked or not), the others as text.
    resp.widget_info(|| {
        let spoken = spoken_line(line, marker);
        if selectable {
            egui::WidgetInfo::selected(egui::WidgetType::SelectableLabel, true, picked, spoken)
        } else {
            egui::WidgetInfo::labeled(egui::WidgetType::Label, true, spoken)
        }
    });
    let painter = ui.painter();
    if let Some(bg) = bg {
        // The line numbers sit on the stronger gutter tint. A whole new or deleted file keeps
        // that and gives its code a quiet wash of the line tint, so it still reads as added or
        // removed without a solid block of colour.
        let gutter_w = num_w * crate::ui::count_f32(usize::from(show_old) + usize::from(show_new));
        let body = if cx.one_sided {
            bg.gamma_multiply(0.4)
        } else {
            bg
        };
        painter.rect_filled(rect, CornerRadius::ZERO, body);
        painter.rect_filled(
            Rect::from_min_size(rect.min, vec2(gutter_w + GUTTER_CLEAR, rect.height())),
            CornerRadius::ZERO,
            gutter,
        );
    }
    if !picked && selectable && resp.hovered() {
        painter.rect_filled(rect, CornerRadius::ZERO, p.hover());
    }
    // The picked line's wash lies on the change's own tint: its numbers take the main ink there.
    let number_ink = if picked { p.text } else { p.text_faint };
    if picked {
        painter.rect_filled(rect, CornerRadius::ZERO, p.selected());
        painter.rect_filled(
            Rect::from_min_size(rect.min, vec2(PICKED_MARK, rect.height())),
            CornerRadius::ZERO,
            p.accent,
        );
    }
    let cy = rect.center().y;
    let nf = FontId::monospace(theme::metrics().small_size);
    let mut x = rect.min.x;
    let number = |n: Option<u32>, right: f32| {
        let Some(n) = n else { return };
        let g = painter.layout_no_wrap(n.to_string(), nf.clone(), number_ink);
        // On the code's baseline: the numbers are smaller.
        let y = widgets::level_with(painter, &g, cx.mono.clone(), cy);
        painter.galley(pos2(right - g.size().x, y), g, number_ink);
    };
    if show_old {
        number(line.old_no, x + num_w - 4.0);
        x += num_w;
    }
    if show_new {
        number(line.new_no, x + num_w - 4.0);
        x += num_w;
    }
    painter.text(
        pos2(x + 8.0, cy),
        Align2::LEFT_CENTER,
        sign,
        cx.mono.clone(),
        fg,
    );
    let base = match line.kind {
        LineKind::Context if !marker => p.text_dim,
        _ => p.text,
    };
    let job = if marker {
        code_job(&line.text, &[], base, &p.syntax, &cx.mono)
    } else {
        code_job(&line.text, spans, base, &p.syntax, &cx.mono)
    };
    let galley = painter.layout_job(job);
    let code_left = x + 24.0;
    let split_clip = code_pan.map(|_| {
        // Keep the line number and change marker fixed while the code scrolls.
        let min = pos2(code_left.min(rect.right()), rect.top());
        painter.with_clip_rect(Rect::from_min_max(min, rect.max))
    });
    let code_painter = split_clip.as_ref().unwrap_or(painter);
    let code_x = code_left - code_pan.unwrap_or_default();
    let text_right = code_x + galley.size().x;
    code_painter.galley(pos2(code_x, cy - galley.size().y / 2.0), galley, base);
    // A line that runs past the visible edge fades out there, so it reads as continuing (scroll
    // sideways, or widen the pane) rather than as cut off.
    let edge = code_painter.clip_rect().max.x;
    if text_right > edge + 0.5 {
        let under = match bg {
            Some(bg) if cx.one_sided => theme::over(bg.gamma_multiply(0.4), s.pane),
            Some(bg) => theme::over(bg, s.pane),
            None => s.pane,
        };
        fade_edge(code_painter, rect.y_range(), edge, under);
    }
    let reveal = cx
        .focus_line
        .filter(|(line, _)| *line == id && resp.interact_rect.is_positive());
    if let Some((_, target)) = reveal {
        resp.request_focus();
        resp.ctx
            .data_mut(|d| d.insert_temp(reveal_id(), (resp.id, target.clone())));
    }
    // A picked line and the line under the keyboard are separate states. Use the visible
    // part of the cell so a wide diff can keep its ring while scrolled sideways.
    if resp.has_focus()
        && (reveal.is_some()
            || cx.revealed_line == Some(resp.id)
            || crate::ui::kit::focus_visible(ui.ctx()))
    {
        let visible = rect.intersect(painter.clip_rect());
        if visible.is_positive() {
            paint::inset_ring(painter, visible, CornerRadius::ZERO, p.focus);
        }
    }
    // A key already used to choose the palette command must not pick the line.
    if reveal.is_none() && selectable && resp.clicked() {
        return Some(ui.input(|i| i.modifiers));
    }
    None
}

/// What a screen reader says for a diff line: how it changed, its number and its text.
fn spoken_line(line: &DiffLine, marker: bool) -> String {
    let text = if line.text.trim().is_empty() {
        "blank"
    } else {
        line.text.as_str()
    };
    let number = |n: Option<u32>| n.map_or_else(String::new, |n| format!(" {n}"));
    match line.kind {
        _ if marker => format!("Conflict marker: {text}"),
        LineKind::Added => format!("Added line{}: {text}", number(line.new_no)),
        LineKind::Removed => format!("Removed line{}: {text}", number(line.old_no)),
        LineKind::Context => format!("Line{}: {text}", number(line.new_no.or(line.old_no))),
    }
}

/// How to act on part of a hunk, in the tooltip of its Stage or Unstage button.
const PICK_HINT: &str = "Click lines to pick part of the hunk.";

/// Width of the mark at the left of a picked line.
const PICKED_MARK: f32 = 4.0;

/// Fades from clear to `under` over the last pixels left of `edge`.
pub(super) fn fade_edge(painter: &egui::Painter, y: egui::Rangef, edge: f32, under: Color32) {
    const FADE_W: f32 = 28.0;
    let mut mesh = egui::Mesh::default();
    mesh.colored_vertex(pos2(edge - FADE_W, y.min), Color32::TRANSPARENT);
    mesh.colored_vertex(pos2(edge, y.min), under);
    mesh.colored_vertex(pos2(edge, y.max), under);
    mesh.colored_vertex(pos2(edge - FADE_W, y.max), Color32::TRANSPARENT);
    mesh.add_triangle(0, 1, 2);
    mesh.add_triangle(0, 2, 3);
    painter.add(egui::Shape::mesh(mesh));
}

/// What the numbers' gutter keeps clear after them; its tint ends there.
const GUTTER_CLEAR: f32 = 3.0;

/// A hunk header band with its actions (or the actions for the selected lines in it).
#[expect(
    clippy::too_many_arguments,
    reason = "the band needs its hunk, geometry, viewport, line selection and actions"
)]
fn hunk_header(
    ui: &mut Ui,
    cx: &Ctx<'_>,
    d: &FileDiff,
    h: usize,
    rect: Rect,
    visible_x: egui::Rangef,
    line_sel: &mut Option<LineSelection>,
    actions: &mut Vec<Action>,
) {
    let p = cx.p;
    let m = theme::metrics();
    let hunk = &d.hunks[h];
    let band = rect;
    // The header is painted: its text reaches a screen reader through a node of its own.
    ui.interact(band, ui.id().with(("hunk-header", h)), Sense::hover())
        .widget_info(|| {
            egui::WidgetInfo::labeled(
                egui::WidgetType::Label,
                true,
                format!("Hunk {}: {}", h + 1, hunk.header),
            )
        });
    // Concept 1's `.hunk`: the accent at about 7%.
    ui.painter().rect_filled(
        band,
        CornerRadius::ZERO,
        p.accent_tint().gamma_multiply(0.45),
    );
    let coordinates = FontId::monospace(m.small_size);
    let note_font = FontId::proportional(m.small_size);
    let visible_left = visible_x.min;
    // The buttons end where the header's do.
    let right = visible_x.max - theme::SM;
    if cx.conflicted || matches!(cx.source, DiffSource::Commit(_)) {
        ui.painter().text(
            pos2(visible_left + theme::MD, band.center().y),
            Align2::LEFT_CENTER,
            &hunk.header,
            coordinates,
            p.text_faint,
        );
        return;
    }
    if !cx.editable {
        let note = if cx.whole_file {
            // Said once, on the first hunk.
            if h == 0 {
                "Stage or discard the whole file"
            } else {
                ""
            }
        } else {
            "Actions are off while whitespace is ignored"
        };
        let note_width = ui
            .painter()
            .layout_no_wrap(note.into(), note_font.clone(), p.text_faint)
            .size()
            .x;
        let show_note = right - visible_left > note_width + 160.0;
        let header_right = if show_note {
            right - note_width - theme::LG
        } else {
            right
        };
        let header = widgets::single_line_galley(
            ui,
            hunk.header.clone(),
            coordinates,
            p.text_faint,
            header_right - (visible_left + theme::MD),
        );
        ui.painter().galley(
            pos2(
                visible_left + theme::MD,
                band.center().y - header.size().y / 2.0,
            ),
            header,
            p.text_faint,
        );
        if show_note {
            ui.painter().text(
                pos2(right, band.center().y),
                Align2::RIGHT_CENTER,
                note,
                note_font,
                p.text_faint,
            );
        }
        return;
    }
    let picked: Vec<usize> = line_sel
        .as_ref()
        .filter(|s| s.hunk == h)
        .map(|s| s.lines.iter().copied().collect())
        .unwrap_or_default();
    let n = picked.len();
    let lines_word = if n == 1 { "line" } else { "lines" };
    let lines = format!("{} {lines_word}", crate::number_format::count(ui, n));
    let buttons: Vec<(Option<HunkAction>, &str, String)> = match (cx.source, n) {
        (DiffSource::Unstaged, 0) => vec![
            (Some(HunkAction::Stage), icon::PLUS, "Stage hunk".into()),
            (
                Some(HunkAction::Discard),
                icon::ARROW_COUNTER_CLOCKWISE,
                "Discard hunk…".into(),
            ),
        ],
        (DiffSource::Staged, 0) => vec![(
            Some(HunkAction::Unstage),
            icon::MINUS,
            "Unstage hunk".into(),
        )],
        (DiffSource::Unstaged, _) => vec![
            (None, icon::X, "Clear".into()),
            (
                Some(HunkAction::Stage),
                icon::PLUS,
                format!("Stage {lines}"),
            ),
            (
                Some(HunkAction::Discard),
                icon::ARROW_COUNTER_CLOCKWISE,
                format!("Discard {lines}…"),
            ),
        ],
        (DiffSource::Staged, _) => vec![
            (None, icon::X, "Clear".into()),
            (
                Some(HunkAction::Unstage),
                icon::MINUS,
                format!("Unstage {lines}"),
            ),
        ],
        (DiffSource::Commit(_), _) => Vec::new(),
    };
    let actions_right = right;
    let icon_only = visible_x.span() < HUNK_ACTIONS_ICON_ONLY;
    // Hunks whose buttons read the same share one width, so scrolling to a new one measures nothing.
    let labels: Vec<&str> = buttons.iter().map(|(_, _, label)| label.as_str()).collect();
    let width_id = ui.id().with(("hunk-actions-width", icon_only, labels));
    let known: f32 = ui.ctx().data(|d| d.get_temp(width_id)).unwrap_or(0.0);
    let area = Rect::from_min_max(
        pos2((actions_right - known).max(visible_left), band.top()),
        pos2(actions_right.max(visible_left), band.bottom()),
    );
    // Anchored at the right edge but laid out left to right so Tab visits Stage before Discard.
    let mut row = ui.new_child(
        UiBuilder::new()
            .id_salt(("hunk-actions", h))
            .max_rect(area)
            .layout(Layout::left_to_right(Align::Center)),
    );
    row.spacing_mut().item_spacing.x = 0.0;
    for (i, (action, glyph, label)) in buttons.iter().enumerate() {
        let danger = *action == Some(HunkAction::Discard);
        if i > 0 {
            // Discard sits apart from Stage so a slip toward one never lands on the other.
            row.add_space(if danger { theme::LG } else { theme::SM });
        }
        let salt = ("hunk", h, label.as_str());
        let resp = if icon_only {
            let mut button = IconButton::new(glyph, label.as_str())
                .size(Size::Sm)
                .id_salt(salt);
            if danger {
                button = button.tone(Tone::Danger);
            }
            button.show(&mut row)
        } else {
            let tip = if n == 0 && !danger {
                format!("{label}. {PICK_HINT}")
            } else {
                label.clone()
            };
            // Only the glyph is red, so a page of hunks is not a page of warnings.
            let mut button = Button::new(label.as_str())
                .ghost()
                .size(Size::Sm)
                .icon(glyph)
                .tooltip(tip)
                .id_salt(salt);
            if danger {
                button = button.icon_tone(Tone::Danger);
            }
            button.show(&mut row)
        };
        if resp.clicked() {
            match action {
                None => *line_sel = None,
                Some(action) => {
                    let path = cx.path.to_owned();
                    let op = if n == 0 {
                        Op::Hunk {
                            action: *action,
                            path: path.clone(),
                            index: h,
                            key: hunk.key(),
                            context: cx.context,
                        }
                    } else {
                        Op::Lines {
                            action: *action,
                            path: path.clone(),
                            index: h,
                            key: hunk.key(),
                            lines: picked.clone(),
                            context: cx.context,
                        }
                    };
                    if danger {
                        let deletes = n == 0 && cx.untracked;
                        let (title, confirm) = if deletes {
                            (format!("Delete {path}?"), "Delete file".to_owned())
                        } else if n == 0 {
                            (
                                format!("Discard this hunk of {path}?"),
                                "Discard hunk".to_owned(),
                            )
                        } else {
                            (
                                format!("Discard {lines} of {path}?"),
                                format!("Discard {lines_word}"),
                            )
                        };
                        actions.push(Action::Confirm {
                            title,
                            body: if deletes {
                                "Git does not track this file, so discarding it deletes it. It \
                                 cannot be recovered."
                            } else {
                                "The change is thrown away. It cannot be recovered."
                            }
                            .into(),
                            confirm,
                            danger: true,
                            op,
                        });
                    } else {
                        actions.push(Action::Op(op));
                    }
                }
            }
        }
    }
    let used = row.min_rect().width();
    if (used - known).abs() > 0.5 {
        ui.ctx().data_mut(|d| d.insert_temp(width_id, used));
        ui.ctx().request_discard("hunk actions width");
    }
    let bx = if buttons.is_empty() {
        actions_right
    } else {
        (actions_right - used).max(visible_left)
    };
    let title_left = visible_left + 12.0;
    let title_room = bx - theme::SM - title_left;
    let header = widgets::single_line_galley(
        ui,
        hunk.header.clone(),
        coordinates,
        p.text_faint,
        title_room,
    );
    ui.painter().galley(
        pos2(title_left, band.center().y - header.size().y / 2.0),
        header,
        p.text_faint,
    );
}

/// The diff options popover's open state, and the popup id `--overlay diff-options` opens.
fn options_open_id() -> egui::Id {
    egui::Id::new(OPTIONS_POPUP)
}

/// Context lines and whitespace handling for this repository's diffs.
fn diff_options(ui: &mut Ui, tab: &mut RepoTab, actions: &mut Vec<Action>) {
    let p = palette(ui.ctx());
    let m = theme::metrics();
    let default = tab.diff_default;
    let prefs = &mut tab.diff_prefs;
    let mut changed = false;
    let anchor = IconButton::new(icon::SLIDERS_HORIZONTAL, "Diff options")
        .size(Size::Sm)
        // Lit while the diff leaves something out: whitespace changes.
        .active(prefs.whitespace != WhitespaceMode::Show)
        .id_salt("diff-options-button")
        .show(ui);
    let state = options_open_id().with("open");
    let mut open = ui.data(|d| d.get_temp::<bool>(state)).unwrap_or(false);
    if anchor.clicked() {
        open = !open;
    }
    // Screenshots open it by the popup id (`--overlay diff-options`).
    if egui::Popup::is_id_open(ui.ctx(), options_open_id()) {
        open = true;
    }
    Popover::new(OPTIONS_POPUP, &anchor)
        .width(300.0)
        .open(&mut open)
        .show(|ui| {
            ui.label(
                RichText::new("Diff options")
                    .font(FontId::new(m.body_size, theme::semibold()))
                    .color(p.text),
            );
            ui.label(
                RichText::new("For this repository")
                    .size(m.meta_size)
                    .color(p.text_faint),
            );
            ui.add_space(theme::MD);
            changed |= Slider::new(&mut prefs.context, 0..=25)
                .step(1.0)
                .label("Context lines")
                .header(true)
                .width(ui.available_width())
                .id_salt("diff-context-lines")
                .show(ui)
                .changed();
            ui.add_space(theme::MD);
            ui.label(RichText::new("Whitespace").color(p.text_dim));
            ui.add_space(2.0);
            changed |= Segmented::new(
                &mut prefs.whitespace,
                &WhitespaceMode::ALL.map(|mode| (mode, mode.label())),
            )
            .label("Whitespace")
            .id_salt("diff-whitespace")
            .show(ui)
            .changed();
            if prefs.whitespace != WhitespaceMode::Show {
                ui.add_space(4.0);
                ui.label(
                    RichText::new("Hunk and line actions are off while whitespace is ignored.")
                        .size(m.meta_size)
                        .color(p.text_faint),
                );
            }
            if *prefs != default {
                ui.add_space(theme::MD);
                if Button::new("Set as default")
                    .ghost()
                    .id_salt("diff-for-every-repository")
                    .show(ui)
                    .clicked()
                {
                    actions.push(Action::DiffPrefsForEveryRepository);
                }
            }
        });
    ui.data_mut(|d| d.insert_temp(state, open));
    if changed {
        actions.push(Action::DiffPrefsChanged);
    }
}

/// Explains mode changes alongside content, and identifies symbolic-link target lines.
fn metadata_note(diff: &FileDiff) -> Option<&'static str> {
    const LINK: u32 = 0o120_000;
    // The empty state already explains mode-only changes. With content changes the mode needs
    // saying too, so an executable-bit change is not hidden by its hunks.
    if let Some((old, new)) = diff.mode_change() {
        return (diff.binary || diff.too_large || !diff.hunks.is_empty())
            .then(|| mode_note(old, new));
    }
    let old = diff.old_mode == Some(LINK);
    let new = diff.new_mode == Some(LINK);
    if !old && !new {
        return None;
    }
    if diff.binary || diff.hunks.is_empty() {
        return Some("Symbolic link.");
    }
    Some(match (old, new) {
        (true, true) => "Symbolic link targets: − old, + new.",
        (true, false) => "Old symbolic link target (−).",
        (false, true) => "New symbolic link target (+).",
        (false, false) => return None,
    })
}

/// What a change of Git file mode means, in words.
fn mode_note(old: u32, new: u32) -> &'static str {
    const FILE: u32 = 0o100_644;
    const EXECUTABLE: u32 = 0o100_755;
    const LINK: u32 = 0o120_000;
    const SUBMODULE: u32 = 0o160_000;
    match (old, new) {
        (FILE, EXECUTABLE) => "Now executable.",
        (EXECUTABLE, FILE) => "No longer executable.",
        (LINK, FILE | EXECUTABLE) => "Was a symbolic link, now a regular file.",
        (FILE | EXECUTABLE, LINK) => "Was a regular file, now a symbolic link.",
        (FILE | EXECUTABLE, SUBMODULE) => "Was a regular file, now a submodule.",
        (SUBMODULE, FILE | EXECUTABLE) => "Was a submodule, now a regular file.",
        (LINK, SUBMODULE) => "Was a symbolic link, now a submodule.",
        (SUBMODULE, LINK) => "Was a submodule, now a symbolic link.",
        _ => "Only the file mode changed.",
    }
}

/// A submodule's diff: its recorded commits and what changed between them.
fn submodule_card(ui: &mut Ui, change: &canopy_core::SubmoduleChange) {
    let p = palette(ui.ctx());
    let m = theme::metrics();
    let id = |oid: Option<canopy_core::Oid>| {
        oid.map_or_else(|| "none".to_owned(), canopy_core::short_id)
    };
    let unchanged = change.old.is_some() && change.old == change.new;
    let (title, commits) = if unchanged {
        ("Submodule commit unchanged", id(change.old))
    } else {
        let title = match (change.old, change.new) {
            (None, _) => "Submodule added",
            (_, None) => "Submodule removed",
            _ => "Submodule moved",
        };
        (title, format!("{} → {}", id(change.old), id(change.new)))
    };
    egui::ScrollArea::vertical()
        .auto_shrink([false, false])
        .id_salt("submodule-diff")
        .show(ui, |ui| {
            ui.add_space(theme::MD);
            ui.horizontal(|ui| {
                ui.add_space(theme::MD);
                ui.label(
                    RichText::new(icon::PACKAGE)
                        .size(m.icon_md)
                        .color(p.text_dim),
                );
                ui.label(
                    RichText::new(title)
                        .size(m.body_size)
                        .strong()
                        .color(p.text),
                );
                ui.label(
                    RichText::new(commits)
                        .font(FontId::monospace(m.mono_size))
                        .color(p.text_dim),
                );
            });
            if unchanged {
                return;
            }
            let note = |ui: &mut Ui, text: &str| {
                ui.horizontal(|ui| {
                    ui.add_space(theme::MD);
                    ui.label(RichText::new(text).size(m.meta_size).color(p.text_faint));
                });
            };
            let list = |ui: &mut Ui, heading: String, commits: &[canopy_core::SubmoduleCommit]| {
                ui.add_space(theme::MD);
                ui.horizontal(|ui| {
                    ui.add_space(theme::MD);
                    ui.label(
                        RichText::new(heading)
                            .size(m.meta_size)
                            .strong()
                            .color(p.text_dim),
                    );
                });
                for c in commits {
                    ui.horizontal(|ui| {
                        ui.add_space(theme::MD);
                        ui.label(
                            RichText::new(canopy_core::short_id(c.oid))
                                .font(FontId::monospace(m.mono_size))
                                .color(p.accent),
                        );
                        ui.add(
                            egui::Label::new(RichText::new(&c.summary).color(p.text)).truncate(),
                        );
                    });
                }
            };
            if !change.log.added.is_empty() {
                let n = change.log.added.len();
                let more = if change.log.truncated && n == canopy_core::SUBMODULE_LOG_LIMIT {
                    "+"
                } else {
                    ""
                };
                list(
                    ui,
                    format!("{n}{more} new commit{}", if n == 1 { "" } else { "s" }),
                    &change.log.added,
                );
            }
            if !change.log.removed.is_empty() {
                let n = change.log.removed.len();
                let more = if change.log.truncated && n == canopy_core::SUBMODULE_LOG_LIMIT {
                    "+"
                } else {
                    ""
                };
                list(
                    ui,
                    format!("{n}{more} commit{} left out", if n == 1 { "" } else { "s" }),
                    &change.log.removed,
                );
            }
            let missing = (change.old.is_some() && !change.old_present)
                || (change.new.is_some() && !change.new_present);
            if missing {
                ui.add_space(theme::MD);
                note(
                    ui,
                    "Some commits are not in the local submodule. Update it to see them.",
                );
            } else if change.old.is_some()
                && change.new.is_some()
                && change.log.added.is_empty()
                && change.log.removed.is_empty()
            {
                ui.add_space(theme::MD);
                note(ui, "No commits between the two.");
            }
        });
}

/// What the diff of a path stored with Git LFS shows in place of the file: each side's size and
/// object id, old to new, and why the content is not compared when it is not. The pointer text
/// is one toggle away.
fn lfs_card(ui: &mut Ui, tab: &mut RepoTab, lfs: &canopy_core::LfsDiff, actions: &mut Vec<Action>) {
    use canopy_core::LfsOmitted;
    let p = palette(ui.ctx());
    let m = theme::metrics();
    let note = |ui: &mut Ui, text: &str, color: Color32| {
        ui.horizontal_wrapped(|ui| {
            ui.add_space(theme::MD);
            ui.label(RichText::new(text).size(m.meta_size).color(color));
        });
    };
    ui.add_space(theme::MD);
    ui.horizontal(|ui| {
        ui.add_space(theme::MD);
        ui.label(
            RichText::new(icon::HARD_DRIVES)
                .size(m.icon_md)
                .color(p.text_dim),
        );
        ui.label(
            RichText::new("Stored with Git LFS")
                .size(m.body_size)
                .strong()
                .color(p.text),
        );
    });
    ui.add_space(theme::XS);
    let mono = FontId::monospace(m.mono_size);
    for (label, side, none) in [
        ("Before", &lfs.old, "none (the file is new)"),
        ("After", &lfs.new, "none (the file is deleted)"),
    ] {
        ui.horizontal_wrapped(|ui| {
            ui.add_space(theme::MD);
            ui.label(RichText::new(label).size(m.meta_size).color(p.text_faint));
            let Some(side) = side else {
                ui.label(RichText::new(none).size(m.meta_size).color(p.text_dim));
                return;
            };
            ui.label(
                RichText::new(crate::lfs::human_size(side.size))
                    .size(m.body_size)
                    .color(p.text),
            );
            match &side.oid {
                Some(oid) => {
                    ui.label(
                        RichText::new(crate::lfs::short_oid(oid))
                            .font(mono.clone())
                            .color(p.text_dim),
                    )
                    .kit_tooltip(oid)
                    .show();
                }
                None => {
                    ui.label(
                        RichText::new("working file")
                            .size(m.meta_size)
                            .color(p.text_dim),
                    );
                }
            }
            if side.pointer.is_some() && !side.downloaded {
                ui.label(
                    RichText::new(format!("{}  Not downloaded", icon::CLOUD_SLASH))
                        .size(m.meta_size)
                        .color(p.warning),
                );
            }
        });
    }
    ui.add_space(theme::XS);
    match lfs.omitted {
        Some(LfsOmitted::NotDownloaded) => note(
            ui,
            "The content is not on this computer, so only the pointers are compared.",
            p.text_dim,
        ),
        Some(LfsOmitted::Binary) => note(ui, "Binary content is not compared.", p.text_dim),
        Some(LfsOmitted::TooLarge) => {
            note(ui, "The content is too large to compare here.", p.text_dim);
        }
        None => {}
    }
    if lfs.pointer_only() {
        let reason = tab.lfs.unavailable();
        ui.horizontal(|ui| {
            ui.add_space(theme::MD);
            let download = Button::new("Download LFS files")
                .secondary()
                .size(Size::Sm)
                .icon(icon::DOWNLOAD_SIMPLE)
                .enabled(reason.is_none() && tab.running.is_none())
                .disabled_reason(
                    reason
                        .clone()
                        .unwrap_or_else(|| "Another operation is still running".to_owned()),
                )
                .tooltip("git lfs pull: download the objects and write them into the files")
                .show(ui);
            if download.clicked() && reason.is_none() {
                actions.push(Action::Op(Op::LfsPull));
            }
        });
    }
    let pointers: Vec<&str> = [&lfs.old, &lfs.new]
        .into_iter()
        .flatten()
        .filter_map(|s| s.pointer.as_deref())
        .collect();
    if !pointers.is_empty() {
        ui.add_space(theme::XS);
        ui.horizontal(|ui| {
            ui.add_space(theme::MD);
            crate::ui::kit::toggle::Checkbox::new(&mut tab.lfs.show_pointer, "Show pointer text")
                .tooltip("The small text Git stores in place of the file")
                .show(ui);
        });
        if tab.lfs.show_pointer {
            for text in pointers {
                ui.horizontal(|ui| {
                    ui.add_space(theme::MD);
                    ui.label(
                        RichText::new(text.trim_end())
                            .font(mono.clone())
                            .color(p.text_dim),
                    );
                });
            }
        }
    }
    ui.add_space(theme::SM);
}

fn empty(ui: &mut Ui, glyph: &str, title: &str, body: &str) {
    EmptyState::new(title)
        .icon(glyph)
        .body(body)
        .compact(true)
        .show(ui);
}

#[cfg(test)]
mod tests {
    #[test]
    fn a_mode_change_is_said_in_words() {
        assert_eq!(mode_note(0o100_644, 0o100_755), "Now executable.");
        assert_eq!(mode_note(0o100_755, 0o100_644), "No longer executable.");
        assert!(mode_note(0o120_000, 0o100_644).contains("symbolic link, now a regular file"));
        assert!(mode_note(0o100_644, 0o120_000).contains("regular file, now a symbolic link"));
    }

    use super::*;

    fn hunk(kinds: &str) -> Hunk {
        Hunk {
            header: "@@".into(),
            old_start: 1,
            old_lines: 0,
            new_start: 1,
            new_lines: 0,
            lines: kinds
                .chars()
                .map(|c| DiffLine {
                    kind: match c {
                        '+' => LineKind::Added,
                        '-' => LineKind::Removed,
                        _ => LineKind::Context,
                    },
                    old_no: None,
                    new_no: None,
                    text: String::new(),
                })
                .collect(),
        }
    }

    /// The words a submodule card paints for `change`.
    fn card_texts(change: &canopy_core::SubmoduleChange) -> Vec<String> {
        let ctx = egui::Context::default();
        crate::ui::fonts::install(&ctx);
        theme::apply(&ctx, theme::ThemeId::Midnight, theme::Appearance::STILL);
        let mut texts = Vec::new();
        for _ in 0..2 {
            let mut output = ctx.run_ui(egui::RawInput::default(), |ui| {
                submodule_card(ui, change);
            });
            output.textures_delta.clear();
            texts = output
                .shapes
                .iter()
                .filter_map(|s| match &s.shape {
                    egui::Shape::Text(t) => Some(t.galley.text().to_owned()),
                    _ => None,
                })
                .collect();
        }
        texts
    }

    #[test]
    fn a_new_submodule_has_no_commits_to_compare() {
        let id = |n: u8| canopy_core::Oid::from_bytes(&[n; 20]).expect("oid");
        let change = |old: Option<u8>| canopy_core::SubmoduleChange {
            old: old.map(id),
            new: Some(id(2)),
            old_present: old.is_some(),
            new_present: true,
            log: canopy_core::SubmoduleLog::default(),
        };
        let moved = card_texts(&change(Some(1)));
        assert!(
            moved.iter().any(|t| t == "No commits between the two."),
            "a moved pointer with no commits between says so: {moved:?}"
        );
        let added = card_texts(&change(None));
        assert!(
            !added.iter().any(|t| t.contains("No commits between")),
            "an added submodule has nothing to compare: {added:?}"
        );
    }

    #[test]
    fn diff_options_use_the_settings_whitespace_labels() {
        use crate::ui::kit::testkit::{ctx, spoken};

        let ctx = ctx();
        let (worker, _, _) = crate::worker::Worker::detached();
        let mut tab = RepoTab::with_worker(
            std::path::PathBuf::from("fixture"),
            100,
            crate::settings::DiffPrefs::default(),
            worker,
        );

        let mut nodes = Vec::new();
        for _ in 0..3 {
            egui::Popup::open_id(&ctx, options_open_id());
            nodes = spoken(&ctx, |ui| diff_options(ui, &mut tab, &mut Vec::new()));
        }
        let labels: Vec<_> = nodes
            .iter()
            .filter_map(|node| node.label.as_deref())
            .collect();
        for expected in WhitespaceMode::ALL.map(WhitespaceMode::label) {
            let appearances = labels.iter().filter(|&&label| label == expected).count();
            assert_eq!(appearances, 1, "{expected}: {labels:?}");
        }
        assert!(!labels.contains(&"Ignore trailing"), "{labels:?}");
    }

    #[test]
    fn an_unchanged_submodule_commit_is_not_shown_as_moved() {
        let oid = canopy_core::Oid::from_bytes(&[2; 20]).expect("oid");
        let change = canopy_core::SubmoduleChange {
            old: Some(oid),
            new: Some(oid),
            old_present: true,
            new_present: true,
            log: canopy_core::SubmoduleLog::default(),
        };
        let words = card_texts(&change);
        assert!(
            words.iter().any(|t| t == "Submodule commit unchanged"),
            "{words:?}"
        );
        assert!(
            !words
                .iter()
                .any(|t| t.contains("→") || t.contains("No commits between")),
            "{words:?}"
        );
    }

    /// J2: an unstaged file's header has Stage file where a staged one's has Unstage file; a
    /// commit's file has neither.
    #[test]
    fn the_header_stages_and_unstages_the_whole_file() {
        use crate::ui::kit::testkit::{ctx, spoken};
        let ctx = ctx();
        let (worker, _, _) = crate::worker::Worker::detached();
        let mut tab = RepoTab::with_worker(
            std::path::PathBuf::from("fixture"),
            100,
            crate::settings::DiffPrefs::default(),
            worker,
        );
        for (source, stage, unstage) in [
            (DiffSource::Unstaged, true, false),
            (DiffSource::Staged, false, true),
            (
                DiffSource::Commit(canopy_core::Oid::ZERO_SHA1),
                false,
                false,
            ),
        ] {
            let sel = crate::tab::FileSelection {
                source,
                entry: canopy_core::FileEntry {
                    path: "src/main.rs".into(),
                    old_path: None,
                    kind: ChangeKind::Modified,
                    additions: 1,
                    deletions: 1,
                    lfs: false,
                    old_mode: Some(0o100_644),
                    new_mode: Some(0o100_644),
                },
                conflicted: false,
            };
            let mut actions = Vec::new();
            let mut nodes = Vec::new();
            for _ in 0..3 {
                nodes = spoken(&ctx, |ui| header(ui, &mut tab, &sel, &mut actions));
            }
            let has = |label: &str| nodes.iter().any(|n| n.label.as_deref() == Some(label));
            assert_eq!(has("Stage file"), stage, "{source:?}");
            assert_eq!(has("Unstage file"), unstage, "{source:?}");
        }
    }

    /// F14: the header is one row at every width: the name gives way, never a control, and a
    /// narrow pane's buttons go down to their icons.
    #[test]
    fn a_narrow_header_keeps_one_row_and_every_control() {
        use crate::ui::kit::testkit::{ctx, spoken};
        let ctx = ctx();
        let (worker, _, _) = crate::worker::Worker::detached();
        let mut tab = RepoTab::with_worker(
            std::path::PathBuf::from("fixture"),
            100,
            crate::settings::DiffPrefs::default(),
            worker,
        );
        let sel = |path: &str| crate::tab::FileSelection {
            source: DiffSource::Staged,
            entry: canopy_core::FileEntry {
                path: path.into(),
                old_path: None,
                kind: ChangeKind::Modified,
                additions: 2,
                deletions: 1,
                lfs: false,
                old_mode: Some(0o100_644),
                new_mode: Some(0o100_644),
            },
            conflicted: false,
        };
        let rows = |width: f32, path: &str, tab: &mut RepoTab| {
            let sel = sel(path);
            let mut nodes = Vec::new();
            for _ in 0..4 {
                nodes = spoken(&ctx, |ui| {
                    ui.set_width(width);
                    header(ui, tab, &sel, &mut Vec::new());
                });
            }
            let (name, _) = widgets::split_path(path);
            let bounds = |label: &str| {
                nodes
                    .iter()
                    .find(|n| n.label.as_deref().or(n.value.as_deref()) == Some(label))
                    .and_then(|n| n.bounds)
                    .unwrap_or_else(|| panic!("{label}: {nodes:?}"))
            };
            ["Diff options", "Unified", "Blame", "Unstage file"]
                .map(|control| (bounds(name), control, bounds(control)))
        };
        let long = format!("src/{}.rs", "a_very_long_module_name".repeat(4));
        for width in [240.0, 320.0, 520.0, 600.0, 900.0] {
            for path in ["src/main.rs", long.as_str()] {
                for (name, control, at) in rows(width, path, &mut tab) {
                    assert!(
                        (name.center().y - at.center().y).abs() < 2.0,
                        "{control} on the name's row at {width}: {name:?} {at:?}"
                    );
                    assert!(
                        at.left() >= name.right() && at.right() <= width,
                        "{control} whole beside the name at {width}: {name:?} {at:?}"
                    );
                }
            }
        }
    }

    #[test]
    fn long_rename_header_keeps_the_grouped_totals_inside_its_clip() {
        use crate::number_format::{self, NumberFormat};

        let ctx = crate::ui::kit::testkit::ctx();
        let (worker, _, _) = crate::worker::Worker::detached();
        let mut tab = RepoTab::with_worker(
            std::path::PathBuf::from("fixture"),
            100,
            crate::settings::DiffPrefs::default(),
            worker,
        );
        let sel = crate::tab::FileSelection {
            source: DiffSource::Unstaged,
            entry: canopy_core::FileEntry {
                path: format!("{}/{}.rs", "directory".repeat(12), "new_file".repeat(30)),
                old_path: Some(format!("{}.rs", "old_file".repeat(28))),
                kind: ChangeKind::Renamed,
                additions: 12_345,
                deletions: 6_789,
                lfs: false,
                old_mode: Some(0o100_644),
                new_mode: Some(0o100_644),
            },
            conflicted: false,
        };
        tab.diff = Some(Arc::new(FileDiff {
            additions: sel.entry.additions,
            deletions: sel.entry.deletions,
            ..FileDiff::default()
        }));
        for width in [720.0, 430.0] {
            for (format, pair) in [
                (NumberFormat::Plain, "+12345−6789"),
                (NumberFormat::Dot, "+12.345−6.789"),
            ] {
                number_format::set_for_frame(&ctx, format);
                for _ in 0..4 {
                    let mut out = ctx.run_ui(egui::RawInput::default(), |ui| {
                        ui.set_width(width);
                        header(ui, &mut tab, &sel, &mut Vec::new());
                    });
                    out.textures_delta.clear();
                    let (painted, clip) = out
                        .shapes
                        .iter()
                        .find_map(|shape| match &shape.shape {
                            egui::Shape::Text(text) if text.galley.text() == pair => {
                                Some((text.visual_bounding_rect(), shape.clip_rect))
                            }
                            _ => None,
                        })
                        .expect("both totals painted");
                    assert!(
                        clip.left() <= painted.left()
                            && clip.right() >= painted.right()
                            && painted.right() <= width,
                        "{format:?}/{width}: {painted:?} outside {clip:?}",
                    );
                }
            }
        }
    }

    /// The header settles at every width: once laid out it asks for no more frames, also where
    /// its controls wrap on their own (a narrow pane and a short file name).
    #[test]
    fn the_header_settles_at_every_width() {
        let ctx = crate::ui::kit::testkit::ctx();
        let (worker, _, _) = crate::worker::Worker::detached();
        let mut tab = RepoTab::with_worker(
            std::path::PathBuf::from("fixture"),
            100,
            crate::settings::DiffPrefs::default(),
            worker,
        );
        let sel = crate::tab::FileSelection {
            source: DiffSource::Unstaged,
            entry: canopy_core::FileEntry {
                path: "a.rs".into(),
                old_path: None,
                kind: ChangeKind::Modified,
                additions: 2,
                deletions: 1,
                lfs: false,
                old_mode: Some(0o100_644),
                new_mode: Some(0o100_644),
            },
            conflicted: false,
        };
        for width in (160..=700).step_by(20) {
            let width = crate::ui::count_f32(width);
            let mut asks = true;
            for _ in 0..10 {
                let mut out = ctx.run_ui(egui::RawInput::default(), |ui| {
                    ui.set_width(width);
                    header(ui, &mut tab, &sel, &mut Vec::new());
                });
                out.textures_delta.clear();
                asks = out
                    .viewport_output
                    .values()
                    .any(|v| v.repaint_delay.is_zero());
            }
            assert!(!asks, "the header keeps asking for frames at {width}");
        }
    }

    /// The header's Stage file is a different button for each file: a press that began on one
    /// file's button and ends after a refresh selected another file stages neither.
    #[test]
    fn each_file_has_its_own_stage_button() {
        let ctx = crate::ui::kit::testkit::ctx();
        ctx.enable_accesskit();
        let (worker, _, _) = crate::worker::Worker::detached();
        let mut tab = RepoTab::with_worker(
            std::path::PathBuf::from("fixture"),
            100,
            crate::settings::DiffPrefs::default(),
            worker,
        );
        let mut stage_id = |path: &str| {
            let sel = crate::tab::FileSelection {
                source: DiffSource::Unstaged,
                entry: canopy_core::FileEntry {
                    path: path.into(),
                    old_path: None,
                    kind: ChangeKind::Modified,
                    additions: 2,
                    deletions: 1,
                    lfs: false,
                    old_mode: Some(0o100_644),
                    new_mode: Some(0o100_644),
                },
                conflicted: false,
            };
            let mut out = ctx.run_ui(egui::RawInput::default(), |ui| {
                header(ui, &mut tab, &sel, &mut Vec::new());
            });
            out.textures_delta.clear();
            out.platform_output
                .accesskit_update
                .expect("nodes")
                .nodes
                .into_iter()
                .find(|(_, n)| n.label() == Some("Stage file"))
                .map(|(id, _)| id)
                .expect("a Stage file button")
        };
        assert_ne!(stage_id("a.rs"), stage_id("b.rs"));
    }

    #[test]
    fn a_gitlink_header_omits_text_diff_controls_but_keeps_unstaging() {
        use crate::ui::kit::testkit::{ctx, spoken};
        let ctx = ctx();
        let (worker, _, _) = crate::worker::Worker::detached();
        let mut tab = RepoTab::with_worker(
            std::path::PathBuf::from("fixture"),
            100,
            crate::settings::DiffPrefs::default(),
            worker,
        );
        for mode in [0o100_644, 0o160_000] {
            let sel = crate::tab::FileSelection {
                source: DiffSource::Staged,
                entry: canopy_core::FileEntry {
                    path: "deps/lib".into(),
                    old_path: None,
                    kind: ChangeKind::Modified,
                    additions: 0,
                    deletions: 0,
                    lfs: false,
                    old_mode: Some(mode),
                    new_mode: Some(mode),
                },
                conflicted: false,
            };
            let mut nodes = Vec::new();
            for _ in 0..3 {
                nodes = spoken(&ctx, |ui| header(ui, &mut tab, &sel, &mut Vec::new()));
            }
            let has = |label: &str| nodes.iter().any(|n| n.label.as_deref() == Some(label));
            assert!(has("Unstage file"), "whole-file actions remain available");
            assert_eq!(
                has("Diff options"),
                mode != 0o160_000,
                "text options are inapplicable to gitlinks: {nodes:?}"
            );
            assert_eq!(
                has("Diff layout"),
                mode != 0o160_000,
                "gitlinks have no text columns: {nodes:?}"
            );
        }
    }

    #[test]
    fn an_omitted_typechange_preview_keeps_metadata_without_fake_counts() {
        use crate::ui::kit::testkit::{ctx, spoken};
        let ctx = ctx();
        let (worker, _, _) = crate::worker::Worker::detached();
        let mut tab = RepoTab::with_worker(
            std::path::PathBuf::from("fixture"),
            100,
            crate::settings::DiffPrefs::default(),
            worker,
        );
        let d = Arc::new(FileDiff {
            path: "large.txt".into(),
            kind: Some(ChangeKind::Typechange),
            too_large: true,
            old_mode: Some(0o100_644),
            new_mode: Some(0o120_000),
            ..FileDiff::default()
        });
        assert!(
            metadata_note(&d).is_some(),
            "the mode is not omitted with the preview"
        );
        tab.file = Some(crate::tab::FileSelection {
            source: DiffSource::Staged,
            entry: canopy_core::FileEntry {
                path: d.path.clone(),
                kind: ChangeKind::Typechange,
                old_path: None,
                additions: 1,
                deletions: 20_000,
                lfs: false,
                old_mode: d.old_mode,
                new_mode: d.new_mode,
            },
            conflicted: false,
        });
        tab.diff = Some(d);
        let mut nodes = Vec::new();
        for _ in 0..3 {
            nodes = spoken(&ctx, |ui| show(ui, &mut tab, &mut Vec::new()));
        }
        assert!(
            nodes
                .iter()
                .any(|n| n.label.as_deref() == Some("Unstage file"))
        );
        assert!(
            nodes.iter().all(|n| n
                .value
                .as_deref()
                .is_none_or(|value| { value != "0 additions, 0 deletions" })),
            "omitted lines do not mean zero changes: {nodes:?}"
        );
    }

    #[test]
    fn a_file_without_a_line_diff_shows_no_counts() {
        use crate::ui::kit::testkit::{ctx, spoken};
        let ctx = ctx();
        let (worker, _, _) = crate::worker::Worker::detached();
        let mut tab = RepoTab::with_worker(
            std::path::PathBuf::from("fixture"),
            100,
            crate::settings::DiffPrefs::default(),
            worker,
        );
        let sel = crate::tab::FileSelection {
            source: DiffSource::Staged,
            entry: canopy_core::FileEntry {
                path: "model.bin".into(),
                kind: ChangeKind::Modified,
                old_path: None,
                additions: 2,
                deletions: 2,
                lfs: false,
                old_mode: None,
                new_mode: None,
            },
            conflicted: false,
        };
        let pointers = canopy_core::LfsDiff {
            old: None,
            new: None,
            omitted: None,
        };
        for (binary, lfs, counted) in [
            (true, None, false),
            (false, Some(pointers), false),
            (false, None, true),
        ] {
            tab.diff = Some(Arc::new(FileDiff {
                path: sel.entry.path.clone(),
                kind: Some(ChangeKind::Modified),
                binary,
                lfs,
                ..FileDiff::default()
            }));
            let mut nodes = Vec::new();
            for _ in 0..3 {
                nodes = spoken(&ctx, |ui| header(ui, &mut tab, &sel, &mut Vec::new()));
            }
            let shown = nodes
                .iter()
                .any(|n| n.value.as_deref() == Some("0 additions, 0 deletions"));
            assert_eq!(shown, counted, "binary {binary}: {nodes:?}");
        }
    }

    #[test]
    fn file_submodule_type_changes_render_both_sides() {
        use crate::ui::kit::testkit::{ctx, spoken};
        for source in [
            DiffSource::Staged,
            DiffSource::Commit(canopy_core::Oid::ZERO_SHA1),
        ] {
            for split in [false, true] {
                for reverse in [false, true] {
                    let ctx = ctx();
                    let (worker, _, _) = crate::worker::Worker::detached();
                    let mut tab = RepoTab::with_worker(
                        std::path::PathBuf::from("fixture"),
                        100,
                        crate::settings::DiffPrefs::default(),
                        worker,
                    );
                    let id = canopy_core::Oid::from_bytes(&[2; 20]).expect("oid");
                    let pointer = format!("Subproject commit {id}");
                    let (old_mode, new_mode, old, new) = if reverse {
                        (0o160_000, 0o100_644, pointer.as_str(), "replacement text")
                    } else {
                        (0o100_644, 0o160_000, "original text", pointer.as_str())
                    };
                    tab.split_diff = split;
                    tab.split_anyway = split;
                    tab.file = Some(crate::tab::FileSelection {
                        source,
                        entry: canopy_core::FileEntry {
                            path: "dependency".into(),
                            old_path: None,
                            kind: ChangeKind::Typechange,
                            additions: 1,
                            deletions: 1,
                            lfs: false,
                            old_mode: Some(old_mode),
                            new_mode: Some(new_mode),
                        },
                        conflicted: false,
                    });
                    let mut old_hunk = hunk("-");
                    old_hunk.lines[0].old_no = Some(1);
                    old_hunk.lines[0].text = old.into();
                    let mut new_hunk = hunk("+");
                    new_hunk.lines[0].new_no = Some(1);
                    new_hunk.lines[0].text = new.into();
                    tab.diff = Some(Arc::new(FileDiff {
                        path: "dependency".into(),
                        kind: Some(ChangeKind::Typechange),
                        hunks: vec![old_hunk, new_hunk],
                        additions: 1,
                        deletions: 1,
                        old_mode: Some(old_mode),
                        new_mode: Some(new_mode),
                        submodule: Some(canopy_core::SubmoduleChange {
                            old: reverse.then_some(id),
                            new: (!reverse).then_some(id),
                            old_present: false,
                            new_present: false,
                            log: canopy_core::SubmoduleLog::default(),
                        }),
                        ..FileDiff::default()
                    }));
                    let mut nodes = Vec::new();
                    let mut actions = Vec::new();
                    for _ in 0..3 {
                        nodes = spoken(&ctx, |ui| show(ui, &mut tab, &mut actions));
                    }
                    for label in [
                        format!("Removed line 1: {old}"),
                        format!("Added line 1: {new}"),
                        "Diff layout".into(),
                        "Diff options".into(),
                    ] {
                        assert!(
                            nodes.iter().any(|n| {
                                n.label.as_deref().or(n.value.as_deref()) == Some(&label)
                            }),
                            "{source:?}, split={split}, reverse={reverse}: missing {label:?} in {nodes:?}"
                        );
                    }
                    assert!(
                        !nodes
                            .iter()
                            .any(|n| n.label.as_deref().is_some_and(|label| {
                                label.starts_with("Stage hunk") || label.starts_with("Discard hunk")
                            }))
                    );
                    assert!(actions.is_empty());
                }
            }
        }
    }

    #[test]
    fn only_a_new_or_deleted_file_drops_a_line_number_column() {
        let diff = |kind| FileDiff {
            kind: Some(kind),
            hunks: vec![Hunk {
                header: String::new(),
                old_start: 0,
                old_lines: 0,
                new_start: 1,
                new_lines: 3,
                lines: Vec::new(),
            }],
            ..FileDiff::default()
        };
        assert_eq!(gutters(&diff(ChangeKind::Added)), (false, true));
        assert_eq!(gutters(&diff(ChangeKind::Untracked)), (false, true));
        assert_eq!(gutters(&diff(ChangeKind::Deleted)), (true, false));
        // Without context lines, a modified file's hunks can all be pure insertions.
        assert_eq!(gutters(&diff(ChangeKind::Modified)), (true, true));
    }

    /// Labels and bounds of the AccessKit nodes one frame of a working-copy hunk header made,
    /// `width` wide, and the actions it pushed.
    fn hunk_frame(
        ctx: &egui::Context,
        width: f32,
        events: Vec<egui::Event>,
    ) -> (Vec<(String, Rect)>, Vec<Action>) {
        hunk_frame_of(ctx, false, width, events)
    }

    /// [`hunk_frame`] of a file git tracks, or one it does not.
    fn hunk_frame_of(
        ctx: &egui::Context,
        untracked: bool,
        width: f32,
        events: Vec<egui::Event>,
    ) -> (Vec<(String, Rect)>, Vec<Action>) {
        let d = FileDiff {
            hunks: vec![hunk(" +")],
            ..Default::default()
        };
        let mut pushed = Vec::new();
        ctx.enable_accesskit();
        let mut output = ctx.run_ui(
            egui::RawInput {
                events,
                ..Default::default()
            },
            |ui| {
                let cx = Ctx {
                    untracked,
                    p: palette(ui.ctx()),
                    source: &DiffSource::Unstaged,
                    path: "file.rs",
                    conflicted: false,
                    one_sided: false,
                    editable: true,
                    focus_line: None,
                    revealed_line: None,
                    whole_file: false,
                    context: 3,
                    highlights: None,
                    mono: FontId::monospace(theme::metrics().mono_size),
                };
                let rect = Rect::from_min_size(pos2(0.0, 40.0), vec2(width, row_heights().1));
                hunk_header(ui, &cx, &d, 0, rect, rect.x_range(), &mut None, &mut pushed);
            },
        );
        output.textures_delta.clear();
        let nodes = output
            .platform_output
            .accesskit_update
            .map(|u| {
                u.nodes
                    .iter()
                    .filter_map(|(_, n)| {
                        let b = n.bounds()?;
                        let r = Rect::from_min_max(
                            pos2(crate::ui::to_f32(b.x0), crate::ui::to_f32(b.y0)),
                            pos2(crate::ui::to_f32(b.x1), crate::ui::to_f32(b.y1)),
                        );
                        Some((n.label()?.to_owned(), r))
                    })
                    .collect()
            })
            .unwrap_or_default();
        (nodes, pushed)
    }

    fn themed() -> egui::Context {
        let ctx = egui::Context::default();
        crate::ui::fonts::install(&ctx);
        theme::apply(&ctx, theme::ThemeId::Midnight, theme::Appearance::STILL);
        ctx
    }

    fn diff_tab(hunks: Vec<Hunk>) -> RepoTab {
        let path = "src/main.rs";
        let (worker, _, _) = crate::worker::Worker::detached();
        let mut tab = RepoTab::with_worker(
            std::path::PathBuf::from("fixture"),
            100,
            crate::settings::DiffPrefs::default(),
            worker,
        );

        tab.diff = Some(Arc::new(FileDiff {
            path: path.into(),
            kind: Some(ChangeKind::Modified),
            hunks,
            ..Default::default()
        }));
        tab.file = Some(crate::tab::FileSelection {
            source: DiffSource::Unstaged,
            entry: canopy_core::FileEntry {
                path: path.into(),
                old_path: None,
                kind: ChangeKind::Modified,
                additions: 1,
                deletions: 1,
                lfs: false,
                old_mode: None,
                new_mode: None,
            },
            conflicted: false,
        });
        tab
    }

    #[test]
    fn long_split_lines_pan_together_without_moving_the_gutters() {
        let ctx = crate::ui::kit::testkit::ctx();
        let old = format!("{}OLD_END", "long line ".repeat(12));
        let new = format!("{}NEW_END", "long line ".repeat(12));
        let mut pair = hunk("-+");
        pair.lines[0].old_no = Some(41);
        pair.lines[0].text = old.clone();
        pair.lines[1].new_no = Some(42);
        pair.lines[1].text = new.clone();
        let mut tab = diff_tab(vec![pair]);
        tab.split_diff = true;
        tab.split_anyway = true;
        let mut frame = |wheel, width| {
            let mut events = vec![egui::Event::PointerMoved(pos2(300.0, 165.0))];
            if wheel {
                events.push(egui::Event::MouseWheel {
                    unit: egui::MouseWheelUnit::Point,
                    delta: vec2(-160.0, 0.0),
                    phase: egui::TouchPhase::Move,
                    modifiers: egui::Modifiers::NONE,
                });
            }
            let mut out = ctx.run_ui(
                egui::RawInput {
                    screen_rect: Some(Rect::from_min_size(pos2(0.0, 0.0), vec2(width, 400.0))),
                    events,
                    ..Default::default()
                },
                |ui| show(ui, &mut tab, &mut Vec::new()),
            );
            out.textures_delta.clear();
            out
        };
        let painted = |out: &egui::FullOutput, label: &str| {
            out.shapes
                .iter()
                .find_map(|shape| match &shape.shape {
                    egui::Shape::Text(text) if text.galley.text() == label => {
                        Some((text.visual_bounding_rect(), shape.clip_rect))
                    }
                    _ => None,
                })
                .unwrap_or_else(|| panic!("Missing painted text: {label}"))
        };
        let _ = frame(false, 800.0);
        let first = frame(false, 800.0);
        for _ in 0..20 {
            let _ = frame(true, 800.0);
        }
        let last = frame(false, 800.0);
        let mut shifts = Vec::new();
        for line in [&old, &new] {
            let (before, clip) = painted(&first, line);
            let (after, final_clip) = painted(&last, line);
            assert!(before.right() > clip.right() + 200.0);
            assert_eq!(clip, final_clip);
            assert!(
                after.right() <= final_clip.right() + 1.0,
                "{after:?} in {final_clip:?}"
            );
            shifts.push(before.left() - after.left());
        }
        assert!(
            (shifts[0] - shifts[1]).abs() < 0.5,
            "Both sides use the same scroll offset"
        );
        for fixed in ["41", "42", "@@"] {
            assert_eq!(
                painted(&first, fixed),
                painted(&last, fixed),
                "{fixed} moved"
            );
        }
        // Widening until the lines fit immediately restores both beginnings.
        let widened = frame(false, 2800.0);
        for line in [&old, &new] {
            let (text, clip) = painted(&widened, line);
            assert!(text.left() >= clip.left() - 1.0 && text.right() <= clip.right() + 1.0);
        }
    }

    /// Two halves of a narrow pane hide what changed: it shows unified there, and the choice
    /// stands for when there is room again. Asked for anyway, side by side it is.
    #[test]
    fn a_narrow_pane_shows_unified_and_keeps_the_choice_of_side_by_side() {
        use crate::ui::kit::testkit::{ctx, spoken};

        let mut pair = hunk("-+");
        pair.lines[0].old_no = Some(1);
        pair.lines[1].new_no = Some(1);
        let mut tab = diff_tab(vec![pair]);
        tab.split_diff = true;
        let ctx = ctx();
        let frame = |tab: &mut RepoTab, width: f32, choose: Option<&str>| {
            let mut actions = Vec::new();
            let mut draw = |ui: &mut Ui| {
                ui.set_max_width(width);
                show(ui, tab, &mut actions);
            };
            let mut nodes = Vec::new();
            for _ in 0..3 {
                nodes = spoken(&ctx, &mut draw);
            }
            if let Some(choose) = choose {
                let at = nodes
                    .iter()
                    .find(|n| n.label.as_deref() == Some(choose))
                    .and_then(|n| n.bounds)
                    .expect("the layout switch")
                    .center();
                crate::ui::kit::testkit::click(&ctx, at, &mut draw);
            }
            actions.iter().find_map(|a| match a {
                Action::SetSplitDiff(split) => Some(*split),
                _ => None,
            })
        };
        let split = |tab: &RepoTab| tab.diff_layout.as_ref().expect("laid out").split;
        assert_eq!(frame(&mut tab, 740.0, None), None);
        assert!(!split(&tab), "two halves of 370 points");
        assert!(tab.split_diff, "the choice is not touched");
        assert_eq!(frame(&mut tab, 780.0, None), None);
        assert!(split(&tab), "room again, so the choice applies");

        assert_eq!(frame(&mut tab, 740.0, Some("Side by side")), Some(true));
        frame(&mut tab, 740.0, None);
        assert!(split(&tab), "asked for in this very pane");
        assert_eq!(frame(&mut tab, 740.0, Some("Unified")), Some(false));
        tab.split_diff = false;
        frame(&mut tab, 740.0, None);
        assert!(!split(&tab));
        tab.split_diff = true;
        frame(&mut tab, 740.0, None);
        assert!(!split(&tab), "choosing Unified ends the exception");
    }

    /// Side by side in a narrow pane, a jump to a change shows the first character that differs
    /// in both halves, not their common beginning.
    #[test]
    fn jumping_to_a_change_shows_where_the_halves_differ() {
        let same = "let handler = signal::ctrl_c().await.map_err(into).unwrap_or_log(shutdown)";
        for (old, new) in [
            (format!("{same};"), format!("{same}.expect(\"installed\");")),
            (format!("\t\t{same}old();"), format!("\t\t{same}new();")),
            ("short".to_owned(), "shore".to_owned()),
        ] {
            let ctx = themed();
            let mut tab = focus_fixture(true, 2);
            tab.split_anyway = true;
            let edit = Arc::make_mut(tab.diff.as_mut().expect("fixture diff"));
            edit.hunks[0].lines[2].text.clone_from(&old);
            edit.hunks[0].lines[3].text.clone_from(&new);
            let frame = |tab: &mut RepoTab, jump: bool| {
                let mut out = ctx.run_ui(
                    egui::RawInput {
                        screen_rect: Some(Rect::from_min_size(
                            egui::Pos2::ZERO,
                            vec2(560.0, 400.0),
                        )),
                        ..Default::default()
                    },
                    |ui| {
                        if jump {
                            let target = FocusChangedLine::for_tab(tab).expect("a change");
                            target.request(ui.ctx(), tab);
                        }
                        show(ui, tab, &mut Vec::new());
                    },
                );
                out.textures_delta.clear();
                out.shapes
            };
            frame(&mut tab, false);
            frame(&mut tab, false);
            frame(&mut tab, true);
            frame(&mut tab, false);
            let shapes = frame(&mut tab, false);
            let differs = old
                .chars()
                .zip(new.chars())
                .take_while(|(a, b)| a == b)
                .count();
            for text in [&old, &new] {
                let shown = text.replace('\t', "    ");
                let column =
                    differs + 3 * text.chars().take(differs).filter(|c| *c == '\t').count();
                let (at, clip) = shapes
                    .iter()
                    .find_map(|c| match &c.shape {
                        egui::Shape::Text(t) if t.galley.text() == shown => {
                            let cursor = egui::text::CCursor::new(column);
                            let x = t.galley.pos_from_cursor(cursor).left() + t.pos.x;
                            Some((x, c.clip_rect))
                        }
                        _ => None,
                    })
                    .unwrap_or_else(|| panic!("{shown:?} is not painted"));
                assert!(
                    at >= clip.left() && at + 8.0 <= clip.right(),
                    "{shown:?} differs at {at}, out of {clip:?}"
                );
            }
        }
    }

    #[test]
    fn switching_diff_layout_keeps_the_hunk_in_view() {
        let ctx = themed();
        let line_kinds = format!("{}{}", "-".repeat(12), "+".repeat(12));
        let mut tab = diff_tab(
            (1..=14)
                .map(|n| {
                    let mut block = hunk(&line_kinds);
                    block.header = format!("@@ fixture hunk {n} @@");
                    block.old_start = n * 20;
                    block.new_start = n * 20;
                    block
                })
                .collect(),
        );
        let frame = |tab: &mut RepoTab, events| {
            let mut id = None;
            let mut out = ctx.run_ui(
                egui::RawInput {
                    screen_rect: Some(Rect::from_min_size(egui::Pos2::ZERO, vec2(560.0, 400.0))),
                    events,
                    ..Default::default()
                },
                |ui| {
                    egui::CentralPanel::default().show(ui, |ui| {
                        let path = &tab.file.as_ref().expect("selected file").entry.path;
                        id = Some(
                            ui.make_persistent_id(egui::IdSalt::new(("diff", &tab.path, path))),
                        );
                        show(ui, tab, &mut Vec::new());
                    });
                },
            );
            out.textures_delta.clear();
            let scroll = egui::scroll_area::State::load(&ctx, id.expect("diff scroll id"))
                .expect("diff scroll state");
            let layout = tab.diff_layout.as_ref().expect("laid out diff");
            let top_row = layout.visible(scroll.offset.y, scroll.offset.y + 1.0).start;
            match layout.rows[top_row] {
                Row::Hunk(h) | Row::Line(h, _) | Row::Pair(h, _, _) => h,
            }
        };
        let _ = frame(&mut tab, Vec::new());
        let _ = frame(
            &mut tab,
            vec![egui::Event::PointerMoved(pos2(280.0, 150.0))],
        );
        for _ in 0..4 {
            let _ = frame(
                &mut tab,
                vec![egui::Event::MouseWheel {
                    unit: egui::MouseWheelUnit::Point,
                    delta: vec2(0.0, -400.0),
                    phase: egui::TouchPhase::Move,
                    modifiers: egui::Modifiers::NONE,
                }],
            );
        }
        // Moving to the layout switch takes the pointer outside the scroll area.
        let _ = frame(&mut tab, vec![egui::Event::PointerMoved(pos2(280.0, 5.0))]);
        let anchor = frame(&mut tab, Vec::new());
        assert!(
            anchor > 0,
            "the fixture must first scroll away from the start"
        );
        for split in [true, false] {
            tab.split_diff = split;
            tab.split_anyway = split;
            let _ = frame(&mut tab, Vec::new());
            assert_eq!(
                frame(&mut tab, Vec::new()),
                anchor,
                "keep the visible hunk when switching layouts"
            );
        }
    }

    /// A11Y-1: the diff's text reaches assistive technology. Each visible line is a node that
    /// says how it changed and what it says; no line a user can pick is unnamed.
    #[test]
    fn diff_lines_are_spoken() {
        use egui::accesskit::{Action as AkAction, Role};
        let ctx = themed();
        ctx.enable_accesskit();
        let line = |kind, old_no, new_no, text: &str| DiffLine {
            kind,
            old_no,
            new_no,
            text: text.into(),
        };
        let d = Arc::new(FileDiff {
            path: "src/main.rs".into(),
            kind: Some(ChangeKind::Modified),
            hunks: vec![Hunk {
                header: "@@ -1,2 +1,2 @@".into(),
                old_start: 1,
                old_lines: 2,
                new_start: 1,
                new_lines: 2,
                lines: vec![
                    line(LineKind::Context, Some(1), Some(1), "fn main() {"),
                    line(LineKind::Removed, Some(2), None, "    old_call();"),
                    line(LineKind::Added, None, Some(2), "    new_call();"),
                ],
            }],
            additions: 1,
            deletions: 1,
            ..FileDiff::default()
        });
        let (worker, _, _) = crate::worker::Worker::detached();
        let mut tab = RepoTab::with_worker(
            std::path::PathBuf::from("fixture"),
            100,
            crate::settings::DiffPrefs::default(),
            worker,
        );
        tab.file = Some(crate::tab::FileSelection {
            source: DiffSource::Unstaged,
            entry: canopy_core::FileEntry {
                path: "src/main.rs".into(),
                old_path: None,
                kind: ChangeKind::Modified,
                additions: 1,
                deletions: 1,
                lfs: false,
                old_mode: None,
                new_mode: None,
            },
            conflicted: false,
        });
        tab.diff = Some(d);
        let mut nodes = Vec::new();
        for _ in 0..3 {
            let mut out = ctx.run_ui(
                egui::RawInput {
                    screen_rect: Some(Rect::from_min_size(egui::Pos2::ZERO, vec2(1200.0, 800.0))),
                    ..Default::default()
                },
                |ui| {
                    egui::CentralPanel::default()
                        .show(ui, |ui| show(ui, &mut tab, &mut Vec::new()));
                },
            );
            out.textures_delta.clear();
            nodes = out
                .platform_output
                .accesskit_update
                .map(|u| u.nodes.into_iter().map(|(_, n)| n).collect())
                .unwrap_or_default();
        }
        let spoken: Vec<String> = nodes
            .iter()
            .filter_map(|n| n.label().or_else(|| n.value()).map(str::to_owned))
            .collect();
        for wanted in [
            "Line 1: fn main() {",
            "Removed line 2:     old_call();",
            "Added line 2:     new_call();",
            "Hunk 1: @@ -1,2 +1,2 @@",
        ] {
            assert!(
                spoken.iter().any(|s| s == wanted),
                "{wanted:?} not in {spoken:#?}"
            );
        }
        let unnamed: Vec<_> = nodes
            .iter()
            .filter(|n| n.supports_action(AkAction::Click) || n.supports_action(AkAction::Focus))
            .filter(|n| !matches!(n.role(), Role::Window | Role::GenericContainer))
            .filter(|n| n.label().is_none_or(str::is_empty) && n.value().is_none())
            .map(|n| format!("{:?}", n.role()))
            .collect();
        assert!(unnamed.is_empty(), "unnamed operable nodes: {unnamed:?}");
    }

    /// #44: a type change shows its lines, but its hunks offer no actions, and say why.
    #[test]
    fn a_type_changes_hunks_offer_no_actions_and_name_the_whole_file() {
        let ctx = themed();
        let d = FileDiff {
            hunks: vec![Hunk {
                header: "@@ -1 +0,0 @@".into(),
                ..hunk("-")
            }],
            kind: Some(ChangeKind::Typechange),
            old_mode: Some(0o100_644),
            new_mode: Some(0o120_000),
            ..Default::default()
        };
        assert_eq!(
            metadata_note(&d),
            Some("Was a regular file, now a symbolic link.")
        );
        let mut output = ctx.run_ui(egui::RawInput::default(), |ui| {
            let cx = Ctx {
                untracked: false,
                p: palette(ui.ctx()),
                source: &DiffSource::Unstaged,
                path: "file.rs",
                conflicted: false,
                one_sided: false,
                editable: false,
                focus_line: None,
                revealed_line: None,
                whole_file: true,
                context: 3,
                highlights: None,
                mono: FontId::monospace(theme::metrics().mono_size),
            };
            let rect = Rect::from_min_size(pos2(0.0, 40.0), vec2(900.0, row_heights().1));
            hunk_header(
                ui,
                &cx,
                &d,
                0,
                rect,
                rect.x_range(),
                &mut None,
                &mut Vec::new(),
            );
        });
        output.textures_delta.clear();
        let texts: Vec<String> = output
            .shapes
            .iter()
            .filter_map(|c| match &c.shape {
                egui::Shape::Text(t) => Some(t.galley.text().to_owned()),
                _ => None,
            })
            .collect();
        assert!(
            texts.iter().any(|t| t == "Stage or discard the whole file"),
            "{texts:?}"
        );
        assert!(!texts.iter().any(|t| t.contains("Stage hunk")), "{texts:?}");
    }

    /// QVIS-1: a hunk header shows its title and its actions only (line picking is explained in
    /// the Stage hunk tooltip), and a long title never runs under the actions.
    #[test]
    fn the_hunk_title_never_runs_under_its_actions() {
        let ctx = themed();
        for header in [
            "@@ -1,2 +1,2 @@",
            "@@ -15,3 +15,4 @@ Set TIDEPOOL_DATA to choose where pastes are stored (default: ./data). Then restart the server so it reads the folder again.",
        ] {
            let d = FileDiff {
                hunks: vec![Hunk {
                    header: header.into(),
                    ..hunk(" +")
                }],
                ..Default::default()
            };
            let mut output = ctx.run_ui(egui::RawInput::default(), |ui| {
                let cx = Ctx {
                    untracked: false,
                    p: palette(ui.ctx()),
                    source: &DiffSource::Unstaged,
                    path: "file.rs",
                    conflicted: false,
                    one_sided: false,
                    editable: true,
                    focus_line: None,
                    revealed_line: None,
                    whole_file: false,
                    context: 3,
                    highlights: None,
                    mono: FontId::monospace(theme::metrics().mono_size),
                };
                let rect = Rect::from_min_size(pos2(0.0, 40.0), vec2(900.0, row_heights().1));
                hunk_header(
                    ui,
                    &cx,
                    &d,
                    0,
                    rect,
                    rect.x_range(),
                    &mut None,
                    &mut Vec::new(),
                );
            });
            output.textures_delta.clear();
            let texts: Vec<(String, Rect)> = output
                .shapes
                .iter()
                .filter_map(|c| match &c.shape {
                    egui::Shape::Text(t) => {
                        Some((t.galley.text().to_owned(), t.visual_bounding_rect()))
                    }
                    _ => None,
                })
                .collect();
            let title = texts
                .iter()
                .find(|(t, _)| t.starts_with("@@"))
                .map(|(_, r)| *r)
                .expect("the hunk title");
            assert!(
                !texts.iter().any(|(t, _)| t.starts_with("Click lines")),
                "{header}: {texts:?}"
            );
            let stage = texts
                .iter()
                .find(|(t, _)| t == "Stage hunk")
                .map(|(_, r)| *r)
                .expect("Stage hunk");
            assert!(
                title.right() < stage.left(),
                "title {title:?} runs under {stage:?}"
            );
        }
    }

    #[test]
    fn the_keyboard_marks_the_focused_diff_line_before_staging_only_that_line() {
        for split in [false, true] {
            let ctx = themed();
            ctx.enable_accesskit();
            let (worker, _, _) = crate::worker::Worker::detached();
            let mut tab = RepoTab::with_worker(
                std::path::PathBuf::from("fixture"),
                100,
                crate::settings::DiffPrefs::default(),
                worker,
            );
            tab.split_diff = split;
            tab.split_anyway = split;
            tab.file = Some(crate::tab::FileSelection {
                source: DiffSource::Unstaged,
                entry: canopy_core::FileEntry {
                    path: "two-edits.txt".into(),
                    old_path: None,
                    kind: ChangeKind::Modified,
                    additions: 2,
                    deletions: 1,
                    lfs: false,
                    old_mode: None,
                    new_mode: None,
                },
                conflicted: false,
            });
            let mut edited = hunk("-++");
            edited.lines[0].old_no = Some(1);
            edited.lines[0].text = "old text".into();
            edited.lines[1].new_no = Some(1);
            edited.lines[1].text = "other change".into();
            edited.lines[2].new_no = Some(2);
            edited.lines[2].text = "wanted change".into();
            tab.diff = Some(Arc::new(FileDiff {
                path: "two-edits.txt".into(),
                kind: Some(ChangeKind::Modified),
                hunks: vec![edited],
                ..Default::default()
            }));
            let mut actions = Vec::new();
            let mut frame = |tab: &mut RepoTab, key: Option<egui::Key>| {
                let mut output = ctx.run_ui(
                    egui::RawInput {
                        screen_rect: Some(Rect::from_min_size(
                            egui::Pos2::ZERO,
                            vec2(960.0, 600.0),
                        )),
                        events: key.map_or_else(Vec::new, |key| {
                            vec![egui::Event::Key {
                                key,
                                physical_key: None,
                                pressed: true,
                                repeat: false,
                                modifiers: egui::Modifiers::NONE,
                            }]
                        }),
                        ..Default::default()
                    },
                    |ui| show(ui, tab, &mut actions),
                );
                output.textures_delta.clear();
                output
            };

            let first = frame(&mut tab, None::<egui::Key>);
            let nodes = first
                .platform_output
                .accesskit_update
                .expect("diff accessibility tree");
            let (target, bounds) = nodes
                .nodes
                .iter()
                .find_map(|(id, node)| {
                    (node.label() == Some("Added line 2: wanted change"))
                        .then(|| (*id, node.bounds().expect("line bounds")))
                })
                .expect("second added line");
            let other = nodes
                .nodes
                .iter()
                .find_map(|(_, node)| {
                    (node.label() == Some("Added line 1: other change"))
                        .then(|| node.bounds().expect("other line bounds"))
                })
                .expect("first added line");
            let has_ring = |shapes: &[egui::epaint::ClippedShape],
                            bounds: egui::accesskit::Rect| {
                let x = crate::ui::to_f32(f64::midpoint(bounds.x0, bounds.x1));
                let y = crate::ui::to_f32(f64::midpoint(bounds.y0, bounds.y1));
                let width = crate::ui::to_f32(bounds.x1 - bounds.x0);
                shapes.iter().any(|shape| match &shape.shape {
                    egui::Shape::Rect(r) => {
                        r.stroke.color == palette(&ctx).focus
                            && r.stroke.width > 0.0
                            && (r.rect.center().x - x).abs() < 1.0
                            && (r.rect.width() - width).abs() < 1.0
                            && (r.rect.center().y - y).abs() < 1.0
                            && (r.rect.height() - row_heights().0).abs() < 1.0
                    }
                    _ => false,
                })
            };
            assert!(!has_ring(&first.shapes, bounds), "no keyboard focus yet");
            // The code is one Tab stop (#176): Tab lands on its first change, the arrows go on.
            let mut focus = egui::accesskit::NodeId(0);
            let mut line_has_it = false;
            for _ in 0..24 {
                let tree = frame(&mut tab, Some(egui::Key::Tab)).platform_output;
                let tree = tree.accesskit_update.expect("a tree");
                focus = tree.focus;
                line_has_it = tree.nodes.iter().any(|(id, node)| {
                    *id == focus && node.label().is_some_and(|l| l.contains(" line "))
                });
                if line_has_it {
                    break;
                }
            }
            assert!(line_has_it, "Tab reaches the code");
            assert_ne!(focus, target, "its first change");
            let focused = [egui::Key::ArrowDown, egui::Key::ArrowRight]
                .into_iter()
                .cycle()
                .take(6)
                .find_map(|key| {
                    frame(&mut tab, Some(key));
                    let output = frame(&mut tab, None);
                    let at = output.platform_output.accesskit_update.as_ref()?.focus;
                    (at == target).then_some(output)
                })
                .expect("the arrows reach the wanted line");
            assert!(
                has_ring(&focused.shapes, bounds),
                "the wanted line has visible focus, split={split}"
            );
            assert!(
                !has_ring(&focused.shapes, other),
                "the other line is not focused, split={split}"
            );
            frame(&mut tab, Some(egui::Key::Enter));
            let selected = tab.line_sel.as_ref().expect("Enter picks a line");
            assert_eq!(selected.lines.iter().copied().collect::<Vec<_>>(), [2]);

            let picked = frame(&mut tab, None);
            let stage = picked
                .platform_output
                .accesskit_update
                .and_then(|tree| {
                    tree.nodes
                        .into_iter()
                        .find_map(|(id, node)| (node.label() == Some("Stage 1 line")).then_some(id))
                })
                .expect("a stage action for the picked line");
            assert!(
                (0..24).any(|_| {
                    frame(&mut tab, Some(egui::Key::Tab))
                        .platform_output
                        .accesskit_update
                        .is_some_and(|tree| tree.focus == stage)
                }),
                "Tab reaches the stage action"
            );
            frame(&mut tab, Some(egui::Key::Enter));
            assert!(
                matches!(actions.as_slice(), [Action::Op(Op::Lines { action: HunkAction::Stage, lines, .. })] if lines == &[2])
            );
        }
    }

    fn focus_fixture(split: bool, prefix: usize) -> RepoTab {
        let (worker, _, _) = crate::worker::Worker::detached();
        let mut tab = RepoTab::with_worker(
            "fixture".into(),
            100,
            crate::settings::DiffPrefs::default(),
            worker,
        );
        tab.view = crate::tab::View::Changes;
        tab.split_diff = split;
        tab.split_anyway = split;
        let entry = canopy_core::FileEntry {
            path: "offscreen.txt".into(),
            old_path: None,
            kind: ChangeKind::Modified,
            additions: 1,
            deletions: 1,
            lfs: false,
            old_mode: None,
            new_mode: None,
        };
        tab.snap = Some(Arc::new(canopy_core::RepoSnapshot {
            status: canopy_core::WorkingStatus {
                unstaged: vec![entry.clone()],
                ..Default::default()
            },
            ..Default::default()
        }));
        tab.file = Some(crate::tab::FileSelection {
            source: DiffSource::Unstaged,
            entry,
            conflicted: false,
        });
        let changed_line = u32::try_from(prefix + 1).expect("fixture line number");
        let mut edit = hunk(&format!("{}-+", " ".repeat(prefix)));
        edit.lines[prefix].old_no = Some(changed_line);
        edit.lines[prefix].text = "first changed line".into();
        edit.lines[prefix + 1].new_no = Some(changed_line);
        edit.lines[prefix + 1].text = "paired change".into();
        tab.diff = Some(Arc::new(FileDiff {
            path: "offscreen.txt".into(),
            kind: Some(ChangeKind::Modified),
            hunks: vec![edit],
            ..Default::default()
        }));
        tab
    }

    #[test]
    fn palette_focuses_an_offscreen_diff_line_without_picking_it() {
        use crate::ui::palette::{CommandPalette, Entry};
        for (split, pointer, header_fits, height) in [
            (false, false, true, 460.0),
            (true, false, false, 280.0),
            (true, true, false, 460.0),
        ] {
            let ctx = themed();
            ctx.enable_accesskit();
            let prefix = if header_fits { 2 } else { 64 };
            let mut tab = focus_fixture(split, prefix);
            let mut palette = CommandPalette::<FocusChangedLine>::default();
            let mut diff_actions = Vec::new();
            let mut frame =
                |tab: &mut RepoTab, palette: &mut CommandPalette<FocusChangedLine>, events| {
                    let mut out = ctx.run_ui(
                        egui::RawInput {
                            screen_rect: Some(Rect::from_min_size(
                                egui::Pos2::ZERO,
                                vec2(960.0, height),
                            )),
                            events,
                            ..Default::default()
                        },
                        |ui| {
                            let _ = ui.button("Another control");
                            show(ui, tab, &mut diff_actions);
                            if let Some(target) = palette.show(ui.ctx()) {
                                target.request(ui.ctx(), tab);
                            }
                        },
                    );
                    out.textures_delta.clear();
                    (
                        out.platform_output
                            .accesskit_update
                            .expect("accessibility tree"),
                        out.shapes,
                    )
                };
            let (first, _) = frame(&mut tab, &mut palette, Vec::new());
            let line_name = format!("Removed line {}: first changed line", prefix + 1);
            let label = Some(line_name.as_str());
            assert_eq!(
                first.nodes.iter().any(|(_, node)| node.label() == label),
                header_fits,
                "a long preceding context must start outside the virtualized viewport"
            );
            palette.open();
            palette.set_entries(
                0,
                vec![(
                    Entry {
                        icon: icon::CROSSHAIR,
                        label: "Focus first changed line".into(),
                        detail: "Changes".into(),
                        shortcut: String::new(),
                        command: None,
                    },
                    FocusChangedLine::for_tab(&tab).expect("a selectable working diff"),
                )],
            );
            // egui's new Area measures on its first pass before it can receive pointer input.
            for _ in 0..2 {
                frame(&mut tab, &mut palette, Vec::new());
            }
            let (opened, _) = frame(&mut tab, &mut palette, Vec::new());
            let enter = || crate::ui::kit::testkit::key(egui::Key::Enter);
            if pointer {
                let click = |tree: &egui::accesskit::TreeUpdate, label| {
                    let bounds = tree
                        .nodes
                        .iter()
                        .find_map(|(_, node)| {
                            (node.label() == Some(label))
                                .then(|| node.bounds())
                                .flatten()
                        })
                        .expect("click target bounds");
                    let at = pos2(
                        crate::ui::to_f32(f64::midpoint(bounds.x0, bounds.x1)),
                        crate::ui::to_f32(f64::midpoint(bounds.y0, bounds.y1)),
                    );
                    [
                        vec![
                            egui::Event::PointerMoved(at),
                            egui::Event::PointerButton {
                                pos: at,
                                button: egui::PointerButton::Primary,
                                pressed: true,
                                modifiers: egui::Modifiers::NONE,
                            },
                        ],
                        vec![egui::Event::PointerButton {
                            pos: at,
                            button: egui::PointerButton::Primary,
                            pressed: false,
                            modifiers: egui::Modifiers::NONE,
                        }],
                    ]
                };
                for events in click(&opened, "Focus first changed line") {
                    frame(&mut tab, &mut palette, events);
                }
                assert!(!palette.open);
                for _ in 0..2 {
                    let (tree, shapes) = frame(&mut tab, &mut palette, Vec::new());
                    let bounds = tree
                        .nodes
                        .iter()
                        .find_map(|(id, node)| {
                            (*id == tree.focus && node.label() == label)
                                .then(|| node.bounds())
                                .flatten()
                        })
                        .expect("the exact line owns pointer-invoked focus");
                    let y = crate::ui::to_f32(f64::midpoint(bounds.y0, bounds.y1));
                    assert!(
                        shapes.iter().any(|shape| matches!(
                            &shape.shape, egui::Shape::Rect(r)
                                if r.stroke.color == super::palette(&ctx).focus
                                    && r.stroke.width > 0.0
                                    && (r.rect.center().y - y).abs() < 1.0
                        )),
                        "the outline persists in pointer mode"
                    );
                    assert!(!crate::ui::kit::focus_visible(&ctx));
                }
                assert!(tab.line_sel.is_none());
                let (tree, _) = frame(&mut tab, &mut palette, Vec::new());
                for events in click(&tree, "Another control") {
                    frame(&mut tab, &mut palette, events);
                }
                frame(&mut tab, &mut palette, Vec::new());
                assert!(
                    revealed_line(&ctx, &tab).is_none(),
                    "moving focus clears the reveal"
                );
                assert!(
                    tab.line_sel.is_none(),
                    "pointer palette activation does not pick anything"
                );
                continue;
            }
            frame(&mut tab, &mut palette, enter());
            assert!(!palette.open);
            let (focused, _) = frame(&mut tab, &mut palette, Vec::new());
            assert!(
                focused
                    .nodes
                    .iter()
                    .any(|(id, node)| *id == focused.focus && node.label() == label),
                "the actual changed-line widget owns focus after the palette closes, split={split}"
            );
            assert!(tab.line_sel.is_none(), "the palette must not pick anything");
            let whole = |tree: &egui::accesskit::TreeUpdate, label| {
                tree.nodes.iter().any(|(_, node)| {
                    node.label() == Some(label)
                        && node
                            .bounds()
                            .is_some_and(|r| r.y0 >= 0.0 && r.y1 <= f64::from(height))
                })
            };
            assert!(
                whole(&focused, line_name.as_str()),
                "the target must fit in the viewport"
            );
            if header_fits {
                assert!(
                    whole(&focused, "Stage hunk"),
                    "revealing the line keeps its hunk header in the viewport"
                );
            }
            frame(&mut tab, &mut palette, enter());
            if header_fits {
                let (picked, _) = frame(&mut tab, &mut palette, Vec::new());
                assert!(
                    whole(&picked, "Stage 1 line"),
                    "the hunk's line action stays onscreen after picking"
                );
            }
            assert_eq!(
                tab.line_sel
                    .as_ref()
                    .expect("the follow-up Enter picks")
                    .lines
                    .iter()
                    .copied()
                    .collect::<Vec<_>>(),
                [prefix]
            );
            assert!(diff_actions.is_empty(), "neither Enter stages anything");
        }
    }

    #[test]
    fn palette_focus_request_does_not_follow_a_replaced_diff_or_source() {
        let ctx = themed();
        let mut tab = focus_fixture(false, 64);
        let first = Arc::clone(tab.diff.as_ref().expect("loaded diff"));
        tab.diff_layout = Some(DiffLayout::new(Arc::clone(&first), false));
        let target = FocusChangedLine::for_tab(&tab).expect("initial request");
        target.clone().request(&ctx, &tab);
        tab.file.as_mut().expect("selected file").source = DiffSource::Staged;
        assert!(FocusChangedLine::take(&ctx, &tab).is_none());
        tab.file.as_mut().expect("selected file").source = DiffSource::Unstaged;
        target.request(&ctx, &tab);
        let replacement = Arc::new((*first).clone());
        tab.diff = Some(Arc::clone(&replacement));
        tab.diff_layout = Some(DiffLayout::new(replacement, false));
        assert!(FocusChangedLine::take(&ctx, &tab).is_none());
        assert!(tab.line_sel.is_none());
    }

    #[test]
    fn hunk_actions_keep_their_names_when_icon_only() {
        for width in [800.0, 400.0] {
            let ctx = themed();
            let (nodes, _) = hunk_frame(&ctx, width, Vec::new());
            for name in ["Stage hunk", "Discard hunk…"] {
                assert!(
                    nodes.iter().any(|(l, _)| l == name),
                    "{name} at {width}: {nodes:?}"
                );
            }
            let stage = nodes.iter().find(|(l, _)| l == "Stage hunk").map(|n| n.1);
            let discard = nodes
                .iter()
                .find(|(l, _)| l == "Discard hunk…")
                .map(|n| n.1);
            let (Some(stage), Some(discard)) = (stage, discard) else {
                unreachable!("checked above");
            };
            assert!(
                discard.left() - stage.right() >= theme::LG - 0.5,
                "Discard keeps its distance from Stage at {width}"
            );
            if width < HUNK_ACTIONS_ICON_ONLY {
                // Icon buttons are square.
                assert!(
                    (discard.width() - discard.height()).abs() < 0.5,
                    "icon only: {discard:?}"
                );
            }
        }
    }

    /// What a click on "Discard hunk…" asks for.
    fn click_discard_hunk(untracked: bool) -> Vec<Action> {
        let ctx = themed();
        let (nodes, _) = hunk_frame_of(&ctx, untracked, 800.0, Vec::new());
        let (_, at) = nodes
            .iter()
            .find(|(l, _)| l == "Discard hunk…")
            .expect("Discard is offered");
        let pos = at.center();
        let button = |pressed| egui::Event::PointerButton {
            pos,
            button: egui::PointerButton::Primary,
            pressed,
            modifiers: egui::Modifiers::NONE,
        };
        let press = vec![egui::Event::PointerMoved(pos), button(true)];
        hunk_frame_of(&ctx, untracked, 800.0, press);
        hunk_frame_of(&ctx, untracked, 800.0, vec![button(false)]).1
    }

    #[test]
    fn discarding_a_hunk_asks_first() {
        let pushed = click_discard_hunk(false);
        assert!(
            matches!(
                pushed.as_slice(),
                [Action::Confirm {
                    danger: true,
                    op: Op::Hunk {
                        action: HunkAction::Discard,
                        ..
                    },
                    ..
                }]
            ),
            "{pushed:?}"
        );
        // Mop-up D24: the title asks a question naming what goes, the answer is verb + object.
        let [Action::Confirm { title, confirm, .. }] = pushed.as_slice() else {
            unreachable!()
        };
        assert!(
            title.starts_with("Discard this hunk of ") && title.ends_with('?'),
            "{title}"
        );
        assert_eq!(confirm, "Discard hunk");
    }

    /// The one hunk of a file git does not track is the file: discarding it deletes the file, and
    /// the question says so.
    #[test]
    fn discarding_the_hunk_of_an_untracked_file_says_it_is_deleted() {
        let pushed = click_discard_hunk(true);
        let [
            Action::Confirm {
                title,
                body,
                confirm,
                danger: true,
                ..
            },
        ] = pushed.as_slice()
        else {
            panic!("{pushed:?}")
        };
        assert_eq!(title, "Delete file.rs?");
        assert_eq!(confirm, "Delete file");
        assert!(body.contains("deletes it"), "{body}");
    }

    #[test]
    fn ignoring_whitespace_keeps_the_hunk_coordinates_visible() {
        let ctx = egui::Context::default();
        crate::ui::fonts::install(&ctx);
        let d = FileDiff {
            hunks: vec![hunk("+")],
            ..Default::default()
        };
        let mut output = ctx.run_ui(egui::RawInput::default(), |ui| {
            let cx = Ctx {
                untracked: false,
                p: palette(ui.ctx()),
                source: &DiffSource::Unstaged,
                path: "file.rs",
                conflicted: false,
                one_sided: false,
                editable: false,
                focus_line: None,
                revealed_line: None,
                whole_file: false,
                context: 3,
                highlights: None,
                mono: FontId::monospace(theme::metrics().mono_size),
            };
            let rect = Rect::from_min_size(pos2(0.0, 0.0), vec2(800.0, row_heights().1));
            hunk_header(
                ui,
                &cx,
                &d,
                0,
                rect,
                rect.x_range(),
                &mut None,
                &mut Vec::new(),
            );
        });
        output.textures_delta.clear();
        assert!(
            output.shapes.iter().any(|s| matches!(&s.shape,
            egui::Shape::Text(t) if t.galley.text() == "@@")),
            "hunk coordinates disappeared"
        );
    }

    #[test]
    fn pairs_align_changes_with_fillers() {
        // context, 2 removed, 3 added, context
        let h = hunk(" --+++ ");
        assert_eq!(
            pair_lines(&h),
            vec![
                (Some(0), Some(0)),
                (Some(1), Some(3)),
                (Some(2), Some(4)),
                (None, Some(5)),
                (Some(6), Some(6)),
            ]
        );
        // Removal after an addition starts a new block.
        assert_eq!(
            pair_lines(&hunk("+-")),
            vec![(None, Some(0)), (Some(1), None)]
        );
        assert_eq!(pair_lines(&hunk("---")).len(), 3);
    }

    #[test]
    fn layout_positions_rows_and_finds_the_visible_ones() {
        let mut a = hunk(" --+++ ");
        a.lines[0].text = "\tx".into();
        let d = Arc::new(FileDiff {
            hunks: vec![a, hunk("+")],
            ..FileDiff::default()
        });
        let l = DiffLayout::new(Arc::clone(&d), false);
        // Hunk, 7 lines, hunk, 1 line.
        assert_eq!(l.rows.len(), 10);
        let (line_h, hunk_h) = (l.line_h, l.hunk_h);
        assert_eq!((line_h, hunk_h), row_heights());
        assert_eq!(l.tops[1], hunk_h);
        assert_eq!(l.tops[8], hunk_h + 7.0 * line_h);
        assert_eq!(l.total_height(), 2.0 * hunk_h + 8.0 * line_h);
        assert_eq!(l.columns, 5, "a tab counts as four columns");
        assert_eq!(l.visible(0.0, 1.0), 0..1);
        // The bottom edge of a row is not inside it.
        assert_eq!(l.visible(hunk_h, hunk_h + line_h), 1..2);
        assert_eq!(
            l.visible(hunk_h + 0.5 * line_h, hunk_h + 2.5 * line_h),
            1..4
        );
        assert_eq!(l.visible(0.0, 10_000.0), 0..10);
        assert_eq!(l.visible(10_000.0, 20_000.0), 10..10);
        // Side by side pairs the change block.
        let s = DiffLayout::new(Arc::clone(&d), true);
        assert_eq!(s.rows.len(), 1 + 5 + 1 + 1);
        // Reused only for the same diff and layout.
        assert!(l.is_for(&d, false));
        assert!(!l.is_for(&d, true));
        assert!(!l.is_for(&Arc::new((*d).clone()), false));
    }

    #[test]
    fn huge_diffs_lay_out_once_and_scroll_by_lookup() {
        let lines = hunk(&" +-".repeat(20_000));
        let d = Arc::new(FileDiff {
            hunks: vec![lines.clone(), lines],
            ..FileDiff::default()
        });
        let l = DiffLayout::new(d, false);
        assert_eq!(l.rows.len(), 120_002);
        let mid = l.total_height() / 2.0;
        let r = l.visible(mid, mid + 800.0);
        assert!(r.len() <= 42, "{r:?}");
        assert!(l.tops[r.start] <= mid && l.tops[r.end] >= mid + 800.0);
    }

    #[test]
    fn clicks_select_ranges_within_one_hunk() {
        let h = hunk(" ++ ++");
        let none = egui::Modifiers::NONE;
        let shift = egui::Modifiers::SHIFT;
        let ctrl = egui::Modifiers::COMMAND;
        let mut sel = None;
        click_line(&mut sel, &h, 0, 1, none);
        click_line(&mut sel, &h, 0, 5, shift);
        let s = sel.clone().expect("selection");
        assert_eq!(
            s.lines.into_iter().collect::<Vec<_>>(),
            vec![1, 2, 4, 5],
            "context skipped"
        );
        click_line(&mut sel, &h, 0, 2, ctrl);
        assert!(!sel.as_ref().expect("still").lines.contains(&2));
        // A click in another hunk starts over.
        click_line(&mut sel, &h, 1, 4, none);
        assert_eq!(sel.as_ref().map(|s| s.hunk), Some(1));
        // Clicking the only selected line clears it.
        click_line(&mut sel, &h, 1, 4, none);
        assert!(sel.is_none());
    }

    #[test]
    fn code_job_colours_spans_and_expands_tabs() {
        let syntax = theme::MIDNIGHT.syntax;
        let spans = [Span {
            start: 1,
            end: 3,
            token: Token::Keyword,
        }];
        let job = code_job(
            "\tfn x",
            &spans,
            Color32::WHITE,
            &syntax,
            &FontId::monospace(12.0),
        );
        assert_eq!(job.text, "    fn x");
        assert_eq!(job.sections.len(), 3);
        assert_eq!(job.sections[1].format.color, syntax.keyword);
    }

    /// H3 (kit-a F1): a new or deleted file keeps Unified chosen and live; only Side by side is
    /// off, and a click on it changes nothing.
    #[test]
    fn a_one_column_file_turns_off_only_side_by_side() {
        let ctx = egui::Context::default();
        crate::ui::fonts::install(&ctx);
        ctx.enable_accesskit();
        let run = |events: Vec<egui::Event>, actions: &mut Vec<Action>| {
            let mut out = ctx.run_ui(
                egui::RawInput {
                    events,
                    ..Default::default()
                },
                |ui| {
                    if let Some(split) = layout_toggle(ui, true, true) {
                        actions.push(Action::SetSplitDiff(split));
                    }
                },
            );
            out.textures_delta.clear();
            out.platform_output
                .accesskit_update
                .map(|u| u.nodes.into_iter().map(|(_, n)| n).collect::<Vec<_>>())
                .unwrap_or_default()
        };
        let mut actions = Vec::new();
        let _ = run(Vec::new(), &mut actions);
        let nodes = run(Vec::new(), &mut actions);
        let option = |label: &str| {
            nodes
                .iter()
                .find(|n| {
                    n.role() == egui::accesskit::Role::RadioButton && n.label() == Some(label)
                })
                .unwrap_or_else(|| panic!("{label}"))
                .clone()
        };
        let unified = option("Unified");
        let side = option("Side by side");
        assert!(!unified.is_disabled(), "Unified stays live");
        assert_eq!(unified.toggled(), Some(egui::accesskit::Toggled::True));
        assert!(side.is_disabled(), "Side by side is off");
        let b = side.bounds().expect("bounds");
        let at = pos2(
            crate::ui::to_f32(f64::midpoint(b.x0, b.x1)),
            crate::ui::to_f32(f64::midpoint(b.y0, b.y1)),
        );
        let mut events = vec![egui::Event::PointerMoved(at)];
        for pressed in [true, false] {
            events.push(egui::Event::PointerButton {
                pos: at,
                button: egui::PointerButton::Primary,
                pressed,
                modifiers: egui::Modifiers::default(),
            });
        }
        let _ = run(events, &mut actions);
        assert!(actions.is_empty(), "{actions:?}");
    }
}
