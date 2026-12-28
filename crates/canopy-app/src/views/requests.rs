//! Pull requests (GitHub) and merge requests (GitLab): a list on the left, the selected request
//! on the right with its checks, reviews, description and conversation, and the actions a
//! reviewer needs (check out, approve, comment, merge, close or reopen).

use std::sync::Arc;

use egui::text::LayoutJob;
use egui::{
    Align, Align2, Color32, CornerRadius, FontId, Galley, Id, Layout, Margin, Painter, Rect,
    Response, RichText, Sense, Ui, UiBuilder, pos2, vec2,
};
use egui_phosphor::regular as icon;

use canopy_core::RefKind;
use canopy_core::forge::ForgeKind;
use canopy_hosting::{
    CheckState, CliError, MergeMethod, RequestDetails, RequestLabel, RequestState, RequestSummary,
    ReviewDecision, Rollup, StateFilter, visible_name,
};

use crate::action::Action;
use crate::hosting::HostJob;
use crate::keymap::Command;
use crate::number_format::{self, NumberFormat};
use crate::request_view::{
    self, ChecksChoice, DraftChoice, RequestDensity, RequestSort, RequestView, ReviewChoice,
    Standing,
};
use crate::tab::{RepoTab, RequestPane, credential_refused, host_failed, host_unreachable};
use crate::ui::art;
use crate::ui::kit::avatar::{Avatar, AvatarSize, Person};
use crate::ui::kit::button::{LinkButton, icon_button_side};
use crate::ui::kit::chip;
use crate::ui::kit::choice::Segmented;
use crate::ui::kit::field::{SearchField, TextArea};
use crate::ui::kit::git::{RefPill, diff_counts_galley, show_diff_counts};
use crate::ui::kit::overlay::{Popover, TooltipExt};
use crate::ui::kit::progress::{Skeleton, Spinner};
use crate::ui::kit::row::{self, Disclosure, ListRow, Roving, RowKind, SectionHeader};
use crate::ui::kit::select::{self, Select};
use crate::ui::kit::split::{self, SplitAxis, SplitHandle};
use crate::ui::kit::surface::{Callout, EmptyAction, EmptyState, NoticeAction};
use crate::ui::kit::{self, Button, IconButton, Size, Tone, a11y, paint};
use crate::ui::meaning::Meaning;
use crate::ui::motion;
use crate::ui::theme::{self, Palette, Style, palette};
use crate::ui::widgets::{self, forge_icon};
use crate::views::commit_detail;
use crate::views::dialogs::Dialog;
use crate::views::state_banner;

/// Why an action waits.
const WAIT: &str = "Wait for the current operation";
/// Why an action waits for the details of the selected request.
const LOADING: &str = "Loading the details…";
/// Why an action is off when the details could not be loaded.
const DETAILS_FAILED: &str = "The details could not be loaded";
/// Why an action is off while the CLI gives no credential.
const NEEDS_SIGN_IN: &str = "Sign in first: Settings \u{2192} Accounts";
/// The widest a branch pill in the request header grows before it is cut.
const BRANCH_PILL_MAX: f32 = 240.0;

/// Shows the requests view. Returns the list panel's rectangle and the id of the handle between
/// it and the details when they sit side by side, for the content pane's two cards
/// (`app::PaneSplit::beside`).
pub fn show(
    ui: &mut Ui,
    tab: &mut RepoTab,
    api_enabled: bool,
    actions: &mut Vec<Action>,
) -> Option<(Rect, Id)> {
    state_banner::show(ui, tab, actions);
    let Some((_, forge)) = tab.forge().cloned() else {
        tab.requests.pane = RequestPane::Split;
        if tab.hosting_remote_unavailable() {
            empty(
                ui,
                art::local_only(),
                "Saved hosting remote unavailable",
                "The saved remote was removed or now points to another project.",
                Some((
                    "Open Remotes and hosting".into(),
                    Action::SettingsGroup(
                        crate::views::settings_screen::Section::Repository(
                            crate::views::settings_screen::RepositorySection::Remotes,
                        ),
                        "Hosting",
                    ),
                )),
                actions,
            );
            return None;
        }
        let local = tab.snap.as_ref().is_some_and(|s| s.remotes.is_empty());
        let (body, button) = no_forge(local);
        empty(
            ui,
            art::local_only(),
            "No GitHub or GitLab remote",
            body,
            Some(button),
            actions,
        );
        return None;
    };
    let kind = forge.kind;
    if !api_enabled {
        tab.requests.pane = RequestPane::Split;
        empty(
            ui,
            art::local_only(),
            &format!("{}s are turned off", cap(kind.request_noun())),
            "Turn them on in Settings → Integrations.",
            Some((
                format!("{}  Open on {}", forge_icon(kind), kind.name()),
                Action::OpenUrl(format!(
                    "{}/{}",
                    forge.web_url(),
                    if kind == ForgeKind::GitHub {
                        "pulls"
                    } else {
                        "-/merge_requests"
                    }
                )),
            )),
            actions,
        );
        return None;
    }

    let s = theme::surfaces(ui.ctx());
    let deeper = theme::style() == Style::Deeper;
    // Standard sets the list on the chrome tone beside the content; Deeper keeps it on the card.
    let list_ground = if deeper { s.pane } else { s.panel };
    if ui.available_width() < COMPACT_WIDTH || ui.available_height() < COMPACT_HEIGHT {
        let r = &mut tab.requests;
        if r.focus_filter || r.selected.is_none() {
            r.pane = RequestPane::List;
        } else if r.pane == RequestPane::Split {
            r.pane = RequestPane::Request;
        }
        egui::CentralPanel::default()
            .frame(egui::Frame::new().fill(if r.pane.showing_request() {
                s.pane
            } else {
                list_ground
            }))
            .show(ui, |ui| {
                compact_navigation(ui, tab, kind);
                if tab.requests.pane.showing_request() {
                    if let Some(wait) = tab.run_search_if_due() {
                        ui.ctx().request_repaint_after(wait);
                    }
                    detail(ui, tab, kind, actions);
                } else {
                    // One scroll area for the controls and rows. A banner, filter count or
                    // retry message otherwise consumes the whole height on small screens.
                    ui.spacing_mut().scroll = request_list_scroll();
                    let out = egui::ScrollArea::vertical()
                        .min_scrolled_height(0.0)
                        .auto_shrink([false, false])
                        .id_salt("compact-requests-list")
                        .show(ui, |ui| {
                            list(ui, tab, kind, list_ground, actions);
                            kit::surface::reveal_focus(ui);
                        });
                    paint::scroll_fade(ui, &out, list_ground);
                }
            });
        return None;
    }
    tab.requests.pane = RequestPane::Split;
    // Deeper: each pane is a card, with half a gutter of ground on its side of the seam.
    let half_gutter = if deeper {
        crate::ui::points_i8(theme::metrics().pane_gutter / 2.0)
    } else {
        0
    };
    // The list takes a share of the pane that grows with the window, up to a limit; the user's own
    // width, once they set one, replaces it.
    let room = ui.available_width();
    let pane_max = (room * LIST_MAX_SHARE).max(LIST_FLOOR);
    let (lo, hi) = (pane_max.min(LIST_MIN), pane_max.min(LIST_MAX));
    // A narrow pane (a quarter-screen tile) keeps the share, so the details keep the larger part.
    let least = if room < LIST_NARROW_ROOM {
        LIST_NARROW_MIN
    } else {
        LIST_DEFAULT_MIN
    };
    let default_width = (room * LIST_SHARE)
        .clamp(least, LIST_DEFAULT_MAX)
        .clamp(lo, hi);
    // The list's width: where its handle is being dragged to, else the user's saved one (the
    // panel's own state, kept across restarts), else the default.
    let panel_id = Id::new(LIST_PANEL);
    let handle_id = SplitHandle::id_in(ui, LIST_SPLIT);
    let saved = egui::containers::panel::PanelState::load(ui.ctx(), panel_id);
    let own_id = Id::new(LIST_OWN_WIDTH);
    // A width saved before this was recorded is the user's own, unless it is the old default,
    // which every list that was never resized carries; a first run is on the default.
    let own: bool = ui.ctx().data_mut(|d| {
        *d.get_persisted_mut_or_insert_with(own_id, || {
            saved.is_some_and(|s| (s.size().x - LIST_OLD_DEFAULT).abs() > 0.5)
        })
    });
    let stored = match saved {
        Some(state) if own => state.size().x,
        _ => default_width,
    };
    let mut width = split::dragged_size(ui.ctx(), handle_id, SplitAxis::Columns, false, lo..=hi)
        .unwrap_or(stored)
        .clamp(lo, hi);
    if tab.requests.selected.is_none() && nothing_listed(tab) {
        egui::CentralPanel::default()
            .frame(egui::Frame::new().fill(s.pane))
            .show(ui, |ui| {
                // The controls keep the place they have over a list.
                let strip = ui.painter().add(egui::Shape::Noop);
                let room = ui.available_rect_before_wrap();
                let inset = f32::from(half_gutter);
                let over_list = room.with_max_x(room.left() + width - inset);
                let mut over_list = ui.new_child(UiBuilder::new().max_rect(over_list));
                controls(&mut over_list, tab, kind, actions);
                let bottom = over_list.min_rect().bottom();
                ui.painter().set(
                    strip,
                    egui::epaint::RectShape::filled(
                        room.with_max_y(bottom),
                        CornerRadius::ZERO,
                        list_ground,
                    ),
                );
                paint::seam_h(ui.painter(), room.x_range(), bottom + 0.5, s.border);
                let below = room.with_min_y(bottom + 1.0).shrink2(vec2(theme::MD, 0.0));
                let mut below = ui.new_child(UiBuilder::new().max_rect(below));
                without_list(&mut below, tab, kind, actions);
            });
        return None;
    }
    let list_panel = egui::Panel::left(panel_id)
        .resizable(false)
        .show_separator_line(false)
        .exact_size(width)
        .frame(egui::Frame::new().fill(list_ground).inner_margin(Margin {
            right: half_gutter,
            ..Margin::ZERO
        }))
        .show(ui, |ui| {
            let r = ui.max_rect();
            if !deeper {
                paint::seam_v(ui.painter(), r.right() - 0.5, r.y_range(), s.border);
            }
            list(ui, tab, kind, list_ground, actions);
        });
    egui::CentralPanel::default()
        .frame(egui::Frame::new().fill(s.pane).inner_margin(Margin {
            left: half_gutter,
            ..Margin::ZERO
        }))
        .show(ui, |ui| detail(ui, tab, kind, actions));
    // Shown over both panes, so their scrolling cannot take the drag from it.
    let rect = list_panel.response.rect;
    let handle = SplitHandle::new(LIST_SPLIT, &mut width, SplitAxis::Columns)
        .range(lo..=hi)
        .default_size(default_width)
        .label("Resize the request list")
        .seam(false)
        .show(ui, rect.right(), rect.y_range());
    if handle.changed()
        && let Some(mut state) = egui::containers::panel::PanelState::load(ui.ctx(), panel_id)
    {
        state.outer_rect.max.x = state.outer_rect.min.x + width;
        ui.ctx().data_mut(|data| {
            data.insert_persisted(panel_id, state);
            // Back at the default (a double click or Home), the list follows the window again.
            data.insert_persisted(own_id, (width - default_width).abs() > f32::EPSILON);
        });
        ui.ctx().request_repaint();
    }
    Some((rect, handle.id))
}

/// Below either limit, both panes together leave too little room to read a request.
const COMPACT_WIDTH: f32 = 640.0;
const COMPACT_HEIGHT: f32 = 400.0;

/// A compact request starts with the description. Its title stays above the scroller.
/// Actions reveals the full header, including the branches and review controls.
fn compact_navigation(ui: &mut Ui, tab: &mut RepoTab, kind: ForgeKind) {
    let Some(number) = tab.requests.selected else {
        return;
    };
    let m = theme::metrics();
    let p = palette(ui.ctx());
    egui::Frame::NONE
        .inner_margin(Margin::symmetric(
            crate::ui::points_i8(theme::SM),
            crate::ui::points_i8(theme::XS),
        ))
        .show(ui, |ui| {
            ui.horizontal(|ui| {
                let mut reading = tab.requests.pane.showing_request();
                if Segmented::new(&mut reading, &[(false, "List"), (true, "Request")])
                    .label("Requests pane")
                    .id_salt("requests-compact-pane")
                    .size(Size::Sm)
                    .show(ui)
                    .changed()
                {
                    tab.requests.pane = if reading {
                        RequestPane::Request
                    } else {
                        RequestPane::List
                    };
                }
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    if reading {
                        let open = tab.requests.pane == RequestPane::Expanded;
                        if Button::new("Actions")
                            .icon(if open {
                                icon::CARET_UP
                            } else {
                                icon::CARET_DOWN
                            })
                            .size(Size::Sm)
                            .tooltip("Show or hide branches and review actions")
                            .show(ui)
                            .clicked()
                        {
                            tab.requests.pane = if open {
                                RequestPane::Request
                            } else {
                                RequestPane::Expanded
                            };
                        }
                    }
                    if reading && let Some(busy) = &tab.requests.busy {
                        ui.allocate_ui_with_layout(
                            vec2(ui.available_width(), Size::Sm.height()),
                            Layout::left_to_right(Align::Center),
                            |ui| {
                                Spinner::new().size(Size::Sm).label(busy.clone()).show(ui);
                                ui.add(
                                    egui::Label::new(
                                        RichText::new(busy).size(m.body_size).color(p.accent),
                                    )
                                    .truncate(),
                                )
                                .kit_tooltip(busy)
                                .show();
                            },
                        );
                    } else if let Some(r) = selected_summary(tab) {
                        let (glyph, tone, state) = state_style(r);
                        let title = format!("{} {}", number_text(kind, number), r.title);
                        ui.allocate_ui_with_layout(
                            vec2(ui.available_width(), Size::Sm.height()),
                            Layout::left_to_right(Align::Center),
                            |ui| {
                                commit_detail::spoken_icon(
                                    ui.label(
                                        RichText::new(glyph).size(m.icon_md).color(tone.color(p)),
                                    ),
                                    state,
                                )
                                .kit_tooltip(state)
                                .show();
                                ui.add(
                                    egui::Label::new(
                                        RichText::new(&title)
                                            .font(FontId::new(m.body_size, theme::semibold()))
                                            .color(p.text),
                                    )
                                    .truncate(),
                                )
                                .kit_tooltip(format!("{state} · {title}"))
                                .show();
                            },
                        );
                    }
                });
            });
        });
}

/// The id of the request list's panel, beside the details (its width is kept under it).
const LIST_PANEL: &str = "requests-list";
/// The salt of the handle between the request list and the details.
const LIST_SPLIT: &str = "requests-list";
/// Whether the list's saved width is one the user set (else it follows the window).
const LIST_OWN_WIDTH: &str = "requests-list-own-width";
/// The list's default share of the pane, and the narrowest and widest that default is.
const LIST_SHARE: f32 = 0.45;
const LIST_DEFAULT_MIN: f32 = 320.0;
const LIST_DEFAULT_MAX: f32 = 560.0;
/// A pane narrower than this gives the list its share alone, down to [`LIST_NARROW_MIN`].
const LIST_NARROW_ROOM: f32 = 660.0;
/// The least it gives there: its state switch and its two icons side by side.
const LIST_NARROW_MIN: f32 = 240.0;
/// The default width before the list took a share of the pane.
const LIST_OLD_DEFAULT: f32 = 380.0;
/// The most of the pane the list can be dragged to, its widest and its narrowest, and the least
/// room a small window leaves it.
const LIST_MAX_SHARE: f32 = 0.6;
const LIST_MAX: f32 = 800.0;
const LIST_MIN: f32 = 220.0;
const LIST_FLOOR: f32 = 160.0;

/// The checks' disclosure line, its glyph and what it means (V22): failed when any did, running
/// while any run, passed when all did.
fn checks_summary(failed: usize, pending: usize, total: usize) -> (&'static str, Meaning, String) {
    if failed > 0 {
        (
            icon::X_CIRCLE,
            Meaning::ChecksFailed,
            format!(
                "{} of {} checks failed",
                number_format::count_in_message(failed),
                number_format::count_in_message(total)
            ),
        )
    } else if pending > 0 {
        (
            icon::CIRCLE_DASHED,
            Meaning::ChecksRunning,
            format!(
                "{} of {} checks running",
                number_format::count_in_message(pending),
                number_format::count_in_message(total)
            ),
        )
    } else {
        (
            icon::CHECK_CIRCLE,
            Meaning::ChecksPassed,
            format!(
                "All {} checks passed",
                number_format::count_in_message(total)
            ),
        )
    }
}

fn cap(s: &str) -> String {
    let mut c = s.chars();
    c.next()
        .map(|f| format!("{}{}", f.to_uppercase(), c.as_str()))
        .unwrap_or_default()
}

/// A request's number as its host writes it: `#425` for a pull request, `!425` for a merge request.
fn number_text(kind: ForgeKind, number: u64) -> String {
    format!("{}{number}", kind_sigil(kind))
}

fn empty(
    ui: &mut Ui,
    image: art::Art,
    title: &str,
    body: &str,
    button: Option<(String, Action)>,
    actions: &mut Vec<Action>,
) {
    let mut state = EmptyState::new(title)
        .art(image)
        .icon(icon::GIT_PULL_REQUEST)
        .body(body);
    if let Some((label, _)) = &button {
        state = state.action(label.clone());
    }
    if state.show(ui).value == Some(EmptyAction::Primary)
        && let Some((_, action)) = button
    {
        actions.push(action);
    }
}

/// What the requests view says, and offers, for a repository with no GitHub or GitLab remote:
/// with no remote at all, publishing it; otherwise, adding a GitHub or GitLab remote.
fn no_forge(local: bool) -> (&'static str, (String, Action)) {
    // The empty state shows two lines of body text: keep each sentence inside them.
    if local {
        (
            "Publish it to GitHub or GitLab to work with its pull and merge requests here.",
            ("Publish…".to_owned(), Action::Publish),
        )
    } else {
        (
            "Add a GitHub or GitLab remote to see its pull and merge requests here.",
            ("Add remote…".to_owned(), Action::AddRemoteDialog),
        )
    }
}

/// A request's state: its glyph, meaning and word.
fn state_style(r: &RequestSummary) -> (&'static str, Meaning, &'static str) {
    match (r.state, r.draft) {
        (RequestState::Open, true) => (icon::PENCIL_SIMPLE_LINE, Meaning::RequestDraft, "Draft"),
        (RequestState::Open, false) => (icon::GIT_PULL_REQUEST, Meaning::RequestOpen, "Open"),
        (RequestState::Merged, _) => (icon::GIT_MERGE, Meaning::RequestMerged, "Merged"),
        (RequestState::Closed, _) => (icon::GIT_PULL_REQUEST, Meaning::RequestClosed, "Closed"),
    }
}

// ------------------------------------------------------------------------------------- signals

/// Where a request's checks stand.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Ci {
    Passing {
        total: usize,
    },
    Failing {
        failed: usize,
        total: usize,
    },
    Running {
        pending: usize,
        total: usize,
    },
    /// The provider's combined state from the list's rollup, which carries no counts: success,
    /// failure or pending (a neutral state says nothing and shows nothing).
    Overall(CheckState),
}

/// The standing of a request's reviews.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Verdict {
    Approved,
    ChangesRequested,
    Commented,
    /// The branch rules want a review nobody has given yet (GitHub, from the list's rollup).
    Required,
}

/// What a reviewer scans a list for: the checks and the reviews of a request. With a token the
/// list comes with them (the rollup, [`RequestSummary::rollup`]); otherwise a row has them once
/// the request's details have been loaded in this session (they stay until the app closes).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Signals {
    ci: Option<Ci>,
    review: Option<Verdict>,
}

impl Signals {
    fn of_rollup(r: Rollup) -> Self {
        Self {
            ci: r
                .checks
                .filter(|&s| s != CheckState::Neutral)
                .map(Ci::Overall),
            review: r.review.map(|d| match d {
                ReviewDecision::Approved => Verdict::Approved,
                ReviewDecision::ChangesRequested => Verdict::ChangesRequested,
                ReviewDecision::Required => Verdict::Required,
            }),
        }
    }

    fn of(d: &RequestDetails) -> Self {
        let total = d.checks.len();
        let count = |state| d.checks.iter().filter(|c| c.state == state).count();
        let (failed, pending) = (count(CheckState::Failure), count(CheckState::Pending));
        let ci = if d.incomplete.checks {
            None
        } else if failed > 0 {
            Some(Ci::Failing { failed, total })
        } else if pending > 0 {
            Some(Ci::Running { pending, total })
        } else {
            (total > 0).then_some(Ci::Passing { total })
        };
        let said = |verdict: &str| d.reviews.iter().any(|r| r.state == verdict);
        let review = if d.incomplete.reviews {
            None
        } else if said(CHANGES_REQUESTED) {
            Some(Verdict::ChangesRequested)
        } else if said("Approved") {
            Some(Verdict::Approved)
        } else {
            (!d.reviews.is_empty()).then_some(Verdict::Commented)
        };
        Self { ci, review }
    }

    /// Where the checks and the review stand, for the list's filters.
    fn standing(self) -> Standing {
        Standing {
            checks: match self.ci {
                Some(Ci::Passing { .. } | Ci::Overall(CheckState::Success)) => {
                    Some(ChecksChoice::Passed)
                }
                Some(Ci::Failing { .. } | Ci::Overall(CheckState::Failure)) => {
                    Some(ChecksChoice::Failed)
                }
                Some(Ci::Running { .. } | Ci::Overall(CheckState::Pending)) => {
                    Some(ChecksChoice::Running)
                }
                Some(Ci::Overall(CheckState::Neutral)) | None => None,
            },
            review: match self.review {
                Some(Verdict::Approved) => Some(ReviewChoice::Approved),
                Some(Verdict::ChangesRequested) => Some(ReviewChoice::ChangesRequested),
                Some(Verdict::Required) => Some(ReviewChoice::Required),
                Some(Verdict::Commented) | None => None,
            },
        }
    }

    /// The glyphs of the row, in order, with their meaning and what they say.
    fn glyphs(self) -> Vec<(&'static str, Meaning, String)> {
        let mut out = Vec::new();
        match self.ci {
            Some(Ci::Passing { total }) => out.push((
                icon::CHECK_CIRCLE,
                Meaning::ChecksPassed,
                format!(
                    "All {} checks passed",
                    number_format::count_in_message(total)
                ),
            )),
            Some(Ci::Failing { failed, total }) => out.push((
                icon::X_CIRCLE,
                Meaning::ChecksFailed,
                format!(
                    "{} of {} checks failed",
                    number_format::count_in_message(failed),
                    number_format::count_in_message(total)
                ),
            )),
            Some(Ci::Running { pending, total }) => out.push((
                icon::CIRCLE_DASHED,
                Meaning::ChecksRunning,
                format!(
                    "{} of {} checks running",
                    number_format::count_in_message(pending),
                    number_format::count_in_message(total)
                ),
            )),
            Some(Ci::Overall(CheckState::Success)) => {
                out.push((
                    icon::CHECK_CIRCLE,
                    Meaning::ChecksPassed,
                    "Checks passed".to_owned(),
                ));
            }
            Some(Ci::Overall(CheckState::Failure)) => {
                out.push((
                    icon::X_CIRCLE,
                    Meaning::ChecksFailed,
                    "Checks failed".to_owned(),
                ));
            }
            Some(Ci::Overall(CheckState::Pending)) => {
                out.push((
                    icon::CIRCLE_DASHED,
                    Meaning::ChecksRunning,
                    "Checks running".to_owned(),
                ));
            }
            Some(Ci::Overall(CheckState::Neutral)) | None => {}
        }
        match self.review {
            Some(Verdict::Approved) => {
                out.push((
                    icon::THUMBS_UP,
                    Meaning::ReviewApproved,
                    "Approved".to_owned(),
                ));
            }
            Some(Verdict::ChangesRequested) => out.push((
                icon::NOTE_PENCIL,
                Meaning::ReviewChangesRequested,
                CHANGES_REQUESTED.to_owned(),
            )),
            Some(Verdict::Commented) => {
                out.push((
                    icon::CHAT_CIRCLE,
                    Meaning::ReviewCommented,
                    "Reviewed".to_owned(),
                ));
            }
            Some(Verdict::Required) => out.push((
                icon::USER_CIRCLE_DASHED,
                Meaning::ReviewRequired,
                "Review required".to_owned(),
            )),
            None => {}
        }
        out
    }
}

/// A reviewer's verdict that asks for changes, as the hosting crate words it.
const CHANGES_REQUESTED: &str = "Changes requested";

fn signals_id(tab: &RepoTab, number: u64) -> Id {
    Id::new(("request-signals", tab.path.as_path(), number))
}

/// Keeps the checks and reviews of `d` for the list rows (see [`Signals`]).
pub(crate) fn remember_signals(ctx: &egui::Context, tab: &RepoTab, d: &RequestDetails) {
    let signals = Signals::of(d);
    ctx.data_mut(|data| data.insert_temp(signals_id(tab, d.summary.number), signals));
}

fn known_signals(ctx: &egui::Context, tab: &RepoTab, number: u64) -> Option<Signals> {
    ctx.data(|data| data.get_temp(signals_id(tab, number)))
}

/// What row `r` shows: the rollup the list came with, part by part, and where it says nothing
/// (no token, or a part it does not know), what the request's details said when they were last
/// opened. The rollup is as fresh as the list, and the details can lack a part the token may not
/// read (check runs, for one), so the list's word stands.
fn row_signals(ctx: &egui::Context, tab: &RepoTab, r: &RequestSummary) -> Option<Signals> {
    let remembered = known_signals(ctx, tab, r.number);
    let Some(listed) = r.rollup.map(Signals::of_rollup) else {
        return remembered;
    };
    Some(Signals {
        ci: listed.ci.or_else(|| remembered.and_then(|s| s.ci)),
        review: listed.review.or_else(|| remembered.and_then(|s| s.review)),
    })
}

/// Where row `r`'s checks and review stand as the row shows them, for the filters and for the
/// request a list opens on.
pub(crate) fn row_standing(ctx: &egui::Context, tab: &RepoTab, r: &RequestSummary) -> Standing {
    row_signals(ctx, tab, r)
        .map(Signals::standing)
        .unwrap_or_default()
}

// ------------------------------------------------------------------------------------- the list

/// The id of the filter field, which the filter command focuses.
const FILTER_FIELD: &str = "request-filter";
/// The popover with the filters other than the text.
const FILTERS_POPUP: &str = "request-filters";
/// Its width.
const FILTERS_WIDTH: f32 = 280.0;
/// The filter field's narrowest, beside the two buttons.
const FILTER_FIELD_MIN: f32 = 96.0;
/// How many lines a row's title wraps to before it is cut.
const TITLE_ROWS: usize = 2;
/// How many lines of the description a row shows.
const DESCRIPTION_ROWS: usize = 2;
/// How much of the description a screen reader hears; the rest is in the details.
const DESCRIPTION_SPOKEN: usize = 200;

fn list(
    ui: &mut Ui,
    tab: &mut RepoTab,
    kind: ForgeKind,
    ground: Color32,
    actions: &mut Vec<Action>,
) {
    let s = theme::surfaces(ui.ctx());
    controls(ui, tab, kind, actions);
    if tab.requests.pane == RequestPane::List {
        // Empty states and short result lists need room even below a tall refresh warning.
        ui.set_min_height(theme::metrics().control_sm * 3.0);
    }
    let r = ui.available_rect_before_wrap();
    paint::seam_h(ui.painter(), r.x_range(), r.min.y + 0.5, s.border);

    match tab.requests.list.clone() {
        None => placeholder_rows(ui, tab.request_density, kind),
        Some(Ok(items)) if items.is_empty() && !tab.requests.query.is_empty() => {
            let clicked = EmptyState::filtered("No requests match these filters")
                .compact(true)
                .id_salt("request-list-searched")
                .show(ui)
                .value;
            if clicked == Some(EmptyAction::Primary) {
                tab.request_view.clear_filters();
                tab.request_view_changed();
                remember_view(tab, actions);
            }
        }
        Some(Ok(items)) if !items.is_empty() => rows(ui, tab, kind, &items, ground, actions),
        Some(_) => without_list(ui, tab, kind, actions),
    }
    // An empty list has no selected row. Never take the caret later as the user types.
    tab.requests.focus_selected = false;
}

/// Whether there is no list to show beside a request: it did not load, or the host has nothing.
fn nothing_listed(tab: &RepoTab) -> bool {
    match &tab.requests.list {
        None => false,
        Some(Err(_)) => true,
        Some(Ok(items)) => items.is_empty() && tab.requests.query.is_empty(),
    }
}

