//! Keyboard handling: bare keys, chords and the commands they run.

use super::*;
use crate::tab::{ChangesPane, RepoTrust, RequestPane};
use crate::ui::kit::row::{Roving, step_focused};
use crate::views::diff::FocusChangedLine;

/// What [`InputFixes::apply`] remembers between frames.
#[derive(Default)]
pub(super) struct InputFixes {
    /// The logical key each held physical key was pressed as.
    held: std::collections::HashMap<egui::Key, egui::Key>,
    /// The dialog on screen: its kind, and what tells it from another of that kind.
    dialog: Option<(std::mem::Discriminant<Dialog>, String)>,
    /// Where the pointer was last released: a touch has no position afterwards.
    released: Option<egui::Pos2>,
    /// Where and when a click closed a dialog, or brought the next one.
    closed_by_click: Option<(Instant, egui::Pos2)>,
    /// The press of a dropped click is gone; its release goes too.
    dropping: bool,
}

impl InputFixes {
    /// Corrects the window's input before egui sees it.
    ///
    /// - A key is released as what it was pressed as. With Shift let go first, `?` is released as
    ///   `/`; egui then takes `?` as still held, and its next press as a repeat.
    /// - The second click of a double click on a dialog's button does not land on what the closed
    ///   dialog covered, nor answer the next dialog.
    pub(super) fn apply(
        &mut self,
        ctx: &egui::Context,
        dialog: Option<&Dialog>,
        raw: &mut egui::RawInput,
    ) {
        let dialog = dialog.map(|dialog| {
            let which = match dialog {
                Dialog::Consent { step, .. } => format!("{step:?}"),
                Dialog::Credential { serial, .. } => serial.to_string(),
                Dialog::Confirm { title, .. } => title.clone(),
                _ => String::new(),
            };
            (std::mem::discriminant(dialog), which)
        });
        if self.dialog != dialog {
            if self.dialog.is_some() && ctx.input(|i| i.pointer.primary_released()) {
                self.closed_by_click = self.released.map(|at| (Instant::now(), at));
            }
            self.dialog = dialog;
        }
        let double_click =
            Duration::from_secs_f64(ctx.options(|o| o.input_options.max_double_click_delay));
        let near = ctx.options(|o| o.input_options.max_click_dist);
        let mut events = Vec::with_capacity(raw.events.len());
        for mut event in raw.events.drain(..) {
            match &mut event {
                egui::Event::WindowFocused(false) => self.held.clear(),
                egui::Event::Key {
                    key,
                    physical_key: Some(physical),
                    pressed,
                    modifiers,
                    ..
                } => {
                    let before = if *pressed {
                        self.held.insert(*physical, *key)
                    } else {
                        self.held.remove(physical)
                    };
                    if let Some(before) = before.filter(|before| before != key) {
                        if *pressed {
                            events.push(egui::Event::Key {
                                key: before,
                                physical_key: Some(*physical),
                                pressed: false,
                                repeat: false,
                                modifiers: *modifiers,
                            });
                        } else {
                            *key = before;
                        }
                    }
                }
                egui::Event::PointerButton {
                    pos,
                    button: egui::PointerButton::Primary,
                    pressed,
                    ..
                } => {
                    if *pressed {
                        self.dropping = self.closed_by_click.take().is_some_and(|(at, place)| {
                            at.elapsed() < double_click && place.distance(*pos) <= near
                        });
                        if self.dropping {
                            continue;
                        }
                    } else if std::mem::take(&mut self.dropping) {
                        continue;
                    } else {
                        self.released = Some(*pos);
                    }
                }
                _ => {}
            }
            events.push(event);
        }
        raw.events = events;
    }
}

impl CanopyApp {
    /// Runs the keyboard table for this frame.
    pub(super) fn keyboard(&mut self, ui: &egui::Ui, actions: &mut Vec<Action>) {
        let ctx = ui.ctx();
        // Follow key presses from the first frame on: the first Tab of a session shows its ring.
        crate::ui::kit::focus_visible(ctx);
        let sidebar_focused = self.tabs.get(self.active).is_some()
            && ctx.content_rect().width() >= theme::COMPACT_WIDTH
            && ctx.memory(|m| m.has_focus(SplitHandle::id_in(ui, SIDEBAR_SPLIT)));
        let modal =
            self.dialogs.current().is_some() || self.settings_screen.is_some() || self.palette.open;
        let overlay = modal || self.cheatsheet.open;
        let menu_open = egui::Popup::is_any_open(ctx);
        // Settings on top of everything: its search takes the find shortcut.
        let settings_on_top = self.settings_screen.is_some()
            && self.dialogs.current().is_none()
            && !self.palette.open
            && !self.cheatsheet.open;
        // What Escape closes when nothing is on top: in History an expanded commit or the search, in
        // a very small window's Changes the diff or the commit form, and its open request.
        let can_go_back = self.tabs.get(self.active).is_some_and(|tab| {
            (tab.view == View::History && (tab.history_filter_open || tab.history_layout.expanded))
                || (tab.view == View::Changes && tab.changes_layout.can_go_back())
                || (tab.view == View::Requests
                    && tab.requests.pane.showing_request()
                    && !ctx.text_edit_focused())
        });
        // Only a text field, or an open list's type-ahead, takes letters; any other focused widget
        // (a button the pointer or Tab left focus on, after Esc closed its menu) keeps just Space,
        // Enter and the arrows.
        let typing = ctx.text_edit_focused() || crate::ui::kit::select::takes_text(ctx);
        let widget_focused = !typing && ctx.memory(|m| m.focused().is_some());
        // Settings → Keyboard may be waiting for a row's new key: it takes the press first.
        keymap::capture_key(ctx);
        let editing_commits = matches!(self.dialogs.current(), Some(Dialog::ReviewCommitRange(_)))
            && !self.palette.open
            && !self.cheatsheet.open;
        let fired = keymap::dispatch(ctx, |b, chord| {
            if b.section.is_modal() {
                // Ctrl+arrow moves the commit whatever has focus; a bare arrow is the widget's.
                let widgets = widget_focused && !chord.ctrl && keymap::widget_key(chord.key);
                return editing_commits && !menu_open && !typing && !widgets;
            }
            // The sidebar uses Home and End to clamp its size. Leave these keys for its
            // focused handle instead of jumping in the repository view.
            if sidebar_focused
                && !overlay
                && !chord.ctrl
                && !chord.shift
                && matches!(chord.key, egui::Key::Home | egui::Key::End)
            {
                return false;
            }
            if b.command.is_bisect() && (overlay || menu_open) {
                return false;
            }
            if b.command == Command::FocusChangedLine
                && (menu_open
                    || self
                        .tabs
                        .get(self.active)
                        .and_then(FocusChangedLine::input)
                        .is_none())
            {
                return false;
            }
            if b.command == Command::ContextMenu {
                // Listed for the cheatsheet; the focused row consumes the key itself.
                return false;
            }
            if b.command == Command::Dismiss {
                // An open menu is the topmost layer: it takes this Escape and closes itself.
                return (overlay || can_go_back) && !menu_open;
            }
            // Zoom works on every screen, so a dialog's text can be enlarged before answering it,
            // and Ctrl+Q quits as the window's close button does.
            if matches!(
                b.command,
                Command::ZoomIn | Command::ZoomOut | Command::ZoomReset | Command::Quit
            ) {
                return true;
            }
            if modal {
                return settings_on_top
                    && b.command == Command::Filter
                    && (!b.section.is_bare() || !typing);
            }
            if b.command == Command::CloseTab {
                // Ctrl+W while typing a commit message must not throw the draft away.
                return !typing;
            }
            if !b.section.is_bare() {
                return true;
            }
            !(typing || (widget_focused && keymap::widget_key(chord.key)))
        });
        for f in fired {
            self.command(ctx, f, actions);
        }
    }

