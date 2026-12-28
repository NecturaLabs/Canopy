//! The account's repositories on Welcome: one on-demand request at a time, for the host and the
//! list the user picks (ADR 0025, ADR 0029).

use canopy_core::forge::ForgeKind;
use canopy_hosting::{
    AccountRepository, MAX_LISTED, RepositoriesPage, RepositorySource, RepositoryVisibility,
};

use crate::action::Action;
use crate::settings::Settings;
use crate::ui::kit::button::icon_button_side;
use crate::ui::kit::choice::Segmented;
use crate::ui::kit::field::SearchField;
use crate::ui::kit::overlay::{Dialog as KitDialog, DialogResult, DialogWidth, InitialFocus};
use crate::ui::kit::row::{ListRow, RowKind};
use crate::ui::kit::select::Select;
use crate::ui::kit::surface::Callout;
use crate::ui::kit::{Button, IconButton, Size, Tone};
use crate::ui::meaning::Meaning;
use crate::ui::theme;
use crate::views::dialogs::{Dialog, Outcome, working};
use crate::views::settings_screen::{Section, SettingsScreen};
use egui_phosphor::regular as icon;

use super::CanopyApp;
use super::account_task::{AccountHost, Problem, Task, accounts_allowed};

/// The account a page was read for, and the page.
type Page = Result<(String, RepositoriesPage), Problem>;