/// What stands over the list: which requests, how they show, their filter, and a reload that
/// failed.
fn controls(ui: &mut Ui, tab: &mut RepoTab, kind: ForgeKind, actions: &mut Vec<Action>) {
    if let Some(wait) = tab.run_search_if_due() {
        ui.ctx().request_repaint_after(wait);
    }
    egui::Frame::new()
        .inner_margin(Margin::same(crate::ui::points_i8(theme::SM)))
        .show(ui, |ui| {
            ui.horizontal_wrapped(|ui| {
                let options = StateFilter::ALL.map(|f| (f, f.label()));
                if Segmented::new(&mut tab.requests.filter, &options)
                    .label("Show requests")
                    .size(Size::Sm)
                    .show(ui)
                    .changed()
                {
                    tab.requests.list = None;
                    tab.load_requests();
                }
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    if tab.requests.loading {
                        // In the button's own box, so nothing beside it moves.
                        let side = icon_button_side(Size::Sm);
                        ui.allocate_ui_with_layout(
                            egui::Vec2::splat(side),
                            Layout::centered_and_justified(egui::Direction::LeftToRight),
                            |ui| {
                                Spinner::new()
                                    .size(Size::Sm)
                                    .label(format!("{}s", kind.request_noun()))
                                    .show(ui);
                            },
                        );
                    } else if IconButton::new(icon::ARROWS_CLOCKWISE, "Reload")
                        .size(Size::Sm)
                        .show(ui)
                        .clicked()
                    {
                        tab.load_requests();
                    }
                    let dense = tab.request_density == RequestDensity::Dense;
                    if IconButton::new(
                        icon::LIST_DASHES,
                        if dense {
                            "Show comfortable items"
                        } else {
                            "Show dense items"
                        },
                    )
                    .size(Size::Sm)
                    .active(dense)
                    .id_salt("request-density-button")
                    .show(ui)
                    .clicked()
                    {
                        actions.push(Action::SetRequestDensity(tab.request_density.other()));
                    }
                    let current = tab
                        .snap
                        .as_ref()
                        .and_then(|s| s.current_branch())
                        .filter(|b| b.upstream.is_some())
                        .map(|b| b.name.clone());
                    if let Some(branch) = current
                        && !tab.is_default_branch(&branch)
                        && Button::new(format!("New {}", kind.request_abbrev()))
                            .icon(icon::PLUS)
                            .size(Size::Sm)
                            .tooltip(format!("Create a {} for {branch}", kind.request_noun()))
                            .show(ui)
                            .clicked()
                    {
                        actions.push(Action::CreateRequest { source: branch });
                    }
                });
            });
            // A search that found nothing keeps its field, so it can be changed, and a list on its
            // way has it from the start, so its rows arrive where the placeholders stand.
            let items = match &tab.requests.list {
                None => Some(Arc::from([])),
                Some(Ok(items)) if !items.is_empty() || !tab.requests.query.is_empty() => {
                    Some(Arc::clone(items))
                }
                Some(_) => None,
            };
            if let Some(items) = items {
                ui.add_space(theme::XS);
                filter_bar(ui, tab, &items, actions);
            } else {
                // No field to take the caret: the request must not wait for a later list's.
                tab.requests.focus_filter = false;
            }
            if matches!(tab.requests.list, Some(Ok(_))) {
                refresh_failed(ui, tab);
            }
        });
}

/// Why the rows below are not the newest, when the reload that was asked for failed.
fn refresh_failed(ui: &mut Ui, tab: &mut RepoTab) {
    let Some(error) = &tab.requests.refresh_error else {
        return;
    };
    let mut text = format!("{}.", error.trim_end_matches('.'));
    if let Some(loaded) = tab.requests.loaded_at {
        let now = jiff::Timestamp::now().as_second();
        let age = i64::try_from(loaded.elapsed().as_secs()).unwrap_or(i64::MAX);
        let when = widgets::relative_time(now.saturating_sub(age), now);
        text = format!("{text} This list was loaded {when}.");
    }
    ui.add_space(theme::SM);
    let retry = Callout::new(Tone::Warning, text)
        .title("Could not refresh")
        .action(
            NoticeAction::new("Retry")
                .enabled(!tab.requests.loading)
                .disabled_reason("Loading…"),
        )
        .id_salt("requests-refresh-failed")
        .show_actions(ui)
        .value;
    if retry.is_some() {
        tab.retry_requests();
    }
}

/// The title and description the placeholder rows are laid out for, in turn.
const PLACEHOLDERS: [(&str, &str); 3] = [
    (
        "A request with a title about this long",
        "And one line that says what the change does.",
    ),
    ("A shorter request title", "What it does, in fewer words."),
    (
        "One more request, titled like so",
        "A sentence about it that runs a little further on.",
    ),
];
/// How thick a placeholder bar is, as a share of the line of text it stands for.
const PLACEHOLDER_BAR: f32 = 0.5;

/// Rows laid out like the real ones, each line of their text a still bar, while the first list is
/// on its way: nothing moves when it arrives. They wait `LOADING_DELAY`, so a quick load never
/// flashes them.
fn placeholder_rows(ui: &mut Ui, density: RequestDensity, kind: ForgeKind) {
    let m = theme::metrics();
    let p = palette(ui.ctx());
    egui::Frame::new()
        .inner_margin(Margin::symmetric(
            crate::ui::points_i8(m.sidebar_pad),
            crate::ui::points_i8(theme::XS),
        ))
        .show(ui, |ui| {
            let room = ui.available_rect_before_wrap();
            let response = ui.allocate_rect(room, Sense::hover());
            response.widget_info(|| {
                egui::WidgetInfo::labeled(egui::WidgetType::ProgressIndicator, true, "Loading")
            });
            if !loading_is_noticed(ui.ctx(), response.id) {
                return;
            }
            let color = Skeleton::fill_at(p, None);
            let content = room.width() - 2.0 * row::PAD;
            let now = jiff::Timestamp::now().as_second();
            let mut top = room.top();
            for (title, description) in PLACEHOLDERS.into_iter().cycle().take(LOADING_ROWS) {
                let request = RequestSummary {
                    number: 100,
                    title: title.to_owned(),
                    author: "someone".to_owned(),
                    state: RequestState::Open,
                    draft: false,
                    source_branch: String::new(),
                    target_branch: String::new(),
                    from_fork: false,
                    created_at: now,
                    updated_at: now,
                    web_url: String::new(),
                    labels: Vec::new(),
                    description: description.to_owned(),
                    comment_count: None,
                    rollup: None,
                };
                let layout = RowLayout::new(ui.painter(), &request, kind, 1, content, now, density);
                let left = room.left() + row::PAD + m.icon_md + theme::SM;
                let mut y = top + (layout.height - layout.text_height) / 2.0;
                let texts = [
                    Some(&layout.title),
                    layout.meta.as_ref(),
                    layout.description.as_ref(),
                ];
                for text in texts.into_iter().flatten() {
                    for line in &text.rows {
                        let line = line.rect().translate(vec2(left, y));
                        let bar =
                            line.shrink2(vec2(0.0, line.height() * (1.0 - PLACEHOLDER_BAR) / 2.0));
                        ui.painter()
                            .rect_filled(bar, CornerRadius::same(m.radius_sm), color);
                    }
                    y += text.size().y + theme::XS;
                }
                top += layout.height;
            }
        });
}

/// Whether what `id` stands for has loaded for `LOADING_DELAY` without a break (at once with
/// reduced motion): a wait worth showing.
fn loading_is_noticed(ctx: &egui::Context, id: Id) -> bool {
    let now = ctx.input(|i| i.time);
    let pass = ctx.cumulative_pass_nr();
    let since = ctx.data_mut(|d| {
        let (since, last) = d.get_temp_mut_or_insert_with(id.with("loading-since"), || (now, pass));
        if *last + 1 < pass {
            *since = now;
        }
        *last = pass;
        *since
    });
    let left = motion::time(motion::LOADING_DELAY) - crate::ui::to_f32(now - since);
    if left > 0.0 {
        ctx.request_repaint_after(std::time::Duration::from_secs_f32(left));
    }
    left <= 0.0
}

/// The filter field, the filters' popover and the sort menu, and what the filters have left.
fn filter_bar(ui: &mut Ui, tab: &mut RepoTab, items: &[RequestSummary], actions: &mut Vec<Action>) {
    let m = theme::metrics();
    let p = palette(ui.ctx());
    let before = tab.request_view.clone();
    let mut view = before.clone();
    ui.horizontal(|ui| {
        let spacing = ui.spacing().item_spacing.x;
        let buttons = 2.0 * (icon_button_side(Size::Sm) + spacing);
        let field = SearchField::new(&mut view.text)
            .placeholder(format!("Filter {}s…", tab_noun(tab)))
            .name(format!("Filter {}s", tab_noun(tab)))
            .shortcut(Command::Filter)
            .width((ui.available_width() - buttons).max(FILTER_FIELD_MIN))
            .id_salt(FILTER_FIELD)
            .show(ui);
        if tab.requests.focus_filter {
            field.request_focus();
            if tab.requests.pane == RequestPane::List {
                field.scroll_to_me(Some(Align::Center));
            }
            tab.requests.focus_filter = false;
        }
        let narrowing = view.menu_filters();
        let name = if narrowing == 0 {
            "Filter by draft, checks, review or author".to_owned()
        } else {
            format!("Filters: {narrowing} on")
        };
        let anchor = IconButton::new(icon::FUNNEL, name)
            .size(Size::Sm)
            .active(narrowing > 0)
            .id_salt("request-filters-button")
            .show(ui);
        // The open state is kept here, not in egui's one popup slot: a choice's own list opens
        // in that slot and would close the popover under it.
        let open_id = Id::new((FILTERS_POPUP, "open"));
        let mut open = ui.data(|d| d.get_temp::<bool>(open_id)).unwrap_or(false);
        if anchor.clicked() {
            open = !open;
        }
        let authors = if open {
            request_view::authors(items)
        } else {
            Vec::new()
        };
        let list_was_open = egui::Popup::is_any_open(ui.ctx());
        let was_open = open;
        Popover::new(FILTERS_POPUP, &anchor)
            .width(FILTERS_WIDTH)
            .open(&mut open)
            .show(|ui| filter_choices(ui, &mut view, &authors));
        // A click on an option of a choice's list is outside the popover for egui, and so is the
        // Esc that closes the list: the list takes it, and the popover stays for the next filter.
        if was_open && !open && list_was_open {
            open = true;
        }
        ui.data_mut(|d| d.insert_temp(open_id, open));
        let sort = IconButton::new(
            icon::ARROWS_DOWN_UP,
            format!("Sort {}s: {}", tab_noun(tab), view.sort.label()),
        )
        .size(Size::Sm)
        .active(view.sort != RequestSort::default())
        .id_salt("request-sort-button")
        .show(ui);
        let _ = kit::menu::menu(&sort, |menu| {
            menu.heading("Sort by");
            for choice in RequestSort::ALL {
                if menu
                    .item("", choice.label())
                    .checked(view.sort == choice)
                    .show(menu.ui)
                    .clicked()
                {
                    view.sort = choice;
                }
            }
        });
    });
    let shown = tab.requests.shown.as_ref().map(Vec::len);
    // With nothing left the empty state below carries the same way out.
    if view.filters() > 0
        && let Some(shown) = shown.filter(|&n| n > 0 && !items.is_empty())
    {
        ui.add_space(theme::XS);
        ui.horizontal(|ui| {
            let shown = number_format::count(ui, shown);
            let loaded = number_format::count(ui, items.len());
            ui.label(
                RichText::new(if tab.requests.query.is_empty() {
                    format!("{shown} of {loaded} shown")
                } else {
                    format!("{shown} of {loaded} found")
                })
                .size(m.meta_size)
                .color(p.text_faint),
            );
            if LinkButton::new("Clear filters").show(ui).clicked() {
                view.clear_filters();
            }
        });
    }
    if view != before {
        tab.request_view = view;
        tab.request_view_changed();
        remember_view(tab, actions);
    }
}

/// "pull request" or "merge request", for the filter's words.
fn tab_noun(tab: &RepoTab) -> &'static str {
    tab.forge()
        .map_or("request", |(_, forge)| forge.kind.request_noun())
}

/// Queues the request view for the repository's saved settings.
fn remember_view(tab: &RepoTab, actions: &mut Vec<Action>) {
    if tab.sidebar_key().is_some() {
        actions.push(Action::RememberRequestView {
            path: tab.path.clone(),
            forge: tab.forge().map(|(_, forge)| forge.clone()),
            pinned: tab.hosting_remote_is_pinned(),
            view: tab.request_view.clone(),
        });
    }
}

/// The popover's choices: draft, checks, review and author, each from a list, and the way out.
fn filter_choices(ui: &mut Ui, view: &mut RequestView, authors: &[String]) {
    let m = theme::metrics();
    let p = palette(ui.ctx());
    ui.spacing_mut().item_spacing.y = theme::SM;
    ui.label(
        RichText::new("Filters")
            .font(FontId::new(m.body_size, theme::semibold()))
            .color(p.text),
    );
    let width = ui.available_width();
    let any = "Any";
    let drafts = [
        (None, any),
        (Some(DraftChoice::Drafts), DraftChoice::Drafts.label()),
        (Some(DraftChoice::Ready), DraftChoice::Ready.label()),
    ];
    Select::new(&mut view.draft, &drafts)
        .label("Draft")
        .size(Size::Md)
        .width(width)
        .id_salt("request-filter-draft")
        .show(ui);
    let checks = [
        (None, any),
        (Some(ChecksChoice::Passed), ChecksChoice::Passed.label()),
        (Some(ChecksChoice::Failed), ChecksChoice::Failed.label()),
        (Some(ChecksChoice::Running), ChecksChoice::Running.label()),
    ];
    Select::new(&mut view.checks, &checks)
        .label("Checks")
        .size(Size::Md)
        .width(width)
        .id_salt("request-filter-checks")
        .show(ui);
    let reviews = [
        (None, any),
        (Some(ReviewChoice::Approved), ReviewChoice::Approved.label()),
        (
            Some(ReviewChoice::ChangesRequested),
            ReviewChoice::ChangesRequested.label(),
        ),
        (Some(ReviewChoice::Required), ReviewChoice::Required.label()),
    ];
    Select::new(&mut view.review, &reviews)
        .label("Review")
        .size(Size::Md)
        .width(width)
        .id_salt("request-filter-review")
        .show(ui);
    // A chosen author who is no longer in the list (it was reloaded) stays choosable.
    let mut names = authors.to_vec();
    if let Some(chosen) = &view.author
        && !names.iter().any(|n| n.eq_ignore_ascii_case(chosen))
    {
        names.push(chosen.clone());
    }
    let people: Vec<(Option<String>, &str)> = std::iter::once((None, "Anyone"))
        .chain(names.iter().map(|n| (Some(n.clone()), n.as_str())))
        .collect();
    Select::new(&mut view.author, &people)
        .label("Author")
        .size(Size::Md)
        .width(width)
        .id_salt("request-filter-author")
        .show(ui);
    if view.menu_filters() > 0
        && Button::new("Clear filters")
            .ghost()
            .id_salt("request-filters-clear")
            .show(ui)
            .clicked()
    {
        let (text, sort) = (std::mem::take(&mut view.text), view.sort);
        view.clear_filters();
        view.text = text;
        view.sort = sort;
    }
}

/// Keep the visible thumb out of the pane splitter's hit area without taking room from its lane.
fn request_list_scroll() -> egui::style::ScrollStyle {
    let mut scroll = theme::solid_scroll();
    let gap = split::HIT / 2.0 + theme::XS;
    scroll.bar_outer_margin += gap;
    scroll.floating_allocated_width += gap;
    scroll
}

/// The rows of the list: the requests that pass the view's filters, in its order, each as tall
/// as its text needs.
fn rows(
    ui: &mut Ui,
    tab: &mut RepoTab,
    kind: ForgeKind,
    items: &Arc<[RequestSummary]>,
    ground: Color32,
    actions: &mut Vec<Action>,
) {
    let m = theme::metrics();
    let ctx = ui.ctx().clone();
    let order = tab
        .local_request_view()
        .visible(items, |r| row_standing(&ctx, tab, r));
    let numbers: Vec<u64> = order.iter().map(|&i| items[i].number).collect();
    if tab.requests.shown.as_ref() != Some(&numbers) {
        tab.requests.shown = Some(numbers);
    }
    if order.is_empty() {
        let clicked =
            EmptyState::filtered(format!("No {}s match these filters", kind.request_noun()))
                .compact(true)
                .id_salt("request-list-filtered")
                .show(ui)
                .value;
        if clicked == Some(EmptyAction::Primary) {
            tab.request_view.clear_filters();
            tab.request_view_changed();
            remember_view(tab, actions);
        }
        return;
    }
    let now = jiff::Timestamp::now().as_second();
    let selected = tab.requests.selected;
    let selected_at = selected.and_then(|n| order.iter().position(|&i| items[i].number == n));
    let roving = Roving::new(&ctx, ("request-rows", &tab.path), order.len(), selected_at);
    let moved = scroll_target(&ctx, tab, selected);
    let scroll_to = if tab.requests.focus_selected
        && !ctx.text_edit_focused()
        && let Some(at) = selected_at
    {
        roving.focus(&ctx, at);
        Some(at)
    } else {
        moved
    };
    let compact = tab.requests.pane == RequestPane::List;
    let mut draw = |ui: &mut Ui| {
        egui::Frame::new()
            .inner_margin(Margin {
                left: crate::ui::points_i8(m.sidebar_pad),
                right: crate::ui::points_i8(m.sidebar_pad),
                top: crate::ui::points_i8(theme::XS),
                // The last row scrolls clear of the edge (design.md, Scroll edges).
                bottom: crate::ui::points_i8(theme::SM),
            })
            .show(ui, |ui| {
                ui.spacing_mut().item_spacing.y = 0.0;
                a11y::group(ui, egui::accesskit::Role::List, "Requests");
                let content = ui.available_width() - 2.0 * row::PAD;
                let laid: Vec<RowLayout> = order
                    .iter()
                    .map(|&i| {
                        let r = &items[i];
                        let glyphs = row_signals(&ctx, tab, r).map_or(1, |s| s.glyphs().len());
                        RowLayout::new(
                            ui.painter(),
                            r,
                            kind,
                            glyphs,
                            content,
                            now,
                            tab.request_density,
                        )
                    })
                    .collect();
                let heights: Vec<f32> = laid.iter().map(|l| l.height).collect();
                let top = ui.cursor().min.y;
                if let Some(at) = scroll_to.filter(|&at| at < heights.len()) {
                    let (y, h) = (heights[..at].iter().sum::<f32>(), heights[at]);
                    let width = ui.available_width();
                    ui.scroll_to_rect(
                        Rect::from_min_size(pos2(0.0, top + y), vec2(width, h)),
                        None,
                    );
                }
                let span = visible_span(&heights, top, ui.clip_rect().y_range());
                let width = ui.available_width();
                if span.before > 0.0 {
                    ui.allocate_space(vec2(width, span.before));
                }
                for at in span.range.clone() {
                    let r = &items[order[at]];
                    let is_selected = selected == Some(r.number);
                    if is_selected {
                        roving.follow(&ctx, at);
                    }
                    let signals = row_signals(&ctx, tab, r);
                    let response = row(
                        ui,
                        r,
                        RowDraw {
                            kind,
                            layout: &laid[at],
                            signals,
                            selected: is_selected,
                            ground,
                            index: at,
                            list: roving,
                            now,
                        },
                    );
                    if response.clicked() {
                        tab.select_request(r.number);
                        if compact {
                            roving.cancel_focus(&ctx);
                            tab.requests.pane = RequestPane::Request;
                        }
                    }
                }
                if span.after > 0.0 {
                    ui.allocate_space(vec2(width, span.after));
                }
                if tab.requests.more {
                    // The next page is asked for once the end is half a view away.
                    let near_end = span.after <= ui.clip_rect().height() * 0.5;
                    if near_end && wants_more(tab) {
                        actions.push(Action::LoadMoreRequests);
                    }
                    if !tab.requests.more_failed {
                        ui.add_space(theme::SM);
                        ui.vertical_centered(|ui| {
                            Spinner::new()
                                .size(Size::Sm)
                                .label(format!("more {}s", kind.request_noun()))
                                .show(ui);
                        });
                        ui.add_space(theme::SM);
                    }
                }
            });
    };
    if compact {
        draw(ui);
    } else {
        // The bar has a lane of its own so it never covers a status glyph or a label chip.
        let out = ui
            .scope(|ui| {
                ui.spacing_mut().scroll = request_list_scroll();
                egui::ScrollArea::vertical()
                    .auto_shrink([false, false])
                    .id_salt("requests-rows")
                    .show(ui, draw)
            })
            .inner;
        paint::scroll_fade(ui, &out, ground);
    }
    // An arrow on a focused row moves the selection; focus follows it next frame.
    if let Some((from, to)) = roving.moved(&ctx) {
        let delta = if to >= from {
            isize::try_from(to - from).unwrap_or(isize::MAX)
        } else {
            -isize::try_from(from - to).unwrap_or(isize::MAX)
        };
        tab.move_request(delta);
    }
}

/// Whether reaching the end of the list should ask for the next page: not while one is on its
/// way, and not after a failure (the next load of the first page clears it).
fn wants_more(tab: &RepoTab) -> bool {
    let r = &tab.requests;
    r.more && !r.loading_more && !r.more_failed
}

/// The row to scroll into view because the selection moved since the last frame (a key or a
/// reload, not a click on a row that is already in view); remembers the selection.
fn scroll_target(ctx: &egui::Context, tab: &RepoTab, selected: Option<u64>) -> Option<usize> {
    let id = Id::new(("request-scrolled-to", tab.path.as_path()));
    let last: Option<Option<u64>> = ctx.data(|d| d.get_temp(id));
    ctx.data_mut(|d| d.insert_temp(id, selected));
    let (Some(old), Some(new)) = (last, selected) else {
        return None;
    };
    if old == Some(new) {
        return None;
    }
    tab.requests
        .shown
        .as_ref()
        .and_then(|shown| shown.iter().position(|&n| n == new))
}

/// How many placeholder rows a loading list shows.
const LOADING_ROWS: usize = 7;

/// Which rows of a list of `heights` (no spacing, its top at `top`) intersect `y`, and the room
/// of the rows before and after them.
#[derive(Debug, PartialEq)]
struct Span {
    range: std::ops::Range<usize>,
    before: f32,
    after: f32,
}

fn visible_span(heights: &[f32], top: f32, y: egui::Rangef) -> Span {
    let (mut first, mut before) = (0, 0.0);
    while first < heights.len() && top + before + heights[first] <= y.min {
        before += heights[first];
        first += 1;
    }
    let (mut end, mut at) = (first, top + before);
    while end < heights.len() && at < y.max {
        at += heights[end];
        end += 1;
    }
    Span {
        range: first..end,
        before,
        after: heights[end..].iter().sum(),
    }
}

/// The least of a dense row's text width (after the checks and review glyphs) the number and title
/// keep; the label chips take what is left above it.
const DENSE_TITLE_SHARE: f32 = 0.7;

/// The least a dense row gives the number and title, in body-size ems (about 24 characters), when
/// the line is wide enough for it.
const DENSE_TITLE_EMS: f32 = 12.0;

/// A request's text laid out for the width its row has. Comfortable: the number and title (up to
/// [`TITLE_ROWS`] lines), the author and age with the labels at the right, and the description
/// (up to [`DESCRIPTION_ROWS`]). Dense: the number and title on one line with the labels at the
/// right of it. Also the height they make.
struct RowLayout {
    title: Arc<Galley>,
    /// The author and age; none in a dense row (the tooltip has them).
    meta: Option<Arc<Galley>>,
    description: Option<Arc<Galley>>,
    labels: LabelChips,
    /// A positive comment count, when the row has room beside its title.
    comments: Option<Arc<Galley>>,
    /// Width kept at the right end of the title line for comments, checks and reviews.
    signals: f32,
    /// The text's height, blocks and the gaps between them.
    text_height: f32,
    /// The row's height: the text's with its padding, never less than a row of the kind.
    height: f32,
    density: RequestDensity,
}

impl RowLayout {
    /// `glyphs` is how many checks and review glyphs the row has at the right of its title;
    /// `content` the row's width inside its padding.
    fn new(
        painter: &Painter,
        r: &RequestSummary,
        kind: ForgeKind,
        glyphs: usize,
        content: f32,
        now: i64,
        density: RequestDensity,
    ) -> Self {
        let p = palette(painter.ctx());
        let m = theme::metrics();
        let text_width = (content - m.icon_md - theme::SM).max(0.0);
        let signals = if glyphs == 0 {
            0.0
        } else {
            crate::ui::count_f32(glyphs) * (m.icon_md + theme::XS) + theme::XS
        };
        let small = FontId::proportional(m.small_size);
        let dense = density == RequestDensity::Dense;
        let after_checks = (text_width - signals).max(0.0);
        let title_least = (after_checks * DENSE_TITLE_SHARE)
            .max(DENSE_TITLE_EMS * m.body_size)
            .min(after_checks);
        let comments = positive_comment_count(r)
            .map(|count| {
                let count = usize::try_from(count).unwrap_or(usize::MAX);
                let count = number_format::count_in(painter.ctx(), count);
                painter.layout_no_wrap(
                    format!("{} {count}", icon::CHATS),
                    small.clone(),
                    p.text_dim,
                )
            })
            .filter(|galley| after_checks - comment_badge_width(galley) >= title_least);
        let signals = signals + comments.as_ref().map_or(0.0, |g| comment_badge_width(g));
        let after_signals = (text_width - signals).max(0.0);
        // A dense row shares its line between the title and the labels, and the title is the
        // row's content: it keeps at least `DENSE_TITLE_SHARE` of the line and `DENSE_TITLE_EMS`
        // of text, and the labels yield first (fewer chips, then a count, then none).
        let (labels, title_width) = if dense {
            let room = (after_signals - title_least - theme::MD).max(0.0);
            let labels = LabelChips::fit(painter, &r.labels, &small, room);
            let gap = if labels.used > 0.0 { theme::MD } else { 0.0 };
            let title_width = (after_signals - labels.used - gap).max(0.0);
            (labels, title_width)
        } else {
            (LabelChips::default(), after_signals)
        };
        let font = FontId::new(m.body_size, theme::medium());
        let mut job = LayoutJob::default();
        job.wrap.max_width = title_width;
        job.wrap.max_rows = if dense { 1 } else { TITLE_ROWS };
        for (text, color) in [
            (number_text(kind, r.number), p.accent),
            (format!(" {}", r.title), Color32::PLACEHOLDER),
        ] {
            job.append(
                &text,
                0.0,
                egui::TextFormat {
                    font_id: font.clone(),
                    color,
                    ..Default::default()
                },
            );
        }
        let title = widgets::layout_tidy(painter, job);
        if dense {
            let text_height = title.size().y;
            return Self {
                title,
                meta: None,
                description: None,
                labels,
                comments,
                signals,
                text_height,
                height: (text_height + 2.0 * theme::XS).max(RowKind::List.height()),
                density,
            };
        }
        let mut meta_job = LayoutJob::default();
        meta_job.wrap.max_width = text_width;
        meta_job.wrap.max_rows = 1;
        meta_job.wrap.break_anywhere = true;
        for (text, color) in [
            (r.author.clone(), p.text_dim),
            ("  ·  ".to_owned(), p.text_faint),
            (widgets::relative_time(r.updated_at, now), p.text_faint),
        ] {
            meta_job.append(
                &text,
                0.0,
                egui::TextFormat {
                    font_id: small.clone(),
                    color,
                    ..Default::default()
                },
            );
        }
        let meta = painter.layout_job(meta_job);
        // Labels take what the author and age leave.
        let labels = LabelChips::fit(
            painter,
            &r.labels,
            &small,
            (text_width - meta.size().x - theme::MD).max(0.0),
        );
        let description = (!r.description.is_empty()).then(|| {
            let mut job = LayoutJob::simple(r.description.clone(), small, p.text_dim, text_width);
            job.wrap.max_rows = DESCRIPTION_ROWS;
            painter.layout_job(job)
        });
        let text_height = title.size().y
            + theme::XS
            + meta.size().y
            + description.as_ref().map_or(0.0, |d| theme::XS + d.size().y);
        Self {
            title,
            meta: Some(meta),
            description,
            labels,
            comments,
            signals,
            text_height,
            height: (text_height + 2.0 * theme::SM).max(RowKind::Request.height()),
            density,
        }
    }
}

fn positive_comment_count(r: &RequestSummary) -> Option<u64> {
    r.listed_comment_count().filter(|&count| count != 0)
}

fn comment_badge_width(galley: &Galley) -> f32 {
    galley.size().x + theme::SM
}

/// What a row is drawn with besides the request.
#[derive(Clone, Copy)]
struct RowDraw<'a> {
    kind: ForgeKind,
    layout: &'a RowLayout,
    signals: Option<Signals>,
    selected: bool,
    ground: Color32,
    index: usize,
    list: Roving,
    now: i64,
}

