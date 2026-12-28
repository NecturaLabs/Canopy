//! The end-to-end test's hands (`packaging/test-update.py`): it presses Update and Restart, and
//! stops an update at a given step for the test to kill it there.
//!
//! Only a build whose downloads come from this computer (`CANOPY_UPDATE_DOWNLOADS` on a loopback
//! address at compile time) has any of this. In every other build [`ON`] is false and each function
//! returns at once, whatever the environment says.

use std::io::Write;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};

use crate::action::Action;
use crate::updater::{InstallState, UPDATE_DOWNLOADS, UpdateState, Updater};

/// The folder the test reads what happened from (`log`); without it there is no drill.
const DIR: &str = "CANOPY_DRILL_DIR";
/// The number of the step to stop at.
const STOP: &str = "CANOPY_DRILL_STOP";

const ON: bool = starts_with(UPDATE_DOWNLOADS.as_bytes(), b"http://127.0.0.1:");

const fn starts_with(text: &[u8], start: &[u8]) -> bool {
    if text.len() < start.len() {
        return false;
    }
    let mut i = 0;
    while i < start.len() {
        if text[i] != start[i] {
            return false;
        }
        i += 1;
    }
    true
}

fn dir() -> Option<PathBuf> {
    ON.then(|| std::env::var_os(DIR).map(PathBuf::from))?
}

/// Adds a line to the drill's log. Does nothing outside a drill.
pub(super) fn note(line: &str) {
    let Some(dir) = dir() else { return };
    let written = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(dir.join("log"))
        .and_then(|mut log| log.write_all(format!("{line}\n").as_bytes()));
    if let Err(e) = written {
        tracing::warn!(error = %e, "could not write the drill's log");
    }
}

/// One step of an update. The drill counts them, and holds the update here when this is the one
/// to stop at.
pub(super) fn step(name: &str) {
    static COUNT: AtomicU32 = AtomicU32::new(0);
    if dir().is_none() {
        return;
    }
    let number = COUNT.fetch_add(1, Ordering::Relaxed) + 1;
    note(&format!("step {number} {name}"));
    if std::env::var(STOP).is_ok_and(|stop| stop == number.to_string()) {
        note(&format!("stopped {number}"));
        hold();
    }
}

/// Waits to be killed.
fn hold() -> ! {
    loop {
        std::thread::park();
    }
}

/// Notes that this build started.
pub fn started() {
    note(&format!(
        "started {} {}",
        crate::build_info::NUMBER,
        std::process::id()
    ));
}

/// What the drill presses now: Update once a build is offered, Restart now once it is installed.
pub fn press(updater: &Updater) -> Option<Action> {
    static RESTARTED: AtomicBool = AtomicBool::new(false);
    static FAILED: AtomicBool = AtomicBool::new(false);
    dir()?;
    match (&updater.install, &updater.state) {
        (InstallState::Idle, UpdateState::Available(available)) => {
            Some(Action::InstallUpdate(available.clone()))
        }
        (InstallState::Done { installed, .. }, _) => {
            if RESTARTED.swap(true, Ordering::Relaxed) {
                return None;
            }
            note(&format!("installed {:?}", installed.notes));
            installed.exe.clone().map(Action::RestartInto)
        }
        (InstallState::Failed { error, .. }, _) => {
            if !FAILED.swap(true, Ordering::Relaxed) {
                note(&format!("failed {error}"));
            }
            None
        }
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_a_build_that_downloads_from_this_computer_has_the_drill() {
        const { assert!(!ON, "these tests are built with the real address") };
        assert_eq!(dir(), None);
        let on = |url: &str| starts_with(url.as_bytes(), b"http://127.0.0.1:");
        assert!(on("http://127.0.0.1:8765/releases/download"));
        for url in [
            canopy_hosting::updates::RELEASE_DOWNLOADS,
            "http://127.0.0.1.example.com/",
            "https://127.0.0.1:1/",
            "http://127",
        ] {
            assert!(!on(url), "{url}");
        }
    }
}
