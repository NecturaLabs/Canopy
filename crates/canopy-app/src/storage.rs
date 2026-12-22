//! Where Canopy keeps its files, per operating system (ADR 0018).
//!
//! Four folders, each holding the marker file [`MARKER`] once Canopy has claimed it, which is what
//! the installers' `--purge` looks for in a folder with a generic name. A folder that holds a
//! file of someone else's is used but never marked, and `--purge` leaves it:
//!
//! | | config | data | state | cache |
//! |---|---|---|---|---|
//! | Linux | `$XDG_CONFIG_HOME/canopy` | `$XDG_DATA_HOME/canopy` | `$XDG_STATE_HOME/canopy` | `$XDG_CACHE_HOME/canopy` |
//! | macOS | `~/Library/Application Support/io.necturalabs.Canopy` (config and data) | | `~/Library/Logs/Canopy` | `~/Library/Caches/io.necturalabs.Canopy` |
//! | Windows | `%APPDATA%\NecturaLabs\Canopy` (config and data) | | `%LOCALAPPDATA%\NecturaLabs\Canopy` (state and cache) | |
//!
//! Config holds the settings (`settings.json`) and eframe's window state (`app.ron`), state holds
//! `logs/` and `crashes/` (on macOS the logs sit in the folder itself, where Console looks), and
//! cache holds `avatars/`. Data is for files the user would want to keep; nothing is kept there
//! yet (no hosting token is saved, ADR 0017).
//!
//! Builds before this layout kept everything in two folders that `eframe::storage_dir` names (the
//! `canopy` folder for logs, crashes and pictures, the window's app id for `app.ron`).
//! [`migrate`] moves their contents once, at start, a file at a time: a file is never overwritten,
//! never partly present at its new place, and removed from the old place only after it arrived,
//! so a run cut short or run twice finishes the job.

use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::OnceLock;

/// The file that tells an installer a folder with a generic name is Canopy's to delete.
pub const MARKER: &str = ".canopy-data";

/// The app id eframe names the settings folder after.
const APP_ID: &str = "io.necturalabs.Canopy";

/// Names Canopy has itself put in its folders; a folder holding only these is Canopy's even
/// without the marker (the previous layout's `canopy` folder is one).
const OWN_FILES: &[&str] = &[
    // An earlier build's; the app deletes it at start (ADR 0017), and it is Canopy's until then.
    "tokens.json",
    "settings.json",
    "app.ron",
    "logs",
    "crashes",
    "avatars",
    MARKER,
];

/// The operating systems with a layout.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Os {
    Linux,
    Mac,
    Windows,
}

impl Os {
    /// The operating system this build runs on.
    pub const fn current() -> Self {
        if cfg!(windows) {
            Self::Windows
        } else if cfg!(target_os = "macos") {
            Self::Mac
        } else {
            Self::Linux
        }
    }
}

/// The environment the folders come from, so a test can give one of its own.
#[derive(Debug, Clone, Default)]
pub struct Env {
    pub home: Option<PathBuf>,
    pub xdg_config: Option<PathBuf>,
    pub xdg_data: Option<PathBuf>,
    pub xdg_state: Option<PathBuf>,
    pub xdg_cache: Option<PathBuf>,
    pub appdata: Option<PathBuf>,
    pub local_appdata: Option<PathBuf>,
}

impl Env {
    /// This process's environment. A relative path is ignored, as the XDG specification says.
    pub fn from_process() -> Self {
        let var = |name: &str| {
            std::env::var_os(name)
                .map(PathBuf::from)
                .filter(|p| p.is_absolute())
        };
        Self {
            home: std::env::home_dir().filter(|p| p.is_absolute()),
            xdg_config: var("XDG_CONFIG_HOME"),
            xdg_data: var("XDG_DATA_HOME"),
            xdg_state: var("XDG_STATE_HOME"),
            xdg_cache: var("XDG_CACHE_HOME"),
            appdata: var("APPDATA"),
            local_appdata: var("LOCALAPPDATA"),
        }
    }

    fn xdg(&self, set: Option<&PathBuf>, fallback: &[&str]) -> Option<PathBuf> {
        set.cloned().or_else(|| {
            self.home.as_ref().map(|home| {
                fallback
                    .iter()
                    .fold(home.clone(), |path, part| path.join(part))
            })
        })
    }
}

/// Canopy's folders and the places inside them.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Layout {
    pub config: PathBuf,
    pub data: PathBuf,
    pub state: PathBuf,
    pub cache: PathBuf,
    pub logs: PathBuf,
    pub crashes: PathBuf,
    pub avatars: PathBuf,
}

impl Layout {
    /// The folders for `os` under `env`; `None` when the environment names no home.
    pub fn resolve(os: Os, env: &Env) -> Option<Self> {
        let (config, data, state, cache) = match os {
            Os::Linux => (
                env.xdg(env.xdg_config.as_ref(), &[".config"])?
                    .join("canopy"),
                env.xdg(env.xdg_data.as_ref(), &[".local", "share"])?
                    .join("canopy"),
                env.xdg(env.xdg_state.as_ref(), &[".local", "state"])?
                    .join("canopy"),
                env.xdg(env.xdg_cache.as_ref(), &[".cache"])?.join("canopy"),
            ),
            Os::Mac => {
                let library = env.home.as_ref()?.join("Library");
                let support = library.join("Application Support").join(APP_ID);
                (
                    support.clone(),
                    support,
                    library.join("Logs").join("Canopy"),
                    library.join("Caches").join(APP_ID),
                )
            }
            Os::Windows => {
                let roaming = env.appdata.as_ref()?.join("NecturaLabs").join("Canopy");
                let local = env
                    .local_appdata
                    .as_ref()?
                    .join("NecturaLabs")
                    .join("Canopy");
                (roaming.clone(), roaming, local.clone(), local)
            }
        };
        let (logs, crashes) = match os {
            // Console shows `~/Library/Logs/<name>/` as it is.
            Os::Mac => (state.clone(), state.join("crashes")),
            Os::Linux | Os::Windows => (state.join("logs"), state.join("crashes")),
        };
        let avatars = cache.join("avatars");
        Some(Self {
            config,
            data,
            state,
            cache,
            logs,
            crashes,
            avatars,
        })
    }

