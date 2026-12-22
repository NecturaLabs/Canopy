//! Removing a linked working folder and forgetting those that are gone: what the removal would
//! delete, read before the user is asked and again right before git runs.

use std::hash::{DefaultHasher, Hash, Hasher};
use std::path::{Path, PathBuf};

use git2::{Oid, Repository, Status, Worktree, WorktreeLockStatus};

use crate::stale::worktree_index_protection;
use crate::{
    Error, ForgottenWorktree, OpenFolder, Repo, Result, WorktreeForget, WorktreeLoss,
    WorktreeRemoval, cli,
};

/// How many paths of each kind a [`WorktreeLoss`] keeps: the user is shown a few, the count says
/// how many more.
const SHOWN_PATHS: usize = 8;
/// How long git may take to list a worktree's own refs.
const OWN_REFS_LIMIT: std::time::Duration = std::time::Duration::from_secs(15);
/// The refs each worktree keeps for itself, in its administrative folder rather than with the
/// repository's (git's `worktree` documentation, "Refs"): what forgetting the worktree deletes.
const OWN_REFS: [&str; 3] = ["refs/worktree", "refs/bisect", "refs/rewritten"];

/// Whether `a` and `b` name the same folder, however each was spelled (links, `..`, a trailing
/// slash, a short 8.3 name on Windows), even when it no longer exists.
fn same_folder(a: &Path, b: &Path) -> bool {
    a == b || resolved(a) == resolved(b)
}

/// `path` with its longest existing ancestor resolved by the file system and the rest of it, which
/// does not exist (a folder that was deleted), appended as written. A path nothing of which can
/// be resolved is returned as it is.
fn resolved(path: &Path) -> PathBuf {
    let mut missing = Vec::new();
    let mut base = path;
    loop {
        if let Ok(real) = std::fs::canonicalize(base) {
            return missing.iter().rev().fold(real, |at, name| at.join(name));
        }
        match (base.parent(), base.file_name()) {
            (Some(parent), Some(name)) => {
                missing.push(name);
                base = parent;
            }
            _ => return path.to_path_buf(),
        }
    }
}

/// Git's test for a registered folder to forget: the `.git` file in it is gone. A folder that
/// merely cannot be read (permissions) is not.
pub(crate) fn folder_gone(folder: &Path) -> bool {
    folder
        .join(".git")
        .symlink_metadata()
        .is_err_and(|e| e.kind() == std::io::ErrorKind::NotFound)
}

/// Why `worktree` is locked (empty when no reason was given), or `None` when it is not. Git
/// stores the reason as a file, with its final newline.
pub(crate) fn lock_reason(worktree: &Worktree) -> Option<String> {
    match worktree.is_locked() {
        Ok(WorktreeLockStatus::Locked(reason)) => {
            Some(reason.unwrap_or_default().trim_end().to_owned())
        }
        _ => None,
    }
}

/// Whether `dir` is a bare repository: no `.git` inside, its `HEAD`, `objects` and `refs` at the
/// top, as git looks for them.
fn is_bare_repository(dir: &Path) -> bool {
    dir.join("HEAD").is_file() && dir.join("objects").is_dir() && dir.join("refs").is_dir()
}

/// Adds to `hasher` the name and size of everything under `folder`, by name within each folder,
/// without following links: what git deletes with an ignored folder, which `git status` lists as
/// the folder alone. Returns the folders in it (`folder` itself included) that hold a `.git`, a
/// repository of their own that the removal would delete with it. A `.git` is not walked into.
fn hash_folder(folder: &Path, hasher: &mut DefaultHasher) -> Vec<PathBuf> {
    let mut repositories = Vec::new();
    let mut pending = vec![folder.to_path_buf()];
    while let Some(dir) = pending.pop() {
        let Ok(read) = std::fs::read_dir(&dir) else {
            dir.hash(hasher);
            continue;
        };
        let mut entries: Vec<_> = read.flatten().collect();
        entries.sort_by_key(std::fs::DirEntry::file_name);
        for entry in entries {
            let Ok(meta) = entry.path().symlink_metadata() else {
                continue;
            };
            entry.file_name().hash(hasher);
            meta.len().hash(hasher);
            let path = entry.path();
            if entry.file_name() == ".git" {
                repositories.push(dir.clone());
            } else if meta.is_dir() && is_bare_repository(&path) {
                repositories.push(path);
            } else if meta.is_dir() {
                pending.push(path);
            }
        }
    }
    repositories
}

