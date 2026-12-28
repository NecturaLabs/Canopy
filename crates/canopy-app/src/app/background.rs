//! Work polled every frame: worker and hosting events, credential prompts, the update check
//! and auto-fetch.

use super::*;
use std::path::Path;

use canopy_core::identity::{Scope, Source};

use crate::identity_worker::Event as IdentityEvent;
use crate::tab::{Delivery, Notice, REQUESTS_REFRESH_EVERY, RepoTrust};
use crate::views::settings_screen::source_label;

/// What the first-launch identity question should do now.
#[derive(Debug, PartialEq, Eq)]
enum IdentityStep {
    /// Not yet: already asked, a consent question or the question itself is on screen, or the
    /// global identity has not been read.
    Wait,
    /// A sensible global identity exists, so there is nothing to ask.
    Settled,
    /// Show the question.
    Ask,
}

/// The kind and the filter topic a repository [`Notice`](crate::tab::Notice) is announced under.
fn notice_route(ok: bool, delivery: Delivery) -> (ToastKind, Topic) {
    match (ok, delivery) {
        (true, _) => (ToastKind::Success, Topic::Finished),
        (false, Delivery::Attention | Delivery::MissingTool(_)) => {
            (ToastKind::Attention, Topic::Attention)
        }
        (
            false,
            Delivery::Card
            | Delivery::Undoable(_)
            | Delivery::Quiet
            | Delivery::ForcePushStopped(_),
        ) => (ToastKind::Error, Topic::Error),
    }
}

/// Announces a repository notice under the topic and delivery it carries.
pub(super) fn announce_notice(toasts: &mut Toasts, ctx: &egui::Context, repo: &Path, n: Notice) {
    let (kind, topic) = notice_route(n.ok, n.delivery);
    match n.delivery {
        Delivery::Quiet => toasts.push_quiet_for(ctx, kind, topic, n.title, n.body, repo),
        Delivery::ForcePushStopped(pin) => {
            toasts.push_force_push_stopped(ctx, n.title, n.body, repo, pin);
        }
        Delivery::MissingTool(guide) => {
            toasts.push_missing_tool(ctx, n.title, n.body, repo, guide);
        }
        Delivery::Undoable(id) => toasts.push_undoable(ctx, kind, topic, n.title, n.body, repo, id),
        Delivery::Card | Delivery::Attention => {
            toasts.push_for(ctx, kind, topic, n.title, n.body, Some(repo));
        }
    }
}

#[expect(
    clippy::fn_params_excessive_bools,
    reason = "the step is decided from independent facts about the app's state"
)]
fn identity_step(
    asked: bool,
    consent_pending: bool,
    dialog_open: bool,
    global: Option<&Identity>,
    global_failed: bool,
) -> IdentityStep {
    if asked || consent_pending || dialog_open {
        return IdentityStep::Wait;
    }
    match global {
        Some(identity) if identity.warning().is_none() => IdentityStep::Settled,
        Some(_) => IdentityStep::Ask,
        None if global_failed => IdentityStep::Ask,
        None => IdentityStep::Wait,
    }
}

/// The toast for a finished save or clear. A clear reports what Git uses now, since a value that
/// also comes from another file keeps winning.
fn changed_toast(
    cleared: bool,
    scope: Scope,
    result: Result<(), String>,
    now: Option<&Identity>,
) -> (ToastKind, &'static str, String) {
    match result {
        Err(error) => (ToastKind::Error, "Could not change Git identity", error),
        Ok(()) if cleared => (
            ToastKind::Success,
            "Git identity cleared",
            cleared_body(scope, now),
        ),
        Ok(()) => (
            ToastKind::Success,
            "Git identity saved",
            "Future commits use it, unless an environment variable or an author setting overrides it."
                .to_owned(),
        ),
    }
}

fn cleared_body(scope: Scope, now: Option<&Identity>) -> String {
    let Some(now) = now else {
        return "Removed from that configuration file. Settings → Git shows what Git uses now."
            .to_owned();
    };
    let cleared_scope = match scope {
        Scope::Local => "local",
        Scope::Global => "global",
    };
    let author = &now.author;
    if let Some(field) = [&author.name, &author.email]
        .into_iter()
        .find(|f| matches!(&f.source, Some(Source::Config { scope, .. }) if scope == cleared_scope))
    {
        return format!(
            "Some of it is still set in {}, which Canopy did not change.",
            source_label(field.source.as_ref())
        );
    }
    if !author.usable {
        return "Git has no usable identity now.".to_owned();
    }
    format!(
        "Git now uses {} <{}>: name from {}, email from {}.",
        author.name.value,
        author.email.value,
        source_label(author.name.source.as_ref()),
        source_label(author.email.source.as_ref()),
    )
}

/// A save started from the first-launch dialog closes it when it worked and re-enables it when
/// it did not, so the user can correct the values.
fn settle_identity_dialog(dialogs: &mut DialogStack, saved: bool) {
    if saved {
        dialogs.close_where(|d| matches!(d, Dialog::Identity { pending: true, .. }));
    } else if let Some(Dialog::Identity { pending, .. }) = dialogs.current_mut() {
        *pending = false;
    }
}

/// The question before a force push: the branch and the remote branch it overwrites, and the
/// commit the remote branch was at, which the push is pinned to.
pub(super) fn force_push_dialog(repo: &Path, target: canopy_core::PushTarget) -> Dialog {
    let canopy_core::PushTarget {
        branch,
        remote,
        dest,
        seen,
        ..
    } = &target;
    let body = match seen {
        Some(oid) => format!(
            "This replaces {remote}/{dest}, which your last fetch saw at {}, with your local {branch}. If it has moved since, Git refuses and nothing changes.",
            canopy_core::short_id(*oid)
        ),
        None => format!(
            "Your last fetch did not see {remote}/{dest}. If the remote has it, Git refuses and nothing changes."
        ),
    };
    Dialog::Confirm {
        title: format!("Force push {branch} to {remote}/{dest}?"),
        body,
        confirm: format!("Force push {branch}"),
        danger: true,
        repo: repo.to_path_buf(),
        op: Op::ForcePush(target),
    }
}

impl CanopyApp {
    /// Whether Settings may write the git configuration (Edit my Git config); when not, says so
    /// and settles the screen, which never offers a write then.
    pub(super) fn may_edit_git_config(&mut self, ctx: &egui::Context) -> bool {
        if self.settings.edit_git_config {
            return true;
        }
        if let Some(screen) = &mut self.settings_screen {
            screen.git_config_finished();
        }
        self.toasts.push(
            ctx,
            ToastKind::Error,
            Topic::Error,
            "Git settings were not saved",
            "Edit my Git config is off in Settings → Git.",
        );
        false
    }

    pub(super) fn request_git_config(&mut self, ctx: &egui::Context, job: IdentityJob) {
        if self
            .identity_worker
            .as_ref()
            .is_some_and(|worker| worker.send(job))
        {
            return;
        }
        if let Some(screen) = &mut self.settings_screen {
            screen.git_config_finished();
        }
        self.toasts.push(
            ctx,
            ToastKind::Error,
            Topic::Error,
            "Git settings were not saved",
            "The Git settings helper is unavailable. Restart Canopy and try again.",
        );
    }

    pub(super) fn request_identity(&mut self, job: IdentityJob) {
        let after_git_recovery = matches!(job, IdentityJob::ReadGlobalAfterGitRecovery);
        if self
            .identity_worker
            .as_ref()
            .is_some_and(|worker| worker.send(job))
        {
            self.identity_recovery_reads += usize::from(after_git_recovery);
            return;
        }
        tracing::error!("could not queue Git identity work");
        // Without this Settings would say "Reading Git identity…" for ever.
        let message =
            "Git identity is unavailable: its helper thread is not running. Restart Canopy.";
        self.global_identity_error = Some(message.to_owned());
        for tab in &mut self.tabs {
            tab.identity_error = Some(message.to_owned());
        }
    }

    pub(super) fn offer_identity_step(&mut self) {
        if !self.git_version.starts_with("git version ") || self.identity_recovery_reads != 0 {
            return;
        }
        let step = identity_step(
            self.settings.identity_asked,
            crate::ui::legal::pending(&self.settings).is_some(),
            self.dialogs.any(|d| matches!(d, Dialog::Identity { .. })),
            self.global_identity.as_ref(),
            self.global_identity_error.is_some(),
        );
        match step {
            IdentityStep::Wait => return,
            IdentityStep::Settled => {
                self.settings.identity_asked = true;
                return;
            }
            IdentityStep::Ask => {}
        }
        // The question counts as asked once it is on screen, so dismissing it any way (Escape, a
        // click outside) does not bring it back at every launch.
        self.settings.identity_asked = true;
        self.dialogs.open(Dialog::Identity {
            name: self
                .global_identity
                .as_ref()
                .map_or(String::new(), |i| i.author.name.value.clone()),
            email: self
                .global_identity
                .as_ref()
                .map_or(String::new(), |i| i.author.email.value.clone()),
            pending: false,
        });
    }

