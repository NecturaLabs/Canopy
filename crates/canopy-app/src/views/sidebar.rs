//! The left sidebar: branches, worktrees, remotes, tags, stashes and submodules.

use std::collections::{HashMap, HashSet};

use egui::accesskit::Role;
use egui::{Color32, FontId, Id, RichText, Ui};
use egui_phosphor::regular as icon;

use crate::action::Action;
use crate::keymap::Command;
use crate::tab::{RepoTab, SidebarItem};
use crate::ui::kit::anim::Flip;
use crate::ui::kit::chip::Badge;
use crate::ui::kit::overlay::TooltipExt;
use crate::ui::kit::progress::Skeleton;
use crate::ui::kit::row::{
    ListRow, Roving, RowKind, SectionHeader, TreeNav, TreeRow, section_item_indent,
    section_tree_indent,
};
use crate::ui::kit::{Button, KitResponse, Size, Tone, a11y, menu};
use crate::ui::meaning::Meaning;
use crate::ui::theme::{self, palette};
use crate::ui::widgets::{forge_icon, head_name, two_names};
use crate::views::commit_detail::virtual_rows;
use crate::views::dialogs::Dialog;
use crate::worker::{IntegrationRequest, Op};
use canopy_core::{MergeMode, SubmoduleState, WorktreeState};

/// Whether `folder` has `branch` in it as a word of its own: `app-main` holds `main`, `domain` does not.
fn holds_name(folder: &str, branch: &str) -> bool {
    let word = |c: Option<char>| c.is_some_and(char::is_alphanumeric);
    folder.match_indices(branch).any(|(at, found)| {
        let (before, after) = (folder.get(..at), folder.get(at + found.len()..));
        !word(before.and_then(|b| b.chars().next_back()))
            && !word(after.and_then(|a| a.chars().next()))
    })
}

/// Gap between a row's label and its badges, and between two badges.
const BADGE_GAP: f32 = theme::XS;

/// A collapsible section header bound to `tab.collapsed[key]`; returns whether it is open.
fn section(
    ui: &mut Ui,
    tab: &mut RepoTab,
    key: &str,
    title: &str,
    count: usize,
    first: bool,
) -> bool {
    section_with_action(ui, tab, key, title, count, first, None).0
}

/// [`section`] with an icon button (glyph, tooltip) that shows on hover and focus; also returns
/// the header's response (for its context menu) and whether the button was clicked.
fn section_with_action(
    ui: &mut Ui,
    tab: &mut RepoTab,
    key: &str,
    title: &str,
    count: usize,
    first: bool,
    action: Option<(&str, &str)>,
) -> (bool, KitResponse<bool>) {
    let mut open = !tab.collapsed.contains(key);
    // A header belongs to what is under it: it keeps clear of the last row of an open section
    // above it.
    let above = Id::new("sidebar-section-above-open");
    let after_rows = ui.ctx().data(|d| d.get_temp(above)).unwrap_or(false);
    if after_rows && !first {
        ui.add_space(theme::SM);
    }
    let mut header = SectionHeader::new(title).open(&mut open).first(first);
    if count > 0 {
        header = header.count(count);
    }
    if let Some((glyph, label)) = action {
        header = header.action(glyph, label);
    }
    let shown = header.show(ui);
    // After the header took this frame's click, so the section below keeps its distance in the
    // same frame that brings the rows.
    ui.ctx().data_mut(|d| d.insert_temp(above, open));
    let rect = shown.response.rect;
    DrawnRows::note(ui, rect.top(), 1, rect.height());
    tab.set_sidebar_open(key, open);
    (open, shown)
}

/// A quiet empty Remotes section, with the same compact outlined actions as the tree's tools.
fn no_remotes(ui: &mut Ui, actions: &mut Vec<Action>) {
    let p = palette(ui.ctx());
    let m = theme::metrics();
    ui.add_space(theme::XS);
    egui::Frame::new()
        .inner_margin(egui::Margin::same(crate::ui::points_i8(theme::MD)))
        .outer_margin(egui::Margin::symmetric(crate::ui::points_i8(theme::SM), 0))
        .show(ui, |ui| {
            ui.spacing_mut().item_spacing.y = theme::SM;
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = theme::SM;
                crate::views::commit_detail::without_icons(
                    ui.label(
                        RichText::new(icon::CLOUD_SLASH)
                            .size(m.icon_md)
                            .color(p.text_dim),
                    ),
                );
                ui.label(
                    RichText::new("Local only")
                        .size(m.body_size)
                        .color(p.text_dim),
                );
            });
            ui.add(
                egui::Label::new(
                    RichText::new("This repository has no remote.")
                        .size(m.meta_size)
                        .color(p.text_dim),
                )
                .wrap(),
            );
            ui.add_space(theme::XS);
            if Button::new("Publish…")
                .secondary()
                .size(Size::Sm)
                .icon(icon::CLOUD_ARROW_UP)
                .full_width()
                .tooltip("Connect an existing remote repository and push your commits")
                .show(ui)
                .clicked()
            {
                actions.push(Action::Publish);
            }
            if Button::new("Add remote…")
                .secondary()
                .size(Size::Sm)
                .icon(icon::PLUS)
                .full_width()
                .tooltip("Connect a repository that already exists elsewhere")
                .show(ui)
                .clicked()
            {
                actions.push(Action::AddRemoteDialog);
            }
        });
    ui.add_space(theme::SM);
}

struct Row<'a> {
    /// Identifies the row across frames (hover, context menu); rows come and go while scrolling.
    id: Id,
    glyph: &'a str,
    label: &'a str,
    /// The row last clicked, while History shows its commit.
    selected: bool,
    /// The checked-out branch: its icon in the accent and its label semibold.
    current: bool,
    ahead: usize,
    behind: usize,
    hint: Option<&'a str>,
    /// Dim text after the label (a worktree's branch).
    detail: Option<&'a str>,
    /// What screen readers call the row when the label alone says too little.
    spoken: Option<&'a str>,
}

/// A sidebar item: icon and label, the picked row selected and the checked-out branch marked,
/// ahead and behind counts as badges at the right; row `index` of `list` when its section is one
/// Tab stop.
fn row(ui: &mut Ui, r: &Row<'_>, list: Option<(Roving, usize)>) -> egui::Response {
    let m = theme::metrics();
    let badges: Vec<Badge> = [
        (r.ahead, "↑", Meaning::Ahead),
        (r.behind, "↓", Meaning::Behind),
    ]
    .into_iter()
    .filter(|(n, _, _)| *n > 0)
    .map(|(n, arrow, meaning)| meaning.badge(format!("{arrow}{n}")).mono())
    .collect();
    let badges_w = badges
        .iter()
        .map(|b| b.measure(ui).x + BADGE_GAP)
        .sum::<f32>();
    // A shortened name is shown in full on hover.
    let label_w = ui
        .painter()
        .layout_no_wrap(
            r.label.to_owned(),
            FontId::new(m.body_size, theme::semibold()),
            Color32::PLACEHOLDER,
        )
        .size()
        .x;
    let room =
        ui.available_width() - section_item_indent() - 2.0 * theme::MD - m.icon_md - theme::SM;
    let tip = r
        .hint
        .map(str::to_owned)
        .or_else(|| (label_w > room - badges_w).then(|| r.label.to_owned()));
    // Every section's names start in one column: a row without an icon keeps its room.
    let icon_room = if r.glyph.is_empty() {
        m.icon_md + theme::SM
    } else {
        0.0
    };
    let mut row = ListRow::new(r.id)
        .kind(RowKind::Sidebar)
        .indent(section_item_indent() + icon_room)
        .selected(r.selected)
        .current(r.current)
        .icon(r.glyph)
        .label(r.label);
    if let Some(d) = r.detail {
        row = row.detail(d).whole_detail();
    }
    if let Some(name) = r.spoken {
        row = row.accessible_name(name);
    }
    if let Some(t) = tip {
        row = row.tooltip(t);
    }
    if let Some((list, index)) = list {
        row = row.roving(list, index);
    }
    if !badges.is_empty() {
        // Right to left: the behind count at the edge, the ahead count before it.
        row = row.trailing_ui(badges_w, move |ui| {
            ui.spacing_mut().item_spacing.x = BADGE_GAP;
            for b in badges.into_iter().rev() {
                b.show(ui);
            }
        });
    }
    row.show(ui)
}

/// A branch as it was when a drag passed over it or started from it.
#[derive(Debug, Clone, PartialEq, Eq)]
struct DropBranch {
    name: String,
    reference: String,
    tip: canopy_core::Oid,
}

impl DropBranch {
    fn local(branch: &canopy_core::BranchInfo) -> Option<Self> {
        Some(Self {
            name: branch.name.clone(),
            reference: format!("refs/heads/{}", branch.name),
            tip: branch.target?,
        })
    }

    fn remote(branch: &canopy_core::RemoteBranchInfo) -> Option<Self> {
        let name = branch.full_name();
        Some(Self {
            reference: format!("refs/remotes/{name}"),
            name,
            tip: branch.target?,
        })
    }

    fn is_remote(&self) -> bool {
        self.reference.starts_with("refs/remotes/")
    }
}

#[derive(Clone)]
struct BranchDrag {
    repo: std::path::PathBuf,
    source: DropBranch,
    head: Option<(String, canopy_core::Oid)>,
}

fn branch_drop(
    tab: &RepoTab,
    snap: &canopy_core::RepoSnapshot,
    drag: &BranchDrag,
    target: &DropBranch,
) -> Result<(Action, String), &'static str> {
    use crate::tab::RepoTrust;
    use canopy_core::RepoState;
    if drag.repo != tab.path {
        return Err("Drop on a branch in the same worktree.");
    }
    if tab.trust != RepoTrust::Trusted {
        return Err("Trust this repository before merging or rebasing.");
    }
    if tab.running.is_some() || snap.state != RepoState::Clean {
        return Err("Finish the current Git operation first.");
    }
    let head = snap.head.branch.as_ref().zip(snap.head.oid);
    let Some((head_name, head_tip)) = head else {
        return Err("Check out a branch first.");
    };
    if drag.head.as_ref() != Some(&(head_name.clone(), head_tip)) {
        return Err("The checked-out branch changed. Start the drag again.");
    }
    let source = &drag.source;
    if source.reference == target.reference {
        return Err("Choose a different branch.");
    }
    let current_source = if source.is_remote() {
        snap.remote_branches
            .iter()
            .find(|branch| {
                source
                    .name
                    .strip_prefix(branch.remote.as_str())
                    .and_then(|name| name.strip_prefix('/'))
                    == Some(branch.branch.as_str())
            })
            .and_then(DropBranch::remote)
    } else {
        snap.branches
            .iter()
            .find(|branch| branch.name == source.name)
            .and_then(DropBranch::local)
    };
    if current_source.as_ref() != Some(source) {
        return Err("The branch changed. Start the drag again.");
    }
    let head_ref = format!("refs/heads/{head_name}");
    let (other, rebase) = if source.reference == head_ref {
        (target, true)
    } else if target.reference == head_ref {
        (source, false)
    } else {
        return Err("One of the branches must be checked out.");
    };
    let rebase_only = target.is_remote();
    let label = if rebase {
        format!(
            "Drop to rebase {head_name} onto {}. You confirm first.",
            other.name
        )
    } else {
        format!(
            "Drop to merge {} into {head_name}. You confirm first.",
            other.name
        )
    };
    Ok((
        Action::BranchDrop {
            repo: tab.path.clone(),
            request: IntegrationRequest {
                head_ref,
                head_tip,
                other_ref: other.reference.clone(),
                other_tip: other.tip,
            },
            head: head_name.clone(),
            other: other.name.clone(),
            rebase,
            rebase_only,
        },
        label,
    ))
}

fn branch_drag_response(response: egui::Response, available: bool) -> egui::Response {
    if available {
        // Keep the row's click and focus senses, adding only pointer dragging.
        response.interact(egui::Sense::DRAG)
    } else {
        response
    }
}

fn branch_drag_row(
    ui: &Ui,
    response: &egui::Response,
    tab: &RepoTab,
    snap: &canopy_core::RepoSnapshot,
    branch: impl FnOnce() -> Option<DropBranch>,
    actions: &mut Vec<Action>,
    drop_hint: &mut Option<String>,
) {
    let started = response.drag_started()
        && ui.input(|i| i.pointer.button_down(egui::PointerButton::Primary));
    if !started && response.dnd_hover_payload::<BranchDrag>().is_none() {
        return;
    }
    let Some(branch) = branch() else { return };
    if started {
        response.dnd_set_drag_payload(BranchDrag {
            repo: tab.path.clone(),
            source: branch.clone(),
            head: snap.head.branch.clone().zip(snap.head.oid),
        });
    }
    let Some(drag) = response.dnd_hover_payload::<BranchDrag>() else {
        return;
    };
    match branch_drop(tab, snap, &drag, &branch) {
        Ok((action, hint)) => {
            let p = palette(ui.ctx());
            ui.painter().rect_stroke(
                response.rect,
                0.0,
                egui::Stroke::new(1.0, p.focus),
                egui::StrokeKind::Inside,
            );
            *drop_hint = Some(hint);
            if response.dnd_release_payload::<BranchDrag>().is_some()
                && ui.input(|i| i.pointer.button_released(egui::PointerButton::Primary))
            {
                actions.push(action);
            }
        }
        Err(reason) => *drop_hint = Some(reason.to_owned()),
    }
}

fn drag_feedback(ui: &Ui, repo: &std::path::Path, hint: Option<&str>) {
    let Some(drag) = egui::DragAndDrop::payload::<BranchDrag>(ui.ctx()) else {
        return;
    };
    let Some(pointer) = ui.ctx().pointer_hover_pos() else {
        return;
    };
    let p = palette(ui.ctx());
    let painter = ui.ctx().layer_painter(egui::LayerId::new(
        egui::Order::Tooltip,
        Id::new("branch-drag"),
    ));
    let text = hint.map_or_else(|| drag.source.name.clone(), str::to_owned);
    let galley = painter.layout_no_wrap(
        text,
        FontId::proportional(theme::metrics().body_size),
        p.text,
    );
    let size = galley.size() + egui::vec2(2.0 * theme::SM, 2.0 * theme::XS);
    let bounds = ui.ctx().content_rect();
    let start =
        (pointer + egui::vec2(theme::MD, theme::MD)).min((bounds.max - size).max(bounds.min));
    let rect = egui::Rect::from_min_size(start, size);
    painter.rect_filled(rect, theme::XS, p.standard.panel);
    painter.rect_stroke(
        rect,
        theme::XS,
        egui::Stroke::new(1.0, p.focus),
        egui::StrokeKind::Inside,
    );
    painter.galley(start + egui::vec2(theme::SM, theme::XS), galley, p.text);
    let clip = ui.clip_rect();
    if drag.repo == repo && clip.contains(pointer) {
        let edge = theme::LG;
        let top = (pointer.y - clip.top()) / edge;
        let bottom = (clip.bottom() - pointer.y) / edge;
        let distance = (1.0 - top).clamp(0.0, 1.0) - (1.0 - bottom).clamp(0.0, 1.0);
        if distance != 0.0 {
            let dt = ui.input(|input| input.stable_dt).min(0.05);
            ui.scroll_with_delta(egui::vec2(0.0, distance * dt * 300.0));
            ui.ctx().request_repaint();
        }
    }
}

/// Draws the sidebar.
pub fn show(ui: &mut Ui, tab: &mut RepoTab, actions: &mut Vec<Action>) {
    let ground = theme::surfaces(ui.ctx()).panel;
    show_on(ui, tab, actions, ground);
}

/// Where a drawer's rows end, while it is drawn: runs of rows of one height, each as its top, how
/// many and how tall.
#[derive(Debug, Clone, Default)]
struct DrawnRows(Vec<(f32, usize, f32)>);

impl DrawnRows {
    fn id() -> Id {
        Id::new("drawer-rows")
    }