impl WorktreeLoss {
    fn add(&mut self, path: &[u8]) {
        self.count += 1;
        if self.first.len() < SHOWN_PATHS {
            self.first.push(String::from_utf8_lossy(path).into_owned());
        }
    }
}

impl Repo {
    /// The linked working folder at `path`, or why there is none: the main folder is not one.
    fn linked_worktree(&self, path: &Path) -> Result<(String, Worktree)> {
        for name in &self.git().worktrees()? {
            let Ok(name) = name else { continue };
            let worktree = self.git().find_worktree(name)?;
            if same_folder(worktree.path(), path) {
                return Ok((name.to_owned(), worktree));
            }
        }
        let main = Repository::open(self.git().commondir()).ok();
        if main
            .as_ref()
            .and_then(Repository::workdir)
            .is_some_and(|main| same_folder(main, path))
        {
            return Err(Error::invalid(format!(
                "{} is the main working folder, which git never removes.",
                path.display()
            )));
        }
        Err(Error::invalid(format!(
            "{} is not a linked working folder of this repository.",
            path.display()
        )))
    }

    /// What removing the linked working folder at `path` would delete, and whether Canopy will
    /// not remove it ([`WorktreeRemoval::blocked`]): it is the folder open here, locked, gone or
    /// unreadable, or its index hides edits. The status scan counts untracked and ignored
    /// files too, as stale cleanup does.
    ///
    /// # Errors
    /// `path` is not a linked working folder of this repository.
    pub fn worktree_removal(&self, path: &Path, open_in: &[OpenFolder]) -> Result<WorktreeRemoval> {
        let (id, worktree) = self.linked_worktree(path)?;
        let folder = worktree.path().to_path_buf();
        let mut removal = WorktreeRemoval {
            path: folder.clone(),
            branch: None,
            head: None,
            modified: WorktreeLoss::default(),
            untracked: WorktreeLoss::default(),
            ignored: WorktreeLoss::default(),
            unreachable_commits: 0,
            held_by: Vec::new(),
            own_refs: Vec::new(),
            blocked: None,
            operation: None,
            fingerprint: 0,
        };
        removal.blocked = if same_folder(&folder, self.workdir()) {
            Some(
                "It is the folder open in this tab. Switch to another working folder first.".into(),
            )
        } else if let Some(open) = open_in.iter().find(|o| same_folder(&o.path, &folder)) {
            Some(format!(
                "It is open in the tab {}. Close that tab first.",
                open.name
            ))
        } else if let Some(reason) = lock_reason(&worktree) {
            Some(if reason.is_empty() {
                "It is locked. Unlock it with git worktree unlock first.".into()
            } else {
                format!("It is locked ({reason}). Unlock it with git worktree unlock first.")
            })
        } else if folder_gone(&folder) {
            Some("Its folder is missing. Forget it instead (Forget missing worktrees…).".into())
        } else if folder.to_str().is_none() {
            Some("Its folder name is not valid UTF-8, so Canopy cannot pass it to git.".into())
        } else {
            None
        };
        if removal.blocked.is_some() {
            return Ok(removal);
        }
        let repo = match worktree
            .validate()
            .map_err(Error::from)
            .and_then(|()| Repository::open_from_worktree(&worktree).map_err(Error::from))
        {
            Ok(repo) => repo,
            Err(error) => {
                removal.blocked = Some(format!("Canopy cannot read the folder: {error}"));
                return Ok(removal);
            }
        };
        let _excludes = crate::follow_git_excludes(&repo);
        let head = repo.find_reference("HEAD")?;
        removal.branch = head
            .symbolic_target()
            .ok()
            .flatten()
            .and_then(|t| t.strip_prefix("refs/heads/"))
            .map(str::to_owned);
        removal.head = head.resolve().ok().and_then(|r| r.target());
        removal.operation = admin_operation(repo.path());
        match worktree_index_protection(&repo) {
            Ok(None) => {}
            Ok(Some(reason)) => {
                removal.blocked = Some(reason);
                return Ok(removal);
            }
            Err(error) => {
                removal.blocked = Some(format!("Cannot check the folder's index: {error}"));
                return Ok(removal);
            }
        }
        if let Some(reason) = initialized_submodules(&repo, &folder) {
            removal.blocked = Some(reason);
            return Ok(removal);
        }
        let inside = self.worktrees_inside(&folder);
        if !inside.is_empty() {
            removal.blocked = Some(format!(
                "It contains another worktree of this repository ({}). Removing the folder would delete it and leave it registered; remove that one first.",
                inside.join(", ")
            ));
            return Ok(removal);
        }
        let mut options = crate::status::options();
        // Untracked folders are listed file by file, ignored ones as the single item git
        // reports (a `target/` is one entry, not a hundred thousand).
        options
            .include_untracked(true)
            .recurse_untracked_dirs(true)
            .include_ignored(true);
        let statuses = match repo.statuses(Some(&mut options)) {
            Ok(statuses) => statuses,
            Err(error) => {
                removal.blocked = Some(format!("Cannot check the folder for changes: {error}"));
                return Ok(removal);
            }
        };
        let index_changes = Status::INDEX_NEW
            | Status::INDEX_MODIFIED
            | Status::INDEX_DELETED
            | Status::INDEX_RENAMED
            | Status::INDEX_TYPECHANGE;
        let mut nested = Vec::new();
        let mut hasher = DefaultHasher::new();
        for entry in statuses.iter() {
            let status = entry.status();
            if status.is_empty() {
                continue;
            }
            // A folder git lists whole, untracked or ignored, that is a repository of its own.
            let listed_folder = entry.path_bytes().ends_with(b"/");
            let at = folder.join(crate::paths::os_path(entry.path_bytes()));
            if listed_folder
                && (at.join(".git").symlink_metadata().is_ok() || is_bare_repository(&at))
            {
                nested.push(String::from_utf8_lossy(entry.path_bytes()).into_owned());
                continue;
            }
            entry.path_bytes().hash(&mut hasher);
            status.bits().hash(&mut hasher);
            if status.contains(Status::IGNORED) {
                // git lists an ignored folder whole: look inside for repositories.
                if listed_folder {
                    for repository in hash_folder(&at, &mut hasher) {
                        let inside = repository.strip_prefix(&folder).unwrap_or(&repository);
                        nested.push(inside.to_string_lossy().into_owned());
                    }
                }
                removal.ignored.add(entry.path_bytes());
            } else if status.contains(Status::WT_NEW) && !status.intersects(index_changes) {
                removal.untracked.add(entry.path_bytes());
            } else {
                removal.modified.add(entry.path_bytes());
            }
        }
        removal.fingerprint = hasher.finish();
        if !nested.is_empty() {
            removal.blocked = Some(format!(
                "It contains another repository ({}). Removing the folder, which git does only with --force, would delete it with any work that is not pushed.",
                nested.join(", ")
            ));
            return Ok(removal);
        }
        // A detached `HEAD` and the refs the folder keeps for itself live in its administrative
        // files, which the removal deletes; a branch, remote branch or tag containing a commit
        // keeps it.
        let mut holders = Vec::new();
        if removal.branch.is_none()
            && let Some(head) = removal.head
        {
            holders.push(("HEAD".to_owned(), head));
        }
        let common = Repository::open(self.git().commondir())?;
        let admin = self.git().commondir().join("worktrees").join(&id);
        let Some(own) = own_refs(&common, &admin) else {
            removal.blocked = Some(
                "Canopy cannot read this folder's own refs, so it cannot tell which commits removing it would lose.".into(),
            );
            return Ok(removal);
        };
        removal.own_refs.clone_from(&own);
        holders.extend(own);
        removal.unreachable_commits =
            self.commits_only_reached_by(holders.iter().map(|(_, tip)| *tip))?;
        if removal.unreachable_commits > 0 {
            for (name, tip) in holders {
                if self.commits_only_reached_by([tip])? > 0 {
                    removal.held_by.push(name);
                }
            }
        }
        Ok(removal)
    }

