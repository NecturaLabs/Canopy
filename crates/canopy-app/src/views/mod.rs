//! Screens and panels. Views read tab state and push [`crate::action::Action`]s; they never call git.

pub mod blame;
pub mod changes;
pub mod commit_detail;
pub mod dialogs;
pub mod diff;
pub mod history;
mod history_minimap;
pub mod history_search;
pub mod repository_about;
pub mod requests;
pub mod resolve;
pub mod settings_screen;
pub mod sidebar;
pub mod state_banner;
pub mod statusbar;
pub mod toolbar;
pub mod welcome;

use std::sync::Arc;

use egui::epaint::ClippedShape;
use egui::{Align, FontId, Id, Layout, Rect, RichText, Shape, Ui, vec2};
use egui_phosphor::regular as icon;

use crate::ui::motion;
use crate::ui::theme::{self, palette};

/// The widest a failed read's message grows, so a long error wraps into lines that read easily.
const READ_FAILED_WIDTH: f32 = 480.0;

/// A read that failed, in place of what its pane would show: a warning glyph, `title`, then
/// `message` (often git's own words) wrapped to a readable width. `action` adds the way out
/// under them, centred.
pub(crate) fn read_failed(ui: &mut Ui, title: &str, message: &str, action: impl FnOnce(&mut Ui)) {
    let p = palette(ui.ctx());
    let m = theme::metrics();
    ui.add_space(theme::XL);
    let width = ui.available_width().min(READ_FAILED_WIDTH);
    ui.vertical_centered(|ui| {
        ui.allocate_ui_with_layout(vec2(width, 0.0), Layout::top_down(Align::Center), |ui| {
            ui.spacing_mut().item_spacing.y = theme::SM;
            commit_detail::without_icons(
                ui.label(
                    RichText::new(icon::WARNING_CIRCLE)
                        .size(m.icon_lg)
                        .color(p.danger),
                ),
            );
            ui.label(
                RichText::new(title)
                    .font(FontId::new(m.body_size, theme::semibold()))
                    .color(p.text),
            );
            ui.add(egui::Label::new(RichText::new(message).color(p.text_dim)).wrap());
            ui.add_space(theme::XS);
            action(ui);
        });
    });
}

/// A pane as it last looked with everything loaded.
#[derive(Clone)]
struct Settled {
    rect: Rect,
    shapes: Arc<[ClippedShape]>,
    /// When what replaces it was asked for.
    waiting: Option<f64>,
}

/// Draws a pane whose content is read off the UI thread. A read takes a frame or two, and an empty
/// pane for that long is a flash with every step through a list: while `loading`, the pane keeps
/// its last picture until the new content is there, for at most as long as a passive load may stay
/// silent. Only the picture is old: the pane under it is already the new one, for the keyboard and
/// for screen readers.
pub(crate) fn steady(ui: &mut Ui, key: Id, loading: bool, add: impl FnOnce(&mut Ui)) {
    let rect = ui.max_rect();
    let layer = ui.layer_id();
    let start = ui.painter().add(Shape::Noop);
    add(ui);
    let last = ui.data(|d| d.get_temp::<Settled>(key));
    if !loading {
        let shapes = ui.ctx().graphics(|g| {
            let drawn = g
                .get(layer)
                .map(|list| list.all_entries().skip(start.0 + 1));
            drawn.map_or_else(Vec::new, |shapes| shapes.cloned().collect())
        });
        let settled = Settled {
            rect,
            shapes: shapes.into(),
            waiting: None,
        };
        ui.data_mut(|d| d.insert_temp(key, settled));
        return;
    }
    let Some(mut settled) = last.filter(|s| s.rect == rect) else {
        return;
    };
    let now = ui.input(|i| i.time);
    let waited = nectura_ui::to_f32(now - *settled.waiting.get_or_insert(now));
    if waited < motion::LOADING_DELAY {
        let painter = ui.painter();
        painter.rect_filled(rect, egui::CornerRadius::ZERO, palette(ui.ctx()).s().pane);
        for shape in settled.shapes.iter() {
            painter
                .with_clip_rect(shape.clip_rect)
                .add(shape.shape.clone());
        }
        let left = std::time::Duration::from_secs_f32(motion::LOADING_DELAY - waited);
        ui.ctx().request_repaint_after(left);
    }
    ui.data_mut(|d| d.insert_temp(key, settled));
}

