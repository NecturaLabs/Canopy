//! What the user's git configuration says about the choices Canopy makes for a repository (how
//! a pull integrates, whether a fetch prunes branches and tags, whether commits are signed,
//! autostash, tags on push, where a push goes, the conflict style, message cleanup and a new
//! repository's first branch) and where each value is set, so Settings can show them beside
//! Canopy's own choice and say which one applies (AGENTS.md, "Git settings"). Read through the
//! same `git` that runs the operations, on a thread of its own: the UI thread never runs git.

use std::cell::RefCell;
use std::path::{Path, PathBuf};

use crossbeam_channel::{Receiver, bounded};

use canopy_core::PullConfig;
use canopy_core::config::{Entry, Listing, plain_bool};
use canopy_core::identity::Source;

/// One configuration value and where git found it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ConfigValue {
    /// The configuration key, such as `pull.rebase`.
    pub key: String,
    pub value: String,
    /// `global`, `local`, `system`, `worktree` or `command`; empty when this git cannot say.
    pub scope: String,
    /// Where it is set, as git prints it (`file:/home/ada/.gitconfig`), a file always absolute.
    pub origin: String,
    /// The configuration file as an absolute path, preserving non-UTF-8 names.
    pub file: Option<PathBuf>,
}

impl ConfigValue {
    /// Where the value is set, for [`crate::views::settings_screen::source_label`].
    pub fn source(&self) -> Source {
        Source::Config {
            scope: self.scope.clone(),
            origin: self.origin.clone(),
        }
    }

    /// The value read as a git boolean (`true`, `yes`, `on`, `1`; `false`, `no`, `off`, `0`).
    pub fn as_bool(&self) -> Option<bool> {
        git_bool(&self.value)
    }
}

/// `text` read as a git boolean: `true`, `yes`, `on` or a non-zero number; `false`, `no`, `off`, zero
/// or nothing at all. `None` for any other word.
pub fn git_bool(text: &str) -> Option<bool> {
    match text.trim().to_ascii_lowercase().as_str() {
        "true" | "yes" | "on" => Some(true),
        "false" | "no" | "off" | "" => Some(false),
        number => number.parse::<i64>().ok().map(|n| n != 0),
    }
}

/// A remote and the URL it fetches from.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Remote {
    pub name: String,
    pub url: String,
}

/// What git's configuration says for one repository (or, without one, globally).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct GitFacts {
    /// The checked-out branch, when there is one.
    pub branch: Option<String>,
    /// Git's own system files, without what they include.
    pub system_files: Vec<PathBuf>,
    /// What the configuration asks a pull to do (`branch.<name>.rebase`, `pull.rebase`,
    /// `pull.ff`, `merge.ff`), resolved in git's order by `canopy_core::Repo::pull_config`
    /// (globally `canopy_core::global_pull_config`); `None` when it could not be read.
    pub pull: Option<PullConfig>,
    pub fetch_prune: Option<ConfigValue>,
    /// `remote.<name>.prune` for each remote of the repository that sets it, in the order of
    /// [`Self::remotes`]; git lets it override `fetch.prune` for fetches from that remote.
    pub remote_prune: Vec<ConfigValue>,
    pub gpg_sign: Option<ConfigValue>,
    pub gpg_format: Option<ConfigValue>,
    /// How commits would be signed and what would stop it; read only while `commit.gpgsign` is
    /// on and for a repository.
    pub signing: Option<Signing>,
    /// `fetch.pruneTags`, and `remote.<name>.pruneTags` for each remote that sets it.
    pub prune_tags: Vec<ConfigValue>,
    /// `pull.autoStash` (overrides the other two for pulls), rebase and merge autostash.
    pub autostash: Vec<ConfigValue>,
    /// `push.followTags`.
    pub follow_tags: Option<ConfigValue>,
    /// `submodule.recurse`.
    pub submodule_recurse: Option<ConfigValue>,
    /// `push.default`.
    pub push_default: Option<ConfigValue>,
    /// `merge.conflictStyle`.
    pub conflict_style: Option<ConfigValue>,
    /// `commit.cleanup`.
    pub cleanup: Option<ConfigValue>,
    /// `init.defaultBranch`.
    pub initial_branch: Option<ConfigValue>,
    /// Effective supported values, including inherited and included configuration.
    pub values: Vec<ConfigValue>,
    /// Supported values written directly in the editor scope (global or local).
    pub direct: Vec<ConfigValue>,
    /// Values git refuses as the kind the setting needs (`fetch.prune = maybe`), as written, so
    /// the editor can show the real value and problem on its row.
    pub invalid: Vec<ConfigValue>,
    /// A configured hooks path is informational; Canopy never changes it.
    pub hooks_path: Option<ConfigValue>,
    pub remotes: Vec<Remote>,
    /// The installed git's major and minor version, for the values Canopy would pass.
    pub git: Option<(u32, u32)>,
    /// Why the configuration could not be read (git missing, not a repository).
    pub error: Option<String>,
}

/// How git would sign a commit here, from configuration and what is installed; nothing is run.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Signing {
    /// `gpg.format` as set; `openpgp` when unset.
    pub format: String,
    /// `user.signingkey` shortened for display ([`key_label`]); the key itself is never kept.
    pub key: Option<String>,
    /// The program git runs: `gpg.<format>.program` (`gpg.program` for `OpenPGP`) or its default.
    pub program: String,
    /// What would make a commit fail, if anything.
    pub problem: Option<SigningProblem>,
}

/// Why signing would fail.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SigningProblem {
    /// `gpg.format` is none of `openpgp`, `ssh` and `x509`.
    UnknownFormat,
    /// The signing program is not installed.
    ProgramMissing,
    /// SSH signing needs a key and neither `user.signingkey` nor `gpg.ssh.defaultKeyCommand` is set.
    KeyNotSet,
    /// The key file `user.signingkey` names does not exist.
    KeyFileMissing,
}

impl Signing {
    /// The format as people name it.
    pub fn format_label(&self) -> &str {
        match self.format.as_str() {
            "openpgp" => "OpenPGP",
            "ssh" => "SSH",
            "x509" => "X.509",
            other => other,
        }
    }
}

/// `user.signingkey` as far as it is safe to show: a file's name, the end of a long key id or
/// fingerprint, or a generic label for SSH key material. `None` when unset or without a name.
fn key_label(key: &str) -> Option<String> {
    let key = key.trim();
    if key.is_empty() {
        return None;
    }
    if inline_ssh_key(key)
        || ((key.starts_with("ecdsa-") || key.starts_with("sk-"))
            && key.contains(char::is_whitespace))
    {
        return Some("an SSH key".to_owned());
    }
    if key.contains(['/', '\\']) || key.starts_with('~') {
        let name = key
            .trim_end_matches(['/', '\\'])
            .rsplit(['/', '\\'])
            .next()?;
        return (!name.is_empty()).then(|| name.to_owned());
    }
    let chars: Vec<char> = key.chars().collect();
    Some(
        if chars.len() > KEY_ID_SHOWN && key.chars().all(|c| c.is_ascii_hexdigit()) {
            let tail: String = chars[chars.len() - KEY_ID_SHOWN..].iter().collect();
            format!("…{tail}")
        } else {
            chars.into_iter().take(KEY_LABEL_MAX).collect()
        },
    )
}

