//! The command palette's entries.

use super::*;
use crate::action::AppearanceChoice;
use crate::tab::RepoTrust;
use crate::ui::motion::MotionPref;
use crate::ui::theme::{Density, Style};
use crate::ui::widgets::{forge_icon, head_name};

impl CanopyApp {
    /// Sets an Appearance option the way Settings → Appearance does: the setting changes and the
    /// look follows on this frame (and is saved with the settings). Choosing "Match system" asks
    /// the system again, as its answer may have changed.
    pub(super) fn set_appearance(&mut self, ctx: &egui::Context, choice: AppearanceChoice) {
        let s = &mut self.settings;
        match choice {
            AppearanceChoice::Style(v) => s.style = v,
            AppearanceChoice::Density(v) => s.density = v,
            AppearanceChoice::Translucent(on) => s.translucent = on,
            AppearanceChoice::HighContrast(pref) => {
                s.contrast = pref;
                self.refresh_system_contrast(ctx);
            }
            AppearanceChoice::MatchSystem(on) => s.match_system = on,
            AppearanceChoice::Motion(v) => {
                s.motion = v;
                if v == MotionPref::System {
                    crate::ui::motion::query_system(ctx);
                }
            }
        }
        self.apply_look(ctx);
    }

    /// The palette's Appearance entries: Style, Density, Translucent surfaces, High contrast, Match
    /// system and Motion (spec 6.2). Turning translucency on is offered only where it can work.
    fn appearance_entries(&self) -> Vec<(Entry, Action)> {
        let e = |icon: &'static str, label: String, choice: AppearanceChoice| {
            (
                Entry {
                    icon,
                    label,
                    detail: "Appearance".to_owned(),
                    shortcut: String::new(),
                    command: None,
                },
                Action::SetAppearance(choice),
            )
        };
        let mut v = Vec::new();
        for style in Style::ALL {
            v.push(e(
                icon::STACK,
                format!("Style: {}", style.label()),
                AppearanceChoice::Style(style),
            ));
        }
        for density in Density::ALL {
            v.push(e(
                icon::ROWS,
                format!("Density: {}", density.label()),
                AppearanceChoice::Density(density),
            ));
        }
        let blocked = theme::glass_blocked(
            self.settings.theme,
            crate::ui::kit::glass::available(),
            crate::ui::kit::glass::reduced_transparency(),
        );
        for on in [true, false] {
            if on && blocked.is_some() {
                continue;
            }
            v.push(e(
                icon::DROP_HALF,
                format!("Translucent surfaces: {}", if on { "On" } else { "Off" }),
                AppearanceChoice::Translucent(on),
            ));
        }
        for pref in settings::ContrastPref::ALL {
            v.push(e(
                icon::CIRCLE_HALF,
                format!("High contrast: {}", pref.label()),
                AppearanceChoice::HighContrast(pref),
            ));
        }
        for on in [true, false] {
            v.push(e(
                icon::MONITOR,
                format!("Match system: {}", if on { "On" } else { "Off" }),
                AppearanceChoice::MatchSystem(on),
            ));
        }
        for motion in MotionPref::ALL {
            v.push(e(
                icon::WAVE_SINE,
                format!("Motion: {}", motion.label()),
                AppearanceChoice::Motion(motion),
            ));
        }
        v
    }
    /// A digest of what [`Self::palette_entries`] depends on that can change while the palette
    /// is open (it is rebuilt on every opening anyway).
    pub(super) fn palette_inputs(&self) -> u64 {
        use std::hash::{Hash, Hasher};
        let mut h = std::collections::hash_map::DefaultHasher::new();
        (self.active, self.tabs.len()).hash(&mut h);
        for t in &self.tabs {
            (&t.name, t.generation).hash(&mut h);
        }
        self.tabs
            .get(self.active)
            .and_then(crate::views::diff::FocusChangedLine::input)
            .hash(&mut h);
        self.settings.recent.hash(&mut h);
        h.finish()
    }

    /// What `command` does now: the action its palette entry runs, so a key and the palette never
    /// differ. `None` while the palette does not offer it.
    pub(super) fn listed_action(&self, command: Command) -> Option<Action> {
        self.palette_entries()
            .into_iter()
            .find(|(entry, _)| entry.command == Some(command))
            .map(|(_, action)| action)
    }

    pub(super) fn palette_entries(&self) -> Vec<(Entry, Action)> {
        use Command as C;

        let e = |icon: &'static str, label: &str, detail: &str, command: Option<Command>| Entry {
            icon,
            label: label.to_owned(),
            detail: detail.to_owned(),
            shortcut: command.map(keymap::hint).unwrap_or_default(),
            command,
        };
        let mut v = vec![
            (
                e(
                    icon::FOLDER_OPEN,
                    "Open repository…",
                    "Repository",
                    Some(C::Open),
                ),
                Action::OpenDialog(Dialog::open()),
            ),
            (
                e(
                    icon::CLOUD_ARROW_DOWN,
                    "Clone repository…",
                    "Repository",
                    Some(C::Clone),
                ),
                Action::OpenDialog(Dialog::clone_default(&self.settings)),
            ),
            (
                e(icon::PLANT, "New repository…", "Repository", Some(C::Init)),
                Action::OpenDialog(Dialog::new_repository(String::new())),
            ),
            (
                e(
                    icon::PLUS,
                    "Create repository on GitHub or GitLab…",
                    "Repository",
                    Some(C::CreateHosted),
                ),
                Action::CreateRepository { publish: false },
            ),
            (
                e(
                    icon::PALETTE,
                    "Next theme",
                    "Appearance",
                    Some(C::NextTheme),
                ),
                Action::NextTheme,
            ),
            (
                e(icon::GEAR_SIX, "Settings", "Canopy", Some(C::Settings)),
                Action::Settings,
            ),
            (
                e(
                    icon::KEYBOARD,
                    "Keyboard shortcuts",
                    "Help",
                    Some(C::Cheatsheet),
                ),
                Action::Cheatsheet,
            ),
            (
                e(
                    icon::ARROW_CIRCLE_UP,
                    "Check for updates",
                    "Canopy",
                    Some(C::CheckUpdates),
                ),
                Action::CheckUpdates,
            ),
            (
                e(
                    icon::SPARKLE,
                    "What's new in Canopy",
                    "Help",
                    Some(C::WhatsNew),
                ),
                Action::WhatsNew,
            ),
            (
                e(icon::INFO, "About Canopy", "Help", Some(C::About)),
                Action::OpenDialog(Dialog::About),
            ),
            (
                e(
                    icon::FILE_TEXT,
                    "Open log folder",
                    "Help",
                    Some(C::OpenLogs),
                ),
                Action::OpenLogs,
            ),
            (
                e(icon::SIGN_OUT, "Quit Canopy", "Canopy", Some(C::Quit)),
                Action::Quit,
            ),
            (
                e(
                    icon::MAGNIFYING_GLASS_PLUS,
                    "Zoom in",
                    "Appearance",
                    Some(C::ZoomIn),
                ),
                Action::Command(C::ZoomIn),
            ),
            (
                e(
                    icon::MAGNIFYING_GLASS_MINUS,
                    "Zoom out",
                    "Appearance",
                    Some(C::ZoomOut),
                ),
                Action::Command(C::ZoomOut),
            ),
            (
                e(
                    icon::MAGNIFYING_GLASS,
                    "Reset zoom",
                    "Appearance",
                    Some(C::ZoomReset),
                ),
                Action::Command(C::ZoomReset),
            ),
        ];
        for t in ThemeId::ALL {
            v.push((
                e(
                    icon::PALETTE,
                    &format!("Theme: {}", t.name()),
                    "Appearance",
                    None,
                ),
                Action::SetTheme(t),
            ));
        }
        v.extend(self.appearance_entries());
        let app_entries = v;
        let mut v = Vec::new();
        if let Some(tab) = self.tabs.get(self.active) {
            v.push((
                e(
                    icon::CHART_BAR,
                    "Repository insights",
                    "Repository",
                    Some(C::Insights),
                ),
                Action::RepositoryInsights(tab.path.clone()),
            ));
            if let Some(last) = &tab.undo {
                v.push((
                    e(
                        icon::ARROW_COUNTER_CLOCKWISE,
                        &format!("Undo last operation: {}…", last.what),
                        "Repository",
                        Some(C::UndoLast),
                    ),
                    Action::UndoLast {
                        repo: tab.path.clone(),
                        id: Some(last.id),
                    },
                ));
            }
            if let Some((oid, head)) = tab.selected_commit.zip(tab.snap.as_ref().map(|s| &s.head))
                && head.oid != Some(oid)
                && dialogs::ReviewRangeForm::unavailable(tab).is_none()
            {
                v.push((
                    e(
                        icon::LIST_CHECKS,
                        &format!("Edit commits after {}…", canopy_core::short_id(oid)),
                        "Repository",
                        Some(C::EditCommits),
                    ),
                    Action::ReviewCommitRange {
                        repo: tab.path.clone(),
                        worker: tab.worker.identity(),
                        head: head.clone(),
                        base: canopy_core::RangeStart::After(oid),
                        onto: None,
                    },
                ));
            }
            v.extend(Self::commit_entries(tab, &e));
            v.push((
                e(
                    icon::CLOCK_COUNTER_CLOCKWISE,
                    "Reflog…",
                    "Repository",
                    Some(C::Reflog),
                ),
                Action::Reflog(None),
            ));
            if let Some(action) = tab.file.as_ref().and_then(file_history_action)
                && let Action::FileHistory { path, .. } = &action
            {
                let label = format!("File history: {path}…");
                v.push((
                    e(
                        icon::CLOCK_COUNTER_CLOCKWISE,
                        &label,
                        "Repository",
                        Some(C::FileHistory),
                    ),
                    action,
                ));
            }
            if tab.lfs.in_use() {
                // Offered only where the repository stores files with Git LFS; they say why when
                // git-lfs is missing instead of failing.
                let lfs_entry = |icon: &'static str, label: &str, command: Command| {
                    e(icon, label, "Git LFS", Some(command))
                };
                // Without git-lfs the dialog opens instead and says what to install.
                let lfs_op = |op: Op| {
                    if tab.lfs.unavailable().is_some() {
                        Action::Lfs(dialogs::LfsPage::Files)
                    } else {
                        Action::Op(op)
                    }
                };
                v.extend([
                    (
                        lfs_entry(icon::DOWNLOAD_SIMPLE, "Download LFS files", C::LfsDownload),
                        lfs_op(Op::LfsPull),
                    ),
                    (
                        lfs_entry(
                            icon::CLOUD_ARROW_DOWN,
                            "Fetch LFS objects only",
                            C::LfsFetch,
                        ),
                        lfs_op(Op::LfsFetch),
                    ),
                    (
                        lfs_entry(
                            icon::HARD_DRIVES,
                            "LFS files and tracked patterns…",
                            C::LfsFiles,
                        ),
                        Action::Lfs(dialogs::LfsPage::Patterns),
                    ),
                    (
                        lfs_entry(icon::LOCK_SIMPLE, "LFS locks…", C::LfsLocks),
                        Action::Lfs(dialogs::LfsPage::Locks),
                    ),
                ]);
            }
            if tab.view != View::Requests
                && tab
                    .file
                    .as_ref()
                    .is_some_and(crate::tab::FileSelection::can_blame)
            {
                v.push((
                    e(
                        icon::USER_LIST,
                        "Blame selected file",
                        "File",
                        Some(C::Blame),
                    ),
                    Action::BlameFile,
                ));
            }
            if let Some(s) = tab.snap.as_ref() {
                v.push((
                    e(
                        icon::GIT_MERGE,
                        "Clean up merged branches…",
                        "Branch",
                        Some(C::CleanMerged),
                    ),
                    Action::CleanMerged,
                ));
                // Removing a linked working folder: each one that is here, not open in this tab
                // and not locked, and forgetting the ones that are gone.
                // The parent folder too, so two folders of one name can be told apart.
                let folder_of = |path: &std::path::Path| match (
                    path.parent().and_then(std::path::Path::file_name),
                    path.file_name(),
                ) {
                    (Some(parent), Some(name)) => {
                        format!("{}/{}", parent.to_string_lossy(), name.to_string_lossy())
                    }
                    _ => path.display().to_string(),
                };
                for w in s.worktrees.iter().filter(|w| {
                    !w.main
                        && !w.current
                        && w.locked.is_none()
                        && w.state == canopy_core::WorktreeState::Ready
                }) {
                    v.push((
                        e(
                            icon::TRASH,
                            &format!("Remove worktree {}…", folder_of(&w.path)),
                            "Worktree",
                            None,
                        ),
                        Action::RemoveWorktree(w.path.clone()),
                    ));
                }
                if s.worktrees
                    .iter()
                    .any(|w| w.state == canopy_core::WorktreeState::Missing && w.locked.is_none())
                {
                    v.push((
                        e(
                            icon::TRASH,
                            "Forget missing worktrees…",
                            "Worktree",
                            Some(C::ForgetWorktrees),
                        ),
                        Action::ForgetWorktrees,
                    ));
                }
                if let Some(base) = &s.workflow.head_base {
                    v.push((
                        e(
                            icon::ARROW_FAT_LINES_DOWN,
                            &format!("Update {} from {base}…", head_name(&s.head)),
                            "Branch",
                            Some(C::UpdateFromBase),
                        ),
                        Action::UpdateFromBase,
                    ));
                }
                match &s.workflow.flow {
                    None => v.push((
                        e(
                            icon::TREE_STRUCTURE,
                            "Set up git-flow…",
                            "Branch",
                            Some(C::FlowInit),
                        ),
                        Action::FlowInit,
                    )),
                    Some(flow) => {
                        v.push((
                            e(
                                icon::TREE_STRUCTURE,
                                "Start a git-flow branch…",
                                "Branch",
                                Some(C::FlowStart),
                            ),
                            Action::FlowStart(None),
                        ));
                        if s.branches.iter().any(|b| flow.classify(&b.name).is_some()) {
                            v.push((
                                e(
                                    icon::FLAG_CHECKERED,
                                    "Finish a git-flow branch…",
                                    "Branch",
                                    Some(C::FlowFinish),
                                ),
                                Action::FlowFinish(None),
                            ));
                        }
                    }
                }
            }
            let local_only = tab.is_local_only();
            match tab.view {
                View::Changes => {
                    v.push((
                        e(
                            icon::PENCIL_SIMPLE_LINE,
                            "Write commit message",
                            "Changes",
                            Some(C::FocusCommit),
                        ),
                        Action::Command(C::FocusCommit),
                    ));
                    if let Some(target) = crate::views::diff::FocusChangedLine::for_tab(tab) {
                        v.push((
                            e(
                                icon::CROSSHAIR,
                                "Focus first changed line",
                                "Changes",
                                Some(C::FocusChangedLine),
                            ),
                            Action::FocusChangedLine(target),
                        ));
                    }
                    if let Some(selected) = tab.file.as_ref().filter(|file| !file.conflicted) {
                        let stage = match selected.source {
                            canopy_core::DiffSource::Unstaged => Some((
                                icon::PLUS,
                                if tab.stage_targets().len() > 1 {
                                    "Stage the selected files"
                                } else {
                                    "Stage the selected file"
                                },
                            )),
                            canopy_core::DiffSource::Staged => {
                                Some((icon::MINUS, "Unstage the selected file"))
                            }
                            canopy_core::DiffSource::Commit(_) => None,
                        };
                        if let Some((glyph, label)) = stage {
                            v.push((
                                e(glyph, label, "Changes", Some(C::ToggleStage)),
                                Action::Command(C::ToggleStage),
                            ));
                        }
                    }
                    v.extend(self.file_entries(tab, &e));
                }
                View::History => v.extend([
                    (
                        e(
                            icon::FUNNEL_SIMPLE,
                            "Search history",
                            "History",
                            Some(C::Filter),
                        ),
                        Action::Command(C::Filter),
                    ),
                    (
                        e(
                            icon::FILE_MAGNIFYING_GLASS,
                            "Search history for changed text…",
                            "History",
                            Some(C::SearchChanges),
                        ),
                        Action::Command(C::SearchChanges),
                    ),
                ]),
                View::Requests => {
                    let request = tab
                        .forge()
                        .map_or("request", |(_, forge)| forge.kind.request_noun());
                    v.push((
                        e(
                            icon::CHECK,
                            &format!("Approve the selected {request}"),
                            "Requests",
                            Some(C::ApproveRequest),
                        ),
                        Action::Command(C::ApproveRequest),
                    ));
                    v.push((
                        e(
                            icon::GIT_MERGE,
                            &format!("Merge the selected {request}…"),
                            "Requests",
                            Some(C::MergeRequest),
                        ),
                        Action::Command(C::MergeRequest),
                    ));
                    v.push((
                        e(
                            icon::FUNNEL_SIMPLE,
                            &format!("Filter {request}s"),
                            "Requests",
                            Some(C::Filter),
                        ),
                        Action::Command(C::Filter),
                    ));
                }
            }
            v.extend([
                (
                    e(icon::GRAPH, "Show history", "View", Some(C::History)),
                    Action::SetView(View::History),
                ),
                (
                    e(
                        icon::PENCIL_SIMPLE_LINE,
                        "Show changes",
                        "View",
                        Some(C::Changes),
                    ),
                    Action::SetView(View::Changes),
                ),
                (
                    e(
                        icon::ARROWS_CLOCKWISE,
                        "Refresh",
                        "Repository",
                        Some(C::Refresh),
                    ),
                    Action::Refresh,
                ),
                (
                    e(
                        icon::GIT_BRANCH,
                        "New branch…",
                        "Branch",
                        Some(C::NewBranch),
                    ),
                    Action::OpenDialog(Dialog::new_branch_at(Start::Head)),
                ),
                (
                    e(
                        icon::FOLDERS,
                        "New worktree…",
                        "Branch",
                        Some(C::NewWorktree),
                    ),
                    Action::OpenDialog(Dialog::new_worktree()),
                ),
                (
                    e(icon::GIT_MERGE, "Merge…", "Branch", Some(C::MergeDialog)),
                    Action::OpenDialog(Dialog::Merge {
                        repo: tab.path.clone(),
                        target: String::new(),
                        rebase: false,
                        mode: canopy_core::MergeMode::Default,
                    }),
                ),
                (
                    e(
                        icon::GIT_PULL_REQUEST,
                        "Rebase…",
                        "Branch",
                        Some(C::RebaseDialog),
                    ),
                    Action::OpenDialog(Dialog::Merge {
                        repo: tab.path.clone(),
                        target: String::new(),
                        rebase: true,
                        mode: canopy_core::MergeMode::Default,
                    }),
                ),
                (
                    e(icon::ARCHIVE, "Stash changes…", "Stash", Some(C::Stash)),
                    // Refused with the reason while a file is conflicted.
                    Action::Command(C::Stash),
                ),
                (
                    e(
                        icon::TRAY_ARROW_UP,
                        "Pop latest stash",
                        "Stash",
                        Some(C::PopStash),
                    ),
                    // Resolved when it runs, by the latest stash's commit.
                    Action::Command(C::PopStash),
                ),
                (
                    e(
                        icon::PLUS,
                        "Stage all changes",
                        "Changes",
                        Some(C::StageAll),
                    ),
                    Action::Op(Op::StageAll),
                ),
                (
                    e(
                        icon::MINUS,
                        "Unstage all changes",
                        "Changes",
                        Some(C::UnstageAll),
                    ),
                    changes::unstage_all(tab),
                ),
                (
                    e(icon::CLOUD, "Add remote…", "Remote", Some(C::AddRemote)),
                    Action::AddRemoteDialog,
                ),
                (
                    e(
                        icon::TRASH,
                        "Clean up old branches and worktrees…",
                        "Repository",
                        Some(C::CleanStale),
                    ),
                    Action::CleanStale,
                ),
                (
                    e(
                        icon::FILE_ARROW_DOWN,
                        "Apply patch…",
                        "Repository",
                        Some(C::ApplyPatch),
                    ),
                    Action::OpenDialog(Dialog::ApplyPatches { path: "~/".into() }),
                ),
                (
                    e(
                        icon::PACKAGE,
                        "Add submodule…",
                        "Repository",
                        Some(C::AddSubmodule),
                    ),
                    Action::OpenDialog(Dialog::AddSubmodule {
                        url: String::new(),
                        path: String::new(),
                        branch: String::new(),
                    }),
                ),
                (
                    e(
                        icon::EYE_SLASH,
                        "Ignore rules…",
                        "Changes",
                        Some(C::IgnoreRules),
                    ),
                    Action::OpenDialog(Dialog::Ignore(Box::new(dialogs::IgnoreForm::new(
                        tab.path.clone(),
                        None,
                    )))),
                ),
                (
                    e(
                        icon::SLIDERS_HORIZONTAL,
                        "Repository settings…",
                        "Repository",
                        Some(C::RepositorySettings),
                    ),
                    Action::RepositorySettings(tab.path.clone()),
                ),
                (
                    e(
                        icon::TERMINAL_WINDOW,
                        "Open terminal here",
                        "Repository",
                        Some(C::OpenTerminal),
                    ),
                    Action::OpenTerminal(tab.path.clone()),
                ),
                (
                    e(
                        icon::FOLDER_OPEN,
                        "Show in file manager",
                        "Repository",
                        Some(C::OpenFolder),
                    ),
                    Action::OpenPath(tab.path.clone()),
                ),
                (
                    e(icon::X, "Close repository", "Repository", Some(C::CloseTab)),
                    Action::CloseTab(self.active),
                ),
                (
                    e(
                        icon::COLUMNS,
                        if tab.shows_split_diff() {
                            "Show diffs in one column"
                        } else {
                            "Show diffs side by side"
                        },
                        "View",
                        Some(C::SplitDiff),
                    ),
                    Action::SetSplitDiff(!tab.shows_split_diff()),
                ),
            ]);
            if self.tabs.len() > 1 {
                v.extend([
                    (
                        e(icon::ARROW_RIGHT, "Next tab", "Tab", Some(C::NextTab)),
                        Action::Command(C::NextTab),
                    ),
                    (
                        e(icon::ARROW_LEFT, "Previous tab", "Tab", Some(C::PrevTab)),
                        Action::Command(C::PrevTab),
                    ),
                ]);
            }
            if let Some(name) = tab.snap.as_ref().and_then(|s| s.head.branch.as_ref()) {
                let upstream = tab
                    .snap
                    .as_ref()
                    .and_then(|s| s.current_branch())
                    .and_then(|b| b.upstream.clone());
                v.push((
                    e(
                        icon::PENCIL_SIMPLE,
                        &format!("Rename {name}…"),
                        "Branch",
                        Some(C::RenameBranch),
                    ),
                    Action::OpenDialog(Dialog::Rename {
                        old: name.clone(),
                        new: name.clone(),
                        upstream,
                    }),
                ));
            }
            if local_only {
                v.push((
                    e(
                        icon::CLOUD_ARROW_UP,
                        "Publish repository…",
                        "Remote",
                        Some(C::Publish),
                    ),
                    Action::Publish,
                ));
            } else {
                v.extend([
                    (
                        e(
                            icon::ARROWS_CLOCKWISE,
                            "Fetch all remotes",
                            "Remote",
                            Some(C::Fetch),
                        ),
                        Action::Fetch,
                    ),
                    (
                        e(icon::ARROW_FAT_LINE_DOWN, "Pull", "Remote", Some(C::Pull)),
                        Action::Pull,
                    ),
                    (
                        e(icon::ARROW_FAT_LINE_UP, "Push", "Remote", Some(C::Push)),
                        Action::Push,
                    ),
                    (
                        e(
                            icon::WARNING,
                            "Force push (with lease)…",
                            "Remote",
                            Some(C::ForcePush),
                        ),
                        Action::ForcePush,
                    ),
                ]);
            }
            if tab.snap.is_some() && tab.hosting_remote_unavailable() {
                v.push((
                    e(
                        icon::GIT_PULL_REQUEST,
                        "Show requests",
                        "View",
                        Some(C::Requests),
                    ),
                    Action::SetView(View::Requests),
                ));
            }
            if let Some((_, forge)) = tab.forge() {
                let kind = forge.kind;
                v.push((
                    e(
                        forge_icon(kind),
                        &format!("Open repository on {}", kind.name()),
                        "Remote",
                        Some(C::OpenRepositoryOnForge),
                    ),
                    Action::OpenUrl(forge.web_url()),
                ));
                v.push((
                    e(
                        icon::GIT_PULL_REQUEST,
                        &format!("Show {}s", kind.request_noun()),
                        "View",
                        Some(C::Requests),
                    ),
                    Action::SetView(View::Requests),
                ));
                if let Some(b) = tab.snap.as_ref().and_then(|s| s.current_branch())
                    && b.upstream.is_some()
                {
                    v.push((
                        e(
                            icon::GIT_PULL_REQUEST,
                            &format!("Create {} for {}…", kind.request_noun(), b.name),
                            "Remote",
                            Some(C::CreateRequest),
                        ),
                        Action::CreateRequest {
                            source: b.name.clone(),
                        },
                    ));
                }
            }
            if let Some(s) = &tab.snap {
                if tab.trust == RepoTrust::Trusted
                    && tab.running.is_none()
                    && s.state == canopy_core::RepoState::Clean
                    && let Some(start) = history::start_bisect(&tab.path, &s.head, None)
                {
                    v.push((
                        e(
                            icon::GIT_BRANCH,
                            "Start bisect: the current commit is broken…",
                            "Repository",
                            Some(Command::BisectStart),
                        ),
                        start,
                    ));
                }
                if let Some(reset) = tab.bisect_reset_action() {
                    v.push((
                        e(
                            icon::ARROW_COUNTER_CLOCKWISE,
                            crate::views::state_banner::RESET_BISECT,
                            "Repository",
                            Some(Command::BisectReset),
                        ),
                        reset,
                    ));
                }
                if let Some(target) = tab.bisect_mark_target() {
                    for (mark, label, _) in crate::views::state_banner::BISECT_MARKS {
                        v.push((
                            e(
                                icon::GIT_BRANCH,
                                &format!("Bisect: {label}"),
                                "Repository",
                                Some(crate::views::state_banner::bisect_mark_command(mark)),
                            ),
                            crate::views::state_banner::mark_bisect(&tab.path, target, mark),
                        ));
                    }
                }
                if s.state == canopy_core::RepoState::Merge {
                    // As the composer's button, with the message written there.
                    if tab.can_commit() {
                        v.push((
                            e(icon::CHECK, "Commit merge", "Repository", Some(C::Commit)),
                            Action::Commit,
                        ));
                    }
                } else if let Some(op) = s.state.command().map(|_| s.state) {
                    v.push((
                        e(
                            icon::PLAY,
                            &format!("Continue {}", op.label().to_lowercase()),
                            "Repository",
                            Some(C::ContinueOperation),
                        ),
                        Action::Op(Op::ContinueOrAbort {
                            state: op,
                            abort: false,
                        }),
                    ));
                }
                if let Some(command) = s.state.command() {
                    v.push((
                        e(
                            icon::X_CIRCLE,
                            &format!(
                                "Abort {}…",
                                crate::views::state_banner::noun(s.state, command)
                            ),
                            "Repository",
                            Some(C::AbortOperation),
                        ),
                        crate::views::state_banner::abort(s.state, command),
                    ));
                }
                if !s.submodules.is_empty() {
                    v.push((
                        e(
                            icon::PACKAGE,
                            "Update submodules",
                            "Repository",
                            Some(C::UpdateSubmodules),
                        ),
                        Action::Op(Op::SubmoduleUpdate {
                            path: None,
                            init: true,
                        }),
                    ));
                }
                for b in s.branches.iter().filter(|b| !b.is_head) {
                    v.push((
                        e(
                            icon::GIT_BRANCH,
                            &format!("Check out {}", b.name),
                            "Branch",
                            None,
                        ),
                        Action::Op(Op::Checkout(b.name.clone())),
                    ));
                }
                for b in &s.remote_branches {
                    v.push((
                        e(
                            icon::CLOUD,
                            &format!("Check out {}", b.full_name()),
                            "Remote branch",
                            None,
                        ),
                        Action::Op(Op::CheckoutRemote {
                            remote: b.remote.clone(),
                            branch: b.branch.clone(),
                        }),
                    ));
                }
                for b in s.branches.iter().filter(|b| !b.is_head) {
                    v.push((
                        e(
                            icon::GIT_MERGE,
                            &format!("Merge {} into {}", b.name, head_name(&s.head)),
                            "Branch",
                            None,
                        ),
                        Action::Op(Op::Merge(b.name.clone(), canopy_core::MergeMode::Default)),
                    ));
                }
            }
            if let Some(Ok(list)) = &tab.requests.list
                && let Some((_, forge)) = tab.forge()
            {
                for r in list.iter() {
                    v.push((
                        e(
                            icon::GIT_PULL_REQUEST,
                            &format!("#{} {}", r.number, r.title),
                            forge.kind.request_noun(),
                            None,
                        ),
                        Action::Command(C::Requests),
                    ));
                }
            }
        }
        for (i, t) in self.tabs.iter().enumerate() {
            v.push((
                e(
                    icon::FOLDER_SIMPLE,
                    &format!("Switch to {}", t.name),
                    "Tab",
                    u8::try_from(i + 1).ok().filter(|n| *n <= 9).map(C::JumpTab),
                ),
                Action::SwitchTab(i),
            ));
        }
        for r in &self.settings.recent {
            let name = r
                .file_name()
                .map(|n| n.to_string_lossy().into_owned())
                .unwrap_or_default();
            v.push((
                e(
                    icon::CLOCK_COUNTER_CLOCKWISE,
                    &format!("Open {name}"),
                    &r.display().to_string(),
                    None,
                ),
                Action::OpenRepo(r.clone()),
            ));
        }
        v.extend(app_entries);
        v
    }
}

