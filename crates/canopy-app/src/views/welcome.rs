//! The start screen: the ways to open a repository, the first-run keys and the recent ones.

use std::path::Path;

use egui::{RichText, Ui, vec2};
use egui_phosphor::regular as icon;

use crate::action::Action;
use crate::keymap::{Command, hint};
use crate::settings::{self, Settings};
use crate::ui::art;
use crate::ui::kit::chip::KeyChord;
use crate::ui::kit::row::{ListRow, SectionHeader};
use crate::ui::kit::surface::{Callout, NoticeAction};
use crate::ui::kit::{IconButton, Size, Tone};
use crate::ui::theme::{self, palette};
use crate::views::dialogs::Dialog;

/// The page's column.
const COLUMN_WIDTH: f32 = 440.0;
/// Where the column starts, as a share of the window's height: a list grows down from it.
const TOP_SHARE: f32 = 0.2;
/// The mark beside the name.
const MARK: f32 = 30.0;
/// Width of the keys column in the first-run list, so the descriptions line up.
const KEYS_COLUMN: f32 = 104.0;

/// Draws the welcome screen: what was open before, and the ways to open something else.
pub fn show(ui: &mut Ui, settings: &Settings, actions: &mut Vec<Action>) {
    let rect = ui.max_rect();
    egui::ScrollArea::vertical()
        .auto_shrink([false, false])
        .show(ui, |ui| {
            let width = (ui.available_width() - 2.0 * theme::LG).min(COLUMN_WIDTH);
            // Room for the actions first: a short window gives up the space above them.
            let top =
                (rect.height() * TOP_SHARE).min((rect.height() - ACTIONS_ROOM).max(0.0) * 0.5);
            ui.add_space(top.max(theme::MD));
            ui.horizontal_top(|ui| {
                ui.add_space(((ui.available_width() - width) / 2.0).max(0.0));
                ui.vertical(|ui| {
                    ui.set_width(width);
                    ui.spacing_mut().item_spacing.y = 0.0;
                    ui.horizontal(|ui| {
                        // In line with the rows' text.
                        ui.add_space(theme::SM);
                        ui.spacing_mut().item_spacing.x = theme::MD;
                        art::show(ui, art::logo(), vec2(MARK, MARK));
                        ui.label(
                            RichText::new("Canopy")
                                .font(theme::heading(theme::metrics().display_size))
                                .color(palette(ui.ctx()).text),
                        );
                    });
                    ui.add_space(theme::XL);
                    ways_to_start(ui, settings, actions);
                    if !settings.seen_intro {
                        ui.add_space(theme::XL);
                        intro(ui, width, actions);
                    }
                    if !settings.recent.is_empty() {
                        ui.add_space(theme::XL);
                        section(ui, "Recent");
                        let home = settings::home_dir();
                        for path in &settings.recent {
                            recent(ui, path, &home, actions);
                        }
                    }
                    ui.add_space(theme::XL);
                });
            });
        });
}

/// A list's label, in line with its rows' icons and names.
fn section(ui: &mut Ui, title: &str) {
    ui.horizontal(|ui| {
        ui.add_space(theme::XS);
        SectionHeader::new(title).first(true).show(ui);
    });
}

/// What the actions take: the page keeps them in view in the smallest window.
const ACTIONS_ROOM: f32 = 230.0;

/// Open, clone, create and browse, each a row with its keys.
fn ways_to_start(ui: &mut Ui, settings: &Settings, actions: &mut Vec<Action>) {
    section(ui, "Start");
    let mut way = |glyph: &str, label: &str, keys: Option<Command>| {
        let mut row = ListRow::new(("welcome", label)).icon(glyph).label(label);
        if let Some(command) = keys {
            row = row.trailing(hint(command));
        }
        let shown = row.show(ui);
        if let Some(command) = keys {
            shown
                .ctx
                .accesskit_node_builder(shown.id, |n| n.set_keyboard_shortcut(hint(command)));
        }
        shown.clicked()
    };
    if way(icon::FOLDER_OPEN, "Open a repository…", Some(Command::Open)) {
        actions.push(Action::OpenDialog(Dialog::open()));
    }
    if way(
        icon::CLOUD_ARROW_DOWN,
        "Clone a repository…",
        Some(Command::Clone),
    ) {
        actions.push(Action::OpenDialog(Dialog::clone_default(settings)));
    }
    if way(icon::PLUS, "New repository…", Some(Command::Init)) {
        actions.push(Action::OpenDialog(Dialog::new_repository(String::new())));
    }
    if way(icon::LIST_MAGNIFYING_GLASS, "Browse my repositories…", None) {
        actions.push(Action::BrowseAccountRepositories);
    }
}