    fn poll_identity(&mut self, ctx: &egui::Context) {
        let Some(worker) = &self.identity_worker else {
            return;
        };
        let events: Vec<_> = worker.events.try_iter().collect();
        for event in events {
            match event {
                IdentityEvent::ConfigChanged {
                    repo,
                    recommended,
                    result,
                } => {
                    if recommended && result.is_ok() {
                        self.settings.use_recommended_git_choices();
                    }
                    if let Some(screen) = &mut self.settings_screen {
                        screen.git_config_finished();
                    }
                    match result {
                        Ok(()) => self.toasts.push(ctx, ToastKind::Success, Topic::Confirmation,
                            "Git settings saved", if recommended {
                                "The recommended values are in your global Git config. Repositories with their own values keep them."
                            } else { "Your Git config was updated." }),
                        Err(error) => self.toasts.push(ctx, ToastKind::Error, Topic::Error,
                            "Git settings were not fully saved", error),
                    }
                    // A tab that has not loaded reads all of this when it first does.
                    let paths: Vec<_> = self
                        .tabs
                        .iter()
                        .filter(|tab| tab.is_loaded())
                        .filter(|tab| repo.as_ref().is_none_or(|path| tab.path == *path))
                        .map(|tab| {
                            tab.refresh();
                            tab.path.clone()
                        })
                        .collect();
                    for path in paths {
                        self.request_identity(IdentityJob::ReadRepo(path.clone()));
                        self.read_config_for(ctx, &path);
                    }
                    self.request_identity(IdentityJob::ReadGlobal);
                }
                IdentityEvent::Repo { path, result } => {
                    if let Some(tab) = self.tabs.iter_mut().find(|t| t.path == path) {
                        match result {
                            Ok(identity) => {
                                tab.identity = Some(identity);
                                tab.identity_error = None;
                            }
                            Err(error) => {
                                tab.identity_error = Some(error);
                                tab.identity = None;
                            }
                        }
                    }
                }
                IdentityEvent::Global {
                    result,
                    after_git_recovery,
                } => {
                    if after_git_recovery {
                        self.identity_recovery_reads -= 1;
                    }
                    if self.identity_recovery_reads != 0 {
                        continue;
                    }
                    match result {
                        Ok(identity) => {
                            self.global_identity = Some(identity);
                            self.global_identity_error = None;
                        }
                        Err(error) => {
                            self.global_identity_error = Some(error);
                            self.global_identity = None;
                        }
                    }
                    self.offer_identity_step();
                }
                IdentityEvent::Changed {
                    scope,
                    cleared,
                    result,
                    now,
                } => {
                    settle_identity_dialog(&mut self.dialogs, result.is_ok());
                    let (kind, title, body) = changed_toast(cleared, scope, result, now.as_ref());
                    let topic = if kind == ToastKind::Error {
                        Topic::Error
                    } else {
                        Topic::Confirmation
                    };
                    self.toasts.push(ctx, kind, topic, title, body);
                    let loaded: Vec<_> = self
                        .tabs
                        .iter()
                        .filter(|t| t.is_loaded())
                        .map(|t| t.path.clone())
                        .collect();
                    for path in loaded {
                        self.request_identity(IdentityJob::ReadRepo(path));
                    }
                    self.request_identity(IdentityJob::ReadGlobal);
                }
            }
        }
    }

    /// Runs the start-up update check if one is due.
    pub(super) fn start_due_update_check(&mut self, ctx: &egui::Context) {
        if std::mem::take(&mut self.update_check_due) {
            self.settings.last_update_check = jiff::Timestamp::now().as_second();
            self.updater
                .start(ctx, self.settings.include_prereleases, false);
        }
    }

    /// Shows git's and ssh's credential questions, one at a time, above any other dialog.
    pub(super) fn poll_prompts(&mut self, ctx: &egui::Context) {
        // A prompt git or ssh gave up on (killed, timed out) closes by itself.
        self.dialogs.drop_withdrawn();
        let Some(server) = &self.askpass else { return };
        while let Ok(prompt) = server.prompts.try_recv() {
            if prompt.kind == crate::askpass::PromptKind::Notice {
                // ssh shows it while it waits (e.g. for a security key touch); nothing to answer.
                self.toasts.push(
                    ctx,
                    ToastKind::Info,
                    Topic::Attention,
                    "SSH",
                    prompt.text.clone(),
                );
                prompt.answer(Some(String::new()));
                continue;
            }
            // In front of any other dialog; behind a prompt already open.
            self.dialogs.open(Dialog::credential(prompt));
        }
    }

    fn poll_git_version(&mut self) {
        let Some(check) = &self.git_version_check else {
            return;
        };
        let version = match check.try_recv() {
            Ok(version) => version,
            Err(crossbeam_channel::TryRecvError::Empty) => return,
            Err(crossbeam_channel::TryRecvError::Disconnected) => String::new(),
        };
        self.git_version_check = None;
        if version.starts_with("git version ") {
            let restored = self.git_version == GIT_NOT_FOUND;
            self.git_version = version;
            if restored && !self.settings.identity_asked {
                // The earlier read ran without Git; ask again before offering identity.
                self.global_identity = None;
                self.global_identity_error = None;
                self.request_identity(IdentityJob::ReadGlobalAfterGitRecovery);
            }
            self.offer_identity_step();
        } else {
            if self.git_version.is_empty() && !self.dialogs.any(|d| matches!(d, Dialog::GitMissing))
            {
                self.dialogs.open(Dialog::GitMissing);
            }
            self.git_version = GIT_NOT_FOUND.into();
        }
    }

