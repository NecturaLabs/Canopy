//! Updating Canopy from inside the app.
//!
//! Where the one-line installer put Canopy, the update is done here, the way the installer does it:
//! download the build's archive over HTTPS from Canopy's own release, check its SHA-256 against
//! the signed manifest, unpack it into a folder beside the installed files, swap the old files for
//! the new ones by renaming, and offer a restart. A failure puts the old files back. The
//! installer's lock keeps the installer and the updater from running together.
//!
//! - Linux (this file): a folder with a `.canopy-install` receipt whose `root=` holds the running
//!   `bin/canopy`. The receipt, `VERSION`, `uninstall.sh` and the registered desktop entry and icon
//!   copies follow (the uninstaller needs those identical).
//! - Windows (`windows.rs`): a folder with such a receipt that holds the running `canopy.exe`.
//! - macOS (`mac.rs`): the `Canopy.app` the installer put in place, swapped whole.
//!
//! A program's file is the last to be moved in a folder, so the installed copy starts at every
//! moment but between two renames, and the start sweeps what a killed update left. A second process
//! (`guard.rs`) puts the old version back when Canopy is killed between those two.
//!
//! Any other installation (a source build, a copy moved elsewhere) runs the one-line installer
//! pinned to the new build instead, which installs Canopy's own copy next to it.
//!
//! Nothing here touches settings, tokens, logs or caches, and no file is written outside the
//! installation except the desktop entry and icon copies the receipt already lists.

mod drill;
mod guard;
mod lock;
mod mac;
pub mod package;
mod unpack;
mod windows;

use std::fs;
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::Mutex;
use std::sync::atomic::{AtomicU64, Ordering};

use canopy_hosting::updates::{self, UpdateManifest};

use crate::storage::Os;
use lock::{Holder, Lock, LockError};
use unpack::unpack;

pub use drill::{press as drill_press, started as drill_started};
pub use guard::{asked as is_guard, run as run_guard};

/// Largest archive downloaded.
const MAX_ARCHIVE: u64 = 256 * 1024 * 1024;
/// Largest installer script or checksum list.
const MAX_SCRIPT: u64 = 1024 * 1024;

const APP_ID: &str = "io.necturalabs.Canopy";
const RECEIPT: &str = ".canopy-install";

/// The lock of an install folder, inside it.
const FOLDER_LOCK: &str = ".lock";

/// The file the receipt is written to before it replaces [`RECEIPT`].
const RECEIPT_STAGING: &str = ".canopy-install.new";

/// The start of the name of the folder an update through the installer works in, in the system's
/// temporary folder: `canopy-update.<process id>-…`.
pub const UPDATE_STAGING_PREFIX: &str = "canopy-update.";

/// The file [`swap`] writes into the `.previous.*` folder before it moves anything: the names
/// of the entries of the new version, one per line. Hidden, so a swap never moves it.
const STAGED_RECORD: &str = ".staged";

/// The file [`rollback`] writes into the `.previous.*` folder when the old version could not all
/// be put back. The update's own staging is deleted when it returns, so without this the start
/// sweep would take that folder for a finished swap's leftovers and delete the old version's
/// only copy. Hidden, so a swap never moves it.
const NOT_RESTORED: &str = ".not-restored";

/// What the installer puts in a Linux install folder: the only entries an update replaces. Anything
/// else in the folder is not Canopy's and stays where it is.
const ENTRIES: [&str; 7] = [
    "bin",
    "share",
    "legal",
    "LICENSE",
    "README.md",
    "VERSION",
    "uninstall.sh",
];

/// An install folder: which of its entries are Canopy's, and how a swap treats them.
struct Layout {
    /// What the installer puts there: the only entries an update replaces.
    entries: &'static [&'static str],
    /// The entry that holds the program, swapped after all the others: until then the old one
    /// starts, and its start puts the rest back.
    last: &'static str,
    /// The program, relative to the folder.
    program: &'static str,
    /// The start of the name of the folder a swap moves the old entries into.
    previous: &'static str,
    /// Whether the old program's file can outlive a finished swap, because it still runs. Its
    /// folder is then removed when that is possible, and never taken for an unfinished swap's:
    /// it is one of Canopy's own (`previous`) without its [`STAGED_RECORD`].
    lingers: bool,
}

const LINUX: Layout = Layout {
    entries: &ENTRIES,
    last: "bin",
    program: "bin/canopy",
    previous: PREVIOUS,
    lingers: false,
};

/// The start of the name of every folder that holds the old entries of a swap, whoever made it.
const PREVIOUS: &str = ".previous.";

/// The start of the name of the folder an update works in, inside the install folder.
const STAGING: &str = ".staging.";

/// Where an update stands, for the dialog.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Phase {
    Downloading { done: u64, total: Option<u64> },
    Verifying,
    Unpacking,
    Installing,
    Finishing,
}

impl Phase {
    /// What the dialog says is going on.
    pub fn text(&self) -> String {
        match self {
            Self::Downloading { .. } => "Downloading".to_owned(),
            Self::Verifying => "Checking the download".to_owned(),
            Self::Unpacking => "Unpacking".to_owned(),
            Self::Installing => "Installing".to_owned(),
            Self::Finishing => "Finishing".to_owned(),
        }
    }
}

/// A finished update.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Installed {
    /// The new executable to restart into, when there is one.
    pub exe: Option<PathBuf>,
    /// Things that did not stop the update but the user should know.
    pub notes: Vec<String>,
}

/// How the running Canopy was installed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Install {
    /// By the one-line installer, in the folder (on macOS, the app bundle) `root`: updated in
    /// place.
    Managed { root: PathBuf },
    /// Any other way: updated by running the one-line installer.
    Other,
}

/// How this copy of Canopy was installed, found from the running executable.
pub fn detect() -> Install {
    match std::env::current_exe() {
        Ok(exe) => detect_from(&exe),
        Err(_) => Install::Other,
    }
}

/// The installation `exe` belongs to.
fn detect_from(exe: &Path) -> Install {
    let Ok(exe) = fs::canonicalize(exe) else {
        return Install::Other;
    };
    let root = match Os::current() {
        Os::Linux => folder_of(&exe),
        Os::Windows => windows::folder_of(&exe),
        Os::Mac => mac::installed_bundle(&exe),
    };
    root.map_or(Install::Other, |root| Install::Managed { root })
}

/// The Linux install folder of the program `exe` (`<root>/bin/canopy`), whose receipt says it is
/// that folder's.
fn folder_of(exe: &Path) -> Option<PathBuf> {
    let root = exe
        .parent()
        .filter(|bin| bin.file_name().is_some_and(|n| n == "bin"))
        .and_then(Path::parent)?;
    recorded_root(root).map(|_| root.to_path_buf())
}

