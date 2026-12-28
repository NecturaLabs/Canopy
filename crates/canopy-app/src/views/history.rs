//! The commit graph: a virtualised table with coloured lanes, ref pills and the details pane.

use egui::accesskit::Role;
use egui::{Align, FontId, Layout, Rect, RichText, Ui, UiBuilder, pos2, vec2};
use egui_phosphor::regular as icon;

use canopy_core::ops::ResetMode;
use canopy_core::{Oid, short_id};

use canopy_core::forge::Forge;

use crate::action::Action;
use crate::keymap::Command;
use crate::settings::Settings;
use crate::tab::{RepoTab, RepoTrust};
use crate::ui::kit::a11y;
use crate::ui::kit::anim::{self, Flip};
use crate::ui::kit::avatar::{self, Person};
use crate::ui::kit::chip::Badge;
use crate::ui::kit::choice::Segmented;
use crate::ui::kit::git::RefPill;
use crate::ui::kit::graph::{self, Lanes, Marks};
use crate::ui::kit::menu::{self, Menu};
use crate::ui::kit::overlay::TooltipExt;
use crate::ui::kit::progress::Spinner;
use crate::ui::kit::row::{ListRow, Roving, RowKind, label_galley};
use crate::ui::kit::split::{self, SplitAxis, SplitHandle};
use crate::ui::kit::surface::{EmptyState, HeaderKind, PaneHeader};
use crate::ui::kit::{Button, IconButton, Size, paint};
use crate::ui::meaning::Meaning;
use crate::ui::motion;
use crate::ui::theme::{self, palette};
use crate::ui::widgets::{forge_icon, head_name, menu_name};
use crate::ui::{art, widgets};
use crate::views::{commit_detail, dialogs::Dialog, diff, state_banner};
use crate::worker::Op;

use super::history_minimap as minimap;
use super::history_search as search;

pub(crate) use minimap::KeepFocus;

// egui reports pointer ownership from the prior layout pass. Do not override click-away
// focus when a resize, zoom, row-density change, or new snapshot makes that hit stale.
#[derive(Clone, Copy, PartialEq)]
struct MinimapLayout {
    content: Rect,
    scale: f32,
    row_height: f32,
    generation: u64,
    selected: Option<Oid>,
    details_ready: bool,
}

impl MinimapLayout {
    fn current(ctx: &egui::Context, tab: &RepoTab) -> Self {
        Self {
            content: ctx.content_rect(),
            scale: ctx.pixels_per_point(),
            row_height: RowKind::History.height(),
            generation: tab.generation,
            selected: tab.selected_commit,
            details_ready: tab.details.is_some() || tab.details_error.is_some(),
        }
    }
}

pub(crate) fn keep_minimap_focus(
    ctx: &egui::Context,
    tab: &RepoTab,
    enabled: bool,
) -> Option<KeepFocus> {
    let layout = tab.history_layout;
    let showing_only_details = tab.selected_commit.is_some()
        && (layout.expanded || (layout.compact && layout.compact_details));
    let gutter = minimap::gutter_id(&tab.path);
    let same_layout = ctx.data(|data| data.get_temp::<MinimapLayout>(gutter.with("layout")))
        == Some(MinimapLayout::current(ctx, tab));
    KeepFocus::for_gutter(
        ctx,
        gutter,
        same_layout
            && enabled
            && tab.view == crate::tab::View::History
            && !tab.history_filter_open
            && tab.filtered.is_none()
            && !showing_only_details,
    )
}

fn viewport_parent(path: &std::path::Path) -> egui::Id {
    egui::Id::new(("history-viewport", path))
}

pub(super) fn scroll_id(path: &std::path::Path) -> egui::Id {
    viewport_parent(path).with(egui::IdSalt::new("history-rows"))
}

/// Lanes past this many are clipped off the graph column.
const MAX_LANES: u16 = 18;
/// Left inset of a table cell's content (concept 1's `.h-row > span`).
const CELL_PAD: f32 = 10.0;
/// Gap between ref pills, and between the last pill and the summary.
const PILL_GAP: f32 = 6.0;
/// The widest one ref pill gets; a longer name is cut with an ellipsis.
const PILL_MAX: f32 = 220.0;
/// The share of the description column a row's pills take at most, and the narrowest the
/// summary after them gets while the column has room for it.
const PILLS_SHARE: f32 = 0.55;
const SUMMARY_MIN: f32 = 160.0;
/// The narrowest a pill is cut to before it goes into the "+N" badge instead.
const PILL_MIN: f32 = 64.0;
/// Gap between an author's avatar and name.
const AVATAR_GAP: f32 = 8.0;
/// The shortest the details pane gets below the table; a window without room for it and the
/// table shows one of them at a time.
const DETAIL_MIN: f32 = 290.0;
/// How far from fitting the open diff the details pane may be before it changes its height.
const STEADY: f32 = 64.0;
/// The shortest the details pane can be dragged: its header and a few lines of the diff.
const DETAIL_DRAG_MIN: f32 = 160.0;

/// Which half of History a compact window shows.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum CompactPane {
    History,
    Details,
}

/// The salt of the handle between the table and the details below it.
const DETAILS_SPLIT: &str = "history-details";

/// Draws the history view. Returns the id of the handle between the table and the details when
/// the details sit below the table.
pub fn show(
    ui: &mut Ui,
    tab: &mut RepoTab,
    settings: &Settings,
    actions: &mut Vec<Action>,
) -> Option<egui::Id> {
    let mut split_handle = None;
    let p = palette(ui.ctx());
    let s = p.s();
    let row_h = RowKind::History.height();
    if tab.snap.is_none() {
        loading(ui, tab);
        return None;
    }
    search::follow(ui.ctx(), tab);
    state_banner::show(ui, tab, actions);
    if tab
        .snap
        .as_ref()
        .is_some_and(|snap| snap.commits.is_empty())
    {
        tab.history_layout.compact_details = false;
        tab.history_layout.expanded = false;
        egui::CentralPanel::default()
            .frame(egui::Frame::new().fill(s.pane))
            .show(ui, |ui| table(ui, tab, settings, actions));
        return None;
    }
    let h = ui.available_height();
    let compact_table_min = row_h * 6.0 + theme::XL + theme::MD;
    let table_preferred = if tab.history_filter_open {
        row_h * 6.0 + theme::XL * 3.0 + theme::LG
    } else {
        compact_table_min
    };
    // Four commits, so the table still reads as a history. Opening the search takes from them:
    // it never switches the layout.
    let table_required = compact_table_min - row_h * 2.0;
    let compact = h < DETAIL_MIN + table_required;
    let table_min = table_preferred.min((h - DETAIL_MIN).max(table_required));
    tab.history_layout.compact = compact;
    let mut layout = tab.history_layout;
    // One state takes the place of both panes, whatever commit is selected behind it.
    let nothing = search::found_nothing(tab);
    let selected = tab.selected_commit.is_some() && !nothing;
    if compact {
        egui::Panel::top("history-detail-controls")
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
                let before = if layout.compact_details && selected {
                    CompactPane::Details
                } else {
                    CompactPane::History
                };
                let mut pane = before;
                Segmented::new(
                    &mut pane,
                    &[
                        (CompactPane::History, "History"),
                        (CompactPane::Details, "Commit details"),
                    ],
                )
                // With its track it leaves the strip some air above and below.
                .size(Size::Xs)
                .label("History pane")
                .id_salt("history-compact-pane")
                .enabled(selected)
                .disabled_reason(if nothing {
                    "No commit matches the search"
                } else {
                    "Select a commit to see its details"
                })
                .show(&mut row);
                match (before, pane) {
                    (CompactPane::Details, CompactPane::History) => {
                        layout.compact_details = false;
                        layout.expanded = false;
                        tab.history_layout.expanded = false;
                    }
                    (CompactPane::History, CompactPane::Details) => {
                        layout.compact_details = true;
                        tab.choose_search_result();
                    }
                    _ => {}
                }
                if layout.compact_details && selected {
                    let summary = tab.details.as_ref().map_or("Commit details", |d| {
                        d.message.lines().next().unwrap_or("").trim()
                    });
                    row.add_space(theme::SM);
                    let cut =
                        row.fonts_mut(|f| {
                            f.layout_no_wrap(
                                summary.to_owned(),
                                egui::TextStyle::Body.resolve(row.style()),
                                p.text_dim,
                            )
                        })
                        .size()
                        .x > row.available_width();
                    let shown = row.add(
                        egui::Label::new(RichText::new(summary).color(p.text_dim))
                            .truncate()
                            .show_tooltip_when_elided(false),
                    );
                    if cut {
                        shown.kit_tooltip(summary).show();
                    }
                }
            });
    }
    // Expand carries the pane's top edge up over the table, and back down.
    let grown = if compact {
        0.0
    } else {
        anim::ease_bool(
            ui.ctx(),
            egui::Id::new(("history-details-expand", &tab.path)),
            layout.expanded,
            motion::SLOW,
            motion::BASE,
        )
    };
    if compact || nothing || (layout.expanded && grown >= 1.0) {
        egui::CentralPanel::default()
            .frame(egui::Frame::new().fill(s.pane))
            .show(ui, |ui| {
                if (layout.expanded || layout.compact_details) && selected {
                    commit_detail::show(ui, tab, settings, actions);
                } else if table(ui, tab, settings, actions) {
                    layout.compact_details = true;
                }
            });
    } else {
        let detail_max = (h - table_min).min(h * 0.70);
        // Dragged by hand it can be shorter than the app would make it, for more commits.
        let detail_min = DETAIL_DRAG_MIN.min(detail_max);
        let panel_id = egui::Id::new("details");
        let automatic_id = panel_id.with("automatic-height");
        let previous_default = ui.ctx().data_mut(|d| d.get_persisted::<f32>(automatic_id));
        // Sized by the app, the pane is at least tall enough for the commit's information.
        let natural = commit_detail::natural_height(ui, tab.details.as_deref()).max(DETAIL_MIN);
        let fallback = (h * 0.40).max(natural).min(detail_max);
        // Fitted to the open diff. Without one (the selected commit's details or diff still on
        // their way, a commit with no files, an error) the pane keeps the height it has: a click
        // must not show the pane at another height for the frames before the diff arrives.
        let default_height = match &tab.diff {
            Some(d) => {
                let fitted = diff::inspector_height(d, fallback)
                    .max(natural)
                    .min(detail_max);
                // The list must hold still while the arrows walk through it: the pane stays as it
                // is for a diff that nearly fits, and moves for one that leaves it half empty.
                previous_default
                    .filter(|height| (natural..=detail_max).contains(height))
                    .filter(|height| (height - fitted).abs() <= STEADY)
                    .unwrap_or(fitted)
            }
            None => {
                previous_default.map_or(fallback, |previous| previous.clamp(detail_min, detail_max))
            }
        };
        let state = egui::containers::panel::PanelState::load(ui.ctx(), panel_id);
        let automatic = state.is_none()
            || state
                .zip(previous_default)
                .is_some_and(|(state, previous)| (state.size().y - previous).abs() <= 1.0);
        // Kept with the panel's own state, so the pane still fits its diffs after a restart.
        if automatic {
            ui.ctx().data_mut(|data| {
                data.insert_persisted(automatic_id, default_height);
                if let Some(mut state) = state {
                    state.outer_rect.min.y = state.outer_rect.max.y - default_height;
                    data.insert_persisted(panel_id, state);
                }
            });
        } else {
            ui.ctx().data_mut(|data| data.remove::<f32>(automatic_id));
        }
        // The pane's height: where its handle is being dragged to, else the panel's own (kept
        // across restarts).
        let range = detail_min..=detail_max;
        let handle_id = SplitHandle::id_in(ui, DETAILS_SPLIT);
        let stored = egui::containers::panel::PanelState::load(ui.ctx(), panel_id)
            .map_or(default_height, |state| state.size().y);
        let mut height =
            split::dragged_size(ui.ctx(), handle_id, SplitAxis::Rows, true, range.clone())
                .unwrap_or(stored)
                .clamp(detail_min, detail_max);
        // The panel keeps the details' place (and its height across restarts); the kit handle
        // below resizes it, so egui's own unnamed resize handle is off.
        let details = egui::Panel::bottom(panel_id)
            .exact_size(height)
            .resizable(false)
            .show_separator_line(false)
            .frame(egui::Frame::new().fill(s.pane))
            .show(ui, |ui| ui.max_rect());
        egui::CentralPanel::default()
            .frame(egui::Frame::new().fill(s.pane))
            .show(ui, |ui| table(ui, tab, settings, actions));
        // The details are drawn after the table, so Tab and screen readers meet the commit list
        // first.
        let mut top = details.inner;
        if grown > 0.0 {
            // On its way to or from Expand it slides over the table, which keeps its own size.
            top.min.y -= (h - height) * grown;
            ui.painter()
                .rect_filled(top, egui::CornerRadius::ZERO, s.pane);
        }
        let mut pane = ui.new_child(
            UiBuilder::new()
                .id_salt(panel_id.with("content"))
                .max_rect(top)
                .layout(Layout::top_down(Align::Min)),
        );
        pane.set_clip_rect(top.intersect(ui.clip_rect()));
        let loading = tab.details_loading();
        let picture = egui::Id::new(("history-details-picture", &tab.path));
        crate::views::steady(&mut pane, picture, loading, |ui| {
            commit_detail::show(ui, tab, settings, actions);
        });
        // The seam between the table and the details (concept 1's `.h-det` top border), in the
        // theme's pane separation.
        let seam = paint::pane_seam(p, s.border);
        paint::seam_line_h(
            pane.painter(),
            top.x_range(),
            top.top() + seam.width * 0.5,
            seam,
        );
        // Shown over both panes, so their scrolling cannot take the drag from it.
        let rect = details.response.rect;
        let handle = SplitHandle::new(DETAILS_SPLIT, &mut height, SplitAxis::Rows)
            .after(true)
            .range(range)
            .default_size(default_height)
            .label("Resize the commit details")
            .seam(false)
            .show(ui, rect.top(), rect.x_range());
        if handle.changed()
            && let Some(mut state) = egui::containers::panel::PanelState::load(ui.ctx(), panel_id)
        {
            state.outer_rect.min.y = state.outer_rect.max.y - height;
            ui.ctx()
                .data_mut(|data| data.insert_persisted(panel_id, state));
            ui.ctx().request_repaint();
        }
        split_handle = Some(handle.id);
    }
    tab.history_layout.compact_details = layout.compact_details || tab.history_layout.expanded;
    split_handle
}

fn loading(ui: &mut Ui, tab: &RepoTab) {
    let p = palette(ui.ctx());
    if let Some(e) = &tab.load_error {
        EmptyState::new("Could not read this repository")
            .art(art::empty_error())
            .icon(icon::WARNING_OCTAGON)
            .body(e.clone())
            .show(ui);
        return;
    }
    ui.vertical_centered(|ui| {
        ui.add_space(ui.available_height() * 0.35);
        Spinner::new().label("the repository").show(ui);
        ui.label(RichText::new("Reading repository…").color(p.text_dim));
    });
}

/// The widest a commit's date can read, as `date_text` writes it: what the Date column must hold
/// so the longest relative time is not cut.
fn longest_dates(relative: bool, iso: bool) -> &'static [&'static str] {
    match (relative, iso) {
        (true, true) => &["59 minutes ago", "23 hours ago", "6 days ago", "2026-04-04"],
        (true, false) => &[
            "59 minutes ago",
            "23 hours ago",
            "6 days ago",
            "May 30, 2026",
        ],
        (false, true) => &["2026-04-04"],
        (false, false) => &["May 30, 2026"],
    }
}

/// A row's ref pills as laid out in its description column.
struct PlacedPills {
    /// Each pill shown, its left edge, and its full name when the pill is cut.
    shown: Vec<(RefPill, f32, Option<String>)>,
    /// The "+N" badge for the refs that did not fit, its left edge, and their names.
    overflow: Option<(Badge, f32, String)>,
    /// Where the summary starts.
    summary_x: f32,
}

/// Lays out a row's `labels` as pills from `left`, in their order (the checked-out branch first),
/// so the summary keeps the rest of the column up to `right`: each pill is at most `PILL_MAX`
/// wide, the pills take at most `PILLS_SHARE` of the column and leave the summary `SUMMARY_MIN`
/// while the column has it, and the ones that do not fit go into one "+N" badge.
fn place_pills(
    ui: &Ui,
    labels: &[canopy_core::RefLabel],
    lane: u16,
    left: f32,
    right: f32,
) -> PlacedPills {
    let column = (right - left).max(0.0);
    let budget = (column * PILLS_SHARE).min((column - SUMMARY_MIN).max(0.0));
    let end = left + budget;
    let badge = |n: usize| Meaning::Count.badge(format!("+{n}"));
    let mut shown = Vec::new();
    let mut overflow = None;
    let mut x = left;
    for (i, label) in labels.iter().enumerate() {
        let rest = labels.len() - i - 1;
        let reserve = if rest > 0 {
            badge(rest).measure(ui).x + PILL_GAP
        } else {
            0.0
        };
        let room = end - x - reserve;
        let whole = RefPill::from_label(label, lane);
        let full_width = whole.width(ui);
        let pill = whole.max_width(PILL_MAX.min(room));
        let width = pill.width(ui);
        if width > room || (width < full_width && room < PILL_MIN) {
            let hidden = &labels[i..];
            let names: Vec<&str> = hidden.iter().map(ref_name).collect();
            if x + badge(hidden.len()).measure(ui).x <= right {
                overflow = Some((badge(hidden.len()), x, names.join("\n")));
                x += badge(hidden.len()).measure(ui).x + PILL_GAP;
            }
            break;
        }
        let full = (width < full_width).then(|| ref_name(label).to_owned());
        shown.push((pill, x, full));
        x += width + PILL_GAP;
    }
    PlacedPills {
        shown,
        overflow,
        summary_x: x,
    }
}

/// The name a ref pill stands for.
fn ref_name(label: &canopy_core::RefLabel) -> &str {
    if label.kind == canopy_core::RefKind::Head {
        "HEAD"
    } else {
        &label.name
    }
}

/// The Date column's width: `base`, or more when `measure` says its longest text needs it.
fn date_column_width(base: f32, relative: bool, iso: bool, measure: impl Fn(&str) -> f32) -> f32 {
    longest_dates(relative, iso)
        .iter()
        .map(|d| measure(d) + 2.0 * CELL_PAD)
        .fold(base, f32::max)
}

fn paint_line(
    painter: &egui::Painter,
    x: f32,
    right: f32,
    cy: f32,
    text: &str,
    font: FontId,
    color: egui::Color32,
) -> f32 {
    if right <= x {
        return x;
    }
    let mut job = egui::text::LayoutJob::simple(text.to_owned(), font, color, right - x);
    job.wrap.max_rows = 1;
    job.wrap.break_anywhere = true;
    let g = painter.layout_job(job);
    let end = x + g.size().x;
    painter.galley(pos2(x, cy - g.size().y / 2.0), g, color);
    end
}

/// Graph edges share row boundaries, so the graph and its interactive rows move together.
#[derive(Clone, Default)]
struct GraphSlide {
    generation: Option<u64>,
    /// The first visible commit, whose place says whether the rows moved down.
    first: Option<Oid>,
    view: Option<(egui::Vec2, f32, f32)>,
    started: Option<f64>,
}

fn graph_slide(
    ui: &Ui,
    motion_id: egui::Id,
    tab: &RepoTab,
    commits: &[canopy_core::CommitSummary],
    view: Option<(egui::Vec2, f32, f32)>,
) -> f32 {
    let now = ui.input(|i| i.time);
    let duration = f64::from(motion::time(motion::ROW_MOVE));
    let offset = ui.data_mut(|data| {
        let state = data.get_temp_mut_or_default::<GraphSlide>(motion_id.with("graph-block"));
        let stable_view = view.is_some() && state.view == view;
        if duration <= 0.0 || !stable_view {
            state.started = None;
        }
        if !stable_view || state.generation != Some(tab.generation) {
            // Only commits that arrive above the first visible one push the graph down. Older
            // commits loaded below, a branch further down and a commit taken off the top move
            // nothing there, and steady frames need no scan.
            let visible = view.map_or(&[][..], |(size, scroll, row_h)| {
                &commits[commit_detail::visible_rows(
                    commits.len(),
                    row_h,
                    0.0,
                    scroll,
                    scroll + size.y,
                )]
            });
            let lower = |first| visible.iter().skip(1).any(|commit| commit.oid == first);
            if stable_view && duration > 0.0 && state.first.is_some_and(lower) {
                state.started = Some(now);
            }
            state.generation = Some(tab.generation);
            state.first = visible.first().map(|commit| commit.oid);
        }
        state.view = view;
        let (Some(start), Some((_, _, row_h))) = (state.started, view) else {
            return 0.0;
        };
        let elapsed = now - start;
        if elapsed >= duration {
            state.started = None;
            return 0.0;
        }
        let progress = nectura_ui::to_f32(elapsed / duration).clamp(0.0, 1.0);
        -row_h * (1.0 - motion::EASE_OUT.at(progress))
    });
    if offset != 0.0 {
        ui.ctx().request_repaint();
    }
    offset
}

