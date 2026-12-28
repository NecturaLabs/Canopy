//! Every keyboard shortcut, in one table that both dispatches keys and renders the cheatsheet,
//! so the documentation cannot drift from the behaviour. See `docs/keybindings.md`.
//!
//! In the spirit of Omarchy and lazygit: a launcher-style palette, a cheatsheet one key away,
//! vim motions and single-key actions. Omarchy gives every layer its own modifiers and never
//! lets a lower layer use a higher one's: Super is the window manager's, Alt and Ctrl+Alt belong
//! to window cycling and tmux, Print, F9 and the media keys to the system. Canopy lives in the
//! Ctrl layer, so Super, Alt and those keys are never bound, and bare keys never fire while a
//! text field has focus. In a family Shift turns the action around (`p` pull, `P` push).

use std::cell::RefCell;
use std::collections::BTreeMap;

use egui::{Key, Modifiers};

/// Something a key can do. The app turns commands into actions.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Command {
    Palette,
    Cheatsheet,
    Dismiss,
    Quit,
    Open,
    Clone,
    Init,
    CloseTab,
    NextTab,
    PrevTab,
    /// Go to tab N, counted from 1.
    JumpTab(u8),
    Refresh,
    Fetch,
    Pull,
    Push,
    NewBranch,
    Stash,
    PopStash,
    Commit,
    Filter,
    Settings,
    ZoomIn,
    ZoomOut,
    ZoomReset,
    History,
    Changes,
    Requests,
    ApproveRequest,
    MergeRequest,
    Down,
    Up,
    PageDown,
    PageUp,
    First,
    Last,
    MergeDialog,
    Tag,
    SearchChanges,
    FocusCommit,
    FocusChangedLine,
    ToggleStage,
    StageAll,
    UnstageAll,
    Discard,
    CopySha,
    OpenOnForge,
    NextConflict,
    PrevConflict,
    TakeOurs,
    TakeTheirs,
    TakeBoth,
    TakeBothTheirsFirst,
    TakeBase,
    EditConflict,
    ClearChoice,
    BisectStart,
    BisectStartFromGood,
    BisectFirstGood,
    BisectMarkGood,
    BisectMarkBad,
    BisectSkip,
    BisectReset,
    /// The commit editor's keys: they work only while its dialog is open.
    PlanNext,
    PlanPrev,
    PlanPick,
    PlanReword,
    PlanEdit,
    PlanSquash,
    PlanFixup,
    PlanDrop,
    PlanLater,
    PlanEarlier,
    NextPane,
    PrevPane,
    CreateHosted,
    NextTheme,
    CheckUpdates,
    WhatsNew,
    About,
    OpenLogs,
    SplitDiff,
    BranchHere,
    CheckOutCommit,
    CherryPick,
    RevertCommit,
    ResetSoft,
    ResetMixed,
    ResetHard,
    EditCommits,
    CopyMessage,
    ExportPatches,
    FileHistory,
    Blame,
    OpenFile,
    CopyPath,
    IgnoreFile,
    StopTracking,
    DiscardAll,
    RebaseDialog,
    NewWorktree,
    RenameBranch,
    UndoLast,
    CreateRequest,
    OpenTerminal,
    OpenFolder,
    OpenRepositoryOnForge,
    RepositorySettings,
    Insights,
    Reflog,
    Publish,
    ForcePush,
    AddRemote,
    UpdateFromBase,
    CleanMerged,
    CleanStale,
    ForgetWorktrees,
    ApplyPatch,
    IgnoreRules,
    AddSubmodule,
    UpdateSubmodules,
    FlowInit,
    FlowStart,
    FlowFinish,
    LfsDownload,
    LfsFetch,
    LfsFiles,
    LfsLocks,
    ContinueOperation,
    AbortOperation,
    /// Shift+F10 on a focused row: its context menu. The row opens it itself
    /// (`ui/kit/menu.rs`); the table lists the key and never dispatches it.
    ContextMenu,
}

impl Command {
    /// Bisect shortcuts act on the repository directly, not on an open overlay or menu.
    pub fn is_bisect(self) -> bool {
        matches!(
            self,
            Self::BisectStart
                | Self::BisectStartFromGood
                | Self::BisectFirstGood
                | Self::BisectMarkGood
                | Self::BisectMarkBad
                | Self::BisectSkip
                | Self::BisectReset
        )
    }
}

/// A key with modifiers. `ctrl` is Ctrl on Linux and Windows and Cmd on macOS (where the
/// Control key is accepted for it too).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Chord {
    pub key: Key,
    pub ctrl: bool,
    pub shift: bool,
    /// The key is a character (`?`, `+`, `[`) whatever modifiers the layout needs to type it:
    /// Shift and AltGr are not checked.
    pub symbol: bool,
}

const fn bare(key: Key) -> Chord {
    Chord {
        key,
        ctrl: false,
        shift: false,
        symbol: false,
    }
}

const fn shifted(key: Key) -> Chord {
    Chord {
        key,
        ctrl: false,
        shift: true,
        symbol: false,
    }
}

const fn symbol(key: Key) -> Chord {
    Chord {
        key,
        ctrl: false,
        shift: false,
        symbol: true,
    }
}

const fn ctrl(key: Key) -> Chord {
    Chord {
        key,
        ctrl: true,
        shift: false,
        symbol: false,
    }
}

const fn ctrl_shift(key: Key) -> Chord {
    Chord {
        key,
        ctrl: true,
        shift: true,
        symbol: false,
    }
}

const fn ctrl_symbol(key: Key) -> Chord {
    Chord {
        key,
        ctrl: true,
        shift: false,
        symbol: true,
    }
}

/// Where a binding applies.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Section {
    /// Works everywhere, also while typing.
    Anywhere,
    /// Moving through lists and switching views. Like every section below it, only when no text
    /// field has focus.
    Navigate,
    History,
    Changes,
    Resolve,
    Repository,
    /// The commit editor, a dialog: nothing under it takes a key, so its own may be the views'.
    Plan,
}

impl Section {
    pub const ALL: [Self; 7] = [
        Self::Anywhere,
        Self::Navigate,
        Self::History,
        Self::Changes,
        Self::Resolve,
        Self::Repository,
        Self::Plan,
    ];

    pub fn title(self) -> &'static str {
        match self {
            Self::Anywhere => "Anywhere",
            Self::Navigate => "Lists and views",
            Self::History => "History",
            Self::Changes => "Changes",
            Self::Resolve => "Resolving a conflicted file",
            Self::Repository => "Repository actions",
            Self::Plan => "Editing commits",
        }
    }

    /// The section belongs to a dialog, which takes the keyboard from every view.
    pub fn is_modal(self) -> bool {
        self == Self::Plan
    }

    /// Whether bindings of both sections can be reached at the same time, so that one chord
    /// cannot serve both.
    fn overlaps(self, other: Self) -> bool {
        self.is_modal() == other.is_modal() || self == Self::Anywhere || other == Self::Anywhere
    }

    /// Bindings of this section do not fire while a text field has focus.
    pub fn is_bare(self) -> bool {
        self != Self::Anywhere
    }
}

/// One row of the table.
#[derive(Debug, Clone, Copy)]
pub struct Binding {
    pub command: Command,
    pub chords: &'static [Chord],
    /// A macOS-only default that yields to existing custom shortcuts.
    mac_alias: Option<Chord>,
    /// The defaults give way to a key the user chose for another row: they were added after keys
    /// could be changed, and a saved choice must not stop working because of a new default.
    yields: bool,
    pub description: &'static str,
    pub section: Section,
    /// Fires again while the key is held.
    pub repeat: bool,
    /// The first chord must be pressed twice in a row (vim's `gg`).
    pub double: bool,
}

const fn b(
    section: Section,
    command: Command,
    chords: &'static [Chord],
    description: &'static str,
) -> Binding {
    Binding {
        command,
        chords,
        mac_alias: None,
        yields: false,
        description,
        section,
        repeat: false,
        double: false,
    }
}

/// A binding that repeats while the key is held (motions).
const fn held(
    section: Section,
    command: Command,
    chords: &'static [Chord],
    description: &'static str,
) -> Binding {
    Binding {
        repeat: true,
        ..b(section, command, chords, description)
    }
}

/// A binding whose defaults give way to a key the user already chose ([`Binding::yields`]).
const fn added(
    section: Section,
    command: Command,
    chords: &'static [Chord],
    description: &'static str,
) -> Binding {
    Binding {
        yields: true,
        ..b(section, command, chords, description)
    }
}

/// A command with no key until the user gives it one.
const fn unset(section: Section, command: Command, description: &'static str) -> Binding {
    b(section, command, &[], description)
}

use Command as C;
use Section as S;