/// The folder the receipt in `root` names, as it names it, when that is `root` itself: a copy
/// moved or copied elsewhere is not the installer's.
fn recorded_root(root: &Path) -> Option<PathBuf> {
    let text = fs::read_to_string(root.join(RECEIPT)).ok()?;
    let recorded = PathBuf::from(text.lines().find_map(|l| l.strip_prefix("root="))?);
    let same = fs::canonicalize(&recorded).ok()? == fs::canonicalize(root).ok()?;
    same.then_some(recorded)
}

// ---------------------------------------------------------------------------------------------
// The release to install

/// What to download for a build, checked against the rules the installers apply.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Plan {
    pub build: u64,
    pub archive_name: String,
    pub archive_url: String,
    pub sha256: String,
    /// The folder of the release's files (`…/canopy-build-<n>`).
    pub release_url: String,
    /// The SHA-256 the signed manifest gives this platform's installer script
    /// ([`installer_name`]), when it gives one.
    pub installer_sha256: Option<String>,
}

/// This platform's installer script in a release.
pub fn installer_name() -> &'static str {
    if cfg!(windows) {
        "install.ps1"
    } else {
        "install.sh"
    }
}

/// Whether `digest` is a SHA-256 the way the manifest writes it: 64 lowercase hex digits.
fn is_sha256(digest: &str) -> bool {
    digest.len() == 64
        && digest
            .bytes()
            .all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
}

/// The target triple and archive extension of this platform's builds.
fn target_of(platform_key: &str) -> Option<(&'static str, &'static str)> {
    Some(match platform_key {
        "linux-x86_64" => ("x86_64-unknown-linux-gnu", "tar.gz"),
        "linux-aarch64" => ("aarch64-unknown-linux-gnu", "tar.gz"),
        "darwin-aarch64" => ("aarch64-apple-darwin", "tar.gz"),
        "darwin-x86_64" => ("x86_64-apple-darwin", "tar.gz"),
        "windows-x86_64" => ("x86_64-pc-windows-msvc", "zip"),
        _ => return None,
    })
}

impl Plan {
    /// The download for this platform from `manifest`. It must be Canopy's own archive from
    /// Canopy's own release under `downloads` (`updates::RELEASE_DOWNLOADS`), with a 64-digit
    /// SHA-256: anything else in a manifest is refused.
    pub fn from_manifest(manifest: &UpdateManifest, downloads: &str) -> Result<Self, String> {
        let build = manifest
            .build()
            .ok_or_else(|| "the update manifest names no build number".to_owned())?;
        let key = updates::platform_key();
        let artifact = manifest
            .platforms
            .get(&key)
            .ok_or_else(|| format!("build {build} has no download for this system ({key})"))?;
        let (target, ext) =
            target_of(&key).ok_or_else(|| format!("no known download format for {key}"))?;
        let archive_name = format!("canopy-build-{build}-{target}.{ext}");
        let release_url = format!("{}/canopy-build-{build}", downloads.trim_end_matches('/'));
        let archive_url = format!("{release_url}/{archive_name}");
        if artifact.url != archive_url {
            return Err(format!(
                "the manifest points outside Canopy's releases: {}",
                canopy_hosting::plain_text(&canopy_core::cli::redact_url(&artifact.url), 200)
            ));
        }
        let sha256 = artifact.sha256.clone().unwrap_or_default();
        if !is_sha256(&sha256) {
            return Err(format!(
                "the manifest has no valid sha256 for {archive_name}"
            ));
        }
        let installer_sha256 = manifest.installers.get(installer_name()).cloned();
        if installer_sha256.as_deref().is_some_and(|d| !is_sha256(d)) {
            return Err(format!(
                "the manifest has no valid sha256 for {}",
                installer_name()
            ));
        }
        Ok(Self {
            build,
            archive_name,
            archive_url,
            sha256,
            release_url,
            installer_sha256,
        })
    }

    /// The top folder inside the archive.
    fn top(&self) -> String {
        self.archive_name
            .strip_suffix(".tar.gz")
            .or_else(|| self.archive_name.strip_suffix(".zip"))
            .unwrap_or(&self.archive_name)
            .to_owned()
    }
}

// ---------------------------------------------------------------------------------------------
// Files

fn io_err(what: &str, path: &Path, e: &io::Error) -> String {
    format!("{what} {}: {e}", path.display())
}

#[cfg(unix)]
fn set_mode(path: &Path, mode: u32) -> io::Result<()> {
    use std::os::unix::fs::PermissionsExt;
    fs::set_permissions(path, fs::Permissions::from_mode(mode))
}

#[cfg(not(unix))]
fn set_mode(_path: &Path, _mode: u32) -> io::Result<()> {
    Ok(())
}

/// Runs a rename or removal, on Windows again for a few seconds while it is refused: a virus
/// scanner opens every new file for a moment, and a program that just ended keeps its file until
/// the system let go of it.
fn patiently(run: impl Fn() -> io::Result<()>) -> io::Result<()> {
    const TRIES: u32 = 30;
    const PAUSE: std::time::Duration = std::time::Duration::from_millis(100);
    if cfg!(windows) {
        for _ in 0..TRIES {
            match run() {
                Err(e) if e.kind() == io::ErrorKind::PermissionDenied => std::thread::sleep(PAUSE),
                done => return done,
            }
        }
    }
    run()
}

/// Moves one entry of a swap.
fn move_entry(from: &Path, to: &Path) -> io::Result<()> {
    drill::step(&format!("move {}", to.display()));
    patiently(|| fs::rename(from, to))
}

/// Asks the system to put every file under `dir` on the disk. The swap that follows only renames,
/// and a computer that loses power after it must not come back to an empty program.
fn sync_tree(dir: &Path) -> Result<(), String> {
    for entry in fs::read_dir(dir).map_err(|e| io_err("could not read", dir, &e))? {
        let entry = entry.map_err(|e| io_err("could not read", dir, &e))?;
        let path = entry.path();
        let kind = entry
            .file_type()
            .map_err(|e| io_err("could not read", &path, &e))?;
        if kind.is_dir() {
            sync_tree(&path)?;
        } else if kind.is_file() {
            // Windows syncs only a file opened for writing.
            fs::OpenOptions::new()
                .write(true)
                .open(&path)
                .and_then(|file| file.sync_all())
                .map_err(|e| io_err("could not save", &path, &e))?;
        }
    }
    Ok(())
}

// ---------------------------------------------------------------------------------------------
// Staging the new install folder

fn copy_file(from: &Path, to: &Path, mode: u32) -> Result<(), String> {
    if let Some(parent) = to.parent() {
        fs::create_dir_all(parent).map_err(|e| io_err("could not create", parent, &e))?;
    }
    fs::copy(from, to).map_err(|e| io_err("could not copy to", to, &e))?;
    set_mode(to, mode).map_err(|e| io_err("could not set the mode of", to, &e))
}