/// The single key of `command` where it has one (the keymap lists the chord first, then the bare
/// key: `Ctrl+Shift+F · f` gives `f`), else its chord.
fn key(command: Command) -> String {
    let all = hint(command);
    all.rsplit(" · ").next().unwrap_or_default().to_owned()
}

/// A recent repository: its name, the folder it is in (home as `~`), opening on click, with a
/// button to forget it.
fn recent(ui: &mut Ui, path: &Path, home: &Path, actions: &mut Vec<Action>) {
    let name = path
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_default();
    let shown = path.display().to_string();
    let mut forget = false;
    let mut row = ListRow::new(("recent", path))
        .label(name.clone())
        .tooltip(shown)
        .actions(|ui| {
            forget = IconButton::new(icon::X, format!("Forget {name}"))
                .size(Size::Sm)
                .id_salt(("forget", path))
                .show(ui)
                .clicked();
        });
    if let Some(folder) = folder_label(path, home) {
        row = row.detail(folder);
    }
    let row = row.show(ui);
    if forget {
        actions.push(Action::ForgetRecent(path.to_path_buf()));
    } else if row.clicked() {
        actions.push(Action::OpenRepo(path.to_path_buf()));
    }
}

/// The folder `path` is in, as people say it: the home folder as `~`. `None` at the top of the
/// file system.
fn folder_label(path: &Path, home: &Path) -> Option<String> {
    let parent = path.parent().filter(|p| !p.as_os_str().is_empty())?;
    Some(crate::views::dialogs::tilde_in(parent, home))
}