/// The keymap. Chords follow, in order of precedence: Omarchy's layering (one modifier for the
/// app's global actions, `?`-style help one key away), lazygit's single keys for Git actions,
/// vim's motions, and Fork's Ctrl+Shift chords for the same actions while typing.
pub const BINDINGS: &[Binding] = &[
    // Anywhere.
    b(
        S::Anywhere,
        C::Palette,
        &[ctrl(Key::K), ctrl(Key::P)],
        "Open the command palette",
    ),
    b(
        S::Anywhere,
        C::Cheatsheet,
        &[ctrl(Key::Slash)],
        "Show keyboard shortcuts",
    ),
    b(
        S::Anywhere,
        C::Open,
        &[ctrl(Key::O), ctrl(Key::T)],
        "Open a repository in a new tab",
    ),
    b(
        S::Anywhere,
        C::Clone,
        &[ctrl_shift(Key::N)],
        "Clone a repository",
    ),
    b(
        S::Anywhere,
        C::Init,
        &[ctrl_shift(Key::I)],
        "Create a new repository",
    ),
    b(
        S::Anywhere,
        C::CloseTab,
        &[ctrl(Key::W)],
        "Close the tab (not while typing)",
    ),
    Binding {
        mac_alias: Some(ctrl_shift(Key::OpenBracket)),
        ..b(
            S::Anywhere,
            C::PrevTab,
            &[ctrl_shift(Key::Tab)],
            "Previous tab",
        )
    },
    Binding {
        mac_alias: Some(ctrl_shift(Key::CloseBracket)),
        ..b(S::Anywhere, C::NextTab, &[ctrl(Key::Tab)], "Next tab")
    },
    b(
        S::Anywhere,
        C::JumpTab(1),
        &[ctrl(Key::Num1)],
        "Go to tab 1",
    ),
    b(
        S::Anywhere,
        C::JumpTab(2),
        &[ctrl(Key::Num2)],
        "Go to tab 2",
    ),
    b(
        S::Anywhere,
        C::JumpTab(3),
        &[ctrl(Key::Num3)],
        "Go to tab 3",
    ),
    b(
        S::Anywhere,
        C::JumpTab(4),
        &[ctrl(Key::Num4)],
        "Go to tab 4",
    ),
    b(
        S::Anywhere,
        C::JumpTab(5),
        &[ctrl(Key::Num5)],
        "Go to tab 5",
    ),
    b(
        S::Anywhere,
        C::JumpTab(6),
        &[ctrl(Key::Num6)],
        "Go to tab 6",
    ),
    b(
        S::Anywhere,
        C::JumpTab(7),
        &[ctrl(Key::Num7)],
        "Go to tab 7",
    ),
    b(
        S::Anywhere,
        C::JumpTab(8),
        &[ctrl(Key::Num8)],
        "Go to tab 8",
    ),
    b(
        S::Anywhere,
        C::JumpTab(9),
        &[ctrl(Key::Num9)],
        "Go to tab 9",
    ),
    b(
        S::Anywhere,
        C::Refresh,
        &[bare(Key::F5), ctrl(Key::R)],
        "Refresh",
    ),
    b(S::Anywhere, C::Fetch, &[ctrl_shift(Key::F)], "Fetch"),
    b(S::Anywhere, C::Pull, &[ctrl_shift(Key::L)], "Pull"),
    b(S::Anywhere, C::Push, &[ctrl_shift(Key::P)], "Push"),
    b(
        S::Anywhere,
        C::ApproveRequest,
        &[ctrl_shift(Key::A)],
        "Approve the selected request",
    ),
    b(
        S::Anywhere,
        C::MergeRequest,
        &[ctrl_shift(Key::M)],
        "Merge the selected request (asks first)",
    ),
    b(
        S::Anywhere,
        C::Stash,
        &[ctrl_shift(Key::H)],
        "Stash changes",
    ),
    b(
        S::Anywhere,
        C::StageAll,
        &[ctrl_shift(Key::S)],
        "Stage all changes",
    ),
    b(
        S::Anywhere,
        C::NewBranch,
        &[ctrl(Key::B)],
        "Create a branch",
    ),
    b(
        S::Anywhere,
        C::Commit,
        &[ctrl(Key::Enter)],
        "Commit staged changes",
    ),
    b(
        S::Anywhere,
        C::Filter,
        &[ctrl(Key::F)],
        "Search history, or filter the requests",
    ),
    b(
        S::Anywhere,
        C::Settings,
        &[ctrl(Key::Comma)],
        "Open settings",
    ),
    b(
        S::Anywhere,
        C::ZoomIn,
        &[ctrl_symbol(Key::Equals), ctrl_symbol(Key::Plus)],
        "Zoom in",
    ),
    b(S::Anywhere, C::ZoomOut, &[ctrl(Key::Minus)], "Zoom out"),
    b(S::Anywhere, C::ZoomReset, &[ctrl(Key::Num0)], "Reset zoom"),
    b(S::Anywhere, C::Quit, &[ctrl(Key::Q)], "Quit Canopy"),
    b(
        S::Anywhere,
        C::Dismiss,
        &[bare(Key::Escape)],
        "Close what is open",
    ),
    added(
        S::Anywhere,
        C::NextPane,
        &[bare(Key::F6)],
        "Go to the next pane",
    ),
    added(
        S::Anywhere,
        C::PrevPane,
        &[shifted(Key::F6)],
        "Go to the previous pane",
    ),
    unset(
        S::Anywhere,
        C::CreateHosted,
        "Create a repository on GitHub or GitLab",
    ),
    unset(S::Anywhere, C::NextTheme, "Switch to the next theme"),
    unset(S::Anywhere, C::CheckUpdates, "Check for updates"),
    unset(S::Anywhere, C::WhatsNew, "See what's new in Canopy"),
    unset(S::Anywhere, C::About, "About Canopy"),
    unset(S::Anywhere, C::OpenLogs, "Open the log folder"),
    // Lists and views.
    b(
        S::Navigate,
        C::Cheatsheet,
        &[symbol(Key::Questionmark)],
        "Show keyboard shortcuts",
    ),
    b(S::Navigate, C::History, &[bare(Key::Num1)], "Go to History"),
    b(S::Navigate, C::Changes, &[bare(Key::Num2)], "Go to Changes"),
    b(
        S::Navigate,
        C::Requests,
        &[bare(Key::Num3)],
        "Go to pull / merge requests",
    ),
    held(
        S::Navigate,
        C::Down,
        &[bare(Key::J), bare(Key::ArrowDown)],
        "Next commit, file or request",
    ),
    held(
        S::Navigate,
        C::Up,
        &[bare(Key::K), bare(Key::ArrowUp)],
        "Previous commit, file or request",
    ),
    held(
        S::Navigate,
        C::PageDown,
        &[bare(Key::PageDown), ctrl(Key::D)],
        "Down a page",
    ),
    held(
        S::Navigate,
        C::PageUp,
        &[bare(Key::PageUp), ctrl(Key::U)],
        "Up a page",
    ),
    Binding {
        double: true,
        ..b(
            S::Navigate,
            C::First,
            &[bare(Key::G), bare(Key::Home)],
            "Go to the top",
        )
    },
    b(
        S::Navigate,
        C::Last,
        &[shifted(Key::G), bare(Key::End)],
        "Go to the bottom",
    ),
    b(
        S::Navigate,
        C::Filter,
        &[symbol(Key::Slash)],
        "Search history, or filter the requests",
    ),
    b(S::Navigate, C::Refresh, &[shifted(Key::R)], "Refresh"),
    b(
        S::Navigate,
        C::ContextMenu,
        &[shifted(Key::F10)],
        "Open the menu of the focused row",
    ),
    unset(
        S::Navigate,
        C::SplitDiff,
        "Show diffs side by side or in one column",
    ),
    // History.
    b(
        S::History,
        C::Tag,
        &[shifted(Key::T)],
        "Tag the selected commit",
    ),
    b(
        S::History,
        C::SearchChanges,
        &[shifted(Key::F)],
        "Search history for changed text",
    ),
    b(
        S::History,
        C::CopySha,
        &[bare(Key::Y)],
        "Copy the selected commit's ID",
    ),
    b(
        S::History,
        C::OpenOnForge,
        &[bare(Key::O)],
        "Open the commit (or request) on GitHub / GitLab",
    ),
    b(
        S::History,
        C::BisectStartFromGood,
        &[],
        "Start bisect: the selected commit works",
    ),
    b(
        S::History,
        C::BisectFirstGood,
        &[],
        "Bisect: the selected commit works",
    ),
    added(
        S::History,
        C::EditCommits,
        &[bare(Key::I)],
        "Edit the commits after the selected one",
    ),
    unset(
        S::History,
        C::BranchHere,
        "Create a branch at the selected commit",
    ),
    unset(
        S::History,
        C::CheckOutCommit,
        "Check out the selected commit",
    ),
    unset(S::History, C::CherryPick, "Cherry-pick the selected commit"),
    unset(S::History, C::RevertCommit, "Revert the selected commit"),
    unset(
        S::History,
        C::ResetSoft,
        "Reset to the selected commit, keep changes staged",
    ),
    unset(
        S::History,
        C::ResetMixed,
        "Reset to the selected commit, keep changes unstaged",
    ),
    unset(
        S::History,
        C::ResetHard,
        "Hard reset to the selected commit (asks first)",
    ),
    unset(
        S::History,
        C::CopyMessage,
        "Copy the selected commit's message",
    ),
    unset(S::History, C::ExportPatches, "Export commits as patches"),
    unset(
        S::History,
        C::FileHistory,
        "Show the history of the selected file",
    ),
    unset(
        S::History,
        C::Blame,
        "Show who last changed each line of the selected file",
    ),
    // Changes.
    b(
        S::Changes,
        C::FocusCommit,
        &[bare(Key::C)],
        "Write the commit message",
    ),
    b(
        S::Changes,
        C::FocusChangedLine,
        &[],
        "Focus first changed line",
    ),
    b(
        S::Changes,
        C::ToggleStage,
        &[bare(Key::Space)],
        "Stage or unstage the selected file",
    ),
    b(
        S::Changes,
        C::StageAll,
        &[bare(Key::A)],
        "Stage all changes",
    ),
    b(
        S::Changes,
        C::UnstageAll,
        &[bare(Key::U)],
        "Unstage all changes",
    ),
    b(
        S::Changes,
        C::Discard,
        &[bare(Key::D)],
        "Discard the selected file (asks first)",
    ),
    added(
        S::Changes,
        C::OpenFile,
        &[shifted(Key::E)],
        "Open the selected file in your editor",
    ),
    unset(S::Changes, C::CopyPath, "Copy the selected file's path"),
    unset(S::Changes, C::IgnoreFile, "Ignore the selected file"),
    unset(
        S::Changes,
        C::StopTracking,
        "Stop tracking the selected file (asks first)",
    ),
    unset(
        S::Changes,
        C::DiscardAll,
        "Discard all changes (asks first)",
    ),
    // Conflict resolver.
    b(
        S::Resolve,
        C::NextConflict,
        &[symbol(Key::CloseBracket)],
        "Next conflict",
    ),
    b(
        S::Resolve,
        C::PrevConflict,
        &[symbol(Key::OpenBracket)],
        "Previous conflict",
    ),
    b(
        S::Resolve,
        C::TakeOurs,
        &[bare(Key::H)],
        "Accept current version (left)",
    ),
    b(
        S::Resolve,
        C::TakeTheirs,
        &[bare(Key::L)],
        "Accept incoming version (right)",
    ),
    b(
        S::Resolve,
        C::TakeBoth,
        &[bare(Key::B)],
        "Accept both, current first",
    ),
    b(
        S::Resolve,
        C::TakeBothTheirsFirst,
        &[shifted(Key::B)],
        "Accept both, incoming first",
    ),
    b(
        S::Resolve,
        C::TakeBase,
        &[shifted(Key::A)],
        "Accept the common ancestor",
    ),
    b(
        S::Resolve,
        C::EditConflict,
        &[bare(Key::E)],
        "Edit the conflict by hand",
    ),
    b(
        S::Resolve,
        C::ClearChoice,
        &[bare(Key::Z)],
        "Undo the choice for this conflict",
    ),
    // Repository actions.
    b(
        S::Repository,
        C::BisectStart,
        &[],
        "Start bisect: the current commit is broken",
    ),
    b(
        S::Repository,
        C::BisectMarkGood,
        &[],
        "Bisect: mark the checked-out commit good",
    ),
    b(
        S::Repository,
        C::BisectMarkBad,
        &[],
        "Bisect: mark the checked-out commit bad",
    ),
    b(
        S::Repository,
        C::BisectSkip,
        &[],
        "Bisect: skip the checked-out commit",
    ),
    b(S::Repository, C::BisectReset, &[], "Reset bisect"),
    b(S::Repository, C::Fetch, &[bare(Key::F)], "Fetch"),
    b(S::Repository, C::Pull, &[bare(Key::P)], "Pull"),
    b(S::Repository, C::Push, &[shifted(Key::P)], "Push"),
    b(
        S::Repository,
        C::NewBranch,
        &[bare(Key::N)],
        "Create a branch",
    ),
    b(
        S::Repository,
        C::MergeDialog,
        &[bare(Key::M)],
        "Merge or rebase",
    ),
    b(S::Repository, C::Stash, &[bare(Key::S)], "Stash changes"),
    b(
        S::Repository,
        C::PopStash,
        &[shifted(Key::S)],
        "Pop the latest stash",
    ),
    added(
        S::Repository,
        C::RebaseDialog,
        &[bare(Key::R)],
        "Rebase the current branch",
    ),
    added(
        S::Repository,
        C::NewWorktree,
        &[bare(Key::W)],
        "Create a worktree",
    ),
    added(
        S::Repository,
        C::OpenTerminal,
        &[bare(Key::T)],
        "Open a terminal here",
    ),
    added(
        S::Repository,
        C::CreateRequest,
        &[shifted(Key::O)],
        "Create a pull / merge request",
    ),
    added(
        S::Repository,
        C::UndoLast,
        &[shifted(Key::Z)],
        "Undo the last operation (asks first)",
    ),
    unset(S::Repository, C::RenameBranch, "Rename the current branch"),
    unset(
        S::Repository,
        C::UpdateFromBase,
        "Update the current branch from its base",
    ),
    unset(
        S::Repository,
        C::ContinueOperation,
        "Continue the merge, rebase or other operation",
    ),
    unset(
        S::Repository,
        C::AbortOperation,
        "Abort the merge, rebase or other operation (asks first)",
    ),
    unset(
        S::Repository,
        C::ForcePush,
        "Force push with lease (asks first)",
    ),
    unset(S::Repository, C::Publish, "Publish the repository"),
    unset(S::Repository, C::AddRemote, "Add a remote"),
    unset(
        S::Repository,
        C::OpenRepositoryOnForge,
        "Open the repository on GitHub / GitLab",
    ),
    unset(
        S::Repository,
        C::OpenFolder,
        "Show the repository in the file manager",
    ),
    unset(
        S::Repository,
        C::RepositorySettings,
        "Open repository settings",
    ),
    unset(S::Repository, C::Insights, "Show repository insights"),
    unset(S::Repository, C::Reflog, "Show the reflog"),
    unset(S::Repository, C::CleanMerged, "Clean up merged branches"),
    unset(
        S::Repository,
        C::CleanStale,
        "Clean up old branches and worktrees",
    ),
    unset(
        S::Repository,
        C::ForgetWorktrees,
        "Forget missing worktrees",
    ),
    unset(S::Repository, C::ApplyPatch, "Apply a patch"),
    unset(S::Repository, C::IgnoreRules, "Edit the ignore rules"),
    unset(S::Repository, C::AddSubmodule, "Add a submodule"),
    unset(S::Repository, C::UpdateSubmodules, "Update submodules"),
    unset(S::Repository, C::FlowInit, "Set up git-flow"),
    unset(S::Repository, C::FlowStart, "Start a git-flow branch"),
    unset(S::Repository, C::FlowFinish, "Finish a git-flow branch"),
    unset(S::Repository, C::LfsDownload, "Download Git LFS files"),
    unset(S::Repository, C::LfsFetch, "Fetch Git LFS objects only"),
    unset(
        S::Repository,
        C::LfsFiles,
        "Show Git LFS files and tracked patterns",
    ),
    unset(S::Repository, C::LfsLocks, "Show Git LFS locks"),
    // The commit editor. Last: its dialog has the keys to itself, so they may repeat the views'.
    held(
        S::Plan,
        C::PlanNext,
        &[bare(Key::J), bare(Key::ArrowDown)],
        "Next commit of the plan",
    ),
    held(
        S::Plan,
        C::PlanPrev,
        &[bare(Key::K), bare(Key::ArrowUp)],
        "Previous commit of the plan",
    ),
    b(
        S::Plan,
        C::PlanPick,
        &[bare(Key::P)],
        "Pick: keep the commit",
    ),
    b(
        S::Plan,
        C::PlanReword,
        &[bare(Key::R)],
        "Reword its message",
    ),
    b(
        S::Plan,
        C::PlanEdit,
        &[bare(Key::E)],
        "Edit: stop there to change its files",
    ),
    b(
        S::Plan,
        C::PlanSquash,
        &[bare(Key::S)],
        "Squash into the commit above",
    ),
    b(
        S::Plan,
        C::PlanFixup,
        &[bare(Key::F)],
        "Fixup: squash without its message",
    ),
    b(S::Plan, C::PlanDrop, &[bare(Key::D)], "Drop the commit"),
    held(
        S::Plan,
        C::PlanLater,
        &[ctrl(Key::ArrowDown)],
        "Move the commit later",
    ),
    held(
        S::Plan,
        C::PlanEarlier,
        &[ctrl(Key::ArrowUp)],
        "Move the commit earlier",
    ),
];

/// The keys a focused button, checkbox or list keeps for itself: Space and Enter activate it,
/// the arrows move within it.
pub fn widget_key(key: Key) -> bool {
    matches!(
        key,
        Key::Space | Key::Enter | Key::ArrowUp | Key::ArrowDown | Key::ArrowLeft | Key::ArrowRight
    )
}

#[cfg(test)]
fn mod_label() -> &'static str {
    mod_label_for(cfg!(target_os = "macos"))
}

fn mod_label_for(macos: bool) -> &'static str {
    if macos { "Cmd" } else { "Ctrl" }
}

fn key_name(key: Key) -> &'static str {
    match key {
        Key::Space => "Space",
        Key::Enter => "Enter",
        Key::Escape => "Esc",
        Key::Tab => "Tab",
        Key::ArrowDown => "↓",
        Key::ArrowUp => "↑",
        Key::PageDown => "PgDn",
        Key::PageUp => "PgUp",
        Key::Home => "Home",
        Key::End => "End",
        Key::Slash => "/",
        Key::OpenBracket => "[",
        Key::CloseBracket => "]",
        Key::Questionmark => "?",
        Key::Comma => ",",
        Key::Equals => "=",
        Key::Plus => "+",
        Key::Minus => "−",
        other => other.symbol_or_name(),
    }
}