fn copy_tree(from: &Path, to: &Path) -> Result<(), String> {
    fs::create_dir_all(to).map_err(|e| io_err("could not create", to, &e))?;
    for entry in fs::read_dir(from).map_err(|e| io_err("could not read", from, &e))? {
        let entry = entry.map_err(|e| io_err("could not read", from, &e))?;
        let kind = entry
            .file_type()
            .map_err(|e| io_err("could not read", &entry.path(), &e))?;
        let target = to.join(entry.file_name());
        if kind.is_dir() {
            copy_tree(&entry.path(), &target)?;
        } else if kind.is_file() {
            copy_file(&entry.path(), &target, 0o644)?;
        }
    }
    Ok(())
}

/// The desktop entry for the install folder `root`: `Exec=` of the `[Desktop Entry]` group points
/// at the installed binary, and the group carries the `X-Canopy-Install-Dir` marker the uninstaller
/// looks for. Other groups (desktop actions) keep their own `Exec=` lines. `None` when the file
/// has no `[Desktop Entry]` group.
fn desktop_entry(source: &str, root: &Path) -> Option<String> {
    let exec = format!("Exec=\"{}/bin/canopy\" %F", root.display());
    let marker = format!("X-Canopy-Install-Dir={}", root.display());
    let key = |line: &str, name: &str| {
        line.strip_prefix(name)
            .is_some_and(|rest| rest.trim_start_matches([' ', '\t']).starts_with('='))
    };
    let mut out = Vec::new();
    let (mut main, mut done) = (false, false);
    for line in source.lines() {
        if line.trim_start_matches([' ', '\t']).starts_with('[') {
            if main && !done {
                out.push(marker.clone());
                done = true;
            }
            main = line == "[Desktop Entry]";
        }
        if main && key(line, "Exec") {
            out.push(exec.clone());
        } else if main && key(line, "X-Canopy-Install-Dir") {
        } else {
            out.push(line.to_owned());
        }
    }
    if main && !done {
        out.push(marker);
        done = true;
    }
    done.then(|| {
        let mut text = out.join("\n");
        text.push('\n');
        text
    })
}

/// Builds the new content of install folder `root` in `new` from the unpacked archive `src`.
/// `uninstaller` is the script to install as `uninstall.sh`.
fn stage(
    src: &Path,
    new: &Path,
    root: &Path,
    build: u64,
    uninstaller: &Path,
    notes: &mut Vec<String>,
) -> Result<(), String> {
    if !src.join("canopy").is_file() {
        return Err("the archive has no canopy binary".to_owned());
    }
    for dir in [
        "bin",
        "share/applications",
        "share/metainfo",
        "share/icons/hicolor/256x256/apps",
    ] {
        fs::create_dir_all(new.join(dir))
            .map_err(|e| io_err("could not create", &new.join(dir), &e))?;
    }
    copy_file(&src.join("canopy"), &new.join("bin/canopy"), 0o755)?;
    for name in ["README.md", "LICENSE"] {
        if src.join(name).is_file() {
            copy_file(&src.join(name), &new.join(name), 0o644)?;
        }
    }
    if src.join("legal").is_dir() {
        copy_tree(&src.join("legal"), &new.join("legal"))?;
    }
    let desktop = src.join(format!("{APP_ID}.desktop"));
    if desktop.is_file() {
        let text =
            fs::read_to_string(&desktop).map_err(|e| io_err("could not read", &desktop, &e))?;
        match desktop_entry(&text, root) {
            Some(entry) => {
                let to = new.join(format!("share/applications/{APP_ID}.desktop"));
                fs::write(&to, entry).map_err(|e| io_err("could not write", &to, &e))?;
                set_mode(&to, 0o644).map_err(|e| io_err("could not set the mode of", &to, &e))?;
            }
            None => notes.push(
                "the desktop entry in the download has no [Desktop Entry] group, so it was not installed"
                    .to_owned(),
            ),
        }
    }
    for (name, dir) in [
        (format!("{APP_ID}.metainfo.xml"), "share/metainfo"),
        (format!("{APP_ID}.png"), "share/icons/hicolor/256x256/apps"),
    ] {
        if src.join(&name).is_file() {
            copy_file(&src.join(&name), &new.join(dir).join(&name), 0o644)?;
        }
    }
    let version = new.join("VERSION");
    fs::write(&version, format!("{build}\n"))
        .map_err(|e| io_err("could not write", &version, &e))?;
    set_mode(&version, 0o644).map_err(|e| io_err("could not set the mode of", &version, &e))?;
    copy_file(uninstaller, &new.join("uninstall.sh"), 0o755)
}

// ---------------------------------------------------------------------------------------------
// The two-phase swap

/// The entries of `dir` a swap moves: everything not hidden, like the installer's `"$ROOT"/*`.
/// The receipt, the lock and the staging and previous folders are hidden and stay where they are.
fn swappable(dir: &Path) -> io::Result<Vec<PathBuf>> {
    let mut found = Vec::new();
    for entry in fs::read_dir(dir)? {
        let entry = entry?;
        if !entry.file_name().to_string_lossy().starts_with('.') {
            found.push(entry.path());
        }
    }
    found.sort();
    Ok(found)
}

fn exists(path: &Path) -> bool {
    path.symlink_metadata().is_ok()
}

fn remove_any(path: &Path) -> io::Result<()> {
    if path.symlink_metadata()?.is_dir() {
        fs::remove_dir_all(path)
    } else {
        fs::remove_file(path)
    }
}

/// Moves the staged content `new` into `root`, replacing what is there, in two phases: the old
/// entries named in `owned` go aside into `previous` (a new folder inside `root`; other entries
/// stay in `root`), then the staged ones move in, never over an existing name. The entry `last`,
/// when given, takes both steps after all the others have.
/// When a move fails, what was moved is undone: staged entries already moved in are removed
/// and the old ones put back, never over an existing name. `mv` moves one entry (a rename).
fn swap(
    root: &Path,
    new: &Path,
    previous: &Path,
    owned: &[&str],
    last: Option<&str>,
    mv: &mut dyn FnMut(&Path, &Path) -> io::Result<()>,
) -> Result<(), String> {
    let staged = swappable(new).map_err(|e| io_err("could not read", new, &e))?;
    fs::create_dir(previous).map_err(|e| io_err("could not create", previous, &e))?;
    // What a sweep after a kill needs to know to undo phase two (see [`put_back`]).
    let record = previous.join(STAGED_RECORD);
    let names: String = staged
        .iter()
        .filter_map(|entry| entry.file_name()?.to_str())
        .filter(|name| !name.contains('\n'))
        .flat_map(|name| [name, "\n"])
        .collect();
    let written = fs::File::create_new(&record).and_then(|mut file| {
        file.write_all(names.as_bytes())?;
        file.sync_all()
    });
    if let Err(e) = written {
        let _ = fs::remove_file(&record);
        let _ = fs::remove_dir(previous);
        return Err(io_err("could not write", &record, &e));
    }
    let old: Vec<_> = swappable(root)
        .map_err(|e| io_err("could not read", root, &e))?
        .into_iter()
        .filter(|path| {
            path.file_name()
                .is_some_and(|name| owned.iter().any(|o| std::ffi::OsStr::new(o) == name))
        })
        .collect();
    let is_last = |path: &&PathBuf| last.is_some_and(|last| path.ends_with(last));
    let mut moved_aside = Vec::new();
    let mut moved_in = Vec::new();
    for final_entry in [false, true] {
        for entry in old.iter().filter(|path| is_last(path) == final_entry) {
            let Some(name) = entry.file_name() else {
                continue;
            };
            if let Err(e) = mv(entry, &previous.join(name)) {
                let why = format!("could not move {} aside: {e}", entry.display());
                return Err(rollback(root, previous, &moved_in, &moved_aside, &why));
            }
            moved_aside.push(name.to_owned());
        }
        for entry in staged.iter().filter(|path| is_last(path) == final_entry) {
            let Some(name) = entry.file_name() else {
                continue;
            };
            let to = root.join(name);
            let moved = if exists(&to) {
                Err(io::Error::from(io::ErrorKind::AlreadyExists))
            } else {
                mv(entry, &to)
            };
            if let Err(e) = moved {
                let why = format!("could not move {} into place: {e}", entry.display());
                return Err(rollback(root, previous, &moved_in, &moved_aside, &why));
            }
            moved_in.push(name.to_owned());
        }
    }
    Ok(())
}

