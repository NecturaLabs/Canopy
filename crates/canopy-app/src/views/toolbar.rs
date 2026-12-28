//! The tab strip and the action bar. `app` paints what they sit on (Standard: flat chrome over a
//! seam each; Deeper: the tab strip on the ground and the action bar on a lifted card), so nothing
//! here paints a background of its own.

use std::fmt::Write as _;
use std::sync::Arc;

use canopy_core::RemoteInfo;
use canopy_core::forge::ForgeKind;
use canopy_hosting::{RequestState, RequestSummary, StateFilter};
use egui::{Align, Id, Layout, Sense, Stroke, Ui, Vec2, WidgetInfo, WidgetType, pos2, vec2};
use egui_phosphor::regular as icon;

use crate::action::{Action, AppearanceChoice};
use crate::keymap::Command;
use crate::tab::{Finished, RepoTab, View};
use crate::ui::art;
use crate::ui::kit::button::{Operation, tool_divider};
use crate::ui::kit::choice::ViewTabs;
use crate::ui::kit::field::SearchField;
use crate::ui::kit::overlay::TooltipExt;
use crate::ui::kit::tabs::{DocTab, DocTabs, DocTabsEvent};
use crate::ui::kit::{IconButton, Size, ToolButton, focus_visible, menu, paint};
use crate::ui::meaning::Meaning;
use crate::ui::motion;
use crate::ui::theme::{self, ThemeId, palette};
use crate::ui::widgets::forge_icon;
use crate::worker::{Op, OpKind};

/// Repository tabs: the wordmark, the document tabs, and the strip's tools on the right.
pub fn tabs(
    ui: &mut Ui,
    tabs: &[RepoTab],
    active: usize,
    current_theme: ThemeId,
    match_system: bool,
    contrast: crate::settings::ContrastPref,
    actions: &mut Vec<Action>,
) {
    let m = theme::metrics();
    let compact = ui.ctx().content_rect().width() < theme::COMPACT_WIDTH;
    ui.horizontal_centered(|ui| {
        ui.spacing_mut().item_spacing.x = theme::XS;
        ui.add_space(theme::MD);
        // The mark alone: the window's title already says the name.
        art::show(ui, art::logo(), Vec2::splat(m.icon_tool + 2.0));
        ui.add_space(theme::SM);
        // The tools on the right keep their room; the tabs scroll in the rest, and the "+" after
        // them stays in sight.
        let tools_id = ui.id().with("tab-strip-tools");
        let tools_w: f32 = ui.data(|d| d.get_temp(tools_id)).unwrap_or(0.0);
        let open_w = Size::Sm.height() + theme::XS;
        let room = (ui.available_width() - tools_w - theme::LG - open_w).max(m.control * 2.0);
        let docs = doc_tabs(tabs, active);
        let shown = DocTabs::new(&docs, active)
            .max_width(room)
            .id_salt("repository-tabs")
            .show(ui);
        match shown.value {
            Some(DocTabsEvent::Select(i)) => actions.push(Action::SwitchTab(i)),
            Some(DocTabsEvent::Close(i)) => actions.push(Action::CloseTab(i)),
            None => {}
        }
        let open = IconButton::new(icon::PLUS, "Open repository")
            .shortcut(Command::Open)
            .size(Size::Sm)
            .show(ui);
        if open.clicked() {
            actions.push(Action::OpenDialog(crate::views::dialogs::Dialog::open()));
        }
        // The tools sit at the right edge but are laid out left to right, so Tab visits them in
        // the order they read. Their width is the last frame's; the first frame, with none, is
        // laid out unseen.
        let bar = ui.max_rect();
        let mut place = egui::UiBuilder::new()
            .max_rect(egui::Rect::from_min_max(
                pos2(bar.right() - tools_w, bar.top()),
                bar.right_bottom(),
            ))
            .layout(Layout::left_to_right(Align::Center));
        if tools_w == 0.0 {
            place = place.invisible();
        }
        let tools = ui.scope_builder(place, |ui| {
            ui.spacing_mut().item_spacing.x = theme::XS;
            // Search stays reachable when repository tabs take the available width.
            let search = if compact {
                IconButton::new(icon::MAGNIFYING_GLASS, "Search commands")
                    .shortcut(Command::Palette)
                    .show(ui)
            } else {
                search_trigger(ui)
            };
            if search.clicked() {
                actions.push(Action::Palette);
            }
            let theme_button = IconButton::new(icon::PALETTE, "Theme").show(ui);
            if let Some(Some(action)) = menu::menu(&theme_button, |m| {
                theme_items(m, current_theme, match_system, contrast)
            }) {
                actions.push(action);
            }
            let settings = IconButton::new(icon::GEAR_SIX, "Settings")
                .shortcut(Command::Settings)
                .show(ui);
            if settings.clicked() {
                actions.push(Action::Settings);
            }
            let shortcuts = IconButton::new(icon::KEYBOARD, "Keyboard shortcuts")
                .shortcut(Command::Cheatsheet)
                .show(ui);
            if shortcuts.clicked() {
                actions.push(Action::Cheatsheet);
            }
            ui.add_space(theme::SM);
            ui.min_rect().width()
        });
        let width = tools.inner;
        if (width - tools_w).abs() > 0.5 {
            ui.data_mut(|d| d.insert_temp(tools_id, width));
            ui.ctx().request_repaint();
        }
    });
}

/// What a tab's tooltip says besides its name: its path, the shortcut that switches to it (the
/// first nine), and, for a tab that has not been shown yet and so has no counts, that it is not
/// loaded, so that nothing about it reads as "in sync".
fn tab_detail(tab: &RepoTab, index: usize) -> String {
    let mut detail = tab.path.display().to_string();
    if index < 9 {
        let modifier = if cfg!(target_os = "macos") {
            "Cmd"
        } else {
            "Ctrl"
        };
        let _ = write!(detail, "  ·  {modifier}+{}", index + 1);
    }
    if !tab.is_loaded() {
        detail.push_str("  ·  Not loaded yet: it loads when you switch to it");
    }
    detail
}

/// The kit's document tabs for the open repositories: keyed by path, with each one's sync state,
/// whether it is working, and its path and switch shortcut in the tooltip.
fn doc_tabs(tabs: &[RepoTab], active: usize) -> Vec<DocTab<'_>> {
    tabs.iter()
        .enumerate()
        .map(|(i, tab)| {
            // Commits to push and pull, so a tab in the background shows its sync state.
            let (ahead, behind) = tab
                .snap
                .as_ref()
                .and_then(|s| s.current_branch())
                .filter(|b| b.upstream.is_some())
                .map_or((0, 0), |b| (b.ahead, b.behind));
            let detail = tab_detail(tab, i);
            // The one on screen has its counts on Push and Pull.
            let (ahead, behind) = if i == active { (0, 0) } else { (ahead, behind) };
            let doc = DocTab::new(&tab.path, &tab.name)
                .icon(tab.icon)
                .sync(ahead, behind)
                .busy(tab.running.is_some())
                .detail(detail);
            match &tab.running {
                Some(job) => doc.tooltip(format!("{}  ·  {job}…", tab.name)),
                None => doc,
            }
        })
        .collect()
}

/// What a theme swatch keeps clear above and below its lines.
const SWATCH_INSET: f32 = 3.0;

/// The theme menu: every theme with its swatch (ground and two lanes), the active one checked, then
/// the Match system switch and the high contrast choices.
fn theme_items(
    m: &mut menu::Menu<'_>,
    current: ThemeId,
    match_system: bool,
    contrast: crate::settings::ContrastPref,
) -> Option<Action> {
    let metrics = theme::metrics();
    let s = theme::surfaces(m.ui.ctx());
    let mut picked = None;
    for t in ThemeId::ALL {
        // A blank glyph keeps the icon column, where the swatch is painted.
        let r = m.item(" ", t.name()).checked(t == current).show(m.ui);
        // The theme's pane with its first two graph lanes on it: two dark themes with one accent
        // differ in the second.
        let tp = t.palette();
        let side = metrics.icon_md;
        let swatch = egui::Rect::from_min_size(
            pos2(r.rect.left() + theme::SM, r.rect.center().y - side / 2.0),
            Vec2::splat(side),
        );
        let radius = egui::CornerRadius::same(metrics.radius_sm);
        let painter = m.ui.painter();
        painter.rect_filled(swatch, radius, tp.s().pane);
        for (share, lane) in [(0.34, 0), (0.66, 1)] {
            painter.vline(
                swatch.left() + side * share,
                (swatch.top() + SWATCH_INSET)..=(swatch.bottom() - SWATCH_INSET),
                Stroke::new(metrics.graph_edge, tp.lane(lane)),
            );
        }
        painter.rect_stroke(
            swatch,
            radius,
            Stroke::new(paint::SEAM, s.edge),
            egui::StrokeKind::Inside,
        );
        if r.clicked() {
            picked = Some(Action::SetTheme(t));
        }
    }
    m.separator();
    if m.item(icon::MONITOR, "Match system")
        .checked(match_system)
        .show(m.ui)
        .clicked()
    {
        picked = Some(Action::SetAppearance(AppearanceChoice::MatchSystem(
            !match_system,
        )));
    }
    m.submenu_with_value(icon::CIRCLE_HALF, "High contrast", contrast.label(), |m| {
        for pref in crate::settings::ContrastPref::ALL {
            if m.item("", pref.label())
                .checked(pref == contrast)
                .show(m.ui)
                .clicked()
            {
                picked = Some(Action::SetAppearance(AppearanceChoice::HighContrast(pref)));
            }
        }
    });
    picked
}

/// The title-bar search: a read-only search field that opens the command palette.
fn search_trigger(ui: &mut Ui) -> egui::Response {
    let m = theme::metrics();
    let size = if m.search_trigger.y <= Size::Sm.height() {
        Size::Sm
    } else {
        Size::Md
    };
    let mut nothing = String::new();
    // Its own slot, so the field lays out from its left edge whatever the strip's direction.
    let field = ui
        .allocate_ui_with_layout(
            vec2(m.search_trigger.x, size.height()),
            Layout::left_to_right(Align::Center),
            |ui| {
                SearchField::new(&mut nothing)
                    .placeholder("Search commands…")
                    .shortcut(Command::Palette)
                    .launcher()
                    .size(size)
                    .width(m.search_trigger.x)
                    .id_salt("title-search")
                    .show(ui)
            },
        )
        .inner;
    let r = ui
        .interact(
            field.rect,
            ui.id().with("title-search-open"),
            Sense::click(),
        )
        .on_hover_cursor(egui::CursorIcon::PointingHand);
    r.widget_info(|| WidgetInfo::labeled(WidgetType::Button, true, "Search commands"));
    // To a screen reader the button is all there is; the field under it is only its look.
    ui.ctx()
        .accesskit_node_builder(field.id, egui::accesskit::Node::set_hidden);
    // The read-only field and its click target are separate widgets. Whichever
    // receives Tab focus needs the same visible ring as the other title-bar tools.
    if (r.has_focus() || field.has_focus()) && focus_visible(ui.ctx()) {
        paint::focus_ring(
            ui.painter(),
            field.rect,
            egui::CornerRadius::same(m.radius_sm),
            palette(ui.ctx()).focus,
            egui::Color32::TRANSPARENT,
        );
    }
    r.kit_tooltip("Search commands")
        .extra(true)
        .shortcut(Command::Palette)
        .show()
}