    /// Canopy's settings.
    pub fn settings_file(&self) -> PathBuf {
        self.config.join("settings.json")
    }

    /// eframe's own state: the window's place and size, and what egui remembers.
    pub fn window_file(&self) -> PathBuf {
        self.config.join("app.ron")
    }

    /// The distinct folders, config first.
    pub fn folders(&self) -> Vec<&Path> {
        let mut folders: Vec<&Path> = Vec::new();
        for folder in [&self.config, &self.data, &self.state, &self.cache] {
            if !folders.contains(&folder.as_path()) {
                folders.push(folder);
            }
        }
        folders
    }
}

/// The two folders earlier builds used, which [`migrate`] empties.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Legacy {
    /// `eframe::storage_dir("canopy")`: logs, crashes and pictures (and an old `tokens.json`,
    /// which is deleted, not moved).
    pub data: PathBuf,
    /// `eframe::storage_dir("io.necturalabs.Canopy")`: `app.ron`.
    pub settings: PathBuf,
}

impl Legacy {
    /// What `eframe::storage_dir` gave for `os` under `env`.
    pub fn resolve(os: Os, env: &Env) -> Option<Self> {
        let at = |base: PathBuf, name: &str| match os {
            Os::Linux => base.join(name.to_lowercase()),
            Os::Mac => base.join(name),
            Os::Windows => base.join(name).join("data"),
        };
        let base = match os {
            Os::Linux => env.xdg(env.xdg_data.as_ref(), &[".local", "share"])?,
            Os::Mac => env
                .home
                .as_ref()?
                .join("Library")
                .join("Application Support"),
            Os::Windows => env.appdata.clone()?,
        };
        let data = at(base.clone(), "canopy");
        let settings = at(base, APP_ID);
        Some(Self { data, settings })
    }
}

static LAYOUT: OnceLock<Option<Layout>> = OnceLock::new();

/// This process's folders (nothing is created by asking), or `None` when the platform has no home.
pub fn layout() -> Option<&'static Layout> {
    LAYOUT
        .get_or_init(|| Layout::resolve(Os::current(), &Env::from_process()))
        .as_ref()
}

/// What [`migrate`] did, for the log.
#[derive(Debug, Default, PartialEq, Eq)]
pub struct Migration {
    /// Files that moved to their new place.
    pub moved: usize,
    /// Files left where they were because something already sits at their new place, or because
    /// they are links themselves.
    pub kept: usize,
    /// What could not be moved, with why. The old copy is still there, so the next start tries
    /// again.
    pub failed: Vec<(PathBuf, String)>,
}

/// What start-up did with the folders, kept for the log line [`log_setup`] writes once the
/// logger exists.
#[derive(Debug)]
pub struct Setup {
    pub migration: Migration,
    pub prepared: io::Result<Vec<PathBuf>>,
}

static SETUP: OnceLock<Setup> = OnceLock::new();

/// Moves the previous layout's files into the new folders and creates and claims the folders.
/// Called once, first thing in `main`, before anything reads or writes a file.
pub fn prepare() {
    let Some(layout) = layout() else {
        return;
    };
    let env = Env::from_process();
    let migration = Legacy::resolve(Os::current(), &env)
        .map(|legacy| migrate(&legacy, layout))
        .unwrap_or_default();
    let prepared = prepare_folders(layout);
    let _ = SETUP.set(Setup {
        migration,
        prepared,
    });
}

/// Writes what [`prepare`] did to the log. Paths are Canopy's own folders, never a secret.
pub fn log_setup() {
    let Some(setup) = SETUP.get() else {
        return;
    };
    let migration = &setup.migration;
    if migration.moved > 0 {
        tracing::info!(
            moved = migration.moved,
            kept = migration.kept,
            "moved Canopy's files to the new folders"
        );
    }
    for (path, why) in &migration.failed {
        tracing::warn!("could not move {}: {why}", path.display());
    }
    match &setup.prepared {
        Ok(unmarked) => {
            for folder in unmarked {
                tracing::warn!(
                    "{} is a link or holds files that are not Canopy's; it is used but not marked",
                    folder.display()
                );
            }
        }
        Err(e) => tracing::warn!("could not prepare Canopy's folders: {e}"),
    }
}

/// Creates every folder (owner only on Unix) and claims it with [`MARKER`]. Returns the folders
/// left unmarked because someone else's files are in them.
pub fn prepare_folders(layout: &Layout) -> io::Result<Vec<PathBuf>> {
    let mut result = Ok(());
    let mut unmarked = Vec::new();
    for folder in layout.folders() {
        match create_private_dir(folder).and_then(|()| claim(folder, folder == layout.logs)) {
            Ok(true) => {}
            Ok(false) => unmarked.push(folder.to_path_buf()),
            Err(e) => result = result.and(Err(e)),
        }
    }
    result.map(|()| unmarked)
}

/// Creates `dir` and its missing parents, readable by the owner only on Unix.
pub fn create_private_dir(dir: &Path) -> io::Result<()> {
    let mut builder = fs::DirBuilder::new();
    builder.recursive(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::DirBuilderExt;
        builder.mode(0o700);
    }
    builder.create(dir)
}

/// Puts [`MARKER`] in `dir` when the folder is empty or holds only Canopy's own files, and makes
/// it owner-only on Unix; `false` when it holds someone else's files and is left as it is, so
/// the installers' `--purge` leaves it too.
fn claim(dir: &Path, holds_logs: bool) -> io::Result<bool> {
    let metadata = fs::symlink_metadata(dir)?;
    if !metadata.is_dir() || is_link_or_reparse(&metadata) {
        return Ok(false);
    }
    match fs::symlink_metadata(dir.join(MARKER)) {
        Ok(marker) => return Ok(marker.is_file() && !is_link_or_reparse(&marker)),
        Err(error) if error.kind() == io::ErrorKind::NotFound => {}
        Err(error) => return Err(error),
    }
    if !holds_only_canopy_files(dir, holds_logs)? {
        return Ok(false);
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(dir, fs::Permissions::from_mode(0o700))?;
    }
    crate::hosting::write_private(&dir.join(MARKER), b"")?;
    Ok(true)
}

