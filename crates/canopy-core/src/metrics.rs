//! Local repository activity and branch comparisons, without fetching missing objects.

use std::collections::{BTreeMap, BTreeSet};
use std::time::{SystemTime, UNIX_EPOCH};

use git2::{BranchType, Oid};

use crate::{Error, MergedReason, Repo, Result, Signature, cli};

const DAY_SECONDS: i64 = 86_400;
const WEEK_SECONDS: i64 = 7 * DAY_SECONDS;
const WEEK_COUNT: usize = 52;
/// Weeks shown before the current one.
const WEEKS_BEFORE_CURRENT: i64 = 51;
/// Days from a Monday to the Thursday of the Unix epoch.
const EPOCH_MONDAY_OFFSET_DAYS: i64 = 3;
const BYTES_PER_KIB: u64 = 1024;
const STALE_SECONDS: i64 = 90 * DAY_SECONDS;

/// One UTC Monday-based week; the final bucket is the current, incomplete week.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct WeekActivity {
    pub start: i64,
    pub commits: u64,
}

/// An author after applying Git's mailmap.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AuthorActivity {
    pub name: String,
    pub email: String,
    pub commits: u64,
}

/// A commit with its recorded author and committer date.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MetricCommit {
    pub oid: Oid,
    pub summary: String,
    pub author: Signature,
    pub committed_at: i64,
}

/// Activity across all local refs and HEAD, counting each reachable commit once.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RepositoryMetrics {
    pub weeks: Vec<WeekActivity>,
    pub authors: Vec<AuthorActivity>,
    pub last_commit: Option<MetricCommit>,
    /// Loose plus packed object storage, excluding the working tree (in bytes).
    pub size_bytes: u64,
    /// Loose plus packed objects, as reported by `git count-objects -v`.
    pub objects: u64,
}

/// Commits reachable only on the left / only on the right of a comparison.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Divergence {
    pub ahead: usize,
    pub behind: usize,
}

/// A local branch's activity. Age means days since its tip commit, not creation time.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BranchMetrics {
    pub name: String,
    pub default_branch: Option<String>,
    pub default_divergence: Option<Divergence>,
    pub upstream: Option<String>,
    pub upstream_divergence: Option<Divergence>,
    /// Commits not reachable from any other local branch.
    pub unique_commits: u64,
    pub last_commit: MetricCommit,
    pub age_days: u64,
    pub stale: bool,
    pub merged: Option<MergedReason>,
}

fn now() -> Result<i64> {
    let elapsed = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_err(|e| Error::invalid(e.to_string()))?;
    i64::try_from(elapsed.as_secs()).map_err(|e| Error::invalid(e.to_string()))
}

fn commit_data(commit: &git2::Commit<'_>) -> MetricCommit {
    let author = commit.author();
    MetricCommit {
        oid: commit.id(),
        summary: String::from_utf8_lossy(commit.message_bytes())
            .lines()
            .next()
            .unwrap_or_default()
            .to_owned(),
        author: Signature {
            name: String::from_utf8_lossy(author.name_bytes()).into_owned(),
            email: String::from_utf8_lossy(author.email_bytes()).into_owned(),
            time: author.when().seconds(),
            offset_minutes: author.when().offset_minutes(),
        },
        committed_at: commit.time().seconds(),
    }
}

impl Repo {
    /// The last 52 UTC calendar weeks, mailmap-aware authors, latest commit and object storage.
    /// Counts include local refs and detached HEAD; shallow history is necessarily incomplete.
    pub fn repository_metrics(&self) -> Result<RepositoryMetrics> {
        self.repository_metrics_at(now()?)
    }

    fn repository_metrics_at(&self, now: i64) -> Result<RepositoryMetrics> {
        // 1970-01-01 was Thursday: Monday is three days before the Unix epoch.
        let offset = EPOCH_MONDAY_OFFSET_DAYS * DAY_SECONDS;
        let monday = (now + offset).div_euclid(WEEK_SECONDS) * WEEK_SECONDS - offset;
        let start = monday - WEEKS_BEFORE_CURRENT * WEEK_SECONDS;
        let mut weeks: Vec<_> = (0..WEEK_COUNT)
            .map(|i| WeekActivity {
                start: start + i64::try_from(i).unwrap_or_default() * WEEK_SECONDS,
                commits: 0,
            })
            .collect();
        let mut walk = self.git().revwalk()?;
        // Stashes, notes and Canopy's own request refs are not activity.
        crate::repo::push_refs(
            self.git(),
            &mut walk,
            &["refs/heads/*", "refs/tags/*", "refs/remotes/*"],
        )?;
        walk.set_sorting(git2::Sort::TIME)?;
        if let Ok(head) = self.git().head() {
            walk.push(head.peel_to_commit()?.id())?;
        }
        let mut last_commit: Option<MetricCommit> = None;
        for id in walk {
            let commit = self.git().find_commit(id?)?;
            let time = commit.time().seconds();
            if time <= now && time >= start {
                let index = usize::try_from((time - start) / WEEK_SECONDS)
                    .map_err(|e| Error::invalid(e.to_string()))?;
                if let Some(week) = weeks.get_mut(index) {
                    week.commits += 1;
                }
            }
            if last_commit
                .as_ref()
                .is_none_or(|last| (time, commit.id()) > (last.committed_at, last.oid))
            {
                last_commit = Some(commit_data(&commit));
            }
            // Newest first: a week of slack covers commits whose clocks run behind their parents'.
            if time < start - WEEK_SECONDS {
                break;
            }
        }

        // Unborn HEAD is not a revision; shortlog still handles an empty repo.
        let authors = if self.git().head().is_ok() {
            self.local_metrics_command(&[
                "shortlog",
                "-sne",
                "--branches",
                "--tags",
                "--remotes",
                "HEAD",
            ])?
        } else {
            self.local_metrics_command(&["shortlog", "-sne", "--branches", "--tags", "--remotes"])?
        };
        let authors = authors.lines().map(parse_author).collect::<Result<_>>()?;
        let storage = self.local_metrics_command(&["count-objects", "-v"])?;
        let values: BTreeMap<_, _> = storage
            .lines()
            .filter_map(|line| line.split_once(": "))
            .filter(|(key, _)| matches!(*key, "count" | "in-pack" | "size" | "size-pack"))
            .map(|(key, value)| {
                value
                    .parse::<u64>()
                    .map(|value| (key, value))
                    .map_err(|e| Error::invalid(format!("Invalid count-objects output: {e}")))
            })
            .collect::<Result<_>>()?;
        let value = |key| values.get(key).copied().unwrap_or_default();
        Ok(RepositoryMetrics {
            weeks,
            authors,
            last_commit,
            size_bytes: (value("size") + value("size-pack")) * BYTES_PER_KIB,
            objects: value("count") + value("in-pack"),
        })
    }