// ---------------------------------------------------------------------------------- action bar

/// Why nothing can be stashed: git refuses while a file is conflicted.
pub(crate) const STASH_CONFLICTS: &str = "Resolve the conflicts first";

/// The action bar of the active repository: the view switcher, then the tool groups.
pub fn actions_bar(ui: &mut Ui, tab: &RepoTab, actions: &mut Vec<Action>) {
    let m = theme::metrics();
    let snap = tab.snap.as_ref();
    let local_only = tab.is_local_only();
    let busy = tab.running.is_some();
    let running = Running::of(ui.ctx(), tab);
    let forge = tab.forge();
    let width = ui.available_width();
    // Deeper floats the bar on a card inset by the pane gutter: the tools keep their padding
    // inside it, in line with the panes' content below.
    let card_inset = if theme::style() == theme::Style::Deeper {
        m.pane_gutter
    } else {
        0.0
    };
    let at_left_edge = ui.max_rect().left() <= ui.ctx().content_rect().left() + 0.5;
    let left_pad = theme::SM + if at_left_edge { card_inset } else { 0.0 };
    let right_pad = theme::SM + card_inset;
    let busy_reason = "Wait for the running operation to finish";
    // Too narrow for every tool at full size: the places (Terminal, Files, the host) go down to
    // their icons, then only the active view keeps its name and the Local
    // only badge goes, then the work tools and last the remote ones go down to their icons; past
    // that the tools that still do not fit move, in order, into a More menu at the right end. The
    // bar never scrolls.
    let full_id = Id::new(("toolbar-full-width", &tab.path));
    let full_w: f32 = ui.data(|d| d.get_temp(full_id)).unwrap_or(0.0);
    let narrow_window = ui.ctx().content_rect().width() < theme::COMPACT_WIDTH;
    // In the order they give way: the places first, the remote tools last.
    let mut tools = remote_tools(ui, tab, busy, busy_reason);
    tools.append(&mut spare_tools(tab, busy, busy_reason));
    // The places give up their labels before anything else gives way.
    let labels = place_labels(ui, &tools);
    let bare = full_w > width + 0.5;
    let squeezed = full_w - labels > width + 0.5;
    for tool in &mut tools {
        tool.bare = tool.group == SpareGroup::Places;
    }
    let bar = ui.max_rect();
    ui.scope(|ui| {
        // A tool measured for the first time may run past the edge for the one pass before the
        // bar lays out again; nothing shows outside the bar meanwhile.
        ui.set_clip_rect(ui.clip_rect().intersect(bar));
        ui.horizontal_centered(|ui| {
            ui.spacing_mut().item_spacing.x = m.toolbar_gap;
            let bar_start = ui.cursor().min.x;
            ui.add_space(left_pad);
            let changes = snap.map_or(0, |s| s.status.changed());
            let open_requests = open_requests(ui.ctx(), tab);
            view_tabs(
                ui,
                tab.view,
                changes,
                forge
                    .map(|(_, f)| (Some(f.kind), open_requests))
                    .or_else(|| {
                        (snap.is_some() && tab.hosting_remote_unavailable()).then_some((None, 0))
                    })
                    .ok_or_else(|| snap.map(|s| s.remotes.as_slice())),
                narrow_window || squeezed,
                actions,
            );
            ui.add_space(theme::SM);
            tool_divider(ui);
            let fixed = ui.cursor().min.x - bar_start;
            let badge = local_only && !narrow_window && !squeezed;
            let mut plan = Shelf::plan(ui.ctx(), &tools, badge, fixed, width - right_pad);
            for group in [SpareGroup::Work, SpareGroup::Remote] {
                if !plan.overflow || !squeezed {
                    break;
                }
                for tool in tools.iter_mut().filter(|t| t.group == group) {
                    tool.bare = true;
                }
                plan = Shelf::plan(ui.ctx(), &tools, badge, fixed, width - right_pad);
            }
            if !squeezed && let Some(needed) = plan.full {
                // What the bar needs at full size; measured only then, so it is known while
                // squeezed too and the bar opens up again once the window has room.
                let needed = needed + right_pad + if bare { labels } else { 0.0 };
                if (needed - full_w).abs() > 0.5 {
                    ui.data_mut(|d| d.insert_temp(full_id, needed));
                    ui.ctx().request_repaint();
                }
            }
            let mut remeasured = false;
            let mut group = None;
            for t in tools.iter().take(plan.shown) {
                if group != Some(t.group) {
                    if t.group == SpareGroup::Places && !plan.overflow {
                        // The places group sits at the right end, on its width from the
                        // frame before.
                        ui.add_space(plan.spacer);
                    } else if t.group != SpareGroup::Remote {
                        remeasured |= measured(ui, Shelf::divider_id(), tool_divider);
                    }
                    group = Some(t.group);
                }
                remeasured |= measured(ui, Shelf::tool_id(t), |ui| {
                    // Its own id, whichever tools come before it: focus stays on the tool
                    // it was given to as tools move in and out of the More menu.
                    ui.push_id(("toolbar-tool", &t.label), |ui| {
                        if t.show(ui, &running)
                            && let Some(action) = &t.action
                        {
                            actions.push(action.clone());
                        }
                    });
                });
            }
            if plan.badge {
                remeasured |= measured(ui, Shelf::divider_id(), tool_divider);
                remeasured |= measured(ui, Shelf::badge_id(), local_status);
            }
            if plan.overflow {
                let more_left = bar_start + width - right_pad - plan.more;
                ui.add_space((more_left - ui.cursor().min.x).max(0.0));
                let mut more = None;
                remeasured |= measured(ui, Shelf::more_id(), |ui| {
                    let r = ui
                        .push_id("toolbar-more", |ui| {
                            ToolButton::new(icon::DOTS_THREE, "More")
                                .tooltip("More actions")
                                .show(ui)
                        })
                        .inner;
                    ui.ctx()
                        .accesskit_node_builder(r.id, |n| n.set_label("More actions"));
                    more = Some(r);
                });
                if let Some(more) = more
                    && let Some(Some(action)) =
                        menu::menu(&more, |m| more_items(m, &tools[plan.shown..], &running))
                {
                    actions.push(action);
                }
            }
            if remeasured {
                ui.ctx().request_discard("a toolbar tool changed width");
            }
        });
    });
}

/// What the labels of the places (Terminal, Files, the host) take on the bar.
fn place_labels(ui: &Ui, tools: &[Spare]) -> f32 {
    let m = theme::metrics();
    let font = egui::FontId::new(m.tool_caption, theme::medium());
    tools
        .iter()
        .filter(|t| t.group == SpareGroup::Places)
        .map(|t| {
            let label = ui.painter().layout_no_wrap(
                t.label.clone(),
                font.clone(),
                egui::Color32::PLACEHOLDER,
            );
            label.size().x + m.tool_gap
        })
        .sum()
}

/// Paints `add` and remembers how far it moved the cursor under `id`; returns whether that
/// changed.
fn measured(ui: &mut Ui, id: Id, add: impl FnOnce(&mut Ui)) -> bool {
    let start = ui.cursor().min.x;
    add(ui);
    let advance = ui.cursor().min.x - start;
    let before: Option<f32> = ui.data(|d| d.get_temp(id));
    let changed = before.is_none_or(|b| (b - advance).abs() > 0.5);
    if changed {
        ui.data_mut(|d| d.insert_temp(id, advance));
    }
    changed
}

/// The tool groups after Push, which make room on a narrow bar by moving into the More menu.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum SpareGroup {
    /// The pull or merge request tool, beside Push.
    Remote,
    /// Branch to Pop.
    Work,
    /// Terminal, Files and the forge, at the right end.
    Places,
}

/// A tool after Push: on the bar while it fits, else a row of the More menu with the same icon,
/// label, shortcut and disabled reason.
struct Spare {
    glyph: &'static str,
    label: String,
    tooltip: String,
    badge: Option<String>,
    enabled: bool,
    reason: String,
    shortcut: Option<Command>,
    /// The tool whose operation can run (and spin on it).
    tool: Option<Tool>,
    action: Option<Action>,
    group: SpareGroup,
    /// Only its icon shows; the tooltip names it.
    bare: bool,
}

impl Spare {
    fn new(group: SpareGroup, glyph: &'static str, label: impl Into<String>) -> Self {
        Self {
            glyph,
            label: label.into(),
            tooltip: String::new(),
            badge: None,
            enabled: true,
            reason: String::new(),
            shortcut: None,
            tool: None,
            action: None,
            group,
            bare: false,
        }
    }
    fn tooltip(mut self, text: impl Into<String>) -> Self {
        self.tooltip = text.into();
        self
    }
    fn enabled(mut self, enabled: bool, reason: &str) -> Self {
        self.enabled = enabled;
        reason.clone_into(&mut self.reason);
        self
    }
    fn shortcut(mut self, command: Command) -> Self {
        self.shortcut = Some(command);
        self
    }
    fn tool(mut self, tool: Tool) -> Self {
        self.tool = Some(tool);
        self
    }
    fn action(mut self, action: Action) -> Self {
        self.action = Some(action);
        self
    }

    fn badge(mut self, badge: Option<String>) -> Self {
        self.badge = badge;
        self
    }

    /// Shows it on the bar; returns whether it was clicked.
    fn show(&self, ui: &mut Ui, running: &Running) -> bool {
        let mut button = ToolButton::new(self.glyph, self.label.clone())
            .tooltip(self.tooltip.clone())
            .enabled(self.enabled)
            .icon_only(self.bare)
            // Fetch, Pull and Push are found by their arrows; the others by their names.
            .label_only(self.group == SpareGroup::Work)
            .disabled_reason(self.reason.clone());
        if let Some(badge) = &self.badge {
            // The count alone: the tool's own arrow says which way.
            let waits = if badge.starts_with('↓') {
                Meaning::Behind
            } else {
                Meaning::Ahead
            };
            button = button
                .badge(badge.trim_start_matches(['↓', '↑']))
                .badge_tone(waits.tone());
        }
        match self.tool {
            Some(tool) => running.show(ui, button, tool, self.shortcut),
            None => match self.shortcut {
                Some(c) => button.shortcut(c).show(ui).clicked(),
                None => button.show(ui).clicked(),
            },
        }
    }
}

