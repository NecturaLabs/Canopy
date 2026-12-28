//! The programs besides `git` that a repository needs, and how to install the ones that are
//! missing.
//!
//! Canopy runs `git`, and `git` in turn runs `git-lfs` for a repository that stores files with
//! LFS, `ssh` for an SSH remote and `gpg`, `gpgsm` or `ssh-keygen` for signing. When one is not
//! on the `PATH` (a macOS app opened from the Finder gets a minimal one), git's own error comes
//! late and says little; [`Repo::missing_tools`] finds them as the repository is opened.

use std::io::Read;
use std::path::{Path, PathBuf};

use crate::{Repo, cli};

/// The owner, group and other execute bits of a Unix file mode.
#[cfg(unix)]
const EXECUTE_BITS: u32 = 0o111;

/// Attribute files are only a startup hint; never read an unbounded repository-controlled file.
const ATTRIBUTE_HINT_LIMIT: u64 = 1024 * 1024;

/// A program a repository needs and the system lacks.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MissingTool {
    /// The program git looks for, as it names it (`git-lfs`, `ssh`, `gpg`).
    pub program: String,
    /// What this repository needs it for.
    pub needed_for: &'static str,
    /// How to install it on this system, one step each.
    pub install: Vec<String>,
    /// A fixed install guide for a stock tool, not a configured replacement.
    pub guide: Option<ToolGuide>,
}

/// The stock tool a click can open installation help for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ToolGuide {
    GitLfs,
    OpenSsh,
    GnuPg,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum TargetOs {
    Linux,
    MacOs,
    Windows,
}

impl TargetOs {
    const CURRENT: Self = if cfg!(target_os = "macos") {
        Self::MacOs
    } else if cfg!(target_os = "windows") {
        Self::Windows
    } else {
        Self::Linux
    };
}

impl ToolGuide {
    fn steps(self) -> Vec<String> {
        self.steps_for(TargetOs::CURRENT)
    }

    fn steps_for(self, os: TargetOs) -> Vec<String> {
        let install = match (self, os) {
            (Self::GitLfs, TargetOs::Linux) => {
                "Install git-lfs with your package manager (sudo pacman -S git-lfs, sudo apt install git-lfs or sudo dnf install git-lfs), then run git lfs install once."
            }
            (Self::GitLfs, TargetOs::MacOs) => "Run brew install git-lfs, then git lfs install.",
            (Self::GitLfs, TargetOs::Windows) => {
                "Run winget install --id GitHub.GitLFS, or reinstall Git for Windows, which includes it."
            }
            (Self::OpenSsh, TargetOs::Linux) => {
                "Install OpenSSH with your package manager: sudo pacman -S openssh, sudo apt install openssh-client or sudo dnf install openssh-clients."
            }
            (Self::OpenSsh, TargetOs::MacOs) => {
                "macOS ships ssh in /usr/bin; run xcode-select --install if it is gone."
            }
            (Self::OpenSsh, TargetOs::Windows) => {
                "Turn on OpenSSH Client under Settings, Optional features, or reinstall Git for Windows."
            }
            (Self::GnuPg, TargetOs::Linux) => {
                "Install GnuPG with your package manager: sudo pacman -S gnupg, sudo apt install gnupg or sudo dnf install gnupg2."
            }
            (Self::GnuPg, TargetOs::MacOs) => "Run brew install gnupg.",
            (Self::GnuPg, TargetOs::Windows) => "Run winget install --id GnuPG.Gpg4win.",
        };
        let path_note = if os == TargetOs::MacOs {
            "Apps opened from the Finder do not get your shell's PATH: if it is installed but not found, start Canopy from a terminal."
        } else {
            "Then restart Canopy so it sees the new PATH."
        };
        vec![install.to_owned(), path_note.to_owned()]
    }
}

