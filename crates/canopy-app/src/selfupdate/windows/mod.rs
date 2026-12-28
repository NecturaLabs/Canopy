//! The in-app update on Windows: the installer's own entries in its folder are swapped, the way
//! `Invoke-Install` in `packaging/install.ps1` does it.
//!
//! Windows neither deletes nor overwrites the file of a running program, but it renames it. So the
//! running `canopy.exe` moves aside with the other old files, and its folder is removed by a
//! later start, once nothing runs from it. The receipt is never moved: it says whose folder this
//! is, and follows `VERSION` when the swap is done, together with the version in Apps & features.
//! The Start Menu shortcut, the `PATH` entry and the uninstall command name paths that stay.

use std::fs;
use std::path::{Path, PathBuf};

use super::{
    Cleanup, FOLDER_LOCK, Installed, Layout, Lock, Phase, Plan, PutBack, RECEIPT, STAGING, drill,
    fetch_archive, fetch_installer, io_err, patiently, recorded_root, remove_finished, swap_folder,
    sweep_folder, unique_name,
};

const PROGRAM: &str = "canopy.exe";
const UNINSTALLER: &str = "uninstall.ps1";
const VERSION: &str = "VERSION";

/// `$InstalledEntries` of the installer, but for the receipt.
const LAYOUT: Layout = Layout {
    entries: &[
        PROGRAM,
        "README.md",
        "LICENSE",
        "legal",
        VERSION,
        UNINSTALLER,
    ],
    last: PROGRAM,
    program: PROGRAM,
    // The installer clears every `.previous.*`; this one tells Canopy's apart from its own.
    previous: ".previous.canopy-",
    lingers: true,
};

/// The install folder of the program `exe` (`<root>\canopy.exe`), as its receipt names it.
pub(super) fn folder_of(exe: &Path) -> Option<PathBuf> {
    exe.file_name()
        .filter(|name| name.eq_ignore_ascii_case(PROGRAM))?;
    recorded_root(exe.parent()?)
}

/// Whether the files of a finished update's old version are still in `root`.
pub(super) fn lingers(root: &Path) -> bool {
    fs::read_dir(root).is_ok_and(|entries| {
        entries.flatten().any(|entry| {
            entry
                .file_name()
                .to_string_lossy()
                .starts_with(LAYOUT.previous)
        })
    })
}

/// [`sweep_folder`] for a Windows folder, and what a killed update had left to do.
pub(super) fn sweep(root: &Path) -> Result<PutBack, String> {
    let restored = sweep_folder(root, &LAYOUT)?;
    for note in settle(root) {
        tracing::warn!("{note}");
    }
    Ok(restored)
}

/// Refuses a link at or under `path`: the installer's entries are plain files and folders, and a
/// junction put there is somebody else's.
fn refuse_links(path: &Path) -> Result<(), String> {
    let Ok(meta) = path.symlink_metadata() else {
        return Ok(());
    };
    if meta.is_symlink() {
        return Err(format!(
            "{} is a link, not Canopy's own file",
            path.display()
        ));
    }
    if meta.is_dir() {
        for entry in fs::read_dir(path).map_err(|e| io_err("could not read", path, &e))? {
            let entry = entry.map_err(|e| io_err("could not read", path, &e))?;
            refuse_links(&entry.path())?;
        }
    }
    Ok(())
}

/// Builds the new content in `new` from the unpacked archive `src`, moving its files.
fn stage(src: &Path, new: &Path, build: u64) -> Result<(), String> {
    if !src.join(PROGRAM).is_file() {
        return Err(format!("the archive has no {PROGRAM}"));
    }
    for name in [PROGRAM, "README.md", "LICENSE", "legal"] {
        let (from, to) = (src.join(name), new.join(name));
        if super::exists(&from) {
            patiently(|| fs::rename(&from, &to))
                .map_err(|e| io_err("could not move", &from, &e))?;
        }
    }
    let version = new.join(VERSION);
    fs::write(&version, format!("{build}\r\n")).map_err(|e| io_err("could not write", &version, &e))
}

