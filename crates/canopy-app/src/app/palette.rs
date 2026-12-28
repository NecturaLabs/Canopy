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

    pub(super) fn palette_entries(&self) -> Vec<(Entry, Action)> {
        use Command as C;

        let e = |icon: &'static str, label: &str, detail: &str, cmd: Option<Command>| Entry {
            icon,
            label: label.to_owned(),
            detail: detail.to_owned(),
            shortcut: cmd.map(keymap::hint).unwrap_or_default(),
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
                    None,
                ),
                Action::CreateRepository { publish: false },
            ),
            (
                e(icon::PALETTE, "Next theme", "Appearance", None),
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
                e(icon::ARROW_CIRCLE_UP, "Check for updates", "Canopy", None),
                Action::CheckUpdates,
            ),
            (
                e(icon::SPARKLE, "What's new in Canopy", "Help", None),
                Action::WhatsNew,
            ),
            (
                e(icon::INFO, "About Canopy", "Help", None),
                Action::OpenDialog(Dialog::About),
            ),
            (
                e(icon::FILE_TEXT, "Open log folder", "Help", None),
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
                e(icon::CHART_BAR, "Repository insights", "Repository", None),
                Action::RepositoryInsights(tab.path.clone()),
            ));
            if let Some(last) = &tab.undo {
                v.push((
                    e(
                        icon::ARROW_COUNTER_CLOCKWISE,
                        &format!("Undo last operation: {}…", last.what),
                        "Repository",
                        None,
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
                        None,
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
            v.push((
                e(icon::CLOCK_COUNTER_CLOCKWISE, "Reflog…", "Repository", None),
                Action::Reflog(None),
            ));
            if let Some(action) = tab.file.as_ref().and_then(file_history_action)
                && let Action::FileHistory { path, .. } = &action
            {
                let label = format!("File history: {path}…");
                v.push((
                    e(icon::CLOCK_COUNTER_CLOCKWISE, &label, "Repository", None),
                    action,
                ));
            }
            if tab.lfs.in_use() {
                // Offered only where the repository stores files with Git LFS; they say why when
                // git-lfs is missing instead of failing.
                let lfs_entry = |icon: &'static str, label: &str| e(icon, label, "Git LFS", None);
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
                        lfs_entry(icon::DOWNLOAD_SIMPLE, "Download LFS files"),
                        lfs_op(Op::LfsPull),
                    ),
                    (
                        lfs_entry(icon::CLOUD_ARROW_DOWN, "Fetch LFS objects only"),
                        lfs_op(Op::LfsFetch),
                    ),
                    (
                        lfs_entry(icon::HARD_DRIVES, "LFS files and tracked patterns…"),
                        Action::Lfs(dialogs::LfsPage::Patterns),
                    ),
                    (
                        lfs_entry(icon::LOCK_SIMPLE, "LFS locks…"),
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
                    e(icon::USER_LIST, "Blame selected file", "File", None),
                    Action::BlameFile,
                ));
            }
            if let Some(s) = tab.snap.as_ref() {
                v.push((
                    e(icon::GIT_MERGE, "Clean up merged branches…", "Branch", None),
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
                        e(icon::TRASH, "Forget missing worktrees…", "Worktree", None),
                        Action::ForgetWorktrees,
                    ));
                }
                if let Some(base) = &s.workflow.head_base {
                    v.push((
                        e(
                            icon::ARROW_FAT_LINES_DOWN,
                            &format!("Update {} from {base}…", head_name(&s.head)),
                            "Branch",
                            None,
                        ),
                        Action::UpdateFromBase,
                    ));
                }
                match &s.workflow.flow {
                    None => v.push((
                        e(icon::TREE_STRUCTURE, "Set up git-flow…", "Branch", None),
                        Action::FlowInit,
                    )),
                    Some(flow) => {
                        v.push((
                            e(
                                icon::TREE_STRUCTURE,
                                "Start a git-flow branch…",
                                "Branch",
                                None,
                            ),
                            Action::FlowStart(None),
                        ));
                        if s.branches.iter().any(|b| flow.classify(&b.name).is_some()) {
                            v.push((
                                e(
                                    icon::FLAG_CHECKERED,
                                    "Finish a git-flow branch…",
                                    "Branch",
                                    None,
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
                }
                View::History => v.push((
                    e(
                        icon::FUNNEL_SIMPLE,
                        "Search history",
                        "History",
                        Some(C::Filter),
                    ),
                    Action::Command(C::Filter),
                )),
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
                    e(icon::FOLDERS, "New worktree…", "Branch", None),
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
                    e(icon::GIT_PULL_REQUEST, "Rebase…", "Branch", None),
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
                    e(icon::CLOUD, "Add remote…", "Remote", None),
                    Action::AddRemoteDialog,
                ),
                (
                    e(
                        icon::TRASH,
                        "Clean up old branches and worktrees…",
                        "Repository",
                        None,
                    ),
                    Action::CleanStale,
                ),
                (
                    e(icon::FILE_ARROW_DOWN, "Apply patch…", "Repository", None),
                    Action::OpenDialog(Dialog::ApplyPatches { path: "~/".into() }),
                ),
                (
                    e(icon::PACKAGE, "Add submodule…", "Repository", None),
                    Action::OpenDialog(Dialog::AddSubmodule {
                        url: String::new(),
                        path: String::new(),
                        branch: String::new(),
                    }),
                ),
                (
                    e(icon::EYE_SLASH, "Ignore rules…", "Changes", None),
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
                        None,
                    ),
                    Action::RepositorySettings(tab.path.clone()),
                ),
                (
                    e(
                        icon::TERMINAL_WINDOW,
                        "Open terminal here",
                        "Repository",
                        None,
                    ),
                    Action::OpenTerminal(tab.path.clone()),
                ),
                (
                    e(
                        icon::FOLDER_OPEN,
                        "Show in file manager",
                        "Repository",
                        None,
                    ),
                    Action::OpenPath(tab.path.clone()),
                ),
                (
                    e(icon::X, "Close repository", "Repository", Some(C::CloseTab)),
                    Action::CloseTab(self.active),
                ),
            ]);
            if local_only {
                v.push((
                    e(icon::CLOUD_ARROW_UP, "Publish repository…", "Remote", None),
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
                        e(icon::WARNING, "Force push (with lease)…", "Remote", None),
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
                        None,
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
                            None,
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
                            None,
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
                            None,
                        ),
                        crate::views::state_banner::abort(s.state, command),
                    ));
                }
                if !s.submodules.is_empty() {
                    v.push((
                        e(icon::PACKAGE, "Update submodules", "Repository", None),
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
                    None,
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
