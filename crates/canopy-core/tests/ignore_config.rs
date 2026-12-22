//! Global ignore rules with Git's alternate global configuration.

mod support;

use canopy_core::{IgnoreRule, IgnoreTarget, MissingObjects, Repo, cli, follow_git_excludes};
use std::{fs, path::Path};
use support::isolate_git;

fn set_excludes(workdir: &Path, config: &Path, excludes: &Path) -> canopy_core::Result<String> {
    let file = config.to_string_lossy();
    cli::run_with_path(
        workdir,
        &["config", "--file", file.as_ref(), "core.excludesFile"],
        excludes,
    )
}

#[test]
fn an_alternate_global_config_agrees_across_status_preview_and_writing() {
    isolate_git!(an_alternate_global_config_agrees_across_status_preview_and_writing);
    let home = std::path::PathBuf::from(std::env::var_os("HOME").expect("isolated HOME"));
    let override_config =
        std::path::PathBuf::from(std::env::var_os("GIT_CONFIG_GLOBAL").expect("isolated override"));
    let old_ignore = home.join("default.ignore");
    let effective_ignore = home.join("effective.ignore");
    fs::write(&old_ignore, "old-only.log\n").expect("old rules");
    fs::write(&effective_ignore, "current-only.log\n").expect("effective rules");
    set_excludes(&home, &home.join(".gitconfig"), &old_ignore).expect("default config");
    set_excludes(&home, &override_config, &effective_ignore).expect("effective config");

    let path = home.join("fixture");
    fs::create_dir(&path).expect("fixture");
    cli::run(&path, &["init", "-q", "-b", "main"]).expect("new repo");
    for name in ["old-only.log", "current-only.log"] {
        fs::write(path.join(name), "fixture\n").expect("file");
    }
    let repo = Repo::open(&path).expect("repo");
    let status = repo.status(MissingObjects::Fail).expect("status");
    assert_eq!(
        status
            .unstaged
            .iter()
            .map(|e| e.path.as_str())
            .collect::<Vec<_>>(),
        ["old-only.log"],
    );
    assert_eq!(
        repo.ignored_paths(10).expect("ignored paths").paths,
        ["current-only.log"]
    );
    assert_eq!(
        cli::run(&path, &["status", "--porcelain=v1"])
            .expect("Git status")
            .trim(),
        "?? old-only.log",
    );

    // A handle of its own, as the file watcher has.
    let bare = git2::Repository::open(&path).expect("handle");
    let _excludes = follow_git_excludes(&bare).expect("mirrored");
    for (name, ignored) in [("old-only.log", false), ("current-only.log", true)] {
        assert_eq!(bare.is_path_ignored(name).ok(), Some(ignored), "{name}");
    }

    let rule = IgnoreRule::File("old-only.log".to_owned());
    let preview = repo
        .preview_ignore_rule(&rule, IgnoreTarget::Global, &["old-only.log".to_owned()])
        .expect("preview");
    assert_eq!(preview.ignored, ["old-only.log"]);
    let saved = repo
        .add_ignore_rule(&rule, IgnoreTarget::Global)
        .expect("save");
    assert!(saved.added);
    assert_eq!(saved.file, effective_ignore);
    assert_eq!(
        fs::read_to_string(&old_ignore).expect("old rules"),
        "old-only.log\n"
    );
    assert_eq!(
        fs::read_to_string(&effective_ignore).expect("new rules"),
        "current-only.log\n/old-only.log\n"
    );
    // A repository-local override still wins over either global file.
    let local_path = home.join("another-repo");
    fs::create_dir(&local_path).expect("other fixture");
    cli::run(&local_path, &["init", "-q", "-b", "main"]).expect("other repo");
    let local_file = home.join("local.ignore");
    fs::write(&local_file, "local-only.log\n").expect("local rules");
    set_excludes(&local_path, &local_path.join(".git/config"), &local_file).expect("local config");
    for name in ["local-only.log", "current-only.log"] {
        fs::write(local_path.join(name), "fixture\n").expect("file");
    }
    let other = Repo::open(&local_path).expect("other repo");
    assert_eq!(
        other.ignored_paths(10).expect("other ignore list").paths,
        ["local-only.log"]
    );
    assert_eq!(
        cli::run(&local_path, &["status", "--porcelain=v1"])
            .expect("other Git status")
            .trim(),
        "?? current-only.log",
    );

    let opened = Repo::open(&path).expect("reopen");
    assert!(
        opened
            .status(MissingObjects::Fail)
            .expect("status after save")
            .is_clean()
    );
    assert_eq!(
        cli::run(&path, &["status", "--porcelain=v1"]).expect("Git status"),
        ""
    );
}

