//! One piece of work for a signed-in account, off the UI thread: what the Welcome repository list
//! and the Create repository dialog ask a CLI and its host. Letting go of a task turns its switch
//! off, so what is under way sends nothing more and its answer is never seen.

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use canopy_core::forge::{Forge, ForgeKind};
use canopy_hosting::{Account, CliError};
use crossbeam_channel::{Receiver, TryRecvError, bounded};

use crate::settings::Settings;

/// A host an account can be signed in to.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct AccountHost {
    pub kind: ForgeKind,
    /// `name[:port]`, as the CLI and the web address know it.
    pub authority: String,
}

impl AccountHost {
    /// github.com, gitlab.com and the self-hosted GitLab servers in Settings, each once.
    pub fn all(settings: &Settings) -> Vec<Self> {
        let mut hosts = vec![
            Self {
                kind: ForgeKind::GitHub,
                authority: ForgeKind::GitHub.default_host().into(),
            },
            Self {
                kind: ForgeKind::GitLab,
                authority: ForgeKind::GitLab.default_host().into(),
            },
        ];
        let listed = settings.gitlab_host_list();
        let own = listed
            .iter()
            .filter_map(|host| canopy_core::forge::normalise_host_with_port(host));
        for (host, port) in own {
            let forge = Forge {
                kind: ForgeKind::GitLab,
                host,
                port,
                path: String::new(),
            };
            let host = Self {
                kind: forge.kind,
                authority: forge.authority(),
            };
            if !hosts
                .iter()
                .any(|h| h.authority.eq_ignore_ascii_case(&host.authority))
            {
                hosts.push(host);
            }
        }
        hosts
    }

    /// "GitHub" or "GitLab", with the host when it is a self-hosted one.
    pub fn name(&self) -> String {
        if self.authority == self.kind.default_host() {
            self.kind.name().to_owned()
        } else {
            format!("GitLab at {}", self.authority)
        }
    }

    /// The CLI that signs in to it.
    pub fn cli(&self) -> &'static str {
        match self.kind {
            ForgeKind::GitHub => "GitHub CLI",
            ForgeKind::GitLab => "GitLab CLI",
        }
    }

    /// The signed-in account (blocking: runs the CLI).
    pub fn account(&self, on: Arc<AtomicBool>) -> Result<Account, CliError> {
        Account::from_cli(
            self.kind,
            &self.authority,
            on,
            crate::hosting::local_api_base().as_deref(),
        )
    }
}

/// Why something could not be done for the account, and whether its sign-in is what to fix.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct Problem {
    pub message: String,
    /// The CLI's sign-in is missing or unusable: Settings → Accounts fixes it.
    pub sign_in: bool,
}

impl Problem {
    pub fn other(message: impl Into<String>) -> Self {
        Self {
            message: message.into(),
            sign_in: false,
        }
    }
}

impl From<CliError> for Problem {
    fn from(error: CliError) -> Self {
        Self {
            message: error.to_string(),
            sign_in: true,
        }
    }
}

/// Whether anything may be asked for an account at all: consent given and hosting on.
pub(super) fn accounts_allowed(settings: &Settings) -> bool {
    settings.hosting_api && crate::ui::legal::pending(settings).is_none()
}

pub(super) struct Task<T> {
    on: Arc<AtomicBool>,
    reply: Receiver<T>,
}

impl<T: Send + 'static> Task<T> {
    /// Runs `work` on a thread of its own; it gets the switch that [`Drop`] turns off. `None` when
    /// the thread could not start.
    pub fn start(
        name: &str,
        ctx: &egui::Context,
        work: impl FnOnce(Arc<AtomicBool>) -> T + Send + 'static,
    ) -> Option<Self> {
        let on = Arc::new(AtomicBool::new(true));
        let (send, reply) = bounded(1);
        let (worker_on, ctx) = (Arc::clone(&on), ctx.clone());
        std::thread::Builder::new()
            .name(name.into())
            .spawn(move || {
                let _ = send.send(work(worker_on));
                ctx.request_repaint();
            })
            .inspect_err(|e| tracing::error!("could not start {name}: {e}"))
            .ok()?;
        Some(Self { on, reply })
    }

    /// A task whose answer never comes, for a picture of the wait.
    pub fn unanswered() -> Self {
        Self {
            on: Arc::new(AtomicBool::new(true)),
            reply: crossbeam_channel::never(),
        }
    }

    /// A task that already has its answer, for tests.
    #[cfg(test)]
    pub fn answered(answer: T) -> (Self, Arc<AtomicBool>) {
        let on = Arc::new(AtomicBool::new(true));
        let (send, reply) = bounded(1);
        let _ = send.send(answer);
        (
            Self {
                on: Arc::clone(&on),
                reply,
            },
            on,
        )
    }

    /// The answer once it is there; `Err` when the thread ended without one.
    pub fn answer(&self) -> Option<Result<T, ()>> {
        match self.reply.try_recv() {
            Ok(answer) => Some(Ok(answer)),
            Err(TryRecvError::Empty) => None,
            Err(TryRecvError::Disconnected) => Some(Err(())),
        }
    }
}

impl<T> Drop for Task<T> {
    fn drop(&mut self) {
        self.on.store(false, Ordering::SeqCst);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn letting_go_of_a_task_turns_its_switch_off() {
        let (seen, switch) = bounded(1);
        let (go, wait) = bounded::<()>(1);
        let task = Task::start("test", &egui::Context::default(), move |on| {
            let _ = seen.send(Arc::clone(&on));
            let _ = wait.recv();
        })
        .expect("a thread");
        let on = switch.recv().expect("the switch");
        assert!(on.load(Ordering::SeqCst));
        assert!(task.answer().is_none());
        drop(task);
        assert!(!on.load(Ordering::SeqCst));
        drop(go);
    }

    #[test]
    fn the_hosts_are_the_public_ones_and_the_listed_ones_once() {
        let settings = Settings {
            gitlab_hosts: "git.example.com:8443, GitLab.com, git.example.com:8443".into(),
            ..Settings::default()
        };
        let hosts = AccountHost::all(&settings);
        let names: Vec<&str> = hosts.iter().map(|h| h.authority.as_str()).collect();
        assert_eq!(names, ["github.com", "gitlab.com", "git.example.com:8443"]);
        assert_eq!(hosts[0].name(), "GitHub");
        assert_eq!(hosts[2].name(), "GitLab at git.example.com:8443");
    }
}