/// Swaps the content `new` for the install folder's, with the old files left in the folder this
/// returns until the caller removes them. The program in `root` stands guard meanwhile.
fn swap_folder(root: &Path, new: &Path, layout: &Layout) -> Result<PathBuf, String> {
    sync_tree(new)?;
    let program = root.join(layout.program);
    let previous = root.join(unique_name(layout.previous));
    let guard = guard::Guard::start(&program);
    let swapped = swap(
        root,
        new,
        &previous,
        layout.entries,
        Some(layout.last),
        &mut move_entry,
    );
    if let Some(guard) = guard {
        guard.dismiss(program.is_file());
    }
    swapped?;
    drill::step("swapped");
    // The swap is done, and says so. Should the record stay, the next sweep finds nothing waiting
    // in the staging folder and comes to the same conclusion.
    let record = previous.join(STAGED_RECORD);
    if let Err(e) = patiently(|| fs::remove_file(&record)) {
        tracing::debug!(path = %record.display(), error = %e, "could not remove the swap's record");
    }
    drill::step("recorded");
    Ok(previous)
}

/// Undoes a failed swap: removes the staged entries that were moved in, then puts every old entry
/// back. Returns the message to show, naming where the old files are if something stayed behind.
fn rollback(
    root: &Path,
    previous: &Path,
    moved_in: &[std::ffi::OsString],
    moved_aside: &[std::ffi::OsString],
    why: &str,
) -> String {
    if undo_swap(root, previous, moved_in, moved_aside) {
        format!("{why}; the previous version was kept")
    } else {
        // Best effort: if even this cannot be written, nothing more can be done about it here.
        let _ = fs::write(previous.join(NOT_RESTORED), why);
        format!(
            "{why}, and not all of the previous version could be put back: its remaining files are in {}; move them back into {}, or run the installer again",
            previous.display(),
            root.display()
        )
    }
}

/// Removes the staged entries `moved_in` from `root` and moves the old ones `moved_aside` back out
/// of `previous`, never over an existing name, then removes `previous`. Whether all of that worked.
fn undo_swap(
    root: &Path,
    previous: &Path,
    moved_in: &[std::ffi::OsString],
    moved_aside: &[std::ffi::OsString],
) -> bool {
    let mut ok = true;
    for name in moved_in {
        let path = root.join(name);
        if exists(&path) && patiently(|| remove_any(&path)).is_err() {
            ok = false;
        }
    }
    for name in moved_aside {
        let from = previous.join(name);
        let to = root.join(name);
        if exists(&to) || patiently(|| fs::rename(&from, &to)).is_err() {
            ok = false;
        }
    }
    if !ok {
        return false;
    }
    let _ = fs::remove_file(previous.join(STAGED_RECORD));
    fs::remove_dir(previous).is_ok()
}

// ---------------------------------------------------------------------------------------------
// The receipt, and what it registered outside the install folder

/// What an install's receipt lists besides its folder.
#[derive(Debug, Default, PartialEq, Eq)]
struct Receipt {
    links: Vec<PathBuf>,
    desktops: Vec<PathBuf>,
    /// (registered copy, original inside the install folder)
    icons: Vec<(PathBuf, PathBuf)>,
}

fn parse_receipt(text: &str) -> Receipt {
    let mut r = Receipt::default();
    for line in text.lines() {
        if let Some(f) = line.strip_prefix("link=") {
            r.links.push(PathBuf::from(f));
        } else if let Some(f) = line.strip_prefix("desktop=") {
            r.desktops.push(PathBuf::from(f));
        } else if let Some(pair) = line.strip_prefix("icon=")
            && let Some((dst, src)) = pair.split_once('|')
        {
            r.icons.push((PathBuf::from(dst), PathBuf::from(src)));
        }
    }
    r
}

/// Writes `from` to `to` through a temporary file and a rename, so nothing is written through a
/// symlink or other file already at `to`.
fn put_file(from: &Path, to: &Path) -> io::Result<()> {
    let mut tmp = to.as_os_str().to_owned();
    tmp.push(format!(".canopy-new.{}", std::process::id()));
    let tmp = PathBuf::from(tmp);
    let _ = fs::remove_file(&tmp);
    let result = fs::copy(from, &tmp).and_then(|_| fs::rename(&tmp, to));
    if result.is_err() {
        let _ = fs::remove_file(&tmp);
    }
    result
}

/// The staging files an interrupted [`put_file`] of `to` left beside it (`<name>.canopy-new.<pid>`
/// of a process that is gone). They sit in the user's folders, so they are reported, never
/// deleted.
fn abandoned_beside(to: &Path) -> Vec<PathBuf> {
    let (Some(dir), Some(name)) = (to.parent(), to.file_name().and_then(|n| n.to_str())) else {
        return Vec::new();
    };
    let prefix = format!("{name}.canopy-new.");
    let Ok(entries) = fs::read_dir(dir) else {
        return Vec::new();
    };
    let mut found: Vec<PathBuf> = entries
        .flatten()
        .filter(|e| {
            let file = e.file_name().to_string_lossy().into_owned();
            let Some(pid) = file
                .strip_prefix(&prefix)
                .filter(|p| !p.is_empty() && p.bytes().all(|b| b.is_ascii_digit()))
                .and_then(|p| p.parse().ok())
            else {
                return false;
            };
            e.path().symlink_metadata().is_ok_and(|m| {
                m.is_file() && canopy_core::leftovers::owner_is_gone(pid, m.modified().ok())
            })
        })
        .map(|e| e.path())
        .collect();
    found.sort();
    found
}