/// Puts the release's installer in `new` as `uninstall.ps1`, or the one `root` has when the
/// release's cannot be had.
fn stage_uninstaller(plan: &Plan, root: &Path, new: &Path, notes: &mut Vec<String>) {
    let to = new.join(UNINSTALLER);
    let why = match fetch_installer(plan) {
        Ok(script) => match fs::write(&to, script) {
            Ok(()) => return,
            Err(e) => e.to_string(),
        },
        Err(why) => why,
    };
    let kept = fs::copy(root.join(UNINSTALLER), &to).is_ok();
    notes.push(if kept {
        format!("{UNINSTALLER} was not refreshed ({why}); the previous one was kept")
    } else {
        let _ = fs::remove_file(&to);
        format!("{UNINSTALLER} could not be saved ({why}); run the installer again to get it")
    });
}

/// Updates the install folder `root` to `plan`'s build. On any failure it is as it was.
pub(super) fn install(
    root: &Path,
    plan: &Plan,
    progress: &mut dyn FnMut(Phase),
) -> Result<Installed, String> {
    if recorded_root(root).is_none() {
        return Err(format!(
            "{} has no receipt of Canopy's installer any more",
            root.display()
        ));
    }
    let _lock = Lock::at(&root.join(FOLDER_LOCK))?;
    sweep(root)?;
    for name in LAYOUT.entries {
        refuse_links(&root.join(name))?;
    }
    let work = root.join(unique_name(STAGING));
    fs::create_dir(&work).map_err(|e| io_err("could not create", &work, &e))?;
    let _work = Cleanup(work.clone());
    let src = fetch_archive(plan, &work, progress)?;

    let mut notes = Vec::new();
    progress(Phase::Installing);
    let new = work.join("new");
    fs::create_dir(&new).map_err(|e| io_err("could not create", &new, &e))?;
    stage(&src, &new, plan.build)?;
    stage_uninstaller(plan, root, &new, &mut notes);
    let previous = swap_folder(root, &new, &LAYOUT)?;
    progress(Phase::Finishing);
    notes.extend(settle(root));
    drill::step("settled");
    remove_finished(&[previous]);
    drill::step("finished");
    Ok(Installed {
        exe: Some(root.join(PROGRAM)),
        notes,
    })
}

// ---------------------------------------------------------------------------------------------
// The receipt and Apps & features

/// Brings the receipt and the Apps & features entry in line with the `VERSION` in `root`, when the
/// receipt names another: after a swap, and at the start after a kill right behind one. Returns
/// what did not work.
fn settle(root: &Path) -> Vec<String> {
    let mut notes = Vec::new();
    let receipt = root.join(RECEIPT);
    let (Ok(text), Ok(version)) = (
        fs::read_to_string(&receipt),
        fs::read_to_string(root.join(VERSION)),
    ) else {
        return notes;
    };
    let version = version.trim();
    if canopy_core::update::parse_build(version).is_none()
        || receipt_value(&text, "version") == Some(version)
    {
        return notes;
    }
    // The receipt last: once it names the version, nothing is left to do.
    if receipt_value(&text, "uninstall_key").is_some()
        && let Err(why) = register(APPS_ENTRY, root, version)
    {
        notes.push(format!(
            "Apps & features still shows the old version ({why})"
        ));
    }
    if let Err(e) = write_receipt(root, &with_version(&text, version)) {
        notes.push(format!("could not update {}: {e}", receipt.display()));
    }
    notes
}

fn receipt_value<'a>(text: &'a str, key: &str) -> Option<&'a str> {
    text.lines()
        .find_map(|line| line.strip_prefix(key)?.strip_prefix('='))
}

