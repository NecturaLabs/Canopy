//! GitHub's owned-repository picker: one on-demand request at a time from the Welcome dialog.

use std::sync::{
    Arc,
    atomic::{AtomicBool, Ordering},
};

use canopy_hosting::{
    GitHubAccountRepositories, OwnedRepositoriesPage, OwnedRepository, RepositoryVisibility,
};
use crossbeam_channel::{Receiver, TryRecvError, bounded};

use crate::action::Action;
use crate::settings::Settings;
use crate::ui::kit::button::icon_button_side;
use crate::ui::kit::chip::Badge;
use crate::ui::kit::field::SearchField;
use crate::ui::kit::overlay::{Dialog as KitDialog, DialogResult, DialogWidth, InitialFocus};
use crate::ui::kit::progress::Spinner;
use crate::ui::kit::row::{ListRow, RowKind};
use crate::ui::kit::surface::Callout;
use crate::ui::kit::{Button, IconButton, Size, Tone};
use crate::ui::theme;
use crate::views::dialogs::{Dialog, Outcome};
use crate::views::settings_screen::{Section, SettingsScreen};
use egui_phosphor::regular as icon;

use super::CanopyApp;

type Page = Result<(String, OwnedRepositoriesPage), Problem>;

/// Why the list could not be loaded.
#[derive(Debug, Clone)]
struct Problem {
    message: String,
    /// The GitHub CLI's sign-in is missing or unusable: Settings → Accounts fixes it.
    sign_in: bool,
}

#[cfg(test)]
impl From<&str> for Problem {
    fn from(message: &str) -> Self {
        Self::other(message)
    }
}

impl Problem {
    fn other(message: impl Into<String>) -> Self {
        Self {
            message: message.into(),
            sign_in: false,
        }
    }
}

struct Flight {
    on: Arc<AtomicBool>,
    reply: Receiver<Page>,
    worker: std::thread::JoinHandle<()>,
}

#[derive(Default)]
pub(super) struct Browser {
    generation: u64,
    flight: Option<Flight>,
    login: Option<String>,
    rows: Vec<RepositoryChoice>,
    next: Option<u16>,
    truncated: bool,
    query: String,
    problem: Option<Problem>,
    fixture: bool,
    /// The list just arrived: typing goes to its filter.
    focus_filter: bool,
}

struct RepositoryChoice {
    owner: String,
    name: String,
    visibility: Option<RepositoryVisibility>,
    fork: bool,
}

impl From<OwnedRepository> for RepositoryChoice {
    fn from(repo: OwnedRepository) -> Self {
        Self {
            owner: repo.owner().into(),
            name: repo.name().into(),
            visibility: repo.visibility(),
            fork: repo.is_fork() == Some(true),
        }
    }
}

fn repository_row(
    ui: &mut egui::Ui,
    row: usize,
    repo: &RepositoryChoice,
    login: &str,
) -> egui::Response {
    let visibility = match repo.visibility {
        Some(RepositoryVisibility::Public) => "Public",
        Some(RepositoryVisibility::Private) => "Private",
        Some(RepositoryVisibility::Internal) => "Internal",
        None => "",
    };
    let full_name = format!("{}/{}", repo.owner, repo.name);
    // Every row is the signed-in account's: its name would only repeat.
    let label = if repo.owner.eq_ignore_ascii_case(login) {
        repo.name.clone()
    } else {
        full_name.clone()
    };
    let spoken = [
        full_name.as_str(),
        visibility,
        if repo.fork { "fork" } else { "" },
    ]
    .into_iter()
    .filter(|part| !part.is_empty())
    .collect::<Vec<_>>()
    .join(", ");
    let mut list_row = ListRow::new(("owned-repository", row))
        .icon(if repo.fork {
            icon::GIT_FORK
        } else {
            icon::BOOK_BOOKMARK
        })
        .label(label);
    if !visibility.is_empty() {
        list_row = list_row.trailing_badge(Badge::new(visibility));
    }
    let response = list_row
        .accessible_name(spoken.clone())
        .tooltip(spoken)
        .show(ui);
    if response.gained_focus() {
        response.scroll_to_me(Some(egui::Align::Center));
    }
    response
}

/// How many rows the list shows before it scrolls.
const LIST_ROWS: f32 = 9.0;