    /// The folders of the other working folders of this repository (the main one and the linked
    /// ones) that lie inside `folder`, relative to it.
    fn worktrees_inside(&self, folder: &Path) -> Vec<String> {
        let mut others: Vec<PathBuf> = Vec::new();
        if let Ok(main) = Repository::open(self.git().commondir())
            && let Some(workdir) = main.workdir()
        {
            others.push(workdir.to_path_buf());
        }
        if let Ok(names) = self.git().worktrees() {
            for name in names.iter().flatten() {
                if let Ok(worktree) = self.git().find_worktree(name) {
                    others.push(worktree.path().to_path_buf());
                }
            }
        }
        let home = std::fs::canonicalize(folder).unwrap_or_else(|_| folder.to_path_buf());
        others
            .into_iter()
            .filter(|other| !same_folder(other, folder))
            .filter_map(|other| {
                let real = std::fs::canonicalize(&other).unwrap_or_else(|_| other.clone());
                let inside = real
                    .strip_prefix(&home)
                    .or_else(|_| other.strip_prefix(folder));
                inside.ok().map(|rel| rel.display().to_string())
            })
            .collect()
    }

    /// Removes the linked working folder `expected` describes with `git worktree remove`, after
    /// reading it again: a folder that is blocked, or that differs from `expected` in any way
    /// (another branch or commit, a file changed, added or deleted), is refused with the
    /// reason, so nothing is deleted that the user did not see. Changed and untracked files are
    /// removed only when `expected` listed them (`--force`); a locked folder never is. The
    /// branch checked out there stays.
    ///
    /// # Errors
    /// The reason above, or git's own refusal.
    pub fn remove_worktree(
        &self,
        expected: &WorktreeRemoval,
        open_in: &[OpenFolder],
    ) -> Result<()> {
        let now = self.worktree_removal(&expected.path, open_in)?;
        let name = expected.path.display();
        if let Some(reason) = &now.blocked {
            return Err(Error::invalid(format!("Cannot remove {name}: {reason}")));
        }
        if now != *expected {
            let what = if now.branch != expected.branch || now.head != expected.head {
                "another branch or commit is checked out there"
            } else if now.unreachable_commits != expected.unreachable_commits
                || now.held_by != expected.held_by
                || now.own_refs != expected.own_refs
            {
                "its commits changed"
            } else {
                "its files changed"
            };
            return Err(Error::invalid(format!(
                "{name} changed since the confirmation ({what}). Open the removal again to see what it would delete."
            )));
        }
        let folder = now
            .path
            .to_str()
            .ok_or_else(|| Error::invalid("The folder's name is not valid UTF-8."))?;
        let mut args = vec!["worktree", "remove"];
        args.extend(now.needs_force().then_some("--force"));
        args.extend(["--", folder]);
        self.git_cmd(&args).map(drop)
    }

