//! The sidebar's About section: what GitHub or GitLab says about the repository (ADR 0027).
//!
//! It is closed until the user opens it, and asks the host only while it is open. Every field the
//! host leaves out is left out here, never shown as zero.

use std::sync::Arc;

use canopy_core::forge::{Forge, ForgeKind};
use canopy_hosting::{RepositoryDetails, RepositoryVisibility};
use egui::{RichText, Ui};
use egui_phosphor::regular as icon;

use crate::action::Action;
use crate::number_format;
use crate::tab::RepoTab;
use crate::ui::kit::button::LinkButton;
use crate::ui::kit::progress::{Skeleton, Spinner};
use crate::ui::kit::row::{SectionHeader, section_item_indent};
use crate::ui::kit::surface::{Callout, NoticeAction};
use crate::ui::kit::{KitResponse, Size, Tone};
use crate::ui::meaning::Meaning;
use crate::ui::theme::{self, palette};
use crate::ui::widgets;
use crate::views::commit_detail::without_icons;
use crate::views::settings_screen::Section;

/// How many placeholder lines stand in for the details while they load.
const PLACEHOLDER_ROWS: usize = 6;

/// Draws the section for a repository on a host, when the setting is on, and asks the host for what
/// it shows. Returns the header, so the sidebar can count its row.
pub fn show(ui: &mut Ui, tab: &mut RepoTab, actions: &mut Vec<Action>) -> Option<egui::Rect> {
    if !tab.has_about() {
        return None;
    }
    let forge = tab.forge().map(|(_, forge)| forge.clone())?;
    let mut open = tab.about_is_open();
    let can_refresh = open && !tab.about.loading;
    let mut header = SectionHeader::new("About").icon(icon::INFO).open(&mut open);
    if can_refresh {
        header = header.action(
            icon::ARROWS_CLOCKWISE,
            format!("Refresh from {}", forge.kind.name()),
        );
    }
    let KitResponse { response, value } = header.show(ui);
    tab.set_about_open(open);
    if open {
        if value {
            tab.load_repository_details();
        } else {
            tab.show_repository_details();
        }
        // The placeholder's bars are already set in by this much.
        let set_in = if tab.about.details.is_none() && tab.about.loading {
            theme::MD
        } else {
            0.0
        };
        egui::Frame::new()
            .inner_margin(egui::Margin {
                left: crate::ui::points_i8(section_item_indent() - set_in),
                right: crate::ui::points_i8(theme::SM),
                top: crate::ui::points_i8(theme::XS),
                bottom: crate::ui::points_i8(theme::SM),
            })
            .show(ui, |ui| {
                ui.set_width(ui.available_width());
                ui.spacing_mut().item_spacing.y = theme::XS;
                // Lines of words, not controls: a wrapped row is as tall as what is in it.
                ui.spacing_mut().interact_size.y = 0.0;
                body(ui, tab, &forge, actions);
            });
    }
    Some(response.rect)
}

fn body(ui: &mut Ui, tab: &mut RepoTab, forge: &Forge, actions: &mut Vec<Action>) {
    if let Some(details) = tab.about.details.clone() {
        facts(ui, &details, forge, actions);
        ui.add_space(theme::XS);
        if tab.about.loading {
            Spinner::new().size(Size::Sm).label("Refreshing…").show(ui);
        } else {
            loaded(ui, tab);
        }
    } else if tab.about.loading {
        let name = format!("Loading from {}", forge.kind.name());
        Skeleton::rows(PLACEHOLDER_ROWS)
            .row_height(theme::metrics().body_size + theme::SM)
            .id_salt("about-loading")
            .show(ui)
            .widget_info(|| egui::WidgetInfo::labeled(egui::WidgetType::Label, true, &name));
    }
    failed(ui, tab, actions);
}

/// When what is shown was read.
fn loaded(ui: &mut Ui, tab: &RepoTab) {
    if let Some(at) = tab.about.loaded_at {
        let now = jiff::Timestamp::now().as_second();
        let age = i64::try_from(at.elapsed().as_secs()).unwrap_or(i64::MAX);
        let when = widgets::relative_time(now.saturating_sub(age), now);
        let p = palette(ui.ctx());
        ui.add(
            egui::Label::new(
                RichText::new(format!("Loaded {when}"))
                    .size(theme::metrics().meta_size)
                    .color(p.text_faint),
            )
            .wrap(),
        );
    }
}

