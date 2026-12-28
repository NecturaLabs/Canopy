//! Applying the actions a frame collected.

use super::*;
use crate::action::Remember;
use crate::system_apps::Kind;

/// The question before amending a commit its upstream already has: the amend rewrites published
/// history, so the branch ends up diverged and its next push must be forced.
fn amend_pushed_dialog(tab: &RepoTab, op: Op) -> Option<Dialog> {
    let snap = tab.snap.as_ref()?;
    let branch = snap.branches.iter().find(|b| b.is_head)?;
    let upstream = branch.upstream.as_deref().filter(|_| branch.ahead == 0)?;
    Some(Dialog::Confirm {
        title: format!("Amend {}, already on {upstream}?", branch.name),
        body: format!(
            "{upstream} has this commit. Amending rewrites it, so {} and {upstream} diverge and \
             the next push must be a force push (--force-with-lease).",
            branch.name
        ),
        confirm: "Amend commit".into(),
        danger: true,
        repo: tab.path.clone(),
        op,
    })
}

impl CanopyApp {
    pub(super) fn apply(&mut self, ctx: &egui::Context, actions: Vec<Action>) {
        for action in actions {
            match action {
                Action::CleanStale => {
                    let days = self.settings.stale_inactivity_days;
                    if let Some(tab) = self.tab() {
                        let serial = tab.read_stale(days);
                        let form = dialogs::StaleForm::new(tab.path.clone(), days, serial);
                        self.dialogs.open(Dialog::CleanStale(Box::new(form)));
                    }
                }
                Action::RemoveWorktree(path) => {
                    if let Some(tab) = self.tab() {
                        let serial = tab.read_worktree_removal(path.clone());
                        let form = dialogs::RemoveWorktreeForm::new(tab.path.clone(), path, serial);
                        self.dialogs.open(Dialog::RemoveWorktree(Box::new(form)));
                    }
                }
                Action::ForgetWorktrees => {
                    if let Some(tab) = self.tab() {
                        let serial = tab.read_worktree_forget();
                        let form = dialogs::ForgetWorktreesForm::new(tab.path.clone(), serial);
                        self.dialogs.open(Dialog::ForgetWorktrees(Box::new(form)));
                    }
                }
                Action::CleanMerged => {
                    if let Some(tab) = self.tab() {
                        let serial = tab.read_merged(true);
                        let form = dialogs::MergedForm::new(tab.path.clone(), serial);
                        self.dialogs.open(Dialog::CleanMerged(Box::new(form)));
                    }
                }
                Action::ReviewCommitRange {
                    repo,
                    worker,
                    head,
                    base,
                    onto,
                } => {
                    if let Some(tab) = self.tab()
                        && tab.path == repo
                        && worker.ptr_eq(&tab.worker.identity())
                        && let Some(form) = dialogs::ReviewRangeForm::open(tab, head, base)
                    {
                        self.dialogs
                            .open(Dialog::ReviewCommitRange(Box::new(form.onto(onto))));
                    }
                }
                Action::UpdateFromBase => {
                    if let Some(tab) = self.tab() {
                        let base = tab.snap.as_ref().and_then(|s| s.workflow.head_base.clone());
                        if let Some(base) = base {
                            let serial = tab.read_base_compare(&base);
                            let form = dialogs::UpdateBaseForm::new(tab.path.clone(), base, serial);
                            self.dialogs.open(Dialog::UpdateFromBase(Box::new(form)));
                        }
                    }
                }
                Action::FlowInit => {
                    let snap = self.tab().and_then(|t| t.snap.clone());
                    let form = dialogs::FlowInitForm::new(snap.as_deref());
                    self.dialogs.open(Dialog::FlowInit(Box::new(form)));
                }
                Action::FlowStart(kind) => {
                    self.dialogs
                        .open(Dialog::FlowStart(Box::new(dialogs::FlowStartForm::new(
                            kind,
                        ))));
                }
                Action::FlowFinish(branch) => {
                    let tab = self.tabs.get(self.active);
                    let form = dialogs::FlowFinishForm::for_tab(branch, tab);
                    self.dialogs.open(Dialog::FlowFinish(Box::new(form)));
                }
                Action::SubmitFlowFinish(op) => {
                    let Some(request) = op.flow_finish_request() else {
                        continue;
                    };
                    if !matches!(self.dialogs.current(), Some(Dialog::FlowFinish(form))
                        if form.waiting_for(request) && form.belongs_to(self.tabs.get(self.active)))
                    {
                        continue;
                    }
                    if self
                        .tab()
                        .is_some_and(|tab| tab.tracks_flow_finish(request))
                    {
                        continue;
                    }
                    if !self.tab().is_some_and(|tab| tab.submit_flow_finish(op))
                        && let Some(Dialog::FlowFinish(form)) = self.dialogs.current_mut()
                    {
                        form.reject_submission();
                    }
                }
                Action::ReadIgnore { repo, query } => {
                    if let Some(t) = self.tabs.iter_mut().find(|t| t.path == repo) {
                        t.read_ignore(query);
                    }
                }
                Action::BranchDrop {
                    repo,
                    request,
                    head,
                    other,
                    rebase,
                    rebase_only,
                } => {
                    if let Some(tab) = self.tab_at(&repo) {
                        let serial = tab.prepare_integration(request);
                        self.dialogs.open(Dialog::BranchDrop {
                            repo,
                            serial,
                            head,
                            other,
                            rebase,
                            rebase_only,
                            mode: canopy_core::MergeMode::Default,
                        });
                    }
                }
                Action::Op(op) => {
                    if let Some(t) = self.tab() {
                        t.op(op);
                    }
                }
                Action::OpIn { repo, mut op } => {
                    // The folders other tabs have open are read as the removal is sent, so a tab
                    // opened since the confirmation counts.
                    if let Op::RemoveWorktree { open_in, .. } = &mut op {
                        *open_in = self
                            .tabs
                            .iter()
                            .filter(|t| t.path != repo)
                            .map(|t| canopy_core::OpenFolder {
                                path: t.path.clone(),
                                name: t.name.clone(),
                            })
                            .collect();
                    }
                    if let Some(t) = self.tab_at(&repo) {
                        t.op(op);
                    }
                }
                Action::Confirm {
                    title,
                    body,
                    confirm,
                    danger,
                    op,
                } => {
                    if let Some(repo) = self.tab().map(|t| t.path.clone()) {
                        self.dialogs.open(Dialog::Confirm {
                            title,
                            body,
                            confirm,
                            danger,
                            repo,
                            op,
                        });
                    }
                }
                Action::ConvertPartialClone { path } => self.request_open(
                    ctx,
                    open::OpenRequest {
                        path,
                        create: None,
                        focus: true,
                        replace: None,
                        convert_legacy: true,
                    },
                ),
                Action::RepositoryInsights(repo) => {
                    if let Some(tab) = self.tabs.iter_mut().find(|t| t.path == repo) {
                        tab.read_insights();
                        let repo = tab.path.clone();
                        if !self
                            .dialogs
                            .any(|d| matches!(d, Dialog::Insights { repo: path } if *path == repo))
                        {
                            self.dialogs.open(Dialog::Insights { repo });
                        }
                    }
                }
                Action::FileHistory { from, path } => {
                    if let Some(tab) = self.tab() {
                        tab.read_file_history(from, path.clone());
                        let repo = tab.path.clone();
                        self.dialogs.open(Dialog::FileHistory { repo, path, from });
                    }
                }
                Action::Reflog(branch) => {
                    if let Some(tab) = self.tab() {
                        tab.read_reflog(branch.clone());
                        let repo = tab.path.clone();
                        // Choosing another branch in the dialog reads that one's log.
                        if let Some(Dialog::Reflog(form)) = self.dialogs.current_mut()
                            && form.repo == repo
                        {
                            form.branch = branch;
                        } else {
                            self.dialogs
                                .open(Dialog::Reflog(dialogs::ReflogForm { repo, branch }));
                        }
                    }
                }
                Action::ShowReflogCommit(oid) => {
                    if let Some(tab) = self.tab() {
                        tab.show_reflog_commit(oid);
                    }
                }
                Action::UndoLast { repo, id } => {
                    if let Some(tab) = self.tab_at(&repo)
                        && let Some(last) = tab.undo.as_ref()
                        && id.is_none_or(|id| id == last.id)
                    {
                        let question = last.question(&repo, tab.snap.as_deref());
                        self.dialogs.open(question);
                    }
                }
                Action::Lfs(page) => {
                    if let Some(tab) = self.tab() {
                        tab.read_lfs_lists();
                        let repo = tab.path.clone();
                        self.dialogs
                            .open(Dialog::Lfs(Box::new(dialogs::LfsForm::new(repo, page))));
                    }
                }
                Action::LfsLists => {
                    if let Some(tab) = self.tab() {
                        tab.read_lfs_lists();
                    }
                }
                Action::SearchChanges { query, regex } => {
                    if let Some(tab) = self.tab() {
                        tab.search_changes(query, regex);
                    }
                }
                Action::ShowFileVersion(entry) => {
                    if let Some(tab) = self.tab() {
                        tab.show_file_version(&entry);
                    }
                }
                Action::FocusChangedLine(target) => {
                    if let Some(tab) = self.tabs.get_mut(self.active) {
                        tab.changes_layout.pane = crate::tab::ChangesPane::Diff;
                        target.request(ctx, tab);
                    }
                }
                Action::BlameFile => {
                    if let Some(tab) = self.tab() {
                        tab.changes_layout.pane = crate::tab::ChangesPane::Diff;
                        tab.blame_file();
                    }
                }
                Action::CreateRepository { publish } => self.open_create_repository(ctx, publish),
                // The dialog that offers it asks by itself.
                Action::RefreshRepositoryOwners => {}
                Action::CloneProject {
                    kind,
                    host,
                    project,
                } => {
                    let dialog = Dialog::clone_project(&self.settings, kind, &host, project);
                    self.dialogs.open(dialog);
                }
                Action::BrowseAccountRepositories => self.open_account_repository_browser(ctx),
                Action::MoreAccountRepositories => self.more_account_repositories(ctx),
                Action::RefreshAccountRepositories => self.refresh_account_repositories(ctx),
                Action::ReviewAccountRepository { generation, row } => {
                    self.review_account_repository(generation, row);
                }
                Action::OpenDialog(mut d) => {
                    self.folder_picker.cancel();
                    if let Dialog::Open { recent, .. } = &mut d {
                        recent.clone_from(&self.settings.recent);
                    }
                    d.name_remote(&self.remote_names());
                    self.dialogs.open(d);
                }
                Action::OpenRepo(p) => self.open_repo(ctx, p),
                Action::SwitchWorktree(p) => self.switch_worktree(ctx, p),
                Action::Clone { url, dest } => self.start_clone(ctx, url, dest),
                Action::Init(p, template) => self.init_repo(ctx, p, template),
                Action::ForgetRecent(p) => self.settings.recent.retain(|r| r != &p),
                Action::CloseTab(i) => {
                    if i < self.tabs.len() {
                        let closed = self.tabs.remove(i);
                        open::keep_draft(ctx, &closed);
                        // Whichever tab now sits at the active index (a neighbour, or the last one
                        // when the closed tab was) is the shown one, so it loads now.
                        self.activate(ctx, self.active);
                    }
                }
                Action::SwitchTab(i) => {
                    if i < self.tabs.len() {
                        // A tab shown for the first time loads in full ([`CanopyApp::activate`])
                        // instead of refreshing.
                        let loaded = self.tabs[i].is_loaded();
                        self.activate(ctx, i);
                        if loaded {
                            self.tabs[i].refresh();
                            self.request_identity(IdentityJob::ReadRepo(self.tabs[i].path.clone()));
                        }
                    }
                }
                Action::SetView(v) => {
                    if let Some(t) = self.tab() {
                        if v == View::History {
                            t.history_layout.show_list();
                        }
                        if t.view != v {
                            t.view = v;
                            t.deselect_file();
                            if v == View::History
                                && let Some(oid) = t.selected_commit.take()
                            {
                                t.select_commit(oid);
                                t.reveal_selected = true;
                            }
                            if v == View::Requests {
                                if t.requests.list.is_none() {
                                    t.load_requests();
                                } else {
                                    t.refresh_requests_if_stale();
                                }
                            }
                        }
                    }
                }
                Action::Reveal(oid) => {
                    if let Some(t) = self.tab() {
                        t.reveal_commit(oid);
                    }
                }
                Action::Refresh => {
                    if let Some(t) = self.tab() {
                        t.refresh_by_user();
                        if t.view == View::Requests {
                            t.load_requests();
                        }
                    }
                }
                Action::ForcePush => {
                    if let Some(t) = self.tab() {
                        t.worker.send(Job::PushTarget);
                    }
                }
                Action::LoadMore => {
                    let page = self.settings.commit_page;
                    if let Some(t) = self.tab() {
                        t.load_more_commits(page);
                    }
                }
                Action::Fetch => {
                    if let Some(repo) = self.tabs.get(self.active).map(|t| t.path.clone()) {
                        self.fetch_in(&repo);
                    }
                }
                Action::FetchIn(repo) => self.fetch_in(&repo),
                Action::Pull => {
                    let settings = &self.settings;
                    if let Some(t) = self.tabs.get_mut(self.active) {
                        let choice = settings.pull_for(&t.path);
                        t.op(Op::Pull {
                            strategy: choice.mode.strategy(),
                            follow_config: choice.follow_config,
                            prune: settings.prune_for(&t.path),
                            checked: None,
                        });
                    }
                }
                Action::PullAs {
                    repo,
                    mode,
                    remember,
                    seen,
                } => {
                    if let Some(t) = self.tabs.iter_mut().find(|t| t.path == repo) {
                        match remember {
                            Remember::No => {}
                            Remember::Repository => {
                                let own = self.settings.repo_mut(&t.path);
                                own.pull_mode = Some(mode);
                                // Chosen for this repository: its git configuration no longer
                                // decides.
                                own.pull_follow_config = Some(false);
                            }
                            Remember::Everywhere => {
                                // Offered only where Canopy's own setting, not the git
                                // configuration, asked for fast-forwards only.
                                self.settings.pull_mode = mode;
                                let own = self.settings.repo_mut(&t.path);
                                own.pull_mode = None;
                                own.pull_follow_config = None;
                            }
                        }
                        t.op(Op::Pull {
                            strategy: mode.strategy(),
                            follow_config: false,
                            prune: self.settings.prune_for(&t.path),
                            checked: seen,
                        });
                    }
                }
                Action::PullAnyway {
                    repo,
                    strategy,
                    seen,
                } => {
                    if let Some(t) = self.tabs.iter_mut().find(|t| t.path == repo) {
                        let prune = self.settings.prune_for(&t.path);
                        t.op(Op::Pull {
                            strategy,
                            follow_config: false,
                            prune,
                            checked: seen,
                        });
                    }
                }
                Action::Push => {
                    if self
                        .tabs
                        .get(self.active)
                        .is_some_and(RepoTab::is_local_only)
                    {
                        self.dialogs.open(self.add_remote_dialog(true));
                    } else if let Some(t) = self.tab() {
                        t.op(Op::Push);
                    }
                }
                Action::WhatsNew => {
                    if let Some(d) = whats_new() {
                        self.dialogs.open(d);
                    }
                }
                Action::CopyDiagnostics => {
                    ctx.copy_text(self.diagnostics());
                    self.toasts.push(
                        ctx,
                        ToastKind::Info,
                        Topic::Confirmation,
                        "Diagnostics copied",
                        "Check the text before you share it: it can name files and branches.",
                    );
                }
                Action::OpenLogs => match crate::logging::log_dir() {
                    Some(dir) => {
                        let file_manager = self.file_manager(ctx);
                        let opened = std::fs::create_dir_all(&dir)
                            .map_err(|e| format!("{}: {e}", dir.display()))
                            .and_then(|()| {
                                crate::platform::open_folder(&dir, &file_manager.command)
                            });
                        self.finish_launch(
                            ctx,
                            &file_manager,
                            opened,
                            "Could not open the log folder",
                        );
                    }
                    None => self.toasts.push(
                        ctx,
                        ToastKind::Error,
                        Topic::Error,
                        "No log folder",
                        "This platform has no folder for Canopy's files.",
                    ),
                },
                Action::ShowUpdate => {
                    if let UpdateState::Available(a) = &self.updater.state {
                        self.dialogs.open(Dialog::Update(a.clone()));
                    }
                }
                Action::AddRemoteDialog => {
                    self.dialogs.open(self.add_remote_dialog(false));
                }
                Action::Publish => {
                    self.dialogs.open(self.add_remote_dialog(true));
                }
                Action::Commit => {
                    let signoff = self
                        .tabs
                        .get(self.active)
                        .map_or(self.settings.signoff, |t| {
                            self.settings.signoff_for(&t.path)
                        });
                    if let Some(t) = self.tab().filter(|tab| tab.can_commit()) {
                        let mut message = t.commit_summary.trim().to_owned();
                        if !t.commit_body.trim().is_empty() {
                            message.push_str("\n\n");
                            message.push_str(t.commit_body.trim());
                        }
                        if !message.is_empty() {
                            let op = Op::Commit {
                                message,
                                amend: t.amend,
                                signoff,
                            };
                            match t
                                .amend
                                .then(|| amend_pushed_dialog(t, op.clone()))
                                .flatten()
                            {
                                Some(dialog) => self.dialogs.open(dialog),
                                None => t.op(op),
                            }
                        }
                    }
                }
                Action::PrefillAmend => {
                    if let Some(t) = self.tab() {
                        t.worker.send(Job::HeadMessage);
                    }
                }
                Action::SetTheme(id) => self.set_theme(ctx, id),
                Action::SetAppearance(choice) => self.set_appearance(ctx, choice),
                Action::NextTheme => {
                    let next = self.settings.theme.next();
                    self.set_theme(ctx, next);
                    self.toasts.push(
                        ctx,
                        ToastKind::Info,
                        Topic::Confirmation,
                        format!("Theme: {}", next.name()),
                        "",
                    );
                }
                Action::Palette => self.palette.open(),
                Action::Cheatsheet => self.cheatsheet.toggle(),
                Action::Settings => self.open_settings(SettingsScreen::default()),
                Action::SettingsAt(section) => self.open_settings(SettingsScreen::at(section)),
                Action::SettingsGroup(section, group) => {
                    self.open_settings(SettingsScreen::at_group(section, group));
                }
                Action::RepositorySettings(path) => {
                    if let Some(i) = self.tabs.iter().position(|t| t.path == path) {
                        self.activate(ctx, i);
                        self.open_settings(SettingsScreen::at(
                            settings_screen::Section::Repository(
                                settings_screen::RepositorySection::Overview,
                            ),
                        ));
                    }
                }
                Action::RememberSidebar { repo, closed } => {
                    self.settings
                        .repo_sidebar
                        .insert(repo.clone(), closed.clone());
                    for tab in &mut self.tabs {
                        if tab.sidebar_key() == Some(repo.as_path()) {
                            tab.collapsed = closed.iter().cloned().collect();
                        }
                    }
                }
                Action::RememberRequestView {
                    path,
                    forge,
                    pinned,
                    view,
                } => {
                    let Some(source) = self.tabs.iter_mut().find(|tab| tab.path == path) else {
                        continue;
                    };
                    if source.hosting_remote_is_pinned() != pinned
                        || source.forge().map(|(_, forge)| forge) != forge.as_ref()
                    {
                        continue; // This was drawn before a project or pin-mode change.
                    }
                    source.request_view = view.clone();
                    source.request_view_changed();
                    if pinned {
                        continue; // Pinned worktrees keep their filters only in this tab.
                    }
                    let Some((remote, selected_forge)) = source.forge() else {
                        continue;
                    };
                    let target = settings::HostingRemote::new(remote, selected_forge);
                    let Some(repo) = source.sidebar_key().map(std::path::Path::to_path_buf) else {
                        continue;
                    };
                    for tab in &mut self.tabs {
                        if tab.path != path
                            && !tab.hosting_remote_is_pinned()
                            && tab.sidebar_key() == Some(repo.as_path())
                            && tab.forge().map(|(_, forge)| forge) == forge.as_ref()
                        {
                            tab.request_view = view.clone();
                            tab.request_view_changed();
                        }
                    }
                    self.settings.remember_request_view(&repo, target, view);
                }
                Action::SetRepoDiff { path, prefs } => {
                    match prefs {
                        Some(prefs) => self.settings.repo_diff.insert(path.clone(), prefs),
                        None => self.settings.repo_diff.remove(&path),
                    };
                    let prefs = prefs.unwrap_or(self.settings.diff);
                    for t in self.tabs.iter_mut().filter(|t| t.path == path) {
                        if t.diff_prefs != prefs {
                            t.diff_prefs = prefs;
                            t.reload_diff();
                        }
                    }
                }
                Action::ResetRepoSettings => {
                    self.settings.repos.clear();
                    self.sync_hosting_remotes();
                    self.settings.repo_diff.clear();
                    let prefs = self.settings.diff;
                    for t in &mut self.tabs {
                        if t.diff_prefs != prefs {
                            t.diff_prefs = prefs;
                            t.reload_diff();
                        }
                    }
                }
                Action::SettingsReplaced => {
                    self.sync_hosting_remotes();
                    crate::trust::publish(&self.settings);
                    crate::logging::set_level(self.settings.log_level);
                    for t in &mut self.tabs {
                        let prefs = self.settings.diff_for(&t.path);
                        if t.diff_prefs != prefs {
                            t.diff_prefs = prefs;
                            t.reload_diff();
                        }
                    }
                }
                Action::IdentitySettings => {
                    self.open_settings(SettingsScreen::at(settings_screen::Section::Git));
                }
                Action::SaveIdentity {
                    repo,
                    scope,
                    name,
                    email,
                } => {
                    if let Some(Dialog::Identity { pending, .. }) = self.dialogs.current_mut() {
                        *pending = true;
                    }
                    self.request_identity(IdentityJob::Set {
                        repo,
                        scope,
                        name,
                        email,
                    });
                }
                Action::ClearIdentity { repo, scope } => {
                    self.request_identity(IdentityJob::Clear { repo, scope });
                }
                Action::SaveGitConfig {
                    repo,
                    scope,
                    setting,
                    value,
                } => {
                    if self.may_edit_git_config(ctx) {
                        self.request_git_config(
                            ctx,
                            IdentityJob::Config {
                                repo,
                                scope,
                                setting,
                                value,
                            },
                        );
                    }
                }
                Action::UseRecommendedGitConfig => {
                    if self.may_edit_git_config(ctx) {
                        self.request_git_config(ctx, IdentityJob::Recommendations);
                    }
                }
                Action::TrustFolder(folder) => {
                    let shown = folder.display().to_string();
                    if crate::trust::add(&mut self.settings.trusted_folders, &folder) {
                        crate::trust::publish(&self.settings);
                        self.toasts.push(
                            ctx,
                            ToastKind::Success,
                            Topic::Confirmation,
                            "Folder trusted",
                            shown,
                        );
                    }
                }
                Action::SetTrustSafety(on) => {
                    self.settings.trust_safety = on;
                    crate::trust::publish(&self.settings);
                }
                Action::Copy(text) => {
                    ctx.copy_text(text.clone());
                    self.toasts
                        .push(ctx, ToastKind::Info, Topic::Confirmation, "Copied", text);
                }
                Action::CheckPrograms(repo) => {
                    if self.git_version_check.is_none() {
                        self.git_version_check = Some(start_git_version_check(ctx));
                    }
                    if let Some(repo) = repo
                        && let Some(tab) = self.tabs.iter_mut().find(|tab| tab.path == repo)
                    {
                        tab.check_tools();
                    }
                }
                Action::OpenUrl(url) => {
                    if let Err(e) = crate::platform::open_url(&url) {
                        self.toasts.push(
                            ctx,
                            ToastKind::Error,
                            Topic::Error,
                            "Could not open the page",
                            e,
                        );
                    }
                }
                Action::OpenPath(dir) => {
                    let file_manager = self.file_manager(ctx);
                    let opened = crate::platform::open_folder(&dir, &file_manager.command);
                    self.finish_launch(ctx, &file_manager, opened, "Could not open the folder");
                }
                Action::OpenInEditor(file) => {
                    let editor = self.launcher(ctx, Kind::Editor);
                    let opened = crate::platform::open_in_editor(&file, &editor.command);
                    self.finish_launch(ctx, &editor, opened, "Could not open the file");
                }
                Action::OpenTerminal(p) => {
                    let terminal = self.launcher(ctx, Kind::Terminal);
                    let opened = crate::platform::open_terminal(&p, &terminal.command);
                    self.finish_launch(ctx, &terminal, opened, "Could not open a terminal");
                }
                Action::Command(c) => {
                    let mut more = Vec::new();
                    self.command(ctx, c, 0, &mut more);
                    self.apply(ctx, more);
                }
                Action::CheckUpdates => {
                    if matches!(self.updater.install, updater::InstallState::Done { .. }) {
                        self.settings_screen =
                            Some(SettingsScreen::at(settings_screen::Section::Updates));
                    } else {
                        self.settings.last_update_check = jiff::Timestamp::now().as_second();
                        self.updater
                            .start(ctx, self.settings.include_prereleases, true);
                    }
                }
                Action::InstallUpdate(available) => self.updater.install(ctx, &available),
                Action::RestartInto(exe) => {
                    crate::selfupdate::request_restart(exe);
                    ctx.send_viewport_cmd(egui::ViewportCommand::Close);
                }
                Action::SkipVersion(v) => self.settings.skipped_version = Some(v),
                Action::CreateRequest { source } => self.create_request(ctx, &source),
                Action::Host { target, job } => {
                    if let HostJob::Create(request) = &job
                        && let Some(target) = &target
                    {
                        let (forge, request) = (target.forge().clone(), request.clone());
                        match self.tab_at(target.repo()) {
                            Some(tab) => tab.unsent_request = Some((forge, request)),
                            None => open::keep_request(ctx, target.repo(), forge, request),
                        }
                    }
                    let enabled = self.settings.hosting_api
                        && crate::ui::legal::pending(&self.settings).is_none();
                    if enabled
                        && let Some(target) = target
                        && let Some(tab) = self.tab()
                        && tab.matches_host_target(&target)
                    {
                        tab.host_action(job);
                    } else {
                        self.toasts.push(
                            ctx,
                            ToastKind::Attention,
                            Topic::Attention,
                            "Hosting action cancelled",
                            "The original repository or its hosting session is no longer active. Open the request again before retrying.",
                        );
                    }
                }
                Action::LoadMoreRequests => {
                    if let Some(t) = self.tab() {
                        t.load_more_requests();
                    }
                }
                Action::CheckoutRequest(r) => self.checkout_request(r),
                Action::DiffPrefsChanged => {
                    if let Some(t) = self.tabs.get_mut(self.active) {
                        let prefs = t.diff_prefs;
                        let path = t.path.clone();
                        t.reload_diff();
                        if prefs == self.settings.diff {
                            self.settings.repo_diff.remove(&path);
                        } else {
                            self.settings.repo_diff.insert(path, prefs);
                        }
                    }
                }
                Action::DiffPrefsForEveryRepository => {
                    if let Some(t) = self.tabs.get(self.active) {
                        let prefs = t.diff_prefs;
                        self.settings.repo_diff.remove(&t.path);
                        self.settings.diff = prefs;
                        for t in &mut self.tabs {
                            if !self.settings.repo_diff.contains_key(&t.path)
                                && t.diff_prefs != prefs
                            {
                                t.diff_prefs = prefs;
                                t.reload_diff();
                            }
                        }
                    }
                }
                Action::DismissIntro => self.settings.seen_intro = true,
                Action::AcceptTerms => {
                    crate::ui::legal::TERMS_VERSION.clone_into(&mut self.settings.accepted_terms);
                    crate::ui::legal::PRIVACY_VERSION
                        .clone_into(&mut self.settings.accepted_privacy);
                    // The consent dialog stays open until its actions are applied; this replaces
                    // it with the next question, or ends it.
                    self.dialogs.close_where(is_consent);
                    match crate::ui::legal::pending(&self.settings) {
                        Some(step) => self.dialogs.open(Dialog::Consent {
                            step,
                            updated: false,
                            reading: None,
                        }),
                        None => self.consent_done(ctx),
                    }
                }
                Action::SetCrashReports(on) => {
                    self.settings.crash_reports = Some(on);
                    self.settings.crash_reports_version = crate::crash_reports::DATA_VERSION;
                    crate::crash_reports::set_enabled(on);
                    if self.dialogs.any(is_consent) {
                        self.dialogs.close_where(is_consent);
                        self.consent_done(ctx);
                    }
                }
                Action::Quit => ctx.send_viewport_cmd(egui::ViewportCommand::Close),
                Action::SetSplitDiff(split) => {
                    self.settings.split_diff = split;
                    for t in &mut self.tabs {
                        t.split_diff = split;
                    }
                }
                Action::SetRequestDensity(density) => {
                    self.settings.request_density = density;
                    for t in &mut self.tabs {
                        t.request_density = density;
                    }
                }
            }
        }
    }

