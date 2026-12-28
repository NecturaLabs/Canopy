//! What the user asked for during a frame.

use std::path::PathBuf;

use canopy_core::Oid;
use canopy_core::identity::Scope;
use canopy_hosting::RequestSummary;

use crate::hosting::{HostJob, HostTarget};
use crate::keymap::Command;
use crate::settings::{ContrastPref, DiffPrefs};
use crate::tab::{RepoTab, View};
use crate::ui::motion::MotionPref;
use crate::ui::theme::{Density, Style, ThemeId};
use crate::views::dialogs::Dialog;
use crate::views::settings_screen::Section;
use crate::worker::Op;

/// The fixed install guide used by Settings and the notification center.
pub(crate) fn tool_install_guide(guide: canopy_core::ToolGuide) -> (&'static str, &'static str) {
    use canopy_core::ToolGuide;

    match guide {
        ToolGuide::GitLfs => ("Install Git LFS", "https://git-lfs.com"),
        ToolGuide::OpenSsh => {
            let address = if cfg!(target_os = "macos") {
                "https://formulae.brew.sh/formula/openssh"
            } else if cfg!(windows) {
                "https://learn.microsoft.com/en-us/windows-server/administration/openssh/openssh_install_firstuse"
            } else {
                "https://www.openssh.org/portable.html"
            };
            ("Install OpenSSH", address)
        }
        ToolGuide::GnuPg => ("Install GnuPG", "https://www.gnupg.org/download/"),
    }
}

/// An Appearance option the command palette can set, as Settings → Appearance sets it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AppearanceChoice {
    Style(Style),
    Density(Density),
    Translucent(bool),
    HighContrast(ContrastPref),
    MatchSystem(bool),
    Motion(MotionPref),
}

