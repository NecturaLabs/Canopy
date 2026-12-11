//! Alternate spelling of the trusted parent of a real linked worktree.

mod support;

use canopy_core::{Repo, cli};
use std::fs;
use std::path::Path;
use support::isolate_git;

fn git(dir: &Path, args: &[&str]) {
    let outcome = cli::run(dir, args);
    assert!(outcome.is_ok(), "git {args:?}: {outcome:?}");
}

#[test]
fn linked_worktree_trust_follows_the_volume_for_an_alternate_parent_spelling() {
    isolate_git!(linked_worktree_trust_follows_the_volume_for_an_alternate_parent_spelling);
    let fixture = tempfile::tempdir().expect("fixture");
    let trusted = fixture.path().join("Project");
    let alternate = fixture.path().join("pROJECT");
    let main = trusted.join("main");
    let linked = trusted.join("linked");
    fs::create_dir_all(&main).expect("main repository path");
    git(&main, &["init", "-q", "-b", "main"]);
    git(&main, &["config", "user.name", "Canopy test"]);
    git(&main, &["config", "user.email", "fixture@example.invalid"]);
    git(&main, &["commit", "-qm", "initial", "--allow-empty"]);
    git(
        &main,
        &[
            "worktree",
            "add",
            "-q",
            "-b",
            "linked",
            &linked.to_string_lossy(),
        ],
    );
    let repo = Repo::open(&linked).expect("linked worktree");
    let folds_case = alternate.is_dir();
    if !folds_case {
        fs::create_dir(&alternate).expect("separate directory with the other spelling");
    }
    assert!(repo.is_in_trusted_folder(std::slice::from_ref(&trusted)));
    assert_eq!(
        repo.is_in_trusted_folder(std::slice::from_ref(&alternate)),
        folds_case,
        "the trusted spelling must follow the volume's directory identity"
    );
    assert!(
        !repo.is_in_trusted_folder(std::slice::from_ref(&linked)),
        "the linked folder alone does not cover its shared and private Git folders"
    );
    eprintln!("linked-worktree trust fixture: case-insensitive = {folds_case}");
}