    pub(super) fn poll(&mut self, ctx: &egui::Context) {
        self.poll_git_version();
        self.load_active_tab(ctx);
        self.toasts.set_prefs(self.settings.notifications);
        self.toasts
            .set_settings_open(self.settings_screen.is_some());
        crate::ui::kit::overlay::set_tooltip_level(self.settings.tooltips);
        keymap::apply_saved(&self.settings.keybindings);
        let delay = self.settings.tooltip_delay.seconds();
        if (ctx.global_style().interaction.tooltip_delay - delay).abs() > f32::EPSILON {
            ctx.all_styles_mut(|s| s.interaction.tooltip_delay = delay);
        }
        // Also a backstop for any path that changed the list without publishing it.
        crate::trust::publish(&self.settings);
        let changes = crate::trust::changes();
        if changes != self.trust_seen {
            self.trust_seen = changes;
            for tab in &mut self.tabs {
                tab.trust_changed(changes);
            }
        }
        self.ask_about_trust();
        let pictures = crate::ui::legal::pending(&self.settings).is_none()
            && self.settings.hosting_api
            && self.settings.download_avatars
            && self.settings.show_avatars;
        let repository_details = crate::ui::legal::pending(&self.settings).is_none()
            && self.settings.hosting_api
            && self.settings.repository_details;
        for (index, tab) in self.tabs.iter_mut().enumerate() {
            tab.set_repository_details_enabled(repository_details);
            tab.avatars.set_enabled(pictures);
            if let Some(host) = &tab.host {
                host.set_avatars_enabled(pictures && index == self.active);
            }
        }
        self.poll_opened(ctx);
        self.poll_config_reads(ctx);
        self.poll_leftover_reads(ctx);
        self.poll_swept(ctx);
        self.poll_identity(ctx);
        self.sync_hosting_remotes();
        for tab in &mut self.tabs {
            tab.lfs.dialog_open = self
                .dialogs
                .any(|d| matches!(d, Dialog::Lfs(form) if form.repo == tab.path));
            tab.requests.refresh.interval =
                requests_refresh_interval(self.settings.auto_fetch_for(&tab.path));
            for n in tab.poll(&self.gitlab_hosts) {
                announce_notice(&mut self.toasts, ctx, &tab.path, n);
            }
            if !tab.sidebar_restored
                && let Some(key) = tab.sidebar_key()
            {
                if let Some(closed) = self.settings.repo_sidebar.get(key) {
                    tab.collapsed = closed.iter().cloned().collect();
                }
                tab.sidebar_restored = true;
            }
            if !tab.request_view_restored {
                tab.reconcile_request_view_forge();
            }
            if !tab.request_view_restored
                && let Some(key) = tab.sidebar_key()
            {
                if !tab.hosting_remote_is_pinned()
                    && let Some(view) = self.settings.repo_requests.get(key)
                {
                    let target_matches = self
                        .settings
                        .repo_request_targets
                        .get(key)
                        .zip(tab.forge())
                        .is_some_and(|(target, (name, forge))| target.matches(name, forge));
                    tab.request_view = view.clone();
                    if !target_matches {
                        tab.request_view.text.clear();
                        tab.request_view.author = None;
                    }
                    tab.request_view_changed();
                }
                tab.request_view_restored = true;
            }
            // Taken after the poll that set it, so the dialog shows in this frame.
            if let Some(d) = tab.pull_decision.take() {
                self.dialogs.open(if d.diverged {
                    Dialog::Diverged {
                        repo: tab.path.clone(),
                        mode: settings::PullMode::RECOMMENDED_WHEN_DIVERGED,
                        remember: crate::action::Remember::Repository,
                        everywhere: !d.configured,
                        preview: d.preview,
                    }
                } else {
                    Dialog::PullConflicts {
                        repo: tab.path.clone(),
                        strategy: d.strategy,
                        preview: d.preview,
                        moved: d.moved,
                    }
                });
            }
            if let Some(target) = tab.force_push_offer.take() {
                self.dialogs.open(force_push_dialog(&tab.path, target));
            }
            if let Some(result) = tab.worktree_result.take() {
                let shown = self
                    .dialogs
                    .finish_worktree(result.as_ref().map_err(String::as_str).copied());
                if let Err(e) = result
                    && !shown
                {
                    self.toasts.push_for(
                        ctx,
                        ToastKind::Error,
                        Topic::Error,
                        "Could not add the worktree".to_owned(),
                        e,
                        Some(&tab.path),
                    );
                }
            }
            if let Some(name) = tab.force_delete_offer.take() {
                self.dialogs.open(Dialog::Confirm {
                    title: format!("Force delete branch {name}?"),
                    body: force_delete_body(&name, tab.snap.as_deref()),
                    confirm: "Force delete".into(),
                    danger: true,
                    repo: tab.path.clone(),
                    op: Op::DeleteBranch { name, force: true },
                });
            }
        }
        // An operation that can no longer be undone is not offered any more.
        let tabs = &self.tabs;
        self.toasts.retain_undo(|repo, id| {
            let tab = tabs.iter().find(|tab| tab.path == repo);
            tab.and_then(|tab| tab.undo.as_ref())
                .is_some_and(|last| last.id == id)
        });
        // Start the pull/merge request thread for the active tab once its remotes are known, and
        // not before the start-up questions are answered: until then Canopy contacts no service
        // (the Privacy Policy promises this).
        let answered = crate::ui::legal::pending(&self.settings).is_none();
        if let Some(t) = self.tabs.get_mut(self.active).filter(|_| answered) {
            t.ensure_host(ctx, self.settings.hosting_api);
            t.set_repository_details_enabled(repository_details);
            t.avatars.set_enabled(pictures);
            if let Some(host) = &t.host {
                host.set_avatars_enabled(pictures);
            }
        }
        let mut finished = None;
        let mut warning = None;
        if let Some((_, rx, status)) = &mut self.clone {
            loop {
                match rx.try_recv() {
                    Ok(CloneMsg::Progress(l)) => *status = l,
                    Ok(CloneMsg::Done(r)) => finished = Some(r),
                    Ok(CloneMsg::Incomplete(path, message)) => {
                        warning = Some(message);
                        finished = Some(Ok(path));
                    }
                    Err(crossbeam_channel::TryRecvError::Empty) => break,
                    // The thread ended without reporting (it panicked).
                    Err(crossbeam_channel::TryRecvError::Disconnected) => {
                        finished.get_or_insert(Err("The clone stopped unexpectedly.".into()));
                        break;
                    }
                }
            }
        }
        if let Some(r) = finished {
            self.clone = None;
            self.clone_finished(ctx, r);
            if let Some(message) = warning {
                self.toasts.push(
                    ctx,
                    ToastKind::Error,
                    Topic::Error,
                    "Cloned, but Git reported a problem",
                    message,
                );
            }
        }
        self.poll_prompts(ctx);
        if self.updater.poll_install() {
            match &self.updater.install {
                updater::InstallState::Done { build, installed } => {
                    let title = format!("Canopy {} is installed", crate::build_info::name(build));
                    match &installed.exe {
                        Some(exe) => self.toasts.push_offer(
                            ctx,
                            ToastKind::Success,
                            Topic::Attention,
                            title,
                            "Restart Canopy to use it.",
                            Offer::Restart(exe.clone()),
                        ),
                        None => self.toasts.push(
                            ctx,
                            ToastKind::Success,
                            Topic::Attention,
                            title,
                            "Start it from your launcher; this window still runs the old build.",
                        ),
                    }
                }
                updater::InstallState::Failed { error, .. } => self.toasts.push(
                    ctx,
                    ToastKind::Error,
                    Topic::Error,
                    "Could not update Canopy",
                    error.clone(),
                ),
                _ => {}
            }
        }
        if self.updater.poll() {
            let manual = self.updater.manual;
            match &self.updater.state {
                UpdateState::Available(a) => {
                    let v = a.label();
                    let skipped = a.is_skipped(self.settings.skipped_version.as_deref());
                    if manual {
                        self.dialogs.open(Dialog::Update(a.clone()));
                    } else if !skipped {
                        self.toasts.push_offer(
                            ctx,
                            ToastKind::Info,
                            Topic::Update,
                            format!("Canopy {v} is available"),
                            "",
                            Offer::ReviewUpdate,
                        );
                    } else {
                        self.updater.state = UpdateState::UpToDate;
                    }
                }
                UpdateState::UpToDate if manual => self.toasts.push(
                    ctx,
                    ToastKind::Success,
                    Topic::Update,
                    "Canopy is up to date",
                    format!("You have {}", crate::build_info::label()),
                ),
                UpdateState::Failed(e) if manual => self.toasts.push(
                    ctx,
                    ToastKind::Error,
                    Topic::Error,
                    "Could not check for updates",
                    e.clone(),
                ),
                _ => {}
            }
        }
        if let Some(action) = crate::selfupdate::drill_press(&self.updater) {
            self.apply(ctx, vec![action]);
        }
    }

    /// Asks whether to trust the active tab's repository, once, as soon as its thread says it is
    /// not trusted. Other tabs ask when they are first active; each is read-only meanwhile, with
    /// the banner. A prompt for a repository that has become trusted since (a parent folder was
    /// added in Settings, say) goes away.
    pub(super) fn ask_about_trust(&mut self) {
        let tabs = &self.tabs;
        self.dialogs.close_where(|dialog| {
            matches!(dialog, Dialog::Trust { folders, .. }
                if tabs.iter().any(|t| t.trust == RepoTrust::Trusted && t.trust_folders == *folders))
        });
        if self
            .dialogs
            .any(|dialog| matches!(dialog, Dialog::Trust { .. }))
        {
            return;
        }
        let declines = self.screenshot.as_ref().is_some_and(|s| s.declines_trust);
        let Some(tab) = self.tabs.get_mut(self.active) else {
            return;
        };
        if tab.trust != RepoTrust::Untrusted || tab.trust_asked {
            return;
        }
        tab.trust_asked = true;
        if !declines {
            self.dialogs.open(Dialog::Trust {
                repo: tab.trust_folders.first().unwrap_or(&tab.path).clone(),
                folders: tab.trust_folders.clone(),
            });
        }
    }

    /// Queues background fetches for tabs whose auto-fetch fell due. A repository that is not
    /// trusted is read-only, so it is not fetched.
    ///
    /// Each tab has its own due time (`RepoTab::next_fetch`). A tab is scheduled the first time
    /// this sees auto-fetch on for it, and again when the interval changes, with a delay from
    /// [`first_fetch_delay`] that depends only on its path: tabs scheduled together (a restored
    /// session, or the setting turned on with many tabs open) spread their first fetches over the
    /// second half of the interval instead of falling due in one frame. After a fetch the tab
    /// waits one whole interval.
    ///
    /// At most [`MAX_BACKGROUND_FETCHES`] of these fetches run at once across all tabs, so the
    /// processes, connections and disk reads they cost do not grow with the number of tabs. A tab
    /// that falls due while they are all taken waits, and starts when one finishes: the longest
    /// waiting first. A fetch the user starts is not counted and never waits.
    pub(super) fn auto_fetch(&mut self, ctx: &egui::Context) {
        if self.screenshot.is_some() {
            return;
        }
        if let Some(wake) = self.auto_fetch_at(Instant::now()) {
            ctx.request_repaint_after(wake);
        }
    }

    /// [`Self::auto_fetch`] at `now`; the time until the frame loop should look again, or `None`
    /// when no tab has auto-fetch on.
    fn auto_fetch_at(&mut self, now: Instant) -> Option<Duration> {
        let mut any = false;
        let mut wake = AUTO_FETCH_POLL;
        // Tabs whose fetch is due, with when it fell due.
        let mut due_now: Vec<(Instant, usize)> = Vec::new();
        for (index, t) in self.tabs.iter_mut().enumerate() {
            let minutes = self.settings.auto_fetch_for(&t.path);
            if minutes == 0 {
                t.next_fetch = None;
                t.fetch_every = None;
                continue;
            }
            any = true;
            let every = Duration::from_secs(u64::from(minutes) * 60);
            if t.fetch_every != Some(every) {
                t.fetch_every = Some(every);
                t.next_fetch = None;
            }
            let due = *t.next_fetch.get_or_insert_with(|| {
                now.checked_add(first_fetch_delay(&t.path, every))
                    .unwrap_or(now)
            });
            let idle =
                t.running.is_none() && t.trust != RepoTrust::Untrusted && t.worker.is_alive();
            let has_remote = t.snap.as_ref().is_some_and(|s| !s.remotes.is_empty());
            if !idle || !has_remote {
                // Busy, untrusted and not yet loaded tabs are looked at again by the poll, not
                // by their own due time.
                continue;
            }
            if now >= due {
                due_now.push((due, index));
            } else {
                wake = wake.min(next_due(now, due));
            }
        }
        // The tabs that have waited longest go first, and a tab the limit holds back keeps its
        // due time: the next pass starts it once a slot is free. No wake time is set for it, since
        // it is due already; a running fetch ends with an event that repaints, and the poll finds
        // it at the latest.
        // A tab whose repository thread has ended counts for nothing: its fetch will not finish.
        let running = self
            .tabs
            .iter()
            .filter(|t| t.auto_fetch_pending && t.worker.is_alive())
            .count();
        let free = MAX_BACKGROUND_FETCHES.saturating_sub(running);
        due_now.sort_by_key(|(due, _)| *due);
        let waiting = due_now.len().saturating_sub(free);
        // Said when the number changes, not at every frame the limit holds tabs back.
        if waiting_changed(&mut self.fetch_waiting, waiting) {
            if waiting == 0 {
                tracing::debug!(running, "background fetches no longer held back");
            } else {
                tracing::debug!(
                    waiting,
                    running,
                    "background fetches limited; the rest wait for a slot"
                );
            }
        }
        for (_, index) in due_now.into_iter().take(free) {
            let prune = self.settings.prune_for(&self.tabs[index].path);
            let t = &mut self.tabs[index];
            t.next_fetch = t.fetch_every.and_then(|every| now.checked_add(every));
            t.auto_fetch(prune);
        }
        any.then_some(wake)
    }

