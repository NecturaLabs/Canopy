//! Runs a reviewed commit plan with `git rebase -i`.
//!
//! Every other git command gets editors that change nothing (`cli::apply_env`). This one needs git
//! to take Canopy's plan and messages instead of its own, so git runs Canopy's executable as its
//! sequence and message editor ([`RebaseEditor`]). That process ([`edit_rebase_file`]) copies a
//! prepared file over the one git names, and starts nothing. The command git hands to the shell is
//! a constant: the program is named by an environment variable, and nothing from the repository
//! is part of it.
//!
//! The plan is kept in `canopy-rebase` in the worktree's Git directory until the rebase ends, so
//! messages still apply after the rebase stopped on conflicts and was continued. A mark in git's
//! own folder for the rebase says the plan is that rebase's: git removes the folder when the
//! rebase ends in any way, so a plan left behind is never taken for a later one's.

use std::ffi::OsStr;
use std::fmt::Write as _;
use std::path::{Path, PathBuf};
use std::sync::{OnceLock, PoisonError, RwLock};

use crate::{
    Error, Oid, PlanAction, PreparedRebasePlan, RangeStart, RebaseMessageTarget,
    RebaseReadinessError, RebaseReadinessRequest, Repo, RepoState, Result, cli, short_id,
};

/// Tells the editor process where the prepared plan is.
pub const PLAN_ENV: &str = "CANOPY_REBASE_PLAN";
/// Names the program in the constant editor command.
const PROGRAM_ENV: &str = "CANOPY_REBASE_EDITOR";
/// The prepared plan's folder in the worktree's Git directory.
const PLAN_DIR: &str = "canopy-rebase";
/// Git's own state of an interactive rebase, beside [`PLAN_DIR`].
const GIT_STATE_DIR: &str = "rebase-merge";
/// The file name git gives a sequence editor.
const TODO_FILE: &str = "git-rebase-todo";
/// The file name git gives the editor of a commit's message.
const MESSAGE_FILE: &str = "COMMIT_EDITMSG";
/// The branch and tip a plan was made for, in git's `rebase-merge` and in Canopy's folder.
const HEAD_NAME: &str = "head-name";
const ORIG_HEAD: &str = "orig-head";
/// The mark in [`GIT_STATE_DIR`] of a rebase that runs the plan beside it.
const PLAN_MARK: &str = "canopy-plan";
/// The prepared sequence, the comment character, the planned messages and the messages the
/// commits had, both by commit ID.
const PLAN_TODO: &str = "todo";
const PLAN_COMMENT: &str = "comment";
const PLAN_MESSAGES: &str = "messages";
const PLAN_ORIGINALS: &str = "originals";
/// Characters git may use to mark comment lines, its own default first.
const COMMENT_CHARS: [char; 10] = ['#', ';', '@', '!', '$', '%', '^', '&', '|', ':'];

/// The program git runs to fetch the prepared plan and messages.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RebaseEditor {
    /// The executable, which calls [`edit_rebase_file`] with the last argument it is given.
    pub program: PathBuf,
    /// Shell words put before the file's name. Constant, so it never needs quoting.
    pub args: &'static str,
}

fn editor_slot() -> &'static RwLock<Option<RebaseEditor>> {
    static SLOT: OnceLock<RwLock<Option<RebaseEditor>>> = OnceLock::new();
    SLOT.get_or_init(|| RwLock::new(None))
}

/// Registers the program that hands git a prepared plan, process-wide.
pub fn set_rebase_editor(editor: Option<RebaseEditor>) {
    *editor_slot()
        .write()
        .unwrap_or_else(PoisonError::into_inner) = editor;
}

/// Replaces `file`, which git asks to have edited, by what the plan in `plan` holds for it.
///
/// The sequence is handed over only when git is rebasing the branch and tip the plan was made for;
/// an error makes git give up before it changes anything. A message the plan does not name loses
/// only the comments git put in it, and so does the message of a commit in another repository (a
/// hook that makes one inherits the editor and the settings). No other file is changed.
pub fn edit_rebase_file(plan: &Path, file: &Path) -> Result<()> {
    let git_dir = plan
        .parent()
        .ok_or_else(|| Error::invalid("The commit plan has no Git directory."))?;
    let state = git_dir.join(GIT_STATE_DIR);
    let within = |dir: &Path| {
        let folder = file.parent().and_then(|folder| folder.canonicalize().ok());
        folder.is_some() && folder == dir.canonicalize().ok()
    };
    if within(&state) && file.file_name() == Some(OsStr::new(TODO_FILE)) {
        if !made_for(plan, &state) {
            return Err(Error::invalid(
                "The branch changed after the plan was checked.",
            ));
        }
        std::fs::copy(plan.join(PLAN_TODO), file)?;
        std::fs::write(state.join(PLAN_MARK), "")?;
        return Ok(());
    }
    if !state.join(PLAN_MARK).is_file() {
        return Ok(());
    }
    let comment = std::fs::read(plan.join(PLAN_COMMENT))?;
    if !(within(git_dir) || within(&state)) {
        if file.file_name() == Some(OsStr::new(MESSAGE_FILE))
            && let Some(text) = without_comments(&std::fs::read(file)?, &comment)
        {
            std::fs::write(file, text)?;
        }
        return Ok(());
    }
    let done = std::fs::read_to_string(state.join("done"))?;
    let current = done
        .lines()
        .rfind(|line| !line.trim().is_empty())
        .and_then(|line| line.split_whitespace().nth(1))
        .and_then(|id| Oid::from_str(id).ok());
    if let Some(oid) = current {
        let message = plan.join(PLAN_MESSAGES).join(oid.to_string());
        if message.is_file() {
            std::fs::copy(message, file)?;
            return Ok(());
        }
    }
    if let Some(text) = without_comments(&std::fs::read(file)?, &comment) {
        let original = original_of(plan, current, &text, &comment)?;
        std::fs::write(file, original.unwrap_or(text))?;
    }
    Ok(())
}

/// `message` without the lines that start with `comment` and the blank lines they stood between;
/// `None` when it has no such line.
fn without_comments(message: &[u8], comment: &[u8]) -> Option<Vec<u8>> {
    let lines = || message.split_inclusive(|&byte| byte == b'\n');
    if comment.is_empty() || !lines().any(|line| line.starts_with(comment)) {
        return None;
    }
    let kept: Vec<u8> = lines()
        .filter(|line| !line.starts_with(comment))
        .flatten()
        .copied()
        .collect();
    let mut text = without_blank_ends(&kept).to_vec();
    text.push(b'\n');
    Some(text)
}