/// Why the newest read failed, with the way out: signing in when nobody is, else another try. One
/// action, as two do not fit beside each other here; the section's header can try again as well.
fn failed(ui: &mut Ui, tab: &mut RepoTab, actions: &mut Vec<Action>) {
    let Some(error) = &tab.about.error else {
        return;
    };
    let title = if tab.about.details.is_some() {
        "Could not refresh"
    } else {
        "Could not load"
    };
    let signed_out = tab.requests.has_credential() == Some(false);
    let way_out = if signed_out {
        NoticeAction::new("Open Accounts")
    } else {
        NoticeAction::new("Retry")
            .enabled(!tab.about.loading)
            .disabled_reason("Loading…")
    };
    let clicked = Callout::new(Tone::Warning, error.clone())
        .title(title)
        .action(way_out)
        .id_salt("about-failed")
        .show_actions(ui)
        .value
        .is_some();
    if clicked && signed_out {
        actions.push(Action::SettingsAt(Section::Accounts));
    } else if clicked {
        tab.load_repository_details();
    }
}

/// One line: a glyph and its words, wrapped rather than cut.
fn fact(ui: &mut Ui, glyph: &str, text: &str) {
    line(ui, glyph, |ui| {
        ui.add(
            egui::Label::new(
                RichText::new(text)
                    .size(theme::metrics().body_size)
                    .color(palette(ui.ctx()).text_dim),
            )
            .wrap(),
        );
    });
}

fn line(ui: &mut Ui, glyph: &str, words: impl FnOnce(&mut Ui)) {
    ui.horizontal_top(|ui| {
        ui.spacing_mut().item_spacing.x = theme::SM;
        let p = palette(ui.ctx());
        without_icons(
            ui.label(
                RichText::new(glyph)
                    .size(theme::metrics().icon_md)
                    .color(p.text_faint),
            ),
        );
        words(ui);
    });
}

/// A topic, cut in its middle when even a line of its own is too narrow for it.
fn topic_badge(ui: &mut Ui, topic: &str) {
    let room = ui.max_rect().width();
    let whole = Meaning::Name.badge(topic).muted();
    let over = whole.measure(ui).x - room;
    if over <= 0.0 {
        whole.show(ui);
        return;
    }
    let font = egui::FontId::new(theme::metrics().micro_size, theme::semibold());
    let width = widgets::text_width(ui, topic, &font) - over;
    Meaning::Name
        .badge(widgets::elide_middle(ui, topic, &font, width))
        .muted()
        .tooltip(topic)
        .show(ui);
}

/// Where a fork came from: a link to its page on the same host, on a line of its own when the
/// sidebar is narrow.
fn fork_of(ui: &mut Ui, parent: &str, forge: &Forge, actions: &mut Vec<Action>) {
    let m = theme::metrics();
    let words = |ui: &mut Ui, text: &str| {
        let dim = palette(ui.ctx()).text_dim;
        ui.add(egui::Label::new(RichText::new(text).size(m.body_size).color(dim)).wrap());
    };
    if !is_plain_path(parent) {
        fact(ui, icon::GIT_FORK, &format!("Fork of {parent}"));
        return;
    }
    let url = Forge {
        path: parent.to_owned(),
        ..forge.clone()
    }
    .web_url();
    line(ui, icon::GIT_FORK, |ui| {
        ui.horizontal_wrapped(|ui| {
            ui.spacing_mut().item_spacing = egui::vec2(theme::XS, 0.0);
            words(ui, "Fork of");
            // The arrow after the name needs its room too.
            let room = ui.max_rect().width() - m.icon_md - theme::XS;
            if LinkButton::new(parent)
                .url(url.as_str())
                .text_size(m.body_size)
                .max_text_width(room)
                .show(ui)
                .clicked()
            {
                actions.push(Action::OpenUrl(url));
            }
        });
    });
}

/// "1 fork", "2,310 forks".
fn counted(ui: &Ui, n: u64, one: &str, many: &str) -> String {
    let shown = usize::try_from(n).unwrap_or(usize::MAX);
    let noun = if n == 1 { one } else { many };
    format!("{} {noun}", number_format::count(ui, shown))
}

/// Whether `path` can go into a web address as it is.
fn is_plain_path(path: &str) -> bool {
    path.split('/').all(|part| {
        !matches!(part, "" | "." | "..")
            && part
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.'))
    })
}

