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
//! messages still apply after the rebase stopped on conflicts and was continued.

use std::ffi::OsStr;
use std::fmt::Write as _;
use std::path::{Path, PathBuf};
use std::sync::{OnceLock, PoisonError, RwLock};

use crate::{
    Error, Oid, PlanAction, PreparedRebasePlan, RebaseMessageTarget, RebaseReadinessError,
    RebaseReadinessRequest, Repo, RepoState, Result, cli, short_id,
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
/// The branch and tip a plan was made for, in git's `rebase-merge` and in Canopy's folder.
const HEAD_NAME: &str = "head-name";
const ORIG_HEAD: &str = "orig-head";
/// The prepared sequence, the comment character and the messages by commit ID.
const PLAN_TODO: &str = "todo";
const PLAN_COMMENT: &str = "comment";
const PLAN_MESSAGES: &str = "messages";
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
/// an error makes git give up before it changes anything. A message the plan does not name is
/// left as git wrote it.
pub fn edit_rebase_file(plan: &Path, file: &Path) -> Result<()> {
    let state = plan
        .parent()
        .ok_or_else(|| Error::invalid("The commit plan has no Git directory."))?
        .join(GIT_STATE_DIR);
    if !belongs_to(plan, &state) {
        return Err(Error::invalid(
            "The branch changed after the plan was checked.",
        ));
    }
    if file.file_name() == Some(OsStr::new(TODO_FILE)) {
        std::fs::copy(plan.join(PLAN_TODO), file)?;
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
        }
    }
    Ok(())
}

/// Whether the plan in `plan` was made for the rebase git keeps in `state`.
fn belongs_to(plan: &Path, state: &Path) -> bool {
    [HEAD_NAME, ORIG_HEAD].iter().all(|name| {
        let read = |dir: &Path| {
            std::fs::read(dir.join(name))
                .ok()
                .map(|bytes| bytes.trim_ascii().to_vec())
        };
        read(plan).is_some_and(|ours| Some(ours) == read(state))
    })
}

/// The ref that keeps the tip `branch` had before its last commit edit.
pub fn before_edit_ref(branch: &str) -> String {
    format!("refs/canopy/before-edit/{branch}/tip")
}

impl Repo {
    /// Checks `request` again and rewrites the branch as it plans, stashing uncommitted changes
    /// around it when [`crate::GitOptions::autostash`] says so. Returns what happened, in words.
    ///
    /// The old tip is kept under [`before_edit_ref`] first. A stop on conflicts is an error, as for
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
        write_plan(&plan, branch, tip, comment, &ready.prepared)?;
        let result = self
            .git_cmd(&["update-ref", &before_edit_ref(branch), &tip.to_string()])
            .and_then(|_| {
                let base = request.base.to_string();
                let mut args = vec![
                    "-i",
                    "--no-autosquash",
                    "--no-rebase-merges",
                    "--no-fork-point",
                ];
                args.extend(self.autostash_flag(true));
                args.extend(["--", &base]);
                self.planned_rebase(&plan, comment, &args)
            });
        self.forget_ended_plan();
        result?;
        if self.state() == RepoState::Rebase {
            let at = self.head()?.oid.map(short_id).unwrap_or_default();
            return Ok(format!(
                "Stopped at {at} for editing. Change it, then choose Continue."
            ));
        }
        Ok(format!(
            "Edited the commits on {branch}. The old tip {} is kept at {}.",
            short_id(tip),
            before_edit_ref(branch)
        ))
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
            .filter(|c| COMMENT_CHARS.contains(c) && belongs_to(&plan, &dir.join(GIT_STATE_DIR)));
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
        let mut settings = vec![
            "rebase.updateRefs=false".to_owned(),
            "rebase.missingCommitsCheck=error".to_owned(),
            format!("core.commentChar={comment}"),
        ];
        // Git has no cleanup flag for a rebase. Its comment lines have to go whatever Canopy's
        // choice for a new commit is, and no line of a planned message is one.
        if self.cleanup_flag().is_some() {
            settings.push("commit.cleanup=strip".to_owned());
        }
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
    fn forget_ended_plan(&self) {
        let plan = self.git().path().join(PLAN_DIR);
        if self.state() != RepoState::Rebase
            && plan.exists()
            && let Err(error) = std::fs::remove_dir_all(&plan)
        {
            tracing::warn!("a finished commit plan was not removed: {error}");
        }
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

/// Writes the prepared plan, replacing one an earlier rebase left.
fn write_plan(
    dir: &Path,
    branch: &str,
    tip: Oid,
    comment: char,
    plan: &PreparedRebasePlan,
) -> Result<()> {
    if dir.exists() {
        std::fs::remove_dir_all(dir)?;
    }
    let messages = dir.join(PLAN_MESSAGES);
    std::fs::create_dir_all(&messages)?;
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
        match &draft.target {
            RebaseMessageTarget::Reword(oid) => {
                std::fs::write(messages.join(oid.to_string()), &draft.text)?;
            }
            // Git asks for the message at the group's last fold, or at the one that conflicted.
            RebaseMessageTarget::Squash { span, .. } => {
                for row in span {
                    if matches!(row.action, PlanAction::Squash | PlanAction::Fixup) {
                        std::fs::write(messages.join(row.oid.to_string()), &draft.text)?;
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
            .map(|name| commit(&repo, name, &format!("{name}\n"), &format!("add {name}\n")))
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
        base: Oid,
        plan: &[PlanRow],
        drafts: &[RebaseMessageDraft],
    ) -> Result<String> {
        let head = repo.head().expect("head");
        let CommitRange::Ready(original, upstream) = repo.review_commit_range(base, &head) else {
            panic!("a linear range");
        };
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
        git(repo, &["switch", "-q", "-C", "by-hand", &tip.to_string()]);
        let dir = tempfile::tempdir().expect("scratch");
        let (plan, text) = (dir.path().join("todo"), dir.path().join("message"));
        std::fs::write(&plan, todo).expect("todo");
        std::fs::write(&text, message).expect("message");
        let sequence = format!("cp '{}'", plan.display());
        let editor = format!("cp '{}'", text.display());
        cli::run_env(
            repo.workdir(),
            &["rebase", "-i", &base.to_string()],
            &[
                ("GIT_SEQUENCE_EDITOR", sequence.as_ref()),
                ("GIT_EDITOR", editor.as_ref()),
            ],
        )
        .expect("git rebase -i");
        history(repo, base)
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
            "first\n\n#12 is a line, not a comment\n\0\nsecond\n\n; and # stay\n\0\nadd d\n\0\nlast\n\0\n"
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
            "add a\n\nadd b\n\nline one\nline two\n\nfixup! add a\n\n"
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
            base,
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
        write_plan(&dir, "main", c[4], '#', &prepared).expect("written");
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
}