/// Characters of a long key id or fingerprint shown (the usual long key id).
const KEY_ID_SHOWN: usize = 16;
/// Characters of any other key description shown.
const KEY_LABEL_MAX: usize = 32;

/// Whether `user.signingkey` holds the key itself rather than naming a file: git takes only a
/// `key::` prefix or an `ssh-` start as a literal key and anything else as a path.
fn inline_ssh_key(key: &str) -> bool {
    key.starts_with("key::") || key.starts_with("ssh-")
}

/// How git signs with this configuration. `get` reads a configuration value, `program_missing`
/// says the signing program is not installed and `file_exists` is a plain metadata check, which
/// resolves a relative path where git runs (the repository's working directory).
fn signing_from(
    get: &dyn Fn(&str) -> Option<ConfigValue>,
    program_missing: &dyn Fn(&str) -> bool,
    file_exists: &dyn Fn(&Path) -> bool,
) -> Signing {
    // Git compares the value exactly (`SSH` is an error, so is an empty one).
    let format =
        get("gpg.format").map_or_else(|| "openpgp".to_owned(), |v| v.value.trim().to_owned());
    let (program_key, default_program) = match format.as_str() {
        "ssh" => ("gpg.ssh.program", "ssh-keygen"),
        "x509" => ("gpg.x509.program", "gpgsm"),
        _ => ("gpg.openpgp.program", "gpg"),
    };
    let program = get(program_key)
        .or_else(|| get("gpg.program").filter(|_| program_key == "gpg.openpgp.program"))
        .map(|v| v.value)
        .filter(|p| !p.trim().is_empty())
        .unwrap_or_else(|| default_program.to_owned());
    let key = get("user.signingkey").map(|v| v.value);
    let problem = if !matches!(format.as_str(), "openpgp" | "ssh" | "x509") {
        Some(SigningProblem::UnknownFormat)
    } else if program_missing(&program) {
        Some(SigningProblem::ProgramMissing)
    } else if format == "ssh" {
        match key.as_deref().map(str::trim).filter(|k| !k.is_empty()) {
            None => get("gpg.ssh.defaultKeyCommand")
                .is_none()
                .then_some(SigningProblem::KeyNotSet),
            Some(k) if inline_ssh_key(k) => None,
            Some(k) => {
                let path = crate::settings::expand_home(k);
                // `~user` is git's to expand: not judged here.
                (!path.to_string_lossy().starts_with('~') && !file_exists(&path))
                    .then_some(SigningProblem::KeyFileMissing)
            }
        }
    } else {
        None
    };
    Signing {
        format,
        key: key.as_deref().and_then(key_label),
        program,
        problem,
    }
}

impl GitFacts {
    /// Drops what the installed git does not read: `pull.autoStash` before git 2.51 (or when the
    /// version is unknown), so no note says the configuration decides what git ignores. The
    /// editor's own row for the key still lists it, from `values`.
    pub(crate) fn forget_ignored(&mut self) {
        let git = self.git;
        self.autostash.retain(|v| {
            !v.key
                .eq_ignore_ascii_case(canopy_core::config::Setting::PullAutostash.key())
                || canopy_core::config::Setting::PullAutostash.read_by(git)
        });
    }

    /// Whether git signs commits (`commit.gpgsign`).
    pub fn signs_commits(&self) -> bool {
        self.gpg_sign
            .as_ref()
            .and_then(ConfigValue::as_bool)
            .unwrap_or(false)
    }
}

/// Reads the facts for `workdir`, or the global configuration when it is `None`, on a new
/// thread, and wakes the UI when they arrive.
pub fn read_async(ctx: &egui::Context, workdir: Option<PathBuf>) -> Receiver<GitFacts> {
    let (tx, rx) = bounded(1);
    let ctx = ctx.clone();
    let spawned = std::thread::Builder::new()
        .name("git-config".into())
        .spawn(move || {
            let facts = read(workdir.as_deref());
            let _ = tx.send(facts);
            ctx.request_repaint();
        });
    if let Err(e) = spawned {
        tracing::warn!(error = %e, "could not start the git configuration reader");
    }
    rx
}

/// The files git reads its system configuration from. Included files are left out: an include
/// can depend on the repository. Empty when there are none or git could not say.
fn system_files(dir: &Path) -> Vec<PathBuf> {
    let args = [
        "config",
        "--system",
        "--no-includes",
        "--show-origin",
        "--null",
        "--list",
    ];
    let Ok(out) = canopy_core::cli::run_unchecked(dir, &args) else {
        return Vec::new();
    };
    // An origin, then the key and its value, each ended by a NUL.
    let mut files: Vec<PathBuf> = String::from_utf8_lossy(&out.stdout)
        .split('\0')
        .step_by(2)
        .filter_map(|origin| origin.strip_prefix("file:"))
        .map(PathBuf::from)
        .collect();
    files.dedup();
    files
}

/// The configuration sections [`read`] takes its values from.
const SECTIONS: [&str; 13] = [
    "branch",
    "commit",
    "core",
    "fetch",
    "gpg",
    "init",
    "merge",
    "pull",
    "push",
    "rebase",
    "remote",
    "submodule",
    "user",
];