/// Whether `program` is an executable file: given by path, or found in one of `dirs`.
fn exists_in(program: &str, dirs: &[PathBuf]) -> bool {
    let path = Path::new(program);
    if path.components().count() > 1 {
        return is_executable(path);
    }
    let extensions: &[&str] = if cfg!(windows) {
        &["", ".exe", ".cmd", ".bat", ".com"]
    } else {
        &[""]
    };
    dirs.iter().any(|dir| {
        extensions
            .iter()
            .any(|ext| is_executable(&dir.join(format!("{program}{ext}"))))
    })
}

#[cfg(unix)]
fn is_executable(path: &Path) -> bool {
    use std::os::unix::fs::PermissionsExt;
    path.metadata()
        .is_ok_and(|m| m.is_file() && m.permissions().mode() & EXECUTE_BITS != 0)
}

#[cfg(not(unix))]
fn is_executable(path: &Path) -> bool {
    path.is_file()
}

/// Whether `program` is on the `PATH` Canopy (and so git) runs with.
fn on_path(program: &str) -> bool {
    let dirs: Vec<PathBuf> = std::env::var_os("PATH")
        .map(|p| std::env::split_paths(&p).collect())
        .unwrap_or_default();
    exists_in(program, &dirs)
}

/// Whether `url` is an SSH remote: `ssh://`, `git+ssh://` or the `[user@]host:path` form (not a
/// local path, and not a Windows drive).
fn is_ssh_url(url: &str) -> bool {
    let url = url.trim();
    if let Some((scheme, _)) = url.split_once("://") {
        return matches!(scheme, "ssh" | "git+ssh" | "ssh+git");
    }
    let Some((host, _)) = url.split_once(':') else {
        return false;
    };
    !host.is_empty()
        && host.len() > 1
        && !host.contains(['/', '\\'])
        && !url.starts_with(['/', '.', '~'])
}

impl Repo {
    /// The programs this repository needs that `has` does not find: `git-lfs` when its
    /// attributes use `filter=lfs`, `ssh` for an SSH remote (unless `core.sshCommand`, `GIT_SSH`
    /// or `GIT_SSH_COMMAND` names another, which `ssh_from_environment` says), and the program that signs when `commit.gpgsign` or
    /// `tag.gpgsign` is on. Reads configuration and two small files; run it off the UI thread.
    fn missing_tools_with(
        &self,
        has: &dyn Fn(&str) -> bool,
        ssh_from_environment: bool,
    ) -> Vec<MissingTool> {
        let mut missing = Vec::new();
        let mut need = |program: &str, needed_for: &'static str, guide: Option<ToolGuide>| {
            if !has(program) && !missing.iter().any(|m: &MissingTool| m.program == program) {
                missing.push(MissingTool {
                    program: program.to_owned(),
                    needed_for,
                    install: guide.map_or_else(
                        || vec!["Check the signing configuration and make sure its program is available.".into()],
                        ToolGuide::steps,
                    ),
                    guide,
                });
            }
        };

