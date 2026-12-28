//! The Create repository dialog: an empty repository on GitHub or GitLab under the signed-in
//! account, an organization or a group, after a confirmation that names all of it (ADR 0028).
//! From Publish it also becomes the local repository's remote and gets its branch.

use std::path::PathBuf;

use canopy_core::forge::{ForgeKind, clone_url};
use canopy_hosting::{
    MAX_OWNERS, NewRepository, Owner, RepositoryVisibility, repository_name_problem,
};
use egui::{RichText, Ui};
use egui_phosphor::regular as icon;

use crate::action::Action;
use crate::settings::CloneProtocol;
use crate::ui::kit::choice::Segmented;
use crate::ui::kit::field::TextField;
use crate::ui::kit::overlay::{Dialog as KitDialog, DialogResult, DialogWidth, InitialFocus};
use crate::ui::kit::progress::Spinner;
use crate::ui::kit::select::Select;
use crate::ui::kit::surface::Callout;
use crate::ui::kit::{Button, Size, Tone};
use crate::ui::theme::{self, palette};
use crate::ui::toast::{ToastKind, Topic};
use crate::ui::widgets::forge_icon;
use crate::views::dialogs::{Dialog, Outcome, publish_problem};
use crate::views::settings_screen::{Section, SettingsScreen};
use crate::worker::Op;

use super::CanopyApp;
use super::account_task::{AccountHost, Problem, Task, accounts_allowed};

/// The remote a published repository gets, git's own name for the first one.
const REMOTE: &str = "origin";

/// The signed-in account and who it may create a repository for.
#[derive(Debug, Clone)]
struct Signed {
    login: String,
    owners: Vec<Owner>,
    /// What the list of owners leaves out, or why it holds the account alone.
    note: Option<String>,
}

/// The local-only repository to push once its remote exists.
#[derive(Debug, Clone)]
pub(super) struct Publish {
    repo: PathBuf,
    /// Its folder's name, as the tab shows it.
    folder: String,
    branch: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum Step {
    Form,
    /// Everything is named; nothing has been sent.
    Confirm,
    /// The one request is on its way: it cannot be taken back.
    Creating,
    /// Created, with nothing to push: the path on its host.
    Created(String),
}

pub(super) struct Creator {
    publish: Option<Publish>,
    hosts: Vec<AccountHost>,
    host: usize,
    ssh: bool,
    check: Option<Task<Result<Signed, Problem>>>,
    signed: Option<Signed>,
    problem: Option<Problem>,
    owner: usize,
    name: String,
    description: String,
    visibility: RepositoryVisibility,
    step: Step,
    creating: Option<Task<Result<String, String>>>,
    /// Why the newest try failed, in the host's words.
    failure: Option<String>,
    /// A picture's fixed state: nothing is ever asked.
    fixture: bool,
}

impl Default for Creator {
    fn default() -> Self {
        Self {
            publish: None,
            hosts: Vec::new(),
            host: 0,
            ssh: false,
            check: None,
            signed: None,
            problem: None,
            owner: 0,
            name: String::new(),
            description: String::new(),
            // Making a repository public is always a choice of its own.
            visibility: RepositoryVisibility::Private,
            step: Step::Form,
            creating: None,
            failure: None,
            fixture: false,
        }
    }
}

/// `folder` as a repository name both hosts take, or nothing.
fn suggested_name(folder: &str) -> String {
    let name: String = folder
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.') {
                c
            } else {
                '-'
            }
        })
        .collect();
    let name = name.trim_matches(['-', '_', '.']).to_owned();
    if repository_name_problem(ForgeKind::GitLab, &name).is_none() {
        name
    } else {
        String::new()
    }
}

/// What the CLI's sign-in needs for this, as the CLI names it.
fn scope(kind: ForgeKind) -> &'static str {
    match kind {
        ForgeKind::GitHub => "repo",
        ForgeKind::GitLab => "api",
    }
}

fn visibility_word(visibility: RepositoryVisibility) -> &'static str {
    match visibility {
        RepositoryVisibility::Private => "Private",
        RepositoryVisibility::Internal => "Internal",
        RepositoryVisibility::Public => "Public",
    }
}

/// Who can see a repository of this visibility.
fn who_sees(visibility: RepositoryVisibility) -> &'static str {
    match visibility {
        RepositoryVisibility::Private => "Only people you give access can see it.",
        RepositoryVisibility::Internal => "Everyone signed in to this server can see it.",
        RepositoryVisibility::Public => "Anyone on the internet can see it.",
    }
}