/// Fetch, Pull and Publish/Push also go into More when the view tabs leave little room.
fn remote_tools(ui: &Ui, tab: &RepoTab, busy: bool, busy_reason: &str) -> Vec<Spare> {
    let snap = tab.snap.as_ref();
    let branch = snap.and_then(|s| s.current_branch());
    let has_remote = snap.is_some_and(|s| !s.remotes.is_empty());
    let remote_reason = if busy {
        busy_reason
    } else {
        "Add a remote first"
    };
    let branch_reason = if busy {
        busy_reason
    } else {
        "Check out a branch to push"
    };
    let remote = SpareGroup::Remote;
    let behind = branch.map_or(0, |b| b.behind);
    let ahead = branch.map_or(0, |b| b.ahead);
    let (strategy, _) = tab.pull_default();

    let fetch = Spare::new(remote, icon::ARROWS_CLOCKWISE, "Fetch")
        .tooltip("Fetch all remotes")
        .enabled(has_remote && !busy, remote_reason)
        .shortcut(Command::Fetch)
        .tool(Tool::Fetch)
        .action(Action::Fetch);
    let pull = Spare::new(remote, icon::ARROW_FAT_LINE_DOWN, "Pull")
        .tooltip(format!("Pull the current branch: {}", strategy.label()))
        .enabled(has_remote && !busy, remote_reason)
        .shortcut(Command::Pull)
        .tool(Tool::Pull)
        .action(Action::Pull)
        .badge((behind > 0).then(|| format!("↓{}", crate::number_format::count(ui, behind))));
    let last = if tab.is_local_only() {
        Spare::new(remote, icon::CLOUD_ARROW_UP, "Publish")
            .tooltip("This repository has no remote. Add one on GitHub or GitLab and push")
            .enabled(
                !busy && branch.is_some(),
                if busy {
                    busy_reason
                } else {
                    "Check out a branch to publish"
                },
            )
            .tool(Tool::Publish)
            .action(Action::Publish)
    } else {
        let publishes = snap
            .zip(branch)
            .is_some_and(|(s, b)| super::statusbar::push_publishes(s, b));
        let (label, tip) = if publishes {
            (
                "Publish",
                "Push this branch to a remote that does not have it",
            )
        } else {
            ("Push", "Push the current branch")
        };
        Spare::new(remote, icon::ARROW_FAT_LINE_UP, label)
            .tooltip(tip)
            .enabled(
                has_remote && !busy && branch.is_some(),
                if has_remote && branch.is_none() {
                    branch_reason
                } else {
                    remote_reason
                },
            )
            .shortcut(Command::Push)
            .tool(Tool::Push)
            .action(Action::Push)
            .badge((ahead > 0).then(|| format!("↑{}", crate::number_format::count(ui, ahead))))
    };
    vec![fetch, pull, last]
}

/// The tools after Push, in bar order.
fn spare_tools(tab: &RepoTab, busy: bool, busy_reason: &str) -> Vec<Spare> {
    use crate::views::dialogs::{Dialog, Start};
    let snap = tab.snap.as_ref();
    let branch = snap.and_then(|s| s.current_branch());
    let forge = tab.forge();
    let loading = "The repository is still loading";
    let or_busy = |reason: &'static str| if busy { busy_reason } else { reason };
    let mut tools = Vec::new();
    // Pull/merge request for a pushed branch.
    if let (Some((_, f)), Some(b)) = (forge, branch)
        && b.upstream.is_some()
        && !tab.is_default_branch(&b.name)
    {
        tools.push(
            Spare::new(
                SpareGroup::Remote,
                icon::GIT_PULL_REQUEST,
                f.kind.request_abbrev(),
            )
            .tooltip(format!(
                "Create a {} for {} on {}",
                f.kind.request_noun(),
                b.name,
                f.kind.name()
            ))
            .enabled(!busy, busy_reason)
            .action(Action::CreateRequest {
                source: b.name.clone(),
            }),
        );
    }
    let work = SpareGroup::Work;
    tools.push(
        Spare::new(work, icon::GIT_BRANCH, "Branch")
            .tooltip("New branch: a line of work in this folder. Use it for most changes")
            .enabled(snap.is_some(), loading)
            .shortcut(Command::NewBranch)
            .tool(Tool::Branch)
            .action(Action::OpenDialog(Dialog::new_branch_at(Start::Head))),
    );
    tools.push(
        Spare::new(work, icon::FOLDERS, "Worktree")
            .tooltip(
                "New worktree: a branch in a second folder, so this one stays as it is. Use it \
                 to work on two branches at once",
            )
            .enabled(snap.is_some() && !busy, or_busy(loading))
            .action(Action::OpenDialog(Dialog::new_worktree())),
    );
    tools.push(
        Spare::new(work, icon::GIT_MERGE, "Merge")
            .tooltip("Merge or rebase")
            .enabled(
                branch.is_some() && !busy,
                or_busy("Check out a branch to merge into"),
            )
            .shortcut(Command::MergeDialog)
            .tool(Tool::Merge)
            .action(Action::OpenDialog(Dialog::Merge {
                repo: tab.path.clone(),
                target: String::new(),
                rebase: false,
                mode: canopy_core::MergeMode::Default,
            })),
    );
    let dirty = snap.is_some_and(|s| !s.status.is_clean());
    let conflicts = snap.is_some_and(|s| !s.status.conflicted.is_empty());
    let no_stash = if conflicts {
        STASH_CONFLICTS
    } else {
        "Nothing to stash"
    };
    tools.push(
        Spare::new(work, icon::ARCHIVE, "Stash")
            .tooltip("Stash changes")
            .enabled(dirty && !conflicts && !busy, or_busy(no_stash))
            .shortcut(Command::Stash)
            .tool(Tool::Stash)
            .action(Action::OpenDialog(Dialog::Stash {
                message: String::new(),
                untracked: true,
            })),
    );
    let latest = snap.and_then(|s| s.stashes.first());
    let pop_tip = match latest {
        Some(st) => format!(
            "Apply \u{201c}{}\u{201d} and remove it from the stash list",
            st.message
        ),
        None => "Apply the latest stash and remove it from the stash list".to_owned(),
    };
    let mut pop = Spare::new(work, icon::TRAY_ARROW_UP, "Pop")
        .tooltip(pop_tip)
        .enabled(latest.is_some() && !busy, or_busy("No stashes"))
        .shortcut(Command::PopStash)
        .tool(Tool::Pop);
    if let Some(st) = latest {
        // By its commit: the stash the tooltip named, even if the list changed.
        pop = pop.action(Action::Op(Op::StashApplyCommit {
            oid: st.oid,
            pop: true,
        }));
    }
    tools.push(pop);
    let places = SpareGroup::Places;
    tools.push(
        Spare::new(places, icon::TERMINAL_WINDOW, "Terminal")
            .tooltip("Open a terminal here")
            .action(Action::OpenTerminal(tab.path.clone())),
    );
    tools.push(
        Spare::new(places, icon::FOLDER_OPEN, "Files")
            .tooltip("Show in file manager")
            .action(Action::OpenPath(tab.path.clone())),
    );
    if let Some((_, f)) = forge {
        tools.push(
            Spare::new(places, forge_icon(f.kind), f.kind.name())
                .tooltip(format!("Open {} on {}", f.path, f.kind.name()))
                .action(Action::OpenUrl(f.web_url())),
        );
    }
    tools
}

/// The rows of the More menu: the `hidden` tools in bar order, a separator between groups.
/// Returns the chosen tool's action.
fn more_items(m: &mut menu::Menu<'_>, hidden: &[Spare], running: &Running) -> Option<Action> {
    // At high zoom the full list can be taller than the window. Keep each group reachable in
    // a short submenu instead of letting the last menu rows fall past the screen.
    if m.ui.ctx().content_rect().height() < 350.0 && hidden.len() > 7 {
        let mut picked = None;
        for group in hidden.chunk_by(|left, right| left.group == right.group) {
            let Some(first) = group.first() else { continue };
            let (glyph, label) = match first.group {
                SpareGroup::Remote => (icon::CLOUD, "Remote actions"),
                SpareGroup::Work => (icon::GIT_BRANCH, "Repository actions"),
                SpareGroup::Places => (icon::FOLDER_OPEN, "Open in"),
            };
            if let Some(Some(action)) = m.submenu(glyph, label, |m| more_rows(m, group, running)) {
                picked = Some(action);
            }
        }
        return picked;
    }
    more_rows(m, hidden, running)
}

fn more_rows(m: &mut menu::Menu<'_>, hidden: &[Spare], running: &Running) -> Option<Action> {
    let mut picked = None;
    let mut group = None;
    for t in hidden {
        if group.is_some_and(|g| g != t.group) {
            m.separator();
        }
        group = Some(t.group);
        let spinning = t.tool.is_some() && running.tool == t.tool;
        let label = match t.badge.as_deref() {
            Some(badge) if badge.starts_with('↓') => {
                format!("{} ({} behind)", t.label, badge.trim_start_matches('↓'))
            }
            Some(badge) if badge.starts_with('↑') => {
                format!("{} ({} ahead)", t.label, badge.trim_start_matches('↑'))
            }
            _ => t.label.clone(),
        };
        let enabled = t.enabled && !spinning;
        let pull = t.tool == Some(Tool::Pull);
        let mut item = m
            .item(t.glyph, label)
            .enabled(enabled)
            .disabled_reason(if spinning {
                running.tip.clone()
            } else if pull && !enabled {
                format!("{} · {}", t.reason, t.tooltip)
            } else {
                t.reason.clone()
            });
        if let Some(c) = t.shortcut {
            item = item.shortcut(c);
        }
        let response = item.show(m.ui);
        if pull && enabled {
            response.ctx.accesskit_node_builder(response.id, |node| {
                node.set_description(t.tooltip.clone());
            });
            response.clone().kit_tooltip(t.tooltip.as_str()).show();
        }
        if response.clicked() {
            picked.clone_from(&t.action);
        }
    }
    picked
}

/// Where the tools after Push go this frame, from the widths they took when last shown.
struct Shelf {
    /// How many of the spare tools are on the bar; the rest are in the More menu.
    shown: usize,
    overflow: bool,
    /// The gap before the places group when everything fits.
    spacer: f32,
    /// The More button's width with its gap.
    more: f32,
    badge: bool,
    /// The whole bar's width with every tool shown, once every tool has been measured.
    full: Option<f32>,
}

/// The density's caption size, in whole points: it sets the tools' widths.
fn caption() -> u8 {
    crate::ui::saturate_u8(theme::metrics().tool_caption)
}

impl Shelf {
    fn tool_id(t: &Spare) -> Id {
        Id::new(("toolbar-tool-width", &t.label, t.bare, caption()))
    }
    fn divider_id() -> Id {
        Id::new(("toolbar-divider-width", caption()))
    }
    fn badge_id() -> Id {
        Id::new(("toolbar-badge-width", caption()))
    }
    fn more_id() -> Id {
        Id::new(("toolbar-more-width", caption()))
    }