/// The keys macOS keeps with the Control key: Mission Control, App Exposé and the other spaces, and
/// switching input sources. Cmd with them is free.
const fn mission_control(key: Key) -> bool {
    matches!(
        key,
        Key::ArrowUp | Key::ArrowDown | Key::ArrowLeft | Key::ArrowRight | Key::Space
    )
}

/// A Chord can represent either macOS command modifier, not both together.
const fn mixed_mac_modifiers(modifiers: Modifiers, macos: bool) -> bool {
    macos && modifiers.ctrl && modifiers.mac_cmd
}

impl Chord {
    /// Human-readable form, e.g. `Ctrl+Shift+F` or `G` for Shift+G.
    pub fn label(self) -> String {
        self.label_for(cfg!(target_os = "macos"))
    }

    fn label_for(self, macos: bool) -> String {
        let mut s = String::new();
        if self.ctrl {
            s.push_str(mod_label_for(macos && self.key != Key::Tab));
            s.push('+');
        }
        let name = key_name(self.key);
        let is_letter = name.len() == 1 && name.chars().all(|c| c.is_ascii_alphabetic());
        if self.shift && is_letter && !self.ctrl {
            // A bare Shift+letter reads as the capital letter, lazygit style.
            s.push_str(name);
            return s;
        }
        if self.shift {
            s.push_str("Shift+");
        }
        if is_letter && !self.ctrl {
            s.push_str(&name.to_lowercase());
        } else {
            s.push_str(name);
        }
        s
    }

    fn matches_for(self, key: Key, m: Modifiers, macos: bool) -> bool {
        if key != self.key || mixed_mac_modifiers(m, macos) {
            return false;
        }
        if macos && key == Key::Tab {
            // Cmd+Tab belongs to the system, even when the event reaches Canopy.
            return self.ctrl && m.ctrl && !m.mac_cmd && !m.alt && m.shift == self.shift;
        }
        if macos && self.ctrl && mission_control(key) && !m.mac_cmd {
            return false;
        }
        // Ctrl on Linux and Windows; Cmd, or the Control key, on macOS.
        let ctrl = m.command || m.ctrl;
        if self.symbol {
            // egui cannot tell AltGr from Alt: AltGr arrives as Alt, and on Windows as Ctrl+Alt.
            // So Alt alone, and on Windows Ctrl+Alt too, may just be how the layout types the
            // character (`[` on German and Nordic layouts). Such a press matches the plain
            // symbol chord and never a Ctrl chord; Ctrl+Alt elsewhere counts as Ctrl.
            let typed_with_altgr = m.alt && (!ctrl || cfg!(windows));
            return if typed_with_altgr {
                !self.ctrl
            } else {
                ctrl == self.ctrl
            };
        }
        !m.alt && ctrl == self.ctrl && m.shift == self.shift
    }

    #[cfg(test)]
    fn matches(self, key: Key, m: Modifiers) -> bool {
        self.matches_for(key, m, cfg!(target_os = "macos"))
    }

    // egui may report the bracket itself or the brace produced by Shift.
    fn shifted_bracket(self) -> Key {
        match self.key {
            Key::OpenBracket => Key::OpenCurlyBracket,
            Key::CloseBracket => Key::CloseCurlyBracket,
            key => key,
        }
    }

    fn matches_mac_alias(self, key: Key, m: Modifiers) -> bool {
        (key == self.key || key == self.shifted_bracket())
            && m.mac_cmd
            && !m.ctrl
            && !m.alt
            && m.shift == self.shift
    }
}

impl Binding {
    /// The chords that fire this binding: the ones the user chose in Settings, else the table's.
    pub fn current_chords(&self) -> Vec<Chord> {
        self.current_chords_for(cfg!(target_os = "macos"))
    }

    fn current_chords_for(&self, macos: bool) -> Vec<Chord> {
        custom(self).unwrap_or_else(|| self.default_chords(macos))
    }

    /// The table's keys, less those a yielding row gives up to the user's choices.
    fn default_chords(&self, macos: bool) -> Vec<Chord> {
        self.chords
            .iter()
            .copied()
            .filter(|chord| !self.yields || !chosen_elsewhere(*chord, self.section))
            .chain(self.available_mac_alias(macos))
            .collect()
    }

    /// The chord that must be pressed twice in a row.
    fn is_double(&self, chord: Chord) -> bool {
        self.double && self.chords.first() == Some(&chord)
    }

    // A new alternate must not invalidate a legal saved chord or make its label misleading.
    fn available_mac_alias(&self, macos: bool) -> Option<Chord> {
        self.mac_alias.filter(|alias| {
            macos
                && !chosen_anywhere(*alias)
                && !chosen_anywhere(Chord {
                    key: alias.shifted_bracket(),
                    ..*alias
                })
        })
    }

    fn matching_chord(&self, key: Key, m: Modifiers, macos: bool) -> Option<Chord> {
        self.current_chords_for(macos).into_iter().find(|chord| {
            if macos && self.mac_alias == Some(*chord) {
                chord.matches_mac_alias(key, m)
            } else {
                chord.matches_for(key, m, macos)
            }
        })
    }

    /// Each key as the cheatsheet, Settings and menus show it, e.g. `Ctrl+K` and `Ctrl+P`.
    pub fn keys(&self) -> Vec<String> {
        self.keys_for(cfg!(target_os = "macos"))
    }

    fn keys_for(&self, macos: bool) -> Vec<String> {
        self.current_chords_for(macos)
            .into_iter()
            .map(|chord| self.chord_label(chord, macos))
            .collect()
    }

    fn chord_label(&self, chord: Chord, macos: bool) -> String {
        let label = chord.label_for(macos);
        if self.is_double(chord) {
            label.repeat(2)
        } else {
            label
        }
    }
}

/// The keys for `command`, as a hint for menus, tooltips and the palette: the chord that works
/// everywhere, then the single key that works outside text fields ("Ctrl+Shift+F · f").
pub fn hint(command: Command) -> String {
    let first = |bare: bool| {
        BINDINGS
            .iter()
            .find(|b| b.command == command && b.section.is_bare() == bare)
            .and_then(|b| b.keys().into_iter().next())
    };
    [first(false), first(true)]
        .into_iter()
        .flatten()
        .collect::<Vec<_>>()
        .join(" · ")
}

/// Every key for `command` across sections, the always-available chords first, for the
/// cheatsheet's one row per command.
pub fn all_keys(command: Command) -> Vec<String> {
    let mut bindings: Vec<&Binding> = BINDINGS.iter().filter(|b| b.command == command).collect();
    bindings.sort_by_key(|b| b.section.is_bare());
    bindings.into_iter().flat_map(Binding::keys).collect()
}

/// Whether the cheatsheet lists `binding`'s command under its section: a command with a bare
/// key is listed once, where that key works; its global chord is shown in the same row.
pub fn listed_here(binding: &Binding) -> bool {
    binding.section.is_bare()
        || !BINDINGS
            .iter()
            .any(|b| b.command == binding.command && b.section.is_bare())
}

impl From<Command> for nectura_ui::kit::Shortcut {
    fn from(command: Command) -> Self {
        Self::new(hint(command))
    }
}

/// Consumes a key press that matches one of the chords the table lists for `command`, for a
/// widget that handles the command itself (the table only lists it); true if there was one.
pub fn consume(input: &mut egui::InputState, command: Command) -> bool {
    let mut found = false;
    input.events.retain(|e| {
        let egui::Event::Key {
            key,
            pressed: true,
            modifiers,
            ..
        } = e
        else {
            return true;
        };
        let owned = !found
            && BINDINGS.iter().filter(|b| b.command == command).any(|b| {
                b.matching_chord(*key, *modifiers, cfg!(target_os = "macos"))
                    .is_some()
            });
        found |= owned;
        !owned
    });
    found
}

/// A kept settings entry that explicitly removes the shortcut instead of resetting it.
pub const UNBOUND: &str = "unbound";

/// The most keys one row can have.
pub const MAX_KEYS: usize = 4;

/// A row the user changed and its keys; none when the shortcut is removed.
type Remap = (Command, Section, Vec<Chord>);

/// What the user changed in Settings → Keyboard, for the UI thread (the only one that draws or
/// dispatches keys): the saved text as the settings hold it, and the chords it came to.
#[derive(Debug, Default)]
struct Custom {
    saved: BTreeMap<String, String>,
    remaps: Vec<Remap>,
}

thread_local! {
    static CUSTOM: RefCell<Custom> = RefCell::new(Custom::default());
}

/// The keys the user chose for this row, if any; empty when they removed its shortcut.
fn custom(binding: &Binding) -> Option<Vec<Chord>> {
    CUSTOM.with_borrow(|c| {
        c.remaps
            .iter()
            .find(|(command, section, _)| {
                *command == binding.command && *section == binding.section
            })
            .map(|(_, _, chords)| chords.clone())
    })
}

/// Whether the user gave `chord` to a row that works in `section` too.
fn chosen_elsewhere(chord: Chord, section: Section) -> bool {
    CUSTOM.with_borrow(|c| {
        c.remaps.iter().any(|(_, other, chords)| {
            other.overlaps(section) && chords.iter().any(|key| key.same_key_as(chord))
        })
    })
}

fn chosen_anywhere(chord: Chord) -> bool {
    chosen_elsewhere(chord, Section::Anywhere)
}

/// Whether the user changed `binding`'s key.
pub fn is_customised(binding: &Binding) -> bool {
    custom(binding).is_some()
}

/// What `Settings::keybindings` calls a row: its command and where it applies.
pub fn binding_id(binding: &Binding) -> String {
    // The tab jumps carry their number: `JumpTab1.Anywhere`.
    format!("{:?}.{:?}", binding.command, binding.section).replace(['(', ')'], "")
}

/// The row [`binding_id`] names.
pub fn binding_by_id(id: &str) -> Option<&'static Binding> {
    BINDINGS.iter().find(|b| binding_id(b) == id)
}

/// Whether the row may be left without a key: closing a dialog and opening a row's menu have no
/// other way in from the keyboard.
pub fn is_clearable(binding: &Binding) -> bool {
    !matches!(binding.command, Command::Dismiss | Command::ContextMenu)
}

/// The text the settings keep for a row's keys: the chords ([`Chord::to_text`]) apart by a space, or
/// [`UNBOUND`].
pub fn keys_to_text(chords: &[Chord]) -> String {
    if chords.is_empty() {
        return UNBOUND.to_owned();
    }
    chords
        .iter()
        .map(|chord| chord.to_text())
        .collect::<Vec<_>>()
        .join(" ")
}

/// The keys a text from [`keys_to_text`] says; `None` when it is anything else, repeats a key or
/// has more than [`MAX_KEYS`].
fn keys_from_text(text: &str) -> Option<Vec<Chord>> {
    if text == UNBOUND {
        return Some(Vec::new());
    }
    let mut chords: Vec<Chord> = Vec::new();
    for part in text.split(' ') {
        let chord = Chord::from_text(part)?;
        if chords.len() == MAX_KEYS || chords.iter().any(|c| c.same_key_as(chord)) {
            return None;
        }
        chords.push(chord);
    }
    Some(chords)
}

/// The assignments that stand: `saved` maps a row ([`binding_id`]) to its keys
/// ([`keys_to_text`]). An entry that is not a row, does not read as keys, breaks a rule of
/// [`shape_problem`] or would share a key with another row does not.
fn usable(saved: &BTreeMap<String, String>) -> Vec<Remap> {
    let mut remaps: Vec<Remap> = BINDINGS
        .iter()
        .filter_map(|b| {
            let chords = keys_from_text(saved.get(&binding_id(b))?)?;
            if chords.is_empty() && !is_clearable(b) {
                return None;
            }
            chords
                .iter()
                .all(|chord| key_problem(b, *chord).is_none())
                .then_some((b.command, b.section, chords))
        })
        .collect();
    // Drop the changes that collide until none do; a swap of two keys is not a collision.
    while let Some(clash) = (0..remaps.len()).find(|i| {
        let (command, section, chords) = &remaps[*i];
        BINDINGS.iter().any(|other| {
            (other.command, other.section) != (*command, *section)
                && other.section.overlaps(*section)
                && effective(other, &remaps)
                    .iter()
                    .any(|c| chords.iter().any(|chord| c.same_key_as(*chord)))
        })
    }) {
        remaps.remove(clash);
    }
    remaps
}

/// Takes the keys the settings hold ([`usable`] says which stand). An entry that does not is
/// ignored, so a saved or imported file can never leave a key doing two things.
pub fn apply_saved(saved: &BTreeMap<String, String>) {
    if CUSTOM.with_borrow(|c| &c.saved == saved) {
        return;
    }
    CUSTOM.set(Custom {
        saved: saved.clone(),
        remaps: usable(saved),
    });
}

/// Removes the entries of `saved` that [`apply_saved`] ignores, so they are not saved or
/// exported again, and says how many went. The keys that stand are left as they are.
pub fn drop_ignored(saved: &mut BTreeMap<String, String>) -> usize {
    let standing = usable(saved);
    let before = saved.len();
    saved.retain(|id, _| {
        binding_by_id(id).is_some_and(|b| {
            standing
                .iter()
                .any(|(command, section, _)| (*command, *section) == (b.command, b.section))
        })
    });
    before - saved.len()
}

/// The keys that no other row may take, given the user's assignments: a yielding row's defaults
/// are not among them.
fn effective(binding: &Binding, remaps: &[Remap]) -> Vec<Chord> {
    remaps
        .iter()
        .find(|(command, section, _)| *command == binding.command && *section == binding.section)
        .map_or_else(
            || {
                if binding.yields {
                    Vec::new()
                } else {
                    binding.chords.to_vec()
                }
            },
            |(_, _, chords)| chords.clone(),
        )
}

/// [`shape_problem`] for a row: a key the table itself gives it is always one it can have.
fn key_problem(binding: &Binding, chord: Chord) -> Option<&'static str> {
    if binding.chords.contains(&chord) {
        return None;
    }
    shape_problem(binding.section, chord)
}

