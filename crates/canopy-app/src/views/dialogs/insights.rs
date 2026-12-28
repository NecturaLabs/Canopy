//! Repository insights rendered exclusively from a tab's worker-loaded metrics.

use egui::{RichText, Sense, Ui};
use egui_phosphor::regular as icon;

use super::{Dialog, DialogWidth, InitialFocus, KitDialog, Outcome, answer};
use crate::action::Action;
use crate::number_format::{self, NumberFormat};
use crate::tab::RepoTab;
use crate::ui::kit::avatar::{Avatar, AvatarSize, Person};
use crate::ui::kit::overlay::TooltipExt;
use crate::ui::kit::paint;
use crate::ui::kit::progress::Spinner;
use crate::ui::kit::row::Disclosure;
use crate::ui::theme::{self, palette};
use crate::ui::widgets;
use crate::worker::Insights;

pub(super) fn show(ctx: &egui::Context, dialog: &Dialog, tab: Option<&RepoTab>) -> Outcome {
    let Dialog::Insights { repo } = dialog else {
        return Outcome::Close;
    };
    let repo = repo.clone();
    let result = KitDialog::new(super::salt(dialog))
        .title("Repository insights")
        .icon(icon::CHART_BAR)
        .width(DialogWidth::Reading)
        .initial_focus(InitialFocus::Cancel)
        .body(|ui| match tab.and_then(|t| t.insights.as_ref()) {
            None => {
                Spinner::new().show(ui);
                ui.label("Loading insights…");
            }
            Some(Err(error)) => {
                ui.colored_label(palette(ctx).danger, error);
            }
            Some(Ok(data)) => body(ui, data, tab.is_some_and(|t| t.iso_dates)),
        })
        .footer(|f| {
            // Nothing here is confirmed: two equal buttons.
            f.choice("Refresh", "Close");
        })
        .show(ctx);
    answer(result, || {
        Outcome::RunKeep(vec![Action::RepositoryInsights(repo)])
    })
}

/// The title of one part of the page.
fn section(ui: &mut Ui, title: &str) {
    let m = theme::metrics();
    ui.label(
        RichText::new(title)
            .font(theme::heading(m.subtitle_size))
            .color(palette(ui.ctx()).text),
    );
}

/// A commit's date in the app's format ("Aug 18, 2026", or ISO when Settings asks for it).
fn date(seconds: i64, iso: bool) -> String {
    widgets::absolute_date_format(seconds, iso)
}

/// The first day of a week in the app's format. The weeks are UTC weeks, so it is a UTC date.
fn week_date(seconds: i64, iso: bool) -> String {
    widgets::utc_date_format(seconds, iso)
}

fn body(ui: &mut Ui, data: &Insights, iso: bool) {
    let repo = &data.repository;
    let format = number_format::in_view(ui);
    note(
        ui,
        &format!(
            "{} KiB in {} Git objects",
            format.integer(i128::from(repo.size_bytes / 1024)),
            format.integer(i128::from(repo.objects)),
        ),
    );
    if let Some(commit) = &repo.last_commit {
        note(
            ui,
            &format!(
                "Last commit {} by {}",
                date(commit.committed_at, iso),
                commit.author.name
            ),
        )
        .kit_tooltip(&commit.summary)
        .show();
    } else {
        note(ui, "No commits yet");
    }
    ui.add_space(theme::MD);
    section(ui, "Commits by week");
    note(
        ui,
        "The last 52 weeks (UTC), on every branch, remote branch and tag",
    );
    ui.add_space(theme::XS);
    chart(ui, &repo.weeks, iso, format);
    weekly_counts(ui, &repo.weeks, iso, format);
    ui.add_space(theme::MD);
    section(ui, "Top authors");
    if repo.authors.is_empty() {
        note(ui, "No authors yet");
    }
    authors(ui, &repo.authors, format);
    ui.add_space(theme::MD);
    section(ui, "Local branches");
    let default = data
        .branches
        .first()
        .and_then(|b| b.default_branch.as_deref());
    note(
        ui,
        &default.map_or_else(
            || "The default branch is not known.".to_owned(),
            |name| format!("Compared with {name}. Upstream counts are from the last fetch."),
        ),
    );
    note(
        ui,
        "Unique: commits no other local branch has. Stale: no commit for over 90 days.",
    );
    if data.branches.is_empty() {
        note(ui, "No local branches yet");
    }
    branch_table(ui, &data.branches, iso, format);
    ui.add_space(theme::SM);
    note(
        ui,
        "Only commits on this computer are counted: a shallow clone leaves out older ones. \
         “Squash merged?” means the default branch already holds everything the branch changed. \
         It is a hint: edits made there since can hide a merge.",
    );
}