    /// Opens Settings, reading the identity it shows (the active repository's, else the global
    /// one) off the UI thread.
    pub(super) fn open_settings(&mut self, screen: SettingsScreen) {
        self.settings_screen = Some(screen);
        if let Some(t) = self.tabs.get(self.active) {
            self.request_identity(IdentityJob::ReadRepo(t.path.clone()));
        } else {
            self.request_identity(IdentityJob::ReadGlobal);
        }
    }

    /// The command an open action runs: the one chosen in Settings, else the system's. A chosen
    /// well-known program that is no longer installed is not started: the system's runs instead.
    fn launcher(&self, _ctx: &egui::Context, kind: Kind) -> crate::system_apps::Launch {
        let apps = crate::system_apps::get();
        self.launcher_with(kind, apps.as_deref())
    }

    /// [`Self::launcher`] given what was detected.
    fn launcher_with(
        &self,
        kind: Kind,
        apps: Option<&crate::system_apps::Apps>,
    ) -> crate::system_apps::Launch {
        let configured = match kind {
            Kind::Editor => &self.settings.editor,
            Kind::Terminal => &self.settings.terminal,
            Kind::FileManager => &self.settings.file_manager,
        };
        crate::system_apps::launch(apps, configured, kind)
    }

    /// Reports a fallback only after the operating system accepted the replacement program;
    /// otherwise the launch error stands on its own, with no contradictory success message.
    fn finish_launch(
        &mut self,
        ctx: &egui::Context,
        launch: &crate::system_apps::Launch,
        opened: Result<(), String>,
        error_title: &'static str,
    ) {
        match opened {
            Ok(()) => {
                if let Some(fallback) = &launch.fallback {
                    self.toasts.push(
                        ctx,
                        ToastKind::Info,
                        Topic::Attention,
                        format!("{} is not installed", fallback.missing),
                        format!(
                            "Opened with {} instead. Choose another program in Settings → Integrations.",
                            fallback.used
                        ),
                    );
                }
            }
            Err(e) => {
                self.toasts
                    .push(ctx, ToastKind::Error, Topic::Error, error_title, e);
            }
        }
    }