/// A line of secondary text under the list.
fn quiet(ui: &mut egui::Ui, text: &str) {
    let p = theme::palette(ui.ctx());
    ui.label(egui::RichText::new(text).color(p.text_dim));
}

fn allowed(settings: &Settings) -> bool {
    settings.hosting_api
        && settings.browse_github_repositories
        && crate::ui::legal::pending(settings).is_none()
}

impl Flight {
    fn cancel(&self) {
        self.on.store(false, Ordering::SeqCst);
    }
}

impl Drop for Flight {
    fn drop(&mut self) {
        self.cancel();
    }
}

impl Browser {
    pub(super) fn preview(signed_out: bool) -> Self {
        let mut preview = Self {
            fixture: true,
            ..Self::default()
        };
        if signed_out {
            preview.problem = Some(Problem {
                message: "The GitHub CLI is not signed in.".into(),
                sign_in: true,
            });
        } else {
            preview.login = Some("fixture-account".into());
            preview.rows = [
                ("garden-notes", RepositoryVisibility::Private, false),
                ("tiny-weather", RepositoryVisibility::Public, true),
                ("transport-map", RepositoryVisibility::Public, false),
                (
                    "workspace-control-plane-regression-scenarios-with-long-valid-repository-names-client",
                    RepositoryVisibility::Private,
                    false,
                ),
            ]
            .into_iter()
            .map(|(name, visibility, fork)| RepositoryChoice {
                owner: "fixture-account".into(),
                name: name.into(),
                visibility: Some(visibility),
                fork,
            })
            .collect();
        }
        preview
    }

    fn reset(&mut self) {
        self.fixture = false;
        self.generation = self.generation.wrapping_add(1);
        if let Some(flight) = &self.flight {
            flight.cancel();
        }
        self.login = None;
        self.rows.clear();
        self.next = None;
        self.truncated = false;
        self.query.clear();
        self.problem = None;
    }

    fn active(&self) -> bool {
        self.flight
            .as_ref()
            .is_some_and(|f| f.on.load(Ordering::SeqCst))
    }

    fn start(&mut self, ctx: &egui::Context, page: u16) {
        if let Some(flight) = &self.flight {
            if !flight.worker.is_finished() {
                if !self.active() {
                    self.problem = Some(Problem::other(
                        "The previous check is still stopping. Retry in a moment.",
                    ));
                }
                return;
            }
            self.flight = None;
        }
        let on = Arc::new(AtomicBool::new(true));
        let worker_on = Arc::clone(&on);
        let (send, reply) = bounded(1);
        let ctx = ctx.clone();
        let expected = self.login.clone();
        self.problem = None;
        let worker = std::thread::Builder::new()
            .name("account-repositories".into())
            .spawn(move || {
                let result = fetch_page(worker_on, page, expected.as_deref());
                let _ = send.send(result);
                ctx.request_repaint();
            });
        match worker {
            Ok(worker) => self.flight = Some(Flight { on, reply, worker }),
            Err(_) => {
                self.problem = Some(Problem::other(
                    "Could not start the GitHub repository check.",
                ));
            }
        }
    }

    fn poll(&mut self) {
        let Some(flight) = self.flight.as_ref() else {
            return;
        };
        if !self.active() {
            if flight.worker.is_finished() {
                self.flight = None;
            }
            return;
        }
        let result = match flight.reply.try_recv() {
            Ok(result) => result,
            Err(TryRecvError::Empty) => return,
            Err(TryRecvError::Disconnected) => Err(Problem::other(
                "The GitHub repository check ended without a reply.",
            )),
        };
        self.flight = None;
        self.generation = self.generation.wrapping_add(1);
        match result {
            Ok((login, page)) => {
                self.focus_filter = self.login.replace(login).is_none();
                for row in page.repositories {
                    if !self
                        .rows
                        .iter()
                        .any(|r| r.name.eq_ignore_ascii_case(row.name()))
                    {
                        self.rows.push(row.into());
                    }
                }
                self.next = page.next_page;
                self.truncated = page.truncated;
            }
            Err(problem) => {
                self.reset();
                self.problem = Some(problem);
            }
        }
    }

