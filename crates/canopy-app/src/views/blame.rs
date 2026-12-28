//! The blame view: the selected file's lines, each with the commit and author that last changed
//! it, in place of the file's diff. A line's commit opens in History. Rows are virtualised so a
//! long file stays fast.

use egui::{Align2, FontId, Rect, RichText, Sense, Ui, pos2, vec2};
use egui_phosphor::regular as icon;

use canopy_core::{Blame, BlameCommit, short_id};

use crate::action::Action;
use crate::highlight::Highlights;
use crate::tab::{BlameRead, FileSelection, RepoTab};
use crate::ui::kit::overlay::TooltipExt;
use crate::ui::kit::progress::Spinner;
use crate::ui::kit::row::Roving;
use crate::ui::kit::surface::EmptyState;
use crate::ui::kit::{Button, Size, paint};
use crate::ui::theme::{self, palette};
use crate::views::diff;

/// Column widths: the commit id, the author, the date and the line number.
const ID_W: f32 = 76.0;
const AUTHOR_W: f32 = 128.0;
const DATE_W: f32 = 92.0;
const NUMBER_W: f32 = 52.0;
/// Room before the code, after the line number.
const CODE_GAP: f32 = 12.0;
/// What an uncommitted line says in the commit column.
const UNCOMMITTED: &str = "Not committed";

/// The file's blame, if `tab` is showing it for `sel`.
pub fn shown<'a>(tab: &'a RepoTab, sel: &FileSelection) -> Option<&'a BlameRead> {
    tab.blame
        .as_ref()
        .filter(|b| b.path == sel.entry.path && b.rev == sel.blame_rev())
}

/// Draws the blame of `sel`, which `tab` is showing ([`shown`]).
pub fn show(ui: &mut Ui, tab: &mut RepoTab, sel: &FileSelection, actions: &mut Vec<Action>) {
    let Some(read) = shown(tab, sel).cloned() else {
        return;
    };
    if header(ui, sel, read.rev) {
        tab.close_blame();
        return;
    }
    match &read.result {
        None => {
            ui.add_space(theme::XL);
            ui.vertical_centered(|ui| {
                Spinner::new().label("the blame").active(true).show(ui);
            });
        }
        Some(Err(error)) => {
            let refused = error.contains(crate::worker::NOT_TRUSTED);
            let message = if refused {
                error.replace(crate::worker::TRUST_IN_STATUS_BAR, "")
            } else {
                error.clone()
            };
            super::read_failed(ui, "Could not blame the file", &message, |ui| {
                if refused {
                    if Button::new("Trust…")
                        .icon(icon::SHIELD_CHECK)
                        .id_salt("blame-trust")
                        .show(ui)
                        .clicked()
                    {
                        actions.push(Action::OpenDialog(crate::views::dialogs::Dialog::Trust {
                            repo: tab.trust_folders.first().unwrap_or(&tab.path).clone(),
                            folders: tab.trust_folders.clone(),
                        }));
                    }
                } else if Button::new("Retry")
                    .secondary()
                    .icon(icon::ARROWS_CLOCKWISE)
                    .id_salt("blame-retry")
                    .show(ui)
                    .clicked()
                {
                    tab.retry_blame();
                }
            });
        }
        Some(Ok(blame)) if blame.lines.is_empty() => {
            EmptyState::new("Nothing to blame")
                .icon(icon::FILE_DASHED)
                .body("The file is empty.")
                .compact(true)
                .show(ui);
        }
        Some(Ok(blame)) => lines(
            ui,
            &read.path,
            blame,
            read.longest,
            read.highlights.as_deref(),
            tab.iso_dates,
            actions,
        ),
    }
}

