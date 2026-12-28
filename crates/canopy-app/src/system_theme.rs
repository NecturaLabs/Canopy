//! The system's light or dark mode, for Settings → Appearance → Match system.
//!
//! macOS and Windows announce a change through the window toolkit (`egui::Context::system_theme`),
//! which the app passes to [`report`]. Linux announces nothing there, so while Match system is on
//! a `gdbus monitor` listens for the desktop portal's change notices ([`follow`], [`stop`]).
//!
//! The system is also asked ([`crate::platform::prefers_dark`]) when Match system is switched on
//! and each time the window gets the focus back, for desktops without `gdbus` or the portal.
//! Whatever the system announced while it was being asked is newer, and stays.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Mutex, MutexGuard, PoisonError};

static ANSWER: Answer = Answer::new();

static QUERYING: AtomicBool = AtomicBool::new(false);

/// What the system said last, and how often it has said something, so that a slow query's answer
/// is told from what came after the question.
struct Answer(Mutex<(Option<bool>, u64)>);

impl Answer {
    const fn new() -> Self {
        Self(Mutex::new((None, 0)))
    }

    fn state(&self) -> MutexGuard<'_, (Option<bool>, u64)> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn dark(&self) -> Option<bool> {
        self.state().0
    }

    /// How often the system has spoken when a question is asked, for [`Answer::answer`].
    fn asked(&self) -> u64 {
        self.state().1
    }

    /// The system announced its mode. Returns whether that changed it.
    fn announce(&self, dark: bool) -> bool {
        let mut state = self.state();
        state.1 += 1;
        state.0.replace(dark) != Some(dark)
    }

    /// The answer to a question put at `asked`, dropped when the system has spoken since. Returns
    /// whether it changed the mode.
    fn answer(&self, asked: u64, dark: bool) -> bool {
        let mut state = self.state();
        state.1 == asked && state.0.replace(dark) != Some(dark)
    }
}

/// Whether the system is dark. `None` until it has said.
pub fn dark() -> Option<bool> {
    ANSWER.dark()
}

/// Takes the mode the window toolkit reports; returns whether it changed.
pub fn report(dark: bool) -> bool {
    ANSWER.announce(dark)
}

/// Listens for the system's changes (Linux) and asks it for its mode now, on background threads
/// since both run helper programs. Repaints when the answer changed, so the app re-applies the
/// theme. Calling it again restarts a listener that has ended.
pub fn follow(ctx: &egui::Context) {
    #[cfg(target_os = "linux")]
    monitor::start(ctx);
    let ctx = ctx.clone();
    let spawned = std::thread::Builder::new()
        .name("theme-query".into())
        .spawn(move || ask(&ctx));
    if let Err(e) = spawned {
        tracing::warn!("could not ask the system about dark mode: {e}");
    }
}

/// Stops listening: Match system was turned off, or Canopy is closing. Waits for nothing.
pub fn stop() {
    #[cfg(target_os = "linux")]
    monitor::stop();
}

/// One query at a time; an answer that cannot be read keeps the last one.
fn ask(ctx: &egui::Context) {
    if QUERYING.swap(true, Ordering::Relaxed) {
        return;
    }
    let asked = ANSWER.asked();
    if let Some(dark) = crate::platform::prefers_dark()
        && ANSWER.answer(asked, dark)
    {
        ctx.request_repaint();
    }
    QUERYING.store(false, Ordering::Relaxed);
}

/// The desktop's change notices, read from a `gdbus monitor` that runs while they are wanted.
///
/// One thread owns the program from its start to its end. The program lives as long as the pipe
/// to its standard input ([`crate::platform::monitor_dark`]), so dropping that ends it, and so
/// does Canopy ending in any way, a crash or a kill included.
#[cfg(target_os = "linux")]
mod monitor {
    use std::io::{BufRead, BufReader};
    use std::process::{Child, ChildStdin};
    use std::sync::{Mutex, PoisonError};
    use std::time::{Duration, Instant};

    use crate::platform::{SchemeNotice, parse_scheme_notice};

    /// A listener that ran at least this long is started again when it ends by itself. One that
    /// ended sooner (no `gdbus`, no session bus) waits for the next [`start`].
    const WORTH_RESTARTING: Duration = Duration::from_secs(10);
    const RESTART_AFTER: Duration = Duration::from_secs(1);

    pub(super) struct Monitor {
        wanted: bool,
        /// Whether the thread is there; it leaves only with the lock held.
        running: bool,
        /// Keeps the listening program alive.
        alive: Option<ChildStdin>,
    }

    impl Monitor {
        pub(super) const fn new() -> Self {
            Self {
                wanted: false,
                running: false,
                alive: None,
            }
        }
    }