    pub(super) fn show(
        &mut self,
        ctx: &egui::Context,
        id: impl std::hash::Hash + std::fmt::Debug,
    ) -> Outcome {
        let mut action = None;
        let active = self.active();
        let mut dialog = KitDialog::new(id)
            .icon(icon::GITHUB_LOGO)
            .title("My GitHub repositories")
            .width(DialogWidth::Form)
            .initial_focus(InitialFocus::Body);
        if let Some(login) = self.login.as_deref().filter(|_| !active) {
            dialog = dialog.description(format!("Signed in as {login}. Choose one to clone it."));
        }
        let result = dialog
            .body(|ui| {
                if active {
                    Spinner::new().label("Loading repositories…").show(ui);
                    return;
                }
                if let Some(problem) = self.problem.as_ref() {
                    Callout::new(Tone::Warning, problem.message.as_str())
                        .title("Could not list repositories")
                        .show(ui);
                    ui.add_space(theme::SM);
                    let accounts = Action::SettingsAt(Section::Accounts);
                    let refresh = Action::RefreshAccountRepositories;
                    // The way out leads: the sign-in when that is missing, else another try.
                    let (main, other) = if problem.sign_in {
                        (("Open Accounts", accounts), ("Retry", refresh))
                    } else {
                        (("Retry", refresh), ("Open Accounts", accounts))
                    };
                    ui.horizontal(|ui| {
                        if Button::new(main.0).primary().show(ui).clicked() {
                            action = Some(main.1);
                        }
                        if Button::new(other.0).secondary().show(ui).clicked() {
                            action = Some(other.1);
                        }
                    });
                    return;
                }
                ui.horizontal(|ui| {
                    let refresh = icon_button_side(Size::Md) + ui.spacing().item_spacing.x;
                    let filter = SearchField::new(&mut self.query)
                        .placeholder("Filter repositories")
                        .name("Filter repositories")
                        .width(ui.available_width() - refresh)
                        .id_salt("owned-repo-filter")
                        .show(ui);
                    if std::mem::take(&mut self.focus_filter) {
                        filter.request_focus();
                    }
                    if IconButton::new(icon::ARROWS_CLOCKWISE, "Refresh")
                        .id_salt("owned-repo-refresh")
                        .show(ui)
                        .clicked()
                    {
                        action = Some(Action::RefreshAccountRepositories);
                    }
                });
                ui.add_space(theme::SM);
                if self.rows.is_empty() {
                    quiet(ui, "This account owns no repositories.");
                    return;
                }
                let query = self.query.trim().to_ascii_lowercase();
                let login = self.login.as_deref().unwrap_or_default();
                let mut shown = false;
                egui::ScrollArea::vertical()
                    .animated(false)
                    .max_height(RowKind::List.height() * LIST_ROWS)
                    .show(ui, |ui| {
                        let matching =
                            self.rows.iter().enumerate().filter(|(_, repo)| {
                                repo.name.to_ascii_lowercase().contains(&query)
                            });
                        for (row, repo) in matching {
                            shown = true;
                            let response = repository_row(ui, row, repo, login);
                            if response.clicked() && ui.is_rect_visible(response.rect) {
                                action = Some(Action::ReviewAccountRepository {
                                    generation: self.generation,
                                    row,
                                });
                            }
                        }
                        if self.next.is_some() {
                            ui.add_space(theme::SM);
                            if Button::new("Load more").secondary().show(ui).clicked() {
                                action = Some(Action::MoreAccountRepositories);
                            }
                        }
                    });
                if !shown {
                    quiet(ui, "No repository matches the filter.");
                }
                if self.truncated {
                    quiet(ui, "Showing the first 250 repositories.");
                }
            })
            .footer(|f| {
                f.cancel_label("Close");
            })
            .show(ctx);
        match (result, action) {
            (DialogResult::Cancel, _) => Outcome::Close,
            (_, _) if self.fixture => Outcome::Keep,
            (
                _,
                Some(
                    a @ (Action::ReviewAccountRepository { .. }
                    | Action::MoreAccountRepositories
                    | Action::RefreshAccountRepositories),
                ),
            ) => Outcome::RunKeep(vec![a]),
            (_, Some(a)) => Outcome::Run(vec![a]),
            _ => Outcome::Keep,
        }
    }
}

