//! Mirrors Git's effective excludes file into just the libgit2 handle that reads it.

use std::time::Duration;

use crate::{Repo, Result, cli, ignore::effective_global_excludes};

const CONFIG_LIMIT: Duration = Duration::from_secs(10);

/// The backend reads this file throughout the lifetime of the repository handle.
/// It contains only the excludes path, not a copy of the user's global configuration.
pub(crate) struct ExcludesOverlay(tempfile::TempDir);

impl ExcludesOverlay {
    pub(crate) fn install(repo: &Repo) -> Result<Self> {
        let excludes = effective_global_excludes(repo.workdir())?;
        let overlay = Self(tempfile::tempdir()?);
        let mut cmd = cli::command(Some(repo.workdir()));
        cmd.args(["config", "--file"])
            .arg(overlay.0.path().join("gitconfig"))
            .arg("--")
            .arg("core.excludesFile")
            .arg(&excludes);
        let out = cli::output_within(cmd, &[], CONFIG_LIMIT)?;
        if out.code != Some(0) {
            return Err(out.error(&["config"]));
        }
        overlay.apply(repo.git())?;
        Ok(overlay)
    }

    pub(crate) fn apply(&self, repo: &git2::Repository) -> Result<()> {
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