/// The receipt `text` with `version` in it, and otherwise byte for byte as the installer wrote it:
/// Windows PowerShell reads a path outside ASCII right only with the mark at the file's start.
fn with_version(text: &str, version: &str) -> String {
    let mut out = String::new();
    let mut found = false;
    for line in text.split_inclusive('\n') {
        if line.starts_with("version=") {
            let end = line.trim_start_matches(|c| c != '\r' && c != '\n');
            out.push_str("version=");
            out.push_str(version);
            out.push_str(end);
            found = true;
        } else {
            out.push_str(line);
        }
    }
    if !found {
        if !out.is_empty() && !out.ends_with('\n') {
            out.push_str("\r\n");
        }
        out.push_str("version=");
        out.push_str(version);
        out.push_str("\r\n");
    }
    out
}

/// Replaces the receipt through a file whose name both the sweep and the installer clear.
fn write_receipt(root: &Path, text: &str) -> std::io::Result<()> {
    use std::io::Write as _;
    let staged = root.join(unique_name(STAGING));
    let written = fs::File::create_new(&staged)
        .and_then(|mut file| {
            file.write_all(text.as_bytes())?;
            file.sync_all()
        })
        .and_then(|()| patiently(|| fs::rename(&staged, root.join(RECEIPT))));
    if written.is_err() {
        let _ = fs::remove_file(&staged);
    }
    written
}

/// The installer's entry in Apps & features.
const APPS_ENTRY: &str =
    r"HKCU\Software\Microsoft\Windows\CurrentVersion\Uninstall\io.necturalabs.Canopy";

/// Writes `version`, today and the size of the installed files into the registry key `entry`,
/// when that is the entry of the copy in `root`.
#[cfg(windows)]
#[expect(
    clippy::disallowed_methods,
    reason = "updates Canopy's Apps & features entry with reg.exe, never git"
)]
fn register(entry: &str, root: &Path, version: &str) -> Result<(), String> {
    use crate::platform::{QUERY_TIMEOUT, output_within, registry_tool};
    use std::ffi::OsStr;
    use std::process::Command;
    /// The size there is in kilobytes.
    const KILOBYTE: u64 = 1024;

    let tool = registry_tool().ok_or("reg.exe was not found")?;
    let run = |args: &[&OsStr]| {
        let mut command = Command::new(&tool);
        command.args(args);
        output_within(command, QUERY_TIMEOUT)
    };
    // Exits with an error unless a value of the key is exactly `root` (its InstallLocation).
    let ours: [&OsStr; 6] = [
        "query".as_ref(),
        entry.as_ref(),
        "/f".as_ref(),
        root.as_os_str(),
        "/d".as_ref(),
        "/e".as_ref(),
    ];
    if run(&ours).is_none() {
        tracing::info!("the Apps & features entry is not this copy's; left it alone");
        return Ok(());
    }
    let size: u64 = LAYOUT
        .entries
        .iter()
        .map(|name| size_of(&root.join(name)))
        .sum();
    let size = (size / KILOBYTE).to_string();
    let today = jiff::Timestamp::now()
        .to_zoned_datetime(jiff::tz::TimeZone::system())
        .strftime("%Y%m%d")
        .to_string();
    for (name, kind, value) in [
        ("DisplayVersion", "REG_SZ", version),
        ("InstallDate", "REG_SZ", &today),
        ("EstimatedSize", "REG_DWORD", &size),
    ] {
        let add = ["add", entry, "/v", name, "/t", kind, "/d", value, "/f"].map(OsStr::new);
        run(&add).ok_or_else(|| format!("reg.exe could not write {name}"))?;
    }
    Ok(())
}

/// The registry is Windows' own.
#[cfg(not(windows))]
#[expect(
    clippy::unnecessary_wraps,
    reason = "the same signature as on Windows, where writing can fail"
)]
fn register(_entry: &str, _root: &Path, _version: &str) -> Result<(), String> {
    Ok(())
}

/// The size of the file or folder `path`.
#[cfg(windows)]
fn size_of(path: &Path) -> u64 {
    let Ok(meta) = path.symlink_metadata() else {
        return 0;
    };
    if !meta.is_dir() {
        return meta.len();
    }
    fs::read_dir(path).map_or(0, |entries| {
        entries.flatten().map(|entry| size_of(&entry.path())).sum()
    })
}

#[cfg(test)]
mod tests;