    /// Refreshes the active tab's open request list on a timer: as often as the background
    /// fetch runs, or every minute when that is off. Wakes the frame loop only when it falls due.
    pub(super) fn auto_refresh_requests(&mut self, ctx: &egui::Context) {
        if self.screenshot.is_some() {
            return;
        }
        let focused = ctx.input(|i| i.viewport().focused.unwrap_or(true));
        let Some(t) = self.tabs.get_mut(self.active) else {
            return;
        };
        let interval = requests_refresh_interval(self.settings.auto_fetch_for(&t.path));
        if let Some(next) = t.refresh_requests_on_timer(Instant::now(), interval, focused) {
            ctx.request_repaint_after(next);
        }
    }
}

/// How many automatic fetches run at once across all tabs. A fetch waits on the network and the
/// server, not on this machine's cores, so the number does not follow them. Four is enough to
/// overlap the waiting, so a long session's fetches finish in a few rounds, and keeps the `git`
/// and `ssh` processes, connections and pack indexing that background fetching causes to a
/// handful however many tabs are open. A first estimate: the stress run (docs/stress-test.md,
/// scenario d) is where to tune it.
const MAX_BACKGROUND_FETCHES: usize = 4;

/// Whether the number of tabs waiting for a fetch slot changed since it was last noted (`last`),
/// and so is worth a log line.
fn waiting_changed(last: &mut usize, now: usize) -> bool {
    if *last == now {
        return false;
    }
    *last = now;
    true
}

/// The longest the frame loop sleeps between looks at auto-fetch. A tab that is busy, untrusted
/// or not loaded yet has no wake time of its own and is found by this poll.
const AUTO_FETCH_POLL: Duration = Duration::from_secs(30);

/// How long after a tab is scheduled its first automatic fetch falls due: from half the interval
/// to just under a whole one, by a hash of the tab's path. The same path always gets the same
/// delay, so closing, reordering or opening other tabs moves nothing, and a lone tab never waits
/// longer than the interval.
fn first_fetch_delay(path: &Path, every: Duration) -> Duration {
    // FNV-1a: fixed by definition, unlike the standard library's default hasher.
    let hash = path
        .as_os_str()
        .as_encoded_bytes()
        .iter()
        .fold(FNV_OFFSET_BASIS, |hash, byte| {
            (hash ^ u64::from(*byte)).wrapping_mul(FNV_PRIME)
        });
    let step = u32::try_from(hash % u64::from(STAGGER_STEPS)).unwrap_or(0);
    let half = every / 2;
    half + (half / STAGGER_STEPS) * step
}

/// FNV-1a 64-bit parameters.
const FNV_OFFSET_BASIS: u64 = 0xcbf2_9ce4_8422_2325;
const FNV_PRIME: u64 = 0x0100_0000_01b3;
/// How many distinct delays the second half of the interval is divided into.
const STAGGER_STEPS: u32 = 1_024;

/// How long the frame loop may sleep for a tab that falls due at `due`: until then, never past
/// the poll.
fn next_due(now: Instant, due: Instant) -> Duration {
    due.saturating_duration_since(now).min(AUTO_FETCH_POLL)
}

/// How often the open request list refreshes when the background fetch runs every `minutes`
/// (0: off, so every [`REQUESTS_REFRESH_EVERY`]).
fn requests_refresh_interval(minutes: u32) -> Duration {
    match minutes {
        0 => REQUESTS_REFRESH_EVERY,
        minutes => Duration::from_secs(u64::from(minutes) * 60),
    }
}

/// The force-delete question's body. Git refused because `name` has commits that its upstream
/// lacks, or the checked-out commit when it has none (or its upstream is gone), as
/// `git branch -d` compares. `git branch -D` also deletes the branch's own reflog, so the tip's
/// ID is the way back; HEAD's reflog lists it only if HEAD was ever on it.
fn force_delete_body(name: &str, snap: Option<&canopy_core::RepoSnapshot>) -> String {
    let branches = snap.map_or(&[][..], |s| s.branches.as_slice());
    let branch = branches.iter().find(|b| b.name == name);
    let against = branch
        .and_then(|b| b.upstream.clone())
        .or_else(|| branches.iter().find(|b| b.is_head).map(|b| b.name.clone()))
        .unwrap_or_else(|| "the checked-out commit".to_owned());
    let compared = format!("{name} has commits that {against} does not have.");
    match branch.and_then(|b| b.target) {
        Some(tip) => format!(
            "{compared} To get it back, create a branch at {}. HEAD's reflog lists that commit only if HEAD was ever on it.",
            canopy_core::short_id(tip)
        ),
        None => compared,
    }
}

#[cfg(test)]
mod tests {

    #[test]
    fn a_tab_knows_whether_its_lfs_dialog_is_open() {
        use crate::views::dialogs::{LfsForm, LfsPage};
        let ctx = egui::Context::default();
        let mut app = test_app();
        app.tabs
            .push(test_tab(canopy_core::RepoSnapshot::default()));
        app.dialogs.open(Dialog::Lfs(Box::new(LfsForm::new(
            app.tabs[0].path.clone(),
            LfsPage::Locks,
        ))));
        app.poll(&ctx);
        assert!(app.tabs[0].lfs.dialog_open);
        app.dialogs.close();
        app.poll(&ctx);
        assert!(!app.tabs[0].lfs.dialog_open);
    }

    #[test]
    fn startup_restores_a_hosting_remote_without_bypassing_consent_or_settings() {
        use crate::settings::HostingRemote;
        use crate::ui::legal::{PRIVACY_VERSION, TERMS_VERSION};
        use canopy_core::model::RemoteInfo;

        let ctx = egui::Context::default();
        let mut app = test_app();
        let mut tab = test_tab(canopy_core::RepoSnapshot {
            remotes: vec![
                RemoteInfo {
                    name: "origin".into(),
                    url: Some("https://github.com/example/default.git".into()),
                    default_branch: None,
                },
                RemoteInfo {
                    name: "review".into(),
                    url: Some("https://gitlab.com/example/chosen.git".into()),
                    default_branch: None,
                },
            ],
            ..canopy_core::RepoSnapshot::default()
        });
        tab.update_forges(&[]);
        assert_eq!(tab.forge().map(|(name, _)| name.as_str()), Some("origin"));
        let forge = tab.forge_of("review").expect("eligible");
        app.settings.repo_mut(&tab.path).hosting_remote = Some(HostingRemote::new("review", forge));
        app.tabs.push(tab);
        app.settings.hosting_api = true;
        app.poll(&ctx);
        assert_eq!(
            app.tabs[0].forge().map(|(name, _)| name.as_str()),
            Some("review")
        );
        assert!(app.tabs[0].host.is_none(), "consent is unanswered");
        app.settings.accepted_terms = TERMS_VERSION.into();
        app.settings.accepted_privacy = PRIVACY_VERSION.into();
        app.settings.crash_reports = Some(false);
        app.settings.hosting_api = false;
        app.poll(&ctx);
        assert!(app.tabs[0].host.is_none(), "hosting is off");
    }

    #[test]
    fn the_host_is_asked_about_a_repository_only_with_consent_and_both_switches_on() {
        use crate::hosting::{HostJob, HostWorker};
        use crate::ui::legal::{PRIVACY_VERSION, TERMS_VERSION};
        use canopy_core::model::RemoteInfo;

        let ctx = egui::Context::default();
        for (consent, hosting, details, asked) in [
            (true, true, true, true),
            (false, true, true, false),
            (true, false, true, false),
            (true, true, false, false),
        ] {
            let case = format!("consent {consent}, hosting {hosting}, details {details}");
            let mut app = test_app();
            let mut tab = test_tab(canopy_core::RepoSnapshot {
                remotes: vec![RemoteInfo {
                    name: "origin".into(),
                    url: Some("https://github.com/example/project.git".into()),
                    default_branch: None,
                }],
                ..canopy_core::RepoSnapshot::default()
            });
            tab.update_forges(&[]);
            // The tab already holds a thread for this project, so none is started.
            let forge = tab.forge().expect("a forge").1.clone();
            let (host, _answers, jobs) = HostWorker::detached(forge);
            tab.host = Some(host);
            tab.set_about_open(true);
            app.tabs.push(tab);
            app.settings.hosting_api = hosting;
            app.settings.repository_details = details;
            if consent {
                app.settings.accepted_terms = TERMS_VERSION.into();
                app.settings.accepted_privacy = PRIVACY_VERSION.into();
                app.settings.crash_reports = Some(false);
            }
            app.poll(&ctx);
            app.tabs[0].show_repository_details();
            app.tabs[0].load_repository_details();
            assert_eq!(app.tabs[0].has_about(), asked, "{case}");
            let sent = jobs
                .try_iter()
                .any(|job| matches!(job, HostJob::Repository));
            assert_eq!(sent, asked, "{case}");
        }
    }