    /// Turns a command into actions.
    pub(super) fn command(
        &mut self,
        ctx: &egui::Context,
        command: Command,
        actions: &mut Vec<Action>,
    ) {
        use Command as C;
        let has_tab = !self.tabs.is_empty();
        let view = self.tabs.get(self.active).map(|t| t.view);
        match command {
            C::Palette => actions.push(Action::Palette),
            // Opened by the focused row (`keyboard` never fires it).
            C::ContextMenu => {}
            C::Cheatsheet => self.cheatsheet.toggle(),
            C::Dismiss => {
                if self.cheatsheet.open {
                    self.cheatsheet.open = false;
                } else if self.palette.open {
                    self.palette.open = false;
                } else if self.dialogs.current().is_some() {
                    // The consent stays (it must be answered); a credential prompt is declined.
                    self.dialogs.dismiss_with_focus(ctx);
                } else if let Some(screen) = self.settings_screen.as_mut() {
                    // Settings covers the history search: a search in Settings is cleared
                    // first, and the next Escape closes Settings.
                    if !screen.dismiss_search() {
                        self.settings_screen = None;
                    }
                } else if let Some(tab) = self.tab()
                    && tab.view == View::Requests
                    && tab.requests.pane.showing_request()
                {
                    tab.requests.pane = RequestPane::List;
                    tab.requests.focus_selected = true;
                } else if let Some(tab) = self.tab()
                    && tab.view == View::Changes
                {
                    tab.changes_layout.focus_file = tab.changes_layout.can_go_back();
                    tab.changes_layout.pane = ChangesPane::Files;
                } else if let Some(tab) = self.tab()
                    && tab.view == View::History
                {
                    // An expanded commit covers the history and its search.
                    if tab.history_layout.expanded && tab.history_layout.compact {
                        tab.history_layout.show_list();
                    } else if tab.history_layout.expanded {
                        tab.history_layout.expanded = false;
                    } else if tab.history_filter_open {
                        tab.close_history_filter(ctx);
                    }
                }
            }
            C::Open => actions.push(Action::OpenDialog(Dialog::open())),
            C::Clone => actions.push(Action::OpenDialog(Dialog::clone_default(&self.settings))),
            C::Init => actions.push(Action::OpenDialog(Dialog::new_repository(String::new()))),
            C::Settings => actions.push(Action::Settings),
            C::ZoomIn | C::ZoomOut | C::ZoomReset => {
                self.settings.zoom = match command {
                    C::ZoomIn => (self.settings.zoom + 0.1).min(*settings::ZOOM_RANGE.end()),
                    C::ZoomOut => (self.settings.zoom - 0.1).max(*settings::ZOOM_RANGE.start()),
                    _ => Settings::default().zoom,
                };
                apply_zoom(ctx, self.settings.zoom);
            }
            C::Quit => actions.push(Action::Quit),
            // What the palette lists for it now, with the same conditions; nothing when it does not.
            C::CreateHosted
            | C::NextTheme
            | C::CheckUpdates
            | C::WhatsNew
            | C::About
            | C::OpenLogs
            | C::SplitDiff
            | C::BranchHere
            | C::CheckOutCommit
            | C::CherryPick
            | C::RevertCommit
            | C::ResetSoft
            | C::ResetMixed
            | C::ResetHard
            | C::EditCommits
            | C::CopyMessage
            | C::ExportPatches
            | C::FileHistory
            | C::Blame
            | C::OpenFile
            | C::CopyPath
            | C::IgnoreFile
            | C::StopTracking
            | C::DiscardAll
            | C::RebaseDialog
            | C::NewWorktree
            | C::RenameBranch
            | C::UndoLast
            | C::CreateRequest
            | C::OpenTerminal
            | C::OpenFolder
            | C::OpenRepositoryOnForge
            | C::RepositorySettings
            | C::Insights
            | C::Reflog
            | C::Publish
            | C::ForcePush
            | C::AddRemote
            | C::UpdateFromBase
            | C::CleanMerged
            | C::CleanStale
            | C::ForgetWorktrees
            | C::ApplyPatch
            | C::IgnoreRules
            | C::AddSubmodule
            | C::UpdateSubmodules
            | C::FlowInit
            | C::FlowStart
            | C::FlowFinish
            | C::LfsDownload
            | C::LfsFetch
            | C::LfsFiles
            | C::LfsLocks
            | C::ContinueOperation
            | C::AbortOperation => actions.extend(self.listed_action(command)),
            C::PlanNext
            | C::PlanPrev
            | C::PlanPick
            | C::PlanReword
            | C::PlanEdit
            | C::PlanSquash
            | C::PlanFixup
            | C::PlanDrop
            | C::PlanLater
            | C::PlanEarlier => {
                if let Some(Dialog::ReviewCommitRange(form)) = self.dialogs.current_mut() {
                    form.press(command);
                }
            }
            // Settings' own search, with or without a repository open.
            C::Filter if self.settings_screen.is_some() => {
                if let Some(screen) = self.settings_screen.as_mut() {
                    screen.focus_search();
                }
            }
            _ if !has_tab => {}
            C::CloseTab => actions.push(Action::CloseTab(self.active)),
            C::NextTab => actions.push(Action::SwitchTab((self.active + 1) % self.tabs.len())),
            C::PrevTab => actions.push(Action::SwitchTab(
                (self.active + self.tabs.len() - 1) % self.tabs.len(),
            )),
            C::JumpTab(tab) => {
                let tab = usize::from(tab) - 1;
                if tab < self.tabs.len() {
                    actions.push(Action::SwitchTab(tab));
                }
            }
            C::NextPane => crate::panes::step(ctx, true),
            C::PrevPane => crate::panes::step(ctx, false),
            C::Refresh => actions.push(Action::Refresh),
            C::Fetch => actions.push(Action::Fetch),
            C::Pull => actions.push(Action::Pull),
            C::Push => actions.push(Action::Push),
            C::NewBranch => actions.push(Action::OpenDialog(Dialog::new_branch_at(Start::Head))),
            C::Stash => {
                let conflicted =
                    |s: &std::sync::Arc<canopy_core::RepoSnapshot>| !s.status.conflicted.is_empty();
                let snap = self.tabs.get(self.active).and_then(|t| t.snap.as_ref());
                if snap.is_some_and(conflicted) {
                    self.toasts.push(
                        ctx,
                        ToastKind::Info,
                        Topic::Attention,
                        "Changes cannot be stashed yet",
                        toolbar::STASH_CONFLICTS,
                    );
                    return;
                }
                actions.push(Action::OpenDialog(Dialog::Stash {
                    message: String::new(),
                    untracked: true,
                }));
            }
            C::PopStash => {
                if let Some(op) = self.tabs.get(self.active).and_then(toolbar::pop_latest) {
                    actions.push(Action::Op(op));
                }
            }
            C::MergeDialog => {
                if let Some(tab) = self.tabs.get(self.active) {
                    actions.push(Action::OpenDialog(Dialog::Merge {
                        repo: tab.path.clone(),
                        target: String::new(),
                        rebase: false,
                        mode: canopy_core::MergeMode::Default,
                    }));
                }
            }
            C::Commit => {
                if view == Some(View::Changes) {
                    actions.push(Action::Commit);
                }
            }
            // The request list's own filter field takes the caret in the requests view, while
            // there is a list to filter; History's search everywhere else.
            C::Filter
                if view == Some(View::Requests)
                    && self.tabs.get(self.active).is_some_and(
                        |tab| matches!(&tab.requests.list, Some(Ok(rows)) if !rows.is_empty()),
                    ) =>
            {
                if let Some(tab) = self.tab() {
                    tab.requests.focus_filter = true;
                }
            }
            C::Filter => {
                actions.push(Action::SetView(View::History));
                if let Some(tab) = self.tab() {
                    tab.filter_history(ctx);
                }
            }
            C::History => actions.push(Action::SetView(View::History)),
            C::Changes => actions.push(Action::SetView(View::Changes)),
            C::Requests => actions.push(Action::SetView(View::Requests)),
            C::ApproveRequest | C::MergeRequest => {
                if view == Some(View::Requests)
                    && self.settings.hosting_api
                    && let Some(tab) = self.tabs.get(self.active)
                    && let Some((_, forge)) = tab.forge()
                    && let Some(request) = requests::selected_summary(tab)
                {
                    if command == C::ApproveRequest {
                        if let Some(action) = requests::approve_action(tab, request) {
                            actions.push(action);
                        }
                    } else {
                        let details = tab
                            .requests
                            .details
                            .as_ref()
                            .and_then(|details| details.as_ref().ok())
                            .map(std::sync::Arc::as_ref);
                        if let Some(dialog) =
                            requests::merge_confirmation(tab, forge.kind, request, details)
                        {
                            actions.push(Action::OpenDialog(dialog));
                        }
                    }
                }
            }
            C::Down | C::Up | C::PageDown | C::PageUp | C::First | C::Last => {
                let delta = match command {
                    C::Down => 1,
                    C::Up => -1,
                    C::PageDown => PAGE_ROWS,
                    C::PageUp => -PAGE_ROWS,
                    C::First => isize::MIN,
                    _ => isize::MAX,
                };
                // The view's own list moves its selection. Another list or text that has focus (the
                // sidebar, a diff, a commit's files) moves in itself instead.
                let own = self.tabs.get(self.active).map(|tab| match tab.view {
                    View::History => Roving::list_id(("history-rows", &tab.path)),
                    View::Changes => Roving::list_id(("change-files", &tab.path)),
                    View::Requests => Roving::list_id(("request-rows", &tab.path)),
                });
                if own != Roving::focused_list(ctx) && step_focused(ctx, delta) {
                    return;
                }
                if let Some(t) = self.tab() {
                    match t.view {
                        View::History => t.move_commit(delta),
                        View::Changes => t.move_file(delta),
                        View::Requests => t.move_request(delta),
                    }
                }
            }
            C::Tag => {
                if let Some(oid) = self
                    .tabs
                    .get(self.active)
                    .and_then(RepoTab::commit_in_reach)
                {
                    actions.push(Action::OpenDialog(Dialog::NewTag {
                        name: String::new(),
                        target: oid,
                        message: String::new(),
                    }));
                }
            }
            C::SearchChanges => {
                if let Some(repo) = self.tabs.get(self.active).map(|t| t.path.clone()) {
                    actions.push(Action::OpenDialog(Dialog::SearchChanges {
                        repo,
                        query: String::new(),
                        regex: false,
                        searched: false,
                    }));
                }
            }
            C::BisectStart | C::BisectStartFromGood => {
                if let Some(tab) = self.tabs.get(self.active)
                    && tab.trust == RepoTrust::Trusted
                    && tab.running.is_none()
                    && let Some(snap) = &tab.snap
                    && snap.state == canopy_core::RepoState::Clean
                {
                    let good = if command == C::BisectStartFromGood {
                        if tab.view != View::History
                            || tab.commit_in_reach().is_none()
                            || tab.selected_commit == snap.head.oid
                        {
                            return;
                        }
                        tab.selected_commit
                    } else {
                        None
                    };
                    if let Some(start) = history::start_bisect(&tab.path, &snap.head, good) {
                        actions.push(start);
                    }
                }
            }
            C::BisectFirstGood => {
                if let Some(tab) = self
                    .tabs
                    .get(self.active)
                    .filter(|tab| tab.view == View::History)
                    && let Some(good) = tab.commit_in_reach()
                    && let Some(action) = tab.bisect_first_good_action(good)
                {
                    actions.push(action);
                }
            }
            C::BisectMarkGood | C::BisectMarkBad | C::BisectSkip => {
                if let Some(tab) = self.tabs.get(self.active)
                    && let Some(target) = tab.bisect_mark_target()
                {
                    let mark = match command {
                        C::BisectMarkGood => canopy_core::BisectMark::Good,
                        C::BisectMarkBad => canopy_core::BisectMark::Bad,
                        _ => canopy_core::BisectMark::Skip,
                    };
                    actions.push(crate::views::state_banner::mark_bisect(
                        &tab.path, target, mark,
                    ));
                }
            }
            C::BisectReset => {
                if let Some(reset) = self
                    .tabs
                    .get(self.active)
                    .and_then(RepoTab::bisect_reset_action)
                {
                    actions.push(reset);
                }
            }
            C::CopySha => {
                if let Some(oid) = self
                    .tabs
                    .get(self.active)
                    .and_then(RepoTab::commit_in_reach)
                {
                    actions.push(Action::Copy(oid.to_string()));
                }
            }
            C::OpenOnForge => {
                if let Some(t) = self.tabs.get(self.active)
                    && let Some((_, forge)) = t.forge()
                {
                    let url = match (t.view, t.commit_in_reach(), &t.requests.list) {
                        (View::Requests, _, Some(Ok(list))) => t
                            .requests
                            .selected
                            .and_then(|n| list.iter().find(|r| r.number == n))
                            .map_or_else(|| forge.web_url(), |r| r.web_url.clone()),
                        (View::History, Some(oid), _) => forge.commit_url(&oid.to_string()),
                        _ => forge.web_url(),
                    };
                    actions.push(Action::OpenUrl(url));
                }
            }
            C::FocusCommit => {
                if let Some(t) = self.tab() {
                    t.view = View::Changes;
                    t.focus_summary = true;
                }
            }
            C::FocusChangedLine => {
                if let Some(target) = self
                    .tabs
                    .get(self.active)
                    .and_then(FocusChangedLine::for_tab)
                {
                    actions.push(Action::FocusChangedLine(target));
                }
            }
            C::ToggleStage | C::Discard => {
                let Some(t) = self.tabs.get(self.active) else {
                    return;
                };
                let Some(sel) = t.file.clone().filter(|_| t.view == View::Changes) else {
                    return;
                };
                let path = sel.entry.path.clone();
                if command == C::Discard {
                    if sel.source == canopy_core::DiffSource::Unstaged && !sel.conflicted {
                        actions.push(changes::discard_one(
                            &sel.entry,
                            changes::delete_untracked(t),
                        ));
                    }
                } else if sel.source == canopy_core::DiffSource::Staged {
                    actions.push(Action::Op(Op::Unstage(vec![path])));
                } else {
                    // Every file picked with Ctrl-click or Shift-click, else the open one.
                    let mut paths = t.stage_targets();
                    if paths.is_empty() {
                        // Staging a conflicted file calls it resolved, conflict markers and all.
                        let unresolved =
                            |r: &crate::tab::Resolver| r.path != path || r.is_unresolved();
                        if sel.conflicted && t.resolver.as_ref().is_none_or(unresolved) {
                            self.toasts.push(
                                ctx,
                                ToastKind::Info,
                                Topic::Attention,
                                format!("{path} still has conflicts"),
                                "Choose a version for each one, then mark the file resolved.",
                            );
                            return;
                        }
                        paths.push(path);
                    }
                    actions.push(Action::Op(Op::Stage(paths)));
                }
            }
            C::NextConflict
            | C::PrevConflict
            | C::TakeOurs
            | C::TakeTheirs
            | C::TakeBoth
            | C::TakeBothTheirsFirst
            | C::TakeBase
            | C::EditConflict
            | C::ClearChoice => {
                if let Some(r) = self
                    .tabs
                    .get_mut(self.active)
                    .filter(|t| {
                        t.view == View::Changes
                            // A choice is never made on a conflict that is not on screen.
                            && (!t.changes_layout.compact
                                || t.changes_layout.pane == ChangesPane::Diff)
                            && t.file.as_ref().zip(t.resolver.as_ref()).is_some_and(
                                |(file, resolver)| {
                                    file.conflicted && file.entry.path == resolver.path
                                },
                            )
                    })
                    .and_then(|t| t.resolver.as_mut())
                {
                    match command {
                        C::NextConflict => r.move_focus(1),
                        C::PrevConflict => r.move_focus(-1),
                        C::TakeOurs => r.choose(canopy_core::Choice::Ours),
                        C::TakeTheirs => r.choose(canopy_core::Choice::Theirs),
                        C::TakeBoth => r.choose(canopy_core::Choice::OursThenTheirs),
                        C::TakeBothTheirsFirst => r.choose(canopy_core::Choice::TheirsThenOurs),
                        C::TakeBase => r.choose(canopy_core::Choice::Base),
                        C::EditConflict => r.edit_focused(),
                        _ => r.clear_focused(),
                    }
                }
            }
            C::StageAll => {
                if view == Some(View::Changes) {
                    actions.push(Action::Op(Op::StageAll));
                }
            }
            C::UnstageAll => {
                if let Some(tab) = self.tabs.get(self.active)
                    && tab.view == View::Changes
                {
                    actions.push(changes::unstage_all(tab));
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn run(app: &mut CanopyApp, command: Command) -> Vec<Action> {
        let ctx = egui::Context::default();
        let mut actions = Vec::new();
        app.command(&ctx, command, &mut actions);
        actions
    }

    fn requests_tab(rows: usize) -> RepoTab {
        use crate::worker::Worker;
        use canopy_hosting::RequestState;
        let (worker, _, _) = Worker::detached();
        let mut tab = RepoTab::with_worker(
            PathBuf::from("fixture"),
            100,
            settings::DiffPrefs::default(),
            worker,
        );
        tab.view = View::Requests;
        tab.forges = vec![(
            "origin".to_owned(),
            canopy_core::forge::Forge::parse("https://github.com/acme/widgets.git", &[])
                .expect("a GitHub remote"),
        )];
        let list: Vec<RequestSummary> = (1..=rows as u64)
            .map(|number| RequestSummary {
                number,
                title: format!("Request {number}"),
                author: "ann".into(),
                state: RequestState::Open,
                draft: false,
                source_branch: format!("topic-{number}"),
                target_branch: "main".into(),
                from_fork: false,
                created_at: 0,
                updated_at: 1_000 - i64::try_from(number).unwrap_or(0),
                web_url: String::new(),
                labels: Vec::new(),
                description: String::new(),
                comment_count: None,
                rollup: None,
            })
            .collect();
        tab.requests.list = Some(Ok(list.into()));
        tab.requests.selected = Some(1);
        tab.snap = Some(std::sync::Arc::new(canopy_core::RepoSnapshot {
            common_dir: PathBuf::from("/fixture/.git"),
            ..Default::default()
        }));
        tab
    }

    #[test]
    fn bisect_start_keys_open_the_same_scoped_confirmation() {
        let mut app = test_app();
        let mut tab = requests_tab(0);
        tab.trust = RepoTrust::Trusted;
        tab.view = View::History;
        let oid = canopy_core::Oid::from_bytes(&[1; 20]).expect("bad");
        let picked = canopy_core::Oid::from_bytes(&[2; 20]).expect("good");
        let head = canopy_core::HeadInfo {
            branch: Some("main".into()),
            oid: Some(oid),
            detached: false,
        };
        tab.snap = Some(std::sync::Arc::new(canopy_core::RepoSnapshot {
            head: head.clone(),
            ..Default::default()
        }));
        let repo = tab.path.clone();
        tab.selected_commit = Some(picked);
        app.tabs.push(tab);

        for (key, expected_good) in [
            (Command::BisectStart, None),
            (Command::BisectStartFromGood, Some(picked)),
        ] {
            let actions = run(&mut app, key);
            assert!(
                matches!(actions.as_slice(), [Action::OpenDialog(Dialog::Confirm {
                repo: worktree,
                op: Op::StartBisect { expected, good },
                ..
            })] if worktree == &repo && expected == &head && *good == expected_good),
                "{actions:?}"
            );
        }
        assert!(
            run(&mut app, Command::BisectReset).is_empty(),
            "no active session"
        );
        assert!(
            run(&mut app, Command::BisectMarkBad).is_empty(),
            "no candidate"
        );
        app.tabs[0].view = View::Changes;
        assert!(
            run(&mut app, Command::BisectStartFromGood).is_empty(),
            "requires a History selection"
        );
        app.tabs[0].trust = RepoTrust::Untrusted;
        assert!(run(&mut app, Command::BisectStart).is_empty());
    }

    /// The commit behind a search with no result is out of sight, so no key acts on it.
    #[test]
    fn commit_keys_leave_a_hidden_commit_alone() {
        let mut app = test_app();
        let mut tab = requests_tab(0);
        tab.trust = RepoTrust::Trusted;
        tab.view = View::History;
        tab.snap = Some(std::sync::Arc::new(canopy_core::RepoSnapshot {
            head: canopy_core::HeadInfo {
                branch: Some("main".into()),
                oid: canopy_core::Oid::from_bytes(&[1; 20]).ok(),
                detached: false,
            },
            ..Default::default()
        }));
        tab.selected_commit = canopy_core::Oid::from_bytes(&[2; 20]).ok();
        app.tabs.push(tab);
        let keys = [Command::Tag, Command::BisectStartFromGood, Command::CopySha];
        for key in keys {
            assert_eq!(run(&mut app, key).len(), 1, "{key:?} on a commit in view");
        }
        app.tabs[0].filter = "no such commit".into();
        app.tabs[0].filtered_rows();
        for key in keys {
            let actions = run(&mut app, key);
            assert!(
                actions.is_empty(),
                "{key:?} on a hidden commit: {actions:?}"
            );
        }
        if let [Action::OpenUrl(url)] = run(&mut app, Command::OpenOnForge).as_slice() {
            assert!(!url.contains("0202020"), "{url}");
        }
    }

    #[test]
    fn escape_returns_from_a_request_to_its_row_without_losing_a_draft() {
        let mut app = test_app();
        app.tabs.push(requests_tab(3));
        let r = &mut app.tabs[0].requests;
        r.pane = RequestPane::Expanded;
        r.selected = Some(2);
        r.comment = "Draft".into();
        run(&mut app, Command::Dismiss);
        let r = &app.tabs[0].requests;
        assert_eq!(r.pane, RequestPane::List);
        assert!(r.focus_selected);
        assert_eq!(r.selected, Some(2));
        assert_eq!(r.comment, "Draft");
    }

    #[test]
    fn the_filter_key_focuses_the_request_filter_while_there_is_a_list() {
        let mut app = test_app();
        app.tabs.push(requests_tab(3));
        assert!(run(&mut app, Command::Filter).is_empty());
        assert!(
            app.tabs[0].requests.focus_filter,
            "the field takes the caret"
        );
        assert_eq!(
            app.tabs[0].view,
            View::Requests,
            "History's search stays closed"
        );
        assert!(!app.tabs[0].history_filter_open);

        // Nothing to filter: the key does what it does in the other views.
        let mut app = test_app();
        app.tabs.push(requests_tab(0));
        let actions = run(&mut app, Command::Filter);
        assert!(!app.tabs[0].requests.focus_filter);
        assert!(
            actions
                .iter()
                .any(|a| matches!(a, Action::SetView(View::History))),
            "{actions:?}"
        );
    }

    #[test]
    fn typing_in_the_request_filter_fires_no_shortcut_and_reaches_the_field() {
        let ctx = egui::Context::default();
        crate::ui::fonts::install(&ctx);
        theme::apply(&ctx, ThemeId::Midnight, theme::Appearance::STILL);
        let mut app = test_app();
        app.tabs.push(requests_tab(3));
        let draw = |app: &mut CanopyApp, events: Vec<egui::Event>| {
            let mut actions = Vec::new();
            let mut out = ctx.run_ui(
                egui::RawInput {
                    screen_rect: Some(egui::Rect::from_min_size(
                        egui::Pos2::ZERO,
                        egui::vec2(1000.0, 700.0),
                    )),
                    events,
                    ..Default::default()
                },
                |ui| {
                    app.keyboard(ui, &mut actions);
                    let tab = &mut app.tabs[0];
                    requests::show(ui, tab, true, &mut actions);
                },
            );
            out.textures_delta.clear();
            actions
        };
        draw(&mut app, Vec::new());
        assert!(run(&mut app, Command::Filter).is_empty());
        draw(&mut app, Vec::new());
        draw(&mut app, Vec::new());
        assert!(
            !app.tabs[0].requests.focus_filter,
            "the field took the request"
        );
        // J would select the next request outside a text field.
        let typed = vec![
            egui::Event::Key {
                key: egui::Key::J,
                physical_key: None,
                pressed: true,
                repeat: false,
                modifiers: egui::Modifiers::NONE,
            },
            egui::Event::Text("j".into()),
        ];
        let queued = draw(&mut app, typed);
        assert_eq!(app.tabs[0].requests.selected, Some(1), "no bare key fired");
        assert_eq!(
            app.tabs[0].request_view.text, "j",
            "the text reached the field"
        );
        assert!(
            queued.iter().any(|a| matches!(
                a,
                Action::RememberRequestView { view, .. } if view.text == "j"
            )),
            "the typed filter is queued for saving: {queued:?}"
        );
    }

    #[test]
    fn conflict_shortcuts_leave_a_hidden_resolution_draft_untouched() {
        use crate::tab::{FileSelection, Resolver};
        use crate::worker::Worker;
        use canopy_core::{ChangeKind, Choice, ConflictFile, DiffSource, FileEntry};
        let mut app = test_app();
        let (worker, _, _) = Worker::detached();
        let mut tab = RepoTab::with_worker(
            PathBuf::from("fixture"),
            100,
            settings::DiffPrefs::default(),
            worker,
        );
        tab.view = View::Changes;
        let mut resolver = Resolver::new("conflict.txt".into());
        resolver.reload(
            None,
            Ok(std::sync::Arc::new(ConflictFile::parse(
                "<<<<<<< ours\na\n=======\nb\n>>>>>>> theirs\n",
            ))),
        );
        resolver.choices[0] = Some(Choice::Custom("saved choice".into()));
        resolver.editing = Some((0, "unfinished text".into()));
        tab.resolver = Some(resolver);
        tab.file = Some(FileSelection {
            source: DiffSource::Unstaged,
            entry: FileEntry {
                path: "ordinary.txt".into(),
                old_path: None,
                kind: ChangeKind::Modified,
                additions: 0,
                deletions: 0,
                lfs: false,
                old_mode: None,
                new_mode: None,
            },
            conflicted: false,
        });
        app.tabs.push(tab);
        run(&mut app, Command::ClearChoice);
        let resolver = app.tabs[0].resolver.as_ref().expect("hidden draft");
        assert_eq!(
            resolver.choices,
            vec![Some(Choice::Custom("saved choice".into()))]
        );
        assert_eq!(resolver.editing, Some((0, "unfinished text".into())));

        let file = app.tabs[0].file.as_mut().expect("selected file");
        file.conflicted = true;
        file.entry.path = "conflict.txt".into();
        run(&mut app, Command::ClearChoice);
        let resolver = app.tabs[0].resolver.as_ref().expect("visible resolver");
        assert_eq!(resolver.choices, vec![None]);
        assert_eq!(resolver.editing, None);
    }

    /// The stage key on a conflicted file stages it only once no conflict marker is left.
    #[test]
    fn the_stage_key_leaves_an_unresolved_file_alone() {
        use crate::tab::{FileSelection, Resolver};
        use crate::worker::Worker;
        use canopy_core::{ChangeKind, ConflictFile, ConflictKind, DiffSource, FileEntry};
        let mut app = test_app();
        let (worker, _, _) = Worker::detached();
        let mut tab = RepoTab::with_worker(
            PathBuf::from("fixture"),
            100,
            settings::DiffPrefs::default(),
            worker,
        );
        tab.view = View::Changes;
        tab.file = Some(FileSelection {
            source: DiffSource::Unstaged,
            entry: FileEntry {
                path: "conflict.txt".into(),
                old_path: None,
                kind: ChangeKind::Conflicted,
                additions: 0,
                deletions: 0,
                lfs: false,
                old_mode: None,
                new_mode: None,
            },
            conflicted: true,
        });
        app.tabs.push(tab);
        let mut stages = |kind, text: Option<&str>| {
            let mut resolver = Resolver::new("conflict.txt".into());
            if let Some(text) = text {
                let file = std::sync::Arc::new(ConflictFile::parse(text));
                resolver.reload(Some(kind), Ok(file));
            }
            app.tabs[0].resolver = Some(resolver);
            !run(&mut app, Command::ToggleStage).is_empty()
        };
        let marked = "<<<<<<< ours\na\n=======\nb\n>>>>>>> theirs\n";
        assert!(!stages(ConflictKind::BothModified, None), "still loading");
        assert!(!stages(ConflictKind::BothModified, Some(marked)));
        assert!(!stages(ConflictKind::DeletedByThem, Some("a\n")));
        assert!(stages(ConflictKind::BothModified, Some("a\n")));
    }

    fn key(key: egui::Key, physical: egui::Key, pressed: bool) -> egui::Event {
        egui::Event::Key {
            key,
            physical_key: Some(physical),
            pressed,
            repeat: false,
            modifiers: egui::Modifiers::NONE,
        }
    }

    /// `?` typed with Shift let go before the key is released: every press is a new one.
    #[test]
    fn a_key_is_released_as_what_it_was_pressed_as() {
        use egui::Key;
        let ctx = egui::Context::default();
        let mut fixes = InputFixes::default();
        for _ in 0..3 {
            let mut fresh = false;
            for event in [
                key(Key::Questionmark, Key::Slash, true),
                key(Key::Slash, Key::Slash, false),
            ] {
                let mut raw = egui::RawInput {
                    events: vec![event],
                    ..Default::default()
                };
                fixes.apply(&ctx, None, &mut raw);
                let mut output = ctx.run_ui(raw, |ui| {
                    fresh |= ui.input(|i| {
                        i.events.iter().any(|e| {
                            matches!(
                                e,
                                egui::Event::Key {
                                    key: Key::Questionmark,
                                    pressed: true,
                                    repeat: false,
                                    ..
                                }
                            )
                        })
                    });
                });
                output.textures_delta.clear();
            }
            assert!(fresh);
            assert!(ctx.input(|i| i.keys_down.is_empty()));
        }
    }

    /// The second click of a double click on a dialog's button ends with the dialog; the next
    /// click, or one elsewhere, counts.
    #[test]
    fn a_double_click_does_not_reach_what_a_dialog_covered() {
        use crate::ui::legal::Pending;
        let at = egui::pos2(40.0, 40.0);
        let button = |pos, pressed| egui::Event::PointerButton {
            pos,
            button: egui::PointerButton::Primary,
            pressed,
            modifiers: egui::Modifiers::NONE,
        };
        let away = egui::pos2(200.0, 40.0);
        let consent = |step| Dialog::Consent {
            step,
            updated: false,
            reading: None,
        };
        let confirm = |title: &str| Dialog::Confirm {
            title: title.into(),
            body: String::new(),
            confirm: String::new(),
            danger: false,
            op: Op::StageAll,
            repo: PathBuf::new(),
        };
        for (next, second, passes) in [
            (None, at, 0),
            (Some(confirm("Another question")), at, 0),
            (Some(consent(Pending::CrashReports)), at, 0),
            (Some(consent(Pending::Terms)), at, 2),
            (None, away, 2),
        ] {
            let ctx = egui::Context::default();
            let mut fixes = InputFixes::default();
            let mut feed = |dialog: Option<&Dialog>, events: Vec<egui::Event>| {
                let mut raw = egui::RawInput {
                    events,
                    ..Default::default()
                };
                fixes.apply(&ctx, dialog, &mut raw);
                let passed = raw.events.len();
                ctx.run_ui(raw, |_| {}).textures_delta.clear();
                passed
            };
            let first = consent(Pending::Terms);
            assert_eq!(feed(Some(&first), vec![button(at, true)]), 1);
            assert_eq!(feed(Some(&first), vec![button(at, false)]), 1);
            let click = |pos| vec![button(pos, true), button(pos, false)];
            assert_eq!(feed(next.as_ref(), click(second)), passes);
            assert_eq!(feed(next.as_ref(), click(at)), 2);
        }
    }

    #[test]
    fn the_stage_key_stages_every_selected_unstaged_file() {
        use crate::tab::FileSelection;
        use crate::worker::Worker;
        use canopy_core::{ChangeKind, DiffSource, FileEntry};
        let entry = |path: &str| FileEntry {
            path: path.into(),
            old_path: None,
            kind: ChangeKind::Modified,
            additions: 0,
            deletions: 0,
            lfs: false,
            old_mode: None,
            new_mode: None,
        };
        let mut app = test_app();
        let (worker, _, _) = Worker::detached();
        let mut tab = RepoTab::with_worker(
            PathBuf::from("fixture"),
            100,
            settings::DiffPrefs::default(),
            worker,
        );
        tab.view = View::Changes;
        let mut snap = canopy_core::RepoSnapshot::default();
        snap.status.unstaged = vec![entry("a.rs"), entry("b.rs"), entry("c.rs")];
        tab.snap = Some(std::sync::Arc::new(snap));
        tab.file = Some(FileSelection {
            source: DiffSource::Unstaged,
            entry: entry("a.rs"),
            conflicted: false,
        });
        app.tabs.push(tab);
        let staged = |app: &mut CanopyApp| match run(app, Command::ToggleStage).as_slice() {
            [Action::Op(Op::Stage(paths))] => paths.clone(),
            other => panic!("one Stage expected, got {other:?}"),
        };
        assert_eq!(staged(&mut app), ["a.rs"]);
        app.tabs[0].marked.insert("c.rs".into());
        assert_eq!(staged(&mut app), ["a.rs", "c.rs"]);
    }

    /// Shift+F10 is in the keymap table for the cheatsheet, but the focused row opens its menu
    /// itself: the keyboard table must leave the key press for the widget.
    #[test]
    fn shift_f10_is_left_for_the_focused_row() {
        let mut app = test_app();
        let ctx = egui::Context::default();
        let raw = egui::RawInput {
            events: vec![egui::Event::Key {
                key: egui::Key::F10,
                physical_key: None,
                pressed: true,
                repeat: false,
                modifiers: egui::Modifiers::SHIFT,
            }],
            ..Default::default()
        };
        let mut actions = Vec::new();
        let mut left = false;
        let mut output = ctx.run_ui(raw, |ui| {
            app.keyboard(ui, &mut actions);
            left = ui.ctx().input(|i| {
                i.events.iter().any(|e| {
                    matches!(
                        e,
                        egui::Event::Key {
                            key: egui::Key::F10,
                            ..
                        }
                    )
                })
            });
        });
        output.textures_delta.clear();
        assert!(left, "the table consumed Shift+F10 before the row saw it");
        assert!(actions.is_empty(), "{actions:?}");
    }

    /// #189: zoom works under a modal (the palette, Settings, a dialog) so its text can be
    /// enlarged, and Ctrl+Q quits as the window's close button does; commands that act on a
    /// repository stay blocked there.
    /// The commit editor's keys are the views' keys too: under its dialog they reach only the
    /// plan, and without it only the view.
    #[test]
    fn the_commit_editors_keys_work_only_in_its_dialog() {
        use crate::ui::kit::testkit::{frame, key_with};
        use egui::{Key, Modifiers};
        let ctx = crate::ui::kit::testkit::ctx();
        let oid = |byte| canopy_core::Oid::from_bytes(&[byte; 20]).expect("ID");
        let head = canopy_core::HeadInfo {
            branch: Some("main".into()),
            oid: Some(oid(2)),
            detached: false,
        };
        let mut app = test_app();
        app.tabs.push(test_tab(canopy_core::RepoSnapshot {
            head: head.clone(),
            ..canopy_core::RepoSnapshot::default()
        }));
        let (worker, _events, jobs) = crate::worker::Worker::detached();
        app.tabs[0].worker = worker;
        let keys = [
            (Key::F, Modifiers::NONE),
            (Key::P, Modifiers::NONE),
            (Key::D, Modifiers::NONE),
            (Key::ArrowDown, Modifiers::COMMAND),
        ];
        let press = |app: &mut CanopyApp| {
            let mut actions = Vec::new();
            for (key, modifiers) in keys {
                frame(&ctx, key_with(key, modifiers), |ui| {
                    app.keyboard(ui, &mut actions);
                });
            }
            actions
        };
        assert!(
            matches!(
                press(&mut app).as_slice(),
                [Action::Fetch, Action::Pull, ..]
            ),
            "the view's keys"
        );
        let form = dialogs::ReviewRangeForm::open(&app.tabs[0], head, oid(1)).expect("a form");
        app.dialogs.open(Dialog::ReviewCommitRange(Box::new(form)));
        let actions = press(&mut app);
        assert!(actions.is_empty(), "nothing under the dialog: {actions:?}");
        assert!(
            jobs.try_iter()
                .all(|job| matches!(job, Job::ReviewCommitRange { .. }))
        );
    }

    #[test]
    fn zoom_and_quit_work_under_a_modal_and_repository_commands_do_not() {
        use crate::ui::kit::testkit::{frame, key_with};
        use egui::{Key, Modifiers};
        for settings_open in [false, true] {
            let ctx = crate::ui::kit::testkit::ctx();
            let mut app = test_app();
            app.settings.zoom = 1.9;
            app.tabs
                .push(test_tab(canopy_core::RepoSnapshot::default()));
            if settings_open {
                app.settings_screen =
                    Some(SettingsScreen::at(settings_screen::Section::Appearance));
            } else {
                app.palette.open = true;
            }
            let mut press = |k: Key, modifiers: Modifiers| {
                let mut actions = Vec::new();
                frame(&ctx, key_with(k, modifiers), |ui| {
                    app.keyboard(ui, &mut actions);
                });
                actions
            };
            press(Key::Equals, Modifiers::COMMAND);
            press(Key::Equals, Modifiers::COMMAND);
            let shift = Modifiers::COMMAND | Modifiers::SHIFT;
            let fetch = press(Key::F, shift);
            let quit = press(Key::Q, Modifiers::COMMAND);
            let zoomed = app.settings.zoom;
            assert_eq!(zoomed, 2.0, "Ctrl+= must stop at 200%");
            assert!(fetch.is_empty(), "Fetch stays blocked: {fetch:?}");
            assert!(matches!(quit.as_slice(), [Action::Quit]), "{quit:?}");
            let mut press = |k: Key, modifiers: Modifiers| {
                frame(&ctx, key_with(k, modifiers), |ui| {
                    app.keyboard(ui, &mut Vec::new());
                });
            };
            press(Key::Num0, Modifiers::COMMAND);
            assert!(
                (app.settings.zoom - 1.0).abs() < f32::EPSILON,
                "Ctrl+0 reset it"
            );
        }
    }

    /// review-views-1: the find shortcut reaches Settings' search on the welcome screen too.
    #[test]
    fn settings_search_takes_the_find_shortcut_with_no_repository_open() {
        let mut app = test_app();
        app.settings_screen = Some(SettingsScreen::at(settings_screen::Section::Appearance));
        let actions = run(&mut app, Command::Filter);
        assert!(actions.is_empty(), "{actions:?}");
        assert!(
            app.settings_screen
                .as_ref()
                .is_some_and(SettingsScreen::search_focus_pending),
            "the search field takes the caret"
        );
    }

    #[test]
    fn app_escape_returns_focus_to_the_dialog_trigger_each_time() {
        let ctx = egui::Context::default();
        crate::ui::fonts::install(&ctx);
        let mut app = test_app();
        let mut trigger = egui::Id::NULL;
        let mut draw = |events| {
            frame(&ctx, events, |ui| {
                app.keyboard(ui, &mut Vec::new());
                let button = crate::ui::kit::Button::new("Stash").show(ui);
                trigger = button.id;
                if button.clicked() {
                    app.dialogs.open(Dialog::Stash {
                        message: String::new(),
                        untracked: true,
                    });
                }
                if let Some(dialog) = app.dialogs.current() {
                    let _ = crate::ui::kit::overlay::Dialog::new(dialogs::salt(dialog))
                        .title("Stash changes")
                        .initial_focus(crate::ui::kit::overlay::InitialFocus::Body)
                        .body(|ui| {
                            ui.text_edit_singleline(&mut String::new());
                        })
                        .footer(|f| {
                            f.cancel().confirm("Stash");
                        })
                        .show(ui.ctx());
                }
            });
            (trigger, app.dialogs.current().is_some())
        };
        draw(Vec::new());
        let (trigger, _) = draw(crate::ui::kit::testkit::key(egui::Key::Tab));
        for _ in 0..2 {
            assert!(
                draw(crate::ui::kit::testkit::key(egui::Key::Enter)).1,
                "trigger opens the dialog"
            );
            draw(Vec::new());
            assert!(
                !draw(crate::ui::kit::testkit::key(egui::Key::Escape)).1,
                "app handler closes it"
            );
            draw(Vec::new());
            draw(Vec::new());
            assert_eq!(ctx.memory(egui::Memory::focused), Some(trigger));
        }
    }

    /// Escape closes the topmost thing first: the cheatsheet, the palette, a dialog, then a
    /// search in Settings, then Settings itself.
    #[test]
    fn escape_closes_the_topmost_overlay_first() {
        let mut app = test_app();
        app.settings_screen = Some(SettingsScreen::searching("theme"));
        app.dialogs.open(Dialog::open());
        app.palette.open = true;
        app.cheatsheet.open = true;
        run(&mut app, Command::Dismiss);
        assert!(!app.cheatsheet.open && app.palette.open);
        run(&mut app, Command::Dismiss);
        assert!(!app.palette.open && app.dialogs.current().is_some());
        run(&mut app, Command::Dismiss);
        assert!(app.dialogs.current().is_none() && app.settings_screen.is_some());
        run(&mut app, Command::Dismiss);
        assert!(
            app.settings_screen.is_some(),
            "the first Escape in Settings clears its search"
        );
        run(&mut app, Command::Dismiss);
        assert!(app.settings_screen.is_none());
    }

    /// An expanded commit covers the history and its search, so Escape comes back to them first.
    #[test]
    fn escape_leaves_an_expanded_commit_before_the_search() {
        let mut app = test_app();
        let mut tab = test_tab(canopy_core::RepoSnapshot::default());
        tab.view = View::History;
        tab.history_layout.expanded = true;
        tab.history_filter_open = true;
        app.tabs.push(tab);
        let ctx = egui::Context::default();
        let press = |app: &mut CanopyApp| {
            let mut actions = Vec::new();
            let esc = crate::ui::kit::testkit::key(egui::Key::Escape);
            frame(&ctx, esc, |ui| app.keyboard(ui, &mut actions));
        };
        press(&mut app);
        assert!(!app.tabs[0].history_layout.expanded && app.tabs[0].history_filter_open);
        press(&mut app);
        assert!(!app.tabs[0].history_filter_open);
    }

    /// usersim2 N1: with a menu open over a dialog (a link's context menu in the legal reader),
    /// the first Escape closes the menu only; the next one dismisses the dialog.
    #[test]
    fn escape_closes_an_open_menu_before_the_dialog_behind_it() {
        let mut app = test_app();
        app.dialogs.open(Dialog::open());
        let ctx = egui::Context::default();
        let esc = || crate::ui::kit::testkit::key(egui::Key::Escape);
        // As the app draws: the keyboard table first, then the interface with the menu.
        let run = |app: &mut CanopyApp, events: Vec<egui::Event>, open: bool| {
            let mut actions = Vec::new();
            frame(&ctx, events, |ui| {
                app.keyboard(ui, &mut actions);
                let button = ui.button("Row");
                let _ = egui::Popup::menu(&button)
                    .open_memory(open.then_some(egui::SetOpenCommand::Bool(true)))
                    .show(|ui| ui.label("Copy link"));
            });
        };
        run(&mut app, Vec::new(), true);
        run(&mut app, Vec::new(), false);
        assert!(egui::Popup::is_any_open(&ctx), "the menu is open");
        run(&mut app, esc(), false);
        assert!(
            !egui::Popup::is_any_open(&ctx),
            "the first Escape closes the menu"
        );
        assert!(app.dialogs.current().is_some(), "and leaves the dialog");
        run(&mut app, esc(), false);
        assert!(
            app.dialogs.current().is_none(),
            "the next Escape dismisses the dialog"
        );
    }

    fn frame(ctx: &egui::Context, events: Vec<egui::Event>, f: impl FnMut(&mut egui::Ui)) {
        let mut f = f;
        let mut out = ctx.run_ui(
            egui::RawInput {
                events,
                ..Default::default()
            },
            |ui| f(ui),
        );
        out.textures_delta.clear();
    }

    /// Runs `keyboard` for one frame in which `key` is pressed while the widget `focused` built by
    /// `build` has keyboard focus.
    fn keyboard_with_focus(
        app: &mut CanopyApp,
        key: egui::Key,
        build: impl Fn(&mut egui::Ui) -> egui::Id,
    ) -> Vec<Action> {
        let ctx = egui::Context::default();
        let mut focused = None;
        // The first frame builds the widget and gives it focus; the key arrives in the second.
        frame(&ctx, Vec::new(), |ui| {
            let id = build(ui);
            ui.memory_mut(|m| m.request_focus(id));
            focused = Some(id);
        });
        frame(&ctx, Vec::new(), |ui| {
            build(ui);
        });
        assert_eq!(
            ctx.memory(egui::Memory::focused),
            focused,
            "the widget has focus"
        );
        let mut actions = Vec::new();
        let press = egui::Event::Key {
            key,
            physical_key: Some(key),
            pressed: true,
            repeat: false,
            modifiers: egui::Modifiers::NONE,
        };
        frame(&ctx, vec![press], |ui| {
            build(ui);
            app.keyboard(ui, &mut actions);
        });
        actions
    }

    #[test]
    fn the_configured_diff_focus_key_uses_the_contextual_palette_action() {
        use canopy_core::{
            ChangeKind, DiffLine, DiffSource, FileDiff, FileEntry, Hunk, LineKind, WorkingStatus,
        };
        use std::collections::BTreeMap;
        use std::sync::Arc;

        keymap::apply_saved(&BTreeMap::new());
        let mut app = test_app();
        let entry = FileEntry {
            path: "changed.txt".into(),
            old_path: None,
            kind: ChangeKind::Modified,
            additions: 1,
            deletions: 0,
            lfs: false,
            old_mode: None,
            new_mode: None,
        };
        let mut tab = test_tab(canopy_core::RepoSnapshot {
            status: WorkingStatus {
                unstaged: vec![entry.clone()],
                ..Default::default()
            },
            ..Default::default()
        });
        tab.view = View::Changes;
        tab.file = Some(crate::tab::FileSelection {
            source: DiffSource::Unstaged,
            entry,
            conflicted: false,
        });
        let diff = Arc::new(FileDiff {
            path: "changed.txt".into(),
            kind: Some(ChangeKind::Modified),
            hunks: vec![Hunk {
                header: "@@ -0,0 +1 @@".into(),
                old_start: 0,
                old_lines: 0,
                new_start: 1,
                new_lines: 1,
                lines: vec![DiffLine {
                    kind: LineKind::Added,
                    old_no: None,
                    new_no: Some(1),
                    text: "new line".into(),
                }],
            }],
            ..Default::default()
        });
        tab.diff = Some(Arc::clone(&diff));
        tab.diff_layout = Some(crate::views::diff::DiffLayout::new(diff, false));
        app.tabs.push(tab);

        let id = "FocusChangedLine.Changes";
        let row = keymap::binding_by_id(id).expect("Settings keyboard row");
        assert!(keymap::listed_here(row), "one cheatsheet row");
        assert!(row.current_chords().is_empty(), "no shipped key");
        let palette_hint = |app: &CanopyApp| {
            app.palette_entries()
                .into_iter()
                .find_map(|(entry, action)| {
                    (entry.label == "Focus first changed line"
                        && matches!(action, Action::FocusChangedLine(_)))
                    .then_some(entry.shortcut)
                })
        };
        assert_eq!(palette_hint(&app).as_deref(), Some(""));
        let press = |app: &mut CanopyApp| {
            let ctx = egui::Context::default();
            let events = crate::ui::kit::testkit::key(egui::Key::V);
            let mut actions = Vec::new();
            let mut retained = false;
            frame(&ctx, events.clone(), |ui| {
                app.keyboard(ui, &mut actions);
                retained = ui.input(|i| i.events.contains(&events[0]));
            });
            (actions, retained)
        };
        assert!(matches!(press(&mut app), (actions, true) if actions.is_empty()));

        keymap::apply_saved(&BTreeMap::from([(id.to_owned(), "V".to_owned())]));
        assert_eq!(palette_hint(&app).as_deref(), Some("v"));
        assert!(matches!(press(&mut app), (actions, false)
            if matches!(actions.as_slice(), [Action::FocusChangedLine(_)])));
        assert!(
            app.tabs[0].line_sel.is_none(),
            "the key only requests focus"
        );
        assert!(
            keyboard_with_focus(&mut app, egui::Key::V, |ui| {
                ui.text_edit_singleline(&mut String::new()).id
            })
            .is_empty(),
            "typing the configured letter does not run the command"
        );
        app.palette.open = true;
        assert!(matches!(press(&mut app), (actions, true) if actions.is_empty()));
        app.palette.open = false;
        app.tabs[0].view = View::History;
        assert!(matches!(press(&mut app), (actions, true) if actions.is_empty()));
        app.tabs[0].view = View::Changes;

        keymap::apply_saved(&BTreeMap::from([(
            id.to_owned(),
            keymap::UNBOUND.to_owned(),
        )]));
        assert_eq!(palette_hint(&app).as_deref(), Some(""));
        assert!(matches!(press(&mut app), (actions, true) if actions.is_empty()));
        keymap::apply_saved(&BTreeMap::from([(id.to_owned(), "V".to_owned())]));
        app.tabs[0].reload_diff();
        assert!(palette_hint(&app).is_none());
        assert!(matches!(press(&mut app), (actions, true) if actions.is_empty()));
        keymap::apply_saved(&BTreeMap::new());
    }

    /// usersim F2: a button left focused (the bell after Esc closes the center) keeps Space, Enter
    /// and the arrows for itself but must not swallow the bare repository keys.
    #[test]
    fn a_focused_button_leaves_the_bare_repository_keys_working() {
        let button = |ui: &mut egui::Ui| ui.button("Bell").id;
        let mut app = test_app();
        app.tabs
            .push(test_tab(canopy_core::RepoSnapshot::default()));
        let actions = keyboard_with_focus(&mut app, egui::Key::F, button);
        assert!(matches!(actions.as_slice(), [Action::Fetch]), "{actions:?}");
        let actions = keyboard_with_focus(&mut app, egui::Key::P, button);
        assert!(matches!(actions.as_slice(), [Action::Pull]), "{actions:?}");
        // The arrows and Space stay with the button.
        for key in [egui::Key::ArrowDown, egui::Key::Space, egui::Key::Enter] {
            let actions = keyboard_with_focus(&mut app, key, button);
            assert!(actions.is_empty(), "{key:?} fired {actions:?}");
        }
    }

    /// Letters typed into an open list jump to an option (type-ahead): they are not the bare
    /// repository keys (`s` stashes, `m` merges), and the text event stays for the list.
    #[test]
    fn letters_typed_into_an_open_select_are_not_repository_keys() {
        use crate::ui::kit::testkit::{frame, key};
        let ctx = crate::ui::kit::testkit::ctx();
        let options = [(0_u8, "Merge"), (1, "Squash"), (2, "Rebase")];
        let mut value = 0_u8;
        let mut trigger = egui::Id::NULL;
        let mut show = |ui: &mut egui::Ui| {
            trigger = crate::ui::kit::select::Select::new(&mut value, &options)
                .id_salt("method")
                .show(ui)
                .id;
            trigger
        };
        let mut app = test_app();
        app.tabs
            .push(test_tab(canopy_core::RepoSnapshot::default()));
        frame(&ctx, Vec::new(), |ui| {
            let id = show(ui);
            ui.memory_mut(|m| m.request_focus(id));
        });
        frame(&ctx, Vec::new(), |ui| {
            show(ui);
        });
        frame(&ctx, key(egui::Key::ArrowDown), |ui| {
            show(ui);
        });
        frame(&ctx, Vec::new(), |ui| {
            show(ui);
        });
        assert!(egui::Popup::is_any_open(&ctx), "the list is open");
        let mut events = key(egui::Key::S);
        events.push(egui::Event::Text("s".into()));
        let mut actions = Vec::new();
        let mut text_left = false;
        frame(&ctx, events, |ui| {
            app.keyboard(ui, &mut actions);
            text_left = ui.input(|i| {
                i.events
                    .iter()
                    .any(|e| matches!(e, egui::Event::Text(t) if t == "s"))
            });
            show(ui);
        });
        assert!(actions.is_empty(), "{actions:?}");
        assert!(text_left, "the list still gets the letter");
        // Closed again, the same key is the repository's.
        frame(&ctx, key(egui::Key::Escape), |ui| {
            show(ui);
        });
        frame(&ctx, Vec::new(), |ui| {
            show(ui);
        });
        assert!(!egui::Popup::is_any_open(&ctx), "Escape closed the list");
        let mut actions = Vec::new();
        frame(&ctx, key(egui::Key::S), |ui| {
            app.keyboard(ui, &mut actions);
            show(ui);
        });
        assert!(!actions.is_empty(), "a closed list leaves the key alone");
    }

    /// While a text field has focus a bare letter is text, not a command.
    #[test]
    fn a_focused_text_field_keeps_the_bare_keys() {
        let field = |ui: &mut egui::Ui| ui.text_edit_singleline(&mut String::new()).id;
        let mut app = test_app();
        app.tabs
            .push(test_tab(canopy_core::RepoSnapshot::default()));
        let actions = keyboard_with_focus(&mut app, egui::Key::F, field);
        assert!(actions.is_empty(), "{actions:?}");
    }

    /// secfix2 F5: the Pop shortcut pops the stash the snapshot shows as latest, by its commit.
    #[test]
    fn the_pop_shortcut_pops_the_latest_stash_by_its_commit() {
        let oid = canopy_core::Oid::from_str("0123456789abcdef0123456789abcdef01234567")
            .expect("an object id");
        let mut app = test_app();
        app.tabs.push(test_tab(canopy_core::RepoSnapshot {
            stashes: vec![canopy_core::StashInfo {
                index: 0,
                message: "On main: wip".into(),
                oid,
            }],
            ..Default::default()
        }));
        let actions = run(&mut app, Command::PopStash);
        assert!(
            matches!(
                actions.as_slice(),
                [Action::Op(Op::StashApplyCommit { oid: o, pop: true })] if *o == oid
            ),
            "{actions:?}"
        );
        // With no stash known, git's own `stash pop` says why nothing happened.
        app.tabs[0] = test_tab(canopy_core::RepoSnapshot::default());
        let actions = run(&mut app, Command::PopStash);
        assert!(
            matches!(
                actions.as_slice(),
                [Action::Op(Op::StashApply {
                    index: 0,
                    pop: true
                })]
            ),
            "{actions:?}"
        );
    }

    /// In a very small window a conflict key does nothing while the conflicts are not on screen.
    #[test]
    fn conflict_keys_wait_for_the_conflicts_to_be_on_screen() {
        let mut app = test_app();
        let mut snap = canopy_core::RepoSnapshot::default();
        let entry = canopy_core::FileEntry {
            path: "a.rs".into(),
            old_path: None,
            kind: canopy_core::ChangeKind::Modified,
            additions: 1,
            deletions: 0,
            lfs: false,
            old_mode: None,
            new_mode: None,
        };
        snap.status.conflicted = vec![entry.clone()];
        let mut tab = test_tab(snap);
        tab.view = View::Changes;
        tab.file = Some(crate::tab::FileSelection {
            source: canopy_core::DiffSource::Unstaged,
            entry,
            conflicted: true,
        });
        let mut resolver = crate::tab::Resolver::new("a.rs".into());
        let text = "<<<<<<< HEAD\none\n=======\ntwo\n>>>>>>> topic\n";
        let file = canopy_core::ConflictFile::parse(text);
        resolver.reload(
            Some(canopy_core::ConflictKind::BothModified),
            Ok(std::sync::Arc::new(file)),
        );
        tab.resolver = Some(resolver);
        tab.changes_layout.compact = true;
        app.tabs.push(tab);
        let ready = |app: &CanopyApp| {
            app.tabs[0]
                .resolver
                .as_ref()
                .is_some_and(crate::tab::Resolver::is_ready)
        };
        run(&mut app, Command::TakeOurs);
        assert!(!ready(&app), "the files are on screen, not the conflicts");
        app.tabs[0].changes_layout.pane = ChangesPane::Diff;
        run(&mut app, Command::TakeOurs);
        assert!(ready(&app));
        run(&mut app, Command::Dismiss);
        assert_eq!(app.tabs[0].changes_layout.pane, ChangesPane::Files);
        assert!(app.tabs[0].changes_layout.focus_file);
    }
}