/// Whether every name in `dir` is one Canopy writes. `holds_logs` is true for the folder the run
/// logs go in, the only one that may hold them.
fn holds_only_canopy_files(dir: &Path, holds_logs: bool) -> io::Result<bool> {
    for entry in fs::read_dir(dir)? {
        let name = entry?.file_name();
        if !is_canopy_name(&name.to_string_lossy(), holds_logs) {
            return Ok(false);
        }
    }
    Ok(true)
}

/// Whether `name` is exactly a name Canopy writes in one of its folders, never merely one that
/// looks like it: a stranger's `x.moving` or `settings.json.mine` is not. The installers'
/// `--purge` checks the same list: `is_canopy_name` in `packaging/install.sh` and
/// `Test-CanopyName` in `packaging/install.ps1`; change the three together.
///
/// - the files and folders in [`OWN_FILES`], `settings.json.bad` (a damaged settings file kept
///   aside), `tokens.json.tmp` and `settings.json.<pid>.tmp` (an interrupted write);
/// - `app.ron.<pid>.moving`, the temporary copy of a file move that was cut short;
/// - where `holds_logs`, the run logs `canopy-<UTC start>-<pid>.jsonl` and their temporary copy
///   `canopy-<UTC start>-<pid>.jsonl.<pid>.moving` (the logs are in the state folder itself on
///   macOS).
fn is_canopy_name(name: &str, holds_logs: bool) -> bool {
    if OWN_FILES.contains(&name) || matches!(name, "settings.json.bad" | "tokens.json.tmp") {
        return true;
    }
    if let Some(pid) = name
        .strip_prefix("settings.json.")
        .and_then(|rest| rest.strip_suffix(".tmp"))
    {
        return is_digits(pid);
    }
    if let Some(pid) = name
        .strip_prefix("app.ron.")
        .and_then(|rest| rest.strip_suffix(".moving"))
    {
        return is_digits(pid);
    }
    if !holds_logs {
        return false;
    }
    let log = match name
        .strip_suffix(".moving")
        .and_then(|n| n.rsplit_once('.'))
    {
        Some((log, pid)) if is_digits(pid) => log,
        Some(_) => return false,
        None => name,
    };
    is_run_log_name(log)
}

fn is_digits(text: &str) -> bool {
    !text.is_empty() && text.bytes().all(|b| b.is_ascii_digit())
}

/// `canopy-<YYYYMMDD>T<HHMMSS>Z-<pid>.jsonl`, the name `logging.rs` gives a run's log.
fn is_run_log_name(name: &str) -> bool {
    let Some((stamp, pid)) = name
        .strip_prefix("canopy-")
        .and_then(|rest| rest.strip_suffix(".jsonl"))
        .and_then(|rest| rest.rsplit_once('-'))
    else {
        return false;
    };
    let stamp = stamp.as_bytes();
    stamp.len() == STAMP_LEN
        && stamp[..8].iter().all(u8::is_ascii_digit)
        && stamp[8] == b'T'
        && stamp[9..15].iter().all(u8::is_ascii_digit)
        && stamp[15] == b'Z'
        && is_digits(pid)
}

/// The length of `20260101T000000Z`.
const STAMP_LEN: usize = 16;

/// Moves what the previous layout kept into `layout`'s places. Safe to repeat and to interrupt.
pub fn migrate(legacy: &Legacy, layout: &Layout) -> Migration {
    let mut report = Migration::default();
    let items = [
        (legacy.settings.join("app.ron"), layout.window_file()),
        (legacy.data.join("logs"), layout.logs.clone()),
        (legacy.data.join("crashes"), layout.crashes.clone()),
        (legacy.data.join("avatars"), layout.avatars.clone()),
    ];
    let folders = layout.folders();
    for (from, to) in &items {
        move_item(from, to, &mut report);
    }
    // A folder the move emptied goes; one with anything else in it stays. On Windows the old
    // folders sit inside `<name>\data`.
    for old in [&legacy.settings, &legacy.data] {
        if folders.contains(&old.as_path()) {
            continue;
        }
        if remove_if_empty(old)
            && old.file_name().is_some_and(|n| n == "data")
            && let Some(parent) = old.parent()
        {
            remove_if_empty(parent);
        }
    }
    report
}

fn remove_if_empty(dir: &Path) -> bool {
    fs::symlink_metadata(dir)
        .is_ok_and(|metadata| metadata.is_dir() && !is_link_or_reparse(&metadata))
        && fs::remove_dir(dir).is_ok()
}

/// Includes Windows directory junctions, which are not always reported as symlinks.
fn is_link_or_reparse(metadata: &fs::Metadata) -> bool {
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        const FILE_ATTRIBUTE_REPARSE_POINT: u32 = 0x400;
        metadata.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0
    }
    #[cfg(not(windows))]
    {
        metadata.file_type().is_symlink()
    }
}

fn move_item(from: &Path, to: &Path, report: &mut Migration) {
    if from == to {
        return;
    }
    let Ok(meta) = fs::symlink_metadata(from) else {
        return;
    };
    let kind = meta.file_type();
    if is_link_or_reparse(&meta) {
        report.kept += 1;
    } else if kind.is_dir() {
        move_dir(from, to, report);
    } else if kind.is_file() {
        move_file(from, to, report);
    } else {
        report.kept += 1;
    }
}

fn move_dir(from: &Path, to: &Path, report: &mut Migration) {
    if let Err(e) = create_private_dir(to) {
        report.failed.push((from.to_path_buf(), e.to_string()));
        return;
    }
    let entries = match fs::read_dir(from) {
        Ok(entries) => entries,
        Err(e) => {
            report.failed.push((from.to_path_buf(), e.to_string()));
            return;
        }
    };
    for entry in entries.flatten() {
        move_item(&entry.path(), &to.join(entry.file_name()), report);
    }
    remove_if_empty(from);
}