    #[test]
    fn git_version_check_leaves_pending_startup_nonblocking() {
        let mut app = test_app();
        let (send, receive) = crossbeam_channel::bounded(1);
        app.git_version_check = Some(receive);
        app.poll_git_version();
        assert!(app.git_version_check.is_some());
        assert_eq!(app.git_version, "");
        assert!(app.dialogs.current().is_none());

        send.send("git version 2.56.0".to_owned()).expect("version");
        app.poll_git_version();
        assert!(app.git_version_check.is_none());
        assert_eq!(app.git_version, "git version 2.56.0");
        assert!(app.dialogs.current().is_none());
    }

    #[test]
    fn git_version_check_reports_missing_once_and_keeps_consent_first() {
        let mut app = test_app();
        let (send, receive) = crossbeam_channel::bounded(1);
        app.git_version_check = Some(receive);
        app.dialogs.open(Dialog::Consent {
            step: crate::ui::legal::pending(&app.settings).expect("consent"),
            updated: false,
            reading: None,
        });
        send.send(String::new()).expect("missing Git");
        app.poll_git_version();
        assert!(matches!(
            app.dialogs.current(),
            Some(Dialog::Consent { .. })
        ));
        assert_eq!(app.git_version, "git not found");
        app.dialogs.close();
        assert!(matches!(app.dialogs.current(), Some(Dialog::GitMissing)));
        app.dialogs.close();
        app.poll_git_version();
        assert!(app.dialogs.current().is_none());
    }

    #[test]
    fn git_version_check_does_not_duplicate_the_screenshot_dialog() {
        let mut app = test_app();
        let (send, receive) = crossbeam_channel::bounded(1);
        app.git_version_check = Some(receive);
        app.dialogs.open(Dialog::GitMissing);
        drop(send);
        app.poll_git_version();
        assert_eq!(app.git_version, "git not found");
        assert!(app.git_version_check.is_none());
        assert!(matches!(app.dialogs.current(), Some(Dialog::GitMissing)));
        app.dialogs.close();
        assert!(app.dialogs.current().is_none());
    }

    #[test]
    fn first_launch_waits_for_git_before_offering_identity() {
        for (version, identity_first) in [
            ("", true),
            ("git version 2.56.0", true),
            ("git version 2.56.0", false),
        ] {
            let mut app = test_app();
            app.settings.accepted_terms = crate::ui::legal::TERMS_VERSION.to_owned();
            app.settings.accepted_privacy = crate::ui::legal::PRIVACY_VERSION.to_owned();
            app.settings.crash_reports = Some(false);
            app.settings.crash_reports_version = crate::crash_reports::DATA_VERSION;
            let (send, receive) = crossbeam_channel::bounded(1);
            app.git_version_check = Some(receive);
            if identity_first {
                app.global_identity_error = Some("Git identity is unavailable.".into());
            }

            app.offer_identity_step();
            assert!(app.dialogs.current().is_none(), "the Git check is pending");
            assert!(!app.settings.identity_asked);

            send.send(version.to_owned()).expect("Git probe result");
            app.poll_git_version();
            if version.is_empty() {
                assert!(matches!(app.dialogs.current(), Some(Dialog::GitMissing)));
                app.dialogs.close();
                app.offer_identity_step();
                assert!(app.dialogs.current().is_none(), "Git is still missing");
                assert!(!app.settings.identity_asked);
            } else {
                if !identity_first {
                    assert!(app.dialogs.current().is_none(), "identity is still pending");
                    app.global_identity = Some(identity("Maya", "maya@example.com", false));
                    app.offer_identity_step();
                }
                assert!(matches!(
                    app.dialogs.current(),
                    Some(Dialog::Identity { .. })
                ));
                assert!(app.settings.identity_asked);
            }
        }
    }

    #[test]
    fn restoring_git_ignores_an_identity_failure_from_before_recovery() {
        let mut app = test_app();
        app.settings.accepted_terms = crate::ui::legal::TERMS_VERSION.to_owned();
        app.settings.accepted_privacy = crate::ui::legal::PRIVACY_VERSION.to_owned();
        app.settings.crash_reports = Some(false);
        app.settings.crash_reports_version = crate::crash_reports::DATA_VERSION;

        let (worker, jobs, events) = IdentityWorker::test_channels();
        app.identity_worker = Some(worker);
        app.git_version = GIT_NOT_FOUND.into();
        let (send, receive) = crossbeam_channel::bounded(1);
        app.git_version_check = Some(receive);
        send.send("git version 2.56.0".into())
            .expect("Git probe result");
        events
            .send(IdentityEvent::Global {
                result: Err("Git was missing".into()),
                after_git_recovery: false,
            })
            .expect("prior identity result");
        app.poll_git_version();
        assert!(
            matches!(jobs.try_recv(), Ok(IdentityJob::ReadGlobalAfterGitRecovery)),
            "recovery requests fresh identity"
        );
        app.poll_identity(&egui::Context::default());
        assert!(
            app.dialogs.current().is_none(),
            "the recovery read is pending"
        );
        assert!(!app.settings.identity_asked);

        events
            .send(IdentityEvent::Global {
                result: Ok(identity("Maya", "maya@example.com", true)),
                after_git_recovery: true,
            })
            .expect("fresh identity result");
        app.poll_identity(&egui::Context::default());
        assert!(
            app.settings.identity_asked,
            "configured identity settles onboarding"
        );
        assert!(
            app.dialogs.current().is_none(),
            "configured identity never prompts"
        );
    }

    /// #266: the force-delete question names what git compared the branch with (its upstream,
    /// or the current branch when it has none), and how to get it back: `git branch -D`
    /// deletes the branch's own reflog, so its tip ID is the way back.
    #[test]
    fn the_force_delete_question_names_its_comparison_and_the_way_back() {
        let tip = canopy_core::Oid::from_bytes(&[0xab; 20]).expect("an id");
        let branch = |name: &str, upstream: Option<&str>, is_head: bool| canopy_core::BranchInfo {
            name: name.into(),
            target: Some(tip),
            is_head,
            upstream: upstream.map(Into::into),
            ahead: 0,
            behind: 0,
            worktree: None,
        };
        let snap = |branches| canopy_core::RepoSnapshot {
            branches,
            ..Default::default()
        };
        let tracked = snap(vec![
            branch("main", None, true),
            branch("topic", Some("origin/topic"), false),
        ]);
        let body = force_delete_body("topic", Some(&tracked));
        assert!(
            body.starts_with("topic has commits that origin/topic does not have."),
            "{body}"
        );
        assert!(body.contains(&canopy_core::short_id(tip)), "{body}");
        assert!(body.contains("only if HEAD was ever on it"), "{body}");
        assert!(!body.contains("only through the reflog"), "{body}");

        let local = snap(vec![
            branch("main", None, true),
            branch("topic", None, false),
        ]);
        let body = force_delete_body("topic", Some(&local));
        assert!(
            body.starts_with("topic has commits that main does not have."),
            "{body}"
        );
        assert!(!body.contains("upstream"), "{body}");

        let detached = snap(vec![branch("topic", None, false)]);
        let body = force_delete_body("topic", Some(&detached));
        assert!(
            body.starts_with("topic has commits that the checked-out commit does not have."),
            "{body}"
        );
        let body = force_delete_body("topic", None);
        assert!(!body.contains("upstream"), "{body}");
    }
    use canopy_core::identity::{Field, Person};

    use super::*;
    use crate::settings::{DiffPrefs, NotificationPrefs};
    use crate::worker::{OpKind, Pin};
    use crossbeam_channel::Sender;

    fn identity(name: &str, email: &str, explicit: bool) -> Identity {
        let field = |value: &str| Field {
            value: value.into(),
            source: Some(if explicit {
                Source::Config {
                    scope: "global".into(),
                    origin: "file:/home/ada/.gitconfig".into(),
                }
            } else {
                Source::Guessed
            }),
        };
        let person = Person {
            name: field(name),
            email: field(email),
            usable: true,
        };
        Identity {
            author: person.clone(),
            committer: person,
        }
    }

    /// #234: what waits on the user is an attention notice, a failure is an error, a success is
    /// finished work, whatever its delivery. #253: an attention notice no longer looks like an
    /// error either.
    #[test]
    fn notices_are_filed_under_the_topic_that_fits() {
        assert_eq!(
            notice_route(true, Delivery::Card),
            (ToastKind::Success, Topic::Finished)
        );
        assert_eq!(
            notice_route(false, Delivery::Attention),
            (ToastKind::Attention, Topic::Attention)
        );
        for delivery in [
            Delivery::Card,
            Delivery::Quiet,
            Delivery::ForcePushStopped(Pin::Tip),
        ] {
            assert_eq!(
                notice_route(false, delivery),
                (ToastKind::Error, Topic::Error)
            );
        }
    }

    /// #35: a real fetch result goes through `poll` and the card filter. A foreground success is
    /// a Finished notice that follows its switch and always reaches the center; a timer-driven
    /// success announces nothing at all, whatever the switch says.
    #[test]
    fn a_fetch_result_follows_the_finished_filter() {
        use crate::worker::{Event, OpKind, Worker};
        let ctx = egui::Context::default();
        let repo = PathBuf::from("/work/mote");
        let fetched = |announce| Event::OpFinished {
            label: "Fetching".into(),
            kind: OpKind::Fetch,
            announce,
            result: Ok("Nothing new on any remote.".into()),
        };
        for finished in [false, true] {
            let (worker, events, _jobs) = Worker::detached();
            let mut tab = RepoTab::with_worker(repo.clone(), 100, DiffPrefs::default(), worker);
            let mut toasts = Toasts::default();
            toasts.set_prefs(NotificationPrefs {
                finished,
                ..NotificationPrefs::default()
            });

            events.send(fetched(false)).expect("background fetch");
            for n in tab.poll(&[]) {
                announce_notice(&mut toasts, &ctx, &repo, n);
            }
            assert_eq!(
                toasts.counts(),
                (0, 0),
                "a quiet success is announced nowhere"
            );

            events.send(fetched(true)).expect("foreground fetch");
            for n in tab.poll(&[]) {
                announce_notice(&mut toasts, &ctx, &repo, n);
            }
            assert_eq!(
                toasts.counts(),
                (usize::from(finished), 1),
                "Finished operations {finished}: a card only when on, the center either way"
            );
        }
    }