#[derive(Clone, Copy)]
struct FocusedCommit {
    selected: Option<Oid>,
    row: usize,
    oid: Oid,
    widget: egui::Id,
    generation: u64,
    reveal_selection: bool,
}

impl FocusedCommit {
    fn for_snapshot(
        mut self,
        generation: u64,
        commits: &[canopy_core::CommitSummary],
    ) -> Option<Self> {
        if commits
            .get(self.row)
            .is_none_or(|commit| commit.oid != self.oid)
        {
            if self.generation == generation {
                return None;
            }
            self.row = commits.iter().position(|commit| commit.oid == self.oid)?;
        }
        self.generation = generation;
        Some(self)
    }
}

fn table(ui: &mut Ui, tab: &mut RepoTab, settings: &Settings, actions: &mut Vec<Action>) -> bool {
    let p = palette(ui.ctx());
    let s = p.s();
    let m = theme::metrics();
    let row_h = RowKind::History.height();
    if tab.history_filter_open {
        search::bar(ui, tab);
    }
    if search::found_nothing(tab) {
        search::empty(ui, tab, actions);
        return false;
    }

    // `search::follow` keeps the results current. They are borrowed, like everything else,
    // without copying: a frame must not do work proportional to the number of commits.
    let forge = tab.forge().map(|(_, f)| f.clone());
    let Some(snap) = tab.snap.clone() else {
        return false;
    };
    let filtered = tab.filtered.as_deref();
    let show_graph = filtered.is_none();
    let row_count = filtered.map_or(snap.commits.len(), <[usize]>::len);
    // Display row -> commit index.
    let commit_at = |ri: usize| filtered.map_or(Some(ri), |f| f.get(ri).copied());

    if snap.commits.is_empty() {
        EmptyState::new("No commits yet")
            .art(art::empty_history())
            .icon(icon::GIT_COMMIT)
            .body("Stage files in Changes to make the first commit.")
            .show(ui);
        return false;
    }

    let now = jiff::Timestamp::now().as_second();
    let row_spacing = ui.spacing().item_spacing.y;
    ui.spacing_mut().item_spacing.y = 0.0;
    let outer = ui.available_rect_before_wrap();
    let header = PaneHeader::new(HeaderKind::Table).top_of_pane(!tab.history_filter_open);
    let view_h = (outer.height() - header.height()).max(row_h);
    let total_rows = row_count + usize::from(snap.truncated);
    let loaded_h = crate::ui::count_f32(row_count) * row_h;
    let gutter_id = minimap::gutter_id(&tab.path);
    let gutter = (settings.history_minimap && !tab.history_filter_open && filtered.is_none())
        .then(|| minimap::track(outer, outer.top() + header.height(), view_h, loaded_h))
        .flatten()
        .map(|rect| rect.intersect(ui.clip_rect()))
        .filter(Rect::is_positive);
    let viewport = gutter.map(|rect| minimap::Viewport::new(rect, view_h, loaded_h));
    let layout_id = gutter_id.with("layout");
    let stamp = viewport.map(|_| MinimapLayout::current(ui.ctx(), tab));
    ui.data_mut(|data| {
        if let Some(layout) = stamp {
            data.insert_temp(layout_id, layout);
        } else {
            data.remove::<MinimapLayout>(layout_id);
        }
    });
    let mut full = outer;
    if let Some(gutter) = gutter {
        full.max.x = minimap::list_right(gutter);
    }
    let list_right = full.right();
    full.max.x -= theme::LG;
    let scroll_id = scroll_id(&tab.path);
    let mut offset =
        egui::scroll_area::State::load(ui.ctx(), scroll_id).map_or(0.0, |s| s.offset.y);
    if tab.scroll_to_selected || tab.reveal_selected {
        let target = tab.selected_commit.and_then(|selected| {
            (0..row_count).find(|&ri| {
                commit_at(ri)
                    .and_then(|ci| snap.commits.get(ci))
                    .is_some_and(|c| c.oid == selected)
            })
        });
        if let Some(target) = target {
            let y = crate::ui::count_f32(target) * row_h;
            if tab.scroll_to_selected || y < offset || y + row_h > offset + view_h {
                offset = (y - view_h / 2.0 + row_h).max(0.0);
            }
        }
    }
    if let Some(offset_from_gutter) = viewport.and_then(|view| view.scroll(ui, gutter_id, offset)) {
        offset = offset_from_gutter;
    }
    offset = offset.clamp(
        0.0,
        (crate::ui::count_f32(total_rows) * row_h - view_h).max(0.0),
    );
    tab.scroll_to_selected = false;
    tab.reveal_selected = false;
    let first = crate::ui::saturate_usize((offset / row_h).floor());
    let last = crate::ui::saturate_usize(((offset + view_h) / row_h).ceil());
    let date_text = |seconds| {
        if settings.relative_dates {
            widgets::relative_time_format(seconds, now, settings.iso_dates)
        } else {
            widgets::absolute_date_format(seconds, settings.iso_dates)
        }
    };
    let mut lanes = 1;
    for ri in first..last.min(row_count) {
        if let Some(graph) = commit_at(ri).and_then(|ci| snap.graph.get(ci)) {
            lanes = lanes.max(graph.width.clamp(1, MAX_LANES));
        }
    }
    let [_, author_col, date_col, sha_col] = m.history_columns;
    let graph_w = if show_graph {
        graph::column_width(lanes)
    } else {
        // The rows' own inset, which the graph column holds otherwise.
        theme::SM
    };
    let geometry = Lanes::new(lanes);
    let show_author = full.width() >= 560.0;
    let show_date = full.width() >= 760.0;
    let show_sha = full.width() >= 460.0;
    let author_w = if show_author { author_col } else { 0.0 };
    let date_w = if show_date {
        let font = FontId::proportional(m.body_size);
        date_column_width(
            date_col,
            settings.relative_dates,
            settings.iso_dates,
            |text| {
                ui.fonts_mut(|f| {
                    f.layout_no_wrap(text.to_owned(), font.clone(), egui::Color32::PLACEHOLDER)
                })
                .size()
                .x
            },
        )
    } else {
        0.0
    };
    let sha_w = if show_sha { sha_col } else { 0.0 };
    let desc_w = (full.width() - graph_w - author_w - date_w - sha_w).max(0.0);
    let desc_x = full.min.x + graph_w;
    let author_x = desc_x + desc_w;
    let date_x = author_x + author_w;
    let sha_x = date_x + date_w;
    let avatars = settings.show_avatars;

    // Column header: the table pane's own strip, distinct from the neutral pane edges in Deeper.
    let (hdr, _) =
        ui.allocate_exact_size(vec2(outer.width(), header.height()), egui::Sense::hover());
    header.paint(ui.painter(), hdr);
    let header_clip = hdr.intersect(ui.clip_rect());
    for (x, t, shown) in [
        // Over the first lane's nodes.
        (
            full.min.x + m.graph_x0 - m.graph_node_r,
            "Graph",
            show_graph,
        ),
        (desc_x + CELL_PAD, "Description", true),
        (author_x + CELL_PAD, "Author", show_author),
        (date_x + CELL_PAD, "Date", show_date),
        (sha_x + CELL_PAD, "Commit", show_sha),
    ] {
        if shown {
            let g = label_galley(ui, t, p.text_faint);
            ui.painter()
                .galley(pos2(x, hdr.center().y - g.size().y / 2.0), g, p.text_faint);
        }
    }

    let mut clicked: Option<Oid> = None;
    let area = egui::ScrollArea::vertical()
        .auto_shrink([false, false])
        .id_salt("history-rows")
        .vertical_scroll_offset(offset);
    let mut wanted_pictures = Vec::new();
    let focus_id = egui::Id::new(("history-focus", &tab.path));
    let proxy_id = focus_id.with("offscreen");
    let previously_focused = ui.data(|data| data.get_temp::<FocusedCommit>(focus_id));
    let mut active_row = None;
    let mut proxy_move = None;
    let motion = egui::Id::new(("history-motion", &tab.path));
    let generation = tab.generation;
    let slide_y = graph_slide(
        ui,
        motion,
        tab,
        &snap.commits,
        show_graph.then_some((vec2(outer.width(), view_h), offset, row_h)),
    );
    // One Tab stop for the commits: the selected one; the arrows move the selection and focus.
    let roving = Roving::new(ui.ctx(), ("history-rows", &tab.path), row_count, None);
    let list_bounds = outer.with_min_y(hdr.bottom()).with_max_x(list_right);
    let mut list_ui = ui.new_child(
        UiBuilder::new()
            .id(viewport_parent(&tab.path))
            .max_rect(list_bounds),
    );
    list_ui.set_clip_rect(ui.clip_rect().intersect(list_bounds));
    let list = area.show_rows(&mut list_ui, row_h, total_rows, |ui, range| {
        let mut moved;
        let ui = if show_graph {
            // One translated layout keeps nodes, edges, labels and hit targets together.
            // show_rows includes one extra row below the viewport, enough for this slide.
            moved = ui.new_child(
                UiBuilder::new()
                    .id_salt("history-graph-block")
                    .max_rect(ui.max_rect().translate(vec2(0.0, slide_y)))
                    .layout(*ui.layout()),
            );
            moved.set_clip_rect(ui.clip_rect());
            &mut moved
        } else {
            ui
        };
        ui.spacing_mut().item_spacing.y = 0.0;
        a11y::group(ui, Role::List, "Commits");
        let proxy_focused = ui.memory(|memory| memory.has_focus(proxy_id));
        // The menu takes keyboard focus from its anchor; keep that exact anchor alive while it is open.
        let proxy_popup = ui.data(|data| data.get_temp::<egui::Id>(proxy_id));
        let proxy_menu_open =
            proxy_popup.is_some_and(|popup| egui::Popup::is_id_open(ui.ctx(), popup));
        let offscreen = previously_focused
            .filter(|f| {
                filtered.is_none()
                    && !tab.history_filter_open
                    && (proxy_focused
                        || proxy_menu_open
                        || ui.memory(|memory| memory.has_focus(f.widget)))
            })
            .and_then(|f| f.for_snapshot(generation, &snap.commits));
        let restore = offscreen
            .filter(|_| proxy_focused && !proxy_menu_open)
            .and_then(|f| {
                let target = if f.reveal_selection || tab.selected_commit != f.selected {
                    tab.selected_commit
                } else {
                    Some(f.oid)
                };
                range.clone().find(|&ri| {
                    commit_at(ri)
                        .and_then(|i| snap.commits.get(i))
                        .is_some_and(|c| Some(c.oid) == target)
                })
            });
        let mut uses_proxy = false;
        if let Some(ri) = restore {
            roving.focus(ui.ctx(), ri);
        } else if let Some(f) =
            offscreen.filter(|f| proxy_focused || proxy_menu_open || !range.contains(&f.row))
        {
            // The viewport can move without moving the keyboard's logical commit.
            uses_proxy = true;
            active_row = Some(f);
            let commit = &snap.commits[f.row];
            // This is the list's only tab stop while the selected commit is outside the viewport.
            let mut header_ui = ui.new_child(
                UiBuilder::new()
                    .id_salt("history-header-focus")
                    .max_rect(hdr),
            );
            header_ui.set_clip_rect(header_clip);
            let response =
                header_ui.interact(hdr, proxy_id, egui::Sense::focusable_noninteractive());
            let popup = egui::Popup::default_response_id(&response);
            ui.data_mut(|data| data.insert_temp(proxy_id, popup));
            if !proxy_focused && !proxy_menu_open {
                response.request_focus();
            }
            let name = format!(
                "History, {}",
                commit_name(
                    commit,
                    snap.refs.get(&f.oid).map_or(&[], Vec::as_slice),
                    snap.bisect_marks.get(&f.oid).copied(),
                    &widgets::relative_time_format(commit.author.time, now, settings.iso_dates),
                )
            );
            response
                .widget_info(|| egui::WidgetInfo::labeled(egui::WidgetType::Other, true, &name));
            if response.has_focus() && crate::ui::kit::focus_visible(ui.ctx()) {
                // The header is outside the scrolling clip; draw the proxy's ring inside its own bounds.
                paint::focus_ring(
                    &ui.ctx().layer_painter(ui.layer_id()),
                    hdr.shrink(theme::XS),
                    egui::CornerRadius::ZERO,
                    p.focus,
                    s.pane,
                );
            }
            if response.has_focus() && !egui::Popup::is_any_open(ui.ctx()) {
                crate::ui::kit::row::claim_arrows(ui, false);
                ui.memory_mut(|memory| {
                    memory.set_focus_lock_filter(
                        proxy_id,
                        egui::EventFilter {
                            vertical_arrows: true,
                            ..Default::default()
                        },
                    );
                });
                proxy_move = ui.input_mut(|input| {
                    if input.consume_key(egui::Modifiers::NONE, egui::Key::ArrowUp) {
                        Some(-1)
                    } else if input.consume_key(egui::Modifiers::NONE, egui::Key::ArrowDown) {
                        Some(1)
                    } else {
                        None
                    }
                });
                if proxy_move.is_some() {
                    // On the first Arrow after handoff egui may already have queued directional focus.
                    ui.memory_mut(|memory| memory.move_focus(egui::FocusDirection::None));
                }
            }
            menu::context(&response, |m| {
                // The detail pane can show a different commit. Keep offscreen actions read-only
                // and visibly name the exact OID rather than exposing the full row action menu.
                m.heading(&format!("Selected commit {}", short_id(f.oid)));
                if m.item(icon::COPY, "Copy commit ID").show(m.ui).clicked() {
                    actions.push(Action::Copy(f.oid.to_string()));
                }
                if m.item(icon::TEXT_ALIGN_LEFT, "Copy message")
                    .show(m.ui)
                    .clicked()
                {
                    actions.push(Action::Copy(commit.summary.clone()));
                }
            });
        }
        let mut flip = (!show_graph).then(|| {
            let origin = ui.max_rect().min - vec2(0.0, crate::ui::count_f32(range.start) * row_h);
            Flip::begin(ui, motion.with("filtered"), generation, origin).ground(s.pane)
        });
        for ri in range {
            let Some(ci) = commit_at(ri).filter(|_| ri < row_count) else {
                {
                    let (rect, _) =
                        ui.allocate_exact_size(vec2(full.width(), row_h), egui::Sense::hover());
                    let mut slot = ui.new_child(
                        UiBuilder::new()
                            .id_salt("history-load-more")
                            .max_rect(rect)
                            .layout(
                                Layout::left_to_right(Align::Center).with_main_align(Align::Center),
                            ),
                    );
                    slot.add_space(CELL_PAD);
                    // The end of the list is on screen: the next page comes by itself, once. After a
                    // read that failed the button asks again, and a search, whose end is often in sight, waits
                    // to be asked.
                    let asked = actions.iter().any(|a| matches!(a, Action::LoadMore));
                    if !tab.read_failed && !search::reading_more(tab) && show_graph && !asked {
                        actions.push(Action::LoadMore);
                    }
                    if Button::new("Load more commits")
                        .secondary()
                        .icon(icon::ARROW_DOWN)
                        .loading(search::reading_more(tab))
                        .id_salt("history-load-more")
                        .show(&mut slot)
                        .clicked()
                    {
                        actions.push(Action::LoadMore);
                    }
                }
                continue;
            };
            let Some(c) = snap.commits.get(ci) else {
                ui.allocate_space(vec2(full.width(), row_h));
                continue;
            };
            let selected = tab.selected_commit == Some(c.oid);
            let g = snap.graph.get(ci);
            let is_head = snap.head.oid == Some(c.oid);
            let lane = g.map_or(0, |g| g.color);
            let picture = (avatars && show_author).then(|| {
                // Copied only for an author whose lookup is due, not for every row every frame.
                if tab.avatars.wants_now(&c.author.email) {
                    wanted_pictures.push((c.oid, c.author.email.clone()));
                }
                tab.avatars
                    .get(&c.author.email)
                    .map(egui::TextureHandle::id)
            });

            // Bisect mark, ref pills, then the summary.
            let desc_right = author_x - CELL_PAD;
            let desc_left = desc_x + CELL_PAD;
            let bisect_mark = snap.bisect_marks.get(&c.oid).copied();
            let bisect_badge = bisect_mark.and_then(|mark| {
                let (label, meaning) = bisect_mark_style(mark);
                let badge = meaning.badge(label);
                let size = badge.measure(ui);
                (desc_left + size.x + PILL_GAP + SUMMARY_MIN <= desc_right).then_some((badge, size))
            });
            let refs_left = desc_left
                + bisect_badge
                    .as_ref()
                    .map_or(0.0, |(_, size)| size.x + PILL_GAP);
            let pills = place_pills(
                ui,
                snap.refs.get(&c.oid).map_or(&[], Vec::as_slice),
                lane,
                refs_left,
                desc_right,
            );
            let summary_x = pills.summary_x;
            let date = date_text(c.author.time);
            if selected {
                roving.follow(ui.ctx(), ri);
            }
            let mut draw = |ui: &mut Ui| {
                let row = ListRow::new(("history-row", c.oid))
                    .kind(RowKind::History)
                    .index(ri)
                    .selected(selected);
                let row = if uses_proxy {
                    row.focusable(false)
                } else {
                    row.roving(roving, ri)
                };
                let response = row.show_with(ui, |rc, painter| {
                    let cy = rc.rect.center().y;
                    if show_graph && let Some(g) = g {
                        let column =
                            Rect::from_min_size(rc.rect.min, vec2(graph_w, rc.rect.height()));
                        let mut marks = Marks::new(rc.ground);
                        marks.head = is_head;
                        graph::paint_row(painter, column, geometry, g, marks);
                    }
                    let font = if selected || is_head {
                        FontId::new(m.body_size, theme::medium())
                    } else {
                        FontId::proportional(m.body_size)
                    };
                    paint_line(
                        painter, summary_x, desc_right, cy, &c.summary, font, rc.text,
                    );
                    if show_author {
                        let mut name_x = author_x + CELL_PAD;
                        if let Some(picture) = picture {
                            let d = m.avatar_row;
                            let person =
                                Person::new(&c.author.name, &c.author.email).picture(picture);
                            avatar::paint(
                                painter,
                                pos2(name_x + d / 2.0, cy),
                                d,
                                &person,
                                None,
                                Some(egui::Id::new(("history-avatar", &c.author.email))),
                            );
                            name_x += d + AVATAR_GAP;
                        }
                        paint_line(
                            painter,
                            name_x,
                            date_x - CELL_PAD,
                            cy,
                            &c.author.name,
                            FontId::proportional(m.body_size),
                            rc.dim,
                        );
                    }
                    if show_date {
                        paint_line(
                            painter,
                            date_x + CELL_PAD,
                            sha_x - CELL_PAD,
                            cy,
                            &date,
                            FontId::proportional(m.body_size),
                            rc.dim,
                        );
                    }
                    if show_sha {
                        paint_line(
                            painter,
                            sha_x + CELL_PAD,
                            full.max.x,
                            cy,
                            &short_id(c.oid),
                            FontId::monospace(m.sha_size),
                            rc.accent,
                        );
                    }
                });
                if response.has_focus() {
                    active_row = Some(FocusedCommit {
                        selected: tab.selected_commit,
                        row: ri,
                        oid: c.oid,
                        widget: response.id,
                        generation,
                        reveal_selection: false,
                    });
                }
                if let Some((badge, size)) = &bisect_badge {
                    let rect = Rect::from_min_size(
                        pos2(desc_left, response.rect.center().y - size.y / 2.0),
                        *size,
                    );
                    badge.paint(ui, rect);
                }
                // Over a cut pill or the "+N" badge, the tooltip names what they hide.
                let mut pill_tip = None;
                if !pills.shown.is_empty() || pills.overflow.is_some() {
                    let clip = Rect::from_min_max(
                        pos2(desc_x, response.rect.top()),
                        pos2(desc_right, response.rect.bottom()),
                    )
                    .intersect(ui.clip_rect());
                    let painter = ui.painter().with_clip_rect(clip);
                    let cy = response.rect.center().y;
                    let pointer = ui.ctx().pointer_hover_pos().filter(|_| response.hovered());
                    for (pill, left, full) in &pills.shown {
                        let rect = pill.paint(ui, &painter, *left, cy);
                        if full.is_some() && pointer.is_some_and(|at| rect.contains(at)) {
                            pill_tip.clone_from(full);
                        }
                    }
                    if let Some((badge, left, hidden)) = &pills.overflow {
                        let size = badge.measure(ui);
                        let rect = Rect::from_min_size(pos2(*left, cy - size.y / 2.0), size);
                        badge.paint(ui, rect);
                        if pointer.is_some_and(|at| rect.contains(at)) {
                            pill_tip = Some(hidden.clone());
                        }
                    }
                }
                // The row paints its own columns; screen readers get the commit in one sentence,
                // with the branches and tags its pills show.
                let info = commit_name(
                    c,
                    snap.refs.get(&c.oid).map_or(&[], Vec::as_slice),
                    bisect_mark,
                    &widgets::relative_time_format(c.author.time, now, settings.iso_dates),
                );
                ui.ctx()
                    .accesskit_node_builder(response.id, |n| n.set_label(info));
                let response = match pill_tip {
                    Some(tip) => response.kit_tooltip(tip).at_pointer().show(),
                    None => response
                        .kit_tooltip(c.summary.as_str())
                        .detail(format!(
                            "{} <{}>\n{}",
                            c.author.name,
                            c.author.email,
                            widgets::full_date(c.author.time, c.author.offset_minutes)
                        ))
                        .at_pointer()
                        .show(),
                };
                // A right-click selects the commit its menu acts on.
                if response.clicked() || response.secondary_clicked() {
                    clicked = Some(c.oid);
                }
                let oid = c.oid;
                menu::context(&response, |m| {
                    // The marks of a bisect under way come first; starting one comes last.
                    let bisect = (tab.trust == RepoTrust::Trusted
                        && tab.running.is_none()
                        && snap.state == canopy_core::RepoState::Clean
                        && snap.head.oid != Some(oid))
                    .then(|| start_bisect(&tab.path, &snap.head, Some(oid)))
                    .flatten();
                    if let Some(good) = tab.bisect_first_good_action(oid) {
                        if m.item(icon::GIT_BRANCH, FIRST_GOOD_ACTION)
                            .shortcut(Command::BisectFirstGood)
                            .show(m.ui)
                            .clicked()
                        {
                            actions.push(good);
                        }
                        m.separator();
                    }
                    if let Some(target) =
                        tab.bisect_mark_target().filter(|target| target.oid == oid)
                    {
                        for (mark, label, _) in state_banner::BISECT_MARKS {
                            if m.item(icon::GIT_BRANCH, label)
                                .shortcut(state_banner::bisect_mark_command(mark))
                                .show(m.ui)
                                .clicked()
                            {
                                actions.push(state_banner::mark_bisect(&tab.path, target, mark));
                            }
                        }
                        m.separator();
                    }
                    let edits = edit_items(tab, &snap, c);
                    commit_menu(m, &snap.head, c, forge.as_ref(), (edits, bisect), actions);
                });
            };
            if let Some(flip) = &mut flip {
                flip.item(ui, row_key(c.oid), None, draw);
            } else {
                draw(ui);
            }
        }
        if let Some(flip) = flip {
            // Filtered rows that leave the list fade; rows only out of view do not.
            let listed = std::cell::OnceCell::new();
            flip.end(ui, |key| {
                listed
                    .get_or_init(|| {
                        (0..row_count)
                            .filter_map(|ri| commit_at(ri).and_then(|ci| snap.commits.get(ci)))
                            .map(|c| row_key(c.oid))
                            .collect::<std::collections::HashSet<_>>()
                    })
                    .contains(&key)
            });
        }
    });
    ui.spacing_mut().item_spacing.y = row_spacing;
    if let Some(delta) = proxy_move {
        tab.move_commit(delta);
        if let Some(focused) = &mut active_row {
            // Even a clamped Arrow reveals the selection, unlike a passive scroll back.
            focused.reveal_selection = true;
        }
    }
    ui.data_mut(|data| {
        if let Some(focused) = active_row {
            data.insert_temp(focus_id, focused);
        } else {
            data.remove::<FocusedCommit>(focus_id);
        }
    });

    ui.advance_cursor_after_rect(list_bounds);
    paint::scroll_fade(ui, &list, s.pane);
    if let Some(viewport) = viewport {
        viewport.paint(
            ui,
            gutter_id,
            list.state.offset.y,
            minimap::GraphSource {
                snapshot: &snap,
                generation,
                selected: tab.selected_commit,
            },
            p,
        );
    }

    // After the rows: Tab meets the commits first.
    let side = crate::ui::kit::button::icon_button_side(Size::Sm);
    let reflog = Rect::from_center_size(
        pos2(hdr.right() - theme::XS - side / 2.0, hdr.center().y),
        egui::Vec2::splat(side),
    );
    let mut corner = ui.new_child(
        UiBuilder::new()
            .id_salt("history-reflog")
            .max_rect(reflog)
            .layout(Layout::left_to_right(Align::Center)),
    );
    if IconButton::new(icon::CLOCK_COUNTER_CLOCKWISE, "Reflog…")
        .size(Size::Sm)
        .show(&mut corner)
        .clicked()
    {
        actions.push(Action::Reflog(None));
    }

    for (oid, email) in wanted_pictures {
        tab.request_avatar(oid, &email);
    }
    // An arrow on a focused commit moves the selection; focus follows it next frame.
    if let Some((from, to)) = roving.moved(ui.ctx()) {
        let delta = if to >= from {
            isize::try_from(to - from).unwrap_or(isize::MAX)
        } else {
            -isize::try_from(from - to).unwrap_or(isize::MAX)
        };
        tab.move_commit(delta);
    }
    if let Some(oid) = clicked {
        tab.select_commit(oid);
        tab.choose_search_result();
        return true;
    }
    false
}