/// A desktop whose own shortcuts Canopy's defaults leave alone.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Desktop {
    Gnome,
    Kde,
    /// Hyprland as Omarchy sets it up.
    Omarchy,
    MacOs,
    Windows,
    /// The input method daemon many Linux desktops run for Chinese, Japanese and Korean.
    Fcitx,
}

impl Desktop {
    #[cfg(test)]
    const ALL: [Self; 6] = [
        Self::Gnome,
        Self::Kde,
        Self::Omarchy,
        Self::MacOs,
        Self::Windows,
        Self::Fcitx,
    ];

    fn name(self) -> &'static str {
        match self {
            Self::Gnome => "GNOME",
            Self::Kde => "KDE Plasma",
            Self::Omarchy => "Omarchy",
            Self::MacOs => "macOS",
            Self::Windows => "Windows",
            Self::Fcitx => "Fcitx",
        }
    }

    /// Whether this desktop may be the one Canopy runs on.
    fn is_possible_here(self) -> bool {
        match self {
            Self::MacOs => cfg!(target_os = "macos"),
            Self::Windows => cfg!(windows),
            Self::Gnome | Self::Kde | Self::Omarchy | Self::Fcitx => {
                cfg!(all(unix, not(target_os = "macos")))
            }
        }
    }
}

/// A shortcut a desktop keeps for itself.
#[derive(Debug, Clone, Copy)]
struct Reserved {
    desktop: Desktop,
    key: Key,
    held: Modifiers,
    /// What the desktop does with it, after "to".
    does: &'static str,
}

const NONE: Modifiers = Modifiers::NONE;
const ALT: Modifiers = Modifiers::ALT;
const SHIFT: Modifiers = Modifiers::SHIFT;
/// Ctrl as egui reports it on Linux and Windows.
const CTRL: Modifiers = Modifiers::CTRL.plus(Modifiers::COMMAND);
/// The Control key on macOS.
const MAC_CONTROL: Modifiers = Modifiers::CTRL;
const MAC_CMD: Modifiers = Modifiers::MAC_CMD.plus(Modifiers::COMMAND);

const fn kept(desktop: Desktop, held: Modifiers, key: Key, does: &'static str) -> Reserved {
    Reserved {
        desktop,
        key,
        held,
        does,
    }
}

/// The shortcuts each desktop ships with that an application must not take, reviewed 2026-12-28
/// against the pages `docs/keybindings.md` links. Super (the Windows key) is not listed: Canopy
/// reads nothing while it is held. No default binds one of these
/// (`no_default_binds_a_chord_the_system_keeps`); a key the user chooses may, and Settings says so.
const RESERVED: &[Reserved] = {
    use Desktop::{Fcitx, Gnome, Kde, MacOs, Omarchy, Windows};
    &[
        kept(Gnome, ALT, Key::Tab, "switch windows"),
        kept(Gnome, ALT.plus(SHIFT), Key::Tab, "switch windows"),
        kept(Gnome, ALT, Key::Escape, "switch windows"),
        kept(Gnome, ALT, Key::F2, "run a command"),
        kept(Gnome, ALT, Key::F4, "close the window"),
        kept(Gnome, ALT, Key::Space, "open the window menu"),
        kept(Gnome, CTRL.plus(ALT), Key::Tab, "reach the top bar"),
        kept(
            Gnome,
            CTRL.plus(ALT).plus(SHIFT),
            Key::Tab,
            "reach the top bar",
        ),
        kept(Gnome, CTRL.plus(ALT), Key::Delete, "log out"),
        kept(
            Gnome,
            CTRL.plus(ALT).plus(SHIFT),
            Key::R,
            "record the screen",
        ),
        kept(Gnome, CTRL.plus(ALT), Key::ArrowLeft, "switch workspaces"),
        kept(Gnome, CTRL.plus(ALT), Key::ArrowRight, "switch workspaces"),
        kept(Gnome, CTRL.plus(ALT), Key::ArrowUp, "switch workspaces"),
        kept(Gnome, CTRL.plus(ALT), Key::ArrowDown, "switch workspaces"),
        kept(Kde, ALT, Key::Tab, "switch windows"),
        kept(Kde, ALT.plus(SHIFT), Key::Tab, "switch windows"),
        kept(Kde, ALT, Key::F2, "open KRunner"),
        kept(Kde, ALT, Key::F3, "open the window menu"),
        kept(Kde, ALT, Key::F4, "close the window"),
        kept(Kde, ALT, Key::Space, "open KRunner"),
        kept(Kde, CTRL, Key::Escape, "show the running programs"),
        kept(Kde, CTRL.plus(ALT), Key::Escape, "force a window to quit"),
        kept(Kde, CTRL.plus(ALT), Key::Delete, "log out"),
        kept(Kde, CTRL.plus(ALT), Key::L, "lock the screen"),
        kept(
            Kde,
            CTRL.plus(ALT),
            Key::A,
            "show a window that needs attention",
        ),
        kept(Kde, CTRL, Key::F1, "switch desktops"),
        kept(Kde, CTRL, Key::F2, "switch desktops"),
        kept(Kde, CTRL, Key::F3, "switch desktops"),
        kept(Kde, CTRL, Key::F4, "switch desktops"),
        kept(Kde, CTRL, Key::F7, "show the windows of a program"),
        kept(Kde, CTRL, Key::F9, "show the windows of a desktop"),
        kept(Kde, CTRL, Key::F10, "show every window"),
        kept(Kde, CTRL, Key::F12, "show the desktop"),
        kept(Omarchy, ALT, Key::Tab, "switch windows"),
        kept(Omarchy, ALT.plus(SHIFT), Key::Tab, "switch windows"),
        kept(Omarchy, ALT, Key::Space, "dictate"),
        kept(Omarchy, CTRL.plus(ALT), Key::Tab, "switch monitors"),
        kept(
            Omarchy,
            CTRL.plus(ALT).plus(SHIFT),
            Key::Tab,
            "switch monitors",
        ),
        kept(Omarchy, CTRL.plus(ALT), Key::Delete, "close every window"),
        kept(Omarchy, NONE, Key::F9, "dictate"),
        kept(Fcitx, CTRL, Key::Space, "switch input methods"),
        kept(MacOs, MAC_CMD, Key::Tab, "switch programs"),
        kept(MacOs, MAC_CMD.plus(SHIFT), Key::Tab, "switch programs"),
        kept(
            MacOs,
            MAC_CMD.plus(MAC_CONTROL),
            Key::Tab,
            "switch programs",
        ),
        kept(MacOs, MAC_CMD, Key::Backtick, "switch windows"),
        kept(MacOs, MAC_CMD.plus(SHIFT), Key::Backtick, "switch windows"),
        kept(MacOs, MAC_CMD.plus(SHIFT), Key::Space, "ask Siri"),
        kept(MacOs, MAC_CONTROL, Key::F3, "go to the Dock"),
        kept(MacOs, MAC_CMD, Key::Space, "open Spotlight"),
        kept(MacOs, MAC_CMD.plus(ALT), Key::Space, "search in Finder"),
        kept(MacOs, MAC_CONTROL, Key::Space, "switch input sources"),
        kept(
            MacOs,
            MAC_CONTROL.plus(ALT),
            Key::Space,
            "switch input sources",
        ),
        kept(MacOs, MAC_CMD.plus(MAC_CONTROL), Key::Space, "insert emoji"),
        kept(MacOs, MAC_CONTROL, Key::ArrowUp, "open Mission Control"),
        kept(
            MacOs,
            MAC_CONTROL,
            Key::ArrowDown,
            "show the windows of a program",
        ),
        kept(MacOs, MAC_CONTROL, Key::ArrowLeft, "switch spaces"),
        kept(MacOs, MAC_CONTROL, Key::ArrowRight, "switch spaces"),
        kept(MacOs, MAC_CMD, Key::H, "hide the program"),
        kept(MacOs, MAC_CMD.plus(ALT), Key::H, "hide the other programs"),
        kept(MacOs, MAC_CMD, Key::M, "minimize the window"),
        kept(MacOs, MAC_CMD.plus(MAC_CONTROL), Key::Q, "lock the screen"),
        kept(MacOs, MAC_CMD.plus(SHIFT), Key::Q, "log out"),
        kept(MacOs, MAC_CMD.plus(MAC_CONTROL), Key::F, "fill the screen"),
        kept(MacOs, MAC_CMD.plus(SHIFT), Key::Num3, "take a screenshot"),
        kept(MacOs, MAC_CMD.plus(SHIFT), Key::Num4, "take a screenshot"),
        kept(MacOs, MAC_CMD.plus(SHIFT), Key::Num5, "take a screenshot"),
        kept(
            MacOs,
            MAC_CMD.plus(ALT),
            Key::Escape,
            "force a program to quit",
        ),
        kept(MacOs, NONE, Key::F11, "show the desktop"),
        kept(Windows, ALT, Key::Tab, "switch windows"),
        kept(Windows, ALT.plus(SHIFT), Key::Tab, "switch windows"),
        kept(Windows, CTRL.plus(ALT), Key::Tab, "switch windows"),
        kept(Windows, ALT, Key::Escape, "switch windows"),
        kept(Windows, ALT, Key::F4, "close the window"),
        kept(Windows, ALT, Key::Space, "open the window menu"),
        kept(Windows, CTRL, Key::Escape, "open the Start menu"),
        kept(Windows, CTRL.plus(SHIFT), Key::Escape, "open Task Manager"),
        kept(
            Windows,
            CTRL.plus(ALT),
            Key::Delete,
            "show the security screen",
        ),
        kept(Windows, CTRL, Key::Space, "turn an input method on and off"),
    ]
};

/// What a desktop Canopy may be running on does with `chord`, in words for the user: the key is
/// theirs to choose, but it may never arrive.
pub fn system_use(chord: Chord) -> Option<String> {
    RESERVED
        .iter()
        .filter(|kept| kept.desktop.is_possible_here())
        .find(|kept| chord.matches_for(kept.key, kept.held, kept.desktop == Desktop::MacOs))
        .map(|kept| {
            format!(
                "{} uses {} to {}, so it may not reach Canopy.",
                kept.desktop.name(),
                chord.label(),
                kept.does
            )
        })
}

/// The keys that write nothing in a text field, so they work while one has focus.
fn types_nothing(key: Key) -> bool {
    use Key::{Escape, F1, F2, F3, F4, F5, F6, F7, F8, F10, F11, F12};
    matches!(
        key,
        Escape | F1 | F2 | F3 | F4 | F5 | F6 | F7 | F8 | F10 | F11 | F12
    )
}

/// Why `chord` cannot be a key of a row in `section`, in words for the user.
pub fn shape_problem(section: Section, chord: Chord) -> Option<&'static str> {
    if matches!(chord.key, Key::SuperLeft | Key::SuperRight) {
        return Some("Super belongs to the window manager.");
    }
    if chord.key == Key::F9 {
        return Some("F9 belongs to the system.");
    }
    if chord.key == Key::Tab && !chord.ctrl {
        return Some("Tab moves between controls.");
    }
    if section.is_bare() && !section.is_modal() && chord.ctrl {
        return Some(
            "A single key works without Ctrl; Ctrl keys are for the shortcuts that also work while typing.",
        );
    }
    if !section.is_bare() && !chord.ctrl && !types_nothing(chord.key) {
        return Some("This shortcut also works while typing, so it needs Ctrl or a function key.");
    }
    None
}

/// The row that has `chord` where `binding` works too, and is not `binding` itself.
fn owner(binding: &Binding, chord: Chord) -> Option<&'static Binding> {
    BINDINGS
        .iter()
        .filter(|other| (other.command, other.section) != (binding.command, binding.section))
        .filter(|other| other.section.overlaps(binding.section))
        .find(|other| {
            other
                .current_chords_for(false)
                .iter()
                .any(|key| key.same_key_as(chord))
        })
}

fn already_uses(other: &Binding, chord: Chord) -> String {
    format!("{} already uses {}.", other.description, chord.label())
}

/// Why `binding` cannot take `chord`, in words for the user: a rule it breaks, or the row that
/// already uses it.
pub fn rebind_problem(binding: &Binding, chord: Chord) -> Option<String> {
    if let Some(why) = key_problem(binding, chord) {
        return Some(why.to_owned());
    }
    owner(binding, chord).map(|other| already_uses(other, chord))
}

/// Why `binding` cannot take `chord` beside the keys it has.
pub fn add_problem(binding: &Binding, chord: Chord) -> Option<String> {
    let keys = binding.current_chords();
    if keys.iter().any(|key| key.same_key_as(chord)) {
        return Some(format!("This shortcut already has {}.", chord.label()));
    }
    if keys.len() >= MAX_KEYS {
        return Some(format!("A shortcut can have {MAX_KEYS} keys at most."));
    }
    rebind_problem(binding, chord)
}

/// Why resetting this row would take a shortcut that another row now owns.
pub fn reset_problem(binding: &Binding) -> Option<String> {
    // Only the user's own choices count: the shipped defaults already coexist.
    BINDINGS
        .iter()
        .filter(|other| (other.command, other.section) != (binding.command, binding.section))
        .filter(|other| other.section.overlaps(binding.section))
        .find_map(|other| {
            let chord = custom(other)?
                .into_iter()
                .find(|chord| binding.chords.iter().any(|key| key.same_key_as(*chord)))?;
            Some(already_uses(other, chord))
        })
}

/// The text a chord is saved as: `ctrl+shift+symbol+Slash` (the modifiers that apply, then the
/// key's name).
impl Chord {
    pub fn to_text(self) -> String {
        let mut text = String::new();
        for (on, word) in [
            (self.ctrl, "ctrl+"),
            (self.shift, "shift+"),
            (self.symbol, "symbol+"),
        ] {
            if on {
                text.push_str(word);
            }
        }
        text.push_str(self.key.name());
        text
    }