/// Reads the account and who it may create for. An owners list that cannot be read leaves the
/// account itself, and says why.
fn signed_in(
    host: &AccountHost,
    on: std::sync::Arc<std::sync::atomic::AtomicBool>,
) -> Result<Signed, Problem> {
    let account = host.account(on)?;
    let login = account.login().to_owned();
    let plural = match host.kind {
        ForgeKind::GitHub => "organizations",
        ForgeKind::GitLab => "groups",
    };
    Ok(match account.owners() {
        Ok(found) => Signed {
            login,
            owners: found.owners,
            note: found
                .more
                .then(|| format!("Only the first {MAX_OWNERS} {plural} are listed.")),
        },
        Err(error) => Signed {
            owners: vec![Owner::Account(login.clone())],
            login,
            note: Some(format!("Your {plural} could not be listed: {error}")),
        },
    })
}

impl Creator {
    fn new(hosts: Vec<AccountHost>, ssh: bool, publish: Option<Publish>) -> Self {
        let name = publish
            .as_ref()
            .map(|p| suggested_name(&p.folder))
            .unwrap_or_default();
        Self {
            publish,
            hosts,
            ssh,
            name,
            ..Self::default()
        }
    }

    fn host(&self) -> Option<&AccountHost> {
        self.hosts.get(self.host)
    }

    /// Asks the chosen host's CLI who is signed in, and the host who may own a repository.
    fn check(&mut self, ctx: &egui::Context) {
        self.signed = None;
        self.problem = None;
        self.owner = 0;
        self.check = None;
        if self.fixture {
            return;
        }
        let Some(host) = self.host().cloned() else {
            return;
        };
        self.check = Task::start("account-owners", ctx, move |on| signed_in(&host, on));
        if self.check.is_none() {
            self.problem = Some(Problem::other("Canopy could not start the sign-in check."));
        }
    }

    /// Internal is GitLab's, and gitlab.com no longer offers it for new projects.
    fn offers_internal(&self) -> bool {
        self.host().is_some_and(|host| {
            host.kind == ForgeKind::GitLab && host.authority != host.kind.default_host()
        })
    }

    fn choose_host(&mut self, ctx: &egui::Context, host: usize) {
        if self.host == host {
            return;
        }
        self.host = host;
        self.failure = None;
        if !self.offers_internal() && self.visibility == RepositoryVisibility::Internal {
            self.visibility = RepositoryVisibility::Private;
        }
        self.check(ctx);
    }

    /// The repository the form describes, when it is complete.
    fn wanted(&self) -> Option<NewRepository> {
        let host = self.host()?;
        let name = self.name.trim();
        let owner = self.signed.as_ref()?.owners.get(self.owner)?.clone();
        repository_name_problem(host.kind, name)
            .is_none()
            .then(|| NewRepository {
                owner,
                name: name.to_owned(),
                description: self.description.trim().to_owned(),
                visibility: self.visibility,
            })
    }

    /// Sends the one request, after making sure the CLI is still signed in as the account the
    /// confirmation named.
    fn create(&mut self, ctx: &egui::Context) {
        let (Some(host), Some(new), Some(signed)) =
            (self.host().cloned(), self.wanted(), self.signed.clone())
        else {
            return;
        };
        if self.fixture || self.step != Step::Confirm {
            return;
        }
        self.failure = None;
        self.creating = Task::start("create-repository", ctx, move |on| {
            let account = host.account(on).map_err(|e| e.to_string())?;
            if !account.login().eq_ignore_ascii_case(&signed.login) {
                return Err(format!(
                    "The {} is now signed in as {}, not {}. Nothing was created.",
                    host.cli(),
                    account.login(),
                    signed.login
                ));
            }
            account.create(&new).map_err(|e| e.to_string())
        });
        if self.creating.is_some() {
            self.step = Step::Creating;
        } else {
            self.failure = Some("Canopy could not start the request. Nothing was created.".into());
        }
    }

    /// Takes the answers that arrived. Returns the path of a repository that was just created.
    fn poll(&mut self) -> Option<String> {
        if let Some(answer) = self.check.as_ref().and_then(Task::answer) {
            self.check = None;
            match answer {
                Ok(Ok(signed)) => self.signed = Some(signed),
                Ok(Err(problem)) => self.problem = Some(problem),
                Err(()) => {
                    self.problem = Some(Problem::other("The sign-in check ended unexpectedly."));
                }
            }
        }
        let answer = self.creating.as_ref().and_then(Task::answer)?;
        self.creating = None;
        match answer {
            Ok(Ok(path)) => {
                self.step = Step::Created(path.clone());
                Some(path)
            }
            Ok(Err(failure)) => {
                self.failure = Some(failure);
                self.step = Step::Form;
                None
            }
            Err(()) => {
                self.failure = Some(
                    "The request ended without an answer. The repository may have been created: \
                     look for it on the host before you try again."
                        .into(),
                );
                self.step = Step::Form;
                None
            }
        }
    }

    /// The new repository's clone address, in the protocol the settings choose.
    fn url(&self, path: &str) -> Option<String> {
        let host = self.host()?;
        clone_url(host.kind, Some(&host.authority), path, self.ssh)
    }

