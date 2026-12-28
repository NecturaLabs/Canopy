# Feature matrix

Canopy's status per feature, next to three established clients. **Done** means shipped in a
release (build 1661 or earlier); **Unreleased** means merged into `dev` and in the code, but in no release yet (unverified work is tracked in [GitHub Issues](https://github.com/NecturaLabs/Canopy/issues) with the `needs-verification` label); **Planned** means it is tracked in GitHub Issues, and "backend merged" means `canopy-core` has it but no screen uses it yet. Competitor columns reflect their
current desktop releases to the best of our knowledge: Yes, No, Partial, or ? where we have not
verified it. Correct any cell you can verify, citing the source in the pull request.

Update this table in the same change that adds or alters a feature.

## Platforms

| Feature | Canopy v0.1 | Fork | GitKraken | Sourcetree |
|---|---|---|---|---|
| Linux | Done | No | Yes | No |
| macOS (signed ad hoc, not notarised) | Done | Yes | Yes | Yes |
| Windows | Done | Yes | Yes | Yes |
| Native (non-Electron) UI | Done | Yes | No | Yes |
| One-line install into its own folder, with uninstall (Linux, macOS, Windows) | Done | No | No | No |
| `.deb`, `.rpm`, AppImage and an Arch recipe with every release; a packaged copy leaves updating to the package manager | Done (#95) | ? | ? | ? |
| In-app update: signed update manifest (ADR 0021), download, SHA-256 check and install in place where the installer put Canopy (Linux), the installer elsewhere, then restart | Done | ? | ? | ? |
| Releases named by build number (`build 412 (a1b2c3d)`), shown in About, `--version`, logs and the update check; no version bumps | Done | ? | ? | ? |
| Builds for Linux arm64 and Intel macOS | Done | No | Yes | Yes |
| Network operations through the system `git` (credential helpers, SSH config, hooks) | Done | Yes | ? | Partial |
| Git is checked off the UI thread at startup; if missing, a dialog gives install steps. When a repository opens, its worker checks for `git-lfs` (its attributes use LFS), `ssh` (an SSH remote) and the signing program (`gpg`, `gpgsm` or `ssh-keygen`, or the one `gpg.*program` names). A missing program is reported once per run and is not reported again after restarting while its notice remains in Notification Center. Notices for Git LFS, OpenSSH and GnuPG give install steps for the system and open a guide in your browser only when you click Open install guide. A configured signing program gets a notice to check its configuration, without an install link. | Done | ? | ? | ? |

## Repositories

| Feature | Canopy v0.1 | Fork | GitKraken | Sourcetree |
|---|---|---|---|---|
| Open, init | Done | Yes | Yes | Yes |
| Ignore management: file/extension/folder/pattern rules, preview, local/global exclude, ignored paths, why ignored, stop tracking; optional starter templates on init | In progress (#59) | Yes | Yes | Yes |
| Leftovers of failed or killed operations: Canopy's own staging files are removed at the next start once their process is gone; an update killed halfway is put back and a lock a killed update or install left is taken over (Linux, where the process can be shown gone), each with a notification; a lock whose holder cannot be told is left and reported; a staging file an interrupted save left in a working tree is reported in the notification center with its path and never deleted; Git's lock files stay and git's message names them | Done | ? | ? | ? |
| Clone with live progress; a clone whose submodules cannot be downloaded is kept and opened with git's message, never deleted | Done | Yes | Yes | Yes |
| Several repositories in tabs; closing or changing a worktree preserves unsent commit messages, conflict edits, request comments and new request text for this session, and a comment being written goes with you to the worktree you change to | Done | Yes | Yes | Yes |
| A tab opened without being shown (a restored session, extra command-line repositories) loads when it is first shown: until then it is a name in the strip, with no repository thread, file watcher, fetch or counts (its tooltip says it is not loaded), and the notices a repository raises when it opens (Git settings that differ from the recommendation, leftover files) wait until it is first shown; the shown tab loads at once, whichever way it becomes the shown one (#62) | Done | ? | ? | ? |
| Background work is bounded however many tabs are open: at most four automatic fetches run at once (a tab that falls due meanwhile waits for a free slot, longest waiting first; a fetch you start is never held back), and the refreshes file changes cause in tabs that are not shown share two to four runs at a time by the number of cores, while the shown tab always refreshes at once (#62) | Done | ? | ? | ? |
| Welcome shows Open, Clone and New above recent repositories. The actions stay visible at double zoom in a 900 × 560 window | Done | Yes | Yes | Yes |
| Browse a signed-in account’s repositories from Welcome, off by default (Settings → Integrations → Browse my repositories): on github.com, gitlab.com and the self-hosted GitLab servers you listed, your own, those of your organizations or groups, and the ones you starred. Each list is read only when you pick it. Rows show who can see a repository and whether it is a fork; filter what is loaded, load another page (1,000 repositories at most), or choose one to fill in the Clone dialog | Done | Yes | ? | ? |
| Auto refresh (file watcher, window focus) | Done | Yes | Yes | Yes |
| Submodules: a sidebar section with state, open in a tab, initialize/update, sync, add and confirmed remove; Discard on a submodule's row in Changes goes back to the recorded commit and throws away changes to its tracked files, keeps its untracked files unless Settings → Git → Discard in a submodule says to delete them (a settings file cannot), and refuses to leave a commit on no branch; a submodule's diff lists the commits between its two pointers; pull, checkout and clone bring submodules along (Settings → Git → Update submodules) | In progress (#60) | Yes | Yes | Yes |
| Worktrees: a sidebar section lists the working folders with their branches (the open one marked) and switches to one in the current tab; the toolbar's Worktree button (and the palette's New worktree…) opens a dialog that adds one on a new or an existing branch in a chosen folder (`git worktree add`; the toolbar's Branch and Worktree tooltips say when to use each), and git's refusal (branch already checked out, folder not empty) shows in the dialog, which keeps the branch and folder entered (a toast only once the dialog is closed), while Create worktree says what is missing; stale linked worktrees can be removed through cleanup | Done (#138) | Yes | Yes | ? |
| Removing a linked worktree: Remove worktree… in its row's menu (and Remove worktree … in the palette) opens a confirmation that names the folder, says its branch stays with its commits, and lists what the removal deletes: modified tracked files, untracked files, ignored files and folders, commits that no branch, remote branch or tag contains but its detached `HEAD` or its own refs (`refs/worktree/*`, a bisect's refs) hold, naming which hold them (a folder whose own refs cannot be read is refused), and a rebase or bisect in progress there; it also says that commits only its `HEAD` log or its own refs (`refs/worktree/*`) hold are lost. A folder holding changes or untracked files needs a second, destructive confirmation ("Remove and delete 3 changed files", `git worktree remove --force`); otherwise git runs without `--force`. The checks run again right before git, and a folder that changed since the confirmation is refused with the reason (the comparison covers every listed path, not only the few shown, and the names and sizes inside each ignored folder). Not offered for the main folder, the folder open in this tab (the row says to switch first) or a locked one. Refused with the reason: a folder with submodule repositories, initialized or kept after `git submodule deinit` (git refuses those without `--force`, which deletes the repositories and any commits never pushed; the check is the worktree's `modules` folder, so it holds for names that are not UTF-8 too); a folder with another repository inside it (bare ones too), also inside an ignored folder or in a folder whose name is not UTF-8, or another worktree of this repository (`--force` would delete them); one open in another tab, which names that tab (core compares the folders by what they resolve to, so a link or a `..` spelling counts, and reads the tabs again when the removal runs). A registered folder that is gone shows as missing, one that is locked shows as locked with git's reason in its tooltip, and Forget missing worktrees… (`git worktree prune`) asks git which worktrees it would forget (`prune --dry-run`, run in English so the lines parse in any language) and lists each with git's reason, says that it removes git's record of each (the repository's entry for it: `HEAD` and reflog, index, `config.worktree`, `refs/worktree/*`, submodule repositories, any operation in progress), that no folder is deleted and the branches stay, and that commits only such a worktree's `HEAD` log or its own refs hold are lost. Each row names a rebase, bisect, merge, cherry-pick or revert in progress there, submodule repositories that are deleted with any commits never pushed, and the commits that no branch, remote branch or tag contains but its detached `HEAD` or its own refs (`refs/worktree/*`, a bisect's refs) hold, naming which hold them. The `HEAD` is read from the entry's own file, so an entry whose name libgit2 rejects (a space, say) still shows it, and one whose `HEAD` or own refs cannot be read blocks the forgetting, as does an entry name git's list cannot tell apart from another (a colon in it, or a space at either end). It also refuses if git would forget a folder Canopy does not see as gone (one that exists but cannot be read), or when the set changed since the confirmation (a folder that goes missing in the one process spawn between that last check and the prune is accepted). Checking out a branch that a missing worktree holds says to forget it; locking and unlocking stay in git. An untrusted repository refuses both | Done (#90) | Yes | ? | ? |
| Clean up old branches and worktrees…: configurable commit-age period (Settings → Git, default 90 days), preview and confirmed removal of linked worktrees and local branches, protecting dirty worktrees and unmerged commits | Implemented (#91); live verification pending | ? | ? | ? |
| Git LFS: an `LFS` tag on every file the attributes store with it (Changes lists and commit details), "not downloaded" on a file that holds only its pointer, one status bar entry that downloads the missing objects (`git lfs pull`); a diff card with each side's size and object id, old to new, instead of a diff of the file (the content is compared only when every side is local, small and text, and never staged by hunk or line); Git LFS dialog (palette: Download LFS files, Fetch LFS objects only, LFS files and tracked patterns…, LFS locks…) with the not-downloaded files, track and untrack of patterns, and lock, unlock and confirmed force unlock; Track / Lock / Unlock in a file's menu. LFS commands run only when asked, never during refresh or auto-fetch, and show git-lfs's own message on failure; with `git-lfs` missing they are disabled with the install steps while tags, pointer state and pointer cards still work. An LFS file whose content equals its pointer is not listed as modified (checked in-process, cached by path, size, time and pointer). Not included: a clone option to skip LFS downloads, image preview of LFS content, `git lfs migrate` and `prune`, `git lfs install` | Implemented (#57); locks not yet verified against a GitHub or GitLab LFS server | Yes | ? | ? |
| Partial clones (`--filter=blob:none`, `--filter=tree:0`): history, commit details and diffs download the missing objects through `git` on demand | Done | Yes | ? | ? |
| Very large repositories | Planned | ? | ? | ? |
| Repository insights: 52 weekly commit counts, mailmap authors, last commit, object storage and local branch comparisons, unique commits, age and merged/stale hints, including conservative tree-based squash hints; local calculations only | Done | ? | ? | ? |
| Local-only repositories (no remote), with quiet status labels and compact Publish/Add remote actions | Done | ? | ? | ? |

In Changes, a submodule with local edits but no change to its checked-out commit shows
**Submodule commit unchanged**. If Discard keeps untracked files, the submodule can still appear
in Changes.

When `GIT_CONFIG_GLOBAL` selects a different Git config, Canopy uses Git's effective global
excludes file for Changes, the ignored-file list, and ignore-rule previews and saves. A
repository-local `core.excludesFile` still takes precedence. The override is private to the
opened repository; it does not change your Git configuration.

Partial clones differ from a full clone in what the views can show without the network. Commit
details list the changed files at once and fetch the line counts afterwards (a commit with more
than 200 files keeps its list without counts). While file contents are not downloaded, a rename
that is not an exact copy shows as a deletion plus an addition, in commit details and in the
staged list of the Changes view, where `git status` would download the blobs to pair them. A
treeless clone after `git reset --soft` downloads the tree of `HEAD` before the Changes view can
list anything, and says why when it cannot. Repositories made by Git before 2.24
(`extensions.partialClone`) do not open; Canopy offers to convert them (it sets
`remote.<name>.promisor` and removes the old setting) after a confirmation, and the commands stay
in the error text. A diff that could not be downloaded keeps its message with a Retry button and
is not asked for again by the status refreshes; its file row carries a "not downloaded" mark
until a read succeeds.

Blame in a partial clone downloads the history it needs in a few large fetches (in a treeless
clone the trees of the commits it walks, newest first; in both kinds the file's versions) and
stops once it can read the file. A blame that fails says why in its pane, with Retry, or Trust…
when downloads are off for the repository; a diff that fails offers the same.

Downloads run on their own only for a trusted repository (see Trust below), because git then
follows the repository's own configuration, which can run programs and contact servers. Elsewhere
Canopy shows what is on disk, says why a read needs a download, and the status bar offers
"Downloads off · Trust…", which opens the same Trust prompt. The chip disappears when its refused
details are no longer visible (ADR 0009).

Repositories in Git's reftable ref format open like any other (#186), and so do SHA-256
repositories.

### Trust

A repository's hooks, configuration and filters can run programs on this computer whenever `git`
runs in it, so Canopy trusts a location before it acts on it (ADR 0014). A repository is trusted
when it lies inside a folder in Settings → Privacy → Trusted folders, at any depth, linked
worktrees and their Git folders included; nothing is trusted by default.

| Feature | Status | Linux | macOS | Windows |
|---|---|---|---|---|
| Opening a repository that is not trusted asks first (Trust or Don't trust), for the active tab; the other restored tabs ask when first active. Trust adds the repository's folders (and a linked worktree's outside Git folders) to the list | Done (#228) | Yes | ? | ? |
| An untrusted repository is read-only: History, diffs and blame still show, every action (stage, commit, checkout, fetch, pull, push, ...) is refused with a toast that says why, background fetches skip it, and a banner above History, Changes and Pull requests offers Trust… | Done (#228) | Yes | ? | ? |
| The trusted list keeps only outer folders: adding a parent replaces the folders below it and a covered folder is not added; Settings explains it behind the help mark | Done (#228) | Yes | ? | ? |
| Folders are compared by what they are on disk, not by spelling, so capitalization and links never decide (a volume that ignores capitalization recognises `SRC` as `src`; one that does not does not) | Done (#228) | Yes | Not verified | Not verified |
| Trust safety switch (Settings → Privacy): off asks for confirmation and stops all prompts and refusals; Settings shows a notice on every page while it is off and keeps the list; a settings file never sets the list or the switch | Done (#228) | Yes | ? | ? |


A download of the working tree status that failed (server unreachable) is remembered: the
refreshes the file watcher makes show the same message without trying the network again, until
the user presses Retry or Refresh. A download is killed after ten minutes.

An untrusted repository starts no program: the refusal of an action names what the repository's own
files would run (`core.sshCommand`, `hook pre-commit`, `filter.lfs.clean`, a merge driver, a
credential helper, `gpg.program`, a `submodule.<name>.update` command ...), and the reads that run
`git` (blame, a file's history, the change search) switch off textconv and external diff programs
on their command line. The branch cleanup's squash-merge check and the update-from-base preview
use `git merge-tree`, which runs merge drivers: an untrusted repository skips the squash check
(and trusting it runs the check) and refuses the preview. Every git command Canopy runs disables
`core.fsmonitor`, which a repository can set to a command that git would run on every `git status`.
In a trusted repository git runs these as in a terminal.

## History

| Feature | Canopy v0.1 | Fork | GitKraken | Sourcetree |
|---|---|---|---|---|
| Commit graph with coloured lanes | Done | Yes | Yes | Yes |
| Ref labels (HEAD, local, remote, tags) | Done | Yes | Yes | Yes |
| Author avatars | Done (GitHub/GitLab pictures, initials fallback) | Yes | Yes | Yes |
| On-demand History search by message, author or commit ID (Ctrl+F or `/` toggles it): counts what it found ("2 of 29 commits") and selects the first result. Clearing it returns to the commit, file and place in the list from before; a result you clicked, moved to or opened (its details or a file) stays selected instead, and so does a branch, tag or file version you go to. While older commits are not loaded, Load more commits ends the results. A search that finds nothing says so in place of the table and the details, with Clear search | Done | Yes | Yes | Yes |
| Commit details: summary, copyable commit ID, parent links and author picture/name in the header; scrolling description and changed-file card, per-file diff, expand/return and compact full view | Done | Yes | Yes | Yes |
| Incremental loading ("Load more") | Done | ? | ? | ? |
| Search the history for changed text (Shift+F in History, or the palette): the commits and files whose change added or removed a string (`git log -S`) or touched lines matching a regular expression (`-G`), newest first, up to 300 commits; a result opens that commit with the file's diff; reads blobs through the git CLI with lazy fetch off and no textconv or external diff, so a partial clone downloads nothing (an object it lacks fails the search with git's message) and a repository's own diff programs never run; the searched text is not logged | Done | Yes | ? | ? |
| File history: the commits that changed a file, followed back through renames (`git log --follow`), from the Changes file menu, a commit's file menu or the command palette; choosing one opens that commit's diff of the file, leaving the working tree alone; each row keeps its author and date whole (the summary is cut first), a merge commit that lists no change to the file shows a merge glyph instead of a status, and the dialog says when it lists only the commits up to the one it was opened from | Done | Yes | Yes | Yes |
| Blame: a file's lines with the short id, author and date of the commit that last changed each (follows renames); the Blame button in a file's diff header, or "Blame selected file" in the command palette, shows it in place of the diff, as of the commit being viewed or the working tree; lines in a row from one commit name it once, on the first of them in view, and again on the line under the pointer, with a rail in one colour down the run; clicking a line's commit opens it in History; changes not committed yet are marked | Done | Yes | Yes | Yes |
| Reflog view: where `HEAD` of the open working folder, or a branch you pick, has pointed, newest first, with the selector (`HEAD@{2}`), the commit, what Git recorded and when. From the clock button at the end of History's header or the palette ("Reflog…"). Choosing an entry opens its commit, also when no branch holds it any more; its menu checks it out, starts a branch there or resets the current branch to it. It reads the newest 1,000 entries, runs nothing and creates no log | Unreleased (#78) | ? | ? | ? |
| Undo the last operation of a repository: a commit or amend, merge, pull, rebase, commit edit, cherry-pick, revert, applied patches, reset, checkout, a branch or tag created, deleted or renamed, a dropped stash. Offered on its notification (in the notification center unless cards for finished operations are on), beside the "Committed" receipt and in the palette ("Undo last operation"), until something else moves what it is about | Unreleased (#78) | ? | Yes | No |
| History minimap: click or drag beside a long, unfiltered graph to scroll through loaded commits without changing the selection | Unreleased (#101) | No | ? | No |
| Signature verification badges | Done: distinct verified, invalid, unavailable, untrusted and expired/revoked marks in commit details and the author card; only verified signatures use the trusted mark; checked by git in trusted folders only | ? | Yes | ? |
| Commit identity card and parent links in commit details | Done: the author name opens a card (email, committer when different, signature, profile or forge search link, picture hint); parents select their commit | ? | Yes |

In unfiltered History, scrolling or refreshing keeps keyboard focus on the same commit if it is
still loaded. When it is offscreen, Shift+F10 offers Copy commit ID and Copy message for that commit.
The minimap is on by default; turn it off in Settings → Appearance → History minimap. It hides
in narrow panes, while searching, or when three screens or fewer are enough to show the loaded history.

Operation state and guarded Continue/Abort actions stay visible in History, Changes and Requests.
A merge has Abort there and, with no conflict left, Commit merge, which goes to the composer that
finishes it. The banner names both branches, and turns to the success tone when every conflict is resolved.
The merge composer names the conclusion and prefills Git's merge message without replacing a draft.

Undo asks first and says what moves where ("main moves from a1b2c3d back to d4e5f6a. The commit's
changes stay staged."). It runs only while the repository is as the operation left it, with nothing
in progress, and never `git reset --hard`:

- A commit or amend goes back with `git reset --soft`, so its changes stay staged; a new commit's
  message returns to an empty composer. A commit that ended a merge is undone as the merge.
- What brought commits in or rewrote them goes back with `git reset --keep`: uncommitted changes
  stay in the files, though nothing stays staged, and Git refuses when one would be overwritten. A
  file that is staged and has changed again since stops it, because its staged version would be lost.
- A reset is undone the way it was made, but a hard reset's discarded changes do not come back.
- A deleted branch comes back at its old commit without its upstream setting and reflog.

There is one level: the last operation of each tab, kept in memory. Not offered: discards, staging,
pushes and fetches, saving or applying a stash, git-flow, worktrees, submodules, remotes and ignore
rules. For anything older there is the reflog, and History → Revert or Reset. Changes that were
discarded before they were ever committed or stashed are not in the reflog and cannot be restored.

## Working copy and committing

Git identity can be inspected and changed in Settings → Git: the name and email Git would use for
the next commit, where each comes from (environment variable, repository or global configuration, or
Git's own guess), and a save or clear (after a confirmation) for this repository or for every
repository. Canopy writes only `user.name` and `user.email`, never signs in as someone else and
never invents values. The Changes view warns, with a link to Settings, when Git has no usable
identity, guessed it, or the values look like placeholders; Git's own error still appears if you
commit anyway. After the consent dialogs, first launch asks once for a global identity when none
is configured. History's "Author" column shows what each commit recorded, which does not
change when current settings change; Canopy never rewrites existing commits to fix an author.

| Feature | Canopy v0.1 | Fork | GitKraken | Sourcetree |
|---|---|---|---|---|
| Unstaged, staged and conflicted lists (empty ones hidden while another has content) | Done | Yes | Yes | Yes |
| Clean working tree summary: branch status, Push/Pull/Publish, last commit | Done | ? | ? | ? |
| Stage, unstage, discard per file and all (Ctrl/Shift-click select several files; Stage N files beside Stage all); Stage all and Unstage all leave conflicted files, and the merge they belong to, as they are | Done | Yes | Yes | Yes |
| Untracked folders the status lists as one entry (a folder holding a repository of its own, or any top folder when there are very many untracked files) are listed under "Untracked folders" with a Stage action; staging one that holds a repository asks first, since Git records it as a link nobody can clone, and Stage all leaves such folders out and says so | Done | Yes | ? | ? |
| Publish any local branch (not only the checked-out one) to a remote from its context menu, making the remote branch its upstream | Done | Yes | ? | ? |
| Hunk staging, unstaging and discard | Done | Yes | Yes | Yes |
| Line-level staging | Done | Yes | Yes | Yes |
| Diff with old and new line numbers | Done | Yes | Yes | Yes |
| Side-by-side diff: scroll both panes together to read long lines; line numbers and change markers stay in place. New or deleted files stay in one column. A diff pane narrower than 760 points shows unified and keeps the choice for when there is room; choosing Side by side there shows it anyway, in that tab. Focus first changed line scrolls both halves to the first character that differs. | Done; scrolling and fixed numbers unreleased (#391) | Yes | Yes | No |
| Syntax highlighting in diffs, blame and conflicts | Done | Yes | Yes | ? |
| Image diff: local PNG and JPEG, old and new side by side | Unreleased | Yes | Yes | ? |
| Ignore whitespace, context lines setting | Done | Yes | Yes | Yes |
| Commit composer with Subject and Body fields and a subject counter (Enter in the subject moves to the body; Ctrl+Enter commits and leaves the boxes); pinned to the bottom of the file column, says why Commit is disabled in its tooltip; after a commit the button, or the clean page's title when nothing is left, says "Committed" and the commit ID for a moment | Done | Yes | Yes | Partial |
| Unsent commit message kept when its tab closes, until the repository opens again (same session) | Done | ? | ? | ? |
| Amend; turned off again, the message from before comes back | Done | Yes | Yes | Yes |
| Amending a commit its upstream already has asks first: it rewrites published history and the next push needs force-with-lease | Done | Yes | ? | ? |
| The commit template (`commit.template`) fills an empty message field once per tab in trusted folders, including after trusting an open tab; a draft or an amend keeps its text | Done | Yes | ? | Yes |
| Commit signing (GPG/SSH) | Planned | Yes | Yes | Yes |
| Commit message checks: a subject or body line longer than 72 characters is reported under the fields (Settings → Git → Commits → Check commit messages, on by default); long URLs, indented and quoted lines are left alone, and a hint never blocks the commit or changes the draft | Done | ? | Yes | ? |

In Changes, use **Focus first changed line** in the command palette to scroll to the first
selectable line without changing the selection. Press Enter when the line has focus to select it.

Unstaged diffs refuse actual symbolic links when `core.symlinks=false`, because libgit2 would
otherwise read their targets as regular files. Git's ordinary-file link emulation still works.
Link diffs label their target paths; a file turned into a link (or back) shows the old side removed
and the new side added, as `git diff` does, with the link's target text and never the file it points
to, and its hunks offer no actions (stage or discard the whole file); mode
changes remain visible alongside content changes. A file or link replaced by a submodule (or
back) shows both text sides, including the recorded submodule commit, in the usual unified or
side-by-side diff. Changes between two submodule pointers retain the commit-list card.
Type-change previews omit content when either side exceeds 256 KiB, with an explicit size
notice instead of a binary label or zero-change counts. Commit file counts are independent
of that preview limit.

### Submodule recursion check ([#60](https://github.com/NecturaLabs/Canopy/issues/60))

On Linux `dev` (`0f4c62da`, Git 2.56.1), a disposable local superproject recorded two
revisions of the [public ripgrep repository](https://github.com/BurntSushi/ripgrep)
as an HTTPS submodule. With updates off, a clone left the submodule uninitialized.
With updates on, the clone fetched it over HTTPS and checked out the older commit
recorded by the superproject, not the remote branch tip.

From copies of the initialized clone, checkout and fast-forward pull both advanced the
superproject’s recorded submodule commit. With updates off, the submodule stayed at the
older commit. With updates on, Canopy moved it to the new recorded commit. These four
cases used objects present after the initial HTTPS clone. The superproject transport
was local; SSH, a release build from main and native Windows/macOS were not checked.

## Branches and merging

| Feature | Canopy v0.1 | Fork | GitKraken | Sourcetree |
|---|---|---|---|---|
| Create (from any commit), checkout, rename, delete | Done | Yes | Yes | Yes |
| Delete with `git branch -d`, forcing only after Git refuses and you confirm | Done | ? | ? | ? |
| Checkout remote branch as tracking branch | Done | Yes | Yes | Yes |
| The local branch menu opens its configured upstream branch on GitHub or GitLab, even if the remote name contains a slash or Git stores the tracking ref under another name. If the upstream remote is not selected for Hosting, creating a pull or merge request opens the form in your browser. A form opened in Canopy refuses to submit if the hosting destination changes. | Unreleased (#416) | ? | ? | ? |
| Ahead/behind badges | Done | Yes | Yes | Yes |
| Sidebar marks the branch, remote branch, tag, stash or worktree you clicked while History shows its commit (the checked-out branch on opening), apart from the checked-out branch (accent check) | Done | Yes | Yes | Yes |
| Sidebar rows sit indented under their section header; a new tab opens only Branches (Worktrees, Remotes, Tags, Stashes and Submodules start closed) and keeps the sections you open or close, saved per repository (its worktrees share them) and restored when reopened; Add remote… is in the palette and the local-only card | Done | Yes | ? | ? |
| A branch checked out in another worktree opens it (double-click or Open worktree) instead of a checkout Git would refuse | Done | Yes | Yes | ? |
| Merge a branch into the checked-out one, both named in the menu and the palette | Done | Yes | Yes | Yes |
| Rebase the checked-out branch onto another, both named in the menu | Done | Yes | Yes | Yes |
| Merge, rebase, cherry-pick in progress: continue (a merge is committed) and abort; Unstage all asks first, a rebase names its branch | Done | Yes | Yes | Yes |
| **Edit commits after this…** in History, or on the palette for the selected commit: an interactive rebase of up to 200 commits on the checked-out branch. The menu of the repository's first commit also has **Edit commits from this one…**, while no remote branch has that commit. **Edit commits first…** in the Rebase dialog edits the branch's own commits on their way onto the chosen branch, and leaves out the ones it already has. Pick, reword, edit, squash, fixup or drop commits, and drag them into another order; every step has a key (J/K, P, R, E, S, F, D, Ctrl+↑/↓). Reword and Squash open their message at once. The starting button names how many commits it rewrites and drops; it compares the plan with the checkout first and, when that fails, says why and keeps the plan and the messages. Uncommitted changes are stashed around it when autostash is on. Conflicts open Changes, where Continue and Abort work as for any rebase, and an Edit step stops there too. The old tip is kept at `refs/canopy/before-edit/<branch>` | Unreleased (#79) | Yes | Yes | Yes |
| The commit editor warns about commits already on the last recorded upstream, without contacting the server. It refuses merges, shallow or partial clones, a range it cannot read whole and a checkout that changed. A plan holds up to four message drafts of 32 KiB each; closing the dialog discards it. | Unreleased (#79) | ? | ? | ? |
| Merge modes: fast-forward when possible, no fast-forward, fast-forward only, squash | Done | ? | ? | ? |
| Built-in 3-way conflict resolver; the stage key does not stage a file that still has conflicts, and text written by hand is kept when another choice closes its editor | Done | Yes | Yes | No |
| Choices and unfinished edits stay with their conflicted file while another one is open in Changes, and come back when it is picked again | Done | Yes | Yes | No |
| Drag a branch onto another to open a merge or rebase confirmation | Done | Yes | Yes | ? |
| git-flow: set up, start and finish feature, bugfix, release and hotfix branches, optionally pushing the result | Done | Yes | Yes | Yes |
| Branches group into collapsible folders by their `/` prefixes (open by default, remembered per repository, arrow keys like Remotes) | Done | Yes | Yes | Yes |
| Branches show merged, upstream gone and possibly squash-merged markers, with the deciding check in the tooltip | Done | ? | ? | ? |
| Clean up merged branches: `git branch -d` for proven ones, `-D` only after a confirmation, never the checked-out branch, the base or `main`/`master`/`develop` | Done | ? | ? | ? |
| Update from base: fast-forward, or Rebase (recommended) or Merge when diverged | Done | ? | ? | ? |
| Bisect: start with a known good commit from History or with only the current bad commit from the palette. The banner shows the checked-out commit. If the next candidate is loaded in the unfiltered History list, Canopy selects it and scrolls to it. Mark good, mark bad or skip a confirmed checkout candidate from the banner, History or palette. While a bisect is active, History shows the marks Git recorded, even after reopening. The banner shows remaining revisions and Git’s rough step count when Git can reproduce the estimate for the current checkout. When Git identifies a first bad commit, Canopy shows it and can open its details in History. Reset from the banner or palette to return to the starting checkout. Git refuses if that would overwrite local edits. After starting with only a bad commit, open the menu for a known good commit in History and choose **Bisect: this commit works**. Assign bisect shortcuts in Settings → Keyboard; none are set by default. | In progress (#100) | ? | ? | ? |

Drag a sidebar branch onto the checked-out branch to start a merge, or drag the
checked-out branch onto another branch to start a rebase. Dropping opens a confirmation;
it never runs Git by itself. The worker checks the original worktree and both branch tips
again when you confirm. A moved branch requires a new confirmation. The branch menu and
Merge dialog still work without dragging.

git-flow works without the `git flow` program, on the AVH configuration keys (`gitflow.*`). Set
up from the palette ("Set up git-flow…") or the Branches menu; Start and Finish are in the
palette ("Start a git-flow branch…", "Finish a git-flow branch…") and the branch menu, with no key of their own. Finish
checks every merge with `git merge-tree` first and refuses on a conflict with the paths, changing
nothing, so it needs Git 2.38 or later: with an older Git the dialog says so and Finish stays
disabled (the squash marker is skipped the same way). A single-commit feature or bugfix
fast-forwards when possible, matching AVH; a diverged branch still merges, and a larger branch
keeps a merge commit. "Rebase onto develop first" (feature and bugfix; a rebase that conflicts is
aborted and the branch left as it was) rewrites the branch, as `git flow feature finish -r` does.
A hotfix merges into the open release branch instead of develop when there is one, as the nvie
model says (the dialog says so); AVH's own behaviour there is unverified. Finish can then push
develop, plus production and the tag for a release or hotfix, and delete the finished branch on
the remote after a labelled confirmation.

The merged markers and the cleanup measure branches against one base: `develop` in a git-flow
repository, else the default branch of `origin` (or the first remote with one) as its
remote-tracking branch, else a local `main` or `master`. A branch counts as merged when its tip is
reachable from the base (proof: `git branch -d` suffices; a merge glyph), as
gone when its upstream was deleted on the remote (a crossed-out cloud), and as possibly
squash-merged when merging it would change nothing (merging arrows; a
heuristic, skipped past 150 branches and on Git before 2.38). The tooltip names the check and
screen readers hear it with the name. Update from base takes its base from the branch: a git-flow
branch's kind (hotfix from production, the rest from develop), otherwise the default branch of the
remote its upstream is on. A remote base is compared as last fetched, so fetch first.

## Remotes

| Feature | Canopy v0.1 | Fork | GitKraken | Sourcetree |
|---|---|---|---|---|
| Fetch (all remotes, prune) | Done | Yes | Yes | Yes |
| After a fetch that prunes (Fetch, a pull's fetch, the background fetch), the local branches whose upstream the remote deleted are deleted with `git branch -d`, so only merged ones go; never the checked-out branch, one checked out in another worktree, `main`, `master`, `develop`, a protected or remote default branch, or in an untrusted repository. One notice lists them (the bell only, after a background fetch). Settings → Git → Remove deleted branches, on by default; while Canopy follows the git configuration, `remote.<name>.prune` and `fetch.prune` decide whether the fetch pruned | Done (#216) | ? | ? | ? |
| Pull (fast-forward or rebase per git config) | Done | Yes | Yes | Yes |
| Pull checks first: fast-forward only by default, asks Rebase (recommended) or Merge when branches diverged, remembered for the repository or, where Canopy's own setting asked for fast-forwards, for every repository, and names the files before a pull that would conflict; a merge commit names the upstream branch and remote while bringing in exactly the checked commit | Done | ? | ? | ? |
| Repository settings: Overview, Remotes and hosting, Pull, push and commit, Diffs and Git configuration are grouped under This repository. Search results can open their own page, and editable settings can also be changed in place. | Done | ? | ? | ? |
| Git configuration: read only until Settings → Git → Edit my Git config is on (off by default; a settings file cannot turn it on), then editable supported values in Settings → Git (global) and This repository → Git configuration (local), with values, scopes, files and recommendations; Use recommended writes the non-sensitive recommendations globally after confirmation; a repository's reset button removes only its own override (a global value is changed, never cleared), preserving included configuration and repository choices; the first branch is global only, since Git reads `init.defaultBranch` only to create a repository; canonical Git booleans and configuration errors are displayed accurately: a value Git refuses is shown as written, with the problem, on its own row; where a value is set reads by scope ("your global Git config", "this repository"), with a path only for an included file, never Git's raw `file:` origin; a search shows rows only, never the editor's captions; Push destination lists `simple`, `upstream` and `current`, the values Canopy's own push understands, and a `matching` or `nothing` your configuration already holds stays the row's value, with where it is set and why Canopy does not offer it, and is never rewritten unless you pick another value. Every setting has a recommendation, and the closed select says "(Recommended)" after the selected value while it is the recommended one, whether set or unset (an unset row shows the recommendation); line endings and signing, which Canopy leaves to Git, show the value Git uses while unset. Line endings follow GitHub's guidance (LF on commit; on Windows also CRLF on checkout), signing stays off and signs with SSH once on; Use recommended leaves line endings and signing alone. The pull recommendation is fast-forward only (`pull.ff = only`, with `pull.rebase = false` beside it), and the diverged-pull dialog's "Rebase (recommended)" is the recommended way to combine when branches did diverge. Every recommendation has its reason, Git's own default and its source in [ADR 0024's audit](adr/0024-follow-git-configuration-and-guard-pulls.md#audit-of-the-recommendations-2026-10-14), checked against Git's documentation on 2026-10-14; commit cleanup is git's own `default`, which keeps a `#` line typed in Canopy and strips git's template from a message written in an editor, and a merge stashes uncommitted changes as Autostash says (a squash merge never does, since git would leave them hidden until the next commit); while following git config, Settings keeps the Autostash switch visible when only merge or rebase autostash is set and names the operation Canopy still controls | Done | ? | ? | ? |
| Repository and Git settings selects show each value once, mark recommended options in their lists (no "Recommended:" sentence in the help text), and distinguish a pinned value from an inherited one with Overridden and a named reset; Settings → Integrations lists the system's own editor, terminal or file manager once, as "<name> (Default)" (plain "Default" when none is detected; never "Recommended", and no environment variable named), picked only among programs installed on this computer, then the well-known programs that are not installed (Linux and macOS), dimmed and tagged Not installed and never picked, then Custom command…, pinned below a separator so it stays in view however long the list is; a saved program that has gone opens the system's and says so (a saved command with a path counts as that program only when its file is gone: a list entry saves the entry's own path, such as `/usr/share/code/code`; a path to a file that is there runs as typed; the Not installed select also says so to a screen reader); every program once, merged by what it runs, never by its name, with a program's server, daemon and client entries (`foot --server`, `footclient`) left out; context lines and whitespace pin and reset together; no select trims a label that fits in three rows and 4096 characters: a control widens to the value it shows and then wraps it, and its list is as wide as its longest entry or wraps it, lined up with the control and inside the window; a label past either shows its first three rows ending in an ellipsis, in the control and in each list row, and its tooltip gives its first 600 characters, then how many there are | Done | ? | ? | ? |
| Settings → This repository → Pull, push and commit → Commit signing states what git will do (signs or not) with the format (OpenPGP, SSH, X.509), the key's id or file name (an inline SSH key is never shown), the program and where `commit.gpgsign` is set, and warns with its fix when signing would fail: the program is not installed, an SSH key is not set or its file is missing, or `gpg.format` is unknown; read from the configuration and `PATH` only, never by running the program; a button opens the file that sets it, preserving non-UTF-8 file names; identity, pull and repository settings share absolute, unquoted configuration origins | Done | ? | ? | ? |
| Settings → Integrations → Programs shows missing Git and tools the active repository needs. Use the official install links for Git, Git LFS, OpenSSH or GnuPG, or read the setup help for a configured signing program. Without Git, Canopy offers the download page before asking for a Git identity. Check again after installation; restart Canopy after a PATH change. The checks run in the background; no browser opens until you click a link | Done | ? | ? | ? |
| Settings → This repository → Remotes and hosting states the outcome first for the tab's GitHub or GitLab remote: requests off (opens Integrations), the CLI's sign-in refused, rate limited, loading with the GitHub or GitLab CLI's sign-in and its account, no credential (the CLI is not installed, signed out, short of a scope or failing; public repositories still load) or not requested yet; it names the remote and host it is about and lists the other GitHub or GitLab remotes, which are not loaded | Done | Yes | ? | ? |
| Settings → Accounts is the only place hosting access is set up, and it holds no token: Canopy uses the sign-in of the GitHub CLI (`gh`) and GitLab CLI (`glab`), read into memory and sent only to its own host. A card for github.com, gitlab.com, each GitLab host listed in Integrations and up to four hosts of open repositories (any others counted in one line) checks when the page opens, at most four checks at a time (and on Check again, also after installing or signing in) and says: the CLI is not installed (Install GitHub CLI or GitLab CLI opens the official install page); signed out, or short of a scope (the exact command, `gh auth login --hostname <host>` or `gh auth refresh --hostname <host> --scopes repo`, with a button that copies it; Canopy never runs the interactive login or opens a terminal prompt); signed in (the account and the scopes the CLI lists); or the CLI failed (its words). Nothing runs while Pull and merge requests are off or before the start-up questions are answered. A check for a listed host whose sign-in changed restarts that host's open tabs; hosts past the four repository cards are not checked, so reopen such a repository's tab after signing in. A `tokens.json` saved by an earlier build is deleted at start, and `GH_TOKEN`, `GITLAB_TOKEN` and git's credential helper are no longer used (ADR 0017) | Done | ? | ? | ? |
| A pull fetches once: after its check it brings in what it fetched, so a credential prompt comes once | Done | ? | ? | ? |
| A rebase that stops on conflicts takes you to Changes, like a pull | Done | ? | ? | ? |
| A pull that stops on conflicts, or whose set-aside changes conflict when they come back, opens Changes to resolve them | Done | ? | ? | ? |
| Push, setting upstream when missing | Done | Yes | Yes | Yes |
| A push (branch, new branch, tag, Flow finish) that would record a submodule commit no remote has stops before sending anything and names the submodules, whether Update submodules is on or off; a `push.recurseSubmodules` in your git configuration decides instead; a submodule with no remote of its own is not checked (git skips it) | Done | ? | ? | ? |
| Force push with lease: overwrites only the remote tip your last fetch saw, which the confirmation shows (`--force-with-lease=<ref>:<oid>`, empty when nothing was fetched). A commit someone else pushed is refused with git's message, titled "Force push stopped", with a hint to fetch and look and a Fetch button (the hint says so when the branch was never fetched), even when a fetch (the automatic one too) brought it in after the question. When no fetch setting of the remote tracks the destination, the force push is refused before the question, with the `git config` command that adds one | Done | Yes | ? | ? |
| The force push confirmation names the branch, the remote branch it overwrites and the tip it was at | Done | ? | ? | ? |
| A pull asks again when the remote changed while you decided | Done | ? | ? | ? |
| The status bar says when a branch is not tracking a remote branch of the same name that exists; Push says Publish for a branch its remote does not have | Done | ? | ? | ? |
| In-app credential and SSH passphrase prompts | Done | Yes | Yes | Yes |
| Pull request integration (GitHub) | Done | ? | Yes | ? |
| Merge request integration (GitLab, including self-hosted) | Done | ? | ? | ? |
| The sidebar's About section shows what GitHub or GitLab says about the repository: description, topics, visibility, fork origin, stars, forks, watchers (GitHub), open issues and requests, default branch, licence, main language and last push. It starts closed and asks the host only while it is open, keeps the answer in memory for twelve hours, hides what the host leaves out, and has its own switch (Settings → Integrations → Repository details) | Done | Yes | ? | ? |
| Create a repository on GitHub, gitlab.com or a listed self-hosted GitLab (palette: Create repository on GitHub or GitLab…): under your account, an organization or a group, private unless you choose Internal (self-hosted GitLab) or Public, after a confirmation that names all of it. From Publish, Create it on GitHub or GitLab… also adds it as the remote and pushes the current branch; typing a repository that exists still works. A lost answer is never sent again | Done | Yes | ? | ? |
| Open a commit, branch or remote on GitHub or GitLab | Done | ? | ? | ? |

## Commits, tags and stashes

| Feature | Canopy v0.1 | Fork | GitKraken | Sourcetree |
|---|---|---|---|---|
| Checkout commit (detached) | Done | Yes | Yes | Yes |
| Cherry-pick; one whose change the branch already has says so and leaves nothing in progress (revert too) | Done | Yes | Yes | Yes |
| Revert | Done | Yes | Yes | Yes |
| Reset current branch (soft, mixed, hard) | Done | Yes | Yes | Yes |
| Copy commit ID or message | Done | Yes | Yes | Yes |
| Tags: lightweight and annotated, delete, push | Done | Yes | Yes | Yes |
| Stash: save (message, untracked), apply, pop, drop; an apply or pop that conflicts stops for you in Changes (a Needs your attention notice) and keeps the stash; not offered while a file is conflicted | Done | Yes | Yes | Yes |
| Pop and drop act on the stash you picked, by its commit, even if the list changed | Done | ? | ? | ? |
| Patches: Export commits as patches… in a commit's menu writes the commit, or it and up to 49 commits before it along first parents (How many commits), as numbered .patch files with their authors, skipping merge commits, which git has no patch for; Apply patch… in the palette applies a file or a folder of them as commits, stopping in "Applying patches" for conflicts | Done | Yes | ? | Yes |

Requests supports Ctrl+Shift+A to approve and Ctrl+Shift+M to open the merge confirmation,
with the same state and busy guards as the buttons.

Without a GitHub or GitLab remote, the requests view offers Publish… for a repository with no
remote and Add remote… for one whose remotes are elsewhere.

Request actions stay tied to the repository, hosting project and sign-in session they were offered
in. If that target is no longer active when you submit or confirm, Canopy cancels the action.
Open the request there again to retry.

Settings → This repository → Remotes and hosting can pin requests, author pictures and hosting
links to a GitHub or GitLab remote. Automatic follows the current branch’s upstream, then origin, then the
first eligible remote. If the chosen remote disappears or points to a different project, hosting
pauses. Restore the original remote, choose another, or select Automatic to resume; Canopy
does not load a fallback on its own. Changing projects clears the old request view and search.
Pinned worktrees keep their request filters in the current tab only. Automatic worktrees restore
free-text and author filters only for the same hosting project. The remote choice and saved
request filters are local and are not exported.

In small windows, choose a row to read the request. Actions shows the branches and review
controls. Use List or Escape to return to the selected row. Expanding the window restores
both panes and keeps the selection and draft comment.

Request list icons show lifecycle and draft state. A row leads with the request's number and title
(`#154 Title`, `!154` for a merge request), which wraps to a second line before it is cut, then the
author and when it was last updated with the labels at the right, then the first lines of its
description as plain text. The preview flattens Markdown, drops HTML comments and tags, and shows
a linked image (a badge) as its alt text. A middle dot separates paragraphs, and a request without a
description shows no preview. Titles, author names, label names and check names drop characters that
do not show or that reorder text (zero-width spaces, blank fillers, text-direction controls), show a
line break, tab or Braille blank as a space, and lose spaces at their ends. The branches are in the
request's header and the row's tooltip.
A button in the list's toolbar (or Settings, Appearance, Request list) switches the items to dense:
one line per request with the number, title, labels, checks and comments, and no author line or preview. The
choice is remembered across restarts, defaults to Comfortable and is separate from the whole-app
density. The number, author and age each have a distinct colour. A label's name sets its fallback
colour in both the list and the request header; the count of hidden labels stays neutral.
A chat badge in either density shows positive comment counts when there is
room; the tooltip and screen reader still give the count in narrow rows. Zero and unavailable
counts are hidden. GitLab supplies its user-note count in the list; GitHub supplies conversation
comments (not inline review comments) in the existing signed-in queries. No extra request is sent
for the count. The description comes
with the list response, so a row costs no request of its own. The request list shows each
request's checks (passed, failed, running) and review (approved, changes requested, and on GitHub
review required) without opening it when the CLI gave Canopy a credential for the host; without one a row
shows them once the request was opened in the session, and until then a faint question mark says
they are not loaded (a request with no checks shows nothing).

The list narrows and orders the requests it has loaded, the 100 most recently updated and any
later pages, with no further request: a filter field over number (`154`, `#154`, `!154`; a number matches
as part of a request's number, so `12` also finds 112), title, author and the start of the
description (every word must match; Ctrl+F or `/` in the Requests view puts the caret in it), a
Filters popover for
draft, checks (passed, failed, running), review (approved, changes requested, required) and
author, and a Sort menu (recently updated, newest, oldest, number, title, author). A line under
the field counts what is shown and clears the filters; a list with nothing left says so and
offers the same. The filters and the sort are kept per repository (its worktrees share them),
across restarts, and stay out of settings export and import. Up and Down, j and k move through
the list in the order shown.

Request details load up to five pages of 100 entries per list: reviews, comments, check runs
and commit statuses on GitHub, and notes and pipeline jobs on GitLab. The details name
incomplete lists, including when the first page cannot load. For a longer GitHub review
history, Canopy uses the newest pages when GitHub supplies the last page. Reviews from an
incomplete list do not count as a current verdict.

The list loads 100 requests at a time. When the host holds more, the next page loads by itself
once the end of the list is half a view away, with a spinner at the end; pages keep loading while
the filters show none of their rows. A page that fails is a toast, and the end of the list waits
for the next load of the first page (the timed refresh or a reload) before asking again. Only the next page is fetched: the pages
already loaded are not fetched again, the selection and the scroll position stay, filters and
sorting cover everything loaded, and each new page gets its checks and reviews like the
first. GitLab's Closed tab reads the closed and the merged requests page by page, so a page may
carry up to twice as many rows. A reload drops the extra pages; the timed refresh keeps them.

When the host holds more than the first page, the field's text, the draft choice, the author and
the newest or oldest sort go to the host after a short pause in typing, so they reach requests that
are not loaded (GitHub: its search, which needs a sign-in; GitLab: the list's own search, author and
draft parameters). The text matches titles and descriptions of the first eight words, not
authors or numbers, and GitHub's search holds at most 1,000 results. The
checks and review filters and the number, title and author sorts the host cannot do, so they cover
the rows loaded: the line under the field says "found" instead of "shown", and the note under the
last row says the host holds more.
The list stays on screen while a search is on its way, and a result that comes after the text
changed again is dropped. Without a sign-in (GitHub) everything stays on the loaded rows.

The list starts at 45% of the pane (320 to 560 points, down to 240 in a pane under 660 points) and follows the window until its width is
dragged or set with the arrow keys; it can be dragged to 60% of the pane or 800 points, and
double-clicking the handle makes it follow the window again.

A request's header actions are one group of buttons of the same size. While it is open they are
all secondary, Check out first, because Merge… below is the one primary; otherwise Open on GitHub
or GitLab leads as the primary. Copy link and More follow. Nothing says which sign-in is in use while it works (Settings → Hosting does); a missing
sign-in, or one the host refused (expired, revoked or short of scope), shows as a warning under the
actions with Open Accounts, which opens Settings → Accounts. The only credential is the signed-in GitHub CLI (`gh`) or GitLab CLI (`glab`); when it is not installed, signed out, short of the `repo` (GitHub) or `api` (GitLab) scope, refused by the host or failing, the warning says why. The Accounts page has the command to sign in again, or the page to install the CLI from. Approve, Merge and Comment are off until then. The CLI's token is held in memory only (ADR 0017).

A request's details start with its summary line (commits, files changed, lines, conflict
state) with the lines in the added and removed colours, as the commit and file diffs show them.

With no list to show, one message takes the place of the list and the details, under the state
switch. A list that could not load says why, with Retry, and with Open Accounts only where a
sign-in would change the answer: the CLI is signed out or its sign-in was refused, and the host
itself did not fail. A project without open (or closed) requests offers Show all. A reload that
fails keeps the rows, their later pages and the open request, however many loads fail, and says over
them why and when they were loaded, with Retry; an open request that alone could not be read again
says so itself. A search that fails leaves the loaded rows filtered here.

The request list stays current without pressing Reload: a fetch (manual or the background one),
pull or push that succeeds refreshes it, and the open request, quietly (no spinner or toast; the
list, selection and open request stay on screen, and a failed refresh keeps them), opening
the Requests view reloads a list older than a minute, and while the view stays open and the window
is focused the list refreshes on a timer: at the background fetch's interval when that is on,
every minute when it is off, doubling after a failed refresh (up to fifteen minutes) and back to
normal once one succeeds. The timer needs a CLI sign-in: without one the requests would spend
the host's small anonymous rate limit, which Reload, actions and author pictures share, so
without a sign-in the list refreshes only on Reload, when the Requests view opens on a stale list
and after a fetch, pull or push. The timer pauses while another view is shown or the window is
unfocused, and while a fetch, pull or push runs (that one refreshes the list when it ends); a
Settings page or a dialog over the Requests view does not pause it. A rate limit holds it until
the host says the limit lifts (an hour at most), else for fifteen minutes; opening the Requests
view and a refresh after a Git sync wait out the same backoff. These use the same list and
details calls as Reload, and only
with hosting on and a list already loaded.

Going back to a request opened within the last minute (A, then B, then A again) shows its details
at once from a small cache of the last 16 loads, without asking the host again. The cache is keyed
by forge host, project and request number, so equal numbers in different projects never share an
entry. A Reload, an automatic refresh of the list, the result of an action (merge, close,
approve, comment and so on) and a change of sign-in empty it, and a failed load is never kept.
Unsent comments are kept apart from it.

Hosting error messages hide the client token after normalizing invisible characters. Profile
lookup errors also hide private request paths and email addresses after that normalization.
A response with the wrong JSON shape reports its failure location without quoting the returned values.

## Interface

| Feature | Canopy v0.1 | Fork | GitKraken | Sourcetree |
|---|---|---|---|---|
| Command palette | Done | Yes | Yes | No |
| Keyboard shortcuts for common operations and a searchable shortcut sheet that reports when nothing matches | Done | Yes | Yes | Yes |
| Keyboard cheatsheet and vim-style single-key actions | Done | ? | ? | ? |
| Settings screen (appearance, Git, integrations, accounts, updates, privacy, keyboard; relative/calendar History dates with English or ISO calendar format) | Done | ? | ? | ? |
| Compact layouts and 80–200% interface zoom (Ctrl+=, Ctrl+- and Ctrl+0 work in dialogs, Settings and the palette too) | Done to 160%; 200% unreleased (#409) | ? | ? | ? |
| Toolbar tools that do not fit move into More with their icons, shortcuts and disabled reasons. The view switcher stays visible; Fetch, Pull and Push or Publish can also move into More. | Done | ? | ? | ? |
| Shared raised controls, larger input targets and visible keyboard focus | Done | ? | ? | ? |
| Keyboard-only use: one Tab stop per list, diff and blame with the arrows inside, F6 from pane to pane, what takes focus scrolled into view, Shift+F10 context menus, modal palette, cheatsheet and dialogs that give focus back | Done | ? | ? | ? |
| A right-click on a commit or file row selects it before its menu opens (several marked files stay marked) | Done | Yes | ? | ? |
| Native folder chooser without blocking the app | Done | ? | ? | ? |
| Configurable keybindings: every action of the palette has a command; Settings → Keyboard can change or clear a shortcut, the tab jumps too, and give an action up to four keys (a key another row uses is refused, naming it, and the reason shows under the row; a key the desktop uses is taken with a warning), resets one or all (Reset all shortcuts is the page's first row), and keeps them in settings export and import; Change takes the shortcut as pressed (Ctrl+Shift+G), never a modifier alone; keys of a loaded or imported file that Canopy cannot use (no such row, or against a rule) are dropped, and an import says how many | Done; clearing (#410) and several keys (#176) unreleased | ? | ? | ? |
| Dark and light themes (Midnight and Daylight); a picked theme fades in over the old one | Done | Yes | Yes | ? |
| Observatory theme (the previous Midnight) | Done | ? | ? | ? |
| Match system: follows the system's light or dark mode as it changes, with a chosen dark theme and light theme (Midnight and Daylight by default); in Settings → Appearance, the toolbar's theme menu and the command palette; kept in settings export and import | Done | ? | ? | ? |
| High contrast for every theme: match the system, turn it on, or turn it off. Match system checks the desktop preference at launch and when the window regains focus | Done; matching the system unreleased (#409) | ? | ? | ? |
| History graph options: commit marks (dots, rings, squares, diamonds) and lines (curves, metro, circuit) | Done | ? | ? | ? |
| Number format (Appearance): grouping applies to Status and Changes counts, Pull and Push badges, repository Insights totals and branch comparisons, commit and file diff totals, request diff and filter totals, and notification repeat counts. Counts can read as `1000`, `1,000` (default), or `1.000`. Other badges and identifiers are unchanged. | Partly implemented (#177); see the issue for remaining views and checks. | ? | ? | ? |
| Appearance options: Style (Standard, Deeper), Density (Comfortable, Dense), Motion (match system, reduced, full); Translucent surfaces (off by default; menus, select lists, popovers, dialogs, toasts, the command palette and the cheatsheet) | Done | ? | ? | ? |
| Command palette entries for Style, Density, Translucent surfaces, High contrast, Match system and Motion; High contrast also in the toolbar's theme menu | Done | ? | ? | ? |
| Custom theme: Midnight or Daylight recoloured from an accent (swatches, hue, intensity) and a tint (swatches, hue, strength); text and lines keep their contrast; works with High contrast | Done | No | Yes | No |
| Confirmation for destructive operations | Done | Yes | Yes | Yes |
| Toast notifications with git's error output and a viewport-bounded overflow stack | Done | ? | ? | ? |
| Notification cards that stay as long as their words take to read (5–10 s, errors 8–15 s, decisions 15 s then the center), paused while pointed at, focused or the window is away; decisions as two named buttons, no close button; the stack takes at most 30% of the height, and the others fold into a row each with their title, or into one "N more" button where those do not fit, which opens the notification center, also while a clone runs, waiting their turn on screen | Done | ? | ? | ? |
| Notification settings (Settings → Notifications): cards on or off, and per type — errors, needs your attention, updates, finished operations, confirmations; by default only the first three show as cards | Done | ? | ? | ? |
| Tooltip settings (Appearance → Tooltips): Helpful (default; only what the screen does not show), All, or Off (only why a control is unavailable), and a Quick, Normal or Slow delay | Done | ? | ? | ? |
| Links: a web link shows its address and offers Copy link; links in text are underlined; a cut-off field value shows whole in a tooltip | Done | ? | ? | ? |
| A settings file cannot turn on tag pruning, automatic fetching, pre-release builds or editing your git config, fetch more often, stop following your git configuration or choose where a push goes | Done | ? | ? | ? |
| Notification center: the status bar's bell lists the last 100 notifications, whatever shows as a card, with an unread count for those that need you; copy for failures, clear all, and the decisions a notification asks for (pull, accounts, git settings, review or restart into an update); entries, dismissals and unread counts kept across restarts, each row names its repository and dismisses on its own; the same notice again straight after itself from one repository (a fetch that found nothing, ten times) is one row with a count and the latest time, and a notice that repeats raises one card while that card is on screen, not one per attempt (four Fetch clicks, one card that stays up for the latest), and the row counts the rest (once the card is dismissed or has expired, a retry raises a new one); a stop that waits on you (a pull, rebase, merge, cherry-pick or revert that stopped on conflicts to resolve, which names a cherry-picked or reverted commit by its subject and says when git holds your uncommitted changes aside until it is finished or aborted; a stash applied or popped onto conflicts, which says the stash stays in the list; a program to install) is a Needs your attention notice with a warning sign instead of an error sign, and its card keeps clear of the resolver's Save buttons; an automatic fetch that fails reaches the center and the bell but never a card; a repository whose git configuration decides against the recommendation is listed once, one paragraph per setting naming where it is set and that same row's recommendation as its list names it (On, Off, Default, Don't rebase), the first three and a count past four; line ending and signing differences are informational, and Use recommended leaves them unchanged | Done | ? | Yes | ? |
| Localisation | Planned | ? | ? | Yes |
| Update check, which can be turned off (nothing is sent before you accept the Terms) | Done | ? | ? | ? |
| Opt-in, scrubbed crash reports | Done | ? | ? | ? |
| Files in per-OS folders (config, data, state, cache; owner-only on Linux and macOS, each marked `.canopy-data` for `--purge` unless it holds someone else's files), moved once from the earlier two folders; settings in `settings.json`, written to a temporary file and renamed on a thread of their own, so an interrupted write keeps the previous file; an unreadable settings file is kept as `settings.json.bad`, defaults load and the notification center says so once (ADR 0018) | Done | ? | ? | ? |
| Screen reader basics (AccessKit): window named for the repository, diff lines and conflict code read, unavailable buttons say why, no icon glyphs read, Settings scrolls to the focused control | Done | ? | ? | ? |
| Full screen reader support (AccessKit) | Planned | ? | ? | ? |

**Open Git settings** on a repository-specific notice selects that repository's open tab
and shows its Git configuration. If the tab is closed, Canopy asks you to reopen it
without opening it for you. Identical findings from the main global or system Git
configuration files are grouped and open global Git settings. On the repository page,
**Show all differences** lists the current findings and where Git read each setting,
including findings cut from the notice. Opening this list does not edit Git configuration.

Author pictures are fetched after consent when enabled in Privacy, through the repository hosting worker. GitLab-provided Gravatar and Libravatar image URLs need no API keys. Pictures, and authors without one, are cached locally for 12 hours across restarts; failed refreshes retain the previous picture. A private repository without a token, an unpushed commit or a lost connection no longer hides pictures, and GitLab authors without a picture keep their initials instead of a generated pattern. Lookups take at most half of GitHub's anonymous request limit. Fresh cached pictures can still load while provider lookups are paused by a rate limit. On the first avatar lookup after Canopy opens, it deletes cache files that have not been refreshed for more than 30 days.

Request review and merge shortcuts use the selected request's refreshed details when available,
matching the state displayed by the action buttons. Merge controls wrap within narrow panes.

A clean Changes view uses one empty state with the branch’s sync status and Push, Pull or Fetch
as the next action (Publish for a local-only repository). Amend last commit is a secondary link
that opens the composer with the last message; an existing draft is preserved.
