//! The in-app update on macOS: `Canopy.app` is swapped whole, the way `install_darwin` in
//! `packaging/install.sh` does it.
//!
//! The new bundle is unpacked into a hidden folder beside the installed one, which the installer
//! has no receipt for: a bundle is Canopy's by its `CFBundleIdentifier`, and the installer's by its
//! place. Then two renames: the old bundle into that folder, the new one into its place. The
//! folder is deleted only while a bundle stands in place, since between the two it holds the only
//! one. The `~/.local/bin/canopy` link points into the bundle and stays as it is.
//!
//! The files here are written by Canopy, which macOS does not quarantine (it does that for
//! programs that ask for it in their `Info.plist`), so there is no attribute to remove.

use std::ffi::OsStr;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};

use super::guard::Guard;
use super::lock::{self, Lock};
use super::{
    APP_ID, Installed, Phase, Plan, PutBack, drill, exists, fetch_archive, installer_target,
    io_err, is_symlink, move_entry, sync_tree, unique_name,
};

/// The program inside a bundle.
const PROGRAM: [&str; 3] = ["Contents", "MacOS", "canopy"];
/// The lock of every bundle in a folder, as the installer names it.
const LOCK: &str = ".Canopy-install.lock";
/// The start of the name of the folder an update works in, beside the bundle.
const WORK: &str = ".Canopy-update.";
/// The file in it that names the bundle it is for.
const BUNDLE_RECORD: &str = "bundle";
/// The old bundle, in it, while the new one takes its place.
const PREVIOUS: &str = "previous.app";

fn program_of(bundle: &Path) -> PathBuf {
    bundle.join(PROGRAM.iter().collect::<PathBuf>())
}

/// The bundle identifier in `bundle`'s `Info.plist`.
fn bundle_id(bundle: &Path) -> Option<String> {
    let plist = fs::read_to_string(bundle.join("Contents").join("Info.plist")).ok()?;
    let (_, after) = plist.split_once("<key>CFBundleIdentifier</key>")?;
    let (value, _) = after
        .trim_start()
        .strip_prefix("<string>")?
        .split_once("</string>")?;
    Some(value.to_owned())
}

/// The bundle of the program `exe`, when it is Canopy's and the installer put it there.
pub(super) fn installed_bundle(exe: &Path) -> Option<PathBuf> {
    let link = std::env::var_os("HOME").map(|home| PathBuf::from(home).join(".local/bin/canopy"));
    let known: Vec<_> = installer_target().into_iter().chain(link).collect();
    bundle_at(exe, &known)
}

/// [`installed_bundle`], where `known` are the paths the installer gives the program: its place in
/// the bundle, and the command link. A bundle moved elsewhere is behind neither.
fn bundle_at(exe: &Path, known: &[PathBuf]) -> Option<PathBuf> {
    let bundle = exe.ancestors().nth(PROGRAM.len())?;
    let ours = program_of(bundle) == exe
        && bundle.extension() == Some(OsStr::new("app"))
        && bundle_id(bundle).as_deref() == Some(APP_ID)
        && known
            .iter()
            .any(|path| fs::canonicalize(path).is_ok_and(|path| path == exe));
    ours.then(|| bundle.to_path_buf())
}

fn parent_of(bundle: &Path) -> &Path {
    bundle.parent().unwrap_or(bundle)
}

pub(super) fn lock_path(bundle: &Path) -> PathBuf {
    parent_of(bundle).join(LOCK)
}

/// Clears the folders interrupted updates of `bundle` left beside it, and puts the old bundle back
/// when none stands in its place. The caller holds the lock.
pub(super) fn sweep(bundle: &Path) -> Result<PutBack, String> {
    let parent = parent_of(bundle);
    let mut restored = PutBack::Nothing;
    for entry in fs::read_dir(parent).map_err(|e| io_err("could not read", parent, &e))? {
        let entry = entry.map_err(|e| io_err("could not read", parent, &e))?;
        let path = entry.path();
        if lock::is_dead_leftover(&path, &lock_path(bundle)) {
            let _ = fs::remove_dir_all(&path);
            continue;
        }
        let work = entry.file_name().to_string_lossy().starts_with(WORK)
            && entry.file_type().is_ok_and(|kind| kind.is_dir());
        if !work {
            continue;
        }
        let Ok(name) = fs::read_to_string(path.join(BUNDLE_RECORD)) else {
            // Killed before it got that far; anything in it is not known to be Canopy's.
            let _ = fs::remove_dir(&path);
            continue;
        };
        if bundle.file_name() != Some(OsStr::new(&name)) {
            continue;
        }
        let previous = path.join(PREVIOUS);
        if !exists(bundle) && exists(&previous) {
            put_back(bundle, &previous).map_err(|e| lost(bundle, &previous, &e))?;
            restored = PutBack::Program;
        }
        if exists(bundle) {
            fs::remove_dir_all(&path).map_err(|e| io_err("could not remove", &path, &e))?;
        }
    }
    Ok(restored)
}