/// The title row, the diff header's with another tail: the file, what its blame is of, and the way
/// back to the diff. True when that was chosen.
fn header(ui: &mut Ui, sel: &FileSelection, rev: Option<canopy_core::Oid>) -> bool {
    let p = palette(ui.ctx());
    let m = theme::metrics();
    let mut back = false;
    let gap = std::mem::replace(&mut ui.spacing_mut().item_spacing.y, 0.0);
    diff::code_header(
        ui,
        "blame",
        |ui| {
            diff::file_identity(ui, &sel.entry);
            let of = rev.map_or_else(
                || "Blame, uncommitted changes included".to_owned(),
                |oid| format!("Blame at {}", short_id(oid)),
            );
            if ui.available_width() > diff::DIR_MIN_WIDTH {
                let of = RichText::new(of).size(m.meta_size).color(p.text_faint);
                ui.add(egui::Label::new(of).truncate());
            }
        },
        |ui| {
            back = Button::new("Show diff")
                .secondary()
                .size(Size::Sm)
                .icon(icon::ARROW_LEFT)
                .id_salt("blame-back")
                .show(ui)
                .clicked();
        },
    );
    ui.spacing_mut().item_spacing.y = gap;
    back
}

/// The date of a commit in Settings' calendar format (`iso`), as the History table writes it.
fn date(commit: &BlameCommit, iso: bool) -> String {
    Some(crate::ui::widgets::absolute_date_format(commit.time, iso))
        .filter(|d| !d.is_empty())
        .unwrap_or_else(|| "unknown date".into())
}

/// What a screen reader says for a line.
fn spoken(number: usize, commit: &BlameCommit, text: &str, iso: bool) -> String {
    let who = if commit.is_uncommitted() {
        UNCOMMITTED.to_owned()
    } else {
        format!(
            "{} by {} on {}",
            short_id(commit.oid),
            commit.author,
            date(commit, iso)
        )
    };
    let text = if text.trim().is_empty() {
        "blank"
    } else {
        text
    };
    format!("Line {number}, {who}: {text}")
}

fn tooltip(commit: &BlameCommit, iso: bool) -> String {
    if commit.is_uncommitted() {
        return "This line has a change that is not committed yet.".into();
    }
    format!(
        "{}\n{} <{}>\n{}\nOpen the commit in History",
        commit.summary,
        commit.author,
        commit.email,
        date(commit, iso)
    )
}

/// The rail beside a run of lines from one commit: its inset (in line with the header above it, clear
/// of the pane's own edge), width, and gap to the next run's.
const RAIL_INSET: f32 = theme::MD;
const RAIL_W: f32 = 2.0;
const RAIL_GAP: f32 = 2.0;
/// Where the commit's id starts, after the rail.
const TEXT_INSET: f32 = RAIL_INSET + RAIL_W + theme::SM;