/// A line of small print.
fn note(ui: &mut Ui, text: &str) -> egui::Response {
    let m = theme::metrics();
    let dim = palette(ui.ctx()).text_dim;
    ui.add(egui::Label::new(RichText::new(text).size(m.meta_size).color(dim)).wrap())
}

/// The widest an author's bar gets, for the most commits.
const AUTHOR_BAR: f32 = 96.0;
/// The most authors shown.
const AUTHORS: usize = 10;

/// Who made the most commits: a picture, a name, and how many beside a bar of their share.
fn authors(ui: &mut Ui, authors: &[canopy_core::AuthorActivity], format: NumberFormat) {
    let m = theme::metrics();
    let p = palette(ui.ctx());
    let share = |n: u64| crate::ui::count_f32(usize::try_from(n).unwrap_or(usize::MAX));
    let most = authors.first().map_or(1.0, |a| share(a.commits).max(1.0));
    ui.scope(|ui| {
        ui.spacing_mut().item_spacing = egui::vec2(theme::SM, theme::XS);
        for author in authors.iter().take(AUTHORS) {
            ui.allocate_ui_with_layout(
                egui::vec2(ui.available_width(), m.control_sm),
                egui::Layout::right_to_left(egui::Align::Center),
                |ui| {
                    let (bar, _) =
                        ui.allocate_exact_size(egui::vec2(AUTHOR_BAR, theme::XS), Sense::hover());
                    let part = AUTHOR_BAR * share(author.commits) / most;
                    let radius = egui::CornerRadius::same(nectura_ui::saturate_u8(theme::XS / 2.0));
                    ui.painter().rect_filled(bar, radius, p.hover_strong());
                    ui.painter()
                        .rect_filled(bar.with_max_x(bar.left() + part), radius, p.accent);
                    ui.label(format.integer(i128::from(author.commits)));
                    ui.with_layout(egui::Layout::left_to_right(egui::Align::Center), |ui| {
                        Avatar::new(Person::new(&author.name, &author.email))
                            .size(AvatarSize::Row)
                            .show(ui);
                        ui.add(egui::Label::new(&author.name).truncate());
                        ui.add(
                            egui::Label::new(
                                RichText::new(&author.email)
                                    .size(m.meta_size)
                                    .color(p.text_faint),
                            )
                            .truncate(),
                        );
                    });
                },
            );
        }
    });
}

fn divergence(value: Option<canopy_core::Divergence>, format: NumberFormat) -> String {
    value.map_or_else(
        || "—".into(),
        |value| {
            format!(
                "{} / {}",
                format.integer(value.ahead as i128),
                format.integer(value.behind as i128)
            )
        },
    )
}