/// Adds a note for each staging file an earlier, interrupted write of `to` left beside it.
fn note_abandoned_beside(to: &Path, notes: &mut Vec<String>) {
    for file in abandoned_beside(to) {
        notes.push(format!(
            "{} was left by an update that stopped; delete it if you do not need it",
            file.display()
        ));
    }
}

fn is_symlink(path: &Path) -> bool {
    path.symlink_metadata()
        .is_ok_and(|m| m.file_type().is_symlink())
}

/// Brings what the old receipt registered outside `root` in line with the new files, by the rules
/// the installer applies, and writes the new receipt. Problems are returned as notes: the new
/// version is installed whatever happens here.
fn integrate(root: &Path, build: u64, old: &Receipt, notes: &mut Vec<String>) {
    integrate_with(root, build, old, notes, &SHIPPED_SVG_SHA256);
}

/// [`integrate`] with the digests of the scalable icons earlier builds shipped passed in, so tests
/// prove the removal with stand-in bytes rather than a copy of the old icon.
fn integrate_with(
    root: &Path,
    build: u64,
    old: &Receipt,
    notes: &mut Vec<String>,
    shipped: &[&str],
) {
    let mut lines = vec![
        format!(
            "# Written by the Canopy installer: what it created outside {}.",
            root.display()
        ),
        format!("root={}", root.display()),
        format!("version={build}"),
    ];
    let desktop_src = root.join(format!("share/applications/{APP_ID}.desktop"));
    let marker = format!("X-Canopy-Install-Dir={}", root.display());
    for entry in &old.desktops {
        if !desktop_src.is_file() {
            continue;
        }
        let ours = !is_symlink(entry)
            && (!exists(entry)
                || fs::read_to_string(entry).is_ok_and(|t| t.lines().any(|l| l == marker)));
        if !ours {
            notes.push(format!(
                "{} is not Canopy's desktop entry any more; left it alone",
                entry.display()
            ));
        } else if put_file(&desktop_src, entry).is_ok() {
            note_abandoned_beside(entry, notes);
            lines.push(format!("desktop={}", entry.display()));
        } else {
            notes.push(format!("could not write {}", entry.display()));
        }
    }
    for (dst, src) in &old.icons {
        if !src.starts_with(root) {
            continue;
        }
        if !src.is_file() {
            // Earlier builds also registered a scalable SVG; this one ships none. Remove only the
            // bytes one of those builds shipped, never an edited copy. One that cannot be removed
            // stays in the receipt, to be tried again.
            if dst.ends_with(format!("hicolor/scalable/apps/{APP_ID}.svg"))
                && dst.symlink_metadata().is_ok_and(|m| m.is_file())
                && fs::read(dst)
                    .is_ok_and(|bytes| shipped.contains(&updates::sha256_hex(&bytes).as_str()))
                && fs::remove_file(dst).is_err()
            {
                notes.push(format!("could not remove {}", dst.display()));
                lines.push(format!("icon={}|{}", dst.display(), src.display()));
            }
            continue;
        }
        if is_symlink(dst) {
            notes.push(format!("{} is a symlink now; left it alone", dst.display()));
        } else if dst
            .parent()
            .is_some_and(|p| fs::create_dir_all(p).is_ok() && put_file(src, dst).is_ok())
        {
            note_abandoned_beside(dst, notes);
            lines.push(format!("icon={}|{}", dst.display(), src.display()));
        } else {
            notes.push(format!("could not write {}", dst.display()));
        }
    }
    for (dst, _) in &old.icons {
        remove_shipped_svg_beside(dst, shipped);
    }
    for link in &old.links {
        if fs::read_link(link).is_ok_and(|t| t == root.join("bin/canopy")) {
            lines.push(format!("link={}", link.display()));
        }
    }
    lines.push(String::new());
    let tmp = root.join(RECEIPT_STAGING);
    let receipt = root.join(RECEIPT);
    if let Err(e) = fs::write(&tmp, lines.join("\n")).and_then(|()| fs::rename(&tmp, &receipt)) {
        let _ = fs::remove_file(&tmp);
        notes.push(format!("could not update {}: {e}", receipt.display()));
    }
    refresh_desktop_caches(old);
}

/// SHA-256 of the scalable icons earlier builds shipped (`assets/icon.svg`, two revisions); the
/// installer carries the same list.
const SHIPPED_SVG_SHA256: [&str; 2] = [
    "e17268f7dde4d77560dbb8d70dec4b06516fb66b56aedc6d0efab3c8c5ed7988",
    "200c6e1098e502edb8563c10bf90d47289cd677bb123b6014909fe33cf911d7e",
];

/// Removes the scalable icon beside a registered PNG when no receipt lists it but its content is
/// byte for byte an icon Canopy shipped. A custom, edited or linked file stays.
fn remove_shipped_svg_beside(png: &Path, shipped: &[&str]) {
    let Some(apps) = png.parent().and_then(Path::parent).and_then(Path::parent) else {
        return;
    };
    let svg = apps.join(format!("scalable/apps/{APP_ID}.svg"));
    if svg.symlink_metadata().is_ok_and(|m| m.is_file())
        && fs::read(&svg).is_ok_and(|bytes| shipped.contains(&updates::sha256_hex(&bytes).as_str()))
    {
        let _ = fs::remove_file(&svg);
    }
}

/// Refreshes the desktop and icon caches that already exist, the way the installer does; the
/// entry declares no MIME types, and running either tool where there is no cache would create one.
#[expect(
    clippy::disallowed_methods,
    reason = "runs the desktop's cache tools, as the installer does"
)]
fn refresh_desktop_caches(receipt: &Receipt) {
    let run = |program: &str, args: &[&std::ffi::OsStr]| {
        let _ = Command::new(program)
            .args(args)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status();
    };
    for entry in &receipt.desktops {
        if let Some(apps) = entry.parent()
            && apps.join("mimeinfo.cache").is_file()
        {
            run(
                "update-desktop-database",
                &["-q".as_ref(), apps.as_os_str()],
            );
        }
    }
    let hicolor = receipt.icons.iter().find_map(|(dst, _)| {
        dst.ancestors()
            .find(|a| a.file_name().is_some_and(|n| n == "hicolor"))
    });
    if let Some(hicolor) = hicolor {
        if hicolor.join("icon-theme.cache").is_file() {
            run(
                "gtk-update-icon-cache",
                &[
                    "-q".as_ref(),
                    "-t".as_ref(),
                    "-f".as_ref(),
                    hicolor.as_os_str(),
                ],
            );
        } else {
            let _ =
                fs::File::open(hicolor).and_then(|f| f.set_modified(std::time::SystemTime::now()));
        }
    }
}

// ---------------------------------------------------------------------------------------------
// The update