    /// The chord a text from [`Self::to_text`] says; `None` when it is anything else.
    pub fn from_text(text: &str) -> Option<Self> {
        let mut chord = Self {
            key: Key::A,
            ctrl: false,
            shift: false,
            symbol: false,
        };
        let mut rest = text;
        loop {
            if let Some(after) = rest.strip_prefix("ctrl+").filter(|_| !chord.ctrl) {
                chord.ctrl = true;
                rest = after;
            } else if let Some(after) = rest.strip_prefix("shift+").filter(|_| !chord.shift) {
                chord.shift = true;
                rest = after;
            } else if let Some(after) = rest.strip_prefix("symbol+").filter(|_| !chord.symbol) {
                chord.symbol = true;
                rest = after;
            } else {
                break;
            }
        }
        chord.key = Key::from_name(rest).filter(|key| key.name() == rest)?;
        Some(chord)
    }

    /// Both chords are the same key press: a symbol is typed with whatever Shift its layout
    /// needs, so Shift does not tell it apart.
    fn same_key_as(self, other: Self) -> bool {
        self.key == other.key
            && self.ctrl == other.ctrl
            && (self.symbol || other.symbol || self.shift == other.shift)
    }

    /// The chord of a key press: a punctuation key is a symbol, whose Shift is dropped.
    pub fn from_press(key: Key, modifiers: Modifiers) -> Self {
        let symbol = {
            let mut chars = key.symbol_or_name().chars();
            chars
                .next()
                .is_some_and(|c| chars.next().is_none() && !c.is_alphanumeric())
        };
        Self {
            key,
            ctrl: modifiers.command || modifiers.ctrl,
            shift: modifiers.shift && !symbol,
            symbol,
        }
    }
}