    /// Notes `count` rows of `row_h` from `top`, when a drawer asked for them.
    fn note(ui: &Ui, top: f32, count: usize, row_h: f32) {
        ui.data_mut(|d| {
            if let Some(mut rows) = d.get_temp::<Self>(Self::id()) {
                rows.0.push((top, count, row_h));
                d.insert_temp(Self::id(), rows);
            }
        });
    }

    /// The end of the last row that is whole within `cap` of `top`.
    fn last_whole(&self, top: f32, cap: f32) -> Option<f32> {
        self.0
            .iter()
            .filter_map(|&(from, count, row_h)| {
                let from = from - top;
                let whole = crate::ui::saturate_usize(((cap - from) / row_h).floor()).min(count);
                (whole > 0).then(|| from + crate::ui::count_f32(whole) * row_h)
            })
            .reduce(f32::max)
    }
}

/// [`show_on`] in the compact window's drawer: as tall as its content, or, past `cap`, ending
/// under the last row that is whole within it.
pub fn show_drawer(
    ui: &mut Ui,
    tab: &mut RepoTab,
    actions: &mut Vec<Action>,
    ground: Color32,
    cap: f32,
) {
    let height_id = ui.id().with("drawer-height");
    let height = ui
        .data(|d| d.get_temp::<f32>(height_id))
        .unwrap_or(cap)
        .min(cap);
    ui.set_max_height(height);
    ui.data_mut(|d| d.insert_temp(DrawnRows::id(), DrawnRows::default()));
    let content = show_on(ui, tab, actions, ground);
    let rows = ui
        .data_mut(|d| d.remove_temp::<DrawnRows>(DrawnRows::id()))
        .unwrap_or_default();
    let Some(content) = content else { return };
    let fit = if content.height() <= cap {
        content.height()
    } else {
        rows.last_whole(content.top(), cap).unwrap_or(cap)
    };
    if (fit - height).abs() > 0.5 {
        ui.data_mut(|d| d.insert_temp(height_id, fit));
        ui.ctx().request_discard("the branch drawer's rows changed");
    }
}