/// Makes a palette entry from an icon, a label, a group and the command it stands for.
type NewEntry<'a> = dyn Fn(&'static str, &str, &str, Option<Command>) -> Entry + 'a;

impl CanopyApp {
    /// What can be done with the commit selected in History: its row's menu, as commands.
    fn commit_entries(tab: &RepoTab, e: &NewEntry<'_>) -> Vec<(Entry, Action)> {
        use Command as C;
        use canopy_core::ResetMode;

        let Some((oid, snap)) = tab
            .commit_in_reach()
            .filter(|_| tab.view == View::History)
            .zip(tab.snap.as_ref())
        else {
            return Vec::new();
        };
        let id = canopy_core::short_id(oid);
        let head = head_name(&snap.head);
        let reset = |mode| Action::Op(Op::Reset { oid, mode });
        let mut v = Vec::new();
        let mut add = |glyph, label: String, command, action| {
            v.push((e(glyph, &label, "Commit", Some(command)), action));
        };
        add(
            icon::GIT_BRANCH,
            format!("New branch at {id}…"),
            C::BranchHere,
            Action::OpenDialog(Dialog::new_branch_at(Start::Commit(oid))),
        );
        add(
            icon::TAG,
            format!("New tag at {id}…"),
            C::Tag,
            Action::Command(C::Tag),
        );
        add(
            icon::SIGN_IN,
            format!("Check out {id} (detached HEAD)"),
            C::CheckOutCommit,
            Action::Op(Op::CheckoutDetached(oid)),
        );
        add(
            icon::CHERRIES,
            format!("Cherry-pick {id}"),
            C::CherryPick,
            Action::Op(Op::CherryPick(oid)),
        );
        add(
            icon::ARROW_COUNTER_CLOCKWISE,
            format!("Revert {id}"),
            C::RevertCommit,
            Action::Op(Op::Revert(oid)),
        );
        add(
            icon::CLOCK_COUNTER_CLOCKWISE,
            format!("Reset {head} to {id}, keep changes staged"),
            C::ResetSoft,
            reset(ResetMode::Soft),
        );
        add(
            icon::CLOCK_COUNTER_CLOCKWISE,
            format!("Reset {head} to {id}, keep changes unstaged"),
            C::ResetMixed,
            reset(ResetMode::Mixed),
        );
        add(
            icon::WARNING,
            format!("Hard reset {head} to {id}…"),
            C::ResetHard,
            history::hard_reset(&snap.head, oid),
        );
        add(
            icon::COPY,
            format!("Copy the ID of {id}"),
            C::CopySha,
            Action::Command(C::CopySha),
        );
        if let Some(commit) = snap.commits.iter().find(|commit| commit.oid == oid) {
            add(
                icon::TEXT_ALIGN_LEFT,
                format!("Copy the message of {id}"),
                C::CopyMessage,
                Action::Copy(commit.summary.clone()),
            );
            // Git writes no patch for a merge commit.
            if commit.parents.len() < 2 {
                add(
                    icon::FILE_ARROW_UP,
                    format!("Export {id} and earlier commits as patches…"),
                    C::ExportPatches,
                    Action::OpenDialog(Dialog::ExportPatches {
                        oid,
                        folder: "~".into(),
                        count: 1,
                    }),
                );
            }
        }
        if let Some((_, forge)) = tab.forge() {
            add(
                forge_icon(forge.kind),
                format!("Open {id} on {}", forge.kind.name()),
                C::OpenOnForge,
                Action::Command(C::OpenOnForge),
            );
        }
        // Offered while the command has something to start from.
        for (command, label) in [
            (C::BisectStartFromGood, format!("Start bisect: {id} works…")),
            (C::BisectFirstGood, format!("Bisect: {id} works")),
        ] {
            let ready = if command == C::BisectFirstGood {
                tab.bisect_first_good_action(oid).is_some()
            } else {
                tab.trust == RepoTrust::Trusted
                    && tab.running.is_none()
                    && snap.state == canopy_core::RepoState::Clean
                    && snap.head.oid != Some(oid)
                    && history::start_bisect(&tab.path, &snap.head, Some(oid)).is_some()
            };
            if ready {
                add(icon::GIT_BRANCH, label, command, Action::Command(command));
            }
        }
        v
    }