fn fetch_page(on: Arc<AtomicBool>, page: u16, expected: Option<&str>) -> Page {
    if !on.load(Ordering::SeqCst) {
        return Err(Problem::other("Repository browsing stopped."));
    }
    let client = GitHubAccountRepositories::from_cli(on).map_err(|e| Problem {
        message: e.to_string(),
        sign_in: true,
    })?;
    let login = client.login();
    if expected.is_some_and(|previous| !previous.eq_ignore_ascii_case(login)) {
        return Err(Problem::other(
            "The GitHub account changed. Retry to load the new account.",
        ));
    }
    let rows = client
        .page(page)
        .map_err(|e| Problem::other(e.to_string()))?;
    Ok((login.to_owned(), rows))
}

impl CanopyApp {
    pub(super) fn open_account_repository_browser(&mut self, ctx: &egui::Context) {
        if self.screenshot.is_some() {
            return;
        }
        if !allowed(&self.settings) {
            if crate::ui::legal::pending(&self.settings).is_none() {
                self.open_settings(SettingsScreen::at(Section::Integrations));
            }
            return;
        }
        if !self.tabs.is_empty()
            || self.dialogs.current().is_some()
            || self.settings_screen.is_some()
        {
            return;
        }
        self.account_repositories.reset();
        self.dialogs.open(Dialog::AccountRepositories);
        self.account_repositories.start(ctx, 1);
    }

    fn account_repository_browser_visible(&self) -> bool {
        allowed(&self.settings)
            && self.screenshot.is_none()
            && self.tabs.is_empty()
            && self.settings_screen.is_none()
            && matches!(self.dialogs.current(), Some(Dialog::AccountRepositories))
    }

    pub(super) fn update_account_repository_browser(&mut self) {
        if self.account_repositories.fixture
            && self.screenshot.is_some()
            && matches!(self.dialogs.current(), Some(Dialog::AccountRepositories))
        {
            return;
        }
        if !self.account_repository_browser_visible()
            && self
                .dialogs
                .any(|d| matches!(d, Dialog::AccountRepositories))
        {
            self.close_account_repository_browser();
        } else if !matches!(self.dialogs.current(), Some(Dialog::AccountRepositories))
            && (self.account_repositories.active()
                || self.account_repositories.login.is_some()
                || self.account_repositories.problem.is_some())
        {
            self.account_repositories.reset();
        }
        self.account_repositories.poll();
    }

    pub(super) fn close_account_repository_browser(&mut self) {
        self.dialogs
            .close_where(|d| matches!(d, Dialog::AccountRepositories));
        self.account_repositories.reset();
    }

    pub(super) fn refresh_account_repositories(&mut self, ctx: &egui::Context) {
        if self.account_repository_browser_visible() && !self.account_repositories.active() {
            self.account_repositories.reset();
            self.account_repositories.start(ctx, 1);
        }
    }

    pub(super) fn more_account_repositories(&mut self, ctx: &egui::Context) {
        if self.account_repository_browser_visible()
            && !self.account_repositories.active()
            && let Some(next) = self.account_repositories.next
        {
            self.account_repositories.start(ctx, next);
        }
    }