/// Draws the same sidebar over a different surface, such as the compact navigation popover.
///
/// Returns the whole content's place, scrolled out of view or not, once there is any.
pub fn show_on(
    ui: &mut Ui,
    tab: &mut RepoTab,
    actions: &mut Vec<Action>,
    ground: Color32,
) -> Option<egui::Rect> {
    let row_h = RowKind::Sidebar.height();
    let Some(snap) = tab.snap.clone() else {
        // The first load: placeholder rows, after a moment so a quick load never flashes them.
        ui.add_space(theme::XS);
        Skeleton::rows(8)
            .row_height(row_h)
            .id_salt("sidebar-loading")
            .show(ui)
            .widget_info(|| {
                egui::WidgetInfo::labeled(egui::WidgetType::Label, true, "Loading the repository")
            });
        return None;
    };
    // The row clicked this frame, picked once the sections are drawn.
    let mut pick = None;
    let mut drop_hint = None;
    let list = egui::ScrollArea::vertical().auto_shrink([false, false]).show(ui, |ui| {
        ui.spacing_mut().item_spacing.y = 0.0;
        ui.add_space(theme::XS);

        let unborn = snap.head.branch.as_deref().filter(|name| {
            snap.head.oid.is_none() && !snap.branches.iter().any(|branch| branch.name == *name)
        });
        let motion = ui.id().with(("sidebar-motion", &tab.path));
        let state_id = motion.with("topology");
        let lane_paint = LanePaint { motion, row_h, ground };
        let mut motion_state: SidebarMotion =
            ui.data_mut(|d| std::mem::take(d.get_temp_mut_or_default(state_id)));
        motion_state.observe(ui, tab, &snap, unborn);

        // Branches.
        let (branches_open, branches_header) = section_with_action(
            ui,
            tab,
            "branches",
            "Branches",
            snap.branches.len() + usize::from(unborn.is_some()),
            true,
            None,
        );
        let flow = snap.workflow.flow.as_ref();
        let head_flow = snap
            .head
            .branch
            .as_deref()
            .zip(flow)
            .and_then(|(name, f)| f.classify(name).map(|(kind, _)| (kind, name.to_owned())));
        menu::context(&branches_header.response, |m| {
            if m.item(icon::GIT_MERGE, "Clean up merged branches…").show(m.ui).clicked() {
                actions.push(Action::CleanMerged);
            }
            if m.item(icon::TRASH, "Clean up old branches and worktrees…").show(m.ui).clicked() {
                actions.push(Action::CleanStale);
            }
            m.separator();
            if flow.is_none() {
                if m.item(icon::TREE_STRUCTURE, "Set up git-flow…").show(m.ui).clicked() {
                    actions.push(Action::FlowInit);
                }
            } else {
                if m.item(icon::TREE_STRUCTURE, "Start a git-flow branch…").show(m.ui).clicked() {
                    actions.push(Action::FlowStart(None));
                }
                if let Some((kind, name)) = &head_flow
                    && m.item(icon::CHECK_CIRCLE, format!("Finish {} {name}…", kind.label().to_lowercase())).show(m.ui).clicked() {
                        actions.push(Action::FlowFinish(Some(name.clone())));
                    }
            }
        });
        if branches_open {
            let tree = &tab.snap_index.branch_tree;
            let shown = crate::branch_tree::visible(tree, &tab.collapsed);
            let merged = tab.merged.as_ref().and_then(|m| m.as_ref().ok());
            let kept: &[String] = snap.workflow.base.as_ref().map_or(&[], |b| &b.protected);
            // One Tab stop for the branches: the checked-out one until the user moves.
            let first = usize::from(unborn.is_some());
            let head = shown.iter().position(|s| matches!(&tree[s.node], crate::branch_tree::Node::Branch { index, .. } if snap.branches[*index].is_head)).map(|i| i + first);
            let list = Roving::new(ui.ctx(), ("sidebar-branches", &tab.path), shown.len() + first, head.or(Some(0)));
            let mut toggles: Vec<(String, bool)> = Vec::new();
            ui.scope(|ui| {
            if shown.len() + first > 0 { a11y::group(ui, if tree.is_empty() { Role::List } else { Role::Tree }, "Branches"); }
            motion_state.show_lane(ui, lane_paint, MotionLane::Branches, shown.len() + first, |ui, flip| {
            if let Some(name) = unborn {
                flip.item(ui, MotionRow::Branch(name).key(), None, |ui| {
                    let _ = row(ui, &Row { id: ui.id().with("unborn-branch"), glyph: icon::CHECK_CIRCLE, label: name, selected: false, current: true, ahead: 0, behind: 0, hint: Some("Current branch; make the first commit to create it"), detail: Some("no commits yet"), spoken: None }, Some((list, 0)));
                });
            }
            animated_rows(ui, shown.len(), row_h, flip, |i| Some(branch_motion_key(&tree[shown[i].node], &snap.branches)), |ui, vi| {
                let at = vi + first;
                let (node, parent) = (&tree[shown[vi].node], shown[vi].parent);
                let (b, depth, leaf) = match node {
                    crate::branch_tree::Node::Folder { path, name, depth, branches, has_head, .. } => {
                        let key = crate::branch_tree::folder_key(path);
                        let mut open = !tab.collapsed.contains(&key);
                        let spoken = format!("{path}, folder of {branches} {}", if *branches == 1 { "branch" } else { "branches" });
                        let mut row = TreeRow::new(("branch-folder", path), *depth)
                            .indent(section_tree_indent())
                            .glyph_chevron()
                            .open(&mut open)
                            .toggle_on_click(true)
                            .label(name.clone())
                            .trailing(branches.to_string())
                            .accessible_name(spoken)
                            .tooltip(path.clone())
                            .roving(list, at);
                        // No folder glyph: the chevron already says it opens. Its accent marks
                        // the folder that holds the checked-out branch.
                        if *has_head {
                            row = row.icon_tone(Tone::Accent);
                        }
                        let shown_row = row.show(ui);
                        if shown_row.value == Some(TreeNav::FirstChild) {
                            list.focus(ui.ctx(), at + 1);
                        }
                        if shown_row.value == Some(TreeNav::Parent)
                            && let Some(parent) = parent {
                                list.focus(ui.ctx(), parent + first);
                            }
                        if open == tab.collapsed.contains(&key) {
                            toggles.push((key, open));
                        }
                        return;
                    }
                    crate::branch_tree::Node::Branch { index, name, depth } => (&snap.branches[*index], *depth, name),
                };
                // A branch checked out in another worktree (listed under Worktrees) lives there:
                // git refuses to check it out here, so it opens that worktree instead.
                let worktree = b.worktree.as_ref().filter(|_| !b.is_head);
                // The base and the long-lived branches never carry a merged marker.
                let reason = merged.and_then(|m| m.reason(&b.name)).filter(|_| !kept.contains(&b.name));
                let mut hint = b.upstream.as_ref().map_or_else(|| "No upstream".to_owned(), |u| format!("Tracks {u}"));
                if let Some(w) = worktree {
                    hint = format!("Checked out in the worktree {}\n{hint}", folder_name(w));
                }
                if let Some(r) = reason {
                    hint = format!("{}\n{hint}", r.label());
                }
                // Only the checked-out branch is in colour: a list of green and amber glyphs
                // beside the work asked for attention it had not earned.
                let (glyph, tone) = if b.is_head {
                    (icon::CHECK_CIRCLE, Tone::Accent)
                } else {
                    match reason {
                        Some(canopy_core::MergedReason::Reachable) => (icon::GIT_MERGE, Tone::Neutral),
                        Some(canopy_core::MergedReason::SquashMerged) => (icon::ARROWS_MERGE, Tone::Neutral),
                        Some(canopy_core::MergedReason::UpstreamGone) => (icon::CLOUD_SLASH, Tone::Neutral),
                        // An icon only for what sets a branch apart.
                        None => ("", Tone::Neutral),
                    }
                };
                // The names stay in one column: only the checked-out branch has its mark before its
                // name, what else sets one apart stands after it.
                let (glyph, after) = if b.is_head { (glyph, "") } else { ("", glyph) };
                let mut notes: Vec<String> = Vec::new();
                if !after.is_empty() { notes.push(after.to_owned()); }
                if b.ahead > 0 { notes.push(format!("↑{}", b.ahead)); }
                if b.behind > 0 { notes.push(format!("↓{}", b.behind)); }
                // The merged, gone and squash marks are the glyph's (shape and tone) and the
                // tooltip's: a word too would take the room the branch's name needs.
                let mut spoken = b.name.clone();
                if let Some(r) = reason { spoken = format!("{spoken}, {}", merged_word(r)); }
                let selected = tab.sidebar_shows(|p| matches!(p, SidebarItem::Branch(n) if *n == b.name), b.target);
                let mut tree_row = TreeRow::new(("branch", &b.name), depth)
                    .indent(section_tree_indent())
                    .icon(glyph)
                    .icon_tone(tone)
                    .label(leaf.clone())
                    .accessible_name(spoken)
                    .selected(selected)
                    .current(b.is_head)
                    .tooltip(hint)
                    .roving(list, at);
                if !notes.is_empty() {
                    tree_row = tree_row.trailing(notes.join(" "));
                }
                let shown_row = tree_row.show(ui);
                // Left goes back up to the folder.
                if shown_row.value == Some(TreeNav::Parent)
                    && let Some(parent) = parent {
                        list.focus(ui.ctx(), parent + first);
                    }
                let resp = branch_drag_response(shown_row.response, b.target.is_some());
                branch_drag_row(ui, &resp, tab, &snap, || DropBranch::local(b), actions, &mut drop_hint);
                if resp.clicked()
                    && let Some(t) = b.target {
                        pick = Some(SidebarItem::Branch(b.name.clone()));
                        actions.push(Action::Reveal(t));
                    }
                if resp.double_clicked() && !b.is_head {
                    actions.push(match worktree {
                        Some(w) => Action::SwitchWorktree(w.clone()),
                        None => Action::Op(Op::Checkout(b.name.clone())),
                    });
                }
                let name = b.name.clone();
                let is_head = b.is_head;
                let head = head_name(&snap.head);
                let head_base = is_head.then(|| snap.workflow.head_base.clone()).flatten();
                let finish_kind = snap.workflow.flow.as_ref().and_then(|f| f.classify(&b.name)).map(|(kind, _)| kind);
                let has_upstream = b.upstream.is_some();
                let remotes: Vec<String> = snap.remotes.iter().map(|r| r.name.clone()).collect();
                let worktree = worktree.cloned();
                // The branch's page on GitHub/GitLab, through its upstream remote.
                let upstream_forge = snap.branch_upstreams.get(&name).and_then(|upstream| {
                    Some((tab.forge_of(&upstream.remote)?, upstream))
                });
                menu::context(&resp, |m| {
                    if let Some((f, upstream)) = upstream_forge {
                        if m.item(forge_icon(f.kind), format!("Open on {}", f.kind.name())).show(m.ui).clicked() {
                            actions.push(Action::OpenUrl(f.branch_url(&upstream.branch)));
                        }
                        if m.item(icon::GIT_PULL_REQUEST, format!("Create {}…", f.kind.request_noun())).show(m.ui).clicked() {
                            actions.push(Action::CreateRequest { source: name.clone() });
                        }
                        m.separator();
                    }
                    if !is_head {
                        if let Some(w) = &worktree {
                            if m.item(icon::FOLDER_OPEN, "Open worktree").show(m.ui).clicked() {
                                actions.push(Action::SwitchWorktree(w.clone()));
                            }
                        } else if m.item(icon::SIGN_IN, "Check out").show(m.ui).clicked() {
                            actions.push(Action::Op(Op::Checkout(name.clone())));
                        }
                        if m.item(icon::GIT_MERGE, two_names(m.ui, "Merge", &name, "into", head)).show(m.ui).clicked() {
                            actions.push(Action::Op(Op::Merge(name.clone(), MergeMode::Default)));
                        }
                        if m.item(icon::GIT_PULL_REQUEST, two_names(m.ui, "Rebase", head, "onto", &name)).show(m.ui).clicked() {
                            actions.push(Action::Confirm { title: format!("Rebase {head} onto {name}?"), body: format!("The commits only {head} has are rewritten on top of {name}, with new IDs."), confirm: "Rebase".into(), danger: false, op: Op::Rebase(name.clone()) });
                        }
                        m.separator();
                    }
                    if let Some(base) = &head_base
                        && m.item(icon::ARROW_FAT_LINES_DOWN, format!("Update from {base}…")).show(m.ui).clicked() {
                            actions.push(Action::UpdateFromBase);
                        }
                    if let Some(kind) = finish_kind
                        && m.item(icon::FLAG_CHECKERED, format!("Finish {}…", kind.label().to_lowercase())).show(m.ui).clicked() {
                            actions.push(Action::FlowFinish(Some(name.clone())));
                        }
                    if m.item(icon::GIT_BRANCH, "New branch from here…").show(m.ui).clicked() {
                        actions.push(Action::OpenDialog(Dialog::new_branch_at(crate::views::dialogs::Start::Branch(name.clone()))));
                    }
                    if m.item(icon::PENCIL_SIMPLE, "Rename…").show(m.ui).clicked() {
                        actions.push(Action::OpenDialog(Dialog::Rename { old: name.clone(), new: name.clone(), upstream: b.upstream.clone() }));
                    }
                    if is_head && m.item(icon::ARROW_FAT_LINE_UP, "Push").shortcut(Command::Push).show(m.ui).clicked() {
                        actions.push(Action::Op(Op::Push));
                    }
                    // Any local branch without an upstream, checked out or not.
                    if !has_upstream {
                        for r in &remotes {
                            let label = format!("Publish to {r}");
                            if m.item(icon::CLOUD_ARROW_UP, label).show(m.ui).clicked() {
                                actions.push(Action::Op(Op::PublishBranch { name: name.clone(), remote: r.clone() }));
                            }
                        }
                    }
                    if m.item(icon::COPY, "Copy name").show(m.ui).clicked() {
                        actions.push(Action::Copy(name.clone()));
                    }
                    m.separator();
                    if is_head {
                        if m.item(icon::WARNING, "Force push (with lease)…").danger().show(m.ui).clicked() {
                            actions.push(Action::ForcePush);
                        }
                    } else if worktree.is_none() && m.item(icon::TRASH, "Delete…").danger().show(m.ui).clicked() {
                        actions.push(Action::Confirm { title: format!("Delete branch {name}?"), body: "Only the local branch is deleted. If it has commits that are not merged, Git refuses and Canopy asks before forcing it.".into(), confirm: "Delete branch".into(), danger: true, op: Op::DeleteBranch { name: name.clone(), force: false } });
                    }
                });
            });
            });
            });
            for (key, open) in toggles {
                tab.set_sidebar_open(&key, open);
            }
        }

        // Worktrees: the repository's working folders, once `git worktree add` made a second.
        if snap.worktrees.len() > 1
            && section(ui, tab, "worktrees", "Worktrees", snap.worktrees.len(), false)
        {
            let here = snap.worktrees.iter().position(|w| w.current);
            let list = Roving::new(ui.ctx(), ("sidebar-worktrees", &tab.path), snap.worktrees.len(), here.or(Some(0)));
            ui.scope(|ui| {
            a11y::group(ui, Role::List, "Worktrees");
            for (i, w) in snap.worktrees.iter().enumerate() {
                let name = folder_name(&w.path);
                let on = w.branch.clone().unwrap_or_else(|| match w.head {
                    Some(oid) => format!("detached at {}", canopy_core::short_id(oid)),
                    None => "detached".to_owned(),
                });
                let ready = w.state == WorktreeState::Ready;
                // One fact a line.
                let mut hint = format!("{}\nOn {on}", w.path.display());
                if w.main {
                    hint.push_str("\nMain working folder");
                }
                if w.current {
                    hint.push_str("\nOpen here");
                    if !w.main {
                        hint.push_str("; switch to another folder to remove it");
                    }
                }
                let mut spoken = format!("{name}, worktree on {on}");
                // What the row says after the folder's name: the branch, unless the name already
                // holds it, or in its place why the folder cannot be used.
                let mut detail = Some(on).filter(|on| !holds_name(&name, on));
                match w.state {
                    WorktreeState::Ready => {}
                    WorktreeState::Missing => {
                        hint.push_str("\nThe folder is missing");
                        spoken.push_str(", folder missing");
                        detail = Some("missing".to_owned());
                    }
                    WorktreeState::Unreadable => {
                        hint.push_str("\nThe folder cannot be read");
                        spoken.push_str(", folder cannot be read");
                        detail = Some("unreadable".to_owned());
                    }
                }
                if let Some(reason) = &w.locked {
                    let why = if reason.is_empty() { String::new() } else { format!(": {reason}") };
                    hint = format!("{hint}\nLocked{why}. Unlock it with git worktree unlock to remove it.");
                    spoken = format!("{spoken}, locked{why}");
                    if ready {
                        detail = Some("locked".to_owned());
                    }
                }
                let glyph = if w.current {
                    icon::CHECK_CIRCLE
                } else if !ready {
                    icon::FOLDER_SIMPLE_DASHED
                } else if w.locked.is_some() {
                    icon::FOLDER_SIMPLE_LOCK
                } else {
                    icon::FOLDER_SIMPLE
                };
                let selected = tab.sidebar_shows(|p| matches!(p, SidebarItem::Worktree(path) if *path == w.path), w.head);
                let resp = row(ui, &Row { id: ui.id().with(("worktree", &w.path)), glyph, label: &name, selected, current: w.current, ahead: 0, behind: 0, hint: Some(&hint), detail: detail.as_deref(), spoken: Some(&spoken) }, Some((list, i)));
                if resp.clicked()
                    && let Some(head) = w.head {
                        pick = Some(SidebarItem::Worktree(w.path.clone()));
                        actions.push(Action::Reveal(head));
                    }
                if resp.double_clicked() && !w.current && ready {
                    actions.push(Action::SwitchWorktree(w.path.clone()));
                }
                let path = w.path.clone();
                let current = w.current;
                // Removal: a linked folder that is not open here and not locked; one whose folder
                // is gone is forgotten instead (every missing one, as git does it).
                let removable = !w.main && !w.current && w.locked.is_none();
                let open_in = tab.open_elsewhere.iter().find(|(open, _)| *open == w.path).map(|(_, tab_name)| tab_name.clone());
                let missing = w.state == WorktreeState::Missing;
                menu::context(&resp, |m| {
                    if !current && ready && m.item(icon::FOLDER_OPEN, "Open worktree").show(m.ui).clicked() {
                        actions.push(Action::SwitchWorktree(path.clone()));
                    }
                    if m.item(icon::COPY, "Copy path").show(m.ui).clicked() {
                        actions.push(Action::Copy(path.display().to_string()));
                    }
                    if removable && ready {
                        m.separator();
                        let label = match &open_in {
                            Some(tab_name) => format!("Remove worktree… (open in tab {tab_name})"),
                            None => "Remove worktree…".to_owned(),
                        };
                        if m.item(icon::TRASH, label).danger().show(m.ui).clicked() {
                            actions.push(Action::RemoveWorktree(path.clone()));
                        }
                    } else if removable && missing {
                        m.separator();
                        if m.item(icon::TRASH, "Forget missing worktrees…").danger().show(m.ui).clicked() {
                            actions.push(Action::ForgetWorktrees);
                        }
                    }
                });
            }
            });
        }

        // Remotes: a repository with none says so and offers Publish and Add remote…; the header
        // has no action or menu of its own (Add remote… is in the palette too).
        let local_only = snap.remotes.is_empty();
        let open = section(ui, tab, "remotes", "Remotes", snap.remotes.len(), false);
        if open {
            if local_only {
                no_remotes(ui, actions);
            }
            // The remotes and their branches are one tree and one Tab stop; the rows are
            // numbered in display order.
            let shown_rows: usize = snap.remotes.iter().enumerate().map(|(ri, r)| {
                1 + if tab.collapsed.contains(&format!("remote:{}", r.name)) { 0 } else { tab.snap_index.remote_branches.get(ri).map_or(0, Vec::len) }
            }).sum();
            let list = Roving::new(ui.ctx(), ("sidebar-remotes", &tab.path), shown_rows, Some(0));
            let mut at = 0;
            ui.scope(|ui| {
            if !local_only { a11y::group(ui, Role::Tree, "Remotes"); }
            for (ri, r) in snap.remotes.iter().enumerate() {
                let key = format!("remote:{}", r.name);
                let mut open = !tab.collapsed.contains(&key);
                let forge = tab.forge_of(&r.name).cloned();
                let (label, spoken) = match &forge {
                    Some(f) => (format!("{}  {}", r.name, forge_icon(f.kind)), format!("{}, {}", r.name, f.kind.name())),
                    None => (r.name.clone(), r.name.clone()),
                };
                let remote_at = at;
                let shown = TreeRow::new(("remote", &r.name), 0)
                    .indent(section_tree_indent())
                    .glyph_chevron()
                    .open(&mut open)
                    .toggle_on_click(true)
                    .label(label)
                    .accessible_name(spoken)
                    .roving(list, remote_at)
                    .show(ui);
                let rect = shown.response.rect;
                DrawnRows::note(ui, rect.top(), 1, rect.height());
                at += 1;
                if shown.value == Some(TreeNav::FirstChild) {
                    list.focus(ui.ctx(), remote_at + 1);
                }
                tab.set_sidebar_open(&key, open);
                let resp = match r.url.as_deref() {
                    Some(url) => shown.response.kit_tooltip(url).show(),
                    None => shown.response,
                };
                let rname = r.name.clone();
                let url = r.url.clone().unwrap_or_default();
                menu::context(&resp, |m| {
                    if let Some(f) = &forge
                        && m.item(forge_icon(f.kind), format!("Open on {}", f.kind.name())).show(m.ui).clicked() {
                            actions.push(Action::OpenUrl(f.web_url()));
                        }
                    if m.item(icon::ARROWS_CLOCKWISE, "Fetch").shortcut(Command::Fetch).show(m.ui).clicked() {
                        actions.push(Action::Fetch);
                    }
                    if m.item(icon::COPY, "Copy URL").show(m.ui).clicked() {
                        actions.push(Action::Copy(url.clone()));
                    }
                    m.separator();
                    if m.item(icon::TRASH, "Remove remote…").danger().show(m.ui).clicked() {
                        actions.push(Action::Confirm { title: format!("Remove remote {rname}?"), body: "Its remote-tracking branches go too. The repository on the server is not touched.".into(), confirm: "Remove remote".into(), danger: true, op: Op::RemoveRemote(rname.clone()) });
                    }
                });
                if !open {
                    continue;
                }
                let branches: &[usize] = tab.snap_index.remote_branches.get(ri).map_or(&[], Vec::as_slice);
                let base = at;
                at += branches.len();
                motion_state.show_lane(ui, lane_paint, MotionLane::Remote(&r.name), branches.len(), |ui, flip| {
                animated_rows(ui, branches.len(), row_h, flip, |i| {
                    let b = &snap.remote_branches[branches[i]];
                    Some(MotionRow::RemoteBranch(&b.remote, &b.branch).key())
                }, |ui, i| {
                    let b = &snap.remote_branches[branches[i]];
                    let selected = tab.sidebar_shows(|p| matches!(p, SidebarItem::RemoteBranch { remote, branch } if *remote == b.remote && *branch == b.branch), b.target);
                    let shown = TreeRow::new(("remote-branch", &b.remote, &b.branch), 1)
                        .indent(section_tree_indent())
                        .label(b.branch.clone())
                            .selected(selected)
                        .roving(list, base + i)
                        .show(ui);
                    // Left goes back up to the remote.
                    if shown.value == Some(TreeNav::Parent) {
                        list.focus(ui.ctx(), remote_at);
                    }
                    let resp = branch_drag_response(shown.response, b.target.is_some());
                    branch_drag_row(ui, &resp, tab, &snap, || DropBranch::remote(b), actions, &mut drop_hint);
                    if resp.clicked()
                        && let Some(t) = b.target {
                            pick = Some(SidebarItem::RemoteBranch { remote: b.remote.clone(), branch: b.branch.clone() });
                            actions.push(Action::Reveal(t));
                        }
                    let (remote, branch) = (b.remote.clone(), b.branch.clone());
                    if resp.double_clicked() {
                        actions.push(Action::Op(Op::CheckoutRemote { remote: remote.clone(), branch: branch.clone() }));
                    }
                    let rb_forge = forge.clone();
                    menu::context(&resp, |m| {
                        if let Some(f) = &rb_forge
                            && m.item(forge_icon(f.kind), format!("Open on {}", f.kind.name())).show(m.ui).clicked() {
                                actions.push(Action::OpenUrl(f.branch_url(&branch)));
                            }
                        if m.item(icon::CHECK, "Check out as local branch").show(m.ui).clicked() {
                            actions.push(Action::Op(Op::CheckoutRemote { remote: remote.clone(), branch: branch.clone() }));
                        }
                        if m.item(icon::GIT_MERGE, two_names(m.ui, "Merge", &format!("{remote}/{branch}"), "into", head_name(&snap.head))).show(m.ui).clicked() {
                            actions.push(Action::Op(Op::Merge(format!("{remote}/{branch}"), MergeMode::Default)));
                        }
                        if m.item(icon::COPY, "Copy name").show(m.ui).clicked() {
                            actions.push(Action::Copy(format!("{remote}/{branch}")));
                        }
                        m.separator();
                        if m.item(icon::TRASH, "Delete on remote…").danger().show(m.ui).clicked() {
                            actions.push(Action::Confirm { title: format!("Delete {branch} on {remote}?"), body: "The branch is deleted on the server, and everyone loses access to it.".into(), confirm: "Delete remote branch".into(), danger: true, op: Op::DeleteRemoteBranch { remote: remote.clone(), branch: branch.clone() } });
                        }
                    });
                });
                });
            }
            });
        }

        // About: what the host says about the repository, beside the remote it is on.
        if let Some(header) = crate::views::repository_about::show(ui, tab, actions) {
            DrawnRows::note(ui, header.top(), 1, header.height());
        }

        // Tags.
        if section(ui, tab, "tags", "Tags", snap.tags.len(), false) {
            let remote = snap.remotes.first().map(|r| r.name.clone());
            let tag_forge = tab.forge().map(|(_, f)| f.clone());
            let list = Roving::new(ui.ctx(), ("sidebar-tags", &tab.path), snap.tags.len(), Some(0));
            ui.scope(|ui| {
            if !snap.tags.is_empty() { a11y::group(ui, Role::List, "Tags"); }
            motion_state.show_lane(ui, lane_paint, MotionLane::Tags, snap.tags.len(), |ui, flip| {
            animated_rows(ui, snap.tags.len(), row_h, flip, |i| Some(MotionRow::Tag(&snap.tags[i].name).key()), |ui, i| {
                let t = &snap.tags[i];
                let selected = tab.sidebar_shows(|p| matches!(p, SidebarItem::Tag(n) if *n == t.name), t.target);
                let resp = row(ui, &Row { id: ui.id().with(("tag", &t.name)), glyph: "", label: &t.name, selected, current: false, ahead: 0, behind: 0, hint: t.message.as_deref(), detail: None, spoken: None }, Some((list, i)));
                if resp.clicked()
                    && let Some(target) = t.target {
                        pick = Some(SidebarItem::Tag(t.name.clone()));
                        actions.push(Action::Reveal(target));
                    }
                let name = t.name.clone();
                let target = t.target;
                menu::context(&resp, |m| {
                    if let Some(f) = &tag_forge {
                        let what = if f.kind == canopy_core::forge::ForgeKind::GitHub { "release" } else { "tag" };
                        if m.item(forge_icon(f.kind), format!("Open {what} on {}", f.kind.name())).show(m.ui).clicked() {
                            actions.push(Action::OpenUrl(f.tag_url(&name)));
                        }
                    }
                    if let Some(oid) = target
                        && m.item(icon::CHECK, "Check out this tag").show(m.ui).clicked() {
                            actions.push(Action::Op(Op::CheckoutDetached(oid)));
                        }
                    if let Some(r) = &remote
                        && m.item(icon::ARROW_FAT_LINE_UP, format!("Push to {r}")).show(m.ui).clicked() {
                            actions.push(Action::Op(Op::PushTag { remote: r.clone(), tag: name.clone() }));
                        }
                    if m.item(icon::COPY, "Copy name").show(m.ui).clicked() {
                        actions.push(Action::Copy(name.clone()));
                    }
                    m.separator();
                    if m.item(icon::TRASH, "Delete…").danger().show(m.ui).clicked() {
                        actions.push(Action::Confirm { title: format!("Delete tag {name}?"), body: "Only the local tag is deleted; a copy already pushed stays on the remote.".into(), confirm: "Delete tag".into(), danger: true, op: Op::DeleteTag(name.clone()) });
                    }
                });
            });
            });
            });
        }

        // Stashes.
        if section(ui, tab, "stashes", "Stashes", snap.stashes.len(), false) {
            let list = Roving::new(ui.ctx(), ("sidebar-stashes", &tab.path), snap.stashes.len(), Some(0));
            ui.scope(|ui| {
            if !snap.stashes.is_empty() { a11y::group(ui, Role::List, "Stashes"); }
            let duplicate_stashes = &motion_state.duplicate_stashes;
            motion_state.lanes.entry(MotionLane::Stashes.key()).or_default().show(
                ui, lane_paint, MotionLane::Stashes, snap.stashes.len(), |ui, flip| {
            animated_rows(ui, snap.stashes.len(), row_h, flip, |i| stash_motion_key(duplicate_stashes, snap.stashes[i].oid), |ui, i| {
                let s = &snap.stashes[i];
                let label = s.message.trim_start_matches("On ").to_owned();
                let selected = tab.sidebar_shows(|p| *p == SidebarItem::Stash(s.oid), Some(s.oid));
                let resp = row(ui, &Row { id: ui.id().with(("stash", s.oid)), glyph: "", label: &label, selected, current: false, ahead: 0, behind: 0, hint: Some(&s.message), detail: None, spoken: None }, Some((list, i)));
                let oid = s.oid;
                if resp.clicked() {
                    pick = Some(SidebarItem::Stash(oid));
                    actions.push(Action::Reveal(oid));
                }
                // By the stash's commit, never its place in the list, which can change before
                // the operation runs.
                menu::context(&resp, |m| {
                    if m.item(icon::TRAY_ARROW_DOWN, "Apply").show(m.ui).clicked() {
                        actions.push(Action::Op(Op::StashApplyCommit { oid, pop: false }));
                    }
                    if m.item(icon::TRAY_ARROW_UP, "Pop").show(m.ui).clicked() {
                        actions.push(Action::Op(Op::StashApplyCommit { oid, pop: true }));
                    }
                    m.separator();
                    if m.item(icon::TRASH, "Drop…").danger().show(m.ui).clicked() {
                        actions.push(drop_stash(s));
                    }
                });
            });
            });
            });
        }

        // Submodules: only in a repository that has some; "+" adds one, the palette too.
        // A removal that is staged but not committed is no longer a submodule to act on.
        let submodules = tab.snap_index.submodules.len();
        if submodules > 0 {
            let (open, header) = section_with_action(ui, tab, "submodules", "Submodules", submodules, false, Some((icon::PLUS, "Add submodule…")));
            if header.value {
                actions.push(Action::OpenDialog(Dialog::AddSubmodule { url: String::new(), path: String::new(), branch: String::new() }));
            }
            menu::context(&header.response, |m| {
                if m.item(icon::PLUS, "Add submodule…").show(m.ui).clicked() {
                    actions.push(Action::OpenDialog(Dialog::AddSubmodule { url: String::new(), path: String::new(), branch: String::new() }));
                }
                if m.item(icon::ARROWS_CLOCKWISE, "Update all").show(m.ui).clicked() {
                    actions.push(Action::Op(Op::SubmoduleUpdate { path: None, init: true }));
                }
                if m.item(icon::ARROWS_CLOCKWISE, "Sync all URLs").show(m.ui).clicked() {
                    actions.push(Action::Op(Op::SubmoduleSync(None)));
                }
            });
            if open {
                let list = Roving::new(ui.ctx(), ("sidebar-submodules", &tab.path), submodules, Some(0));
                ui.scope(|ui| {
                a11y::group(ui, Role::List, "Submodules");
                motion_state.show_lane(ui, lane_paint, MotionLane::Submodules, submodules, |ui, flip| {
                animated_rows(ui, submodules, row_h, flip, |i| {
                    Some(MotionRow::Submodule(&snap.submodules[tab.snap_index.submodules[i].0].path).key())
                }, |ui, i| {
                    let (index, state) = tab.snap_index.submodules[i];
                    let sm = &snap.submodules[index];
                    let commit = sm.workdir_id.or(sm.index_id).map(canopy_core::short_id);
                    let detail = match state {
                        SubmoduleState::Clean => commit.clone().unwrap_or_default(),
                        _ => state.label().to_owned(),
                    };
                    let glyph = if state == SubmoduleState::Conflicted { icon::WARNING } else { icon::PACKAGE };
                    let name = folder_name(std::path::Path::new(&sm.path));
                    let mut hint = format!("{} · {}", sm.path, sm.url.as_deref().unwrap_or("no URL"));
                    if let Some(c) = &commit {
                        hint = format!("{hint} · {c}");
                    }
                    let spoken = format!("{}, submodule, {}", sm.path, state.label());
                    let resp = row(ui, &Row { id: ui.id().with(("submodule", &sm.path)), glyph, label: &name, selected: false, current: false, ahead: 0, behind: 0, hint: Some(&hint), detail: Some(&detail), spoken: Some(&spoken) }, Some((list, i)));
                    let initialized = sm.is_initialized();
                    let folder = tab.path.join(&sm.path);
                    if resp.double_clicked() && initialized {
                        actions.push(Action::OpenRepo(folder.clone()));
                    }
                    let (path, url) = (sm.path.clone(), sm.url.clone());
                    menu::context(&resp, |m| {
                        if initialized && m.item(icon::FOLDER_OPEN, "Open in a tab").show(m.ui).clicked() {
                            actions.push(Action::OpenRepo(folder.clone()));
                        }
                        let verb = if initialized { "Update to the recorded commit" } else { "Initialize and update" };
                        if m.item(icon::ARROWS_CLOCKWISE, verb).show(m.ui).clicked() {
                            actions.push(Action::Op(Op::SubmoduleUpdate { path: Some(path.clone()), init: !initialized }));
                        }
                        if m.item(icon::ARROWS_CLOCKWISE, "Sync URL").show(m.ui).clicked() {
                            actions.push(Action::Op(Op::SubmoduleSync(Some(path.clone()))));
                        }
                        if m.item(icon::COPY, "Copy path").show(m.ui).clicked() {
                            actions.push(Action::Copy(path.clone()));
                        }
                        if let Some(url) = &url
                            && m.item(icon::COPY, "Copy URL").show(m.ui).clicked() {
                                actions.push(Action::Copy(url.clone()));
                            }
                        m.separator();
                        if m.item(icon::TRASH, "Remove…").danger().show(m.ui).clicked() {
                            actions.push(remove_submodule(&path));
                        }
                    });
                });
                });
                });
            }
        }
        ui.data_mut(|d| d.insert_temp(state_id, motion_state));
        ui.add_space(theme::LG);
        drag_feedback(ui, &tab.path, drop_hint.as_deref());
    });
    if pick.is_some() {
        tab.sidebar_pick = pick;
    }
    if tab.sidebar_changed {
        if let Some(repo) = tab.sidebar_key() {
            actions.push(Action::RememberSidebar {
                repo: repo.to_path_buf(),
                closed: tab.collapsed.iter().cloned().collect(),
            });
        }
        tab.sidebar_changed = false;
    }
    Some(egui::Rect::from_min_size(
        list.inner_rect.min - list.state.offset,
        list.content_size,
    ))
}