    /// Every local branch compared with the cached default branch and its upstream.
    /// Uses remote HEAD (origin first), then main/master; an unknown default stays absent.
    /// Squash hints compare stored tree entries: every path changed since the unique merge base
    /// must already match the default branch. No merge or filter driver runs and nothing is written.
    pub fn branch_metrics(&self) -> Result<Vec<BranchMetrics>> {
        self.branch_metrics_at(now()?)
    }

    fn metrics_default(&self) -> Result<Option<(String, Oid)>> {
        let mut remotes: Vec<_> = self
            .git()
            .remotes()?
            .iter()
            .flatten()
            .map(str::to_owned)
            .collect();
        remotes.sort_by_key(|name| (name != "origin", name.clone()));
        for remote in remotes {
            if let Ok(head) = self
                .git()
                .find_reference(&format!("refs/remotes/{remote}/HEAD"))
            {
                let resolved = match head.resolve() {
                    Ok(resolved) => resolved,
                    Err(error) if error.code() == git2::ErrorCode::NotFound => continue,
                    Err(error) => return Err(error.into()),
                };
                if let Some(full) = resolved.name()?.strip_prefix("refs/remotes/") {
                    // Prefer the local counterpart of the cached remote default.
                    let short = full.strip_prefix(&format!("{remote}/")).unwrap_or(full);
                    if let Ok(branch) = self.git().find_branch(short, BranchType::Local) {
                        return Ok(Some((
                            short.to_owned(),
                            branch.get().peel_to_commit()?.id(),
                        )));
                    }
                    return Ok(Some((full.to_owned(), resolved.peel_to_commit()?.id())));
                }
            }
        }
        for name in ["main", "master"] {
            if let Ok(branch) = self.git().find_branch(name, BranchType::Local) {
                return Ok(Some((name.to_owned(), branch.get().peel_to_commit()?.id())));
            }
        }
        Ok(None)
    }

    fn branch_metrics_at(&self, now: i64) -> Result<Vec<BranchMetrics>> {
        let base = self.metrics_default()?;
        let merged = base
            .as_ref()
            .map(|(_, id)| self.merged_branches(&id.to_string(), false))
            .transpose()?
            .unwrap_or_default();
        let mut branches = Vec::new();
        // Not listed, but a commit on one of these is not unique to another branch.
        let mut unnamed = Vec::new();
        for item in self.git().branches(Some(BranchType::Local))? {
            let (branch, _) = item?;
            let tip = branch.get().peel_to_commit()?.id();
            match crate::branch_name(&branch)? {
                Some(name) => branches.push((name, tip)),
                None => unnamed.push(tip),
            }
        }
        let mut out = Vec::new();
        for (name, tip) in &branches {
            let branch = self.git().find_branch(name, BranchType::Local)?;
            let upstream = match branch.upstream() {
                Ok(upstream) => Some(upstream),
                Err(e) if e.code() == git2::ErrorCode::NotFound => None,
                Err(e) => return Err(e.into()),
            };
            let upstream_name = upstream
                .as_ref()
                .map(crate::branch_name)
                .transpose()?
                .flatten();
            let upstream_divergence = upstream
                .as_ref()
                .map(|b| self.metrics_divergence(*tip, b.get().peel_to_commit()?.id()))
                .transpose()?;
            let mut walk = self.git().revwalk()?;
            walk.push(*tip)?;
            for (other, other_tip) in &branches {
                if other != name {
                    walk.hide(*other_tip)?;
                }
            }
            for tip in &unnamed {
                walk.hide(*tip)?;
            }
            let mut unique_commits = 0;
            for id in walk {
                id?;
                unique_commits += 1;
            }
            let last_commit = commit_data(&self.git().find_commit(*tip)?);
            let age_days = u64::try_from((now - last_commit.committed_at).max(0) / DAY_SECONDS)
                .map_err(|e| Error::invalid(e.to_string()))?;
            let default_divergence = base
                .as_ref()
                .map(|(_, base)| self.metrics_divergence(*tip, *base))
                .transpose()?;
            let stale = now - last_commit.committed_at > STALE_SECONDS;
            let reason = merged
                .iter()
                .find(|b| b.name == *name)
                .and_then(|b| b.reason)
                .or_else(|| {
                    base.as_ref()
                        .filter(|(base_name, _)| base_name != name)
                        .filter(|(_, base)| self.metrics_squash_merged(*base, *tip))
                        .map(|_| MergedReason::SquashMerged)
                });
            out.push(BranchMetrics {
                name: name.clone(),
                default_branch: base.as_ref().map(|(name, _)| name.clone()),
                default_divergence,
                upstream: upstream_name,
                upstream_divergence,
                unique_commits,
                last_commit,
                age_days,
                stale,
                // The default branch itself is not classified as merged.
                merged: if base.as_ref().is_some_and(|(base, _)| base == name) {
                    None
                } else {
                    reason
                },
            });
        }
        out.sort_by(|a, b| a.name.cmp(&b.name));
        Ok(out)
    }