fn lines(
    ui: &mut Ui,
    path: &str,
    blame: &Blame,
    longest: usize,
    highlights: Option<&Highlights>,
    iso: bool,
    actions: &mut Vec<Action>,
) {
    let p = palette(ui.ctx());
    let m = theme::metrics();
    let row_h = m.diff_line_height;
    let mono = FontId::monospace(m.mono_size);
    let small = FontId::monospace(m.small_size);
    let char_w = ui
        .painter()
        .layout_no_wrap("M".into(), mono.clone(), p.text)
        .size()
        .x;
    let gutter = TEXT_INSET + ID_W + AUTHOR_W + DATE_W + NUMBER_W + CODE_GAP;
    let content_w = gutter + crate::ui::count_f32(longest) * char_w + theme::XL;
    let uncommitted = crate::ui::widgets::change_style(p, canopy_core::ChangeKind::Modified);
    // Rows touch: the height `show_rows` lays them out by is the row's alone.
    ui.spacing_mut().item_spacing.y = 0.0;
    // One Tab stop: the arrows go through the lines.
    let list = Roving::new(ui.ctx(), ("blame-lines", path), blame.lines.len(), None);
    egui::ScrollArea::both()
        .auto_shrink([false, false])
        .id_salt(("blame", path))
        .show_rows(ui, row_h, blame.lines.len(), |ui, rows| {
            ui.set_min_width(content_w);
            let view_top = ui.clip_rect().top() - 0.5;
            let mut first_whole = None;
            for i in rows {
                let line = &blame.lines[i];
                let commit = &blame.commits[line.commit];
                let (rect, _) = ui.allocate_exact_size(
                    vec2(content_w.max(ui.available_width()), row_h),
                    Sense::hover(),
                );
                let starts = i == 0 || blame.lines[i - 1].commit != line.commit;
                // The run's first line whole in view, when the run began above it.
                let continues = first_whole.is_none() && rect.top() >= view_top;
                if rect.top() >= view_top {
                    first_whole.get_or_insert(i);
                }
                let commit_cell = Rect::from_min_size(
                    rect.min,
                    vec2(TEXT_INSET + ID_W + AUTHOR_W + DATE_W, row_h),
                );
                let id = ui.id().with(("blame-line", i));
                let response = list.interact(ui, commit_cell, id, i);
                response.widget_info(|| {
                    egui::WidgetInfo::labeled(
                        egui::WidgetType::Button,
                        true,
                        spoken(i + 1, commit, &line.text, iso),
                    )
                });
                if !commit.is_uncommitted() {
                    if response.hovered() {
                        ui.painter()
                            .rect_filled(commit_cell, egui::CornerRadius::ZERO, p.hover());
                    }
                    if response.clicked() {
                        actions.push(Action::Reveal(commit.oid));
                    }
                }
                let response = response.on_hover_cursor(if commit.is_uncommitted() {
                    egui::CursorIcon::Default
                } else {
                    egui::CursorIcon::PointingHand
                });
                let focused = response.has_focus();
                // Once for a run of lines, and again on the line being pointed at.
                let named = starts || continues || response.hovered() || focused;
                let lit = response.hovered() || focused;
                if response.hovered() {
                    response.kit_tooltip(tooltip(commit, iso)).show();
                }

                if focused && crate::ui::kit::focus_visible(ui.ctx()) {
                    let cell = commit_cell.intersect(ui.clip_rect());
                    paint::inset_ring(ui.painter(), cell, egui::CornerRadius::ZERO, p.focus);
                }

                let painter = ui.painter();
                // Between runs only: the first one starts at the header's seam.
                if starts && i > 0 {
                    paint::seam_h(painter, rect.x_range(), rect.top(), p.s().border);
                }
                let cy = rect.center().y;
                // A rail down the run in its commit's colour: a line far below the name still
                // leads back to it.
                let ends = blame
                    .lines
                    .get(i + 1)
                    .is_none_or(|next| next.commit != line.commit);
                let rail = Rect::from_min_max(
                    pos2(
                        rect.min.x + RAIL_INSET,
                        rect.top() + if starts { RAIL_GAP } else { 0.0 },
                    ),
                    pos2(
                        rect.min.x + RAIL_INSET + RAIL_W,
                        rect.bottom() - if ends { RAIL_GAP } else { 0.0 },
                    ),
                );
                let color = if commit.is_uncommitted() {
                    uncommitted
                } else {
                    p.lane(u16::try_from(line.commit % p.lanes.len()).unwrap_or(0))
                };
                painter.rect_filled(rail, egui::CornerRadius::ZERO, color);
                let left = rect.min.x + TEXT_INSET;
                if named && commit.is_uncommitted() {
                    painter.text(
                        pos2(left, cy),
                        Align2::LEFT_CENTER,
                        UNCOMMITTED,
                        FontId::proportional(m.meta_size),
                        uncommitted,
                    );
                } else if named {
                    painter.text(
                        pos2(left, cy),
                        Align2::LEFT_CENTER,
                        short_id(commit.oid),
                        small.clone(),
                        // The code is what is read here: the id turns to a link under the pointer.
                        if lit { p.accent } else { p.text_faint },
                    );
                    let author = painter.layout(
                        commit.author.clone(),
                        FontId::proportional(m.meta_size),
                        p.text_dim,
                        AUTHOR_W - theme::SM,
                    );
                    let clip = painter.with_clip_rect(Rect::from_min_size(
                        pos2(left + ID_W, rect.top()),
                        vec2(AUTHOR_W - theme::XS, row_h),
                    ));
                    clip.galley(
                        pos2(left + ID_W, cy - author.size().y / 2.0),
                        author,
                        p.text_dim,
                    );
                    painter.text(
                        pos2(left + ID_W + AUTHOR_W, cy),
                        Align2::LEFT_CENTER,
                        date(commit, iso),
                        FontId::proportional(m.meta_size),
                        p.text_faint,
                    );
                }
                let x = left + ID_W + AUTHOR_W + DATE_W + NUMBER_W;
                painter.text(
                    pos2(x - theme::SM, cy),
                    Align2::RIGHT_CENTER,
                    (i + 1).to_string(),
                    small.clone(),
                    p.text_faint,
                );
                // Coloured by language like the file's diff, once the highlighter has it.
                let spans = highlights
                    .and_then(|h| h.lines.first())
                    .and_then(|lines| lines.get(i))
                    .map_or(&[][..], Vec::as_slice);
                let code =
                    painter.layout_job(diff::code_job(&line.text, spans, p.text, &p.syntax, &mono));
                let code_x = x + CODE_GAP;
                let end = code_x + code.size().x;
                painter.galley(pos2(code_x, cy - code.size().y / 2.0), code, p.text);
                // A line that goes on past the pane fades out there, as in the diff.
                let edge = painter.clip_rect().max.x;
                if end > edge + 0.5 {
                    diff::fade_edge(painter, rect.y_range(), edge, p.s().pane);
                }
            }
        });
}