/// Removes a folder when dropped.
struct Cleanup(PathBuf);

impl Drop for Cleanup {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

/// Clears what an interrupted update left in `root`: the `.staging.*` folders, the receipt's
/// `.canopy-install.new` and the `.lock-dead.*` folders of a killed lock takeover whose holder is
/// gone. A `.previous.*` folder marked [`NOT_RESTORED`] (a roll-back that failed) is never touched
/// and the sweep refuses. A `.previous.*` folder is the old version's files, and what it means
/// depends on how far the swap got (see [`swap`]): when staged entries are still waiting in a
/// `.staging.*` folder the swap stopped halfway and the old version is put back; when none are, the
/// swap finished, and the old files are deleted only if the install in `root` is whole, else the
/// update is refused. The caller holds the [`Lock`]. Returns what was put back.
fn sweep_folder(root: &Path, layout: &Layout) -> Result<PutBack, String> {
    let mut staging = Vec::new();
    let mut previous = Vec::new();
    let mut finished = Vec::new();
    let lock = root.join(FOLDER_LOCK);
    for entry in fs::read_dir(root).map_err(|e| io_err("could not read", root, &e))? {
        let entry = entry.map_err(|e| io_err("could not read", root, &e))?;
        let path = entry.path();
        let name = entry.file_name().to_string_lossy().into_owned();
        if name.starts_with(STAGING) || name == RECEIPT_STAGING {
            staging.push(path);
        } else if name.starts_with(PREVIOUS) {
            let done = layout.lingers
                && name.starts_with(layout.previous)
                && !exists(&path.join(STAGED_RECORD))
                && !exists(&path.join(NOT_RESTORED));
            if done {
                finished.push(path);
            } else {
                previous.push(path);
            }
        } else if lock::is_dead_leftover(&path, &lock) {
            // What a killed takeover moved aside; nothing needs it.
            staging.push(path);
        }
    }
    if let Some(kept) = previous.iter().find(|dir| dir.join(NOT_RESTORED).exists()) {
        return Err(format!(
            "{} holds the old version of an update that could not be undone: move its files back from {}, or run the installer again to repair it.",
            root.display(),
            kept.display()
        ));
    }
    let swap_stopped_halfway = staging
        .iter()
        .any(|dir| swappable(&dir.join("new")).is_ok_and(|waiting| !waiting.is_empty()));
    let found = previous.len();
    let program = previous.iter().any(|dir| dir.join(layout.last).exists());
    if !previous.is_empty() && swap_stopped_halfway {
        let waiting: Vec<_> = staging
            .iter()
            .filter_map(|dir| swappable(&dir.join("new")).ok())
            .flatten()
            .filter_map(|entry| entry.file_name().map(ToOwned::to_owned))
            .collect();
        previous.retain(|dir| !put_back(root, dir, &waiting));
        // The old version could not all be put back: `root` holds parts of both versions, and
        // the staged rest of the new one and the old one are the only copies. Keep them.
        if !previous.is_empty() {
            return Err(format!(
                "{} holds an update that was interrupted halfway and could not be undone: run the installer again to repair it.",
                root.display()
            ));
        }
    }
    let restored = match (previous.len() < found, program) {
        (false, _) => PutBack::Nothing,
        (true, false) => PutBack::Files,
        (true, true) => PutBack::Program,
    };
    if !previous.is_empty() && !root.join(layout.program).is_file() {
        return Err(format!(
            "{} holds the files of an update that was interrupted and has no Canopy of its own: run the installer again to repair it.",
            root.display()
        ));
    }
    if layout.lingers {
        // The swap is finished, so the record goes first: what cannot be removed yet is then
        // known for a finished swap's.
        for dir in std::mem::take(&mut previous) {
            let record = dir.join(STAGED_RECORD);
            if exists(&record) {
                patiently(|| fs::remove_file(&record))
                    .map_err(|e| io_err("could not remove", &record, &e))?;
            }
            finished.push(dir);
        }
    }
    for path in staging.into_iter().chain(previous) {
        patiently(|| remove_any(&path)).map_err(|e| io_err("could not remove", &path, &e))?;
    }
    if root.join(layout.program).is_file() {
        remove_finished(&finished);
    }
    Ok(restored)
}

/// Removes the old files of finished swaps, as far as they can be: the old program's stays while
/// it still runs, for a later start to remove.
fn remove_finished(folders: &[PathBuf]) {
    for dir in folders {
        if let Err(e) = remove_any(dir) {
            tracing::debug!(path = %dir.display(), error = %e, "the old version is still in use");
        }
    }
}

/// Puts the old version in `previous` back into `root` after a swap that stopped halfway, undoing
/// the part of the new one that had moved in (the same as [`rollback`]): every entry of the new
/// version that is no longer `waiting` in staging, and every name that is also in `previous`.
/// Returns whether it is all back and `previous` is gone; otherwise `previous` stays for the caller
/// to deal with.
fn put_back(root: &Path, previous: &Path, waiting: &[std::ffi::OsString]) -> bool {
    let Ok(entries) = fs::read_dir(previous) else {
        return false;
    };
    let aside: Vec<_> = entries
        .flatten()
        .map(|e| e.file_name())
        .filter(|name| !name.to_string_lossy().starts_with('.'))
        .collect();
    let mut moved_in = aside.clone();
    for name in staged_names(previous) {
        if !waiting.contains(&name) && !moved_in.contains(&name) {
            moved_in.push(name);
        }
    }
    undo_swap(root, previous, &moved_in, &aside)
}

/// The names of the new version's entries, as [`swap`] recorded them in `previous` before it
/// moved anything: what a swap that was killed must remove from `root`, which no memory of the
/// killed process says. Empty for a swap an earlier build made.
fn staged_names(previous: &Path) -> Vec<std::ffi::OsString> {
    fs::read_to_string(previous.join(STAGED_RECORD))
        .map(|text| text.lines().map(std::ffi::OsString::from).collect())
        .unwrap_or_default()
}

/// What a sweep put back of the version an interrupted update was replacing.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub enum PutBack {
    #[default]
    Nothing,
    /// Some of its files, not the program: the one running is already the old version.
    Files,
    /// The program too: the one running is the new version until a restart.
    Program,
}

/// What the start's sweep of an installation found and did, for the notification center.
#[derive(Debug, Default, PartialEq, Eq)]
pub struct UpdateSweep {
    /// The install folder, set when `put_back` or `stuck_lock` is.
    pub root: PathBuf,
    /// An update was killed halfway through its swap, and the old version is back.
    pub put_back: PutBack,
    /// The install folder's lock, left by something that cannot be told from a running install
    /// or update; nothing was cleared.
    pub stuck_lock: Option<PathBuf>,
}

/// The install lock of the installation `root`.
fn lock_path(os: Os, root: &Path) -> PathBuf {
    match os {
        Os::Linux | Os::Windows => root.join(FOLDER_LOCK),
        Os::Mac => mac::lock_path(root),
    }
}