/// A request in the list: state glyph, number and title, and at the right of the title the checks
/// and reviews when they are known. Comfortable rows add the author and age with the labels at
/// the right of them, and the start of the description; dense rows put the labels at the right of
/// the title instead.
fn row(ui: &mut Ui, r: &RequestSummary, d: RowDraw<'_>) -> Response {
    let RowDraw {
        kind,
        layout,
        signals,
        selected,
        ground,
        index,
        list,
        now,
    } = d;
    let p = palette(ui.ctx());
    let m = theme::metrics();
    let (glyph, meaning, state) = state_style(r);
    let color = meaning.color(p);
    let number = number_text(kind, r.number);
    // Nothing known (no rollup yet or at all, and never opened): said, rather than left to look
    // like a request without checks.
    let glyphs = signals.map_or_else(
        || {
            vec![(
                icon::QUESTION,
                Meaning::Unknown,
                "Checks and reviews not loaded".to_owned(),
            )]
        },
        Signals::glyphs,
    );
    let when = widgets::relative_time(r.updated_at, now);
    let mut tooltip = format!(
        "{state} · {}\n{number} · {} · {when}\n{}",
        r.title,
        r.author,
        branch_line(r)
    );
    let mut info = format!(
        "{state} {} {number} {} by {}, {when}",
        kind.request_noun(),
        r.title,
        r.author
    );
    for (_, _, said) in &glyphs {
        tooltip = format!("{tooltip}\n{said}");
        info = format!("{info}, {said}");
    }
    if let Some(count) = positive_comment_count(r) {
        let shown = number_format::count_in(ui.ctx(), usize::try_from(count).unwrap_or(usize::MAX));
        let label = format!("{shown} comment{}", if count == 1 { "" } else { "s" });
        tooltip = format!("{tooltip}\n{label}");
        info = format!("{info}, {label}");
    }
    if !r.labels.is_empty() {
        tooltip = format!(
            "{tooltip}\nLabels: {}",
            r.labels
                .iter()
                .map(|label| label.name.as_str())
                .collect::<Vec<_>>()
                .join(", ")
        );
    }
    if !r.description.is_empty() {
        let spoken: String = r.description.chars().take(DESCRIPTION_SPOKEN).collect();
        info = format!("{info}. {spoken}");
    }
    let response = ListRow::new(("request", r.number))
        .kind(RowKind::Request)
        .height(layout.height)
        .roving(list, index)
        .selected(selected)
        .ground(ground)
        .tooltip(tooltip)
        .show_with(ui, |rc, painter| {
            let c = rc.content;
            let x = c.left() + m.icon_md + theme::SM;
            let mut y = rc.rect.top() + (rc.rect.height() - layout.text_height) / 2.0;
            let first_line = layout
                .title
                .rows
                .first()
                .map_or(layout.title.size().y, |row| row.height());
            let title_y = y + first_line / 2.0;
            painter.text(
                pos2(c.left() + m.icon_md / 2.0, title_y),
                Align2::CENTER_CENTER,
                glyph,
                FontId::proportional(m.icon_md),
                color,
            );
            // The checks and the reviews at the right of the title line.
            let mut right = c.right();
            for (glyph, meaning, _) in glyphs.iter().rev() {
                painter.text(
                    pos2(right, title_y),
                    Align2::RIGHT_CENTER,
                    *glyph,
                    FontId::proportional(m.icon_md),
                    meaning.color(p),
                );
                right -= m.icon_md + theme::XS;
            }
            if let Some(comments) = &layout.comments {
                let size = comments.size();
                painter.galley(
                    pos2(right - size.x, title_y - size.y / 2.0),
                    Arc::clone(comments),
                    p.text_dim,
                );
            }
            let title_height = layout.title.size().y;
            painter.galley(pos2(x, y), Arc::clone(&layout.title), rc.text);
            if layout.density == RequestDensity::Dense {
                // The labels at the right of the title, before the glyphs.
                layout
                    .labels
                    .paint(painter, c.right() - layout.signals, title_y, rc.ground);
                return;
            }
            y += title_height + theme::XS;
            if let Some(meta) = &layout.meta {
                painter.galley(pos2(x, y), Arc::clone(meta), p.text_faint);
                layout
                    .labels
                    .paint(painter, c.right(), y + meta.size().y / 2.0, rc.ground);
                y += meta.size().y + theme::XS;
            }
            if let Some(description) = &layout.description {
                painter.galley(pos2(x, y), Arc::clone(description), p.text_dim);
            }
        });
    name_row(ui, &response, selected, &info);
    response
}

/// The source of a request label's tint. A summary count is not a label, even if its
/// text matches a real label's name.
#[derive(Clone, Copy)]
enum LabelTint {
    Provider([u8; 3]),
    Name(u32),
    Count,
}

impl LabelTint {
    fn from_label(label: &RequestLabel) -> Self {
        label
            .colour
            .map_or_else(|| Self::name(&label.name), Self::Provider)
    }

    fn name(name: &str) -> Self {
        // FNV-1a over the exact name keeps the palette lane stable across runs and platforms.
        // Different names may share a lane; colour supplements the text, never replaces it.
        const OFFSET: u32 = 0x811c_9dc5;
        const PRIME: u32 = 0x0100_0193;
        Self::Name(name.bytes().fold(OFFSET, |hash, byte| {
            (hash ^ u32::from(byte)).wrapping_mul(PRIME)
        }))
    }

    fn colours(self, p: &Palette, ground: Color32) -> (Color32, Color32) {
        let hue = self.hue(p);
        match self {
            // A provider can send any RGB. Do not send it into Palette's permanent ink cache.
            Self::Provider(_) => provider_label_colours(p, hue),
            Self::Name(_) | Self::Count => label_chip_colours(p, hue, ground),
        }
    }

    #[expect(
        clippy::disallowed_methods,
        reason = "the host's validated RGB is request data, not a theme colour"
    )]
    fn hue(self, p: &Palette) -> Color32 {
        match self {
            Self::Provider([r, g, b]) => Color32::from_rgb(r, g, b),
            Self::Name(hash) => p.lanes[(hash as usize) % p.lanes.len()],
            Self::Count => Meaning::Count.color(p),
        }
    }
}

/// The labels that fit in a room, with a neutral chip for any remaining count.
#[derive(Default)]
struct LabelChips {
    /// Each chip's text, width, and tint.
    chips: Vec<(Arc<Galley>, f32, LabelTint)>,
    /// Their width together, with the gaps.
    used: f32,
}

impl LabelChips {
    fn fit(painter: &Painter, labels: &[RequestLabel], font: &FontId, room: f32) -> Self {
        let pad = theme::XS + 2.0;
        let chip = |text: String| {
            let galley = painter.layout_no_wrap(text, font.clone(), Color32::PLACEHOLDER);
            let width = galley.size().x + 2.0 * pad;
            (galley, width)
        };
        let mut fits = Vec::new();
        let mut used = 0.0;
        for label in labels {
            let (galley, width) = chip(label.name.clone());
            let gap = if fits.is_empty() { 0.0 } else { theme::XS };
            if used + gap + width > room {
                break;
            }
            used += gap + width;
            fits.push((galley, width, LabelTint::from_label(label)));
        }
        let hidden = labels.len() - fits.len();
        if hidden > 0 {
            // A lone "+3" says nothing: when no label fits, the chip counts them instead.
            let (galley, width) = chip(if fits.is_empty() {
                format!("{hidden} label{}", if hidden == 1 { "" } else { "s" })
            } else {
                format!("+{hidden}")
            });
            let gap = if fits.is_empty() { 0.0 } else { theme::XS };
            if used + gap + width <= room {
                fits.push((galley, width, LabelTint::Count));
                used += gap + width;
            } else if fits.is_empty() {
                return Self::default();
            }
        }
        Self { chips: fits, used }
    }

    /// The chips with their right end at `right`, centred on `y`.
    fn paint(&self, painter: &Painter, right: f32, y: f32, ground: Color32) {
        let p = palette(painter.ctx());
        let pad = theme::XS + 2.0;
        let mut x = right - self.used;
        for (galley, width, tint) in &self.chips {
            let (fill, ink) = tint.colours(p, ground);
            let height = galley.size().y + 2.0;
            let rect = Rect::from_min_size(pos2(x, y - height / 2.0), vec2(*width, height));
            let rounding = CornerRadius::same(theme::metrics().radius_sm);
            painter.rect_filled(rect, rounding, fill);
            painter.galley(
                pos2(x + pad, y - galley.size().y / 2.0),
                Arc::clone(galley),
                ink,
            );
            x += width + theme::XS;
        }
    }
}

/// Keep the same opaque provider tint in the list and on the details pane. The row's
/// selection and hover overlays remain visible around the chip, not behind its text. The tint is
/// faint enough for the theme's text to be readable on any colour, and one close to a ground it
/// lies on, the selected row's among them, is lifted until the chip shows without an edge around
/// it: on a light theme by giving it more of a fuller version of its own hue, which sets it apart
/// by colour (a step towards the text turns a pale yellow to khaki), and only then towards the
/// text.
fn provider_label_colours(p: &Palette, hue: Color32) -> (Color32, Color32) {
    const SHOWS: f64 = 1.2;
    const READS: f64 = 7.0;
    let s = p.s();
    let tint = theme::over(Palette::badge_fill(hue), s.pane);
    let grounds = [s.pane, s.panel].map(|g| [g, theme::over(p.selected(), g)]);
    let grounds = grounds.as_flattened();
    let hued = (0u8..=10).filter(|_| !p.dark).map(|step| {
        let step = f32::from(step);
        let share = (0.32 + step * 0.05).min(0.8);
        theme::mix(s.pane, theme::fuller(hue, 1.0 + step * 0.2), share)
    });
    let coloured = hued.filter(|c| theme::contrast(p.text, *c) >= READS);
    let shaded = |step: u8| theme::mix(tint, p.text, f32::from(step) * 0.02);
    let shows = |c: &Color32| grounds.iter().all(|g| theme::contrast(*c, *g) >= SHOWS);
    let fill = coloured
        .into_iter()
        .find(|c| grounds.iter().all(|g| apart(*c, *g) >= APART))
        .or_else(|| (0..=15).map(shaded).find(shows))
        .unwrap_or(tint);
    (fill, p.text)
}

/// The least [`apart`] of a label chip and its ground that shows without an edge between them.
const APART: f32 = 0.055;

/// How far apart two opaque colours are in Oklab, where equal distances look alike.
fn apart(a: Color32, b: Color32) -> f32 {
    let [a, b] = [a, b].map(nectura_ui::contrast::oklab);
    let squares = a.iter().zip(b).map(|(a, b)| (a - b).powi(2));
    squares.sum::<f32>().sqrt()
}

/// Replicate the kit badge's sizing and accessible label without adding external hues to its cache.
fn request_label_badge(ui: &mut Ui, label: &RequestLabel, p: &Palette) {
    let badge = Meaning::Name.badge(label.name.clone());
    let tint = LabelTint::from_label(label);
    if !matches!(tint, LabelTint::Provider(_)) {
        badge.hue(tint.hue(p)).show(ui);
        return;
    }
    let size = badge.measure(ui);
    let (rect, response) = ui.allocate_exact_size(size, Sense::hover());
    if ui.is_rect_visible(rect) {
        let (fill, ink) = tint.colours(p, p.s().pane);
        let font = FontId::new(theme::metrics().micro_size, theme::semibold());
        let galley = chip::layout(ui, label.name.clone(), font);
        let painter = ui.painter();
        // As in the list.
        let rounding = CornerRadius::same(theme::metrics().radius_sm);
        painter.rect_filled(rect, rounding, fill);
        painter.galley(rect.center() - galley.size() / 2.0, galley, ink);
    }
    chip::label_response(response, &label.name, None);
}

/// The usual badge colours, adjusted only if their ink cannot read on the actual row.
fn label_chip_colours(p: &Palette, hue: Color32, ground: Color32) -> (Color32, Color32) {
    const MIN_CONTRAST: f64 = 4.5;
    let fill = Palette::badge_fill(p.wash(hue));
    let ink = p.ink(hue, fill);
    let behind = theme::over(fill, ground);
    if theme::contrast(ink, behind) >= MIN_CONTRAST {
        (fill, ink)
    } else if theme::contrast(p.text, behind) >= MIN_CONTRAST {
        (fill, p.text)
    } else {
        // The badge ink already accounts for this surface. Make that tint opaque so
        // simultaneous row overlays cannot make the chip's text unreadable.
        (theme::over(fill, p.s().pane), ink)
    }
}

/// Names a custom-painted list row for screen readers (the kit row speaks its label slot).
fn name_row(ui: &Ui, response: &Response, selected: bool, name: &str) {
    response.widget_info(|| {
        egui::WidgetInfo::selected(egui::WidgetType::SelectableLabel, true, selected, name)
    });
    ui.ctx().accesskit_node_builder(response.id, |n| {
        n.set_role(egui::accesskit::Role::ListItem);
        n.clear_toggled();
        n.set_selected(selected);
    });
}

// ------------------------------------------------------------------------------------ the details

/// The right pane when no request is selected: how to fill it, once there are rows to choose
/// from. A list on its way, or one its filters leave empty, says what it has to say itself.
fn unselected(ui: &mut Ui, tab: &RepoTab, kind: ForgeKind) {
    let listed = matches!(&tab.requests.list, Some(Ok(items)) if !items.is_empty());
    if listed
        && tab
            .requests
            .shown
            .as_ref()
            .is_none_or(|shown| !shown.is_empty())
    {
        EmptyState::new(format!("Select a {}", kind.request_noun()))
            .icon(icon::GIT_PULL_REQUEST)
            .compact(true)
            .show(ui);
    }
}

/// What the view says with no list: why it did not load and the way out, or that the host has
/// none of these requests.
fn without_list(ui: &mut Ui, tab: &mut RepoTab, kind: ForgeKind, actions: &mut Vec<Action>) {
    let noun = kind.request_noun();
    let Some(Err(message)) = &tab.requests.list else {
        let all = tab.requests.filter == StateFilter::All;
        let mut state = EmptyState::new(if all {
            format!("No {noun}s")
        } else {
            format!("No {} {noun}s", tab.requests.filter.label().to_lowercase())
        })
        .icon(icon::GIT_PULL_REQUEST)
        .id_salt("requests-none");
        if !all {
            state = state.action("Show all");
        }
        if state.show(ui).value.is_some() {
            tab.requests.filter = StateFilter::All;
            tab.requests.list = None;
            tab.load_requests();
        }
        return;
    };
    let sign_in = needs_sign_in(tab, message);
    // Why: the CLI's state first when that is the reason, then the host's own words.
    let body = match &tab.requests.cli {
        Some(Err(error)) if sign_in => format!(
            "{}. {}.",
            crate::views::settings_screen::account_status(kind, &Err(error.clone())).0,
            message.trim_end_matches('.')
        ),
        _ => message.clone(),
    };
    // Not signed in is a step to take, not a failure.
    let state = if sign_in {
        EmptyState::new(format!("Sign in to see {noun}s"))
            .icon(icon::SIGN_IN)
            .action("Open Accounts")
            .link("Retry")
    } else {
        EmptyState::new(format!("Could not load {noun}s"))
            .art(art::empty_error())
            .icon(icon::WARNING_OCTAGON)
            .action("Retry")
    };
    match state.body(body).id_salt("request-error").show(ui).value {
        Some(EmptyAction::Primary) if sign_in => actions.push(ACCOUNTS),
        Some(_) => tab.retry_requests(),
        None => {}
    }
}

const DETAIL_SCROLL: &str = "request-details";

fn detail_scroll_scope(
    repo: &std::path::Path,
    kind: ForgeKind,
    selected_remote: Option<&(String, canopy_core::forge::Forge)>,
    number: u64,
) -> Id {
    let remote = selected_remote.map(|(name, forge)| {
        (
            name.as_str(),
            forge.host.as_str(),
            forge.port,
            forge.path.as_str(),
        )
    });
    Id::new((repo, kind, remote, number))
}

/// A different request starts at its header, not at the previous request's action buttons.
/// Refreshing or loading details for the same selection does not reset the scroll.
fn reset_detail_scroll(ui: &Ui, selection: Option<Id>) {
    let changed = ui.data_mut(|data| {
        let slot = ui.id().with("request-details-selection");
        if data.get_temp::<Id>(slot) == selection {
            return false;
        }
        if let Some(selection) = selection {
            data.insert_temp(slot, selection);
        } else {
            data.remove::<Id>(slot);
        }
        true
    });
    if changed {
        // Reset the whole state so a scrollbar drag or kinetic scroll cannot carry over either.
        let scroll = ui.make_persistent_id(egui::IdSalt::new(DETAIL_SCROLL));
        egui::scroll_area::State::default().store(ui.ctx(), scroll);
    }
}

fn detail(ui: &mut Ui, tab: &mut RepoTab, kind: ForgeKind, actions: &mut Vec<Action>) {
    let p = palette(ui.ctx());
    let m = theme::metrics();
    let ground = theme::surfaces(ui.ctx()).pane;
    let selected = tab.requests.selected;
    let reading = tab.requests.pane == RequestPane::Request;
    reset_detail_scroll(
        ui,
        selected
            .map(|number| detail_scroll_scope(&tab.path, kind, tab.forge(), number).with(reading)),
    );
    let Some(number) = selected else {
        // Its text wraps clear of the pane's edges.
        egui::Frame::NONE
            .inner_margin(Margin::symmetric(crate::ui::points_i8(theme::MD), 0))
            .show(ui, |ui| unselected(ui, tab, kind));
        return;
    };
    let summary = match &tab.requests.list {
        Some(Ok(l)) => l.iter().find(|r| r.number == number).cloned(),
        _ => None,
    };
    let details = match &tab.requests.details {
        Some(Ok(d)) if d.summary.number == number => Some(Arc::clone(d)),
        _ => None,
    };
    let Some(summary) = details.as_ref().map(|d| d.summary.clone()).or(summary) else {
        ui.centered_and_justified(|ui| {
            Spinner::new().label(kind.request_noun()).show(ui);
        });
        return;
    };
    if let Some(d) = &details {
        remember_signals(ui.ctx(), tab, d);
    }
    let now = jiff::Timestamp::now().as_second();
    let out = egui::ScrollArea::vertical()
        .id_salt(DETAIL_SCROLL)
        .auto_shrink([false, false])
        .show(ui, |ui| {
            egui::Frame::new()
                .inner_margin(Margin::symmetric(
                    crate::ui::points_i8(if reading { theme::SM } else { theme::XL }),
                    crate::ui::points_i8(if reading { theme::XS } else { theme::LG }),
                ))
                .show(ui, |ui| {
                    ui.set_max_width(ui.available_width().min(theme::MEASURE));
                    if !reading {
                        let (glyph, meaning, state) = state_style(&summary);
                        ui.horizontal(|ui| {
                            commit_detail::without_icons(
                                meaning.badge(format!("{glyph} {state}")).show(ui),
                            );
                            ui.label(
                                RichText::new(number_text(kind, summary.number))
                                    .size(m.subtitle_size)
                                    .color(p.accent),
                            );
                            if let Some(d) = &details {
                                let n = number_format::count(ui, d.comments.len());
                                commit_detail::without_icons(
                                    ui.label(
                                        RichText::new(format!("{} {n}", icon::CHATS))
                                            .size(m.body_size)
                                            .color(p.text_dim),
                                    ),
                                )
                                .kit_tooltip(format!(
                                    "{n} comment{}",
                                    if d.comments.len() == 1 { "" } else { "s" }
                                ))
                                .show();
                            }
                        });
                        ui.add_space(theme::XS);
                        ui.label(
                            RichText::new(&summary.title)
                                .font(theme::heading(m.headline_size))
                                .color(p.text),
                        );
                        ui.add_space(theme::XS);
                        ui.horizontal_wrapped(|ui| {
                            ui.label(
                                RichText::new(&summary.author)
                                    .font(FontId::new(m.body_size, theme::semibold()))
                                    .color(p.text_dim),
                            );
                            ui.label(
                                RichText::new(match summary.state {
                                    RequestState::Open => "wants to merge",
                                    RequestState::Merged | RequestState::Closed => {
                                        "proposed merging"
                                    }
                                })
                                .size(m.body_size)
                                .color(p.text_dim),
                            );
                            branch_pill(ui, &visible_name(&summary.source_branch));
                            ui.label(RichText::new("into").size(m.body_size).color(p.text_dim));
                            branch_pill(ui, &visible_name(&summary.target_branch));
                            widgets::wrapped_fact(
                                ui,
                                &format!(
                                    "updated {}",
                                    widgets::relative_time(summary.updated_at, now)
                                ),
                                m.meta_size,
                                p.text_faint,
                            );
                        });
                        if !summary.labels.is_empty() {
                            ui.add_space(theme::XS);
                            ui.horizontal_wrapped(|ui| {
                                for l in &summary.labels {
                                    request_label_badge(ui, l, p);
                                }
                            });
                        }
                        ui.add_space(theme::MD);
                        action_bar(ui, tab, kind, &summary, details.as_deref(), actions);
                        ui.add_space(theme::LG);
                    }
                    let error = match &tab.requests.details {
                        Some(Err(e)) => Some(e.clone()),
                        _ => None,
                    };
                    match (error, details.as_ref()) {
                        (Some(e), _) => {
                            let retry = Callout::new(Tone::Danger, e)
                                .title(format!("Could not load this {}", kind.request_noun()))
                                .action(NoticeAction::new("Retry").icon(icon::ARROW_CLOCKWISE))
                                .id_salt("details-error")
                                .show_actions(ui)
                                .value;
                            if retry.is_some() {
                                tab.requests.details = None;
                                tab.requests.details_loading = true;
                                tab.request_details(number);
                            }
                        }
                        (None, Some(d)) => {
                            if tab.requests.pane.showing_request()
                                && tab.requests.refresh_error.is_some()
                            {
                                refresh_failed(ui, tab);
                            }
                            details_refresh_failed(ui, tab, number);
                            body(ui, d, now, actions, reading);
                            comment_box(ui, tab, number, actions);
                        }
                        (None, None) => {
                            Skeleton::rows(DETAILS_PLACEHOLDER_ROWS)
                                .row_height(theme::LG + theme::SM)
                                .id_salt("details-skeleton")
                                .show(ui);
                        }
                    }
                });
            kit::surface::reveal_focus(ui);
        });
    paint::scroll_fade(ui, &out, ground);
}

/// Why the open request is not the newest, when it could not be read again. Said once: a list
/// that failed with it says so for both.
fn details_refresh_failed(ui: &mut Ui, tab: &mut RepoTab, number: u64) {
    let Some(error) = &tab.requests.details_error else {
        return;
    };
    if tab.requests.refresh_error.is_some() {
        return;
    }
    let retry = Callout::new(Tone::Warning, error.clone())
        .title("Could not refresh")
        .action(
            NoticeAction::new("Retry")
                .enabled(!tab.requests.details_loading)
                .disabled_reason(LOADING),
        )
        .id_salt("details-refresh-failed")
        .show_actions(ui)
        .value;
    if retry.is_some() {
        tab.requests.details_loading = true;
        tab.request_details(number);
    }
    ui.add_space(theme::LG);
}

/// How many placeholder lines the body shows while the details load.
const DETAILS_PLACEHOLDER_ROWS: usize = 6;

/// "source → target", for the row's tooltip. Branch names are shown with the characters that
/// hide or reorder text dropped ([`visible_name`]); the request keeps them, since checkout needs
/// the real name.
fn branch_line(r: &RequestSummary) -> String {
    format!(
        "{} → {}",
        visible_name(&r.source_branch),
        visible_name(&r.target_branch)
    )
}

fn branch_pill(ui: &mut Ui, name: &str) {
    let pill = RefPill::new(name, RefKind::LocalBranch);
    let widest = BRANCH_PILL_MAX.min(ui.max_rect().width());
    // The whole name on hover only when the pill cuts it.
    let pill = if pill.width(ui) > widest {
        pill.tooltip(name)
    } else {
        pill
    };
    pill.max_width(widest).show(ui);
}

/// `#` for GitHub pull requests, `!` for GitLab merge requests.
fn kind_sigil(kind: ForgeKind) -> &'static str {
    match kind {
        ForgeKind::GitHub => "#",
        ForgeKind::GitLab => "!",
    }
}

/// A line under the merge controls that says what holds the merge back or puts it at risk.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Note {
    tone: Tone,
    glyph: &'static str,
    text: String,
}

/// Why the merge button is off: the tooltip, and a line under the controls when the reason is
/// worth reading without hovering.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Blocker {
    reason: &'static str,
    note: Option<Note>,
}

impl Blocker {
    const fn quiet(reason: &'static str) -> Self {
        Self { reason, note: None }
    }
}

/// Why `r` cannot be merged now, or `None` when it can. `d` is its loaded details, if any.
fn merge_blocker(tab: &RepoTab, r: &RequestSummary, d: Option<&RequestDetails>) -> Option<Blocker> {
    if tab.requests.busy.is_some() || tab.running.is_some() {
        return Some(Blocker::quiet(WAIT));
    }
    if r.state != RequestState::Open {
        return Some(Blocker::quiet("It is no longer open"));
    }
    if tab.requests.has_credential() == Some(false) {
        return Some(Blocker::quiet(NEEDS_SIGN_IN));
    }
    if r.draft {
        return Some(Blocker {
            reason: "Drafts cannot be merged",
            note: Some(Note {
                tone: Tone::Neutral,
                glyph: icon::PENCIL_SIMPLE_LINE,
                text: "Draft: mark it ready for review to merge it.".into(),
            }),
        });
    }
    if matches!(tab.requests.details, Some(Err(_))) {
        return Some(Blocker::quiet(DETAILS_FAILED));
    }
    let Some(details) = d.filter(|details| details.summary.number == r.number) else {
        return Some(Blocker::quiet(LOADING));
    };
    if details.mergeable == Some(false) {
        return Some(Blocker {
            reason: "It has conflicts",
            note: Some(Note {
                tone: Tone::Danger,
                glyph: icon::WARNING_CIRCLE,
                text: "It has conflicts: resolve them on its branch before merging.".into(),
            }),
        });
    }
    if details.head_sha.as_ref().is_none_or(String::is_empty) {
        return Some(Blocker::quiet("Its latest commit is not known yet"));
    }
    None
}

/// What speaks against merging a request that can be merged: failed or running checks, a review
/// asking for changes, a conflict check still running. Each with how serious it is.
fn merge_risks(d: &RequestDetails) -> Vec<(Tone, String)> {
    let mut risks = Vec::new();
    if d.incomplete.checks || d.incomplete.reviews {
        risks.push((Tone::Warning, "Some checks or reviews are missing".into()));
    }
    let total = d.checks.len();
    let count = |state| d.checks.iter().filter(|c| c.state == state).count();
    let checks = if d.incomplete.checks {
        "loaded checks"
    } else {
        "checks"
    };
    let failed = count(CheckState::Failure);
    if failed > 0 {
        risks.push((Tone::Danger, format!("{failed} of {total} {checks} failed")));
    }
    let pending = count(CheckState::Pending);
    if pending > 0 {
        risks.push((
            Tone::Warning,
            format!("{pending} of {total} {checks} running"),
        ));
    }
    let askers: Vec<&str> = d
        .reviews
        .iter()
        .filter(|r| !d.incomplete.reviews && r.state == CHANGES_REQUESTED)
        .map(|r| r.author.as_str())
        .collect();
    if d.incomplete.reviews && d.current_review_decision == Some(ReviewDecision::ChangesRequested) {
        risks.push((Tone::Danger, "Changes requested".into()));
    } else if d.incomplete.reviews && d.current_review_decision == Some(ReviewDecision::Required) {
        risks.push((Tone::Warning, "Review required".into()));
    } else if !askers.is_empty() {
        risks.push((
            Tone::Danger,
            format!("Changes requested by {}", askers.join(", ")),
        ));
    }
    if d.mergeable.is_none() {
        risks.push((Tone::Warning, "The conflict check is still running".into()));
    }
    risks
}

/// The risks as one line, in the most serious tone among them.
fn risk_note(risks: &[(Tone, String)]) -> Option<Note> {
    let tone = if risks.iter().any(|(tone, _)| *tone == Tone::Danger) {
        Tone::Danger
    } else if risks.is_empty() {
        return None;
    } else {
        Tone::Warning
    };
    let text: Vec<&str> = risks.iter().map(|(_, text)| text.as_str()).collect();
    Some(Note {
        tone,
        glyph: icon::WARNING,
        text: text.join("  ·  "),
    })
}

