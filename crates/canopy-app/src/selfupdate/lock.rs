//! The install lock, shared with the installers: a folder made with `mkdir`, holding the process id
//! of whoever made it (`pid`).
//!
//! A process that is killed never removes its lock. Its process id says so only where one can be
//! looked up (Linux's `/proc`), so Canopy also keeps a file in the folder (`held`) locked through
//! the system for as long as it holds the lock. The system releases that lock with the process,
//! however it ended, on every platform: a `held` that can be locked is a dead Canopy's. The
//! installers' own locks have no such file and are judged by their process id.

use std::fs;
use std::io;
use std::path::{Path, PathBuf};

use super::{io_err, unique_name};

/// The file in the lock folder that names the process holding it, as the installer writes it.
const LOCK_OWNER: &str = "pid";

/// The file in the lock folder that its holder keeps locked.
const HELD: &str = "held";

/// What the name of a lock folder gets while a dead holder's lock is moved out of the way.
const DEAD: &str = "-dead.";

/// Whether the holder of the lock folder `lock` is certainly gone; `None` when that cannot be told.
fn holder_is_gone(lock: &Path) -> Option<bool> {
    if let Ok(held) = fs::OpenOptions::new().write(true).open(lock.join(HELD)) {
        match held.try_lock() {
            Ok(()) => return Some(true),
            Err(fs::TryLockError::WouldBlock) => return Some(false),
            // A file system without locks: the process id is what there is.
            Err(fs::TryLockError::Error(_)) => {}
        }
    }
    lock_owner(lock)
        .filter(|pid| *pid != 0)
        .and_then(canopy_core::leftovers::process_is_gone)
}

/// The process id a lock folder names, if it names one.
fn lock_owner(lock: &Path) -> Option<u32> {
    fs::read_to_string(lock.join(LOCK_OWNER))
        .ok()?
        .trim()
        .parse()
        .ok()
}

/// Whether `path` is a lock folder a killed takeover of `lock` moved aside, and nothing needs it.
pub(super) fn is_dead_leftover(path: &Path, lock: &Path) -> bool {
    let name = |p: &Path| p.file_name().map(|n| n.to_string_lossy().into_owned());
    let (Some(name), Some(lock)) = (name(path), name(lock)) else {
        return false;
    };
    name.starts_with(&format!("{lock}{DEAD}")) && holder_is_gone(path) == Some(true)
}

/// Who holds a lock that could not be taken.
#[derive(Debug, PartialEq, Eq)]
pub(super) enum Holder {
    /// A process that is running, or that is this one.
    Running,
    /// A lock whose owner cannot be told: no process id in it (an older version made it), or a
    /// system where a process id cannot be looked up. It may be an update that was killed.
    Unknown,
}

/// Why [`Lock::try_at`] gave no lock.
#[derive(Debug, PartialEq, Eq)]
pub(super) enum LockError {
    Held(Holder),
    Failed(String),
}

/// An install lock this process holds, released when dropped.
pub(super) struct Lock {
    path: PathBuf,
    /// [`HELD`], locked; `None` where the file system has no locks.
    held: Option<fs::File>,
}

impl Lock {
    /// The lock of install folder `root`.
    pub(super) fn take(root: &Path) -> Result<Self, String> {
        Self::at(&root.join(super::FOLDER_LOCK))
    }

    /// The lock folder `path`, or what to tell the user.
    pub(super) fn at(path: &Path) -> Result<Self, String> {
        Self::try_at(path).map_err(|e| match e {
            LockError::Held(Holder::Running) => format!(
                "another Canopy install or update is running (remove {} if it is not)",
                path.display()
            ),
            LockError::Held(Holder::Unknown) => format!(
                "another Canopy install or update is running, or was killed and cannot be told apart (remove {} if none is running)",
                path.display()
            ),
            LockError::Failed(why) => why,
        })
    }

    pub(super) fn try_at(path: &Path) -> Result<Self, LockError> {
        match fs::create_dir(path) {
            Ok(()) => {}
            Err(e) if e.kind() == io::ErrorKind::AlreadyExists => Self::take_over(path)?,
            Err(e) => return Err(LockError::Failed(io_err("could not create", path, &e))),
        }
        // From here `Drop` releases the lock, also when the records cannot be written.
        let mut lock = Self {
            path: path.to_path_buf(),
            held: None,
        };
        lock.hold();
        let owner = lock.path.join(LOCK_OWNER);
        fs::write(&owner, format!("{}\n", std::process::id()))
            .map_err(|e| LockError::Failed(io_err("could not write", &owner, &e)))?;
        Ok(lock)
    }

    /// Makes [`HELD`] and locks it. Without it the lock is what the installers' own is.
    fn hold(&mut self) {
        let path = self.path.join(HELD);
        let locked = fs::File::create_new(&path).and_then(|file| {
            file.try_lock()?;
            Ok(file)
        });
        match locked {
            Ok(file) => self.held = Some(file),
            Err(e) => {
                tracing::debug!(error = %e, "the install lock has no file lock");
                let _ = fs::remove_file(&path);
            }
        }
    }

    /// Makes room for a new lock at `path` when its holder is certainly gone. The folder is moved
    /// aside first, which only one of several processes finding the same dead lock can do, and
    /// goes back if it turns out not to be the dead holder's.
    fn take_over(path: &Path) -> Result<(), LockError> {
        let owner = lock_owner(path);
        match holder_is_gone(path) {
            Some(true) => {}
            Some(false) => return Err(LockError::Held(Holder::Running)),
            None => return Err(LockError::Held(Holder::Unknown)),
        }
        let name = path.file_name().unwrap_or_default().to_string_lossy();
        let aside = path.with_file_name(unique_name(&format!("{name}{DEAD}")));
        if fs::rename(path, &aside).is_err() {
            return Err(LockError::Held(Holder::Running));
        }
        if lock_owner(&aside) != owner || holder_is_gone(&aside) != Some(true) {
            let _ = fs::rename(&aside, path);
            return Err(LockError::Held(Holder::Running));
        }
        let _ = fs::remove_dir_all(&aside);
        fs::create_dir(path).map_err(|e| {
            if e.kind() == io::ErrorKind::AlreadyExists {
                LockError::Held(Holder::Running)
            } else {
                LockError::Failed(io_err("could not create", path, &e))
            }
        })
    }
}

impl Drop for Lock {
    fn drop(&mut self) {
        // The locked file loses its name while it is still locked: released first, it would look
        // like a dead holder's to whoever comes next, whose new lock this would then remove.
        let _ = fs::remove_file(self.path.join(HELD));
        drop(self.held.take());
        let _ = fs::remove_file(self.path.join(LOCK_OWNER));
        let _ = fs::remove_dir(&self.path);
    }
}