pub(super) struct Browser {
    generation: u64,
    hosts: Vec<AccountHost>,
    host: usize,
    source: RepositorySource,
    flight: Option<Task<Page>>,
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

impl Default for Browser {
    fn default() -> Self {
        Self {
            generation: 0,
            hosts: Vec::new(),
            host: 0,
            source: RepositorySource::Own,
            flight: None,
            login: None,
            rows: Vec::new(),
            next: None,
            truncated: false,
            query: String::new(),
            problem: None,
            fixture: false,
            focus_filter: false,
        }
    }
}

struct RepositoryChoice {
    /// `owner/name`, or `group/subgroup/name`.
    path: String,
    visibility: Option<RepositoryVisibility>,
    fork: bool,
}

impl From<AccountRepository> for RepositoryChoice {
    fn from(repo: AccountRepository) -> Self {
        Self {
            path: repo.path().into(),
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
    // In the account's own list its name would only repeat.
    let label = match repo.path.rsplit_once('/') {
        Some((owner, name)) if owner.eq_ignore_ascii_case(login) => name.to_owned(),
        _ => repo.path.clone(),
    };
    let spoken = [
        repo.path.as_str(),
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
        let meaning = if repo.visibility == Some(RepositoryVisibility::Public) {
            Meaning::RepositoryPublic
        } else {
            Meaning::RepositoryRestricted
        };
        list_row = list_row.trailing_badge(meaning.badge(visibility));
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
    ui.add(egui::Label::new(egui::RichText::new(text).color(p.text_dim)).wrap());
}

fn allowed(settings: &Settings) -> bool {
    accounts_allowed(settings) && settings.browse_github_repositories
}

/// What `kind` calls the places an account shares repositories in.
fn shared_name(kind: ForgeKind) -> &'static str {
    match kind {
        ForgeKind::GitHub => "Organizations",
        ForgeKind::GitLab => "Groups",
    }
}

impl Browser {
    /// A fixed state for a picture.
    pub(super) fn preview(overlay: &str) -> Self {
        let host = |kind: ForgeKind, authority: &str| AccountHost {
            kind,
            authority: authority.into(),
        };
        let mut preview = Self {
            fixture: true,
            hosts: vec![
                host(ForgeKind::GitHub, "github.com"),
                host(ForgeKind::GitLab, "gitlab.com"),
                host(ForgeKind::GitLab, "git.example.com"),
            ],
            login: Some("fixture-account".into()),
            ..Self::default()
        };
        let choice = |path: &str, visibility, fork| RepositoryChoice {
            path: path.into(),
            visibility: Some(visibility),
            fork,
        };
        let (public, private, internal) = (
            RepositoryVisibility::Public,
            RepositoryVisibility::Private,
            RepositoryVisibility::Internal,
        );
        match overlay {
            "github-owned-signed-out" => {
                preview.login = None;
                preview.problem = Some(Problem {
                    message: "The GitHub CLI is not signed in.".into(),
                    sign_in: true,
                });
            }
            "account-repositories-groups" => {
                preview.host = preview.hosts.len() - 1;
                preview.source = RepositorySource::Shared;
                preview.next = Some(2);
                preview.rows = vec![
                    choice("harbour/tide-tables", internal, false),
                    choice("harbour/tools/berth-planner", private, false),
                    choice("harbour/tools/chart-viewer", public, true),
                ];
            }
            "account-repositories-starred" => {
                preview.source = RepositorySource::Starred;
                preview.rows = vec![
                    choice("example-org/harbor", public, false),
                    choice("someone/tiny-weather", public, true),
                ];
            }
            "account-repositories-empty" => preview.source = RepositorySource::Shared,
            "account-repositories-loading" => {
                preview.login = None;
                preview.flight = Some(Task::unanswered());
            }
            "account-repositories-rate-limited" => {
                preview.login = None;
                let limited = canopy_hosting::Error::RateLimited {
                    reset: Some(1_790_000_000),
                };
                preview.problem = Some(Problem::other(limited.to_string()));
            }
            _ => {
                preview.rows = vec![
                    choice("fixture-account/garden-notes", private, false),
                    choice("fixture-account/tiny-weather", public, true),
                    choice("fixture-account/transport-map", public, false),
                    choice(
                        "fixture-account/workspace-control-plane-regression-scenarios-with-long-valid-repository-names-client",
                        private,
                        false,
                    ),
                ];
            }
        }
        preview
    }

    /// Lets go of what is shown and what is under way, and keeps the host and list picked.
    fn reset(&mut self) {
        self.fixture = false;
        self.generation = self.generation.wrapping_add(1);
        self.flight = None;
        self.login = None;
        self.rows.clear();
        self.next = None;
        self.truncated = false;
        self.query.clear();
        self.problem = None;
    }

    fn active(&self) -> bool {
        self.flight.is_some()
    }

    fn start(&mut self, ctx: &egui::Context, page: u16) {
        if self.fixture || self.active() {
            return;
        }
        let Some(host) = self.hosts.get(self.host).cloned() else {
            return;
        };
        let (source, expected) = (self.source, self.login.clone());
        self.problem = None;
        self.flight = Task::start("account-repositories", ctx, move |on| {
            let account = host.account(on)?;
            let login = account.login();
            if expected.is_some_and(|previous| !previous.eq_ignore_ascii_case(login)) {
                return Err(Problem::other(format!(
                    "The {} account changed. Retry to load the new account.",
                    host.kind.name()
                )));
            }
            let rows = account
                .repositories(source, page)
                .map_err(|e| Problem::other(e.to_string()))?;
            Ok((login.to_owned(), rows))
        });
        if self.flight.is_none() {
            self.problem = Some(Problem::other("Could not start the repository check."));
        }
    }

    fn poll(&mut self) {
        let Some(answer) = self.flight.as_ref().and_then(Task::answer) else {
            return;
        };
        self.flight = None;
        self.generation = self.generation.wrapping_add(1);
        let result = answer.unwrap_or_else(|()| {
            Err(Problem::other(
                "The repository check ended without a reply.",
            ))
        });
        match result {
            Ok((login, page)) => {
                self.focus_filter = self.login.replace(login).is_none();
                for row in page.repositories {
                    let known = |r: &RepositoryChoice| r.path.eq_ignore_ascii_case(row.path());
                    if !self.rows.iter().any(known) {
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
        let (mut host, mut source) = (self.host, self.source);
        let mut dialog = KitDialog::new(id)
            .icon(icon::BOOKS)
            .title("My repositories")
            .width(DialogWidth::Form)
            .initial_focus(InitialFocus::Body);
        if let Some(login) = self.login.as_deref().filter(|_| !active) {
            dialog = dialog.description(format!("Signed in as {login}. Choose one to clone it."));
        }
        let result = dialog
            .body(|ui| {
                self.choose(ui, &mut host, &mut source);
                if active {
                    working(ui, "Loading repositories…");
                } else if let Some(problem) = &self.problem {
                    failed(ui, problem, &mut action);
                } else {
                    self.list(ui, &mut action);
                }
            })
            .footer(|f| {
                f.cancel_label("Close");
            })
            .show(ctx);
        if self.fixture {
            (self.host, self.source) = (host, source);
        }
        if (host, source) != (self.host, self.source) {
            // Another list: picking it is asking for it.
            self.reset();
            (self.host, self.source) = (host, source);
            self.start(ctx, 1);
            return Outcome::Keep;
        }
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

    /// Which host, and which of the account's lists on it.
    fn choose(&self, ui: &mut egui::Ui, host: &mut usize, source: &mut RepositorySource) {
        let hosts: Vec<(usize, &str)> = self
            .hosts
            .iter()
            .enumerate()
            .map(|(i, h)| (i, h.authority.as_str()))
            .collect();
        Select::new(host, &hosts)
            .label("Host")
            .id_salt("owned-repo-host")
            .show(ui);
        let kind = self
            .hosts
            .get(self.host)
            .map_or(ForgeKind::GitHub, |h| h.kind);
        Segmented::new(
            source,
            &[
                (RepositorySource::Own, "Yours"),
                (RepositorySource::Shared, shared_name(kind)),
                (RepositorySource::Starred, "Starred"),
            ],
        )
        .label("Which repositories")
        .id_salt("owned-repo-source")
        .show(ui);
    }

    fn list(&mut self, ui: &mut egui::Ui, action: &mut Option<Action>) {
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
                *action = Some(Action::RefreshAccountRepositories);
            }
        });
        ui.add_space(theme::SM);
        if self.rows.is_empty() && self.next.is_none() {
            quiet(
                ui,
                match self.source {
                    RepositorySource::Own => "This account owns no repositories.",
                    RepositorySource::Shared => {
                        "Nothing is shared with this account through an organization or group."
                    }
                    RepositorySource::Starred => "This account starred no repositories.",
                },
            );
            return;
        }
        let query = self.query.trim().to_ascii_lowercase();
        let login = self.login.as_deref().unwrap_or_default();
        let mut shown = false;
        egui::ScrollArea::vertical()
            .animated(false)
            .max_height(RowKind::List.height() * LIST_ROWS)
            .show(ui, |ui| {
                let matching = self
                    .rows
                    .iter()
                    .enumerate()
                    .filter(|(_, repo)| repo.path.to_ascii_lowercase().contains(&query));
                for (row, repo) in matching {
                    shown = true;
                    let response = repository_row(ui, row, repo, login);
                    if response.clicked() && ui.is_rect_visible(response.rect) {
                        *action = Some(Action::ReviewAccountRepository {
                            generation: self.generation,
                            row,
                        });
                    }
                }
                if !shown && !query.is_empty() {
                    quiet(
                        ui,
                        if self.next.is_some() {
                            "No loaded repository matches the filter. Load more to look further."
                        } else {
                            "No repository matches the filter."
                        },
                    );
                }
                if self.next.is_some() {
                    ui.add_space(theme::SM);
                    if Button::new("Load more").secondary().show(ui).clicked() {
                        *action = Some(Action::MoreAccountRepositories);
                    }
                }
                crate::ui::kit::surface::reveal_focus(ui);
            });
        if self.truncated {
            let most = crate::number_format::count(ui, MAX_LISTED);
            quiet(ui, &format!("Showing the first {most} repositories."));
        }
    }
}

/// Why there is no list, and the way out: the sign-in leads when that is missing, else another try.
fn failed(ui: &mut egui::Ui, problem: &Problem, action: &mut Option<Action>) {
    Callout::new(Tone::Warning, problem.message.as_str())
        .title("Could not list repositories")
        .show(ui);
    ui.add_space(theme::SM);
    let accounts = Action::SettingsAt(Section::Accounts);
    let refresh = Action::RefreshAccountRepositories;
    let (main, other) = if problem.sign_in {
        (("Open Accounts", accounts), ("Retry", refresh))
    } else {
        (("Retry", refresh), ("Open Accounts", accounts))
    };
    ui.horizontal(|ui| {
        if Button::new(main.0).primary().show(ui).clicked() {
            *action = Some(main.1);
        }
        if Button::new(other.0).secondary().show(ui).clicked() {
            *action = Some(other.1);
        }
    });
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
        self.account_repositories = Browser {
            hosts: AccountHost::all(&self.settings),
            ..Browser::default()
        };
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
        let Some(host) = self
            .account_repositories
            .hosts
            .get(self.account_repositories.host)
        else {
            return;
        };
        let dialog = Dialog::clone_project(
            &self.settings,
            host.kind,
            &host.authority,
            repo.path.clone(),
        );
        self.close_account_repository_browser();
        self.dialogs.open(dialog);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::Ordering;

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
        let mut signed_out = Browser::preview("github-owned-signed-out");
        let shown = buttons(&mut signed_out);
        let (accounts, retry) = (find(&shown, "Open Accounts"), find(&shown, "Retry"));
        assert!(
            (accounts.center().y - retry.center().y).abs() < 1.0,
            "one row: {shown:?}"
        );
        assert!(accounts.left() < retry.left(), "the fix leads: {shown:?}");

        let mut failed = Browser::preview("github-owned-signed-out");
        failed.problem = Some(Problem {
            message: "GitHub did not answer.".into(),
            sign_in: false,
        });
        let shown = buttons(&mut failed);
        assert!(find(&shown, "Retry").left() < find(&shown, "Open Accounts").left());

        let mut listed = Browser::preview("github-owned-repositories");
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
                path: format!(
                    "fixture-owner-with-a-longer-github-name/{}-{row}",
                    "long-repository-".repeat(5)
                ),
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
        let full = format!("{}, Private, fork", rows[target].path);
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
        app.account_repositories.hosts = AccountHost::all(&app.settings);
        app.account_repositories.rows.push(RepositoryChoice {
            path: "alice/project".into(),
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
            path: "fixture-owner/existing".into(),
            visibility: Some(RepositoryVisibility::Public),
            fork: false,
        });
        let connect = |value| Task::answered(value).0;
        browser.flight = Some(connect(Ok((
            "fixture-owner".into(),
            RepositoriesPage {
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
        browser.flight = Some(connect(Err(Problem::other("The account changed."))));
        browser.poll();
        assert!(browser.rows.is_empty() && browser.login.is_none() && browser.next.is_none());
        assert!(browser.problem.is_some());
        browser.flight = Some(connect(Ok((
            "fixture-owner".into(),
            RepositoriesPage {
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
        let (task, on) = Task::answered(Err(Problem::other("must never show after closing")));
        app.account_repositories.flight = Some(task);
        app.settings.browse_github_repositories = false;
        app.update_account_repository_browser();
        assert!(!on.load(Ordering::SeqCst));
        assert!(app.dialogs.current().is_none());
        assert!(app.account_repositories.problem.is_none());
    }

    /// A project of a self-hosted server's group fills the Clone dialog with that server.
    #[test]
    fn a_self_hosted_group_project_is_cloned_from_its_own_host() {
        let mut app = with_browser_enabled();
        app.settings.gitlab_hosts = "git.example.com:8443".into();
        app.dialogs.open(Dialog::AccountRepositories);
        let browser = &mut app.account_repositories;
        browser.hosts = AccountHost::all(&app.settings);
        browser.host = 2;
        browser.rows.push(RepositoryChoice {
            path: "team/tools/tides".into(),
            visibility: Some(RepositoryVisibility::Internal),
            fork: false,
        });
        app.review_account_repository(app.account_repositories.generation, 0);
        let Some(Dialog::Clone { builder, .. }) = app.dialogs.current() else {
            panic!("the Clone dialog");
        };
        assert_eq!(
            builder.resolve().as_deref(),
            Some("https://git.example.com:8443/team/tools/tides.git")
        );
    }

    /// Only the names loaded are searched, so a filter that finds nothing says there is more.
    #[test]
    fn a_filter_that_finds_nothing_says_whether_more_can_be_loaded() {
        let said = |next| {
            let mut browser = Browser::preview("github-owned-repositories");
            browser.query = "nowhere".into();
            browser.next = next;
            let ctx = crate::ui::kit::testkit::ctx();
            let mut text = Vec::new();
            for _ in 0..3 {
                text = crate::ui::kit::testkit::spoken(&ctx, |_| {
                    browser.show(&ctx, "owned-repositories-test");
                })
                .into_iter()
                .filter_map(|n| n.value.or(n.label))
                .collect();
            }
            text.join("\n")
        };
        assert!(said(Some(2)).contains("Load more to look further"));
        let last = said(None);
        assert!(last.contains("No repository matches the filter."), "{last}");
        assert!(!last.contains("Load more"), "{last}");
    }

    /// The owner is part of a name that is not the account's own, and of what is spoken.
    #[test]
    fn rows_of_other_owners_name_them() {
        let mut browser = Browser::preview("account-repositories-groups");
        let shown = buttons(&mut browser);
        assert!(shown.iter().any(|(label, _)| label == "Load more"));
        assert_eq!(shared_name(ForgeKind::GitLab), "Groups");
        let ctx = crate::ui::kit::testkit::ctx();
        let mut labels = Vec::new();
        for _ in 0..3 {
            labels = crate::ui::kit::testkit::spoken(&ctx, |_| {
                browser.show(&ctx, "owned-repositories-test");
            })
            .into_iter()
            .filter_map(|n| n.label)
            .collect();
        }
        for name in [
            "harbour/tools/berth-planner, Private",
            "harbour/tools/chart-viewer, Public, fork",
        ] {
            assert!(labels.iter().any(|l| l == name), "{name} in {labels:?}");
        }
    }
}
