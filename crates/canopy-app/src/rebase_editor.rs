//! Canopy as git's editor while it runs a commit plan.
//!
//! `canopy_core` prepares the plan and the messages and has git run this executable as
//! `canopy --rebase-editor <file>` (see [`canopy_core::set_rebase_editor`]). That process copies
//! the prepared text into the file git named and exits. It opens no window or connection and starts
//! no program.

use std::ffi::OsString;
use std::path::{Path, PathBuf};

/// The argument git's editor command carries, which tells this apart from a credential prompt.
const ARG: &str = "--rebase-editor";

/// Registers this executable as the editor of commit plans.
pub fn register() {
    match std::env::current_exe() {
        Ok(program) => {
            let editor = canopy_core::RebaseEditor { program, args: ARG };
            canopy_core::set_rebase_editor(Some(editor));
        }
        Err(e) => {
            tracing::warn!("commits cannot be edited: cannot locate the Canopy executable: {e}");
        }
    }
}

/// The prepared plan and git's file, when git started this process as its editor.
pub fn request() -> Option<(PathBuf, PathBuf)> {
    parse(
        std::env::args_os().skip(1),
        std::env::var_os(canopy_core::REBASE_PLAN_ENV),
    )
}

fn parse(
    mut args: impl Iterator<Item = OsString>,
    plan: Option<OsString>,
) -> Option<(PathBuf, PathBuf)> {
    let (first, file) = (args.next()?, args.next()?);
    (first == ARG && args.next().is_none()).then_some((plan?.into(), file.into()))
}

/// Answers git and returns the process's exit code: anything but 0 makes git stop.
#[expect(
    clippy::print_stderr,
    reason = "git passes its editor's standard error on, and Canopy shows it"
)]
pub fn run(plan: &Path, file: &Path) -> i32 {
    match canopy_core::edit_rebase_file(plan, file) {
        Ok(()) => 0,
        Err(e) => {
            eprintln!("canopy: {e}");
            1
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Git's editor in the tests that run a plan: this binary, answering for git's file.
    #[test]
    fn the_editor() {
        let Some(plan) = std::env::var_os(canopy_core::REBASE_PLAN_ENV) else {
            return;
        };
        let file = std::env::args_os().next_back().expect("git's file");
        assert_eq!(run(Path::new(&plan), Path::new(&file)), 0);
    }

    #[test]
    fn only_gits_editor_command_with_a_plan_is_a_request() {
        let ask = |args: &[&str], plan: Option<&str>| {
            parse(args.iter().map(OsString::from), plan.map(OsString::from))
        };
        assert_eq!(
            ask(&[ARG, "todo"], Some("plan")),
            Some(("plan".into(), "todo".into()))
        );
        assert_eq!(ask(&[ARG, "todo"], None), None);
        assert_eq!(ask(&[ARG], Some("plan")), None);
        assert_eq!(ask(&[ARG, "todo", "more"], Some("plan")), None);
        // A credential prompt during the rebase carries the same environment.
        assert_eq!(ask(&["Password for 'x':"], Some("plan")), None);
    }
}