    /// A tab on a repository that is not trusted, on a worker that answers nothing.
    fn untrusted_tab(name: &str) -> RepoTab {
        let mut tab = test_tab(canopy_core::RepoSnapshot::default());
        tab.path = PathBuf::from(name);
        tab.trust = RepoTrust::Untrusted;
        tab.trust_folders = vec![PathBuf::from(name)];
        tab
    }

    fn trust_prompt(app: &CanopyApp) -> Option<Vec<PathBuf>> {
        match app.dialogs.current() {
            Some(Dialog::Trust { folders, .. }) => Some(folders.clone()),
            _ => None,
        }
    }

    /// A write to the git configuration that reaches the app while Edit my Git config is off
    /// (off by default) is refused with a notice; once it is on, it goes ahead.
    #[test]
    fn git_configuration_writes_wait_for_edit_my_git_config() {
        let ctx = egui::Context::default();
        let mut app = test_app();
        assert!(!app.settings.edit_git_config);
        let (_, before) = app.toasts.counts();
        assert!(!app.may_edit_git_config(&ctx));
        assert_eq!(app.toasts.counts().1, before + 1, "the refusal is reported");
        app.settings.edit_git_config = true;
        assert!(app.may_edit_git_config(&ctx));
        assert_eq!(app.toasts.counts().1, before + 1);
    }

    /// #228: the active tab is asked once; the others are read-only until they are active, and a
    /// tab that was asked and declined is not asked again.
    #[test]
    fn only_the_active_untrusted_tab_is_asked_about_trust_and_only_once() {
        let mut app = test_app();
        app.tabs = vec![untrusted_tab("/src/one"), untrusted_tab("/src/two")];
        app.ask_about_trust();
        assert_eq!(trust_prompt(&app), Some(vec![PathBuf::from("/src/one")]));
        assert!(app.tabs[0].trust_asked && !app.tabs[1].trust_asked);

        app.ask_about_trust();
        assert!(app.dialogs.any(|d| matches!(d, Dialog::Trust { .. })));
        app.dialogs.close();
        app.ask_about_trust();
        assert!(
            trust_prompt(&app).is_none(),
            "declined: the banner stays, no prompt"
        );

        app.active = 1;
        app.ask_about_trust();
        assert_eq!(trust_prompt(&app), Some(vec![PathBuf::from("/src/two")]));
    }

    #[test]
    fn nothing_is_asked_while_the_thread_has_not_answered_or_the_repository_is_trusted() {
        let mut app = test_app();
        let mut waiting = untrusted_tab("/src/one");
        waiting.trust = RepoTrust::Unknown;
        let mut trusted = untrusted_tab("/src/two");
        trusted.trust = RepoTrust::Trusted;
        app.tabs = vec![waiting, trusted];
        app.ask_about_trust();
        assert!(trust_prompt(&app).is_none());
        app.active = 1;
        app.ask_about_trust();
        assert!(trust_prompt(&app).is_none());
        assert!(!app.tabs[0].trust_asked && !app.tabs[1].trust_asked);
    }

    /// A prompt that waits behind another dialog goes away once its repository is trusted by
    /// other means (a parent folder added in Settings).
    #[test]
    fn a_prompt_goes_away_when_its_repository_becomes_trusted() {
        let mut app = test_app();
        app.tabs = vec![untrusted_tab("/src/one")];
        app.ask_about_trust();
        assert!(trust_prompt(&app).is_some());
        app.tabs[0].trust = RepoTrust::Trusted;
        app.ask_about_trust();
        assert!(app.dialogs.current().is_none());
    }

    /// Background fetches are not sent to a repository that is read-only.
    #[test]
    fn a_background_fetch_skips_a_repository_that_is_not_trusted() {
        let ctx = egui::Context::default();
        let mut app = test_app();
        app.settings.auto_fetch_minutes = 1;
        let mut tabs = Vec::new();
        let mut queues = Vec::new();
        for trust in [RepoTrust::Untrusted, RepoTrust::Trusted] {
            let (worker, _events, jobs) = crate::worker::Worker::detached();
            let snap = canopy_core::RepoSnapshot {
                remotes: vec![canopy_core::RemoteInfo {
                    name: "origin".into(),
                    url: None,
                    default_branch: None,
                }],
                ..canopy_core::RepoSnapshot::default()
            };
            let mut tab = test_tab(snap);
            tab.worker = worker;
            tab.trust = trust;
            // Scheduled for the interval Settings has, and long overdue.
            tab.fetch_every = Some(Duration::from_mins(1));
            tab.next_fetch = Some(
                Instant::now()
                    .checked_sub(Duration::from_hours(1))
                    .expect("an hour ago"),
            );
            tabs.push(tab);
            queues.push(jobs);
        }
        app.tabs = tabs;
        app.auto_fetch(&ctx);
        assert!(queues[0].is_empty(), "read-only: no fetch");
        assert!(
            queues[1]
                .try_iter()
                .any(|job| matches!(job, Job::Op(Op::Fetch { quiet: true, .. }))),
            "trusted: fetched"
        );
    }

    fn tab_with_remote(path: &str) -> (RepoTab, Receiver<Job>) {
        let (tab, jobs, _events) = tab_with_remote_events(path);
        (tab, jobs)
    }

    /// [`tab_with_remote`], and the sender for the events its worker would send.
    fn tab_with_remote_events(
        path: &str,
    ) -> (RepoTab, Receiver<Job>, Sender<crate::worker::Event>) {
        let (worker, events, jobs) = crate::worker::Worker::detached();
        let snap = canopy_core::RepoSnapshot {
            remotes: vec![canopy_core::RemoteInfo {
                name: "origin".into(),
                url: None,
                default_branch: None,
            }],
            ..canopy_core::RepoSnapshot::default()
        };
        let mut tab = test_tab(snap);
        tab.path = path.into();
        tab.worker = worker;
        (tab, jobs, events)
    }

    fn fetched(queue: &Receiver<Job>) -> bool {
        queue
            .try_iter()
            .any(|job| matches!(job, Job::Op(Op::Fetch { quiet: true, .. })))
    }

    /// Tabs with auto-fetch on, a hundred repositories under `/repos`.
    fn app_with_tabs(count: usize, minutes: u32) -> (CanopyApp, Vec<Receiver<Job>>) {
        let mut app = test_app();
        app.settings.auto_fetch_minutes = minutes;
        let mut queues = Vec::new();
        for n in 0..count {
            let (tab, jobs) = tab_with_remote(&format!("/repos/project-{n:03}"));
            app.tabs.push(tab);
            queues.push(jobs);
        }
        (app, queues)
    }

    /// `count` tabs with a remote, all overdue for their automatic fetch, the first one the most.
    fn overdue_tabs(
        count: usize,
        now: Instant,
    ) -> (
        CanopyApp,
        Vec<Receiver<Job>>,
        Vec<Sender<crate::worker::Event>>,
    ) {
        let mut app = test_app();
        app.settings.auto_fetch_minutes = 5;
        let (mut queues, mut senders) = (Vec::new(), Vec::new());
        for n in 0..count {
            let (mut tab, jobs, events) = tab_with_remote_events(&format!("/repos/project-{n:03}"));
            tab.fetch_every = Some(Duration::from_mins(5));
            let overdue = Duration::from_secs(u64::try_from(count - n).expect("small") * 10);
            tab.next_fetch = Some(now.checked_sub(overdue).expect("in the past"));
            app.tabs.push(tab);
            queues.push(jobs);
            senders.push(events);
        }
        (app, queues, senders)
    }

    fn finish_fetch(
        app: &mut CanopyApp,
        senders: &[Sender<crate::worker::Event>],
        index: usize,
        announce: bool,
    ) {
        senders[index]
            .send(crate::worker::Event::OpFinished {
                label: "Fetching".into(),
                kind: OpKind::Fetch,
                announce,
                result: Ok(String::new()),
            })
            .expect("the tab listens");
        app.tabs[index].poll(&[]);
    }

    /// #62: with many tabs due, the background fetch starts only up to its limit, the tabs it
    /// skips keep their due time, and the frame loop is not asked to wake at once for them.
    #[test]
    fn auto_fetch_starts_at_most_the_limit_and_leaves_the_rest_due() {
        let now = Instant::now();
        let (mut app, queues, _senders) = overdue_tabs(10, now);
        let due: Vec<_> = app.tabs.iter().map(|t| t.next_fetch).collect();
        let wake = app.auto_fetch_at(now).expect("auto-fetch is on");
        let started: Vec<_> = queues.iter().map(fetched).collect();
        assert_eq!(
            started.iter().filter(|s| **s).count(),
            MAX_BACKGROUND_FETCHES,
            "{started:?}"
        );
        assert!(
            started[..MAX_BACKGROUND_FETCHES].iter().all(|s| *s),
            "the tabs that waited longest start first: {started:?}"
        );
        for (n, tab) in app.tabs.iter().enumerate().skip(MAX_BACKGROUND_FETCHES) {
            assert_eq!(tab.next_fetch, due[n], "tab {n} keeps its due time");
            assert!(!tab.auto_fetch_pending);
        }
        assert_eq!(
            wake, AUTO_FETCH_POLL,
            "tabs that are overdue but waiting for a slot do not wake the loop at once"
        );
        // Asking again changes nothing while those fetches run.
        app.auto_fetch_at(now + Duration::from_secs(1));
        assert!(
            queues.iter().all(Receiver::is_empty),
            "no fifth fetch started"
        );
    }

