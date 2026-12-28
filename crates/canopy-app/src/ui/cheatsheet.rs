//! The keyboard cheatsheet (`?` or Ctrl+/): every binding from [`crate::keymap::BINDINGS`],
//! grouped by section and searchable, in an overlay styled like the command palette.

use egui::{Align2, FontId, Id, Key, LayerId, Order, RichText, Sense, vec2};
use egui_phosphor::regular as icon;

use super::kit::a11y::{self, FocusReturn};
use super::kit::chip::Keycap;
use super::kit::overlay::{self, Layer};
use super::kit::row::SectionHeader;
use super::kit::{IconButton, Size};
use super::palette::KEY_GAP;
use super::theme::{self, palette};
use crate::keymap::{self, BINDINGS, Command, Section};

/// Rows Page Up and Page Down scroll.
const PAGE: f32 = 12.0;

/// Cheatsheet state.
#[derive(Debug, Default)]
pub struct Cheatsheet {
    pub open: bool,
    query: String,
    just_opened: bool,
    /// The control focus goes back to when the cheatsheet closes.
    back: FocusReturn,
}

/// The cheatsheet's own layers: the scrim (which traps focus above it) and the card.
fn scrim_layer() -> LayerId {
    LayerId::new(Order::Foreground, Id::new("cheatsheet-scrim"))
}
fn card_layer() -> LayerId {
    LayerId::new(Order::Tooltip, Id::new("cheatsheet"))
}

impl Cheatsheet {
    pub fn toggle(&mut self) {
        self.open = !self.open;
        self.query.clear();
        self.just_opened = self.open;
    }