/// Where Settings → Keyboard listens for the new key of a row.
#[derive(Debug, Default)]
enum Capture {
    #[default]
    Off,
    /// Waiting for a key; `seen` is the last frame Settings asked for it, so it stops by
    /// itself when the page goes away.
    Waiting {
        seen: u64,
    },
    Cancelled,
    Refused(&'static str),
    Got(Chord),
}

thread_local! {
    static CAPTURE: RefCell<Capture> = const { RefCell::new(Capture::Off) };
}

/// Settings asks for the next key press to be taken as a row's new key, instead of acting.
pub fn start_capture(ctx: &egui::Context) {
    CAPTURE.set(Capture::Waiting {
        seen: ctx.cumulative_pass_nr(),
    });
}

/// Called every frame the page that started a capture is drawn.
pub fn keep_capturing(ctx: &egui::Context) {
    CAPTURE.with_borrow_mut(|c| {
        if let Capture::Waiting { seen } = c {
            *seen = ctx.cumulative_pass_nr();
        }
    });
}

/// Whether the next key press goes to Settings.
pub fn is_capturing() -> bool {
    CAPTURE.with_borrow(|c| matches!(c, Capture::Waiting { .. }))
}

/// Stops a capture.
pub fn cancel_capture() {
    CAPTURE.set(Capture::Off);
}

/// How a capture ended.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Captured {
    /// Esc.
    Cancelled,
    /// The requested combination isn't representable by a Canopy shortcut.
    Refused(&'static str),
    /// The key that was pressed.
    Key(Chord),
}

/// What a finished capture came to; `None` while it is still waiting or off. Reading it ends
/// the capture.
pub fn take_capture() -> Option<Captured> {
    CAPTURE.with_borrow_mut(|c| match std::mem::take(c) {
        Capture::Cancelled => Some(Captured::Cancelled),
        Capture::Refused(reason) => Some(Captured::Refused(reason)),
        Capture::Got(chord) => Some(Captured::Key(chord)),
        waiting => {
            *c = waiting;
            None
        }
    })
}

/// Whether `key` is a modifier's own key: egui sends a press of it (left and right apart) when
/// a modifier goes down, before the key it modifies.
const fn is_modifier_key(key: Key) -> bool {
    matches!(
        key,
        Key::ShiftLeft
            | Key::ShiftRight
            | Key::ControlLeft
            | Key::ControlRight
            | Key::AltLeft
            | Key::AltRight
            | Key::SuperLeft
            | Key::SuperRight
    )
}

/// Takes this frame's first key press for a waiting capture, before any binding sees it: Esc
/// cancels, a modifier's own key is skipped (the capture keeps waiting for the key it
/// modifies, which carries the modifiers), and Alt chords and keys pressed while Super is held
/// are refused (the window manager's).
pub fn capture_key(ctx: &egui::Context) {
    capture_key_for(ctx, cfg!(target_os = "macos"));
}

fn capture_key_for(ctx: &egui::Context, macos: bool) {
    let waiting = CAPTURE.with_borrow_mut(|c| {
        match c {
            // The page was not drawn last frame: it is gone.
            Capture::Waiting { seen } if ctx.cumulative_pass_nr() > *seen + 1 => {
                *c = Capture::Off;
                false
            }
            Capture::Waiting { .. } => true,
            _ => false,
        }
    });
    if !waiting {
        return;
    }
    let super_down = super_held(ctx);
    let mut result = None;
    ctx.input_mut(|i| {
        i.events.retain(|e| {
            if result.is_some() {
                return true;
            }
            let egui::Event::Key {
                key,
                pressed: true,
                modifiers,
                ..
            } = e
            else {
                return !matches!(e, egui::Event::Text(_));
            };
            if macos && *key == Key::Tab && modifiers.mac_cmd {
                return true;
            }
            if mixed_mac_modifiers(*modifiers, macos) && !is_modifier_key(*key) {
                result = Some(Capture::Refused(
                    "Use Command or Control, not both together.",
                ));
                // The system may keep this chord. Do not recode or consume it.
                return true;
            }
            if is_modifier_key(*key) {
                // Pressing a chord sends the modifier's own press first; the key it
                // modifies comes next, and a modifier alone is never a binding.
            } else if *key == Key::Escape {
                result = Some(Capture::Cancelled);
            } else if !macos && super_down {
                // Outside macOS egui's modifiers do not carry Super: the key would arrive as
                // if pressed alone. Hand over the Super key, which Settings refuses by name.
                result = Some(Capture::Got(bare(Key::SuperLeft)));
            } else {
                let chord = Chord::from_press(*key, *modifiers);
                if !modifiers.alt || chord.symbol {
                    result = Some(Capture::Got(chord));
                }
            }
            false
        });
    });
    if let Some(done) = result {
        CAPTURE.set(done);
    }
}

/// How long the second key of a double press (`gg`) may take.
const DOUBLE_PRESS_SECONDS: f64 = 1.0;

/// Consumes this frame's key presses that match a binding that `active` allows for the pressed
/// chord. The caller turns bare-key sections off while a text field has focus, keeps the keys a
/// focused widget needs, and turns most bindings off while a dialog is open; keys of inactive
/// bindings reach the widgets untouched.
pub fn dispatch(ctx: &egui::Context, active: impl Fn(&Binding, &Chord) -> bool) -> Vec<Command> {
    dispatch_for(ctx, active, cfg!(target_os = "macos"))
}

fn dispatch_for(
    ctx: &egui::Context,
    active: impl Fn(&Binding, &Chord) -> bool,
    macos: bool,
) -> Vec<Command> {
    let mut fired = Vec::new();
    // Outside macOS egui's modifiers do not carry Super, so a window-manager shortcut such as
    // Super+H would also arrive as a bare `h`. Super belongs to the window manager: while it is
    // held nothing fires. (egui forgets held keys when the window loses focus, so a release the
    // window manager swallowed cannot leave the keyboard dead.)
    if !macos && super_held(ctx) {
        return fired;
    }
    let pending_id = egui::Id::new("keymap-double-press");
    let mut pending: Option<(Key, f64)> = ctx.data(|d| d.get_temp(pending_id));
    ctx.input_mut(|i| {
        let now = i.time;
        i.events.retain(|e| {
            let egui::Event::Key {
                key,
                pressed: true,
                repeat,
                modifiers,
                ..
            } = e
            else {
                return true;
            };
            let waiting = pending.take();
            for binding in BINDINGS {
                if *repeat && !binding.repeat {
                    continue;
                }
                let Some(chord) = binding.matching_chord(*key, *modifiers, macos) else {
                    continue;
                };
                if !active(binding, &chord) {
                    continue;
                }
                if binding.is_double(chord) {
                    let second =
                        waiting.is_some_and(|(k, t)| k == *key && now - t <= DOUBLE_PRESS_SECONDS);
                    if !second {
                        // The first press only arms the binding.
                        pending = Some((*key, now));
                        return false;
                    }
                }
                fired.push(binding.command);
                return false;
            }
            true
        });
    });
    ctx.data_mut(|d| match pending {
        Some(p) => {
            d.insert_temp(pending_id, p);
        }
        None => d.remove::<(Key, f64)>(pending_id),
    });
    // A bare key also produces a text event; drop those so a widget focused by the command
    // (the filter box after `/`) does not receive the character.
    if fired.iter().any(|f| {
        BINDINGS
            .iter()
            .any(|b| b.command == *f && b.section.is_bare())
    }) || pending.is_some()
    {
        ctx.input_mut(|i| i.events.retain(|e| !matches!(e, egui::Event::Text(_))));
    }
    fired
}

fn super_held(ctx: &egui::Context) -> bool {
    ctx.input(|i| i.key_down(Key::SuperLeft) || i.key_down(Key::SuperRight))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The tables of `docs/keybindings.md`: every row with its default keys on each platform.
    fn reference() -> String {
        let keys = |row: &Binding, macos| {
            let labels: Vec<String> = row
                .default_chords(macos)
                .into_iter()
                .map(|chord| format!("`{}`", row.chord_label(chord, macos)))
                .collect();
            if labels.is_empty() {
                "Not set".to_owned()
            } else {
                labels.join(" or ")
            }
        };
        let mut page = String::new();
        for section in Section::ALL {
            page.extend([format!(
                "\n## {}\n\n{}\n\n| Linux and Windows | macOS | Action |\n|---|---|---|\n",
                section.title(),
                match section {
                    Section::Anywhere => "Work also while a text field has focus.",
                    Section::Plan => {
                        "Only in the Edit commits dialog. It takes the keyboard from everything \
                         under it, so its keys can repeat the views'."
                    }
                    _ => "Only while no text field has focus.",
                }
            )]);
            for row in BINDINGS.iter().filter(|row| row.section == section) {
                page.extend([format!(
                    "| {} | {} | {} |\n",
                    keys(row, false),
                    keys(row, true),
                    row.description
                )]);
            }
        }
        page
    }

    /// The reference page is this table. After a change here, write it again with
    /// `CANOPY_WRITE_DOCS=1 cargo test -p canopy-app the_reference_page`.
    #[test]
    fn the_reference_page_matches_the_table() {
        const START: &str =
            "<!-- keys: written by the test the_reference_page_matches_the_table -->";
        const END: &str = "<!-- keys: end -->";
        let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("..")
            .join("..")
            .join("docs")
            .join("keybindings.md");
        let page = std::fs::read_to_string(&path)
            .expect("the page")
            .replace("\r\n", "\n");
        let (before, rest) = page.split_once(START).expect("where the tables start");
        let (tables, after) = rest.split_once(END).expect("where the tables end");
        let wanted = format!("\n{}\n", reference());
        if std::env::var_os("CANOPY_WRITE_DOCS").is_some() {
            std::fs::write(&path, format!("{before}{START}{wanted}{END}{after}"))
                .expect("the page is written");
        } else {
            assert!(tables == wanted, "docs/keybindings.md is behind the keymap");
        }
    }

    #[test]
    fn labels_read_naturally() {
        assert_eq!(
            ctrl_shift(Key::F).label(),
            format!("{}+Shift+F", mod_label())
        );
        assert_eq!(shifted(Key::G).label(), "G");
        assert_eq!(bare(Key::G).label(), "g");
        assert_eq!(symbol(Key::Questionmark).label(), "?");
        assert_eq!(bare(Key::Space).label(), "Space");
    }

    #[test]
    fn no_chord_is_bound_twice_in_overlapping_scopes() {
        let mut seen: Vec<(Chord, Section)> = Vec::new();
        for b in BINDINGS {
            for c in b.chords {
                assert!(
                    !seen
                        .iter()
                        .any(|(s, section)| s == c && section.overlaps(b.section)),
                    "{} is bound twice",
                    c.label()
                );
                seen.push((*c, b.section));
            }
        }
        // Only a dialog's section stands apart, and never from the keys that work everywhere.
        for a in Section::ALL {
            for b in Section::ALL {
                let apart = (a == Section::Plan) != (b == Section::Plan)
                    && ![a, b].contains(&Section::Anywhere);
                assert_eq!(a.overlaps(b), !apart, "{a:?} and {b:?}");
            }
        }
    }

    #[test]
    fn bare_keys_have_no_ctrl_and_global_keys_need_ctrl_or_function_keys() {
        for b in BINDINGS {
            for c in b.chords {
                if b.section.is_bare() {
                    // Vim's half-page motions are the one Ctrl exception, and only in lists.
                    let half_page = matches!(b.command, Command::PageDown | Command::PageUp);
                    // The commit editor has the keyboard to itself.
                    let modal = b.section.is_modal();
                    assert!(
                        !c.ctrl || half_page || modal,
                        "{} in a bare section",
                        c.label()
                    );
                } else {
                    assert!(
                        c.ctrl || types_nothing(c.key),
                        "{} would fire while typing",
                        c.label()
                    );
                }
            }
        }
    }

    #[test]
    fn alt_belongs_to_the_window_manager_and_the_terminal() {
        for b in BINDINGS {
            for c in b.chords.iter().filter(|c| !c.symbol) {
                let held = Modifiers {
                    alt: true,
                    ctrl: c.ctrl,
                    shift: c.shift,
                    command: c.ctrl,
                    ..Modifiers::NONE
                };
                assert!(!c.matches(c.key, held), "{} fires with Alt held", c.label());
            }
        }
    }

    /// Omarchy's chords that are not Super chords: window cycling, monitor focus, close all
    /// windows, and the push-to-talk dictation key (`hypr/bindings/*.lua`).
    #[test]
    fn nothing_fires_on_a_chord_omarchy_owns() {
        let alt = Modifiers::ALT;
        let ctrl_alt = Modifiers::ALT | Modifiers::COMMAND;
        let owned = [
            (Key::Tab, alt),
            (Key::Tab, alt | Modifiers::SHIFT),
            (Key::Tab, ctrl_alt),
            (Key::Tab, ctrl_alt | Modifiers::SHIFT),
            (Key::Delete, ctrl_alt),
            (Key::F9, Modifiers::NONE),
        ];
        for (key, held) in owned {
            for b in BINDINGS {
                assert!(
                    !b.chords.iter().any(|c| c.matches(key, held)),
                    "{key:?} with {held:?} would fire {:?}",
                    b.command
                );
            }
        }
    }

    #[test]
    fn shift_turns_a_family_around() {
        let chord = |command: Command| {
            BINDINGS
                .iter()
                .filter(|b| b.command == command)
                .max_by_key(|b| b.section.is_bare())
                .map(|b| b.chords[0])
                .expect("bound")
        };
        for (forward, back) in [
            (Command::Pull, Command::Push),
            (Command::Stash, Command::PopStash),
            (Command::TakeBoth, Command::TakeBothTheirsFirst),
            (Command::NextTab, Command::PrevTab),
            (Command::First, Command::Last),
        ] {
            let (f, r) = (chord(forward), chord(back));
            assert!(
                f.key == r.key && f.ctrl == r.ctrl && !f.shift && r.shift,
                "{forward:?} and {back:?} must differ by Shift only"
            );
        }
    }

    /// Shift+F10 opens a focused row's context menu (`ui/kit/menu.rs`), so the table lists it for
    /// the cheatsheet and Settings.
    #[test]
    fn shift_f10_is_in_the_table_and_the_cheatsheet() {
        let rows: Vec<&Binding> = BINDINGS
            .iter()
            .filter(|b| b.chords.contains(&shifted(Key::F10)))
            .collect();
        assert_eq!(rows.len(), 1, "one row owns Shift+F10");
        assert!(listed_here(rows[0]));
        assert_eq!(all_keys(rows[0].command), ["Shift+F10"]);
        assert_eq!(hint(rows[0].command), "Shift+F10");
        assert!(rows[0].section.is_bare(), "not while typing");
    }

    /// A widget that owns a command's key takes it from the table: whatever chord the table lists
    /// for `ContextMenu`, and no other key.
    #[test]
    fn a_widget_consumes_the_chords_the_table_lists_for_its_command() {
        let press = |key: Key, modifiers: Modifiers| egui::Event::Key {
            key,
            physical_key: Some(key),
            pressed: true,
            repeat: false,
            modifiers,
        };
        let ctx = egui::Context::default();
        let mut consumed = (false, false);
        let mut left = 0;
        let mut out = ctx.run_ui(
            egui::RawInput {
                events: vec![
                    press(Key::F10, Modifiers::NONE),
                    press(Key::F10, Modifiers::SHIFT),
                ],
                ..Default::default()
            },
            |ui| {
                ui.input_mut(|i| {
                    consumed.0 = consume(i, Command::ContextMenu);
                    consumed.1 = consume(i, Command::ContextMenu);
                    left = i.events.len();
                });
            },
        );
        out.textures_delta.clear();
        assert_eq!(consumed, (true, false), "the Shift+F10 press, once");
        assert_eq!(left, 1, "the bare F10 press is left alone");
    }

    fn platform_press(key: Key, modifiers: Modifiers, macos: bool) -> (Vec<Command>, bool) {
        let ctx = egui::Context::default();
        let press = egui::Event::Key {
            key,
            physical_key: Some(key),
            pressed: true,
            repeat: false,
            modifiers,
        };
        let mut result = (Vec::new(), false);
        let mut output = ctx.run_ui(
            egui::RawInput {
                events: vec![press.clone()],
                ..Default::default()
            },
            |ui| {
                result.0 = dispatch_for(ui.ctx(), |b, _| b.section == S::Anywhere, macos);
                result.1 = ui.input(|i| i.events.contains(&press));
            },
        );
        output.textures_delta.clear();
        result
    }

    /// A finite default corpus, not a claim about arbitrary desktop or input-method settings.
    /// Inject events only; the OS normally intercepts many of these before Canopy receives them.
    #[test]
    fn no_default_binds_a_chord_the_system_keeps() {
        apply_saved(&BTreeMap::new());

        let event = |key, modifiers| egui::Event::Key {
            key,
            physical_key: Some(key),
            pressed: true,
            repeat: false,
            modifiers,
        };
        let dispatch = |key, modifiers, macos, super_key: Option<Key>| {
            let press = event(key, modifiers);
            let events = super_key
                .map(|key| event(key, Modifiers::NONE))
                .into_iter()
                .chain([press.clone()])
                .collect();
            let ctx = egui::Context::default();
            let mut receipt = (Vec::new(), false);
            ctx.run_ui(
                egui::RawInput {
                    events,
                    ..Default::default()
                },
                |ui| {
                    // Include bare sections as well as global defaults, including macOS aliases.
                    receipt.0 = dispatch_for(ui.ctx(), |_, _| true, macos);
                    receipt.1 = ui.input(|input| input.events.contains(&press));
                },
            )
            .drop_without_applying_deltas();
            receipt
        };
        let ctrl = CTRL;
        let shift = SHIFT;
        let mac_ctrl = MAC_CONTROL;
        let mut conflicts = Vec::new();
        let mut leaves_alone = |profile, key, modifiers, macos, super_key| {
            let (fired, retained) = dispatch(key, modifiers, macos, super_key);
            if !fired.is_empty() || !retained {
                conflicts.push(format!("{profile}: {super_key:?} {modifiers:?}+{key:?} -> {fired:?}; event retained: {retained}"));
            }
        };
        for desktop in Desktop::ALL {
            let macos = desktop == Desktop::MacOs;
            let kept = RESERVED.iter().filter(|kept| kept.desktop == desktop);
            assert!(kept.clone().count() > 0, "{desktop:?} keeps shortcuts too");
            for kept in kept {
                leaves_alone(desktop.name(), kept.key, kept.held, macos, None);
            }
            // egui reports the Super key itself, not a Super bit in Modifiers.
            for side in [Key::SuperLeft, Key::SuperRight] {
                for key in [Key::J, Key::Space, Key::Tab] {
                    if !macos {
                        leaves_alone(desktop.name(), key, Modifiers::NONE, false, Some(side));
                    }
                }
            }
        }

        let allows = |key, modifiers, macos, command| {
            let (fired, retained) = dispatch(key, modifiers, macos, None);
            assert!(!retained, "{key:?} should be consumed");
            assert!(
                fired == [command],
                "{modifiers:?}+{key:?} should fire {command:?}: {fired:?}"
            );
        };
        // Explicit same-action exceptions: Apple's Quit and Close Window or Tab.
        allows(Key::Q, MAC_CMD, true, C::Quit);
        allows(Key::W, MAC_CMD, true, C::CloseTab);
        for (macos, physical_ctrl, palette_modifier) in
            [(false, ctrl, ctrl), (true, mac_ctrl, MAC_CMD)]
        {
            allows(Key::Tab, physical_ctrl, macos, C::NextTab);
            allows(Key::Tab, physical_ctrl | shift, macos, C::PrevTab);
            for key in [Key::K, Key::P] {
                allows(key, palette_modifier, macos, C::Palette);
            }
        }
        for (bracket, brace, command) in [
            (Key::OpenBracket, Key::OpenCurlyBracket, C::PrevTab),
            (Key::CloseBracket, Key::CloseCurlyBracket, C::NextTab),
        ] {
            for key in [bracket, brace] {
                allows(key, MAC_CMD | shift, true, command);
            }
        }
        assert!(
            conflicts.is_empty(),
            "reserved chords reached Canopy: {conflicts:#?}"
        );
    }

    #[test]
    fn mac_capture_does_not_turn_control_command_into_command() {
        let ctx = egui::Context::default();
        let expected = ctrl(Key::Q);
        for (modifiers, captured, retained) in [
            (
                MAC_CMD | Modifiers::CTRL,
                Captured::Refused("Use Command or Control, not both together."),
                true,
            ),
            (MAC_CMD, Captured::Key(expected), false),
            (Modifiers::CTRL, Captured::Key(expected), false),
        ] {
            start_capture(&ctx);
            let press = egui::Event::Key {
                key: Key::Q,
                physical_key: Some(Key::Q),
                pressed: true,
                repeat: false,
                modifiers,
            };
            ctx.run_ui(
                egui::RawInput {
                    events: vec![press.clone()],
                    ..Default::default()
                },
                |ui| {
                    capture_key_for(ui.ctx(), true);
                    assert_eq!(ui.input(|i| i.events.contains(&press)), retained);
                },
            )
            .drop_without_applying_deltas();
            assert_eq!(take_capture(), Some(captured));
        }
    }

    #[test]
    fn mac_capture_leaves_the_app_switcher_event_and_keeps_waiting() {
        let ctx = egui::Context::default();
        for physical in [MAC_CMD, MAC_CMD | Modifiers::CTRL] {
            for modifiers in [physical, physical | Modifiers::SHIFT] {
                start_capture(&ctx);
                let press = egui::Event::Key {
                    key: Key::Tab,
                    physical_key: Some(Key::Tab),
                    pressed: true,
                    repeat: false,
                    modifiers,
                };
                // Test the forwarded event after egui's own focus-navigation handling.
                ctx.run_ui(egui::RawInput::default(), |ui| {
                    ui.input_mut(|i| i.events.push(press.clone()));
                    capture_key_for(ui.ctx(), true);
                    assert!(ui.input(|i| i.events.contains(&press)));
                })
                .drop_without_applying_deltas();
                assert!(is_capturing(), "{modifiers:?}+Tab ended capture");
                assert_eq!(take_capture(), None);
                cancel_capture();
            }
        }
    }

    #[test]
    fn mac_tab_switching_uses_physical_control_and_leaves_the_app_switcher_alone() {
        for (shift, expected) in [(false, C::NextTab), (true, C::PrevTab)] {
            let control = Modifiers {
                shift,
                ..Modifiers::CTRL
            };
            let command = Modifiers { shift, ..MAC_CMD };
            assert_eq!(
                platform_press(Key::Tab, control, true),
                (vec![expected], false),
            );
            assert_eq!(platform_press(Key::Tab, command, true), (Vec::new(), true));
            assert_eq!(
                platform_press(Key::Tab, control | command, true),
                (Vec::new(), true)
            );
            assert_eq!(
                platform_press(Key::Tab, control | Modifiers::COMMAND, false),
                (vec![expected], false),
            );
        }
        let next = binding_by_id("NextTab.Anywhere").expect("next tab");
        let prev = binding_by_id("PrevTab.Anywhere").expect("previous tab");
        assert_eq!(next.keys_for(true), ["Ctrl+Tab", "Cmd+Shift+]"]);
        assert_eq!(prev.keys_for(true), ["Ctrl+Shift+Tab", "Cmd+Shift+["]);
        assert_eq!(next.keys_for(false), ["Ctrl+Tab"]);
        assert_eq!(prev.keys_for(false), ["Ctrl+Shift+Tab"]);
    }

    #[test]
    fn mac_tab_bracket_alternates_accept_shifted_braces_and_yield_to_custom_shortcuts() {
        let cmd_shift = MAC_CMD | Modifiers::SHIFT;
        for (bracket, brace, expected) in [
            (Key::OpenBracket, Key::OpenCurlyBracket, C::PrevTab),
            (Key::CloseBracket, Key::CloseCurlyBracket, C::NextTab),
        ] {
            for key in [bracket, brace] {
                assert_eq!(
                    platform_press(key, cmd_shift, true),
                    (vec![expected], false),
                );
                for ignored in [
                    MAC_CMD,
                    Modifiers::CTRL | Modifiers::SHIFT,
                    cmd_shift | Modifiers::ALT,
                ] {
                    assert_eq!(platform_press(key, ignored, true), (Vec::new(), true));
                }
                assert_eq!(
                    platform_press(
                        key,
                        Modifiers::CTRL | Modifiers::COMMAND | Modifiers::SHIFT,
                        false
                    ),
                    (Vec::new(), true),
                );
            }
        }

        let next = binding_by_id("NextTab.Anywhere").expect("next tab");
        let prev = binding_by_id("PrevTab.Anywhere").expect("previous tab");
        let settings = binding_by_id("Settings.Anywhere").expect("settings");
        let custom_brace = ctrl_symbol(Key::CloseCurlyBracket);
        assert_eq!(rebind_problem(settings, custom_brace), None);
        let saved = BTreeMap::from([
            (binding_id(settings), custom_brace.to_text()),
            (binding_id(prev), ctrl_shift(Key::F2).to_text()),
        ]);
        let mut round_trip = saved.clone();
        assert_eq!(drop_ignored(&mut round_trip), 0);
        assert_eq!(round_trip, saved);
        apply_saved(&round_trip);
        assert_eq!(next.keys_for(true), ["Ctrl+Tab"]);
        assert_eq!(prev.keys_for(true), ["Cmd+Shift+F2"]);
        assert_eq!(
            platform_press(Key::CloseCurlyBracket, cmd_shift, true),
            (vec![C::Settings], false),
        );
        assert_eq!(
            platform_press(Key::OpenBracket, cmd_shift, true),
            (Vec::new(), true)
        );
        apply_saved(&BTreeMap::new());
    }

    #[test]
    fn matching_respects_shift() {
        let m = Modifiers::NONE;
        assert!(bare(Key::G).matches(Key::G, m));
        assert!(!shifted(Key::G).matches(Key::G, m));
        assert!(shifted(Key::G).matches(Key::G, Modifiers::SHIFT));
        assert!(symbol(Key::Questionmark).matches(Key::Questionmark, Modifiers::SHIFT));
        assert!(!bare(Key::G).matches(Key::G, Modifiers::ALT));
        assert!(ctrl(Key::K).matches(Key::K, Modifiers::COMMAND));
        // `[` typed with AltGr (German, Nordic layouts) is still `[`.
        assert!(symbol(Key::OpenBracket).matches(Key::OpenBracket, Modifiers::ALT));
        assert!(!symbol(Key::OpenBracket).matches(Key::OpenBracket, Modifiers::COMMAND));
    }

    #[test]
    fn altgr_presses_match_plain_symbols_never_ctrl_chords() {
        let alt = Modifiers::ALT;
        let ctrl_alt = Modifiers::ALT | Modifiers::COMMAND;
        // Alt alone types the character on every platform.
        assert!(symbol(Key::Plus).matches(Key::Plus, alt));
        assert!(!ctrl_symbol(Key::Plus).matches(Key::Plus, alt));
        // Ctrl+Alt is AltGr on Windows only; elsewhere it is a Ctrl press.
        assert_eq!(
            symbol(Key::Plus).matches(Key::Plus, ctrl_alt),
            cfg!(windows)
        );
        assert_eq!(
            ctrl_symbol(Key::Plus).matches(Key::Plus, ctrl_alt),
            !cfg!(windows)
        );
    }

    #[test]
    fn every_command_with_a_hint() {
        assert!(
            !hint(Command::Palette).is_empty(),
            "the palette has no hint"
        );
        assert_eq!(hint(Command::Fetch), format!("{}+Shift+F · f", mod_label()));
        assert_eq!(hint(Command::TakeOurs), "h");
        assert_eq!(hint(Command::First), "gg");
    }

    fn press(key: Key) -> egui::Event {
        egui::Event::Key {
            key,
            physical_key: None,
            pressed: true,
            repeat: false,
            modifiers: Modifiers::NONE,
        }
    }

    fn release(key: Key) -> egui::Event {
        egui::Event::Key {
            key,
            physical_key: None,
            pressed: false,
            repeat: false,
            modifiers: Modifiers::NONE,
        }
    }

    fn fire(events: Vec<egui::Event>) -> Vec<Command> {
        let ctx = egui::Context::default();
        let mut fired = Vec::new();
        let raw = egui::RawInput {
            events,
            ..Default::default()
        };
        let mut output = ctx.run_ui(raw, |ui| fired = dispatch(ui.ctx(), |_, _| true));
        output.textures_delta.clear();
        fired
    }

    /// #176: leave modified Space to input methods and the system launcher, not to Canopy.
    #[test]
    fn the_default_palette_shortcuts_leave_modified_space_alone() {
        for modifiers in [
            Modifiers::CTRL | Modifiers::COMMAND,
            Modifiers::CTRL,
            Modifiers::MAC_CMD | Modifiers::COMMAND,
        ] {
            let key_press = |key| egui::Event::Key {
                key,
                physical_key: None,
                pressed: true,
                repeat: false,
                modifiers,
            };
            assert!(
                fire(vec![key_press(Key::Space)]).is_empty(),
                "Space must not match with {modifiers:?}"
            );
            for key in [Key::K, Key::P] {
                let fired = fire(vec![key_press(key)]);
                assert!(
                    fired == [Command::Palette],
                    "{key:?} should open the palette with {modifiers:?}: {fired:?}"
                );
            }
        }
    }

    #[test]
    fn super_combinations_never_reach_bare_keys() {
        assert!(!fire(vec![press(Key::J)]).is_empty(), "j fires nothing");
        let held = fire(vec![press(Key::SuperLeft), press(Key::J)]);
        if cfg!(target_os = "macos") {
            assert!(!held.is_empty(), "Cmd+J fires nothing");
        } else {
            assert!(held.is_empty(), "{held:?}");
        }
    }

    #[test]
    fn gg_needs_two_presses() {
        let fired = fire(vec![press(Key::G)]);
        assert!(fired.is_empty(), "{fired:?}");
        let both = fire(vec![press(Key::G), release(Key::G), press(Key::G)]);
        assert_eq!(both, [Command::First]);
        // Held down, the key repeats: that is not a double press.
        let fired = fire(vec![press(Key::G), press(Key::G)]);
        assert!(fired.is_empty(), "{fired:?}");
        assert!(
            fire(vec![
                press(Key::G),
                release(Key::G),
                press(Key::J),
                press(Key::G)
            ])
            .iter()
            .all(|f| *f != Command::First)
        );
        let home = fire(vec![press(Key::Home)]);
        assert_eq!(home, [Command::First]);
    }

    #[test]
    fn the_cheatsheet_lists_each_command_once() {
        let listed: Vec<Command> = BINDINGS
            .iter()
            .filter(|b| listed_here(b))
            .map(|b| b.command)
            .collect();
        for b in BINDINGS {
            assert_eq!(
                listed.iter().filter(|c| **c == b.command).count(),
                1,
                "{:?}",
                b.command
            );
        }
        assert_eq!(
            all_keys(Command::Fetch),
            vec![format!("{}+Shift+F", mod_label()), "f".to_owned()]
        );
    }

    #[test]
    fn bisect_commands_are_unbound_until_a_key_is_set() {
        apply_saved(&BTreeMap::new());
        for (id, command) in [
            ("BisectStart.Repository", Command::BisectStart),
            ("BisectStartFromGood.History", Command::BisectStartFromGood),
            ("BisectFirstGood.History", Command::BisectFirstGood),
            ("BisectMarkGood.Repository", Command::BisectMarkGood),
            ("BisectMarkBad.Repository", Command::BisectMarkBad),
            ("BisectSkip.Repository", Command::BisectSkip),
            ("BisectReset.Repository", Command::BisectReset),
        ] {
            let row = binding_by_id(id).expect("a Keyboard row");
            assert_eq!(row.command, command);
            assert!(row.current_chords().is_empty(), "{id}");
            assert!(all_keys(command).is_empty(), "{id}");
        }

        let v = || {
            fire(vec![press(Key::V)])
                .into_iter()
                .any(|key| key == Command::BisectReset)
        };
        assert!(!v());
        apply_saved(&BTreeMap::from([(
            "BisectReset.Repository".into(),
            bare(Key::V).to_text(),
        )]));
        assert!(v());
        assert_eq!(hint(Command::BisectReset), "v");
        apply_saved(&BTreeMap::new());
        assert!(!v());
    }

    /// Settings → Keyboard: a row's key saved as text moves the command to it, the old key stops
    /// working, hints and the cheatsheet follow, and clearing the entry restores the table.
    #[test]
    fn a_changed_key_fires_the_command_and_the_old_one_does_not() {
        let fetch = binding_by_id("Fetch.Repository").expect("a row");
        assert_eq!(fetch.chords, [bare(Key::F)]);
        let saved = BTreeMap::from([("Fetch.Repository".to_owned(), bare(Key::V).to_text())]);
        apply_saved(&saved);
        let fired = |key| fire(vec![press(key)]).contains(&Command::Fetch);
        assert!(fired(Key::V), "the new key fires it");
        assert!(!fired(Key::F), "the old key does not");
        assert_eq!(hint(Command::Fetch), format!("{}+Shift+F · v", mod_label()));
        assert_eq!(
            all_keys(Command::Fetch),
            vec![format!("{}+Shift+F", mod_label()), "v".to_owned()],
            "the cheatsheet shows it"
        );
        apply_saved(&BTreeMap::new());
        assert!(
            fired(Key::F) && !fired(Key::V),
            "cleared, the table is back"
        );
    }

    /// A saved or imported file cannot leave a key doing two things or take one that is not
    /// ours to give; swapping two keys is fine.
    #[test]
    fn saved_keys_that_break_a_rule_are_ignored() {
        let text = |c: Chord| c.to_text();
        let fetch = |c: Chord| ("Fetch.Repository".to_owned(), text(c));
        let key_of = |id: &str| binding_by_id(id).map(Binding::current_chords);
        let ours = || key_of("Fetch.Repository").expect("a row");
        for (why, saved) in [
            ("another row's key", BTreeMap::from([fetch(bare(Key::J))])),
            ("Super", BTreeMap::from([fetch(bare(Key::SuperLeft))])),
            (
                "Ctrl in a single-key row",
                BTreeMap::from([fetch(ctrl(Key::V))]),
            ),
            (
                "not a chord",
                BTreeMap::from([("Fetch.Repository".into(), "nonsense".into())]),
            ),
            (
                "no such row",
                BTreeMap::from([("Nothing.Anywhere".into(), text(bare(Key::V)))]),
            ),
            (
                "bare key that works while typing",
                BTreeMap::from([("Palette.Anywhere".into(), text(bare(Key::V)))]),
            ),
        ] {
            apply_saved(&saved);
            assert_eq!(ours(), [bare(Key::F)], "{why}");
        }
        let pull = ("Pull.Repository".to_owned(), text(bare(Key::F)));
        apply_saved(&BTreeMap::from([fetch(bare(Key::P)), pull]));
        assert_eq!(ours(), [bare(Key::P)], "a swap holds");
        assert_eq!(key_of("Pull.Repository"), Some(vec![bare(Key::F)]));
        // Two rows asking for the same free key: only one of them gets it.
        apply_saved(&BTreeMap::from([
            fetch(bare(Key::V)),
            ("Pull.Repository".to_owned(), text(bare(Key::V))),
        ]));
        assert_eq!(ours(), [bare(Key::F)]);
        assert_eq!(key_of("Pull.Repository"), Some(vec![bare(Key::V)]));
        apply_saved(&BTreeMap::new());
    }

    /// What `apply_saved` ignores is also dropped from the saved text, so it is not saved or
    /// exported again; a valid key, a swap and a key equal to the table's stay as they are.
    #[test]
    fn dropping_ignored_keys_keeps_the_valid_ones() {
        let text = |c: Chord| c.to_text();
        let entry = |id: &str, c: Chord| (id.to_owned(), text(c));
        let valid = [
            entry("Fetch.Repository", bare(Key::P)),
            entry("Pull.Repository", bare(Key::F)),
            entry("NewBranch.Repository", bare(Key::W)),
            entry("Stash.Repository", bare(Key::S)),
        ];
        let mut saved: BTreeMap<String, String> = valid.iter().cloned().collect();
        assert_eq!(drop_ignored(&mut saved), 0, "nothing to drop");
        assert_eq!(saved, valid.iter().cloned().collect(), "untouched");

        let broken = [
            entry("Push.Repository", bare(Key::SuperLeft)),
            entry("MergeDialog.Repository", bare(Key::F9)),
            entry("Discard.Changes", bare(Key::Tab)),
            entry("PopStash.Repository", ctrl(Key::V)),
            ("Nothing.Anywhere".to_owned(), text(bare(Key::V))),
            ("Tag.History".to_owned(), "nonsense".to_owned()),
            // The tab jumps shared one row before each had its own: it names none now.
            entry("JumpTab.Anywhere", ctrl(Key::V)),
            // Another row's key.
            entry("Up.Navigate", bare(Key::J)),
        ];
        saved.extend(broken.iter().cloned());
        // Two rows asking for one free key: one of them gets it, the other does not.
        saved.extend([
            entry("First.Navigate", bare(Key::V)),
            entry("Last.Navigate", bare(Key::V)),
        ]);
        let dropped = drop_ignored(&mut saved);
        assert_eq!(dropped, broken.len() + 1, "{saved:?}");
        let (first, last) = (
            saved.remove("First.Navigate").is_some(),
            saved.remove("Last.Navigate").is_some(),
        );
        assert!(first != last, "exactly one of the two keeps the key");
        assert_eq!(
            saved,
            valid.iter().cloned().collect(),
            "only the valid remain"
        );
        // What stays is what applies.
        apply_saved(&saved);
        assert_eq!(
            binding_by_id("Fetch.Repository").map(Binding::current_chords),
            Some(vec![bare(Key::P)])
        );
        apply_saved(&BTreeMap::new());
    }

    #[test]
    fn a_cleared_key_stays_unbound_until_reset_and_can_be_reused() {
        let fetch = binding_by_id("Fetch.Repository").expect("Fetch row");
        let stage = binding_by_id("ToggleStage.Changes").expect("Stage row");
        let id = binding_id(fetch);
        let mut saved = BTreeMap::from([(id, UNBOUND.to_owned())]);
        assert_eq!(
            drop_ignored(&mut saved),
            0,
            "unbinding survives load and import"
        );
        apply_saved(&saved);
        assert!(is_customised(fetch));
        assert_eq!(fetch.current_chords(), Vec::<Chord>::new());
        assert!(!all_keys(Command::Fetch).iter().any(|label| label == "f"));
        assert!(!fire(vec![press(Key::F)]).contains(&Command::Fetch));
        assert_eq!(rebind_problem(stage, bare(Key::F)), None);

        saved.insert(binding_id(stage), bare(Key::F).to_text());
        assert_eq!(
            drop_ignored(&mut saved),
            0,
            "the released key may be reused"
        );
        apply_saved(&saved);
        assert_eq!(stage.current_chords(), vec![bare(Key::F)]);
        let reason = reset_problem(fetch).expect("the released key now belongs to Stage");
        assert!(reason.contains(stage.description), "{reason}");
        assert!(
            fetch.current_chords().is_empty(),
            "reset did not take the key back"
        );
        apply_saved(&BTreeMap::new());
        assert_eq!(fetch.current_chords(), vec![bare(Key::F)]);
        assert_eq!(stage.current_chords(), vec![bare(Key::Space)]);
    }

    #[test]
    fn a_saved_file_cannot_clear_the_keys_with_no_other_way_in() {
        let mut kept = 0;
        for row in BINDINGS.iter().filter(|row| !is_clearable(row)) {
            let saved = BTreeMap::from([(binding_id(row), UNBOUND.to_owned())]);
            assert!(usable(&saved).is_empty(), "{}", binding_id(row));
            kept += 1;
        }
        assert!(kept >= 2);
    }

    #[test]
    fn resetting_a_cleared_multi_key_navigation_row_restores_all_shipped_keys() {
        let row = binding_by_id("PageDown.Navigate").expect("Page down row");
        let mut saved = BTreeMap::from([(binding_id(row), UNBOUND.to_owned())]);
        apply_saved(&saved);
        assert_eq!(row.current_chords(), Vec::<Chord>::new());
        assert_eq!(
            reset_problem(row),
            None,
            "a shipped Ctrl key is valid on Reset"
        );
        saved.remove(&binding_id(row));
        apply_saved(&saved);
        assert_eq!(
            row.current_chords(),
            vec![bare(Key::PageDown), ctrl(Key::D)]
        );
    }

    /// #176: a row can have several keys, up to a limit; each fires it, none twice, and one key
    /// that another row uses drops the whole entry.
    #[test]
    fn a_row_can_have_several_keys() {
        let fetch = binding_by_id("Fetch.Repository").expect("a row");
        let keys = [bare(Key::F), bare(Key::V)];
        let saved = |chords: &[Chord]| BTreeMap::from([(binding_id(fetch), keys_to_text(chords))]);
        assert_eq!(add_problem(fetch, bare(Key::V)), None);
        assert!(add_problem(fetch, bare(Key::F)).is_some_and(|why| why.contains("already has f")));
        assert!(
            add_problem(fetch, bare(Key::J)).is_some_and(|why| why.ends_with("already uses j."))
        );
        apply_saved(&saved(&keys));
        assert_eq!(fetch.current_chords(), keys);
        assert_eq!(fetch.keys(), ["f", "v"]);
        for key in [Key::F, Key::V] {
            assert_eq!(fire(vec![press(key)]), [Command::Fetch]);
        }
        let four = [Key::F, Key::V, Key::X, Key::Q].map(bare);
        apply_saved(&saved(&four));
        assert_eq!(fetch.current_chords(), four);
        assert!(add_problem(fetch, bare(Key::F2)).is_some_and(|why| why.contains("at most")));
        for bad in ["F V X Q F2", "F F", "F  V", "F J", " F", "", "F unbound"] {
            let mut file = BTreeMap::from([(binding_id(fetch), bad.to_owned())]);
            assert_eq!(drop_ignored(&mut file), 1, "{bad:?} is not taken");
        }
        apply_saved(&BTreeMap::new());
    }

    /// Adding a key to a row keeps what its own keys do: `gg` still takes two presses, and Ctrl+D
    /// stays with Down a page, which could not be given it.
    #[test]
    fn adding_a_key_keeps_the_rows_own_keys() {
        let first = binding_by_id("First.Navigate").expect("a row");
        let page = binding_by_id("PageDown.Navigate").expect("a row");
        let with = |row: &Binding, key| {
            let mut chords = row.current_chords();
            chords.push(bare(key));
            (binding_id(row), keys_to_text(&chords))
        };
        let mut saved = BTreeMap::from([with(first, Key::V), with(page, Key::X)]);
        assert_eq!(drop_ignored(&mut saved), 0, "{saved:?}");
        apply_saved(&saved);
        assert_eq!(first.keys(), ["gg", "Home", "v"]);
        assert!(
            fire(vec![press(Key::G)]).is_empty(),
            "one press only arms it"
        );
        assert_eq!(
            fire(vec![press(Key::G), release(Key::G), press(Key::G)]),
            [Command::First]
        );
        assert_eq!(fire(vec![press(Key::V)]), [Command::First]);
        assert_eq!(page.current_chords().len(), 3);
        assert!(page.current_chords().contains(&ctrl(Key::D)));
        apply_saved(&BTreeMap::new());
    }

    /// Each tab jump is a row of its own: its key can be changed and cleared like any other.
    #[test]
    fn the_tab_jumps_can_be_changed_and_cleared() {
        let ctrl_press = |key| egui::Event::Key {
            key,
            physical_key: None,
            pressed: true,
            repeat: false,
            modifiers: CTRL,
        };
        assert_eq!(fire(vec![ctrl_press(Key::Num3)]), [Command::JumpTab(3)]);
        let third = binding_by_id("JumpTab3.Anywhere").expect("a row");
        assert_eq!(third.command, Command::JumpTab(3));
        apply_saved(&BTreeMap::from([
            (binding_id(third), ctrl(Key::G).to_text()),
            ("JumpTab9.Anywhere".to_owned(), UNBOUND.to_owned()),
        ]));
        assert_eq!(fire(vec![ctrl_press(Key::G)]), [Command::JumpTab(3)]);
        for old in [Key::Num3, Key::Num9] {
            let fired = fire(vec![ctrl_press(old)]);
            assert!(fired.is_empty(), "{old:?} fires {fired:?}");
        }
        apply_saved(&BTreeMap::new());
    }

    /// A default added after keys could be changed gives way to the key someone already chose.
    #[test]
    fn a_new_default_yields_to_a_saved_choice() {
        let fetch = binding_by_id("Fetch.Repository").expect("a row");
        for row in BINDINGS.iter().filter(|row| row.yields) {
            let [chord] = row.chords else {
                panic!("{:?} has one default", row.command);
            };
            assert_eq!(row.current_chords(), [*chord]);
            let mut saved = BTreeMap::from([(binding_id(fetch), chord.to_text())]);
            assert_eq!(drop_ignored(&mut saved), 0, "{} stays", chord.label());
            apply_saved(&saved);
            assert_eq!(fetch.current_chords(), [*chord]);
            assert!(
                row.current_chords().is_empty(),
                "{:?} gave way",
                row.command
            );
            assert!(!is_customised(row));
            apply_saved(&BTreeMap::new());
            // Chosen now, in Settings, the key is refused and the row that has it is named.
            assert!(rebind_problem(fetch, *chord).is_some());
        }
    }

    /// A key the desktop keeps can be chosen, with a warning that names the desktop.
    #[cfg(all(unix, not(target_os = "macos")))]
    #[test]
    fn a_chosen_key_the_desktop_uses_is_pointed_out() {
        let palette = binding_by_id("Palette.Anywhere").expect("a row");
        assert_eq!(rebind_problem(palette, ctrl(Key::Space)), None);
        assert_eq!(
            system_use(ctrl(Key::Space)).as_deref(),
            Some("Fcitx uses Ctrl+Space to switch input methods, so it may not reach Canopy.")
        );
        assert_eq!(system_use(ctrl(Key::K)), None);
    }

    #[test]
    fn rebinding_names_the_row_that_has_the_key() {
        let fetch = binding_by_id("Fetch.Repository").expect("a row");
        let why = rebind_problem(fetch, bare(Key::J)).expect("taken");
        assert!(why.ends_with("already uses j."), "{why}");
        assert_eq!(rebind_problem(fetch, bare(Key::V)), None);
        assert_eq!(rebind_problem(fetch, bare(Key::F)), None, "its own key");
        assert!(rebind_problem(fetch, bare(Key::Tab)).is_some());
    }

    #[test]
    fn every_chord_of_the_table_reads_back_from_its_text() {
        for b in BINDINGS {
            for c in b.chords {
                assert_eq!(Chord::from_text(&c.to_text()), Some(*c), "{}", c.label());
            }
        }
        assert_eq!(Chord::from_text("ctrl+ctrl+K"), None);
        assert_eq!(Chord::from_text("ctrl+"), None);
    }

    /// Settings waits for the next press: it takes it before any binding does, Esc cancels,
    /// and a capture the page stopped asking for ends.
    #[test]
    fn a_waiting_capture_takes_the_next_key_before_the_keymap() {
        let run = |ctx: &egui::Context, events: Vec<egui::Event>| {
            let mut fired = Vec::new();
            let mut output = ctx.run_ui(
                egui::RawInput {
                    events,
                    ..Default::default()
                },
                |ui| {
                    capture_key(ui.ctx());
                    fired = dispatch(ui.ctx(), |_, _| true);
                },
            );
            output.textures_delta.clear();
            fired
        };
        let ctx = egui::Context::default();
        start_capture(&ctx);
        assert!(is_capturing());
        let fired = run(&ctx, vec![press(Key::J)]);
        assert!(fired.is_empty(), "j went to Settings: {fired:?}");
        assert_eq!(take_capture(), Some(Captured::Key(bare(Key::J))));
        assert!(!is_capturing());

        start_capture(&ctx);
        run(&ctx, vec![press(Key::Escape)]);
        assert_eq!(take_capture(), Some(Captured::Cancelled), "Esc cancels");

        start_capture(&ctx);
        for _ in 0..3 {
            run(&ctx, Vec::new());
        }
        assert!(!is_capturing(), "nobody kept it alive");
        assert_eq!(take_capture(), None);
    }

    /// Pressing a chord sends the modifier's own key press first (`ControlLeft`), then the key
    /// with the modifiers held: the capture waits for the key, and a modifier alone never
    /// becomes a binding.
    #[test]
    fn a_capture_waits_through_modifier_presses_for_the_key() {
        let key_press = |key: Key, modifiers: Modifiers| egui::Event::Key {
            key,
            physical_key: None,
            pressed: true,
            repeat: false,
            modifiers,
        };
        let run = |ctx: &egui::Context, events: Vec<egui::Event>| {
            let mut fired = Vec::new();
            let mut output = ctx.run_ui(
                egui::RawInput {
                    events,
                    ..Default::default()
                },
                |ui| {
                    capture_key(ui.ctx());
                    fired = dispatch(ui.ctx(), |_, _| true);
                },
            );
            output.textures_delta.clear();
            fired
        };
        let ctx = egui::Context::default();
        let held = Modifiers::COMMAND | Modifiers::SHIFT;

        // The modifiers and the key arrive together in one frame.
        start_capture(&ctx);
        run(
            &ctx,
            vec![
                key_press(Key::ControlLeft, Modifiers::COMMAND),
                key_press(Key::ShiftLeft, held),
                key_press(Key::G, held),
            ],
        );
        assert_eq!(
            take_capture(),
            Some(Captured::Key(ctrl_shift(Key::G))),
            "Ctrl+Shift+G, not the Ctrl key"
        );

        // They arrive in frames of their own.
        start_capture(&ctx);
        run(&ctx, vec![key_press(Key::ControlLeft, Modifiers::COMMAND)]);
        assert!(is_capturing(), "Ctrl alone keeps waiting");
        assert_eq!(take_capture(), None);
        run(&ctx, vec![key_press(Key::G, held)]);
        assert_eq!(take_capture(), Some(Captured::Key(ctrl_shift(Key::G))));

        // No modifier key alone ever becomes the binding.
        for key in [
            Key::ShiftLeft,
            Key::ShiftRight,
            Key::ControlLeft,
            Key::ControlRight,
            Key::AltLeft,
            Key::AltRight,
            Key::SuperLeft,
            Key::SuperRight,
        ] {
            start_capture(&ctx);
            run(&ctx, vec![key_press(key, Modifiers::NONE)]);
            assert!(is_capturing(), "{key:?} alone keeps waiting");
            assert_eq!(take_capture(), None, "{key:?} is not a binding");
            cancel_capture();
        }

        // Release what the loop pressed: egui keeps a key down until its release arrives.
        for key in [Key::SuperLeft, Key::SuperRight] {
            run(
                &ctx,
                vec![egui::Event::Key {
                    key,
                    physical_key: None,
                    pressed: false,
                    repeat: false,
                    modifiers: Modifiers::NONE,
                }],
            );
        }

        // Once the key comes, a bare modifier before it does not stop it.
        start_capture(&ctx);
        run(
            &ctx,
            vec![
                key_press(Key::ShiftLeft, Modifiers::SHIFT),
                key_press(Key::J, Modifiers::NONE),
            ],
        );
        assert_eq!(take_capture(), Some(Captured::Key(bare(Key::J))));
    }

    /// Outside macOS egui's modifiers do not carry Super, so Super+H arrives as a Super press
    /// and then a bare `h`. The window manager owns that chord: the capture refuses it with
    /// the Super note instead of taking `h`.
    #[cfg(not(target_os = "macos"))]
    #[test]
    fn a_capture_refuses_a_key_pressed_while_super_is_held() {
        let key_event = |key: Key, pressed: bool| egui::Event::Key {
            key,
            physical_key: None,
            pressed,
            repeat: false,
            modifiers: Modifiers::NONE,
        };
        let run = |ctx: &egui::Context, events: Vec<egui::Event>| {
            let mut output = ctx.run_ui(
                egui::RawInput {
                    events,
                    ..Default::default()
                },
                |ui| capture_key(ui.ctx()),
            );
            output.textures_delta.clear();
        };
        let ctx = egui::Context::default();
        let fetch = binding_by_id("Fetch.Repository").expect("a row");

        start_capture(&ctx);
        run(
            &ctx,
            vec![key_event(Key::SuperLeft, true), key_event(Key::H, true)],
        );
        let Some(Captured::Key(chord)) = take_capture() else {
            panic!("Super+H ended the capture without a key");
        };
        assert_eq!(
            rebind_problem(fetch, chord).as_deref(),
            Some("Super belongs to the window manager.")
        );

        // The Super key still down in a later frame refuses the next key too.
        start_capture(&ctx);
        run(&ctx, vec![key_event(Key::J, true)]);
        assert!(matches!(take_capture(), Some(Captured::Key(c)) if c.key == Key::SuperLeft));

        // Once Super is released, keys are taken as they are.
        run(&ctx, vec![key_event(Key::SuperLeft, false)]);
        start_capture(&ctx);
        run(&ctx, vec![key_event(Key::H, true)]);
        assert_eq!(take_capture(), Some(Captured::Key(bare(Key::H))));
    }
}