    /// What `git worktree prune` would forget, as git itself says (`prune --dry-run`), with what
    /// forgetting each deletes. Canopy's own view of a missing folder is checked against it: a
    /// folder git forgets that Canopy does not see as gone (it exists but cannot be read, or its
    /// administrative folder is broken) blocks the forgetting, because the user would not have
    /// been told.
    ///
    /// # Errors
    /// git's own failure.
    pub fn forget_preview(&self) -> Result<WorktreeForget> {
        let args = ["worktree", "prune", "--dry-run", "--verbose"];
        let out = cli::run_unchecked_english(self.workdir(), &args)?;
        if out.code != Some(0) {
            return Err(out.error(&args));
        }
        let common = Repository::open(self.git().commondir())?;
        let mut entries = Vec::new();
        let mut unknown = Vec::new();
        let mut unreadable = Vec::new();
        for line in String::from_utf8_lossy(&out.stdout)
            .lines()
            .chain(String::from_utf8_lossy(&out.stderr).lines())
        {
            let Some((id, reason)) = prune_line(line) else {
                continue;
            };
            let Ok(worktree) = self.git().find_worktree(id) else {
                unknown.push(id.to_owned());
                continue;
            };
            let admin = self.git().commondir().join("worktrees").join(id);
            let (branch, head) = admin_head(&common, &admin).unwrap_or_else(|| {
                unreadable.push(id.to_owned());
                (None, None)
            });
            // What forgetting deletes that can hold commits: a detached `HEAD` and the refs the
            // worktree keeps for itself.
            let mut holders = Vec::new();
            if let (None, Some(head)) = (&branch, head) {
                holders.push(("HEAD".to_owned(), head));
            }
            match own_refs(&common, &admin) {
                Some(own) => holders.extend(own),
                None if !unreadable.iter().any(|u| u == id) => unreadable.push(id.to_owned()),
                None => {}
            }
            let unreachable_commits =
                self.commits_only_reached_by(holders.iter().map(|(_, tip)| *tip))?;
            let mut held_by = Vec::new();
            if unreachable_commits > 0 {
                for (name, tip) in holders {
                    if self.commits_only_reached_by([tip])? > 0 {
                        held_by.push(name);
                    }
                }
            }
            let path = worktree.path().to_path_buf();
            entries.push(ForgottenWorktree {
                id: id.to_owned(),
                reason: reason.to_owned(),
                gone: folder_gone(&path) && lock_reason(&worktree).is_none(),
                unreachable_commits,
                held_by,
                branch,
                head,
                submodule_repositories: admin.join("modules").is_dir(),
                operation: admin_operation(&admin),
                path,
            });
        }
        entries.sort_by(|a, b| a.path.cmp(&b.path).then_with(|| a.id.cmp(&b.id)));
        // Git's lines name an entry by its folder up to the first colon, so a folder named with a
        // colon or edge spaces, or two lines naming one folder, leave an entry unseen.
        let mut ambiguous = ambiguous_ids(&self.git().commondir().join("worktrees"));
        for (i, entry) in entries.iter().enumerate() {
            if entries[..i].iter().any(|e| e.id == entry.id) && !ambiguous.contains(&entry.id) {
                ambiguous.push(entry.id.clone());
            }
        }
        let blocked = if !ambiguous.is_empty() {
            Some(format!(
                "Git's list of what it would forget cannot tell apart {} in the repository's worktrees folder. Rename that folder, or run git worktree prune yourself.",
                ambiguous.join(", ")
            ))
        } else if !unreadable.is_empty() && unknown.is_empty() {
            Some(format!(
                "Canopy cannot read the HEAD or own refs of {} in the repository's worktrees folder, so it cannot say which commits forgetting would lose. Run git worktree prune -n -v to see them.",
                unreadable.join(", ")
            ))
        } else if unknown.is_empty() {
            let outside: Vec<String> = entries
                .iter()
                .filter(|e| !e.gone)
                .map(|e| e.path.display().to_string())
                .collect();
            (!outside.is_empty()).then(|| {
                format!(
                    "Git would also forget {}, which Canopy does not see as missing: the folder exists but cannot be read, or its entry in the repository is broken. Fix that, or run git worktree prune yourself.",
                    outside.join(", ")
                )
            })
        } else {
            Some(format!(
                "Git would also forget {} in the repository's worktrees folder, which Canopy cannot read as a working folder. Run git worktree prune -n -v to see them.",
                unknown.join(", ")
            ))
        };
        Ok(WorktreeForget { entries, blocked })
    }