    fn show(
        &mut self,
        ctx: &egui::Context,
        id: impl std::hash::Hash + std::fmt::Debug,
        publish_problem: Option<&'static str>,
    ) -> Outcome {
        match self.step.clone() {
            Step::Form => self.form(ctx, id, publish_problem),
            Step::Confirm | Step::Creating => self.confirm(ctx, id, publish_problem),
            Step::Created(path) => self.created(ctx, id, &path),
        }
    }

    fn form(
        &mut self,
        ctx: &egui::Context,
        id: impl std::hash::Hash + std::fmt::Debug,
        publish_problem: Option<&'static str>,
    ) -> Outcome {
        let mut action = None;
        let mut host = self.host;
        let name_problem = self
            .host()
            .and_then(|host| repository_name_problem(host.kind, self.name.trim()));
        let missing = if let Some(problem) = publish_problem {
            Some(problem)
        } else if self.signed.is_none() {
            Some("Sign in to the host first")
        } else {
            name_problem
        };
        let publishing = self.publish.is_some();
        let result = KitDialog::new(id)
            .icon(icon::PLUS)
            .title("Create repository")
            .description(if publishing {
                "Canopy creates an empty repository, adds it as the remote and pushes the current branch."
            } else {
                "Creates an empty repository on GitHub or GitLab."
            })
            .width(DialogWidth::Form)
            .initial_focus(InitialFocus::Body)
            .body(|ui| {
                if let Some(failure) = &self.failure {
                    Callout::new(Tone::Danger, failure.as_str())
                        .title("Not created")
                        .show(ui);
                }
                let names: Vec<String> =
                    self.hosts.iter().map(|h| h.authority.clone()).collect();
                let options: Vec<(usize, &str)> =
                    names.iter().map(String::as_str).enumerate().collect();
                Select::new(&mut host, &options)
                    .label("Host")
                    .id_salt("create-host")
                    .show(ui);
                self.account(ui, &mut action);
                if self.signed.is_some() {
                    self.fields(ui, name_problem);
                }
                if let Some(problem) = publish_problem {
                    quiet(ui, problem);
                }
                if publishing
                    && Button::new("Use a repository that exists…")
                        .ghost()
                        .size(Size::Sm)
                        .show(ui)
                        .clicked()
                {
                    action = Some(Action::Publish);
                }
            })
            .footer(|f| {
                f.cancel().confirm("Review…");
                if let Some(missing) = missing {
                    f.confirm_disabled(missing);
                }
            })
            .show(ctx);
        if action.is_none() {
            self.choose_host(ctx, host);
        }
        match (result, action) {
            (_, Some(Action::RefreshRepositoryOwners)) => {
                self.check(ctx);
                Outcome::Keep
            }
            (_, Some(action)) => Outcome::Run(vec![action]),
            (DialogResult::Cancel, None) => Outcome::Close,
            (DialogResult::Confirm, None) if missing.is_none() && self.wanted().is_some() => {
                self.failure = None;
                self.step = Step::Confirm;
                ctx.request_repaint();
                Outcome::Keep
            }
            _ => Outcome::Keep,
        }
    }

    /// Who is signed in, or why nobody is and the way out.
    fn account(&self, ui: &mut Ui, action: &mut Option<Action>) {
        let Some(host) = self.host() else { return };
        if self.check.is_some() {
            Spinner::new()
                .size(Size::Sm)
                .label("Checking the sign-in…")
                .show(ui);
        } else if let Some(problem) = &self.problem {
            Callout::new(Tone::Warning, problem.message.as_str())
                .title(format!("No sign-in to {}", host.name()))
                .show(ui);
            ui.horizontal(|ui| {
                let accounts = Button::new("Open Accounts");
                let retry = Button::new("Retry");
                // The way out leads: the sign-in when that is missing, else another try.
                let (accounts, retry) = if problem.sign_in {
                    let accounts = accounts.primary().show(ui).clicked();
                    (accounts, retry.secondary().show(ui).clicked())
                } else {
                    let retry = retry.primary().show(ui).clicked();
                    (accounts.secondary().show(ui).clicked(), retry)
                };
                if accounts {
                    *action = Some(Action::SettingsAt(Section::Accounts));
                } else if retry {
                    *action = Some(Action::RefreshRepositoryOwners);
                }
            });
        } else if let Some(signed) = &self.signed {
            quiet(ui, &format!("Signed in as {}", signed.login));
        }
    }

