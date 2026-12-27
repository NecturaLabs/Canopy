//! The system's light or dark mode, for Settings → Appearance → Match system.
//!
//! macOS and Windows announce a change through the window toolkit (`egui::Context::system_theme`),
//! which the app passes to [`report`]. Linux announces nothing there, so while Match system is on
//! a `gdbus monitor` listens for the desktop portal's change notices ([`follow`], [`stop`]).
//!
//! The system is also asked ([`crate::platform::prefers_dark`]) when Match system is switched on
//! and each time the window gets the focus back, for desktops without `gdbus` or the portal.

use std::sync::atomic::{AtomicBool, AtomicU8, Ordering};

/// What the system said: [`UNKNOWN`], [`LIGHT`] or [`DARK`].
static ANSWER: AtomicU8 = AtomicU8::new(UNKNOWN);
const UNKNOWN: u8 = 0;
const LIGHT: u8 = 1;
const DARK: u8 = 2;

static QUERYING: AtomicBool = AtomicBool::new(false);

/// Whether the system is dark. `None` until it has said.
pub fn dark() -> Option<bool> {
    match ANSWER.load(Ordering::Relaxed) {
        LIGHT => Some(false),
        DARK => Some(true),
        _ => None,
    }
}

/// Takes the system's answer; returns whether it changed.
pub fn report(dark: bool) -> bool {
    let answer = if dark { DARK } else { LIGHT };
    ANSWER.swap(answer, Ordering::Relaxed) != answer
}

/// Listens for the system's changes (Linux) and asks it for its mode now, on a background thread
/// since both run helper programs. Repaints when the answer changed, so the app re-applies the
/// theme. Calling it again restarts a listener that has ended.
pub fn follow(ctx: &egui::Context) {
    #[cfg(target_os = "linux")]
    monitor::want(true);
    let ctx = ctx.clone();
    let spawned = std::thread::Builder::new()
        .name("theme-query".into())
        .spawn(move || {
            #[cfg(target_os = "linux")]
            monitor::ensure(&ctx);
            ask(&ctx);
        });
    if let Err(e) = spawned {
        tracing::warn!("could not ask the system about dark mode: {e}");
    }
}

/// Stops listening: Match system was turned off, or Canopy is closing.
pub fn stop() {
    #[cfg(target_os = "linux")]
    monitor::want(false);
}

/// One query at a time; an answer that cannot be read keeps the last one.
fn ask(ctx: &egui::Context) {
    if QUERYING.swap(true, Ordering::Relaxed) {
        return;
    }
    if let Some(dark) = crate::platform::prefers_dark()
        && report(dark)
    {
        ctx.request_repaint();
    }
    QUERYING.store(false, Ordering::Relaxed);
}

/// The desktop's change notices, read from a `gdbus monitor` that runs while they are wanted.
#[cfg(target_os = "linux")]
mod monitor {
    use std::io::{BufRead, BufReader};
    use std::process::Child;
    use std::sync::{Mutex, PoisonError};

    use crate::platform::{SchemeNotice, parse_scheme_notice};

    struct Monitor {
        wanted: bool,
        child: Option<Child>,
    }

    static MONITOR: Mutex<Monitor> = Mutex::new(Monitor {
        wanted: false,
        child: None,
    });

    /// Says whether the notices are wanted; ends the running monitor when they are not.
    pub(super) fn want(wanted: bool) {
        let ended = {
            let mut monitor = MONITOR.lock().unwrap_or_else(PoisonError::into_inner);
            monitor.wanted = wanted;
            if wanted { None } else { monitor.child.take() }
        };
        if let Some(mut child) = ended {
            let _ = child.kill();
            let _ = child.wait();
        }
    }

    /// Starts the monitor if it is wanted and not running.
    pub(super) fn ensure(ctx: &egui::Context) {
        let mut monitor = MONITOR.lock().unwrap_or_else(PoisonError::into_inner);
        let running = monitor
            .child
            .as_mut()
            .is_some_and(|child| matches!(child.try_wait(), Ok(None)));
        if !monitor.wanted || running {
            return;
        }
        let Some(mut child) = crate::platform::monitor_dark() else {
            return;
        };
        let Some(notices) = child.stdout.take() else {
            return;
        };
        let ctx = ctx.clone();
        let reader = std::thread::Builder::new()
            .name("theme-monitor".into())
            .spawn(move || {
                for line in BufReader::new(notices).lines().map_while(Result::ok) {
                    match parse_scheme_notice(&line) {
                        Some(SchemeNotice::Changed(dark)) => {
                            if super::report(dark) {
                                ctx.request_repaint();
                            }
                        }
                        // A change made before the portal could announce it is not lost.
                        Some(SchemeNotice::PortalStarted) => super::ask(&ctx),
                        None => {}
                    }
                }
            });
        if let Err(e) = reader {
            tracing::warn!("could not listen for the system's dark mode: {e}");
            let _ = child.kill();
            let _ = child.wait();
            return;
        }
        monitor.child = Some(child);
    }
}