    /// Forgets the working folders `expected` lists (`git worktree prune`), provided git's set
    /// is still exactly that, down to what each deletes: prune cannot name one folder, so
    /// another that went missing since, or a commit made since, is refused. Deletes no working
    /// folder, but deletes each forgotten folder's administrative files in the repository (see
    /// [`ForgottenWorktree`]). A locked one is kept.
    ///
    /// One window stays: a folder that goes missing between the last dry run and the prune (one
    /// process spawn) is forgotten without having been listed. That is accepted: the folder was
    /// still there when the user was asked.
    ///
    /// # Errors
    /// The set changed or is blocked, or git's own refusal.
    pub fn forget_worktrees(&self, expected: &WorktreeForget) -> Result<()> {
        let now = self.forget_preview()?;
        if let Some(reason) = &now.blocked {
            return Err(Error::invalid(reason.clone()));
        }
        if now != *expected {
            return Err(Error::invalid(
                "The missing worktrees changed since the confirmation. Open Forget again to see which ones git would forget.",
            ));
        }
        if now.entries.is_empty() {
            return Ok(());
        }
        self.git_cmd(&["worktree", "prune"]).map(drop)
    }

    /// Adds the way out to git's refusal of a branch that is checked out in a worktree whose
    /// folder is gone: git refuses it as if the folder were there.
    pub(crate) fn explain_missing_worktree(&self, error: Error) -> Error {
        let Error::Cli { command, stderr } = error else {
            return error;
        };
        let refused = stderr.contains("already used by worktree")
            || stderr.contains("already checked out at");
        let missing = refused
            && self.worktrees().iter().any(|w| {
                w.state == crate::WorktreeState::Missing
                    && stderr.contains(w.path.to_string_lossy().trim_end_matches('/'))
            });
        Error::Cli {
            stderr: if missing {
                format!(
                    "{stderr}\nThat folder is missing. Forget it (Forget missing worktrees… in the Worktrees section or the palette), then check the branch out."
                )
            } else {
                stderr
            },
            command,
        }
    }