        if self.uses_lfs() {
            need(
                "git-lfs",
                "This repository stores files with Git LFS",
                Some(ToolGuide::GitLfs),
            );
        }
        if !cfg!(windows)
            && self.has_ssh_remote()
            && self.config_string("core.sshCommand").is_none()
            && !ssh_from_environment
        {
            need(
                "ssh",
                "A remote of this repository uses SSH",
                Some(ToolGuide::OpenSsh),
            );
        }
        let signs = |key: &str| {
            self.git()
                .config()
                .and_then(|c| c.get_bool(key))
                .unwrap_or(false)
        };
        if signs("commit.gpgsign") || signs("tag.gpgsign") {
            let format = self
                .config_string("gpg.format")
                .unwrap_or_else(|| "openpgp".into());
            let (key, default) = match format.as_str() {
                "ssh" => ("gpg.ssh.program", "ssh-keygen"),
                "x509" => ("gpg.x509.program", "gpgsm"),
                _ => ("gpg.openpgp.program", "gpg"),
            };
            let configured = self.config_string(key).or_else(|| {
                if key == "gpg.openpgp.program" {
                    self.config_string("gpg.program")
                } else {
                    None
                }
            });
            let guide = if configured.is_none() {
                match format.as_str() {
                    "ssh" => Some(ToolGuide::OpenSsh),
                    "openpgp" | "x509" => Some(ToolGuide::GnuPg),
                    _ => None,
                }
            } else {
                None
            };
            need(
                configured.as_deref().unwrap_or(default),
                "This repository is configured to sign commits or tags",
                guide,
            );
        }
        missing
    }

    /// [`Repo::missing_tools_with`] against the `PATH` Canopy runs with.
    pub fn missing_tools(&self) -> Vec<MissingTool> {
        let ssh_from_environment =
            std::env::var_os("GIT_SSH").is_some() || std::env::var_os("GIT_SSH_COMMAND").is_some();
        self.missing_tools_with(
            &|program| {
                if program == "git-lfs" {
                    git_lfs_available(self.workdir())
                } else {
                    on_path(program)
                }
            },
            ssh_from_environment,
        )
    }

    /// Whether `.gitattributes` in the working folder or `info/attributes` names `filter=lfs`.
    pub fn uses_lfs(&self) -> bool {
        let attributes = [
            self.workdir().join(".gitattributes"),
            self.git().commondir().join("info").join("attributes"),
        ];
        attributes.iter().any(|file| {
            if !std::fs::symlink_metadata(file).is_ok_and(|m| m.file_type().is_file()) {
                return false;
            }
            let Ok(input) = std::fs::File::open(file) else {
                return false;
            };
            if !input.metadata().is_ok_and(|m| m.is_file()) {
                return false;
            }
            let mut text = Vec::new();
            input
                .take(ATTRIBUTE_HINT_LIMIT)
                .read_to_end(&mut text)
                .is_ok()
                && text
                    .windows(b"filter=lfs".len())
                    .any(|w| w == b"filter=lfs")
        })
    }

    fn has_ssh_remote(&self) -> bool {
        let Ok(names) = self.git().remotes() else {
            return false;
        };
        names
            .iter()
            .flatten()
            .filter_map(|name| self.git().find_remote(name).ok())
            .any(|remote| remote.url().is_ok_and(is_ssh_url))
    }
}

/// What to install when `git lfs` does not work, whether or not this repository uses LFS.
pub fn git_lfs_missing(workdir: &Path) -> Option<MissingTool> {
    (!git_lfs_available(workdir)).then(|| MissingTool {
        program: "git-lfs".to_owned(),
        needed_for: "Git LFS files, their downloads and locks",
        install: ToolGuide::GitLfs.steps(),
        guide: Some(ToolGuide::GitLfs),
    })
}

/// Whether `git lfs` works: the `git-lfs` program is a git subcommand, found on the `PATH` or in
/// git's exec path.
pub fn git_lfs_available(workdir: &Path) -> bool {
    cli::run_unchecked(workdir, &LFS_PROBE).is_ok_and(|out| out.code == Some(0))
}