    static MONITOR: Mutex<Monitor> = Mutex::new(Monitor::new());

    pub(super) fn start(ctx: &egui::Context) {
        if !claim(&MONITOR) {
            return;
        }
        let ctx = ctx.clone();
        let thread = std::thread::Builder::new()
            .name("theme-monitor".into())
            .spawn(move || {
                run(&MONITOR, crate::platform::monitor_dark, |notice| {
                    match notice {
                        SchemeNotice::Changed(dark) => {
                            if super::report(dark) {
                                ctx.request_repaint();
                            }
                        }
                        // A change made before the portal could announce it is not lost.
                        SchemeNotice::PortalStarted => super::ask(&ctx),
                    }
                });
            });
        if let Err(e) = thread {
            tracing::warn!("could not listen for the system's dark mode: {e}");
            lock(&MONITOR).running = false;
        }
    }

    pub(super) fn stop() {
        end(&MONITOR);
    }

    fn lock(monitor: &Mutex<Monitor>) -> std::sync::MutexGuard<'_, Monitor> {
        monitor.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Says the notices are wanted; true when the caller has to start the thread for them.
    pub(super) fn claim(monitor: &Mutex<Monitor>) -> bool {
        let mut monitor = lock(monitor);
        monitor.wanted = true;
        !std::mem::replace(&mut monitor.running, true)
    }

    /// Says they are not wanted and lets the program end; the thread sees to the rest.
    pub(super) fn end(monitor: &Mutex<Monitor>) {
        let mut monitor = lock(monitor);
        monitor.wanted = false;
        monitor.alive = None;
    }

    /// Runs the listening program, again when needed, for as long as the notices are wanted.
    pub(super) fn run(
        monitor: &Mutex<Monitor>,
        program: impl Fn() -> Option<Child>,
        notice: impl Fn(SchemeNotice),
    ) {
        while keep_on(monitor, true) {
            let started = Instant::now();
            let Some(mut child) = program() else {
                keep_on(monitor, false);
                return;
            };
            hold(monitor, &mut child);
            if let Some(lines) = child.stdout.take() {
                BufReader::new(lines)
                    .lines()
                    .map_while(Result::ok)
                    .filter_map(|line| parse_scheme_notice(&line))
                    .for_each(&notice);
            }
            // Still held here: it ended by itself. Letting go ends the shell around it.
            let by_itself = lock(monitor).alive.take().is_some();
            let _ = child.wait();
            if by_itself {
                if started.elapsed() < WORTH_RESTARTING {
                    keep_on(monitor, false);
                    return;
                }
                std::thread::sleep(RESTART_AFTER);
            }
        }
    }

    /// Whether the thread goes on: it `would`, and the notices are wanted. When not, it has left
    /// as far as [`claim`] is concerned.
    fn keep_on(monitor: &Mutex<Monitor>, would: bool) -> bool {
        let mut monitor = lock(monitor);
        monitor.running = would && monitor.wanted;
        monitor.running
    }