/// First-run tips: how Canopy is meant to be driven, as keys and what they do.
fn intro(ui: &mut Ui, width: f32, actions: &mut Vec<Action>) {
    let p = palette(ui.ctx());
    let m = theme::metrics();
    let keys: [(String, &str); 5] = [
        (
            hint(Command::Palette),
            "Find any action, branch or repository",
        ),
        (key(Command::Cheatsheet), "Every keyboard shortcut"),
        (
            format!(
                "{} · {} · {}",
                key(Command::History),
                key(Command::Changes),
                key(Command::Requests)
            ),
            "History, Changes and pull or merge requests",
        ),
        (
            format!(
                "{} · {} · {}",
                key(Command::Fetch),
                key(Command::Pull),
                key(Command::Push)
            ),
            "Fetch, pull and push",
        ),
        (
            hint(Command::Settings),
            "Settings: themes, Git and your GitHub and GitLab accounts",
        ),
    ];
    ui.allocate_ui_with_layout(
        vec2(width, 0.0),
        egui::Layout::top_down(egui::Align::Min),
        |ui| {
            ui.set_width(width);
            let shown = Callout::new(Tone::Accent, "")
                .title("Start with these keys")
                .icon(icon::LIGHTBULB)
                .id_salt("welcome-intro")
                .action(NoticeAction::new("Got it"))
                .show_with(ui, |ui| {
                    // The tips span the column, like the rows above them.
                    ui.set_min_width(ui.available_width());
                    ui.spacing_mut().item_spacing.y = theme::XS;
                    for (chord, what) in &keys {
                        ui.horizontal(|ui| {
                            ui.spacing_mut().item_spacing.x = theme::MD;
                            ui.allocate_ui_with_layout(
                                vec2(KEYS_COLUMN, Size::Sm.height()),
                                egui::Layout::left_to_right(egui::Align::Center),
                                |ui| {
                                    ui.set_width(KEYS_COLUMN);
                                    KeyChord::new(chord.clone()).show(ui);
                                },
                            );
                            let what = RichText::new(*what).size(m.body_size).color(p.text);
                            ui.add(egui::Label::new(what).wrap());
                        });
                    }
                });
            if shown.value == Some(0) {
                actions.push(Action::DismissIntro);
            }
        },
    );
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_smallest_window_shows_every_way_to_start_at_double_zoom() {
        let ctx = crate::ui::kit::testkit::ctx();
        let size = vec2(450.0, 212.0);
        let input = egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(egui::Pos2::ZERO, size)),
            ..Default::default()
        };
        let mut output = ctx.run_ui(input, |ui| show(ui, &Settings::default(), &mut Vec::new()));
        output.textures_delta.clear();
        for name in [
            "Open a repository…",
            "Clone a repository…",
            "New repository…",
            "Browse my repositories…",
        ] {
            let bounds = output.shapes.iter().find_map(|c| find_text(&c.shape, name));
            assert!(
                bounds.is_some_and(|r| r.bottom() <= size.y),
                "{name}: {bounds:?}"
            );
        }
    }

    /// A11Y-20: a way to start is read once, by its name, with its keys as the shortcut.
    #[test]
    fn a_way_to_start_is_spoken_once_with_its_keys() {
        let ctx = crate::ui::kit::testkit::ctx();
        ctx.enable_accesskit();
        let mut output = ctx.run_ui(egui::RawInput::default(), |ui| {
            ways_to_start(ui, &Settings::default(), &mut Vec::new());
        });
        output.textures_delta.clear();
        let nodes = output
            .platform_output
            .accesskit_update
            .expect("a tree")
            .nodes;
        let named: Vec<_> = nodes
            .iter()
            .map(|(_, n)| n)
            .filter(|n| n.label() == Some("Clone a repository…"))
            .collect();
        assert_eq!(named.len(), 1);
        assert_eq!(
            named[0].keyboard_shortcut(),
            Some(hint(Command::Clone).as_str())
        );
    }

    #[test]
    fn recent_repositories_name_their_folder_with_home_as_a_tilde() {
        let home = Path::new("/home/ada");
        let at = |p: &str| folder_label(Path::new(p), home);
        assert_eq!(
            at("/home/ada/src/canopy"),
            Some(Path::new("~").join("src").display().to_string())
        );
        assert_eq!(at("/home/ada/canopy").as_deref(), Some("~"));
        assert_eq!(at("/srv/git/canopy").as_deref(), Some("/srv/git"));
        // A folder merely starting with the home folder's name is not inside it.
        assert_eq!(at("/home/adam/canopy").as_deref(), Some("/home/adam"));
        assert_eq!(at("/canopy").as_deref(), Some("/"));
        assert_eq!(folder_label(Path::new("canopy"), home), None);
        assert_eq!(
            folder_label(Path::new("/home/ada/src/x"), Path::new("")).as_deref(),
            Some("/home/ada/src")
        );
    }

    /// The tips teach the single keys where a command has one, not its long chord too.
    #[test]
    fn tips_show_the_single_key_of_a_command() {
        assert_eq!(key(Command::Fetch), "f");
        assert_eq!(key(Command::Cheatsheet), "?");
        assert_eq!(key(Command::Palette), hint(Command::Palette));
        for c in [
            Command::Fetch,
            Command::Pull,
            Command::Push,
            Command::History,
        ] {
            assert!(!key(c).contains('·'), "{c:?}: {}", key(c));
        }
    }

    /// The first-run tips stay inside the page's column, also in the smallest window at 200%.
    #[test]
    fn the_first_run_tips_wrap_inside_their_column() {
        let ctx = crate::ui::kit::testkit::ctx();
        for width in [COLUMN_WIDTH, 418.0, 300.0] {
            let mut left = 0.0;
            let mut shapes = Vec::new();
            for _ in 0..3 {
                let mut out = ctx.run_ui(egui::RawInput::default(), |ui| {
                    left = ui.cursor().left();
                    intro(ui, width, &mut Vec::new());
                });
                out.textures_delta.clear();
                shapes = std::mem::take(&mut out.shapes);
            }
            for shape in &shapes {
                let right = shape.shape.visual_bounding_rect().right();
                assert!(right <= left + width + 1.0, "{width}: {right} from {left}");
            }
        }
    }

    /// The first-run tips end in "Got it", which dismisses them.
    #[test]
    fn got_it_dismisses_the_first_run_tips() {
        let ctx = egui::Context::default();
        crate::ui::fonts::install(&ctx);
        theme::apply(&ctx, theme::ThemeId::Midnight, theme::Appearance::STILL);
        let mut actions = Vec::new();
        let run = |events: Vec<egui::Event>, actions: &mut Vec<Action>| {
            let mut out = ctx.run_ui(
                egui::RawInput {
                    events,
                    ..Default::default()
                },
                |ui| intro(ui, 600.0, actions),
            );
            out.textures_delta.clear();
            out
        };
        let out = run(Vec::new(), &mut actions);
        let got_it = out
            .shapes
            .iter()
            .find_map(|c| find_text(&c.shape, "Got it"))
            .expect("a Got it button");
        let at = got_it.center();
        let press = vec![
            egui::Event::PointerMoved(at),
            egui::Event::PointerButton {
                pos: at,
                button: egui::PointerButton::Primary,
                pressed: true,
                modifiers: egui::Modifiers::NONE,
            },
        ];
        let release = vec![egui::Event::PointerButton {
            pos: at,
            button: egui::PointerButton::Primary,
            pressed: false,
            modifiers: egui::Modifiers::NONE,
        }];
        let _ = run(press, &mut actions);
        let _ = run(release, &mut actions);
        assert!(
            matches!(actions.as_slice(), [Action::DismissIntro]),
            "{actions:?}"
        );
    }

    fn find_text(shape: &egui::Shape, text: &str) -> Option<egui::Rect> {
        match shape {
            egui::Shape::Text(t) if t.galley.text() == text => Some(t.visual_bounding_rect()),
            egui::Shape::Vec(v) => v.iter().find_map(|s| find_text(s, text)),
            _ => None,
        }
    }
}