    pub(super) fn review_account_repository(&mut self, generation: u64, row: usize) {
        if !self.account_repository_browser_visible()
            || self.account_repositories.active()
            || self.account_repositories.generation != generation
        {
            return;
        }
        let Some(repo) = self.account_repositories.rows.get(row) else {
            return;
        };
        let mut dialog = Dialog::clone_default(&self.settings);
        if let Dialog::Clone { builder, .. } = &mut dialog {
            builder.project = format!("{}/{}", repo.owner, repo.name);
        }
        self.close_account_repository_browser();
        self.dialogs.open(dialog);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn with_browser_enabled() -> CanopyApp {
        let mut app = super::super::test_app();
        app.settings.browse_github_repositories = true;
        app.settings.accepted_terms = crate::ui::legal::TERMS_VERSION.to_owned();
        app.settings.accepted_privacy = crate::ui::legal::PRIVACY_VERSION.to_owned();
        app.settings.crash_reports = Some(false);
        app
    }

    /// The dialog's buttons, as a screen reader meets them: (label, bounds).
    fn buttons(browser: &mut Browser) -> Vec<(String, egui::Rect)> {
        use crate::ui::kit::testkit::{ctx, spoken};
        let ctx = ctx();
        let mut nodes = Vec::new();
        for _ in 0..3 {
            nodes = spoken(&ctx, |_| {
                browser.show(&ctx, "owned-repositories-test");
            });
        }
        nodes
            .into_iter()
            .filter(|n| n.role == egui::accesskit::Role::Button)
            .filter_map(|n| Some((n.label?, n.bounds?)))
            .collect()
    }

    /// Signed out, the way out leads: Open Accounts, then Retry beside it. Another failure
    /// leads with Retry. A loaded list offers Refresh. One name per action (owner, 2026-12-09).
    #[test]
    fn the_fix_for_a_failure_leads_and_names_stay_consistent() {
        let find = |buttons: &[(String, egui::Rect)], name: &str| {
            buttons
                .iter()
                .find(|(label, _)| label == name)
                .map_or_else(|| panic!("{name}: {buttons:?}"), |(_, rect)| *rect)
        };
        let mut signed_out = Browser::preview(true);
        let shown = buttons(&mut signed_out);
        let (accounts, retry) = (find(&shown, "Open Accounts"), find(&shown, "Retry"));
        assert!(
            (accounts.center().y - retry.center().y).abs() < 1.0,
            "one row: {shown:?}"
        );
        assert!(accounts.left() < retry.left(), "the fix leads: {shown:?}");

        let mut failed = Browser::preview(true);
        failed.problem = Some(Problem {
            message: "GitHub did not answer.".into(),
            sign_in: false,
        });
        let shown = buttons(&mut failed);
        assert!(find(&shown, "Retry").left() < find(&shown, "Open Accounts").left());

        let mut listed = Browser::preview(false);
        let shown = buttons(&mut listed);
        find(&shown, "Refresh");
        for old in ["Check again", "Try again"] {
            assert!(shown.iter().all(|(label, _)| label != old), "{shown:?}");
        }
    }

    #[test]
    fn a_focused_repository_scrolls_into_view_and_its_full_label_survives_narrow_width() {
        let ctx = egui::Context::default();
        crate::ui::fonts::install(&ctx);
        theme::apply(&ctx, theme::ThemeId::Midnight, theme::Appearance::STILL);
        ctx.enable_accesskit();
        let target = 17;
        let rows = (0..=target)
            .map(|row| RepositoryChoice {
                owner: "fixture-owner-with-a-longer-github-name".into(),
                name: format!("{}-{row}", "long-repository-".repeat(5)),
                visibility: Some(RepositoryVisibility::Private),
                fork: true,
            })
            .collect::<Vec<_>>();
        let frame = |frame_nr: u32, events| {
            let mut geometry = Vec::new();
            let mut out = ctx.run_ui(
                egui::RawInput {
                    screen_rect: Some(egui::Rect::from_min_size(
                        egui::Pos2::ZERO,
                        egui::vec2(270.0, 160.0),
                    )),
                    time: Some(f64::from(frame_nr) / 60.0),
                    events,
                    ..Default::default()
                },
                |ui| {
                    geometry.clear();
                    egui::CentralPanel::default().show(ui, |ui| {
                        egui::ScrollArea::vertical()
                            .animated(false)
                            .max_height(104.0)
                            .show(ui, |ui| {
                                for (i, row) in rows.iter().enumerate() {
                                    let response = repository_row(ui, i, row, "");
                                    geometry.push((
                                        response.id,
                                        ui.is_rect_visible(response.rect),
                                        response.rect.width(),
                                        response.gained_focus(),
                                        response.has_focus(),
                                        response.rect.top(),
                                        ui.clip_rect().bottom(),
                                    ));
                                }
                            });
                    });
                },
            );
            out.textures_delta.clear();
            (geometry, out.platform_output.accesskit_update)
        };
        let (first, initial_tree) = frame(1, Vec::new());
        assert!(!first[target].1, "the last row starts off screen");
        ctx.memory_mut(|memory| memory.request_focus(first[target - 1].0));
        let (after_tab, changed_tree) = frame(
            2,
            vec![egui::Event::Key {
                key: egui::Key::Tab,
                physical_key: None,
                pressed: true,
                repeat: false,
                modifiers: egui::Modifiers::NONE,
            }],
        );
        assert_eq!(ctx.memory(egui::Memory::focused), Some(first[target].0));
        let (last, revealed_tree) = frame(3, Vec::new());
        assert!(
            after_tab[target].3 && last[target].1,
            "focus should reveal the last row: before {:?}, after Tab {:?}, after reveal {:?}",
            first[target],
            after_tab[target],
            last[target],
        );
        assert!(last[target].2 <= 270.0, "long text must not widen the list");
        let full = format!(
            "{}/{}, Private, fork",
            rows[target].owner, rows[target].name
        );
        assert!(
            [initial_tree, changed_tree, revealed_tree]
                .into_iter()
                .flatten()
                .any(|tree| tree
                    .nodes
                    .iter()
                    .any(|(_, node)| node.label() == Some(full.as_str())))
        );
    }

    #[test]
    fn the_gate_requires_both_settings_and_current_consent() {
        let mut app = with_browser_enabled();
        assert!(allowed(&app.settings));
        app.settings.hosting_api = false;
        assert!(!allowed(&app.settings));
        app.settings.hosting_api = true;
        app.settings.browse_github_repositories = false;
        assert!(!allowed(&app.settings));
        app.settings.browse_github_repositories = true;
        app.settings.accepted_privacy.clear();
        assert!(!allowed(&app.settings));
        app.open_account_repository_browser(&egui::Context::default());
        assert!(app.account_repositories.flight.is_none());
    }

    #[test]
    fn choosing_a_current_row_only_opens_the_normal_clone_confirmation() {
        let mut app = with_browser_enabled();
        app.dialogs.open(Dialog::AccountRepositories);
        app.account_repositories.generation = 2;
        app.account_repositories.rows.push(RepositoryChoice {
            owner: "alice".into(),
            name: "project".into(),
            visibility: Some(RepositoryVisibility::Private),
            fork: false,
        });
        app.review_account_repository(1, 0);
        assert!(matches!(
            app.dialogs.current(),
            Some(Dialog::AccountRepositories)
        ));
        app.review_account_repository(2, 0);
        assert!(matches!(
            app.dialogs.current(),
            Some(Dialog::Clone { builder, pending: false, .. }) if
                builder.resolve().as_deref() == Some("https://github.com/alice/project.git")
        ));
        assert!(
            app.clone.is_none(),
            "only the normal confirmation may start a clone"
        );
        assert!(app.account_repositories.rows.is_empty());
    }

    #[test]
    fn another_page_updates_only_current_account_state_and_failure_clears_it() {
        let mut app = with_browser_enabled();
        let browser = &mut app.account_repositories;
        browser.login = Some("fixture-owner".into());
        browser.rows.push(RepositoryChoice {
            owner: "fixture-owner".into(),
            name: "existing".into(),
            visibility: Some(RepositoryVisibility::Public),
            fork: false,
        });
        let connect = |value| {
            let (send, reply) = bounded(1);
            send.send(value).unwrap();
            Flight {
                on: Arc::new(AtomicBool::new(true)),
                reply,
                worker: std::thread::spawn(|| {}),
            }
        };
        browser.flight = Some(connect(Ok((
            "fixture-owner".into(),
            OwnedRepositoriesPage {
                repositories: Vec::new(),
                next_page: Some(3),
                truncated: false,
            },
        ))));
        browser.poll();
        assert_eq!(browser.rows.len(), 1);
        assert_eq!(browser.next, Some(3));
        assert_eq!(browser.generation, 1);
        assert!(!browser.focus_filter, "another page takes no focus");
        browser.flight = Some(connect(Err("The account changed.".into())));
        browser.poll();
        assert!(browser.rows.is_empty() && browser.login.is_none() && browser.next.is_none());
        assert!(browser.problem.is_some());
        browser.flight = Some(connect(Ok((
            "fixture-owner".into(),
            OwnedRepositoriesPage {
                repositories: Vec::new(),
                next_page: None,
                truncated: false,
            },
        ))));
        browser.poll();
        assert!(browser.focus_filter, "the list just arrived");
    }

    #[test]
    fn turning_it_off_discards_the_waiting_reply_and_closes_the_browser() {
        let mut app = with_browser_enabled();
        app.dialogs.open(Dialog::AccountRepositories);
        let on = Arc::new(AtomicBool::new(true));
        let (send, reply) = bounded(1);
        send.send(Err("must never show after closing".into()))
            .unwrap();
        let worker = std::thread::spawn(|| {});
        app.account_repositories.flight = Some(Flight {
            on: Arc::clone(&on),
            reply,
            worker,
        });
        app.settings.browse_github_repositories = false;
        app.update_account_repository_browser();
        assert!(!on.load(Ordering::SeqCst));
        assert!(app.dialogs.current().is_none());
        assert!(app.account_repositories.problem.is_none());
    }
}