/// The action buttons. Merge and close ask for confirmation in a dialog. `d` is the loaded
/// details of `r`; without them (still loading, or failed) nothing that needs them is on.
fn action_bar(
    ui: &mut Ui,
    tab: &mut RepoTab,
    kind: ForgeKind,
    r: &RequestSummary,
    d: Option<&RequestDetails>,
    actions: &mut Vec<Action>,
) {
    let p = palette(ui.ctx());
    let m = theme::metrics();
    let busy = tab.requests.busy.is_some() || tab.running.is_some();
    let failed = matches!(tab.requests.details, Some(Err(_)));
    let loading = d.is_none() && !failed;
    let (checkout_off, checkout_reason) = if busy {
        (true, WAIT)
    } else if loading {
        (true, LOADING)
    } else {
        (false, WAIT)
    };
    // Approve and Merge… (in the merge box below) are what an open request is for, so these are only
    // words; on a finished one Open on the host leads.
    let open = r.state == RequestState::Open;
    // Words without a ground start where the title does: their padding hangs out.
    let hang = if open { m.button_pad_x } else { 0.0 };
    let place = ui.available_rect_before_wrap();
    let mut row = ui.new_child(
        UiBuilder::new()
            .max_rect(place.with_min_x(place.left() - hang))
            .layout(Layout::top_down(Align::Min)),
    );
    row.horizontal_wrapped(|ui| {
        ui.spacing_mut().item_spacing = vec2(theme::SM, theme::SM);
        let check_out = |ui: &mut Ui, actions: &mut Vec<Action>| {
            let button = Button::new("Check out")
                .enabled(!checkout_off)
                .tooltip("Fetch its branch and check it out here")
                .disabled_reason(checkout_reason)
                .ghost();
            if button.show(ui).clicked() {
                actions.push(Action::CheckoutRequest(r.clone()));
            }
        };
        let open_on_host = |ui: &mut Ui, actions: &mut Vec<Action>| {
            let button = Button::new(format!("Open on {}", kind.name()))
                .shortcut(Command::OpenOnForge)
                .tooltip(format!(
                    "Open this {} on {}",
                    kind.request_noun(),
                    kind.name()
                ));
            let button = if open {
                button.ghost()
            } else {
                button.primary()
            };
            if button.show(ui).clicked() {
                actions.push(Action::OpenUrl(r.web_url.clone()));
            }
        };
        if open {
            check_out(ui, actions);
            open_on_host(ui, actions);
        } else {
            open_on_host(ui, actions);
            check_out(ui, actions);
        }
        if Button::new("Copy link")
            .ghost()
            .tooltip(format!("Copy the address of this {}", kind.request_noun()))
            .show(ui)
            .clicked()
        {
            actions.push(Action::Copy(r.web_url.clone()));
        }
        let more = Button::new("More").ghost().caret().show(ui);
        kit::menu::menu(&more, |menu| match r.state {
            RequestState::Open => {
                if menu
                    .item(icon::X_CIRCLE, format!("Close {}…", kind.request_noun()))
                    .danger()
                    .enabled(!busy)
                    .disabled_reason(WAIT)
                    .show(menu.ui)
                    .clicked()
                {
                    actions.push(Action::OpenDialog(Dialog::ConfirmHost {
                        target: tab.host_target(),
                        title: format!(
                            "Close {} {}?",
                            kind.request_abbrev(),
                            number_text(kind, r.number)
                        ),
                        body: format!(
                            "\"{}\" will be closed without merging. You can reopen it later.",
                            r.title
                        ),
                        confirm: "Close".into(),
                        danger: true,
                        job: HostJob::SetOpen(r.number, false),
                    }));
                }
            }
            RequestState::Closed => {
                if menu
                    .item(
                        icon::ARROW_COUNTER_CLOCKWISE,
                        format!("Reopen {}", kind.request_noun()),
                    )
                    .enabled(!busy)
                    .disabled_reason(WAIT)
                    .show(menu.ui)
                    .clicked()
                {
                    actions.push(Action::host(tab, HostJob::SetOpen(r.number, true)));
                }
            }
            RequestState::Merged => {
                menu.item(icon::GIT_MERGE, "Already merged")
                    .enabled(false)
                    .disabled_reason(format!(
                        "A merged {} cannot be closed or reopened",
                        kind.request_noun()
                    ))
                    .show(menu.ui);
            }
        });
    });
    let used = row.min_rect();
    ui.advance_cursor_after_rect(used.with_min_x(place.left()));
    if r.state == RequestState::Open {
        ui.add_space(theme::SM);
        let blocker = merge_blocker(tab, r, d);
        let risks = if blocker.is_none() {
            d.map(merge_risks).unwrap_or_default()
        } else {
            Vec::new()
        };
        let approve = approve_action(tab, r);
        let approve_reason = if busy {
            WAIT
        } else if tab.requests.has_credential() == Some(false) {
            NEEDS_SIGN_IN
        } else if r.draft {
            "Drafts cannot be approved yet"
        } else if failed {
            DETAILS_FAILED
        } else {
            LOADING
        };
        let methods_width =
            select::fit_width(ui, MergeMethod::ALL.into_iter().map(MergeMethod::label));
        ui.scope(|ui| {
            ui.spacing_mut().interact_size.y = m.control;
            ui.horizontal_wrapped(|ui| {
                ui.spacing_mut().item_spacing = vec2(theme::SM, theme::SM);
                if Button::new("Approve")
                    .icon(icon::CHECK)
                    .icon_tone(Tone::Success)
                    .enabled(approve.is_some())
                    .shortcut(Command::ApproveRequest)
                    .disabled_reason(approve_reason)
                    .show(ui)
                    .clicked()
                    && let Some(action) = approve
                {
                    actions.push(action);
                }
                // Reviewing and merging are two decisions: the merge pair stands apart.
                ui.add_space(theme::LG);
                let methods = MergeMethod::ALL.map(|method| (method, method.label()));
                Select::new(&mut tab.requests.merge_method, &methods)
                    .name("Merge method")
                    .size(Size::Md)
                    .width(methods_width.min(ui.available_width().max(80.0)))
                    .id_salt("merge-method")
                    .show(ui);
                let dialog = merge_confirmation(tab, kind, r, d);
                // Merge leads only when nothing speaks against it.
                let mut merge = Button::new("Merge…")
                    .icon(icon::GIT_MERGE)
                    .enabled(dialog.is_some())
                    .tooltip("Confirm this merge before it runs")
                    .disabled_reason(blocker.as_ref().map_or(WAIT, |b| b.reason));
                if risks.is_empty() {
                    merge = merge.primary();
                } else {
                    merge = merge.icon_tone(Tone::Warning);
                }
                if merge.show(ui).clicked()
                    && let Some(dialog) = dialog
                {
                    actions.push(Action::OpenDialog(dialog));
                }
            });
        });
        let note = blocker.and_then(|b| b.note).or_else(|| risk_note(&risks));
        if let Some(note) = note {
            ui.add_space(theme::XS);
            ui.horizontal_wrapped(|ui| {
                commit_detail::without_icons(
                    ui.label(
                        RichText::new(note.glyph)
                            .size(m.icon_md)
                            .color(note.tone.color(p)),
                    ),
                );
                ui.label(RichText::new(note.text).size(m.meta_size).color(p.text_dim));
            });
        }
    }
    if loading {
        ui.add_space(theme::SM);
        ui.horizontal(|ui| {
            Spinner::new().size(Size::Sm).label("details").show(ui);
            ui.label(
                RichText::new("Loading details…")
                    .size(m.meta_size)
                    .color(p.text_dim),
            );
        });
    }
    if !tab.requests.pane.showing_request()
        && let Some(b) = &tab.requests.busy
    {
        ui.horizontal(|ui| {
            Spinner::new().size(Size::Sm).label(b.clone()).show(ui);
            ui.label(RichText::new(b).size(m.meta_size).color(p.accent));
        });
    }
    if let Some(problem) = credential_problem(tab) {
        ui.add_space(theme::SM);
        let fix = Callout::new(Tone::Warning, problem.text)
            .title(problem.title)
            .action(NoticeAction::new(problem.fix).icon(icon::KEY))
            .id_salt("credential-problem")
            .show_actions(ui)
            .value;
        if fix.is_some() {
            actions.push(ACCOUNTS);
        }
    }
}

/// A credential that cannot do what the request's actions need, and what fixes it.
struct CredentialProblem {
    title: String,
    text: String,
    fix: &'static str,
}

/// The credential problem to show under the request's actions: none while the CLI's sign-in
/// works (Settings says which), else why the CLI gave none or that the host refused it. Without a
/// sign-in nothing was refused, whatever the host answered (a GitLab that wants one answers 401).
fn credential_problem(tab: &RepoTab) -> Option<CredentialProblem> {
    if let Some(Err(error)) = &tab.requests.cli {
        // Titled as Settings → Accounts words the state: not installed and failing are not
        // "not signed in".
        let limit = "Without a sign-in you can read it, but not approve, merge or comment.";
        Some(CredentialProblem {
            title: crate::views::settings_screen::account_status(error.kind(), &Err(error.clone()))
                .0,
            text: match error {
                CliError::Failed { message, .. } => format!("{limit}\n{message}"),
                _ => limit.to_owned(),
            },
            fix: "Open Accounts",
        })
    } else if tab.requests.token_rejected {
        let cli = tab.forge().map_or_else(
            || "GitHub or GitLab CLI".to_owned(),
            |(_, forge)| format!("{} CLI", forge.kind.name()),
        );
        Some(CredentialProblem {
            title: "The host refused the sign-in".to_owned(),
            text: format!(
                "The {cli}'s sign-in is expired, revoked or lacks the scope this needs. Sign in again to approve, merge or comment."
            ),
            fix: "Open Accounts",
        })
    } else {
        None
    }
}

/// Whether signing in would change the answer `message`, a failed list's text: the host refused
/// the sign-in it was given, or it was given none and the failure is not its own.
fn needs_sign_in(tab: &RepoTab, message: &str) -> bool {
    credential_refused(message)
        || (tab.requests.has_credential() == Some(false)
            && !host_unreachable(message)
            && !host_failed(message))
}

/// Opens Settings at the page that says what to do about the CLI's sign-in.
const ACCOUNTS: Action = Action::SettingsAt(crate::views::settings_screen::Section::Accounts);

/// The selected request's details carry the state displayed by its action buttons.
pub(crate) fn selected_summary(tab: &RepoTab) -> Option<&RequestSummary> {
    let selected = tab.requests.selected?;
    tab.requests
        .details
        .as_ref()
        .and_then(|details| details.as_ref().ok())
        .filter(|details| details.summary.number == selected)
        .map(|details| &details.summary)
        .or_else(|| {
            tab.requests
                .list
                .as_ref()?
                .as_ref()
                .ok()?
                .iter()
                .find(|request| request.number == selected)
        })
}

/// Approving needs an open request that is not a draft, whose details have loaded.
pub(crate) fn approve_action(tab: &RepoTab, request: &RequestSummary) -> Option<Action> {
    let loaded = tab
        .requests
        .details
        .as_ref()
        .and_then(|details| details.as_ref().ok())
        .is_some_and(|details| details.summary.number == request.number);
    (request.state == RequestState::Open
        && !request.draft
        && tab.requests.has_credential() != Some(false)
        && loaded
        && tab.requests.busy.is_none()
        && tab.running.is_none())
    .then(|| Action::host(tab, HostJob::Approve(request.number)))
}

/// Shared by the pointer and keyboard paths; both confirm the reviewed head before merging.
pub(crate) fn merge_confirmation(
    tab: &RepoTab,
    kind: ForgeKind,
    r: &RequestSummary,
    d: Option<&RequestDetails>,
) -> Option<Dialog> {
    if merge_blocker(tab, r, d).is_some() {
        return None;
    }
    let details = d?;
    let head = details.head_sha.as_ref()?;
    let short: String = head.chars().take(7).collect();
    let method = tab.requests.merge_method;
    let risks = merge_risks(details);
    let warning = if risks.is_empty() {
        String::new()
    } else {
        let said: Vec<&str> = risks.iter().map(|(_, text)| text.as_str()).collect();
        format!("{}. ", said.join("; "))
    };
    Some(Dialog::ConfirmHost {
        target: tab.host_target(),
        title: format!(
            "Merge {} {}?",
            kind.request_abbrev(),
            number_text(kind, r.number)
        ),
        body: format!(
            "{warning}{} \"{}\" ({}) into {} on {}, as reviewed at commit {short}. If anyone pushes to it before the merge runs, {} refuses the merge. This cannot be undone from Canopy.",
            method.label(),
            r.title,
            visible_name(&r.source_branch),
            visible_name(&r.target_branch),
            kind.name(),
            kind.name()
        ),
        confirm: if risks.is_empty() {
            "Merge"
        } else {
            "Merge anyway"
        }
        .into(),
        danger: risks.iter().any(|(tone, _)| *tone == Tone::Danger),
        job: HostJob::Merge(r.number, method, Some(head.clone())),
    })
}

/// One part of the summary line under a request's header.
#[derive(Debug, PartialEq, Eq)]
enum Stat {
    Text(String),
    /// Lines added and removed, drawn as the app's other diff stats.
    Lines(usize, usize),
}

/// The summary line's parts: commits, files, lines and the conflict state, as far as known.
fn summary_stats(d: &RequestDetails, number_format: NumberFormat) -> Vec<Stat> {
    let plural = |n: u32| if n == 1 { "" } else { "s" };
    let mut stats = Vec::new();
    if let Some(c) = d.commits {
        stats.push(Stat::Text(format!(
            "{} commit{}",
            number_format.integer(i128::from(c)),
            plural(c)
        )));
    }
    if let Some(f) = d.changed_files {
        stats.push(Stat::Text(format!(
            "{} file{} changed",
            number_format.integer(i128::from(f)),
            plural(f)
        )));
    }
    if let (Some(a), Some(r)) = (d.additions, d.deletions) {
        let count = |n: u32| usize::try_from(n).unwrap_or(usize::MAX);
        stats.push(Stat::Lines(count(a), count(r)));
    }
    if let Some(m) = d.mergeable {
        stats.push(Stat::Text(
            if m { "no conflicts" } else { "has conflicts" }.into(),
        ));
    }
    stats
}

fn stats(ui: &mut Ui, d: &RequestDetails) {
    let p = palette(ui.ctx());
    let m = theme::metrics();
    // Stats: the counts in the dim text, the lines in the added and removed colours.
    let stats = summary_stats(d, number_format::in_view(ui));
    if !stats.is_empty() {
        ui.scope(|ui| {
            // As tall as its text, like the commit details' summary.
            ui.spacing_mut().interact_size.y = 0.0;
            ui.horizontal_wrapped(|ui| {
                for (i, stat) in stats.iter().enumerate() {
                    if i > 0 {
                        ui.label(RichText::new("·").size(m.meta_size).color(p.text_faint));
                    }
                    match stat {
                        Stat::Text(text) => {
                            ui.label(RichText::new(text).size(m.meta_size).color(p.text_dim));
                        }
                        Stat::Lines(added, removed) => {
                            let galley = diff_counts_galley(ui, *added, *removed);
                            show_diff_counts(ui, *added, *removed, galley);
                        }
                    }
                }
            });
        });
        ui.add_space(theme::MD);
    }
}

fn body(ui: &mut Ui, d: &RequestDetails, now: i64, actions: &mut Vec<Action>, reading: bool) {
    let p = palette(ui.ctx());
    let m = theme::metrics();
    if !reading {
        stats(ui, d);
    }
    // The description, on a ground of its own: its headings are the author's, not Canopy's.
    let ground = egui::Frame::new()
        .fill(p.hover())
        .corner_radius(CornerRadius::same(m.radius))
        .inner_margin(Margin::same(crate::ui::points_i8(theme::MD)));
    ground.show(ui, |ui| {
        ui.set_width(ui.available_width());
        if d.body.trim().is_empty() {
            ui.label(
                RichText::new("No description.")
                    .size(m.body_size)
                    .italics()
                    .color(p.text_faint),
            );
        } else {
            crate::ui::notes::markdown(ui, d.body.trim());
        }
    });
    ui.add_space(theme::LG);

    if reading {
        stats(ui, d);
    }
    let incomplete: Vec<_> = [
        (d.incomplete.checks, "checks"),
        (d.incomplete.reviews, "reviews"),
        (d.incomplete.comments, "comments"),
    ]
    .into_iter()
    .filter_map(|(missing, name)| missing.then_some(name))
    .collect();
    if !incomplete.is_empty() {
        ui.label(
            RichText::new(format!(
                "Incomplete lists: {}. Open it on its host to see them in full.",
                incomplete.join(", ")
            ))
            .size(m.meta_size)
            .color(p.warning),
        );
        ui.add_space(theme::SM);
    }

    // Checks.
    if !d.checks.is_empty() {
        let failed = d
            .checks
            .iter()
            .filter(|c| c.state == CheckState::Failure)
            .count();
        let pending = d
            .checks
            .iter()
            .filter(|c| c.state == CheckState::Pending)
            .count();
        let (glyph, meaning, text) = if d.incomplete.checks {
            (
                icon::WARNING_CIRCLE,
                Meaning::NeedsAttention,
                format!(
                    "{} checks loaded",
                    number_format::count_in_message(d.checks.len())
                ),
            )
        } else {
            checks_summary(failed, pending, d.checks.len())
        };
        // Open at first when something failed; then as the reviewer left it.
        let open_id = ui.id().with(("checks-open", d.summary.number));
        let mut open = ui.data(|data| data.get_temp(open_id)).unwrap_or(failed > 0);
        Disclosure::new("checks", text, &mut open)
            .icon(glyph)
            .icon_tone(meaning.tone())
            .show(ui, |ui| {
                for c in &d.checks {
                    let (g, said, word) = match c.state {
                        CheckState::Success => {
                            (icon::CHECK_CIRCLE, Meaning::ChecksPassed, "passed")
                        }
                        CheckState::Failure => (icon::X_CIRCLE, Meaning::ChecksFailed, "failed"),
                        CheckState::Pending => {
                            (icon::CIRCLE_DASHED, Meaning::ChecksRunning, "running")
                        }
                        CheckState::Neutral => {
                            (icon::MINUS_CIRCLE, Meaning::ChecksNeutral, "neutral")
                        }
                    };
                    ui.horizontal(|ui| {
                        commit_detail::spoken_icon(
                            ui.label(RichText::new(g).size(m.icon_md).color(said.color(p))),
                            word,
                        )
                        .kit_tooltip(word)
                        .show();
                        match &c.url {
                            Some(u) => {
                                if LinkButton::new(&c.name).url(u).show(ui).clicked() {
                                    actions.push(Action::OpenUrl(u.clone()));
                                }
                            }
                            None => {
                                ui.label(RichText::new(&c.name).size(m.body_size).color(p.text));
                            }
                        }
                    });
                }
            });
        ui.data_mut(|data| data.insert_temp(open_id, open));
        ui.add_space(theme::SM);
    }

    // The separate provider verdict says nothing about which historical reviewers still agree.
    if d.incomplete.reviews
        && let Some(decision) = d.current_review_decision
    {
        let (label, meaning) = match decision {
            ReviewDecision::Approved => ("Current review: Approved", Meaning::ReviewApproved),
            ReviewDecision::ChangesRequested => (
                "Current review: Changes requested",
                Meaning::ReviewChangesRequested,
            ),
            ReviewDecision::Required => {
                ("Current review: Review required", Meaning::ReviewRequired)
            }
        };
        ui.label(
            RichText::new(label)
                .size(m.meta_size)
                .color(meaning.color(p)),
        );
        ui.add_space(theme::XS);
    }
    // Reviews.
    if !d.reviews.is_empty() {
        ui.horizontal_wrapped(|ui| {
            let label = if d.incomplete.reviews {
                "Reviews from loaded pages"
            } else {
                "Reviews"
            };
            ui.label(RichText::new(label).size(m.meta_size).color(p.text_dim));
            for r in &d.reviews {
                let (g, c) = match (d.incomplete.reviews, r.state.as_str()) {
                    (false, "Approved") => (icon::THUMBS_UP, Meaning::ReviewApproved.color(p)),
                    (false, CHANGES_REQUESTED) => {
                        (icon::NOTE_PENCIL, Meaning::ReviewChangesRequested.color(p))
                    }
                    // An old page of reviews: who still agrees is not known.
                    (true, _) => (icon::CHAT_CIRCLE, p.text_dim),
                    _ => (icon::CHAT_CIRCLE, Meaning::ReviewCommented.color(p)),
                };
                commit_detail::without_icons(
                    ui.label(
                        RichText::new(format!("{g} {}: {}", r.author, r.state))
                            .size(m.meta_size)
                            .color(c),
                    ),
                )
                .kit_tooltip(&r.state)
                .extra(true)
                .show();
            }
        });
        ui.add_space(theme::MD);
    }

    // Conversation.
    if !d.comments.is_empty() {
        SectionHeader::new("Conversation")
            .icon(icon::CHATS)
            .count(d.comments.len())
            .first(true)
            .show(ui);
        ui.add_space(theme::XS);
        for c in &d.comments {
            ui.horizontal_top(|ui| {
                Avatar::new(Person::new(&c.author, &c.author))
                    .size(AvatarSize::Detail)
                    .show(ui);
                ui.vertical(|ui| {
                    ui.horizontal(|ui| {
                        ui.label(
                            RichText::new(&c.author)
                                .font(FontId::new(m.body_size, theme::semibold()))
                                .color(p.text),
                        );
                        ui.label(
                            RichText::new(widgets::relative_time(c.created_at, now))
                                .size(m.small_size)
                                .color(p.text_faint),
                        );
                    });
                    crate::ui::notes::markdown(ui, c.body.trim());
                });
            });
            ui.add_space(theme::MD);
        }
    }
}

/// The comment box under the conversation. Ctrl+Enter posts the comment.
fn comment_box(ui: &mut Ui, tab: &mut RepoTab, number: u64, actions: &mut Vec<Action>) {
    let submitted = TextArea::new(&mut tab.requests.comment)
        .name("Comment")
        .placeholder("Leave a comment (Markdown)…")
        .rows(3..=12)
        .show(ui)
        .value;
    ui.add_space(theme::SM);
    let empty = tab.requests.comment.trim().is_empty();
    let signed_out = tab.requests.has_credential() == Some(false);
    let can = !empty && !signed_out && tab.requests.busy.is_none();
    ui.horizontal(|ui| {
        let clicked = Button::new("Comment")
            .primary()
            .enabled(can)
            .disabled_reason(if signed_out {
                NEEDS_SIGN_IN
            } else if empty {
                "Write a comment first"
            } else {
                WAIT
            })
            .show(ui)
            .clicked();
        if (clicked || submitted) && can {
            actions.push(Action::host(
                tab,
                HostJob::Comment(number, tab.requests.comment.trim().to_owned()),
            ));
        }
    });
}

#[cfg(test)]
mod tests {

    use super::*;
    use crate::views::settings_screen::Section;
    use crate::worker::Worker;

    fn signed_out(kind: ForgeKind) -> crate::hosting::CliState {
        crate::hosting::signed_out(kind, "github.com")
    }

    /// qa-a F13: the empty state without a forge offers the way out, not only an explanation.
    #[test]
    fn without_a_forge_the_view_offers_publish_or_add_remote() {
        let (_, (label, action)) = no_forge(true);
        assert_eq!(label, "Publish…");
        assert!(matches!(action, Action::Publish));
        let (_, (label, action)) = no_forge(false);
        assert_eq!(label, "Add remote…");
        assert!(matches!(action, Action::AddRemoteDialog));
    }

    fn summary(state: RequestState) -> RequestSummary {
        RequestSummary {
            number: 7,
            title: "Request".into(),
            author: "Reviewer".into(),
            state,
            draft: false,
            source_branch: "topic".into(),
            target_branch: "main".into(),
            from_fork: false,
            created_at: 0,
            updated_at: 0,
            web_url: "https://github.com/example/project/pull/7".into(),
            labels: vec![],
            description: String::new(),
            comment_count: None,
            rollup: None,
        }
    }

    fn details(state: RequestState) -> RequestDetails {
        RequestDetails {
            summary: summary(state),
            body: String::new(),
            head_sha: Some("1234567".into()),
            mergeable: Some(true),
            commits: None,
            changed_files: None,
            additions: None,
            deletions: None,
            checks: vec![],
            reviews: vec![],
            current_review_decision: None,
            comments: vec![],
            incomplete: canopy_hosting::DetailsIncomplete::default(),
        }
    }

    fn test_tab() -> RepoTab {
        let (worker, _, _) = Worker::detached();
        RepoTab::with_worker(
            "fixture".into(),
            100,
            crate::settings::DiffPrefs::default(),
            worker,
        )
    }

    /// Everything one frame of `f` writes: each text, whether it was cut short, and the
    /// AccessKit nodes of the frame.
    struct Frame {
        texts: Vec<(String, bool)>,
        /// Each AccessKit node's name and whether it is disabled.
        nodes: Vec<(String, bool)>,
    }

    impl Frame {
        fn has(&self, text: &str) -> bool {
            self.texts.iter().any(|(t, _)| t == text)
        }
        fn mentions(&self, part: &str) -> bool {
            self.texts.iter().any(|(t, _)| t.contains(part))
        }
        /// Whether the control named `part` is off.
        fn off(&self, part: &str) -> bool {
            self.nodes
                .iter()
                .find(|(name, _)| name.contains(part))
                .unwrap_or_else(|| panic!("no control named {part}: {:?}", self.nodes))
                .1
        }
    }

    /// Each text in `shape`, and whether it was cut short.
    fn walk(shape: &egui::Shape, out: &mut Vec<(String, bool)>) {
        match shape {
            egui::Shape::Vec(v) => v.iter().for_each(|s| walk(s, out)),
            egui::Shape::Text(t) => out.push((t.galley.text().to_owned(), t.galley.elided)),
            _ => {}
        }
    }

    fn render(theme_id: theme::ThemeId, size: egui::Vec2, mut f: impl FnMut(&mut Ui)) -> Frame {
        let ctx = egui::Context::default();
        crate::ui::fonts::install(&ctx);
        theme::apply(&ctx, theme_id, theme::Appearance::STILL);
        ctx.enable_accesskit();
        let mut output = egui::Context::run_ui(
            &ctx,
            egui::RawInput {
                screen_rect: Some(Rect::from_min_size(egui::Pos2::ZERO, size)),
                ..Default::default()
            },
            |ui| f(ui),
        );
        output.textures_delta.clear();
        let mut texts = Vec::new();
        for clipped in &output.shapes {
            walk(&clipped.shape, &mut texts);
        }
        let nodes = output
            .platform_output
            .accesskit_update
            .map(|u| {
                u.nodes
                    .iter()
                    .filter_map(|(_, n)| Some((n.label()?.to_owned(), n.is_disabled())))
                    .collect()
            })
            .unwrap_or_default();
        Frame { texts, nodes }
    }

    const SCREEN: egui::Vec2 = vec2(900.0, 700.0);

    fn loaded_tab(state: RequestState) -> RepoTab {
        let mut tab = test_tab();
        tab.requests.selected = Some(7);
        tab.requests.list = Some(Ok(Arc::from([summary(state)])));
        tab.requests.details = Some(Ok(Arc::new(details(state))));
        tab
    }

    /// The icons before a request's title and its checks carry a meaning: a screen reader says
    /// the state and the result, never the glyph.
    #[test]
    fn state_and_check_icons_are_spoken_as_words() {
        let mut open = details(RequestState::Open);
        open.checks = vec![canopy_hosting::Check {
            name: "build".into(),
            state: CheckState::Failure,
            url: None,
        }];
        let mut tab = loaded_tab(RequestState::Open);
        tab.requests.details = Some(Ok(Arc::new(open)));
        let ctx = kit::testkit::ctx();
        let mut spoken = Vec::new();
        for _ in 0..2 {
            spoken = kit::testkit::spoken(&ctx, |ui| {
                detail(ui, &mut tab, ForgeKind::GitHub, &mut Vec::new());
            });
        }
        let texts: Vec<&str> = spoken
            .iter()
            .flat_map(|node| [&node.label, &node.value].into_iter().flatten())
            .map(String::as_str)
            .collect();
        for word in ["Open", "failed"] {
            assert!(texts.contains(&word), "{word}: {texts:?}");
        }
        let glyph = |text: &&str| {
            !text.is_empty() && text.chars().all(|c| ('\u{E000}'..='\u{F8FF}').contains(&c))
        };
        assert!(!texts.iter().any(glyph), "{texts:?}");
    }

    #[test]
    fn past_requests_describe_a_proposal_in_the_past() {
        for state in [RequestState::Closed, RequestState::Merged] {
            let mut tab = loaded_tab(state);
            let frame = render(theme::ThemeId::Midnight, SCREEN, |ui| {
                detail(ui, &mut tab, ForgeKind::GitHub, &mut Vec::new());
            });
            assert!(frame.has("proposed merging"), "{:?}", frame.texts);
            assert!(!frame.has("wants to merge"));
        }
    }

    #[test]
    fn changing_requests_resets_detail_scroll_but_a_details_refresh_keeps_it() {
        let ctx = egui::Context::default();
        crate::ui::fonts::install(&ctx);
        theme::apply(&ctx, theme::ThemeId::Midnight, theme::Appearance::STILL);
        let mut tab = loaded_tab(RequestState::Open);
        let mut first = details(RequestState::Open);
        first.body = "Fixture content.\n\n".repeat(12);
        let mut second = first.clone();
        second.summary.number = 8;
        tab.requests.list = Some(Ok(Arc::from([
            first.summary.clone(),
            second.summary.clone(),
        ])));
        tab.requests.details = Some(Ok(Arc::new(first.clone())));
        let draw = |tab: &mut RepoTab, set_offset| {
            let mut scroll_id = None;
            let mut frame = ctx.run_ui(
                egui::RawInput {
                    screen_rect: Some(Rect::from_min_size(egui::Pos2::ZERO, vec2(244.0, 224.0))),
                    ..Default::default()
                },
                |ui| {
                    detail(ui, tab, ForgeKind::GitHub, &mut Vec::new());
                    scroll_id = Some(ui.make_persistent_id(egui::IdSalt::new(DETAIL_SCROLL)));
                },
            );
            frame.textures_delta.clear();
            let scroll = scroll_id.expect("detail frame");
            let mut state = egui::scroll_area::State::load(&ctx, scroll).expect("scroll");
            let offset = state.offset.y;
            if let Some(y) = set_offset {
                state.offset.y = y;
                state.store(&ctx, scroll);
            }
            offset
        };
        assert_eq!(draw(&mut tab, Some(80.0)), 0.0);
        first.head_sha = Some("9876543".into());
        tab.requests.details = Some(Ok(Arc::new(first)));
        assert_eq!(
            draw(&mut tab, None),
            80.0,
            "refresh keeps the reading position"
        );

        tab.select_request(8);
        assert_eq!(
            draw(&mut tab, None),
            0.0,
            "a different request starts at its header"
        );
        tab.requests.details = Some(Ok(Arc::new(second)));
        assert_eq!(
            draw(&mut tab, None),
            0.0,
            "loaded details do not restore the old scroll"
        );
    }