    fn fields(&mut self, ui: &mut Ui, name_problem: Option<&str>) {
        let kind = self.host().map(|h| h.kind);
        let internal = self.offers_internal();
        let Some(signed) = &self.signed else { return };
        let owners: Vec<(usize, &str)> = signed
            .owners
            .iter()
            .enumerate()
            .map(|(i, owner)| (i, owner.path()))
            .collect();
        let mut owner = Select::new(&mut self.owner, &owners)
            .label("Owner")
            .id_salt("create-owner");
        if let Some(note) = &signed.note {
            owner = owner.helper(note.as_str());
        }
        owner.show(ui);
        // An empty name is said by the disabled button, not as an error.
        let error = name_problem.filter(|_| !self.name.trim().is_empty());
        let name = TextField::new(&mut self.name)
            .label("Name")
            .placeholder("my-project")
            .error(error)
            .id_salt("create-name")
            .show(ui);
        if !name.lost_focus() && ui.memory(|m| m.focused().is_none()) {
            name.request_focus();
        }
        TextField::new(&mut self.description)
            .label("Description (optional)")
            .id_salt("create-description")
            .show(ui);
        let mut options = vec![(RepositoryVisibility::Private, "Private")];
        if internal {
            options.push((RepositoryVisibility::Internal, "Internal"));
        }
        options.push((RepositoryVisibility::Public, "Public"));
        ui.vertical(|ui| {
            ui.spacing_mut().item_spacing.y = theme::XS;
            Segmented::new(&mut self.visibility, &options)
                .label("Visibility")
                .id_salt("create-visibility")
                .show(ui);
            quiet(ui, who_sees(self.visibility));
        });
        debug_assert!(kind.is_some(), "an account belongs to a host");
    }

    fn confirm(
        &mut self,
        ctx: &egui::Context,
        id: impl std::hash::Hash + std::fmt::Debug,
        publish_problem: Option<&'static str>,
    ) -> Outcome {
        let creating = self.step == Step::Creating;
        let (Some(host), Some(new), Some(signed)) =
            (self.host().cloned(), self.wanted(), self.signed.clone())
        else {
            self.step = Step::Form;
            return Outcome::Keep;
        };
        let public = new.visibility == RepositoryVisibility::Public;
        let label = match (&self.publish, public) {
            (Some(_), _) => "Create and push",
            (None, true) => "Create public repository",
            (None, false) => "Create repository",
        };
        let result = KitDialog::new(id)
            .icon(forge_icon(host.kind))
            .title("Create this repository?")
            .width(DialogWidth::Form)
            .initial_focus(InitialFocus::Confirm)
            .body(|ui| {
                line(ui, "Host", &host.authority);
                let owner = match &new.owner {
                    Owner::Account(login) => format!("{login} (you)"),
                    Owner::Organization(login) => format!("{login} (organization)"),
                    Owner::Group { path, .. } => format!("{path} (group)"),
                };
                line(ui, "Owner", &owner);
                line(ui, "Name", &new.name);
                if !new.description.is_empty() {
                    line(ui, "Description", &new.description);
                }
                let seen = format!(
                    "{}. {}",
                    visibility_word(new.visibility),
                    who_sees(new.visibility)
                );
                line(ui, "Visibility", &seen);
                ui.add_space(theme::XS);
                if let Some(publish) = &self.publish {
                    quiet(
                        ui,
                        &format!(
                            "It becomes the remote {REMOTE} of {}, and {} is pushed to it.",
                            publish.folder, publish.branch
                        ),
                    );
                } else {
                    quiet(
                        ui,
                        "It starts empty, without a README, licence or .gitignore.",
                    );
                }
                quiet(
                    ui,
                    &format!(
                        "Uses the {}'s sign-in as {}, which needs the {} scope.",
                        host.cli(),
                        signed.login,
                        scope(host.kind)
                    ),
                );
                if public {
                    let what = if self.publish.is_some() {
                        "Anyone can read this repository and every commit that is pushed to it."
                    } else {
                        "Anyone can read this repository."
                    };
                    Callout::new(Tone::Warning, what).show(ui);
                }
                if let Some(problem) = publish_problem.filter(|_| !creating) {
                    quiet(ui, problem);
                }
            })
            .footer(|f| {
                // Once it is sent there is no way back, so none is offered.
                if !creating {
                    f.cancel_label("Back");
                }
                f.confirm(label).confirm_loading(creating);
                if let Some(problem) = publish_problem.filter(|_| !creating) {
                    f.confirm_disabled(problem);
                }
            })
            .show(ctx);
        match result {
            DialogResult::Cancel if !creating => self.step = Step::Form,
            DialogResult::Confirm if !creating && publish_problem.is_none() => self.create(ctx),
            _ => {}
        }
        Outcome::Keep
    }

    fn created(
        &self,
        ctx: &egui::Context,
        id: impl std::hash::Hash + std::fmt::Debug,
        path: &str,
    ) -> Outcome {
        let Some(host) = self.host() else {
            return Outcome::Close;
        };
        let mut open = false;
        let result = KitDialog::new(id)
            .icon(icon::CHECK_CIRCLE)
            .icon_tone(Tone::Success)
            .title("Repository created")
            .description(format!("{path} on {} is empty and ready.", host.authority))
            .width(DialogWidth::Form)
            .initial_focus(InitialFocus::Confirm)
            .body(|ui| {
                open = Button::new(format!("Open on {}", host.kind.name()))
                    .icon(forge_icon(host.kind))
                    .secondary()
                    .show(ui)
                    .clicked();
            })
            .footer(|f| {
                f.cancel_label("Close").confirm("Clone…");
            })
            .show(ctx);
        if open {
            let page = format!("https://{}/{path}", host.authority);
            return Outcome::RunKeep(vec![Action::OpenUrl(page)]);
        }
        match result {
            DialogResult::Open => Outcome::Keep,
            DialogResult::Cancel => Outcome::Close,
            DialogResult::Confirm => Outcome::Run(vec![Action::CloneProject {
                kind: host.kind,
                host: host.authority.clone(),
                project: path.to_owned(),
            }]),
        }
    }