/// The same identity drives painting and the membership check for removed rows.
#[derive(Debug, Hash)]
enum MotionRow<'a> {
    Branch(&'a str),
    BranchFolder(&'a str),
    RemoteBranch(&'a str, &'a str),
    Tag(&'a str),
    Stash(canopy_core::Oid),
    Submodule(&'a str),
}

impl MotionRow<'_> {
    fn key(self) -> Id {
        Id::new(self)
    }
}

fn branch_motion_key(node: &crate::branch_tree::Node, branches: &[canopy_core::BranchInfo]) -> Id {
    match node {
        crate::branch_tree::Node::Folder { path, .. } => MotionRow::BranchFolder(path).key(),
        crate::branch_tree::Node::Branch { index, .. } => {
            MotionRow::Branch(&branches[*index].name).key()
        }
    }
}

#[derive(Clone, Copy, Debug, Hash)]
enum MotionLane<'a> {
    Branches,
    Remote(&'a str),
    Tags,
    Stashes,
    Submodules,
}

impl MotionLane<'_> {
    fn key(self) -> Id {
        Id::new(self)
    }
}

#[derive(Clone, Copy)]
struct LanePaint {
    motion: Id,
    row_h: f32,
    ground: Color32,
}

#[derive(Clone, Default)]
struct LaneMotion {
    rows: Vec<Id>,
    revision: u64,
    last_drawn: Option<u64>,
}

impl LaneMotion {
    fn show(
        &mut self,
        ui: &mut Ui,
        lane_paint: LanePaint,
        lane: MotionLane<'_>,
        count: usize,
        paint: impl FnOnce(&mut Ui, &mut Flip),
    ) {
        let id = lane_paint.motion.with(lane);
        let origin = ui.cursor().min;
        let viewport = ui.clip_rect();
        let frame = ui.ctx().cumulative_frame_nr();
        let drawn_last_frame = self
            .last_drawn
            .is_some_and(|last| frame.saturating_sub(last) <= 1);
        self.last_drawn = Some(frame);
        if !drawn_last_frame {
            // Discard old painted rows and ghosts when entering a list, including on reopen.
            // No widgets run while resetting that one Flip.
            let reduced = crate::ui::motion::reduced();
            crate::ui::motion::set_reduced(true);
            Flip::begin(ui, id, self.revision, origin).end(ui, |_| true);
            crate::ui::motion::set_reduced(reduced);
        }
        let lane_clip = egui::Rect::from_x_y_ranges(
            viewport.x_range(),
            origin.y..=origin.y + crate::ui::count_f32(count) * lane_paint.row_h,
        );
        ui.set_clip_rect(viewport.intersect(lane_clip));
        let mut flip = Flip::begin(ui, id, self.revision, origin).ground(lane_paint.ground);
        paint(ui, &mut flip);
        // A disclosure or scrolling can hide rows that are still in this list.
        let listed = std::cell::OnceCell::new();
        flip.end(ui, |key| {
            listed
                .get_or_init(|| self.rows.iter().copied().collect::<HashSet<_>>())
                .contains(&key)
        });
        ui.set_clip_rect(viewport);
    }
}

#[derive(Clone, Default)]
struct SidebarMotion {
    generation: Option<u64>,
    lanes: HashMap<Id, LaneMotion>,
    duplicate_stashes: HashSet<canopy_core::Oid>,
    closed: HashSet<String>,
    viewport: Option<egui::Rect>,
}

impl SidebarMotion {
    fn observe(
        &mut self,
        ui: &Ui,
        tab: &RepoTab,
        snap: &canopy_core::RepoSnapshot,
        unborn: Option<&str>,
    ) {
        // Compare the viewport relative to content, so scrolling or resizing cannot turn a row
        // becoming visible into a new repository item. A disclosure can change later in this
        // paint, so do not start row motion during a possible activation in the sidebar.
        let viewport = ui.clip_rect().translate(-ui.cursor().min.to_vec2());
        let may_disclose = ui.input(|i| {
            i.pointer.any_released()
                && i.pointer
                    .interact_pos()
                    .is_some_and(|p| ui.clip_rect().contains(p))
                || [
                    egui::Key::Space,
                    egui::Key::Enter,
                    egui::Key::ArrowLeft,
                    egui::Key::ArrowRight,
                ]
                .into_iter()
                .any(|key| i.key_pressed(key))
        });
        let same_view = self.viewport == Some(viewport) && self.closed == tab.collapsed;
        self.viewport = Some(viewport);
        if self.closed != tab.collapsed {
            self.closed.clone_from(&tab.collapsed);
        }
        if self.generation == Some(tab.generation) {
            return;
        }
        let should_animate = self.generation.is_some() && same_view && !may_disclose;
        self.generation = Some(tab.generation);
        let mut previous = std::mem::take(&mut self.lanes);
        let mut update = |lane: MotionLane<'_>, rows: Vec<Id>| {
            let key = lane.key();
            let mut state = previous.remove(&key).unwrap_or_default();
            if should_animate && state.rows != rows {
                state.revision = state.revision.wrapping_add(1);
            }
            state.rows = rows;
            self.lanes.insert(key, state);
        };
        update(
            MotionLane::Branches,
            unborn
                .map(|name| MotionRow::Branch(name).key())
                .into_iter()
                .chain(
                    tab.snap_index
                        .branch_tree
                        .iter()
                        .map(|node| branch_motion_key(node, &snap.branches)),
                )
                .collect(),
        );
        for (i, remote) in snap.remotes.iter().enumerate() {
            let branches = tab
                .snap_index
                .remote_branches
                .get(i)
                .map_or(&[][..], Vec::as_slice);
            update(
                MotionLane::Remote(&remote.name),
                branches
                    .iter()
                    .map(|&i| {
                        let branch = &snap.remote_branches[i];
                        MotionRow::RemoteBranch(&branch.remote, &branch.branch).key()
                    })
                    .collect(),
            );
        }
        update(
            MotionLane::Tags,
            snap.tags
                .iter()
                .map(|t| MotionRow::Tag(&t.name).key())
                .collect(),
        );
        let mut stashes = HashSet::new();
        self.duplicate_stashes.clear();
        for stash in &snap.stashes {
            if !stashes.insert(stash.oid) {
                self.duplicate_stashes.insert(stash.oid);
            }
        }
        update(
            MotionLane::Stashes,
            snap.stashes
                .iter()
                .map(|s| MotionRow::Stash(s.oid).key())
                .collect(),
        );
        update(
            MotionLane::Submodules,
            tab.snap_index
                .submodules
                .iter()
                .map(|(i, _)| MotionRow::Submodule(&snap.submodules[*i].path).key())
                .collect(),
        );
    }

    fn show_lane(
        &mut self,
        ui: &mut Ui,
        lane_paint: LanePaint,
        lane: MotionLane<'_>,
        count: usize,
        paint: impl FnOnce(&mut Ui, &mut Flip),
    ) {
        self.lanes
            .entry(lane.key())
            .or_default()
            .show(ui, lane_paint, lane, count, paint);
    }
}

fn stash_motion_key(duplicates: &HashSet<canopy_core::Oid>, oid: canopy_core::Oid) -> Option<Id> {
    (!duplicates.contains(&oid)).then(|| MotionRow::Stash(oid).key())
}

fn animated_rows(
    ui: &mut Ui,
    count: usize,
    row_h: f32,
    flip: &mut Flip,
    key: impl Fn(usize) -> Option<Id>,
    mut row: impl FnMut(&mut Ui, usize),
) {
    DrawnRows::note(ui, ui.cursor().top(), count, row_h);
    virtual_rows(ui, count, row_h, |ui, i| {
        if let Some(key) = key(i) {
            flip.item(ui, key, None, |ui| row(ui, i));
        } else {
            row(ui, i);
        }
    });
}

/// The short word a merged branch's row shows after its name; the tooltip has the full check.
fn merged_word(reason: canopy_core::MergedReason) -> &'static str {
    match reason {
        canopy_core::MergedReason::Reachable => "merged",
        canopy_core::MergedReason::UpstreamGone => "gone",
        canopy_core::MergedReason::SquashMerged => "squash?",
    }
}

/// A worktree's folder name, as its row and tooltips call it.
fn folder_name(path: &std::path::Path) -> String {
    path.file_name()
        .unwrap_or(path.as_os_str())
        .to_string_lossy()
        .into_owned()
}

/// The confirmation for removing the submodule at `path`: it deletes the folder and the
/// submodule's own repository.
fn remove_submodule(path: &str) -> Action {
    Action::Confirm {
        title: format!("Remove submodule {path}?"),
        body: "The folder and the submodule's own repository are deleted, including uncommitted changes and commits that were never pushed. The removal is staged, not committed.".into(),
        confirm: "Remove submodule".into(),
        danger: true,
        op: Op::SubmoduleRemove(path.to_owned()),
    }
}