/// Reads the facts now (blocking: never on the UI thread).
pub fn read(workdir: Option<&Path>) -> GitFacts {
    let home = crate::settings::home_dir();
    // Global values are read from the home folder (or the current one), outside any repository.
    let dir = workdir.unwrap_or_else(|| {
        if home.as_os_str().is_empty() {
            Path::new(".")
        } else {
            home.as_path()
        }
    });
    let mut facts = GitFacts {
        git: canopy_core::cli::version_number(),
        ..GitFacts::default()
    };
    let repo = workdir.map(canopy_core::Repo::open).transpose();
    // Also the branch a new repository has no commit on yet; none when HEAD is detached.
    let branch = match &repo {
        Ok(Some(repo)) => repo.head().map(|head| head.branch),
        _ => Ok(None),
    };
    facts.branch = branch.as_ref().ok().cloned().flatten();
    // One process for every value below; asking git for each took some 25.
    let config = match Listing::read(dir, workdir.is_none(), &SECTIONS) {
        Ok(config) => config,
        Err(error) => {
            facts.error = Some(error.to_string());
            return facts;
        }
    };
    let errors = RefCell::new(Vec::new());
    let record = |key: &str, result: Result<Option<ConfigValue>, String>| {
        result.unwrap_or_else(|error| {
            errors.borrow_mut().push(format!("{key}: {error}"));
            None
        })
    };
    let get = |key: &str| config.get(key).map(ConfigValue::from);
    let boolean = |key: &str| record(key, get_bool(&config, key));
    facts.fetch_prune = boolean("fetch.prune");
    if workdir.is_some() {
        facts.remotes = remotes(config.entries());
        for remote in &facts.remotes {
            if let Some(value) = boolean(&format!("remote.{}.prune", remote.name)) {
                facts.remote_prune.push(value);
            }
        }
    }
    facts.system_files = system_files(dir);
    facts.prune_tags = boolean("fetch.pruneTags")
        .into_iter()
        .chain(
            facts
                .remotes
                .iter()
                .filter_map(|r| boolean(&format!("remote.{}.pruneTags", r.name))),
        )
        .collect();
    let (repo, pull) = match repo {
        Ok(repo) => (
            repo,
            branch.and_then(|branch| canopy_core::pull_config_in(&config, branch.as_deref())),
        ),
        Err(error) => (None, Err(error)),
    };
    match pull {
        Ok(pull) => facts.pull = Some(pull),
        Err(error) => errors
            .borrow_mut()
            .push(format!("Pull configuration: {error}")),
    }
    facts.gpg_sign = boolean("commit.gpgsign");
    facts.gpg_format = get("gpg.format");
    if let Some(w) = workdir
        && facts.signs_commits()
    {
        let missing = repo.map(|r| r.missing_tools()).unwrap_or_default();
        facts.signing = Some(signing_from(
            &get,
            &|program| missing.iter().any(|m| m.program == program),
            &|path| w.join(path).metadata().is_ok(),
        ));
    }
    facts.autostash = ["pull.autoStash", "rebase.autoStash", "merge.autoStash"]
        .into_iter()
        .filter_map(boolean)
        .collect();
    facts.follow_tags = boolean("push.followTags");
    facts.submodule_recurse = boolean("submodule.recurse");
    facts.push_default = get("push.default");
    facts.conflict_style = get("merge.conflictStyle");
    facts.cleanup = get("commit.cleanup");
    facts.initial_branch = get("init.defaultBranch");
    facts.hooks_path = get("core.hooksPath");
    for setting in canopy_core::config::Setting::ALL {
        let value = match setting {
            canopy_core::config::Setting::FetchPrune => facts.fetch_prune.clone(),
            canopy_core::config::Setting::PushFollowTags => facts.follow_tags.clone(),
            canopy_core::config::Setting::SubmoduleRecurse => facts.submodule_recurse.clone(),
            canopy_core::config::Setting::CommitSigning => facts.gpg_sign.clone(),
            canopy_core::config::Setting::SigningFormat => facts.gpg_format.clone(),
            canopy_core::config::Setting::PushDefault => facts.push_default.clone(),
            canopy_core::config::Setting::ConflictStyle => facts.conflict_style.clone(),
            canopy_core::config::Setting::CommitCleanup => facts.cleanup.clone(),
            canopy_core::config::Setting::InitialBranch => facts.initial_branch.clone(),
            canopy_core::config::Setting::FetchPruneTags => facts
                .prune_tags
                .iter()
                .find(|v| v.key.eq_ignore_ascii_case(setting.key()))
                .cloned(),
            canopy_core::config::Setting::PullAutostash
            | canopy_core::config::Setting::RebaseAutostash
            | canopy_core::config::Setting::MergeAutostash => facts
                .autostash
                .iter()
                .find(|v| v.key.eq_ignore_ascii_case(setting.key()))
                .cloned(),
            // These take a boolean or a word (`merges`, `only`, `input`): a spelled-out boolean
            // reads as git reads it, a word stays as written.
            canopy_core::config::Setting::PullRebase
            | canopy_core::config::Setting::PullFastForward
            | canopy_core::config::Setting::Autocrlf => config.get(setting.key()).map(|raw| {
                let plain = plain_bool(raw.value.as_deref());
                let raw = ConfigValue::from(raw);
                mixed_config_value(raw.clone(), setting.values(), || match plain {
                    Some(value) => Some(ConfigValue {
                        value: value.to_string(),
                        ..raw
                    }),
                    None => get_bool(&config, setting.key()).ok().flatten(),
                })
            }),
        };
        facts.values.extend(value);
    }
    for setting in canopy_core::config::Setting::ALL {
        let key = setting.key();
        let failed = errors
            .borrow()
            .iter()
            .any(|e| e.starts_with(&format!("{key}: ")));
        if failed {
            facts.invalid.extend(get(key));
        }
    }
    let edit_scope = if workdir.is_some() {
        canopy_core::identity::Scope::Local
    } else {
        canopy_core::identity::Scope::Global
    };
    match canopy_core::config::read_direct(
        dir,
        edit_scope,
        canopy_core::config::Query::Matching(".*"),
    ) {
        Ok(entries) => {
            facts.direct = entries
                .into_iter()
                .filter(|entry| {
                    canopy_core::config::Setting::ALL
                        .iter()
                        .any(|s| entry.key.eq_ignore_ascii_case(s.key()))
                })
                .map(ConfigValue::from)
                .collect();
        }
        Err(error) => errors
            .borrow_mut()
            .push(format!("Editable configuration: {error}")),
    }
    facts.forget_ignored();
    let errors = errors.into_inner();
    if !errors.is_empty() {
        facts.error = Some(errors.join("\n"));
    }

    facts
}

/// One value as [`read`] finds it: `Ok(None)` when it is not set.
#[cfg(test)]
fn get_value(dir: &Path, scope: &[&str], key: &str) -> Result<Option<ConfigValue>, String> {
    Listing::read(dir, scope.contains(&"--global"), &SECTIONS)
        .map(|config| config.get(key).map(ConfigValue::from))
        .map_err(|e| e.to_string())
}

/// Reads each remote's pruning preference without silently dropping a failed git config read.
#[cfg(test)]
fn remote_prune_values(
    remotes: &[Remote],
    mut get: impl FnMut(&str) -> Result<Option<ConfigValue>, String>,
) -> Result<Vec<ConfigValue>, String> {
    let mut values = Vec::new();
    for remote in remotes {
        let key = format!("remote.{}.prune", remote.name);
        if let Some(value) = get(&key).map_err(|e| format!("{key}: {e}"))? {
            values.push(value);
        }
    }
    Ok(values)
}

/// A boolean key, with the value as git reads it: a key written without `=` is true, one with an
/// empty value false.
fn get_bool(config: &Listing, key: &str) -> Result<Option<ConfigValue>, String> {
    config
        .get_bool(key)
        .map(|entry| entry.map(ConfigValue::from))
        .map_err(|error| error.to_string())
}

/// Preserve canonical values and their source. Asking Git for a boolean on a valid word
/// such as `input` produces a false error; aliases still use Git's boolean parser.
fn mixed_config_value(
    raw: ConfigValue,
    canonical: &[&str],
    normalize_bool: impl FnOnce() -> Option<ConfigValue>,
) -> ConfigValue {
    if canonical.contains(&raw.value.as_str()) {
        return raw;
    }
    normalize_bool().unwrap_or(raw)
}