    fn metrics_divergence(&self, tip: Oid, base: Oid) -> Result<Divergence> {
        let (ahead, behind) = self.git().graph_ahead_behind(tip, base)?;
        Ok(Divergence { ahead, behind })
    }

    fn metrics_squash_merged(&self, default: Oid, tip: Oid) -> bool {
        let compare = || -> Result<bool, git2::Error> {
            let bases = self.git().merge_bases(default, tip)?;
            // Multiple bases would need a synthetic merge, which is outside this read-only hint.
            if bases.len() != 1 {
                return Ok(false);
            }
            let ancestor = self.git().find_commit(bases[0])?.tree()?;
            let topic = self.git().find_commit(tip)?.tree()?;
            let current = self.git().find_commit(default)?.tree()?;
            let mut changed = false;
            Ok(tree_changes_contained(
                self.git(),
                Some(&ancestor),
                Some(&topic),
                Some(&current),
                &mut changed,
            )? && changed)
        };
        match compare() {
            Ok(contained) => contained,
            Err(error) => {
                tracing::debug!(%tip, %error, "squash hint comparison unavailable");
                false
            }
        }
    }

    fn local_metrics_command(&self, args: &[&str]) -> Result<String> {
        let out = cli::command(Some(self.workdir()))
            .env("GIT_NO_LAZY_FETCH", "1")
            .args(args)
            .output()
            .map_err(Error::GitMissing)?;
        if !out.status.success() {
            return Err(Error::Cli {
                command: args.join(" "),
                stderr: String::from_utf8_lossy(&out.stderr).trim().to_owned(),
            });
        }
        Ok(String::from_utf8_lossy(&out.stdout).into_owned())
    }
}

fn tree_entry_state(entry: &git2::TreeEntry<'_>) -> (Oid, i32) {
    (entry.id(), entry.filemode_raw())
}

/// Compare changed paths without reading blobs, attributes or repository diff settings.
fn tree_changes_contained(
    git: &git2::Repository,
    before: Option<&git2::Tree<'_>>,
    topic: Option<&git2::Tree<'_>>,
    current: Option<&git2::Tree<'_>>,
    changed: &mut bool,
) -> Result<bool, git2::Error> {
    let names: BTreeSet<_> = before
        .into_iter()
        .chain(topic)
        .flat_map(git2::Tree::iter)
        .map(|entry| entry.name_bytes().to_vec())
        .collect();
    for name in names {
        let old = before.and_then(|tree| tree.get_name_bytes(&name));
        let new = topic.and_then(|tree| tree.get_name_bytes(&name));
        if old.as_ref().map(tree_entry_state) == new.as_ref().map(tree_entry_state) {
            continue;
        }
        *changed = true;
        let present = current.and_then(|tree| tree.get_name_bytes(&name));
        let directory_or_absent = |entry: Option<&git2::TreeEntry<'_>>| {
            entry.is_none_or(|entry| entry.kind() == Some(git2::ObjectType::Tree))
        };
        if [old.as_ref(), new.as_ref(), present.as_ref()]
            .into_iter()
            .all(directory_or_absent)
        {
            let read_tree = |entry: Option<&git2::TreeEntry<'_>>| {
                entry.map(|entry| git.find_tree(entry.id())).transpose()
            };
            let old_tree = read_tree(old.as_ref())?;
            let new_tree = read_tree(new.as_ref())?;
            let present_tree = read_tree(present.as_ref())?;
            // An explicit empty tree has no children through which to compare its presence.
            if new_tree.as_ref().is_some_and(git2::Tree::is_empty) {
                if new.as_ref().map(tree_entry_state) != present.as_ref().map(tree_entry_state) {
                    return Ok(false);
                }
            } else if !tree_changes_contained(
                git,
                old_tree.as_ref(),
                new_tree.as_ref(),
                present_tree.as_ref(),
                changed,
            )? {
                return Ok(false);
            }
        } else if new.as_ref().map(tree_entry_state) != present.as_ref().map(tree_entry_state) {
            return Ok(false);
        }
    }
    Ok(true)
}

fn parse_author(line: &str) -> Result<AuthorActivity> {
    let invalid = || Error::invalid(format!("Invalid shortlog output: {line}"));
    let (count, identity) = line.trim().split_once('\t').ok_or_else(invalid)?;
    let (name, email) = identity.rsplit_once(" <").ok_or_else(invalid)?;
    Ok(AuthorActivity {
        name: name.to_owned(),
        email: email.strip_suffix('>').ok_or_else(invalid)?.to_owned(),
        commits: count.trim().parse().map_err(|_error| invalid())?,
    })
}