fn facts(ui: &mut Ui, details: &Arc<RepositoryDetails>, forge: &Forge, actions: &mut Vec<Action>) {
    let p = palette(ui.ctx());
    let m = theme::metrics();
    if let Some(description) = &details.description {
        ui.add(egui::Label::new(RichText::new(description).size(m.body_size).color(p.text)).wrap());
        ui.add_space(theme::XS);
    }
    if !details.topics.is_empty() {
        ui.horizontal_wrapped(|ui| {
            ui.spacing_mut().item_spacing = egui::vec2(theme::XS, theme::XS);
            for topic in &details.topics {
                topic_badge(ui, topic);
            }
        });
        ui.add_space(theme::XS);
    }
    if let Some((glyph, word)) = details.visibility.map(visibility) {
        fact(ui, glyph, word);
    }
    if details.archived {
        fact(ui, icon::ARCHIVE, "Archived, read-only");
    }
    if let Some(parent) = &details.fork_of {
        fork_of(ui, parent, forge, actions);
    }
    let request = forge.kind.request_noun();
    let counts = [
        (details.stars, icon::STAR, "star", "stars"),
        (details.forks, icon::GIT_FORK, "fork", "forks"),
        (details.watchers, icon::EYE, "watching", "watching"),
        (
            details.open_issues,
            icon::RECORD,
            "open issue",
            "open issues",
        ),
    ];
    for (n, glyph, one, many) in counts {
        if let Some(n) = n {
            let text = counted(ui, n, one, many);
            fact(ui, glyph, &text);
        }
    }
    if let Some(n) = details.open_requests {
        let text = counted(
            ui,
            n,
            &format!("open {request}"),
            &format!("open {request}s"),
        );
        fact(ui, icon::GIT_PULL_REQUEST, &text);
    }
    if let Some(branch) = &details.default_branch {
        fact(ui, icon::GIT_BRANCH, &format!("Default branch {branch}"));
    }
    if let Some(licence) = &details.licence {
        fact(ui, icon::SCALES, licence);
    }
    if let Some(language) = &details.language {
        fact(ui, icon::CODE, &format!("Mostly {language}"));
    }
    if let Some(at) = details.last_activity {
        let when = widgets::relative_time(at, jiff::Timestamp::now().as_second());
        let what = match forge.kind {
            ForgeKind::GitHub => "Last push",
            ForgeKind::GitLab => "Last activity",
        };
        fact(ui, icon::CLOCK, &format!("{what} {when}"));
    }
}