    fn file_manager(&self, ctx: &egui::Context) -> crate::system_apps::Launch {
        self.launcher(ctx, Kind::FileManager)
    }

    /// Each tab's name, icon, pull choice and git options as the settings say (cheap: runs every
    /// frame; the worker hears of the options only when they change).
    pub(super) fn apply_repo_looks(&mut self) {
        for t in &mut self.tabs {
            let own = self.settings.repos.get(&t.path);
            let icon = crate::tab::tab_icon(own.and_then(|r| r.icon.as_deref()));
            if t.icon != icon {
                t.icon = icon;
            }
            t.pull = self.settings.pull_for(&t.path);
            let options = self.settings.git_options();
            // A tab that has not loaded has no thread to tell: it hears of them in the frame
            // that loads it, as a new tab always did.
            if t.is_loaded() && t.git_options != Some(options) {
                t.git_options = Some(options);
                t.worker.send(Job::Options(options));
            }
            match own.and_then(|r| r.display_name.as_deref()) {
                Some(name) if t.name != name => name.clone_into(&mut t.name),
                Some(_) => {}
                None => {
                    let folder = t
                        .path
                        .file_name()
                        .unwrap_or_else(|| t.path.as_os_str())
                        .to_string_lossy();
                    if folder.as_ref() != t.name {
                        folder.as_ref().clone_into(&mut t.name);
                    }
                }
            }
        }
    }