/// `git lfs version`, with `alias.lfs` emptied on the command line: without a `git-lfs` program
/// git falls back to a repository's own `alias.lfs`, which may be a shell command, and the probe
/// runs on opening a repository, before it is trusted.
const LFS_PROBE: [&str; 4] = ["-c", "alias.lfs=", "lfs", "version"];

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_support::isolate_git;

    #[test]
    fn the_lfs_probe_never_reaches_a_repositorys_alias() {
        isolate_git!(the_lfs_probe_never_reaches_a_repositorys_alias);
        assert_eq!(&LFS_PROBE[..2], ["-c", "alias.lfs="]);
        assert_eq!(&LFS_PROBE[2..], ["lfs", "version"]);
    }

    #[test]
    fn ssh_remotes_are_told_from_local_paths() {
        isolate_git!(ssh_remotes_are_told_from_local_paths);
        for url in [
            "ssh://git@host/r.git",
            "git+ssh://host/r",
            "git@github.com:o/r.git",
            "host:path/r.git",
        ] {
            assert!(is_ssh_url(url), "{url}");
        }
        for url in [
            "https://github.com/o/r.git",
            "/srv/git/r.git",
            "./r",
            "../r",
            "C:\\repos\\r",
            "C:/repos/r",
            "file:///srv/r",
            "",
        ] {
            assert!(!is_ssh_url(url), "{url}");
        }
    }

    #[test]
    fn a_program_is_found_by_path_or_in_the_directories() {
        isolate_git!(a_program_is_found_by_path_or_in_the_directories);
        let dir = tempfile::tempdir().expect("tempdir");
        let tool = dir.path().join("fake-tool");
        std::fs::write(&tool, "#!/bin/sh\n").expect("write");
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let dirs = [dir.path().to_path_buf()];
            assert!(!exists_in("fake-tool", &dirs), "not executable yet");
            std::fs::set_permissions(&tool, std::fs::Permissions::from_mode(0o755)).expect("mode");
            assert!(exists_in("fake-tool", &dirs));
            assert!(exists_in(&tool.to_string_lossy(), &[]), "given by path");
            assert!(!exists_in("other-tool", &dirs));
            assert!(!exists_in(
                &dir.path().join("nope").to_string_lossy(),
                &dirs
            ));
        }
    }

    fn repo_in(dir: &Path) -> Repo {
        Repo::init(dir, "main", false).expect("init")
    }

    #[test]
    #[cfg(unix)]
    fn attribute_hints_do_not_follow_symlinks() {
        isolate_git!(attribute_hints_do_not_follow_symlinks);
        let dir = tempfile::tempdir().expect("tempdir");
        let repo = repo_in(dir.path());
        let target = dir.path().join("elsewhere");
        std::fs::write(&target, "*.bin filter=lfs\n").expect("attributes");
        std::os::unix::fs::symlink(target, dir.path().join(".gitattributes")).expect("link");
        assert!(
            !repo.uses_lfs(),
            "Git ignores symbolic-link attributes files"
        );
    }

    #[test]
    #[expect(
        clippy::disallowed_methods,
        reason = "the test sets configuration with libgit2"
    )]
    fn a_repository_names_the_programs_it_needs_and_the_system_lacks() {
        isolate_git!(a_repository_names_the_programs_it_needs_and_the_system_lacks);
        let dir = tempfile::tempdir().expect("tempdir");
        let repo = repo_in(dir.path());
        let nothing = |_: &str| false;
        assert!(
            repo.missing_tools_with(&nothing, false).is_empty(),
            "a plain repository needs nothing"
        );

        std::fs::write(
            dir.path().join(".gitattributes"),
            "*.bin filter=lfs -text\n",
        )
        .expect("attributes");
        let mut config = repo.git().config().expect("config");
        config
            .set_str("remote.origin.url", "git@example.com:o/r.git")
            .expect("url");
        config.set_bool("commit.gpgsign", true).expect("sign");
        config.set_str("gpg.format", "ssh").expect("format");
        let wanted = |m: &[MissingTool]| m.iter().map(|t| t.program.clone()).collect::<Vec<_>>();

        let all = repo.missing_tools_with(&nothing, false);
        let expected: &[&str] = if cfg!(windows) {
            &["git-lfs", "ssh-keygen"]
        } else {
            &["git-lfs", "ssh", "ssh-keygen"]
        };
        assert_eq!(wanted(&all), expected);
        assert_eq!(all[0].guide, Some(ToolGuide::GitLfs));
        assert!(
            all[1..]
                .iter()
                .all(|tool| tool.guide == Some(ToolGuide::OpenSsh))
        );
        assert!(
            all.iter()
                .all(|t| !t.install.is_empty() && !t.needed_for.is_empty())
        );
        assert!(
            all.iter()
                .all(|t| t.needed_for.starts_with(char::is_uppercase)),
            "a notice body starts with its reason, so the reason is a sentence: {all:?}"
        );
        let overridden = wanted(&repo.missing_tools_with(&nothing, true));
        assert!(!overridden.contains(&"ssh".to_owned()), "{overridden:?}");
        assert!(
            repo.missing_tools_with(&|_: &str| true, false).is_empty(),
            "everything is installed"
        );

        config
            .set_str("gpg.ssh.program", "my-signer")
            .expect("program");
        let custom = repo.missing_tools_with(&|p: &str| p != "my-signer", false);
        assert_eq!(wanted(&custom), ["my-signer"]);
        assert_eq!(custom[0].guide, None);
        assert!(custom[0].install[0].contains("signing configuration"));
        config
            .set_str("gpg.ssh.program", "ssh-keygen")
            .expect("explicit program");
        let explicit = repo.missing_tools_with(&|p: &str| p != "ssh-keygen", false);
        assert_eq!(wanted(&explicit), ["ssh-keygen"]);
        assert_eq!(explicit[0].guide, None);
        config.set_str("gpg.format", "openpgp").expect("format");
        config.set_str("gpg.program", "gpg2").expect("program");
        assert!(wanted(&repo.missing_tools_with(&nothing, false)).contains(&"gpg2".to_owned()));
        config
            .set_str("gpg.openpgp.program", "gpg-new")
            .expect("program");
        let sign = wanted(&repo.missing_tools_with(&nothing, false));
        assert!(sign.contains(&"gpg-new".to_owned()) && !sign.contains(&"gpg2".to_owned()));
    }

    #[test]
    #[expect(
        clippy::disallowed_methods,
        reason = "the test sets configuration with libgit2"
    )]
    fn only_known_default_signing_programs_offer_an_install_guide() {
        isolate_git!(only_known_default_signing_programs_offer_an_install_guide);
        let dir = tempfile::tempdir().expect("tempdir");
        let repo = repo_in(dir.path());
        let mut config = repo.git().config().expect("config");
        config.set_bool("tag.gpgsign", true).expect("sign");
        for (format, program, guide) in [
            ("openpgp", "gpg", Some(ToolGuide::GnuPg)),
            ("x509", "gpgsm", Some(ToolGuide::GnuPg)),
            ("ssh", "ssh-keygen", Some(ToolGuide::OpenSsh)),
            ("unknown", "gpg", None),
        ] {
            config.set_str("gpg.format", format).expect("format");
            let missing = repo.missing_tools_with(&|_| false, false);
            assert_eq!(missing.len(), 1, "{format}");
            assert_eq!(missing[0].program, program);
            assert_eq!(missing[0].guide, guide);
            assert!(
                missing[0].needed_for.starts_with(char::is_uppercase),
                "{format}: {:?}",
                missing[0].needed_for
            );
            if guide.is_some() {
                assert!(missing[0].install.len() >= 2);
            }
        }
    }

    #[test]
    fn tool_install_steps_cover_macos_finder_note_and_windows_winget() {
        struct Case {
            guide: ToolGuide,
            os: TargetOs,
            install: &'static [&'static str],
            path_note: &'static [&'static str],
            forbidden: &'static [&'static str],
        }
        isolate_git!(tool_install_steps_cover_macos_finder_note_and_windows_winget);
        let cases = [
            Case {
                guide: ToolGuide::GitLfs,
                os: TargetOs::MacOs,
                install: &["brew install git-lfs", "git lfs install"],
                path_note: &["Finder", "PATH", "terminal"],
                forbidden: &[],
            },
            Case {
                guide: ToolGuide::OpenSsh,
                os: TargetOs::MacOs,
                install: &["/usr/bin", "xcode-select --install"],
                path_note: &["Finder", "PATH", "terminal"],
                forbidden: &[],
            },
            Case {
                guide: ToolGuide::GnuPg,
                os: TargetOs::MacOs,
                install: &["brew install gnupg"],
                path_note: &["Finder", "PATH", "terminal"],
                forbidden: &[],
            },
            Case {
                guide: ToolGuide::GitLfs,
                os: TargetOs::Windows,
                install: &["winget install --id GitHub.GitLFS", "Git for Windows"],
                path_note: &["restart Canopy", "PATH"],
                forbidden: &["Finder"],
            },
            Case {
                guide: ToolGuide::OpenSsh,
                os: TargetOs::Windows,
                install: &["OpenSSH Client", "Git for Windows"],
                path_note: &["restart Canopy", "PATH"],
                forbidden: &["winget", "Finder"],
            },
            Case {
                guide: ToolGuide::GnuPg,
                os: TargetOs::Windows,
                install: &["winget install --id GnuPG.Gpg4win"],
                path_note: &["restart Canopy", "PATH"],
                forbidden: &["Finder"],
            },
            Case {
                guide: ToolGuide::GitLfs,
                os: TargetOs::Linux,
                install: &[
                    "pacman -S git-lfs",
                    "apt install git-lfs",
                    "dnf install git-lfs",
                    "git lfs install",
                ],
                path_note: &["restart Canopy", "PATH"],
                forbidden: &["Finder"],
            },
            Case {
                guide: ToolGuide::OpenSsh,
                os: TargetOs::Linux,
                install: &[
                    "pacman -S openssh",
                    "apt install openssh-client",
                    "dnf install openssh-clients",
                ],
                path_note: &["restart Canopy", "PATH"],
                forbidden: &["Finder"],
            },
            Case {
                guide: ToolGuide::GnuPg,
                os: TargetOs::Linux,
                install: &["pacman -S gnupg", "apt install gnupg", "dnf install gnupg2"],
                path_note: &["restart Canopy", "PATH"],
                forbidden: &["Finder"],
            },
        ];

        for case in cases {
            let steps = case.guide.steps_for(case.os);
            let [install, path_note] = steps.as_slice() else {
                panic!(
                    "{:?} on {:?}: expected two steps, got {steps:?}",
                    case.guide, case.os
                );
            };
            for needle in case.install {
                assert!(
                    install.contains(needle),
                    "{:?} on {:?}: expected {needle:?} in {install:?}",
                    case.guide,
                    case.os
                );
            }
            for needle in case.path_note {
                assert!(
                    path_note.contains(needle),
                    "{:?} on {:?}: expected {needle:?} in {path_note:?}",
                    case.guide,
                    case.os
                );
            }
            for needle in case.forbidden {
                assert!(
                    !install.contains(needle) && !path_note.contains(needle),
                    "{:?} on {:?}: unexpected {needle:?} in {steps:?}",
                    case.guide,
                    case.os
                );
            }
        }
    }

    #[test]
    fn tool_install_steps_match_the_compiled_target() {
        isolate_git!(tool_install_steps_match_the_compiled_target);
        for guide in [ToolGuide::GitLfs, ToolGuide::OpenSsh, ToolGuide::GnuPg] {
            let steps = guide.steps();
            assert_eq!(steps, guide.steps_for(TargetOs::CURRENT), "{guide:?}");
            let [install, path_note] = steps.as_slice() else {
                panic!("{guide:?}: expected two steps, got {steps:?}");
            };
            if cfg!(target_os = "macos") {
                assert!(
                    path_note.contains("Finder")
                        && path_note.contains("PATH")
                        && path_note.contains("terminal"),
                    "{guide:?}: {path_note:?}"
                );
            } else if cfg!(target_os = "windows") {
                match guide {
                    ToolGuide::GitLfs => {
                        assert!(
                            install.contains("winget install --id GitHub.GitLFS"),
                            "{install:?}"
                        );
                    }
                    ToolGuide::OpenSsh => {
                        assert!(
                            install.contains("OpenSSH Client")
                                && install.contains("Git for Windows"),
                            "{install:?}"
                        );
                    }
                    ToolGuide::GnuPg => {
                        assert!(
                            install.contains("winget install --id GnuPG.Gpg4win"),
                            "{install:?}"
                        );
                    }
                }
                assert!(
                    path_note.contains("restart Canopy") && !path_note.contains("Finder"),
                    "{guide:?}: {path_note:?}"
                );
            } else {
                assert!(
                    install.contains("pacman -S")
                        && path_note.contains("restart Canopy")
                        && !path_note.contains("Finder"),
                    "{guide:?}: {steps:?}"
                );
            }
        }
    }
}