fn visibility(visibility: RepositoryVisibility) -> (&'static str, &'static str) {
    match visibility {
        RepositoryVisibility::Public => (icon::GLOBE, "Public"),
        RepositoryVisibility::Private => (icon::LOCK, "Private"),
        RepositoryVisibility::Internal => (icon::BUILDINGS, "Internal"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::hosting::HostWorker;
    use crate::ui::kit::testkit::{Spoken, ctx, spoken};
    use crate::worker::Worker;

    /// A tab on `kind`'s host with the section open, showing `details`.
    fn tab(kind: ForgeKind, details: Option<RepositoryDetails>) -> RepoTab {
        let (worker, _, _) = Worker::detached();
        let prefs = crate::settings::DiffPrefs::default();
        let mut tab = RepoTab::with_worker("fixture".into(), 100, prefs, worker);
        let forge = Forge {
            kind,
            host: kind.default_host().into(),
            port: None,
            path: "example/project".into(),
        };
        tab.forges = vec![("origin".into(), forge.clone())];
        tab.host = Some(HostWorker::detached(forge).0);
        tab.set_repository_details_enabled(true);
        tab.set_about_open(true);
        tab.about.loaded_at = details.is_some().then(std::time::Instant::now);
        tab.about.details = details.map(Arc::new);
        tab
    }

    fn nodes(tab: &mut RepoTab) -> Vec<Spoken> {
        let ctx = ctx();
        let mut actions = Vec::new();
        spoken(&ctx, |ui| {
            ui.set_width(200.0);
            show(ui, tab, &mut actions);
        })
    }

    fn words(tab: &mut RepoTab) -> Vec<String> {
        nodes(tab)
            .into_iter()
            .filter_map(|n| n.label.or(n.value))
            .collect()
    }

    #[test]
    fn a_field_the_host_leaves_out_is_not_shown_as_zero() {
        let mut full = tab(
            ForgeKind::GitHub,
            Some(RepositoryDetails {
                description: Some("What it is".into()),
                topics: vec!["tides".into()],
                visibility: Some(RepositoryVisibility::Private),
                archived: true,
                stars: Some(0),
                forks: Some(1),
                watchers: Some(2),
                open_issues: Some(3),
                open_requests: Some(1),
                default_branch: Some("trunk".into()),
                licence: Some("MIT".into()),
                language: Some("Rust".into()),
                last_activity: Some(1_700_000_000),
                fork_of: None,
            }),
        );
        let shown = words(&mut full).join("\n");
        for text in [
            "What it is",
            "tides",
            "Private",
            "Archived",
            "0 stars",
            "1 fork",
            "2 watching",
            "3 open issues",
            "1 open pull request",
            "trunk",
            "MIT",
            "Rust",
            "Last push",
        ] {
            assert!(shown.contains(text), "{text} in {shown}");
        }

        let mut bare = tab(ForgeKind::GitLab, Some(RepositoryDetails::default()));
        let shown = words(&mut bare).join("\n");
        for text in ["star", "fork", "watching", "issue", "request", "Last"] {
            assert!(!shown.contains(text), "{text} in {shown}");
        }
    }

    /// The path of a fork's origin comes from the host: it becomes a link only to a page of the
    /// repository's own host.
    #[test]
    fn a_forks_origin_is_a_link_only_when_its_path_is_plain() {
        for (path, link) in [
            ("upstream/project", true),
            ("group/sub/project.rs", true),
            ("upstream/../../settings", false),
            ("up stream/x", false),
            ("x?y=z/w", false),
            ("//evil.example/x", false),
        ] {
            let mut tab = tab(
                ForgeKind::GitLab,
                Some(RepositoryDetails {
                    fork_of: Some(path.into()),
                    ..RepositoryDetails::default()
                }),
            );
            let links = nodes(&mut tab)
                .into_iter()
                .filter(|n| n.role == egui::accesskit::Role::Link)
                .count();
            assert_eq!(links == 1, link, "{path}");
        }
    }

    #[test]
    fn a_failure_offers_the_sign_in_when_nobody_is_signed_in_and_another_try_otherwise() {
        let labels = |cli| {
            let mut tab = tab(ForgeKind::GitHub, None);
            tab.about.error = Some("Not found, or the repository is private".into());
            tab.requests.cli = Some(cli);
            words(&mut tab)
        };
        let out = labels(crate::hosting::signed_out(ForgeKind::GitHub, "github.com"));
        assert!(out.iter().any(|l| l == "Open Accounts"), "{out:?}");
        assert!(out.iter().all(|l| l != "Retry"), "{out:?}");
        assert!(out.iter().any(|l| l == "Refresh from GitHub"), "{out:?}");
        let signed_in = labels(Ok(crate::hosting::demo_account()));
        assert!(signed_in.iter().any(|l| l == "Retry"), "{signed_in:?}");
        assert!(signed_in.iter().all(|l| l != "Open Accounts"));
    }

    /// Nothing in the section widens a narrow sidebar, whatever the host sends.
    #[test]
    fn long_words_from_the_host_do_not_widen_the_sidebar() {
        let long = "a-very-long-name-without-a-single-space-in-it-anywhere-at-all".to_owned();
        for error in [false, true] {
            let mut tab = tab(
                ForgeKind::GitLab,
                Some(RepositoryDetails {
                    description: Some(long.clone()),
                    topics: vec![long.clone()],
                    fork_of: Some(format!("{long}/{long}")),
                    default_branch: Some(long.clone()),
                    licence: Some(long.clone()),
                    language: Some(long.clone()),
                    ..RepositoryDetails::default()
                }),
            );
            tab.about.error = error.then(|| long.clone());
            let ctx = ctx();
            let mut width = 0.0;
            for _ in 0..2 {
                spoken(&ctx, |ui| {
                    ui.scope(|ui| {
                        ui.set_max_width(180.0);
                        show(ui, &mut tab, &mut Vec::new());
                        width = ui.min_rect().width();
                    });
                });
            }
            assert!(width <= 180.0, "{width}, error {error}");
        }
    }

    #[test]
    fn there_is_no_section_without_a_host_or_with_the_setting_off() {
        let mut off = tab(ForgeKind::GitHub, None);
        off.set_repository_details_enabled(false);
        assert_eq!(words(&mut off), Vec::<String>::new());
        let mut local = tab(ForgeKind::GitHub, None);
        local.host = None;
        assert_eq!(words(&mut local), Vec::<String>::new());
    }
}