/// The confirmation for dropping `stash`: it names the stash by its message and drops it by its
/// commit.
fn drop_stash(stash: &canopy_core::StashInfo) -> Action {
    Action::Confirm {
        title: format!(
            "Drop stash \u{201c}{}\u{201d}?",
            stash.message.trim_start_matches("On ")
        ),
        body: format!(
            "Its changes are lost. The stash is commit {}.",
            canopy_core::short_id(stash.oid)
        ),
        confirm: "Drop stash".into(),
        danger: true,
        op: Op::StashDrop(stash.oid),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The AccessKit labels of everything one frame of `add` shows.
    fn spoken(add: impl FnMut(&mut Ui)) -> Vec<String> {
        let ctx = egui::Context::default();
        ctx.enable_accesskit();
        crate::ui::fonts::install(&ctx);
        let mut add = add;
        let mut out = ctx.run_ui(egui::RawInput::default(), |ui| add(ui));
        out.textures_delta.clear();
        out.platform_output
            .accesskit_update
            .map(|u| {
                u.nodes
                    .iter()
                    .filter_map(|(_, n)| n.label().map(str::to_owned))
                    .collect()
            })
            .unwrap_or_default()
    }

    /// The gap after an open section comes with its rows: the sections below move once, not again
    /// a frame later.
    #[test]
    fn the_sections_below_one_that_opens_take_their_place_at_once() {
        let ctx = crate::ui::kit::testkit::ctx();
        let (worker, _, _) = crate::worker::Worker::detached();
        let mut tab = RepoTab::with_worker(
            "sections".into(),
            100,
            crate::settings::DiffPrefs::default(),
            worker,
        );
        tab.set_sidebar_open("remotes", false);
        tab.set_sidebar_open("tags", false);
        let mut frame = |events: Vec<egui::Event>| {
            let mut tops = (egui::Rect::NOTHING, egui::Rect::NOTHING);
            let mut out = ctx.run_ui(
                egui::RawInput {
                    events,
                    ..Default::default()
                },
                |ui| {
                    let (open, first) =
                        section_with_action(ui, &mut tab, "remotes", "Remotes", 1, true, None);
                    if open {
                        ui.allocate_space(egui::vec2(100.0, 60.0));
                    }
                    let (_, below) =
                        section_with_action(ui, &mut tab, "tags", "Tags", 1, false, None);
                    tops = (first.response.rect, below.response.rect);
                },
            );
            out.textures_delta.clear();
            tops
        };
        frame(Vec::new());
        let (header, closed) = frame(Vec::new());
        for opens in [true, false] {
            let button = |pressed| egui::Event::PointerButton {
                pos: header.center(),
                button: egui::PointerButton::Primary,
                pressed,
                modifiers: egui::Modifiers::NONE,
            };
            frame(vec![
                egui::Event::PointerMoved(header.center()),
                button(true),
            ]);
            let (_, at_once) = frame(vec![button(false)]);
            let (_, settled) = frame(Vec::new());
            assert_eq!(settled == closed, !opens, "the click opens or closes it");
            assert_eq!(at_once, settled, "opens: {opens}");
        }
    }

    /// The compact window's branch drawer ends under a whole row, whatever its height allows, and
    /// where its list ends when that comes first.
    #[test]
    fn the_drawer_ends_on_a_whole_row() {
        let branch = |name: String| canopy_core::BranchInfo {
            name,
            target: None,
            is_head: false,
            upstream: None,
            ahead: 0,
            behind: 0,
            worktree: None,
        };
        for (branches, folders) in [(30, 0), (4, 9), (2, 0)] {
            for cap in (300..420).step_by(17) {
                let cap = f32::from(u16::try_from(cap).expect("a height"));
                let mut tab = tab_with(vec![origin()]);
                let mut snap = (**tab.snap.as_ref().expect("snapshot")).clone();
                snap.branches = (0..branches)
                    .map(|i| branch(format!("topic-{i}")))
                    .chain((0..folders).map(|i| branch(format!("group-{i}/leaf"))))
                    .collect();
                tab.snap_index = crate::tab::SnapIndex::new(&snap);
                tab.snap = Some(std::sync::Arc::new(snap));
                let ctx = egui::Context::default();
                crate::ui::fonts::install(&ctx);
                theme::apply(&ctx, theme::ThemeId::Midnight, theme::Appearance::STILL);
                let mut height = 0.0;
                let mut shapes = Vec::new();
                for _ in 0..4 {
                    let mut out = ctx.run_ui(egui::RawInput::default(), |ui| {
                        ui.set_width(260.0);
                        let top = ui.cursor().top();
                        show_drawer(ui, &mut tab, &mut Vec::new(), Color32::BLACK, cap);
                        height = ui.min_rect().bottom() - top;
                    });
                    out.textures_delta.clear();
                    shapes = out.shapes;
                }
                let mut last = 0.0_f32;
                for c in &shapes {
                    if let egui::Shape::Text(t) = &c.shape {
                        let text = t.visual_bounding_rect();
                        assert!(
                            !c.clip_rect.intersects(text)
                                || c.clip_rect.expand(0.5).contains_rect(text),
                            "{:?} is cut at {cap}: {text:?} in {:?}",
                            t.galley.text(),
                            c.clip_rect
                        );
                        if c.clip_rect.intersects(text) {
                            last = last.max(text.bottom());
                        }
                    }
                }
                assert!(height <= cap + 0.5, "{height} is over {cap}");
                assert!(
                    height - last < RowKind::Sidebar.height() + theme::LG,
                    "{height} leaves room under the last row, at {last}"
                );
            }
        }
    }

    #[test]
    fn a_row_is_announced_by_its_label() {
        let labels = spoken(|ui| {
            row(
                ui,
                &Row {
                    id: Id::new("row"),
                    glyph: icon::GIT_BRANCH,
                    label: "feature/auth",
                    selected: false,
                    current: false,
                    ahead: 2,
                    behind: 1,
                    hint: None,
                    detail: None,
                    spoken: None,
                },
                None,
            );
        });
        assert!(labels.iter().any(|l| l == "feature/auth"), "{labels:?}");
    }

    fn tab_with(remotes: Vec<canopy_core::RemoteInfo>) -> RepoTab {
        let (worker, _, _) = crate::worker::Worker::detached();
        let mut tab = RepoTab::with_worker(
            std::path::PathBuf::from("fixture"),
            100,
            crate::settings::DiffPrefs::default(),
            worker,
        );
        // A new tab starts with all but Branches closed; these fixtures show every section.
        tab.collapsed.clear();
        tab.snap = Some(std::sync::Arc::new(canopy_core::RepoSnapshot {
            remotes,
            ..Default::default()
        }));
        tab
    }

    fn origin() -> canopy_core::RemoteInfo {
        canopy_core::RemoteInfo {
            name: "origin".into(),
            url: Some("https://example.com/r.git".into()),
            default_branch: None,
        }
    }

    /// One frame of the sidebar with `events`: the AccessKit nodes it reported.
    fn sidebar_frame(
        ctx: &egui::Context,
        tab: &mut RepoTab,
        events: Vec<egui::Event>,
        actions: &mut Vec<Action>,
    ) -> Vec<egui::accesskit::Node> {
        sidebar_frame_focus(ctx, tab, events, actions).0
    }

    /// [`sidebar_frame`], and the label of the node that has keyboard focus.
    fn sidebar_frame_focus(
        ctx: &egui::Context,
        tab: &mut RepoTab,
        events: Vec<egui::Event>,
        actions: &mut Vec<Action>,
    ) -> (Vec<egui::accesskit::Node>, Option<String>) {
        // These fixtures assign snapshots directly instead of receiving a worker event.
        if let Some(snap) = &tab.snap {
            tab.snap_index = crate::tab::SnapIndex::new(snap);
        }
        let mut out = ctx.run_ui(
            egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(
                    egui::Pos2::ZERO,
                    egui::vec2(260.0, 700.0),
                )),
                events,
                ..Default::default()
            },
            |ui| show(ui, tab, actions),
        );
        out.textures_delta.clear();
        out.platform_output
            .accesskit_update
            .map(|u| {
                let focused = u
                    .nodes
                    .iter()
                    .find(|(id, _)| *id == u.focus)
                    .and_then(|(_, n)| n.label().map(str::to_owned));
                (u.nodes.into_iter().map(|(_, n)| n).collect(), focused)
            })
            .unwrap_or_default()
    }

    fn center(n: &egui::accesskit::Node) -> egui::Pos2 {
        let b = n.bounds().expect("bounds");
        egui::pos2(
            crate::ui::to_f32(f64::midpoint(b.x0, b.x1)),
            crate::ui::to_f32(f64::midpoint(b.y0, b.y1)),
        )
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

    fn named<'a>(
        nodes: &'a [egui::accesskit::Node],
        label: &str,
    ) -> Option<&'a egui::accesskit::Node> {
        nodes.iter().find(|n| n.label() == Some(label))
    }

    /// A repository with no remote says so in a card offering Publish and Add remote as buttons
    /// (the owner overruled O9's quiet links as low effort).
    #[test]
    fn a_repository_without_remotes_offers_publish_and_add_remote() {
        let ctx = egui::Context::default();
        ctx.enable_accesskit();
        crate::ui::fonts::install(&ctx);
        let mut tab = tab_with(Vec::new());
        let mut actions = Vec::new();
        let _ = sidebar_frame(&ctx, &mut tab, Vec::new(), &mut actions);
        let nodes = sidebar_frame(&ctx, &mut tab, Vec::new(), &mut actions);
        for label in ["Publish…", "Add remote…"] {
            let n = named(&nodes, label).unwrap_or_else(|| panic!("{label}"));
            assert_eq!(n.role(), Role::Button, "{label}");
        }
        let at = center(named(&nodes, "Publish…").expect("publish"));
        let _ = sidebar_frame(&ctx, &mut tab, click(at), &mut actions);
        assert!(
            matches!(actions.as_slice(), [Action::Publish]),
            "{actions:?}"
        );
    }

    /// #138: the Remotes header has no "+" and no context menu; "Add remote…" stays in the
    /// palette and the local-only block.
    #[test]
    fn the_remotes_header_has_no_button_and_no_menu() {
        let ctx = egui::Context::default();
        ctx.enable_accesskit();
        crate::ui::fonts::install(&ctx);
        crate::ui::motion::set_reduced(true);
        let mut tab = tab_with(vec![origin()]);
        let mut actions = Vec::new();
        let _ = sidebar_frame(&ctx, &mut tab, Vec::new(), &mut actions);
        let nodes = sidebar_frame(&ctx, &mut tab, Vec::new(), &mut actions);
        let header =
            center(named(&nodes, &a11y::disclosure_name("Remotes", true)).expect("remotes header"));
        assert!(
            named(&nodes, "Add remote…").is_none(),
            "no + on the header at rest"
        );
        let hover = vec![egui::Event::PointerMoved(header)];
        let _ = sidebar_frame(&ctx, &mut tab, hover.clone(), &mut actions);
        let nodes = sidebar_frame(&ctx, &mut tab, hover, &mut actions);
        assert!(named(&nodes, "Add remote…").is_none(), "none on hover");
        let right_click = [true, false].map(|pressed| egui::Event::PointerButton {
            pos: header,
            button: egui::PointerButton::Secondary,
            pressed,
            modifiers: egui::Modifiers::default(),
        });
        let _ = sidebar_frame(&ctx, &mut tab, right_click.to_vec(), &mut actions);
        let nodes = sidebar_frame(&ctx, &mut tab, Vec::new(), &mut actions);
        crate::ui::motion::set_reduced(false);
        for label in ["Add remote…", "Fetch all remotes", "Publish…"] {
            assert!(named(&nodes, label).is_none(), "a menu opened with {label}");
        }
        assert!(actions.is_empty(), "{actions:?}");
    }

    /// #138: a new tab starts with every section closed except Branches, and a section the user
    /// opens stays open.
    #[test]
    fn a_new_tab_opens_only_branches_and_keeps_the_users_choice() {
        let ctx = egui::Context::default();
        ctx.enable_accesskit();
        crate::ui::fonts::install(&ctx);
        crate::ui::motion::set_reduced(true);
        let (worker, _, _) = crate::worker::Worker::detached();
        let mut tab = RepoTab::with_worker(
            std::path::PathBuf::from("fixture"),
            100,
            crate::settings::DiffPrefs::default(),
            worker,
        );
        tab.snap = branch_tab().snap;
        let sub = canopy_core::SubmoduleInfo {
            name: "deps/lib".into(),
            path: "deps/lib".into(),
            path_os: "deps/lib".into(),
            url: None,
            head_id: Some(oid(7)),
            index_id: Some(oid(7)),
            workdir_id: Some(oid(7)),
            conflicted: false,
            dirty: None,
        };
        if let Some(snap) = tab.snap.as_mut() {
            std::sync::Arc::make_mut(snap).submodules = vec![sub];
        }
        let mut actions = Vec::new();
        let _ = sidebar_frame(&ctx, &mut tab, Vec::new(), &mut actions);
        let nodes = sidebar_frame(&ctx, &mut tab, Vec::new(), &mut actions);
        // Where the adapter speaks the expanded state, the name is the bare label for both
        // states, so the node's own expanded property is what tells them apart.
        let state = |nodes: &[egui::accesskit::Node], title: &str| {
            [true, false].into_iter().find_map(|open| {
                named(nodes, &a11y::disclosure_name(title, open))
                    .map(|n| n.is_expanded().unwrap_or(open))
            })
        };
        assert_eq!(state(&nodes, "Branches"), Some(true));
        for title in ["Worktrees", "Remotes", "Tags", "Stashes", "Submodules"] {
            assert_eq!(state(&nodes, title), Some(false), "{title}");
        }

        // The user opens Tags and closes Branches: both stay as chosen.
        for title in ["Tags", "Branches"] {
            let open = state(&nodes, title) == Some(true);
            let at = center(named(&nodes, &a11y::disclosure_name(title, open)).expect(title));
            let _ = sidebar_frame(&ctx, &mut tab, click(at), &mut actions);
            let nodes = sidebar_frame(&ctx, &mut tab, Vec::new(), &mut actions);
            assert_eq!(state(&nodes, title), Some(!open), "{title} toggled");
        }
        let nodes = sidebar_frame(&ctx, &mut tab, Vec::new(), &mut actions);
        crate::ui::motion::set_reduced(false);
        assert_eq!(state(&nodes, "Tags"), Some(true));
        assert_eq!(state(&nodes, "Branches"), Some(false));
        assert_eq!(state(&nodes, "Remotes"), Some(false));
        assert!(
            actions
                .iter()
                .any(|a| matches!(a, Action::RememberSidebar { closed, .. }
            if closed.contains("branches") && !closed.contains("tags"))),
            "the user's toggle is queued for persistence"
        );
        actions.clear();
        let _ = sidebar_frame(&ctx, &mut tab, Vec::new(), &mut actions);
        assert!(
            actions.is_empty(),
            "drawing steady state does not write preferences"
        );
    }

    /// The text a painted shape holds, with where it is.
    fn painted_text(shape: &egui::Shape, out: &mut Vec<(String, egui::Rect)>) {
        match shape {
            egui::Shape::Text(t) => {
                out.push((t.galley.text().to_owned(), t.visual_bounding_rect()));
            }
            egui::Shape::Vec(v) => v.iter().for_each(|s| painted_text(s, out)),
            _ => {}
        }
    }

    #[test]
    fn sidebar_snapshot_moves_rows_but_disclosure_lands_at_once() {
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
            let mut tab = branch_tab();
            tab.collapsed.insert("worktrees".into());
            tab.collapsed.remove("tags");
            let snap = std::sync::Arc::make_mut(tab.snap.as_mut().expect("snapshot"));
            snap.tags.push(canopy_core::TagInfo {
                name: "sample-version".into(),
                target: Some(oid(1)),
                message: None,
            });

            let positions = |tab: &mut RepoTab, time, texts: &mut Vec<_>| {
                let mut frame = ctx.run_ui(
                    egui::RawInput {
                        screen_rect: Some(egui::Rect::from_min_size(
                            egui::Pos2::ZERO,
                            egui::vec2(320.0, 700.0),
                        )),
                        time: Some(time),
                        ..Default::default()
                    },
                    |ui| show(ui, tab, &mut Vec::new()),
                );
                frame.textures_delta.clear();
                texts.clear();
                let mut clips = Vec::new();
                for painted in &frame.shapes {
                    painted_text(&painted.shape, texts);
                    clips.resize(texts.len(), painted.clip_rect);
                }
                clips
            };
            let y = |texts: &[(String, egui::Rect)], label: &str| {
                texts
                    .iter()
                    .find(|(name, _)| name.eq_ignore_ascii_case(label))
                    .unwrap_or_else(|| panic!("{label} should be painted: {texts:?}"))
                    .1
                    .top()
            };
            let mut before = Vec::new();
            positions(&mut tab, 0.0, &mut before);
            positions(&mut tab, 0.1, &mut before);
            let snap = std::sync::Arc::make_mut(tab.snap.as_mut().expect("snapshot"));
            let mut branch = snap.branches[1].clone();
            branch.name = "aardvark".into();
            snap.branches.push(branch);
            tab.snap_index = crate::tab::SnapIndex::new(tab.snap.as_deref().expect("snapshot"));
            tab.generation += 1;
            let mut changed = Vec::new();
            positions(&mut tab, 1.0, &mut changed);
            let mut moving = Vec::new();
            positions(&mut tab, 1.06, &mut moving);
            let mut settled = Vec::new();
            positions(&mut tab, 2.0, &mut settled);
            let (old, new) = (y(&before, "feature"), y(&settled, "feature"));
            assert!(new > old, "the earlier branch makes room for the new row");
            if reduced {
                assert_eq!(y(&changed, "feature"), new);
                assert_eq!(y(&moving, "feature"), new);
            } else {
                assert_eq!(y(&changed, "feature"), old);
                let mid = y(&moving, "feature");
                assert!(old < mid && mid < new, "feature: {old} -> {mid} -> {new}");
            }
            assert!(y(&before, "sample-version") < y(&settled, "sample-version"));
            let tag_gap = |frame| y(frame, "sample-version") - y(frame, "Tags");
            assert_eq!(tag_gap(&changed), tag_gap(&settled));
            assert_eq!(tag_gap(&moving), tag_gap(&settled));

            tab.collapsed.insert("branches".into());
            positions(&mut tab, 3.0, &mut changed);
            assert!(!changed.iter().any(|(name, _)| name == "feature"));
            assert!(y(&changed, "sample-version") < y(&settled, "sample-version"));
            tab.collapsed.remove("branches");
            positions(&mut tab, 3.05, &mut changed);
            assert_eq!(y(&changed, "feature"), y(&settled, "feature"));
            assert_eq!(y(&changed, "sample-version"), y(&settled, "sample-version"));

            // Without the branch again: rows sliding up from below stay inside their list.
            let drop_branch = |tab: &mut RepoTab| {
                let snap = std::sync::Arc::make_mut(tab.snap.as_mut().expect("snapshot"));
                snap.branches.retain(|branch| branch.name != "aardvark");
                tab.snap_index = crate::tab::SnapIndex::new(tab.snap.as_deref().expect("snapshot"));
                tab.generation += 1;
            };
            let with_branch = tab.snap.clone();
            positions(&mut tab, 4.0, &mut changed);
            drop_branch(&mut tab);
            let clips = positions(&mut tab, 5.0, &mut changed);
            let last = changed
                .iter()
                .position(|(name, _)| name == "wt")
                .expect("the last branch");
            assert!(
                clips[last].bottom() <= y(&changed, "Worktrees"),
                "{:?} reaches past its list",
                clips[last]
            );

            // Changed while its list was closed: it opens as it is now, without old rows.
            tab.snap = with_branch;
            tab.snap_index = crate::tab::SnapIndex::new(tab.snap.as_deref().expect("snapshot"));
            tab.generation += 1;
            positions(&mut tab, 6.0, &mut changed);
            positions(&mut tab, 7.0, &mut changed);
            tab.collapsed.insert("branches".into());
            positions(&mut tab, 8.0, &mut changed);
            positions(&mut tab, 8.1, &mut changed);
            drop_branch(&mut tab);
            positions(&mut tab, 8.2, &mut changed);
            tab.collapsed.remove("branches");
            positions(&mut tab, 8.3, &mut changed);
            assert!(!changed.iter().any(|(name, _)| name == "aardvark"));
            assert_eq!(y(&changed, "feature"), old);
        }
    }

    #[test]
    fn sidebar_motion_does_not_pair_duplicate_stashes_or_replay_mixed_changes() {
        let ctx = crate::ui::kit::testkit::ctx();
        let mut tab = branch_tab();
        tab.collapsed.insert("stashes".into());
        let mut state = SidebarMotion::default();
        let observe = |state: &mut SidebarMotion, tab: &RepoTab, width| {
            let _ = crate::ui::kit::testkit::frame(&ctx, Vec::new(), |ui| {
                ui.set_clip_rect(egui::Rect::from_min_size(
                    egui::Pos2::ZERO,
                    egui::vec2(width, 700.0),
                ));
                state.observe(ui, tab, tab.snap.as_deref().expect("snapshot"), None);
            });
        };
        observe(&mut state, &tab, 320.0);
        tab.generation += 1; // A watcher refresh with no sidebar topology change.
        observe(&mut state, &tab, 320.0);
        assert_eq!(state.lanes[&MotionLane::Stashes.key()].revision, 0);

        let snap = std::sync::Arc::make_mut(tab.snap.as_mut().expect("snapshot"));
        snap.stashes = [oid(4), oid(4), oid(5)]
            .into_iter()
            .enumerate()
            .map(|(index, oid)| canopy_core::StashInfo {
                index,
                message: "On main: wip".into(),
                oid,
            })
            .collect();
        tab.generation += 1;
        tab.collapsed.remove("stashes"); // Same frame as the snapshot.
        observe(&mut state, &tab, 320.0);
        assert_eq!(
            state.lanes[&MotionLane::Stashes.key()].revision,
            0,
            "opening a list does not animate its contents"
        );
        assert_eq!(stash_motion_key(&state.duplicate_stashes, oid(4)), None);
        assert_eq!(
            stash_motion_key(&state.duplicate_stashes, oid(5)),
            Some(MotionRow::Stash(oid(5)).key())
        );

        let snap = std::sync::Arc::make_mut(tab.snap.as_mut().expect("snapshot"));
        snap.stashes.remove(0);
        tab.generation += 1;
        observe(&mut state, &tab, 285.0);
        assert_eq!(
            state.lanes[&MotionLane::Stashes.key()].revision,
            0,
            "a concurrent resize settles immediately"
        );
        assert_eq!(
            stash_motion_key(&state.duplicate_stashes, oid(4)),
            Some(MotionRow::Stash(oid(4)).key())
        );

        let snap = std::sync::Arc::make_mut(tab.snap.as_mut().expect("snapshot"));
        snap.stashes.remove(0);
        tab.generation += 1;
        observe(&mut state, &tab, 285.0);
        assert_eq!(
            state.lanes[&MotionLane::Stashes.key()].revision,
            1,
            "a real removal in a stable viewport animates"
        );
    }

    /// #215: a folder row is its chevron and name, no folder glyph; a merged, gone or
    /// squash-merged branch is marked by its glyph alone (each its own shape), with no word after
    /// it, and its spoken name still carries the marker.
    #[test]
    fn folders_and_merged_branches_carry_one_mark_each() {
        let ctx = crate::ui::kit::testkit::ctx();
        ctx.enable_accesskit();
        let mut tab = branch_tab();
        tab.collapsed.clear();
        let names = ["fix/typo", "fix/old", "fix/squashed"];
        if let Some(snap) = tab.snap.as_mut() {
            let snap = std::sync::Arc::make_mut(snap);
            for (n, name) in (10u8..).zip(names) {
                snap.branches.push(canopy_core::BranchInfo {
                    name: name.into(),
                    target: Some(oid(n)),
                    is_head: false,
                    upstream: None,
                    ahead: 0,
                    behind: 0,
                    worktree: None,
                });
            }
        }
        tab.snap_index = crate::tab::SnapIndex::new(tab.snap.as_ref().expect("snapshot"));
        let reasons = [
            canopy_core::MergedReason::Reachable,
            canopy_core::MergedReason::UpstreamGone,
            canopy_core::MergedReason::SquashMerged,
        ];
        let rows: std::sync::Arc<[canopy_core::MergedBranch]> = names
            .iter()
            .zip(reasons)
            .map(|(name, reason)| canopy_core::MergedBranch {
                name: (*name).into(),
                is_head: false,
                reason: Some(reason),
            })
            .collect();
        tab.merged = Some(Ok(crate::tab::MergedMarks::new(vec!["main".into()], rows)));
        let mut actions = Vec::new();
        let mut texts = Vec::new();
        for _ in 0..2 {
            let shapes = crate::ui::kit::testkit::frame(&ctx, Vec::new(), |ui| {
                ui.set_max_size(egui::vec2(260.0, 700.0));
                show(ui, &mut tab, &mut actions);
            });
            texts.clear();
            for c in &shapes {
                painted_text(&c.shape, &mut texts);
            }
        }
        let painted = |glyph: &str| texts.iter().any(|(t, _)| t == glyph);
        let folder = texts
            .iter()
            .find(|(t, _)| t == "fix")
            .map_or_else(|| panic!("the folder row: {texts:?}"), |(_, r)| r.y_range());
        // The worktree rows keep their folder glyph; the folder row has none.
        let on_folder_row = texts
            .iter()
            .filter(|(_, r)| r.y_range().intersects(folder))
            .map(|(t, _)| t.as_str())
            .collect::<Vec<_>>();
        assert!(
            !on_folder_row.contains(&icon::FOLDER_OPEN)
                && !on_folder_row.contains(&icon::FOLDER_SIMPLE),
            "no folder glyph: {on_folder_row:?}"
        );
        for word in ["merged", "gone", "squash?"] {
            assert!(!painted(word), "no {word} word after the name: {texts:?}");
        }
        assert!(painted(icon::GIT_MERGE), "merged glyph");
        assert!(painted(icon::CLOUD_SLASH), "gone glyph");
        assert!(painted(icon::ARROWS_MERGE), "squash-merged glyph");
        let spoken: Vec<String> = sidebar_frame(&ctx, &mut tab, Vec::new(), &mut actions)
            .iter()
            .filter_map(|n| n.label().map(str::to_owned))
            .collect();
        for heard in ["fix/typo, merged", "fix/old, gone", "fix/squashed, squash?"] {
            assert!(spoken.iter().any(|l| l == heard), "{heard} in {spoken:?}");
        }
    }

    /// F10: at each level of the branch tree a folder and a branch share one glyph column (the
    /// folder's chevron where the branch's icon is) and one label column; a folder's children
    /// sit one tree level further in.
    #[test]
    fn folders_and_branches_at_one_level_share_their_columns() {
        let ctx = crate::ui::kit::testkit::ctx();
        let mut tab = branch_tab();
        tab.collapsed.clear();
        if let Some(snap) = tab.snap.as_mut() {
            std::sync::Arc::make_mut(snap)
                .branches
                .push(canopy_core::BranchInfo {
                    name: "fix/typo".into(),
                    target: Some(oid(10)),
                    is_head: false,
                    upstream: None,
                    ahead: 0,
                    behind: 0,
                    worktree: None,
                });
        }
        tab.snap_index = crate::tab::SnapIndex::new(tab.snap.as_ref().expect("snapshot"));
        let mut actions = Vec::new();
        let mut texts = Vec::new();
        for _ in 0..2 {
            let shapes = crate::ui::kit::testkit::frame(&ctx, Vec::new(), |ui| {
                ui.set_max_size(egui::vec2(260.0, 700.0));
                show(ui, &mut tab, &mut actions);
            });
            texts.clear();
            for c in &shapes {
                painted_text(&c.shape, &mut texts);
            }
        }
        // Labels by where their text starts (`painted_text` measures ink, which differs by
        // letter); glyphs by their ink.
        let mut origins = Vec::new();
        let shapes = crate::ui::kit::testkit::frame(&ctx, Vec::new(), |ui| {
            ui.set_max_size(egui::vec2(260.0, 700.0));
            show(ui, &mut tab, &mut actions);
        });
        for c in &shapes {
            if let egui::Shape::Text(t) = &c.shape {
                origins.push((t.galley.text().to_owned(), t.pos.x));
            }
        }
        let rect = |text: &str| {
            texts
                .iter()
                .find(|(t, _)| t == text)
                .unwrap_or_else(|| panic!("{text}: {texts:?}"))
                .1
        };
        let starts = |text: &str| {
            origins
                .iter()
                .find(|(t, _)| t == text)
                .unwrap_or_else(|| panic!("{text}: {origins:?}"))
                .1
        };
        let (folder, branch) = (rect("fix"), rect("feature"));
        assert!(
            (starts("fix") - starts("feature")).abs() < 0.5,
            "one label column: folder {} branch {}",
            starts("fix"),
            starts("feature")
        );
        // The name says it is a branch; only a state has a mark.
        assert!(
            !texts
                .iter()
                .any(|(t, r)| t == icon::GIT_BRANCH && r.y_range().intersects(branch.y_range())),
            "{texts:?}"
        );
        assert!(
            texts
                .iter()
                .any(|(t, r)| t == icon::CARET_RIGHT && r.y_range().intersects(folder.y_range())),
            "the folder's chevron"
        );
        let step = theme::metrics().tree_indent;
        assert!(
            (starts("typo") - (starts("feature") + step)).abs() < 0.5,
            "a child one level in: {} vs {}",
            starts("typo"),
            starts("feature") + step
        );
    }

    /// #139: the rows of a section sit right of its header's title in every section, and a
    /// remote's branches one level right of the remote.
    #[test]
    fn items_sit_right_of_their_section_headers() {
        let ctx = crate::ui::kit::testkit::ctx();
        ctx.enable_accesskit();
        let mut tab = branch_tab();
        tab.collapsed.clear();
        let remote = tab_with(vec![origin()]).snap.expect("snapshot");
        if let Some(snap) = tab.snap.as_mut() {
            let snap = std::sync::Arc::make_mut(snap);
            snap.remotes = remote.remotes.clone();
            snap.remote_branches = vec![canopy_core::RemoteBranchInfo {
                remote: "origin".into(),
                branch: "main".into(),
                target: Some(oid(1)),
            }];
            snap.tags = vec![canopy_core::TagInfo {
                name: "v1".into(),
                target: Some(oid(1)),
                message: None,
            }];
            snap.stashes = vec![canopy_core::StashInfo {
                index: 0,
                message: "On main: wip".into(),
                oid: oid(5),
            }];
        }
        tab.snap_index = crate::tab::SnapIndex::new(tab.snap.as_ref().expect("snapshot"));
        let mut actions = Vec::new();
        let mut texts = Vec::new();
        for _ in 0..2 {
            let shapes = crate::ui::kit::testkit::frame(&ctx, Vec::new(), |ui| {
                ui.set_max_size(egui::vec2(260.0, 700.0));
                show(ui, &mut tab, &mut actions);
            });
            texts.clear();
            for c in &shapes {
                painted_text(&c.shape, &mut texts);
            }
        }
        // The glyphs of `glyph`, top to bottom.
        let lefts = |glyph: &str| -> Vec<f32> {
            let mut found: Vec<_> = texts.iter().filter(|(t, _)| t == glyph).collect();
            found.sort_by(|a, b| a.1.top().total_cmp(&b.1.top()));
            found.into_iter().map(|(_, r)| r.left()).collect()
        };
        let left_of = |label: &str| {
            texts
                .iter()
                .find(|(t, _)| t == label)
                .unwrap_or_else(|| panic!("{label}: {texts:?}"))
                .1
                .left()
        };
        let rows_of = |label: &str| {
            texts
                .iter()
                .find(|(t, _)| t == label)
                .unwrap_or_else(|| panic!("{label}: {texts:?}"))
                .1
                .y_range()
        };
        let step = theme::metrics().tree_indent / 2.0;
        for (section, name) in [("Branches", "main"), ("Tags", "v1"), ("Stashes", "wip")] {
            let row = texts
                .iter()
                .filter(|(t, _)| t.ends_with(name))
                .map(|(_, r)| r.left())
                .reduce(f32::min)
                .unwrap_or_else(|| panic!("{name}: {texts:?}"));
            let header = left_of(section);
            assert!(row > header + step, "{section}: {header} {row}");
        }
        let worktrees = left_of("Worktrees");
        assert!(
            lefts(icon::FOLDER_SIMPLE)[0] > worktrees + step,
            "worktrees"
        );
        // Remotes: the remote sits right of the header, its branch one level further in than the
        // remote's chevron (F10: a folder's chevron is in the glyph column of its level).
        let remotes = left_of("Remotes");
        let origin = left_of("origin");
        assert!(origin > remotes + step, "remote {remotes} {origin}");
        let chevron = texts
            .iter()
            .find(|(t, r)| t == icon::CARET_RIGHT && r.y_range().intersects(rows_of("origin")))
            .map(|(_, r)| r.left())
            .expect("the remote's chevron");
        let remote_branch = texts
            .iter()
            .filter(|(t, r)| t == "main" && r.top() > rows_of("origin").max)
            .map(|(_, r)| r.left())
            .next()
            .expect("the remote's branch");
        assert!(
            remote_branch > chevron + step,
            "remote branch {chevron} {remote_branch}"
        );
    }

    /// A11Y-3: each section's rows are one Tab stop (the checked-out branch for Branches), the
    /// arrows move between them, and the rows are announced inside a list named after the section.
    #[test]
    fn each_section_is_one_tab_stop_with_arrows_inside() {
        let ctx = egui::Context::default();
        ctx.enable_accesskit();
        crate::ui::fonts::install(&ctx);
        crate::ui::motion::set_reduced(true);
        let mut tab = tab_with(Vec::new());
        let branch = |name: &str, is_head: bool| canopy_core::BranchInfo {
            name: name.into(),
            target: None,
            is_head,
            upstream: None,
            ahead: 0,
            behind: 0,
            worktree: None,
        };
        let tag = |name: &str| canopy_core::TagInfo {
            name: name.into(),
            target: None,
            message: None,
        };
        tab.snap = Some(std::sync::Arc::new(canopy_core::RepoSnapshot {
            branches: vec![
                branch("feature/a", false),
                branch("main", true),
                branch("zeta", false),
            ],
            tags: vec![tag("v2"), tag("v1")],
            ..Default::default()
        }));
        tab.snap_index = crate::tab::SnapIndex::new(tab.snap.as_deref().expect("snapshot"));
        let mut actions = Vec::new();
        let press = |key: egui::Key| {
            vec![egui::Event::Key {
                key,
                physical_key: None,
                pressed: true,
                repeat: false,
                modifiers: egui::Modifiers::default(),
            }]
        };
        let _ = sidebar_frame(&ctx, &mut tab, Vec::new(), &mut actions);
        let mut path = Vec::new();
        for key in [
            egui::Key::Tab,
            egui::Key::Tab,
            egui::Key::ArrowDown,
            egui::Key::Tab,
            egui::Key::Tab,
            egui::Key::Tab,
            egui::Key::Tab,
            egui::Key::Tab,
            egui::Key::ArrowDown,
            egui::Key::Tab,
        ] {
            let _ = sidebar_frame(&ctx, &mut tab, press(key), &mut actions);
            let (nodes, focused) = sidebar_frame_focus(&ctx, &mut tab, Vec::new(), &mut actions);
            path.push(focused.unwrap_or_default());
            if key == egui::Key::Tab && path.len() == 2 {
                let list = nodes
                    .iter()
                    .find(|n| n.role() == Role::Tree && n.label() == Some("Branches"))
                    .expect("the branches tree");
                assert_eq!(list.label(), Some("Branches"));
                // main, zeta, the feature folder and feature/a inside it.
                assert_eq!(list.children().len(), 4, "the branch rows are its parts");
            }
        }
        crate::ui::motion::set_reduced(false);
        let open = |s: &str| a11y::disclosure_name(s, true);
        assert_eq!(
            path,
            [
                open("Branches"),
                "main".to_owned(),
                "zeta".to_owned(),
                open("Remotes"),
                "Publish…".to_owned(),
                "Add remote…".to_owned(),
                open("Tags"),
                "v2".to_owned(),
                "v1".to_owned(),
                open("Stashes"),
            ],
            "{path:?}"
        );
        assert!(actions.is_empty(), "{actions:?}");
    }

    /// Branches group into folders by their prefixes: a folder is a tree item with its expanded
    /// state, a click closes it (hiding what it holds) and the choice is saved with the
    /// repository's other sidebar choices.
    #[test]
    fn a_prefix_folder_collapses_and_the_choice_is_remembered() {
        let ctx = egui::Context::default();
        ctx.enable_accesskit();
        crate::ui::fonts::install(&ctx);
        crate::ui::motion::set_reduced(true);
        let mut tab = tab_with(Vec::new());
        let branch = |name: &str, is_head: bool| canopy_core::BranchInfo {
            name: name.into(),
            target: None,
            is_head,
            upstream: None,
            ahead: 0,
            behind: 0,
            worktree: None,
        };
        tab.snap = Some(std::sync::Arc::new(canopy_core::RepoSnapshot {
            branches: vec![
                branch("main", true),
                branch("feature/a", false),
                branch("feature/b", false),
            ],
            ..Default::default()
        }));
        tab.snap_index = crate::tab::SnapIndex::new(tab.snap.as_deref().expect("snapshot"));
        let mut actions = Vec::new();
        let _ = sidebar_frame(&ctx, &mut tab, Vec::new(), &mut actions);
        let nodes = sidebar_frame(&ctx, &mut tab, Vec::new(), &mut actions);
        let open = a11y::disclosure_name("feature, folder of 2 branches", true);
        let folder = named(&nodes, &open).expect("the open folder");
        assert_eq!(folder.role(), Role::TreeItem);
        assert_eq!(folder.is_expanded(), Some(true));
        // A branch is announced by its whole name; the branch without a prefix stays at the top.
        assert!(named(&nodes, "feature/a").is_some() && named(&nodes, "feature/b").is_some());
        assert!(named(&nodes, "main").is_some());

        let at = center(folder);
        let _ = sidebar_frame(&ctx, &mut tab, click(at), &mut actions);
        let nodes = sidebar_frame(&ctx, &mut tab, Vec::new(), &mut actions);
        assert!(tab.collapsed.contains("folder:feature"));
        assert!(
            named(&nodes, "feature/a").is_none(),
            "closed folders hide their branches"
        );
        let closed = a11y::disclosure_name("feature, folder of 2 branches", false);
        assert!(named(&nodes, &closed).is_some());
        assert!(
            actions.iter().any(|a| matches!(a, Action::RememberSidebar { closed, .. } if closed.contains("folder:feature"))),
            "{actions:?}"
        );
    }

    fn oid(n: u8) -> canopy_core::Oid {
        canopy_core::Oid::from_bytes(&[n; 20]).expect("oid")
    }

    /// A tab whose branches are main (checked out), feature and wt (checked out in another
    /// worktree), each at its own commit.
    fn branch_tab() -> RepoTab {
        let mut tab = tab_with(Vec::new());
        let branch =
            |name: &str, n: u8, is_head: bool, worktree: Option<&str>| canopy_core::BranchInfo {
                name: name.into(),
                target: Some(oid(n)),
                is_head,
                upstream: None,
                ahead: 0,
                behind: 0,
                worktree: worktree.map(std::path::PathBuf::from),
            };
        tab.snap = Some(std::sync::Arc::new(canopy_core::RepoSnapshot {
            branches: vec![
                branch("main", 1, true, None),
                branch("feature", 2, false, None),
                branch("wt", 3, false, Some("/work/canopy-wt")),
            ],
            worktrees: vec![
                canopy_core::WorktreeInfo {
                    path: "/work/canopy".into(),
                    branch: Some("main".into()),
                    head: Some(oid(1)),
                    current: true,
                    main: true,
                    state: WorktreeState::Ready,
                    locked: None,
                },
                canopy_core::WorktreeInfo {
                    path: "/work/canopy-wt".into(),
                    branch: Some("wt".into()),
                    head: Some(oid(3)),
                    current: false,
                    main: false,
                    state: WorktreeState::Ready,
                    locked: None,
                },
            ],
            ..Default::default()
        }));
        tab.snap_index = crate::tab::SnapIndex::new(tab.snap.as_deref().expect("snapshot"));
        tab
    }

    #[test]
    fn branch_drop_only_prepares_a_confirmation_for_the_original_head() {
        let mut tab = branch_tab();
        tab.trust = crate::tab::RepoTrust::Trusted;
        let mut snap = (**tab.snap.as_ref().expect("snapshot")).clone();
        snap.head.branch = Some("main".into());
        snap.head.oid = Some(oid(1));
        let main = DropBranch::local(&snap.branches[0]).expect("main");
        let topic = DropBranch::local(&snap.branches[1]).expect("topic");
        let linked = DropBranch::local(&snap.branches[2]).expect("linked");
        let drag = |source: DropBranch| BranchDrag {
            repo: tab.path.clone(),
            source,
            head: Some(("main".into(), oid(1))),
        };
        let toward_main = branch_drop(&tab, &snap, &drag(topic.clone()), &main).expect("merge");
        assert!(
            matches!(toward_main.0, Action::BranchDrop { rebase: false, request, .. } if request.head_tip == oid(1) && request.other_tip == oid(2))
        );
        let toward_topic = branch_drop(&tab, &snap, &drag(main.clone()), &topic).expect("rebase");
        assert!(matches!(
            toward_topic.0,
            Action::BranchDrop { rebase: true, .. }
        ));
        branch_drop(&tab, &snap, &drag(main.clone()), &main).expect_err("invalid drop");
        // As in Git, a branch that another worktree has checked out can be merged or rebased onto.
        branch_drop(&tab, &snap, &drag(main.clone()), &linked).expect("rebase onto it");
        branch_drop(&tab, &snap, &drag(linked.clone()), &main).expect("merge it");
        branch_drop(&tab, &snap, &drag(topic.clone()), &linked).expect_err("invalid drop");
        let wrong_path = BranchDrag {
            repo: "/elsewhere".into(),
            ..drag(main.clone())
        };
        branch_drop(&tab, &snap, &wrong_path, &topic).expect_err("invalid drop");
        let remote = canopy_core::RemoteBranchInfo {
            remote: "origin".into(),
            branch: "develop".into(),
            target: Some(oid(4)),
        };
        let remote_branch = DropBranch::remote(&remote).expect("remote");
        snap.remote_branches.push(remote);
        let to_remote =
            branch_drop(&tab, &snap, &drag(main.clone()), &remote_branch).expect("remote rebase");
        assert!(matches!(
            to_remote.0,
            Action::BranchDrop {
                rebase: true,
                rebase_only: true,
                ..
            }
        ));
        let from_remote =
            branch_drop(&tab, &snap, &drag(remote_branch), &main).expect("remote merge");
        assert!(matches!(
            from_remote.0,
            Action::BranchDrop { rebase: false, .. }
        ));
        let source = drag(topic);
        for changed in [
            BranchDrag {
                head: Some(("main".into(), oid(9))),
                ..drag(source.source.clone())
            },
            drag(DropBranch {
                tip: oid(9),
                ..source.source.clone()
            }),
        ] {
            branch_drop(&tab, &snap, &changed, &main).expect_err("moved since the drag began");
        }
        tab.running = Some("Busy".into());
        branch_drop(&tab, &snap, &source, &main).expect_err("invalid drop");
        tab.running = None;
        snap.state = canopy_core::RepoState::Merge;
        branch_drop(&tab, &snap, &source, &main).expect_err("invalid drop");
        snap.state = canopy_core::RepoState::Clean;
        tab.trust = crate::tab::RepoTrust::Untrusted;
        branch_drop(&tab, &snap, &source, &main).expect_err("invalid drop");
    }

    /// The selected state of the row named `label`, and whether it is announced as current.
    fn row_state(nodes: &[egui::accesskit::Node], label: &str) -> (Option<bool>, bool) {
        let n = named(nodes, label).unwrap_or_else(|| panic!("{label}"));
        (n.is_selected(), n.aria_current().is_some())
    }

    /// The branch clicked shows selected while History shows its commit; the checked-out branch
    /// is announced as current, not as selected.
    #[test]
    fn a_clicked_branch_shows_selected_apart_from_the_checked_out_one() {
        let ctx = egui::Context::default();
        ctx.enable_accesskit();
        crate::ui::fonts::install(&ctx);
        crate::ui::motion::set_reduced(true);
        let mut tab = branch_tab();
        let mut actions = Vec::new();
        let _ = sidebar_frame(&ctx, &mut tab, Vec::new(), &mut actions);
        let nodes = sidebar_frame(&ctx, &mut tab, Vec::new(), &mut actions);
        assert_eq!(row_state(&nodes, "main"), (Some(false), true));
        assert_eq!(row_state(&nodes, "feature"), (Some(false), false));

        let at = center(named(&nodes, "feature").expect("feature"));
        let _ = sidebar_frame(&ctx, &mut tab, click(at), &mut actions);
        assert!(
            matches!(actions.as_slice(), [Action::Reveal(o)] if *o == oid(2)),
            "{actions:?}"
        );
        // What the app does with the Reveal.
        tab.select_commit(oid(2));
        let nodes = sidebar_frame(&ctx, &mut tab, Vec::new(), &mut actions);
        assert_eq!(row_state(&nodes, "feature"), (Some(true), false));
        assert_eq!(row_state(&nodes, "main"), (Some(false), true));

        // Another commit chosen in History lets go of the branch.
        tab.select_commit(oid(9));
        let nodes = sidebar_frame(&ctx, &mut tab, Vec::new(), &mut actions);
        crate::ui::motion::set_reduced(false);
        assert_eq!(row_state(&nodes, "feature"), (Some(false), false));
    }

    #[test]
    fn small_pointer_movement_still_clicks_the_branch_without_starting_a_drag() {
        use egui::{Event, Modifiers, PointerButton};
        let ctx = egui::Context::default();
        ctx.enable_accesskit();
        crate::ui::fonts::install(&ctx);
        let mut tab = branch_tab();
        let mut actions = Vec::new();
        let _ = sidebar_frame(&ctx, &mut tab, Vec::new(), &mut actions);
        let nodes = sidebar_frame(&ctx, &mut tab, Vec::new(), &mut actions);
        let at = center(named(&nodes, "feature").expect("feature row"));
        let one_pixel = at + egui::vec2(1.0, 0.0);
        let down = Event::PointerButton {
            pos: at,
            button: PointerButton::Primary,
            pressed: true,
            modifiers: Modifiers::NONE,
        };
        let up = Event::PointerButton {
            pos: one_pixel,
            button: PointerButton::Primary,
            pressed: false,
            modifiers: Modifiers::NONE,
        };
        let _ = sidebar_frame(
            &ctx,
            &mut tab,
            vec![Event::PointerMoved(at), down],
            &mut actions,
        );
        let _ = sidebar_frame(
            &ctx,
            &mut tab,
            vec![Event::PointerMoved(one_pixel)],
            &mut actions,
        );
        assert!(!egui::DragAndDrop::has_payload_of_type::<BranchDrag>(&ctx));
        let _ = sidebar_frame(&ctx, &mut tab, vec![up], &mut actions);
        assert!(matches!(actions.as_slice(), [Action::Reveal(oid)] if *oid == self::oid(2)));
    }

    #[test]
    fn dragging_a_branch_onto_the_checked_out_one_asks_to_merge_it() {
        use egui::{Event, Modifiers, PointerButton};
        let ctx = egui::Context::default();
        ctx.enable_accesskit();
        crate::ui::fonts::install(&ctx);
        let mut tab = branch_tab();
        tab.trust = crate::tab::RepoTrust::Trusted;
        let snap = std::sync::Arc::make_mut(tab.snap.as_mut().expect("snapshot"));
        snap.head.branch = Some("main".into());
        snap.head.oid = Some(oid(1));
        let mut actions = Vec::new();
        let _ = sidebar_frame(&ctx, &mut tab, Vec::new(), &mut actions);
        let nodes = sidebar_frame(&ctx, &mut tab, Vec::new(), &mut actions);
        let from = center(named(&nodes, "feature").expect("feature row"));
        let to = center(named(&nodes, "main").expect("main row"));
        let button = |pos, pressed| Event::PointerButton {
            pos,
            button: PointerButton::Primary,
            pressed,
            modifiers: Modifiers::NONE,
        };
        for events in [
            vec![Event::PointerMoved(from), button(from, true)],
            vec![Event::PointerMoved(from.lerp(to, 0.5))],
            vec![Event::PointerMoved(to)],
            vec![button(to, false)],
        ] {
            let _ = sidebar_frame(&ctx, &mut tab, events, &mut actions);
        }
        assert!(
            matches!(
                actions.as_slice(),
                [Action::BranchDrop { rebase: false, other, .. }] if other == "feature"
            ),
            "{actions:?}"
        );
    }

    /// A branch checked out in another worktree looks like any branch (its folder is under
    /// Worktrees) and opens that worktree on a double click instead of trying a checkout git
    /// would refuse.
    #[test]
    fn a_branch_in_another_worktree_opens_it() {
        let ctx = egui::Context::default();
        ctx.enable_accesskit();
        crate::ui::fonts::install(&ctx);
        crate::ui::motion::set_reduced(true);
        let mut tab = branch_tab();
        let mut actions = Vec::new();
        let _ = sidebar_frame(&ctx, &mut tab, Vec::new(), &mut actions);
        let nodes = sidebar_frame(&ctx, &mut tab, Vec::new(), &mut actions);
        let at = center(named(&nodes, "wt").expect("the branch is listed by its name"));
        let mut events = click(at);
        events.extend(click(at));
        let _ = sidebar_frame(&ctx, &mut tab, events, &mut actions);
        crate::ui::motion::set_reduced(false);
        assert!(
            actions.iter().any(
                |a| matches!(a, Action::SwitchWorktree(p) if p == std::path::Path::new("/work/canopy-wt"))
            ),
            "{actions:?}"
        );
        assert!(
            !actions
                .iter()
                .any(|a| matches!(a, Action::Op(Op::Checkout(_)))),
            "{actions:?}"
        );
    }

    /// Worktrees list the working folders apart from the branches: the open one marked current,
    /// a click showing a folder's commit, a double click opening it.
    #[test]
    fn worktrees_have_their_own_section() {
        let ctx = egui::Context::default();
        ctx.enable_accesskit();
        crate::ui::fonts::install(&ctx);
        crate::ui::motion::set_reduced(true);
        let mut tab = branch_tab();
        let mut actions = Vec::new();
        let _ = sidebar_frame(&ctx, &mut tab, Vec::new(), &mut actions);
        let nodes = sidebar_frame(&ctx, &mut tab, Vec::new(), &mut actions);
        assert_eq!(
            row_state(&nodes, "canopy, worktree on main"),
            (Some(false), true)
        );
        let other = "canopy-wt, worktree on wt";
        assert_eq!(row_state(&nodes, other), (Some(false), false));
        assert!(named(&nodes, "Worktrees").is_some(), "its own section");

        let at = center(named(&nodes, other).expect(other));
        let _ = sidebar_frame(&ctx, &mut tab, click(at), &mut actions);
        assert!(
            matches!(actions.as_slice(), [Action::Reveal(o)] if *o == oid(3)),
            "{actions:?}"
        );
        tab.select_commit(oid(3));
        let nodes = sidebar_frame(&ctx, &mut tab, Vec::new(), &mut actions);
        assert_eq!(row_state(&nodes, other), (Some(true), false));
        assert_eq!(
            row_state(&nodes, "wt"),
            (Some(false), false),
            "the branch at the same commit stays unpicked"
        );

        actions.clear();
        let mut events = click(at);
        events.extend(click(at));
        let _ = sidebar_frame(&ctx, &mut tab, events, &mut actions);
        crate::ui::motion::set_reduced(false);
        assert!(
            actions.iter().any(
                |a| matches!(a, Action::SwitchWorktree(p) if p == std::path::Path::new("/work/canopy-wt"))
            ),
            "{actions:?}"
        );
    }

    /// #90: a worktree row says when its folder is missing or locked (and why), and its menu
    /// offers removal only where it can run: not for the main folder, the open one or a locked
    /// one; a missing one is forgotten instead; one open in another tab says which.
    #[test]
    fn worktree_rows_say_missing_and_locked_and_offer_removal_only_where_it_can_run() {
        let info = |path: &str, branch: &str, state: WorktreeState, locked: Option<&str>| {
            canopy_core::WorktreeInfo {
                path: path.into(),
                branch: Some(branch.into()),
                head: Some(oid(3)),
                current: false,
                main: false,
                state,
                locked: locked.map(str::to_owned),
            }
        };
        let rows = vec![
            canopy_core::WorktreeInfo {
                current: true,
                main: true,
                ..info("/work/canopy", "main", WorktreeState::Ready, None)
            },
            info("/work/a-clean", "clean", WorktreeState::Ready, None),
            info(
                "/work/b-usb",
                "usb",
                WorktreeState::Ready,
                Some("on a USB drive"),
            ),
            info("/work/c-gone", "gone", WorktreeState::Missing, None),
            info("/work/d-both", "both", WorktreeState::Missing, Some("")),
            info("/work/e-tab", "tabbed", WorktreeState::Ready, None),
        ];
        // The menu of the row spoken as `row`, and what clicking `item` in it asks for.
        let menu = |row: &str, item: Option<&str>| {
            let ctx = egui::Context::default();
            ctx.enable_accesskit();
            crate::ui::fonts::install(&ctx);
            crate::ui::motion::set_reduced(true);
            let mut tab = branch_tab();
            if let Some(snap) = tab.snap.as_mut() {
                std::sync::Arc::make_mut(snap).worktrees = rows.clone();
            }
            tab.open_elsewhere = vec![("/work/e-tab".into(), "Review".into())];
            let mut actions = Vec::new();
            let _ = sidebar_frame(&ctx, &mut tab, Vec::new(), &mut actions);
            let nodes = sidebar_frame(&ctx, &mut tab, Vec::new(), &mut actions);
            let at = center(named(&nodes, row).unwrap_or_else(|| panic!("{row}")));
            let right_click = [true, false].map(|pressed| egui::Event::PointerButton {
                pos: at,
                button: egui::PointerButton::Secondary,
                pressed,
                modifiers: egui::Modifiers::default(),
            });
            let mut events = vec![egui::Event::PointerMoved(at)];
            events.extend(right_click);
            let _ = sidebar_frame(&ctx, &mut tab, events, &mut actions);
            let nodes = sidebar_frame(&ctx, &mut tab, Vec::new(), &mut actions);
            let labels: Vec<String> = nodes
                .iter()
                .filter(|n| n.role() == Role::MenuItem)
                .filter_map(|n| n.label().map(str::to_owned))
                .collect();
            if let Some(item) = item {
                let at =
                    center(named(&nodes, item).unwrap_or_else(|| panic!("{item}: {labels:?}")));
                let _ = sidebar_frame(&ctx, &mut tab, click(at), &mut actions);
            }
            crate::ui::motion::set_reduced(false);
            (labels, actions)
        };
        let has = |labels: &[String], text: &str| labels.iter().any(|l| l == text);

        // The main folder, which is also the open one: nothing to remove.
        let (labels, _) = menu("canopy, worktree on main", None);
        assert!(
            has(&labels, "Copy path")
                && !labels
                    .iter()
                    .any(|l| l.contains("emove") || l.contains("orget")),
            "{labels:?}"
        );
        // A plain linked folder.
        let (labels, actions) = menu("a-clean, worktree on clean", Some("Remove worktree…"));
        assert!(has(&labels, "Open worktree"), "{labels:?}");
        assert!(
            actions.iter().any(|a| matches!(a, Action::RemoveWorktree(p) if p == std::path::Path::new("/work/a-clean"))),
            "{actions:?}"
        );
        // Locked: listed as such, no removal, no forgetting.
        let (labels, _) = menu("b-usb, worktree on usb, locked: on a USB drive", None);
        assert!(
            !labels
                .iter()
                .any(|l| l.contains("emove") || l.contains("orget")),
            "{labels:?}"
        );
        // Missing: it cannot be opened, and is forgotten.
        let (labels, actions) = menu(
            "c-gone, worktree on gone, folder missing",
            Some("Forget missing worktrees…"),
        );
        assert!(
            !has(&labels, "Open worktree") && !has(&labels, "Remove worktree…"),
            "{labels:?}"
        );
        assert!(
            actions.iter().any(|a| matches!(a, Action::ForgetWorktrees)),
            "{actions:?}"
        );
        // Missing and locked: git keeps it.
        let (labels, _) = menu("d-both, worktree on both, folder missing, locked", None);
        assert!(
            !labels
                .iter()
                .any(|l| l.contains("emove") || l.contains("orget")),
            "{labels:?}"
        );
        // Open in another tab: the entry names the tab.
        let (labels, _) = menu("e-tab, worktree on tabbed", None);
        assert!(
            has(&labels, "Remove worktree… (open in tab Review)"),
            "{labels:?}"
        );
    }

    /// Submodules have their own section: an initialized one opens in a tab on a double click, one
    /// never initialized does not, and removal asks first.
    #[test]
    fn submodules_have_their_own_section() {
        let ctx = egui::Context::default();
        ctx.enable_accesskit();
        crate::ui::fonts::install(&ctx);
        crate::ui::motion::set_reduced(true);
        let mut tab = branch_tab();
        let sub = |path: &str, checked_out: bool| canopy_core::SubmoduleInfo {
            name: path.into(),
            path: path.into(),
            path_os: path.into(),
            url: Some(format!("https://example.com/{path}.git")),
            head_id: Some(oid(7)),
            index_id: Some(oid(7)),
            workdir_id: checked_out.then(|| oid(7)),
            conflicted: false,
            dirty: None,
        };
        if let Some(snap) = tab.snap.as_mut() {
            std::sync::Arc::make_mut(snap).submodules =
                vec![sub("deps/lib", true), sub("deps/idle", false)];
        }
        // The other sections out of the way, so the rows are inside the frame.
        for key in ["branches", "worktrees", "remotes", "tags", "stashes"] {
            tab.collapsed.insert(key.to_owned());
        }
        let mut actions = Vec::new();
        let _ = sidebar_frame(&ctx, &mut tab, Vec::new(), &mut actions);
        let nodes = sidebar_frame(&ctx, &mut tab, Vec::new(), &mut actions);
        assert!(named(&nodes, "Submodules").is_some(), "its own section");
        let idle = "deps/idle, submodule, Not initialized";
        let lib = "deps/lib, submodule, Up to date";
        let at = center(named(&nodes, lib).expect(lib));
        let mut events = click(at);
        events.extend(click(at));
        let _ = sidebar_frame(&ctx, &mut tab, events, &mut actions);
        assert!(
            actions
                .iter()
                .any(|a| matches!(a, Action::OpenRepo(p) if p.ends_with("deps/lib"))),
            "{actions:?}"
        );

        actions.clear();
        let at = center(named(&nodes, idle).expect(idle));
        let mut events = click(at);
        events.extend(click(at));
        let _ = sidebar_frame(&ctx, &mut tab, events, &mut actions);
        crate::ui::motion::set_reduced(false);
        assert!(actions.is_empty(), "{actions:?}");
    }

    #[test]
    fn a_large_submodule_list_only_builds_visible_rows() {
        let ctx = crate::ui::kit::testkit::ctx();
        ctx.enable_accesskit();
        let mut tab = branch_tab();
        let snap = std::sync::Arc::make_mut(tab.snap.as_mut().expect("snapshot"));
        snap.submodules = (0..1000)
            .map(|i| canopy_core::SubmoduleInfo {
                name: format!("deps/lib-{i}"),
                path: format!("deps/lib-{i}"),
                path_os: format!("deps/lib-{i}").into(),
                url: None,
                head_id: Some(oid(7)),
                index_id: Some(oid(7)),
                workdir_id: Some(oid(7)),
                conflicted: false,
                dirty: None,
            })
            .collect();
        for key in ["branches", "worktrees", "remotes", "tags", "stashes"] {
            tab.collapsed.insert(key.into());
        }
        let mut actions = Vec::new();
        let _ = sidebar_frame(&ctx, &mut tab, Vec::new(), &mut actions);
        let nodes = sidebar_frame(&ctx, &mut tab, Vec::new(), &mut actions);
        let rows = nodes
            .iter()
            .filter(|n| n.label().is_some_and(|s| s.contains(", submodule,")))
            .count();
        assert!(
            rows > 0 && rows < 30,
            "built {rows} submodule rows for a 700-point viewport"
        );
    }

    /// A removed submodule is staged for deletion, not committed yet; it leaves the list at
    /// once instead of staying behind as "Not initialized" with an Initialize action.
    #[test]
    fn a_submodule_whose_removal_is_staged_leaves_the_list() {
        let ctx = egui::Context::default();
        ctx.enable_accesskit();
        crate::ui::fonts::install(&ctx);
        crate::ui::motion::set_reduced(true);
        let mut tab = branch_tab();
        let sub = |path: &str, index: Option<u8>| canopy_core::SubmoduleInfo {
            name: path.into(),
            path: path.into(),
            path_os: path.into(),
            url: Some(format!("https://example.com/{path}.git")),
            head_id: Some(oid(7)),
            index_id: index.map(oid),
            workdir_id: index.map(oid),
            conflicted: false,
            dirty: None,
        };
        if let Some(snap) = tab.snap.as_mut() {
            std::sync::Arc::make_mut(snap).submodules =
                vec![sub("deps/lib", Some(7)), sub("deps/gone", None)];
        }
        for key in ["branches", "worktrees", "remotes", "tags", "stashes"] {
            tab.collapsed.insert(key.to_owned());
        }
        let mut actions = Vec::new();
        let _ = sidebar_frame(&ctx, &mut tab, Vec::new(), &mut actions);
        let nodes = sidebar_frame(&ctx, &mut tab, Vec::new(), &mut actions);
        crate::ui::motion::set_reduced(false);
        assert!(
            named(&nodes, "deps/lib, submodule, Up to date").is_some(),
            "the kept submodule is listed"
        );
        assert!(
            named(&nodes, "deps/gone, submodule, Not initialized").is_none(),
            "the removed one is not"
        );
    }

    #[test]
    fn removing_a_submodule_asks_and_names_the_danger() {
        let Action::Confirm {
            danger, body, op, ..
        } = remove_submodule("deps/lib")
        else {
            panic!("a confirmation")
        };
        assert!(danger && body.contains("never pushed"), "{body}");
        assert!(matches!(op, Op::SubmoduleRemove(p) if p == "deps/lib"));
    }

    /// A repository with one working folder has no Worktrees section.
    #[test]
    fn a_single_working_folder_has_no_worktrees_section() {
        let ctx = egui::Context::default();
        ctx.enable_accesskit();
        crate::ui::fonts::install(&ctx);
        let mut tab = branch_tab();
        if let Some(snap) = &mut tab.snap {
            std::sync::Arc::make_mut(snap).worktrees.truncate(1);
        }
        let mut actions = Vec::new();
        let _ = sidebar_frame(&ctx, &mut tab, Vec::new(), &mut actions);
        let nodes = sidebar_frame(&ctx, &mut tab, Vec::new(), &mut actions);
        assert!(named(&nodes, "Worktrees").is_none());
        assert!(named(&nodes, "canopy, worktree on main").is_none());
    }

    /// review-views-3: Drop names the stash and acts on its commit, not its place in the list.
    #[test]
    fn dropping_a_stash_names_it_and_acts_on_its_commit() {
        let oid = canopy_core::Oid::from_bytes(&[7; 20]).expect("oid");
        let stash = canopy_core::StashInfo {
            index: 0,
            message: "On main: wip login".into(),
            oid,
        };
        let Action::Confirm {
            title, body, op, ..
        } = drop_stash(&stash)
        else {
            panic!("a confirmation");
        };
        assert!(title.contains("main: wip login"), "{title}");
        assert!(body.contains(&canopy_core::short_id(oid)), "{body}");
        assert!(matches!(op, Op::StashDrop(o) if o == oid), "{op:?}");
    }

    #[test]
    fn a_worktrees_branch_is_left_out_only_where_the_folder_names_it() {
        for (folder, branch, held) in [
            ("app-main", "main", true),
            ("main", "main", true),
            ("domain", "main", false),
            ("mainline", "main", false),
            ("domain-main", "main", true),
            ("wt-fix-7", "fix-7", true),
            ("wt-fix-71", "fix-7", false),
        ] {
            assert_eq!(holds_name(folder, branch), held, "{folder} on {branch}");
        }
    }
}