    #[test]
    fn detail_scroll_scope_distinguishes_repos_and_hosted_projects() {
        use canopy_core::forge::Forge;

        let remote = (
            "origin".to_owned(),
            Forge {
                kind: ForgeKind::GitLab,
                host: "gitlab.example.invalid".into(),
                port: Some(8443),
                path: "team/project".into(),
            },
        );
        let repo = std::path::Path::new("fixture");
        let scope =
            |remote: &(String, Forge)| detail_scroll_scope(repo, remote.1.kind, Some(remote), 7);
        let original = scope(&remote);
        let mut changed = remote.clone();
        changed.0 = "upstream".into();
        assert_ne!(original, scope(&changed));
        changed = remote.clone();
        changed.1.kind = ForgeKind::GitHub;
        assert_ne!(original, scope(&changed));
        changed = remote.clone();
        changed.1.host = "forge.example.invalid".into();
        assert_ne!(original, scope(&changed));
        changed = remote.clone();
        changed.1.port = None;
        assert_ne!(original, scope(&changed));
        changed = remote.clone();
        changed.1.path = "team/other".into();
        assert_ne!(original, scope(&changed));
        assert_ne!(
            original,
            detail_scroll_scope(
                std::path::Path::new("other"),
                ForgeKind::GitLab,
                Some(&remote),
                7
            )
        );
    }

    /// #143: the summary line reads "8 commits · 8 files changed · +607 −98", with the lines in
    /// the theme's added and removed colours and the rest in the dim text.
    #[test]
    fn the_summary_line_colours_the_lines_like_other_diff_stats() {
        let mut d = details(RequestState::Open);
        d.commits = Some(8);
        d.changed_files = Some(1);
        d.additions = Some(607);
        d.deletions = Some(98);
        assert_eq!(
            summary_stats(&d, NumberFormat::default()),
            [
                Stat::Text("8 commits".into()),
                Stat::Text("1 file changed".into()),
                Stat::Lines(607, 98),
                Stat::Text("no conflicts".into()),
            ]
        );
        for theme_id in theme::ThemeId::ALL {
            let ctx = egui::Context::default();
            crate::ui::fonts::install(&ctx);
            theme::apply(&ctx, theme_id, theme::Appearance::STILL);
            let mut p = None;
            let mut out = ctx.run_ui(
                egui::RawInput {
                    screen_rect: Some(Rect::from_min_size(egui::Pos2::ZERO, SCREEN)),
                    ..Default::default()
                },
                |ui| {
                    p = Some(palette(ui.ctx()));
                    body(ui, &d, 0, &mut Vec::new(), false);
                },
            );
            out.textures_delta.clear();
            let p = p.expect("palette");
            // Each painted text with the colour of each of its sections.
            let mut inks = Vec::new();
            for c in &out.shapes {
                colours_of(&c.shape, &mut inks);
            }
            let colours = |text: &str| {
                let (_, colours) = inks
                    .iter()
                    .find(|(t, _)| t == text)
                    .unwrap_or_else(|| panic!("{text} not painted: {inks:?}"));
                colours.clone()
            };
            assert_eq!(
                colours("+607\u{2212}98"),
                [p.diff_added, p.diff_removed],
                "{theme_id:?}"
            );
            assert_eq!(colours("8 commits"), [p.text_dim], "{theme_id:?}");
            assert_eq!(colours("1 file changed"), [p.text_dim], "{theme_id:?}");
        }
    }

    #[test]
    fn request_summary_groups_totals_without_changing_unknown_counts() {
        use crate::number_format::{self, NumberFormat};

        let ctx = egui::Context::default();
        crate::ui::fonts::install(&ctx);
        theme::apply(&ctx, theme::ThemeId::Midnight, theme::Appearance::STILL);
        let painted = |d: &RequestDetails| {
            let mut out = ctx.run_ui(
                egui::RawInput {
                    screen_rect: Some(Rect::from_min_size(egui::Pos2::ZERO, SCREEN)),
                    ..Default::default()
                },
                |ui| body(ui, d, 0, &mut Vec::new(), false),
            );
            out.textures_delta.clear();
            let mut texts = Vec::new();
            for c in &out.shapes {
                colours_of(&c.shape, &mut texts);
            }
            texts.into_iter().map(|(text, _)| text).collect::<Vec<_>>()
        };
        let mut d = details(RequestState::Open);
        d.commits = Some(1_234);
        d.changed_files = Some(2_345);
        d.additions = Some(12_345);
        d.deletions = Some(6_789);
        for (format, commits, files, lines) in [
            (
                NumberFormat::Plain,
                "1234 commits",
                "2345 files changed",
                "+12345−6789",
            ),
            (
                NumberFormat::Comma,
                "1,234 commits",
                "2,345 files changed",
                "+12,345−6,789",
            ),
            (
                NumberFormat::Dot,
                "1.234 commits",
                "2.345 files changed",
                "+12.345−6.789",
            ),
        ] {
            number_format::set_for_frame(&ctx, format);
            let texts = painted(&d);
            for expected in [commits, files, lines, "no conflicts"] {
                assert!(
                    texts.iter().any(|text| text == expected),
                    "{format:?}: {expected:?} missing from {texts:?}"
                );
            }
        }
        d.deletions = None;
        assert!(!painted(&d).iter().any(|text| text.starts_with("+12.345")));
    }

    #[test]
    fn narrow_request_summary_keeps_the_grouped_diff_pair_visible_and_spoken() {
        let ctx = egui::Context::default();
        ctx.enable_accesskit();
        crate::ui::fonts::install(&ctx);
        theme::apply(&ctx, theme::ThemeId::Daylight, theme::Appearance::STILL);
        number_format::set_for_frame(&ctx, NumberFormat::Dot);
        let mut d = details(RequestState::Open);
        d.commits = Some(1_234);
        d.changed_files = Some(2_345);
        d.additions = Some(12_345);
        d.deletions = Some(6_789);
        let width = 250.0;
        let mut out = ctx.run_ui(
            egui::RawInput {
                screen_rect: Some(Rect::from_min_size(egui::Pos2::ZERO, vec2(width, 640.0))),
                ..Default::default()
            },
            |ui| body(ui, &d, 0, &mut Vec::new(), false),
        );
        out.textures_delta.clear();
        let (painted, clip) = out
            .shapes
            .iter()
            .find_map(|shape| match &shape.shape {
                egui::Shape::Text(text) if text.galley.text() == "+12.345−6.789" => {
                    Some((text.visual_bounding_rect(), shape.clip_rect))
                }
                _ => None,
            })
            .expect("the line pair is visible");
        assert!(
            clip.left() <= painted.left()
                && clip.right() >= painted.right()
                && painted.right() <= width,
            "{painted:?} outside {clip:?}"
        );
        let accesskit = out
            .platform_output
            .accesskit_update
            .expect("accessibility update");
        assert!(
            accesskit
                .nodes
                .iter()
                .any(|(_, node)| node.role() == egui::accesskit::Role::Label
                    && node.value() == Some("12.345 additions, 6.789 deletions"))
        );
    }

    /// Each text in `shape` with the colour of each of its sections.
    fn colours_of(shape: &egui::Shape, out: &mut Vec<(String, Vec<Color32>)>) {
        match shape {
            egui::Shape::Vec(v) => v.iter().for_each(|s| colours_of(s, out)),
            egui::Shape::Text(t) => out.push((
                t.galley.text().to_owned(),
                t.galley
                    .job
                    .sections
                    .iter()
                    .map(|s| s.format.color)
                    .collect(),
            )),
            _ => {}
        }
    }

    /// F3: a GitLab merge request is `!7` everywhere it is numbered; a GitHub pull request `#7`.
    #[test]
    fn requests_are_numbered_with_their_providers_sigil() {
        for (kind, sigil, other) in [
            (ForgeKind::GitLab, "!7", "#7"),
            (ForgeKind::GitHub, "#7", "!7"),
        ] {
            let mut tab = loaded_tab(RequestState::Open);
            let ground = Color32::BLACK;
            let list_frame = render(theme::ThemeId::Midnight, SCREEN, |ui| {
                list(ui, &mut tab, kind, ground, &mut Vec::new());
            });
            let detail_frame = render(theme::ThemeId::Midnight, SCREEN, |ui| {
                detail(ui, &mut tab, kind, &mut Vec::new());
            });
            for (name, frame) in [("list", &list_frame), ("detail", &detail_frame)] {
                assert!(frame.mentions(sigil), "{kind:?} {name} lacks {sigil}");
                assert!(!frame.mentions(other), "{kind:?} {name} shows {other}");
            }
        }
    }

    /// F5: while the details load there is nothing to approve or merge yet, and a draft is not
    /// approved at all.
    #[test]
    fn approving_waits_for_the_details_and_skips_drafts() {
        let mut tab = test_tab();
        tab.requests.selected = Some(7);
        let open = summary(RequestState::Open);
        assert!(approve_action(&tab, &open).is_none(), "no details yet");
        tab.requests.details = Some(Ok(Arc::new(details(RequestState::Open))));
        assert!(approve_action(&tab, &open).is_some());
        let mut draft = open;
        draft.draft = true;
        assert!(approve_action(&tab, &draft).is_none(), "drafts wait");
    }

    #[test]
    fn loading_details_leave_every_action_off_and_say_so() {
        let mut tab = test_tab();
        tab.requests.selected = Some(7);
        tab.requests.list = Some(Ok(Arc::from([summary(RequestState::Open)])));
        tab.requests.details_loading = true;
        let frame = render(theme::ThemeId::Midnight, SCREEN, |ui| {
            detail(ui, &mut tab, ForgeKind::GitHub, &mut Vec::new());
        });
        for name in ["Check out", "Approve", "Merge…"] {
            assert!(frame.off(name), "{name} is on while loading");
        }
        assert!(frame.mentions("Loading"), "{:?}", frame.texts);
    }

    /// F5: failed details show git's, or the host's, own message and a way to try again.
    #[test]
    fn failed_details_show_the_message_and_retry() {
        let mut tab = test_tab();
        tab.requests.selected = Some(7);
        tab.requests.list = Some(Ok(Arc::from([summary(RequestState::Open)])));
        tab.requests.details = Some(Err("connection timed out".into()));
        let frame = render(theme::ThemeId::Midnight, SCREEN, |ui| {
            detail(ui, &mut tab, ForgeKind::GitHub, &mut Vec::new());
        });
        assert!(frame.mentions("connection timed out"), "{:?}", frame.texts);
        assert!(frame.has("Retry"), "{:?}", frame.texts);
        assert!(frame.off("Approve"));
    }

    /// A 404 whose own words are just "Not Found" says not found once, after the CLI's state.
    #[test]
    fn a_plain_not_found_is_said_once() {
        let mut tab = test_tab();
        tab.requests.list = Some(Err(
            canopy_hosting::Error::NotFound("Not Found".into()).to_string()
        ));
        tab.requests.cli = Some(signed_out(ForgeKind::GitHub));
        let frame = render(theme::ThemeId::Midnight, SCREEN, |ui| {
            without_list(ui, &mut tab, ForgeKind::GitHub, &mut Vec::new());
        });
        assert!(
            frame.mentions(
                "Not signed in with the GitHub CLI. Not found, or the repository is private"
            ),
            "{:?}",
            frame.texts
        );
        let said: usize = frame
            .texts
            .iter()
            .map(|(t, _)| t.to_lowercase().matches("not found").count())
            .sum();
        assert_eq!(said, 1, "{:?}", frame.texts);
    }

    /// F6: when the list could not load, the view says why instead of "Select a ...".
    #[test]
    fn a_failed_list_is_explained() {
        let mut tab = test_tab();
        tab.requests.list = Some(Err("Not Found".into()));
        tab.requests.cli = Some(signed_out(ForgeKind::GitHub));
        let frame = render(theme::ThemeId::Midnight, SCREEN, |ui| {
            without_list(ui, &mut tab, ForgeKind::GitHub, &mut Vec::new());
        });
        assert!(
            !frame.mentions("Select a pull request"),
            "{:?}",
            frame.texts
        );
        assert!(frame.mentions("Not Found"), "{:?}", frame.texts);
        assert!(
            frame.mentions("Sign in to see pull requests"),
            "{:?}",
            frame.texts
        );
        assert!(
            frame.mentions("Not signed in with the GitHub CLI. Not Found"),
            "{:?}",
            frame.texts
        );
        assert!(frame.has("Open Accounts"), "{:?}", frame.texts);
    }

    /// #74: a host that cannot be reached is not a missing sign-in: the view says the list could
    /// not load, with git's own cause and Retry, even when the CLI is signed out.
    #[test]
    fn an_unreachable_host_is_not_asked_for_a_sign_in() {
        let mut tab = test_tab();
        let cause = canopy_hosting::Error::Network(
            "io: failed to lookup address information: Name or service not known".into(),
        )
        .to_string();
        tab.requests.list = Some(Err(cause));
        tab.requests.cli = Some(signed_out(ForgeKind::GitLab));
        let details = render(theme::ThemeId::Midnight, SCREEN, |ui| {
            without_list(ui, &mut tab, ForgeKind::GitLab, &mut Vec::new());
        });
        assert!(
            details.mentions("Could not load merge requests"),
            "{:?}",
            details.texts
        );
        assert!(!details.mentions("Sign in to see"), "{:?}", details.texts);
        assert!(details.mentions("Name or service not known"));
        let order: Vec<&str> = details
            .texts
            .iter()
            .map(|(t, _)| t.as_str())
            .filter(|t| *t == "Retry" || *t == "Open Accounts")
            .collect();
        assert_eq!(order, ["Retry"]);
        let list = render(theme::ThemeId::Midnight, SCREEN, |ui| {
            list(
                ui,
                &mut tab,
                ForgeKind::GitLab,
                Color32::TRANSPARENT,
                &mut Vec::new(),
            );
        });
        assert!(!list.mentions("Sign-in needed"), "{:?}", list.texts);
    }

    /// F2: the merge method's full name fits its trigger.
    #[test]
    fn the_merge_method_is_not_cut_short() {
        let mut tab = test_tab();
        let details = details(RequestState::Open);
        // The panes the view really has: wide, and the narrowest the details pane gets at 1024.
        for (width, method) in [560.0, 360.0, 300.0]
            .into_iter()
            .flat_map(|width| MergeMethod::ALL.map(|method| (width, method)))
        {
            tab.requests.merge_method = method;
            let frame = render(theme::ThemeId::Midnight, vec2(width, 400.0), |ui| {
                action_bar(
                    ui,
                    &mut tab,
                    ForgeKind::GitHub,
                    &details.summary,
                    Some(&details),
                    &mut Vec::new(),
                );
            });
            let shown = frame
                .texts
                .iter()
                .find(|(t, _)| t == method.label())
                .unwrap_or_else(|| panic!("{} not shown: {:?}", method.label(), frame.texts));
            assert!(!shown.1, "{} is cut short at {width}", method.label());
        }
    }

    /// The shapes one frame of `f` paints on a pane of `size`.
    fn painted(
        theme_id: theme::ThemeId,
        size: egui::Vec2,
        mut f: impl FnMut(&mut Ui),
    ) -> Vec<egui::epaint::ClippedShape> {
        let ctx = egui::Context::default();
        crate::ui::fonts::install(&ctx);
        theme::apply(&ctx, theme_id, theme::Appearance::STILL);
        let mut out = ctx.run_ui(
            egui::RawInput {
                screen_rect: Some(Rect::from_min_size(egui::Pos2::ZERO, size)),
                ..Default::default()
            },
            |ui| f(ui),
        );
        out.textures_delta.clear();
        out.shapes
    }

    /// The colour `text` is painted in, and the left edge it starts at.
    fn ink(shapes: &[egui::epaint::ClippedShape], text: &str) -> (Color32, f32) {
        fn find(shape: &egui::Shape, text: &str) -> Option<(Color32, f32)> {
            match shape {
                egui::Shape::Vec(v) => v.iter().find_map(|s| find(s, text)),
                egui::Shape::Text(t) if t.galley.text() == text => Some((
                    t.override_text_color.unwrap_or(t.fallback_color),
                    t.visual_bounding_rect().left(),
                )),
                _ => None,
            }
        }
        shapes
            .iter()
            .find_map(|c| find(&c.shape, text))
            .unwrap_or_else(|| panic!("{text:?} not painted"))
    }

    fn action_row(
        theme_id: theme::ThemeId,
        kind: ForgeKind,
        state: RequestState,
        width: f32,
        tab: &mut RepoTab,
    ) -> Vec<egui::epaint::ClippedShape> {
        let details = details(state);
        painted(theme_id, vec2(width, 400.0), |ui| {
            action_bar(
                ui,
                tab,
                kind,
                &details.summary,
                Some(&details),
                &mut Vec::new(),
            );
        })
    }

    /// #142: the header actions are one group of kit buttons with a single primary for the
    /// state: Check out while the request is open, Open on the host otherwise.
    #[test]
    fn the_action_row_has_one_primary_for_the_state() {
        for theme_id in theme::ThemeId::ALL {
            let mut tab = test_tab();
            let open = action_row(
                theme_id,
                ForgeKind::GitHub,
                RequestState::Open,
                560.0,
                &mut tab,
            );
            let merged = action_row(
                theme_id,
                ForgeKind::GitHub,
                RequestState::Merged,
                560.0,
                &mut tab,
            );
            let (check_out_open, _) = ink(&open, "Check out");
            let (host_open, _) = ink(&open, "Open on GitHub");
            let (check_out_merged, _) = ink(&merged, "Check out");
            let (host_merged, _) = ink(&merged, "Open on GitHub");
            let (copy, _) = ink(&open, "Copy link");
            let (more, _) = ink(&open, "More");
            // J6: an open request's primary is Merge… (in the merge box), so Check out is one
            // of the secondary group; a closed one leads with Open on GitHub.
            assert_ne!(
                host_merged, check_out_merged,
                "{theme_id:?}: a primary and a secondary"
            );
            assert_eq!(host_open, check_out_merged, "{theme_id:?}: the secondary");
            assert_eq!(
                [check_out_open, host_open, copy, more],
                [host_open; 4],
                "{theme_id:?}: one group"
            );
            // Left to right: the primary first.
            assert!(ink(&open, "Check out").1 < ink(&open, "Open on GitHub").1);
            assert!(ink(&merged, "Open on GitHub").1 < ink(&merged, "Check out").1);
            assert!(ink(&open, "Open on GitHub").1 < ink(&open, "Copy link").1);
            assert!(ink(&open, "Copy link").1 < ink(&open, "More").1);
        }
    }

    /// #142: nothing says where the credential came from while the CLI's sign-in works.
    #[test]
    fn no_credential_line_while_the_sign_in_works() {
        let mut tab = test_tab();
        tab.requests.cli = Some(Ok(crate::hosting::demo_account()));
        let frame = render(theme::ThemeId::Midnight, vec2(560.0, 400.0), |ui| {
            let details = details(RequestState::Open);
            action_bar(
                ui,
                &mut tab,
                ForgeKind::GitHub,
                &details.summary,
                Some(&details),
                &mut Vec::new(),
            );
        });
        for word in ["token", "credential", "Using", "sign-in"] {
            assert!(!frame.mentions(word), "shows {word}: {:?}", frame.texts);
        }
    }

    /// #136: a CLI that is not installed, signed out, short of a scope or failing says so once,
    /// where the missing sign-in is reported, with what the CLI printed when it failed. The
    /// command that signs in is on the Accounts page the notice opens.
    #[test]
    fn why_the_cli_gave_no_credential_is_in_the_warning() {
        let kind = ForgeKind::GitHub;
        // Titled as Settings → Accounts words each state.
        for (error, title) in [
            (
                CliError::NotInstalled { kind },
                "The GitHub CLI is not installed",
            ),
            (
                CliError::SignedOut {
                    kind,
                    host: "github.com".into(),
                },
                "Not signed in with the GitHub CLI",
            ),
            (
                CliError::MissingScope {
                    kind,
                    host: "github.com".into(),
                    user: Some("octocat".into()),
                    scope: "repo",
                },
                "Signed in as octocat with the GitHub CLI, without the repo scope",
            ),
            (
                CliError::Failed {
                    kind,
                    message: "it took longer than 10 seconds".into(),
                },
                "The GitHub CLI could not be used",
            ),
        ] {
            let mut tab = test_tab();
            tab.requests.cli = Some(Err(error.clone()));
            let problem = credential_problem(&tab).unwrap();
            assert_eq!(problem.title, title);
            assert!(problem.text.contains("you can read it"), "{}", problem.text);
            assert!(!problem.text.contains('`'), "{}", problem.text);
            assert!(!problem.text.contains(title), "{}", problem.text);
            assert_eq!(
                problem.text.contains("it took longer than 10 seconds"),
                matches!(error, CliError::Failed { .. }),
                "{}",
                problem.text
            );
        }
    }

    /// Without a sign-in the host refuses all three, so none is offered; before the CLI has
    /// answered they stay available.
    #[test]
    fn a_missing_sign_in_turns_off_approve_and_merge() {
        let details = details(RequestState::Open);
        for (cli, offered) in [
            (None, true),
            (Some(Ok(crate::hosting::demo_account())), true),
            (Some(signed_out(ForgeKind::GitHub)), false),
        ] {
            let mut tab = test_tab();
            tab.requests.cli = cli;
            tab.requests.details = Some(Ok(Arc::new(details.clone())));
            assert_eq!(approve_action(&tab, &details.summary).is_some(), offered);
            assert_eq!(
                merge_blocker(&tab, &details.summary, Some(&details)),
                (!offered).then_some(Blocker::quiet(NEEDS_SIGN_IN))
            );
        }
    }

    /// #142: a missing or refused sign-in shows as a warning with its fix, and the fix opens
    /// Settings at Accounts.
    #[test]
    fn a_missing_or_refused_sign_in_is_shown_with_its_fix() {
        for (rejected, cli) in [
            (false, signed_out(ForgeKind::GitHub)),
            // A host that wants a sign-in refuses an anonymous read; there is nothing to replace.
            (true, signed_out(ForgeKind::GitHub)),
            (true, Ok(crate::hosting::demo_account())),
        ] {
            let fix = "Open Accounts";
            let mut tab = test_tab();
            tab.requests.cli = Some(cli);
            tab.requests.token_rejected = rejected;
            let details = details(RequestState::Open);
            let mut actions = Vec::new();
            let ctx = egui::Context::default();
            crate::ui::fonts::install(&ctx);
            theme::apply(&ctx, theme::ThemeId::Midnight, theme::Appearance::STILL);
            ctx.enable_accesskit();
            let mut run = |events: Vec<egui::Event>, actions: &mut Vec<Action>| {
                let mut out = ctx.run_ui(
                    egui::RawInput {
                        screen_rect: Some(Rect::from_min_size(
                            egui::Pos2::ZERO,
                            vec2(560.0, 700.0),
                        )),
                        events,
                        ..Default::default()
                    },
                    |ui| {
                        action_bar(
                            ui,
                            &mut tab,
                            ForgeKind::GitHub,
                            &details.summary,
                            Some(&details),
                            actions,
                        );
                    },
                );
                out.textures_delta.clear();
                out.platform_output.accesskit_update
            };
            let _ = run(Vec::new(), &mut actions);
            let nodes = run(Vec::new(), &mut actions).expect("accesskit").nodes;
            let button = nodes
                .iter()
                .find(|(_, n)| n.label() == Some(fix))
                .unwrap_or_else(|| panic!("no {fix:?} button"));
            let b = button.1.bounds().expect("bounds");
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
            assert!(
                actions
                    .iter()
                    .any(|a| matches!(a, Action::SettingsAt(Section::Accounts))),
                "{fix}: {actions:?}"
            );
        }
    }

    #[test]
    fn merge_controls_fit_a_narrow_details_pane() {
        let ctx = egui::Context::default();
        crate::ui::fonts::install(&ctx);
        theme::apply(&ctx, theme::ThemeId::Midnight, theme::Appearance::STILL);
        let (worker, _, _) = Worker::detached();
        let mut tab = RepoTab::with_worker(
            "fixture".into(),
            100,
            crate::settings::DiffPrefs::default(),
            worker,
        );
        let details = details(RequestState::Open);
        let mut output = ctx.run_ui(
            egui::RawInput {
                screen_rect: Some(Rect::from_min_size(egui::Pos2::ZERO, vec2(196.0, 700.0))),
                ..Default::default()
            },
            |ui| {
                action_bar(
                    ui,
                    &mut tab,
                    ForgeKind::GitHub,
                    &details.summary,
                    Some(&details),
                    &mut Vec::new(),
                );
            },
        );
        output.textures_delta.clear();
        let merge = output
            .shapes
            .iter()
            .find_map(|shape| {
                if let egui::Shape::Text(text) = &shape.shape
                    && text.galley.text().contains("Merge…")
                {
                    Some((text.visual_bounding_rect(), shape.clip_rect))
                } else {
                    None
                }
            })
            .expect("merge control");
        assert!(
            merge.1.contains_rect(merge.0),
            "merge control {:?} outside {:?}",
            merge.0,
            merge.1
        );
    }

    #[test]
    fn refreshed_request_selection_preserves_action_eligibility() {
        let (worker, _, _) = Worker::detached();
        let mut tab = RepoTab::with_worker(
            "fixture".into(),
            100,
            crate::settings::DiffPrefs::default(),
            worker,
        );
        tab.requests.selected = Some(7);
        tab.requests.list = Some(Ok(Arc::from([summary(RequestState::Open)])));
        for state in [
            RequestState::Open,
            RequestState::Closed,
            RequestState::Merged,
        ] {
            tab.requests.details = Some(Ok(Arc::new(details(state))));
            let request = selected_summary(&tab).expect("selected request");
            assert_eq!(request.state, state);
            assert_eq!(
                approve_action(&tab, request).is_some(),
                state == RequestState::Open
            );
            for kind in [ForgeKind::GitHub, ForgeKind::GitLab] {
                let detail = details(state);
                assert_eq!(
                    merge_confirmation(&tab, kind, request, Some(&detail)).is_some(),
                    state == RequestState::Open
                );
            }
        }
        let mut other = details(RequestState::Closed);
        other.summary.number = 8;
        tab.requests.details = Some(Ok(Arc::new(other)));
        assert_eq!(
            selected_summary(&tab).expect("list fallback").state,
            RequestState::Open
        );
        tab.requests.details = Some(Err("offline".into()));
        assert_eq!(selected_summary(&tab).expect("error fallback").number, 7);
        tab.requests.selected = Some(99);
        assert!(selected_summary(&tab).is_none());
    }

    #[test]
    fn request_shortcuts_use_the_displayed_state_after_details_refresh() {
        let (worker, _, _) = Worker::detached();
        let mut tab = RepoTab::with_worker(
            "fixture".into(),
            100,
            crate::settings::DiffPrefs::default(),
            worker,
        );
        tab.requests.selected = Some(7);
        tab.requests.list = Some(Ok(Arc::from([summary(RequestState::Open)])));
        tab.requests.details = Some(Ok(Arc::new(details(RequestState::Merged))));
        let request = selected_summary(&tab).expect("selected request");
        assert!(approve_action(&tab, request).is_none());
        assert!(
            merge_confirmation(
                &tab,
                ForgeKind::GitHub,
                request,
                tab.requests
                    .details
                    .as_ref()
                    .unwrap()
                    .as_ref()
                    .ok()
                    .map(Arc::as_ref)
            )
            .is_none()
        );
    }

    /// #271: a branch name can hold characters that hide or reorder text. The header, the row's
    /// tooltip and the merge question show it cleaned; the request keeps the raw name, which
    /// checkout needs.
    #[test]
    fn branch_names_are_cleaned_for_display_only() {
        let mut tab = test_tab();
        let mut d = details(RequestState::Open);
        d.summary.source_branch = "fix\u{202E}gnp.exe".into();
        d.summary.target_branch = "main\u{2066}".into();
        tab.requests.selected = Some(7);
        tab.requests.list = Some(Ok(Arc::from([d.summary.clone()])));
        tab.requests.details = Some(Ok(Arc::new(d.clone())));
        let frame = render(theme::ThemeId::Midnight, SCREEN, |ui| {
            detail(ui, &mut tab, ForgeKind::GitHub, &mut Vec::new());
        });
        assert!(frame.has("fixgnp.exe"), "{:?}", frame.texts);
        assert!(frame.has("main"), "{:?}", frame.texts);
        assert!(
            !frame.mentions("\u{202E}") && !frame.mentions("\u{2066}"),
            "{:?}",
            frame.texts
        );
        assert_eq!(branch_line(&d.summary), "fixgnp.exe → main");
        let Some(Dialog::ConfirmHost { body, .. }) =
            merge_confirmation(&tab, ForgeKind::GitHub, &d.summary, Some(&d))
        else {
            panic!("a merge question");
        };
        assert!(body.contains("(fixgnp.exe) into main on"), "{body}");
        let Some(Ok(list)) = &tab.requests.list else {
            panic!("the list")
        };
        assert_eq!(
            list[0].source_branch, "fix\u{202E}gnp.exe",
            "checkout keeps the raw name"
        );
    }

    fn check(state: CheckState) -> canopy_hosting::Check {
        canopy_hosting::Check {
            name: "build".into(),
            state,
            url: None,
        }
    }

    fn review(author: &str, state: &str) -> canopy_hosting::Review {
        canopy_hosting::Review {
            author: author.into(),
            state: state.into(),
        }
    }