    /// Lays out `tools` after `fixed` points of the bar, up to `end`; `badge` asks for the Local
    /// only badge after them. A tool not yet measured is shown, so it can be.
    fn plan(ctx: &egui::Context, tools: &[Spare], badge: bool, fixed: f32, end: f32) -> Self {
        let width = |id: Id| ctx.data(|d| d.get_temp::<f32>(id));
        let divider = width(Self::divider_id());
        let widths: Vec<Option<f32>> = tools.iter().map(|t| width(Self::tool_id(t))).collect();
        let badge_w = if badge {
            width(Self::badge_id()).zip(divider).map(|(b, d)| b + d)
        } else {
            Some(0.0)
        };
        let has_work = tools.iter().any(|t| t.group == SpareGroup::Work);
        let all: Option<f32> = widths
            .iter()
            .try_fold(0.0, |sum, w| w.map(|w| sum + w))
            .zip(if has_work { divider } else { Some(0.0) })
            .zip(badge_w)
            .map(|((tools, divider), badge)| tools + divider + badge + theme::SM);
        let Some(all) = all else {
            // Something has not been measured yet: show it all once (the pass is discarded).
            return Self {
                shown: tools.len(),
                overflow: false,
                spacer: theme::SM,
                more: 0.0,
                badge,
                full: None,
            };
        };
        let full = Some(fixed + all);
        if fixed + all <= end + 0.5 {
            let places: f32 = tools
                .iter()
                .zip(&widths)
                .filter(|(t, _)| t.group == SpareGroup::Places)
                .filter_map(|(_, w)| *w)
                .sum();
            let before = fixed + all - theme::SM - places - badge_w.unwrap_or(0.0);
            return Self {
                shown: tools.len(),
                overflow: false,
                spacer: (end - before - places - badge_w.unwrap_or(0.0)).max(theme::SM),
                more: 0.0,
                badge,
                full,
            };
        }
        let more = width(Self::more_id()).unwrap_or(0.0);
        let limit = end - more;
        let mut x = fixed;
        let mut group = None;
        let mut shown = 0;
        for (t, w) in tools.iter().zip(&widths) {
            let lead = if group != Some(t.group) && t.group != SpareGroup::Remote {
                divider.unwrap_or(0.0)
            } else {
                0.0
            };
            let w = w.unwrap_or(0.0);
            if x + lead + w > limit + 0.5 {
                break;
            }
            x += lead + w;
            group = Some(t.group);
            shown += 1;
        }
        Self {
            shown,
            overflow: true,
            spacer: 0.0,
            more,
            badge: false,
            full,
        }
    }
}

/// Repository status shares the tools' density and alignment, without a button or badge ground.
fn local_status(ui: &mut Ui) {
    let m = theme::metrics();
    let p = palette(ui.ctx());
    let glyph = ui.painter().layout_no_wrap(
        icon::CLOUD_SLASH.to_owned(),
        theme::icon_font(m.icon_tool, false),
        p.text_dim,
    );
    let caption = ui.painter().layout_no_wrap(
        "Local only".to_owned(),
        egui::FontId::new(m.tool_caption, theme::medium()),
        p.text_dim,
    );
    let width = glyph.size().x + m.tool_gap + caption.size().x + 2.0 * m.tool_pad;
    let (rect, response) = ui.allocate_exact_size(vec2(width, m.tool_height), Sense::hover());
    response.widget_info(|| WidgetInfo::labeled(WidgetType::Label, true, "Local only"));
    let left = rect.left() + m.tool_pad;
    let glyph_pos = pos2(left, rect.center().y - glyph.size().y / 2.0);
    let caption_pos = pos2(
        left + glyph.size().x + m.tool_gap,
        rect.center().y - caption.size().y / 2.0,
    );
    ui.painter().galley(glyph_pos, glyph, p.text_dim);
    ui.painter().galley(caption_pos, caption, p.text_dim);
    response
        .kit_tooltip("This repository has no remotes. Use Publish or Add remote to connect one.")
        .show();
}

/// The History / Changes / Requests switcher (design spec 4.8 ViewTabs): the kit's view tabs with
/// counts on the strong badge, each view's shortcut in its tooltip, Requests off (saying why)
/// without a GitHub or GitLab remote (`Err` holds the repository's remotes). A saved remote that
/// no longer matches stays reachable through Requests (`Ok` with no forge), without starting a request.
fn view_tabs(
    ui: &mut Ui,
    view: View,
    changes: usize,
    requests: Result<(Option<ForgeKind>, usize), Option<&[RemoteInfo]>>,
    compact: bool,
    actions: &mut Vec<Action>,
) {
    let (kind, n) = requests.unwrap_or((Some(ForgeKind::GitHub), 0));
    let reason = requests.err().map(requests_reason);
    let requests_label = match (compact, kind) {
        (true, _) | (false, None) => "Requests",
        (false, Some(ForgeKind::GitHub)) => "Pull requests",
        (false, Some(ForgeKind::GitLab)) => "Merge requests",
    };
    let options = [
        (View::History, icon::GRAPH, "History"),
        (View::Changes, icon::PENCIL_SIMPLE_LINE, "Changes"),
        (View::Requests, icon::GIT_PULL_REQUEST, requests_label),
    ];
    let commands = [Command::History, Command::Changes, Command::Requests];
    let mut chosen = view;
    let mut tabs = ViewTabs::with_icons(&mut chosen, &options)
        .compact(compact)
        .bare(true)
        .badge(1, changes)
        .badge(2, n)
        // The tools after the switcher keep their place as the counts come and go (a commit
        // empties Changes while the pointer is on Push).
        .badge_room(1)
        .label("View")
        .id_salt(VIEW_TABS)
        .option_enabled(2, requests.is_ok(), reason.as_deref());
    if requests.is_ok() {
        tabs = tabs.badge_room(2);
    }
    for (i, ((_, _, label), command)) in options.iter().zip(commands).enumerate() {
        tabs = tabs.option_tooltip(i, *label).option_shortcut(i, command);
    }
    if tabs.show(ui).changed() && chosen != view {
        actions.push(Action::SetView(chosen));
    }
    if compact {
        // Only the active view has its name: the room the longest name would take is kept, so the
        // tools stay where they are from one view to the next.
        let font = egui::FontId::new(theme::metrics().body_size, theme::medium());
        let name = |label: &str| {
            let color = egui::Color32::PLACEHOLDER;
            let name = ui
                .painter()
                .layout_no_wrap(label.to_owned(), font.clone(), color);
            name.size().x
        };
        let longest = options.iter().map(|(_, _, label)| name(label));
        let shown = options.iter().find(|(v, ..)| *v == view);
        let spare = longest.fold(0.0, f32::max) - shown.map_or(0.0, |(_, _, label)| name(label));
        ui.add_space(spare);
    }
}

/// Why Requests is off: the repository's `remotes` (`None` before they are loaded) include no
/// GitHub or GitLab remote.
fn requests_reason(remotes: Option<&[RemoteInfo]>) -> String {
    const SELF_HOSTED: &str = "For a self-hosted GitLab, list its host in Settings → Integrations.";
    match remotes {
        None => "Loading the repository's remotes.".into(),
        Some([]) => {
            "No remote. Add a GitHub or GitLab remote to use pull and merge requests.".into()
        }
        Some([only]) => format!(
            "Remote {} is not on GitHub or GitLab. {SELF_HOSTED}",
            only.name
        ),
        Some(several) => {
            let (shown, hidden) = several.split_at(several.len().min(3));
            let mut names: Vec<&str> = shown.iter().map(|r| r.name.as_str()).collect();
            let more = format!("{} more", hidden.len());
            if !hidden.is_empty() {
                names.push(&more);
            }
            let last = names.pop().unwrap_or_default();
            format!(
                "Remotes {} and {last} are not on GitHub or GitLab. {SELF_HOSTED}",
                names.join(", ")
            )
        }
    }
}

/// The view switcher's id salt.
const VIEW_TABS: &str = "view-tabs";

/// The open requests the list shows, when it says: all of it under Open, its open ones under All.
/// Under Closed, while it loads and after a failure it says nothing.
fn open_in_list(
    filter: StateFilter,
    list: Option<&Result<Arc<[RequestSummary]>, String>>,
) -> Option<usize> {
    match (filter, list?.as_ref().ok()?) {
        (StateFilter::Open, l) => Some(l.len()),
        (StateFilter::All, l) => Some(l.iter().filter(|r| r.state == RequestState::Open).count()),
        (StateFilter::Closed, _) => None,
    }
}

/// The operation that pops the latest stash, as the keyboard and the palette run it: by the
/// stash's commit, so a stash list that changed since the snapshot never pops another stash. With
/// no stash known, plain `git stash pop`, so git says why nothing happened.
pub fn pop_latest(tab: &RepoTab) -> Option<Op> {
    Some(match tab.snap.as_ref()?.stashes.first() {
        Some(latest) => Op::StashApplyCommit {
            oid: latest.oid,
            pop: true,
        },
        None => Op::StashApply {
            index: 0,
            pop: true,
        },
    })
}

/// The count on the Requests view: what the list says, else the last count it gave for this
/// repository, so the badge stays while the list reloads or shows closed requests. A failed list
/// clears it.
fn open_requests(ctx: &egui::Context, tab: &RepoTab) -> usize {
    let id = Id::new(("toolbar-open-requests", &tab.path));
    let list = tab.requests.list.as_ref();
    if matches!(list, Some(Err(_))) {
        ctx.data_mut(|d| d.remove_temp::<usize>(id));
        return 0;
    }
    match open_in_list(tab.requests.filter, list) {
        Some(n) => {
            ctx.data_mut(|d| d.insert_temp(id, n));
            n
        }
        None => ctx.data(|d| d.get_temp(id)).unwrap_or(0),
    }
}

/// An action-bar tool whose operation can be under way.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Tool {
    Fetch,
    Pull,
    Push,
    Publish,
    Branch,
    Merge,
    Stash,
    Pop,
}

/// The toolbar action that owns an operation, independent of its display wording.
fn tool_of(kind: &OpKind) -> Option<Tool> {
    Some(match kind {
        OpKind::Fetch => Tool::Fetch,
        OpKind::Pull => Tool::Pull,
        OpKind::Push | OpKind::ForcePush(_) => Tool::Push,
        OpKind::Stash => Tool::Stash,
        OpKind::Pop => Tool::Pop,
        OpKind::Merge | OpKind::Squash(_) => Tool::Merge,
        OpKind::Branch => Tool::Branch,
        OpKind::Publish => Tool::Publish,
        _ => return None,
    })
}

/// How a tool's operation ended, while the tool still shows it.
#[derive(Debug, Clone, PartialEq)]
struct Outcome {
    tool: Tool,
    ok: bool,
    /// When it ended, on the context's clock (`InputState::time`), as the kit's
    /// [`Operation::finished`] takes it.
    at: f64,
    /// "Fetched", "Could not push".
    tip: String,
}

impl Outcome {
    /// The outcome `finished` still shows `seconds` after it, at `now` on the context's clock,
    /// or `None` once [`motion::OUTCOME_HOLD`] has passed.
    fn after(finished: &Finished, seconds: f32, now: f64) -> Option<Self> {
        let tool = tool_of(&finished.kind)?;
        if seconds >= motion::OUTCOME_HOLD {
            return None;
        }
        let tip = crate::tab::outcome_title(&finished.label, finished.ok);
        Some(Self {
            tool,
            ok: finished.ok,
            at: now - f64::from(seconds),
            tip,
        })
    }

    fn operation(&self) -> Operation {
        Operation::finished(self.ok, self.at)
    }
}