fn chart(ui: &mut Ui, weeks: &[canopy_core::WeekActivity], iso: bool, format: NumberFormat) {
    let m = theme::metrics();
    let p = palette(ui.ctx());
    let (rect, _) = ui.allocate_exact_size(
        egui::vec2(ui.available_width(), m.control_lg * 2.0),
        Sense::hover(),
    );
    let max = weeks.iter().map(|w| w.commits).max().unwrap_or(0);
    let width = rect.width() / crate::ui::count_f32(weeks.len().max(1));
    for (i, week) in weeks.iter().enumerate() {
        let x = rect.left() + crate::ui::count_f32(i) * width;
        let hit = egui::Rect::from_min_max(
            egui::pos2(x, rect.top()),
            egui::pos2(x + width, rect.bottom()),
        );
        let height = rect.height()
            * crate::ui::count_f32(usize::try_from(week.commits).unwrap_or(usize::MAX))
            / crate::ui::count_f32(usize::try_from(max.max(1)).unwrap_or(usize::MAX));
        let bar = egui::Rect::from_min_max(
            egui::pos2(x, rect.bottom() - height),
            egui::pos2(x + (width - m.item_spacing.x / 4.0).max(1.0), rect.bottom()),
        );
        // Rounded at the top only: it stands on the line.
        let top = nectura_ui::saturate_u8((bar.width() / 2.0).min(2.0));
        let radius = egui::CornerRadius {
            nw: top,
            ne: top,
            sw: 0,
            se: 0,
        };
        if week.commits > 0 {
            ui.painter().rect_filled(bar, radius, p.accent);
        }
        ui.interact(hit, ui.id().with(("week", i)), Sense::hover())
            .kit_tooltip(format!(
                "Week of {}: {} commits",
                week_date(week.start, iso),
                format.integer(i128::from(week.commits))
            ))
            .show();
    }
    // The line the bars stand on, then the time it spans under its two ends.
    paint::seam_h(
        ui.painter(),
        rect.x_range(),
        rect.bottom() + 0.5,
        theme::surfaces(ui.ctx()).border,
    );
    let dim = |text: String| RichText::new(text).size(m.meta_size).color(p.text_dim);
    ui.horizontal(|ui| {
        if let Some(first) = weeks.first() {
            ui.label(dim(week_date(first.start, iso)));
        }
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            if let Some(last) = weeks.last() {
                ui.label(dim(week_date(last.start, iso)));
            }
            ui.with_layout(
                egui::Layout::centered_and_justified(egui::Direction::LeftToRight),
                |ui| {
                    ui.label(dim(format!(
                        "At most {} in a week",
                        format.integer(i128::from(max))
                    )));
                },
            );
        });
    });
}

/// The width of `text` on one line in the body font.
fn text_width(ui: &Ui, text: &str) -> f32 {
    let font = egui::TextStyle::Body.resolve(ui.style());
    ui.fonts_mut(|f| {
        f.layout_no_wrap(text.to_owned(), font, egui::Color32::PLACEHOLDER)
            .size()
            .x
    })
}

/// The most rows of the branch table on screen at once, its header included.
const TABLE_ROWS: usize = 8;

/// One row per branch. The branch name takes the space left by the metrics and elides as needed.
/// Its tooltip holds the full name and the last commit's author, date and age.
fn branch_table(
    ui: &mut Ui,
    branches: &[canopy_core::BranchMetrics],
    iso: bool,
    format: NumberFormat,
) {
    let m = theme::metrics();
    let spacing = m.item_spacing.x;
    let columns = ["Default ↑/↓", "Upstream ↑/↓", "Unique"];
    // Formatted numbers can be wider than their headers. Reserve room for them before
    // giving the remainder to the branch name, otherwise Grid grows past the dialog edge.
    let mut largest_default = canopy_core::Divergence {
        ahead: 0,
        behind: 0,
    };
    let mut largest_upstream = largest_default;
    let mut largest_unique = 0;
    for branch in branches {
        for (largest, value) in [
            (&mut largest_default, branch.default_divergence),
            (&mut largest_upstream, branch.upstream_divergence),
        ] {
            if let Some(value) = value {
                largest.ahead = largest.ahead.max(value.ahead);
                largest.behind = largest.behind.max(value.behind);
            }
        }
        largest_unique = largest_unique.max(branch.unique_commits);
    }
    let values = [
        divergence(Some(largest_default), format),
        divergence(Some(largest_upstream), format),
        format.integer(i128::from(largest_unique)),
    ];
    // Use the widest digit for each slot so a different number of the same length still fits.
    let digit_width = ('0'..='9')
        .map(|digit| text_width(ui, &digit.to_string()))
        .fold(0.0, f32::max);
    let numeric_width = columns
        .into_iter()
        .zip(values)
        .map(|(header, value)| {
            let digits = value.bytes().filter(u8::is_ascii_digit).count();
            let separators: String = value.chars().filter(|c| !c.is_ascii_digit()).collect();
            (text_width(ui, header) + theme::XS)
                .max(digit_width * crate::ui::count_f32(digits) + text_width(ui, &separators))
        })
        .sum::<f32>();
    let state_width = branches
        .iter()
        .map(|b| text_width(ui, &state_label(b)))
        .fold(text_width(ui, "State"), f32::max);
    // A list long enough to scroll keeps the bar's room, so it does not squeeze the last column.
    let scroll_bar = if branches.len() + 1 > TABLE_ROWS {
        ui.spacing().scroll.allocated_width()
    } else {
        0.0
    };
    let name_width =
        (ui.available_width() - numeric_width - state_width - 4.0 * spacing - scroll_bar)
            .max(m.row_height * 2.0);
    // show_rows and Grid both space their rows. The viewport needs those gaps as well as
    // the label heights, or the last visible branch is cut through the middle.
    let height_for =
        |rows| (m.row_height + m.item_spacing.y) * crate::ui::count_f32(rows) - m.item_spacing.y;
    ui.scope(|ui| {
        ui.spacing_mut().item_spacing = m.item_spacing;
        let out = egui::ScrollArea::vertical()
            .id_salt("insights-branches")
            .max_height(height_for(TABLE_ROWS))
            .min_scrolled_height(height_for((branches.len() + 1).min(TABLE_ROWS)))
            .show_rows(ui, m.row_height, branches.len() + 1, |ui, rows| {
                egui::Grid::new("insights-branch-table")
                    .start_row(rows.start)
                    .spacing(m.item_spacing)
                    .min_row_height(m.row_height)
                    .show(ui, |ui| {
                        for row in rows {
                            if row == 0 {
                                for header in
                                    ["Branch", columns[0], columns[1], columns[2], "State"]
                                {
                                    ui.label(theme::section_label(
                                        header,
                                        palette(ui.ctx()).text_faint,
                                    ));
                                }
                            } else {
                                branch_row(ui, &branches[row - 1], name_width, iso, format);
                            }
                            ui.end_row();
                        }
                    });
            });
        crate::ui::kit::surface::scroll_stop(ui, &out, "Branches");
    });
}