    /// Commits reachable from `tips` that no branch, remote branch or tag reaches.
    fn commits_only_reached_by(&self, tips: impl IntoIterator<Item = Oid>) -> Result<usize> {
        let mut walk = self.git().revwalk()?;
        let mut any = false;
        for tip in tips {
            walk.push(tip)?;
            any = true;
        }
        if !any {
            return Ok(0);
        }
        for reference in self.git().references()? {
            let reference = reference?;
            let Ok(name) = reference.name() else {
                continue;
            };
            if ["refs/heads/", "refs/remotes/", "refs/tags/"]
                .iter()
                .any(|prefix| name.starts_with(prefix))
                && let Ok(commit) = reference.peel_to_commit()
            {
                walk.hide(commit.id())?;
            }
        }
        walk.try_fold(0, |count, commit| commit.map(|_| count + 1))
            .map_err(Into::into)
    }
}

/// The commits the refs a worktree keeps for itself ([`OWN_REFS`]) point to, by name, as git
/// reads them from its administrative folder `admin`: they are stored there, so the repository's
/// own listing does not show them. `None` when git cannot read them, or when a file under them
/// cannot be read: git's listing passes over such a file, but removing or forgetting the
/// worktree deletes it with whatever it holds.
fn own_refs(common: &Repository, admin: &Path) -> Option<Vec<(String, Oid)>> {
    if OWN_REFS
        .iter()
        .any(|folder| has_unreadable_file(&admin.join(folder)))
    {
        return None;
    }
    let mut command = cli::command(Some(common.path()));
    command.env("GIT_DIR", admin);
    let mut args = vec!["for-each-ref", "--format=%(objectname) %(refname)"];
    args.extend(OWN_REFS);
    let out = cli::output_within(command, &args, OWN_REFS_LIMIT).ok()?;
    if out.code != Some(0) {
        return None;
    }
    let refs = String::from_utf8_lossy(&out.stdout)
        .lines()
        .filter_map(|line| {
            let (oid, name) = line.split_once(' ')?;
            let target = common.find_object(crate::parse_oid(oid).ok()?, None).ok()?;
            Some((name.to_owned(), target.peel_to_commit().ok()?.id()))
        })
        .collect();
    Some(refs)
}