/// The operation the action bar is running, or how the last one ended, as its tools show it
/// through the kit's [`Operation`] (a spinner, then a check or a warning mark, in place).
struct Running {
    tool: Option<Tool>,
    /// "Fetching…  Receiving objects: 45%".
    tip: String,
    outcome: Option<Outcome>,
}

impl Running {
    fn of(ctx: &egui::Context, tab: &RepoTab) -> Self {
        let job = tab.running.as_deref();
        let mut tip = job.map_or_else(String::new, |j| format!("{j}…"));
        if let Some(progress) = tab.progress.as_deref().filter(|_| job.is_some()) {
            let _ = write!(tip, "  {progress}");
        }
        let now = ctx.input(|i| i.time);
        let outcome = tab
            .finished
            .as_ref()
            .filter(|_| job.is_none())
            .and_then(|f| Outcome::after(f, f.at.elapsed().as_secs_f32(), now));
        Self {
            tool: job.and(tab.running_kind.as_ref()).and_then(tool_of),
            tip,
            outcome,
        }
    }

    /// Shows `button`, the `tool` with `shortcut`; returns whether it was clicked. While the
    /// tool's own operation runs it spins on the accent ground, its tooltip is the progress, and a
    /// click does nothing. Just after, the kit shows how it ended in the icon's place.
    fn show(&self, ui: &mut Ui, button: ToolButton, tool: Tool, shortcut: Option<Command>) -> bool {
        if self.tool == Some(tool) {
            let _ = button
                .enabled(true)
                .toggled(true)
                .operation(Operation::Running)
                .tooltip(self.tip.clone())
                .show(ui);
            return false;
        }
        let button = match shortcut {
            Some(c) => button.shortcut(c),
            None => button,
        };
        match self.outcome.as_ref().filter(|o| o.tool == tool) {
            Some(outcome) => button
                .operation(outcome.operation())
                .tooltip(outcome.tip.clone())
                .show(ui)
                .clicked(),
            None => button.show(ui).clicked(),
        }
    }
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;

    use egui::Rect;
    use egui::accesskit::{Node, Role};

    use super::*;
    use crate::settings::DiffPrefs;
    use crate::worker::Worker;

    const SCREEN: Rect = Rect::from_min_max(egui::Pos2::ZERO, pos2(1200.0, 100.0));

    fn context() -> egui::Context {
        let ctx = egui::Context::default();
        crate::ui::fonts::install(&ctx);
        ctx.enable_accesskit();
        ctx
    }

    /// One frame of `add` with `events`: what it painted and the AccessKit nodes it reported.
    fn frame(
        ctx: &egui::Context,
        events: Vec<egui::Event>,
        add: impl FnMut(&mut Ui),
    ) -> (Vec<egui::epaint::ClippedShape>, Vec<Node>) {
        frame_in(ctx, SCREEN, events, add)
    }

    /// [`frame`] on a `screen` of its own (room for a menu under the bar).
    fn frame_in(
        ctx: &egui::Context,
        screen: Rect,
        events: Vec<egui::Event>,
        add: impl FnMut(&mut Ui),
    ) -> (Vec<egui::epaint::ClippedShape>, Vec<Node>) {
        let mut add = add;
        let mut out = ctx.run_ui(
            egui::RawInput {
                screen_rect: Some(screen),
                events,
                ..Default::default()
            },
            |ui| add(ui),
        );
        out.textures_delta.clear();
        let nodes = out
            .platform_output
            .accesskit_update
            .map(|u| u.nodes.into_iter().map(|(_, n)| n).collect())
            .unwrap_or_default();
        (out.shapes, nodes)
    }