fn bisect_mark_style(mark: canopy_core::BisectMark) -> (&'static str, Meaning) {
    match mark {
        canopy_core::BisectMark::Good => ("Good", Meaning::BisectGood),
        canopy_core::BisectMark::Bad => ("Bad", Meaning::BisectBad),
        canopy_core::BisectMark::Skip => ("Skipped", Meaning::BisectSkipped),
    }
}

/// What screen readers call a commit's row: its short id, summary, the branches and tags at it,
/// author and `when`, in one sentence.
fn commit_name(
    c: &canopy_core::CommitSummary,
    refs: &[canopy_core::RefLabel],
    bisect_mark: Option<canopy_core::BisectMark>,
    when: &str,
) -> String {
    let mut name = format!("Commit {}, {}", short_id(c.oid), c.summary);
    for r in refs {
        name.push_str(", ");
        name.push_str(&r.name);
    }
    if let Some(mark) = bisect_mark {
        name.push_str(", bisect: ");
        name.push_str(bisect_mark_style(mark).0);
    }
    name.push_str(", by ");
    name.push_str(&c.author.name);
    name.push_str(", ");
    name.push_str(when);
    name
}

/// The [`Flip`] key of a filtered commit row.
fn row_key(oid: Oid) -> egui::Id {
    egui::Id::new(("history-row-motion", oid))
}

/// The confirmation before what is checked out is hard reset to `oid`.
fn hard_reset(head: &canopy_core::HeadInfo, oid: Oid) -> Action {
    let head = head_name(head);
    Action::Confirm {
        title: format!("Hard reset {head} to {}?", short_id(oid)),
        body: format!(
            "Commits after it are no longer on {head}, and every uncommitted change is thrown \
             away. Uncommitted changes cannot be restored."
        ),
        confirm: "Hard reset".into(),
        danger: true,
        op: Op::Reset {
            oid,
            mode: ResetMode::Hard,
        },
    }
}

const FIRST_GOOD_ACTION: &str = "Bisect: this commit works";

/// A question tied to the worktree and commits the user chose, not the active tab at dispatch.
pub(crate) fn start_bisect(
    repo: &std::path::Path,
    head: &canopy_core::HeadInfo,
    good: Option<Oid>,
) -> Option<Action> {
    let bad = head.oid?;
    let body = if let Some(good) = good {
        format!(
            "{} works, {} does not. Git may check out another commit for you to test.",
            short_id(good),
            short_id(bad),
        )
    } else {
        format!(
            "{} does not work. After starting, open the menu of a commit that does in History and choose \"{FIRST_GOOD_ACTION}\".",
            short_id(bad),
        )
    };
    Some(Action::OpenDialog(Dialog::Confirm {
        title: "Start bisect?".into(),
        body: format!("Worktree: {}\n{body}", repo.display()),
        repo: repo.to_path_buf(),
        confirm: "Start bisect".into(),
        danger: false,
        op: Op::StartBisect {
            expected: head.clone(),
            good,
        },
    }))
}

/// The menu items that go to a commit: start a branch there, or check it out. `keys` names the
/// shortcut, which a dialog's own menu leaves out: no key reaches the view under it.
pub(crate) fn checkout_items(m: &mut Menu<'_>, oid: Oid, keys: bool, actions: &mut Vec<Action>) {
    let mut branch = m.item(icon::GIT_BRANCH, "New branch here…");
    if keys {
        branch = branch.shortcut(Command::NewBranch);
    }
    if branch.show(m.ui).clicked() {
        actions.push(Action::OpenDialog(Dialog::new_branch_at(
            crate::views::dialogs::Start::Commit(oid),
        )));
    }
    if m.item(icon::SIGN_IN, "Check out this commit (detached HEAD)")
        .show(m.ui)
        .clicked()
    {
        actions.push(Action::Op(Op::CheckoutDetached(oid)));
    }
}

/// The submenu that moves the checked-out branch to a commit.
pub(crate) fn reset_menu(
    m: &mut Menu<'_>,
    head: &canopy_core::HeadInfo,
    oid: Oid,
    actions: &mut Vec<Action>,
) {
    let reset = menu_name(m.ui, "Reset", head_name(head), "to here");
    m.submenu(icon::CLOCK_COUNTER_CLOCKWISE, &reset, |m| {
        if m.item("", "Soft")
            .description("Keep changes staged")
            .show(m.ui)
            .clicked()
        {
            actions.push(Action::Op(Op::Reset {
                oid,
                mode: ResetMode::Soft,
            }));
        }
        if m.item("", "Mixed")
            .description("Keep changes unstaged")
            .show(m.ui)
            .clicked()
        {
            actions.push(Action::Op(Op::Reset {
                oid,
                mode: ResetMode::Mixed,
            }));
        }
        m.separator();
        if m.item("", "Hard reset…")
            .description("Discard all uncommitted changes")
            .danger()
            .show(m.ui)
            .clicked()
        {
            actions.push(hard_reset(head, oid));
        }
    });
}

/// A way into the commit editor from a commit's menu.
pub struct EditItem {
    label: &'static str,
    action: Action,
    /// Why it cannot open now.
    refused: Option<String>,
}

/// The commit editor for what comes after `commit`, and, on the repository's first commit, for
/// everything from it on.
fn edit_items(
    tab: &RepoTab,
    snap: &canopy_core::RepoSnapshot,
    commit: &canopy_core::CommitSummary,
) -> Vec<EditItem> {
    let refused = crate::views::dialogs::ReviewRangeForm::unavailable(tab);
    let open = |base| Action::ReviewCommitRange {
        repo: tab.path.clone(),
        worker: tab.worker.identity(),
        head: snap.head.clone(),
        base,
        onto: None,
    };
    let mut items = Vec::new();
    // Nothing comes after the checked-out commit.
    if snap.head.oid != Some(commit.oid) {
        items.push(EditItem {
            label: "Edit commits after this…",
            action: open(canopy_core::RangeStart::After(commit.oid)),
            refused: refused.map(str::to_owned),
        });
    }
    if commit.parents.is_empty() {
        let head = snap.branches.iter().find(|branch| branch.is_head);
        let upstream = head.and_then(|branch| branch.upstream.as_deref());
        items.push(EditItem {
            label: "Edit commits from this one…",
            action: open(canopy_core::RangeStart::Root),
            refused: refused
                .map(str::to_owned)
                .or_else(|| upstream.map(|name| format!("{name} already has the first commit."))),
        });
    }
    items
}

/// The context menu of a commit row.
pub fn commit_menu(
    m: &mut Menu<'_>,
    head: &canopy_core::HeadInfo,
    commit: &canopy_core::CommitSummary,
    forge: Option<&Forge>,
    (edits, bisect): (Vec<EditItem>, Option<Action>),
    actions: &mut Vec<Action>,
) {
    let oid = commit.oid;
    checkout_items(m, oid, true, actions);
    if m.item(icon::TAG, "New tag here…")
        .shortcut(Command::Tag)
        .show(m.ui)
        .clicked()
    {
        actions.push(Action::OpenDialog(Dialog::NewTag {
            name: String::new(),
            target: oid,
            message: String::new(),
        }));
    }
    m.separator();
    if m.item(icon::CHERRIES, "Cherry-pick").show(m.ui).clicked() {
        actions.push(Action::Op(Op::CherryPick(oid)));
    }
    if m.item(icon::ARROW_COUNTER_CLOCKWISE, "Revert")
        .show(m.ui)
        .clicked()
    {
        actions.push(Action::Op(Op::Revert(oid)));
    }
    reset_menu(m, head, oid, actions);
    for EditItem {
        label,
        action,
        refused,
    } in edits
    {
        let mut item = m.item(icon::LIST_CHECKS, label).enabled(refused.is_none());
        if let Some(why) = &refused {
            item = item.disabled_reason(why.as_str());
        }
        if item.show(m.ui).clicked() && refused.is_none() {
            actions.push(action);
        }
    }
    m.separator();
    if m.item(icon::COPY, "Copy commit ID")
        .shortcut(Command::CopySha)
        .show(m.ui)
        .clicked()
    {
        actions.push(Action::Copy(oid.to_string()));
    }
    if m.item(icon::TEXT_ALIGN_LEFT, "Copy message")
        .show(m.ui)
        .clicked()
    {
        actions.push(Action::Copy(commit.summary.clone()));
    }
    if let Some(f) = forge
        && m.item(
            forge_icon(f.kind),
            format!("Open commit on {}", f.kind.name()),
        )
        .shortcut(Command::OpenOnForge)
        .show(m.ui)
        .clicked()
    {
        actions.push(Action::OpenUrl(f.commit_url(&oid.to_string())));
    }
    m.separator();
    // Git writes no patch for a merge commit, so a context menu leaves the item out for one.
    if m.item(icon::FILE_ARROW_UP, "Export commits as patches…")
        .enabled(commit.parents.len() < 2)
        .disabled_reason("A merge commit cannot be exported as a patch")
        .show(m.ui)
        .clicked()
    {
        actions.push(Action::OpenDialog(Dialog::ExportPatches {
            oid,
            folder: "~".into(),
            count: 1,
        }));
    }
    if let Some(bisect) = bisect
        && m.item(icon::GIT_BRANCH, "Bisect: this commit works…")
            .shortcut(Command::BisectStartFromGood)
            .show(m.ui)
            .clicked()
    {
        actions.push(bisect);
    }
}

#[cfg(test)]
mod tests {
    use egui::Pos2;

    use super::*;

    /// The fixture commits' time, 2024-01-02T12:00:00Z: noon UTC, so no zone from UTC-12 to UTC+14
    /// moves it across a month or year boundary. The details test takes its expected date from
    /// `widgets::absolute_date`, which formats in the local zone.
    const FIXTURE_TIME: i64 = 1_704_196_800;

    /// The Date column grows to hold its longest text instead of cutting "10 minutes ago".
    #[test]
    fn the_date_column_holds_the_longest_relative_time() {
        let wide = |text: &str| 7.0 * crate::ui::count_f32(text.chars().count());
        let narrow = |_: &str| 20.0;
        for iso in [false, true] {
            // "59 minutes ago" is 14 characters: 98 points of text plus both paddings.
            assert!((date_column_width(104.0, true, iso, wide) - 118.0).abs() < 0.01);
            assert!((date_column_width(104.0, true, iso, narrow) - 104.0).abs() < 0.01);
        }
        // Without relative dates only the absolute date has to fit.
        assert!((date_column_width(60.0, false, true, wide) - 90.0).abs() < 0.01);
    }

    /// The absolute date the column is sized for is the widest one `date_text` can write: no
    /// month and day of any year is wider in the proportional font.
    #[test]
    fn the_date_column_sample_is_the_widest_absolute_date() {
        let ctx = egui::Context::default();
        crate::ui::fonts::install(&ctx);
        theme::apply(&ctx, theme::ThemeId::Midnight, theme::Appearance::STILL);
        let font = FontId::proportional(theme::metrics().body_size);
        let sample = longest_dates(false, false)[0];
        let mut sample_width = 0.0;
        let mut widest = (0.0_f32, String::new());
        let iso_sample = longest_dates(false, true)[0];
        let mut iso_sample_width = 0.0;
        let mut iso_widest = (0.0_f32, String::new());
        for _ in 0..2 {
            let mut out = ctx.run_ui(egui::RawInput::default(), |ui| {
                let measure = |text: &str| {
                    ui.fonts_mut(|f| {
                        f.layout_no_wrap(text.to_owned(), font.clone(), egui::Color32::PLACEHOLDER)
                    })
                    .size()
                    .x
                };
                sample_width = measure(sample);
                widest = [
                    "Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov",
                    "Dec",
                ]
                .into_iter()
                .flat_map(|month| (1..=31).map(move |day| format!("{month} {day}, 2026")))
                .map(|date| (measure(&date), date))
                .fold(
                    (0.0_f32, String::new()),
                    |a, b| if b.0 > a.0 { b } else { a },
                );
                iso_sample_width = measure(iso_sample);
                iso_widest = (1..=12)
                    .flat_map(|month| (1..=31).map(move |day| format!("2026-{month:02}-{day:02}")))
                    .map(|date| (measure(&date), date))
                    .fold(
                        (0.0_f32, String::new()),
                        |a, b| if b.0 > a.0 { b } else { a },
                    );
            });
            out.textures_delta.clear();
        }
        assert!(
            sample_width >= widest.0 - 0.01,
            "{sample} is narrower than {}",
            widest.1
        );
        assert!(
            iso_sample_width >= iso_widest.0 - 0.01,
            "{iso_sample} is narrower than {}",
            iso_widest.1
        );
    }

