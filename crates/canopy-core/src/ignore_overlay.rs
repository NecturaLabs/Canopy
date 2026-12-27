//! Mirrors Git's effective excludes file into just the libgit2 handle that reads it.

use std::time::Duration;

use git2::Repository;

use crate::{Error, Result, cli, ignore::effective_global_excludes};

const CONFIG_LIMIT: Duration = Duration::from_secs(10);

/// A temporary configuration with only the excludes path, kept with the handle it was given to.
///
/// libgit2 reads it for as long as the repository handle lives. It is not a copy of the user's
/// global configuration.
#[derive(Debug)]
pub struct ExcludesOverlay(tempfile::TempDir);

/// Has `repo` ignore what git ignores when `GIT_CONFIG_GLOBAL` names another configuration.
///
/// libgit2 does not read that variable. Keep the result as long as `repo`; `None` when there is
/// nothing to mirror or git could not say.
#[must_use]
pub fn follow_git_excludes(repo: &Repository) -> Option<ExcludesOverlay> {
    std::env::var_os("GIT_CONFIG_GLOBAL")?;
    ExcludesOverlay::install(repo)
        .inspect_err(|e| tracing::debug!(error = %e, "could not apply git's global excludes file"))
        .ok()
}

impl ExcludesOverlay {
    fn install(repo: &Repository) -> Result<Self> {
        let workdir = repo.workdir().ok_or(Error::Bare)?;
        // An empty value turns the file off for libgit2 too.
        let excludes = effective_global_excludes(workdir)?.unwrap_or_default();
        let overlay = Self(tempfile::tempdir()?);
        let mut cmd = cli::command(Some(workdir));
        cmd.args(["config", "--file"])
            .arg(overlay.0.path().join("gitconfig"))
            .arg("--")
            .arg("core.excludesFile")
            .arg(&excludes);
        let out = cli::output_within(cmd, &[], CONFIG_LIMIT)?;
        if out.code != Some(0) {
            return Err(out.error(&["config"]));
        }
        overlay.apply(repo)?;
        Ok(overlay)
    }

    pub(crate) fn apply(&self, repo: &Repository) -> Result<()> {
        let mut config = repo.config()?;
        config.add_file(
            &self.0.path().join("gitconfig"),
            git2::ConfigLevel::App,
            false,
        )?;
        repo.set_config(&config)?;
        Ok(())
    }
}