    fn node<'a>(nodes: &'a [Node], role: Role, label: &str) -> &'a Node {
        nodes
            .iter()
            .find(|n| n.role() == role && n.label() == Some(label))
            .unwrap_or_else(|| panic!("no {role:?} named {label}"))
    }

    fn node_rect(n: &Node) -> Rect {
        let b = n.bounds().expect("bounds");
        Rect::from_min_max(
            pos2(crate::ui::to_f32(b.x0), crate::ui::to_f32(b.y0)),
            pos2(crate::ui::to_f32(b.x1), crate::ui::to_f32(b.y1)),
        )
    }

    /// Where `text` was painted.
    fn text_rect(shapes: &[egui::epaint::ClippedShape], text: &str) -> Option<Rect> {
        fn find(shape: &egui::Shape, text: &str) -> Option<Rect> {
            match shape {
                egui::Shape::Text(t) if t.galley.text() == text => Some(t.visual_bounding_rect()),
                egui::Shape::Vec(v) => v.iter().find_map(|s| find(s, text)),
                _ => None,
            }
        }
        shapes.iter().find_map(|c| find(&c.shape, text))
    }

    fn click(at: egui::Pos2) -> Vec<egui::Event> {
        let mut events = vec![egui::Event::PointerMoved(at)];
        for pressed in [true, false] {
            events.push(egui::Event::PointerButton {
                pos: at,
                button: egui::PointerButton::Primary,
                pressed,
                modifiers: egui::Modifiers::default(),
            });
        }
        events
    }

    fn repo_tab(name: &str) -> RepoTab {
        let (worker, _, _) = Worker::detached();
        RepoTab::with_worker(PathBuf::from(name), 100, DiffPrefs::default(), worker)
    }

    #[test]
    fn view_labels_fit_their_controls_with_counts() {
        let ctx = context();
        let (shapes, nodes) = frame(&ctx, Vec::new(), |ui| {
            view_tabs(
                ui,
                View::Requests,
                123,
                Ok((Some(ForgeKind::GitLab), 123)),
                false,
                &mut Vec::new(),
            );
        });
        for label in ["History", "Changes", "Merge requests"] {
            let control = node_rect(node(&nodes, Role::RadioButton, label));
            let text = text_rect(&shapes, label).expect("view label");
            assert!(control.contains_rect(text), "{label} overflows its control");
        }
    }

    #[test]
    fn the_request_view_remains_reachable_to_repair_a_saved_remote() {
        let ctx = context();
        let mut actions = Vec::new();
        let draw = |ui: &mut Ui, actions: &mut Vec<Action>| {
            view_tabs(ui, View::History, 0, Ok((None, 0)), false, actions);
        };
        let (_, nodes) = frame(&ctx, Vec::new(), |ui| draw(ui, &mut actions));
        let requests = node(&nodes, Role::RadioButton, "Requests");
        assert!(
            !requests.is_disabled(),
            "Requests can open its repair screen"
        );
        let at = node_rect(requests).center();
        frame(&ctx, click(at), |ui| draw(ui, &mut actions));
        assert!(matches!(
            actions.as_slice(),
            [Action::SetView(View::Requests)]
        ));
    }

    /// The bar itself keeps the Requests view open when the saved remote is gone.
    #[test]
    fn the_bar_offers_requests_when_the_saved_remote_is_gone() {
        use canopy_core::forge::Forge;
        use canopy_core::model::RepoSnapshot;

        let forge = Forge::parse("https://github.com/example/project.git", &[]).unwrap();
        let pin = crate::settings::HostingRemote::new("gone", &forge);
        for (pin, enabled) in [(None, false), (Some(&pin), true)] {
            let ctx = context();
            let mut tab = repo_tab("alpha");
            tab.snap = Some(Arc::new(RepoSnapshot::default()));
            tab.set_hosting_remote(pin);
            tab.update_forges(&[]);
            let (_, nodes) = frame(&ctx, Vec::new(), |ui| {
                actions_bar(ui, &tab, &mut Vec::new());
            });
            let requests = nodes
                .iter()
                .find(|node| {
                    node.role() == Role::RadioButton
                        && node.label().is_some_and(|l| l.ends_with("equests"))
                })
                .expect("the Requests view");
            assert_eq!(!requests.is_disabled(), enabled);
        }
    }

    /// usersim F6: the tools after the switcher stay put as the Changes and Requests counts come
    /// and go (a commit empties Changes while the pointer is on Push).
    #[test]
    fn the_switcher_keeps_its_width_as_the_counts_come_and_go() {
        let ctx = context();
        let right = |changes: usize, requests: usize| {
            let mut edge = 0.0;
            for _ in 0..2 {
                frame(&ctx, Vec::new(), |ui| {
                    view_tabs(
                        ui,
                        View::History,
                        changes,
                        Ok((Some(ForgeKind::GitHub), requests)),
                        false,
                        &mut Vec::new(),
                    );
                    edge = ui.min_rect().right();
                });
            }
            edge
        };
        let edges: Vec<f32> = [(0, 0), (4, 0), (12, 3), (0, 12), (99, 99), (150, 150)]
            .iter()
            .map(|(c, r)| right(*c, *r))
            .collect();
        assert!(
            edges.iter().all(|e| (e - edges[0]).abs() < 0.5),
            "the switcher's right edge moved: {edges:?}"
        );
    }

    #[test]
    fn requests_without_a_forge_cannot_be_chosen() {
        let ctx = context();
        let mut actions = Vec::new();
        let mut nodes = Vec::new();
        for _ in 0..2 {
            nodes = frame(&ctx, Vec::new(), |ui| {
                view_tabs(ui, View::History, 0, Err(Some(&[])), false, &mut actions);
            })
            .1;
        }
        let requests = node(&nodes, Role::RadioButton, "Pull requests");
        assert!(requests.is_disabled(), "Requests is spoken as unavailable");
        let at = node_rect(requests).center();
        let _ = frame(&ctx, click(at), |ui| {
            view_tabs(ui, View::History, 0, Err(Some(&[])), false, &mut actions);
        });
        assert!(actions.is_empty(), "{actions:?}");
    }

    fn remote(name: &str) -> RemoteInfo {
        RemoteInfo {
            name: name.into(),
            url: Some(format!("https://example.com/{name}.git")),
            default_branch: None,
        }
    }

    /// #218, #222: Requests says once what is missing and what to do, naming the remotes it looked
    /// at, and does not claim there is no remote before they are loaded.
    #[test]
    fn a_disabled_requests_tab_says_what_is_missing() {
        let ctx = context();
        let hint = "list its host in Settings → Integrations.";
        let four = ["origin", "upstream", "fork", "backup"].map(remote);
        for (remotes, says) in [
            (None, "Loading the repository's remotes.".to_owned()),
            (
                Some(&[][..]),
                "No remote. Add a GitHub or GitLab remote to use pull and merge requests."
                    .to_owned(),
            ),
            (
                Some(&four[..1]),
                format!(
                    "Remote origin is not on GitHub or GitLab. For a self-hosted GitLab, {hint}"
                ),
            ),
            (
                Some(&four[..2]),
                format!(
                    "Remotes origin and upstream are not on GitHub or GitLab. For a self-hosted GitLab, {hint}"
                ),
            ),
            (
                Some(&four[..]),
                format!(
                    "Remotes origin, upstream, fork and 1 more are not on GitHub or GitLab. For a self-hosted GitLab, {hint}"
                ),
            ),
        ] {
            let mut nodes = Vec::new();
            for _ in 0..2 {
                nodes = frame(&ctx, Vec::new(), |ui| {
                    view_tabs(ui, View::History, 0, Err(remotes), false, &mut Vec::new());
                })
                .1;
            }
            let why = node(&nodes, Role::RadioButton, "Pull requests")
                .description()
                .unwrap_or_default();
            assert_eq!(why, says, "{remotes:?}");
        }
    }

    #[test]
    fn a_click_on_another_view_switches_to_it() {
        let ctx = context();
        let mut actions = Vec::new();
        let mut nodes = Vec::new();
        for _ in 0..2 {
            nodes = frame(&ctx, Vec::new(), |ui| {
                view_tabs(ui, View::History, 4, Err(Some(&[])), false, &mut actions);
            })
            .1;
        }
        let at = node_rect(node(&nodes, Role::RadioButton, "Changes")).center();
        let _ = frame(&ctx, click(at), |ui| {
            view_tabs(ui, View::History, 4, Err(Some(&[])), false, &mut actions);
        });
        assert!(
            matches!(actions.as_slice(), [Action::SetView(View::Changes)]),
            "{actions:?}"
        );
    }

    fn summary(number: u64, state: RequestState) -> RequestSummary {
        RequestSummary {
            number,
            title: format!("Request {number}"),
            author: "maya".into(),
            state,
            draft: false,
            source_branch: "topic".into(),
            target_branch: "main".into(),
            from_fork: false,
            created_at: 0,
            updated_at: 0,
            web_url: String::new(),
            labels: Vec::new(),
            description: String::new(),
            comment_count: None,
            rollup: None,
        }
    }

    /// Fixture F7: the Requests count is the open requests, whichever filter the list shows.
    #[test]
    fn the_open_count_comes_from_open_and_all_lists_only() {
        let list: Arc<[RequestSummary]> = vec![
            summary(1, RequestState::Open),
            summary(2, RequestState::Merged),
            summary(3, RequestState::Open),
            summary(4, RequestState::Closed),
        ]
        .into();
        let ok = Ok(Arc::clone(&list));
        assert_eq!(open_in_list(StateFilter::Open, Some(&ok)), Some(4));
        assert_eq!(open_in_list(StateFilter::All, Some(&ok)), Some(2));
        assert_eq!(open_in_list(StateFilter::Closed, Some(&ok)), None);
        assert_eq!(open_in_list(StateFilter::Open, None), None);
        assert_eq!(
            open_in_list(StateFilter::Open, Some(&Err("401".into()))),
            None
        );
    }

    /// Fixture F7: the badge keeps the last count while the list reloads or shows closed ones,
    /// and a failed list clears it.
    #[test]
    fn the_requests_badge_survives_loading_and_the_closed_filter() {
        let ctx = context();
        let mut tab = repo_tab("alpha");
        let open: Arc<[RequestSummary]> = vec![
            summary(1, RequestState::Open),
            summary(2, RequestState::Open),
        ]
        .into();
        tab.requests.filter = StateFilter::Open;
        tab.requests.list = Some(Ok(open));
        assert_eq!(open_requests(&ctx, &tab), 2);
        tab.requests.list = None;
        assert_eq!(open_requests(&ctx, &tab), 2, "loading");
        tab.requests.filter = StateFilter::Closed;
        tab.requests.list = Some(Ok(vec![summary(3, RequestState::Merged)].into()));
        assert_eq!(open_requests(&ctx, &tab), 2, "closed filter");
        tab.requests.list = Some(Err("Not Found".into()));
        assert_eq!(open_requests(&ctx, &tab), 0, "failed");
        tab.requests.list = None;
        assert_eq!(open_requests(&ctx, &tab), 0, "a failure forgets the count");
    }

    /// Each running operation's kind lights the tool that started it, independent of its label.
    #[test]
    fn running_operations_map_to_their_tools() {
        use canopy_core::MergeMode;
        use canopy_core::ops::PullStrategy;
        let cases = [
            (
                Op::Fetch {
                    prune: false,
                    quiet: false,
                },
                Some(Tool::Fetch),
            ),
            (
                Op::Pull {
                    strategy: PullStrategy::default(),
                    follow_config: true,
                    prune: true,
                    checked: None,
                },
                Some(Tool::Pull),
            ),
            (Op::Push, Some(Tool::Push)),
            (
                Op::ForcePush(canopy_core::PushTarget {
                    branch: "main".into(),
                    remote: "origin".into(),
                    dest: "main".into(),
                    dest_ref: "refs/heads/main".into(),
                    seen: None,
                }),
                Some(Tool::Push),
            ),
            (
                Op::StashSave {
                    message: None,
                    untracked: true,
                },
                Some(Tool::Stash),
            ),
            (
                Op::StashApply {
                    index: 0,
                    pop: true,
                },
                Some(Tool::Pop),
            ),
            (
                Op::StashApply {
                    index: 0,
                    pop: false,
                },
                None,
            ),
            (
                Op::StashApplyCommit {
                    oid: canopy_core::Oid::ZERO_SHA1,
                    pop: true,
                },
                Some(Tool::Pop),
            ),
            (
                Op::StashApplyCommit {
                    oid: canopy_core::Oid::ZERO_SHA1,
                    pop: false,
                },
                None,
            ),
            (
                Op::Merge("topic".into(), MergeMode::Default),
                Some(Tool::Merge),
            ),
            (
                Op::Merge("topic".into(), MergeMode::Squash),
                Some(Tool::Merge),
            ),
            (Op::Rebase("main".into()), Some(Tool::Merge)),
            (
                Op::CreateBranch {
                    name: "topic".into(),
                    start: None,
                    checkout: true,
                },
                Some(Tool::Branch),
            ),
            (
                Op::AddRemote {
                    name: "origin".into(),
                    url: "https://example.com/r.git".into(),
                },
                Some(Tool::Publish),
            ),
            (
                Op::PushTag {
                    remote: "origin".into(),
                    tag: "v1".into(),
                },
                None,
            ),
            (
                Op::Commit {
                    message: "m".into(),
                    amend: false,
                    signoff: false,
                },
                None,
            ),
        ];
        for (op, tool) in cases {
            assert_eq!(tool_of(&op.kind()), tool, "{}", op.label());
        }
    }

    /// V30: the running tool spins and swallows clicks; the others act as usual.
    #[test]
    fn the_running_tool_spins_and_ignores_clicks() {
        let ctx = context();
        let running = Running {
            tool: Some(Tool::Fetch),
            tip: "Fetching…".into(),
            outcome: None,
        };
        let idle = Running {
            tool: None,
            tip: String::new(),
            outcome: None,
        };
        let fetch = || ToolButton::new(icon::ARROWS_CLOCKWISE, "Fetch");
        for (state, expected) in [(&running, false), (&idle, true)] {
            let mut nodes = Vec::new();
            for _ in 0..2 {
                nodes = frame(&ctx, Vec::new(), |ui| {
                    let _ = state.show(ui, fetch(), Tool::Fetch, None);
                })
                .1;
            }
            let at = node_rect(node(&nodes, Role::Button, "Fetch")).center();
            let mut clicked = false;
            let _ = frame(&ctx, click(at), |ui| {
                clicked |= state.show(ui, fetch(), Tool::Fetch, None);
            });
            assert_eq!(clicked, expected);
            // Let the click end before the next case.
            let _ = frame(&ctx, Vec::new(), |_| {});
        }
    }

    /// H1 (kit-b F1): the title bar's tabs are the kit's: a tab list with each repository, and a
    /// busy one keeps its width instead of overlapping the next.
    #[test]
    fn the_title_bar_tabs_announce_each_repository_and_a_busy_one_keeps_its_room() {
        let ctx = context();
        let mut alpha = repo_tab("alpha");
        alpha.running = Some("Fetching".into());
        let tabs = [alpha, repo_tab("beta")];
        let mut actions = Vec::new();
        let (shapes, nodes) = frame(&ctx, Vec::new(), |ui| {
            super::tabs(
                ui,
                &tabs,
                1,
                ThemeId::Midnight,
                false,
                crate::settings::ContrastPref::System,
                &mut actions,
            );
        });
        assert!(
            nodes
                .iter()
                .any(|n| n.role() == Role::TabList && n.label() == Some("Repositories"))
        );
        assert!(
            nodes
                .iter()
                .any(|n| n.role() == Role::Tab && n.label().is_some_and(|l| l.starts_with("beta"))),
            "the tab is spoken"
        );
        let a = text_rect(&shapes, "alpha").expect("alpha");
        let b = text_rect(&shapes, "beta").expect("beta");
        assert!(
            a.right() + 40.0 < b.left(),
            "the busy tab overlaps the next: {a:?} {b:?}"
        );
    }

    /// The strip's tools take Tab from left to right, the way they read: search, theme, settings,
    /// keyboard shortcuts.
    #[test]
    fn the_title_bar_tools_take_tab_from_left_to_right() {
        let ctx = context();
        let tabs = [repo_tab("alpha")];
        let mut show = |ui: &mut Ui| {
            super::tabs(
                ui,
                &tabs,
                0,
                ThemeId::Midnight,
                false,
                crate::settings::ContrastPref::System,
                &mut Vec::new(),
            );
        };
        for _ in 0..3 {
            frame(&ctx, Vec::new(), &mut show);
        }
        let mut stops = Vec::new();
        for _ in 0..12 {
            frame(
                &ctx,
                crate::ui::kit::testkit::key(egui::Key::Tab),
                &mut show,
            );
            frame(&ctx, Vec::new(), &mut show);
            if let Some(r) = ctx
                .memory(egui::Memory::focused)
                .and_then(|id| ctx.read_response(id))
            {
                stops.push(r.rect.center().x);
            }
        }
        // The tools sit at the right; the tabs and the + are to their left.
        let tools: Vec<_> = stops
            .iter()
            .copied()
            .filter(|x| *x > 500.0)
            .take(4)
            .collect();
        assert!(
            tools.len() == 4 && tools.windows(2).all(|w| w[0] < w[1]),
            "Tab runs against the reading order: {stops:?}"
        );
    }

    /// The search button is drawn as a text field, which a screen reader must not meet as an empty,
    /// disabled one with no name.
    #[test]
    fn every_control_in_the_title_bar_has_a_name() {
        let ctx = context();
        let tabs = [repo_tab("alpha")];
        let (unnamed, names) = crate::views::control_names(&ctx, |ui| {
            super::tabs(
                ui,
                &tabs,
                0,
                ThemeId::Midnight,
                false,
                crate::settings::ContrastPref::System,
                &mut Vec::new(),
            );
        });
        assert!(names.iter().any(|n| n == "Search commands"), "{names:?}");
        assert_eq!(unnamed, Vec::<String>::new());
    }

    #[test]
    fn a_clicked_title_bar_button_leaves_the_arrow_keys_to_the_list() {
        use crate::ui::kit::testkit::{key, press, release};

        for width in [1200.0, 900.0] {
            for label in [
                "Search commands",
                "Settings",
                "Keyboard shortcuts",
                "Open repository",
            ] {
                let ctx = context();
                let screen = Rect::from_min_max(egui::Pos2::ZERO, pos2(width, 650.0));
                let repo = [repo_tab("alpha")];
                let mut palette = crate::ui::palette::CommandPalette::<Action>::default();
                let mut draw = |events| {
                    let mut actions = Vec::new();
                    let (_, nodes) = frame_in(&ctx, screen, events, |ui| {
                        tabs(
                            ui,
                            &repo,
                            0,
                            ThemeId::Midnight,
                            false,
                            crate::settings::ContrastPref::System,
                            &mut actions,
                        );
                        let _ = palette.show(ui.ctx());
                    });
                    if matches!(actions.as_slice(), [Action::Palette]) {
                        palette.open();
                    }
                    (nodes, actions, palette.open)
                };
                draw(Vec::new());
                let (nodes, _, _) = draw(Vec::new());
                let at = node_rect(node(&nodes, Role::Button, label)).center();
                assert_eq!(ctx.memory(egui::Memory::focused), None);
                draw(press(at));
                let (_, actions, _) = draw(release(at));
                assert!(
                    matches!(
                        (label, actions.as_slice()),
                        ("Search commands", [Action::Palette])
                            | ("Settings", [Action::Settings])
                            | ("Keyboard shortcuts", [Action::Cheatsheet])
                            | ("Open repository", [Action::OpenDialog(_)])
                    ),
                    "{width}px: did not open {label}: {actions:?}"
                );
                if label == "Search commands" {
                    assert!(draw(Vec::new()).2, "{width}px: palette did not open");
                    draw(Vec::new());
                    assert!(!draw(key(egui::Key::Escape)).2, "Escape closes Search");
                    draw(Vec::new());
                    draw(Vec::new());
                }
                assert_eq!(
                    ctx.memory(egui::Memory::focused),
                    None,
                    "{width}px: with {label} focused, Down and Enter act on the toolbar"
                );
            }
        }
    }

    /// A repository's tab shows the icon chosen for it in its settings, not always the folder.
    #[test]
    fn a_title_bar_tab_shows_the_repository_icon() {
        let ctx = context();
        let mut alpha = repo_tab("alpha");
        alpha.icon = crate::tab::tab_icon(Some("code"));
        let tabs = [alpha];
        let mut actions = Vec::new();
        let (shapes, _) = frame(&ctx, Vec::new(), |ui| {
            super::tabs(
                ui,
                &tabs,
                0,
                ThemeId::Midnight,
                false,
                crate::settings::ContrastPref::System,
                &mut actions,
            );
        });
        assert!(
            text_rect(&shapes, egui_phosphor::regular::CODE).is_some(),
            "the chosen icon"
        );
        assert!(
            text_rect(&shapes, egui_phosphor::regular::FOLDER_SIMPLE).is_none(),
            "the default folder instead of the chosen icon"
        );
    }

    /// Override O1: how an operation ended holds on its tool for `motion::OUTCOME_HOLD`, as
    /// the kit's operation state, then is gone.
    #[test]
    fn an_outcome_holds_on_its_tool_then_ends() {
        let done = Finished {
            label: "Fetching".into(),
            kind: OpKind::Fetch,
            ok: true,
            at: std::time::Instant::now(),
        };
        let held = Outcome::after(&done, motion::OUTCOME_HOLD / 2.0, 10.0).expect("held");
        assert_eq!(held.tool, Tool::Fetch);
        assert_eq!(
            held.operation(),
            Operation::Succeeded {
                at: 10.0 - f64::from(motion::OUTCOME_HOLD / 2.0)
            }
        );
        assert_eq!(held.tip, "Fetched");
        assert!(
            Outcome::after(&done, motion::OUTCOME_HOLD, 10.0).is_none(),
            "gone"
        );
        let failed = Finished {
            label: "Pushing".into(),
            kind: OpKind::Push,
            ok: false,
            ..done
        };
        let shown = Outcome::after(&failed, 0.0, 3.0).expect("shown");
        assert_eq!(shown.tool, Tool::Push);
        assert_eq!(shown.operation(), Operation::Failed { at: 3.0 });
        assert_eq!(shown.tip, "Could not push");
        let other = Finished {
            label: "Committing".into(),
            kind: OpKind::Commit,
            ok: true,
            at: std::time::Instant::now(),
        };
        assert!(Outcome::after(&other, 0.0, 0.0).is_none(), "not a tool");
    }

    /// Override O1, end to end from the worker's events: busy while it runs, then failed on the
    /// same tool; a quiet (auto) fetch leaves no mark.
    #[test]
    fn the_worker_events_drive_the_tool_from_busy_to_its_outcome() {
        use crate::worker::{Event, OpKind};
        let ctx = context();
        let (worker, events, _jobs) = Worker::detached();
        let mut tab =
            RepoTab::with_worker(PathBuf::from("alpha"), 100, DiffPrefs::default(), worker);
        events
            .send(Event::OpStarted {
                label: "Fetching".into(),
                kind: OpKind::Fetch,
            })
            .expect("started");
        tab.poll(&[]);
        let busy = Running::of(&ctx, &tab);
        assert_eq!(busy.tool, Some(Tool::Fetch));
        assert!(busy.outcome.is_none());
        events
            .send(Event::OpFinished {
                label: "Fetching".into(),
                kind: OpKind::Fetch,
                announce: true,
                result: Err("fatal: unable to access".into()),
            })
            .expect("finished");
        tab.poll(&[]);
        let after = Running::of(&ctx, &tab);
        assert_eq!(after.tool, None);
        let outcome = after.outcome.expect("outcome");
        assert_eq!(outcome.tool, Tool::Fetch);
        assert!(matches!(outcome.operation(), Operation::Failed { .. }));

        let (worker, events, _jobs) = Worker::detached();
        let mut quiet =
            RepoTab::with_worker(PathBuf::from("beta"), 100, DiffPrefs::default(), worker);
        events
            .send(Event::OpFinished {
                label: "Fetching".into(),
                kind: OpKind::Fetch,
                announce: false,
                result: Ok(String::new()),
            })
            .expect("finished");
        quiet.poll(&[]);
        assert!(Running::of(&ctx, &quiet).outcome.is_none());
    }

    #[test]
    fn pull_and_push_badges_respect_the_number_format() {
        use crate::number_format::{NumberFormat, set_for_frame};

        let slot = Rect::from_min_size(egui::Pos2::ZERO, vec2(640.0, 60.0));
        for density in [theme::Density::Comfortable, theme::Density::Dense] {
            for (format, ahead, behind, push, pull) in [
                (
                    NumberFormat::Plain,
                    2345,
                    1234,
                    Some("↑2345"),
                    Some("↓1234"),
                ),
                (
                    NumberFormat::Comma,
                    2345,
                    1234,
                    Some("↑2,345"),
                    Some("↓1,234"),
                ),
                (
                    NumberFormat::Dot,
                    2345,
                    1234,
                    Some("↑2.345"),
                    Some("↓1.234"),
                ),
                (NumberFormat::Dot, 0, 0, None, None),
            ] {
                let ctx = context();
                theme::apply(
                    &ctx,
                    ThemeId::Midnight,
                    theme::Appearance {
                        density,
                        ..theme::Appearance::STILL
                    },
                );
                set_for_frame(&ctx, format);
                let mut tab = repo_tab("alpha");
                tab.snap = Some(Arc::new(canopy_core::RepoSnapshot {
                    remotes: vec![remote("origin")],
                    branches: vec![canopy_core::BranchInfo {
                        name: "main".into(),
                        target: None,
                        is_head: true,
                        upstream: Some("origin/main".into()),
                        ahead,
                        behind,
                        worktree: None,
                    }],
                    ..Default::default()
                }));

                let mut show = |ui: &mut Ui| {
                    ui.scope_builder(egui::UiBuilder::new().max_rect(slot), |ui| {
                        actions_bar(ui, &tab, &mut Vec::new());
                    });
                };
                for _ in 0..2 {
                    frame(&ctx, Vec::new(), &mut show);
                }
                let (shapes, nodes) = frame(&ctx, Vec::new(), &mut show);
                for (name, expected, zero) in [("Push", push, "0"), ("Pull", pull, "0")] {
                    let button = node_rect(node(&nodes, Role::Button, name));
                    assert!(slot.contains_rect(button), "{name} is cut at {density:?}");
                    if let Some(expected) = expected {
                        // The count alone: the tool's own arrow says which way.
                        let expected = expected.trim_start_matches(['↑', '↓']);
                        let badge = text_rect(&shapes, expected)
                            .unwrap_or_else(|| panic!("missing {name} badge {expected}"));
                        assert!(
                            button.contains_rect(badge),
                            "{expected} is cut at {density:?}"
                        );
                    } else {
                        assert!(text_rect(&shapes, zero).is_none(), "zero {name} badge");
                    }
                }
            }
        }
    }

    #[test]
    fn remote_counts_and_pull_strategy_remain_readable_in_more() {
        use crate::number_format::{NumberFormat, set_for_frame};
        let ctx = context();
        theme::apply(&ctx, ThemeId::Midnight, theme::Appearance::STILL);
        set_for_frame(&ctx, NumberFormat::Comma);
        let mut tab = repo_tab("alpha");
        tab.view = View::Requests;
        tab.snap = Some(Arc::new(canopy_core::RepoSnapshot {
            remotes: vec![remote("origin")],
            branches: vec![canopy_core::BranchInfo {
                name: "main".into(),
                target: None,
                is_head: true,
                upstream: Some("origin/main".into()),
                ahead: 2_345,
                behind: 1_234,
                worktree: None,
            }],
            ..Default::default()
        }));
        let screen = Rect::from_min_max(egui::Pos2::ZERO, pos2(450.0, 460.0));
        let slot = Rect::from_min_size(egui::Pos2::ZERO, vec2(415.0, 60.0));
        let mut show = |ui: &mut Ui| {
            ui.scope_builder(egui::UiBuilder::new().max_rect(slot), |ui| {
                actions_bar(ui, &tab, &mut Vec::new());
            });
        };
        for _ in 0..3 {
            frame_in(&ctx, screen, Vec::new(), &mut show);
        }
        let (shapes, nodes) = frame_in(&ctx, screen, Vec::new(), &mut show);
        let more = node_rect(node(&nodes, Role::Button, "More actions"));
        assert!(slot.contains_rect(more));
        frame_in(&ctx, screen, click(more.center()), &mut show);
        let (_, menu) = frame_in(&ctx, screen, Vec::new(), &mut show);
        let mut pull_in_more = false;
        for (badge, label) in [
            ("↓1,234", "Pull (1,234 behind)"),
            ("↑2,345", "Push (2,345 ahead)"),
        ] {
            if text_rect(&shapes, badge).is_some_and(|rect| slot.contains_rect(rect)) {
                continue;
            }
            let item = menu
                .iter()
                .find(|item| item.label() == Some(label))
                .unwrap_or_else(|| panic!("{label} is missing from More"));
            if label.starts_with("Pull") {
                assert_eq!(
                    item.description(),
                    Some("Pull the current branch: Fast-forward only")
                );
                pull_in_more = true;
            }
        }
        assert!(pull_in_more, "fixture exercises the Pull policy in More");
    }

    /// F15: in a narrow window every action is either shown whole on the bar or listed in the
    /// More menu at its right end, whichever view is active. The view switcher never leaves the
    /// bar, and the remote tools are the last to.
    #[test]
    fn every_action_is_on_the_bar_or_in_the_more_menu() {
        const MOVABLE: [&str; 7] = [
            "Branch", "Worktree", "Merge", "Stash", "Pop", "Terminal", "Files",
        ];
        const REMOTE: [&str; 3] = ["Fetch", "Pull", "Publish"];
        let screen = Rect::from_min_max(egui::Pos2::ZERO, pos2(1500.0, 700.0));
        for density in [theme::Density::Comfortable, theme::Density::Dense] {
            for (width, view) in [
                1440.0, 900.0, 760.0, 640.0, 600.0, 560.0, 520.0, 480.0, 415.0,
            ]
            .into_iter()
            .flat_map(|width| [View::History, View::Requests].map(|view| (width, view)))
            {
                let ctx = context();
                theme::apply(
                    &ctx,
                    ThemeId::Midnight,
                    theme::Appearance {
                        density,
                        ..theme::Appearance::STILL
                    },
                );
                let mut tab = repo_tab("alpha");
                tab.snap = Some(Arc::new(canopy_core::RepoSnapshot::default()));
                tab.view = view;
                let mut show = |ui: &mut Ui| {
                    let slot = Rect::from_min_size(egui::Pos2::ZERO, vec2(width, 60.0));
                    ui.scope_builder(egui::UiBuilder::new().max_rect(slot), |ui| {
                        actions_bar(ui, &tab, &mut Vec::new());
                    });
                };
                let mut out = (Vec::new(), Vec::new());
                for _ in 0..3 {
                    out = frame_in(&ctx, screen, Vec::new(), &mut show);
                }
                let (_, nodes) = out;
                // A disabled tool is announced as "Pop, unavailable".
                let named = |n: &Node, label: &str| {
                    n.label()
                        .is_some_and(|l| l == label || l.starts_with(&format!("{label},")))
                };
                let on_bar = |label: &str| {
                    nodes.iter().any(|n| {
                        named(n, label)
                            && n.bounds().is_some()
                            && node_rect(n).right() <= width + 0.5
                            && node_rect(n).bottom() <= 60.5
                    })
                };
                assert!(on_bar("History"), "view switch left the bar at {width}");
                if width >= 480.0 {
                    for label in REMOTE {
                        assert!(
                            on_bar(label),
                            "{label} left the bar at {width} ({density:?})"
                        );
                    }
                }
                let more = nodes
                    .iter()
                    .find(|n| n.label() == Some("More actions"))
                    .map(node_rect);
                let listed: Vec<Node> = more.map_or_else(Vec::new, |more| {
                    assert!(
                        more.right() <= width + 0.5,
                        "More is cut at {width} ({density:?})"
                    );
                    frame_in(&ctx, screen, click(more.center()), &mut show);
                    let (_, open) = frame_in(&ctx, screen, Vec::new(), &mut show);
                    open.into_iter()
                        .filter(|n| n.role() == Role::MenuItem)
                        .collect()
                });
                for label in MOVABLE.into_iter().chain(REMOTE) {
                    // With its label or as an icon named by its tooltip.
                    let shown = on_bar(label);
                    let in_menu = listed.iter().any(|n| named(n, label));
                    assert!(
                        shown != in_menu,
                        "{label} at {width} ({density:?}): on the bar {shown}, in the menu \
                         {in_menu}"
                    );
                }
                if width >= 1440.0 {
                    assert!(more.is_none(), "a wide bar has a More menu ({density:?})");
                }
                if width <= 415.0 {
                    assert!(more.is_some(), "no More menu at {width} ({density:?})");
                }
            }
        }
    }

    /// A tool keeps its own id whatever the width, and More never takes a tool's: focus on More
    /// must not pass to Pop when the window widens and Pop comes back (Enter would pop a stash).
    #[test]
    fn every_tool_keeps_its_own_id_at_every_width() {
        let screen = Rect::from_min_max(egui::Pos2::ZERO, pos2(1500.0, 700.0));
        let mut owners: std::collections::HashMap<egui::accesskit::NodeId, String> =
            std::collections::HashMap::new();
        let ctx = context();
        theme::apply(&ctx, ThemeId::Midnight, theme::Appearance::STILL);
        let mut tab = repo_tab("alpha");
        tab.snap = Some(Arc::new(canopy_core::RepoSnapshot::default()));
        for width in [1440.0, 900.0, 760.0, 640.0, 560.0, 900.0, 1440.0] {
            let mut out = None;
            for _ in 0..3 {
                if let Some(mut old) = out.take() {
                    let old: &mut egui::FullOutput = &mut old;
                    old.textures_delta.clear();
                }
                out = Some(ctx.run_ui(
                    egui::RawInput {
                        screen_rect: Some(screen),
                        ..Default::default()
                    },
                    |ui| {
                        let slot = Rect::from_min_size(egui::Pos2::ZERO, vec2(width, 60.0));
                        ui.scope_builder(egui::UiBuilder::new().max_rect(slot), |ui| {
                            actions_bar(ui, &tab, &mut Vec::new());
                        });
                    },
                ));
            }
            let mut out = out.expect("a frame");
            out.textures_delta.clear();
            for (id, n) in out.platform_output.accesskit_update.expect("nodes").nodes {
                if n.role() != Role::Button {
                    continue;
                }
                let Some(label) = n.label() else { continue };
                let name = label.split(',').next().unwrap_or(label).to_owned();
                let owner = owners.entry(id).or_insert_with(|| name.clone());
                assert_eq!(*owner, name, "{name} took {owner}'s id at {width}");
            }
        }
    }

    /// Override O2: an action bar too narrow for every tool names only the active view and drops
    /// the Local only badge (instead of overflowing under a scroll bar), and opens up again when
    /// the room comes back.
    #[test]
    fn a_narrow_action_bar_gives_up_view_names_and_the_badge() {
        let ctx = context();
        let mut tab = repo_tab("alpha");
        tab.snap = Some(Arc::new(canopy_core::RepoSnapshot::default()));
        let bar = |width: f32| {
            let mut shapes = Vec::new();
            for _ in 0..3 {
                shapes = frame(&ctx, Vec::new(), |ui| {
                    let slot = Rect::from_min_size(egui::Pos2::ZERO, vec2(width, 60.0));
                    ui.scope_builder(egui::UiBuilder::new().max_rect(slot), |ui| {
                        actions_bar(ui, &tab, &mut Vec::new());
                    });
                })
                .0;
            }
            shapes
        };
        let painted = |shapes: &[egui::epaint::ClippedShape], text: &str| {
            fn find(shape: &egui::Shape, text: &str) -> bool {
                match shape {
                    egui::Shape::Text(t) => t.galley.text().contains(text),
                    egui::Shape::Vec(v) => v.iter().any(|s| find(s, text)),
                    _ => false,
                }
            }
            shapes.iter().any(|c| find(&c.shape, text))
        };
        // Everything fits a 1280 point window, a common laptop's.
        let wide = bar(1280.0);
        assert!(painted(&wide, "Changes") && painted(&wide, "Local only"));
        let narrow = bar(560.0);
        assert!(
            painted(&narrow, "History"),
            "the active view keeps its name"
        );
        assert!(
            !painted(&narrow, "Changes"),
            "the other views give up theirs"
        );
        assert!(!painted(&narrow, "Local only"), "the badge goes");
        let wide = bar(1280.0);
        assert!(painted(&wide, "Changes") && painted(&wide, "Local only"));
    }
    /// F1: with Tooltips at the default Helpful, resting the pointer on the toolbar's Fetch and
    /// Pull shows what they do and their shortcuts.
    #[test]
    fn the_fetch_and_pull_tools_show_their_tooltips_at_the_default_level() {
        use crate::ui::kit::overlay::{TooltipLevel, set_tooltip_level};
        fn painted(shapes: &[egui::epaint::ClippedShape], text: &str) -> bool {
            fn find(shape: &egui::Shape, text: &str) -> bool {
                match shape {
                    egui::Shape::Text(t) => t.galley.text() == text,
                    egui::Shape::Vec(v) => v.iter().any(|s| find(s, text)),
                    _ => false,
                }
            }
            shapes.iter().any(|c| find(&c.shape, text))
        }
        set_tooltip_level(TooltipLevel::Helpful);
        let mut tab = repo_tab("alpha");
        tab.snap = Some(Arc::new(canopy_core::RepoSnapshot {
            remotes: vec![RemoteInfo {
                name: "origin".into(),
                url: Some("https://example.com/a.git".into()),
                default_branch: None,
            }],
            ..canopy_core::RepoSnapshot::default()
        }));
        let bar = |ctx: &egui::Context, time: f64, events: Vec<egui::Event>| {
            let mut out = ctx.run_ui(
                egui::RawInput {
                    screen_rect: Some(SCREEN),
                    time: Some(time),
                    events,
                    ..Default::default()
                },
                |ui| actions_bar(ui, &tab, &mut Vec::new()),
            );
            out.textures_delta.clear();
            let nodes: Vec<Node> = out
                .platform_output
                .accesskit_update
                .map(|u| u.nodes.into_iter().map(|(_, n)| n).collect())
                .unwrap_or_default();
            (out.shapes, nodes)
        };
        for (tool, tip) in [
            ("Fetch", "Fetch all remotes"),
            ("Pull", "Pull the current branch: Fast-forward only"),
        ] {
            let ctx = context();
            let mut nodes = Vec::new();
            for i in 0..3 {
                nodes = bar(&ctx, f64::from(i) * 0.1, Vec::new()).1;
            }
            let at = node_rect(node(&nodes, Role::Button, tool)).center();
            let mut shapes = Vec::new();
            for i in 0..12 {
                let events = if i == 0 {
                    vec![egui::Event::PointerMoved(at)]
                } else {
                    Vec::new()
                };
                shapes = bar(&ctx, 1.0 + f64::from(i) * 0.2, events).0;
            }
            assert!(painted(&shapes, tip), "{tool} shows {tip:?} at Helpful");
        }
    }

    /// #62: the tooltip of a tab that has not loaded says so; a loaded one does not.
    #[test]
    fn the_tooltip_of_a_tab_that_is_not_loaded_says_so() {
        let ctx = egui::Context::default();
        let unloaded = RepoTab::unloaded(PathBuf::from("alpha"), &ctx, 100, DiffPrefs::default());
        let loaded = repo_tab("beta");
        let note = "Not loaded yet: it loads when you switch to it";
        let tabs = [unloaded, loaded];
        assert!(
            tab_detail(&tabs[0], 0).contains(note),
            "{}",
            tab_detail(&tabs[0], 0)
        );
        assert!(tab_detail(&tabs[0], 0).starts_with("alpha"));
        assert!(!tab_detail(&tabs[1], 1).contains(note));
        assert_eq!(doc_tabs(&tabs, 0).len(), 2);
    }
}