    /// Keeps `child` alive, unless the notices were turned off while it started.
    fn hold(monitor: &Mutex<Monitor>, child: &mut Child) {
        let pipe = child.stdin.take();
        let mut monitor = lock(monitor);
        monitor.alive = pipe.filter(|_| monitor.wanted);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_slow_answer_does_not_undo_a_newer_notice() {
        let answer = Answer::new();
        assert_eq!(answer.dark(), None);
        let asked = answer.asked();
        assert!(answer.answer(asked, false));
        assert_eq!(answer.dark(), Some(false));

        // Asked while light; the system turns dark before the answer is read.
        let asked = answer.asked();
        assert!(answer.announce(true));
        assert!(!answer.answer(asked, false));
        assert_eq!(answer.dark(), Some(true));

        // A notice that repeats the mode is newer than the question too.
        let asked = answer.asked();
        assert!(!answer.announce(true));
        assert!(!answer.answer(asked, false));
        assert_eq!(answer.dark(), Some(true));

        let asked = answer.asked();
        assert!(answer.answer(asked, false), "nothing came in between");
    }

    #[cfg(target_os = "linux")]
    mod listening {
        use std::sync::Mutex;
        use std::sync::atomic::{AtomicU32, Ordering};
        use std::time::{Duration, Instant};

        use super::super::monitor::{Monitor, claim, end, run};
        use crate::platform::{SchemeNotice, while_canopy_runs};

        /// A stand-in for `gdbus monitor`: says its process ID in a file and that the system is
        /// dark, then stays.
        fn listener(pid: &std::path::Path) -> std::process::Child {
            let script = format!(
                "echo $$ > '{}'; echo \"/org/freedesktop/portal/desktop: \
                 org.freedesktop.portal.Settings.SettingChanged \
                 ('org.freedesktop.appearance', 'color-scheme', <uint32 1>)\"; exec sleep 60",
                pid.display()
            );
            while_canopy_runs(&["sh", "-c", &script]).expect("sh")
        }

        fn wait_until(what: &str, done: impl Fn() -> bool) {
            let end = Instant::now() + Duration::from_secs(10);
            while !done() {
                assert!(Instant::now() < end, "timed out: {what}");
                std::thread::sleep(Duration::from_millis(5));
            }
        }

        fn gone(pid: &std::path::Path) -> bool {
            let pid = std::fs::read_to_string(pid).expect("a process ID");
            !std::path::Path::new("/proc").join(pid.trim()).exists()
        }

        #[test]
        fn the_program_ends_with_the_pipe_that_canopy_holds() {
            let dir = tempfile::tempdir().expect("scratch");
            let pid = dir.path().join("pid");
            let mut child = listener(&pid);
            wait_until("it starts", || {
                std::fs::read_to_string(&pid).is_ok_and(|text| text.ends_with('\n'))
            });
            assert!(!gone(&pid));
            // What the system does to the pipe when Canopy is killed.
            drop(child.stdin.take());
            wait_until("it ends", || gone(&pid));
            child.wait().expect("reaped");
        }

        /// Ctrl-C in a terminal goes to every process in the foreground group.
        #[test]
        fn an_interrupt_leaves_the_shell_to_end_the_program() {
            let dir = tempfile::tempdir().expect("scratch");
            let pid = dir.path().join("pid");
            let mut child = listener(&pid);
            wait_until("it starts", || {
                std::fs::read_to_string(&pid).is_ok_and(|text| text.ends_with('\n'))
            });
            let shell = child.id().to_string();
            for signal in ["-INT", "-QUIT"] {
                let mut kill = while_canopy_runs(&["kill", signal, &shell]).expect("sh");
                let mut said = String::new();
                let mut output = kill.stdout.take().expect("output");
                std::io::Read::read_to_string(&mut output, &mut said).expect("it ends");
                drop(kill.stdin.take());
                kill.wait().expect("reaped");
            }
            assert!(
                child.try_wait().expect("status").is_none(),
                "the shell stays"
            );
            drop(child.stdin.take());
            wait_until("it ends", || gone(&pid));
            child.wait().expect("reaped");
        }

        #[test]
        fn one_program_runs_while_wanted_and_none_after() {
            static MONITOR: Mutex<Monitor> = Mutex::new(Monitor::new());
            static DARK: AtomicU32 = AtomicU32::new(0);
            static STARTED: AtomicU32 = AtomicU32::new(0);
            let dir = tempfile::tempdir().expect("scratch");
            let folder = dir.path().to_path_buf();
            let start = || {
                let folder = folder.clone();
                claim(&MONITOR).then(|| {
                    std::thread::spawn(move || {
                        run(
                            &MONITOR,
                            || {
                                let n = STARTED.fetch_add(1, Ordering::SeqCst);
                                Some(listener(&folder.join(n.to_string())))
                            },
                            |notice| {
                                assert_eq!(notice, SchemeNotice::Changed(true));
                                DARK.fetch_add(1, Ordering::SeqCst);
                            },
                        );
                    })
                })
            };
            let thread = start().expect("the first start needs a thread");
            wait_until("a notice", || DARK.load(Ordering::SeqCst) == 1);
            assert!(start().is_none(), "it is running already");
            assert_eq!(STARTED.load(Ordering::SeqCst), 1);

            // Off and on again at once: the same thread goes on with a new program.
            end(&MONITOR);
            let second = start();
            wait_until("a notice from the second", || {
                DARK.load(Ordering::SeqCst) == 2
            });
            assert!(gone(&folder.join("0")));
            end(&MONITOR);
            wait_until("the second ends", || gone(&folder.join("1")));
            for thread in std::iter::once(thread).chain(second) {
                thread.join().expect("the thread leaves");
            }
        }

        #[test]
        fn a_program_that_cannot_listen_is_not_started_again() {
            let monitor = Mutex::new(Monitor::new());
            assert!(claim(&monitor));
            let started = AtomicU32::new(0);
            run(
                &monitor,
                || {
                    started.fetch_add(1, Ordering::SeqCst);
                    while_canopy_runs(&["canopy-test-no-such-program"])
                },
                |_| {},
            );
            assert_eq!(started.load(Ordering::SeqCst), 1);
            assert!(claim(&monitor), "the next focus tries again");
        }
    }
}