fn put_back(bundle: &Path, previous: &Path) -> io::Result<()> {
    if exists(bundle) {
        return Err(io::ErrorKind::AlreadyExists.into());
    }
    fs::rename(previous, bundle)
}

/// What to tell the user when the old bundle could not be put back.
fn lost(bundle: &Path, previous: &Path, why: &io::Error) -> String {
    format!(
        "the previous version could not be put back ({why}): it is at {}; move it to {}, or run the installer again",
        previous.display(),
        bundle.display()
    )
}

/// Puts `new` in the place of `bundle`, which goes to `previous`. When a move fails the old bundle
/// is back in its place. `mv` moves one bundle (a rename).
fn swap(
    bundle: &Path,
    new: &Path,
    previous: &Path,
    mv: &mut dyn FnMut(&Path, &Path) -> io::Result<()>,
) -> Result<(), String> {
    mv(bundle, previous).map_err(|e| {
        format!(
            "could not move {} aside: {e}; nothing was changed",
            bundle.display()
        )
    })?;
    let Err(e) = mv(new, bundle) else {
        return Ok(());
    };
    let why = format!(
        "could not move the new version to {}: {e}",
        bundle.display()
    );
    match put_back(bundle, previous) {
        Ok(()) => Err(format!("{why}; the previous version was kept")),
        Err(e) => Err(format!("{why}, and {}", lost(bundle, previous, &e))),
    }
}

/// Updates the app `bundle` to `plan`'s build. On any failure it is as it was.
pub(super) fn install(
    bundle: &Path,
    plan: &Plan,
    progress: &mut dyn FnMut(Phase),
) -> Result<Installed, String> {
    if is_symlink(bundle) || bundle_id(bundle).as_deref() != Some(APP_ID) {
        return Err(format!("{} is not Canopy's app any more", bundle.display()));
    }
    let _lock = Lock::at(&lock_path(bundle))?;
    sweep(bundle)?;
    let work = parent_of(bundle).join(unique_name(WORK));
    fs::create_dir(&work).map_err(|e| io_err("could not create", &work, &e))?;
    let result = install_from(&work, bundle, plan, progress);
    let mut notes = Vec::new();
    // Without a bundle in place, this folder holds the only one.
    if exists(bundle)
        && let Err(e) = fs::remove_dir_all(&work)
    {
        notes.push(format!("could not remove {}: {e}", work.display()));
    }
    result?;
    drill::step("finished");
    Ok(Installed {
        exe: Some(program_of(bundle)),
        notes,
    })
}

/// [`install`]'s work inside the folder `work`.
fn install_from(
    work: &Path,
    bundle: &Path,
    plan: &Plan,
    progress: &mut dyn FnMut(Phase),
) -> Result<(), String> {
    let record = work.join(BUNDLE_RECORD);
    let name = bundle.file_name().unwrap_or_default().to_string_lossy();
    fs::write(&record, name.as_bytes()).map_err(|e| io_err("could not write", &record, &e))?;
    let new = fetch_archive(plan, work, progress)?.join("Canopy.app");
    if !program_of(&new).is_file() {
        return Err("the archive has no Canopy.app".to_owned());
    }
    if bundle_id(&new).as_deref() != Some(APP_ID) {
        return Err("the archive holds an app with the wrong bundle id".to_owned());
    }
    progress(Phase::Installing);
    sync_tree(&new)?;
    let program = program_of(bundle);
    let guard = Guard::start(&program);
    let swapped = swap(bundle, &new, &work.join(PREVIOUS), &mut move_entry);
    if let Some(guard) = guard {
        guard.dismiss(program.is_file());
    }
    swapped?;
    drill::step("swapped");
    progress(Phase::Finishing);
    Ok(())
}

#[cfg(test)]
mod tests;