/// Clears what an interrupted update left of or beside the installation `root`, whose lock the
/// caller holds. Returns what was put back.
fn sweep_install(os: Os, root: &Path) -> Result<PutBack, String> {
    match os {
        Os::Linux => sweep_folder(root, &LINUX),
        Os::Windows => windows::sweep(root),
        Os::Mac => mac::sweep(root),
    }
}

/// How often, and how long apart, the start looks again for an old program that is still running:
/// after a restart into a new version the old one takes a moment to end.
const LINGER_TRIES: u32 = 20;
const LINGER_PAUSE: std::time::Duration = std::time::Duration::from_millis(500);

/// At start: clears what an interrupted update left in this installation, when Canopy runs from
/// one the installer made and no running install or update holds its lock (the lock of a killed
/// one is taken over). Anything else is left for the next update, which sweeps first.
pub fn sweep_interrupted_update() -> Result<UpdateSweep, String> {
    let Install::Managed { root } = detect() else {
        return Ok(UpdateSweep::default());
    };
    let os = Os::current();
    let swept = sweep_unlocked(os, &root)?;
    if os == Os::Windows {
        for _ in 0..LINGER_TRIES {
            if swept.stuck_lock.is_some() || !windows::lingers(&root) {
                break;
            }
            std::thread::sleep(LINGER_PAUSE);
            sweep_unlocked(os, &root)?;
        }
    }
    drill::note("swept");
    Ok(swept)
}

/// [`sweep_install`] under the installation's lock. A lock a running process holds means an
/// install or an update is running, and nothing is touched; so is one whose holder cannot be
/// told, which is reported.
fn sweep_unlocked(os: Os, root: &Path) -> Result<UpdateSweep, String> {
    let path = lock_path(os, root);
    match Lock::try_at(&path) {
        Ok(_lock) => Ok(UpdateSweep {
            root: root.to_path_buf(),
            put_back: sweep_install(os, root)?,
            stuck_lock: None,
        }),
        Err(LockError::Held(Holder::Unknown)) => Ok(UpdateSweep {
            root: root.to_path_buf(),
            put_back: PutBack::Nothing,
            stuck_lock: Some(path),
        }),
        Err(LockError::Held(Holder::Running)) => Ok(UpdateSweep::default()),
        Err(LockError::Failed(why)) => {
            tracing::debug!(error = %why, "could not take the install lock to sweep");
            Ok(UpdateSweep::default())
        }
    }
}

/// A name no other call in this process, and no other process, has used: the process id and a
/// count keep it unique, and the clock's nanoseconds keep it from matching what an earlier process
/// with the same id left behind.
fn unique_name(prefix: &str) -> String {
    static COUNT: AtomicU64 = AtomicU64::new(0);
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.subsec_nanos());
    let count = COUNT.fetch_add(1, Ordering::Relaxed);
    format!("{prefix}{}-{nanos}-{count}", std::process::id())
}

/// This platform's installer script from `plan`'s release, when it can be trusted: its SHA-256 is
/// the one the signed manifest gives, and it is headed `# canopy-installer`.
fn fetch_installer(plan: &Plan) -> Result<Vec<u8>, String> {
    let name = installer_name();
    let expected = plan
        .installer_sha256
        .as_deref()
        .ok_or_else(|| format!("the signed update manifest gives no checksum for {name}"))?;
    let script = updates::download_bytes(&format!("{}/{name}", plan.release_url), MAX_SCRIPT)
        .map_err(|e| format!("could not download {name}: {e}"))?;
    if updates::sha256_hex(&script) != expected {
        return Err(format!(
            "{name} does not match the checksum in the signed update manifest"
        ));
    }
    if script
        .split(|b| *b == b'\n')
        .nth(1)
        .is_none_or(|l| !l.starts_with(b"# canopy-installer"))
    {
        return Err(format!("{name} is not Canopy's installer"));
    }
    Ok(script)
}

/// The installer script of `plan`'s release ([`fetch_installer`]), when it also passes `sh -n`.
#[expect(
    clippy::disallowed_methods,
    reason = "checks the installer script with `sh -n`"
)]
fn fetch_uninstaller(plan: &Plan, work: &Path) -> Result<PathBuf, String> {
    let script = fetch_installer(plan)?;
    let path = work.join("install.sh");
    fs::write(&path, &script).map_err(|e| io_err("could not write", &path, &e))?;
    let syntax = Command::new("sh")
        .arg("-n")
        .arg(&path)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status();
    if !syntax.is_ok_and(|s| s.success()) {
        return Err("install.sh does not pass a syntax check".to_owned());
    }
    Ok(path)
}

/// Downloads `plan`'s archive into the new folder `work`, checks it against the signed manifest's
/// SHA-256 and unpacks it. Returns the archive's top folder.
fn fetch_archive(
    plan: &Plan,
    work: &Path,
    progress: &mut dyn FnMut(Phase),
) -> Result<PathBuf, String> {
    let archive = work.join(&plan.archive_name);
    let downloaded = updates::download(
        &plan.archive_url,
        &archive,
        MAX_ARCHIVE,
        &mut |done, total| {
            progress(Phase::Downloading { done, total });
        },
    )
    .map_err(|e| format!("could not download {}: {e}", plan.archive_name))?;
    drill::step("downloaded");
    progress(Phase::Verifying);
    if downloaded.sha256 != plan.sha256 {
        return Err(format!(
            "checksum mismatch for {}: the manifest says {}, the download is {}; nothing was installed",
            plan.archive_name, plan.sha256, downloaded.sha256
        ));
    }
    progress(Phase::Unpacking);
    let unpacked = work.join("x");
    fs::create_dir(&unpacked).map_err(|e| io_err("could not create", &unpacked, &e))?;
    unpack(&archive, &unpacked, &plan.top())?;
    drill::step("unpacked");
    Ok(unpacked.join(plan.top()))
}

/// Updates the installation in `root` ([`Install::Managed`]) to `plan`'s build, reporting
/// progress. On any failure the installation is as it was.
pub fn install_in_place(
    root: &Path,
    plan: &Plan,
    progress: &mut dyn FnMut(Phase),
) -> Result<Installed, String> {
    match Os::current() {
        Os::Linux => install_managed(root, plan, progress),
        Os::Windows => windows::install(root, plan, progress),
        Os::Mac => mac::install(root, plan, progress),
    }
}