    fn fetch_in(&mut self, repo: &std::path::Path) {
        let prune = self.settings.prune_for(repo);
        if let Some(t) = self.tab_at(repo) {
            t.op(Op::Fetch {
                prune,
                quiet: false,
            });
        }
    }

    /// The remotes of the active repository, by name.
    fn remote_names(&self) -> Vec<String> {
        self.tabs
            .get(self.active)
            .and_then(|t| t.snap.as_ref())
            .map(|s| s.remotes.iter().map(|r| r.name.clone()).collect())
            .unwrap_or_default()
    }

    /// The add-remote dialog (or, `publish`, the publish dialog) for the active repository, with
    /// a remote name it does not use yet and its URL protocol the repository's choice.
    fn add_remote_dialog(&self, publish: bool) -> Dialog {
        let tab = self.tabs.get(self.active);
        let repo = tab.map(|t| t.path.clone()).unwrap_or_default();
        let mut d = Dialog::add_remote(&self.settings, repo);
        if let (Some(t), Dialog::AddRemote { builder, .. }) = (tab, &mut d) {
            builder.ssh = self.settings.protocol_for(&t.path) == settings::CloneProtocol::Ssh;
        }
        if publish {
            d = d.publishing();
        }
        d.name_remote(&self.remote_names());
        d
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::action::AppearanceChoice;
    use crate::settings::DiffPrefs;
    use crate::ui::motion::MotionPref;
    use crate::ui::theme::{Density, Style};

    fn app_with_tab() -> CanopyApp {
        let mut app = test_app();
        app.tabs
            .push(test_tab(canopy_core::RepoSnapshot::default()));
        app
    }

    #[test]
    fn check_again_asks_for_git_and_the_repositorys_programs() {
        let mut app = app_with_tab();
        let (worker, _events, jobs) = crate::worker::Worker::detached();
        app.tabs[0].worker = worker;
        let repo = app.tabs[0].path.clone();
        app.apply(
            &egui::Context::default(),
            vec![Action::CheckPrograms(Some(repo))],
        );
        assert!(app.git_version_check.is_some());
        assert!(jobs.try_iter().any(|job| matches!(job, Job::Tools)));
    }

    #[test]
    fn a_pending_host_mutation_cannot_move_to_another_tab_project_or_worker() {
        use crate::hosting::{HostJob, HostWorker};
        use crate::ui::legal::{PRIVACY_VERSION, TERMS_VERSION};
        use canopy_core::forge::Forge;

        let ctx = egui::Context::default();
        let mut app = app_with_tab();
        app.settings.hosting_api = true;
        app.settings.accepted_terms = TERMS_VERSION.into();
        app.settings.accepted_privacy = PRIVACY_VERSION.into();
        app.settings.crash_reports = Some(false);
        let forge = Forge::parse("https://github.com/example/app.git", &[]).expect("forge");
        let (host, _events, jobs) = HostWorker::detached(forge.clone());
        app.tabs[0].forges = vec![("origin".into(), forge.clone())];
        app.tabs[0].host = Some(host);

        // A close was offered by the original tab's worker. No transport runs in this test.
        let action = Action::host(&app.tabs[0], HostJob::SetOpen(7, false));
        let mut second = test_tab(canopy_core::RepoSnapshot::default());
        second.path = "another-checkout".into();
        second.forges = vec![("origin".into(), forge.clone())];
        let (second_host, _other_events, second_jobs) = HostWorker::detached(forge.clone());
        second.host = Some(second_host);
        app.tabs.push(second);

        app.active = 1;
        app.apply(&ctx, vec![action.clone()]);
        assert!(
            second_jobs.is_empty() && jobs.is_empty(),
            "do not retarget a confirmation"
        );

        app.active = 0;
        let another = Forge::parse("https://gitlab.com/example/app.git", &[]).expect("other forge");
        app.tabs[0].forges[0].1 = another.clone();
        app.apply(&ctx, vec![action.clone()]);
        assert!(
            jobs.is_empty(),
            "the parsed remote changed before the old worker was replaced"
        );
        let (changed_host, _changed_events, changed_jobs) = HostWorker::detached(another);
        let old_worker = app.tabs[0].host.replace(changed_host);
        app.apply(&ctx, vec![action.clone()]);
        assert!(
            changed_jobs.is_empty(),
            "the new project must not get the old close"
        );

        app.tabs[0].forges[0].1 = forge.clone();
        app.tabs[0].host = old_worker;
        app.settings.hosting_api = false;
        app.apply(&ctx, vec![action.clone()]);
        assert!(jobs.is_empty(), "the setting is checked at dispatch");
        app.settings.hosting_api = true;
        let consent = std::mem::take(&mut app.settings.accepted_terms);
        app.apply(&ctx, vec![action.clone()]);
        assert!(jobs.is_empty(), "consent is checked at dispatch");
        app.settings.accepted_terms = consent;

        app.apply(&ctx, vec![action.clone()]);
        assert!(matches!(jobs.try_recv(), Ok(HostJob::SetOpen(7, false))));
        assert!(jobs.is_empty() && second_jobs.is_empty() && changed_jobs.is_empty());

        let (new_session, _new_events, new_jobs) = HostWorker::detached(forge);
        app.tabs[0].host = Some(new_session);
        app.apply(&ctx, vec![action]);
        assert!(
            new_jobs.is_empty(),
            "re-signing in also invalidates the old action"
        );
        assert!(
            format!("{:?}", app.toasts).contains("Hosting action cancelled"),
            "the user is told the action did not run",
        );
    }

    /// A saved well-known program that is no longer installed is not started: the system's runs
    /// and a notification says which program and why; any other command runs as typed, silently.
    #[test]
    fn opening_with_a_program_that_is_no_longer_installed_uses_the_systems_and_says_so() {
        use crate::system_apps::{Apps, Missing, SystemChoice};
        let ctx = egui::Context::default();
        let apps = Apps {
            terminal: Some(SystemChoice {
                name: "kitty".to_owned(),
                command: Some("kitty".to_owned()),
                id: None,
            }),
            missing: vec![Missing::new(Kind::Terminal, "Alacritty", ["alacritty"])],
            ..Apps::default()
        };
        let mut app = test_app();
        app.settings.terminal = "alacritty --working-directory %d".to_owned();
        let launch = app.launcher_with(Kind::Terminal, Some(&apps));
        assert_eq!(
            launch.command, "kitty",
            "the system's terminal runs, never the missing one"
        );
        app.finish_launch(&ctx, &launch, Ok(()), "Could not open a terminal");
        let toasts = format!("{:?}", app.toasts);
        assert!(toasts.contains("Alacritty is not installed"), "{toasts}");
        assert!(toasts.contains("Opened with kitty instead"), "{toasts}");

        let mut app = test_app();
        app.settings.terminal = "foot".to_owned();
        assert_eq!(
            app.launcher_with(Kind::Terminal, Some(&apps)).command,
            "foot"
        );
        app.settings.terminal = String::new();
        assert_eq!(
            app.launcher_with(Kind::Terminal, Some(&apps)).command,
            "kitty"
        );
        assert!(!format!("{:?}", app.toasts).contains("not installed"));
    }

    /// A fallback is not a success until the operating system accepted the launch. In particular,
    /// a missing saved terminal with no detected replacement must produce only the launch error.
    #[test]
    fn a_fallback_is_not_announced_before_the_launch_succeeds() {
        use crate::system_apps::{Apps, Missing};
        let ctx = egui::Context::default();
        let apps = Apps {
            missing: vec![Missing::new(Kind::Terminal, "Alacritty", ["alacritty"])],
            ..Apps::default()
        };
        let mut app = test_app();
        app.settings.terminal = "alacritty".to_owned();
        let launch = app.launcher_with(Kind::Terminal, Some(&apps));
        app.finish_launch(
            &ctx,
            &launch,
            Err("No terminal emulator found".to_owned()),
            "Could not open a terminal",
        );
        let toasts = format!("{:?}", app.toasts);
        assert!(!toasts.contains("Opened with"), "{toasts}");
        assert!(toasts.contains("No terminal emulator found"), "{toasts}");
    }

    /// A divergence answered for this repository becomes its own pull strategy; answered for
    /// every repository it becomes the default, which this repository then follows too.
    #[test]
    fn a_remembered_pull_choice_reaches_as_far_as_chosen() {
        use crate::settings::PullMode;
        let ctx = egui::Context::default();
        let mut app = app_with_tab();
        let path = app.tabs[0].path.clone();
        let default = app.settings.pull_mode;
        let pull = |mode, remember| Action::PullAs {
            repo: path.clone(),
            mode,
            remember,
            seen: None,
        };
        app.apply(&ctx, vec![pull(PullMode::Merge, Remember::No)]);
        assert_eq!(app.settings.pull_mode_for(&path), default);
        app.apply(&ctx, vec![pull(PullMode::Merge, Remember::Repository)]);
        assert_eq!(app.settings.pull_mode_for(&path), PullMode::Merge);
        assert_eq!(app.settings.pull_mode, default);
        app.apply(&ctx, vec![pull(PullMode::Rebase, Remember::Everywhere)]);
        assert_eq!(app.settings.pull_mode, PullMode::Rebase);
        let here = app.settings.pull_for(&path);
        let everywhere = app.settings.pull_default();
        assert_eq!(
            (here.mode, here.follow_config),
            (everywhere.mode, everywhere.follow_config)
        );
    }

    #[test]
    fn stale_cleanup_uses_the_setting_and_a_fresh_repository_bound_preview() {
        let ctx = egui::Context::default();
        let mut app = test_app();
        let (worker, events, jobs) = crate::worker::Worker::detached();
        let mut tab = test_tab(canopy_core::RepoSnapshot::default());
        let path = tab.path.clone();
        tab.worker = worker;
        app.tabs.push(tab);
        assert_eq!(app.settings.stale_inactivity_days, 90);
        app.settings.stale_inactivity_days = 12;
        app.apply(&ctx, vec![Action::CleanStale]);
        let Job::StaleCandidates {
            serial: first,
            older_than_days,
        } = jobs.recv().expect("preview")
        else {
            panic!("a preview must run on the repository worker")
        };
        assert_eq!(older_than_days, 12);
        assert!(
            matches!(app.dialogs.current(), Some(Dialog::CleanStale(form)) if form.repo == path)
        );
        app.apply(&ctx, vec![Action::CleanStale]);
        let Job::StaleCandidates { serial: second, .. } = jobs.recv().expect("fresh preview")
        else {
            panic!("fresh preview")
        };
        assert_ne!(first, second);
        events
            .send(crate::worker::Event::StaleCandidates {
                serial: first,
                result: Err("old preview".into()),
            })
            .expect("old reply");
        app.tabs[0].poll(&[]);
        assert!(app.tabs[0].stale_result.is_none());
        events
            .send(crate::worker::Event::StaleCandidates {
                serial: second,
                result: Ok(std::sync::Arc::from(Vec::new())),
            })
            .expect("new reply");
        app.tabs[0].poll(&[]);
        assert!(matches!(&app.tabs[0].stale_result, Some(Ok(rows)) if rows.is_empty()));
    }

    #[test]
    fn finish_dispatch_rechecks_dialog_request_repository_and_worker() {
        use crate::worker::{FlowFinishRequest, Worker};
        let ctx = egui::Context::default();
        let mut app = test_app();
        let snap = canopy_core::RepoSnapshot::default();
        let (first, _, first_jobs) = Worker::detached();
        let mut first_tab = test_tab(snap.clone());
        first_tab.worker = first;
        app.tabs.push(first_tab);
        let (second, _, second_jobs) = Worker::detached();
        let mut second_tab = test_tab(snap);
        second_tab.path = PathBuf::from("other");
        second_tab.worker = second;
        app.tabs.push(second_tab);

        let begin = |app: &mut CanopyApp| {
            app.apply(
                &ctx,
                vec![Action::FlowFinish(Some("feature/example".into()))],
            );
            let Some(Dialog::FlowFinish(form)) = app.dialogs.current_mut() else {
                panic!("missing Finish form");
            };
            form.begin_submission()
        };
        let submit = |app: &mut CanopyApp, request| {
            app.apply(
                &ctx,
                vec![Action::SubmitFlowFinish(Op::FlowFinish {
                    request,
                    kind: canopy_core::FlowKind::Feature,
                    name: "example".into(),
                    options: canopy_core::FlowFinish::default(),
                    push: None,
                })],
            );
        };
        let from_first = begin(&mut app);
        app.active = 1;
        submit(&mut app, from_first);
        assert!(
            first_jobs.is_empty() && second_jobs.is_empty(),
            "a switch cannot retarget Finish"
        );
        app.active = 0;
        let (replacement, events, replacement_jobs) = Worker::detached();
        app.tabs[0].worker = replacement;
        submit(&mut app, from_first);
        assert!(
            replacement_jobs.is_empty(),
            "the same path with a new worker is not the original tab"
        );

        app.dialogs.close();
        let fresh = begin(&mut app);
        submit(&mut app, from_first);
        assert!(
            replacement_jobs.is_empty(),
            "the old action cannot submit a replacement form"
        );
        submit(&mut app, fresh);
        submit(&mut app, fresh);
        assert!(
            matches!(replacement_jobs.try_recv(), Ok(Job::Op(Op::FlowFinish { request, .. })) if request == fresh)
        );
        assert!(
            replacement_jobs.is_empty(),
            "one click queues at most one finish"
        );
        assert!(
            matches!(app.dialogs.current(), Some(Dialog::FlowFinish(form)) if form.waiting_for(fresh))
        );

        app.dialogs.close();
        let reopened = begin(&mut app);
        submit(&mut app, reopened);
        assert!(
            replacement_jobs.is_empty(),
            "closing a form did not cancel the queued operation"
        );
        events
            .send(crate::worker::Event::OpFinished {
                label: "Finishing feature example".into(),
                kind: crate::worker::OpKind::FlowFinish(FlowFinishRequest::new()),
                announce: true,
                result: Err("unrelated refusal".into()),
            })
            .expect("old result");
        app.tabs[0].poll(&[]);
        assert!(app.tabs[0].flow_finish_pending());
        let without_open = "repository could not be opened";
        events
            .send(crate::worker::Event::OpFinished {
                label: "Finishing feature example".into(),
                kind: crate::worker::OpKind::FlowFinish(fresh),
                announce: true,
                result: Err(without_open.into()),
            })
            .expect("answer for the first operation");
        let notices = app.tabs[0].poll(&[]);
        assert!(
            notices
                .iter()
                .any(|notice| notice.body.contains(without_open)),
            "keep the original failure toast"
        );
        assert!(!app.tabs[0].flow_finish_pending());
        assert_eq!(
            app.tabs[0].flow_finish_result(fresh),
            Some(&Err(without_open.into()))
        );
        assert!(
            app.tabs[0].flow_finish_result(reopened).is_none(),
            "the reopened form cannot receive the old refusal"
        );

        app.dialogs.close();
        let accepted = begin(&mut app);
        submit(&mut app, accepted);
        assert!(matches!(
            replacement_jobs.try_recv(),
            Ok(Job::Op(Op::FlowFinish { request, .. })) if request == accepted
        ));
        app.dialogs.close();
        app.tabs[0].worker.end_thread_for_test();
        let after_death = begin(&mut app);
        assert!(
            !app.tabs[0].flow_finish_pending(),
            "a dead worker cannot leave new forms waiting"
        );
        submit(&mut app, after_death);
        assert!(
            replacement_jobs.is_empty(),
            "no finish may queue on the dead worker"
        );
    }

    /// #90: removing a worktree asks the repository thread what it would delete (a fresh answer
    /// for every request, older ones dropped) and carries which other tab has the folder open.
    #[test]
    fn removing_a_worktree_reads_what_it_would_delete_and_knows_other_tabs() {
        let ctx = egui::Context::default();
        let mut app = test_app();
        let (worker, events, jobs) = crate::worker::Worker::detached();
        let mut tab = test_tab(canopy_core::RepoSnapshot::default());
        let path = tab.path.clone();
        tab.worker = worker;
        tab.open_elsewhere = vec![(PathBuf::from("/work/wt-b"), "Review".into())];
        app.tabs.push(tab);
        let folder = PathBuf::from("/work/wt-a");
        app.apply(&ctx, vec![Action::RemoveWorktree(folder.clone())]);
        let Job::WorktreeRemoval {
            serial: first,
            path: asked,
            open_in,
        } = jobs.recv().expect("reading")
        else {
            panic!("the reading runs on the repository worker")
        };
        assert_eq!(asked, folder);
        assert_eq!(
            open_in,
            vec![canopy_core::OpenFolder {
                path: PathBuf::from("/work/wt-b"),
                name: "Review".into()
            }],
            "core is told which folders other tabs hold"
        );
        assert!(
            matches!(app.dialogs.current(), Some(Dialog::RemoveWorktree(form)) if form.repo == path && form.path == folder)
        );
        app.apply(
            &ctx,
            vec![Action::RemoveWorktree(PathBuf::from("/work/wt-b"))],
        );
        let Job::WorktreeRemoval { serial: second, .. } = jobs.recv().expect("fresh reading")
        else {
            panic!("fresh reading")
        };
        assert_ne!(first, second);
        events
            .send(crate::worker::Event::WorktreeRemoval {
                serial: first,
                result: Err("old".into()),
            })
            .expect("old reply");
        app.tabs[0].poll(&[]);
        assert!(app.tabs[0].worktree_removal.is_none());
        events
            .send(crate::worker::Event::WorktreeRemoval {
                serial: second,
                result: Err("new".into()),
            })
            .expect("new reply");
        app.tabs[0].poll(&[]);
        assert!(matches!(&app.tabs[0].worktree_removal, Some(Err(e)) if e == "new"));
    }

    #[test]
    fn a_confirmed_merge_goes_to_the_original_worktree_with_another_tab_active() {
        let ctx = egui::Context::default();
        let mut app = test_app();
        let (original_worker, _original_events, original_jobs) = crate::worker::Worker::detached();
        let (other_worker, _other_events, other_jobs) = crate::worker::Worker::detached();
        let mut original = test_tab(canopy_core::RepoSnapshot::default());
        let repo = original.path.clone();
        original.worker = original_worker;
        let mut other = test_tab(canopy_core::RepoSnapshot::default());
        other.path = PathBuf::from("other-worktree");
        other.worker = other_worker;
        assert_ne!(other.path, repo);
        app.tabs.extend([original, other]);
        app.active = 1;

        let mode = canopy_core::MergeMode::FastForwardOnly;
        app.apply(
            &ctx,
            vec![Action::OpIn {
                repo: repo.clone(),
                op: Op::Merge("topic".into(), mode),
            }],
        );
        assert!(matches!(
            original_jobs.try_recv(),
            Ok(Job::Op(Op::Merge(target, canopy_core::MergeMode::FastForwardOnly))) if target == "topic"
        ));
        assert!(
            other_jobs.try_recv().is_err(),
            "no operation on the active worktree"
        );

        app.tabs.remove(0);
        app.active = 0;
        app.apply(
            &ctx,
            vec![Action::OpIn {
                repo,
                op: Op::Rebase("topic".into()),
            }],
        );
        assert!(
            other_jobs.try_recv().is_err(),
            "a closed origin must not fall back to the active worktree"
        );
    }

    /// The add-remote form adds to and fetches in the repository it was opened for, even when
    /// another tab came to the front meanwhile.
    #[test]
    fn a_remote_is_added_where_its_form_was_opened() {
        use crate::ui::kit::testkit;
        let ctx = testkit::ctx();
        let mut app = test_app();
        let mut jobs = Vec::new();
        for path in ["first", "second"] {
            let (worker, _events, queue) = crate::worker::Worker::detached();
            app.tabs.push(RepoTab::with_worker(
                path.into(),
                100,
                DiffPrefs::default(),
                worker,
            ));
            jobs.push(queue);
        }
        app.active = 0;
        app.apply(&ctx, vec![Action::AddRemoteDialog]);
        app.active = 1;
        let Some(dialog) = app.dialogs.current_mut() else {
            panic!("the form");
        };
        if let Dialog::AddRemote { builder, .. } = dialog {
            builder.project = "demo/project".into();
        }
        let mut picker = crate::ui::folder_picker::FolderPicker::default();
        let updater = Updater::default();
        let mut run = Vec::new();
        let tab = app.tabs.first();
        let mut show = |_: &mut egui::Ui| {
            if let Outcome::Run(actions) = dialogs::show(
                &ctx,
                dialog,
                tab,
                &mut picker,
                false,
                &updater,
                "git version 2.55.0",
            ) {
                run.extend(actions);
            }
        };
        let mut confirm = None;
        for _ in 0..3 {
            confirm = testkit::spoken(&ctx, &mut show)
                .into_iter()
                .filter(|node| node.role == egui::accesskit::Role::Button)
                .find(|node| node.label.as_deref() == Some("Add remote"))
                .and_then(|node| node.bounds);
        }
        let at = confirm.expect("the confirm button").center();
        testkit::click(&ctx, at, &mut show);
        app.apply(&ctx, run);
        assert!(matches!(
            jobs[0].try_recv(),
            Ok(Job::Op(Op::AddRemote { name, .. })) if name == "origin"
        ));
        assert!(matches!(jobs[0].try_recv(), Ok(Job::Op(Op::Fetch { .. }))));
        assert!(jobs[1].try_recv().is_err(), "nothing in the tab in front");
    }

    /// #90: the folders other tabs have open are read as the removal is sent, so a tab opened
    /// between the confirmation and the click still holds its folder.
    #[test]
    fn a_removal_is_sent_with_the_folders_other_tabs_have_open_now() {
        let ctx = egui::Context::default();
        let mut app = test_app();
        let (worker, _events, jobs) = crate::worker::Worker::detached();
        let mut tab = test_tab(canopy_core::RepoSnapshot::default());
        let repo = tab.path.clone();
        tab.worker = worker;
        app.tabs.push(tab);
        let mut other = test_tab(canopy_core::RepoSnapshot::default());
        other.path = PathBuf::from("/work/wt-b");
        other.name = "Review".into();
        app.tabs.push(other);
        let removal = canopy_core::WorktreeRemoval {
            path: PathBuf::from("/work/wt-b"),
            branch: None,
            head: None,
            modified: canopy_core::WorktreeLoss::default(),
            untracked: canopy_core::WorktreeLoss::default(),
            ignored: canopy_core::WorktreeLoss::default(),
            unreachable_commits: 0,
            held_by: Vec::new(),
            own_refs: Vec::new(),
            blocked: None,
            operation: None,
            fingerprint: 0,
        };
        app.apply(
            &ctx,
            vec![Action::OpIn {
                repo,
                op: Op::RemoveWorktree {
                    removal: Box::new(removal),
                    open_in: Vec::new(),
                },
            }],
        );
        let Job::Op(Op::RemoveWorktree { open_in, .. }) = jobs.recv().expect("the operation")
        else {
            panic!("the removal runs on the repository worker")
        };
        assert_eq!(
            open_in,
            vec![canopy_core::OpenFolder {
                path: PathBuf::from("/work/wt-b"),
                name: "Review".into()
            }]
        );
    }

    /// #90: forgetting asks the repository thread what git would forget (a fresh answer for every
    /// request, older ones dropped) instead of listing what the snapshot thinks is missing.
    #[test]
    fn forgetting_worktrees_reads_what_git_would_forget() {
        let ctx = egui::Context::default();
        let mut app = test_app();
        let (worker, events, jobs) = crate::worker::Worker::detached();
        let mut tab = test_tab(canopy_core::RepoSnapshot::default());
        let path = tab.path.clone();
        tab.worker = worker;
        app.tabs.push(tab);
        app.apply(&ctx, vec![Action::ForgetWorktrees]);
        let Job::WorktreeForget { serial: first } = jobs.recv().expect("reading") else {
            panic!("the reading runs on the repository worker")
        };
        assert!(
            matches!(app.dialogs.current(), Some(Dialog::ForgetWorktrees(form)) if form.repo == path)
        );
        app.apply(&ctx, vec![Action::ForgetWorktrees]);
        let Job::WorktreeForget { serial: second } = jobs.recv().expect("fresh reading") else {
            panic!("fresh reading")
        };
        assert_ne!(first, second);
        events
            .send(crate::worker::Event::WorktreeForget {
                serial: first,
                result: Err("old".into()),
            })
            .expect("old reply");
        app.tabs[0].poll(&[]);
        assert!(app.tabs[0].worktree_forget.is_none());
        events
            .send(crate::worker::Event::WorktreeForget {
                serial: second,
                result: Ok(Box::default()),
            })
            .expect("new reply");
        app.tabs[0].poll(&[]);
        assert!(matches!(&app.tabs[0].worktree_forget, Some(Ok(f)) if f.entries.is_empty()));
    }

    /// The force push question names the branch and where it goes, which the repository thread
    /// works out, and confirming it carries that answer to the push.
    #[test]
    fn the_force_push_question_names_the_branch_and_its_destination() {
        let ctx = egui::Context::default();
        let mut app = test_app();
        let (worker, events, jobs) = crate::worker::Worker::detached();
        let mut tab = test_tab(canopy_core::RepoSnapshot::default());
        tab.worker = worker;
        app.tabs.push(tab);
        app.apply(&ctx, vec![Action::ForcePush]);
        assert!(
            app.dialogs.current().is_none(),
            "nothing is asked before the answer"
        );
        let sent: Vec<_> = jobs.try_iter().collect();
        assert!(
            sent.iter().any(|j| matches!(j, Job::PushTarget)),
            "{sent:?}"
        );
        events
            .send(crate::worker::Event::PushTarget(Ok(
                canopy_core::PushTarget {
                    branch: "feature/dark-mode".into(),
                    remote: "origin".into(),
                    dest: "feature/dark-mode".into(),
                    dest_ref: "refs/heads/feature/dark-mode".into(),
                    seen: Some(canopy_core::Oid::from_bytes(&[7; 20]).expect("an oid")),
                },
            )))
            .expect("the tab listens");
        app.poll(&ctx);
        let Some(Dialog::Confirm {
            title, body, op, ..
        }) = app.dialogs.current()
        else {
            panic!("no confirmation: {:?}", app.dialogs.current());
        };
        assert_eq!(
            title,
            "Force push feature/dark-mode to origin/feature/dark-mode?"
        );
        assert!(
            body.contains("origin/feature/dark-mode, which your last fetch saw at 0707070"),
            "{body}"
        );
        let Op::ForcePush(expect) = op else {
            panic!("a force push naming its target: {op:?}");
        };
        assert_eq!(
            (&*expect.branch, &*expect.remote, &*expect.dest),
            ("feature/dark-mode", "origin", "feature/dark-mode")
        );
        assert_eq!(
            expect.seen,
            Some(canopy_core::Oid::from_bytes(&[7; 20]).expect("an oid")),
            "the tip the question saw travels with the confirmation"
        );
    }

    /// #172: amending the commit the upstream already has asks first; an unpushed one does not.
    #[test]
    fn amending_a_pushed_commit_asks_first() {
        let ctx = egui::Context::default();
        let branch = |ahead| canopy_core::BranchInfo {
            name: "main".into(),
            target: None,
            is_head: true,
            upstream: Some("origin/main".into()),
            ahead,
            behind: 0,
            worktree: None,
        };
        for (ahead, asks) in [(0, true), (1, false)] {
            let mut app = test_app();
            let mut tab = test_tab(canopy_core::RepoSnapshot {
                branches: vec![branch(ahead)],
                ..Default::default()
            });
            tab.amend = true;
            tab.commit_summary = "Reword".into();
            app.tabs.push(tab);
            app.apply(&ctx, vec![Action::Commit]);
            match app.dialogs.current() {
                Some(Dialog::Confirm {
                    title,
                    body,
                    op: Op::Commit { amend: true, .. },
                    ..
                }) => {
                    assert!(asks, "an unpushed commit is amended without a question");
                    assert_eq!(title, "Amend main, already on origin/main?");
                    assert!(body.contains("force push"), "{body}");
                }
                other => assert!(!asks, "no confirmation: {other:?}"),
            }
        }
    }

    #[test]
    fn the_force_delete_question_names_the_branch() {
        let ctx = egui::Context::default();
        let mut app = test_app();
        app.tabs
            .push(test_tab(canopy_core::RepoSnapshot::default()));
        app.tabs[0].force_delete_offer = Some("topic".into());
        app.poll(&ctx);
        let Some(Dialog::Confirm { title, .. }) = app.dialogs.current() else {
            panic!("no confirmation: {:?}", app.dialogs.current());
        };
        assert_eq!(title, "Force delete branch topic?");
    }

    /// A pull decision, or the offer to force-delete a branch, that comes back after the user
    /// moved to another tab is answered for the repository that asked, never the active one.
    #[test]
    fn a_late_question_is_answered_for_the_repository_that_asked() {
        use crate::settings::PullMode;
        let ctx = egui::Context::default();
        let mut app = test_app();
        let mut receivers = Vec::new();
        for name in ["asked", "active"] {
            let (worker, _, jobs) = crate::worker::Worker::detached();
            let mut tab = test_tab(canopy_core::RepoSnapshot::default());
            tab.worker = worker;
            tab.path = PathBuf::from(name);
            app.tabs.push(tab);
            receivers.push(jobs);
        }
        app.active = 1;
        app.tabs[0].pull_decision = Some(crate::worker::PullDecision {
            preview: canopy_core::PullPreview::default(),
            strategy: canopy_core::PullStrategy::FastForwardOnly,
            diverged: true,
            configured: false,
            moved: false,
        });
        app.tabs[0].force_delete_offer = Some("topic".into());
        app.poll(&ctx);
        let asked = PathBuf::from("asked");
        let mut answers = Vec::new();
        while let Some(d) = app.dialogs.current().cloned() {
            match d {
                Dialog::Diverged { repo, .. } => {
                    assert_eq!(repo, asked);
                    answers.push(Action::PullAs {
                        repo,
                        mode: PullMode::Merge,
                        remember: Remember::Repository,
                        seen: None,
                    });
                }
                Dialog::Confirm { repo, op, .. } => {
                    assert_eq!(repo, asked);
                    answers.push(Action::OpIn { repo, op });
                }
                other => panic!("unexpected {other:?}"),
            }
            app.dialogs.close();
        }
        assert_eq!(answers.len(), 2, "both questions were asked");
        app.apply(&ctx, answers);
        let sent: Vec<_> = receivers[0].try_iter().collect();
        assert!(
            sent.iter().any(|j| matches!(j, Job::Op(Op::Pull { .. }))),
            "{sent:?}"
        );
        assert!(
            sent.iter()
                .any(|j| matches!(j, Job::Op(Op::DeleteBranch { force: true, .. }))),
            "{sent:?}"
        );
        assert_eq!(
            receivers[1].try_iter().count(),
            0,
            "the active tab is untouched"
        );
        assert_eq!(app.settings.pull_mode_for(&asked), PullMode::Merge);
        assert_ne!(
            app.settings.pull_mode_for(std::path::Path::new("active")),
            PullMode::Merge
        );
    }

    #[test]
    fn start_bisect_stays_on_the_original_worktree_after_switch_or_close() {
        let ctx = egui::Context::default();
        let head = canopy_core::HeadInfo {
            branch: Some("main".into()),
            oid: Some(canopy_core::Oid::from_bytes(&[1; 20]).expect("oid")),
            detached: false,
        };
        let snap = canopy_core::RepoSnapshot {
            head: head.clone(),
            ..Default::default()
        };
        for close in [false, true] {
            let mut app = test_app();
            let mut receivers = Vec::new();
            for name in ["origin", "other"] {
                let (worker, _, jobs) = crate::worker::Worker::detached();
                let mut tab = test_tab(snap.clone());
                tab.worker = worker;
                tab.path = PathBuf::from(name);
                app.tabs.push(tab);
                receivers.push(jobs);
            }
            let origin = app.tabs[0].path.clone();
            let question = history::start_bisect(&origin, &head, None).expect("question");
            app.apply(&ctx, vec![Action::SwitchTab(1), question]);
            let Some(Dialog::Confirm { repo, op, .. }) = app.dialogs.current().cloned() else {
                panic!("confirm the named worktree");
            };
            assert_eq!(repo, origin);
            if close {
                app.apply(&ctx, vec![Action::CloseTab(0)]);
            }
            app.apply(&ctx, vec![Action::OpIn { repo, op }]);
            let started = |job: &Job| matches!(job, Job::Op(Op::StartBisect { .. }));
            assert_eq!(
                receivers[0].try_iter().filter(started).count(),
                usize::from(!close)
            );
            assert_eq!(receivers[1].try_iter().filter(started).count(), 0);
        }
    }

    /// A repository's diff options made every repository's default become the default, and the
    /// repository no longer keeps its own.
    #[test]
    fn diff_options_become_every_repositorys() {
        let ctx = egui::Context::default();
        let mut app = app_with_tab();
        let path = app.tabs[0].path.clone();
        let own = DiffPrefs {
            context: 9,
            ..DiffPrefs::default()
        };
        app.tabs[0].diff_prefs = own;
        app.apply(&ctx, vec![Action::DiffPrefsChanged]);
        assert_eq!(app.settings.repo_diff.get(&path), Some(&own));
        app.apply(&ctx, vec![Action::DiffPrefsForEveryRepository]);
        assert_eq!(app.settings.diff, own);
        assert!(app.settings.repo_diff.is_empty());
        assert_eq!(app.tabs[0].diff_prefs, own);
    }

    /// A repository's own diff options reach its tab; clearing them returns it to the default.
    #[test]
    fn a_repository_diff_choice_reaches_its_tab_and_resets() {
        let ctx = egui::Context::default();
        let mut app = app_with_tab();
        let path = app.tabs[0].path.clone();
        let own = DiffPrefs {
            context: 10,
            ..DiffPrefs::default()
        };
        app.apply(
            &ctx,
            vec![Action::SetRepoDiff {
                path: path.clone(),
                prefs: Some(own),
            }],
        );
        assert_eq!(app.tabs[0].diff_prefs, own);
        assert_eq!(app.settings.repo_diff.get(&path), Some(&own));
        app.apply(&ctx, vec![Action::ResetRepoSettings]);
        assert!(app.settings.repo_diff.is_empty() && app.settings.repos.is_empty());
        assert_eq!(app.tabs[0].diff_prefs, app.settings.diff);
    }

    /// "Repository settings" on a tab switches to that tab and opens This repository.
    #[test]
    fn repository_settings_open_on_their_tab() {
        let ctx = egui::Context::default();
        let mut app = app_with_tab();
        let mut other = test_tab(canopy_core::RepoSnapshot::default());
        other.path = PathBuf::from("other");
        app.tabs.push(other);
        app.apply(
            &ctx,
            vec![Action::RepositorySettings(PathBuf::from("other"))],
        );
        assert_eq!(app.active, 1);
        assert!(format!("{:?}", app.settings_screen).contains("Repository"));
        // A repository with no tab opens nothing.
        app.settings_screen = None;
        app.apply(
            &ctx,
            vec![Action::RepositorySettings(PathBuf::from("gone"))],
        );
        assert!(app.settings_screen.is_none());
    }

    /// The palette's Appearance entries change the setting as Settings → Appearance does.
    #[test]
    fn appearance_choices_from_the_palette_change_the_settings() {
        let ctx = egui::Context::default();
        let mut app = test_app();
        app.apply(
            &ctx,
            vec![
                Action::SetAppearance(AppearanceChoice::Style(Style::Deeper)),
                Action::SetAppearance(AppearanceChoice::Density(Density::Dense)),
                Action::SetAppearance(AppearanceChoice::Motion(MotionPref::Reduced)),
            ],
        );
        assert_eq!(
            (
                app.settings.style,
                app.settings.density,
                app.settings.motion
            ),
            (Style::Deeper, Density::Dense, MotionPref::Reduced)
        );
    }

    /// High contrast from the palette or the theme menu turns the switch on and the look follows
    /// on the same frame; turning it off restores the theme's own colours.
    #[test]
    fn high_contrast_from_the_palette_changes_the_look() {
        let ctx = egui::Context::default();
        let mut app = test_app();
        app.apply(
            &ctx,
            vec![Action::SetAppearance(AppearanceChoice::HighContrast(
                settings::ContrastPref::On,
            ))],
        );
        assert_eq!(app.settings.contrast, settings::ContrastPref::On);
        assert!(theme::high_contrast());
        assert!(palette(&ctx).strict);
        app.apply(
            &ctx,
            vec![Action::SetAppearance(AppearanceChoice::HighContrast(
                settings::ContrastPref::Off,
            ))],
        );
        assert!(!theme::high_contrast());
        assert!(!palette(&ctx).strict);
    }

    /// Match system from the palette or the theme menu shows the theme the system asks for on
    /// the same frame; picking a theme by name turns it off, so the pick stays.
    #[test]
    fn match_system_follows_the_system_until_a_theme_is_picked() {
        let ctx = egui::Context::default();
        let mut app = test_app();
        app.system = SystemMode::Fixed(Some(false));
        app.apply(
            &ctx,
            vec![Action::SetAppearance(AppearanceChoice::MatchSystem(true))],
        );
        assert!(app.settings.match_system);
        assert_eq!(app.settings.theme, ThemeId::Daylight);
        assert_eq!(theme::active(), ThemeId::Daylight);

        app.system = SystemMode::Fixed(Some(true));
        app.apply_look(&ctx);
        assert_eq!(theme::active(), ThemeId::Midnight);

        app.apply(&ctx, vec![Action::SetTheme(ThemeId::Daylight)]);
        assert!(!app.settings.match_system);
        app.apply_look(&ctx);
        assert_eq!(theme::active(), ThemeId::Daylight);
    }

    /// In the running app a picked theme waits for the picture of the old one, and never for long.
    #[test]
    fn a_picked_theme_fades_in_and_is_not_held_back_for_long() {
        let ctx = egui::Context::default();
        let mut app = test_app();
        app.settings.theme = ThemeId::Midnight;
        app.apply_look(&ctx);
        crate::ui::motion::set_reduced(false);
        app.crossfade = Some(crate::ui::kit::crossfade::Crossfade::default());
        app.settings.theme = ThemeId::Daylight;
        let mut frame = |time| {
            let input = egui::RawInput {
                time: Some(time),
                ..Default::default()
            };
            let mut out = ctx.run_ui(input, |ui| app.apply_look(ui.ctx()));
            out.textures_delta.clear();
            theme::active()
        };
        assert_eq!(frame(1.0), ThemeId::Midnight, "pictured first");
        assert_eq!(frame(1.2), ThemeId::Daylight, "no picture came");
        assert_eq!(frame(1.3), ThemeId::Daylight);
    }

    /// macOS and Windows say through the toolkit when the system's mode changes: the theme follows
    /// on that frame, with the window unfocused throughout.
    #[test]
    fn match_system_follows_a_reported_change_without_focus() {
        let ctx = egui::Context::default();
        let mut app = test_app();
        app.system = SystemMode::Live;
        app.settings.match_system = true;
        // Already following: the test starts no helper program.
        app.following_system = true;
        let mut frame = |system| {
            let input = egui::RawInput {
                system_theme: Some(system),
                focused: false,
                ..Default::default()
            };
            let mut out = ctx.run_ui(input, |ui| app.apply_look(ui.ctx()));
            out.textures_delta.clear();
            theme::active()
        };
        assert_eq!(frame(egui::Theme::Light), ThemeId::Daylight);
        assert_eq!(frame(egui::Theme::Dark), ThemeId::Midnight);
        assert_eq!(frame(egui::Theme::Light), ThemeId::Daylight);
    }

    /// The window's frame has the theme's mode, except on macOS while the system is followed:
    /// a window with a mode of its own is not told when the system's changes.
    #[test]
    fn a_followed_macos_window_keeps_the_system_mode() {
        use egui::SystemTheme::{Dark, Light, SystemDefault};
        assert_eq!(window_theme(true, true, true), SystemDefault);
        assert_eq!(window_theme(false, true, true), SystemDefault);
        assert_eq!(window_theme(true, false, true), Dark);
        assert_eq!(window_theme(true, true, false), Dark);
        assert_eq!(window_theme(false, true, false), Light);
        // What egui heard before is good at launch, and old once the window had its own mode.
        assert!(!misses_changes(None, true));
        assert!(misses_changes(Some(Dark), true) && misses_changes(Some(Light), true));
        assert!(!misses_changes(Some(SystemDefault), true));
        assert!(!misses_changes(Some(Dark), false));
    }

    /// macOS announced nothing while the window had a mode of its own. Turning Match system on
    /// then has to tell egui the system's mode, or the change back to the one it last heard of
    /// would look like none.
    #[test]
    fn turning_match_system_on_hears_a_change_the_window_missed() {
        /// `AppKit` and winit: the window's mode, and what egui was told last.
        struct Window {
            system: egui::Theme,
            own: Option<egui::Theme>,
            told: egui::Theme,
        }
        impl Window {
            fn shown(&self) -> egui::Theme {
                self.own.unwrap_or(self.system)
            }
            fn change(&mut self, change: impl FnOnce(&mut Self)) {
                let before = self.shown();
                change(self);
                if self.own.is_none() && self.shown() != before {
                    self.told = self.shown();
                }
            }
        }
        use egui::Theme::{Dark, Light};
        for (launched, now) in [(Light, Dark), (Dark, Light), (Light, Light), (Dark, Dark)] {
            let mut window = Window {
                system: launched,
                own: Some(Dark),
                told: launched,
            };
            window.change(|w| w.system = now);
            assert_eq!(
                window.told, launched,
                "a window of its own mode hears nothing"
            );
            for step in window_theme_steps(egui::SystemTheme::SystemDefault, Some(window.told)) {
                window.change(|w| {
                    w.own = match step {
                        egui::SystemTheme::Dark => Some(Dark),
                        egui::SystemTheme::Light => Some(Light),
                        egui::SystemTheme::SystemDefault => None,
                    };
                });
            }
            assert_eq!(window.told, now, "{launched:?}, then {now:?}");
        }
        assert_eq!(
            window_theme_steps(egui::SystemTheme::Dark, Some(Light)).collect::<Vec<_>>(),
            [egui::SystemTheme::Dark]
        );
    }

    /// With an update installed, looking for another says what is waiting instead of checking.
    #[test]
    fn checking_for_updates_after_an_install_opens_its_page() {
        let ctx = egui::Context::default();
        let mut app = test_app();
        app.updater.install = updater::InstallState::Done {
            build: 1001,
            installed: crate::selfupdate::Installed {
                exe: None,
                notes: Vec::new(),
            },
        };
        let checked = app.settings.last_update_check;
        app.apply(&ctx, vec![Action::CheckUpdates]);
        assert_eq!(app.settings.last_update_check, checked);
        assert!(
            app.settings_screen
                .is_some_and(|screen| screen.section == settings_screen::Section::Updates)
        );
    }

    #[test]
    fn insights_refresh_targets_its_repository_and_keeps_one_dialog() {
        let ctx = egui::Context::default();
        let mut app = app_with_tab();
        let mut other = test_tab(canopy_core::RepoSnapshot::default());
        other.path = PathBuf::from("other");
        let (worker, _, jobs) = crate::worker::Worker::detached();
        other.worker = worker;
        app.tabs.push(other);
        let action = Action::RepositoryInsights(PathBuf::from("other"));
        app.apply(&ctx, vec![action.clone()]);
        assert!(matches!(jobs.try_recv(), Ok(Job::Insights(_))));
        assert!(
            matches!(app.dialogs.current(), Some(Dialog::Insights { repo }) if repo == &PathBuf::from("other"))
        );
        app.apply(&ctx, vec![action]);
        assert!(matches!(jobs.try_recv(), Ok(Job::Insights(_))));
        app.dialogs.close();
        assert!(app.dialogs.current().is_none());
        assert_eq!(app.active, 0);
    }

    /// Undo asks first, in the repository it is about, and an offer for an operation that is no
    /// longer the last one asks nothing.
    #[test]
    fn undoing_asks_first_and_only_about_the_last_operation() {
        let ctx = egui::Context::default();
        let mut app = app_with_tab();
        let repo = app.tabs[0].path.clone();
        let undo = |id| {
            vec![Action::UndoLast {
                repo: repo.clone(),
                id,
            }]
        };
        app.apply(&ctx, undo(None));
        assert!(app.dialogs.current().is_none(), "nothing to undo");
        let op = Op::CreateBranch {
            name: "topic".into(),
            start: None,
            checkout: false,
        };
        let step = canopy_core::undo::UndoStep::DeleteBranch {
            name: "topic".into(),
            tip: canopy_core::Oid::ZERO_SHA1,
        };
        let last = crate::undo::Named::new(&op).finished(step);
        app.tabs[0].undo = Some(last.clone());
        app.apply(&ctx, undo(Some(last.id + 1)));
        assert!(app.dialogs.current().is_none(), "another operation");
        app.apply(&ctx, undo(Some(last.id)));
        assert!(
            matches!(app.dialogs.current(), Some(Dialog::Confirm { title, repo: at, op: Op::Undo(asked), .. })
                if title == "Undo new branch topic?" && *at == repo && **asked == last)
        );
        assert!(
            app.palette_entries()
                .iter()
                .any(|(entry, _)| entry.label == "Undo last operation: new branch topic…")
        );
    }

    #[test]
    fn the_reflog_is_read_off_the_ui_thread_and_opens_one_dialog() {
        let ctx = egui::Context::default();
        let mut app = app_with_tab();
        let (worker, _, jobs) = crate::worker::Worker::detached();
        app.tabs[0].worker = worker;
        app.apply(&ctx, vec![Action::Reflog(None)]);
        assert!(matches!(
            jobs.try_recv(),
            Ok(Job::Reflog { branch: None, .. })
        ));
        app.apply(&ctx, vec![Action::Reflog(Some("topic".into()))]);
        assert!(matches!(
            jobs.try_recv(),
            Ok(Job::Reflog { branch: Some(name), .. }) if name == "topic"
        ));
        assert!(
            matches!(app.dialogs.current(), Some(Dialog::Reflog(form)) if form.branch.as_deref() == Some("topic") && form.repo == app.tabs[0].path)
        );
        app.dialogs.close();
        assert!(app.dialogs.current().is_none(), "one dialog");
    }

    #[test]
    fn file_history_reads_off_the_ui_thread_and_opens_its_dialog() {
        let ctx = egui::Context::default();
        let mut app = app_with_tab();
        let (worker, _, jobs) = crate::worker::Worker::detached();
        app.tabs[0].worker = worker;
        app.apply(
            &ctx,
            vec![Action::FileHistory {
                from: None,
                path: "a.txt".into(),
            }],
        );
        assert!(matches!(
            jobs.try_recv(),
            Ok(Job::FileHistory { from: None, path, .. }) if path == "a.txt"
        ));
        assert!(
            matches!(app.dialogs.current(), Some(Dialog::FileHistory { repo, path, from: None }) if path == "a.txt" && repo == &app.tabs[0].path)
        );
    }

    /// Skipping a build only stops the offers for it: "Stop skipping" brings the offer back without
    /// another check, and Settings never calls Canopy up to date meanwhile.
    #[test]
    fn a_skipped_build_stays_known_and_is_offered_again_when_no_longer_skipped() {
        use crate::updater::UpdateState;
        let manifest = canopy_hosting::updates::UpdateManifest::parse(br#"{"version":"900"}"#)
            .expect("manifest");
        let available = UpdateState::Available(Box::new(updater::Available {
            build: 900,
            manifest,
        }));
        let mut app = test_app();
        app.updater.state = available.clone();
        app.apply(
            &egui::Context::default(),
            vec![Action::SkipVersion("900".into())],
        );
        assert_eq!(app.settings.skipped_version.as_deref(), Some("900"));
        assert_eq!(app.updater.state, available);
        assert_eq!(app.updater.offered(Some("900")), &UpdateState::UpToDate);
        assert_eq!(app.updater.offered(None), &available);
    }
}