/// Whether `folder`, or a folder inside it, holds a file or folder that cannot be read. A folder
/// that does not exist holds nothing.
fn has_unreadable_file(folder: &Path) -> bool {
    let entries = match std::fs::read_dir(folder) {
        Ok(entries) => entries,
        Err(error) => return error.kind() != std::io::ErrorKind::NotFound,
    };
    entries.into_iter().any(|entry| {
        let Ok(entry) = entry else { return true };
        let path = entry.path();
        match entry.file_type() {
            Ok(kind) if kind.is_dir() => has_unreadable_file(&path),
            Ok(_) => std::fs::File::open(&path).is_err(),
            Err(_) => true,
        }
    })
}

/// The folders in the repository's worktrees folder whose names [`prune_line`] cannot read back
/// whole: with a colon in them, or a space at either end.
fn ambiguous_ids(worktrees: &Path) -> Vec<String> {
    let mut names: Vec<String> = std::fs::read_dir(worktrees)
        .into_iter()
        .flatten()
        .flatten()
        .map(|entry| entry.file_name().to_string_lossy().into_owned())
        .filter(|name| name.contains(':') || name.trim() != name)
        .collect();
    names.sort();
    names
}

/// The folder name and reason in a line of `git worktree prune --verbose`: `Removing
/// worktrees/<id>: <reason>`. Asked for in English, but a translation puts a space before the
/// colon (French), so the id ends at the first colon and both parts are trimmed. A folder name
/// with a colon in it does not parse and is blocked as unknown rather than guessed.
fn prune_line(line: &str) -> Option<(&str, &str)> {
    let (_, rest) = line.split_once("worktrees/")?;
    let (id, reason) = rest.split_once(':').unwrap_or((rest, ""));
    let id = id.trim_end();
    (!id.is_empty()).then_some((id, reason.trim()))
}

/// What git writes to the `HEAD` file of a repository whose references are in a reftable: the
/// real one is in the table.
const REFTABLE_HEAD: &str = "refs/heads/.invalid";

/// What git answers `args` about the worktree of the administrative folder `admin`: the line, or
/// `None` when the answer is no. libgit2 opens a worktree only through its working folder, which
/// can be gone or unreadable.
fn admin_answer(admin: &Path, args: &[&str]) -> Result<Option<String>> {
    let mut command = cli::command(Some(admin));
    command.env("GIT_DIR", admin);
    let out = cli::output_within(command, args, OWN_REFS_LIMIT)?;
    match out.code {
        Some(0) => Ok(Some(
            String::from_utf8_lossy(&out.stdout).trim_end().to_owned(),
        )),
        Some(1) => Ok(None),
        _ => Err(out.error(args)),
    }
}

/// [`admin_head`] of a worktree whose references are in a reftable.
fn reftable_head(admin: &Path) -> Option<(Option<String>, Option<Oid>)> {
    let target = admin_answer(admin, &["symbolic-ref", "--quiet", "HEAD"]).ok()?;
    let branch = target.and_then(|t| t.strip_prefix("refs/heads/").map(str::to_owned));
    let tip = admin_answer(admin, &["rev-parse", "--verify", "--quiet", "HEAD"]).ok()?;
    let tip = tip.map(|tip| crate::parse_oid(&tip)).transpose().ok()?;
    // Neither a branch nor a commit is not a `HEAD` git leaves behind.
    (branch.is_some() || tip.is_some()).then_some((branch, tip))
}

/// The branch and commit a linked worktree's own `HEAD` file (`<admin>/HEAD`) names, or `None`
/// when it cannot be read or parsed. The file is read directly: libgit2 refuses reference names
/// with a space or other characters in the folder's name, and git does not.
pub(crate) fn admin_head(
    common: &Repository,
    admin: &Path,
) -> Option<(Option<String>, Option<Oid>)> {
    let text = std::fs::read_to_string(admin.join("HEAD")).ok()?;
    let text = text.trim();
    if let Some(target) = text.strip_prefix("ref:") {
        let target = target.trim();
        if target == REFTABLE_HEAD {
            return reftable_head(admin);
        }
        let branch = target.strip_prefix("refs/heads/").map(str::to_owned);
        let head = common
            .find_reference(target)
            .ok()
            .and_then(|r| r.resolve().ok())
            .and_then(|r| r.target());
        return Some((branch, head));
    }
    crate::parse_oid(text).ok().map(|oid| (None, Some(oid)))
}