/// `text` without its leading and trailing blank lines.
fn without_blank_ends(text: &[u8]) -> &[u8] {
    let blank = |line: &&[u8]| line.trim_ascii().is_empty();
    let lines = || text.split_inclusive(|&byte| byte == b'\n');
    let start: usize = lines().take_while(blank).map(<[u8]>::len).sum();
    let end = text.trim_ascii_end().len();
    text.get(start..end).unwrap_or_default()
}

/// The message a commit of this rebase had, byte for byte, when `text` is that message but for
/// lines that look like git's comments and the white space around it. `current`, the commit git is
/// at, goes first: two messages may differ in no more than that.
fn original_of(
    plan: &Path,
    current: Option<Oid>,
    text: &[u8],
    comment: &[u8],
) -> Result<Option<Vec<u8>>> {
    let dir = plan.join(PLAN_ORIGINALS);
    let own = current
        .map(|oid| dir.join(oid.to_string()))
        .filter(|path| path.is_file());
    let others = std::fs::read_dir(&dir)?.collect::<std::io::Result<Vec<_>>>()?;
    for path in own
        .into_iter()
        .chain(others.iter().map(std::fs::DirEntry::path))
    {
        let original = std::fs::read(path)?;
        let bare = without_comments(&original, comment).unwrap_or_else(|| original.clone());
        if without_blank_ends(&bare) == without_blank_ends(text) {
            return Ok(Some(original));
        }
    }
    Ok(None)
}

/// Whether the plan in `plan` was made for the branch and tip of the rebase git keeps in `state`.
fn made_for(plan: &Path, state: &Path) -> bool {
    [HEAD_NAME, ORIG_HEAD].iter().all(|name| {
        let read = |dir: &Path| {
            std::fs::read(dir.join(name))
                .ok()
                .map(|bytes| bytes.trim_ascii().to_vec())
        };
        read(plan).is_some_and(|ours| Some(ours) == read(state))
    })
}

/// The ref that keeps the tip `branch` had before its last commit edit. One name for each branch,
/// with no folders in it: `a` and, once that is deleted, `a/b` must both have room.
pub fn before_edit_ref(branch: &str) -> String {
    let name = branch.replace('%', "%25").replace('/', "%2F");
    format!("refs/canopy/before-edit/{name}")
}

impl Repo {
    /// Checks `request` again and rewrites the branch as it plans, stashing uncommitted changes
    /// around it when [`crate::GitOptions::autostash`] says so. Returns what happened, in words.
    ///
    /// The old tip is kept under [`before_edit_ref`] once git has begun. A stop on conflicts is an error, as for
    /// [`Repo::rebase`]; a stop at an Edit step is not.
    pub fn run_rebase_plan(&self, request: RebaseReadinessRequest<'_>) -> Result<String> {
        let ready = self
            .review_rebase_readiness(request)
            .map_err(|error| Error::invalid(refusal(error)))?;
        let (Some(branch), Some(tip)) = (ready.head.branch.as_deref(), ready.head.oid) else {
            return Err(Error::invalid(refusal(RebaseReadinessError::Stale)));
        };
        let comment = self.comment_char(&ready.prepared)?;
        let plan = self.git().path().join(PLAN_DIR);
        self.write_plan(&plan, branch, tip, comment, &ready.prepared)?;
        let onto;
        let base = self
            .excluded(request.base, tip)
            .map_err(|_error| Error::invalid(refusal(RebaseReadinessError::Stale)))?
            .map(|base| base.to_string());
        let mut args = vec![
            "-i",
            "--no-autosquash",
            "--no-rebase-merges",
            "--no-fork-point",
        ];
        args.extend(self.autostash_flag(true));
        if let RangeStart::Onto(tip) = request.base {
            onto = tip.to_string();
            args.extend(["--onto", &onto]);
            // A commit the new base already has would stop the rebase for nothing.
            if cli::version_number().is_some_and(|v| v >= cli::REBASE_EMPTY_SINCE) {
                args.push("--empty=drop");
            }
        }
        match &base {
            Some(base) => args.extend(["--", base]),
            None => args.push("--root"),
        }
        let result = self.planned_rebase(&plan, comment, &args);
        let kept = self.keep_old_tip(branch, tip);
        self.forget_ended_plan();
        result?;
        if self.state() == RepoState::Rebase {
            let at = self.head()?.oid.map(short_id).unwrap_or_default();
            return Ok(format!(
                "Stopped at {at} for editing. Change it, then choose Continue."
            ));
        }
        let kept = if kept {
            format!(" is kept at {}", before_edit_ref(branch))
        } else {
            " is in the branch's reflog".to_owned()
        };
        Ok(format!(
            "Edited the commits on {branch}. The old tip {}{kept}.",
            short_id(tip)
        ))
    }

    /// Keeps `tip` under [`before_edit_ref`] if git began to rewrite `branch`. When it refused to
    /// begin (a hook, a lock), what the ref kept before is still the way back.
    fn keep_old_tip(&self, branch: &str, tip: Oid) -> bool {
        let began = self.state() == RepoState::Rebase
            || self.head().is_ok_and(|head| head.oid != Some(tip));
        let name = before_edit_ref(branch);
        began
            && self
                .git_cmd(&["update-ref", &name, &tip.to_string()])
                .inspect_err(|error| {
                    tracing::warn!(
                        "the old tip was not kept: {}",
                        cli::redact_url(&error.to_string())
                    );
                })
                .is_ok()
    }

    /// `git rebase <flag>`, with the messages of the commit plan that started the rebase, if one
    /// did.
    pub(crate) fn resume_rebase(&self, flag: &str) -> Result<String> {
        let dir = self.git().path();
        let plan = dir.join(PLAN_DIR);
        // An abort asks for no message, so it works without the plan.
        let comment = (flag != "--abort")
            .then(|| std::fs::read_to_string(plan.join(PLAN_COMMENT)).ok())
            .flatten()
            .and_then(|text| text.chars().next())
            .filter(|c| {
                COMMENT_CHARS.contains(c) && dir.join(GIT_STATE_DIR).join(PLAN_MARK).is_file()
            });
        if comment.is_some()
            && let Some(head) = self.head()?.oid
        {
            // A message written at an Edit stop counts like the ones the commits came with.
            let message = self.git().find_commit(head)?;
            std::fs::write(
                plan.join(PLAN_ORIGINALS).join(head.to_string()),
                message.message_raw_bytes(),
            )?;
        }
        let result = match comment {
            Some(comment) => self.planned_rebase(&plan, comment, &[flag]),
            None => self.rebase_cmd(&[flag]),
        };
        self.forget_ended_plan();
        result
    }