    /// A fixed state for a picture (`--overlay create-repository*`).
    pub(super) fn preview(state: &str) -> Self {
        let mut creator = Self::new(
            vec![
                AccountHost {
                    kind: ForgeKind::GitHub,
                    authority: "github.com".into(),
                },
                AccountHost {
                    kind: ForgeKind::GitLab,
                    authority: "gitlab.com".into(),
                },
                AccountHost {
                    kind: ForgeKind::GitLab,
                    authority: "git.example.com".into(),
                },
            ],
            false,
            None,
        );
        creator.fixture = true;
        creator.name = "tide-tables".into();
        creator.description = "Tide times for small harbours".into();
        creator.signed = Some(Signed {
            login: "fixture-account".into(),
            owners: vec![
                Owner::Account("fixture-account".into()),
                Owner::Organization("example-org".into()),
            ],
            note: None,
        });
        match state {
            "create-repository-signed-out" => {
                creator.signed = None;
                creator.problem = Some(Problem {
                    message: "The GitHub CLI (gh) is not signed in to github.com. Run `gh auth login --hostname github.com` to sign in.".into(),
                    sign_in: true,
                });
            }
            "create-repository-internal" => {
                creator.host = creator.hosts.len() - 1;
                creator.visibility = RepositoryVisibility::Internal;
                creator.owner = 1;
                creator.signed = Some(Signed {
                    login: "fixture-account".into(),
                    owners: vec![
                        Owner::Account("fixture-account".into()),
                        Owner::Group {
                            id: 7,
                            path: "harbour/tools".into(),
                        },
                    ],
                    note: Some(format!("Only the first {MAX_OWNERS} groups are listed.")),
                });
            }
            "create-repository-refused" => {
                creator.failure = Some("The server rejected the request (HTTP 422): Repository creation failed.; name already exists on this account".into());
            }
            "create-repository-confirm" => {
                creator.step = Step::Confirm;
                creator.owner = 1;
            }
            "create-repository-publish" => {
                creator.step = Step::Confirm;
                creator.visibility = RepositoryVisibility::Public;
                creator.publish = Some(Publish {
                    repo: PathBuf::new(),
                    folder: "tide-tables".into(),
                    branch: "main".into(),
                });
            }
            "create-repository-created" => {
                creator.step = Step::Created("example-org/tide-tables".into());
            }
            _ => {}
        }
        creator
    }
}

/// A line of secondary text.
fn quiet(ui: &mut Ui, text: &str) {
    let p = palette(ui.ctx());
    ui.add(
        egui::Label::new(
            RichText::new(text)
                .size(theme::metrics().meta_size)
                .color(p.text_dim),
        )
        .wrap(),
    );
}

/// How wide the names of the confirmation's lines are.
const LINE_NAME: f32 = 96.0;

/// One line of the confirmation: what it is, dim, then its value, wrapped.
fn line(ui: &mut Ui, name: &str, value: &str) {
    let p = palette(ui.ctx());
    let size = theme::metrics().body_size;
    ui.horizontal_top(|ui| {
        ui.allocate_ui_with_layout(
            egui::vec2(LINE_NAME, 0.0),
            egui::Layout::top_down(egui::Align::Min),
            |ui| {
                ui.set_width(LINE_NAME);
                ui.label(RichText::new(name).size(size).color(p.text_dim));
            },
        );
        ui.add(egui::Label::new(RichText::new(value).size(size).color(p.text)).wrap());
    });
}

impl CanopyApp {
    /// Opens the dialog and asks the first host's CLI who is signed in. With hosting off it opens
    /// the setting instead, and before the start-up questions are answered it does nothing.
    pub(super) fn open_create_repository(&mut self, ctx: &egui::Context, publish: bool) {
        if self.screenshot.is_some() {
            return;
        }
        if !accounts_allowed(&self.settings) {
            if crate::ui::legal::pending(&self.settings).is_none() {
                self.open_settings(SettingsScreen::at(Section::Integrations));
            }
            return;
        }
        let tab = self.tab();
        let publish = if publish {
            let Some(publish) = tab.and_then(|tab| {
                Some(Publish {
                    repo: tab.path.clone(),
                    folder: crate::tab::folder_name(&tab.path),
                    branch: tab.snap.as_ref()?.head.branch.clone().unwrap_or_default(),
                })
            }) else {
                return;
            };
            Some(publish)
        } else {
            None
        };
        let protocol = publish.as_ref().map_or(self.settings.clone_protocol, |p| {
            self.settings.protocol_for(&p.repo)
        });
        let hosts = AccountHost::all(&self.settings);
        self.creator = Creator::new(hosts, protocol == CloneProtocol::Ssh, publish);
        self.dialogs.open(Dialog::CreateRepository);
        self.creator.check(ctx);
    }