fn branch_row(
    ui: &mut Ui,
    branch: &canopy_core::BranchMetrics,
    name_width: f32,
    iso: bool,
    format: NumberFormat,
) {
    let last = &branch.last_commit;
    ui.scope(|ui| {
        ui.set_max_width(name_width);
        ui.add(egui::Label::new(&branch.name).truncate().selectable(false))
            .kit_tooltip(format!(
                "{}\nLast commit: {} <{}> · {} · {} days ago\n{}",
                branch.name,
                last.author.name,
                last.author.email,
                date(last.committed_at, iso),
                branch.age_days,
                last.summary
            ))
            .show();
    });
    ui.label(divergence(branch.default_divergence, format));
    ui.label(divergence(branch.upstream_divergence, format))
        .kit_tooltip(branch.upstream.as_deref().unwrap_or("No upstream"))
        .show();
    ui.label(format.integer(i128::from(branch.unique_commits)));
    ui.label(state_label(branch))
        .kit_tooltip(branch.merged.map_or("", |reason| match reason {
            canopy_core::MergedReason::SquashMerged => {
                "Every changed branch path matches the default branch; a squash or rebase merge is possible"
            }
            other => other.label(),
        }))
        .show();
}

fn weekly_counts(
    ui: &mut Ui,
    weeks: &[canopy_core::WeekActivity],
    iso: bool,
    format: NumberFormat,
) {
    let id = ui.id().with("insights-weekly-counts");
    let mut open = ui.data(|data| data.get_temp::<bool>(id).unwrap_or(false));
    Disclosure::new("weekly-counts", "Weekly counts", &mut open).show(ui, |ui| {
        for week in weeks {
            let response = ui.add(
                egui::Label::new(format!(
                    "Week of {}: {} commits",
                    week_date(week.start, iso),
                    format.integer(i128::from(week.commits))
                ))
                .sense(Sense::focusable_noninteractive()),
            );
            if response.gained_focus() {
                response.scroll_to_me(Some(egui::Align::Center));
            }
        }
    });
    ui.data_mut(|data| data.insert_temp(id, open));
}