/// `core.excludesFile` set to nothing turns the global file off; it does not mean the default one.
#[test]
fn an_empty_excludes_file_ignores_nothing() {
    isolate_git!(an_empty_excludes_file_ignores_nothing);
    let home = std::path::PathBuf::from(std::env::var_os("HOME").expect("isolated HOME"));
    let xdg = std::env::var_os("XDG_CONFIG_HOME").map_or_else(|| home.join(".config"), Into::into);
    fs::create_dir_all(xdg.join("git")).expect("folder");
    fs::write(xdg.join("git/ignore"), "*.log\n").expect("default rules");
    let path = home.join("fixture");
    fs::create_dir(&path).expect("fixture");
    cli::run(&path, &["init", "-q", "-b", "main"]).expect("new repo");
    fs::write(path.join("n.log"), "fixture\n").expect("file");
    for (value, shown) in [(None, 0), (Some(""), 1)] {
        if let Some(value) = value {
            cli::run(&path, &["config", "--global", "core.excludesFile", value]).expect("config");
        }
        let git = cli::run(&path, &["status", "--porcelain=v1"]).expect("Git status");
        assert_eq!(git.lines().count(), shown, "{git}");
        let repo = Repo::open(&path).expect("repo");
        let status = repo.status(MissingObjects::Fail).expect("status");
        assert_eq!(status.unstaged.len(), shown, "{value:?}");
    }
    let rule = IgnoreRule::File("n.log".to_owned());
    let repo = Repo::open(&path).expect("repo");
    let error = repo.add_ignore_rule(&rule, IgnoreTarget::Global);
    let error = error.expect_err("there is no global file").to_string();
    assert!(error.contains("core.excludesFile"), "{error}");
}

/// A submodule with nothing new but what git's own excludes file ignores is not changed, and a
/// file git would list inside it still is.
#[test]
fn a_submodule_follows_the_alternate_global_config() {
    isolate_git!(a_submodule_follows_the_alternate_global_config);
    let home = std::path::PathBuf::from(std::env::var_os("HOME").expect("isolated HOME"));
    let rules = home.join("effective.ignore");
    fs::write(&rules, "*.log\n").expect("rules");
    let git = |dir: &Path, args: &[&str]| cli::run(dir, args).expect("git");
    let excludes = rules.to_str().expect("UTF-8");
    git(
        &home,
        &["config", "--global", "core.excludesFile", excludes],
    );
    git(
        &home,
        &["config", "--global", "protocol.file.allow", "always"],
    );
    git(&home, &["config", "--global", "user.name", "Test"]);
    git(
        &home,
        &["config", "--global", "user.email", "test@example.com"],
    );
    for name in ["inner", "outer"] {
        git(&home, &["init", "-q", "-b", "main", name]);
        git(
            &home.join(name),
            &["commit", "-q", "--allow-empty", "-m", "start"],
        );
    }
    let outer = home.join("outer");
    git(&outer, &["submodule", "--quiet", "add", "../inner", "sub"]);
    git(&outer, &["commit", "-q", "-m", "sub"]);

    for (file, changed) in [("only.log", false), ("new.txt", true)] {
        fs::write(outer.join("sub").join(file), "fixture\n").expect("file");
        let listed = git(&outer, &["status", "--porcelain=v1"]);
        assert_eq!(listed.contains("sub"), changed, "git: {listed}");
        let repo = Repo::open(&outer).expect("repo");
        let status = repo.status(MissingObjects::Fail).expect("status");
        assert_eq!(!status.is_clean(), changed, "{file}");
        assert_eq!(repo.submodule_dirty("sub").expect("dirty"), changed);
    }
}

/// Cleanup never offers a linked folder that holds an ignored file, whoever ignores it.
#[test]
fn a_stale_worktree_with_an_ignored_file_is_protected() {
    isolate_git!(a_stale_worktree_with_an_ignored_file_is_protected);
    let home = std::path::PathBuf::from(std::env::var_os("HOME").expect("isolated HOME"));
    let rules = home.join("effective.ignore");
    fs::write(&rules, "*.log\n").expect("rules");
    let git = |dir: &Path, args: &[&str]| cli::run(dir, args).expect("git");
    let excludes = rules.to_str().expect("UTF-8");
    git(
        &home,
        &["config", "--global", "core.excludesFile", excludes],
    );
    git(&home, &["config", "--global", "user.name", "Test"]);
    git(
        &home,
        &["config", "--global", "user.email", "test@example.com"],
    );
    git(&home, &["init", "-q", "-b", "main", "main"]);
    let main = home.join("main");
    git(&main, &["commit", "-q", "--allow-empty", "-m", "start"]);
    git(&main, &["worktree", "add", "-q", "-b", "old", "../old"]);
    fs::write(home.join("old/only.log"), "fixture\n").expect("file");
    let later = i64::from(u32::MAX);
    let found = Repo::open(&main)
        .expect("repo")
        .stale_candidates(1, later)
        .expect("candidates");
    let folder = found.iter().find(|c| c.path.is_some()).expect("the folder");
    assert!(folder.protected.is_some(), "{folder:?}");
}