    pub(super) fn show_create_repository(
        &mut self,
        ctx: &egui::Context,
        id: impl std::hash::Hash + std::fmt::Debug,
    ) -> Outcome {
        let problem = self.creator.publish.as_ref().and_then(|publish| {
            publish_problem(self.tabs.iter().find(|tab| tab.path == publish.repo))
        });
        // A picture shows a repository that is not open.
        let problem = problem.filter(|_| !self.creator.fixture);
        self.creator.show(ctx, id, problem)
    }

    /// Runs every frame: takes the answers, and lets go of the session when the dialog is gone or
    /// hosting was turned off.
    pub(super) fn update_create_repository(&mut self, ctx: &egui::Context) {
        if self.creator.fixture {
            return;
        }
        let open = self.dialogs.any(|d| matches!(d, Dialog::CreateRepository));
        if !open || !accounts_allowed(&self.settings) {
            if open {
                self.dialogs
                    .close_where(|d| matches!(d, Dialog::CreateRepository));
            }
            if !self.creator.hosts.is_empty() {
                self.creator = Creator::default();
            }
            return;
        }
        let Some(path) = self.creator.poll() else {
            return;
        };
        let host = self
            .creator
            .host()
            .map(AccountHost::name)
            .unwrap_or_default();
        tracing::info!(host, "created a repository");
        let Some(publish) = self.creator.publish.clone() else {
            // The dialog says so itself, and offers to clone it.
            return;
        };
        let url = self.creator.url(&path);
        self.dialogs
            .close_where(|d| matches!(d, Dialog::CreateRepository));
        self.creator = Creator::default();
        // Said before the push: whatever happens to that, the repository is there.
        self.toasts.push_for(
            ctx,
            ToastKind::Success,
            Topic::Finished,
            "Repository created",
            format!("{path} on {host}"),
            Some(&publish.repo),
        );
        if let Some(url) = url {
            if let Some(tab) = self.tabs.iter_mut().find(|tab| tab.path == publish.repo) {
                tab.created_remote = Some(format!("{path} on {host}"));
            }
            self.apply(
                ctx,
                vec![Action::OpIn {
                    repo: publish.repo,
                    op: Op::PublishRepository {
                        branch: publish.branch,
                        name: REMOTE.into(),
                        url,
                    },
                }],
            );
        }
    }
}

#[cfg(test)]
mod tests {
    use super::super::test_app;
    use super::*;
    use crate::tab::RepoTab;
    use crate::ui::kit::testkit;
    use crate::worker::{Job, Worker};
    use std::sync::atomic::Ordering;

    /// An app with hosting on, the start-up questions answered and a local-only repository open
    /// on `main`, whose jobs are returned.
    fn app() -> (CanopyApp, crossbeam_channel::Receiver<Job>) {
        let mut app = test_app();
        app.settings.hosting_api = true;
        app.settings.accepted_terms = crate::ui::legal::TERMS_VERSION.into();
        app.settings.accepted_privacy = crate::ui::legal::PRIVACY_VERSION.into();
        app.settings.crash_reports = Some(false);
        let (worker, _, jobs) = Worker::detached();
        let prefs = crate::settings::DiffPrefs::default();
        let mut tab = RepoTab::with_worker("tide-tables".into(), 100, prefs, worker);
        let mut snap = canopy_core::RepoSnapshot::default();
        snap.head.branch = Some("main".into());
        snap.head.oid = Some(canopy_core::Oid::ZERO_SHA1);
        tab.snap = Some(std::sync::Arc::new(snap));
        app.tabs.push(tab);
        (app, jobs)
    }

    /// The dialog on its confirmation, as after Review…, with nothing sent.
    fn on_confirmation(app: &mut CanopyApp, publish: bool) {
        let mut creator = Creator::preview("create-repository-confirm");
        // Not a picture: its answers are taken.
        creator.fixture = false;
        creator.publish = publish.then(|| Publish {
            repo: "tide-tables".into(),
            folder: "tide-tables".into(),
            branch: "main".into(),
        });
        app.creator = creator;
        app.dialogs.open(Dialog::CreateRepository);
    }

    fn published(jobs: &crossbeam_channel::Receiver<Job>) -> Vec<(String, String, String)> {
        jobs.try_iter()
            .filter_map(|job| match job {
                Job::Op(Op::PublishRepository { branch, name, url }) => Some((branch, name, url)),
                _ => None,
            })
            .collect()
    }