#[cfg(test)]
mod tests {
    use super::*;

    /// #366: a failed blame says what failed in its own pane with its way out beside it:
    /// Trust… when downloads were refused (without pointing to the status bar), else Retry,
    /// which reads the blame again.
    #[test]
    fn a_failed_blame_offers_its_way_out() {
        use crate::ui::kit::testkit::{click, ctx, spoken};

        let ctx = ctx();
        let (worker, _, _) = crate::worker::Worker::detached();
        let mut tab = RepoTab::with_worker(
            std::path::PathBuf::from("fixture"),
            100,
            crate::settings::DiffPrefs::default(),
            worker,
        );
        let oid = git2::Oid::from_bytes(&[7; 20]).expect("an id");
        let sel = FileSelection {
            source: canopy_core::DiffSource::Commit(oid),
            entry: canopy_core::FileEntry {
                path: "a.txt".into(),
                old_path: None,
                kind: canopy_core::ChangeKind::Modified,
                additions: 1,
                deletions: 1,
                lfs: false,
                old_mode: Some(0o100_644),
                new_mode: Some(0o100_644),
            },
            conflicted: false,
        };
        let button = |nodes: &[crate::ui::kit::testkit::Spoken], name: &str| {
            nodes
                .iter()
                .find(|n| {
                    n.role == egui::accesskit::Role::Button && n.label.as_deref() == Some(name)
                })
                .and_then(|n| n.bounds)
                .map(|b| b.center())
        };

        tab.read_blame("a.txt".into(), Some(oid));
        let refused = format!(
            "This content hasn't been downloaded yet (partial clone). {}",
            crate::worker::NOT_TRUSTED
        );
        tab.blame.as_mut().expect("open").result = Some(Err(refused));
        let mut actions = Vec::new();
        let mut nodes = Vec::new();
        for _ in 0..3 {
            nodes = spoken(&ctx, |ui| show(ui, &mut tab, &sel, &mut actions));
        }
        let words: Vec<_> = nodes
            .iter()
            .filter_map(|n| n.value.as_deref().or(n.label.as_deref()))
            .collect();
        assert!(words.contains(&"Could not blame the file"), "{words:?}");
        assert!(!words.iter().any(|w| w.contains("status bar")), "{words:?}");
        assert!(button(&nodes, "Retry").is_none(), "{words:?}");
        let trust = button(&nodes, "Trust…").expect("a Trust… button");
        click(&ctx, trust, |ui| show(ui, &mut tab, &sel, &mut actions));
        assert!(
            actions.iter().any(|a| matches!(
                a,
                Action::OpenDialog(crate::views::dialogs::Dialog::Trust { .. })
            )),
            "{actions:?}"
        );

        tab.blame.as_mut().expect("open").result = Some(Err("fatal: the server hung up".into()));
        for _ in 0..3 {
            nodes = spoken(&ctx, |ui| show(ui, &mut tab, &sel, &mut actions));
        }
        assert!(button(&nodes, "Trust…").is_none());
        let retry = button(&nodes, "Retry").expect("a Retry button");
        let serial = tab.blame_serial();
        click(&ctx, retry, |ui| show(ui, &mut tab, &sel, &mut actions));
        let read = tab.blame.as_ref().expect("still open");
        assert!(read.result.is_none(), "Retry reads the blame again");
        assert_ne!(tab.blame_serial(), serial, "a new request was sent");
    }