    /// F11: the two branch names keep their whole width while the row has it, and share the
    /// room fairly when it does not.
    /// F9: a row shows its labels and, once the request has been opened, its checks and review.
    #[test]
    fn a_row_carries_labels_checks_and_review() {
        let mut tab = loaded_tab(RequestState::Open);
        let mut open = details(RequestState::Open);
        open.summary.labels = vec!["bug".into(), "linux".into()];
        open.checks = vec![check(CheckState::Success), check(CheckState::Failure)];
        open.reviews = vec![review("maya", CHANGES_REQUESTED)];
        tab.requests.list = Some(Ok(Arc::from([open.summary.clone()])));
        let ctx_frame = |tab: &mut RepoTab, remember: bool| {
            let details = open.clone();
            render(theme::ThemeId::Midnight, SCREEN, |ui| {
                if remember {
                    remember_signals(ui.ctx(), tab, &details);
                }
                list(ui, tab, ForgeKind::GitHub, Color32::BLACK, &mut Vec::new());
            })
        };
        let unseen = ctx_frame(&mut tab, false);
        assert!(
            unseen.has("bug") && unseen.has("linux"),
            "{:?}",
            unseen.texts
        );
        assert!(
            !unseen.has(icon::X_CIRCLE),
            "checks shown before they are known"
        );
        // The memory lives in the context, so remember and draw in one frame.
        let seen = ctx_frame(&mut tab, true);
        let seen_again = ctx_frame(&mut tab, true);
        for frame in [&seen, &seen_again] {
            assert!(frame.has(icon::X_CIRCLE), "{:?}", frame.texts);
            assert!(frame.has(icon::NOTE_PENCIL), "{:?}", frame.texts);
        }
    }

    #[test]
    fn checks_and_reviews_become_row_signals() {
        let mut d = details(RequestState::Open);
        assert_eq!(
            Signals::of(&d),
            Signals {
                ci: None,
                review: None
            }
        );
        d.checks = vec![check(CheckState::Success), check(CheckState::Pending)];
        d.reviews = vec![review("a", "Commented"), review("b", "Approved")];
        assert_eq!(
            Signals::of(&d),
            Signals {
                ci: Some(Ci::Running {
                    pending: 1,
                    total: 2
                }),
                review: Some(Verdict::Approved)
            }
        );
        d.checks.push(check(CheckState::Failure));
        d.reviews.push(review("c", CHANGES_REQUESTED));
        assert_eq!(
            Signals::of(&d),
            Signals {
                ci: Some(Ci::Failing {
                    failed: 1,
                    total: 3
                }),
                review: Some(Verdict::ChangesRequested)
            }
        );
    }

    #[test]
    fn a_rollup_becomes_row_signals() {
        let signals = |checks, review| {
            Signals::of_rollup(Rollup {
                checks,
                review,
                comment_count: None,
            })
        };
        assert_eq!(
            signals(Some(CheckState::Failure), Some(ReviewDecision::Required)),
            Signals {
                ci: Some(Ci::Overall(CheckState::Failure)),
                review: Some(Verdict::Required)
            }
        );
        // A neutral state (a skipped or manual pipeline) claims nothing.
        assert_eq!(
            signals(Some(CheckState::Neutral), None),
            Signals {
                ci: None,
                review: None
            }
        );
        let said = |s: Signals| -> Vec<String> { s.glyphs().into_iter().map(|g| g.2).collect() };
        assert_eq!(
            said(signals(
                Some(CheckState::Success),
                Some(ReviewDecision::ChangesRequested)
            )),
            ["Checks passed", CHANGES_REQUESTED]
        );
        assert_eq!(
            said(signals(
                Some(CheckState::Pending),
                Some(ReviewDecision::Approved)
            )),
            ["Checks running", "Approved"]
        );
        assert_eq!(
            said(signals(None, Some(ReviewDecision::Required))),
            ["Review required"]
        );
    }

    /// Rollup (requests F2): with a token every row shows its checks and review straight from
    /// the list, opened or not; where the list says nothing, what the details said fills in.
    #[test]
    fn rows_show_the_lists_rollup_and_details_fill_its_gaps() {
        let mut tab = loaded_tab(RequestState::Open);
        let mut open = details(RequestState::Open);
        open.checks = vec![check(CheckState::Success)];
        open.reviews = vec![review("maya", "Approved")];
        let mut seven = open.summary.clone();
        seven.rollup = Some(Rollup {
            checks: Some(CheckState::Failure),
            review: None,
            comment_count: None,
        });
        let mut eight = summary(RequestState::Open);
        eight.number = 8;
        eight.title = "Second".into();
        eight.rollup = Some(Rollup {
            checks: Some(CheckState::Pending),
            review: Some(ReviewDecision::Required),
            comment_count: None,
        });
        let mut draw = |rows: Vec<RequestSummary>| {
            tab.requests.list = Some(Ok(Arc::from(rows)));
            render(theme::ThemeId::Midnight, SCREEN, |ui| {
                remember_signals(ui.ctx(), &tab, &open);
                list(
                    ui,
                    &mut tab,
                    ForgeKind::GitHub,
                    Color32::BLACK,
                    &mut Vec::new(),
                );
            })
        };
        let frame = draw(vec![seven, eight]);
        // #8 was never opened: its glyphs come from the list.
        assert!(frame.has(icon::CIRCLE_DASHED), "{:?}", frame.texts);
        assert!(frame.has(icon::USER_CIRCLE_DASHED), "{:?}", frame.texts);
        // #7: the list's failed checks stand over older details; its review comes from them.
        assert!(frame.has(icon::X_CIRCLE), "{:?}", frame.texts);
        assert!(!frame.has(icon::CHECK_CIRCLE), "{:?}", frame.texts);
        assert!(frame.has(icon::THUMBS_UP), "{:?}", frame.texts);
        // Without a rollup (no token) the row shows what its details said, as before.
        let frame = draw(vec![open.summary.clone()]);
        assert!(frame.has(icon::CHECK_CIRCLE), "{:?}", frame.texts);
        assert!(frame.has(icon::THUMBS_UP), "{:?}", frame.texts);
        assert!(!frame.has(icon::X_CIRCLE), "{:?}", frame.texts);
        // A request nothing is known about (no rollup, never opened) says so instead of showing
        // what a request without checks shows.
        let mut nine = summary(RequestState::Open);
        nine.number = 9;
        let frame = draw(vec![nine]);
        assert!(frame.has(icon::QUESTION), "{:?}", frame.texts);
        let mut ten = summary(RequestState::Open);
        ten.number = 10;
        ten.rollup = Some(Rollup {
            checks: None,
            review: None,
            comment_count: None,
        });
        let frame = draw(vec![ten]);
        assert!(
            !frame.has(icon::QUESTION),
            "a rollup of nothing is known: {:?}",
            frame.texts
        );
    }

    /// F6: with the list failed, the reason and the way out are said in one place.
    #[test]
    fn a_failed_list_offers_its_retry_once() {
        let mut tab = on_github(test_tab());
        tab.requests.list = Some(Err("Bad Gateway".into()));
        let (frame, _) = whole(&mut tab, SCREEN);
        for once in ["Retry", "Bad Gateway"] {
            let times = frame.texts.iter().filter(|(t, _)| t == once).count();
            assert_eq!(times, 1, "{once}: {:?}", frame.texts);
        }
    }

    /// #197: the end of a list the host holds more of asks for the next page by itself, with a
    /// spinner and no button, except while one is on its way or after a failure.
    #[test]
    fn the_end_of_the_list_loads_the_next_page_by_itself() {
        let mut tab = tab_with(vec![request(3, "Request", "sam", "")]);
        tab.requests.more = true;
        let end = |tab: &mut RepoTab| {
            let mut actions = Vec::new();
            let frame = render(theme::ThemeId::Midnight, SCREEN, |ui| {
                list(ui, tab, ForgeKind::GitHub, Color32::BLACK, &mut actions);
            });
            let asked = actions
                .iter()
                .any(|a| matches!(a, Action::LoadMoreRequests));
            let spinning = frame
                .nodes
                .iter()
                .any(|(name, _)| name == "Loading more pull requests");
            (asked, spinning)
        };
        assert_eq!(end(&mut tab), (true, true));
        tab.requests.loading_more = true;
        assert_eq!(end(&mut tab), (false, true));
        tab.requests.loading_more = false;
        tab.requests.more_failed = true;
        assert_eq!(end(&mut tab), (false, false));
        tab.requests.more_failed = false;
        tab.requests.more = false;
        assert_eq!(end(&mut tab), (false, false));
    }

    /// F7: the first load shows placeholder rows, not a spinner and a sentence.
    #[test]
    fn the_first_load_shows_placeholder_rows() {
        let mut tab = test_tab();
        tab.requests.loading = true;
        let frame = render(theme::ThemeId::Midnight, SCREEN, |ui| {
            list(
                ui,
                &mut tab,
                ForgeKind::GitHub,
                Color32::BLACK,
                &mut Vec::new(),
            );
        });
        assert!(
            frame.nodes.iter().any(|(name, _)| name == "Loading"),
            "{:?}",
            frame.nodes
        );
        assert!(
            !frame.mentions("Loading pull requests"),
            "{:?}",
            frame.texts
        );
    }

    /// F1: a draft or a conflicted request cannot be merged, and says why where it can be read.
    #[test]
    fn a_blocked_merge_says_why_in_the_pane() {
        let mut tab = test_tab();
        let mut draft = details(RequestState::Open);
        draft.summary.draft = true;
        let mut conflicted = details(RequestState::Open);
        conflicted.mergeable = Some(false);
        for (details, said) in [
            (&draft, "mark it ready for review"),
            (&conflicted, "resolve them on its branch"),
        ] {
            tab.requests.details = Some(Ok(Arc::new(details.clone())));
            let frame = render(theme::ThemeId::Midnight, SCREEN, |ui| {
                action_bar(
                    ui,
                    &mut tab,
                    ForgeKind::GitHub,
                    &details.summary,
                    Some(details),
                    &mut Vec::new(),
                );
            });
            assert!(frame.off("Merge…"));
            assert!(frame.mentions(said), "{said}: {:?}", frame.texts);
        }
        // A draft is not approved either.
        assert!(approve_action(&tab, &draft.summary).is_none());
    }

    /// F1: failed checks and a review asking for changes keep the merge possible but never
    /// make it the invitation: it is a warned secondary button, and the dialog says so.
    #[test]
    fn failing_checks_and_requested_changes_warn_before_a_merge() {
        let mut tab = test_tab();
        let mut risky = details(RequestState::Open);
        risky.checks = vec![check(CheckState::Success), check(CheckState::Failure)];
        risky.reviews = vec![review("maya", CHANGES_REQUESTED)];
        tab.requests.selected = Some(7);
        tab.requests.details = Some(Ok(Arc::new(risky.clone())));
        let risks = merge_risks(&risky);
        assert_eq!(risks[0], (Tone::Danger, "1 of 2 checks failed".to_owned()));
        assert_eq!(
            risks[1],
            (Tone::Danger, "Changes requested by maya".to_owned())
        );
        assert_eq!(risk_note(&risks).map(|n| n.tone), Some(Tone::Danger));
        let Some(Dialog::ConfirmHost {
            body,
            confirm,
            danger,
            ..
        }) = merge_confirmation(&tab, ForgeKind::GitHub, &risky.summary, Some(&risky))
        else {
            panic!("a risky merge can still be confirmed");
        };
        assert_eq!(confirm, "Merge anyway");
        assert!(danger);
        assert!(body.starts_with("1 of 2 checks failed"), "{body}");
        let frame = render(theme::ThemeId::Midnight, SCREEN, |ui| {
            action_bar(
                ui,
                &mut tab,
                ForgeKind::GitHub,
                &risky.summary,
                Some(&risky),
                &mut Vec::new(),
            );
        });
        assert!(!frame.off("Merge…"), "still possible");
        assert!(frame.mentions("1 of 2 checks failed"), "{:?}", frame.texts);
        // A clean request merges as before.
        let clean = details(RequestState::Open);
        tab.requests.details = Some(Ok(Arc::new(clean.clone())));
        assert_eq!(merge_risks(&clean), Vec::new());
        let Some(Dialog::ConfirmHost {
            confirm, danger, ..
        }) = merge_confirmation(&tab, ForgeKind::GitHub, &clean.summary, Some(&clean))
        else {
            panic!("a clean merge is confirmed");
        };
        assert_eq!(confirm, "Merge");
        assert!(!danger);
    }

    #[test]
    fn capped_reviews_show_the_provider_verdict_separately_from_history() {
        let mut d = details(RequestState::Open);
        d.reviews = vec![review("maya", "Approved")];
        d.incomplete.reviews = true;
        d.current_review_decision = Some(ReviewDecision::Required);
        assert_eq!(Signals::of(&d).review, None, "do not cache it in the list");
        assert!(
            merge_risks(&d)
                .iter()
                .any(|(_, line)| line == "Review required")
        );
        let frame = render(theme::ThemeId::Midnight, SCREEN, |ui| {
            body(ui, &d, 0, &mut Vec::new(), false);
        });
        for words in [
            "Incomplete lists: reviews",
            "Current review: Review required",
            "Reviews from loaded pages",
            "maya: Approved",
        ] {
            assert!(frame.mentions(words), "{words}: {:?}", frame.texts);
        }
    }

    #[test]
    fn incomplete_details_warn_without_treating_loaded_reviews_as_current() {
        let mut d = details(RequestState::Open);
        d.checks = vec![check(CheckState::Success), check(CheckState::Failure)];
        d.reviews = vec![review("maya", CHANGES_REQUESTED)];
        d.incomplete = canopy_hosting::DetailsIncomplete {
            checks: true,
            reviews: true,
            comments: true,
        };
        assert_eq!(
            Signals::of(&d),
            Signals {
                ci: None,
                review: None
            }
        );
        assert_eq!(
            merge_risks(&d),
            [
                (Tone::Warning, "Some checks or reviews are missing".into()),
                (Tone::Danger, "1 of 2 loaded checks failed".into()),
            ]
        );
        for theme in [theme::ThemeId::Midnight, theme::ThemeId::Observatory] {
            let frame = render(theme, SCREEN, |ui| body(ui, &d, 0, &mut Vec::new(), false));
            assert!(
                frame.mentions("Incomplete lists: checks, reviews, comments"),
                "{:?}",
                frame.texts
            );
            assert!(
                frame.mentions("Reviews from loaded pages"),
                "{:?}",
                frame.texts
            );
        }
    }

    /// KPL-F6 (V22): the checks line's icon is red, amber or green by the checks' state.
    #[test]
    fn the_checks_line_is_toned_by_their_state() {
        let tone = |failed, pending| checks_summary(failed, pending, 4).1;
        assert_eq!(tone(1, 2), Meaning::ChecksFailed);
        assert_eq!(tone(0, 2), Meaning::ChecksRunning);
        assert_eq!(tone(0, 0), Meaning::ChecksPassed);
        assert_eq!(checks_summary(0, 0, 4).2, "All 4 checks passed");
    }

    /// The request list is resized by the kit's split handle, like every other pane
    /// split: it sits on the list's edge (where Deeper's cards meet), keeps a saved width, and
    /// moves with the arrow keys.
    #[test]
    fn the_list_split_handle_keeps_a_saved_width_and_resizes_from_the_keyboard() {
        let ctx = egui::Context::default();
        crate::ui::fonts::install(&ctx);
        theme::apply(&ctx, theme::ThemeId::Midnight, theme::Appearance::STILL);
        let mut tab = test_tab();
        let forge = canopy_core::forge::Forge::parse("https://github.com/acme/widgets.git", &[])
            .expect("a GitHub remote");
        tab.forges = vec![("origin".to_owned(), forge)];
        let panel = Id::new(LIST_PANEL);
        // Saved by an earlier run: 300 points wide.
        ctx.data_mut(|d| {
            d.insert_persisted(
                panel,
                egui::containers::panel::PanelState {
                    outer_rect: Rect::from_min_size(egui::Pos2::ZERO, vec2(300.0, 600.0)),
                },
            );
        });
        let mut t = 0.0;
        let mut frame = |events: Vec<egui::Event>, tab: &mut RepoTab| {
            t += 0.05;
            let mut shown = None;
            let mut output = ctx.run_ui(
                egui::RawInput {
                    screen_rect: Some(Rect::from_min_size(egui::Pos2::ZERO, vec2(1200.0, 700.0))),
                    time: Some(t),
                    events,
                    ..Default::default()
                },
                |ui| {
                    shown = show(ui, tab, true, &mut Vec::new())
                        .map(|(list, handle)| (list, ui.ctx().read_response(handle)));
                },
            );
            output.textures_delta.clear();
            shown.expect("the list is shown")
        };
        let (list, handle) = frame(Vec::new(), &mut tab);
        assert!((list.width() - 300.0).abs() < 1.0, "{list:?}");
        let handle = handle.expect("the handle is shown");
        assert!((handle.rect.center().x - list.right()).abs() < 1.0);

        ctx.memory_mut(|m| m.request_focus(handle.id));
        let right = vec![egui::Event::Key {
            key: egui::Key::ArrowRight,
            physical_key: None,
            pressed: true,
            repeat: false,
            modifiers: egui::Modifiers::NONE,
        }];
        frame(right, &mut tab);
        let (list, _) = frame(Vec::new(), &mut tab);
        let wanted = 300.0 + split::KEY_STEP;
        assert!((list.width() - wanted).abs() < 1.0, "{list:?}");
        let saved = egui::containers::panel::PanelState::load(&ctx, panel).expect("saved");
        assert!((saved.size().x - wanted).abs() < 1.0, "{saved:?}");
    }

    // ---------------------------------------------------------------------- number, preview, view

    fn request(number: u64, title: &str, author: &str, description: &str) -> RequestSummary {
        RequestSummary {
            number,
            title: title.into(),
            author: author.into(),
            source_branch: format!("topic-{number}"),
            target_branch: "release-branch".into(),
            updated_at: 1_000 - i64::try_from(number).unwrap_or(0),
            created_at: i64::try_from(number).unwrap_or(0),
            description: description.into(),
            ..summary(RequestState::Open)
        }
    }

    fn tab_with(rows: Vec<RequestSummary>) -> RepoTab {
        let mut tab = test_tab();
        tab.requests.list = Some(Ok(rows.into()));
        tab
    }

    #[test]
    fn a_row_leads_with_its_number_shows_a_preview_and_no_branches() {
        let mut tab = tab_with(vec![
            request(
                7,
                "Add keyboard help",
                "ann",
                "Explains the single-key shortcuts.",
            ),
            request(8, "Tidy settings", "bob", ""),
        ]);
        let frame = render(theme::ThemeId::Midnight, SCREEN, |ui| {
            list(
                ui,
                &mut tab,
                ForgeKind::GitHub,
                Color32::BLACK,
                &mut Vec::new(),
            );
        });
        assert!(frame.has("#7 Add keyboard help"), "{:?}", frame.texts);
        assert!(frame.has("#8 Tidy settings"), "{:?}", frame.texts);
        assert!(
            frame.has("Explains the single-key shortcuts."),
            "{:?}",
            frame.texts
        );
        assert!(
            frame.mentions("ann  ·  "),
            "author and age on the second line"
        );
        assert!(
            !frame.mentions("topic-7") && !frame.mentions("release-branch") && !frame.mentions("→"),
            "the branch line is gone from the row: {:?}",
            frame.texts
        );
        let described = frame
            .nodes
            .iter()
            .find(|(name, _)| name.starts_with("Open pull request #7 Add keyboard help by ann"))
            .unwrap_or_else(|| panic!("no row named for #7: {:?}", frame.nodes));
        assert!(described.0.contains("Explains the single-key shortcuts."));
        let plain = frame
            .nodes
            .iter()
            .find(|(name, _)| name.starts_with("Open pull request #8"))
            .expect("a row for #8");
        assert!(
            !plain.0.contains(". "),
            "no description, nothing extra: {}",
            plain.0
        );
    }

    #[test]
    fn a_long_title_wraps_to_two_lines_before_it_is_cut_and_a_description_adds_height() {
        let ctx = kit::testkit::ctx();
        let kinds = ForgeKind::GitHub;
        let long_title =
            "Stream large diffs through the virtual list without materialising every hunk";
        let very_long = "word ".repeat(80);
        let measure = |title: &str, description: &str, width: f32| {
            let mut out = None;
            let r = request(12, title, "ann", description);
            kit::testkit::frame(&ctx, Vec::new(), |ui| {
                out = Some(RowLayout::new(
                    ui.painter(),
                    &r,
                    kinds,
                    2,
                    width,
                    0,
                    RequestDensity::Comfortable,
                ));
            });
            out.expect("laid out")
        };
        let base = RowKind::Request.height();
        let short = measure("Fix it", "", 480.0);
        assert_eq!(short.title.rows.len(), 1);
        assert!(!short.title.elided);
        assert!(
            (short.height - base).abs() < f32::EPSILON,
            "a plain row keeps its height"
        );
        assert!(short.description.is_none());

        let wide = measure(long_title, "", 700.0);
        assert_eq!(
            wide.title.rows.len(),
            1,
            "it fits on one line when there is room"
        );
        let narrow = measure(long_title, "", 400.0);
        assert_eq!(narrow.title.rows.len(), 2, "else it takes a second line");
        assert!(!narrow.title.elided, "and is not cut while it fits in two");
        assert!(narrow.height > wide.height);
        let cut = measure(&very_long, "", 400.0);
        assert_eq!(cut.title.rows.len(), 2);
        assert!(
            cut.title.elided,
            "only a title that fills both lines is cut"
        );

        let described = measure("Fix it", &"Explains why. ".repeat(40), 480.0);
        let description = described.description.as_ref().expect("a description");
        assert_eq!(description.rows.len(), 2, "at most two lines of it");
        assert!(description.elided, "with an ellipsis at the end");
        assert!(described.height > base, "the row grows to hold it");
    }

    #[test]
    fn the_visible_rows_follow_the_heights_they_have() {
        let heights = [64.0, 100.0, 64.0, 64.0, 100.0];
        let span = |top, min, max| visible_span(&heights, top, egui::Rangef::new(min, max));
        let all = span(0.0, 0.0, 1_000.0);
        assert_eq!((all.range.clone(), all.before, all.after), (0..5, 0.0, 0.0));
        // Rows 1 and 2 are in a window of 70..200; the first is above, the rest below.
        let middle = span(0.0, 70.0, 200.0);
        assert_eq!(middle.range, 1..3);
        assert_eq!((middle.before, middle.after), (64.0, 164.0));
        // The list's top is above the window by what has scrolled.
        let scrolled = span(-300.0, 0.0, 100.0);
        assert_eq!(
            scrolled.range.start, 4,
            "only the last row is still in view"
        );
        assert!(span(0.0, 0.0, 0.0).range.is_empty());
        assert!(
            visible_span(&[], 0.0, egui::Rangef::new(0.0, 100.0))
                .range
                .is_empty()
        );
    }

    #[test]
    fn the_list_shows_what_the_view_keeps_in_the_order_it_asks_for() {
        let mut rows = vec![
            request(
                31,
                "Stream large diffs",
                "lucia",
                "Large diffs no longer allocate.",
            ),
            request(12, "Add keyboard help", "maya", ""),
            request(27, "Fix the graph lanes", "sam", "Closes #12"),
        ];
        // The host lists them most recently updated first.
        for (row, updated) in rows.iter_mut().zip([900, 800, 700]) {
            row.updated_at = updated;
        }
        let mut tab = tab_with(rows);
        let numbers_shown = |tab: &mut RepoTab| {
            let frame = render(theme::ThemeId::Midnight, SCREEN, |ui| {
                list(ui, tab, ForgeKind::GitHub, Color32::BLACK, &mut Vec::new());
            });
            let order: Vec<String> = frame
                .texts
                .iter()
                .filter(|(t, _)| t.starts_with('#'))
                .map(|(t, _)| t.split(' ').next().unwrap_or_default().to_owned())
                .collect();
            (order, tab.requests.shown.clone())
        };
        let (order, shown) = numbers_shown(&mut tab);
        assert_eq!(order, ["#31", "#12", "#27"]);
        assert_eq!(shown, Some(vec![31, 12, 27]), "the host's order by default");

        tab.request_view.sort = RequestSort::Number;
        let (order, shown) = numbers_shown(&mut tab);
        assert_eq!(order, ["#12", "#27", "#31"]);
        assert_eq!(
            shown,
            Some(vec![12, 27, 31]),
            "the arrow keys walk this order"
        );

        tab.request_view.text = "allocate".into();
        let (order, shown) = numbers_shown(&mut tab);
        assert_eq!(order, ["#31"], "the description is searched");
        assert_eq!(shown, Some(vec![31]));

        tab.request_view.text.clear();
        tab.request_view.author = Some("sam".into());
        let (order, _) = numbers_shown(&mut tab);
        assert_eq!(order, ["#27"]);
    }

    /// `tab` with a GitHub remote, so the whole view shows.
    fn on_github(mut tab: RepoTab) -> RepoTab {
        tab.forges = vec![(
            "origin".to_owned(),
            canopy_core::forge::Forge::parse("https://github.com/acme/widgets.git", &[])
                .expect("a GitHub remote"),
        )];
        tab
    }

    /// The whole view at `size`, and whether it is split into the list and the details.
    fn whole(tab: &mut RepoTab, size: egui::Vec2) -> (Frame, bool) {
        let mut split = false;
        let frame = render(theme::ThemeId::Midnight, size, |ui| {
            split = show(ui, tab, true, &mut Vec::new()).is_some();
        });
        (frame, split)
    }

    /// A list that did not load is not an empty one: one state across both panes says what
    /// happened, with Retry, and Open Accounts only where a sign-in would change the answer.
    #[test]
    fn a_list_that_did_not_load_is_said_once_across_both_panes() {
        use canopy_hosting::Error;
        let signed_in = || Some(Ok(crate::hosting::demo_account()));
        let api = |status| Error::Api {
            status,
            message: "Bad Gateway".into(),
        };
        let network = || Error::Network("timed out".into());
        let refused = || Error::Unauthorized("Bad credentials".into());
        for (error, cli, sign_in) in [
            (api(502), signed_in(), false),
            (api(502), Some(signed_out(ForgeKind::GitHub)), false),
            (network(), signed_in(), false),
            (network(), Some(signed_out(ForgeKind::GitHub)), false),
            (refused(), signed_in(), true),
            (
                Error::NotFound("Not Found".into()),
                Some(signed_out(ForgeKind::GitHub)),
                true,
            ),
        ] {
            for size in [vec2(1200.0, 700.0), vec2(640.0, 460.0)] {
                let mut tab = on_github(test_tab());
                tab.requests.list = Some(Err(error.to_string()));
                tab.requests.cli.clone_from(&cli);
                let (frame, split) = whole(&mut tab, size);
                let case = format!("{error} at {size:?}: {:?}", frame.texts);
                assert!(!split, "{case}");
                let title = if sign_in {
                    "Sign in to see pull requests"
                } else {
                    "Could not load pull requests"
                };
                let times = |text: &str| frame.texts.iter().filter(|(t, _)| t == text).count();
                assert_eq!(times(title), 1, "{case}");
                assert_eq!(times("Retry"), 1, "{case}");
                assert_eq!(times("Open Accounts"), usize::from(sign_in), "{case}");
                for wrong in ["Nothing to list", "Sign-in needed", "Select a pull request"] {
                    assert!(!frame.mentions(wrong), "{wrong}: {case}");
                }
                assert!(frame.has("Closed"), "the state switch stays: {case}");
            }
        }
    }

    /// An empty list says so once and offers the other requests, never a selection nobody can
    /// make; with every request asked for there is nothing more to offer.
    #[test]
    fn an_empty_list_offers_all_requests_and_no_selection() {
        for (filter, title, all) in [
            (StateFilter::Open, "No open pull requests", 1),
            (StateFilter::Closed, "No closed pull requests", 1),
            (StateFilter::All, "No pull requests", 0),
        ] {
            let mut tab = on_github(tab_with(Vec::new()));
            tab.requests.filter = filter;
            let (frame, split) = whole(&mut tab, vec2(1200.0, 700.0));
            assert!(!split);
            assert!(frame.has(title), "{:?}", frame.texts);
            let offers = frame.texts.iter().filter(|(t, _)| t == "Show all").count();
            assert_eq!(offers, all, "{:?}", frame.texts);
            assert!(!frame.mentions("Select a"), "{:?}", frame.texts);
        }
        // Nothing can be selected while the list loads or while its filters leave nothing.
        let mut loading = on_github(test_tab());
        loading.requests.loading = true;
        let mut narrowed = on_github(tab_with(vec![request(1, "Add help", "ann", "")]));
        narrowed.request_view.text = "no such request".into();
        for tab in [&mut loading, &mut narrowed] {
            let (frame, _) = whole(tab, vec2(1200.0, 700.0));
            assert!(!frame.mentions("Select a"), "{:?}", frame.texts);
        }
    }

    /// A reload that failed leaves the rows and says so over them.
    #[test]
    fn a_failed_reload_is_said_over_the_rows_it_kept() {
        let mut tab = on_github(tab_with(vec![request(1, "Add help", "ann", "")]));
        tab.requests.refresh_error = Some("Bad Gateway".into());
        let (frame, split) = whole(&mut tab, vec2(1200.0, 700.0));
        assert!(split);
        for text in ["#1 Add help", "Could not refresh", "Retry"] {
            assert!(frame.has(text), "{text}: {:?}", frame.texts);
        }
        assert!(frame.mentions("Bad Gateway"), "{:?}", frame.texts);
    }

