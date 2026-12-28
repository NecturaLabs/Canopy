//! What a killed or failed Canopy left behind, found and cleaned up (issue #9).
//!
//! Two rules decide who removes what. Files and folders in Canopy's own places (the data folder,
//! the avatar cache, the system's temporary folder, the install folder) are removed at the next
//! start. Anything in a folder that belongs to the user (a working tree) is only reported, with
//! its path, and the user decides. Git's own lock files and half-finished states are never
//! touched: git's message names them.
//!
//! A staging file with an owner PID is abandoned when that process is gone. Without an owner
//! PID, a file unchanged for a minute is treated as abandoned; its age does not prove that no
//! other process is using it.

use crate::selfupdate::PutBack;
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime};

use crossbeam_channel::{Receiver, bounded};

use crate::ui::toast::{ToastKind, Topic};

/// How long a staging file without a process id in its name must have been untouched before it is
/// abandoned. Writing one takes milliseconds.
const SETTLE: Duration = Duration::from_mins(1);

/// The lowercase hexadecimal SHA-256 written by `canopy_hosting::avatars::cache_key`.
const AVATAR_KEY_LEN: usize = 64;

/// How many leftover files a notification lists before "and N more".
const SHOWN: usize = 5;

/// What a start's sweep removed and found.
#[derive(Debug, Default, PartialEq, Eq)]
pub struct Swept {
    /// The staging files removed, for the log.
    pub files: Vec<PathBuf>,
    /// What the sweep of an installation's interrupted update did.
    pub update: crate::selfupdate::UpdateSweep,
    /// Why an interrupted update could not be cleared: the user has to act.
    pub update_refused: Option<String>,
}

/// One notification for the center.
#[derive(Debug, PartialEq, Eq)]
pub struct Notice {
    pub kind: ToastKind,
    pub topic: Topic,
    pub title: &'static str,
    pub body: String,
}

impl Swept {
    /// What the user is told: a refusal, an old version put back, or a lock Canopy could not
    /// clear. A removed staging file is not told; only the log has it.
    pub fn notices(&self) -> Vec<Notice> {
        let mut notices = Vec::new();
        if let Some(why) = &self.update_refused {
            notices.push(Notice {
                kind: ToastKind::Error,
                topic: Topic::Error,
                title: "Interrupted update not cleared",
                body: why.clone(),
            });
        }
        if self.update.put_back != PutBack::Nothing {
            let restart = if self.update.put_back == PutBack::Program {
                " Restart Canopy to use it."
            } else {
                ""
            };
            notices.push(Notice {
                kind: ToastKind::Info,
                topic: Topic::Update,
                title: "Interrupted update undone",
                body: format!(
                    "Canopy was stopped while updating {}.\nThe previous version is back on disk.{restart}",
                    self.update.root.display()
                ),
            });
        }
        if let Some(lock) = &self.update.stuck_lock {
            notices.push(Notice {
                kind: ToastKind::Info,
                topic: Topic::Attention,
                title: "Install folder locked",
                body: format!(
                    "An earlier update may not have finished.\nIf no Canopy installer is running, delete this file:\n{}",
                    lock.display()
                ),
            });
        }
        notices
    }
}

/// Whether `meta` is a plain file (not a link) nobody has written to for [`SETTLE`].
fn settled_file(meta: &std::fs::Metadata, now: SystemTime) -> bool {
    meta.is_file()
        && meta
            .modified()
            .ok()
            .and_then(|modified| now.duration_since(modified).ok())
            .is_some_and(|age| age >= SETTLE)
}

/// Removes the settled plain files in `dir` whose name `matches`, and returns them.
fn remove_settled(
    dir: &Path,
    now: SystemTime,
    matches: impl Fn(&str) -> bool,
    accept_metadata: impl Fn(&std::fs::Metadata) -> bool,
) -> Vec<PathBuf> {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return Vec::new();
    };
    let mut removed = Vec::new();
    for entry in entries.flatten() {
        let name = entry.file_name().to_string_lossy().into_owned();
        if !matches(&name) {
            continue;
        }
        let path = entry.path();
        // `symlink_metadata`: a link is never a plain file here, so it is never followed.
        let Ok(meta) = std::fs::symlink_metadata(&path) else {
            continue;
        };
        if accept_metadata(&meta) && settled_file(&meta, now) {
            match std::fs::remove_file(&path) {
                Ok(()) => removed.push(path),
                Err(e) => {
                    tracing::warn!(path = %path.display(), error = %e, "could not remove a leftover staging file");
                }
            }
        }
    }
    removed
}