/// [`install_in_place`] for a Linux install folder.
fn install_managed(
    root: &Path,
    plan: &Plan,
    progress: &mut dyn FnMut(Phase),
) -> Result<Installed, String> {
    let root = fs::canonicalize(root).map_err(|e| io_err("could not find", root, &e))?;
    let receipt_path = root.join(RECEIPT);
    let old_receipt = fs::read_to_string(&receipt_path)
        .map_err(|e| io_err("could not read", &receipt_path, &e))?;
    let _lock = Lock::take(&root)?;
    sweep_folder(&root, &LINUX)?;
    let work = root.join(unique_name(STAGING));
    fs::create_dir(&work).map_err(|e| io_err("could not create", &work, &e))?;
    let _work = Cleanup(work.clone());
    let src = fetch_archive(plan, &work, progress)?;

    let mut notes = Vec::new();
    let uninstaller = match fetch_uninstaller(plan, &work) {
        Ok(path) => path,
        Err(why) => {
            notes.push(format!(
                "uninstall.sh was not refreshed ({why}); the previous one was kept"
            ));
            root.join("uninstall.sh")
        }
    };
    progress(Phase::Installing);
    let new = work.join("new");
    fs::create_dir(&new).map_err(|e| io_err("could not create", &new, &e))?;
    stage(&src, &new, &root, plan.build, &uninstaller, &mut notes)?;
    let previous = swap_folder(&root, &new, &LINUX)?;
    progress(Phase::Finishing);
    if let Err(e) = fs::remove_dir_all(&previous) {
        notes.push(format!("could not remove {}: {e}", previous.display()));
    }
    integrate(&root, plan.build, &parse_receipt(&old_receipt), &mut notes);
    drill::step("finished");
    Ok(Installed {
        exe: Some(root.join(LINUX.program)),
        notes,
    })
}

// ---------------------------------------------------------------------------------------------
// Any other installation: the one-line installer

/// Where the installer puts Canopy by default, and so where the update ran from.
fn installer_target() -> Option<PathBuf> {
    let home = || std::env::var_os("HOME").map(PathBuf::from);
    let over = std::env::var_os("CANOPY_INSTALL_DIR").map(PathBuf::from);
    if cfg!(windows) {
        let root = over.or_else(|| {
            std::env::var_os("LOCALAPPDATA")
                .map(|d| PathBuf::from(d).join("Programs").join("Canopy"))
        })?;
        Some(root.join("canopy.exe"))
    } else if cfg!(target_os = "macos") {
        let app = over.or_else(|| home().map(|h| h.join("Applications/Canopy.app")))?;
        Some(app.join("Contents/MacOS/canopy"))
    } else {
        let root = over.or_else(|| home().map(|h| h.join(".local/opt/canopy")))?;
        Some(root.join("bin/canopy"))
    }
}

/// The last lines of what the installer said, for an error message.
fn tail(output: &[u8]) -> String {
    let text = String::from_utf8_lossy(output);
    let lines: Vec<&str> = text.lines().filter(|l| !l.trim().is_empty()).collect();
    lines[lines.len().saturating_sub(6)..].join("\n")
}

/// Runs the installer script of `plan`'s release, pinned to its build and to the archive checksum
/// of the signed manifest (`--sha256`, so the script reads nothing from the feed to decide what it
/// installs). The script itself must match the signed manifest too ([`fetch_installer`]).
#[expect(clippy::disallowed_methods, reason = "runs the release's installer")]
pub fn install_with_installer(
    plan: &Plan,
    progress: &mut dyn FnMut(Phase),
) -> Result<Installed, String> {
    let windows = cfg!(windows);
    let name = installer_name();
    let build = plan.build;
    progress(Phase::Downloading {
        done: 0,
        total: None,
    });
    let script = fetch_installer(plan)?;
    let dir = std::env::temp_dir().join(unique_name(UPDATE_STAGING_PREFIX));
    {
        let mut builder = fs::DirBuilder::new();
        #[cfg(unix)]
        {
            use std::os::unix::fs::DirBuilderExt;
            builder.mode(0o700);
        }
        builder
            .create(&dir)
            .map_err(|e| io_err("could not create", &dir, &e))?;
    }
    let _dir = Cleanup(dir.clone());
    let path = dir.join(name);
    fs::write(&path, &script).map_err(|e| io_err("could not write", &path, &e))?;
    progress(Phase::Installing);
    let mut command = if windows {
        let mut c = Command::new("powershell.exe");
        c.args([
            "-NoProfile",
            "-NonInteractive",
            "-ExecutionPolicy",
            "Bypass",
            "-File",
        ])
        .arg(&path)
        .arg("-Version")
        .arg(build.to_string())
        .arg("-Sha256")
        .arg(&plan.sha256);
        c
    } else {
        let mut c = Command::new("sh");
        c.arg(&path)
            .arg("--version")
            .arg(build.to_string())
            .arg("--sha256")
            .arg(&plan.sha256);
        c
    };
    let output = command
        .stdin(Stdio::null())
        .output()
        .map_err(|e| format!("could not run the installer: {e}"))?;
    if !output.status.success() {
        let mut said = tail(&output.stderr);
        if said.is_empty() {
            said = tail(&output.stdout);
        }
        return Err(format!("the installer failed: {said}"));
    }
    progress(Phase::Finishing);
    // install.sh warns on standard error, install.ps1 on standard output.
    let notes = [&output.stderr, &output.stdout]
        .into_iter()
        .flat_map(|said| {
            tail(said)
                .lines()
                .filter_map(|line| line.strip_prefix("warning:"))
                .map(|note| note.trim().to_owned())
                .collect::<Vec<_>>()
        })
        .collect();
    Ok(Installed {
        exe: installer_target().filter(|p| p.is_file()),
        notes,
    })
}

// ---------------------------------------------------------------------------------------------
// Restart

/// The program to start once the window has closed and settings are saved.
static RESTART: Mutex<Option<PathBuf>> = Mutex::new(None);

/// Asks for `exe` to be started when Canopy exits.
pub fn request_restart(exe: PathBuf) {
    *RESTART
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner) = Some(exe);
}

/// Starts the program a restart was requested for, with the arguments this run had. Called after
/// the window closed, so the new Canopy reads the settings this one saved.
pub fn run_requested_restart() {
    if let Some((exe, Err(e))) = start_requested_restart() {
        tracing::warn!("could not restart into {}: {e}", exe.display());
    }
}

/// [`run_requested_restart`]'s work: the program asked for and its process, or why it did not
/// start; `None` when no restart was asked for.
#[expect(clippy::disallowed_methods, reason = "starts the new Canopy")]
fn start_requested_restart() -> Option<(PathBuf, io::Result<std::process::Child>)> {
    let exe = RESTART
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .take()?;
    let args: Vec<_> = std::env::args_os().skip(1).collect();
    let child = Command::new(&exe).args(args).spawn();
    Some((exe, child))
}

/// Names of `dir`'s entries, for tests and diagnostics.
#[cfg(test)]
fn names(dir: &Path) -> std::collections::BTreeSet<String> {
    fs::read_dir(dir)
        .map(|rd| {
            rd.filter_map(Result::ok)
                .map(|e| e.file_name().to_string_lossy().into_owned())
                .collect()
        })
        .unwrap_or_default()
}

#[cfg(test)]
mod tests;