    /// Retry asks once: while its answer is on its way there is nothing to ask again.
    #[test]
    fn retry_asks_once_while_it_loads() {
        for listed in [true, false] {
            let mut tab = on_github(tab_with(vec![request(1, "Add help", "ann", "")]));
            let forge = tab.forges[0].1.clone();
            let (host, _answers, jobs) = crate::hosting::HostWorker::detached(forge);
            tab.host = Some(host);
            if listed {
                tab.requests.refresh_error = Some("Bad Gateway".into());
            } else {
                tab.requests.list = Some(Err("Bad Gateway".into()));
            }
            let ctx = kit::testkit::ctx();
            let mut draw = |ui: &mut Ui| {
                show(ui, &mut tab, true, &mut Vec::new());
            };
            let mut nodes = Vec::new();
            for _ in 0..3 {
                nodes = kit::testkit::spoken(&ctx, &mut draw);
            }
            for _ in 0..3 {
                let at = nodes
                    .iter()
                    .find(|n| n.label.as_deref().is_some_and(|l| l.starts_with("Retry")))
                    .and_then(|n| n.bounds)
                    .expect("Retry")
                    .center();
                kit::testkit::click(&ctx, at, &mut draw);
                nodes = kit::testkit::spoken(&ctx, &mut draw);
            }
            let asked = jobs
                .try_iter()
                .filter(|j| matches!(j, HostJob::List(_)))
                .count();
            assert_eq!(asked, 1, "over rows: {listed}");
        }
    }

    /// The open request says when it could not be read again, unless the list says it for both.
    #[test]
    fn an_open_request_that_is_not_the_newest_says_so() {
        for list_failed in [false, true] {
            let mut tab = on_github(loaded_tab(RequestState::Open));
            tab.requests.details_error = Some("Bad Gateway".into());
            if list_failed {
                tab.requests.refresh_error = Some("Bad Gateway".into());
            }
            let (frame, _) = whole(&mut tab, vec2(1200.0, 900.0));
            let said = frame
                .texts
                .iter()
                .filter(|(t, _)| t == "Could not refresh")
                .count();
            assert_eq!(said, 1, "{:?}", frame.texts);
        }
    }

    /// The placeholder rows stand where the real ones will: under the same filter field, their
    /// bars on the lines of a request's text, so nothing moves when the list arrives.
    #[test]
    fn the_placeholder_rows_have_the_places_of_the_real_ones() {
        for density in [RequestDensity::Comfortable, RequestDensity::Dense] {
            let draw = |tab: &mut RepoTab| {
                tab.request_density = density;
                let ctx = kit::testkit::ctx();
                ctx.enable_accesskit();
                let mut out = ctx.run_ui(
                    egui::RawInput {
                        screen_rect: Some(Rect::from_min_size(
                            egui::Pos2::ZERO,
                            vec2(480.0, 700.0),
                        )),
                        ..Default::default()
                    },
                    |ui| list(ui, tab, ForgeKind::GitHub, Color32::BLACK, &mut Vec::new()),
                );
                out.textures_delta.clear();
                let tree = out.platform_output.accesskit_update.expect("a tree");
                let field = tree
                    .nodes
                    .iter()
                    .find(|(_, n)| n.role() == egui::accesskit::Role::TextInput)
                    .and_then(|(_, n)| n.bounds())
                    .expect("the filter field");
                (out.shapes, (field.y0, field.y1))
            };
            let p = palette(&kit::testkit::ctx());
            let mut loading = test_tab();
            loading.requests.loading = true;
            let (shapes, field) = draw(&mut loading);
            let bar = Skeleton::fill_at(p, None);
            let bars: Vec<Rect> = shapes
                .iter()
                .filter_map(|c| match &c.shape {
                    egui::Shape::Rect(r) if r.fill == bar => Some(r.rect),
                    _ => None,
                })
                .collect();
            let real = request(7, "Add help", "ann", "One line of what it does.");
            let (shapes, real_field) = draw(&mut tab_with(vec![real]));
            assert_eq!(field, real_field, "the filter field moved");
            let lines: Vec<Rect> = shapes
                .iter()
                .filter_map(|c| match &c.shape {
                    egui::Shape::Text(t)
                        if ["#7 Add help", "One line of what it does."]
                            .contains(&t.galley.text())
                            || t.galley.text().starts_with("ann  ·") =>
                    {
                        Some(t.galley.rect.translate(t.pos.to_vec2()))
                    }
                    _ => None,
                })
                .collect();
            assert_eq!(
                lines.len(),
                if density == RequestDensity::Dense {
                    1
                } else {
                    3
                }
            );
            assert!(bars.len() >= 3 * lines.len(), "{bars:?}");
            for (line, bar) in lines.iter().zip(&bars) {
                assert!(
                    (line.center().y - bar.center().y).abs() < 1.5
                        && (line.left() - bar.left()).abs() < 0.5,
                    "{bar:?} does not stand for {line:?}"
                );
            }
        }
    }

    #[test]
    fn a_request_to_focus_the_filter_does_not_wait_for_a_field() {
        let draw = |tab: &mut RepoTab| {
            render(theme::ThemeId::Midnight, SCREEN, |ui| {
                list(ui, tab, ForgeKind::GitHub, Color32::BLACK, &mut Vec::new());
            });
        };
        let mut tab = tab_with(Vec::new());
        tab.requests.focus_filter = true;
        draw(&mut tab);
        assert!(!tab.requests.focus_filter, "no field was drawn to take it");

        tab.requests.list = Some(Ok(vec![request(1, "Add help", "ann", "")].into()));
        draw(&mut tab);
        assert!(
            !tab.requests.focus_filter,
            "a later list's field is not stolen"
        );
    }

    #[test]
    fn the_arrow_keys_walk_the_shown_order() {
        let mut tab = tab_with(vec![
            request(31, "Stream", "lucia", ""),
            request(12, "Help", "maya", ""),
            request(27, "Lanes", "sam", ""),
        ]);
        tab.request_view.sort = RequestSort::Number;
        render(theme::ThemeId::Midnight, SCREEN, |ui| {
            list(
                ui,
                &mut tab,
                ForgeKind::GitHub,
                Color32::BLACK,
                &mut Vec::new(),
            );
        });
        tab.requests.selected = Some(12);
        tab.move_request(1);
        assert_eq!(
            tab.requests.selected,
            Some(27),
            "the next row, not the next loaded"
        );
        tab.move_request(isize::MAX);
        assert_eq!(tab.requests.selected, Some(31));
        tab.move_request(isize::MIN);
        assert_eq!(tab.requests.selected, Some(12));
    }

    #[test]
    fn the_status_of_a_request_follows_the_rollup_for_the_filters() {
        let ctx = egui::Context::default();
        let tab = test_tab();
        let mut r = request(5, "Checked", "ann", "");
        r.rollup = Some(Rollup {
            checks: Some(CheckState::Failure),
            review: Some(ReviewDecision::Required),
            comment_count: None,
        });
        let standing = row_signals(&ctx, &tab, &r)
            .map(Signals::standing)
            .expect("the rollup is known");
        assert_eq!(standing.checks, Some(ChecksChoice::Failed));
        assert_eq!(standing.review, Some(ReviewChoice::Required));
        r.rollup = Some(Rollup {
            checks: Some(CheckState::Neutral),
            review: None,
            comment_count: None,
        });
        let standing = row_signals(&ctx, &tab, &r)
            .map(Signals::standing)
            .expect("known");
        assert_eq!(standing, Standing::default(), "neutral checks say nothing");
        r.rollup = None;
        assert!(
            row_signals(&ctx, &tab, &r).is_none(),
            "unknown stays unknown"
        );
    }

    #[test]
    fn an_empty_result_says_so_and_clearing_the_filters_brings_the_rows_back() {
        let mut tab = tab_with(vec![request(7, "Add keyboard help", "ann", "")]);
        tab.request_view.text = "zzz".into();
        tab.request_view.sort = RequestSort::Title;
        tab.forges = vec![(
            "origin".to_owned(),
            canopy_core::forge::Forge::parse("https://github.com/acme/widgets.git", &[])
                .expect("a GitHub remote"),
        )];
        tab.snap = Some(Arc::new(canopy_core::RepoSnapshot {
            common_dir: "/fixture/.git".into(),
            ..Default::default()
        }));
        let ctx = kit::testkit::ctx();
        let mut actions = Vec::new();
        let draw = |tab: &mut RepoTab, actions: &mut Vec<Action>, events| {
            let mut out = ctx.run_ui(
                egui::RawInput {
                    screen_rect: Some(Rect::from_min_size(egui::Pos2::ZERO, SCREEN)),
                    events,
                    ..Default::default()
                },
                |ui| list(ui, tab, ForgeKind::GitHub, Color32::BLACK, actions),
            );
            out.textures_delta.clear();
        };
        ctx.enable_accesskit();
        draw(&mut tab, &mut actions, Vec::new());
        let spoken_now = |ctx: &egui::Context, tab: &mut RepoTab, actions: &mut Vec<Action>| {
            kit::testkit::spoken(ctx, |ui| {
                list(ui, tab, ForgeKind::GitHub, Color32::BLACK, actions);
            })
        };
        let nodes = spoken_now(&ctx, &mut tab, &mut actions);
        let texts: Vec<_> = nodes.iter().filter_map(|n| n.label.clone()).collect();
        assert!(
            texts.iter().any(|t| t == "Clear filters"),
            "the empty state offers the way out: {texts:?}"
        );
        let target = nodes
            .iter()
            .filter(|n| n.label.as_deref() == Some("Clear filters"))
            .find_map(|n| n.bounds)
            .expect("the button has a place");
        draw(&mut tab, &mut actions, kit::testkit::press(target.center()));
        draw(
            &mut tab,
            &mut actions,
            kit::testkit::release(target.center()),
        );
        assert!(tab.request_view.text.is_empty(), "{:?}", tab.request_view);
        assert_eq!(
            tab.request_view.sort,
            RequestSort::Title,
            "the sort is a choice of its own and stays"
        );
        assert!(
            actions.iter().any(|a| matches!(
                a,
                Action::RememberRequestView { view, .. } if view.filters() == 0
            )),
            "the cleared view is queued for saving: {actions:?}"
        );
    }

    /// #63: Requests exposes its controls and lets focus move from filtering to the detail pane.
    #[test]
    fn request_controls_are_named_and_request_rows_share_one_tab_stop() {
        use egui::accesskit::Role;

        let first = request(7, "Add keyboard help", "ann", "");
        let second = request(8, "Tidy settings", "bob", "");
        let mut loaded = details(RequestState::Open);
        loaded.summary = first.clone();
        let mut tab = tab_with(vec![first, second.clone()]);
        tab.request_view.sort = RequestSort::Title;
        tab.requests.selected = Some(7);
        tab.requests.details = Some(Ok(Arc::new(loaded)));
        tab.forges = vec![(
            "origin".to_owned(),
            canopy_core::forge::Forge::parse("https://github.com/acme/widgets.git", &[])
                .expect("a GitHub remote"),
        )];

        let ctx = kit::testkit::ctx();
        ctx.enable_accesskit();
        let draw = |tab: &mut RepoTab, events| {
            let mut out = ctx.run_ui(
                egui::RawInput {
                    screen_rect: Some(Rect::from_min_size(egui::Pos2::ZERO, vec2(1280.0, 900.0))),
                    events,
                    ..Default::default()
                },
                |ui| {
                    show(ui, tab, true, &mut Vec::new());
                },
            );
            out.textures_delta.clear();
            out.platform_output
                .accesskit_update
                .expect("accessibility tree")
        };
        draw(&mut tab, Vec::new());
        let shown = draw(&mut tab, Vec::new());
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
        let unnamed: Vec<_> = shown
            .nodes
            .iter()
            .filter(|(_, n)| controls.contains(&n.role()))
            .filter(|(_, n)| n.label().is_none_or(|name| name.trim().is_empty()))
            .map(|(_, n)| (n.role(), n.bounds()))
            .collect();
        assert!(unnamed.is_empty(), "unnamed request controls: {unnamed:?}");
        for (role, name) in [
            (Role::List, "Requests"),
            (Role::TextInput, "Filter pull requests"),
            (Role::Splitter, "Resize the request list"),
            (Role::Button, "Check out"),
            (Role::Button, "Copy link"),
            (Role::MultilineTextInput, "Comment"),
        ] {
            assert!(
                shown
                    .nodes
                    .iter()
                    .any(|(_, n)| n.role() == role && n.label() == Some(name)),
                "no {role:?} named {name:?}"
            );
        }
        for (name, selected) in [("Add keyboard help", true), ("Tidy settings", false)] {
            assert!(
                shown.nodes.iter().any(|(_, n)| n.role() == Role::ListItem
                    && n.is_selected() == Some(selected)
                    && n.label().is_some_and(|label| label.contains(name))),
                "no row named {name:?} with selected={selected}"
            );
        }

        let focused = |update: egui::accesskit::TreeUpdate| {
            update
                .nodes
                .iter()
                .find(|(id, _)| *id == update.focus)
                .map(|(_, n)| (n.role(), n.label().unwrap_or_default().to_owned()))
        };
        let mut saw_filter = false;
        let mut selected = None;
        for _ in 0..12 {
            draw(&mut tab, kit::testkit::key(egui::Key::Tab));
            if let Some((role, label)) = focused(draw(&mut tab, Vec::new())) {
                saw_filter |= role == Role::TextInput && label == "Filter pull requests";
                if role == Role::ListItem {
                    selected = Some(label);
                    break;
                }
            }
        }
        assert!(saw_filter, "Tab reaches the filter before the request rows");
        assert!(selected.is_some_and(|label| label.contains("Add keyboard help")));

        draw(&mut tab, kit::testkit::key(egui::Key::ArrowDown));
        let moved = focused(draw(&mut tab, Vec::new()));
        assert_eq!(
            tab.requests.selected,
            Some(8),
            "Down selects the next request"
        );
        assert!(
            moved.is_some_and(
                |(role, label)| role == Role::ListItem && label.contains("Tidy settings")
            ),
            "focus follows the selected request"
        );
        // The detached worker does not deliver details. Supply the selected request's result
        // before testing the transition from its row into the loaded detail pane.
        let mut loaded = details(RequestState::Open);
        loaded.summary = second;
        tab.requests.details = Some(Ok(Arc::new(loaded)));
        draw(&mut tab, Vec::new());
        draw(&mut tab, kit::testkit::key(egui::Key::Tab));
        let next = focused(draw(&mut tab, Vec::new()));
        assert!(
            next.as_ref().is_some_and(|(role, label)| {
                *role == Role::Button && matches!(label.as_str(), "Check out" | "Open on GitHub")
            }),
            "the next Tab reaches the request detail actions: {next:?}"
        );
    }

    #[test]
    fn the_filter_controls_are_named_and_reachable() {
        let mut tab = tab_with(vec![request(7, "Add keyboard help", "ann", "")]);
        tab.forges = vec![(
            "origin".to_owned(),
            canopy_core::forge::Forge::parse("https://github.com/acme/widgets.git", &[])
                .expect("a GitHub remote"),
        )];
        let ctx = kit::testkit::ctx();
        let nodes = kit::testkit::spoken(&ctx, |ui| {
            list(
                ui,
                &mut tab,
                ForgeKind::GitHub,
                Color32::BLACK,
                &mut Vec::new(),
            );
        });
        let named = |part: &str| {
            nodes
                .iter()
                .any(|n| n.label.as_deref().is_some_and(|l| l.contains(part)))
        };
        assert!(named("Filter pull requests"), "the text field");
        assert!(
            named("Filter by draft, checks, review or author"),
            "the filters"
        );
        assert!(
            named("Sort pull requests: Recently updated"),
            "the sort, with its choice"
        );
        assert!(
            nodes
                .iter()
                .any(|n| n.role == egui::accesskit::Role::List
                    && n.label.as_deref() == Some("Requests")),
            "the rows are a named list"
        );
        tab.request_view.draft = Some(DraftChoice::Drafts);
        tab.request_view.sort = RequestSort::Author;
        let nodes = kit::testkit::spoken(&ctx, |ui| {
            list(
                ui,
                &mut tab,
                ForgeKind::GitHub,
                Color32::BLACK,
                &mut Vec::new(),
            );
        });
        assert!(
            nodes
                .iter()
                .any(|n| n.label.as_deref() == Some("Filters: 1 on")),
            "the active filters are counted in the button's name"
        );
        assert!(
            nodes
                .iter()
                .any(|n| n.label.as_deref() == Some("Sort pull requests: Author")),
        );
    }

    #[test]
    fn a_filter_chosen_in_the_popover_narrows_the_list_and_keeps_the_popover_open() {
        let mut tab = tab_with(vec![
            request(31, "Stream large diffs", "lucia", ""),
            request(12, "Add keyboard help", "maya", ""),
        ]);
        tab.requests.list = Some(Ok(Arc::from([
            request(31, "Stream large diffs", "lucia", ""),
            RequestSummary {
                draft: true,
                ..request(12, "Add keyboard help", "maya", "")
            },
        ])));
        tab.forges = vec![(
            "origin".to_owned(),
            canopy_core::forge::Forge::parse("https://github.com/acme/widgets.git", &[])
                .expect("a GitHub remote"),
        )];
        let ctx = kit::testkit::ctx();
        ctx.enable_accesskit();
        let mut actions = Vec::new();
        let mut draw = |tab: &mut RepoTab, events: Vec<egui::Event>| {
            let mut out = ctx.run_ui(
                egui::RawInput {
                    screen_rect: Some(Rect::from_min_size(egui::Pos2::ZERO, SCREEN)),
                    events,
                    ..Default::default()
                },
                |ui| list(ui, tab, ForgeKind::GitHub, Color32::BLACK, &mut actions),
            );
            out.textures_delta.clear();
            out.platform_output
                .accesskit_update
                .map(|u| {
                    u.nodes
                        .into_iter()
                        .filter_map(|(_, n)| {
                            let at = n.bounds()?;
                            let at = Rect::from_min_max(
                                pos2(crate::ui::to_f32(at.x0), crate::ui::to_f32(at.y0)),
                                pos2(crate::ui::to_f32(at.x1), crate::ui::to_f32(at.y1)),
                            );
                            Some((n.label()?.to_owned(), at))
                        })
                        .collect::<Vec<_>>()
                })
                .unwrap_or_default()
        };
        let click = |nodes: &[(String, Rect)], name: &str| {
            let (_, at) = nodes
                .iter()
                .find(|(label, _)| label == name)
                .unwrap_or_else(|| panic!("no {name}: {nodes:?}"));
            at.center()
        };
        let nodes = draw(&mut tab, Vec::new());
        let at = click(&nodes, "Filter by draft, checks, review or author");
        draw(&mut tab, kit::testkit::press(at));
        draw(&mut tab, kit::testkit::release(at));
        let nodes = draw(&mut tab, Vec::new());
        let nodes = if nodes.iter().any(|(l, _)| l == "Draft") {
            nodes
        } else {
            draw(&mut tab, Vec::new())
        };
        let at = click(&nodes, "Draft");
        draw(&mut tab, kit::testkit::press(at));
        draw(&mut tab, kit::testkit::release(at));
        let nodes = draw(&mut tab, Vec::new());
        let at = click(&nodes, "Drafts only");
        draw(&mut tab, kit::testkit::press(at));
        draw(&mut tab, kit::testkit::release(at));
        draw(&mut tab, Vec::new());
        let nodes = draw(&mut tab, Vec::new());
        assert_eq!(tab.request_view.draft, Some(DraftChoice::Drafts));
        assert_eq!(tab.requests.shown, Some(vec![12]), "only the draft is left");
        assert!(
            nodes.iter().any(|(l, _)| l == "Review"),
            "the popover is still open after a choice: {nodes:?}"
        );
        // Esc closes the popover (no list is open to take it).
        draw(&mut tab, kit::testkit::key(egui::Key::Escape));
        let nodes = draw(&mut tab, Vec::new());
        assert!(!nodes.iter().any(|(l, _)| l == "Review"), "{nodes:?}");
    }

    #[test]
    fn comment_badges_are_spoken_in_both_densities_and_hide_zero_and_unknown() {
        for density in RequestDensity::ALL {
            let mut with_comments = request(7, "A request with a long title", "ann", "");
            with_comments.rollup = Some(Rollup {
                comment_count: Some(12),
                ..Rollup::default()
            });
            let mut one = request(6, "One note", "ann", "");
            one.comment_count = Some(1);
            let mut zero = request(8, "No notes", "ann", "");
            zero.comment_count = Some(0);
            let unknown = request(9, "Not loaded", "ann", "");
            let mut tab = tab_with(vec![with_comments, one, zero, unknown]);
            tab.request_density = density;
            let frame = render(theme::ThemeId::Midnight, SCREEN, |ui| {
                list(
                    ui,
                    &mut tab,
                    ForgeKind::GitHub,
                    Color32::BLACK,
                    &mut Vec::new(),
                );
            });
            assert!(frame.has(&format!("{} 12", icon::CHATS)), "{density:?}");
            assert!(frame.has(&format!("{} 1", icon::CHATS)), "{density:?}");
            assert!(!frame.has(&format!("{} 0", icon::CHATS)), "{density:?}");

            for (request, expected) in [
                ("#7", Some("12 comments")),
                ("#6", Some("1 comment")),
                ("#8", None),
                ("#9", None),
            ] {
                let (name, _) = frame
                    .nodes
                    .iter()
                    .find(|(name, _)| name.contains(&format!("request {request} ")))
                    .unwrap_or_else(|| panic!("{request} not spoken: {:?}", frame.nodes));
                if let Some(expected) = expected {
                    assert!(name.contains(expected), "{density:?}: {name}");
                } else {
                    assert!(!name.contains(" comment"), "{density:?}: {name}");
                }
            }
        }
    }

    // ---------------------------------------------------------------------------- the scroll bar

    /// `count` requests with the busiest right edge a row has: a title that wraps, a description,
    /// three labels, and a checks glyph and a review glyph.
    fn overflowing(count: u64) -> RepoTab {
        let rows = (1..=count)
            .map(|n| RequestSummary {
                labels: vec!["bug".into(), "accessibility".into(), "needs design".into()],
                comment_count: Some(12),
                rollup: Some(Rollup {
                    checks: Some(CheckState::Failure),
                    review: Some(ReviewDecision::ChangesRequested),
                    comment_count: None,
                }),
                ..request(
                    n,
                    "A title that is long enough to wrap onto a second line in a narrow list",
                    "maya-chen",
                    "What the change does, in a sentence or two of plain text.",
                )
            })
            .collect();
        tab_with(rows)
    }

    /// What `list` paints at `size` after a few frames (the bar needs one to know the rows
    /// overflow), with the pointer over the rows and, when `to_the_end`, the wheel turned far
    /// enough to reach the last row; and the right edge of the panel it ran in.
    fn list_painted(
        tab: &mut RepoTab,
        size: egui::Vec2,
        to_the_end: bool,
    ) -> (Vec<egui::epaint::ClippedShape>, f32) {
        let ctx = kit::testkit::ctx();
        let (mut right, mut shapes) = (0.0, Vec::new());
        for step in 0..6_u8 {
            let mut events = Vec::new();
            if step == 1 {
                events.push(egui::Event::PointerMoved(pos2(size.x / 2.0, size.y / 2.0)));
            }
            if to_the_end && step == 2 {
                events.push(egui::Event::MouseWheel {
                    unit: egui::MouseWheelUnit::Point,
                    delta: vec2(0.0, -1.0e6),
                    phase: egui::TouchPhase::Move,
                    modifiers: egui::Modifiers::NONE,
                });
            }
            let mut output = ctx.run_ui(
                egui::RawInput {
                    screen_rect: Some(Rect::from_min_size(egui::Pos2::ZERO, size)),
                    time: Some(f64::from(step) * 0.05),
                    events,
                    ..Default::default()
                },
                |ui| {
                    right = ui.max_rect().right();
                    list(ui, tab, ForgeKind::GitHub, Color32::BLACK, &mut Vec::new());
                },
            );
            output.textures_delta.clear();
            shapes = output.shapes;
        }
        (shapes, right)
    }

    /// The owner's report: the bar must be visible and must never sit over a status glyph or a
    /// label chip. The bar keeps its own lane (`solid_scroll`), the handle is the kit's, and
    /// every part of a row ends at least a handle, its margin and a gutter short of it.
    #[test]
    fn the_scroll_bar_is_visible_and_keeps_its_lane_clear_of_every_row() {
        let solid = request_list_scroll();
        // The handle at its widest (hovered), its margin and a gutter: the least a row may leave.
        let clear = solid.bar_width + solid.bar_inner_margin + theme::XS;
        for (size, density) in [vec2(420.0, 600.0), vec2(320.0, 480.0), vec2(800.0, 900.0)]
            .into_iter()
            .flat_map(|size| RequestDensity::ALL.map(|density| (size, density)))
        {
            let mut tab = overflowing(40);
            tab.request_density = density;
            let (shapes, right) = list_painted(&mut tab, size, false);
            let lane = right - solid.floating_allocated_width;
            let (fills, inks) = kit::testkit::painted_colors(&shapes);
            let mut texts = Vec::new();
            for shape in &shapes {
                walk(&shape.shape, &mut texts);
            }
            assert!(
                texts.iter().any(|(t, _)| t.starts_with("#1 A title")),
                "{size:?}, {density:?}: {texts:?}"
            );
            assert!(
                texts
                    .iter()
                    .any(|(t, _)| t == &format!("{} 12", icon::CHATS)),
                "{size:?}, {density:?}: {texts:?}"
            );
            let handle = fills
                .iter()
                .map(|(rect, _)| *rect)
                .find(|r| r.left() >= lane - 0.5 && r.width() <= solid.bar_width + 0.5)
                .unwrap_or_else(|| {
                    panic!("no scroll bar handle in the lane at {size:?} ({density:?})")
                });
            assert!(
                handle.height() >= theme::SCROLL_HANDLE_MIN,
                "{size:?}: a handle of {} is hard to grab",
                handle.height()
            );
            assert!(
                handle.right() <= right - split::HIT / 2.0,
                "{size:?}, {density:?}: the visible scroll bar overlaps the split handle"
            );
            // What a row paints: its text, and its label chips (the row's own band, a hover or a
            // selection, is taller than a line and ends at the list's edge by design).
            let rows = |r: &Rect| r.top() >= handle.top() - 0.5 && r.left() < lane;
            let furthest = inks
                .iter()
                .map(|(r, _)| *r)
                .chain(fills.iter().map(|(r, _)| *r).filter(|r| r.height() < 24.0))
                .filter(rows)
                .map(|r| r.right())
                .fold(f32::MIN, f32::max);
            assert!(
                lane - furthest >= clear,
                "{size:?}: a row reaches {furthest}, {} short of the lane at {lane}; needs {clear}",
                lane - furthest
            );
        }
    }

    /// The last row scrolls clear of the bottom edge: its last line of text ends the row's own
    /// padding and the list's room short of it.
    /// The filter bar fits the panel it is in: its buttons took room the field did not leave, and
    /// the overflow widened the list, so the scroll bar's lane sat 4 points past the panel's edge.
    #[test]
    fn the_filter_bar_does_not_outgrow_its_panel() {
        let ctx = kit::testkit::ctx();
        for width in [220.0_f32, 320.0, 560.0, 800.0] {
            let mut tab = overflowing(3);
            let items = match &tab.requests.list {
                Some(Ok(rows)) => Arc::clone(rows),
                _ => unreachable!("the tab has a list"),
            };
            let mut used = 0.0;
            let mut output = ctx.run_ui(
                egui::RawInput {
                    screen_rect: Some(Rect::from_min_size(egui::Pos2::ZERO, vec2(width, 600.0))),
                    ..Default::default()
                },
                |ui| {
                    filter_bar(ui, &mut tab, &items, &mut Vec::new());
                    used = ui.min_rect().right();
                },
            );
            output.textures_delta.clear();
            assert!(
                used <= width + 0.5,
                "the filter bar is {used} wide in a panel {width} wide"
            );
        }
    }

    #[test]
    fn filtered_collection_counts_follow_the_number_format() {
        let mut tab = overflowing(1_500);
        let items = match &tab.requests.list {
            Some(Ok(rows)) => Arc::clone(rows),
            _ => unreachable!("the tab has a list"),
        };
        tab.requests.shown = Some((1..=1_234).collect());
        tab.request_view.text = "title".into();

        for (format, counts) in [
            (NumberFormat::Plain, "1234 of 1500"),
            (NumberFormat::Comma, "1,234 of 1,500"),
            (NumberFormat::Dot, "1.234 of 1.500"),
        ] {
            for (host_search, suffix) in [(false, "shown"), (true, "found")] {
                tab.requests.query = if host_search {
                    tab.request_view.host_query()
                } else {
                    canopy_hosting::RequestQuery::default()
                };
                for theme_id in [theme::ThemeId::Midnight, theme::ThemeId::Daylight] {
                    let frame = render(theme_id, vec2(320.0, 600.0), |ui| {
                        number_format::set_for_frame(ui.ctx(), format);
                        filter_bar(ui, &mut tab, &items, &mut Vec::new());
                    });
                    let text = format!("{counts} {suffix}");
                    assert!(
                        frame
                            .texts
                            .iter()
                            .any(|(label, cut)| label == &text && !cut),
                        "expected uncut count {text:?}: {:?}",
                        frame.texts,
                    );
                    assert!(frame.has("Clear filters"));
                }
            }
        }
    }