    /// Draws the overlay when open. Call it every frame: the frame after it closes it gives
    /// keyboard focus back to what had it.
    pub fn show(&mut self, ctx: &egui::Context) {
        if !self.open {
            self.back.restore(ctx, card_layer());
            return;
        }
        // Tab stays in the cheatsheet, and nothing behind it takes a key or a click.
        a11y::trap_focus(ctx, scrim_layer());
        // The search keeps focus; the arrows and page keys scroll the list under it.
        let lines = ctx.input_mut(|i| {
            let mut pressed = |key| i.consume_key(egui::Modifiers::NONE, key);
            let (down, up) = (pressed(Key::ArrowDown), pressed(Key::ArrowUp));
            let (page_down, page_up) = (pressed(Key::PageDown), pressed(Key::PageUp));
            f32::from(i8::from(down) - i8::from(up))
                + PAGE * f32::from(i8::from(page_down) - i8::from(page_up))
        });
        let p = palette(ctx);
        let m = theme::metrics();
        let screen = ctx.content_rect();
        egui::Area::new(scrim_layer().id)
            .order(Order::Foreground)
            .fixed_pos(screen.min)
            .show(ctx, |ui| {
                // A click target only: no Tab stop, no unnamed node.
                let resp = ui.allocate_rect(screen, Sense::CLICK);
                overlay::scrim(ui.painter(), screen, 1.0);
                if resp.clicked() {
                    self.open = false;
                }
            });
        let width = 860.0_f32
            .min(screen.width() - theme::XL * 2.0 - theme::LG * 2.0)
            .max(0.0);
        let height = (screen.height() - theme::XL * 2.0 - theme::LG * 2.0).max(0.0);
        egui::Area::new(card_layer().id)
            .order(Order::Tooltip)
            .pivot(Align2::CENTER_TOP)
            .fixed_pos(egui::pos2(screen.center().x, screen.min.y + theme::XL))
            .show(ctx, |ui| {
                overlay::floating(ui, Layer::Popover, egui::Margin::ZERO, |ui| {
                    a11y::dialog(ui, "Keyboard shortcuts", false);
                    ui.set_width(width);
                    let content_top = ui.cursor().min.y;
                    let pad = m.card_pad;
                    egui::Frame::NONE
                        .inner_margin(egui::Margin {
                            left: crate::ui::points_i8(pad),
                            right: crate::ui::points_i8(pad),
                            top: crate::ui::points_i8(pad),
                            bottom: crate::ui::points_i8(theme::XS),
                        })
                        .show(ui, |ui| {
                            ui.horizontal(|ui| {
                                ui.label(
                                    RichText::new(icon::KEYBOARD)
                                        .size(m.icon_lg)
                                        .color(p.accent),
                                );
                                ui.label(
                                    RichText::new("Keyboard shortcuts")
                                        .font(theme::heading(m.title_size))
                                        .color(p.text),
                                );
                                ui.with_layout(
                                    egui::Layout::right_to_left(egui::Align::Center),
                                    |ui| {
                                        if IconButton::new(icon::X, "Close shortcuts (Esc)")
                                            .size(Size::Sm)
                                            .show(ui)
                                            .clicked()
                                        {
                                            self.open = false;
                                        }
                                    },
                                );
                            });
                            ui.add(
                                egui::Label::new(
                                    RichText::new(
                                        "Single keys work when no text field has focus. Capital letters mean Shift plus that key.",
                                    )
                                    .size(m.meta_size)
                                    .color(p.text_dim),
                                )
                                .wrap(),
                            );
                        });
                    let edit = super::palette::surface_search(
                        ui,
                        &mut self.query,
                        "Search shortcuts…",
                        "Search shortcuts",
                    );
                    if self.just_opened {
                        self.back.remember(ctx);
                        edit.request_focus();
                        self.just_opened = false;
                    }
                    ui.memory_mut(|m| {
                        m.set_focus_lock_filter(
                            edit.id,
                            egui::EventFilter {
                                horizontal_arrows: true,
                                vertical_arrows: true,
                                ..Default::default()
                            },
                        );
                    });
                    let q = self.query.trim().to_lowercase();
                    let remaining = (height - (ui.cursor().min.y - content_top) - pad).max(0.0);
                    let ground = overlay::ground(ctx, Layer::Popover);
                    egui::Frame::NONE
                        .inner_margin(egui::Margin {
                            // The scroll bar runs in the right padding, beside the keys.
                            right: 0,
                            ..egui::Margin::symmetric(crate::ui::points_i8(pad), crate::ui::points_i8(theme::SM))
                        })
                        .show(ui, |ui| {
                            let column = ui.available_width() - pad;
                            let out = overlay::scroll_body(ui, "cheatsheet-list", remaining, ground, |ui| {
                                    ui.set_max_width(column);
                                    if !q.is_empty()
                                        && unset(&q).is_empty()
                                        && Section::ALL.iter().all(|&s| matching(s, &q).is_empty())
                                    {
                                        ui.add_space(theme::MD);
                                        ui.vertical_centered(|ui| {
                                            ui.label(RichText::new("No matching shortcuts").color(p.text_dim));
                                        });
                                        ui.add_space(theme::MD);
                                    } else if width < 800.0 {
                                        for section in Section::ALL {
                                            rows(ui, section, &q);
                                        }
                                        unset_rows(ui, 1, &q);
                                    } else {
                                        ui.columns(2, |cols| {
                                            let heights: Vec<f32> = Section::ALL
                                                .iter()
                                                .map(|section| {
                                                    section_height(&cols[0], *section, &q)
                                                })
                                                .collect();
                                            let total: f32 = heights.iter().sum();
                                            let split = (1..Section::ALL.len())
                                                .min_by(|a, b| {
                                                    let imbalance = |n: usize| {
                                                        (2.0 * heights[..n].iter().sum::<f32>()
                                                            - total)
                                                            .abs()
                                                    };
                                                    imbalance(*a).total_cmp(&imbalance(*b))
                                                })
                                                .unwrap_or(1);
                                            for (i, section) in Section::ALL.iter().enumerate() {
                                                rows(
                                                    &mut cols[usize::from(i >= split)],
                                                    *section,
                                                    &q,
                                                );
                                            }
                                        });
                                        unset_rows(ui, 2, &q);
                                    }
                            });
                            if lines != 0.0 {
                                let end = (out.content_size.y - out.inner_rect.height()).max(0.0);
                                let mut state = out.state;
                                state.offset.y =
                                    (state.offset.y + lines * m.row_height).clamp(0.0, end);
                                state.store(ctx, out.id);
                                ctx.request_repaint();
                            }
                        });
                });
            });
    }
}