/// What the State column says of a branch.
fn state_label(branch: &canopy_core::BranchMetrics) -> String {
    let state = match branch.merged {
        Some(canopy_core::MergedReason::Reachable) => "Merged",
        Some(canopy_core::MergedReason::SquashMerged) => "Squash merged?",
        Some(canopy_core::MergedReason::UpstreamGone) => "Upstream gone",
        None => "—",
    };
    if branch.stale {
        // A branch that is only stale needs no dash before the word.
        if branch.merged.is_none() {
            "Stale".to_owned()
        } else {
            format!("{state}, stale")
        }
    } else {
        state.into()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn insights_number_formats_group_totals_but_not_dates_or_branch_names() {
        use crate::ui::kit::testkit;

        let monday = 1_786_924_800;
        let commit = canopy_core::MetricCommit {
            oid: canopy_core::Oid::from_bytes(&[8; 20]).unwrap(),
            summary: "Fixture commit 1234".into(),
            author: canopy_core::Signature {
                name: "Fixture Author".into(),
                email: "author@example.invalid".into(),
                time: monday,
                offset_minutes: 0,
            },
            committed_at: monday,
        };
        let data = Insights {
            repository: canopy_core::RepositoryMetrics {
                weeks: vec![canopy_core::WeekActivity {
                    start: monday,
                    commits: 56_789,
                }],
                authors: vec![canopy_core::AuthorActivity {
                    name: "Fixture Author".into(),
                    email: "author@example.invalid".into(),
                    commits: 9_876,
                }],
                last_commit: Some(commit.clone()),
                objects: 1_234,
                size_bytes: 6_789 * 1024,
            },
            branches: vec![canopy_core::BranchMetrics {
                name: "topic-1234".into(),
                default_branch: Some("main".into()),
                default_divergence: Some(canopy_core::Divergence {
                    ahead: 12_345,
                    behind: 67_890,
                }),
                upstream: Some("origin/topic-1234".into()),
                upstream_divergence: Some(canopy_core::Divergence {
                    ahead: 23_456,
                    behind: 34_567,
                }),
                unique_commits: 4_567,
                last_commit: commit,
                age_days: 7_654,
                stale: false,
                merged: None,
            }],
        };

        for format in NumberFormat::ALL {
            let ctx = testkit::ctx();
            assert_eq!(divergence(None, format), "—");
            number_format::set_for_frame(&ctx, format);
            let integer = |value| format.integer(value);
            let expected = [
                format!("{} KiB in {} Git objects", integer(6_789), integer(1_234)),
                format!("At most {} in a week", integer(56_789)),
                format!("Week of 2026-08-17: {} commits", integer(56_789)),
                integer(9_876),
                format!("{} / {}", integer(12_345), integer(67_890)),
                format!("{} / {}", integer(23_456), integer(34_567)),
                integer(4_567),
                "Last commit 2026-08-17 by Fixture Author".into(),
                "topic-1234".into(),
                "—".into(),
            ];
            let mut available_right = 0.0;
            let spoken = testkit::spoken(&ctx, |ui| {
                ui.set_max_width(470.0);
                available_right = ui.max_rect().right();
                let weekly_disclosure = ui.id().with("insights-weekly-counts");
                ui.data_mut(|data| data.insert_temp(weekly_disclosure, true));
                body(ui, &data, true);
            });
            for cell in ["State", "—"] {
                let bounds = spoken
                    .iter()
                    .find(|n| n.value.as_deref() == Some(cell))
                    .and_then(|n| n.bounds)
                    .expect("the State column is visible");
                assert!(
                    bounds.right() <= available_right,
                    "{cell} clipped: {bounds:?}"
                );
            }
            for expected in &expected {
                assert!(
                    spoken
                        .iter()
                        .any(|n| n.label.as_deref().or(n.value.as_deref())
                            == Some(expected.as_str())),
                    "{format:?} should speak {expected:?}; got {spoken:?}"
                );
            }
        }
    }

    /// F19: the dates read like every other date in the app, and a week's first day is its UTC
    /// date whatever the local zone.
    #[test]
    fn insight_dates_use_the_apps_format() {
        // Monday 2026-08-17 00:00 UTC.
        let monday = 1_786_924_800;
        assert_eq!(week_date(monday, false), "Aug 17, 2026");
        assert_eq!(week_date(monday, true), "2026-08-17");
        assert_eq!(
            date(monday, true),
            widgets::absolute_date_format(monday, true)
        );
    }
}