    #[test]
    fn dragging_the_request_scrollbar_does_not_grab_the_resize_handle() {
        let ctx = kit::testkit::ctx();
        let mut tab = overflowing(70);
        tab.forges = vec![(
            "origin".to_owned(),
            canopy_core::forge::Forge::parse("https://github.com/acme/widgets.git", &[])
                .expect("a GitHub remote"),
        )];
        tab.requests.selected = Some(1);
        let size = vec2(1200.0, 700.0);
        let mut time = 0.0;
        let mut frame = |events, tab: &mut RepoTab| {
            time += 0.05;
            let mut panel = Rect::NOTHING;
            let mut output = ctx.run_ui(
                egui::RawInput {
                    screen_rect: Some(Rect::from_min_size(egui::Pos2::ZERO, size)),
                    events,
                    time: Some(time),
                    ..Default::default()
                },
                |ui| {
                    panel = show(ui, tab, true, &mut Vec::new())
                        .expect("request list")
                        .0;
                },
            );
            output.textures_delta.clear();
            (panel, output.shapes)
        };
        frame(Vec::new(), &mut tab);
        let (panel, shapes) = frame(Vec::new(), &mut tab);
        let solid = request_list_scroll();
        let lane = panel.right() - solid.floating_allocated_width;
        let (fills, _) = kit::testkit::painted_colors(&shapes);
        let thumb = fills
            .iter()
            .map(|(r, _)| *r)
            .find(|r| {
                r.left() >= lane
                    && r.right() <= panel.right()
                    && r.width() <= solid.bar_width + 0.5
                    && r.height() >= theme::SCROLL_HANDLE_MIN
                    && r.bottom() < panel.bottom()
            })
            .expect("the visible scrollbar thumb");
        let start = thumb.center();
        let end = pos2(start.x, panel.bottom() - 30.0);
        frame(kit::testkit::press(start), &mut tab);
        frame(vec![egui::Event::PointerMoved(end)], &mut tab);
        frame(kit::testkit::release(end), &mut tab);
        let (after, shapes) = frame(Vec::new(), &mut tab);
        let mut labels = Vec::new();
        for shape in &shapes {
            walk(&shape.shape, &mut labels);
        }
        assert!(
            labels
                .iter()
                .any(|(line, _)| line.starts_with("#70 A title")),
            "drag the thumb to show the end of the list",
        );
        assert!((after.width() - panel.width()).abs() < 0.5);
        assert_eq!(tab.requests.selected, Some(1));
    }

    #[test]
    fn the_last_row_scrolls_clear_of_the_bottom_edge() {
        let size = vec2(420.0, 600.0);
        let mut tab = overflowing(40);
        let (shapes, _) = list_painted(&mut tab, size, true);
        let (_, inks) = kit::testkit::painted_colors(&shapes);
        let lowest = inks
            .iter()
            .map(|(r, _)| r.bottom())
            .fold(f32::MIN, f32::max);
        assert!(
            lowest <= size.y - 2.0 * theme::SM,
            "the last line ends at {lowest} in a list {} high",
            size.y
        );
    }

    #[test]
    fn compact_focus_reveals_review_controls_and_filtered_rows_after_a_failed_refresh() {
        use crate::ui::kit::testkit;
        let ctx = testkit::ctx();
        let mut tab = loaded_tab(RequestState::Open);
        tab.forges = vec![(
            "origin".into(),
            canopy_core::forge::Forge::parse("https://github.com/example/project.git", &[])
                .unwrap(),
        )];
        tab.requests.pane = RequestPane::Expanded;
        let screen = Rect::from_min_size(egui::Pos2::ZERO, vec2(450.0, 166.0));
        let mut time = 0.0;
        let mut frame = |tab: &mut RepoTab, events| {
            time += 1.0;
            let mut output = ctx.run_ui(
                egui::RawInput {
                    screen_rect: Some(screen),
                    events,
                    time: Some(time),
                    ..Default::default()
                },
                |ui| {
                    show(ui, tab, true, &mut Vec::new());
                },
            );
            output.textures_delta.clear();
        };
        let focused = || {
            ctx.memory(egui::Memory::focused)
                .and_then(|id| ctx.read_response(id))
                .map(|r| r.rect)
        };
        frame(&mut tab, Vec::new());
        let mut checked = 0;
        for _ in 0..8 {
            frame(&mut tab, testkit::key(egui::Key::Tab));
            for _ in 0..4 {
                frame(&mut tab, Vec::new());
            }
            if let Some(rect) = focused()
                && rect.top() >= theme::metrics().control_lg
            {
                assert!(screen.contains_rect(rect), "off-screen action {rect:?}");
                checked += 1;
            }
        }
        assert!(checked >= 2, "Tab did not reach the review controls");
        tab.request_view.text = "Request".into();
        tab.requests.refresh_error = Some("Connection timed out".into());
        tab.requests.pane = RequestPane::List;
        tab.requests.focus_selected = true;
        for _ in 0..6 {
            frame(&mut tab, Vec::new());
        }
        let row = focused().unwrap();
        assert!(
            row.width() > screen.width() * 0.8 && screen.contains_rect(row),
            "selected row {row:?}"
        );
    }

    #[test]
    fn a_small_pane_shows_the_description_then_restores_the_split_and_draft() {
        use crate::ui::kit::testkit;
        let ctx = testkit::ctx();
        ctx.enable_accesskit();
        let mut tab = loaded_tab(RequestState::Open);
        tab.forges = vec![(
            "origin".into(),
            canopy_core::forge::Forge::parse("https://github.com/example/project.git", &[])
                .unwrap(),
        )];
        let mut d = details(RequestState::Open);
        d.body = "First line\n\nSecond line\n\nThird line\n\nFourth line".into();
        tab.requests.details = Some(Ok(Arc::new(d)));
        tab.requests.comment = "Keep me".into();
        let frame = |tab: &mut RepoTab, size, events| {
            let mut split = false;
            let mut out = ctx.run_ui(
                egui::RawInput {
                    screen_rect: Some(Rect::from_min_size(egui::Pos2::ZERO, size)),
                    events,
                    ..Default::default()
                },
                |ui| {
                    split = show(ui, tab, true, &mut Vec::new()).is_some();
                },
            );
            out.textures_delta.clear();
            assert_eq!(split, size.x >= 640.0 && size.y >= 400.0);
            out
        };
        let size = vec2(450.0, 166.0);
        let out = frame(&mut tab, size, Vec::new());
        assert_eq!(tab.requests.pane, RequestPane::Request);
        let fourth = out
            .shapes
            .iter()
            .find_map(|s| match &s.shape {
                egui::Shape::Text(t) if t.galley.text().contains("Fourth line") => {
                    Some(t.visual_bounding_rect())
                }
                _ => None,
            })
            .unwrap();
        assert!(fourth.bottom() <= size.y, "{fourth:?}");
        let click = |tab: &mut RepoTab, name: &str| {
            let nodes = frame(tab, size, Vec::new())
                .platform_output
                .accesskit_update
                .unwrap()
                .nodes;
            let rect = nodes
                .iter()
                .find_map(|(_, node)| {
                    node.label()
                        .filter(|label| label.starts_with(name))
                        .and_then(|_| node.bounds())
                })
                .unwrap_or_else(|| panic!("missing {name}"));
            let pos = pos2(
                nectura_ui::to_f32(rect.x0.midpoint(rect.x1)),
                nectura_ui::to_f32(rect.y0.midpoint(rect.y1)),
            );
            frame(tab, size, testkit::press(pos));
            frame(tab, size, testkit::release(pos));
        };
        click(&mut tab, "Actions");
        assert_eq!(tab.requests.pane, RequestPane::Expanded);
        click(&mut tab, "List");
        assert_eq!(tab.requests.pane, RequestPane::List);
        click(&mut tab, "Open pull request #7");
        assert_eq!(tab.requests.pane, RequestPane::Request);
        tab.requests.focus_filter = true;
        frame(&mut tab, size, Vec::new());
        assert_eq!(tab.requests.pane, RequestPane::List);
        assert!(!tab.requests.focus_filter);
        frame(&mut tab, size, vec![egui::Event::Text("j".into())]);
        assert_eq!(
            tab.request_view.text, "j",
            "the row must not reclaim focus from the filter"
        );
        tab.requests.focus_selected = true;
        frame(&mut tab, size, Vec::new());
        assert!(
            !tab.requests.focus_selected,
            "no focus transfer to a filtered row"
        );
        tab.request_view.text.clear();
        for size in [vec2(480.0, 700.0), vec2(1000.0, 399.0), SCREEN] {
            frame(&mut tab, size, Vec::new());
        }
        assert_eq!(tab.requests.pane, RequestPane::Split);
        assert_eq!(tab.requests.selected, Some(7));
        assert_eq!(tab.requests.comment, "Keep me");
    }

    #[test]
    fn the_list_follows_the_window_until_the_user_sets_a_width() {
        let ctx = egui::Context::default();
        crate::ui::fonts::install(&ctx);
        theme::apply(&ctx, theme::ThemeId::Midnight, theme::Appearance::STILL);
        let mut tab = test_tab();
        tab.forges = vec![(
            "origin".to_owned(),
            canopy_core::forge::Forge::parse("https://github.com/acme/widgets.git", &[])
                .expect("a GitHub remote"),
        )];
        let mut t = 0.0;
        let mut frame = |width: f32, events: Vec<egui::Event>, tab: &mut RepoTab| {
            t += 0.05;
            let mut shown = None;
            let mut output = ctx.run_ui(
                egui::RawInput {
                    screen_rect: Some(Rect::from_min_size(egui::Pos2::ZERO, vec2(width, 700.0))),
                    time: Some(t),
                    events,
                    ..Default::default()
                },
                |ui| {
                    shown = show(ui, tab, true, &mut Vec::new())
                        .map(|(list, handle)| (list, ui.ctx().read_response(handle)));
                },
            );
            output.textures_delta.clear();
            shown.expect("the list is shown")
        };
        let width_at = |room: f32| (room * LIST_SHARE).clamp(LIST_DEFAULT_MIN, LIST_DEFAULT_MAX);
        for room in [1200.0, 1000.0, 1400.0] {
            let (list, _) = frame(room, Vec::new(), &mut tab);
            let (list_again, _) = frame(room, Vec::new(), &mut tab);
            assert!(
                (list.width() - width_at(room)).abs() < 1.0
                    && (list_again.width() - list.width()).abs() < 1.0,
                "an unset width follows the window: {room} gave {}",
                list.width()
            );
        }
        // In a quarter-screen tile the details keep the larger part.
        for room in [640.0, 650.0] {
            let (list, _) = frame(room, Vec::new(), &mut tab);
            assert!(
                (LIST_NARROW_MIN - 1.0..room / 2.0 + 1.0).contains(&list.width()),
                "{room} gave {}",
                list.width()
            );
        }
        // The user sets one: it stays when the window changes.
        let (_, handle) = frame(1200.0, Vec::new(), &mut tab);
        let handle = handle.expect("the handle is shown");
        ctx.memory_mut(|m| m.request_focus(handle.id));
        let right = vec![egui::Event::Key {
            key: egui::Key::ArrowRight,
            physical_key: None,
            pressed: true,
            repeat: false,
            modifiers: egui::Modifiers::NONE,
        }];
        frame(1200.0, right, &mut tab);
        let (own, _) = frame(1200.0, Vec::new(), &mut tab);
        let wanted = width_at(1200.0) + split::KEY_STEP;
        assert!((own.width() - wanted).abs() < 1.0, "{own:?}");
        let (smaller, _) = frame(1000.0, Vec::new(), &mut tab);
        assert!((smaller.width() - wanted).abs() < 1.0, "{smaller:?}");
    }

    /// The laid-out text of one request in `density` at `width`.
    fn laid_out(r: &RequestSummary, width: f32, density: RequestDensity) -> RowLayout {
        let ctx = kit::testkit::ctx();
        let mut out = None;
        kit::testkit::frame(&ctx, Vec::new(), |ui| {
            out = Some(RowLayout::new(
                ui.painter(),
                r,
                ForgeKind::GitHub,
                2,
                width,
                0,
                density,
            ));
        });
        out.expect("laid out")
    }

    /// The colour a piece of text was laid out in (`RichText` colours live in the galley, not in
    /// the shape's fallback), falling back to the shape's own where the galley takes the default.
    fn laid_ink(shapes: &[egui::epaint::ClippedShape], text: &str) -> Color32 {
        fn find(shape: &egui::Shape, text: &str) -> Option<Color32> {
            match shape {
                egui::Shape::Vec(v) => v.iter().find_map(|s| find(s, text)),
                egui::Shape::Text(t) if t.galley.text() == text => {
                    let laid = t.galley.job.sections.first().map(|s| s.format.color);
                    Some(match laid {
                        Some(c) if c != Color32::PLACEHOLDER => c,
                        _ => t.override_text_color.unwrap_or(t.fallback_color),
                    })
                }
                _ => None,
            }
        }
        shapes
            .iter()
            .find_map(|c| find(&c.shape, text))
            .unwrap_or_else(|| panic!("{text:?} not painted"))
    }

    /// The colour of each run of text in a galley, in order.
    fn runs(galley: &Galley) -> Vec<(String, Color32)> {
        galley
            .job
            .sections
            .iter()
            .map(|s| {
                (
                    galley
                        .job
                        .text
                        .get(s.byte_range.start.0..s.byte_range.end.0)
                        .unwrap_or_default()
                        .to_owned(),
                    s.format.color,
                )
            })
            .collect()
    }

    #[test]
    fn the_list_density_toggle_is_named_by_what_it_does_and_is_reachable() {
        let mut tab = tab_with(vec![request(7, "Add keyboard help", "ann", "")]);
        assert_eq!(
            tab.request_density,
            RequestDensity::Comfortable,
            "comfortable until chosen"
        );
        let ctx = kit::testkit::ctx();
        for (density, name) in [
            (RequestDensity::Comfortable, "Show dense items"),
            (RequestDensity::Dense, "Show comfortable items"),
        ] {
            tab.request_density = density;
            let nodes = kit::testkit::spoken(&ctx, |ui| {
                list(
                    ui,
                    &mut tab,
                    ForgeKind::GitHub,
                    Color32::BLACK,
                    &mut Vec::new(),
                );
            });
            assert!(
                nodes
                    .iter()
                    .any(|n| n.label.as_deref() == Some(name)
                        && n.role == egui::accesskit::Role::Button),
                "{density:?}: a button named {name:?}: {nodes:?}"
            );
        }
    }

    #[test]
    fn a_dense_row_is_one_line_without_a_preview_and_the_comfortable_row_is_unchanged() {
        let mut tab = tab_with(vec![
            RequestSummary {
                labels: vec!["bug".into()],
                ..request(
                    7,
                    "Add keyboard help",
                    "ann",
                    "Explains the single-key shortcuts.",
                )
            },
            request(8, "Tidy settings", "bob", ""),
        ]);
        tab.request_density = RequestDensity::Dense;
        let frame = render(theme::ThemeId::Midnight, SCREEN, |ui| {
            list(
                ui,
                &mut tab,
                ForgeKind::GitHub,
                Color32::BLACK,
                &mut Vec::new(),
            );
        });
        assert!(frame.has("#7 Add keyboard help"), "{:?}", frame.texts);
        assert!(frame.has("#8 Tidy settings"), "{:?}", frame.texts);
        assert!(frame.has("bug"), "the label stays: {:?}", frame.texts);
        assert!(
            !frame.mentions("Explains the single-key") && !frame.mentions("ann  ·  "),
            "no preview and no author line: {:?}",
            frame.texts
        );
        // What the dense row leaves out, a screen reader and the tooltip still have.
        let described = frame
            .nodes
            .iter()
            .find(|(name, _)| name.starts_with("Open pull request #7 Add keyboard help by ann"))
            .unwrap_or_else(|| panic!("no row named for #7: {:?}", frame.nodes));
        assert!(described.0.contains("Explains the single-key shortcuts."));

        let r = request(9, "Fix it", "ann", "Explains why.");
        let dense = laid_out(&r, 480.0, RequestDensity::Dense);
        let comfortable = laid_out(&r, 480.0, RequestDensity::Comfortable);
        assert!(dense.meta.is_none() && dense.description.is_none());
        assert!(comfortable.meta.is_some() && comfortable.description.is_some());
        assert!(
            dense.height < comfortable.height,
            "{} against {}",
            dense.height,
            comfortable.height
        );
        assert!(
            (dense.height - RowKind::List.height()).abs() < f32::EPSILON,
            "a plain dense row is a row of the list"
        );
    }

    /// A dense row shares one line between the title and the labels; whatever the title and the
    /// labels, the number and the start of the title show and the labels yield first: the title
    /// keeps its share of the line and its least width, then the chips shrink to a count or go.
    #[test]
    fn a_dense_row_never_clips_the_number_or_the_start_of_the_title() {
        let titles = [
            "Fix it".to_owned(),
            "Stream large diffs through the virtual list without materialising every hunk"
                .to_owned(),
            "word ".repeat(80),
        ];
        let many = || -> Vec<RequestLabel> {
            [
                "bug",
                "accessibility",
                "needs design",
                "good first issue",
                "backend",
            ]
            .map(RequestLabel::from)
            .to_vec()
        };
        for title in &titles {
            for labels in [Vec::new(), vec!["bug".into()], many()] {
                for width in [160.0, 240.0, 320.0, 480.0, 800.0] {
                    let r = RequestSummary {
                        labels: labels.clone(),
                        ..request(1234, title, "maya-chen", "")
                    };
                    let row = laid_out(&r, width, RequestDensity::Dense);
                    let at = format!("{} labels, {width} wide, {title:?}", labels.len());
                    assert_eq!(row.title.rows.len(), 1, "one line: {at}");
                    assert!(
                        row.title.text().starts_with("#1234 "),
                        "the number leads: {at}: {}",
                        row.title.text()
                    );
                    let m = theme::metrics();
                    let text_width = width - m.icon_md - theme::SM;
                    let after_signals = text_width - row.signals;
                    let title_least = (after_signals * DENSE_TITLE_SHARE)
                        .max(DENSE_TITLE_EMS * m.body_size)
                        .min(after_signals);
                    assert!(
                        row.labels.used + theme::MD <= after_signals - title_least + 0.5
                            || row.labels.used == 0.0,
                        "the labels leave the title its share: {at}: {} of {after_signals}",
                        row.labels.used
                    );
                    let gap = if row.labels.used > 0.0 {
                        theme::MD
                    } else {
                        0.0
                    };
                    assert!(
                        row.title.size().x + row.labels.used + gap + row.signals
                            <= text_width + 0.5,
                        "the title, labels and glyphs fit one line: {at}: {} of {text_width}",
                        row.title.size().x + row.labels.used + gap + row.signals
                    );
                    // A title that fills its line is cut with an ellipsis, but never to nothing:
                    // at least the number and a few letters of it remain.
                    if width >= 240.0 {
                        assert!(
                            row.title.size().x >= 60.0_f32.min(title_least),
                            "the start of the title shows: {at}: {}",
                            row.title.size().x
                        );
                    }
                }
            }
        }
    }

    /// A title that is cut ends in an ellipsis right after a word, never after a space.
    #[test]
    fn a_cut_title_has_no_space_before_its_ellipsis() {
        for density in RequestDensity::ALL {
            for step in 0..46_u16 {
                let width = 200.0 + f32::from(step) * 7.0;
                let r = request(
                    491,
                    "Make the lane allocator reuse a freed column before it opens another one",
                    "ann",
                    "",
                );
                let row = laid_out(&r, width, density);
                let text: String = row.title.rows.iter().map(|r| r.text()).collect();
                assert!(
                    !text.contains(" …") && !text.contains(" \u{2026}"),
                    "{density:?} at {width}: {text:?}"
                );
            }
        }
    }

    /// The last filled rectangle behind a chip's text, and the text's painted ink.
    fn painted_chip(shapes: &[egui::epaint::ClippedShape], name: &str) -> (Color32, Color32) {
        fn flatten<'a>(shape: &'a egui::Shape, out: &mut Vec<&'a egui::Shape>) {
            if let egui::Shape::Vec(shapes) = shape {
                for shape in shapes {
                    flatten(shape, out);
                }
            } else {
                out.push(shape);
            }
        }

        let mut flat = Vec::new();
        for shape in shapes {
            flatten(&shape.shape, &mut flat);
        }
        let (index, center) = flat
            .iter()
            .enumerate()
            .find_map(|(i, shape)| match shape {
                egui::Shape::Text(t) if t.galley.text() == name => {
                    Some((i, t.visual_bounding_rect().center()))
                }
                _ => None,
            })
            .unwrap_or_else(|| panic!("{name:?} not painted"));
        let fill = flat[..index]
            .iter()
            .rev()
            .find_map(|shape| match shape {
                egui::Shape::Rect(rect)
                    if rect.rect.contains(center) && rect.fill != Color32::TRANSPARENT =>
                {
                    Some(rect.fill)
                }
                _ => None,
            })
            .unwrap_or_else(|| panic!("no filled rectangle behind {name:?}"));
        (fill, ink(shapes, name).0)
    }

    #[test]
    fn request_label_tints_match_between_list_and_details_without_colouring_counts() {
        for theme_id in theme::ThemeId::ALL {
            let mut tab = loaded_tab(RequestState::Open);
            let mut open = details(RequestState::Open);
            // A name that looks exactly like an overflow chip still has its own tint.
            open.summary.labels = vec![
                RequestLabel {
                    name: "bug".into(),
                    colour: Some([0xff, 0xfa, 0xda]),
                },
                "+1".into(),
            ];
            tab.requests.list = Some(Ok(Arc::from([open.summary.clone()])));
            tab.requests.details = Some(Ok(Arc::new(open)));
            tab.requests.selected = None;
            let list_shapes = painted(theme_id, SCREEN, |ui| {
                list(
                    ui,
                    &mut tab,
                    ForgeKind::GitHub,
                    theme::surfaces(ui.ctx()).panel,
                    &mut Vec::new(),
                );
            });
            tab.requests.selected = Some(7);
            let detail_shapes = painted(theme_id, SCREEN, |ui| {
                detail(ui, &mut tab, ForgeKind::GitHub, &mut Vec::new());
            });

            let bug = painted_chip(&list_shapes, "bug");
            let plus_one = painted_chip(&list_shapes, "+1");
            assert_ne!(bug.0, plus_one.0, "{theme_id:?}: distinct label tints");
            for (name, list_chip) in [("bug", bug), ("+1", plus_one)] {
                assert_eq!(
                    list_chip,
                    painted_chip(&detail_shapes, name),
                    "{theme_id:?}: list and detail share fill and ink for {name:?}"
                );
            }

            let mut neutral = None;
            let count_shapes = painted(theme_id, SCREEN, |ui| {
                let p = palette(ui.ctx());
                let hue = Meaning::Count.color(p);
                let fill = Palette::badge_fill(p.wash(hue));
                neutral = Some((fill, p.ink(hue, fill)));
                let font = FontId::new(theme::metrics().micro_size, theme::semibold());
                let long_name = "long-label-".repeat(10);
                LabelChips::fit(
                    ui.painter(),
                    &["bug".into(), long_name.clone().into()],
                    &font,
                    140.0,
                )
                .paint(ui.painter(), 200.0, 40.0, p.s().panel);
                LabelChips::fit(ui.painter(), &[long_name.into()], &font, 140.0).paint(
                    ui.painter(),
                    200.0,
                    80.0,
                    p.s().panel,
                );
            });
            for count in ["+1", "1 label"] {
                assert_eq!(
                    Some(painted_chip(&count_shapes, count)),
                    neutral,
                    "{theme_id:?}: {count:?} is neutral"
                );
            }
            assert_ne!(
                Some(plus_one),
                neutral,
                "{theme_id:?}: literal +1 is a label"
            );
        }
    }

    #[test]
    fn label_chips_remain_readable_over_combined_row_states() {
        let restore_contrast = theme::high_contrast();
        for high_contrast in [false, true] {
            theme::set_high_contrast(high_contrast);
            for theme_id in theme::ThemeId::ALL {
                for style in Style::ALL {
                    let ctx = kit::testkit::ctx_with(theme_id, style, theme::Density::Comfortable);
                    let p = palette(&ctx);
                    let s = p.s();
                    let base = if style == Style::Deeper {
                        s.pane
                    } else {
                        s.panel
                    };
                    let remote = [
                        [0; 3],
                        [255; 3],
                        [11, 27, 60],
                        [255, 250, 218],
                        [229, 0, 255],
                    ];
                    let tints = (0..p.lanes.len())
                        .map(|lane| LabelTint::Name(u32::try_from(lane).unwrap()))
                        .chain([LabelTint::Count])
                        .chain(remote.into_iter().map(LabelTint::Provider));
                    for tint in tints {
                        let hue = tint.hue(p);
                        for selected in [false, true] {
                            for hover in [0.0, 0.5, 1.0] {
                                for pressed in [false, true] {
                                    let ground = row::ground(
                                        p, base, false, selected, hover, pressed, false,
                                    );
                                    let (fill, ink) = tint.colours(p, ground);
                                    let ratio = theme::contrast(ink, theme::over(fill, ground));
                                    assert!(
                                        ratio >= 4.5,
                                        "{theme_id:?}/{style:?} hc={high_contrast} hue={hue:?} \
                                         selected={selected} hover={hover} pressed={pressed}: {ratio}"
                                    );
                                }
                            }
                        }
                    }
                }
            }
        }
        theme::set_high_contrast(restore_contrast);
    }

    /// A host can send any colour: its chip's text stays readable on all of them.
    #[test]
    fn a_label_chip_is_readable_in_any_colour_a_host_sends() {
        let restore_contrast = theme::high_contrast();
        for high_contrast in [false, true] {
            theme::set_high_contrast(high_contrast);
            for theme_id in theme::ThemeId::ALL {
                for style in Style::ALL {
                    let ctx = kit::testkit::ctx_with(theme_id, style, theme::Density::Comfortable);
                    let p = palette(&ctx);
                    let steps = || (0..=255).step_by(51);
                    for rgb in steps()
                        .flat_map(|r| steps().flat_map(move |g| steps().map(move |b| [r, g, b])))
                    {
                        let (fill, ink) = LabelTint::Provider(rgb).colours(p, p.s().pane);
                        let ratio = theme::contrast(ink, fill);
                        assert!(
                            ratio >= 4.5,
                            "{theme_id:?}/{style:?} hc={high_contrast} {rgb:?}: {ratio}"
                        );
                        // The chip shows on a plain row and on the selected one: lighter or darker
                        // than it, or, on a light theme, plainly another colour.
                        for ground in [p.s().panel, theme::over(p.selected(), p.s().panel)] {
                            let shows = theme::contrast(fill, ground);
                            assert!(
                                shows >= 1.1 || (!p.dark && apart(fill, ground) >= APART),
                                "{theme_id:?}/{style:?} hc={high_contrast} {rgb:?}: {shows}"
                            );
                        }
                    }
                }
            }
        }
        theme::set_high_contrast(restore_contrast);
    }

    /// Plain metadata is plain text, in the list and in the details header: only the number has the
    /// accent and a label its own hue, so the state, the checks and the reviews stand out.
    #[test]
    fn a_request_keeps_its_colour_for_the_number_its_state_and_its_labels() {
        for theme_id in theme::ThemeId::ALL {
            let ctx =
                kit::testkit::ctx_with(theme_id, Style::Standard, theme::Density::Comfortable);
            let p = palette(&ctx);
            let r = RequestSummary {
                labels: vec!["bug".into()],
                updated_at: 100,
                ..request(7, "Add keyboard help", "ann", "")
            };
            let mut laid = None;
            kit::testkit::frame(&ctx, Vec::new(), |ui| {
                laid = Some(RowLayout::new(
                    ui.painter(),
                    &r,
                    ForgeKind::GitHub,
                    2,
                    480.0,
                    100,
                    RequestDensity::Comfortable,
                ));
            });
            let laid = laid.expect("laid out");
            let title = runs(&laid.title);
            assert_eq!(title[0], ("#7".to_owned(), p.accent), "{theme_id:?}");
            assert_eq!(
                title[1].1,
                Color32::PLACEHOLDER,
                "the title takes the row's text"
            );
            let meta = runs(laid.meta.as_ref().expect("a meta line"));
            assert_eq!(meta[0], ("ann".to_owned(), p.text_dim), "{theme_id:?}");
            assert_eq!(meta[1].1, p.text_faint, "{theme_id:?}: the age");

            let mut tab = loaded_tab(RequestState::Open);
            tab.requests.details = Some(Ok(Arc::new(RequestDetails {
                summary: RequestSummary {
                    labels: vec!["bug".into()],
                    ..summary(RequestState::Open)
                },
                comments: vec![
                    canopy_hosting::Comment {
                        author: "bob".into(),
                        body: "hi".into(),
                        created_at: 0,
                    },
                    canopy_hosting::Comment {
                        author: "bob".into(),
                        body: "again".into(),
                        created_at: 0,
                    },
                ],
                ..details(RequestState::Open)
            })));
            let shapes = painted(theme_id, vec2(900.0, 700.0), |ui| {
                detail(ui, &mut tab, ForgeKind::GitHub, &mut Vec::new());
            });
            assert_eq!(laid_ink(&shapes, "#7"), p.accent, "{theme_id:?}");
            assert_eq!(laid_ink(&shapes, "Reviewer"), p.text_dim, "{theme_id:?}");
            assert_eq!(
                laid_ink(&shapes, &format!("{} 2", icon::CHATS)),
                p.text_dim,
                "{theme_id:?}"
            );
            let hue = LabelTint::name("bug").hue(p);
            let fill = Palette::badge_fill(p.wash(hue));
            assert_eq!(
                ink(&shapes, "bug").0,
                p.ink(hue, fill),
                "{theme_id:?}: the label's ink on the tint of its assigned lane"
            );
        }
    }
}