    /// A11Y-3, A11Y-4, A11Y-20: Tab meets the commit list before the details, stops once on the
    /// list (the selected commit, announced with its branches), and the arrows move the selection
    /// with focus following it.
    #[test]
    fn the_commit_list_is_one_tab_stop_before_the_details() {
        let ctx = egui::Context::default();
        crate::ui::fonts::install(&ctx);
        theme::apply(&ctx, theme::ThemeId::Midnight, theme::Appearance::STILL);
        ctx.enable_accesskit();
        let dir = tempfile::tempdir().expect("temporary tab");
        let mut tab = RepoTab::new(
            dir.path().into(),
            &ctx,
            100,
            crate::settings::DiffPrefs::default(),
        );
        let mut snap = history_of(&["c0", "c1", "c2", "c3", "c4", "c5"]);
        let oids: Vec<Oid> = snap.commits.iter().map(|c| c.oid).collect();
        snap.refs.insert(
            oids[2],
            vec![canopy_core::RefLabel {
                name: "main".into(),
                kind: canopy_core::RefKind::CurrentBranch,
            }],
        );
        tab.snap = Some(std::sync::Arc::new(snap));
        tab.selected_commit = Some(oids[2]);
        let settings = Settings::default();
        let frame = |events: Vec<egui::Event>, tab: &mut RepoTab| {
            let mut out = ctx.run_ui(
                egui::RawInput {
                    screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(1200.0, 800.0))),
                    events,
                    ..Default::default()
                },
                |ui| {
                    egui::CentralPanel::default().show(ui, |ui| {
                        show(ui, tab, &settings, &mut Vec::new());
                    });
                },
            );
            out.textures_delta.clear();
            let update = out.platform_output.accesskit_update.expect("accesskit");
            update
                .nodes
                .iter()
                .find(|(id, _)| *id == update.focus)
                .and_then(|(_, n)| n.label().map(str::to_owned))
                .unwrap_or_default()
        };
        let key = |key: egui::Key| {
            vec![egui::Event::Key {
                key,
                physical_key: None,
                pressed: true,
                repeat: false,
                modifiers: egui::Modifiers::NONE,
            }]
        };
        frame(Vec::new(), &mut tab);
        frame(key(egui::Key::Tab), &mut tab);
        let first = frame(Vec::new(), &mut tab);
        assert!(
            first.starts_with("Commit ") && first.contains(", c2, main, by Author"),
            "the first Tab stop is the selected commit, with its branch: {first:?}"
        );
        frame(key(egui::Key::ArrowDown), &mut tab);
        for _ in 0..3 {
            frame(Vec::new(), &mut tab);
        }
        assert_eq!(
            tab.selected_commit,
            Some(oids[3]),
            "Down moved the selection"
        );
        let moved = frame(Vec::new(), &mut tab);
        assert!(moved.contains(", c3, by "), "focus followed: {moved:?}");
        frame(key(egui::Key::Tab), &mut tab);
        let next = frame(Vec::new(), &mut tab);
        assert!(
            !next.starts_with("Commit "),
            "the next Tab leaves the list: {next:?}"
        );
    }

    /// #63: Tab walks the full History workflow in reading order: commit list (1 stop), commit
    /// details header, changed files list, diff controls, and the details split handle.
    #[test]
    fn history_focus_order_walks_from_commits_through_details_files_and_diff() {
        let ctx = crate::ui::kit::testkit::ctx();
        ctx.enable_accesskit();
        let (mut tab, _dir) = populated_tab(&ctx);
        let parent = Oid::from_bytes(&[2; 20]).expect("parent oid");
        if let Some(details) = tab.details.as_mut() {
            std::sync::Arc::make_mut(details).parents = vec![parent];
        }
        let settings = Settings::default();
        let mut step = |events: Vec<egui::Event>| {
            let mut out = ctx.run_ui(
                egui::RawInput {
                    screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(1200.0, 800.0))),
                    events,
                    ..Default::default()
                },
                |ui| {
                    egui::CentralPanel::default().show(ui, |ui| {
                        show(ui, &mut tab, &settings, &mut Vec::new());
                    });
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
        for _ in 0..30 {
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
                (
                    Role::ListItem,
                    "Commit 0101010, Commit 0, by Author, Jan 2, 2024".into()
                ),
                (Role::Button, "Reflog…".into()),
                (Role::Button, "Author (commit identity card)".into()),
                (
                    Role::Button,
                    "Copy commit 0101010101010101010101010101010101010101".into()
                ),
                (
                    Role::Button,
                    "Show parent 1 commit 0202020202020202020202020202020202020202".into()
                ),
                (Role::Button, "Expand".into()),
                (Role::ListItem, "file.rs".into()),
                (Role::Button, "Diff options".into()),
                (Role::RadioButton, "Unified".into()),
                (Role::Button, "Blame".into()),
                (Role::Splitter, "Resize the commit info".into()),
                (Role::Splitter, "Resize the commit details".into()),
            ],
            "unexpected History Tab order"
        );
    }

    #[test]
    fn minimap_click_scrolls_history_without_changing_its_selected_or_focused_commit() {
        let ctx = crate::ui::kit::testkit::ctx();
        ctx.enable_accesskit();
        let root = tempfile::tempdir().expect("temporary tab");
        let mut tab = RepoTab::new(
            root.path().into(),
            &ctx,
            100,
            crate::settings::DiffPrefs::default(),
        );
        tab.view = crate::tab::View::History;
        let titles: Vec<String> = (0..180).map(|i| format!("Commit subject {i}")).collect();
        let borrowed: Vec<&str> = titles.iter().map(String::as_str).collect();
        let mut snap = history_of(&borrowed);
        for (i, commit) in snap.commits.iter_mut().enumerate() {
            let mut bytes = [0; 20];
            bytes[..4].copy_from_slice(&u32::try_from(i + 1).expect("fixture index").to_be_bytes());
            commit.oid = Oid::from_bytes(&bytes).expect("fixture oid");
        }
        let oid = snap.commits[1].oid;
        tab.snap = Some(std::sync::Arc::new(snap));
        tab.selected_commit = Some(oid);
        tab.details_error = Some(crate::tab::DetailsError {
            oid,
            message: "details marker".into(),
            can_download: false,
        });
        let mut gutter_rect = None;
        let mut frame = |tab: &mut RepoTab, events, enabled, width| {
            let settings = Settings {
                history_minimap: enabled,
                ..Settings::default()
            };
            let mut actions = Vec::new();
            let mut out = ctx.run_ui(
                egui::RawInput {
                    screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(width, 400.0))),
                    events,
                    ..Default::default()
                },
                |ui| {
                    let _keep_focus = keep_minimap_focus(&ctx, tab, enabled);
                    egui::CentralPanel::default().show(ui, |ui| {
                        Button::new("Before history").show(ui);
                        table(ui, tab, &settings, &mut actions);
                        gutter_rect = ctx
                            .read_response(minimap::gutter_id(&tab.path))
                            .map(|response| response.rect);
                    });
                },
            );
            out.textures_delta.clear();
            if let Some(update) = out.platform_output.accesskit_update {
                let gutter = minimap::gutter_id(&tab.path).accesskit_id();
                assert!(update.nodes.iter().all(|(node, _)| *node != gutter));
                assert_ne!(update.focus, gutter);
            }
            assert!(actions.is_empty());
            gutter_rect
        };
        let tab_key = || {
            vec![egui::Event::Key {
                key: egui::Key::Tab,
                physical_key: None,
                pressed: true,
                repeat: false,
                modifiers: egui::Modifiers::NONE,
            }]
        };
        let _ = frame(&mut tab, vec![], true, 1000.0);
        let _ = frame(&mut tab, tab_key(), true, 1000.0);
        let _ = frame(&mut tab, tab_key(), true, 1000.0);
        let track = frame(&mut tab, vec![], true, 1000.0).expect("history gutter");
        let focus_id = egui::Id::new(("history-focus", &tab.path));
        assert_eq!(
            ctx.data(|d| d.get_temp::<FocusedCommit>(focus_id))
                .map(|f| f.oid),
            Some(oid)
        );
        let pos = pos2(track.center().x, track.bottom() - 8.0);
        for pressed in [true, false] {
            let _ = frame(
                &mut tab,
                vec![
                    egui::Event::PointerMoved(pos),
                    egui::Event::PointerButton {
                        pos,
                        button: egui::PointerButton::Primary,
                        pressed,
                        modifiers: egui::Modifiers::NONE,
                    },
                ],
                true,
                1000.0,
            );
        }
        let _ = frame(&mut tab, vec![], true, 1000.0);
        assert_eq!(tab.selected_commit, Some(oid));
        assert!(
            tab.details_error
                .as_ref()
                .is_some_and(|error| error.oid == oid)
        );
        assert!(ctx.memory(|m| m.has_focus(focus_id.with("offscreen"))));
        assert_eq!(
            ctx.data(|d| d.get_temp::<FocusedCommit>(focus_id))
                .map(|f| f.oid),
            Some(oid)
        );
        assert!(
            egui::scroll_area::State::load(&ctx, scroll_id(&tab.path))
                .expect("history scroll state")
                .offset
                .y
                > RowKind::History.height() * 100.0
        );
        let scroll = scroll_id(&tab.path);
        let offset = |ctx: &egui::Context| {
            egui::scroll_area::State::load(ctx, scroll)
                .expect("history scroll state")
                .offset
                .y
        };
        let clicked = offset(&ctx);
        let endpoint = pos - vec2(0.0, 100.0);
        let pointer_button = |pos, pressed| egui::Event::PointerButton {
            pos,
            button: egui::PointerButton::Primary,
            pressed,
            modifiers: egui::Modifiers::NONE,
        };
        let _ = frame(&mut tab, vec![pointer_button(pos, true)], true, 1000.0);
        for pos in [pos - vec2(0.0, 40.0), endpoint] {
            let _ = frame(&mut tab, vec![egui::Event::PointerMoved(pos)], true, 1000.0);
        }
        let _ = frame(
            &mut tab,
            vec![pointer_button(endpoint, false)],
            true,
            1000.0,
        );
        let _ = frame(&mut tab, vec![], true, 1000.0);
        assert!(offset(&ctx) < clicked, "the held drag scrolls backwards");
        assert_eq!(tab.selected_commit, Some(oid), "drag retains selection");
        let proxy = focus_id.with("offscreen");
        assert!(
            ctx.memory(|m| m.has_focus(proxy)),
            "drag retains keyboard focus"
        );
        let key = |key, modifiers| egui::Event::Key {
            key,
            physical_key: None,
            pressed: true,
            repeat: false,
            modifiers,
        };
        let _ = frame(
            &mut tab,
            vec![key(egui::Key::F10, egui::Modifiers::SHIFT)],
            true,
            1000.0,
        );
        assert!(
            egui::Popup::is_id_open(&ctx, proxy.with("popup")),
            "the original commit's copy menu opens after the drag"
        );
        let _ = frame(
            &mut tab,
            vec![key(egui::Key::Escape, egui::Modifiers::NONE)],
            true,
            1000.0,
        );
        let _ = frame(&mut tab, vec![], true, 1000.0);
        let before = offset(&ctx);
        let _ = frame(&mut tab, vec![], false, 1000.0);
        assert!(frame(&mut tab, vec![], false, 1000.0).is_none());
        assert!((offset(&ctx) - before).abs() < 0.1);
        let _ = frame(&mut tab, vec![], true, 559.0);
        assert!(frame(&mut tab, vec![], true, 559.0).is_none());
        assert!((offset(&ctx) - before).abs() < 0.1);
        let _ = frame(&mut tab, vec![], true, 1000.0);
        assert!(frame(&mut tab, vec![], true, 1000.0).is_some());
        assert!((offset(&ctx) - before).abs() < 0.1);
        assert_eq!(tab.selected_commit, Some(oid));
    }

    /// A jump in the list's scroll state must not drop logical keyboard focus when it
    /// virtualizes the selected row away. The selection is not the scroll anchor.
    #[test]
    fn history_scroll_jump_keeps_logical_focus_on_the_evicted_commit() {
        let ctx = crate::ui::kit::testkit::ctx();
        ctx.enable_accesskit();
        let root = tempfile::tempdir().expect("temporary tab");
        let mut tab = RepoTab::new(
            root.path().into(),
            &ctx,
            100,
            crate::settings::DiffPrefs::default(),
        );
        let titles: Vec<String> = (0..80).map(|i| format!("Commit subject {i}")).collect();
        let borrowed: Vec<&str> = titles.iter().map(String::as_str).collect();
        let mut snap = history_of(&borrowed);
        for (i, commit) in snap.commits.iter_mut().enumerate() {
            let mut bytes = [0; 20];
            bytes[..4].copy_from_slice(&u32::try_from(i + 1).expect("fixture index").to_be_bytes());
            commit.oid = Oid::from_bytes(&bytes).expect("fixture oid");
        }
        let selected = snap.commits[2].oid;
        let next = snap.commits[3].oid;
        snap.bisect_marks
            .insert(selected, canopy_core::BisectMark::Good);
        tab.snap = Some(std::sync::Arc::new(snap));
        tab.selected_commit = Some(selected);
        let mut fixture_scroll_id = None;
        let mut frame = |tab: &mut RepoTab, events: Vec<egui::Event>| {
            let mut out = ctx.run_ui(
                egui::RawInput {
                    screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(1000.0, 400.0))),
                    events,
                    ..Default::default()
                },
                |ui| {
                    egui::CentralPanel::default().show(ui, |ui| {
                        fixture_scroll_id = Some(scroll_id(&tab.path));
                        Button::new("Before history").show(ui);
                        table(ui, tab, &Settings::default(), &mut Vec::new());
                        Button::new("After history").show(ui);
                    });
                },
            );
            out.textures_delta.clear();
            let update = out.platform_output.accesskit_update.expect("accesskit");
            let name = update
                .nodes
                .iter()
                .find(|(id, _)| *id == update.focus)
                .and_then(|(_, node)| node.label().map(str::to_owned));
            (fixture_scroll_id.expect("history scroll ID"), name)
        };
        let press_modified = |key, modifiers| {
            vec![egui::Event::Key {
                key,
                physical_key: None,
                pressed: true,
                repeat: false,
                modifiers,
            }]
        };
        let press = |key| press_modified(key, egui::Modifiers::NONE);
        let _ = frame(&mut tab, vec![]);
        let _ = frame(&mut tab, press(egui::Key::Tab));
        let _ = frame(&mut tab, press(egui::Key::Tab));
        let (id, name) = frame(&mut tab, vec![]);
        assert!(
            name.is_some_and(|name| name.contains(", Commit subject 2, bisect: Good, by ")),
            "focus the selected row first"
        );
        let mut scroll = egui::scroll_area::State::load(&ctx, id).expect("history scroll state");
        scroll.offset.y = 40.0 * RowKind::History.height();
        scroll.store(&ctx, id);
        let _ = frame(&mut tab, vec![]);
        let (_, name) = frame(&mut tab, vec![]);
        assert_eq!(tab.selected_commit, Some(selected));
        assert!(
            egui::scroll_area::State::load(&ctx, id)
                .expect("history scroll state")
                .offset
                .y
                > 30.0 * RowKind::History.height()
        );
        assert!(
            name.is_some_and(|name| name.contains("Commit subject 2, bisect: Good")),
            "scrolling must not orphan the logical row's focus"
        );
        let proxy_id = egui::Id::new(("history-focus", &tab.path)).with("offscreen");
        let popup_id = proxy_id.with("popup");
        // A refresh can prepend while the commit with logical focus is still offscreen.
        let snap = std::sync::Arc::make_mut(tab.snap.as_mut().expect("snapshot"));
        let mut arrived = snap.commits[0].clone();
        arrived.oid = Oid::from_bytes(&[0xff; 20]).expect("new fixture oid");
        arrived.summary = "Recently arrived".into();
        snap.commits.insert(0, arrived);
        tab.generation += 1;
        let _ = frame(&mut tab, vec![]);
        let (_, name) = frame(&mut tab, vec![]);
        assert!(
            name.is_some_and(|name| name.contains("Commit subject 2, bisect: Good")),
            "a prepended row must not orphan the offscreen commit or retarget it"
        );
        assert_eq!(tab.selected_commit, Some(selected));
        let _ = frame(
            &mut tab,
            vec![egui::Event::Key {
                key: egui::Key::F10,
                physical_key: None,
                pressed: true,
                repeat: false,
                modifiers: egui::Modifiers::SHIFT,
            }],
        );
        let (_, menu_focus) = frame(&mut tab, vec![]);
        assert!(
            egui::Popup::is_id_open(&ctx, popup_id),
            "the offscreen menu stays open on later frames"
        );
        assert_eq!(
            menu_focus.as_deref(),
            Some("Copy commit ID"),
            "the offscreen proxy opens the copy-only menu"
        );
        let _ = frame(&mut tab, press(egui::Key::Escape));
        let _ = frame(&mut tab, vec![]);
        assert!(!egui::Popup::is_id_open(&ctx, popup_id));
        assert!(
            ctx.memory(|memory| memory.has_focus(proxy_id)),
            "Escape restores the original History anchor"
        );
        let _ = frame(&mut tab, press(egui::Key::ArrowDown));
        for _ in 0..3 {
            let _ = frame(&mut tab, vec![]);
        }
        let (_, name) = frame(&mut tab, vec![]);
        assert_eq!(
            tab.selected_commit,
            Some(next),
            "Arrow moves just once after the viewport jump"
        );
        assert!(
            name.is_some_and(|name| name.contains(", Commit subject 3, by ")),
            "the selected row got focus back"
        );
        let mut scroll = egui::scroll_area::State::load(&ctx, id).expect("history scroll state");
        scroll.offset.y = 42.0 * RowKind::History.height();
        scroll.store(&ctx, id);
        let _ = frame(&mut tab, vec![]);
        let (_, name) = frame(&mut tab, vec![]);
        assert!(name.is_some_and(|name| name.contains("Commit subject 3")));
        // The button at the end of the header comes after the rows.
        for (stop, why) in [
            ("Reflog…", "no extra Tab stop in virtual rows"),
            ("After history", "one button after the rows"),
        ] {
            let _ = frame(&mut tab, press(egui::Key::Tab));
            let (_, name) = frame(&mut tab, vec![]);
            assert_eq!(name.as_deref(), Some(stop), "{why}");
        }
        let _ = frame(&mut tab, vec![]);
        assert_eq!(
            tab.selected_commit,
            Some(next),
            "leaving the list never changes the selection"
        );

        // Enter the list while the selection is far away. The visible temporary Tab stop is
        // focused but not selected; passive scroll-back must restore it, not the selection.
        ctx.memory_mut(|m| {
            if let Some(id) = m.focused() {
                m.surrender_focus(id);
            }
        });
        let _ = frame(&mut tab, vec![]);
        let _ = frame(&mut tab, press(egui::Key::Tab));
        let _ = frame(&mut tab, press(egui::Key::Tab));
        let (_, name) = frame(&mut tab, vec![]);
        let stand_in = name
            .filter(|n| n.starts_with("Commit ") && !n.contains(", Commit subject 3,"))
            .expect("a visible unselected row receives Tab focus");
        let return_to = egui::scroll_area::State::load(&ctx, id).expect("history scroll state");
        let mut farther = return_to;
        farther.offset.y = 65.0 * RowKind::History.height();
        farther.store(&ctx, id);
        let _ = frame(&mut tab, vec![]);
        let (_, name) = frame(&mut tab, vec![]);
        assert_eq!(
            name.as_deref(),
            Some(format!("History, {stand_in}").as_str())
        );
        return_to.store(&ctx, id);
        let _ = frame(&mut tab, vec![]);
        let (_, name) = frame(&mut tab, vec![]);
        assert_eq!(name.as_deref(), Some(stand_in.as_str()));
        assert_eq!(tab.selected_commit, Some(next));

        farther.store(&ctx, id);
        let _ = frame(&mut tab, vec![]);
        let _ = frame(
            &mut tab,
            press_modified(egui::Key::Tab, egui::Modifiers::SHIFT),
        );
        let (_, name) = frame(&mut tab, vec![]);
        assert_eq!(name.as_deref(), Some("Before history"));
        assert_eq!(tab.selected_commit, Some(next));

        // The first Arrow directly after the handoff must not also move egui's own focus.
        return_to.store(&ctx, id);
        let _ = frame(&mut tab, vec![]);
        let _ = frame(&mut tab, press(egui::Key::Tab));
        let _ = frame(&mut tab, vec![]);
        farther.store(&ctx, id);
        let _ = frame(&mut tab, vec![]);
        let _ = frame(&mut tab, press(egui::Key::ArrowDown));
        let (_, name) = frame(&mut tab, vec![]);
        assert!(name.is_some_and(|n| n.contains(", Commit subject 4, by ")));

        // Arrowing at the selection boundary is still an explicit request to return to the
        // selection, even though it cannot change. A passive return above was different.
        let first = tab.snap.as_ref().expect("snapshot").commits[0].oid;
        tab.selected_commit = Some(first);
        ctx.memory_mut(|m| {
            if let Some(id) = m.focused() {
                m.surrender_focus(id);
            }
        });
        return_to.store(&ctx, id);
        let _ = frame(&mut tab, vec![]);
        let _ = frame(&mut tab, press(egui::Key::Tab));
        let _ = frame(&mut tab, press(egui::Key::Tab));
        let (_, name) = frame(&mut tab, vec![]);
        assert!(
            name.is_some_and(|n| n.starts_with("Commit ") && !n.contains("Recently arrived")),
            "a different row has focus while the first commit is selected"
        );
        farther.store(&ctx, id);
        let _ = frame(&mut tab, vec![]);
        assert!(ctx.memory(|m| m.has_focus(proxy_id)));
        let _ = frame(&mut tab, press(egui::Key::ArrowUp));
        let _ = frame(&mut tab, vec![]);
        let (_, name) = frame(&mut tab, vec![]);
        assert_eq!(tab.selected_commit, Some(first));
        assert!(
            name.is_some_and(|n| n.starts_with("Commit ") && n.contains("Recently arrived")),
            "a clamped Arrow must return keyboard focus to the selected row"
        );
    }

    /// #63: render History with the filter open, a selected commit, and its selected file diff.
    #[test]
    fn every_control_in_the_history_view_has_a_name() {
        use crate::ui::kit::testkit;

        let ctx = testkit::ctx();
        let (mut tab, _dir) = populated_tab(&ctx);
        tab.history_filter_open = true;
        let settings = Settings::default();
        let mut nodes = Vec::new();
        for _ in 0..3 {
            nodes = testkit::spoken(&ctx, |ui| {
                show(ui, &mut tab, &settings, &mut Vec::new());
            });
        }
        let controls = [
            Role::Button,
            Role::CheckBox,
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

        let oid = tab.selected_commit.expect("fixture commit");
        let copy = format!("Copy commit {oid}");
        for (role, label) in [
            (Role::List, "Commits"),
            (Role::TextInput, "Search history"),
            (Role::Button, "Close search"),
            (Role::Button, copy.as_str()),
            (Role::Splitter, "Resize the commit info"),
            (Role::Splitter, "Resize the commit details"),
        ] {
            assert!(
                nodes
                    .iter()
                    .any(|n| n.role == role && n.label.as_deref() == Some(label)),
                "missing {role:?} named {label:?}"
            );
        }
        let commit = format!("Commit {}, Commit 0", short_id(oid));
        for label in [commit.as_str(), "file.rs"] {
            assert!(
                nodes.iter().any(|n| {
                    n.role == Role::ListItem
                        && n.selected == Some(true)
                        && n.label
                            .as_deref()
                            .is_some_and(|name| name.starts_with(label))
                }),
                "missing selected list item {label:?}"
            );
        }
        assert!(
            nodes.iter().any(|n| {
                n.role == Role::Label
                    && n.label.as_deref().or(n.value.as_deref()) == Some("Added line 1: contents 0")
            }),
            "the selected file's diff must be readable from History"
        );
    }

    /// The id of the history filter's text field, once it has been shown.
    /// Mop-up D24: the title asks a question naming the commit, the answer is verb + object.
    #[test]
    fn a_hard_reset_asks_about_the_commit_it_resets_to() {
        let oid = Oid::from_str("38b14e7aa0000000000000000000000000000000").expect("oid");
        let head = canopy_core::HeadInfo {
            branch: Some("main".into()),
            ..Default::default()
        };
        let Action::Confirm { title, confirm, .. } = hard_reset(&head, oid) else {
            panic!("not a confirmation");
        };
        assert_eq!(title, "Hard reset main to 38b14e7?");
        assert_eq!(confirm, "Hard reset");
    }

    /// Every commit offers the editor for what comes after it, the first one also from itself on
    /// while the branch has no upstream; a reason stands where it cannot open.
    #[test]
    fn a_commit_offers_the_editor_for_what_follows_it() {
        let ctx = egui::Context::default();
        let dir = tempfile::tempdir().expect("temporary tab");
        let mut tab = RepoTab::new(
            dir.path().into(),
            &ctx,
            100,
            crate::settings::DiffPrefs::default(),
        );
        let mut snap = history_of(&["tip", "middle", "first"]);
        for (at, parent) in [(0, 1), (1, 2)] {
            snap.commits[at].parents = vec![snap.commits[parent].oid];
        }
        snap.commits[2].parents.clear();
        snap.head = canopy_core::HeadInfo {
            branch: Some("main".into()),
            oid: Some(snap.commits[0].oid),
            detached: false,
        };
        let mut branch = canopy_core::BranchInfo {
            name: "main".into(),
            target: snap.head.oid,
            is_head: true,
            upstream: None,
            ahead: 0,
            behind: 0,
            worktree: None,
        };
        let offered = |tab: &mut RepoTab, snap: &canopy_core::RepoSnapshot, at: usize| {
            tab.snap = Some(std::sync::Arc::new(snap.clone()));
            edit_items(tab, snap, &snap.commits[at])
                .into_iter()
                .map(|item| (item.label, item.refused))
                .collect::<Vec<_>>()
        };
        snap.branches = vec![branch.clone()];
        let after = "Edit commits after this…";
        let from = "Edit commits from this one…";
        assert_eq!(offered(&mut tab, &snap, 0), []);
        assert_eq!(offered(&mut tab, &snap, 1), [(after, None)]);
        assert_eq!(offered(&mut tab, &snap, 2), [(after, None), (from, None)]);
        branch.upstream = Some("origin/main".into());
        snap.branches = vec![branch];
        assert_eq!(
            offered(&mut tab, &snap, 2),
            [
                (after, None),
                (
                    from,
                    Some("origin/main already has the first commit.".into())
                )
            ]
        );
        snap.state = canopy_core::RepoState::Rebase;
        let refused = &offered(&mut tab, &snap, 1)[0].1;
        assert!(refused.is_some(), "a rebase is in progress");
    }

    #[test]
    fn bisect_start_confirmation_names_and_pins_both_commits() {
        let good = Oid::from_bytes(&[1; 20]).expect("good");
        let bad = Oid::from_bytes(&[2; 20]).expect("bad");
        let head = canopy_core::HeadInfo {
            branch: Some("main".into()),
            oid: Some(bad),
            detached: false,
        };
        let origin = std::path::Path::new("fixture-worktree");
        for chosen in [None, Some(good)] {
            let Action::OpenDialog(Dialog::Confirm {
                body,
                repo,
                danger: false,
                op:
                    Op::StartBisect {
                        expected,
                        good: pinned_good,
                    },
                ..
            }) = start_bisect(origin, &head, chosen).expect("a commit is checked out")
            else {
                panic!("start waits for confirmation");
            };
            assert_eq!(repo, origin);
            assert!(body.contains("fixture-worktree"), "{body}");
            assert_eq!(expected, head);
            assert_eq!(pinned_good, chosen);
            assert!(
                body.contains(&format!("{} does not", short_id(bad))),
                "{body}"
            );
            if let Some(good) = chosen {
                assert!(
                    body.contains(&format!("{} works", short_id(good))),
                    "{body}"
                );
            } else {
                assert!(body.contains(FIRST_GOOD_ACTION), "{body}");
            }
        }
    }

    fn filter_field(ctx: &egui::Context) -> Option<egui::Id> {
        let id = ctx.data(|d| d.get_temp::<egui::Id>(search::field_key()));
        assert!(id.is_some(), "the filter field has been shown");
        id
    }

    #[test]
    fn resizing_preserves_visible_commit_rows_above_saved_details() {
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
        tab.snap = Some(std::sync::Arc::new(canopy_core::RepoSnapshot {
            commits: (0..10)
                .map(|i| canopy_core::CommitSummary {
                    oid: Oid::from_bytes(&[i; 20]).expect("fixture oid"),
                    summary: format!("Commit {i}"),
                    author: canopy_core::Signature {
                        name: "Author".into(),
                        email: "author@example.com".into(),
                        time: 0,
                        offset_minutes: 0,
                    },
                    parents: Vec::new(),
                })
                .collect(),
            ..Default::default()
        }));
        for size in [vec2(1440.0, 900.0), vec2(600.0, 375.0)] {
            let mut visible = 0;
            for _ in 0..3 {
                let mut output = ctx.run_ui(
                    egui::RawInput {
                        screen_rect: Some(Rect::from_min_size(Pos2::ZERO, size)),
                        ..Default::default()
                    },
                    |ui| {
                        egui::Panel::top("test-actions")
                            .exact_size(96.0)
                            .show(ui, |_| {});
                        egui::Panel::bottom("test-status")
                            .exact_size(26.0)
                            .show(ui, |_| {});
                        show(ui, &mut tab, &Settings::default(), &mut Vec::new());
                    },
                );
                output.textures_delta.clear();
                visible = output
                    .shapes
                    .iter()
                    .filter(|shape| {
                        if let egui::Shape::Text(text) = &shape.shape
                            && ["Commit 0", "Commit 1"].contains(&text.galley.text())
                        {
                            return shape.clip_rect.contains_rect(text.visual_bounding_rect());
                        }
                        false
                    })
                    .count();
            }
            assert_eq!(
                visible, 2,
                "the saved detail pane must leave two complete commit rows at {size:?}"
            );
        }
    }
    #[test]
    fn populated_details_remain_visible_in_a_minimum_zoomed_window() {
        let ctx = egui::Context::default();
        crate::ui::fonts::install(&ctx);
        theme::apply(&ctx, theme::ThemeId::Midnight, theme::Appearance::STILL);
        let (mut tab, _dir) = populated_tab(&ctx);
        for size in [
            vec2(450.0, 280.0),
            vec2(562.5, 350.0),
            vec2(1440.0, 900.0),
            vec2(600.0, 375.0),
        ] {
            let mut visible = Vec::new();
            for _ in 0..4 {
                let mut output = ctx.run_ui(
                    egui::RawInput {
                        screen_rect: Some(Rect::from_min_size(Pos2::ZERO, size)),
                        ..Default::default()
                    },
                    |ui| {
                        egui::Panel::top("test-actions")
                            .exact_size(96.0)
                            .show(ui, |_| {});
                        egui::Panel::bottom("test-status")
                            .exact_size(26.0)
                            .show(ui, |_| {});
                        egui::CentralPanel::default()
                            .frame(egui::Frame::new())
                            .show(ui, |ui| {
                                show(ui, &mut tab, &Settings::default(), &mut Vec::new());
                            });
                    },
                );
                output.textures_delta.clear();
                visible = output
                    .shapes
                    .iter()
                    .filter_map(|shape| {
                        if let egui::Shape::Text(text) = &shape.shape
                            && shape.clip_rect.contains_rect(text.visual_bounding_rect())
                        {
                            return Some(text.galley.text().to_owned());
                        }
                        None
                    })
                    .collect();
            }
            let labels = if size.y < 562.0 {
                &["Selected commit", "file.rs", "History", "Commit details"][..]
            } else {
                &["Selected commit", "file.rs", "Commit 0", "Commit 1"][..]
            };
            for label in labels {
                assert!(
                    visible.iter().any(|text| text == *label),
                    "{label} must remain visible at {size:?}; painted {visible:?}"
                );
            }
        }
    }
    fn populated_tab(ctx: &egui::Context) -> (RepoTab, tempfile::TempDir) {
        let dir = tempfile::tempdir().expect("temporary tab");
        let mut tab = RepoTab::new(
            dir.path().into(),
            ctx,
            100,
            crate::settings::DiffPrefs::default(),
        );
        let author = canopy_core::Signature {
            name: "Author".into(),
            email: "author@example.com".into(),
            time: FIXTURE_TIME,
            offset_minutes: 0,
        };
        let oid = Oid::from_bytes(&[1; 20]).expect("fixture oid");
        tab.snap = Some(std::sync::Arc::new(canopy_core::RepoSnapshot {
            commits: (0..10)
                .map(|i| canopy_core::CommitSummary {
                    oid: Oid::from_bytes(&[i + 1; 20]).expect("fixture oid"),
                    summary: format!("Commit {i}"),
                    author: author.clone(),
                    parents: Vec::new(),
                })
                .collect(),
            ..Default::default()
        }));
        let file = canopy_core::FileEntry {
            path: "file.rs".into(),
            old_path: None,
            kind: canopy_core::ChangeKind::Added,
            additions: 16,
            deletions: 0,
            lfs: false,
            old_mode: None,
            new_mode: Some(0o100_644),
        };
        tab.selected_commit = Some(oid);
        tab.details = Some(std::sync::Arc::new(canopy_core::CommitDetails {
            oid,
            message: "Selected commit".into(),
            author: author.clone(),
            committer: author,
            parents: Vec::new(),
            files: vec![file.clone()],
            stats_known: true,
        }));
        tab.file = Some(crate::tab::FileSelection {
            source: canopy_core::DiffSource::Commit(oid),
            entry: file,
            conflicted: false,
        });
        tab.diff = Some(std::sync::Arc::new(canopy_core::FileDiff {
            path: "file.rs".into(),
            hunks: vec![canopy_core::Hunk {
                header: "@@ -0,0 +1,16 @@".into(),
                old_start: 0,
                old_lines: 0,
                new_start: 1,
                new_lines: 16,
                lines: (0..16)
                    .map(|i| canopy_core::DiffLine {
                        kind: canopy_core::LineKind::Added,
                        old_no: None,
                        new_no: Some(i + 1),
                        text: format!("contents {i}"),
                    })
                    .collect(),
            }],
            ..Default::default()
        }));
        (tab, dir)
    }

    fn visible_details(ctx: &egui::Context, tab: &mut RepoTab, size: egui::Vec2) -> Vec<String> {
        let mut visible = Vec::new();
        for _ in 0..4 {
            let mut output = ctx.run_ui(
                egui::RawInput {
                    screen_rect: Some(Rect::from_min_size(Pos2::ZERO, size)),
                    ..Default::default()
                },
                |ui| {
                    egui::Panel::top("test-actions")
                        .exact_size(96.0)
                        .show(ui, |_| {});
                    egui::Panel::bottom("test-status")
                        .exact_size(26.0)
                        .show(ui, |_| {});
                    egui::CentralPanel::default()
                        .frame(egui::Frame::new())
                        .show(ui, |ui| {
                            show(ui, tab, &Settings::default(), &mut Vec::new());
                        });
                },
            );
            output.textures_delta.clear();
            visible = output
                .shapes
                .iter()
                .filter_map(|shape| {
                    if let egui::Shape::Text(text) = &shape.shape
                        && shape.clip_rect.contains_rect(text.visual_bounding_rect())
                    {
                        return Some(text.galley.text().to_owned());
                    }
                    None
                })
                .collect();
        }
        visible
    }

    #[test]
    fn truncated_history_can_scroll_to_the_load_more_control() {
        let ctx = egui::Context::default();
        crate::ui::fonts::install(&ctx);
        theme::apply(&ctx, theme::ThemeId::Midnight, theme::Appearance::STILL);
        let (mut tab, _dir) = populated_tab(&ctx);
        std::sync::Arc::make_mut(tab.snap.as_mut().expect("snapshot")).truncated = true;
        let mut output = egui::FullOutput::default();
        for _ in 0..4 {
            output = ctx.run_ui(
                egui::RawInput {
                    screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(960.0, 200.0))),
                    ..Default::default()
                },
                |ui| {
                    egui::CentralPanel::default().show(ui, |ui| {
                        let id = scroll_id(&tab.path);
                        let mut scroll =
                            egui::scroll_area::State::load(&ctx, id).unwrap_or_default();
                        scroll.offset.y = f32::MAX;
                        scroll.store(&ctx, id);
                        table(ui, &mut tab, &Settings::default(), &mut Vec::new());
                    });
                },
            );
            output.textures_delta.clear();
        }
        let control = output.shapes.iter().find(|shape| {
            matches!(&shape.shape, egui::Shape::Text(text) if text.galley.text().contains("Load more commits"))
        }).expect("load-more control at the end of truncated history");
        let egui::Shape::Text(text) = &control.shape else {
            panic!("text control");
        };
        assert!(
            control.clip_rect.contains_rect(text.visual_bounding_rect()),
            "the load-more control must be completely visible: {:?}, clip {:?}",
            text.visual_bounding_rect(),
            control.clip_rect
        );
    }

    #[test]
    fn load_more_snapshot_keeps_the_visible_anchor_and_offscreen_commit() {
        use crate::worker::{Event, Worker};
        use std::sync::Arc;

        const FIRST_PAGE: usize = 80;
        let ctx = crate::ui::kit::testkit::ctx();
        ctx.enable_accesskit();
        let (worker, events, _jobs) = Worker::detached();
        let mut tab = RepoTab::with_worker(
            "history-load-more-fixture".into(),
            FIRST_PAGE,
            crate::settings::DiffPrefs::default(),
            worker,
        );
        let titles: Vec<_> = (0..120)
            .map(|i| format!("History page fixture {i}"))
            .collect();
        let borrowed: Vec<_> = titles.iter().map(String::as_str).collect();
        let mut extended = history_of(&borrowed);
        for (i, commit) in extended.commits.iter_mut().enumerate() {
            let mut bytes = [0; 20];
            bytes[..4].copy_from_slice(&u32::try_from(i + 1).expect("fixture index").to_be_bytes());
            commit.oid = Oid::from_bytes(&bytes).expect("unique fixture oid");
        }
        let mut first = extended.clone();
        first.commits.truncate(FIRST_PAGE);
        first.truncated = true;
        events
            .send(Event::Snapshot(Arc::new(first)))
            .expect("first page");
        tab.poll(&[]);

        let target = &extended.commits[2];
        tab.select_commit(target.oid);
        let details = Arc::new(canopy_core::CommitDetails {
            oid: target.oid,
            message: target.summary.clone(),
            author: target.author.clone(),
            committer: target.author.clone(),
            parents: target.parents.clone(),
            files: Vec::new(),
            stats_known: true,
        });
        events
            .send(Event::Details(Arc::clone(&details)))
            .expect("selected details");
        tab.poll(&[]);

        let frame = |tab: &mut RepoTab, events| {
            let mut out = ctx.run_ui(
                egui::RawInput {
                    screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(1000.0, 400.0))),
                    events,
                    ..Default::default()
                },
                |ui| {
                    egui::CentralPanel::default().show(ui, |ui| {
                        Button::new("Before History").show(ui);
                        table(ui, tab, &Settings::default(), &mut Vec::new());
                    });
                },
            );
            out.textures_delta.clear();
            out
        };
        let focused_name = |out: &egui::FullOutput| {
            let tree = out.platform_output.accesskit_update.as_ref()?;
            tree.nodes
                .iter()
                .find(|(id, _)| *id == tree.focus)?
                .1
                .label()
                .map(str::to_owned)
        };
        let painted_y = |out: &egui::FullOutput, label: &str| {
            out.shapes.iter().find_map(|shape| {
                if let egui::Shape::Text(text) = &shape.shape
                    && text.galley.text() == label
                    && shape.clip_rect.contains_rect(text.visual_bounding_rect())
                {
                    Some(text.pos.y)
                } else {
                    None
                }
            })
        };

        frame(&mut tab, Vec::new());
        for _ in 0..2 {
            frame(&mut tab, crate::ui::kit::testkit::key(egui::Key::Tab));
        }
        let initial = frame(&mut tab, Vec::new());
        assert!(focused_name(&initial).is_some_and(|n| n.contains(&target.summary)));
        let id = scroll_id(&tab.path);
        let read_scroll = || egui::scroll_area::State::load(&ctx, id).expect("History scrolling");
        let mut scroll = read_scroll();
        scroll.offset.y = f32::MAX;
        scroll.store(&ctx, id);
        frame(&mut tab, Vec::new());
        let before = frame(&mut tab, Vec::new());
        let proxy = egui::Id::new(("history-focus", &tab.path)).with("offscreen");
        assert!(
            ctx.memory(|m| m.has_focus(proxy)),
            "selected commit is offscreen"
        );
        assert!(painted_y(&before, &target.summary).is_none());
        assert!(
            painted_y(&before, "Load more commits").is_some(),
            "first page is truncated"
        );
        let offset = read_scroll().offset.y;
        let anchor = &extended.commits[FIRST_PAGE - 2].summary;
        let anchor_y = painted_y(&before, anchor).expect("unrelated anchor visible");
        let generation = tab.generation;
        let selected = target.oid;
        let anchor = anchor.clone();
        let next_title = extended.commits[FIRST_PAGE].summary.clone();
        let count = extended.commits.len();
        events
            .send(Event::Snapshot(Arc::new(extended)))
            .expect("older page appended");
        tab.poll(&[]);
        assert_eq!(tab.generation, generation + 1);
        assert!(
            tab.snap
                .as_ref()
                .is_some_and(|s| !s.truncated && s.commits.len() == count)
        );

        for _ in 0..2 {
            let after = frame(&mut tab, Vec::new());
            assert_eq!(tab.selected_commit, Some(selected));
            assert!(
                tab.details
                    .as_ref()
                    .is_some_and(|d| Arc::ptr_eq(d, &details))
            );
            assert!(ctx.memory(|m| m.has_focus(proxy)));
            assert!(focused_name(&after).is_some_and(|n| n.contains(&details.message)));
            assert!(
                (read_scroll().offset.y - offset).abs() < 0.1,
                "the viewport must not jump"
            );
            assert_eq!(
                painted_y(&after, &anchor),
                Some(anchor_y),
                "the visible row stays put"
            );
            assert!(
                painted_y(&after, &next_title).is_some(),
                "an older commit replaces the former placeholder"
            );
            assert!(
                painted_y(&after, "Load more commits").is_none(),
                "the final page has no load control"
            );
        }
    }

    #[test]
    fn growing_the_window_restores_readable_author_files_and_diff() {
        let ctx = egui::Context::default();
        crate::ui::fonts::install(&ctx);
        theme::apply(&ctx, theme::ThemeId::Midnight, theme::Appearance::STILL);
        let (mut tab, _dir) = populated_tab(&ctx);
        visible_details(&ctx, &mut tab, vec2(562.5, 350.0));
        let visible = visible_details(&ctx, &mut tab, vec2(1440.0, 900.0));
        assert!(
            !visible.iter().any(|text| text.contains("widget ID")),
            "no widget may share an id within a frame: {visible:?}"
        );
        assert!(
            visible.iter().any(|text| text == "Author"),
            "author must be readable: {visible:?}"
        );
        assert!(
            visible
                .iter()
                .any(|text| text.eq_ignore_ascii_case("1 file changed")),
            "changed files must be readable: {visible:?}"
        );
        assert!(
            visible
                .iter()
                .filter(|text| text.starts_with("contents "))
                .count()
                >= 5,
            "a useful amount of the diff must be readable: {visible:?}"
        );
    }

    #[test]
    fn compact_details_show_the_author_and_a_useful_diff() {
        let ctx = egui::Context::default();
        crate::ui::fonts::install(&ctx);
        theme::apply(&ctx, theme::ThemeId::Midnight, theme::Appearance::STILL);
        let (mut tab, _dir) = populated_tab(&ctx);
        for (size, lines) in [(vec2(562.5, 350.0), 5), (vec2(450.0, 280.0), 1)] {
            let visible = visible_details(&ctx, &mut tab, size);
            assert!(
                visible.iter().any(|text| text == "Author"),
                "author must be readable at {size:?}: {visible:?}"
            );
            assert!(
                visible
                    .iter()
                    .filter(|text| text.starts_with("contents "))
                    .count()
                    >= lines,
                "a useful amount of the diff must be readable at {size:?}: {visible:?}"
            );
        }
    }
    #[test]
    fn short_details_keep_unselected_changed_files_visible() {
        let ctx = egui::Context::default();
        crate::ui::fonts::install(&ctx);
        theme::apply(&ctx, theme::ThemeId::Midnight, theme::Appearance::STILL);
        let (mut tab, _dir) = populated_tab(&ctx);
        let mut details = (**tab.details.as_ref().expect("fixture details")).clone();
        let mut other = details.files[0].clone();
        other.path = "other.rs".into();
        details.files.push(other);
        tab.details = Some(std::sync::Arc::new(details));
        for size in [vec2(562.5, 350.0), vec2(960.0, 600.0)] {
            let visible = visible_details(&ctx, &mut tab, size);
            assert!(
                visible.iter().any(|text| text == "other.rs"),
                "the unselected changed-file row must be fully visible at {size:?}: {visible:?}"
            );
        }
    }

    /// H17: at 1440x900 a commit with several files shows its author, SHA and date beside the two
    /// file rows, in every density and style: the pane sizes itself for both. Nothing is said
    /// twice: no "Commit information" block repeating the email and date.
    #[test]
    fn commit_details_show_beside_two_files_at_the_natural_pane_height() {
        for style in [theme::Style::Standard, theme::Style::Deeper] {
            for density in [theme::Density::Comfortable, theme::Density::Dense] {
                let ctx = egui::Context::default();
                crate::ui::fonts::install(&ctx);
                theme::apply(
                    &ctx,
                    theme::ThemeId::Midnight,
                    theme::Appearance {
                        style,
                        density,
                        ..theme::Appearance::STILL
                    },
                );
                let (mut tab, _dir) = populated_tab(&ctx);
                let mut details = (**tab.details.as_ref().expect("fixture details")).clone();
                let mut other = details.files[0].clone();
                other.path = "other.rs".into();
                details.files.push(other);
                tab.details = Some(std::sync::Arc::new(details));
                let mut diff = (**tab.diff.as_ref().expect("fixture diff")).clone();
                diff.hunks[0].lines.truncate(7);
                tab.diff = Some(std::sync::Arc::new(diff));
                let visible = visible_details(&ctx, &mut tab, vec2(1440.0, 900.0));
                let date = widgets::absolute_date(FIXTURE_TIME);
                assert!(!date.is_empty(), "the fixture time formats as a date");
                for text in ["Author", "0101010", date.as_str(), "file.rs", "other.rs"] {
                    assert!(
                        visible.iter().any(|t| t == text),
                        "{style:?} {density:?}: {text} must show whole: {visible:?}"
                    );
                }
                for text in ["Commit information", "author@example.com"] {
                    assert!(
                        visible.iter().all(|t| t != text),
                        "{style:?} {density:?}: {text} is not repeated: {visible:?}"
                    );
                }
            }
        }
    }

    #[test]
    fn filtering_returns_from_full_details_and_focuses_the_filter() {
        for size in [vec2(450.0, 280.0), vec2(562.5, 350.0), vec2(1440.0, 900.0)] {
            let ctx = egui::Context::default();
            crate::ui::fonts::install(&ctx);
            theme::apply(&ctx, theme::ThemeId::Midnight, theme::Appearance::STILL);
            let (mut tab, _dir) = populated_tab(&ctx);
            tab.history_layout.expanded = true;
            visible_details(&ctx, &mut tab, size);
            tab.filter_history(&ctx);
            visible_details(&ctx, &mut tab, size);
            assert_eq!(
                ctx.memory(egui::Memory::focused),
                filter_field(&ctx),
                "the filter command must restore and focus the list at {size:?}"
            );
        }
    }

    #[test]
    fn history_search_stays_hidden_until_invoked_and_has_no_commit_count() {
        let ctx = egui::Context::default();
        crate::ui::fonts::install(&ctx);
        theme::apply(&ctx, theme::ThemeId::Midnight, theme::Appearance::STILL);
        let (mut tab, _dir) = populated_tab(&ctx);
        tab.history_layout.show_list();
        let visible = visible_details(&ctx, &mut tab, vec2(1440.0, 900.0));
        assert!(
            visible
                .iter()
                .all(|text| !text.contains("Search by message")),
            "the search box must be hidden initially: {visible:?}"
        );
        assert!(
            visible.iter().all(|text| text != "10 commits"),
            "the total commit count must not take header space: {visible:?}"
        );
    }

    #[test]
    fn filter_shortcut_toggles_search_and_clears_its_query_on_close() {
        let ctx = egui::Context::default();
        crate::ui::fonts::install(&ctx);
        theme::apply(&ctx, theme::ThemeId::Midnight, theme::Appearance::STILL);
        let (mut tab, _dir) = populated_tab(&ctx);
        tab.filter_history(&ctx);
        let open = visible_details(&ctx, &mut tab, vec2(1440.0, 900.0));
        assert!(
            open.iter().any(|text| text.contains("Search by message")),
            "the shortcut must reveal the search field: {open:?}"
        );
        assert_eq!(ctx.memory(egui::Memory::focused), filter_field(&ctx));
        tab.filter = "Commit 3".into();
        tab.filter_history(&ctx);
        let closed = visible_details(&ctx, &mut tab, vec2(1440.0, 900.0));
        assert!(
            closed
                .iter()
                .all(|text| !text.contains("Search by message")),
            "the second shortcut must hide the search field: {closed:?}"
        );
        assert!(
            tab.filter.is_empty(),
            "closing search must restore all rows"
        );
        assert_ne!(
            ctx.memory(egui::Memory::focused),
            filter_field(&ctx),
            "closing search must return keyboard focus to History"
        );
    }

    /// Types `query` into the open search, as the field does, and draws History.
    fn search(ctx: &egui::Context, tab: &mut RepoTab, query: &str) -> Vec<String> {
        query.clone_into(&mut tab.filter);
        visible_details(ctx, tab, vec2(1440.0, 900.0))
    }

    fn searching(commits: u8) -> (egui::Context, RepoTab, tempfile::TempDir) {
        let ctx = egui::Context::default();
        crate::ui::fonts::install(&ctx);
        theme::apply(&ctx, theme::ThemeId::Midnight, theme::Appearance::STILL);
        let (mut tab, dir) = populated_tab(&ctx);
        let snap = std::sync::Arc::make_mut(tab.snap.as_mut().expect("snapshot"));
        let author = snap.commits[0].author.clone();
        snap.commits = (0..commits)
            .map(|i| canopy_core::CommitSummary {
                oid: Oid::from_bytes(&[i + 1; 20]).expect("fixture oid"),
                summary: format!("Commit {i}"),
                author: author.clone(),
                parents: Vec::new(),
            })
            .collect();
        tab.commit_limit = usize::from(commits);
        visible_details(&ctx, &mut tab, vec2(1440.0, 900.0));
        tab.filter_history(&ctx);
        visible_details(&ctx, &mut tab, vec2(1440.0, 900.0));
        (ctx, tab, dir)
    }

    /// A search with no result left the table blank over the details of a commit that is not a
    /// result: one state replaces both, and says how to get out of it.
    #[test]
    fn a_search_with_no_match_replaces_the_table_and_the_details() {
        for size in [vec2(1440.0, 900.0), vec2(900.0, 560.0), vec2(562.5, 350.0)] {
            let (ctx, mut tab, _dir) = searching(10);
            tab.filter = "zxxyzz".into();
            let visible = visible_details(&ctx, &mut tab, size);
            let says = |text: &str| visible.iter().any(|t| t == text);
            assert!(
                says("No commits match “zxxyzz”"),
                "at {size:?}: {visible:?}"
            );
            assert!(says("Clear search"), "at {size:?}: {visible:?}");
            for gone in ["DESCRIPTION", "Commit 0", "Selected commit", "file.rs"] {
                assert!(!says(gone), "{gone} still shows at {size:?}: {visible:?}");
            }
            assert_eq!(
                ctx.memory(egui::Memory::focused),
                filter_field(&ctx),
                "the search keeps the focus at {size:?}"
            );
        }
    }

    /// Only loaded commits are searched, and loading more is not an answer yet.
    #[test]
    fn a_search_still_reading_commits_is_not_called_empty() {
        let (ctx, mut tab, _dir) = searching(10);
        std::sync::Arc::make_mut(tab.snap.as_mut().expect("snapshot")).truncated = true;
        let done = search(&ctx, &mut tab, "zxxyzz");
        assert!(
            done.iter().any(|t| t == "Load more commits"),
            "the search covers loaded commits only: {done:?}"
        );
        tab.commit_limit += 10;
        let running = visible_details(&ctx, &mut tab, vec2(1440.0, 900.0));
        assert!(
            running.iter().all(|t| !t.starts_with("No commits match")),
            "{running:?}"
        );
        assert!(
            running.iter().any(|t| t == "Searching more commits…"),
            "{running:?}"
        );
    }

    /// Clearing a search gives back the commit, its file and the place in the list.
    #[test]
    fn clearing_a_search_returns_to_the_commit_and_the_place_in_the_list() {
        let (ctx, mut tab, _dir) = searching(200);
        let picked = tab.snap.as_ref().expect("snapshot").commits[90].oid;
        let file = tab.file.clone();
        tab.selected_commit = Some(picked);
        let id = scroll_id(&tab.path);
        let mut state = egui::scroll_area::State::load(&ctx, id).expect("scrolled list");
        state.offset.y = 85.0 * RowKind::History.height() + 5.0;
        let place = state.offset.y;
        state.store(&ctx, id);
        let size = vec2(1440.0, 900.0);
        visible_details(&ctx, &mut tab, size);
        for queries in [&["zxxyzz"][..], &["Commit 1"], &["C", "Commit 7", "none"]] {
            for query in queries {
                search(&ctx, &mut tab, query);
            }
            search(&ctx, &mut tab, "");
            assert_eq!(tab.selected_commit, Some(picked), "after {queries:?}");
            assert_eq!(tab.file, file, "after {queries:?}");
            let now = egui::scroll_area::State::load(&ctx, id).expect("scrolled list");
            assert!(
                (now.offset.y - place).abs() < 1.0,
                "the list moved from {place} to {} after {queries:?}",
                now.offset.y
            );
        }
        // A result the user chose is why they searched: it stays, in view.
        search(&ctx, &mut tab, "Commit 15");
        tab.move_commit(1);
        let chosen = tab.selected_commit;
        assert_eq!(
            chosen,
            Some(tab.snap.as_ref().expect("snapshot").commits[150].oid)
        );
        let visible = search(&ctx, &mut tab, "");
        assert_eq!(tab.selected_commit, chosen);
        assert!(visible.iter().any(|t| t == "Commit 150"), "{visible:?}");
    }

    /// The details under a search belong to one of its results.
    #[test]
    fn a_search_selects_its_first_result_and_counts_them() {
        let (ctx, mut tab, _dir) = searching(29);
        let oid = |tab: &RepoTab, i: usize| tab.snap.as_ref().map(|s| s.commits[i].oid);
        let visible = search(&ctx, &mut tab, "commit 2");
        assert_eq!(tab.selected_commit, oid(&tab, 2));
        assert!(
            visible.iter().any(|t| t == "10 of 29 commits"),
            "{visible:?}"
        );
        // A result picked by hand stays while it still matches.
        tab.move_commit(3);
        assert_eq!(tab.selected_commit, oid(&tab, 22));
        search(&ctx, &mut tab, "commit 22");
        assert_eq!(tab.selected_commit, oid(&tab, 22));
        search(&ctx, &mut tab, "commit 7");
        assert_eq!(tab.selected_commit, oid(&tab, 7));
        // The same words again, after a clear, search again.
        search(&ctx, &mut tab, "");
        let again = search(&ctx, &mut tab, "commit 7");
        assert!(again.iter().any(|t| t == "1 of 29 commits"), "{again:?}");
        // A refresh does not take the selection back to the first result.
        search(&ctx, &mut tab, "commit 2");
        tab.move_commit(3);
        tab.filter_for = "\u{0}".into();
        visible_details(&ctx, &mut tab, vec2(1440.0, 900.0));
        assert_eq!(tab.selected_commit, oid(&tab, 22));
    }

    /// A search over 29 commits for "commit 2" from a selection of commit 10.
    fn searching_from_ten() -> (egui::Context, RepoTab, tempfile::TempDir) {
        let (ctx, mut tab, dir) = searching(29);
        tab.selected_commit = Some(commit_id(&tab, 10));
        visible_details(&ctx, &mut tab, vec2(1440.0, 900.0));
        search(&ctx, &mut tab, "commit 2");
        assert_eq!(tab.selected_commit, Some(commit_id(&tab, 2)));
        (ctx, tab, dir)
    }

    fn commit_id(tab: &RepoTab, index: usize) -> Oid {
        tab.snap.as_ref().expect("snapshot").commits[index].oid
    }

    /// A branch, a tag or a file's version asked for during a search is where the user goes, also
    /// when the search had selected that commit by itself.
    #[test]
    fn going_to_a_commit_during_a_search_stays_there() {
        for by_file in [false, true] {
            let (ctx, mut tab, _dir) = searching_from_ten();
            let two = commit_id(&tab, 2);
            if by_file {
                let commit = tab.snap.as_ref().expect("snapshot").commits[2].clone();
                tab.show_file_version(&canopy_core::FileHistoryEntry {
                    oid: two,
                    summary: commit.summary,
                    author: commit.author.name,
                    time: commit.author.time,
                    path: "older.rs".into(),
                    old_path: None,
                    kind: None,
                });
            } else {
                tab.reveal_commit(two);
            }
            visible_details(&ctx, &mut tab, vec2(1440.0, 900.0));
            assert_eq!(tab.selected_commit, Some(two), "by file: {by_file}");
            if by_file {
                let path = tab.file.as_ref().map(|file| file.entry.path.as_str());
                assert_eq!(path, Some("older.rs"));
            }
        }
    }

    /// The first result can come with the commits loaded after the search began.
    #[test]
    fn results_that_arrive_with_more_commits_are_selected() {
        let (ctx, mut tab, _dir) = searching(10);
        std::sync::Arc::make_mut(tab.snap.as_mut().expect("snapshot")).truncated = true;
        search(&ctx, &mut tab, "commit 25");
        let snap = std::sync::Arc::make_mut(tab.snap.as_mut().expect("snapshot"));
        let author = snap.commits[0].author.clone();
        snap.commits
            .extend((10..30).map(|i| canopy_core::CommitSummary {
                oid: Oid::from_bytes(&[i + 1; 20]).expect("fixture oid"),
                summary: format!("Commit {i}"),
                author: author.clone(),
                parents: Vec::new(),
            }));
        tab.commit_limit = 30;
        tab.filter_for = "\u{0}".into();
        let visible = visible_details(&ctx, &mut tab, vec2(1440.0, 900.0));
        assert!(
            visible.iter().any(|t| t == "1 of 30 loaded commits"),
            "{visible:?}"
        );
        assert_eq!(tab.selected_commit, Some(commit_id(&tab, 25)));
        search(&ctx, &mut tab, "");
        assert_eq!(tab.selected_commit, Some(commit_id(&tab, 0)));
    }

    /// A rebase or an amend takes the selected result away: the next one is selected, and the
    /// place from before the search is still there to go back to.
    #[test]
    fn a_result_rebased_away_does_not_lose_the_place() {
        for all in [false, true] {
            let (ctx, mut tab, _dir) = searching_from_ten();
            let from = commit_id(&tab, 10);
            let mut snap = (**tab.snap.as_ref().expect("snapshot")).clone();
            if all {
                for commit in &mut snap.commits {
                    commit.summary = "Reworded".into();
                }
            }
            snap.commits.remove(2);
            snap.head.oid = Some(snap.commits[0].oid);
            // As the snapshot arrives, and once more as the next refresh does.
            for _ in 0..2 {
                tab.take_snapshot(snap.clone());
                visible_details(&ctx, &mut tab, vec2(1440.0, 900.0));
            }
            if !all {
                assert_eq!(tab.selected_commit, Some(commit_id(&tab, 19)), "Commit 20");
            }
            search(&ctx, &mut tab, "");
            assert_eq!(tab.selected_commit, Some(from), "every result gone: {all}");
        }
        // With both gone, the checked-out commit is shown, as when a repository opens.
        let (ctx, mut tab, _dir) = searching_from_ten();
        let mut snap = (**tab.snap.as_ref().expect("snapshot")).clone();
        snap.commits.truncate(2);
        snap.head.oid = Some(snap.commits[1].oid);
        tab.take_snapshot(snap);
        visible_details(&ctx, &mut tab, vec2(1440.0, 900.0));
        search(&ctx, &mut tab, "");
        assert_eq!(tab.selected_commit, Some(commit_id(&tab, 1)));
    }

    /// Opening one of its files, or its details, is choosing the result the search selected.
    #[test]
    fn working_in_a_result_is_choosing_it() {
        for by_file in [true, false] {
            let (ctx, mut tab, _dir) = searching_from_ten();
            let two = commit_id(&tab, 2);
            if by_file {
                let mut other = searching(3).1.file.expect("a file");
                other.source = canopy_core::DiffSource::Commit(two);
                other.entry.path = "other.rs".into();
                tab.select_file(other);
            } else {
                tab.toggle_expanded_details();
                tab.toggle_expanded_details();
            }
            search(&ctx, &mut tab, "");
            assert_eq!(tab.selected_commit, Some(two), "by file: {by_file}");
        }
    }

    /// Results from the loaded commits only: the older ones can be searched too.
    #[test]
    fn a_search_with_results_can_load_more_commits() {
        let (ctx, mut tab, _dir) = searching(29);
        let all = search(&ctx, &mut tab, "commit 2");
        assert!(all.iter().all(|t| t != "Load more commits"), "{all:?}");
        std::sync::Arc::make_mut(tab.snap.as_mut().expect("snapshot")).truncated = true;
        let some = visible_details(&ctx, &mut tab, vec2(1440.0, 900.0));
        assert!(some.iter().any(|t| t == "Load more commits"), "{some:?}");
        assert!(some.iter().any(|t| t == "Commit 28"), "{some:?}");
    }

    /// When reading more commits fails, the button that asked for them works again, with a search
    /// or without, and nothing is still said to be on its way.
    #[test]
    fn loading_more_commits_can_be_tried_again_after_a_failure() {
        use crate::ui::kit::testkit;

        for words in ["", "commit 2", "zxxyzz"] {
            for by_operation in [false, true] {
                let (ctx, mut tab, _dir) = searching(10);
                std::sync::Arc::make_mut(tab.snap.as_mut().expect("snapshot")).truncated = true;
                search(&ctx, &mut tab, words);
                tab.load_more_commits(100);
                visible_details(&ctx, &mut tab, vec2(1440.0, 900.0));
                assert!(search::reading_more(&tab));
                // The repository could not be opened: an operation in the same batch carries the
                // error for both.
                tab.take_event(if by_operation {
                    crate::worker::Event::OpFinished {
                        label: "Fetch".into(),
                        kind: crate::worker::OpKind::Fetch,
                        announce: true,
                        result: Err("object not found".into()),
                    }
                } else {
                    crate::worker::Event::Failed("object not found".into())
                });
                let mut asked = 0;
                let mut button = None;
                for step in 0..4 {
                    let events = match (step, button) {
                        (2, Some(at)) => testkit::press(at),
                        (3, Some(at)) => testkit::release(at),
                        _ => Vec::new(),
                    };
                    let mut actions = Vec::new();
                    let mut out = ctx.run_ui(
                        egui::RawInput {
                            screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(1440.0, 900.0))),
                            events,
                            ..Default::default()
                        },
                        |ui| {
                            show(ui, &mut tab, &Settings::default(), &mut actions);
                        },
                    );
                    out.textures_delta.clear();
                    let at = |what: &str| {
                        out.shapes.iter().find_map(|c| match &c.shape {
                            egui::Shape::Text(t) if t.galley.text() == what => {
                                Some(t.visual_bounding_rect().center())
                            }
                            _ => None,
                        })
                    };
                    assert!(at("Searching more commits…").is_none(), "{words:?}");
                    button = at("Load more commits");
                    asked += actions
                        .iter()
                        .filter(|a| matches!(a, Action::LoadMore))
                        .count();
                }
                assert_eq!(asked, 1, "{words:?}, by an operation: {by_operation}");
                // It asks for the same commits again, not for a page after them.
                tab.load_more_commits(100);
                assert_eq!(tab.commit_limit, 110);
                assert!(search::reading_more(&tab));
            }
        }
    }

    /// Scrolling to the end asks for the next page once; a search and a failed read wait for the
    /// button.
    #[test]
    fn the_end_of_the_list_asks_for_the_next_page() {
        let asked = |tab: &mut RepoTab, ctx: &egui::Context| {
            let mut asked = 0;
            for _ in 0..3 {
                let mut actions = Vec::new();
                let input = egui::RawInput {
                    screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(1440.0, 900.0))),
                    ..Default::default()
                };
                let mut out = ctx.run_ui(input, |ui| {
                    show(ui, tab, &Settings::default(), &mut actions);
                });
                out.textures_delta.clear();
                for _ in actions.iter().filter(|a| matches!(a, Action::LoadMore)) {
                    asked += 1;
                    tab.load_more_commits(100);
                }
            }
            asked
        };
        for (truncated, failed, words, wanted) in [
            (true, false, "", 1),
            (false, false, "", 0),
            (true, true, "", 0),
            (true, false, "commit", 0),
        ] {
            let (ctx, mut tab, _dir) = searching(10);
            std::sync::Arc::make_mut(tab.snap.as_mut().expect("snapshot")).truncated = truncated;
            if words.is_empty() {
                tab.close_history_filter(&ctx);
            } else {
                search(&ctx, &mut tab, words);
            }
            tab.read_failed = failed;
            assert_eq!(
                asked(&mut tab, &ctx),
                wanted,
                "more {truncated}, failed {failed}, search {words:?}"
            );
        }
    }

    /// An operation that fails while everything asked for is loaded holds no page back.
    #[test]
    fn a_failed_operation_does_not_hold_back_the_next_page() {
        let (_ctx, mut tab, _dir) = searching(10);
        std::sync::Arc::make_mut(tab.snap.as_mut().expect("snapshot")).truncated = true;
        tab.take_event(crate::worker::Event::OpFinished {
            label: "Push".into(),
            kind: crate::worker::OpKind::Push,
            announce: true,
            result: Err("rejected".into()),
        });
        tab.load_more_commits(100);
        assert_eq!(tab.commit_limit, 110);
    }

    /// A commit is what the user turned to since the search began: the search ends there, whether
    /// History was drawn before the new commit arrived or after.
    #[test]
    fn a_search_ends_on_a_commit_made_meanwhile() {
        for drawn_before in [false, true] {
            let (ctx, mut tab, _dir) = searching_from_ten();
            tab.take_event(crate::worker::Event::OpFinished {
                label: "Commit".into(),
                kind: crate::worker::OpKind::Commit,
                announce: false,
                result: Ok(String::new()),
            });
            if drawn_before {
                visible_details(&ctx, &mut tab, vec2(1440.0, 900.0));
            }
            let mut snap = (**tab.snap.as_ref().expect("snapshot")).clone();
            let mut made = snap.commits[0].clone();
            made.oid = Oid::from_bytes(&[200; 20]).expect("fixture oid");
            made.summary = "Brand new".into();
            snap.head.oid = Some(made.oid);
            snap.commits.insert(0, made);
            let head = snap.head.oid;
            tab.take_snapshot(snap);
            visible_details(&ctx, &mut tab, vec2(1440.0, 900.0));
            let visible = search(&ctx, &mut tab, "");
            assert_eq!(tab.selected_commit, head, "drawn before: {drawn_before}");
            assert!(visible.iter().any(|t| t == "Brand new"), "{visible:?}");
        }
    }

    /// Moving through the results is choosing the one it ends on, the first one too.
    #[test]
    fn moving_back_to_the_first_result_is_choosing_it() {
        let (ctx, mut tab, _dir) = searching_from_ten();
        tab.move_commit(1);
        tab.move_commit(-1);
        search(&ctx, &mut tab, "");
        assert_eq!(tab.selected_commit, Some(commit_id(&tab, 2)));
    }

    /// Two crosses stood 38 points apart, one to clear and one to close.
    #[test]
    fn the_search_shows_one_cross() {
        let (ctx, mut tab, _dir) = searching(29);
        let visible = search(&ctx, &mut tab, "commit 2");
        let crosses = visible.iter().filter(|t| t.as_str() == icon::X).count();
        assert_eq!(crosses, 1, "{visible:?}");
        assert!(visible.iter().any(|t| t == "Close search"), "{visible:?}");
    }

    #[test]
    fn search_returns_from_hidden_details_without_losing_the_query() {
        for (size, expanded, compact) in [
            (vec2(1440.0, 900.0), true, false),
            (vec2(562.5, 350.0), false, true),
            (vec2(450.0, 280.0), false, true),
        ] {
            let ctx = egui::Context::default();
            crate::ui::fonts::install(&ctx);
            theme::apply(&ctx, theme::ThemeId::Midnight, theme::Appearance::STILL);
            let (mut tab, _dir) = populated_tab(&ctx);
            tab.filter_history(&ctx);
            tab.filter = "fix".into();
            tab.history_layout.expanded = expanded;
            tab.history_layout.compact = compact;
            tab.history_layout.compact_details = compact;
            tab.filter_history(&ctx);
            assert!(tab.history_filter_open, "search must reopen at {size:?}");
            assert_eq!(tab.filter, "fix", "the query must survive at {size:?}");
            let visible = visible_details(&ctx, &mut tab, size);
            assert!(visible.iter().any(|text| text == "fix"), "{visible:?}");
            assert_eq!(ctx.memory(egui::Memory::focused), filter_field(&ctx));
        }
    }

    #[test]
    fn opening_search_keeps_the_split_details_at_minimum_window_height() {
        let ctx = egui::Context::default();
        crate::ui::fonts::install(&ctx);
        theme::apply(&ctx, theme::ThemeId::Midnight, theme::Appearance::STILL);
        let (mut tab, _dir) = populated_tab(&ctx);
        tab.history_layout.show_list();
        tab.filter_history(&ctx);
        let visible = visible_details(&ctx, &mut tab, vec2(900.0, 560.0));
        assert!(
            !tab.history_layout.compact,
            "opening search must not replace the split with a mode switch: {visible:?}"
        );
        assert!(visible.iter().any(|text| text == "file.rs"), "{visible:?}");
        assert!(visible.iter().any(|text| text == "Commit 0"), "{visible:?}");
    }

    #[test]
    fn a_short_diff_loaded_later_updates_the_automatic_inspector_height() {
        let ctx = egui::Context::default();
        crate::ui::fonts::install(&ctx);
        theme::apply(&ctx, theme::ThemeId::Midnight, theme::Appearance::STILL);
        let (mut tab, _dir) = populated_tab(&ctx);
        let mut diff = (**tab.diff.as_ref().expect("fixture diff")).clone();
        diff.hunks[0].lines.truncate(7);
        tab.diff = None;
        let size = vec2(2560.0, 1440.0);
        visible_details(&ctx, &mut tab, size);
        tab.diff = Some(std::sync::Arc::new(diff));
        visible_details(&ctx, &mut tab, size);
        let panel = egui::containers::panel::PanelState::load(&ctx, egui::Id::new("details"))
            .expect("rendered inspector");
        assert!(
            panel.size().y <= 320.0,
            "a loaded short diff must reclaim the automatic empty pane space: {:?}",
            panel.size()
        );
    }

    /// Walking through commits of a few lines more or less keeps the divider where it is; one
    /// with a much longer diff moves it.
    #[test]
    fn the_divider_holds_still_for_diffs_of_similar_length() {
        let ctx = egui::Context::default();
        crate::ui::fonts::install(&ctx);
        theme::apply(&ctx, theme::ThemeId::Midnight, theme::Appearance::STILL);
        let (mut tab, _dir) = populated_tab(&ctx);
        let long = std::sync::Arc::clone(tab.diff.as_ref().expect("fixture diff"));
        let size = vec2(2560.0, 1440.0);
        let mut top_with = |lines: usize| {
            let mut diff = (*long).clone();
            diff.hunks[0].lines.truncate(lines);
            tab.diff = Some(std::sync::Arc::new(diff));
            (0..4)
                .map(|_| details_top(&ctx, &mut tab, size))
                .last()
                .unwrap_or(f32::NAN)
        };
        let resting = top_with(8);
        for lines in [10, 7, 9, 8] {
            let now = top_with(lines);
            assert!(
                (now - resting).abs() < 0.1,
                "{lines} lines: {resting} -> {now}"
            );
        }
    }

    /// The top of the details pane after one frame of History at `size`.
    fn details_top(ctx: &egui::Context, tab: &mut RepoTab, size: egui::Vec2) -> f32 {
        let mut output = ctx.run_ui(
            egui::RawInput {
                screen_rect: Some(Rect::from_min_size(Pos2::ZERO, size)),
                ..Default::default()
            },
            |ui| {
                egui::Panel::top("test-actions")
                    .exact_size(96.0)
                    .show(ui, |_| {});
                egui::Panel::bottom("test-status")
                    .exact_size(26.0)
                    .show(ui, |_| {});
                egui::CentralPanel::default()
                    .frame(egui::Frame::new())
                    .show(ui, |ui| {
                        show(ui, tab, &Settings::default(), &mut Vec::new());
                    });
            },
        );
        output.textures_delta.clear();
        egui::containers::panel::PanelState::load(ctx, egui::Id::new("details"))
            .map_or(f32::NAN, |state| state.outer_rect.top())
    }

    /// One frame of the history view below an action bar and over a status bar, at `time` with
    /// `events`: the split handle it returned, the details panel's height afterwards and where the
    /// handle was laid out (y).
    fn split_frame(
        ctx: &egui::Context,
        tab: &mut RepoTab,
        time: f64,
        events: Vec<egui::Event>,
    ) -> (Option<egui::Id>, f32, f32) {
        let mut handle = None;
        let mut seam = f32::NAN;
        let mut output = ctx.run_ui(
            egui::RawInput {
                screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(1440.0, 900.0))),
                time: Some(time),
                events,
                ..Default::default()
            },
            |ui| {
                egui::Panel::top("test-actions")
                    .exact_size(96.0)
                    .show(ui, |_| {});
                egui::CentralPanel::default()
                    .frame(egui::Frame::new())
                    .show(ui, |ui| {
                        handle = show(ui, tab, &Settings::default(), &mut Vec::new());
                        if let Some(r) = handle.and_then(|h| ui.ctx().read_response(h)) {
                            seam = r.rect.center().y;
                        }
                    });
            },
        );
        output.textures_delta.clear();
        let height = egui::containers::panel::PanelState::load(ctx, egui::Id::new("details"))
            .map_or(f32::NAN, |state| state.size().y);
        (handle, height, seam)
    }

    /// KP-F7: the details are resized with the kit's split handle. It sits on their top edge
    /// (where Deeper's two cards meet), moves from the keyboard, keeps the height it was given in
    /// the panel's persisted state, and a double click returns it to the height fitted to the
    /// diff.
    #[test]
    fn the_details_split_handle_resizes_from_the_keyboard_and_resets_on_double_click() {
        let ctx = egui::Context::default();
        crate::ui::fonts::install(&ctx);
        theme::apply(&ctx, theme::ThemeId::Midnight, theme::Appearance::STILL);
        let (mut tab, _dir) = populated_tab(&ctx);
        let mut t = 0.0;
        let mut step = |events: Vec<egui::Event>, tab: &mut RepoTab| {
            t += 0.05;
            split_frame(&ctx, tab, t, events)
        };
        let (mut handle, mut fitted, mut seam) = (None, f32::NAN, f32::NAN);
        for _ in 0..4 {
            (handle, fitted, seam) = step(Vec::new(), &mut tab);
        }
        let handle = handle.expect("the details sit below the table with a handle");
        let top = egui::containers::panel::PanelState::load(&ctx, egui::Id::new("details"))
            .expect("details")
            .outer_rect
            .top();
        assert!(
            (seam - top).abs() < 1.0,
            "handle at {seam}, details top {top}"
        );
        let at = ctx.read_response(handle).expect("shown").rect.center();

        ctx.memory_mut(|m| m.request_focus(handle));
        let up = |modifiers| {
            vec![egui::Event::Key {
                key: egui::Key::ArrowUp,
                physical_key: None,
                pressed: true,
                repeat: false,
                modifiers,
            }]
        };
        let (_, grown, _) = step(up(egui::Modifiers::NONE), &mut tab);
        assert!(
            (grown - (fitted + split::KEY_STEP)).abs() < 1.0,
            "up grows the details below the seam: {fitted} -> {grown}"
        );
        let (_, kept, _) = step(Vec::new(), &mut tab);
        assert!((kept - grown).abs() < 1.0, "the new height holds: {kept}");

        let click = |pressed| egui::Event::PointerButton {
            pos: at,
            button: egui::PointerButton::Primary,
            pressed,
            modifiers: egui::Modifiers::NONE,
        };
        step(vec![egui::Event::PointerMoved(at)], &mut tab);
        for pressed in [true, false, true, false] {
            step(vec![click(pressed)], &mut tab);
        }
        let (_, reset, _) = step(Vec::new(), &mut tab);
        assert!(
            (reset - fitted).abs() < 1.0,
            "a double click returns to the fitted height: {reset}, fitted {fitted}"
        );

        // A drag: once it has started (the pointer moved past the click distance), the details
        // follow the pointer in the frame it moves, not one behind.
        step(vec![click(true)], &mut tab);
        let mut y = at.y - 8.0;
        step(vec![egui::Event::PointerMoved(pos2(at.x, y))], &mut tab);
        for _ in 0..3 {
            y -= 20.0;
            let (_, height, seam) = step(vec![egui::Event::PointerMoved(pos2(at.x, y))], &mut tab);
            assert!(
                (height - (fitted + at.y - y)).abs() < 1.0,
                "dragged to {y}: {height}, fitted {fitted}"
            );
            assert!(
                (seam - y).abs() < 1.0,
                "the details were laid out at the pointer: seam {seam}, pointer {y}"
            );
        }
        step(
            vec![egui::Event::PointerButton {
                pos: pos2(at.x, y),
                button: egui::PointerButton::Primary,
                pressed: false,
                modifiers: egui::Modifiers::NONE,
            }],
            &mut tab,
        );
        let (_, dropped, _) = step(Vec::new(), &mut tab);
        assert!((dropped - (fitted + 68.0)).abs() < 1.0, "{dropped}");
    }

    /// #173: a right-click selects the commit whose menu opens.
    #[test]
    fn a_right_click_selects_the_commit_under_the_pointer() {
        let ctx = egui::Context::default();
        crate::ui::fonts::install(&ctx);
        theme::apply(&ctx, theme::ThemeId::Midnight, theme::Appearance::STILL);
        let (mut tab, _dir) = populated_tab(&ctx);
        let mut snap = (**tab.snap.as_ref().expect("fixture snapshot")).clone();
        for (i, c) in snap.commits.iter_mut().enumerate() {
            c.oid = Oid::from_bytes(&[u8::try_from(i).expect("small index") + 1; 20])
                .expect("fixture oid");
        }
        let first = snap.commits[0].oid;
        tab.snap = Some(std::sync::Arc::new(snap));
        tab.selected_commit = Some(first);
        let size = vec2(1440.0, 900.0);
        for _ in 0..4 {
            details_top(&ctx, &mut tab, size);
        }
        let at = pos2(300.0, 260.0);
        for button in [egui::PointerButton::Primary, egui::PointerButton::Secondary] {
            tab.selected_commit = Some(first);
            for pressed in [true, false] {
                let mut output = ctx.run_ui(
                    egui::RawInput {
                        screen_rect: Some(Rect::from_min_size(Pos2::ZERO, size)),
                        events: vec![
                            egui::Event::PointerMoved(at),
                            egui::Event::PointerButton {
                                pos: at,
                                button,
                                pressed,
                                modifiers: egui::Modifiers::default(),
                            },
                        ],
                        ..Default::default()
                    },
                    |ui| {
                        egui::CentralPanel::default()
                            .frame(egui::Frame::new())
                            .show(ui, |ui| {
                                show(ui, &mut tab, &Settings::default(), &mut Vec::new());
                            });
                    },
                );
                output.textures_delta.clear();
            }
            assert_ne!(
                tab.selected_commit,
                Some(first),
                "a {button:?} click on a lower row selects it"
            );
        }
    }

    /// O2: clicking another commit must not show the details pane at another height for the
    /// frames before the commit's details and diff arrive. Frame by frame, from the click until
    /// the new (equally short) diff is on screen, the pane's top stays where it was.
    #[test]
    fn selecting_a_commit_keeps_the_details_pane_in_place_while_it_loads() {
        for style in [theme::Style::Standard, theme::Style::Deeper] {
            for density in [theme::Density::Comfortable, theme::Density::Dense] {
                let ctx = egui::Context::default();
                crate::ui::fonts::install(&ctx);
                theme::apply(
                    &ctx,
                    theme::ThemeId::Midnight,
                    theme::Appearance {
                        style,
                        density,
                        ..theme::Appearance::STILL
                    },
                );
                let (mut tab, _dir) = populated_tab(&ctx);
                let mut diff = (**tab.diff.as_ref().expect("fixture diff")).clone();
                diff.hunks[0].lines.truncate(7);
                let diff = std::sync::Arc::new(diff);
                tab.diff = Some(std::sync::Arc::clone(&diff));
                let size = vec2(1440.0, 900.0);
                let mut settled = f32::NAN;
                for _ in 0..4 {
                    settled = details_top(&ctx, &mut tab, size);
                }
                let next = Oid::from_bytes(&[2; 20]).expect("fixture oid");
                let mut details = (**tab.details.as_ref().expect("fixture details")).clone();
                details.oid = next;
                let entry = details.files[0].clone();
                tab.select_commit(next);
                let mut tops = Vec::new();
                // The click: nothing of the new commit has arrived.
                for _ in 0..3 {
                    tops.push(details_top(&ctx, &mut tab, size));
                }
                // Its details arrive; the diff is still on its way.
                tab.details = Some(std::sync::Arc::new(details));
                tops.push(details_top(&ctx, &mut tab, size));
                // The diff arrives.
                tab.file = Some(crate::tab::FileSelection {
                    source: canopy_core::DiffSource::Commit(next),
                    entry,
                    conflicted: false,
                });
                tab.diff = Some(std::sync::Arc::clone(&diff));
                for _ in 0..3 {
                    tops.push(details_top(&ctx, &mut tab, size));
                }
                assert!(
                    tops.iter().all(|top| (top - settled).abs() < 0.5),
                    "{style:?} {density:?}: the details pane settled at {settled} and then \
                     moved, frame by frame: {tops:?}"
                );
            }
        }
    }

    /// eframe's storage in memory: what it writes to disk on exit.
    #[derive(Default)]
    struct Saved(std::collections::HashMap<String, String>);

    impl eframe::Storage for Saved {
        fn get_string(&self, key: &str) -> Option<String> {
            self.0.get(key).cloned()
        }
        fn set_string(&mut self, key: &str, value: String) {
            self.0.insert(key.to_owned(), value);
        }
        fn remove_string(&mut self, key: &str) {
            self.0.remove(key);
        }
        fn flush(&mut self) {}
    }

    /// A pane the user never resized still fits its diffs after a restart (egui keeps the panel's
    /// state across runs; the height it was fitted to must come with it, or the restored pane
    /// reads as resized by hand and stops following the diff).
    #[test]
    fn the_automatic_inspector_height_survives_a_restart() {
        let size = vec2(2560.0, 1440.0);
        let ctx = egui::Context::default();
        crate::ui::fonts::install(&ctx);
        theme::apply(&ctx, theme::ThemeId::Midnight, theme::Appearance::STILL);
        let (mut tab, _dir) = populated_tab(&ctx);
        let long = std::sync::Arc::clone(tab.diff.as_ref().expect("fixture diff"));
        let mut short = (*long).clone();
        short.hunks[0].lines.truncate(7);
        tab.diff = Some(std::sync::Arc::new(short));
        let mut short_top = f32::NAN;
        for _ in 0..4 {
            short_top = details_top(&ctx, &mut tab, size);
        }
        // What eframe saves on exit and restores at the next start, through its own storage.
        let mut saved = Saved::default();
        eframe::set_value(&mut saved, eframe::APP_KEY, &ctx.memory(Clone::clone));
        let restarted = egui::Context::default();
        let memory: egui::Memory =
            eframe::get_value(&saved, eframe::APP_KEY).expect("restored memory");
        restarted.memory_mut(|m| *m = memory);
        crate::ui::fonts::install(&restarted);
        theme::apply(
            &restarted,
            theme::ThemeId::Midnight,
            theme::Appearance::STILL,
        );
        let (mut tab, _dir) = populated_tab(&restarted);
        tab.diff = Some(long);
        let mut long_top = f32::NAN;
        for _ in 0..4 {
            long_top = details_top(&restarted, &mut tab, size);
        }
        assert!(
            long_top < short_top - 20.0,
            "after a restart the pane must still grow to a longer diff: {short_top} -> {long_top}"
        );
    }

    #[test]
    fn manual_inspector_height_survives_a_short_diff() {
        let ctx = egui::Context::default();
        crate::ui::fonts::install(&ctx);
        theme::apply(&ctx, theme::ThemeId::Midnight, theme::Appearance::STILL);
        let (mut tab, _dir) = populated_tab(&ctx);
        let mut diff = (**tab.diff.as_ref().expect("fixture diff")).clone();
        diff.hunks[0].lines.truncate(7);
        tab.diff = None;
        let size = vec2(2560.0, 1440.0);
        visible_details(&ctx, &mut tab, size);
        let panel_id = egui::Id::new("details");
        let mut panel =
            egui::containers::panel::PanelState::load(&ctx, panel_id).expect("rendered inspector");
        panel.outer_rect.min.y = panel.outer_rect.max.y - 480.0;
        ctx.data_mut(|data| data.insert_persisted(panel_id, panel));
        tab.diff = Some(std::sync::Arc::new(diff));
        visible_details(&ctx, &mut tab, size);
        let panel =
            egui::containers::panel::PanelState::load(&ctx, panel_id).expect("manual inspector");
        assert!((panel.size().y - 480.0).abs() <= 1.0, "{:?}", panel.size());
    }

    #[test]
    fn a_short_commit_diff_does_not_leave_a_large_empty_bottom() {
        for size in [vec2(1440.0, 900.0), vec2(2560.0, 1440.0)] {
            let ctx = egui::Context::default();
            crate::ui::fonts::install(&ctx);
            theme::apply(&ctx, theme::ThemeId::Midnight, theme::Appearance::STILL);
            let (mut tab, _dir) = populated_tab(&ctx);
            let mut diff = (**tab.diff.as_ref().expect("fixture diff")).clone();
            diff.hunks[0].lines.truncate(7);
            tab.diff = Some(std::sync::Arc::new(diff));
            let mut last_line_bottom = 0.0;
            for _ in 0..4 {
                let mut output = ctx.run_ui(
                    egui::RawInput {
                        screen_rect: Some(Rect::from_min_size(Pos2::ZERO, size)),
                        ..Default::default()
                    },
                    |ui| {
                        egui::Panel::top("test-actions")
                            .exact_size(96.0)
                            .show(ui, |_| {});
                        egui::Panel::bottom("test-status")
                            .exact_size(26.0)
                            .show(ui, |_| {});
                        egui::CentralPanel::default()
                            .frame(egui::Frame::new())
                            .show(ui, |ui| {
                                show(ui, &mut tab, &Settings::default(), &mut Vec::new());
                            });
                    },
                );
                output.textures_delta.clear();
                last_line_bottom = output
                    .shapes
                    .iter()
                    .find_map(|shape| {
                        if let egui::Shape::Text(text) = &shape.shape
                            && text.galley.text() == "contents 6"
                        {
                            Some(text.visual_bounding_rect().max.y)
                        } else {
                            None
                        }
                    })
                    .expect("last line of short diff");
            }
            let empty = size.y - 26.0 - last_line_bottom;
            assert!(
                empty <= 75.0,
                "short diff at {size:?} leaves {empty:.1} points unused"
            );
        }
    }
    /// Expand moves the pane's top edge up over a few frames, and coming back leaves the pane at
    /// the height it had.
    #[test]
    fn expanding_moves_the_details_and_returns_to_the_same_height() {
        let ctx = egui::Context::default();
        crate::ui::fonts::install(&ctx);
        theme::apply(&ctx, theme::ThemeId::Midnight, theme::Appearance::STILL);
        let (mut tab, _dir) = populated_tab(&ctx);
        let stored = || {
            egui::containers::panel::PanelState::load(&ctx, egui::Id::new("details"))
                .map(|s| s.size().y)
        };
        let size = vec2(1440.0, 900.0);
        for _ in 0..3 {
            visible_details(&ctx, &mut tab, size);
        }
        let resting = stored().expect("the pane's height");
        motion::set_reduced(false);
        for expanded in [true, false] {
            tab.history_layout.expanded = expanded;
            for frame in 0..40 {
                let visible = visible_details(&ctx, &mut tab, size);
                assert!(!visible.is_empty(), "expanded {expanded}, frame {frame}");
                let now = stored().expect("the pane's height");
                assert!(
                    (now - resting).abs() < 0.1,
                    "expanded {expanded}, frame {frame}: {now} of {resting}"
                );
            }
        }
        motion::set_reduced(true);
    }

    #[test]
    fn expanded_details_can_return_without_a_selected_file() {
        let ctx = egui::Context::default();
        crate::ui::fonts::install(&ctx);
        theme::apply(&ctx, theme::ThemeId::Midnight, theme::Appearance::STILL);
        let (mut tab, _dir) = populated_tab(&ctx);
        tab.history_layout.expanded = true;
        tab.file = None;
        tab.diff = None;
        for loading in [false, true] {
            if loading {
                tab.details = None;
            }
            let visible = visible_details(&ctx, &mut tab, vec2(1440.0, 900.0));
            assert!(
                visible.iter().any(|text| text.ends_with("Back to history")),
                "the pane needs a return control without a file, loading={loading}: {visible:?}"
            );
        }
    }

    #[test]
    fn detail_expander_shares_the_commit_summary_row() {
        let ctx = egui::Context::default();
        crate::ui::fonts::install(&ctx);
        theme::apply(&ctx, theme::ThemeId::Midnight, theme::Appearance::STILL);
        let (mut tab, _dir) = populated_tab(&ctx);
        let size = vec2(1440.0, 900.0);
        visible_details(&ctx, &mut tab, size);
        let output = ctx.run_ui(
            egui::RawInput {
                screen_rect: Some(Rect::from_min_size(Pos2::ZERO, size)),
                ..Default::default()
            },
            |ui| {
                egui::Panel::top("test-actions")
                    .exact_size(96.0)
                    .show(ui, |_| {});
                egui::Panel::bottom("test-status")
                    .exact_size(26.0)
                    .show(ui, |_| {});
                egui::CentralPanel::default()
                    .frame(egui::Frame::new())
                    .show(ui, |ui| {
                        show(ui, &mut tab, &Settings::default(), &mut Vec::new());
                    });
            },
        );
        let bounds = |needle: &str| {
            output
                .shapes
                .iter()
                .filter_map(|shape| {
                    if let egui::Shape::Text(text) = &shape.shape
                        && text.galley.text().ends_with(needle)
                    {
                        Some(text.visual_bounding_rect())
                    } else {
                        None
                    }
                })
                .min_by(|a, b| a.min.y.total_cmp(&b.min.y))
                .expect("rendered control/fixture filename")
        };
        let filename = bounds("file.rs");
        let expand = bounds("Expand");
        let summary = bounds("Selected commit");
        assert!(
            (expand.center().y - summary.center().y).abs() <= theme::XS,
            "expand {expand:?} belongs on the commit summary row {summary:?}"
        );
        assert!(expand.center().x > summary.center().x);
        assert!(filename.min.y > expand.max.y);
        assert!(
            expand.max.x >= size.x - theme::XL * 2.0,
            "expand {expand:?} must sit at the right edge of the diff pane"
        );
    }

    #[test]
    fn long_commit_messages_stop_before_the_expander() {
        let ctx = egui::Context::default();
        crate::ui::fonts::install(&ctx);
        theme::apply(&ctx, theme::ThemeId::Midnight, theme::Appearance::STILL);
        let (mut tab, _dir) = populated_tab(&ctx);
        let mut details = (**tab.details.as_ref().expect("fixture details")).clone();
        details.message = "very-long-commit-summary ".repeat(20);
        tab.details = Some(std::sync::Arc::new(details));
        let size = vec2(900.0, 560.0);
        let mut output = ctx.run_ui(
            egui::RawInput {
                screen_rect: Some(Rect::from_min_size(Pos2::ZERO, size)),
                ..Default::default()
            },
            |ui| {
                egui::Panel::top("test-actions")
                    .exact_size(96.0)
                    .show(ui, |_| {});
                egui::Panel::bottom("test-status")
                    .exact_size(26.0)
                    .show(ui, |_| {});
                egui::CentralPanel::default()
                    .frame(egui::Frame::new())
                    .show(ui, |ui| {
                        show(ui, &mut tab, &Settings::default(), &mut Vec::new());
                    });
            },
        );
        output.textures_delta.clear();
        let expand = output
            .shapes
            .iter()
            .find_map(|shape| {
                if let egui::Shape::Text(text) = &shape.shape
                    && text.galley.text().ends_with("Expand")
                {
                    Some(text.visual_bounding_rect())
                } else {
                    None
                }
            })
            .expect("rendered Expand control");
        let summary = output
            .shapes
            .iter()
            .find(|shape| {
                matches!(&shape.shape, egui::Shape::Text(text) if text.galley.text().contains("very-long-commit-summary"))
            })
            .expect("rendered commit summary");
        assert!(
            summary.clip_rect.max.x <= expand.min.x - theme::XS,
            "the long summary may paint over Expand: summary clip {:?}, Expand {expand:?}",
            summary.clip_rect
        );
    }

    /// A snapshot of commits with these summaries, newest first, each its own commit.
    fn history_of(summaries: &[&str]) -> canopy_core::RepoSnapshot {
        canopy_core::RepoSnapshot {
            commits: summaries
                .iter()
                .map(|s| canopy_core::CommitSummary {
                    oid: Oid::from_bytes(&[s.bytes().fold(7u8, |h, b| h.wrapping_mul(31) ^ b); 20])
                        .expect("fixture oid"),
                    summary: (*s).to_owned(),
                    author: canopy_core::Signature {
                        name: "Author".into(),
                        email: "author@example.com".into(),
                        time: 0,
                        offset_minutes: 0,
                    },
                    parents: Vec::new(),
                })
                .collect(),
            ..Default::default()
        }
    }

    /// One frame of the table at time `t`: each summary painted and the top of its galley.
    fn table_at(ctx: &egui::Context, tab: &mut RepoTab, t: f64) -> Vec<(String, f32)> {
        let mut output = ctx.run_ui(
            egui::RawInput {
                screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(1200.0, 700.0))),
                time: Some(t),
                ..Default::default()
            },
            |ui| {
                egui::CentralPanel::default().show(ui, |ui| {
                    table(ui, tab, &Settings::default(), &mut Vec::new());
                });
            },
        );
        output.textures_delta.clear();
        output
            .shapes
            .iter()
            .filter_map(|shape| match &shape.shape {
                egui::Shape::Text(text)
                    if shape.clip_rect.intersects(text.visual_bounding_rect()) =>
                {
                    Some((text.galley.text().to_owned(), text.pos.y))
                }
                _ => None,
            })
            .collect()
    }

    /// New commits arriving at the top (a fetch, a commit) push the rows below down
    /// by sliding the entire graph into view; with reduced motion it lands at once.
    #[test]
    fn new_commits_slide_the_history_down_instead_of_jumping() {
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
            tab.snap = Some(std::sync::Arc::new(history_of(&["second", "first"])));
            let mut before = Vec::new();
            for i in 0..3 {
                before = table_at(&ctx, &mut tab, f64::from(i) * 0.1);
            }
            let y = |texts: &[(String, f32)], s: &str| {
                texts.iter().find(|(t, _)| t == s).map(|(_, y)| *y)
            };
            let second0 = y(&before, "second").expect("second before");
            tab.snap = Some(std::sync::Arc::new(history_of(&[
                "third", "second", "first",
            ])));
            tab.generation += 1;
            let change = table_at(&ctx, &mut tab, 1.0);
            let mid = table_at(&ctx, &mut tab, 1.08);
            let mut rest = Vec::new();
            for i in 0..3 {
                rest = table_at(&ctx, &mut tab, 2.0 + f64::from(i) * 0.1);
            }
            let second1 = y(&rest, "second").expect("second after");
            assert!(
                (second1 - second0 - RowKind::History.height()).abs() < 0.5,
                "one row down: {second0} -> {second1}"
            );
            assert_eq!(
                y(&rest, "third"),
                Some(second0),
                "the new commit rests at the top"
            );
            if reduced {
                assert_eq!(
                    y(&change, "second"),
                    Some(second1),
                    "reduced: lands at once"
                );
                continue;
            }
            assert_eq!(y(&change, "second"), Some(second0), "starts where it was");
            assert_eq!(
                y(&change, "third"),
                None,
                "the new row starts above the clip"
            );
            let m = y(&mid, "second").expect("second sliding");
            assert!(
                m > second0 && m < second1,
                "slides: {second0} -> {m} -> {second1}"
            );
            let third = y(&mid, "third").expect("third sliding into the viewport");
            assert!(third < second0, "the new row enters from above");
            assert!((m - third - RowKind::History.height()).abs() < 0.5);
        }
    }

    /// A refresh that changes nothing, older commits loaded below, a commit further down and one
    /// taken off the top leave no row to slide: every row is at rest in the first frame.
    #[test]
    fn a_change_that_pushes_no_row_down_does_not_slide_the_graph() {
        let before = ["third", "second", "first"];
        for after in [
            &before[..],
            &["third", "second", "first", "older"],
            &["third", "second", "branch", "first"],
            &["second", "first"],
        ] {
            let ctx = egui::Context::default();
            crate::ui::fonts::install(&ctx);
            theme::apply(
                &ctx,
                theme::ThemeId::Midnight,
                theme::Appearance {
                    reduce_motion: false,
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
            tab.snap = Some(std::sync::Arc::new(history_of(&before)));
            for i in 0..3 {
                table_at(&ctx, &mut tab, f64::from(i) * 0.1);
            }
            tab.snap = Some(std::sync::Arc::new(history_of(after)));
            tab.generation += 1;
            let rows = |texts: Vec<(String, f32)>| -> Vec<(String, f32)> {
                texts
                    .into_iter()
                    .filter(|(text, _)| after.contains(&text.as_str()))
                    .collect()
            };
            let change = rows(table_at(&ctx, &mut tab, 1.0));
            table_at(&ctx, &mut tab, 2.0);
            let rest = rows(table_at(&ctx, &mut tab, 2.1));
            assert_eq!(change.len(), after.len(), "{change:?}");
            assert_eq!(change, rest, "{after:?}");
        }
    }

    #[test]
    fn a_reordered_merge_keeps_the_graph_rows_one_row_apart() {
        fn fork_graph(merged: bool) -> canopy_core::RepoSnapshot {
            let order = if merged {
                &["merge", "main-parent", "side-parent", "base"][..]
            } else {
                &["side-parent", "main-parent", "base"][..]
            };
            let mut snapshot = history_of(order);
            let base = snapshot.commits.last().expect("base").oid;
            let main = snapshot.commits[1].oid;
            let side = snapshot.commits[if merged { 2 } else { 0 }].oid;
            for commit in &mut snapshot.commits {
                commit.parents = match commit.summary.as_str() {
                    "merge" => vec![main, side],
                    "main-parent" | "side-parent" => vec![base],
                    _ => Vec::new(),
                };
            }
            snapshot.graph = canopy_core::graph::layout(
                snapshot
                    .commits
                    .iter()
                    .map(|c| (c.oid, c.parents.as_slice())),
            );
            snapshot
        }

        let ctx = egui::Context::default();
        crate::ui::fonts::install(&ctx);
        theme::apply(
            &ctx,
            theme::ThemeId::Midnight,
            theme::Appearance {
                reduce_motion: false,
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
        tab.snap = Some(std::sync::Arc::new(fork_graph(false)));
        table_at(&ctx, &mut tab, 0.0);
        table_at(&ctx, &mut tab, 0.2);
        tab.snap = Some(std::sync::Arc::new(fork_graph(true)));
        tab.generation += 1;
        let start = table_at(&ctx, &mut tab, 1.0);
        let mid = table_at(&ctx, &mut tab, 1.08);
        let rest = table_at(&ctx, &mut tab, 1.4);
        let y = |frame: &[(String, f32)], label: &str| {
            frame.iter().find(|(text, _)| text == label).expect(label).1
        };
        let row_h = RowKind::History.height();
        for frame in [&start, &mid, &rest] {
            assert!((y(frame, "side-parent") - y(frame, "main-parent") - row_h).abs() < 0.5);
            assert!((y(frame, "base") - y(frame, "side-parent") - row_h).abs() < 0.5);
        }
        assert!((y(&mid, "main-parent") - y(&mid, "merge") - row_h).abs() < 0.5);
        assert!(y(&start, "main-parent") < y(&mid, "main-parent"));
        assert!(y(&mid, "main-parent") < y(&rest, "main-parent"));
    }

    /// The history's ref pills keep their labels readable on every surface a row can have, in
    /// every theme, style and lane colour: white where white reads, otherwise its commit's lane
    /// colour.
    /// A long branch name leaves the summary its room, and pills that do not fit a narrow column
    /// go into one "+N" badge whose tooltip lists them (audit F2).
    #[test]
    fn ref_pills_leave_the_summary_room_and_collapse_into_a_count() {
        use canopy_core::{RefKind, RefLabel};
        let ctx = egui::Context::default();
        crate::ui::fonts::install(&ctx);
        theme::apply(&ctx, theme::ThemeId::Midnight, theme::Appearance::STILL);
        let label = |name: &str, kind| RefLabel {
            name: name.into(),
            kind,
        };
        let long = format!("feature/{}-end", "very-long-branch-name-".repeat(6));
        let mut output = ctx.run_ui(egui::RawInput::default(), |ui| {
            let one = [label(&long, RefKind::CurrentBranch)];
            let placed = place_pills(ui, &one, 0, 0.0, 1000.0);
            assert_eq!(placed.shown.len(), 1);
            let (pill, _, full) = &placed.shown[0];
            assert!(pill.width(ui) <= PILL_MAX, "{}", pill.width(ui));
            assert_eq!(
                full.as_deref(),
                Some(long.as_str()),
                "a cut pill names itself"
            );
            assert!(1000.0 - placed.summary_x >= SUMMARY_MIN);

            let five: Vec<_> = ["main", "origin/main", "v1.2.0", "release/1.2", "hotfix/a"]
                .into_iter()
                .map(|n| label(n, RefKind::LocalBranch))
                .collect();
            let placed = place_pills(ui, &five, 0, 0.0, 300.0);
            let (badge, _, hidden) = placed.overflow.as_ref().expect("a +N badge");
            let count = five.len() - placed.shown.len();
            assert!(count > 0);
            assert_eq!(hidden.lines().count(), count, "{hidden}");
            assert!(badge.measure(ui).x > 0.0);
            assert!(
                300.0 - placed.summary_x >= SUMMARY_MIN,
                "{}",
                placed.summary_x
            );

            let short = [label("main", RefKind::CurrentBranch)];
            let placed = place_pills(ui, &short, 0, 0.0, 1000.0);
            assert!(placed.overflow.is_none() && placed.shown[0].2.is_none());
        });
        output.textures_delta.clear();
    }

    #[test]
    fn rendered_ref_pills_label_readably_in_their_lane_colour() {
        use canopy_core::{RefKind, RefLabel};
        let ctx = egui::Context::default();
        crate::ui::fonts::install(&ctx);
        for (id, style) in theme::ThemeId::ALL
            .into_iter()
            .flat_map(|id| theme::Style::ALL.map(|style| (id, style)))
        {
            theme::apply(
                &ctx,
                id,
                theme::Appearance {
                    style,
                    ..theme::Appearance::STILL
                },
            );
            let p = palette(&ctx);
            for kind in [
                RefKind::CurrentBranch,
                RefKind::LocalBranch,
                RefKind::RemoteBranch,
                RefKind::Tag,
                RefKind::Head,
                RefKind::Stash,
            ] {
                for lane in (0u16..).take(p.lanes.len()) {
                    let label = RefLabel {
                        name: "feature/readability".into(),
                        kind,
                    };
                    let pill = RefPill::from_label(&label, lane);
                    let mut output = ctx.run_ui(egui::RawInput::default(), |ui| {
                        pill.paint(ui, ui.painter(), 20.0, 30.0);
                    });
                    output.textures_delta.clear();
                    let text = output
                        .shapes
                        .iter()
                        .filter_map(|shape| match &shape.shape {
                            egui::Shape::Text(text) => Some(text),
                            _ => None,
                        })
                        .find(|text| ["feature/readability", "HEAD"].contains(&text.galley.text()))
                        .expect("painted ref text");
                    let actual = text
                        .override_text_color
                        .unwrap_or(text.galley.job.sections[0].format.color);
                    let (fill, _, ink) = pill.colors(p);
                    for surface in p.component_surfaces(p.s()) {
                        let ratio = theme::contrast(actual, theme::over(fill, surface));
                        assert!(
                            ratio >= 4.5,
                            "{} {style:?} {kind:?} lane {lane}: painted ink {actual:?} contrast {ratio:.2}:1",
                            p.name
                        );
                    }
                    assert_eq!(
                        actual, ink,
                        "{} {kind:?}: the label paints its own ink",
                        p.name
                    );
                    let white_reads = p.component_surfaces(p.s()).iter().all(|s| {
                        theme::contrast(egui::Color32::WHITE, theme::over(fill, *s)) >= 4.5
                    });
                    // Only where you are is solid, with a white label where white reads.
                    let solid = kind == RefKind::CurrentBranch && white_reads;
                    assert_eq!(
                        actual == egui::Color32::WHITE,
                        solid,
                        "{} {kind:?} lane {lane}: {actual:?}",
                        p.name
                    );
                }
            }
        }
    }
}