/// Something the user asked for, collected during a frame and applied after it.
#[derive(Debug, Clone)]
pub enum Action {
    BrowseAccountRepositories,
    MoreAccountRepositories,
    RefreshAccountRepositories,
    ReviewAccountRepository {
        generation: u64,
        row: usize,
    },
    /// The Create repository dialog; `publish` also pushes the open local-only repository to it.
    CreateRepository {
        publish: bool,
    },
    /// Ask again who is signed in and may own a new repository.
    RefreshRepositoryOwners,
    /// The Clone dialog, filled in with a project (`owner/name`) on a host.
    CloneProject {
        kind: canopy_core::forge::ForgeKind,
        /// `name[:port]`.
        host: String,
        project: String,
    },
    /// Recheck Git and the tools needed by the repository shown in Settings.
    CheckPrograms(Option<PathBuf>),
    CleanStale,
    /// Remove this linked working folder of the active repository, after a confirmation that
    /// lists what it would delete.
    RemoveWorktree(PathBuf),
    /// Forget the working folders that are gone (`git worktree prune`), after a confirmation
    /// that lists them.
    ForgetWorktrees,
    /// List the branches merged into the base, to delete.
    CleanMerged,
    /// Review the local linear commits after a clicked History row.
    ReviewCommitRange {
        repo: PathBuf,
        worker: std::sync::Weak<crate::read_limit::Lane>,
        head: canopy_core::HeadInfo,
        base: canopy_core::RangeStart,
        /// What `base` puts the commits on, by name.
        onto: Option<String>,
    },
    /// Bring the base branch's new commits into the checked-out branch.
    UpdateFromBase,
    /// Set up git-flow.
    FlowInit,
    /// Start a git-flow branch, of this kind when given.
    FlowStart(Option<canopy_core::FlowKind>),
    /// Finish a git-flow branch: this one, else the checked-out one.
    FlowFinish(Option<String>),
    /// Submit the current Finish form, if its request and repository still match.
    SubmitFlowFinish(Op),
    RememberSidebar {
        repo: PathBuf,
        closed: std::collections::BTreeSet<String>,
    },
    /// A request view drawn for this worktree and parsed hosting project.
    RememberRequestView {
        path: PathBuf,
        forge: Option<canopy_core::forge::Forge>,
        pinned: bool,
        view: crate::request_view::RequestView,
    },
    RepositoryInsights(PathBuf),
    /// The history of this file of the active repository, through renames, from this commit
    /// (`HEAD` when `None`).
    FileHistory {
        from: Option<Oid>,
        path: String,
    },
    /// Search the history for commits that added or removed this text (the dialog stays open).
    SearchChanges {
        query: String,
        regex: bool,
    },
    /// A commit of a file's history, opened in History with the file's diff there.
    ShowFileVersion(canopy_core::FileHistoryEntry),
    /// The reflog of a local branch of the active repository, or of its `HEAD`.
    Reflog(Option<String>),
    /// A commit the reflog lists, opened in History even when no branch holds it any more.
    ShowReflogCommit(Oid),
    /// Ask to undo the last operation of the repository at this path; with an ID, only if that
    /// is still the operation.
    UndoLast {
        repo: PathBuf,
        id: Option<u64>,
    },
    /// Show who last changed each line of the selected file, in place of its diff.
    BlameFile,
    FocusChangedLine(crate::views::diff::FocusChangedLine),
    /// Open the Git LFS dialog on one page and read its lists.
    Lfs(crate::views::dialogs::LfsPage),
    /// Read the Git LFS dialog's lists again (the LFS server is asked for its locks).
    LfsLists,
    ReadIgnore {
        repo: PathBuf,
        query: crate::worker::IgnoreQuery,
    },
    BranchDrop {
        repo: PathBuf,
        request: crate::worker::IntegrationRequest,
        head: String,
        other: String,
        rebase: bool,
        rebase_only: bool,
    },
    Op(Op),
    /// `op` in the repository at `repo`, whichever tab is active (a confirmation answered after
    /// the user moved to another tab); nothing when that repository's tab is closed.
    OpIn {
        repo: PathBuf,
        op: Op,
    },
    Confirm {
        title: String,
        body: String,
        confirm: String,
        danger: bool,
        op: Op,
    },
    OpenDialog(Dialog),
    OpenRepo(PathBuf),
    /// Convert the old-style partial clone at the path, then open it.
    ConvertPartialClone {
        path: PathBuf,
    },
    /// Navigate to another linked worktree in the current tab rather than opening a second tab.
    SwitchWorktree(PathBuf),
    Clone {
        url: String,
        dest: PathBuf,
    },
    Init(PathBuf, canopy_core::IgnoreTemplate),
    ForgetRecent(PathBuf),
    CloseTab(usize),
    SwitchTab(usize),
    SetView(View),
    Reveal(Oid),
    Refresh,
    /// Ask before force pushing the current branch: the repository thread first works out where
    /// the push would go, so the question can say.
    ForcePush,
    LoadMore,
    Fetch,
    /// Fetch in the repository at this path, whichever tab is in front.
    FetchIn(PathBuf),
    Pull,
    /// Pull the repository at `repo` with `mode`, chosen when a fast-forward was not possible;
    /// `remember` keeps it as the pull strategy of that repository or of every repository.
    PullAs {
        repo: PathBuf,
        mode: crate::settings::PullMode,
        remember: Remember,
        /// The upstream commit the question showed ([`canopy_core::PullPreview::tip`]).
        seen: Option<Oid>,
    },
    /// Pull the repository at `repo` with `strategy` although it will likely conflict.
    PullAnyway {
        repo: PathBuf,
        strategy: canopy_core::ops::PullStrategy,
        /// The upstream commit the question showed ([`canopy_core::PullPreview::tip`]).
        seen: Option<Oid>,
    },
    Push,
    Commit,
    PrefillAmend,
    SetTheme(ThemeId),
    NextTheme,
    /// One of Settings → Appearance's options, from the command palette.
    SetAppearance(AppearanceChoice),
    Palette,
    Cheatsheet,
    Settings,
    /// Settings, opened on one section.
    SettingsAt(Section),
    /// Settings, opened on one section scrolled to the group with this heading.
    SettingsGroup(Section, &'static str),
    /// Settings → This repository for the open repository at this path (made the active tab).
    RepositorySettings(PathBuf),
    /// A repository's own diff options (`None`: follow the defaults in Settings again).
    SetRepoDiff {
        path: PathBuf,
        prefs: Option<DiffPrefs>,
    },
    /// Every repository back to the defaults in Settings.
    ResetRepoSettings,
    /// Settings were replaced as a whole (imported, or reset): apply what is not read live.
    SettingsReplaced,
    IdentitySettings,
    SaveIdentity {
        repo: Option<PathBuf>,
        scope: Scope,
        name: String,
        email: String,
    },
    ClearIdentity {
        repo: Option<PathBuf>,
        scope: Scope,
    },
    SaveGitConfig {
        repo: Option<PathBuf>,
        scope: Scope,
        setting: canopy_core::config::Setting,
        value: Option<String>,
    },
    UseRecommendedGitConfig,
    /// Trust this folder and everything inside it (Settings, `trusted_folders`).
    TrustFolder(PathBuf),
    /// Turn trust checks on or off (Settings, `trust_safety`); the confirmation for off comes
    /// first.
    SetTrustSafety(bool),
    Copy(String),
    /// Open a file, folder or web page with the system's default handler.
    /// A web page (http or https only: API data and the update feed reach this).
    OpenUrl(String),
    /// A folder in the file manager.
    OpenPath(PathBuf),
    /// A file in the editor from Settings, or the platform's text editor; never run.
    OpenInEditor(PathBuf),
    OpenTerminal(PathBuf),
    /// Run a keyboard command (from the palette).
    Command(Command),
    CheckUpdates,
    SkipVersion(String),
    /// Install the update the dialog shows (in place, or through the installer).
    InstallUpdate(Box<crate::updater::Available>),
    /// Close Canopy and start this program, the updated one.
    RestartInto(PathBuf),
    /// Show what's new in an available update.
    ShowUpdate,
    /// Show this version's release notes.
    WhatsNew,
    /// Add a remote to a repository without one, then push.
    Publish,
    AddRemoteDialog,
    /// Start a pull/merge request for `source` (dialog, or the browser without an API token).
    CreateRequest {
        source: String,
    },
    /// Run a pull/merge request API action.
    Host {
        target: Option<Box<HostTarget>>,
        job: HostJob,
    },
    /// Load the next page of the pull/merge request list.
    LoadMoreRequests,
    CheckoutRequest(RequestSummary),
    /// Repository diff options changed: re-render the open diff.
    DiffPrefsChanged,
    /// Make the active repository's diff context and whitespace every repository's default.
    DiffPrefsForEveryRepository,
    /// The user saw the first-run tips.
    DismissIntro,
    /// Open the folder with Canopy's logs and crash reports.
    OpenLogs,
    /// Versions, this run's log file and recent warnings, to the clipboard.
    CopyDiagnostics,
    /// Unified or side-by-side diffs.
    SetSplitDiff(bool),
    /// Comfortable or dense items in the request list.
    SetRequestDensity(crate::request_view::RequestDensity),
    /// The user accepted the current Terms of Service and Privacy Policy.
    AcceptTerms,
    /// The user's answer about crash reports.
    SetCrashReports(bool),
    /// Close Canopy.
    Quit,
}

/// How far a choice made in a prompt reaches.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Remember {
    /// Ask again next time.
    #[default]
    No,
    Repository,
    Everywhere,
}

impl Action {
    /// Capture the visible tab's request target before this action is queued for dispatch.
    pub fn host(tab: &RepoTab, job: HostJob) -> Self {
        Self::Host {
            target: tab.host_target(),
            job,
        }
    }

    pub(crate) fn install_tool(guide: canopy_core::ToolGuide) -> Self {
        Self::OpenUrl(tool_install_guide(guide).1.to_owned())
    }
}