    /// What can be done with the file selected in Changes, or with its conflict.
    fn file_entries(&self, tab: &RepoTab, e: &NewEntry<'_>) -> Vec<(Entry, Action)> {
        use Command as C;

        let mut v = Vec::new();
        let unstaged = tab.snap.as_ref().map(|s| &s.status.unstaged);
        if let Some(files) = unstaged.filter(|files| !files.is_empty()) {
            v.push((
                e(
                    icon::ARROW_COUNTER_CLOCKWISE,
                    "Discard all changes…",
                    "Changes",
                    Some(C::DiscardAll),
                ),
                changes::discard_all(
                    self.settings.number_format,
                    files,
                    changes::delete_untracked(tab),
                ),
            ));
        }
        let Some(file) = &tab.file else {
            return v;
        };
        let path = &file.entry.path;
        if file.conflicted {
            if tab.resolver.as_ref().is_some_and(|r| r.path == *path) {
                for (glyph, label, command) in [
                    (icon::CARET_DOWN, "Next conflict", C::NextConflict),
                    (icon::CARET_UP, "Previous conflict", C::PrevConflict),
                    (icon::CHECK, "Accept the current version", C::TakeOurs),
                    (icon::CHECK, "Accept the incoming version", C::TakeTheirs),
                    (icon::CHECKS, "Accept both, current first", C::TakeBoth),
                    (
                        icon::CHECKS,
                        "Accept both, incoming first",
                        C::TakeBothTheirsFirst,
                    ),
                    (icon::CHECK, "Accept the common ancestor", C::TakeBase),
                    (
                        icon::PENCIL_SIMPLE,
                        "Edit the conflict by hand",
                        C::EditConflict,
                    ),
                    (
                        icon::ARROW_COUNTER_CLOCKWISE,
                        "Undo the choice for this conflict",
                        C::ClearChoice,
                    ),
                ] {
                    v.push((
                        e(glyph, label, "Conflict", Some(command)),
                        Action::Command(command),
                    ));
                }
            }
        } else if file.source == canopy_core::DiffSource::Unstaged {
            v.push((
                e(
                    icon::ARROW_COUNTER_CLOCKWISE,
                    &format!("Discard changes to {path}…"),
                    "File",
                    Some(C::Discard),
                ),
                Action::Command(C::Discard),
            ));
        }
        v.extend([
            (
                e(
                    icon::ARROW_SQUARE_OUT,
                    &format!("Open {path} in your editor"),
                    "File",
                    Some(C::OpenFile),
                ),
                Action::OpenInEditor(tab.path.join(path)),
            ),
            (
                e(
                    icon::COPY,
                    &format!("Copy the path of {path}"),
                    "File",
                    Some(C::CopyPath),
                ),
                Action::Copy(path.clone()),
            ),
            (
                e(
                    icon::EYE_SLASH,
                    &format!("Ignore {path}…"),
                    "File",
                    Some(C::IgnoreFile),
                ),
                Action::OpenDialog(Dialog::Ignore(Box::new(dialogs::IgnoreForm::new(
                    tab.path.clone(),
                    Some(path.clone()),
                )))),
            ),
        ]);
        if file.entry.kind != canopy_core::ChangeKind::Untracked && !file.conflicted {
            v.push((
                e(
                    icon::MINUS_CIRCLE,
                    &format!("Stop tracking {path}…"),
                    "File",
                    Some(C::StopTracking),
                ),
                changes::stop_tracking(path),
            ));
        }
        v
    }
}