/// One row of the sheet: what it does and its keys.
type Row = (&'static str, Vec<String>);

fn matching(section: Section, query: &str) -> Vec<Row> {
    // The tab jumps are one row while they are the digits they ship with.
    let jumps = BINDINGS
        .iter()
        .filter(|b| matches!(b.command, Command::JumpTab(_)));
    let one_row = !jumps.clone().any(keymap::is_customised);
    BINDINGS
        .iter()
        .filter(|b| b.section == section && keymap::listed_here(b))
        .filter_map(|b| match b.command {
            Command::JumpTab(1) if one_row => {
                let first = b.keys().pop()?;
                Some((ALL_JUMPS, vec![format!("{first}…9")]))
            }
            Command::JumpTab(_) if one_row => None,
            command => Some((b.description, keymap::all_keys(command))),
        })
        .filter(|(_, keys)| !keys.is_empty())
        .filter(|(description, keys)| {
            query.is_empty()
                || description.to_lowercase().contains(query)
                || keys.iter().any(|k| k.to_lowercase().contains(query))
        })
        .collect()
}

const ALL_JUMPS: &str = "Go to tab 1 to 9";

/// The commands without a key, which the palette runs.
fn unset(query: &str) -> Vec<&'static str> {
    BINDINGS
        .iter()
        .filter(|b| keymap::listed_here(b) && keymap::all_keys(b.command).is_empty())
        .map(|b| b.description)
        .filter(|description| query.is_empty() || description.to_lowercase().contains(query))
        .collect()
}

/// The commands without a key: what each does, in as many columns as there is room for.
fn unset_rows(ui: &mut egui::Ui, columns: usize, query: &str) {
    let commands = unset(query);
    if commands.is_empty() {
        return;
    }
    let p = palette(ui.ctx());
    let m = theme::metrics();
    let _ = SectionHeader::new("Without a shortcut")
        .first(true)
        .show(ui);
    ui.horizontal(|ui| {
        ui.add_space(theme::XS);
        let how = format!(
            "Run these from the command palette ({}), or give them a key in Settings → Keyboard.",
            keymap::hint(Command::Palette)
        );
        ui.label(RichText::new(how).size(m.meta_size).color(p.text_dim));
    });
    ui.add_space(theme::XS);
    let rows = commands.len().div_ceil(columns);
    ui.columns(columns, |cols| {
        for (ui, commands) in cols.iter_mut().zip(commands.chunks(rows)) {
            for command in commands {
                let size = vec2(ui.available_width(), m.row_height);
                ui.allocate_ui_with_layout(
                    size,
                    egui::Layout::left_to_right(egui::Align::Center),
                    |ui| {
                        ui.set_min_size(size);
                        ui.add_space(theme::XS);
                        ui.add(
                            egui::Label::new(RichText::new(*command).size(m.body_size)).truncate(),
                        );
                    },
                );
            }
        }
    });
    ui.add_space(theme::MD);
}

/// A row's height: one line, or two when the keys do not fit beside the description.
fn row_height(stacked: bool) -> f32 {
    let m = theme::metrics();
    if stacked {
        m.keycap_height + m.row_height
    } else {
        m.row_height
    }
}

fn section_height(ui: &egui::Ui, section: Section, query: &str) -> f32 {
    let m = theme::metrics();
    let items = matching(section, query);
    if items.is_empty() {
        return 0.0;
    }
    let mut height = m.section_header_height + theme::MD;
    for (description, keys) in items {
        let description = ui.painter().layout_no_wrap(
            description.to_owned(),
            FontId::proportional(m.body_size),
            palette(ui.ctx()).text,
        );
        let stacked =
            description.size().x + keycaps_width(ui, &keys) + theme::LG > ui.available_width();
        height += row_height(stacked) + ui.spacing().item_spacing.y;
    }
    height
}

/// One section of bindings: its header, then a row per binding with the description left and
/// the keys as keycaps right (below it when the row is too narrow).
fn rows(ui: &mut egui::Ui, section: Section, query: &str) {
    let p = palette(ui.ctx());
    let m = theme::metrics();
    let items = matching(section, query);
    if items.is_empty() {
        return;
    }
    let _ = SectionHeader::new(section.title()).first(true).show(ui);
    for (description, keys) in items {
        let key_width = keycaps_width(ui, &keys);
        let description = ui.painter().layout_no_wrap(
            description.to_owned(),
            FontId::proportional(m.body_size),
            p.text,
        );
        let stacked = description.size().x + key_width + theme::LG > ui.available_width();
        let (rect, _) = ui.allocate_exact_size(
            vec2(ui.available_width(), row_height(stacked)),
            Sense::hover(),
        );
        let description_y = if stacked {
            rect.min.y + m.row_height / 2.0
        } else {
            rect.center().y
        };
        ui.painter()
            .with_clip_rect(rect.intersect(ui.clip_rect()))
            .galley(
                egui::pos2(
                    rect.min.x + theme::XS,
                    description_y - description.size().y / 2.0,
                ),
                description,
                p.text,
            );
        let key_y = if stacked {
            rect.max.y - m.keycap_height / 2.0
        } else {
            rect.center().y
        };
        // Key caps, right-aligned.
        let mut x = rect.right() - theme::XS;
        for chord in keys.iter().rev() {
            let cap = Keycap::new(chord.clone());
            let size = cap.measure(ui);
            x -= size.x;
            cap.paint(
                ui,
                egui::Rect::from_min_size(egui::pos2(x, key_y - size.y / 2.0), size),
            );
            x -= KEY_GAP;
        }
    }
    ui.add_space(theme::MD);
}