fn move_file(from: &Path, to: &Path, report: &mut Migration) {
    if let Ok(there) = fs::symlink_metadata(to) {
        // An empty file is a name that a move claimed and never filled ([`publish`]).
        let unfilled = there.is_file() && there.len() == 0;
        let holds = fs::metadata(from).is_ok_and(|source| source.len() > 0);
        if unfilled && holds {
            count(from, fill(from, to), report);
        } else {
            report.kept += 1;
        }
        return;
    }
    if let Some(parent) = to.parent()
        && let Err(e) = create_private_dir(parent)
    {
        report.failed.push((from.to_path_buf(), e.to_string()));
        return;
    }
    count(from, place(from, to), report);
}

fn count(from: &Path, placed: io::Result<Placed>, report: &mut Migration) {
    match placed {
        Ok(Placed::Moved) => report.moved += 1,
        Ok(Placed::Exists) => report.kept += 1,
        Err(e) => report.failed.push((from.to_path_buf(), e.to_string())),
    }
}

/// Moves `from` over the empty file at `to`. Nothing is deleted before the whole file is there,
/// so another Canopy that is doing the same at this moment loses nothing.
fn fill(from: &Path, to: &Path) -> io::Result<Placed> {
    let over = |temp: &Path, to: &Path| {
        if fs::metadata(to)?.len() > 0 {
            return Err(io::ErrorKind::AlreadyExists.into());
        }
        fs::rename(temp, to)
    };
    let placed = copy_into_place(from, to, &over)?;
    if placed == Placed::Moved {
        fs::remove_file(from).or_else(|e| match e.kind() {
            io::ErrorKind::NotFound => Ok(()),
            _ => Err(e),
        })?;
    }
    Ok(placed)
}

/// What became of a file [`place`] was asked to move.
#[derive(Debug, PartialEq, Eq)]
enum Placed {
    Moved,
    /// Something sits at the destination, so nothing was changed.
    Exists,
}

/// Moves the file `from` to `to` without ever replacing something at `to`, whether it was there
/// before or appeared while this ran: a hard link fails when its name exists, so it is both the
/// check and the claim, and the old name goes only afterwards. To another file system the file is
/// copied, then given its name there ([`publish`]).
fn place(from: &Path, to: &Path) -> io::Result<Placed> {
    place_with(from, to, &hard_link)
}

fn hard_link(from: &Path, to: &Path) -> io::Result<()> {
    fs::hard_link(from, to)
}

/// [`place`] with the way to make a hard link given, so a test can make links fail the way
/// another file system does.
fn place_with(
    from: &Path,
    to: &Path,
    link: &impl Fn(&Path, &Path) -> io::Result<()>,
) -> io::Result<Placed> {
    let placed = match link(from, to) {
        Ok(()) => Placed::Moved,
        Err(e) if e.kind() == io::ErrorKind::AlreadyExists => return Ok(Placed::Exists),
        Err(_) => match copy_into_place(from, to, link)? {
            Placed::Exists => return Ok(Placed::Exists),
            Placed::Moved => Placed::Moved,
        },
    };
    fs::remove_file(from).map_err(|e| {
        io::Error::new(
            e.kind(),
            format!(
                "it arrived at {}, but the old copy could not be removed: {e}",
                to.display()
            ),
        )
    })?;
    Ok(placed)
}

/// Copies `from` to `to` through a temporary name of this process beside it, flushed to disk
/// before it takes its place, so `to` is either absent or complete. Leaves `from` alone.
fn copy_into_place(
    from: &Path,
    to: &Path,
    link: &impl Fn(&Path, &Path) -> io::Result<()>,
) -> io::Result<Placed> {
    let name = to
        .file_name()
        .map_or_else(String::new, |n| n.to_string_lossy().into_owned());
    let temp = to.with_file_name(format!("{name}.{}.moving", std::process::id()));
    let mut source = fs::File::open(from)?;
    let mut options = fs::OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    // Clean up only after successfully claiming this name.
    let mut copy = options.open(&temp)?;
    let flushed = io::copy(&mut source, &mut copy).and_then(|_| copy.sync_all());
    drop(copy);
    let placed = flushed.and_then(|()| publish(&temp, to, link));
    // After a hard link the temporary name is still there; after a rename this finds nothing.
    let _ = fs::remove_file(&temp);
    placed
}