    /// A run of lines from one commit says so once, on its first line in view and under the
    /// pointer; every line still opens the commit and names it to a screen reader.
    #[test]
    fn a_run_names_its_commit_once_and_again_under_the_pointer() {
        use crate::ui::kit::testkit::{ctx, spoken};

        let commit = |id: u8, author: &str| BlameCommit {
            oid: git2::Oid::from_bytes(&[id; 20]).expect("an id"),
            author: author.into(),
            email: "a@example.com".into(),
            time: 1_786_708_800,
            summary: "Add metrics".into(),
        };
        let blame = Blame {
            commits: vec![commit(1, "Ada"), commit(2, "Lin")],
            lines: (0..100)
                .map(|i| canopy_core::BlameLine {
                    commit: usize::from((4..90).contains(&i)),
                    text: format!("line {i}"),
                })
                .collect(),
        };
        let row_h = theme::metrics().diff_line_height;
        let paint = |ctx: &egui::Context, pointer: Option<egui::Pos2>| {
            let mut texts = Vec::new();
            for _ in 0..3 {
                let mut out = ctx.run_ui(
                    egui::RawInput {
                        screen_rect: Some(Rect::from_min_size(
                            egui::Pos2::ZERO,
                            vec2(900.0, 20.0 * row_h),
                        )),
                        events: pointer.map(egui::Event::PointerMoved).into_iter().collect(),
                        ..Default::default()
                    },
                    |ui| lines(ui, "a.txt", &blame, 10, None, false, &mut Vec::new()),
                );
                out.textures_delta.clear();
                texts = out
                    .shapes
                    .iter()
                    .filter_map(|c| match &c.shape {
                        egui::Shape::Text(t)
                            if c.clip_rect.contains(t.visual_bounding_rect().center()) =>
                        {
                            Some((
                                t.galley.text().to_owned(),
                                t.visual_bounding_rect().center().y,
                            ))
                        }
                        _ => None,
                    })
                    .collect();
            }
            texts
        };
        let at = |texts: &[(String, f32)], what: &str| -> Vec<f32> {
            texts
                .iter()
                .filter(|(t, _)| t == what)
                .map(|(_, y)| *y)
                .collect()
        };
        let (ada, lin) = ("0101010", "0202020");
        let day = date(&blame.commits[0], false);
        let ctx_ = ctx();
        let still = paint(&ctx_, None);
        assert_eq!(at(&still, ada).len(), 1, "{still:?}");
        assert_eq!(at(&still, lin).len(), 1, "{still:?}");
        assert_eq!(at(&still, &day).len(), 2);

        // Under the pointer the run's commit is said again on that line, whole.
        let top = at(&still, ada)[0];
        let hovered = paint(&ctx_, Some(pos2(20.0, 2.0f32.mul_add(row_h, top))));
        for (what, times) in [
            (ada, 2),
            ("Ada", 2),
            (lin, 1),
            ("Lin", 1),
            (day.as_str(), 3),
        ] {
            assert_eq!(at(&hovered, what).len(), times, "{what}: {hovered:?}");
        }

        // Scrolled into the middle of a run, its first line in view names it.
        let id = std::rc::Rc::new(std::cell::Cell::new(None));
        let ctx_ = ctx();
        for _ in 0..2 {
            let mut out = ctx_.run_ui(egui::RawInput::default(), |ui| {
                id.set(Some(
                    ui.make_persistent_id(egui::IdSalt::new(("blame", "a.txt"))),
                ));
            });
            out.textures_delta.clear();
        }
        let mut state = egui::scroll_area::State::default();
        state.offset.y = 30.5 * row_h;
        state.store(&ctx_, id.get().expect("the scroll area's id"));
        let inside = paint(&ctx_, None);
        assert!(
            inside.iter().any(|(t, _)| t == "line 40"),
            "scrolled: {inside:?}"
        );
        assert_eq!(at(&inside, lin).len(), 1, "{inside:?}");
        let (name, first) = (at(&inside, lin)[0], at(&inside, "line 31")[0]);
        assert!(
            (name - first).abs() < 3.0,
            "not on the first whole line: {inside:?}"
        );

        let nodes = spoken(&ctx(), |ui| {
            lines(ui, "a.txt", &blame, 10, None, false, &mut Vec::new());
        });
        for line in 1..=4 {
            assert!(
                nodes.iter().any(|n| {
                    n.role == egui::accesskit::Role::Button
                        && n.label
                            .as_deref()
                            .is_some_and(|l| l.starts_with(&format!("Line {line}, {ada} by Ada")))
                }),
                "line {line} is not named"
            );
        }
    }