/// Canopy's data folder: the saved-token staging file (it holds a token, so it matters most) and
/// the avatar cache's.
fn sweep_data_dir(data: &Path, now: SystemTime) -> Vec<PathBuf> {
    let mut removed = remove_settled(data, now, |name| name == "tokens.json.tmp", |_| true);
    removed.extend(remove_settled(
        &data.join("avatars"),
        now,
        |name| Path::new(name).extension().is_some_and(|e| e == "new"),
        |_| true,
    ));
    removed
}

/// Windows junctions and mount points are reparse points even when not marked as symlinks.
#[cfg(windows)]
fn cache_entry_is_plain(meta: &std::fs::Metadata) -> bool {
    use std::os::windows::fs::MetadataExt;

    const FILE_ATTRIBUTE_REPARSE_POINT: u32 = 0x400;
    !meta.is_symlink() && meta.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT == 0
}

#[cfg(not(windows))]
fn cache_entry_is_plain(meta: &std::fs::Metadata) -> bool {
    !meta.is_symlink()
}

/// Sweeps only staged avatar records in the marked current cache, not the saved records.
/// Check directory components from the root down so a linked path is never selected for cleanup.
/// These are best-effort checks, not a lock over the cache or protection from concurrent renames.
fn sweep_avatar_cache(layout: &crate::storage::Layout, now: SystemTime) -> Vec<PathBuf> {
    let dir = &layout.avatars;
    let mut ancestry = dir.ancestors().collect::<Vec<_>>();
    ancestry.reverse();
    if !dir.is_absolute()
        || !ancestry.into_iter().all(|path| {
            std::fs::symlink_metadata(path)
                .is_ok_and(|meta| cache_entry_is_plain(&meta) && meta.is_dir())
        })
        || !std::fs::symlink_metadata(layout.cache.join(crate::storage::MARKER))
            .is_ok_and(|meta| cache_entry_is_plain(&meta) && meta.is_file())
    {
        return Vec::new();
    }
    remove_settled(
        dir,
        now,
        |name| {
            name.strip_suffix(".new").is_some_and(|key| {
                key.len() == AVATAR_KEY_LEN
                    && key
                        .bytes()
                        .all(|byte| byte.is_ascii_hexdigit() && !byte.is_ascii_uppercase())
            })
        },
        cache_entry_is_plain,
    )
}

/// Cleans up Canopy's own places, once at start. Blocking: never on the UI thread.
pub fn sweep_at_start() -> Swept {
    let mut swept = Swept::default();
    let now = SystemTime::now();
    if let Some(layout) = crate::storage::layout() {
        swept.files.extend(sweep_avatar_cache(layout, now));
    }
    if let Some(data) = eframe::storage_dir("canopy") {
        swept.files.extend(sweep_data_dir(&data, now));
    }
    swept.files.extend(canopy_core::leftovers::sweep_temp_dirs(
        &std::env::temp_dir(),
        &[
            canopy_core::leftovers::PATCH_STAGING_PREFIX,
            crate::selfupdate::UPDATE_STAGING_PREFIX,
        ],
    ));
    match crate::selfupdate::sweep_interrupted_update() {
        Ok(update) => swept.update = update,
        Err(e) => {
            tracing::warn!(error = %e, "could not clear what an interrupted update left");
            swept.update_refused = Some(e);
        }
    }
    if swept.update.put_back != PutBack::Nothing {
        tracing::info!(root = %swept.update.root.display(), "put back the version an interrupted update replaced");
    }
    if !swept.files.is_empty() {
        tracing::info!(
            removed = swept.files.len(),
            "removed staging files left by an earlier run"
        );
    }
    swept
}

/// Runs [`sweep_at_start`] on its own thread and wakes the UI when the answer is in.
pub fn sweep_at_start_async(ctx: &egui::Context) -> Receiver<Swept> {
    let (tx, rx) = bounded(1);
    let ctx = ctx.clone();
    let spawned = std::thread::Builder::new()
        .name("housekeeping".into())
        .spawn(move || {
            let _ = tx.send(sweep_at_start());
            ctx.request_repaint();
        });
    if let Err(e) = spawned {
        tracing::warn!(error = %e, "could not start the start-up cleanup");
    }
    rx
}