/// The width of a row of key caps, with the gaps between them.
fn keycaps_width(ui: &egui::Ui, chords: &[String]) -> f32 {
    chords
        .iter()
        .map(|c| Keycap::new(c.clone()).measure(ui).x + KEY_GAP)
        .sum()
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The sheet is longer than the window: the arrows and page keys scroll it from the search.
    #[test]
    fn the_keys_scroll_the_sheet_while_the_search_has_focus() {
        use crate::ui::kit::testkit::{ctx, key};
        let ctx = ctx();
        let mut sheet = Cheatsheet::default();
        sheet.toggle();
        let mut top = |events: Vec<egui::Event>| {
            for events in [events, Vec::new()] {
                let window = egui::Rect::from_min_size(egui::Pos2::ZERO, vec2(960.0, 600.0));
                let input = egui::RawInput {
                    screen_rect: Some(window),
                    events,
                    ..Default::default()
                };
                let mut out = ctx.run_ui(input, |ui| sheet.show(ui.ctx()));
                out.textures_delta.clear();
                let row = out.shapes.iter().find_map(|c| match &c.shape {
                    egui::Shape::Text(t) if t.galley.text() == "Open the command palette" => {
                        Some(t.pos.y)
                    }
                    _ => None,
                });
                if row.is_some() {
                    ctx.data_mut(|d| d.insert_temp(Id::new("row"), row));
                }
            }
            ctx.data(|d| d.get_temp::<Option<f32>>(Id::new("row")))
                .flatten()
        };
        top(Vec::new());
        let start = top(Vec::new()).expect("the first row");
        let after = top(key(Key::ArrowDown)).expect("still drawn");
        assert!(
            (start - after - theme::metrics().row_height).abs() < 1.0,
            "{start} to {after}"
        );
        assert_eq!(top(key(Key::ArrowUp)), Some(start));
    }

    #[test]
    fn an_unmatched_search_explains_the_empty_sheet() {
        let ctx = crate::ui::kit::testkit::ctx();
        let mut sheet = Cheatsheet {
            open: true,
            query: "zzzzz".into(),
            ..Default::default()
        };
        // The popup uses its first pass to measure its content.
        crate::ui::kit::testkit::spoken(&ctx, |ui| sheet.show(ui.ctx()));
        let nodes = crate::ui::kit::testkit::spoken(&ctx, |ui| sheet.show(ui.ctx()));
        assert!(
            nodes
                .iter()
                .any(|node| node.value.as_deref() == Some("No matching shortcuts"))
        );
    }

    /// #176: every command is on the sheet, those without a key too, and the tab jumps are one row
    /// until one of them changes.
    #[test]
    fn every_command_is_on_the_sheet_once() {
        let listed = || {
            let mut all: Vec<&str> = Section::ALL
                .iter()
                .flat_map(|section| matching(*section, ""))
                .map(|(description, _)| description)
                .collect();
            all.extend(unset(""));
            all
        };
        let all = listed();
        for b in BINDINGS.iter().filter(|b| keymap::listed_here(b)) {
            let wanted = if matches!(b.command, Command::JumpTab(_)) {
                ALL_JUMPS
            } else {
                b.description
            };
            let times = all.iter().filter(|d| **d == wanted).count();
            assert_eq!(times, 1, "{wanted}");
        }
        assert!(unset("cherry-pick").len() == 1, "the search finds them");
        keymap::apply_saved(&std::collections::BTreeMap::from([(
            "JumpTab2.Anywhere".to_owned(),
            keymap::UNBOUND.to_owned(),
        )]));
        let changed = listed();
        for tab in ["Go to tab 1", "Go to tab 2", "Go to tab 9"] {
            assert!(changed.contains(&tab), "{tab}: {changed:?}");
        }
        assert!(!changed.contains(&ALL_JUMPS));
        keymap::apply_saved(&std::collections::BTreeMap::new());
    }

    #[test]
    fn alternative_shortcuts_have_separate_keycaps() {
        let ctx = egui::Context::default();
        crate::ui::fonts::install(&ctx);
        theme::apply(&ctx, theme::ThemeId::Midnight, theme::Appearance::STILL);
        let chords = keymap::all_keys(Command::Palette);
        let modifier = if cfg!(target_os = "macos") {
            "Cmd"
        } else {
            "Ctrl"
        };
        assert_eq!(chords, [format!("{modifier}+K"), format!("{modifier}+P")]);
        let mut output = ctx.run_ui(
            egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(
                    egui::Pos2::ZERO,
                    vec2(960.0, 600.0),
                )),
                ..Default::default()
            },
            |ui| {
                rows(ui, Section::Anywhere, "command palette");
            },
        );
        output.textures_delta.clear();
        let mut caps: Vec<_> = output
            .shapes
            .iter()
            .filter_map(|shape| {
                if let egui::Shape::Text(text) = &shape.shape
                    && chords.iter().any(|chord| chord == text.galley.text())
                {
                    Some(text.visual_bounding_rect())
                } else {
                    None
                }
            })
            .collect();
        assert_eq!(caps.len(), chords.len());
        caps.sort_by(|a, b| a.min.x.total_cmp(&b.min.x));
        assert!(
            caps.windows(2).all(|pair| pair[0].max.x < pair[1].min.x),
            "alternative shortcut labels overlap: {caps:?}"
        );
    }

    /// A11Y-7, A11Y-9, A11Y-21: the cheatsheet is a modal dialog named "Keyboard shortcuts" with a
    /// named search that has focus; Tab stays inside it, and focus goes back to what had it when
    /// it closes.
    #[test]
    fn the_cheatsheet_is_a_modal_dialog_that_gives_focus_back() {
        use egui::accesskit::Role;
        let ctx = egui::Context::default();
        crate::ui::fonts::install(&ctx);
        theme::apply(&ctx, theme::ThemeId::Midnight, theme::Appearance::STILL);
        ctx.enable_accesskit();
        let mut sheet = Cheatsheet::default();
        let tab = || {
            vec![egui::Event::Key {
                key: Key::Tab,
                physical_key: None,
                pressed: true,
                repeat: false,
                modifiers: egui::Modifiers::NONE,
            }]
        };
        let frame = |sheet: &mut Cheatsheet, events: Vec<egui::Event>| {
            let mut out = ctx.run_ui(
                egui::RawInput {
                    events,
                    ..Default::default()
                },
                |ui| {
                    crate::ui::kit::Button::new("Behind").show(ui);
                    sheet.show(ui.ctx());
                },
            );
            out.textures_delta.clear();
            out.platform_output.accesskit_update.expect("accesskit")
        };
        frame(&mut sheet, Vec::new());
        frame(&mut sheet, tab());
        let behind = ctx
            .memory(egui::Memory::focused)
            .expect("the button behind has focus");
        sheet.toggle();
        frame(&mut sheet, Vec::new());
        let update = frame(&mut sheet, Vec::new());
        let (_, dialog) = update
            .nodes
            .iter()
            .find(|(_, n)| n.role() == Role::Dialog)
            .expect("a dialog");
        assert_eq!(dialog.label(), Some("Keyboard shortcuts"));
        assert!(dialog.is_modal(), "modal");
        let (search, _) = update
            .nodes
            .iter()
            .find(|(_, n)| n.label() == Some("Search shortcuts"))
            .expect("a named search");
        assert_eq!(update.focus, *search, "the search has focus");
        for _ in 0..3 {
            frame(&mut sheet, tab());
            frame(&mut sheet, Vec::new());
            let focused = ctx
                .memory(egui::Memory::focused)
                .and_then(|f| ctx.read_response(f));
            assert!(
                focused.is_some_and(|r| r.layer_id == card_layer()),
                "Tab stays in the cheatsheet"
            );
        }
        sheet.toggle();
        frame(&mut sheet, Vec::new());
        assert_eq!(
            ctx.memory(egui::Memory::focused),
            Some(behind),
            "focus is back on what had it"
        );
    }
}