impl From<Entry> for ConfigValue {
    fn from(entry: Entry) -> Self {
        Self {
            key: entry.key,
            value: entry.value.unwrap_or_default(),
            scope: entry.scope,
            origin: entry.origin,
            file: entry.file,
        }
    }
}

#[cfg(test)]
fn parse_value(
    key: &str,
    out: impl AsRef<[u8]>,
    with_scope: bool,
    dir: &Path,
) -> Option<ConfigValue> {
    canopy_core::config::parse(
        out.as_ref(),
        canopy_core::config::Query::Get(key),
        with_scope,
        dir,
    )
    .into_iter()
    .next_back()
    .map(ConfigValue::from)
}

/// The repository's remotes and their URLs, in configuration order.
fn remotes(entries: &[Entry]) -> Vec<Remote> {
    entries
        .iter()
        .filter_map(|entry| {
            // A name may itself contain dots.
            let name = entry.key.strip_prefix("remote.")?.strip_suffix(".url")?;
            Some(Remote {
                name: name.to_owned(),
                url: entry.value.as_deref()?.trim().to_owned(),
            })
        })
        .collect()
}

/// [`remotes`] of `remote.<name>.url <url>` lines.
#[cfg(test)]
fn parse_remotes(out: &str) -> Vec<Remote> {
    let entries: Vec<Entry> = out
        .lines()
        .filter_map(|line| {
            let (key, url) = line.split_once(' ')?;
            Some(Entry {
                key: key.to_owned(),
                value: Some(url.to_owned()),
                scope: String::new(),
                origin: String::new(),
                file: None,
            })
        })
        .collect();
    remotes(&entries)
}

/// Runs the calling test again in a child process whose git sees no system configuration and a
/// private, empty global one, so the developer's own settings cannot decide the result. True in
/// the child, where the test body runs; false in the parent once the child has passed.
#[cfg(test)]
pub(crate) fn in_isolated_git_env(test: &str) -> bool {
    in_isolated_git_env_with_config(test, "")
}