    /// Runs `git rebase args…` with Canopy as git's editors, and with the settings fixed that would
    /// make git run something other than the plan shown.
    fn planned_rebase(&self, plan: &Path, comment: char, args: &[&str]) -> Result<String> {
        let editor = editor_slot()
            .read()
            .unwrap_or_else(PoisonError::into_inner)
            .clone()
            .ok_or_else(|| Error::invalid("Canopy cannot find its own program to edit commits."))?;
        let command = format!("\"${PROGRAM_ENV}\" {}", editor.args);
        let settings = [
            "rebase.updateRefs=false".to_owned(),
            "rebase.missingCommitsCheck=error".to_owned(),
            format!("core.commentChar={comment}"),
            // Any other cleanup also rewrites the messages of commits that are only picked. The
            // editor takes out git's comments instead.
            "commit.cleanup=verbatim".to_owned(),
            // Verbose commits put the diff below a mark that only a cleanup looks for.
            "commit.verbose=false".to_owned(),
        ];
        let mut all = Vec::new();
        for setting in &settings {
            all.extend(["-c", setting]);
        }
        let overrides = self.rebase_overrides();
        all.extend(overrides.iter().map(String::as_str));
        all.push("rebase");
        all.extend(args);
        let command: &OsStr = command.as_ref();
        let env = [
            ("GIT_SEQUENCE_EDITOR", command),
            ("GIT_EDITOR", command),
            (PROGRAM_ENV, editor.program.as_ref()),
            (PLAN_ENV, plan.as_ref()),
        ];
        cli::run_env(self.workdir(), &all, &env)
    }

    /// Removes the prepared plan once no rebase is in progress.
    pub(crate) fn forget_ended_plan(&self) {
        if self.state() != RepoState::Rebase
            && let Err(error) = clear(&self.git().path().join(PLAN_DIR))
        {
            tracing::warn!("a finished commit plan was not removed: {error}");
        }
    }

    /// Writes the prepared plan, replacing one an earlier rebase left.
    fn write_plan(
        &self,
        dir: &Path,
        branch: &str,
        tip: Oid,
        comment: char,
        plan: &PreparedRebasePlan,
    ) -> Result<()> {
        clear(dir)?;
        let (messages, originals) = (dir.join(PLAN_MESSAGES), dir.join(PLAN_ORIGINALS));
        std::fs::create_dir_all(&messages)?;
        std::fs::create_dir(&originals)?;
        for &oid in plan.original_order() {
            let commit = self.git().find_commit(oid)?;
            std::fs::write(originals.join(oid.to_string()), commit.message_raw_bytes())?;
        }
        let mut todo = String::new();
        for row in plan.rows() {
            let action = match row.action {
                PlanAction::Pick => "pick",
                PlanAction::Reword => "reword",
                PlanAction::Edit => "edit",
                PlanAction::Squash => "squash",
                PlanAction::Fixup => "fixup",
                PlanAction::Drop => "drop",
            };
            let _ = writeln!(todo, "{action} {}", row.oid);
        }
        for draft in plan.messages() {
            // Git takes the text as it is, and a message ends its last line.
            let mut text = draft.text.clone();
            if !text.ends_with('\n') {
                text.push('\n');
            }
            match &draft.target {
                RebaseMessageTarget::Reword(oid) => {
                    std::fs::write(messages.join(oid.to_string()), &text)?;
                }
                // Git asks for the message at the group's last fold, or at the one that conflicted.
                RebaseMessageTarget::Squash { span, .. } => {
                    for row in span {
                        if matches!(row.action, PlanAction::Squash | PlanAction::Fixup) {
                            std::fs::write(messages.join(row.oid.to_string()), &text)?;
                        }
                    }
                }
            }
        }
        std::fs::write(dir.join(PLAN_TODO), todo)?;
        std::fs::write(dir.join(PLAN_COMMENT), comment.to_string())?;
        std::fs::write(dir.join(HEAD_NAME), format!("refs/heads/{branch}"))?;
        std::fs::write(dir.join(ORIG_HEAD), tip.to_string())?;
        Ok(())
    }

    /// A comment character that starts no line of the planned or the original messages, so git
    /// drops its own comments and never a line someone wrote.
    fn comment_char(&self, plan: &PreparedRebasePlan) -> Result<char> {
        let mut used = Vec::new();
        for draft in plan.messages() {
            used.extend(draft.text.lines().filter_map(|line| line.chars().next()));
        }
        for &oid in plan.original_order() {
            let commit = self.git().find_commit(oid)?;
            used.extend(
                commit
                    .message_raw_bytes()
                    .split(|&byte| byte == b'\n')
                    .filter_map(|line| line.first().map(|&byte| char::from(byte))),
            );
        }
        COMMENT_CHARS
            .into_iter()
            .find(|c| !used.contains(c))
            .ok_or_else(|| {
                Error::invalid(
                    "The messages use every character Git can mark its comments with. Edit fewer commits at once.",
                )
            })
    }
}

/// Removes whatever is at `path`; a link goes, not what it points to.
fn clear(path: &Path) -> std::io::Result<()> {
    match std::fs::symlink_metadata(path) {
        Ok(found) if found.is_dir() => std::fs::remove_dir_all(path),
        Ok(_) => std::fs::remove_file(path),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(error) => Err(error),
    }
}