/// Looks, on a new thread, for the staging files an interrupted save left in the working tree
/// `root`, and wakes the UI when the answer is in. It only reads.
pub fn scan_async(ctx: &egui::Context, root: PathBuf) -> Receiver<Vec<PathBuf>> {
    let (tx, rx) = bounded(1);
    let ctx = ctx.clone();
    let spawned = std::thread::Builder::new()
        .name("leftovers".into())
        .spawn(move || {
            let found = canopy_core::Repo::open(&root)
                .and_then(|repo| repo.abandoned_staging_files())
                .unwrap_or_else(|e| {
                    tracing::debug!(error = %e, "could not look for leftover staging files");
                    Vec::new()
                });
            let _ = tx.send(found);
            ctx.request_repaint();
        });
    if let Err(e) = spawned {
        tracing::warn!(error = %e, "could not start the leftover files scan");
    }
    rx
}

/// The notification's title and body for the leftover `files`: paths first, then what they are
/// and that Canopy leaves them.
pub fn leftover_notice(files: &[PathBuf]) -> (&'static str, String) {
    let mut lines: Vec<String> = files
        .iter()
        .take(SHOWN)
        .map(|f| f.display().to_string())
        .collect();
    if files.len() > SHOWN {
        lines.push(format!("and {} more", files.len() - SHOWN));
    }
    lines.push("Left when Canopy stopped while saving. Canopy does not delete them.".to_owned());
    ("Files left by an interrupted save", lines.join("\n"))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn aged(path: &Path, age: Duration) {
        std::fs::File::options()
            .write(true)
            .open(path)
            .and_then(|f| f.set_modified(SystemTime::now() - age))
            .expect("set the age");
    }

    #[test]
    fn the_data_folders_staging_files_go_once_settled_and_nothing_else() {
        let data = tempfile::tempdir().expect("data");
        let avatars = data.path().join("avatars");
        std::fs::create_dir(&avatars).expect("avatars");
        let write = |path: PathBuf, age: Duration| {
            std::fs::write(&path, "x").expect("write");
            aged(&path, age);
            path
        };
        let old = Duration::from_mins(10);
        let stale_tokens = write(data.path().join("tokens.json.tmp"), old);
        let stale_avatar = write(avatars.join("abc.new"), old);
        let writing_now = write(avatars.join("def.new"), Duration::from_secs(1));
        let tokens = write(data.path().join("tokens.json"), old);
        let record = write(avatars.join("abc.json"), old);
        let settings = write(data.path().join("app.ron"), old);

        let mut removed = sweep_data_dir(data.path(), SystemTime::now());
        removed.sort();
        let mut expected = vec![stale_tokens.clone(), stale_avatar.clone()];
        expected.sort();
        assert_eq!(removed, expected);
        assert!(!stale_tokens.exists() && !stale_avatar.exists());
        for kept in [&writing_now, &tokens, &record, &settings] {
            assert!(kept.is_file(), "{} stays", kept.display());
        }
    }

    fn current_layout(tmp: &Path) -> crate::storage::Layout {
        crate::storage::Layout::resolve(
            crate::storage::Os::Linux,
            &crate::storage::Env {
                home: Some(tmp.canonicalize().expect("fixture root")),
                ..Default::default()
            },
        )
        .expect("test layout")
    }

    #[test]
    fn only_abandoned_avatar_staging_in_a_marked_current_cache_is_removed() {
        let root = tempfile::tempdir().expect("root");
        let layout = current_layout(root.path());
        std::fs::create_dir_all(&layout.avatars).expect("cache");
        let stale = layout
            .avatars
            .join(format!("{}.new", "a".repeat(AVATAR_KEY_LEN)));
        let fresh = layout
            .avatars
            .join(format!("{}.new", "b".repeat(AVATAR_KEY_LEN)));
        let saved = stale.with_extension("json");
        let unknown = layout.avatars.join("notes.new");
        // Use a different key so this cannot alias `stale` on a case-insensitive filesystem.
        let wrong_case = layout
            .avatars
            .join(format!("{}.new", "C".repeat(AVATAR_KEY_LEN)));
        for path in [&stale, &fresh, &saved, &unknown, &wrong_case] {
            std::fs::write(path, "fixture").expect("write");
        }
        for path in [&stale, &saved, &unknown, &wrong_case] {
            aged(path, SETTLE * 2);
        }

        assert_eq!(
            sweep_avatar_cache(&layout, SystemTime::now()),
            Vec::<PathBuf>::new()
        );
        std::fs::write(layout.cache.join(crate::storage::MARKER), "").expect("marker");
        assert_eq!(
            sweep_avatar_cache(&layout, SystemTime::now()),
            std::slice::from_ref(&stale)
        );
        assert!(!stale.exists());
        for path in [&fresh, &saved, &unknown, &wrong_case] {
            assert_eq!(std::fs::read_to_string(path).expect("kept file"), "fixture");
        }
    }

    #[cfg(unix)]
    #[test]
    fn the_current_cache_sweep_leaves_linked_directories_and_staging_files() {
        use std::os::unix::fs::symlink;

        let root = tempfile::tempdir().expect("root");
        let layout = current_layout(root.path());
        std::fs::create_dir_all(&layout.cache).expect("cache");
        let marker = layout.cache.join(crate::storage::MARKER);
        std::fs::write(&marker, "").expect("marker");
        let outside = root.path().join("outside");
        std::fs::create_dir(&outside).expect("outside");
        let name = format!("{}.new", "c".repeat(AVATAR_KEY_LEN));
        let target = outside.join(&name);
        std::fs::write(&target, "keep").expect("write");
        aged(&target, SETTLE * 2);

        symlink(&outside, &layout.avatars).expect("linked cache directory");
        assert_eq!(
            sweep_avatar_cache(&layout, SystemTime::now()),
            Vec::<PathBuf>::new()
        );
        std::fs::remove_file(&layout.avatars).expect("remove fixture link");
        std::fs::create_dir(&layout.avatars).expect("avatars");
        let linked = layout.avatars.join(name);
        symlink(&target, &linked).expect("linked avatar file");
        assert_eq!(
            sweep_avatar_cache(&layout, SystemTime::now()),
            Vec::<PathBuf>::new()
        );
        assert!(linked.symlink_metadata().expect("keep link").is_symlink());
        assert_eq!(
            std::fs::read_to_string(&target).expect("kept target"),
            "keep"
        );

        std::fs::remove_file(marker).expect("remove plain marker");
        symlink(&target, layout.cache.join(crate::storage::MARKER)).expect("linked marker");
        let staged = layout
            .avatars
            .join(format!("{}.new", "d".repeat(AVATAR_KEY_LEN)));
        std::fs::write(&staged, "keep unclaimed cache file").expect("write");
        aged(&staged, SETTLE * 2);
        assert_eq!(
            sweep_avatar_cache(&layout, SystemTime::now()),
            Vec::<PathBuf>::new()
        );
        assert!(staged.exists());
    }

    #[cfg(unix)]
    #[test]
    fn a_link_with_a_staging_name_is_left_alone() {
        let data = tempfile::tempdir().expect("data");
        let target = tempfile::tempdir().expect("target");
        let secret = target.path().join("secret");
        std::fs::write(&secret, "keep").expect("write");
        let link = data.path().join("tokens.json.tmp");
        std::os::unix::fs::symlink(&secret, &link).expect("link");
        assert_eq!(
            sweep_data_dir(data.path(), SystemTime::now() + SETTLE * 2),
            Vec::<PathBuf>::new()
        );
        link.symlink_metadata().expect("the link stays");
        assert_eq!(std::fs::read_to_string(&secret).expect("read"), "keep");
    }

    #[test]
    fn a_missing_data_folder_is_nothing_to_sweep() {
        let data = tempfile::tempdir().expect("data");
        assert_eq!(
            sweep_data_dir(&data.path().join("none"), SystemTime::now()),
            Vec::<PathBuf>::new()
        );
    }

    #[test]
    fn nothing_found_is_nothing_said() {
        assert_eq!(Swept::default().notices(), Vec::new());
        let removed = Swept {
            files: vec![PathBuf::from("/tmp/canopy-patches-1-0")],
            ..Swept::default()
        };
        assert_eq!(
            removed.notices(),
            Vec::new(),
            "removed files are only logged"
        );
    }

    #[test]
    fn a_refusal_a_roll_back_and_a_stuck_lock_are_one_notice_each() {
        let swept = Swept {
            files: Vec::new(),
            update: crate::selfupdate::UpdateSweep {
                root: PathBuf::from("/opt/canopy"),
                put_back: PutBack::Program,
                stuck_lock: Some(PathBuf::from("/opt/canopy/.lock")),
            },
            update_refused: Some("/opt/canopy holds the files of an update".to_owned()),
        };
        let notices = swept.notices();
        let titles: Vec<_> = notices.iter().map(|n| n.title).collect();
        assert_eq!(
            titles,
            [
                "Interrupted update not cleared",
                "Interrupted update undone",
                "Install folder locked"
            ]
        );
        assert_eq!(notices[0].kind, ToastKind::Error);
        assert_eq!(notices[0].body, "/opt/canopy holds the files of an update");
        assert_eq!(
            notices[1].body,
            "Canopy was stopped while updating /opt/canopy.\nThe previous version is back on disk. Restart Canopy to use it."
        );
        // The program was never replaced, so the previous version is the one running.
        let files = Swept {
            update: crate::selfupdate::UpdateSweep {
                root: PathBuf::from("/opt/canopy"),
                put_back: PutBack::Files,
                stuck_lock: None,
            },
            ..Default::default()
        };
        assert_eq!(
            files.notices()[0].body,
            "Canopy was stopped while updating /opt/canopy.\nThe previous version is back on disk."
        );
        assert!(
            notices[2]
                .body
                .ends_with("delete this file:\n/opt/canopy/.lock"),
            "{}",
            notices[2].body
        );
        assert_eq!(notices[2].body.lines().count(), 3);
    }

    fn git_repo() -> tempfile::TempDir {
        let dir = tempfile::tempdir().expect("repo folder");
        canopy_core::cli::run(dir.path(), &["init", "-q"]).expect("git init");
        dir
    }

    /// The scan runs on its own thread and answers through the channel.
    #[cfg(target_os = "linux")]
    #[test]
    fn a_scan_reports_a_dead_process_staging_file_and_leaves_it() {
        let repo = git_repo();
        let gone = repo.path().join(format!(".a.rs.canopy-{}-0.tmp", u32::MAX));
        let mine = repo
            .path()
            .join(format!(".b.rs.canopy-{}-0.tmp", std::process::id()));
        std::fs::write(&gone, "half").expect("write");
        std::fs::write(&mine, "being written").expect("write");
        let ctx = egui::Context::default();
        let found = scan_async(&ctx, repo.path().to_path_buf())
            .recv_timeout(Duration::from_secs(30))
            .expect("the scan answers");
        assert_eq!(found, std::slice::from_ref(&gone));
        assert!(gone.is_file() && mine.is_file(), "nothing is deleted");
    }

    #[test]
    fn a_scan_of_something_that_is_not_a_repository_finds_nothing() {
        let dir = tempfile::tempdir().expect("folder");
        let ctx = egui::Context::default();
        let found = scan_async(&ctx, dir.path().join("missing"))
            .recv_timeout(Duration::from_secs(30))
            .expect("the scan answers");
        assert_eq!(found, Vec::<PathBuf>::new());
    }

    #[test]
    fn the_notice_names_the_files_and_says_they_are_kept() {
        let files: Vec<PathBuf> = (1..=7)
            .map(|n| PathBuf::from(format!("/r/.f{n}.tmp")))
            .collect();
        let (title, body) = leftover_notice(&files);
        assert_eq!(title, "Files left by an interrupted save");
        let lines: Vec<&str> = body.lines().collect();
        assert_eq!(
            &lines[..5],
            [
                "/r/.f1.tmp",
                "/r/.f2.tmp",
                "/r/.f3.tmp",
                "/r/.f4.tmp",
                "/r/.f5.tmp"
            ]
        );
        assert_eq!(lines[5], "and 2 more");
        assert!(lines[6].contains("does not delete"));
        let (_, one) = leftover_notice(&files[..1]);
        assert_eq!(one.lines().count(), 2);
    }
}
