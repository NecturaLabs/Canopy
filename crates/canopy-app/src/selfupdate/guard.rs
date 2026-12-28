//! The guard of a swap: a second Canopy that puts the old version back when the first is killed.
//!
//! An installed copy starts at every moment of a swap but one: between the rename that moves the
//! old program aside and the one that moves the new one in. A Canopy killed there leaves nothing
//! that could start and clean up. So the installed program is started once more before the swap,
//! with [`FLAG`], and waits, without a window. When the swap is over it is told so and ends. When its
//! input closes without that word, the updating Canopy is dead: the guard takes over the lock,
//! puts the old version back as a start would, and ends.
//!
//! It is given no path: it only ever looks after the installation it was started from.

use std::io::{self, Read, Write};
use std::path::Path;
use std::process::{Child, Command, Stdio};
use std::time::Duration;

use super::lock::{Holder, Lock, LockError};
use super::{Install, detect, lock_path, sweep_install};
use crate::storage::Os;

/// The only argument of a guard's command line.
const FLAG: &str = "--guard-update";
/// What a guard that is ready says, and what it is told when the swap is over.
const READY: &[u8] = b"ready\n";
const OVER: &[u8] = b"over\n";

/// How long a guard waits for a dead Canopy's lock: the system closes the input it watches and
/// releases that lock in an order of its own.
const LOCK_TRIES: u32 = 100;
const LOCK_PAUSE: Duration = Duration::from_millis(100);

/// A running guard, seen from the Canopy that updates.
pub(super) struct Guard(Child);

impl Guard {
    /// Starts `program` as the guard and waits until it is ready. `None`, with the reason in the
    /// log, when it does not get there; the update goes on without it.
    #[expect(
        clippy::disallowed_methods,
        reason = "starts the installed Canopy itself, never git"
    )]
    pub(super) fn start(program: &Path) -> Option<Self> {
        let mut command = Command::new(program);
        command
            .arg(FLAG)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null());
        // Out of reach of what ends the updating Canopy: Ctrl+C in its terminal.
        #[cfg(unix)]
        {
            use std::os::unix::process::CommandExt;
            command.process_group(0);
        }
        #[cfg(windows)]
        {
            use std::os::windows::process::CommandExt;
            const CREATE_NO_WINDOW: u32 = 0x0800_0000;
            command.creation_flags(CREATE_NO_WINDOW);
        }
        let mut child = match command.spawn() {
            Ok(child) => child,
            Err(e) => {
                tracing::warn!(error = %e, "no guard for the update");
                return None;
            }
        };
        let mut said = [0u8; READY.len()];
        let ready = child
            .stdout
            .take()
            .is_some_and(|mut out| out.read_exact(&mut said).is_ok() && said == READY);
        if ready {
            return Some(Self(child));
        }
        tracing::warn!("no guard for the update: it did not get ready");
        let _ = child.kill();
        let _ = child.wait();
        None
    }

    /// Ends the guard after the swap. When the installation has no program (`whole` is false: a
    /// roll-back failed), it is left to try once more as soon as the lock is free.
    pub(super) fn dismiss(mut self, whole: bool) {
        let input = self.0.stdin.take();
        if whole {
            if let Some(mut input) = input {
                let _ = input.write_all(OVER);
            }
            let _ = self.0.wait();
        }
    }
}

/// Whether this process was started as a guard.
pub fn asked() -> bool {
    let mut args = std::env::args_os().skip(1);
    args.next().is_some_and(|arg| arg == FLAG) && args.next().is_none()
}

/// The guard's work, and its exit code.
pub fn run() -> i32 {
    i32::from(watch().is_err())
}

fn watch() -> Result<(), String> {
    let Install::Managed { root } = detect() else {
        return Err("not an installed copy".to_owned());
    };
    let mut out = io::stdout();
    out.write_all(READY)
        .and_then(|()| out.flush())
        .map_err(|e| e.to_string())?;
    let mut told = Vec::new();
    let _ = io::stdin().take(OVER.len() as u64).read_to_end(&mut told);
    if told == OVER {
        return Ok(());
    }
    put_back_when_free(Os::current(), &root)
}

/// Sweeps the installation `root` as soon as the dead updater's lock can be taken over.
pub(super) fn put_back_when_free(os: Os, root: &Path) -> Result<(), String> {
    let lock = lock_path(os, root);
    for _ in 0..LOCK_TRIES {
        match Lock::try_at(&lock) {
            Ok(_lock) => return sweep_install(os, root).map(|_| ()),
            Err(LockError::Held(Holder::Running)) => std::thread::sleep(LOCK_PAUSE),
            Err(LockError::Held(Holder::Unknown)) => return Err("the lock is unclear".to_owned()),
            Err(LockError::Failed(why)) => return Err(why),
        }
    }
    Err("the lock stays taken".to_owned())
}
