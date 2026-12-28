# ADR 0026: Hand git the commit plan as its editor

**Status:** accepted (owner decision on issue #79, 2026-10-14)
**Date:** 2026-12-28

## Context

Every git command Canopy runs gets editors that change nothing (`GIT_EDITOR=true`,
`GIT_SEQUENCE_EDITOR=true`), so a repository's `core.editor` or `sequence.editor` never runs.
`git rebase -i` takes its plan and its messages only from those editors.

## Decision

For the interactive rebase alone, both variables name Canopy's own executable in a helper mode.
Canopy writes the checked plan and messages to `canopy-rebase` in the worktree's Git directory;
the helper copies the one git asks for over git's file and exits. It opens no window, network
connection or program.

- The command git gives the shell is the constant `"$CANOPY_REBASE_EDITOR" --rebase-editor`. The
  program's path travels in that variable, and nothing from the repository is in the command.
- The helper compares the branch and tip git recorded for the rebase with those the plan was made
  for, and fails when they differ. Git then stops before it changes anything.
- The plan stays until the rebase ends, so its messages also apply after Continue. The helper marks
  git's own folder for the rebase, which git removes when the rebase ends in any way. Without the
  mark a plan left behind counts for nothing. Abort does not need the plan.
- The helper writes only inside the worktree's Git directory: a hook that commits elsewhere
  inherits the editor.
- Canopy passes its own values for the settings that would change the plan: autosquash, update-refs,
  rebase-merges, fork-point, the missing-commit check, the comment character and the message
  cleanup. The cleanup is `verbatim`, since any other also rewrites commits that are only picked.
  The helper takes git's comments out of a message without a planned text instead; their character
  is one that starts no line of the messages.
- The branch's old tip is kept at `refs/canopy/before-edit/<branch>` (`/` written as `%2F`) until
  the next edit that git begins.

## Alternatives

- Stop at each reworded commit and amend it: no helper, but `git commit --amend` runs the
  `pre-commit` hook, which a rebase's reword does not.
- Replay the commits with Canopy's own code: conflicts, hooks, signing and Abort would no longer
  be git's.

## Later

2026-12-28: the same operation runs from the repository's first commit (`--root`) and onto another
branch (`--onto <tip> --empty=drop`, with the plan covering what that branch lacks). The first
commit is offered only while no remote-tracking branch has it. How the plan and the messages reach
git did not change.

See also [ADR 0005](0005-credential-prompts-through-canopys-askpass.md) and the
[git-rebase documentation](https://git-scm.com/docs/git-rebase).