/// The history of the open file, if it has one: a commit's file from that commit, a working-tree
/// file under the name `HEAD` knows it by.
fn file_history_action(sel: &crate::tab::FileSelection) -> Option<Action> {
    use canopy_core::{ChangeKind, DiffSource};
    if sel.conflicted {
        return None;
    }
    match sel.source {
        DiffSource::Commit(oid) => Some(Action::FileHistory {
            from: Some(oid),
            path: sel.entry.path.clone(),
        }),
        DiffSource::Staged | DiffSource::Unstaged
            if !matches!(sel.entry.kind, ChangeKind::Untracked | ChangeKind::Added) =>
        {
            Some(Action::FileHistory {
                from: None,
                path: sel
                    .entry
                    .old_path
                    .clone()
                    .unwrap_or_else(|| sel.entry.path.clone()),
            })
        }
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A repository with something for nearly every command: a commit selected under the
    /// checked-out one, a hosting remote, git-flow, Git LFS, a submodule, a worktree that is gone,
    /// an operation to undo, and changed files.
    fn full_tab(view: View) -> RepoTab {
        use canopy_core::{ChangeKind, CommitSummary, FileEntry, Oid, Signature};
        let commit = |byte: u8, parent: Option<u8>| CommitSummary {
            oid: Oid::from_bytes(&[byte; 20]).expect("an id"),
            summary: format!("Commit {byte}"),
            author: Signature {
                name: "Ada".into(),
                email: "ada@example.com".into(),
                time: 0,
                offset_minutes: 0,
            },
            parents: parent
                .map(|byte| Oid::from_bytes(&[byte; 20]).expect("an id"))
                .into_iter()
                .collect(),
        };
        let file = |path: &str| FileEntry {
            path: path.into(),
            old_path: None,
            kind: ChangeKind::Modified,
            additions: 1,
            deletions: 0,
            lfs: false,
            old_mode: None,
            new_mode: None,
        };
        let branch = |name: &str, is_head| canopy_core::BranchInfo {
            name: name.into(),
            target: None,
            is_head,
            upstream: is_head.then(|| format!("origin/{name}")),
            ahead: 0,
            behind: 0,
            worktree: None,
        };
        let mut snap = canopy_core::RepoSnapshot {
            commits: vec![commit(1, Some(2)), commit(2, None)],
            branches: vec![branch("feature/x", true), branch("main", false)],
            worktrees: vec![canopy_core::WorktreeInfo {
                path: "/work/gone".into(),
                branch: None,
                head: None,
                current: false,
                main: false,
                state: canopy_core::WorktreeState::Missing,
                locked: None,
            }],
            remotes: vec![canopy_core::RemoteInfo {
                name: "origin".into(),
                url: None,
                default_branch: None,
            }],
            submodules: vec![canopy_core::SubmoduleInfo {
                name: "vendor".into(),
                path: "vendor".into(),
                path_os: "vendor".into(),
                url: None,
                head_id: None,
                index_id: None,
                workdir_id: None,
                conflicted: false,
                dirty: None,
            }],
            ..Default::default()
        };
        snap.head = canopy_core::HeadInfo {
            branch: Some("feature/x".into()),
            oid: Some(snap.commits[0].oid),
            detached: false,
        };
        snap.workflow.flow = Some(canopy_core::FlowConfig::default());
        snap.workflow.head_base = Some("origin/main".into());
        snap.status.unstaged = vec![file("src/main.rs")];
        let selected = snap.commits[1].oid;
        let mut tab = test_tab(snap);
        tab.view = view;
        tab.trust = RepoTrust::Trusted;
        tab.selected_commit = Some(selected);
        tab.lfs.set(std::sync::Arc::new(crate::worker::LfsInfo {
            in_use: true,
            ..Default::default()
        }));
        tab.forges = vec![(
            "origin".to_owned(),
            canopy_core::forge::Forge::parse("https://github.com/acme/widgets.git", &[])
                .expect("a GitHub remote"),
        )];
        tab.file = Some(crate::tab::FileSelection {
            source: canopy_core::DiffSource::Unstaged,
            entry: file("src/main.rs"),
            conflicted: false,
        });
        let made = Op::CreateBranch {
            name: "topic".into(),
            start: None,
            checkout: false,
        };
        let step = canopy_core::undo::UndoStep::DeleteBranch {
            name: "topic".into(),
            tip: Oid::ZERO_SHA1,
        };
        tab.undo = Some(crate::undo::Named::new(&made).finished(step));
        tab
    }

    /// The states whose palettes together hold every command.
    fn every_palette() -> Vec<Vec<(Entry, Action)>> {
        let mut palettes = Vec::new();
        let mut show = |tabs: Vec<RepoTab>| {
            let mut app = test_app();
            app.tabs = tabs;
            palettes.push(app.palette_entries());
        };
        show(Vec::new());
        show(vec![full_tab(View::History), full_tab(View::Changes)]);
        show(vec![full_tab(View::Changes)]);
        show(vec![full_tab(View::Requests)]);
        // Before git-flow, without a remote, stopped in a rebase.
        let mut plain = full_tab(View::History);
        plain.forges.clear();
        if let Some(snap) = plain.snap.as_mut().map(std::sync::Arc::make_mut) {
            snap.workflow.flow = None;
            snap.remotes.clear();
            snap.state = canopy_core::RepoState::Rebase;
        }
        show(vec![plain]);
        // A conflict in a merge that is ready to be committed.
        let mut merging = full_tab(View::Changes);
        merging.commit_summary = "Merge topic".into();
        if let Some(snap) = merging.snap.as_mut().map(std::sync::Arc::make_mut) {
            snap.state = canopy_core::RepoState::Merge;
        }
        if let Some(file) = &mut merging.file {
            file.conflicted = true;
        }
        merging.resolver = Some(crate::tab::Resolver::new("src/main.rs".into()));
        show(vec![merging]);
        palettes
    }

    /// #176: every command is in the palette while there is something for it to do. What moves
    /// through a list or answers a dialog is only a key.
    #[test]
    fn every_command_is_in_the_palette() {
        use Command as C;
        let offered: Vec<Command> = every_palette()
            .iter()
            .flatten()
            .filter_map(|(entry, _)| entry.command)
            .collect();
        let missing: Vec<Command> = keymap::BINDINGS
            .iter()
            .map(|row| row.command)
            .filter(|command| !offered.contains(command))
            .filter(|command| {
                !matches!(
                    command,
                    // Keys of a list, a pane or a dialog.
                    C::Palette
                        | C::Dismiss
                        | C::ContextMenu
                        | C::NextPane
                        | C::PrevPane
                        | C::Down
                        | C::Up
                        | C::PageDown
                        | C::PageUp
                        | C::First
                        | C::Last
                        | C::PlanNext
                        | C::PlanPrev
                        | C::PlanPick
                        | C::PlanReword
                        | C::PlanEdit
                        | C::PlanSquash
                        | C::PlanFixup
                        | C::PlanDrop
                        | C::PlanLater
                        | C::PlanEarlier
                        // The entries of tabs three to nine are those of more open tabs.
                        | C::JumpTab(3..)
                        // Offered with a diff, or during a bisect; their own tests cover them.
                        | C::FocusChangedLine
                        | C::BisectFirstGood
                        | C::BisectMarkGood
                        | C::BisectMarkBad
                        | C::BisectSkip
                        | C::BisectReset
                )
            })
            .collect();
        assert!(missing.is_empty(), "not in the palette: {missing:?}");
    }

    /// #176: an entry without a command is about one named thing (a branch, a repository, a theme),
    /// and every entry but those of recent repositories stands under a heading of its own.
    #[test]
    fn only_entries_about_one_thing_have_no_command() {
        let mut app = test_app();
        app.settings.recent = vec![PathBuf::from("/work/recent")];
        let mut palettes = every_palette();
        palettes.push(app.palette_entries());
        for (entry, action) in palettes.iter().flatten() {
            let named = matches!(
                action,
                Action::SetTheme(_)
                    | Action::SetAppearance(_)
                    | Action::OpenRepo(_)
                    | Action::RemoveWorktree(_)
                    | Action::Op(Op::Checkout(_) | Op::CheckoutRemote { .. } | Op::Merge(..))
            );
            assert_eq!(entry.command.is_none(), named, "{}", entry.label);
            assert_eq!(
                crate::ui::palette::category(entry).is_none(),
                matches!(action, Action::OpenRepo(_)),
                "{} is under {}",
                entry.label,
                entry.detail
            );
        }
    }

    /// A key does what the palette's entry does, and nothing while the palette has none.
    #[test]
    fn a_commands_key_runs_its_palette_entry() {
        let ctx = egui::Context::default();
        let run = |app: &mut CanopyApp, command| {
            let mut actions = Vec::new();
            app.command(&ctx, command, &mut actions);
            actions
        };
        let mut app = test_app();
        for command in [Command::Blame, Command::CherryPick, Command::UndoLast] {
            assert!(
                run(&mut app, command).is_empty(),
                "{command:?} without a tab"
            );
        }
        app.tabs.push(full_tab(View::History));
        let picked = app.tabs[0].selected_commit.expect("a commit");
        assert!(matches!(
            run(&mut app, Command::CherryPick).as_slice(),
            [Action::Op(Op::CherryPick(oid))] if *oid == picked
        ));
        assert!(matches!(
            run(&mut app, Command::ResetHard).as_slice(),
            [Action::Confirm { danger: true, .. }]
        ));
        assert!(matches!(
            run(&mut app, Command::BranchHere).as_slice(),
            [Action::OpenDialog(Dialog::NewBranch { .. })]
        ));
        // Out of History no commit is in sight, so no key acts on one.
        app.tabs[0].view = View::Changes;
        assert!(run(&mut app, Command::CherryPick).is_empty());
        assert!(matches!(
            run(&mut app, Command::OpenFile).as_slice(),
            [Action::OpenInEditor(path)] if path.ends_with("src/main.rs")
        ));
    }

    fn labels(entries: &[(Entry, Action)]) -> Vec<&str> {
        entries.iter().map(|(e, _)| e.label.as_str()).collect()
    }

    /// With no repository open the palette offers only what works without one.
    #[test]
    fn the_palette_offers_repository_commands_only_with_a_tab() {
        let mut app = test_app();
        let alone = app.palette_entries();
        assert!(!labels(&alone).contains(&"Clean up old branches and worktrees…"));
        assert!(labels(&alone).contains(&"Open repository…"));
        assert!(
            !labels(&alone).contains(&"Pop latest stash"),
            "{:?}",
            labels(&alone)
        );
        let before = app.palette_inputs();
        app.tabs
            .push(test_tab(canopy_core::RepoSnapshot::default()));
        assert_ne!(
            app.palette_inputs(),
            before,
            "a new tab rebuilds the entries"
        );
        let with_tab = app.palette_entries();
        assert!(with_tab.iter().any(|(entry, action)| entry.label
            == "Clean up old branches and worktrees…"
            && matches!(action, Action::CleanStale)));
        let pop = with_tab
            .iter()
            .find(|(e, _)| e.label == "Pop latest stash")
            .map(|(_, a)| a);
        assert!(
            matches!(pop, Some(Action::Command(Command::PopStash))),
            "resolved by the latest stash's commit when chosen: {pop:?}"
        );
    }

    /// #90: the palette removes a linked folder that is here, free and not the open one, and
    /// forgets the ones that are gone, only when there is something to forget.
    #[test]
    fn the_palette_removes_and_forgets_only_what_can_be_removed_or_forgotten() {
        use canopy_core::{WorktreeInfo, WorktreeState};
        let info = |path: &str, state, locked: Option<&str>, current, main| WorktreeInfo {
            path: path.into(),
            branch: None,
            head: None,
            current,
            main,
            state,
            locked: locked.map(str::to_owned),
        };
        let mut app = test_app();
        app.tabs.push(test_tab(canopy_core::RepoSnapshot {
            worktrees: vec![
                info("/work/main", WorktreeState::Ready, None, true, true),
                info("/work/free", WorktreeState::Ready, None, false, false),
                info("/x/dup", WorktreeState::Ready, None, false, false),
                info("/y/dup", WorktreeState::Ready, None, false, false),
                info(
                    "/work/usb",
                    WorktreeState::Ready,
                    Some("drive"),
                    false,
                    false,
                ),
            ],
            ..Default::default()
        }));
        let entries = app.palette_entries();
        let labels = labels(&entries);
        assert!(labels.contains(&"Remove worktree work/free…"), "{labels:?}");
        assert!(
            !labels
                .iter()
                .any(|l| l.contains("usb") || l.contains("main")),
            "{labels:?}"
        );
        assert!(
            labels.contains(&"Remove worktree x/dup…")
                && labels.contains(&"Remove worktree y/dup…"),
            "two folders of one name are told apart: {labels:?}"
        );
        assert!(!labels.contains(&"Forget missing worktrees…"));
        app.tabs.clear();
        app.tabs.push(test_tab(canopy_core::RepoSnapshot {
            worktrees: vec![
                info("/work/main", WorktreeState::Ready, None, true, true),
                info("/work/gone", WorktreeState::Missing, None, false, false),
            ],
            ..Default::default()
        }));
        let entries = app.palette_entries();
        assert!(
            entries
                .iter()
                .any(|(e, a)| e.label == "Forget missing worktrees…"
                    && matches!(a, Action::ForgetWorktrees))
        );
    }

    /// A merge is finished as from the composer, once it can be; giving it up asks first.
    #[test]
    fn the_palette_finishes_a_merge_like_the_composer_and_asks_before_aborting() {
        let mut app = test_app();
        app.tabs.push(test_tab(canopy_core::RepoSnapshot {
            state: canopy_core::RepoState::Merge,
            ..Default::default()
        }));
        let commits = |app: &CanopyApp| {
            app.palette_entries()
                .iter()
                .any(|(e, a)| e.label == "Commit merge" && matches!(a, Action::Commit))
        };
        assert!(!commits(&app), "without a subject");
        app.tabs[0].commit_summary = "Merge topic".into();
        assert!(commits(&app));
        let entries = app.palette_entries();
        assert!(!entries.iter().any(|(e, _)| e.label.starts_with("Continue")));
        assert!(
            entries.iter().any(|(e, a)| e.label == "Abort merge…"
                && matches!(a, Action::Confirm { danger: true, .. }))
        );
    }

    /// The branch workflows are in the palette: git-flow set up until it is, then Start and Finish;
    /// Update from base names the base and only appears for a branch that has one.
    #[test]
    fn the_palette_offers_the_branch_workflows_the_repository_allows() {
        let mut app = test_app();
        let mut snap = canopy_core::RepoSnapshot::default();
        snap.head.branch = Some("topic".into());
        app.tabs.push(test_tab(snap.clone()));
        let entries = app.palette_entries();
        let has = |entries: &[(Entry, Action)], label: &str| {
            entries.iter().any(|(e, _)| e.label == label)
        };
        assert!(has(&entries, "Clean up merged branches…"));
        assert!(has(&entries, "Set up git-flow…"));
        assert!(!has(&entries, "Start a git-flow branch…"));
        assert!(!entries.iter().any(|(e, _)| e.label.starts_with("Update ")));

        snap.workflow.flow = Some(canopy_core::FlowConfig::default());
        snap.workflow.head_base = Some("origin/main".into());
        snap.branches = vec![canopy_core::BranchInfo {
            name: "feature/x".into(),
            target: None,
            is_head: true,
            upstream: None,
            ahead: 0,
            behind: 0,
            worktree: None,
        }];
        app.tabs[0] = test_tab(snap);
        let entries = app.palette_entries();
        assert!(!has(&entries, "Set up git-flow…"));
        assert!(has(&entries, "Start a git-flow branch…"));
        assert!(has(&entries, "Finish a git-flow branch…"));
        assert!(
            entries
                .iter()
                .any(|(e, a)| e.label == "Update topic from origin/main…"
                    && matches!(a, Action::UpdateFromBase))
        );
    }

    /// Every Style and Density choice and the Motion choices are offered.
    #[test]
    fn every_appearance_choice_is_in_the_palette() {
        let app = test_app();
        let entries = app.appearance_entries();
        let all = labels(&entries);
        for style in Style::ALL {
            let label = format!("Style: {}", style.label());
            assert!(all.contains(&label.as_str()), "{all:?}");
        }
        for density in Density::ALL {
            let label = format!("Density: {}", density.label());
            assert!(all.contains(&label.as_str()), "{all:?}");
        }
        assert!(all.iter().any(|l| l.starts_with("Motion: ")), "{all:?}");
        for label in [
            "High contrast: On",
            "High contrast: Off",
            "Match system: On",
            "Match system: Off",
        ] {
            assert!(all.contains(&label), "{all:?}");
        }
    }
    #[test]
    fn insights_is_offered_only_for_the_open_repository() {
        let mut app = test_app();
        assert!(
            !app.palette_entries()
                .iter()
                .any(|(_, action)| matches!(action, Action::RepositoryInsights(_)))
        );
        app.tabs
            .push(test_tab(canopy_core::RepoSnapshot::default()));
        assert!(app.palette_entries().iter().any(|(_, action)| matches!(action, Action::RepositoryInsights(path) if path == &app.tabs[0].path)));
    }

    #[test]
    fn selected_file_stage_commands_remain_in_the_palette_when_unbound() {
        use crate::tab::FileSelection;
        use canopy_core::{ChangeKind, DiffSource, FileEntry};
        let mut app = test_app();
        app.tabs
            .push(test_tab(canopy_core::RepoSnapshot::default()));
        app.tabs[0].view = View::Changes;
        keymap::apply_saved(&std::collections::BTreeMap::from([(
            "ToggleStage.Changes".to_owned(),
            keymap::UNBOUND.to_owned(),
        )]));
        for (source, label) in [
            (DiffSource::Unstaged, "Stage the selected file"),
            (DiffSource::Staged, "Unstage the selected file"),
        ] {
            app.tabs[0].file = Some(FileSelection {
                source,
                entry: FileEntry {
                    path: "fixture.txt".to_owned(),
                    old_path: None,
                    kind: ChangeKind::Modified,
                    additions: 1,
                    deletions: 0,
                    lfs: false,
                    old_mode: None,
                    new_mode: None,
                },
                conflicted: false,
            });
            assert!(
                app.palette_entries()
                    .iter()
                    .any(|(entry, action)| entry.label == label
                        && entry.shortcut.is_empty()
                        && matches!(action, Action::Command(Command::ToggleStage)))
            );
        }
        keymap::apply_saved(&std::collections::BTreeMap::new());
    }

    #[test]
    fn file_history_is_offered_for_the_open_file_under_its_name_in_head() {
        use crate::tab::FileSelection;
        use canopy_core::{ChangeKind, DiffSource, FileEntry};
        let entry = |kind, old: Option<&str>| FileEntry {
            path: "new.txt".into(),
            old_path: old.map(str::to_owned),
            kind,
            additions: 0,
            deletions: 0,
            lfs: false,
            old_mode: None,
            new_mode: None,
        };
        let select = |source, entry| FileSelection {
            source,
            entry,
            conflicted: false,
        };
        let renamed = select(
            DiffSource::Staged,
            entry(ChangeKind::Renamed, Some("old.txt")),
        );
        assert!(matches!(
            file_history_action(&renamed),
            Some(Action::FileHistory { from: None, path }) if path == "old.txt"
        ));
        let untracked = select(DiffSource::Unstaged, entry(ChangeKind::Untracked, None));
        assert!(file_history_action(&untracked).is_none());
        let oid = canopy_core::Oid::from_bytes(&[3; 20]).expect("an id");
        let committed = select(DiffSource::Commit(oid), entry(ChangeKind::Added, None));
        assert!(matches!(
            file_history_action(&committed),
            Some(Action::FileHistory { from: Some(from), path }) if from == oid && path == "new.txt"
        ));
    }

    #[test]
    fn blame_is_offered_for_a_selected_file_git_has_history_for() {
        use canopy_core::{ChangeKind, DiffSource, FileEntry};
        let mut app = test_app();
        app.tabs
            .push(test_tab(canopy_core::RepoSnapshot::default()));
        let offered = |app: &CanopyApp| {
            app.palette_entries()
                .iter()
                .any(|(_, action)| matches!(action, Action::BlameFile))
        };
        assert!(!offered(&app), "no file is selected");
        let select = |app: &mut CanopyApp, kind, source| {
            app.tabs[0].file = Some(crate::tab::FileSelection {
                source,
                entry: FileEntry {
                    path: "src/main.rs".into(),
                    old_path: None,
                    kind,
                    additions: 0,
                    deletions: 0,
                    lfs: false,
                    old_mode: None,
                    new_mode: None,
                },
                conflicted: false,
            });
        };
        select(&mut app, ChangeKind::Modified, DiffSource::Unstaged);
        assert!(offered(&app));
        select(&mut app, ChangeKind::Untracked, DiffSource::Unstaged);
        assert!(!offered(&app), "an untracked file has no history");
        select(
            &mut app,
            ChangeKind::Deleted,
            DiffSource::Commit(canopy_core::Oid::ZERO_SHA1),
        );
        assert!(!offered(&app), "the commit removed the file");
        select(
            &mut app,
            ChangeKind::Added,
            DiffSource::Commit(canopy_core::Oid::ZERO_SHA1),
        );
        assert!(offered(&app));
    }
}