    /// The words of the dialog and its buttons.
    fn spoken(creator: &mut Creator) -> Vec<testkit::Spoken> {
        let ctx = testkit::ctx();
        let mut nodes = Vec::new();
        for _ in 0..3 {
            nodes = testkit::spoken(&ctx, |_| {
                creator.show(&ctx, "create-test", None);
            });
        }
        nodes
    }

    fn words(nodes: &[testkit::Spoken]) -> String {
        nodes
            .iter()
            .flat_map(|n| [n.label.as_deref(), n.value.as_deref()])
            .flatten()
            .collect::<Vec<_>>()
            .join("\n")
    }

    #[test]
    fn the_confirmation_names_all_that_is_created_and_the_sign_in_it_uses() {
        let mut private = Creator::preview("create-repository-confirm");
        let said = words(&spoken(&mut private));
        for part in [
            "github.com",
            "example-org (organization)",
            "tide-tables",
            "Private. Only people you give access can see it.",
            "GitHub CLI's sign-in as fixture-account",
            "repo scope",
            "Create repository",
        ] {
            assert!(said.contains(part), "{part} in {said}");
        }
        assert!(!said.contains("Anyone can read"), "{said}");

        let mut public = Creator::preview("create-repository-publish");
        let said = words(&spoken(&mut public));
        for part in [
            "Public. Anyone on the internet can see it.",
            "Anyone can read this repository and every commit",
            "It becomes the remote origin of tide-tables, and main is pushed to it.",
            "Create and push",
        ] {
            assert!(said.contains(part), "{part} in {said}");
        }

        let mut gitlab = Creator::preview("create-repository-internal");
        gitlab.step = Step::Confirm;
        let said = words(&spoken(&mut gitlab));
        for part in [
            "git.example.com",
            "harbour/tools (group)",
            "Internal. Everyone signed in to this server can see it.",
            "api scope",
        ] {
            assert!(said.contains(part), "{part} in {said}");
        }
    }

    #[test]
    fn a_new_form_is_private_and_public_is_only_ever_chosen() {
        assert_eq!(Creator::default().visibility, RepositoryVisibility::Private);
        // Internal does not survive a change to a host without it, nor turn into Public.
        let mut creator = Creator::preview("create-repository-internal");
        assert!(creator.offers_internal());
        for host in [1, 0] {
            creator.choose_host(&egui::Context::default(), host);
            assert!(!creator.offers_internal());
            assert_eq!(creator.visibility, RepositoryVisibility::Private);
            assert!(creator.signed.is_none(), "another host, another account");
        }
    }

    #[test]
    fn nothing_opens_or_is_asked_without_consent_or_with_hosting_off() {
        let ctx = egui::Context::default();
        let (mut off, _jobs) = app();
        off.settings.hosting_api = false;
        let (mut unanswered, _jobs) = app();
        unanswered.settings.accepted_privacy.clear();
        for app in [&mut off, &mut unanswered] {
            for publish in [false, true] {
                app.open_create_repository(&ctx, publish);
                assert!(app.creator.check.is_none() && app.creator.hosts.is_empty());
                assert!(!app.dialogs.any(|d| matches!(d, Dialog::CreateRepository)));
            }
        }
        assert!(off.settings_screen.is_some(), "where it is turned on");
    }

    #[test]
    fn going_back_from_the_confirmation_sends_nothing() {
        let ctx = testkit::ctx();
        let mut creator = Creator::preview("create-repository-confirm");
        let mut back = None;
        for _ in 0..3 {
            back = testkit::spoken(&ctx, |_| {
                creator.show(&ctx, "create-test", None);
            })
            .into_iter()
            .find(|n| n.label.as_deref() == Some("Back"))
            .and_then(|n| n.bounds);
        }
        testkit::click(&ctx, back.expect("Back").center(), |_| {
            creator.show(&ctx, "create-test", None);
        });
        assert_eq!(creator.step, Step::Form);
        assert!(creator.creating.is_none());
        assert_eq!(creator.name, "tide-tables", "the form is as it was");
    }

    /// Once the request is out nothing takes it back: no Back, and Escape changes nothing.
    #[test]
    fn a_request_on_its_way_cannot_be_left() {
        let mut creator = Creator::preview("create-repository-confirm");
        creator.step = Step::Creating;
        let said = spoken(&mut creator);
        assert!(said.iter().all(|n| n.label.as_deref() != Some("Back")));
        let ctx = testkit::ctx();
        let escape = egui::Event::Key {
            key: egui::Key::Escape,
            physical_key: None,
            pressed: true,
            repeat: false,
            modifiers: egui::Modifiers::NONE,
        };
        for events in [Vec::new(), vec![escape], Vec::new()] {
            testkit::spoken_with(&ctx, events, |_| {
                let outcome = creator.show(&ctx, "create-test", None);
                assert!(matches!(outcome, Outcome::Keep));
            });
        }
        assert_eq!(creator.step, Step::Creating);
    }