    /// #62: a finished fetch frees a slot for the tab that has waited longest, and every tab
    /// gets its fetch, never more than the limit at once.
    #[test]
    fn a_finished_background_fetch_frees_a_slot_for_the_next_tab() {
        let now = Instant::now();
        let (mut app, queues, senders) = overdue_tabs(10, now);
        app.auto_fetch_at(now);
        let mut started: Vec<usize> = (0..10).filter(|n| fetched(&queues[*n])).collect();
        assert_eq!(started, [0, 1, 2, 3]);

        // A fetch the user ran by hand and finished does not free a slot of the timer's.
        finish_fetch(&mut app, &senders, 0, true);
        app.auto_fetch_at(now);
        assert!(queues.iter().all(Receiver::is_empty), "still four running");
        finish_fetch(&mut app, &senders, 0, false);
        finish_fetch(&mut app, &senders, 2, false);
        app.auto_fetch_at(now);
        let next: Vec<usize> = (0..10).filter(|n| fetched(&queues[*n])).collect();
        assert_eq!(next, [4, 5], "two slots, the two longest waiting");
        started.extend(next);

        // The rest follow one by one until every tab has fetched once.
        let mut running = vec![1, 3, 4, 5];
        while started.len() < 10 {
            let done = running.remove(0);
            finish_fetch(&mut app, &senders, done, false);
            app.auto_fetch_at(now);
            let begun: Vec<usize> = (0..10).filter(|n| fetched(&queues[*n])).collect();
            assert_eq!(begun.len(), 1, "one slot, one fetch");
            running.extend(&begun);
            started.extend(begun);
            assert!(running.len() <= MAX_BACKGROUND_FETCHES);
        }
        started.sort_unstable();
        assert_eq!(
            started,
            (0..10).collect::<Vec<_>>(),
            "each tab fetched once"
        );
    }

    /// #62: a fetch the worker could not run (the repository would not open) is answered like
    /// one that failed, which frees its slot; a failure of some other work does not.
    #[test]
    fn a_fetch_the_worker_could_not_run_frees_its_slot() {
        let now = Instant::now();
        let (mut app, queues, senders) = overdue_tabs(6, now);
        app.auto_fetch_at(now);
        assert_eq!(queues.iter().filter(|q| fetched(q)).count(), 4);
        senders[1]
            .send(crate::worker::Event::Failed("cannot open".into()))
            .expect("the tab listens");
        app.tabs[1].poll(&[]);
        assert!(
            app.tabs[1].auto_fetch_pending,
            "a failure alone frees nothing"
        );
        senders[1]
            .send(crate::worker::Event::OpFinished {
                label: "Fetching".into(),
                kind: OpKind::Fetch,
                announce: false,
                result: Err("cannot open".into()),
            })
            .expect("the tab listens");
        app.tabs[1].poll(&[]);
        assert!(!app.tabs[1].auto_fetch_pending);
        app.auto_fetch_at(now);
        assert_eq!(queues.iter().filter(|q| fetched(q)).count(), 1);
    }

    /// #62: a tab whose repository thread died mid-fetch gives its slot back: four of them must
    /// not stop every other tab's automatic fetch for good.
    #[test]
    fn a_tab_whose_thread_ended_does_not_hold_a_fetch_slot() {
        let now = Instant::now();
        let (mut app, queues, _senders) = overdue_tabs(8, now);
        app.auto_fetch_at(now);
        assert_eq!(queues.iter().filter(|q| fetched(q)).count(), 4);
        for tab in &app.tabs[..4] {
            tab.worker.end_thread_for_test();
        }
        app.auto_fetch_at(now);
        let next: Vec<usize> = (0..8).filter(|n| fetched(&queues[*n])).collect();
        assert_eq!(
            next,
            [4, 5, 6, 7],
            "the four dead tabs' slots went to others"
        );
        assert!(
            app.tabs[..4].iter().all(|t| t.auto_fetch_pending),
            "their own state is left alone"
        );
    }

    /// #62: a tab whose repository thread has ended is not sent a fetch, however overdue.
    #[test]
    fn a_tab_whose_thread_ended_is_not_fetched() {
        let now = Instant::now();
        let (mut app, queues, _senders) = overdue_tabs(2, now);
        app.tabs[0].worker.end_thread_for_test();
        app.auto_fetch_at(now);
        assert!(!fetched(&queues[0]), "a dead tab was sent a fetch");
        assert!(!app.tabs[0].auto_fetch_pending);
        assert!(fetched(&queues[1]), "the live tab was fetched");
    }

    /// #62: the line that says fetches are held back is written when the number held back
    /// changes, not at every frame the limit holds them.
    #[test]
    fn the_held_back_fetches_are_logged_when_their_number_changes() {
        let mut last = 0;
        assert!(
            !waiting_changed(&mut last, 0),
            "nothing held back, nothing said"
        );
        assert!(waiting_changed(&mut last, 96));
        for _ in 0..1000 {
            assert!(
                !waiting_changed(&mut last, 96),
                "the same number, said already"
            );
        }
        assert!(waiting_changed(&mut last, 95));
        assert!(
            waiting_changed(&mut last, 0),
            "the end of the backlog is worth a line"
        );
        assert!(!waiting_changed(&mut last, 0));

        // Frames with the same tabs held back leave the app's note unchanged.
        let now = Instant::now();
        let (mut app, _queues, _senders) = overdue_tabs(10, now);
        app.auto_fetch_at(now);
        assert_eq!(app.fetch_waiting, 6);
        app.auto_fetch_at(now);
        assert_eq!(app.fetch_waiting, 6);
    }

    #[test]
    fn the_first_fetch_delay_is_the_second_half_of_the_interval_by_path() {
        let every = Duration::from_mins(10);
        let delay = |path: &str| first_fetch_delay(Path::new(path), every);
        assert_eq!(
            delay("/repos/a"),
            delay("/repos/a"),
            "the same path, the same delay"
        );
        let delays: Vec<Duration> = (0..100)
            .map(|n| delay(&format!("/repos/project-{n:03}")))
            .collect();
        assert!(
            delays.iter().all(|d| *d >= every / 2 && *d < every),
            "never sooner than half the interval, never a whole one: {delays:?}"
        );
        let distinct: std::collections::BTreeSet<_> = delays.iter().collect();
        assert!(
            distinct.len() >= 90,
            "{} distinct delays of 100",
            distinct.len()
        );
        assert!(
            delays.iter().filter(|d| **d < every * 3 / 4).count() >= 30
                && delays.iter().filter(|d| **d >= every * 3 / 4).count() >= 30,
            "spread over the half, not bunched"
        );
        assert_eq!(
            first_fetch_delay(Path::new("/x"), Duration::ZERO),
            Duration::ZERO
        );
    }

    #[test]
    fn the_wake_time_is_the_due_time_but_never_past_the_poll() {
        let now = Instant::now();
        assert_eq!(
            next_due(now, now + Duration::from_secs(7)),
            Duration::from_secs(7)
        );
        assert_eq!(next_due(now, now + Duration::from_mins(5)), AUTO_FETCH_POLL);
        assert_eq!(next_due(now, now), Duration::ZERO, "due now");
        assert_eq!(
            next_due(now + Duration::from_secs(5), now),
            Duration::ZERO,
            "already past"
        );
    }

    /// Turning auto-fetch on, or shortening its interval, with many tabs open for an hour does not
    /// fetch them all in one frame, nor at once after the interval: they fall due one after another.
    #[test]
    fn enabling_auto_fetch_spreads_tabs_that_have_been_open_for_a_while() {
        let (mut app, queues) = app_with_tabs(40, 0);
        let opened = Instant::now();
        assert_eq!(app.auto_fetch_at(opened), None, "off: nothing scheduled");
        assert!(app.tabs.iter().all(|t| t.next_fetch.is_none()));

        // An hour later the user turns it on, every five minutes.
        let on = opened + Duration::from_hours(1);
        app.settings.auto_fetch_minutes = 5;
        assert!(app.auto_fetch_at(on).is_some());
        assert!(
            queues.iter().all(|q| !fetched(q)),
            "the pass that turns it on fetches nothing"
        );
        // The schedule itself is spread, whatever the limit on running fetches does later: the
        // second half of the interval cut into 5 second buckets holds a few tabs each.
        let every = Duration::from_mins(5);
        let mut buckets = [0_usize; 60];
        for tab in &app.tabs {
            let due = tab.next_fetch.expect("scheduled");
            let after = due.duration_since(on);
            assert!(after >= every / 2 && after < every, "{after:?}");
            buckets[usize::try_from(after.as_secs() / 5).expect("small")] += 1;
        }
        assert!(
            buckets.iter().all(|n| *n <= 8),
            "tabs fall due in a herd: {buckets:?}"
        );
        assert!(
            buckets.iter().filter(|n| **n > 0).count() >= 20,
            "tabs fall due in a few buckets: {buckets:?}"
        );
        // Each tab's step is a share of the second half of the interval.
        let mut fired = Vec::new();
        for second in (0..=300).step_by(5) {
            app.auto_fetch_at(on + Duration::from_secs(second));
            let now_fired = queues.iter().filter(|q| fetched(q)).count();
            fired.push(now_fired);
            // Each fetch is over before the next step (the limit on running ones is tested apart).
            for tab in &mut app.tabs {
                tab.auto_fetch_pending = false;
            }
        }
        assert_eq!(fired.iter().sum::<usize>(), 40, "every tab fetched once");
        assert_eq!(
            fired[..30].iter().sum::<usize>(),
            0,
            "nothing before half the interval"
        );
        assert!(
            fired.iter().all(|n| *n <= 8),
            "no more than a few in one five-second step: {fired:?}"
        );
        assert!(
            app.tabs
                .iter()
                .all(|t| t.next_fetch.is_some_and(|n| n > on + every)),
            "after a fetch a tab waits a whole interval"
        );
    }