/// Why a plan that passed its check is refused now.
fn refusal(error: RebaseReadinessError) -> &'static str {
    match error {
        RebaseReadinessError::Dirty => "Commit or stash your changes first. Nothing was changed.",
        RebaseReadinessError::PartialClone => {
            "Canopy cannot edit commits in a partial clone yet. Nothing was changed."
        }
        RebaseReadinessError::Stale
        | RebaseReadinessError::Unavailable
        | RebaseReadinessError::Preparation(_) => {
            "The branch changed after the plan was checked. Nothing was changed. Open the commits again."
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_support::isolate_git;
    use crate::{CommitRange, PlanRow, RebaseMessageDraft, squash_message_group};

    fn git(repo: &Repo, args: &[&str]) -> String {
        cli::run(repo.workdir(), args).unwrap_or_else(|e| panic!("git {args:?}: {e}"))
    }

    fn write(repo: &Repo, file: &str, text: &str) {
        std::fs::write(repo.workdir().join(file), text).expect("fixture file");
    }

    fn commit(repo: &Repo, file: &str, text: &str, message: &str) -> Oid {
        write(repo, file, text);
        git(repo, &["add", "--", file]);
        git(repo, &["commit", "-q", "--cleanup=verbatim", "-m", message]);
        repo.head().expect("head").oid.expect("tip")
    }

    /// A message a cleanup would change: a Markdown line break, repeated blank lines and a line
    /// that looks like a comment.
    fn messy(name: &str) -> String {
        format!("add {name}\n\nbreak  \nhere\n\n\n# not a comment\n\n")
    }

    /// `main` with a base and five commits, each in a file of its own.
    fn fixture() -> (tempfile::TempDir, Repo, Oid, Vec<Oid>) {
        set_rebase_editor(Some(RebaseEditor {
            program: std::env::current_exe().expect("test binary"),
            args: "test_support::tests::the_rebase_editor --exact --nocapture",
        }));
        let dir = tempfile::tempdir().expect("fixture folder");
        let repo = Repo::init(dir.path(), "main", false).expect("repository");
        git(&repo, &["config", "user.name", "Ada"]);
        git(&repo, &["config", "user.email", "ada@example.com"]);
        git(&repo, &["config", "core.autocrlf", "false"]);
        let base = commit(&repo, "base", "base\n", "base");
        let commits = ["a", "b", "c", "d", "e"]
            .map(|name| commit(&repo, name, &format!("{name}\n"), &messy(name)))
            .to_vec();
        (dir, repo, base, commits)
    }

    fn reword(oid: Oid, text: &str) -> RebaseMessageDraft {
        RebaseMessageDraft {
            target: RebaseMessageTarget::Reword(oid),
            text: text.into(),
            receiver_reword: None,
        }
    }

    /// The draft of the group `fold` is in, as the dialog sends it.
    fn squash(
        repo: &Repo,
        base: Oid,
        plan: &[PlanRow],
        fold: Oid,
        text: &str,
    ) -> RebaseMessageDraft {
        let range = repo.review_commit_range(base, &repo.head().expect("head"));
        let group = squash_message_group(&range, plan, fold)
            .expect("valid plan")
            .expect("a group");
        let from = plan
            .iter()
            .position(|row| *row == group.receiver)
            .expect("receiver");
        let span = std::iter::once(plan[from])
            .chain(plan[from + 1..].iter().copied().take_while(|row| {
                matches!(
                    row.action,
                    PlanAction::Squash | PlanAction::Fixup | PlanAction::Drop
                )
            }))
            .collect();
        RebaseMessageDraft {
            target: RebaseMessageTarget::Squash { group, span },
            text: text.into(),
            receiver_reword: None,
        }
    }

    fn rows(plan: &[(PlanAction, Oid)]) -> Vec<PlanRow> {
        plan.iter()
            .map(|&(action, oid)| PlanRow { oid, action })
            .collect()
    }

    fn run(
        repo: &Repo,
        base: impl Into<RangeStart>,
        plan: &[PlanRow],
        drafts: &[RebaseMessageDraft],
    ) -> Result<String> {
        let head = repo.head().expect("head");
        let base = base.into();
        let range = repo.review_commit_range(base, &head);
        let (original, upstream, _) = range.loaded().expect("a linear range");
        let order: Vec<_> = original.iter().map(|row| row.oid).collect();
        repo.run_rebase_plan(RebaseReadinessRequest {
            base,
            expected: &head,
            pinned_order: &order,
            pinned_upstream: upstream,
            plan,
            drafts,
        })
    }

    /// Trees and exact messages after `base`, oldest first.
    fn history(repo: &Repo, base: Oid) -> String {
        git(
            repo,
            &[
                "log",
                "--reverse",
                "--format=%T%n%B%x00",
                &format!("{base}..HEAD"),
            ],
        )
    }

    /// Runs `todo` with git's own editors in a shell: what `git rebase -i` makes of it.
    #[cfg(unix)]
    fn by_hand(repo: &Repo, base: Oid, tip: Oid, todo: &str, message: &str) -> String {
        rebase_by_hand(repo, &[&base.to_string()], tip, todo, message);
        history(repo, base)
    }

    /// `git rebase -i <args>` on a new branch at `tip`.
    #[cfg(unix)]
    fn rebase_by_hand(repo: &Repo, args: &[&str], tip: Oid, todo: &str, message: &str) {
        git(repo, &["switch", "-q", "-C", "by-hand", &tip.to_string()]);
        let dir = tempfile::tempdir().expect("scratch");
        let (plan, text) = (dir.path().join("todo"), dir.path().join("message"));
        std::fs::write(&plan, todo).expect("todo");
        std::fs::write(&text, message).expect("message");
        let sequence = format!("cp '{}'", plan.display());
        let editor = format!("cp '{}'", text.display());
        cli::run_env(
            repo.workdir(),
            &[&["rebase", "-i"], args].concat(),
            &[
                ("GIT_SEQUENCE_EDITOR", sequence.as_ref()),
                ("GIT_EDITOR", editor.as_ref()),
            ],
        )
        .expect("git rebase -i");
    }

    #[test]
    #[cfg(unix)]
    fn a_plan_gives_the_history_git_rebase_i_gives() {
        isolate_git!(a_plan_gives_the_history_git_rebase_i_gives);
        let (_dir, repo, base, c) = fixture();
        let tip = c[4];
        let plan = rows(&[
            (PlanAction::Pick, c[1]),
            (PlanAction::Pick, c[0]),
            (PlanAction::Squash, c[3]),
            (PlanAction::Drop, c[2]),
            (PlanAction::Fixup, c[4]),
        ]);
        let text = "one message\n\n- for two commits\n";
        let draft = squash(&repo, base, &plan, c[3], text);
        let said = run(&repo, base, &plan, &[draft]).expect("the plan runs");
        assert!(said.contains(&before_edit_ref("main")), "{said}");
        let ours = history(&repo, base);
        assert_eq!(repo.head().expect("head").branch.as_deref(), Some("main"));
        assert_eq!(
            git(&repo, &["rev-parse", &before_edit_ref("main")]).trim(),
            tip.to_string(),
            "the old tip is kept"
        );
        assert!(!repo.git().path().join(PLAN_DIR).exists());
        let todo = format!(
            "pick {}\npick {}\nsquash {}\ndrop {}\nfixup {}\n",
            c[1], c[0], c[3], c[2], c[4]
        );
        assert_eq!(ours, by_hand(&repo, base, tip, &todo, text));
    }

    /// A plan from the first commit on gives what `git rebase -i --root` gives, with another
    /// commit first.
    #[test]
    #[cfg(unix)]
    fn a_plan_can_change_the_first_commit() {
        isolate_git!(a_plan_can_change_the_first_commit);
        let (_dir, repo, base, c) = fixture();
        let tip = c[4];
        let whole = |repo: &Repo| git(repo, &["log", "--reverse", "--format=%T%n%B%x00", "HEAD"]);
        let plan = rows(&[
            (PlanAction::Pick, c[1]),
            (PlanAction::Reword, base),
            (PlanAction::Pick, c[0]),
            (PlanAction::Drop, c[2]),
            (PlanAction::Fixup, c[3]),
            (PlanAction::Pick, c[4]),
        ]);
        let text = "the first one\n";
        run(&repo, RangeStart::Root, &plan, &[reword(base, text)]).expect("the plan runs");
        let ours = whole(&repo);
        assert_eq!(ours.matches('\0').count(), 4, "{ours}");
        let todo = format!(
            "pick {}\nreword {base}\npick {}\ndrop {}\nfixup {}\npick {}\n",
            c[1], c[0], c[2], c[3], c[4]
        );
        rebase_by_hand(&repo, &["--root"], tip, &todo, text);
        assert_eq!(ours, whole(&repo));
    }

    /// The commits go on another branch as `git rebase -i --onto` puts them there; one that
    /// branch already has leaves no empty commit, and picking all of them is a plan too.
    #[test]
    #[cfg(unix)]
    fn a_plan_can_go_onto_another_branch() {
        isolate_git!(a_plan_can_go_onto_another_branch);
        let (_dir, repo, base, c) = fixture();
        let tip = c[4];
        git(&repo, &["switch", "-q", "-c", "other", &base.to_string()]);
        commit(&repo, "other", "other\n", "other");
        git(&repo, &["cherry-pick", &c[1].to_string()]);
        let other = repo.head().expect("head").oid.expect("tip");
        for moved in [false, true] {
            git(&repo, &["switch", "-q", "-C", "main", &tip.to_string()]);
            let mut plan: Vec<_> = c
                .iter()
                .map(|&oid| PlanRow {
                    oid,
                    action: PlanAction::Pick,
                })
                .collect();
            if moved {
                plan.swap(3, 4);
                plan[0].action = PlanAction::Drop;
            }
            run(&repo, RangeStart::Onto(other), &plan, &[]).expect("the plan runs");
            let head = repo.head().expect("head");
            assert_eq!(head.branch.as_deref(), Some("main"));
            assert!(
                repo.git()
                    .graph_descendant_of(head.oid.expect("tip"), other)
                    .expect("graph")
            );
            let ours = history(&repo, other);
            assert_eq!(
                ours.matches('\0').count(),
                if moved { 3 } else { 4 },
                "{ours}"
            );
            let mut todo = String::new();
            for row in &plan {
                let action = if row.action == PlanAction::Drop {
                    "drop"
                } else {
                    "pick"
                };
                let _ = writeln!(todo, "{action} {}", row.oid);
            }
            let onto = other.to_string();
            let args = ["--empty=drop", "--onto", &onto, &base.to_string()];
            rebase_by_hand(&repo, &args, tip, &todo, "");
            assert_eq!(ours, history(&repo, other));
        }
    }

    /// A finished commit edit is undone in one step, uncommitted changes and all, also when it
    /// stopped on the way.
    #[test]
    fn a_finished_commit_edit_is_undone() {
        isolate_git!(a_finished_commit_edit_is_undone);
        for stops in [false, true] {
            let (_dir, repo, base, c) = fixture();
            write(&repo, "a", "not committed\n");
            let first = if stops {
                PlanAction::Edit
            } else {
                PlanAction::Pick
            };
            let plan = rows(&[
                (first, c[1]),
                (PlanAction::Drop, c[2]),
                (PlanAction::Pick, c[0]),
                (PlanAction::Pick, c[4]),
                (PlanAction::Pick, c[3]),
            ]);
            let mut before = repo.before(crate::undo::Change::Integrate).expect("before");
            run(&repo, base, &plan, &[]).expect("the plan runs");
            if stops {
                assert_eq!(repo.undo_step(&before), None, "stopped to edit");
                before = repo.before(crate::undo::Change::Integrate).expect("before");
                repo.continue_or_abort(RepoState::Rebase, false)
                    .expect("continue");
            }
            assert_ne!(repo.head().expect("head").oid, Some(c[4]));
            let step = repo.undo_step(&before).expect("can be undone");
            repo.undo(&step).expect("undo");
            let head = repo.head().expect("head");
            assert_eq!(head.branch.as_deref(), Some("main"));
            assert_eq!(head.oid, Some(c[4]), "the old tip");
            let text = std::fs::read_to_string(repo.workdir().join("a")).expect("file");
            assert_eq!(text, "not committed\n");
        }
    }

    #[test]
    fn each_message_reaches_its_own_commit_with_its_comment_like_lines() {
        isolate_git!(each_message_reaches_its_own_commit_with_its_comment_like_lines);
        let (_dir, repo, base, c) = fixture();
        let plan = rows(&[
            (PlanAction::Reword, c[0]),
            (PlanAction::Pick, c[1]),
            (PlanAction::Squash, c[2]),
            (PlanAction::Pick, c[3]),
            (PlanAction::Reword, c[4]),
        ]);
        let drafts = [
            reword(c[0], "first\n\n#12 is a line, not a comment\n"),
            squash(&repo, base, &plan, c[2], "second\n\n; and # stay\n"),
            reword(c[4], "last"),
        ];
        run(&repo, base, &plan, &drafts).expect("the plan runs");
        assert_eq!(
            git(
                &repo,
                &["log", "--reverse", "--format=%B%x00", &format!("{base}..")]
            ),
            format!(
                "first\n\n#12 is a line, not a comment\n\0\nsecond\n\n; and # stay\n\0\n{}\0\nlast\n\0\n",
                messy("d")
            )
        );
    }

    #[test]
    fn hostile_settings_neither_change_the_plan_nor_run() {
        isolate_git!(hostile_settings_neither_change_the_plan_nor_run);
        let (dir, repo, base, c) = fixture();
        git(&repo, &["commit", "-q", "--amend", "-m", "fixup! add a"]);
        let tip = repo.head().expect("head").oid.expect("tip");
        git(&repo, &["branch", "beside", &c[2].to_string()]);
        let ran = dir.path().join("ran");
        let program = format!("touch '{}' #", ran.display());
        for (key, value) in [
            ("rebase.autoSquash", "true"),
            ("rebase.updateRefs", "true"),
            ("rebase.rebaseMerges", "true"),
            ("rebase.forkPoint", "true"),
            ("rebase.missingCommitsCheck", "ignore"),
            ("core.commentChar", "l"),
            ("sequence.editor", &program),
            ("core.editor", &program),
        ] {
            git(&repo, &["config", key, value]);
        }
        let plan = rows(&[
            (PlanAction::Pick, c[0]),
            (PlanAction::Pick, c[1]),
            (PlanAction::Drop, c[2]),
            (PlanAction::Reword, c[3]),
            (PlanAction::Pick, tip),
        ]);
        run(&repo, base, &plan, &[reword(c[3], "line one\nline two\n")]).expect("the plan runs");
        assert_eq!(
            git(
                &repo,
                &["log", "--reverse", "--format=%B", &format!("{base}..")]
            ),
            format!(
                "{}\n{}\nline one\nline two\n\nfixup! add a\n\n",
                messy("a"),
                messy("b")
            )
        );
        assert_eq!(
            git(&repo, &["rev-parse", "beside"]).trim(),
            c[2].to_string(),
            "another branch does not move"
        );
        assert!(!ran.exists(), "a repository's editor never runs");
    }

    /// Two commits to one line, which conflict when their order changes.
    fn conflicting(repo: &Repo) -> (Oid, Oid, Oid) {
        let base = commit(repo, "line", "0\n", "line");
        let one = commit(repo, "line", "1\n", "one");
        (base, one, commit(repo, "line", "2\n", "two"))
    }

    #[test]
    fn a_message_still_applies_after_conflicts_are_resolved() {
        isolate_git!(a_message_still_applies_after_conflicts_are_resolved);
        let (_dir, repo, ..) = fixture();
        let (base, one, two) = conflicting(&repo);
        let plan = rows(&[(PlanAction::Reword, two), (PlanAction::Reword, one)]);
        let drafts = [reword(two, "two, first\n"), reword(one, "one, last\n")];
        run(&repo, base, &plan, &drafts).unwrap_err();
        for text in ["2\n", "1\n"] {
            assert!(repo.stopped_on_conflicts().expect("conflicts"));
            write(&repo, "line", text);
            git(&repo, &["add", "line"]);
            let _ = repo.continue_or_abort(RepoState::Rebase, false);
        }
        assert_eq!(repo.state(), RepoState::Clean);
        assert_eq!(
            git(
                &repo,
                &["log", "--reverse", "--format=%B", &format!("{base}..")]
            ),
            "two, first\n\none, last\n\n"
        );
        assert!(!repo.git().path().join(PLAN_DIR).exists());
    }

    #[test]
    fn abort_brings_back_the_tip_and_the_uncommitted_changes() {
        isolate_git!(abort_brings_back_the_tip_and_the_uncommitted_changes);
        let (_dir, repo, ..) = fixture();
        let (base, one, two) = conflicting(&repo);
        write(&repo, "a", "not committed\n");
        let plan = rows(&[(PlanAction::Pick, two), (PlanAction::Pick, one)]);
        run(&repo, base, &plan, &[]).unwrap_err();
        assert!(repo.stopped_on_conflicts().expect("conflicts"));
        // Aborting works even where Canopy cannot name its own program.
        set_rebase_editor(None);
        repo.continue_or_abort(RepoState::Rebase, true)
            .expect("abort");
        assert_eq!(repo.head().expect("head").oid, Some(two));
        assert_eq!(repo.head().expect("head").branch.as_deref(), Some("main"));
        assert_eq!(git(&repo, &["diff", "--name-only"]), "a\n");
        assert!(!repo.git().path().join(PLAN_DIR).exists());
    }

    #[test]
    fn an_edit_step_stops_and_the_plan_goes_on_after_it() {
        isolate_git!(an_edit_step_stops_and_the_plan_goes_on_after_it);
        let (_dir, repo, base, c) = fixture();
        git(&repo, &["config", "commit.verbose", "true"]);
        let plan = rows(&[
            (PlanAction::Edit, c[0]),
            (PlanAction::Pick, c[1]),
            (PlanAction::Pick, c[2]),
            (PlanAction::Pick, c[3]),
            (PlanAction::Reword, c[4]),
        ]);
        let said = run(&repo, base, &plan, &[reword(c[4], "after the stop\n")]).expect("a stop");
        assert!(said.starts_with("Stopped at"), "{said}");
        assert_eq!(repo.state(), RepoState::Rebase);
        write(&repo, "a", "changed\n");
        git(&repo, &["add", "a"]);
        repo.continue_or_abort(RepoState::Rebase, false)
            .expect("continue");
        assert_eq!(repo.state(), RepoState::Clean);
        assert_eq!(git(&repo, &["show", "HEAD~4:a"]), "changed\n");
        assert_eq!(
            git(&repo, &["log", "-1", "--format=%B", "HEAD~4"]),
            format!("{}\n", messy("a"))
        );
        assert_eq!(
            git(&repo, &["log", "-1", "--format=%B"]),
            "after the stop\n\n"
        );
    }

    #[test]
    fn a_plan_for_another_tip_is_refused_and_changes_nothing() {
        isolate_git!(a_plan_for_another_tip_is_refused_and_changes_nothing);
        let (_dir, repo, base, c) = fixture();
        let head = repo.head().expect("head");
        let CommitRange::Ready(_, upstream) = repo.review_commit_range(base, &head) else {
            panic!("a linear range");
        };
        let moved = commit(&repo, "f", "f\n", "add f");
        let mut plan = rows(
            &c.iter()
                .map(|&oid| (PlanAction::Pick, oid))
                .collect::<Vec<_>>(),
        );
        plan.reverse();
        let request = RebaseReadinessRequest {
            base: base.into(),
            expected: &head,
            pinned_order: &c,
            pinned_upstream: upstream,
            plan: &plan,
            drafts: &[],
        };
        repo.run_rebase_plan(request).unwrap_err();
        assert_eq!(repo.head().expect("head").oid, Some(moved));
        assert_eq!(repo.state(), RepoState::Clean);

        // The branch moving after that check, before git starts, is caught by the editor.
        let range = repo.review_commit_range(base, &repo.head().expect("head"));
        let mut all = rows(
            &c.iter()
                .map(|&oid| (PlanAction::Pick, oid))
                .collect::<Vec<_>>(),
        );
        all.push(PlanRow {
            oid: moved,
            action: PlanAction::Drop,
        });
        let prepared = crate::prepare_rebase_plan(&range, &all, &[]).expect("a plan");
        let dir = repo.git().path().join(PLAN_DIR);
        repo.write_plan(&dir, "main", c[4], '#', &prepared)
            .expect("written");
        repo.planned_rebase(&dir, '#', &["-i", "--", &base.to_string()])
            .unwrap_err();
        assert_eq!(repo.head().expect("head").oid, Some(moved));
        assert_eq!(repo.state(), RepoState::Clean);
    }

    #[test]
    fn a_plain_rebase_ignores_a_plan_left_behind() {
        isolate_git!(a_plain_rebase_ignores_a_plan_left_behind);
        let (_dir, repo, ..) = fixture();
        let (base, _, two) = conflicting(&repo);
        git(&repo, &["switch", "-q", "-c", "topic", &base.to_string()]);
        let topic = commit(&repo, "line", "3\n", "three");
        let dir = repo.git().path().join(PLAN_DIR);
        std::fs::create_dir_all(dir.join(PLAN_MESSAGES)).expect("old plan");
        std::fs::write(dir.join(PLAN_MESSAGES).join(topic.to_string()), "wrong").expect("message");
        std::fs::write(dir.join(PLAN_COMMENT), "#").expect("comment");
        std::fs::write(dir.join(HEAD_NAME), "refs/heads/topic").expect("head name");
        std::fs::write(dir.join(ORIG_HEAD), two.to_string()).expect("another tip");
        repo.rebase("main").unwrap_err();
        write(&repo, "line", "3\n");
        git(&repo, &["add", "line"]);
        repo.continue_or_abort(RepoState::Rebase, false)
            .expect("continue");
        assert_eq!(git(&repo, &["log", "-1", "--format=%B"]), "three\n\n");
        assert!(
            !dir.exists(),
            "it is cleared with the next rebase that ends"
        );
    }

    #[test]
    fn a_kept_commit_has_its_exact_message_after_conflicts() {
        isolate_git!(a_kept_commit_has_its_exact_message_after_conflicts);
        let (_dir, repo, ..) = fixture();
        // Whatever the configuration says about a new commit's message.
        git(&repo, &["config", "commit.verbose", "2"]);
        for cleanup in ["whitespace", "verbatim", "strip", "scissors", "default"] {
            git(&repo, &["config", "commit.cleanup", cleanup]);
            let base = commit(&repo, "line", "0\n", "line");
            let one = commit(&repo, "line", "1\n", &messy("one"));
            let two = commit(&repo, "line", "2\n", &messy("two"));
            let three = commit(&repo, "other", cleanup, "folded\n");
            // The fold makes git build the last message from both, with comments around it.
            let plan = rows(&[
                (PlanAction::Pick, two),
                (PlanAction::Pick, one),
                (PlanAction::Fixup, three),
            ]);
            run(&repo, base, &plan, &[]).unwrap_err();
            for text in ["2\n", "1\n"] {
                assert!(repo.stopped_on_conflicts().expect("conflicts"));
                write(&repo, "line", text);
                git(&repo, &["add", "line"]);
                let _ = repo.continue_or_abort(RepoState::Rebase, false);
            }
            assert_eq!(repo.state(), RepoState::Clean, "{cleanup}");
            let log = ["log", "--reverse", "--format=%B%x00", &format!("{base}..")];
            assert_eq!(
                git(&repo, &log),
                format!("{}\0\n{}\0\n", messy("two"), messy("one")),
                "{cleanup}"
            );
        }
    }

    #[test]
    fn an_abandoned_plan_is_never_taken_for_a_later_rebase() {
        isolate_git!(an_abandoned_plan_is_never_taken_for_a_later_rebase);
        let (_dir, repo, ..) = fixture();
        let (base, one, two) = conflicting(&repo);
        git(&repo, &["branch", "onto", &base.to_string()]);
        git(&repo, &["switch", "-q", "onto"]);
        commit(&repo, "line", "9\n", "nine");
        git(&repo, &["switch", "-q", "main"]);
        let plan = rows(&[(PlanAction::Reword, two), (PlanAction::Reword, one)]);
        let drafts = [
            reword(two, "ABANDONED two\n"),
            reword(one, "ABANDONED one\n"),
        ];
        for in_canopy in [true, false] {
            run(&repo, base, &plan, &drafts).unwrap_err();
            // Given up in a terminal: the branch and its tip are what the plan was made for.
            git(&repo, &["rebase", "--abort"]);
            assert!(repo.git().path().join(PLAN_DIR).exists());
            if in_canopy {
                repo.rebase("onto").unwrap_err();
                assert!(!repo.git().path().join(PLAN_DIR).exists());
            } else {
                cli::run(repo.workdir(), &["rebase", "onto"]).unwrap_err();
            }
            for text in ["1\n", "2\n"] {
                write(&repo, "line", text);
                git(&repo, &["add", "line"]);
                let _ = repo.continue_or_abort(RepoState::Rebase, false);
            }
            assert_eq!(repo.state(), RepoState::Clean);
            assert_eq!(
                git(&repo, &["log", "-2", "--format=%s"]),
                "two\none\n",
                "in Canopy: {in_canopy}"
            );
            git(&repo, &["reset", "-q", "--hard", &two.to_string()]);
        }
    }

    #[test]
    #[cfg(unix)]
    fn a_rebase_that_never_began_leaves_the_kept_tip_alone() {
        use std::os::unix::fs::PermissionsExt as _;
        isolate_git!(a_rebase_that_never_began_leaves_the_kept_tip_alone);
        let (_dir, repo, base, c) = fixture();
        let plan = rows(&[
            (PlanAction::Pick, c[0]),
            (PlanAction::Pick, c[1]),
            (PlanAction::Pick, c[2]),
            (PlanAction::Pick, c[3]),
            (PlanAction::Drop, c[4]),
        ]);
        run(&repo, base, &plan, &[]).expect("the first edit");
        let hooks = repo.git().path().join("hooks");
        std::fs::create_dir_all(&hooks).expect("hooks");
        let hook = hooks.join("pre-rebase");
        std::fs::write(&hook, "#!/bin/sh\nexit 1\n").expect("hook");
        std::fs::set_permissions(&hook, std::fs::Permissions::from_mode(0o755)).expect("mode");
        let plan = rows(&[
            (PlanAction::Pick, c[0]),
            (PlanAction::Pick, c[1]),
            (PlanAction::Pick, c[2]),
            (PlanAction::Drop, c[3]),
        ]);
        run(&repo, base, &plan, &[]).unwrap_err();
        assert_eq!(repo.head().expect("head").oid, Some(c[3]));
        assert_eq!(
            git(&repo, &["rev-parse", &before_edit_ref("main")]).trim(),
            c[4].to_string()
        );
        assert!(!repo.git().path().join(PLAN_DIR).exists());
    }

    #[test]
    fn the_editor_touches_only_this_worktrees_git_directory() {
        isolate_git!(the_editor_touches_only_this_worktrees_git_directory);
        let (dir, repo, ..) = fixture();
        let (base, one, two) = conflicting(&repo);
        let plan = rows(&[(PlanAction::Reword, two), (PlanAction::Reword, one)]);
        let drafts = [reword(two, "planned\n"), reword(one, "planned\n")];
        run(&repo, base, &plan, &drafts).unwrap_err();
        // A hook that commits in another repository inherits the editor.
        let elsewhere = dir.path().join("COMMIT_EDITMSG");
        let theirs = "theirs\n# comment\n";
        std::fs::write(&elsewhere, theirs).expect("file");
        let plan = repo.git().path().join(PLAN_DIR);
        edit_rebase_file(&plan, &elsewhere).expect("not the planned message");
        assert_eq!(
            std::fs::read_to_string(&elsewhere).expect("file"),
            "theirs\n",
            "as git's own cleanup would leave it"
        );
        let other = dir.path().join("notes");
        std::fs::write(&other, theirs).expect("file");
        edit_rebase_file(&plan, &other).expect("left alone");
        assert_eq!(std::fs::read_to_string(&other).expect("file"), theirs);
        let ours = repo.git().path().join("COMMIT_EDITMSG");
        edit_rebase_file(&plan, &ours).expect("edited");
        assert_eq!(std::fs::read_to_string(&ours).expect("file"), "planned\n");
    }

    #[test]
    fn a_kept_tip_has_room_whatever_the_branches_are_called() {
        isolate_git!(a_kept_tip_has_room_whatever_the_branches_are_called);
        assert_eq!(before_edit_ref("main"), "refs/canopy/before-edit/main");
        assert_eq!(before_edit_ref("a/tip"), "refs/canopy/before-edit/a%2Ftip");
        assert_ne!(before_edit_ref("a%2Ftip"), before_edit_ref("a/tip"));
    }

    #[test]
    fn something_in_the_plans_place_is_replaced() {
        isolate_git!(something_in_the_plans_place_is_replaced);
        let (_dir, repo, base, c) = fixture();
        let place = repo.git().path().join(PLAN_DIR);
        std::fs::write(&place, "a file").expect("stray file");
        let plan = rows(&[
            (PlanAction::Pick, c[1]),
            (PlanAction::Pick, c[0]),
            (PlanAction::Pick, c[2]),
            (PlanAction::Pick, c[3]),
            (PlanAction::Pick, c[4]),
        ]);
        run(&repo, base, &plan, &[]).expect("a stray file is no obstacle");
        #[cfg(unix)]
        {
            let c: Vec<_> = git(&repo, &["rev-list", "--reverse", &format!("{base}..")])
                .lines()
                .map(|id| Oid::from_str(id).expect("ID"))
                .collect();
            std::os::unix::fs::symlink("nowhere", &place).expect("dangling link");
            let plan = rows(&[
                (PlanAction::Pick, c[1]),
                (PlanAction::Pick, c[0]),
                (PlanAction::Pick, c[2]),
                (PlanAction::Pick, c[3]),
                (PlanAction::Pick, c[4]),
            ]);
            run(&repo, base, &plan, &[]).expect("nor is a dangling link");
        }
    }

    #[test]
    fn a_message_written_at_an_edit_stop_survives_a_later_conflict() {
        isolate_git!(a_message_written_at_an_edit_stop_survives_a_later_conflict);
        let (_dir, repo, ..) = fixture();
        let base = commit(&repo, "line", "0\n", "line");
        let one = commit(&repo, "line", "1\n", "one\n");
        let two = commit(&repo, "line", "2\n", "two\n");
        let plan = rows(&[(PlanAction::Edit, one), (PlanAction::Fixup, two)]);
        run(&repo, base, &plan, &[]).expect("the stop");
        write(&repo, "line", "changed\n");
        let written = "one\n\n# Heading\n\ntext  \n\n";
        git(&repo, &["add", "line"]);
        git(
            &repo,
            &[
                "commit",
                "-q",
                "--amend",
                "--cleanup=verbatim",
                "-m",
                written,
            ],
        );
        repo.continue_or_abort(RepoState::Rebase, false)
            .unwrap_err();
        write(&repo, "line", "2\n");
        git(&repo, &["add", "line"]);
        repo.continue_or_abort(RepoState::Rebase, false)
            .expect("continue");
        assert_eq!(repo.state(), RepoState::Clean);
        assert_eq!(
            git(&repo, &["log", "-1", "--format=%B%x00"]),
            format!("{written}\0\n")
        );
    }

    #[test]
    fn messages_that_differ_only_around_the_text_stay_with_their_commits() {
        isolate_git!(messages_that_differ_only_around_the_text_stay_with_their_commits);
        let (_dir, repo, ..) = fixture();
        let base = commit(&repo, "line", "0\n", "line");
        let one = commit(&repo, "line", "1\n", "same\n");
        let two = commit(&repo, "line", "2\n", "same\n\n\n");
        let plan = rows(&[(PlanAction::Pick, two), (PlanAction::Pick, one)]);
        run(&repo, base, &plan, &[]).unwrap_err();
        for text in ["2\n", "1\n"] {
            write(&repo, "line", text);
            git(&repo, &["add", "line"]);
            let _ = repo.continue_or_abort(RepoState::Rebase, false);
        }
        assert_eq!(
            git(
                &repo,
                &["log", "--reverse", "--format=%B%x00", &format!("{base}..")]
            ),
            "same\n\n\n\0\nsame\n\0\n"
        );
    }
}
