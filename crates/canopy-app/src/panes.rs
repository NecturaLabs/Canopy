//! The panes of the window as the keyboard sees them: F6 and Shift+F6 go from one to the next, so
//! nobody has to Tab through a long diff to leave it. Each view marks its panes as it draws them,
//! in reading order; a pane gives focus back to the control that last had it.

use egui::{Context, Id, Rect};

/// A part of the window F6 stops in.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Pane {
    Toolbar,
    Sidebar,
    /// The view's own list: the commits, the changed files or the requests.
    List,
    /// The commit form, or the selected commit's details.
    Commit,
    /// The changed files of a commit.
    Files,
    /// The diff, the conflict resolver, or the open request.
    Detail,
}

/// The panes drawn in a pass, and the control each last had focus on.
#[derive(Debug, Clone, Default)]
struct Panes {
    pass: u64,
    shown: Vec<(Pane, Rect)>,
    /// What the pass before drew, whole while this one is being drawn.
    before: Vec<(Pane, Rect)>,
    last: Vec<(Pane, Id)>,
}

fn key() -> Id {
    Id::new("window-panes")
}

/// `pane` is at `rect` in this pass. Empty panes (`rect` without room) are left out.
pub fn mark(ctx: &Context, pane: Pane, rect: Rect) {
    if !rect.is_positive() {
        return;
    }
    let pass = ctx.cumulative_pass_nr();
    let focused = focused_at(ctx);
    ctx.data_mut(|d| {
        let panes = d.get_temp_mut_or_default::<Panes>(key());
        if panes.pass != pass {
            panes.pass = pass;
            panes.before = std::mem::take(&mut panes.shown);
        }
        panes.shown.push((pane, rect));
        if let Some((id, at)) = focused
            && rect.contains(at)
        {
            panes.last.retain(|(kept, _)| *kept != pane);
            panes.last.push((pane, id));
        }
    });
}

fn focused_at(ctx: &Context) -> Option<(Id, egui::Pos2)> {
    let id = ctx.memory(egui::Memory::focused)?;
    let response = ctx.read_response(id)?;
    (response.layer_id == egui::LayerId::background()).then(|| (id, response.rect.center()))
}

/// Moves keyboard focus to the next pane that has something to focus, or the one before; the first
/// or last one when no pane has focus. Run it before the panes are drawn.
pub fn step(ctx: &Context, forward: bool) {
    let panes: Panes = ctx.data(|d| d.get_temp(key())).unwrap_or_default();
    let shown = &panes.shown;
    let at = focused_at(ctx).and_then(|(_, at)| shown.iter().position(|(_, r)| r.contains(at)));
    let count = shown.len();
    for by in 1..=count {
        let next = match (at, forward) {
            (Some(at), true) => (at + by) % count,
            (Some(at), false) => (at + count - by) % count,
            (None, true) => by - 1,
            (None, false) => count - by,
        };
        let (pane, rect) = shown[next];
        let last = panes.last.iter().find(|(kept, _)| *kept == pane);
        if let Some(target) = target(ctx, rect, last.map(|(_, id)| *id)) {
            ctx.memory_mut(|m| m.request_focus(target));
            crate::ui::kit::show_focus(ctx);
            return;
        }
    }
}

/// The control in `rect` that takes focus: `last` while it is there, else the first in Tab order.
fn target(ctx: &Context, rect: Rect, last: Option<Id>) -> Option<Id> {
    ctx.viewport(|v| {
        let widgets = &v.prev_pass.widgets;
        let mut here = widgets
            .get_layer(egui::LayerId::background())
            .filter(|w| w.enabled && w.sense.is_focusable() && w.interact_rect.is_positive())
            .filter(|w| rect.contains(w.interact_rect.center()))
            .map(|w| w.id);
        let first = here.next();
        match last {
            Some(last) if first == Some(last) || here.any(|id| id == last) => Some(last),
            _ => first,
        }
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ui::kit::{Button, testkit};
    use egui::{pos2, vec2};

    /// F6 goes round the panes in the order they are marked, skips one with nothing to focus, and
    /// comes back to the control each pane had focus on.
    #[test]
    fn panes_take_focus_in_order_and_remember_their_control() {
        let ctx = testkit::ctx();
        ctx.enable_accesskit();
        let mut draw = |ui: &mut egui::Ui| {
            for (i, (pane, names)) in [
                (Pane::Sidebar, &["Branches", "Remotes"][..]),
                (Pane::Files, &[]),
                (Pane::List, &["Commits", "Search"]),
            ]
            .into_iter()
            .enumerate()
            {
                let left = 200.0 * crate::ui::count_f32(i);
                let rect = Rect::from_min_size(pos2(left, 0.0), vec2(190.0, 200.0));
                mark(ui.ctx(), pane, rect);
                ui.scope_builder(egui::UiBuilder::new().max_rect(rect), |ui| {
                    for name in names {
                        Button::new(*name).show(ui);
                    }
                });
            }
        };
        let mut focused = |move_by: Option<bool>, events: Vec<egui::Event>| {
            if let Some(forward) = move_by {
                step(&ctx, forward);
            }
            testkit::frame(&ctx, events, &mut draw);
            let mut out = ctx.run_ui(egui::RawInput::default(), &mut draw);
            out.textures_delta.clear();
            let tree = out.platform_output.accesskit_update.expect("a tree");
            let node = tree.nodes.iter().find(|(id, _)| *id == tree.focus);
            node.and_then(|(_, n)| n.label().map(str::to_owned))
        };
        focused(None, Vec::new());
        let next = Some(true);
        assert_eq!(focused(next, Vec::new()).as_deref(), Some("Branches"));
        assert_eq!(focused(next, Vec::new()).as_deref(), Some("Commits"));
        let tab = testkit::key(egui::Key::Tab);
        assert_eq!(focused(None, tab).as_deref(), Some("Search"));
        assert_eq!(focused(next, Vec::new()).as_deref(), Some("Branches"));
        assert_eq!(
            focused(Some(false), Vec::new()).as_deref(),
            Some("Search"),
            "back where the pane was left"
        );
    }
}
