//! Changing a remote's URL, against temporary repositories and compared with the git CLI.

#![expect(
    clippy::expect_used,
    reason = "helpers outside #[test] functions may panic too: that is a failed test"
)]

mod support;

use std::path::Path;
use std::process::Command;

use support::isolate_git;

use canopy_core::Repo;
use canopy_core::ops::url_has_credentials;

#[expect(
    clippy::disallowed_methods,
    reason = "tests drive git directly to build and check repositories"
)]
fn git(dir: &Path, args: &[&str]) -> String {
    let out = Command::new("git")
        .args(args)
        .current_dir(dir)
        .output()
        .expect("git runs");
    assert!(
        out.status.success(),
        "git {args:?}: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    String::from_utf8_lossy(&out.stdout).trim().to_owned()
}

fn repository() -> (tempfile::TempDir, Repo) {
    let dir = tempfile::tempdir().expect("tempdir");
    git(dir.path(), &["init", "-q", "-b", "main"]);
    git(
        dir.path(),
        &["remote", "add", "origin", "https://github.com/o/r.git"],
    );
    let repo = Repo::open(dir.path()).expect("open");
    (dir, repo)
}

#[test]
fn a_remote_url_changes_as_git_remote_set_url_changes_it() {
    isolate_git!(a_remote_url_changes_as_git_remote_set_url_changes_it);
    let (dir, repo) = repository();
    repo.set_remote_url("origin", "  git@github.com:o/r.git ")
        .expect("set-url");
    assert_eq!(
        git(dir.path(), &["remote", "get-url", "origin"]),
        "git@github.com:o/r.git"
    );
    // The push URL follows when none of its own is set, as with the CLI.
    assert_eq!(
        git(dir.path(), &["remote", "get-url", "--push", "origin"]),
        "git@github.com:o/r.git"
    );
    // A URL that looks like an option is refused, and nothing changes.
    repo.set_remote_url("origin", "-oops").expect_err("refused");
    assert_eq!(
        git(dir.path(), &["remote", "get-url", "origin"]),
        "git@github.com:o/r.git"
    );
}

#[test]
fn a_missing_remote_reports_gits_own_message() {
    isolate_git!(a_missing_remote_reports_gits_own_message);
    let (_dir, repo) = repository();
    let err = repo
        .set_remote_url("upstream", "https://github.com/o/r.git")
        .expect_err("no such remote");
    assert!(err.to_string().contains("upstream"), "{err}");
}

#[test]
fn credentials_never_reach_the_configuration() {
    isolate_git!(credentials_never_reach_the_configuration);
    let (dir, repo) = repository();
    for url in [
        "https://ghp_secret@github.com/o/r.git",
        "https://user:pass@gitlab.example.com/g/r.git",
        "ssh://git:secret@host/r.git",
    ] {
        let err = repo
            .set_remote_url("origin", url)
            .expect_err("credentials refused");
        assert!(err.to_string().contains("user name and password"), "{err}");
        assert!(!err.to_string().contains("secret"), "{err}");
    }
    assert_eq!(
        git(dir.path(), &["remote", "get-url", "origin"]),
        "https://github.com/o/r.git",
        "nothing was written"
    );
    assert!(
        repo.set_remote_url("-x", "https://github.com/o/r.git")
            .is_err()
    );
    assert!(repo.set_remote_url("origin", "   ").is_err());
}

#[test]
fn a_new_remote_takes_neither_credentials_nor_options() {
    isolate_git!(a_new_remote_takes_neither_credentials_nor_options);
    let (dir, repo) = repository();
    let err = repo
        .add_remote("mine", "https://user:secret@github.com/o/r.git")
        .expect_err("credentials refused");
    assert!(err.to_string().contains("user name and password"), "{err}");
    assert!(!err.to_string().contains("secret"), "{err}");
    for (name, url) in [
        ("-t", "https://github.com/o/r.git"),
        ("mine", "--mirror=push"),
        ("", "https://github.com/o/r.git"),
        ("mine", "  "),
    ] {
        repo.add_remote(name, url)
            .expect_err(&format!("{name:?} {url:?} refused"));
    }
    assert_eq!(git(dir.path(), &["remote"]), "origin", "nothing was added");
    repo.add_remote("mine", " https://github.com/me/r.git ")
        .expect("add");
    assert_eq!(
        git(dir.path(), &["remote", "get-url", "mine"]),
        "https://github.com/me/r.git"
    );
    repo.remove_remote("mine").expect("remove");
    assert_eq!(git(dir.path(), &["remote"]), "origin");
}

#[test]
fn a_clone_url_with_credentials_is_refused_before_git_runs() {
    isolate_git!(a_clone_url_with_credentials_is_refused_before_git_runs);
    let dir = tempfile::tempdir().expect("tempdir");
    let dest = dir.path().join("r");
    let err = canopy_core::ops::clone(
        "https://user:secret@127.0.0.1:9/o/r.git",
        &dest,
        false,
        |_| {},
    )
    .expect_err("credentials refused");
    assert!(err.to_string().contains("user name and password"), "{err}");
    assert!(!err.to_string().contains("secret"), "{err}");
    assert!(!dest.exists());
}

#[test]
fn credentials_are_recognised_in_urls() {
    isolate_git!(credentials_are_recognised_in_urls);
    assert!(url_has_credentials("https://token@github.com/o/r"));
    assert!(url_has_credentials("HTTP://u:p@host/r"));
    assert!(url_has_credentials("ssh://git:pw@host/r"));
    assert!(!url_has_credentials("ssh://git@host/r"));
    assert!(!url_has_credentials("git@github.com:o/r.git"));
    assert!(!url_has_credentials("https://github.com/o/r@v2"));
    assert!(!url_has_credentials("/srv/git/r.git"));
}

/// Git and libcurl skip extra slashes after `://`, and git takes everything before the first `@`
/// ahead of the first slash as the user name and password.
#[test]
fn credentials_are_recognised_in_every_spelling_git_accepts() {
    isolate_git!(credentials_are_recognised_in_every_spelling_git_accepts);
    for url in [
        "https:///user:secret@github.com/o/r.git",
        "https:////token@github.com/o/r",
        "HTTPS://u%3Asecret@host/r",
        "https://user:pa?ss@host/r",
        "https://user:pa#ss@host/r",
        " https://token@host/r",
        "ssh:///git:pw@host/r",
        "ftps://u:p@host/r",
        "http::https://token@host/r",
        "http::https:/user:pw@host/r",
        "https:/user:pw@host/r",
    ] {
        assert!(url_has_credentials(url), "{url}");
    }
    // The URL forms of the git-clone documentation, without credentials.
    for url in [
        "ssh://user@host.xz:22/path/to/repo.git/",
        "ssh://user@host.xz/~user/path/to/repo.git/",
        "git://host.xz:9418/path/to/repo.git/",
        "git://host.xz/~user/path/to/repo.git/",
        "https://host.xz:443/path/to/repo.git/",
        "http://host.xz/path/to/repo.git/",
        "ftp://host.xz/path/to/repo.git/",
        "user@host.xz:path/to/repo.git/",
        "host.xz:/path/to/repo.git/",
        "file:///path/to/repo.git/",
        "/path/to/repo.git/",
        "https://host.xz/path/a@b",
    ] {
        assert!(!url_has_credentials(url), "{url}");
    }
}

#[test]
fn remote_branches_are_listed_when_a_remote_has_an_unparsable_setting() {
    isolate_git!(remote_branches_are_listed_when_a_remote_has_an_unparsable_setting);
    let (dir, _) = repository();
    git(
        dir.path(),
        &[
            "-c",
            "user.name=T",
            "-c",
            "user.email=t@example.com",
            "commit",
            "-q",
            "--allow-empty",
            "-m",
            "one",
        ],
    );
    git(
        dir.path(),
        &["update-ref", "refs/remotes/origin/feature", "HEAD"],
    );
    git(dir.path(), &["config", "remote.origin.prune", "banana"]);
    let repo = Repo::open(dir.path()).expect("open");
    let snap = repo.snapshot(10).expect("snapshot");
    let listed: Vec<_> = snap
        .remote_branches
        .iter()
        .map(|b| (b.remote.as_str(), b.branch.as_str()))
        .collect();
    assert_eq!(listed, [("origin", "feature")]);
}

#[test]
fn snapshot_reads_the_configured_upstream_before_tracking_ref_remapping() {
    isolate_git!(snapshot_reads_the_configured_upstream_before_tracking_ref_remapping);
    let (dir, _) = repository();
    let p = dir.path();
    git(
        p,
        &[
            "-c",
            "user.name=Fixture",
            "-c",
            "user.email=fixture@example.invalid",
            "commit",
            "-q",
            "--allow-empty",
            "-m",
            "initial",
        ],
    );
    git(
        p,
        &[
            "remote",
            "add",
            "team/origin",
            "https://gitlab.com/demo/project",
        ],
    );
    git(
        p,
        &[
            "config",
            "remote.team/origin.fetch",
            "+refs/heads/feature/topic:refs/remotes/team/origin/cache",
        ],
    );
    git(p, &["update-ref", "refs/remotes/team/origin/cache", "HEAD"]);
    git(p, &["config", "branch.main.remote", "team/origin"]);
    git(
        p,
        &["config", "branch.main.merge", "refs/heads/feature/topic"],
    );
    git(p, &["branch", "normal"]);
    git(p, &["update-ref", "refs/remotes/origin/main", "HEAD"]);
    git(p, &["config", "branch.normal.remote", "origin"]);
    git(p, &["config", "branch.normal.merge", "refs/heads/main"]);
    git(p, &["branch", "local"]);
    git(p, &["config", "branch.local.remote", "."]);
    git(p, &["config", "branch.local.merge", "refs/heads/normal"]);
    git(p, &["branch", "gone"]);
    git(p, &["config", "branch.gone.remote", "origin"]);
    git(p, &["config", "branch.gone.merge", "refs/heads/missing"]);

    let snap = Repo::open(p).expect("open").snapshot(5).expect("snapshot");
    let main = snap
        .branches
        .iter()
        .find(|b| b.name == "main")
        .expect("main");
    assert_eq!(main.upstream.as_deref(), Some("team/origin/cache"));
    for name in ["main", "normal"] {
        let git_upstream = git(
            p,
            &[
                "for-each-ref",
                "--format=%(upstream:remotename) %(upstream:remoteref)",
                &format!("refs/heads/{name}"),
            ],
        );
        let upstream = snap.branch_upstreams.get(name).expect("hosted upstream");
        assert_eq!(
            format!("{} refs/heads/{}", upstream.remote, upstream.branch),
            git_upstream
        );
    }
    assert_eq!(snap.branch_upstreams["main"].remote, "team/origin");
    assert_eq!(snap.branch_upstreams["main"].branch, "feature/topic");
    assert!(!snap.branch_upstreams.contains_key("local"));
    assert!(!snap.branch_upstreams.contains_key("gone"));
}

fn fixture_commit(path: &Path, title: &str) {
    git(
        path,
        &[
            "-c",
            "user.name=Fixture",
            "-c",
            "user.email=fixture@example.invalid",
            "commit",
            "--allow-empty",
            "-qm",
            title,
        ],
    );
}

#[test]
fn publish_repository_refuses_a_changed_branch_or_new_remote_before_pushing() {
    isolate_git!(publish_repository_refuses_a_changed_branch_or_new_remote_before_pushing);
    let work = tempfile::tempdir().expect("work");
    let selected = tempfile::tempdir().expect("selected destination");
    let other = tempfile::tempdir().expect("other destination");
    git(work.path(), &["init", "-q", "-b", "main"]);
    fixture_commit(work.path(), "fixture");
    git(selected.path(), &["init", "-q", "--bare"]);
    git(other.path(), &["init", "-q", "--bare"]);
    let selected_url = selected.path().to_str().expect("selected path");
    let other_url = other.path().to_str().expect("other path");
    let repo = Repo::open(work.path()).expect("open before the state changes");

    git(work.path(), &["checkout", "-q", "--detach"]);
    let err = repo
        .publish_repository("main", "origin", selected_url, |_| {}, &|| true)
        .expect_err("detached HEAD must not add a remote");
    assert!(err.to_string().contains("Check out a branch"), "{err}");
    assert_eq!(git(work.path(), &["remote"]), "");

    git(work.path(), &["checkout", "-q", "main"]);
    git(work.path(), &["remote", "add", "origin", other_url]);
    let err = repo
        .publish_repository("main", "origin", selected_url, |_| {}, &|| true)
        .expect_err("existing remote must not receive the publish");
    assert!(err.to_string().contains("already has a remote"), "{err}");
    assert_eq!(
        git(work.path(), &["config", "--get", "remote.origin.url"]),
        other_url
    );
    assert_eq!(git(other.path(), &["for-each-ref"]), "");
    assert_eq!(git(selected.path(), &["for-each-ref"]), "");
}

#[test]
fn publish_repository_sets_the_named_upstream_and_preserves_a_failed_push_remote() {
    isolate_git!(publish_repository_sets_the_named_upstream_and_preserves_a_failed_push_remote);
    let destination = tempfile::tempdir().expect("destination");
    git(destination.path(), &["init", "-q", "--bare"]);
    let url = destination.path().to_str().expect("destination path");
    let work = tempfile::tempdir().expect("work");
    git(work.path(), &["init", "-q", "-b", "main"]);
    let repo = Repo::open(work.path()).expect("open");

    let err = repo
        .publish_repository("main", "chosen", url, |_| {}, &|| true)
        .expect_err("unborn branch is refused");
    assert!(err.to_string().contains("first commit"), "{err}");
    assert_eq!(git(work.path(), &["remote"]), "");

    fixture_commit(work.path(), "fixture");
    repo.publish_repository("main", "chosen", url, |_| {}, &|| true)
        .expect("publish to named destination");
    assert_eq!(
        git(work.path(), &["rev-parse", "HEAD"]),
        git(destination.path(), &["rev-parse", "refs/heads/main"])
    );
    assert_eq!(
        git(work.path(), &["rev-parse", "--abbrev-ref", "@{upstream}"]),
        "chosen/main"
    );

    let another = tempfile::tempdir().expect("another checkout");
    git(another.path(), &["init", "-q", "-b", "main"]);
    fixture_commit(another.path(), "unrelated");
    let err = Repo::open(another.path())
        .expect("open")
        .publish_repository("main", "chosen", url, |_| {}, &|| true)
        .expect_err("a non-fast-forward publish is refused");
    assert!(err.to_string().contains("Added remote chosen"), "{err}");
    assert_eq!(
        git(another.path(), &["config", "--get", "remote.chosen.url"]),
        url
    );
    assert_eq!(
        git(work.path(), &["rev-parse", "HEAD"]),
        git(destination.path(), &["rev-parse", "refs/heads/main"])
    );
}

#[test]
fn publish_repository_rechecks_trust_after_adding_the_remote() {
    isolate_git!(publish_repository_rechecks_trust_after_adding_the_remote);
    let work = tempfile::tempdir().expect("work");
    let destination = tempfile::tempdir().expect("destination");
    git(work.path(), &["init", "-q", "-b", "main"]);
    fixture_commit(work.path(), "fixture");
    git(destination.path(), &["init", "-q", "--bare"]);
    let url = destination.path().to_str().expect("destination path");
    let repo = Repo::open(work.path()).expect("open");
    let allowed = || git(work.path(), &["remote"]).is_empty();
    let err = repo
        .publish_repository("main", "origin", url, |_| {}, &allowed)
        .expect_err("withdrawn trust must prevent push");
    assert!(err.to_string().contains("nothing was pushed"), "{err}");
    assert_eq!(git(work.path(), &["remote"]), "origin");
    assert_eq!(git(destination.path(), &["for-each-ref"]), "");
}

#[test]
fn publish_repository_does_not_use_a_new_push_url() {
    isolate_git!(publish_repository_does_not_use_a_new_push_url);
    let work = tempfile::tempdir().expect("work");
    let selected = tempfile::tempdir().expect("selected destination");
    let other = tempfile::tempdir().expect("other destination");
    git(work.path(), &["init", "-q", "-b", "main"]);
    fixture_commit(work.path(), "fixture");
    git(selected.path(), &["init", "-q", "--bare"]);
    git(other.path(), &["init", "-q", "--bare"]);
    let url = selected.path().to_str().expect("destination path");
    let other_url = other.path().to_str().expect("other path");
    let allowed = || {
        if !git(work.path(), &["remote"]).is_empty() {
            git(work.path(), &["config", "remote.origin.pushurl", other_url]);
        }
        true
    };
    let err = Repo::open(work.path())
        .expect("open")
        .publish_repository("main", "origin", url, |_| {}, &allowed)
        .expect_err("a changed destination must not receive the publish");
    assert!(err.to_string().contains("changed before push"), "{err}");
    assert_eq!(git(selected.path(), &["for-each-ref"]), "");
    assert_eq!(git(other.path(), &["for-each-ref"]), "");
}