    #[test]
    fn a_refusal_adds_no_remote_and_keeps_the_form_with_the_hosts_words() {
        let ctx = egui::Context::default();
        let (mut app, jobs) = app();
        on_confirmation(&mut app, true);
        app.creator.step = Step::Creating;
        app.creator.creating = Some(Task::answered(Err("name already exists".into())).0);
        app.update_create_repository(&ctx);
        assert_eq!(published(&jobs), []);
        assert!(matches!(
            app.dialogs.current(),
            Some(Dialog::CreateRepository)
        ));
        assert_eq!(app.creator.step, Step::Form);
        assert_eq!(app.creator.failure.as_deref(), Some("name already exists"));
        app.creator.fixture = true;
        assert!(words(&spoken(&mut app.creator)).contains("name already exists"));
    }

    #[test]
    fn a_created_repository_is_published_to_from_the_repository_that_asked() {
        let ctx = egui::Context::default();
        let (mut app, jobs) = app();
        // Another repository is in front by the time the answer comes.
        let (worker, _, other_jobs) = Worker::detached();
        let prefs = crate::settings::DiffPrefs::default();
        app.tabs
            .push(RepoTab::with_worker("other".into(), 100, prefs, worker));
        app.active = 1;
        on_confirmation(&mut app, true);
        app.creator.step = Step::Creating;
        app.creator.creating = Some(Task::answered(Ok("example-org/tide-tables".into())).0);
        app.update_create_repository(&ctx);
        assert_eq!(
            published(&jobs),
            [(
                "main".into(),
                "origin".into(),
                "https://github.com/example-org/tide-tables.git".into()
            )]
        );
        assert_eq!(published(&other_jobs), []);
        assert!(app.dialogs.current().is_none());
    }

    /// Cards for finished work are off by default, so the failure itself says what is on the host.
    #[test]
    fn a_push_that_fails_says_that_the_repository_exists() {
        use crate::worker::{Event, OpKind};
        let ctx = egui::Context::default();
        let (mut app, _) = app();
        let (worker, events, _jobs) = Worker::detached();
        app.tabs[0].worker = worker;
        on_confirmation(&mut app, true);
        app.creator.step = Step::Creating;
        app.creator.creating = Some(Task::answered(Ok("example-org/tide-tables".into())).0);
        app.update_create_repository(&ctx);
        let mut bodies = Vec::new();
        for _ in 0..2 {
            let _ = events.send(Event::OpFinished {
                label: "Publishing main".into(),
                kind: OpKind::Publish,
                announce: true,
                result: Err("fatal: could not read from remote".into()),
            });
            bodies.extend(app.tabs[0].poll(&[]).into_iter().map(|notice| notice.body));
        }
        assert!(bodies[0].contains("fatal: could not read from remote"));
        assert!(bodies[0].contains("example-org/tide-tables"), "{bodies:?}");
        assert!(!bodies[1].contains("example-org"), "only its own push");
    }

    /// A repository Canopy may not push from is found out before anything is created.
    #[test]
    fn an_untrusted_repository_is_not_published() {
        let (mut app, _jobs) = app();
        assert_eq!(publish_problem(app.tabs.first()), None);
        app.tabs[0].trust = crate::tab::RepoTrust::Untrusted;
        assert_eq!(
            publish_problem(app.tabs.first()),
            Some("Trust this repository before publishing.")
        );
    }

    #[test]
    fn a_repository_created_on_its_own_stays_on_screen_and_pushes_nothing() {
        let ctx = egui::Context::default();
        let (mut app, jobs) = app();
        on_confirmation(&mut app, false);
        app.creator.step = Step::Creating;
        app.creator.creating = Some(Task::answered(Ok("example-org/tide-tables".into())).0);
        app.update_create_repository(&ctx);
        assert_eq!(
            app.creator.step,
            Step::Created("example-org/tide-tables".into())
        );
        assert_eq!(published(&jobs), []);
        let said = words(&spoken(&mut app.creator));
        assert!(
            said.contains("example-org/tide-tables on github.com"),
            "{said}"
        );
    }

    #[test]
    fn turning_hosting_off_lets_go_of_the_account() {
        let ctx = egui::Context::default();
        let (mut app, _jobs) = app();
        on_confirmation(&mut app, false);
        let (task, on) = Task::answered(Err(Problem::other("must not be shown")));
        app.creator.check = Some(task);
        app.settings.hosting_api = false;
        app.update_create_repository(&ctx);
        assert!(!on.load(Ordering::SeqCst));
        assert!(app.dialogs.current().is_none());
        assert!(app.creator.signed.is_none() && app.creator.problem.is_none());
    }

    #[test]
    fn the_folder_suggests_a_name_both_hosts_take() {
        for (folder, name) in [
            ("tide-tables", "tide-tables"),
            ("My Project", "My-Project"),
            (".dotfiles", "dotfiles"),
            ("été", "t"),
            ("---", ""),
            ("site.git", ""),
        ] {
            assert_eq!(suggested_name(folder), name, "{folder}");
        }
    }
}