#[cfg(test)]
mod tests {
    use crate::test_support::isolate_git;
    use std::path::Path;
    use std::process::Command;

    use super::*;

    const MONDAY: i64 = 1_704_067_200; // 2024-01-01 UTC

    #[expect(
        clippy::disallowed_methods,
        reason = "test oracle and throwaway repository setup"
    )]
    fn git(path: &Path, args: &[&str], date: i64) -> String {
        let date = format!("{date} +0000");
        let out = Command::new("git")
            .current_dir(path)
            .args(["-c", "core.hooksPath=", "-c", "commit.gpgsign=false"])
            .args(args)
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .env(
                "GIT_CONFIG_GLOBAL",
                if cfg!(windows) { "NUL" } else { "/dev/null" },
            )
            .env("GIT_AUTHOR_NAME", "Ada")
            .env("GIT_AUTHOR_EMAIL", "ada@example.test")
            .env("GIT_COMMITTER_NAME", "Ada")
            .env("GIT_COMMITTER_EMAIL", "ada@example.test")
            .env("GIT_AUTHOR_DATE", &date)
            .env("GIT_COMMITTER_DATE", date)
            .output()
            .expect("git runs");
        assert!(
            out.status.success(),
            "{args:?}: {}",
            String::from_utf8_lossy(&out.stderr)
        );
        String::from_utf8_lossy(&out.stdout).into_owned()
    }

    #[test]
    fn repository_metrics_calendar_mailmap_storage_and_empty() {
        isolate_git!(repository_metrics_calendar_mailmap_storage_and_empty);
        let dir = tempfile::tempdir().expect("tempdir");
        let p = dir.path();
        git(p, &["init", "-q", "-b", "main"], MONDAY);
        let repo = Repo::open(p).expect("repo");
        let empty = repo.repository_metrics_at(MONDAY).expect("empty metrics");
        assert!(empty.last_commit.is_none());
        assert_eq!(empty.authors, []);
        assert_eq!(empty.weeks.len(), 52);
        git(
            p,
            &["commit", "--allow-empty", "-qm", "old"],
            MONDAY - 52 * WEEK_SECONDS,
        );
        git(p, &["commit", "--allow-empty", "-qm", "Sunday"], MONDAY - 1);
        git(p, &["commit", "--allow-empty", "-qm", "Monday"], MONDAY);
        git(p, &["branch", "other"], MONDAY);
        git(p, &["switch", "-q", "--detach"], MONDAY);
        git(
            p,
            &["commit", "--allow-empty", "-qm", "detached"],
            MONDAY + 1,
        );
        std::fs::write(
            p.join(".mailmap"),
            "Countess <countess@example.test> Ada <ada@example.test>\n",
        )
        .expect("mailmap");
        let metrics = repo.repository_metrics_at(MONDAY + 2).expect("metrics");
        assert_eq!(metrics.weeks[50].commits, 1);
        assert_eq!(metrics.weeks[51].commits, 2);
        assert_eq!(metrics.weeks.iter().map(|w| w.commits).sum::<u64>(), 3);
        assert_eq!(metrics.authors[0].name, "Countess");
        assert_eq!(metrics.authors[0].email, "countess@example.test");
        assert_eq!(metrics.authors[0].commits, 4);
        let oracle = git(
            p,
            &[
                "shortlog",
                "-sne",
                "--branches",
                "--tags",
                "--remotes",
                "HEAD",
            ],
            MONDAY,
        );
        assert_eq!(
            metrics.authors,
            oracle
                .lines()
                .map(parse_author)
                .collect::<Result<Vec<_>>>()
                .expect("oracle")
        );
        assert_eq!(
            metrics.last_commit.as_ref().expect("last").oid.to_string(),
            git(p, &["rev-parse", "HEAD"], MONDAY).trim()
        );
        // Pack reachable objects and leave the detached tip loose: both counters must contribute.
        git(p, &["repack", "-ad"], MONDAY);
        let packed = repo
            .repository_metrics_at(MONDAY + 2)
            .expect("packed metrics");
        let counts = git(p, &["count-objects", "-v"], MONDAY);
        let count = |key: &str| {
            counts
                .lines()
                .find_map(|line| line.strip_prefix(&format!("{key}: ")))
                .expect("counter")
                .parse::<u64>()
                .expect("number")
        };
        assert_eq!(packed.objects, count("count") + count("in-pack"));
        assert_eq!(
            packed.size_bytes,
            (count("size") + count("size-pack")) * 1024
        );
    }

    #[test]
    fn branch_metrics_detect_a_squash_merge_without_marking_the_default() {
        isolate_git!(branch_metrics_detect_a_squash_merge_without_marking_the_default);
        let dir = tempfile::tempdir().expect("tempdir");
        let p = dir.path();
        git(p, &["init", "-q", "-b", "main"], MONDAY);
        git(p, &["commit", "--allow-empty", "-qm", "root"], MONDAY);
        git(p, &["switch", "-qc", "topic"], MONDAY);
        std::fs::write(p.join("topic.txt"), "topic\n").expect("file");
        git(p, &["add", "--", "topic.txt"], MONDAY);
        git(p, &["commit", "-qm", "topic"], MONDAY + DAY_SECONDS);
        git(p, &["switch", "-q", "main"], MONDAY);
        git(p, &["merge", "--squash", "topic"], MONDAY);
        git(p, &["commit", "-qm", "squashed"], MONDAY + 2 * DAY_SECONDS);
        let repo = Repo::open(p).expect("repo");
        let branches = repo
            .branch_metrics_at(MONDAY + 3 * DAY_SECONDS)
            .expect("metrics");
        let branch = |name| branches.iter().find(|b| b.name == name).expect("branch");
        assert_eq!(branch("topic").merged, Some(MergedReason::SquashMerged));
        assert_eq!(branch("main").merged, None);
    }

    fn branch_fixture() -> tempfile::TempDir {
        let dir = tempfile::tempdir().expect("tempdir");
        let p = dir.path();
        git(p, &["init", "-q", "-b", "main"], MONDAY);
        for (key, value) in [
            ("user.name", "Ada"),
            ("user.email", "ada@example.test"),
            ("commit.gpgsign", "false"),
            ("core.filemode", "false"),
        ] {
            git(p, &["config", key, value], MONDAY);
        }
        dir
    }

    #[test]
    fn branch_metrics_squash_hint_allows_unrelated_changes_and_leaves_state_untouched() {
        isolate_git!(
            branch_metrics_squash_hint_allows_unrelated_changes_and_leaves_state_untouched
        );
        let dir = branch_fixture();
        let p = dir.path();
        std::fs::create_dir(p.join("folder")).expect("folder");
        std::fs::write(p.join("folder/old.txt"), "old\n").expect("old file");
        git(p, &["add", "--", "folder/old.txt"], MONDAY);
        git(p, &["commit", "-qm", "root"], MONDAY);
        git(p, &["switch", "-qc", "topic"], MONDAY);
        git(
            p,
            &["mv", "--", "folder/old.txt", "folder/renamed.txt"],
            MONDAY,
        );
        std::fs::write(p.join("folder/binary.bin"), [0, 1, 2]).expect("binary file");
        git(p, &["add", "--", "folder/binary.bin"], MONDAY);
        git(p, &["commit", "-qm", "topic"], MONDAY + DAY_SECONDS);
        git(p, &["switch", "-q", "main"], MONDAY);
        git(p, &["merge", "--squash", "topic"], MONDAY);
        git(p, &["commit", "-qm", "squashed"], MONDAY + 2 * DAY_SECONDS);
        std::fs::write(p.join("folder/unrelated.txt"), "default only\n").expect("unrelated file");
        git(p, &["add", "--", "folder/unrelated.txt"], MONDAY);
        git(p, &["commit", "-qm", "unrelated"], MONDAY + 3 * DAY_SECONDS);
        std::fs::write(p.join("folder/renamed.txt"), "staged work\n").expect("staged work");
        git(p, &["add", "--", "folder/renamed.txt"], MONDAY);
        std::fs::write(p.join("folder/renamed.txt"), "unstaged work\n").expect("unstaged work");
        let commands: [&[&str]; 4] = [
            &["show-ref"],
            &["ls-files", "-s"],
            &["count-objects", "-v"],
            &["reflog", "show", "--all", "--format=%H %gs"],
        ];
        let before = commands.map(|args| git(p, args, MONDAY));
        let index = std::fs::read(p.join(".git/index")).expect("index");
        let repo = Repo::open(p).expect("repo");
        let metrics = repo
            .branch_metrics_at(MONDAY + 4 * DAY_SECONDS)
            .expect("metrics");
        assert_eq!(
            metrics
                .iter()
                .find(|b| b.name == "topic")
                .expect("topic")
                .merged,
            Some(MergedReason::SquashMerged)
        );
        assert_eq!(commands.map(|args| git(p, args, MONDAY)), before);
        assert_eq!(std::fs::read(p.join(".git/index")).expect("index"), index);
        assert_eq!(
            std::fs::read(p.join("folder/renamed.txt")).expect("working file"),
            b"unstaged work\n"
        );
    }

    #[test]
    fn branch_metrics_squash_hint_requires_all_content_and_modes() {
        isolate_git!(branch_metrics_squash_hint_requires_all_content_and_modes);
        let dir = branch_fixture();
        let p = dir.path();
        std::fs::write(p.join("tracked.txt"), "base\n").expect("base");
        std::fs::write(p.join("script.sh"), "echo topic\n").expect("script");
        git(p, &["add", "--", "tracked.txt", "script.sh"], MONDAY);
        git(p, &["commit", "-qm", "root"], MONDAY);
        git(p, &["switch", "-qc", "topic"], MONDAY);
        std::fs::write(p.join("tracked.txt"), "topic\n").expect("topic");
        git(p, &["add", "--", "tracked.txt"], MONDAY);
        git(
            p,
            &["update-index", "--chmod=+x", "--", "script.sh"],
            MONDAY,
        );
        git(p, &["commit", "-qm", "topic"], MONDAY + DAY_SECONDS);
        git(p, &["switch", "-q", "main"], MONDAY);
        std::fs::write(p.join("tracked.txt"), "topic\n").expect("partial topic");
        git(p, &["add", "--", "tracked.txt"], MONDAY);
        git(
            p,
            &["commit", "-qm", "partial topic"],
            MONDAY + 2 * DAY_SECONDS,
        );
        let repo = Repo::open(p).expect("repo");
        let topic_state = || {
            repo.branch_metrics_at(MONDAY + 4 * DAY_SECONDS)
                .expect("metrics")
                .into_iter()
                .find(|b| b.name == "topic")
                .expect("topic")
                .merged
        };
        assert_eq!(topic_state(), None, "the executable-bit change is missing");
        git(
            p,
            &["update-index", "--chmod=+x", "--", "script.sh"],
            MONDAY,
        );
        git(
            p,
            &["commit", "-qm", "complete topic"],
            MONDAY + 3 * DAY_SECONDS,
        );
        assert_eq!(topic_state(), Some(MergedReason::SquashMerged));
        std::fs::write(p.join("tracked.txt"), "different\n").expect("different content");
        git(p, &["add", "--", "tracked.txt"], MONDAY);
        git(
            p,
            &["commit", "-qm", "different content"],
            MONDAY + 4 * DAY_SECONDS,
        );
        assert_eq!(topic_state(), None, "the topic's file content is absent");
    }

    #[test]
    fn branch_metrics_squash_hint_skips_missing_trees_and_shallow_history() {
        isolate_git!(branch_metrics_squash_hint_skips_missing_trees_and_shallow_history);
        for missing_tree in [true, false] {
            let dir = branch_fixture();
            let p = dir.path();
            std::fs::write(p.join("tracked.txt"), "base\n").expect("base");
            git(p, &["add", "--", "tracked.txt"], MONDAY);
            git(p, &["commit", "-qm", "root"], MONDAY);
            let root_tree = git(p, &["rev-parse", "HEAD^{tree}"], MONDAY);
            git(p, &["switch", "-qc", "topic"], MONDAY);
            std::fs::write(p.join("tracked.txt"), "topic\n").expect("topic");
            git(p, &["commit", "-qam", "topic"], MONDAY + DAY_SECONDS);
            let topic = git(p, &["rev-parse", "HEAD"], MONDAY);
            git(p, &["switch", "-q", "main"], MONDAY);
            git(p, &["merge", "--squash", "topic"], MONDAY);
            git(p, &["commit", "-qm", "squashed"], MONDAY + 2 * DAY_SECONDS);
            let main = git(p, &["rev-parse", "HEAD"], MONDAY);
            let missing_path = if missing_tree {
                git(p, &["config", "remote.origin.promisor", "true"], MONDAY);
                git(
                    p,
                    &[
                        "config",
                        "remote.origin.url",
                        "https://invalid.example/repo",
                    ],
                    MONDAY,
                );
                let id = root_tree.trim();
                let path = p
                    .join(".git/objects")
                    .join(id.get(..2).expect("object prefix"))
                    .join(id.get(2..).expect("object suffix"));
                std::fs::remove_file(&path).expect("remove fixture merge-base tree");
                Some(path)
            } else {
                std::fs::write(p.join(".git/shallow"), format!("{main}{topic}"))
                    .expect("shallow boundaries");
                None
            };
            let repo = Repo::open(p).expect("repo");
            let metrics = repo
                .branch_metrics_at(MONDAY + 3 * DAY_SECONDS)
                .expect("unavailable squash comparison leaves metrics readable");
            assert_eq!(
                metrics
                    .iter()
                    .find(|b| b.name == "topic")
                    .expect("topic")
                    .merged,
                None,
                "missing tree: {missing_tree}"
            );
            assert!(!p.join(".git/FETCH_HEAD").exists());
            if let Some(path) = missing_path {
                assert!(!path.exists(), "the missing tree was downloaded");
            }
        }
    }

    #[test]
    fn branch_metrics_squash_hint_requires_a_tree_change() {
        isolate_git!(branch_metrics_squash_hint_requires_a_tree_change);
        let dir = branch_fixture();
        let p = dir.path();
        git(p, &["commit", "--allow-empty", "-qm", "root"], MONDAY);
        git(p, &["switch", "-qc", "topic"], MONDAY);
        git(
            p,
            &["commit", "--allow-empty", "-qm", "topic"],
            MONDAY + DAY_SECONDS,
        );
        git(p, &["switch", "-q", "main"], MONDAY);
        git(
            p,
            &["commit", "--allow-empty", "-qm", "main"],
            MONDAY + 2 * DAY_SECONDS,
        );
        let metrics = Repo::open(p)
            .expect("repo")
            .branch_metrics_at(MONDAY + 3 * DAY_SECONDS)
            .expect("metrics");
        assert_eq!(
            metrics
                .iter()
                .find(|b| b.name == "topic")
                .expect("topic")
                .merged,
            None
        );
    }

    #[test]
    fn branch_metrics_divergence_unique_age_and_merge() {
        isolate_git!(branch_metrics_divergence_unique_age_and_merge);
        let dir = tempfile::tempdir().expect("tempdir");
        let p = dir.path();
        git(p, &["init", "-q", "-b", "main"], MONDAY);
        git(p, &["commit", "--allow-empty", "-qm", "root"], MONDAY);
        git(p, &["branch", "done"], MONDAY);
        git(p, &["switch", "-qc", "topic"], MONDAY);
        std::fs::write(p.join("topic.txt"), "topic\n").expect("file");
        git(p, &["add", "--", "topic.txt"], MONDAY);
        git(p, &["commit", "-qm", "topic"], MONDAY + DAY_SECONDS);
        git(
            p,
            &["update-ref", "refs/remotes/origin/topic", "HEAD"],
            MONDAY,
        );
        git(
            p,
            &[
                "config",
                "remote.origin.url",
                "https://invalid.example/repo",
            ],
            MONDAY,
        );
        git(
            p,
            &[
                "config",
                "remote.origin.fetch",
                "+refs/heads/*:refs/remotes/origin/*",
            ],
            MONDAY,
        );
        git(
            p,
            &["branch", "--set-upstream-to=origin/topic", "topic"],
            MONDAY,
        );
        git(
            p,
            &["commit", "--allow-empty", "-qm", "topic2"],
            MONDAY + 2 * DAY_SECONDS,
        );
        git(p, &["switch", "-q", "main"], MONDAY);
        git(
            p,
            &["commit", "--allow-empty", "-qm", "main2"],
            MONDAY + 3 * DAY_SECONDS,
        );
        let repo = Repo::open(p).expect("repo");
        let metrics = repo
            .branch_metrics_at(MONDAY + 93 * DAY_SECONDS)
            .expect("metrics");
        let topic = metrics.iter().find(|b| b.name == "topic").expect("topic");
        assert_eq!(topic.default_branch.as_deref(), Some("main"));
        let oracle = git(
            p,
            &["rev-list", "--left-right", "--count", "topic...main"],
            MONDAY,
        );
        let divergence = topic.default_divergence.expect("default comparison");
        assert_eq!(
            format!("{}\t{}", divergence.ahead, divergence.behind),
            oracle.trim()
        );
        assert_eq!(
            topic.upstream_divergence,
            Some(Divergence {
                ahead: 1,
                behind: 0
            })
        );
        assert_eq!(
            topic.unique_commits.to_string(),
            git(
                p,
                &["rev-list", "--count", "topic", "--not", "main", "done"],
                MONDAY
            )
            .trim()
        );
        assert_eq!(topic.age_days, 91);
        assert!(topic.stale);
        assert_eq!(topic.last_commit.author.name, "Ada");
        assert_eq!(topic.last_commit.committed_at, MONDAY + 2 * DAY_SECONDS);
        assert_eq!(topic.merged, None);
        assert_eq!(
            metrics
                .iter()
                .find(|b| b.name == "done")
                .expect("done")
                .merged,
            Some(MergedReason::Reachable)
        );
        let boundary = repo
            .branch_metrics_at(MONDAY + 92 * DAY_SECONDS)
            .expect("boundary");
        assert!(
            !boundary
                .iter()
                .find(|b| b.name == "topic")
                .expect("topic")
                .stale
        );
        git(p, &["merge", "--squash", "topic"], MONDAY);
        git(p, &["commit", "-qm", "squashed"], MONDAY + 4 * DAY_SECONDS);
        let metrics = repo
            .branch_metrics_at(MONDAY + 93 * DAY_SECONDS)
            .expect("squashed metrics");
        assert_eq!(
            metrics
                .iter()
                .find(|b| b.name == "topic")
                .expect("topic")
                .merged,
            Some(MergedReason::SquashMerged)
        );
        // Without any known default, comparisons stay absent rather than comparing to HEAD.
        git(p, &["branch", "-m", "main", "trunk"], MONDAY);
        assert!(
            repo.branch_metrics_at(MONDAY)
                .expect("unknown default")
                .iter()
                .all(|b| b.default_divergence.is_none())
        );
        git(
            p,
            &["update-ref", "refs/remotes/origin/trunk", "HEAD"],
            MONDAY,
        );
        git(
            p,
            &[
                "symbolic-ref",
                "refs/remotes/origin/HEAD",
                "refs/remotes/origin/trunk",
            ],
            MONDAY,
        );
        assert!(
            repo.branch_metrics_at(MONDAY)
                .expect("cached default")
                .iter()
                .all(|b| b.default_branch.as_deref() == Some("trunk"))
        );
    }
    #[test]
    fn repository_metrics_accepts_alternate_object_stores() {
        isolate_git!(repository_metrics_accepts_alternate_object_stores);
        let source = tempfile::tempdir().expect("source");
        let dest = tempfile::tempdir().expect("destination");
        git(source.path(), &["init", "-q", "-b", "main"], MONDAY);
        git(
            source.path(),
            &["commit", "--allow-empty", "-qm", "root"],
            MONDAY,
        );
        git(
            source.path(),
            &[
                "clone",
                "--shared",
                "--",
                source.path().to_str().expect("source path"),
                dest.path().to_str().expect("destination path"),
            ],
            MONDAY,
        );
        let oracle = git(dest.path(), &["count-objects", "-v"], MONDAY);
        assert!(oracle.lines().any(|line| line.starts_with("alternate: ")));
        let repo = Repo::open(dest.path()).expect("repo");
        let metrics = repo
            .repository_metrics_at(MONDAY)
            .expect("metrics with alternate store");
        assert_eq!(metrics.objects, 0);
        assert_eq!(metrics.size_bytes, 0);
        assert_eq!(metrics.authors[0].commits, 1);
        assert_eq!(metrics.weeks[51].commits, 1);
        assert!(metrics.last_commit.is_some());
    }
    #[test]
    fn branch_metrics_falls_back_when_cached_remote_head_is_dangling() {
        isolate_git!(branch_metrics_falls_back_when_cached_remote_head_is_dangling);
        let dir = tempfile::tempdir().expect("tempdir");
        let p = dir.path();
        git(p, &["init", "-q", "-b", "main"], MONDAY);
        git(p, &["commit", "--allow-empty", "-qm", "root"], MONDAY);
        git(
            p,
            &[
                "config",
                "remote.origin.url",
                "https://invalid.example/repo",
            ],
            MONDAY,
        );
        git(
            p,
            &[
                "symbolic-ref",
                "refs/remotes/origin/HEAD",
                "refs/remotes/origin/deleted",
            ],
            MONDAY,
        );
        let repo = Repo::open(p).expect("repo");
        let metrics = repo
            .branch_metrics_at(MONDAY)
            .expect("dangling default falls back");
        assert_eq!(metrics[0].default_branch.as_deref(), Some("main"));
        assert_eq!(
            metrics[0].default_divergence,
            Some(Divergence {
                ahead: 0,
                behind: 0
            })
        );
    }
    #[test]
    fn branch_metrics_does_not_execute_custom_merge_drivers() {
        isolate_git!(branch_metrics_does_not_execute_custom_merge_drivers);
        if let Some(path) = std::env::var_os("CANOPY_METRICS_DRIVER_FIXTURE") {
            let path = Path::new(&path);
            Repo::open(path)
                .expect("child repo")
                .branch_metrics_at(MONDAY)
                .expect("child metrics");
            assert!(
                !path.join("driver-ran").exists(),
                "environment merge driver executed"
            );
            return;
        }
        let dir = tempfile::tempdir().expect("tempdir");
        let p = dir.path();
        git(p, &["init", "-q", "-b", "main"], MONDAY);
        std::fs::write(p.join(".gitattributes"), "tracked.txt merge=probe\n").expect("attributes");
        std::fs::write(p.join("tracked.txt"), "base\n").expect("base");
        git(p, &["add", "--", ".gitattributes", "tracked.txt"], MONDAY);
        git(p, &["commit", "-qm", "root"], MONDAY);
        git(p, &["switch", "-qc", "topic"], MONDAY);
        std::fs::write(p.join("tracked.txt"), "topic\n").expect("topic");
        git(p, &["commit", "-qam", "topic"], MONDAY);
        git(p, &["switch", "-q", "main"], MONDAY);
        std::fs::write(p.join("tracked.txt"), "main\n").expect("main");
        git(p, &["commit", "-qam", "main"], MONDAY);
        git(
            p,
            &[
                "config",
                "merge.probe.driver",
                "echo ran > driver-ran; true",
            ],
            MONDAY,
        );
        let repo = Repo::open(p).expect("repo");
        let metrics = repo.branch_metrics_at(MONDAY).expect("metrics");
        assert!(
            !p.join("driver-ran").exists(),
            "insights executed the repository's merge driver"
        );
        assert_eq!(
            metrics
                .iter()
                .find(|b| b.name == "topic")
                .expect("topic")
                .merged,
            None
        );
        // Git sees these process-local overrides; libgit2 does not.
        git(p, &["config", "--unset", "merge.probe.driver"], MONDAY);
        #[expect(
            clippy::disallowed_methods,
            reason = "a child test process isolates Git environment overrides"
        )]
        let child = Command::new(std::env::current_exe().expect("test executable"))
            .args([
                "--exact",
                "metrics::tests::branch_metrics_does_not_execute_custom_merge_drivers",
            ])
            .env("CANOPY_METRICS_DRIVER_FIXTURE", p)
            .env("GIT_CONFIG_COUNT", "1")
            .env("GIT_CONFIG_KEY_0", "merge.probe.driver")
            .env("GIT_CONFIG_VALUE_0", "echo ran > driver-ran; true")
            .output()
            .expect("child test");
        assert!(
            child.status.success(),
            "{}\n{}",
            String::from_utf8_lossy(&child.stdout),
            String::from_utf8_lossy(&child.stderr)
        );
    }
    #[test]
    fn branch_metrics_does_not_execute_renormalization_filters() {
        isolate_git!(branch_metrics_does_not_execute_renormalization_filters);
        let dir = tempfile::tempdir().expect("tempdir");
        let p = dir.path();
        git(p, &["init", "-q", "-b", "main"], MONDAY);
        std::fs::write(p.join(".gitattributes"), "tracked.txt filter=probe\n").expect("attributes");
        std::fs::write(p.join("tracked.txt"), "base\n").expect("base");
        git(p, &["add", "--", ".gitattributes", "tracked.txt"], MONDAY);
        git(p, &["commit", "-qm", "root"], MONDAY);
        git(p, &["switch", "-qc", "topic"], MONDAY);
        std::fs::write(p.join("tracked.txt"), "topic\n").expect("topic");
        git(p, &["commit", "-qam", "topic"], MONDAY);
        git(p, &["switch", "-q", "main"], MONDAY);
        std::fs::write(p.join("tracked.txt"), "main\n").expect("main");
        git(p, &["commit", "-qam", "main"], MONDAY);
        git(p, &["config", "merge.renormalize", "true"], MONDAY);
        git(
            p,
            &["config", "filter.probe.clean", "echo ran > filter-ran; cat"],
            MONDAY,
        );
        let repo = Repo::open(p).expect("repo");
        let metrics = repo.branch_metrics_at(MONDAY).expect("metrics");
        assert!(
            !p.join("filter-ran").exists(),
            "insights executed the repository's filter"
        );
        assert_eq!(
            metrics
                .iter()
                .find(|b| b.name == "topic")
                .expect("topic")
                .merged,
            None
        );
    }
}