/// Why a worktree with submodule repositories is not removed, or `None` when it has none. A
/// submodule's repository lives under `.git/worktrees/<id>/modules`, which the removal deletes
/// with every commit in it that was never pushed. Git refuses such a worktree unless forced, and
/// `--force` is exactly what loses that work, so Canopy does not run it. The folder is not what
/// decides: `git submodule deinit` empties it and keeps the repository, so the `modules` folder
/// is checked as git does, and so are the gitlinks whose names are not UTF-8.
fn initialized_submodules(repo: &Repository, folder: &Path) -> Option<String> {
    /// The file mode of a submodule entry in the index.
    const GITLINK: u32 = 0o160_000;
    let kept = repo.path().join("modules").is_dir();
    let index = repo.index().ok()?;
    let names: Vec<String> = index
        .iter()
        .filter(|entry| entry.mode == GITLINK)
        .filter_map(|entry| {
            let path = crate::paths::os_path(&entry.path);
            let checked_out = folder.join(&path).join(".git").symlink_metadata().is_ok();
            (kept || checked_out).then(|| path.to_string_lossy().into_owned())
        })
        .collect();
    if names.is_empty() && !kept {
        return None;
    }
    let what = if names.len() == 1 {
        "submodule"
    } else {
        "submodules"
    };
    let listed = if names.is_empty() {
        "Git keeps submodule repositories for it".to_owned()
    } else {
        format!("It has {what} ({})", names.join(", "))
    };
    Some(format!(
        "{listed}. Git refuses to remove such a worktree without --force, and --force deletes the submodule repositories with any commits that were never pushed, also after git submodule deinit. Remove the repositories yourself first, or remove the folder yourself."
    ))
}

/// The operation in progress in the administrative folder `admin` of a linked worktree, which
/// holds that folder's own rebase, bisect and merge state. With references in a reftable, some of
/// them are references instead of files.
fn admin_operation(admin: &Path) -> Option<String> {
    let reftable = admin.join("reftable").is_dir();
    let is_ref = |name: &str| {
        let args = ["rev-parse", "--verify", "--quiet", name];
        reftable
            && matches!(name, "CHERRY_PICK_HEAD" | "REVERT_HEAD")
            && admin_answer(admin, &args).is_ok_and(|answer| answer.is_some())
    };
    [
        ("rebase-merge", "rebase"),
        ("rebase-apply", "rebase"),
        ("BISECT_LOG", "bisect"),
        ("MERGE_HEAD", "merge"),
        ("CHERRY_PICK_HEAD", "cherry-pick"),
        ("REVERT_HEAD", "revert"),
    ]
    .into_iter()
    .find(|(name, _)| admin.join(name).symlink_metadata().is_ok() || is_ref(name))
    .map(|(_, what)| what.to_owned())
}

#[cfg(test)]
mod tests {
    use super::prune_line;

    #[test]
    fn prune_lines_parse_in_english_and_translated_form() {
        assert_eq!(
            prune_line("Removing worktrees/old: gitdir file points to non-existent location"),
            Some(("old", "gitdir file points to non-existent location"))
        );
        assert_eq!(
            prune_line("Suppression de worktrees/old : le fichier gitdir pointe vers rien"),
            Some(("old", "le fichier gitdir pointe vers rien"))
        );
        assert_eq!(
            prune_line("Removing worktrees/old wt: gone"),
            Some(("old wt", "gone"))
        );
        assert_eq!(prune_line("nothing to see"), None);
        assert_eq!(prune_line("Removing worktrees/: x"), None);
    }
}