    /// #194: blame writes dates in Settings' calendar format, in the column, the hover and what
    /// a screen reader hears.
    #[test]
    fn blame_dates_follow_the_calendar_setting() {
        let commit = BlameCommit {
            oid: git2::Oid::from_bytes(&[1; 20]).expect("an id"),
            author: "Ada".into(),
            email: "ada@example.com".into(),
            // 14 August 2026, 12:00 UTC: the 14th or 15th in every time zone.
            time: 1_786_708_800,
            summary: "Add metrics".into(),
        };
        let iso = date(&commit, true);
        assert!(
            iso.len() == 10 && iso.starts_with("2026-08-1") && iso.as_bytes()[4] == b'-',
            "{iso}"
        );
        let written = date(&commit, false);
        assert!(
            written.starts_with("Aug 1") && written.ends_with(", 2026"),
            "{written}"
        );
        assert!(tooltip(&commit, false).contains(&written));
        assert!(spoken(1, &commit, "x", true).contains(&iso));
    }

    /// J7: with syntax highlighting on, a blamed TOML line paints its code in more than one
    /// colour, as the file's diff does; with it off, in one.
    #[test]
    fn blamed_code_is_coloured_by_language_when_highlighting_is_on() {
        let text = ["[package]", "name = \"canopy\" # the app", "edition = 2024"];
        let blame = Blame {
            commits: vec![BlameCommit {
                oid: git2::Oid::from_bytes(&[1; 20]).expect("an id"),
                author: "Ada".into(),
                email: "ada@example.com".into(),
                time: 1_786_708_800,
                summary: "Add metrics".into(),
            }],
            lines: text
                .iter()
                .map(|t| canopy_core::BlameLine {
                    commit: 0,
                    text: (*t).into(),
                })
                .collect(),
        };
        let h = crate::highlight::highlight(&crate::highlight::whole_file("Cargo.toml", text))
            .expect("TOML is highlighted");
        let ctx = egui::Context::default();
        crate::ui::fonts::install(&ctx);
        theme::apply(&ctx, theme::ThemeId::Midnight, theme::Appearance::STILL);
        let colours = |highlights: Option<&Highlights>| {
            let mut out = ctx.run_ui(egui::RawInput::default(), |ui| {
                lines(
                    ui,
                    "Cargo.toml",
                    &blame,
                    30,
                    highlights,
                    false,
                    &mut Vec::new(),
                );
            });
            out.textures_delta.clear();
            let mut colours = std::collections::BTreeSet::new();
            for c in &out.shapes {
                if let egui::Shape::Text(t) = &c.shape
                    && t.galley.text() == text[1]
                {
                    for section in &t.galley.job.sections {
                        let colour = if section.format.color == egui::Color32::PLACEHOLDER {
                            t.fallback_color
                        } else {
                            section.format.color
                        };
                        colours.insert(colour.to_array());
                    }
                }
            }
            colours
        };
        assert!(
            colours(Some(&h)).len() > 1,
            "highlighted code is one colour"
        );
        assert_eq!(colours(None).len(), 1, "plain code is not one colour");
    }
}