    #[test]
    fn changing_the_interval_or_turning_it_off_reschedules() {
        let (mut app, queues) = app_with_tabs(3, 10);
        let t0 = Instant::now();
        app.auto_fetch_at(t0);
        let scheduled: Vec<_> = app.tabs.iter().map(|t| t.next_fetch).collect();
        assert!(scheduled.iter().all(Option::is_some));
        app.auto_fetch_at(t0 + Duration::from_secs(1));
        assert_eq!(
            scheduled,
            app.tabs.iter().map(|t| t.next_fetch).collect::<Vec<_>>(),
            "the schedule stays while nothing changes"
        );

        // Shortened to one minute: scheduled again from now, within the new interval.
        let later = t0 + Duration::from_mins(2);
        app.settings.auto_fetch_minutes = 1;
        app.auto_fetch_at(later);
        for t in &app.tabs {
            let due = t.next_fetch.expect("scheduled");
            assert!(due >= later + Duration::from_secs(30) && due < later + Duration::from_mins(1));
            assert_eq!(t.fetch_every, Some(Duration::from_mins(1)));
        }
        assert!(
            queues.iter().all(|q| !fetched(q)),
            "a new schedule fetches nothing at once"
        );

        app.settings.auto_fetch_minutes = 0;
        assert_eq!(app.auto_fetch_at(later), None);
        assert!(
            app.tabs
                .iter()
                .all(|t| t.next_fetch.is_none() && t.fetch_every.is_none())
        );
    }

    #[test]
    fn closing_reordering_or_opening_tabs_does_not_move_the_others() {
        let (mut app, _queues) = app_with_tabs(6, 10);
        let t0 = Instant::now();
        app.auto_fetch_at(t0);
        let due = |app: &CanopyApp| -> Vec<(PathBuf, Option<Instant>)> {
            let mut v: Vec<_> = app
                .tabs
                .iter()
                .map(|t| (t.path.clone(), t.next_fetch))
                .collect();
            v.sort();
            v
        };
        let before = due(&app);

        app.tabs.remove(2);
        app.tabs.reverse();
        let (lone, _jobs) = tab_with_remote("/repos/opened-later");
        app.tabs.push(lone);
        app.auto_fetch_at(t0 + Duration::from_secs(1));
        let after = due(&app);
        for (path, due) in &before {
            if let Some((_, now)) = after.iter().find(|(p, _)| p == path) {
                assert_eq!(due, now, "{path:?} kept its time");
            }
        }
        // A tab opened ten minutes in waits like a lone tab: under one interval, not two.
        let late = t0 + Duration::from_mins(10);
        let (tab, _jobs) = tab_with_remote("/repos/opened-much-later");
        app.tabs.push(tab);
        app.auto_fetch_at(late);
        let due = app
            .tabs
            .last()
            .and_then(|t| t.next_fetch)
            .expect("scheduled");
        assert!(due >= late + Duration::from_mins(5) && due < late + Duration::from_mins(10));
    }

    #[test]
    fn the_request_list_refreshes_with_the_background_fetch_or_every_minute() {
        for (minutes, secs) in [(0, 60), (1, 60), (5, 300), (30, 1_800)] {
            assert_eq!(
                requests_refresh_interval(minutes),
                Duration::from_secs(secs),
                "{minutes} minutes"
            );
        }
        assert_eq!(requests_refresh_interval(0), REQUESTS_REFRESH_EVERY);
    }

    #[test]
    fn a_clear_says_what_git_uses_afterwards() {
        let global = identity("Ada Lovelace", "ada@example.com", true);
        let (kind, title, body) = changed_toast(true, Scope::Local, Ok(()), Some(&global));
        assert_eq!(kind, ToastKind::Success);
        assert_eq!(title, "Git identity cleared");
        assert!(
            body.starts_with("Git now uses Ada Lovelace <ada@example.com>"),
            "{body}"
        );

        // The cleared scope still supplies a value (an included file): say so.
        let mut included = global.clone();
        included.author.name.source = Some(Source::Config {
            scope: "local".into(),
            origin: "file:/work/extra.inc".into(),
        });
        let (_, _, body) = changed_toast(true, Scope::Local, Ok(()), Some(&included));
        assert!(body.starts_with("Some of it is still set in"), "{body}");
        assert!(body.contains("/work/extra.inc"), "{body}");

        let mut unusable = global;
        unusable.author.usable = false;
        unusable.author.name.source = None;
        unusable.author.email.source = None;
        let (_, _, body) = changed_toast(true, Scope::Global, Ok(()), Some(&unusable));
        assert_eq!(body, "Git has no usable identity now.");

        let (_, _, body) = changed_toast(true, Scope::Global, Ok(()), None);
        assert!(body.contains("Settings"), "{body}");
    }

    #[test]
    fn a_finished_save_is_reported_and_settles_the_dialog() {
        let (kind, title, _) = changed_toast(false, Scope::Global, Ok(()), None);
        assert_eq!((kind, title), (ToastKind::Success, "Git identity saved"));
        let (kind, title, body) =
            changed_toast(false, Scope::Global, Err("config.lock exists".into()), None);
        assert_eq!(kind, ToastKind::Error);
        assert_eq!(title, "Could not change Git identity");
        assert_eq!(body, "config.lock exists", "git's own message is shown");

        let open = |pending| Dialog::Identity {
            name: "Ada".into(),
            email: "ada@example.com".into(),
            pending,
        };
        let mut dialogs = DialogStack::default();
        dialogs.open(open(true));
        settle_identity_dialog(&mut dialogs, false);
        assert!(
            matches!(
                dialogs.current_mut(),
                Some(Dialog::Identity { pending: false, .. })
            ),
            "a refused save keeps the dialog open and usable"
        );
        dialogs.close_where(|_| true);
        dialogs.open(open(true));
        settle_identity_dialog(&mut dialogs, true);
        assert!(
            !dialogs.any(|d| matches!(d, Dialog::Identity { .. })),
            "a saved identity closes it"
        );
    }

    #[test]
    fn the_first_launch_question_waits_for_everything_it_depends_on() {
        let good = identity("Ada Lovelace", "ada@example.com", true);
        let placeholder = identity("t", "t@t", true);
        let guessed = identity("ada", "ada@host.example", false);
        let step = identity_step;

        // Asked, or another question on screen: never ask again, change nothing.
        assert_eq!(
            step(true, false, false, Some(&placeholder), false),
            IdentityStep::Wait
        );
        assert_eq!(
            step(false, true, false, Some(&placeholder), false),
            IdentityStep::Wait
        );
        assert_eq!(
            step(false, false, true, Some(&placeholder), false),
            IdentityStep::Wait
        );
        // The global identity has not been read yet.
        assert_eq!(step(false, false, false, None, false), IdentityStep::Wait);
        // A sensible identity needs no question; a placeholder, a guess or an unreadable
        // configuration does.
        assert_eq!(
            step(false, false, false, Some(&good), false),
            IdentityStep::Settled
        );
        assert_eq!(
            step(false, false, false, Some(&placeholder), false),
            IdentityStep::Ask
        );
        assert_eq!(
            step(false, false, false, Some(&guessed), false),
            IdentityStep::Ask
        );
        assert_eq!(step(false, false, false, None, true), IdentityStep::Ask);
    }

    /// The force push question says what the push is pinned to: the tip the last fetch saw, or
    /// that nothing was fetched.
    #[test]
    fn the_force_push_question_shows_the_tip_it_pins_the_push_to() {
        let target = |seen| canopy_core::PushTarget {
            branch: "topic".into(),
            remote: "origin".into(),
            dest: "topic".into(),
            dest_ref: "refs/heads/topic".into(),
            seen,
        };
        let body = |seen| match force_push_dialog(Path::new("/work/mote"), target(seen)) {
            Dialog::Confirm { body, .. } => body,
            other => panic!("a confirmation: {other:?}"),
        };
        let oid =
            canopy_core::Oid::from_str("0123456789abcdef0123456789abcdef01234567").expect("an oid");
        assert_eq!(
            body(Some(oid)),
            "This replaces origin/topic, which your last fetch saw at 0123456, with your local topic. If it has moved since, Git refuses and nothing changes."
        );
        assert_eq!(
            body(None),
            "Your last fetch did not see origin/topic. If the remote has it, Git refuses and nothing changes."
        );
    }
}