/// Gives the finished temporary file its real name unless that name is taken. Where the file
/// system has no hard links, an empty file claims the name first: creating it fails when the name
/// exists, and the rename then replaces only that empty file.
fn publish(
    temp: &Path,
    to: &Path,
    link: &impl Fn(&Path, &Path) -> io::Result<()>,
) -> io::Result<Placed> {
    match link(temp, to) {
        Ok(()) => Ok(Placed::Moved),
        Err(e) if e.kind() == io::ErrorKind::AlreadyExists => Ok(Placed::Exists),
        Err(_) => match fs::OpenOptions::new().write(true).create_new(true).open(to) {
            Ok(claimed) => {
                drop(claimed);
                fs::rename(temp, to)
                    .map(|()| Placed::Moved)
                    .inspect_err(|_| {
                        let _ = fs::remove_file(to);
                    })
            }
            Err(e) if e.kind() == io::ErrorKind::AlreadyExists => Ok(Placed::Exists),
            Err(e) => Err(e),
        },
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn env(root: &Path) -> Env {
        Env {
            home: Some(root.join("home")),
            appdata: Some(root.join("appdata")),
            local_appdata: Some(root.join("local")),
            ..Env::default()
        }
    }

    fn write(path: &Path, text: &str) {
        fs::create_dir_all(path.parent().expect("parent")).expect("dirs");
        fs::write(path, text).expect("write");
    }

    #[test]
    fn linux_follows_the_xdg_variables_and_ignores_relative_ones() {
        let root = Path::new("/h");
        let mut e = Env {
            home: Some(root.to_path_buf()),
            ..Env::default()
        };
        let l = Layout::resolve(Os::Linux, &e).expect("layout");
        assert_eq!(l.config, root.join(".config/canopy"));
        assert_eq!(l.data, root.join(".local/share/canopy"));
        assert_eq!(l.state, root.join(".local/state/canopy"));
        assert_eq!(l.cache, root.join(".cache/canopy"));
        assert_eq!(l.logs, root.join(".local/state/canopy/logs"));
        assert_eq!(l.crashes, root.join(".local/state/canopy/crashes"));
        assert_eq!(l.avatars, root.join(".cache/canopy/avatars"));
        e.xdg_config = Some("/x/config".into());
        e.xdg_state = Some("/x/state".into());
        let l = Layout::resolve(Os::Linux, &e).expect("layout");
        assert_eq!(l.config, Path::new("/x/config/canopy"));
        assert_eq!(
            l.settings_file(),
            Path::new("/x/config/canopy/settings.json")
        );
        assert_eq!(l.logs, Path::new("/x/state/canopy/logs"));
        assert_eq!(l.data, root.join(".local/share/canopy"));
        assert!(Layout::resolve(Os::Linux, &Env::default()).is_none());
    }

    #[test]
    fn macos_and_windows_use_their_own_folders() {
        let e = Env {
            home: Some("/Users/u".into()),
            appdata: Some("/roaming".into()),
            local_appdata: Some("/local".into()),
            ..Env::default()
        };
        let mac = Layout::resolve(Os::Mac, &e).expect("mac");
        let support = Path::new("/Users/u/Library/Application Support/io.necturalabs.Canopy");
        assert_eq!(mac.config, support);
        assert_eq!(mac.data, support);
        assert_eq!(mac.logs, Path::new("/Users/u/Library/Logs/Canopy"));
        assert_eq!(
            mac.crashes,
            Path::new("/Users/u/Library/Logs/Canopy/crashes")
        );
        assert_eq!(
            mac.avatars,
            Path::new("/Users/u/Library/Caches/io.necturalabs.Canopy/avatars")
        );
        assert_eq!(mac.folders().len(), 3);
        let win = Layout::resolve(Os::Windows, &e).expect("windows");
        assert_eq!(win.config, win.data);
        assert_eq!(win.state, win.cache);
        assert_eq!(win.folders().len(), 2);
        assert_eq!(win.config, Path::new("/roaming/NecturaLabs/Canopy"));
        assert_eq!(win.state, Path::new("/local/NecturaLabs/Canopy"));
        assert_eq!(win.logs, Path::new("/local/NecturaLabs/Canopy/logs"));
    }

    #[test]
    fn the_previous_folders_match_what_eframe_gave() {
        let e = Env {
            home: Some("/home/u".into()),
            appdata: Some("/appdata".into()),
            ..Env::default()
        };
        let l = Legacy::resolve(Os::Linux, &e).expect("linux");
        assert_eq!(l.data, Path::new("/home/u/.local/share/canopy"));
        assert_eq!(
            l.settings,
            Path::new("/home/u/.local/share/io.necturalabs.canopy")
        );
        let l = Legacy::resolve(Os::Mac, &e).expect("mac");
        assert_eq!(
            l.settings,
            Path::new("/home/u/Library/Application Support/io.necturalabs.Canopy")
        );
        let l = Legacy::resolve(Os::Windows, &e).expect("windows");
        assert_eq!(l.data, Path::new("/appdata/canopy/data"));
        assert_eq!(l.settings, Path::new("/appdata/io.necturalabs.Canopy/data"));
        // eframe's own answer, where the environment decides it alone.
        #[cfg(not(windows))]
        let here = Env::from_process();
        #[cfg(not(windows))]
        if let Some(l) = Legacy::resolve(Os::current(), &here) {
            assert_eq!(Some(l.data), eframe::storage_dir("canopy"));
            assert_eq!(Some(l.settings), eframe::storage_dir(APP_ID));
        }
    }

    #[test]
    fn folders_are_created_private_and_claimed() {
        let root = tempfile::tempdir().expect("tmp");
        let layout = Layout::resolve(Os::Linux, &env(root.path())).expect("layout");
        prepare_folders(&layout).expect("prepare");
        prepare_folders(&layout).expect("twice");
        for folder in [&layout.config, &layout.data, &layout.state, &layout.cache] {
            assert!(folder.join(MARKER).is_file(), "{}", folder.display());
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt;
                let mode = |p: &Path| fs::metadata(p).expect("meta").permissions().mode() & 0o777;
                assert_eq!(mode(folder), 0o700, "{}", folder.display());
                assert_eq!(mode(&folder.join(MARKER)), 0o600);
            }
        }
    }

    #[test]
    fn a_folder_with_someone_elses_files_is_not_claimed() {
        let root = tempfile::tempdir().expect("tmp");
        let layout = Layout::resolve(Os::Linux, &env(root.path())).expect("layout");
        write(&layout.config.join("their-config.toml"), "x");
        prepare_folders(&layout).expect("prepare");
        assert!(!layout.config.join(MARKER).exists());
        assert!(layout.data.join(MARKER).is_file());
    }

    fn old_folders(root: &Path) -> (Legacy, Layout) {
        let e = env(root);
        (
            Legacy::resolve(Os::Linux, &e).expect("legacy"),
            Layout::resolve(Os::Linux, &e).expect("layout"),
        )
    }

    fn populate(legacy: &Legacy) {
        write(
            &legacy.settings.join("app.ron"),
            "{\"canopy-settings-v1\": \"x\"}",
        );
        write(
            &legacy.data.join("logs/canopy-20260101T000000Z-1.jsonl"),
            "log 1",
        );
        write(
            &legacy.data.join("logs/canopy-20260101T000000Z-2.jsonl"),
            "log 2",
        );
        write(&legacy.data.join("crashes/crash-1.txt"), "crash");
        write(&legacy.data.join("avatars/ab/cd.json"), "picture");
    }

    fn read(path: &Path) -> String {
        fs::read_to_string(path).expect("read")
    }

    #[test]
    fn a_populated_old_layout_moves_whole_and_the_old_folders_go() {
        let root = tempfile::tempdir().expect("tmp");
        let (legacy, layout) = old_folders(root.path());
        populate(&legacy);
        let report = migrate(&legacy, &layout);
        assert_eq!(report.failed, Vec::new());
        // settings, two logs, a crash report and a picture.
        assert_eq!(report.moved, 5);
        assert_eq!(
            read(&layout.window_file()),
            "{\"canopy-settings-v1\": \"x\"}"
        );
        assert_eq!(
            read(&layout.logs.join("canopy-20260101T000000Z-2.jsonl")),
            "log 2"
        );
        assert_eq!(read(&layout.crashes.join("crash-1.txt")), "crash");
        assert_eq!(read(&layout.avatars.join("ab/cd.json")), "picture");
        assert!(
            !legacy.settings.exists(),
            "the emptied settings folder goes"
        );
        assert!(!legacy.data.join("logs").exists());
        assert!(!legacy.data.join("avatars").exists());
        prepare_folders(&layout).expect("prepare");
        assert!(
            layout.data.join(MARKER).is_file(),
            "the old folder is claimed"
        );
    }

    #[test]
    fn migrating_twice_changes_nothing_the_second_time() {
        let root = tempfile::tempdir().expect("tmp");
        let (legacy, layout) = old_folders(root.path());
        populate(&legacy);
        migrate(&legacy, &layout);
        let again = migrate(&legacy, &layout);
        assert_eq!(again, Migration::default());
        assert_eq!(
            read(&layout.logs.join("canopy-20260101T000000Z-1.jsonl")),
            "log 1"
        );
    }

    #[test]
    fn a_run_cut_short_is_finished_by_the_next_and_nothing_is_overwritten() {
        let root = tempfile::tempdir().expect("tmp");
        let (legacy, layout) = old_folders(root.path());
        populate(&legacy);
        // The first run got through one log before it stopped; a log written since by the new
        // build has a name the old folder also has.
        write(
            &layout.logs.join("canopy-20260101T000000Z-1.jsonl"),
            "log 1",
        );
        fs::remove_file(legacy.data.join("logs/canopy-20260101T000000Z-1.jsonl"))
            .expect("moved already");
        write(
            &layout.logs.join("canopy-20260101T000000Z-2.jsonl"),
            "newer log 2",
        );
        // A copy the interrupted run left behind under its temporary name.
        write(&layout.avatars.join("ab/cd.json.moving"), "half");
        let report = migrate(&legacy, &layout);
        assert_eq!(report.failed, Vec::new());
        assert_eq!(
            read(&layout.logs.join("canopy-20260101T000000Z-1.jsonl")),
            "log 1"
        );
        assert_eq!(
            read(&layout.logs.join("canopy-20260101T000000Z-2.jsonl")),
            "newer log 2"
        );
        assert_eq!(
            read(&legacy.data.join("logs/canopy-20260101T000000Z-2.jsonl")),
            "log 2",
            "the old copy of a file that has a newer namesake stays"
        );
        assert_eq!(report.kept, 1);
        assert_eq!(read(&layout.avatars.join("ab/cd.json")), "picture");
        assert_eq!(read(&layout.crashes.join("crash-1.txt")), "crash");
    }

    #[test]
    fn files_the_layout_does_not_know_stay_in_the_old_folder() {
        let root = tempfile::tempdir().expect("tmp");
        let (legacy, layout) = old_folders(root.path());
        populate(&legacy);
        write(&legacy.data.join("notes.txt"), "not ours to move");
        migrate(&legacy, &layout);
        assert_eq!(read(&legacy.data.join("notes.txt")), "not ours to move");
        prepare_folders(&layout).expect("prepare");
        assert!(
            !layout.data.join(MARKER).exists(),
            "a folder with a stranger's file is not claimed"
        );
    }

    #[cfg(unix)]
    #[test]
    fn a_link_in_the_old_folder_is_left_alone() {
        let root = tempfile::tempdir().expect("tmp");
        let (legacy, layout) = old_folders(root.path());
        populate(&legacy);
        let elsewhere = root.path().join("elsewhere");
        write(&elsewhere.join("big.bin"), "data");
        fs::remove_dir_all(legacy.data.join("avatars")).expect("remove");
        std::os::unix::fs::symlink(&elsewhere, legacy.data.join("avatars")).expect("link");
        let report = migrate(&legacy, &layout);
        assert_eq!(report.kept, 1);
        assert!(!layout.avatars.exists());
        assert_eq!(read(&elsewhere.join("big.bin")), "data");
    }

    #[test]
    fn windows_old_folders_go_with_their_parent() {
        let root = tempfile::tempdir().expect("tmp");
        let e = env(root.path());
        let legacy = Legacy::resolve(Os::Windows, &e).expect("legacy");
        let layout = Layout::resolve(Os::Windows, &e).expect("layout");
        populate(&legacy);
        let report = migrate(&legacy, &layout);
        assert_eq!(report.failed, Vec::new());
        assert_eq!(
            read(&layout.logs.join("canopy-20260101T000000Z-1.jsonl")),
            "log 1"
        );
        assert!(!root.path().join("appdata/canopy").exists());
        assert!(!root.path().join("appdata/io.necturalabs.Canopy").exists());
    }

    #[test]
    fn macos_keeps_its_settings_in_the_folder_they_already_have() {
        let root = tempfile::tempdir().expect("tmp");
        let e = env(root.path());
        let legacy = Legacy::resolve(Os::Mac, &e).expect("legacy");
        let layout = Layout::resolve(Os::Mac, &e).expect("layout");
        populate(&legacy);
        let report = migrate(&legacy, &layout);
        assert_eq!(report.failed, Vec::new());
        assert_eq!(
            read(&layout.window_file()),
            "{\"canopy-settings-v1\": \"x\"}"
        );
        assert_eq!(
            read(&layout.logs.join("canopy-20260101T000000Z-1.jsonl")),
            "log 1"
        );
    }

    /// Saved tokens are gone (ADR 0017): `hosting::remove_saved_tokens` deletes the old file from
    /// where it was, so the move must not carry it into a new folder.
    #[test]
    fn an_old_token_file_is_not_moved() {
        for os in [Os::Linux, Os::Mac, Os::Windows] {
            let root = tempfile::tempdir().expect("tmp");
            let e = env(root.path());
            let legacy = Legacy::resolve(os, &e).expect("legacy");
            let layout = Layout::resolve(os, &e).expect("layout");
            populate(&legacy);
            write(&legacy.data.join("tokens.json"), "{\"tokens\":{}}");
            let report = migrate(&legacy, &layout);
            assert_eq!(report.failed, Vec::new(), "{os:?}");
            assert_eq!(read(&legacy.data.join("tokens.json")), "{\"tokens\":{}}");
            for folder in layout.folders() {
                if folder != legacy.data {
                    assert!(!folder.join("tokens.json").exists(), "{os:?}");
                }
            }
        }
    }

    /// Some disks and shares have no hard links: the file still arrives, never over another one.
    #[test]
    fn a_file_moves_without_hard_links_and_never_replaces_another() {
        let root = tempfile::tempdir().expect("tmp");
        let from = root.path().join("old/app.ron");
        let to = root.path().join("new/app.ron");
        write(&from, "theme");
        write(&to, "newer");
        let no_link =
            |_: &Path, _: &Path| Err(io::Error::new(io::ErrorKind::Unsupported, "no hard links"));
        let names = || {
            fs::read_dir(root.path().join("new"))
                .expect("dir")
                .map(|e| e.expect("entry").file_name())
                .collect::<Vec<_>>()
        };

        assert_eq!(
            place_with(&from, &to, &no_link).expect("place"),
            Placed::Exists
        );
        assert_eq!((read(&from), read(&to)), ("theme".into(), "newer".into()));
        assert_eq!(names(), ["app.ron"]);

        fs::remove_file(&to).expect("remove");
        assert_eq!(
            place_with(&from, &to, &no_link).expect("place"),
            Placed::Moved
        );
        assert_eq!(read(&to), "theme");
        assert!(!from.exists());
        assert_eq!(names(), ["app.ron"]);
    }

    /// Canopy was stopped between claiming the new name and filling it.
    #[test]
    fn a_move_that_was_interrupted_is_finished_by_the_next_start() {
        let root = tempfile::tempdir().expect("tmp");
        let from = root.path().join("old/app.ron");
        let to = root.path().join("new/app.ron");
        write(&from, "theme");
        write(&to, "");
        let mut report = Migration::default();
        move_file(&from, &to, &mut report);
        assert_eq!(read(&to), "theme");
        assert!(!from.exists());
        assert_eq!((report.moved, report.kept), (1, 0));

        // With nothing to bring, the file that is there stays.
        write(&from, "");
        write(&to, "");
        move_file(&from, &to, &mut report);
        assert!(from.exists() && to.exists());
    }

    /// People keep these folders on another disk or in a dotfiles repository through a link.
    #[cfg(unix)]
    #[test]
    fn files_move_out_of_and_into_linked_folders_which_are_never_marked() {
        use std::os::unix::fs::symlink;
        let root = tempfile::tempdir().expect("tmp");
        let (legacy, layout) = old_folders(root.path());
        populate(&legacy);
        let linked = |folder: &Path, name: &str| {
            let real = root.path().join(name);
            if folder.exists() {
                fs::rename(folder, &real).expect("move away");
            } else {
                fs::create_dir_all(folder.parent().expect("parent")).expect("dirs");
                fs::create_dir(&real).expect("real");
            }
            symlink(&real, folder).expect("link");
            real
        };
        linked(&legacy.settings, "real-old");
        let config = linked(&layout.config, "real-config");

        let report = migrate(&legacy, &layout);
        assert_eq!(report.failed, Vec::new());
        assert_eq!(report.moved, 5);
        assert_eq!(
            read(&config.join("app.ron")),
            "{\"canopy-settings-v1\": \"x\"}"
        );
        assert!(
            fs::symlink_metadata(&layout.config)
                .expect("config")
                .is_symlink(),
            "the user's link stays"
        );
        let unmarked = prepare_folders(&layout).expect("prepare");
        assert_eq!(unmarked, std::slice::from_ref(&layout.config));
        assert!(!config.join(MARKER).exists());
    }

    /// Only a plain file is Canopy's mark: a link of that name says nothing about the folder.
    #[cfg(unix)]
    #[test]
    fn a_linked_marker_does_not_claim_a_folder() {
        let root = tempfile::tempdir().expect("tmp");
        let layout = Layout::resolve(Os::Linux, &env(root.path())).expect("layout");
        let theirs = root.path().join("theirs");
        write(&theirs, "");
        fs::create_dir_all(&layout.config).expect("config");
        std::os::unix::fs::symlink(&theirs, layout.config.join(MARKER)).expect("link");
        assert_eq!(prepare_folders(&layout).expect("prepare"), [layout.config]);
    }

    #[test]
    fn placing_a_file_never_replaces_one_that_appeared_meanwhile() {
        let root = tempfile::tempdir().expect("tmp");
        let from = root.path().join("old/tokens.json");
        let to = root.path().join("new/tokens.json");
        write(&from, "old");
        // The pre-check in `move_file` saw nothing; then another process wrote this.
        write(&to, "newer");
        assert_eq!(place(&from, &to).expect("place"), Placed::Exists);
        assert_eq!(read(&to), "newer");
        assert_eq!(read(&from), "old", "the old copy stays");
    }

    #[test]
    fn migration_leaves_an_existing_temporary_file_and_source_in_place() {
        let root = tempfile::tempdir().expect("tmp");
        let from = root.path().join("old/app.ron");
        let to = root.path().join("new/app.ron");
        let reserved = to.with_file_name(format!("app.ron.{}.moving", std::process::id()));
        write(&from, "original settings");
        write(&reserved, "existing reservation");

        let result = copy_into_place(&from, &to, &hard_link);
        assert_eq!(read(&reserved), "existing reservation");
        assert_eq!(read(&from), "original settings");
        assert!(!to.exists());
        assert_eq!(
            result.expect_err("the temporary name is taken").kind(),
            io::ErrorKind::AlreadyExists,
        );
    }

    #[test]
    fn a_copy_never_replaces_one_that_appeared_meanwhile_and_leaves_no_temporary() {
        let root = tempfile::tempdir().expect("tmp");
        let from = root.path().join("old/a.json");
        let to = root.path().join("new/a.json");
        write(&from, "old");
        write(&to, "newer");
        assert_eq!(
            copy_into_place(&from, &to, &hard_link).expect("copy"),
            Placed::Exists
        );
        assert_eq!(read(&to), "newer");
        let names: Vec<_> = fs::read_dir(root.path().join("new"))
            .expect("dir")
            .map(|e| e.expect("entry").file_name())
            .collect();
        assert_eq!(names, ["a.json"], "no temporary left");
        fs::remove_file(&to).expect("remove");
        assert_eq!(
            copy_into_place(&from, &to, &hard_link).expect("copy"),
            Placed::Moved
        );
        assert_eq!(read(&to), "old");
        assert_eq!(read(&from), "old", "the caller removes the source");
        assert_eq!(
            fs::read_dir(root.path().join("new")).expect("dir").count(),
            1
        );
    }

    /// Another file system refuses hard links between its mounts (EXDEV); the file is then
    /// copied through this process's temporary name and linked into place from there.
    #[test]
    fn a_move_across_file_systems_copies_through_the_per_process_temporary_name() {
        let root = tempfile::tempdir().expect("tmp");
        let from = root.path().join("old/app.ron");
        let to = root.path().join("new/app.ron");
        write(&from, "window");
        create_private_dir(to.parent().expect("parent")).expect("dir");
        let temp = to.with_file_name(format!("app.ron.{}.moving", std::process::id()));
        let linked = std::cell::RefCell::new(Vec::new());
        let link = |a: &Path, b: &Path| -> io::Result<()> {
            linked.borrow_mut().push((a.to_path_buf(), b.to_path_buf()));
            if a == from {
                return Err(io::Error::other("cross-device link"));
            }
            assert_eq!(a, temp, "the copy is linked in from the temporary name");
            assert_eq!(read(a), "window", "the temporary copy is complete");
            fs::hard_link(a, b)
        };
        assert_eq!(place_with(&from, &to, &link).expect("place"), Placed::Moved);
        assert_eq!(
            *linked.borrow(),
            [(from.clone(), to.clone()), (temp.clone(), to.clone())]
        );
        assert_eq!(read(&to), "window");
        assert!(!from.exists(), "the old name goes after the new one exists");
        assert!(!temp.exists(), "no temporary is left");
        assert!(is_canopy_name(
            temp.file_name().and_then(|n| n.to_str()).expect("name"),
            false
        ));
    }

    #[test]
    fn only_the_exact_names_canopy_writes_count_as_its_own() {
        let log = "canopy-20260101T000000Z-123.jsonl";
        for name in [
            "settings.json",
            "settings.json.bad",
            "settings.json.123.tmp",
            "tokens.json.tmp",
            "app.ron",
            "app.ron.123.moving",
            "logs",
            ".canopy-data",
        ] {
            assert!(is_canopy_name(name, false), "{name}");
        }
        for name in [
            "x.moving",
            "settings.json.mine",
            "settings.json.tmp",
            "settings.json.1x.tmp",
            "settings.json.123.moving",
            "app.ron.bak",
            "app.ron.moving",
            "app.ron.1.2.moving",
            "canopy-1.jsonl",
            "canopy-notes.jsonl",
            "canopy-20260101T000000Z-x.jsonl",
            "canopy-20260101T000000Z-1.jsonl.moving",
            "canopy-20260101T000000Z-1.jsonl.x.moving",
            "other.jsonl",
        ] {
            assert!(!is_canopy_name(name, true), "{name}");
        }
        assert!(
            !is_canopy_name(log, false),
            "logs belong in the logs folder only"
        );
        assert!(is_canopy_name(log, true));
        assert!(is_canopy_name(&format!("{log}.99.moving"), true));
    }

    #[test]
    fn a_stranger_s_look_alike_file_keeps_the_folder_unmarked() {
        for name in [
            "x.moving",
            "settings.json.mine",
            "app.ron.old",
            "canopy-1.jsonl",
        ] {
            let root = tempfile::tempdir().expect("tmp");
            let layout = Layout::resolve(Os::Linux, &env(root.path())).expect("layout");
            write(&layout.config.join("settings.json"), "{}");
            write(&layout.config.join(name), "theirs");
            let unmarked = prepare_folders(&layout).expect("prepare");
            assert_eq!(unmarked, std::slice::from_ref(&layout.config), "{name}");
            assert!(!layout.config.join(MARKER).exists(), "{name}");
        }
    }

    #[test]
    fn moving_a_file_leaves_it_only_at_the_new_place() {
        let root = tempfile::tempdir().expect("tmp");
        let from = root.path().join("old/a.json");
        let to = root.path().join("new/a.json");
        write(&from, "data");
        create_private_dir(to.parent().expect("parent")).expect("dir");
        assert_eq!(place(&from, &to).expect("place"), Placed::Moved);
        assert_eq!(read(&to), "data");
        assert!(!from.exists());
    }

    #[test]
    fn macos_logs_folder_is_claimed_after_the_logs_moved_into_it() {
        let root = tempfile::tempdir().expect("tmp");
        let e = env(root.path());
        let legacy = Legacy::resolve(Os::Mac, &e).expect("legacy");
        let layout = Layout::resolve(Os::Mac, &e).expect("layout");
        populate(&legacy);
        let report = migrate(&legacy, &layout);
        assert_eq!(report.failed, Vec::new());
        assert!(
            layout
                .logs
                .join("canopy-20260101T000000Z-1.jsonl")
                .is_file()
        );
        assert!(layout.crashes.join("crash-1.txt").is_file());
        let unmarked = prepare_folders(&layout).expect("prepare");
        assert_eq!(unmarked, Vec::<PathBuf>::new());
        for folder in layout.folders() {
            assert!(folder.join(MARKER).is_file(), "{}", folder.display());
        }
    }

    #[test]
    fn prepare_reports_the_folders_it_left_unmarked() {
        let root = tempfile::tempdir().expect("tmp");
        let layout = Layout::resolve(Os::Linux, &env(root.path())).expect("layout");
        write(&layout.config.join("their-config.toml"), "x");
        assert_eq!(prepare_folders(&layout).expect("prepare"), [layout.config]);
    }
}