/// The controls `draw` shows that a screen reader meets without a name, and every name it meets.
#[cfg(test)]
pub(crate) fn control_names(
    ctx: &egui::Context,
    mut draw: impl FnMut(&mut Ui),
) -> (Vec<String>, Vec<String>) {
    use egui::accesskit::Role;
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
    ctx.enable_accesskit();
    let (mut unnamed, mut names) = (Vec::new(), Vec::new());
    for _ in 0..3 {
        let mut out = ctx.run_ui(egui::RawInput::default(), &mut draw);
        out.textures_delta.clear();
        let tree = out.platform_output.accesskit_update.map(|u| u.nodes);
        (unnamed, names) = (Vec::new(), Vec::new());
        for (_, node) in tree.iter().flatten().filter(|(_, n)| !n.is_hidden()) {
            match node.label().filter(|label| !label.trim().is_empty()) {
                Some(label) => names.push(label.to_owned()),
                None if controls.contains(&node.role()) => {
                    unnamed.push(format!("{:?} at {:?}", node.role(), node.bounds()));
                }
                None => {}
            }
        }
    }
    (unnamed, names)
}

#[cfg(test)]
mod tests {
    use std::path::{Path, PathBuf};

    /// A pane whose new content is on its way keeps its last picture for a moment, so a step
    /// through a list does not flash; a read that takes longer shows that it is loading, and a pane
    /// of another size has no picture to keep.
    #[test]
    fn a_loading_pane_keeps_its_last_picture_for_a_moment() {
        let ctx = crate::ui::kit::testkit::ctx();
        let key = egui::Id::new("steady-test");
        let frame = |time: f64, width: f32, loading: bool, text: &str| {
            let size = egui::vec2(width, 200.0);
            let input = egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(egui::Pos2::ZERO, size)),
                time: Some(time),
                ..Default::default()
            };
            let mut out = ctx.run_ui(input, |ui| {
                super::steady(ui, key, loading, |ui| {
                    ui.label(text);
                });
            });
            out.textures_delta.clear();
            // What is on top: the last text painted.
            let last = out.shapes.iter().rev().find_map(|s| match &s.shape {
                egui::Shape::Text(t) => Some(t.galley.text().to_owned()),
                _ => None,
            });
            last.expect("some text")
        };
        assert_eq!(frame(1.0, 300.0, false, "old"), "old");
        assert_eq!(frame(1.01, 300.0, true, "nothing yet"), "old");
        assert_eq!(frame(1.10, 300.0, true, "nothing yet"), "old");
        assert_eq!(frame(1.30, 300.0, true, "loading"), "loading");
        assert_eq!(frame(1.31, 300.0, false, "new"), "new");
        assert_eq!(frame(1.32, 400.0, true, "nothing yet"), "nothing yet");
    }

    /// Stock egui widgets and tooltips that have a kit component (design spec 8.1). A view uses
    /// the kit one instead, so every control looks, moves and speaks the same.
    const STOCK: [&str; 16] = [
        ".on_hover_text(",
        ".on_disabled_hover_text(",
        "egui::Button",
        "egui::ComboBox",
        "egui::CollapsingHeader",
        ".spinner(",
        "egui::Spinner",
        "ui.button(",
        ".small_button(",
        ".checkbox(",
        "selectable_label",
        "egui::Slider",
        "DragValue",
        "ProgressBar",
        "hyperlink",
        "ui.separator(",
    ];

    fn view_files(dir: &Path, out: &mut Vec<PathBuf>) {
        for entry in std::fs::read_dir(dir).expect("views folder").flatten() {
            let path = entry.path();
            if path.is_dir() {
                view_files(&path, out);
            } else if path.extension().is_some_and(|e| e == "rs") {
                out.push(path);
            }
        }
    }

    /// M5: no stock egui widget is left in a view's own code (its tests may use them).
    #[test]
    fn views_use_kit_components_not_stock_widgets() {
        let mut files = Vec::new();
        view_files(
            &Path::new(env!("CARGO_MANIFEST_DIR")).join("src/views"),
            &mut files,
        );
        let mut found = Vec::new();
        for path in files {
            let src = std::fs::read_to_string(&path)
                .expect("view source")
                .replace("\r\n", "\n");
            // The file up to its test module; a test-only helper above it is still scanned.
            let code = src
                .split("\n#[cfg(test)]\nmod tests")
                .next()
                .unwrap_or_default();
            for (i, line) in code.lines().enumerate() {
                if line.trim_start().starts_with("//") {
                    continue;
                }
                for stock in STOCK {
                    if line.contains(stock) {
                        found.push(format!("{}:{}: {stock}", path.display(), i + 1));
                    }
                }
            }
        }
        assert!(
            found.is_empty(),
            "stock widgets in views:\n{}",
            found.join("\n")
        );
    }
}