/// Like `in_isolated_git_env`, with a Git CLI configuration owned by the fixture.
#[cfg(test)]
#[expect(
    clippy::disallowed_methods,
    reason = "the test runs itself again in a child process"
)]
pub(crate) fn in_isolated_git_env_with_config(test: &str, config: &str) -> bool {
    const ISOLATED: &str = "CANOPY_TEST_ISOLATED_GIT";
    if std::env::var_os(ISOLATED).is_some_and(|v| v == test) {
        return true;
    }
    let home = tempfile::tempdir().expect("tempdir");
    let gitconfig = home.path().join("gitconfig");
    std::fs::write(&gitconfig, config).expect("fixture Git configuration");
    // libgit2 does not use GIT_CONFIG_GLOBAL; keep it out of the real profile too.
    std::fs::write(home.path().join(".gitconfig"), "").expect("fixture libgit2 config");
    let xdg_git = home.path().join("git");
    std::fs::create_dir(&xdg_git).expect("fixture XDG config directory");
    std::fs::write(xdg_git.join("config"), "").expect("fixture XDG config");
    let mut child = std::process::Command::new(std::env::current_exe().expect("test binary"));
    for (name, _) in std::env::vars_os() {
        let upper = name.to_string_lossy().to_ascii_uppercase();
        if upper.starts_with("GIT_") || upper == "EMAIL" {
            child.env_remove(name);
        }
    }
    let out = child
        .args([test, "--exact", "--test-threads=1"])
        .env(ISOLATED, test)
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env("GIT_CONFIG_GLOBAL", gitconfig)
        .env("GIT_TERMINAL_PROMPT", "0")
        .env("HOME", home.path())
        .env("USERPROFILE", home.path())
        .env("XDG_CONFIG_HOME", home.path())
        .output()
        .expect("test binary runs");
    let stdout = String::from_utf8_lossy(&out.stdout);
    assert!(
        out.status.success()
            && stdout
                .lines()
                .any(|line| line.starts_with("test result: ok. 1 passed;")),
        "{test} in an isolated git environment:\n{stdout}{}",
        String::from_utf8_lossy(&out.stderr)
    );
    false
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn mixed_canonical_git_values_do_not_run_boolean_normalization() {
        use canopy_core::config::Setting::{Autocrlf, PullFastForward, PullRebase};

        for (setting, value) in [
            (Autocrlf, "input"),
            (PullFastForward, "only"),
            (PullRebase, "merges"),
            (PullRebase, "interactive"),
            (PullRebase, "true"),
            (Autocrlf, "false"),
        ] {
            let raw = ConfigValue {
                key: setting.key().into(),
                value: value.into(),
                scope: "global".into(),
                origin: "file:fixture-include".into(),
                file: Some(PathBuf::from("fixture-include")),
            };
            let mut ran = false;
            let shown = mixed_config_value(raw.clone(), setting.values(), || {
                ran = true;
                None
            });
            assert_eq!(shown, raw);
            assert!(
                !ran,
                "{value} is already canonical; no boolean query is needed"
            );
        }
    }

    #[test]
    fn numeric_git_booleans_show_the_value_git_uses() {
        let dir = tempfile::tempdir().expect("tempdir");
        canopy_core::cli::run(dir.path(), &["init", "-q", "-b", "main"]).expect("init");
        canopy_core::cli::run(dir.path(), &["config", "fetch.prune", "2"]).expect("config");
        let facts = read(Some(dir.path()));
        assert_eq!(facts.error, None);
        assert_eq!(
            facts.fetch_prune.as_ref().and_then(ConfigValue::as_bool),
            Some(true)
        );
    }

    #[test]
    fn an_invalid_boolean_is_reported_instead_of_hidden() {
        let dir = tempfile::tempdir().expect("tempdir");
        canopy_core::cli::run(dir.path(), &["init", "-q", "-b", "main"]).expect("init");
        canopy_core::cli::run(dir.path(), &["config", "fetch.prune", "true"]).expect("config");
        canopy_core::cli::run(dir.path(), &["config", "push.followTags", "invalid"])
            .expect("config");
        let facts = read(Some(dir.path()));
        assert!(
            facts
                .error
                .as_deref()
                .is_some_and(|e| e.contains("push.followTags")),
            "{facts:?}"
        );
    }

    #[test]
    fn a_value_git_refuses_is_kept_as_written_for_its_row() {
        let dir = tempfile::tempdir().expect("tempdir");
        canopy_core::cli::run(dir.path(), &["init", "-q", "-b", "main"]).expect("init");
        canopy_core::cli::run(dir.path(), &["config", "fetch.prune", "maybe"]).expect("config");
        let facts = read(Some(dir.path()));
        assert_eq!(facts.invalid.len(), 1, "{facts:?}");
        assert_eq!(
            (
                facts.invalid[0].key.as_str(),
                facts.invalid[0].value.as_str()
            ),
            ("fetch.prune", "maybe")
        );
        assert!(facts.values.iter().all(|v| v.key != "fetch.prune"));
    }

    #[test]
    fn values_and_where_they_are_set_are_read() {
        let here = Path::new("/work/repo");
        let v = parse_value(
            "pull.rebase",
            "global\0file:/home/ada/.gitconfig\0true\0",
            true,
            here,
        )
        .expect("value");
        assert_eq!(
            (v.scope.as_str(), v.origin.as_str(), v.value.as_str()),
            ("global", "file:/home/ada/.gitconfig", "true")
        );
        assert_eq!(v.as_bool(), Some(true));
        // The last of several values wins, as for git itself.
        let last = parse_value(
            "pull.ff",
            "system\0file:/etc/gitconfig\0true\0local\0file:/work/repo/.git/config\0only\0",
            true,
            here,
        )
        .expect("value");
        assert_eq!(
            (last.scope.as_str(), last.value.as_str()),
            ("local", "only")
        );
        assert_eq!(last.as_bool(), None, "only is not a boolean");
        let old =
            parse_value("fetch.prune", "file:/r/.git/config\0false\0", false, here).expect("value");
        assert_eq!((old.scope.as_str(), old.as_bool()), ("", Some(false)));
        let empty = parse_value("core.x", "local\0file:/r/.git/config\0\0", true, here)
            .expect("an empty value");
        assert_eq!(empty.value, "");
        assert_eq!(parse_value("x", "", true, here), None);
    }

    /// Git prints the repository's own file relative to where it ran; the origin must name the
    /// file wherever Canopy's working directory is.
    #[test]
    fn a_relative_origin_is_resolved_against_the_repository() {
        let here = Path::new("/work/repo");
        let v = parse_value("a.b", "local\0file:.git/config\0x\0", true, here).expect("value");
        assert_eq!(
            Path::new(v.origin.strip_prefix("file:").expect("file origin")),
            here.join(".git/config")
        );
        let command = parse_value("a.b", "command\0command line:\0x\0", true, here).expect("value");
        assert_eq!(command.origin, "command line:");
        let absolute =
            parse_value("a.b", "global\0file:/etc/gitconfig\0x\0", true, here).expect("value");
        assert_eq!(absolute.origin, "file:/etc/gitconfig");
    }

    /// Git prints the local file relative to the worktree root; the reader joins that root.
    #[test]
    fn the_origin_of_a_non_ascii_path_is_the_real_path() -> std::io::Result<()> {
        let root = tempfile::tempdir()?;
        let dir = root.path().join("höme répo");
        std::fs::create_dir(&dir)?;
        canopy_core::cli::run(&dir, &["init", "-q"]).expect("git");
        canopy_core::cli::run(&dir, &["config", "user.signingkey", "ABCDEF12"]).expect("git");
        let found = get_value(&dir, &[], "user.signingkey")
            .expect("read")
            .expect("set");
        assert_eq!(found.scope, "local");
        // Git names the file by its real path, which on Windows may be spelled differently from
        // the temporary folder's (a short 8.3 name, `/`): the same file is what matters.
        let file = Path::new(found.origin.strip_prefix("file:").expect("a file origin"));
        assert!(file.is_absolute(), "{}", found.origin);
        assert_eq!(
            std::fs::canonicalize(file)?,
            std::fs::canonicalize(dir.join(".git/config"))?
        );
        Ok(())
    }

    /// An included file has its non-ASCII origin unquoted by `-z`.
    #[test]
    fn an_included_non_ascii_config_file_is_unquoted() -> std::io::Result<()> {
        let dir = tempfile::tempdir()?;
        canopy_core::cli::run(dir.path(), &["init", "-q", "-b", "main"]).expect("git");
        std::fs::write(dir.path().join(".git/ü.inc"), "[commit]\n gpgsign = true\n")?;
        canopy_core::cli::run(dir.path(), &["config", "include.path", "ü.inc"]).expect("git");
        let found = get_value(dir.path(), &[], "commit.gpgsign")
            .expect("read")
            .expect("set");
        let file = found.file.as_deref().expect("a file");
        assert_eq!(
            std::fs::canonicalize(file)?,
            std::fs::canonicalize(dir.path().join(".git/ü.inc"))?
        );
        assert!(!found.origin.contains('"'), "{}", found.origin);
        Ok(())
    }

    // macOS file systems (APFS, HFS+) refuse a file name that is not UTF-8.
    #[cfg(all(unix, not(target_os = "macos")))]
    #[test]
    fn a_config_file_keeps_non_utf8_path_bytes() -> std::io::Result<()> {
        use std::os::unix::ffi::OsStringExt;

        let root = tempfile::tempdir()?;
        let dir = root
            .path()
            .join(std::ffi::OsString::from_vec(b"bad\xffdir".to_vec()));
        std::fs::create_dir(&dir)?;
        canopy_core::cli::run(&dir, &["init", "-q", "-b", "main"]).expect("git");
        canopy_core::cli::run(&dir, &["config", "commit.gpgsign", "true"]).expect("git");
        let found = get_value(&dir, &[], "commit.gpgsign")
            .expect("read")
            .expect("set");
        assert_eq!(found.file, Some(dir.join(".git/config")));
        Ok(())
    }

    /// A setting that takes a boolean or a word reads as git reads it: `yes` and `1` are `true`,
    /// so the editor can show its row (#230).
    #[test]
    fn a_boolean_spelled_out_is_read_as_the_value_git_uses() {
        // Git converts every value of a key, so another layer's word (`pull.ff = only`) would
        // make the conversion fail.
        if !in_isolated_git_env(
            "repo_config::tests::a_boolean_spelled_out_is_read_as_the_value_git_uses",
        ) {
            return;
        }
        // Each key has a repository and a thread of its own, since every read starts git processes.
        // The words of the keys before it are set there too.
        let check = |before: &[(&str, &str)], key: &str, cases: [(&str, &str); 3]| {
            let dir = tempfile::tempdir().expect("tempdir");
            let git = |args: &[&str]| {
                canopy_core::cli::run(dir.path(), args).expect("git");
            };
            git(&["init", "-q", "-b", "main"]);
            for (key, word) in before {
                git(&["config", "--local", key, word]);
            }
            for (written, shown) in cases {
                git(&["config", "--local", key, written]);
                let facts = read(Some(dir.path()));
                assert_eq!(facts.error, None, "{key} = {written}");
                let value = facts
                    .values
                    .iter()
                    .find(|v| v.key.eq_ignore_ascii_case(key))
                    .map(|v| v.value.as_str());
                assert_eq!(value, Some(shown), "{key} = {written}");
            }
        };
        let words = [("pull.rebase", "merges"), ("pull.ff", "only")];
        std::thread::scope(|scope| {
            scope.spawn(|| {
                let cases = [("1", "true"), ("off", "false"), ("merges", "merges")];
                check(&[], "pull.rebase", cases);
            });
            scope.spawn(|| {
                let cases = [("yes", "true"), ("no", "false"), ("only", "only")];
                check(&words[..1], "pull.ff", cases);
            });
            scope.spawn(|| {
                let cases = [("on", "true"), ("0", "false"), ("input", "input")];
                check(&words, "core.autocrlf", cases);
            });
        });
    }

    #[test]
    fn signing_key_labels_hide_key_material_and_empty_names() {
        assert_eq!(key_label("/"), None);
        assert_eq!(key_label("\\"), None);
        let label = key_label("ecdsa-sha2-nistp256 AAAAprivate-public-key-data").expect("label");
        assert!(!label.contains("AAAA"), "{label}");
    }

    #[test]
    fn remote_prune_reader_exposes_git_config_failures() {
        let remotes = [
            Remote {
                name: "origin".into(),
                url: "https://example.com/o".into(),
            },
            Remote {
                name: "mirror".into(),
                url: "https://example.com/m".into(),
            },
        ];
        let error = remote_prune_values(&remotes, |key| {
            if key == "remote.mirror.prune" {
                Err("invalid configuration".into())
            } else {
                Ok(None)
            }
        })
        .expect_err("a failed config read must reach the user");
        assert!(error.contains("remote.mirror.prune"), "{error}");
        assert!(error.contains("invalid configuration"), "{error}");
    }

    #[test]
    fn remote_names_may_contain_dots() {
        let remotes = parse_remotes(
            "remote.origin.url git@github.com:o/r.git\nremote.team.mirror.url https://example.com/r.git\n",
        );
        assert_eq!(
            remotes,
            [
                Remote {
                    name: "origin".into(),
                    url: "git@github.com:o/r.git".into()
                },
                Remote {
                    name: "team.mirror".into(),
                    url: "https://example.com/r.git".into()
                }
            ]
        );
    }

    /// Runs git in a temporary repository whose configuration this test owns.
    #[test]
    fn a_repository_s_configuration_is_read_with_its_branch() -> std::io::Result<()> {
        let dir = tempfile::tempdir()?;
        let git = |args: &[&str]| {
            canopy_core::cli::run(dir.path(), args).expect("git");
        };
        git(&["init", "-q", "-b", "trunk"]);
        git(&["config", "pull.rebase", "false"]);
        git(&["config", "branch.trunk.rebase", "true"]);
        // Read after any global pull.ff=only, so the developer's configuration cannot decide.
        git(&["config", "pull.ff", "true"]);
        git(&["config", "fetch.prune", "true"]);
        git(&["remote", "add", "origin", "https://example.com/o/r.git"]);
        git(&["remote", "add", "mirror", "https://example.com/m/r.git"]);
        git(&["config", "remote.mirror.prune", "false"]);
        git(&["config", "remote.mirror.pruneTags", "true"]);
        git(&["config", "merge.autoStash", "false"]);
        git(&["config", "push.default", "current"]);
        git(&["config", "commit.cleanup", "strip"]);
        let facts = read(Some(dir.path()));
        assert_eq!(facts.error, None);
        assert_eq!(facts.branch.as_deref(), Some("trunk"));
        let pull = facts.pull.as_ref().expect("read");
        assert_eq!(
            pull.strategy,
            Some(canopy_core::PullStrategy::Rebase),
            "the branch's own setting comes before pull.rebase"
        );
        assert_eq!(pull.sources[0].key, "branch.trunk.rebase");
        assert_eq!(
            facts.fetch_prune.as_ref().and_then(ConfigValue::as_bool),
            Some(true)
        );
        assert_eq!(facts.remotes.len(), 2);
        assert_eq!(facts.remotes[0].url, "https://example.com/o/r.git");
        let [mirror] = facts.remote_prune.as_slice() else {
            panic!(
                "only the mirror sets its own pruning: {:?}",
                facts.remote_prune
            );
        };
        assert_eq!(
            (mirror.key.as_str(), mirror.as_bool()),
            ("remote.mirror.prune", Some(false))
        );
        let value = |values: &[ConfigValue], key: &str| {
            values
                .iter()
                .find(|v| v.key == key)
                .map(|v| v.value.clone())
        };
        assert_eq!(
            value(&facts.prune_tags, "remote.mirror.pruneTags").as_deref(),
            Some("true")
        );
        assert_eq!(
            value(&facts.autostash, "merge.autoStash").as_deref(),
            Some("false")
        );
        assert_eq!(
            facts.push_default.as_ref().map(|v| v.value.as_str()),
            Some("current")
        );
        assert_eq!(
            facts.cleanup.as_ref().map(|v| v.value.as_str()),
            Some("strip")
        );
        Ok(())
    }

    /// A key with no `=` is true to git, one with an empty value false; read as git reads them.
    #[test]
    fn a_key_without_a_value_is_true_as_git_reads_it() -> std::io::Result<()> {
        let dir = tempfile::tempdir()?;
        let git = |args: &[&str]| canopy_core::cli::run(dir.path(), args).expect("git");
        git(&["init", "-q"]);
        let config = dir.path().join(".git").join("config");
        let mut text = std::fs::read_to_string(&config)?;
        text.push_str("[fetch]\n\tprune\n[commit]\n\tgpgsign\n");
        std::fs::write(&config, &text)?;
        let facts = read(Some(dir.path()));
        assert_eq!(
            git(&["config", "--bool", "--get", "fetch.prune"]).trim(),
            "true"
        );
        assert_eq!(
            facts.fetch_prune.as_ref().and_then(ConfigValue::as_bool),
            Some(true)
        );
        assert!(facts.signs_commits());

        text.push_str("[fetch]\n\tprune =\n");
        std::fs::write(&config, &text)?;
        let facts = read(Some(dir.path()));
        assert_eq!(
            git(&["config", "--bool", "--get", "fetch.prune"]).trim(),
            "false"
        );
        assert_eq!(
            facts.fetch_prune.as_ref().and_then(ConfigValue::as_bool),
            Some(false)
        );
        Ok(())
    }

    fn values(pairs: &[(&str, &str)]) -> impl Fn(&str) -> Option<ConfigValue> + use<> {
        let map: std::collections::HashMap<String, String> = pairs
            .iter()
            .map(|(k, v)| ((*k).to_owned(), (*v).to_owned()))
            .collect();
        move |key| {
            map.get(key).map(|value| ConfigValue {
                key: key.to_owned(),
                value: value.clone(),
                scope: "global".into(),
                origin: "file:/home/ada/.gitconfig".into(),
                file: Some(PathBuf::from("/home/ada/.gitconfig")),
            })
        }
    }

    #[test]
    fn openpgp_signing_names_its_program_and_needs_no_key() {
        let signing = signing_from(&values(&[]), &|_| false, &|_| false);
        assert_eq!(signing.format_label(), "OpenPGP");
        assert_eq!(signing.program, "gpg");
        assert_eq!((signing.key.as_deref(), signing.problem), (None, None));

        let configured = values(&[
            ("user.signingkey", "3AA5C34371567BD2"),
            ("gpg.program", "gpg2"),
        ]);
        let signing = signing_from(&configured, &|_| false, &|_| false);
        assert_eq!(signing.program, "gpg2");
        assert_eq!(signing.key.as_deref(), Some("3AA5C34371567BD2"));

        let own = values(&[("gpg.program", "gpg2"), ("gpg.openpgp.program", "gpg-new")]);
        assert_eq!(
            signing_from(&own, &|_| false, &|_| false).program,
            "gpg-new"
        );
    }

    #[test]
    fn a_long_fingerprint_is_shortened() {
        let fingerprint = "0123456789ABCDEF0123456789ABCDEF3AA5C34371567BD2";
        let signing = signing_from(
            &values(&[("user.signingkey", fingerprint)]),
            &|_| false,
            &|_| false,
        );
        assert_eq!(signing.key.as_deref(), Some("…3AA5C34371567BD2"));
    }

    #[test]
    fn ssh_signing_checks_the_key_file_and_never_shows_an_inline_key() {
        let ssh = |key: &'static str| values(&[("gpg.format", "ssh"), ("user.signingkey", key)]);
        let signing = signing_from(&ssh("/home/ada/.ssh/id_ed25519.pub"), &|_| false, &|_| true);
        assert_eq!(signing.format_label(), "SSH");
        assert_eq!(signing.program, "ssh-keygen");
        assert_eq!(signing.key.as_deref(), Some("id_ed25519.pub"));
        assert_eq!(signing.problem, None);

        let signing = signing_from(&ssh("/home/ada/.ssh/id_ed25519.pub"), &|_| false, &|_| {
            false
        });
        assert_eq!(signing.problem, Some(SigningProblem::KeyFileMissing));

        let inline = "ssh-ed25519 AAAAC3NzaC1lZDI1NTE5AAAAIsecret";
        let signing = signing_from(&ssh(inline), &|_| false, &|_| false);
        assert_eq!(signing.problem, None, "an inline key is not a file");
        let shown = signing.key.as_deref().expect("label");
        assert!(!shown.contains("AAAA"), "{shown}");
        assert!(
            !format!("{signing:?}").contains("AAAA"),
            "the key is not kept at all"
        );

        let none = values(&[("gpg.format", "ssh")]);
        assert_eq!(
            signing_from(&none, &|_| false, &|_| false).problem,
            Some(SigningProblem::KeyNotSet)
        );
        let command = values(&[
            ("gpg.format", "ssh"),
            ("gpg.ssh.defaultKeyCommand", "ssh-add -L"),
        ]);
        assert_eq!(signing_from(&command, &|_| false, &|_| false).problem, None);
    }

    /// Git takes only `key::` and `ssh-` as a literal key; any other value is a path, so a
    /// relative one is looked for where git runs and a Windows one names its file.
    #[test]
    fn a_key_is_inline_only_as_git_reads_it() {
        assert!(inline_ssh_key("key::ssh-ed25519 AAAA") && inline_ssh_key("ssh-ed25519 AAAA"));
        for path in [
            "ecdsa-sha2-nistp256 AAAA",
            "sk-ssh-ed25519@openssh.com AAAA",
            "id.pub",
        ] {
            assert!(!inline_ssh_key(path), "{path}");
        }
        assert_eq!(
            key_label(r"C:\Users\ada\.ssh\id_ed25519.pub").as_deref(),
            Some("id_ed25519.pub")
        );
        assert_eq!(key_label("~/.ssh/id.pub").as_deref(), Some("id.pub"));

        let ssh = values(&[("gpg.format", "ssh"), ("user.signingkey", "keys/id.pub")]);
        let seen = RefCell::new(None);
        let signing = signing_from(&ssh, &|_| false, &|p| {
            *seen.borrow_mut() = Some(p.to_path_buf());
            false
        });
        assert_eq!(seen.into_inner().as_deref(), Some(Path::new("keys/id.pub")));
        assert_eq!(signing.problem, Some(SigningProblem::KeyFileMissing));
        let user = values(&[("gpg.format", "ssh"), ("user.signingkey", "~bob/id.pub")]);
        assert_eq!(signing_from(&user, &|_| false, &|_| false).problem, None);
    }

    /// A relative key path is checked in the repository, not where Canopy happens to run.
    #[test]
    fn a_relative_key_file_is_looked_for_in_the_repository() -> std::io::Result<()> {
        let dir = tempfile::tempdir()?;
        let git = |args: &[&str]| {
            canopy_core::cli::run(dir.path(), args).expect("git");
        };
        git(&["init", "-q"]);
        git(&["config", "commit.gpgsign", "true"]);
        git(&["config", "gpg.format", "ssh"]);
        git(&["config", "gpg.ssh.program", "git"]);
        git(&["config", "user.signingkey", "keys/id.pub"]);
        let signing = read(Some(dir.path())).signing.expect("signing is on");
        assert_eq!(signing.problem, Some(SigningProblem::KeyFileMissing));
        std::fs::create_dir(dir.path().join("keys"))?;
        std::fs::write(dir.path().join("keys/id.pub"), "ssh-ed25519 AAAA\n")?;
        let signing = read(Some(dir.path())).signing.expect("signing is on");
        assert_eq!(signing.problem, None);
        assert_eq!(signing.key.as_deref(), Some("id.pub"));
        Ok(())
    }

    #[test]
    fn x509_signing_uses_gpgsm_and_an_unknown_format_is_a_problem() {
        let x509 = values(&[("gpg.format", "x509")]);
        let signing = signing_from(&x509, &|_| false, &|_| false);
        assert_eq!(signing.format_label(), "X.509");
        assert_eq!(signing.program, "gpgsm");

        // Git compares the format exactly: `X509` and an empty value are errors in git itself.
        for odd in ["pgp", "X509", "SSH", "OpenPGP", ""] {
            let config = values(&[("gpg.format", odd)]);
            let signing = signing_from(&config, &|_| false, &|_| false);
            assert_eq!(
                signing.problem,
                Some(SigningProblem::UnknownFormat),
                "{odd:?}"
            );
            assert_eq!(signing.format, odd);
        }
    }

    #[test]
    fn a_missing_program_is_the_first_problem() {
        let config = values(&[("gpg.format", "ssh")]);
        let signing = signing_from(&config, &|p| p == "ssh-keygen", &|_| false);
        assert_eq!(signing.problem, Some(SigningProblem::ProgramMissing));
    }

    #[test]
    fn signing_is_read_only_while_commits_are_signed() -> std::io::Result<()> {
        let dir = tempfile::tempdir()?;
        let git = |args: &[&str]| {
            canopy_core::cli::run(dir.path(), args).expect("git");
        };
        git(&["init", "-q"]);
        // Read after any global signing configuration, so the developer's cannot decide.
        git(&["config", "commit.gpgsign", "false"]);
        assert_eq!(read(Some(dir.path())).signing, None);

        git(&["config", "commit.gpgsign", "true"]);
        git(&["config", "gpg.format", "ssh"]);
        git(&["config", "gpg.ssh.program", "canopy-no-such-signer"]);
        git(&["config", "user.signingkey", "key::ssh-ed25519 AAAA"]);
        let facts = read(Some(dir.path()));
        let signing = facts.signing.expect("signing is on");
        assert_eq!(signing.format_label(), "SSH");
        assert_eq!(signing.program, "canopy-no-such-signer");
        assert_eq!(signing.problem, Some(SigningProblem::ProgramMissing));
        Ok(())
    }

    /// The most git processes one read may start in a repository with one remote (#457).
    const READ_PROCESSES: usize = 8;

    /// Git's own tracing writes one file for each process it starts into the folder that the
    /// global configuration names, so the count covers whatever a read runs.
    #[test]
    fn one_read_starts_few_git_processes() -> std::io::Result<()> {
        let traces = tempfile::tempdir()?;
        // Git takes `/` on every platform; a `\` would start an escape.
        let target = traces.path().display().to_string().replace('\\', "/");
        let trace = format!("[trace2]\n\teventTarget = \"{target}\"\n");
        if !in_isolated_git_env_with_config(
            "repo_config::tests::one_read_starts_few_git_processes",
            &trace,
        ) {
            return Ok(());
        }
        let dir = tempfile::tempdir()?;
        let git = |args: &[&str]| canopy_core::cli::run(dir.path(), args).expect("git");
        git(&["init", "-q", "-b", "main"]);
        git(&["remote", "add", "origin", "https://example.com/o/r.git"]);
        git(&["config", "remote.origin.prune", "yes"]);
        git(&["config", "pull.rebase", "on"]);
        let target = git(&["config", "--global", "--get", "trace2.eventTarget"]);
        let started = || std::fs::read_dir(target.trim()).map(Iterator::count);
        for workdir in [Some(dir.path()), None] {
            let before = started()?;
            let facts = read(workdir);
            assert_eq!(facts.error, None);
            let processes = started()? - before;
            assert!(
                (1..=READ_PROCESSES).contains(&processes),
                "{processes} git processes for {workdir:?}"
            );
        }
        Ok(())
    }

    /// Every value is the one `git config --get` reports, with its scope and file, whichever
    /// file sets it.
    #[test]
    fn values_match_git_config_get() -> std::io::Result<()> {
        if !in_isolated_git_env_with_config(
            "repo_config::tests::values_match_git_config_get",
            "[pull]\n\trebase = merges\n\tff = only\n[push]\n\tdefault = simple\n\
             [merge]\n\tconflictStyle = diff3\n[fetch]\n\tprune = maybe\n\
             [commit]\n\tcleanup = strip\n",
        ) {
            return Ok(());
        }
        let root = tempfile::tempdir()?;
        let dir = root.path().join("höme répo");
        std::fs::create_dir(&dir)?;
        let git = |args: &[&str]| canopy_core::cli::run(&dir, args).expect("git");
        git(&["init", "-q", "-b", "main"]);
        std::fs::write(
            dir.join(".git/shared.inc"),
            "[push]\n\tfollowTags = on\n\tdefault = current\n[rebase]\n\tautoStash = 2\n",
        )?;
        std::fs::write(
            dir.join(".git/branch.inc"),
            "[merge]\n\tconflictStyle = zdiff3\n",
        )?;
        std::fs::write(
            dir.join(".git/other.inc"),
            "[commit]\n\tcleanup = verbatim\n",
        )?;
        let config = dir.join(".git/config");
        let mut text = std::fs::read_to_string(&config)?;
        text.push_str(
            "[include]\n\tpath = shared.inc\n\
             [includeIf \"onbranch:main\"]\n\tpath = branch.inc\n\
             [includeIf \"onbranch:other\"]\n\tpath = other.inc\n\
             [pull]\n\tff = false\n\tff = true\n\
             [submodule]\n\trecurse\n[merge]\n\tautoStash =\n\
             [init]\n\tdefaultBranch = tr=unk\n[core]\n\thooksPath = ~/hooks\n\
             [remote \"Team.Mirror\"]\n\turl = https://example.com/m.git\n\tpruneTags = 0\n",
        );
        std::fs::write(&config, text)?;

        let facts = read(Some(&dir));
        // One spelling for both: the temporary folder may be reached through a link or a short name.
        let real = |file: PathBuf| std::fs::canonicalize(&file).unwrap_or(file);
        let shown = |v: &ConfigValue| (v.value.clone(), v.scope.clone(), v.file.clone().map(real));
        let asked = |key: &str, boolean: bool| {
            let mut args = vec!["config", "-z", "--show-origin", "--show-scope"];
            args.extend(boolean.then_some("--type=bool"));
            args.extend(["--get", key]);
            let out = canopy_core::cli::run_unchecked(&dir, &args).expect("git");
            (out.code == Some(0)).then(|| {
                let fields: Vec<_> = out.stdout.split(|b| *b == 0).collect();
                let text = |at: usize| String::from_utf8_lossy(fields[at]).into_owned();
                let file = text(1)
                    .strip_prefix("file:")
                    .map(|file| real(dir.join(file)));
                (text(2), text(0), file)
            })
        };
        let words = [
            "pull.rebase",
            "pull.ff",
            "push.default",
            "merge.conflictStyle",
            "init.defaultBranch",
            "commit.cleanup",
            "core.autocrlf",
            "gpg.format",
        ];
        for setting in canopy_core::config::Setting::ALL {
            let key = setting.key();
            let read = facts.values.iter().find(|v| v.key == key).map(shown);
            assert_eq!(read, asked(key, !words.contains(&key)), "{key}");
        }
        assert_eq!(
            facts.hooks_path.as_ref().map(shown),
            asked("core.hooksPath", false)
        );
        let mirror = "remote.Team.Mirror.pruneTags";
        assert_eq!(
            facts.prune_tags.iter().map(shown).next(),
            asked(mirror, true)
        );
        assert_eq!(facts.remotes[0].name, "Team.Mirror");

        // The invalid boolean, in the global file, is reported in git's words for its own setting.
        assert_eq!(asked("fetch.prune", true), None);
        assert_eq!(
            facts.invalid.iter().map(shown).collect::<Vec<_>>(),
            asked("fetch.prune", false).into_iter().collect::<Vec<_>>()
        );
        let error = facts.error.expect("fetch.prune is invalid");
        assert!(
            error.starts_with("fetch.prune: ") && error.contains("maybe"),
            "{error}"
        );
        assert_eq!(error.lines().count(), 1, "{error}");
        Ok(())
    }
}
