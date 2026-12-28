// The swap of an app bundle. It is plain file work, so these run on every platform.
use super::super::names;
use super::super::tests::{Item, archive, file, read, serve, tree, write};
use super::*;
use canopy_hosting::updates;

const TOP: &str = "canopy-build-413-aarch64-apple-darwin";

fn plist(id: &str) -> String {
    format!(
        "<plist version=\"1.0\">\n<dict>\n  <key>CFBundleIdentifier</key>\n  <string>{id}</string>\n  <key>CFBundleName</key>\n  <string>Canopy</string>\n</dict>\n</plist>\n"
    )
}

/// A bundle whose files all say `version`.
fn bundle(at: &Path, id: &str, version: &str) {
    write(&at.join("Contents/Info.plist"), &plist(id));
    write(&at.join("Contents/MacOS/canopy"), version);
    write(&at.join("Contents/Resources").join(version), version);
}

/// `~/Applications` with an installed Canopy, somebody else's app and another Canopy.
fn applications() -> (tempfile::TempDir, PathBuf) {
    let tmp = tempfile::tempdir().expect("tmp");
    let apps = tmp.path().join("Applications");
    let app = apps.join("Canopy.app");
    bundle(&app, APP_ID, "old");
    bundle(&apps.join("Canopy Beta.app"), APP_ID, "beta");
    write(&apps.join("Other.app/Contents/Info.plist"), "theirs");
    (tmp, app)
}

fn plan(base: &str, archive: &[u8]) -> Plan {
    let name = format!("{TOP}.tar.gz");
    Plan {
        build: 413,
        archive_url: format!("{base}/{name}"),
        archive_name: name,
        sha256: updates::sha256_hex(archive),
        release_url: base.to_owned(),
        installer_sha256: None,
    }
}

fn release(plist: &'static str) -> Vec<u8> {
    archive(&[
        file("canopy-build-413-aarch64-apple-darwin/README.md", "readme"),
        file(
            "canopy-build-413-aarch64-apple-darwin/Canopy.app/Contents/Info.plist",
            plist,
        ),
        Item {
            mode: 0o755,
            ..file(
                "canopy-build-413-aarch64-apple-darwin/Canopy.app/Contents/MacOS/canopy",
                "new",
            )
        },
        file(
            "canopy-build-413-aarch64-apple-darwin/Canopy.app/Contents/Resources/new",
            "new",
        ),
    ])
}

const OURS: &str = "<key>CFBundleIdentifier</key>\n<string>io.necturalabs.Canopy</string>\n";

fn update(app: &Path, archive: &[u8]) -> Result<Installed, String> {
    let base = serve(vec![(format!("/{TOP}.tar.gz"), archive.to_vec())], 1);
    install(app, &plan(&base, archive), &mut |_| {})
}

#[test]
fn only_a_bundle_where_the_installer_puts_one_is_its_own() {
    let (tmp, app) = applications();
    let app = fs::canonicalize(app).expect("app");
    let exe = app.join("Contents/MacOS/canopy");
    let elsewhere = tmp.path().join("nothing/Canopy.app/Contents/MacOS/canopy");
    assert_eq!(
        bundle_at(&exe, &[elsewhere.clone(), exe.clone()]),
        Some(app.clone())
    );
    assert_eq!(bundle_at(&exe, &[elsewhere]), None, "a moved bundle");
    assert_eq!(bundle_at(&exe, &[]), None);
    #[cfg(unix)]
    {
        let link = tmp.path().join("canopy");
        std::os::unix::fs::symlink(&exe, &link).expect("link");
        assert_eq!(
            bundle_at(&exe, &[link]),
            Some(app.clone()),
            "the command link of an install elsewhere"
        );
    }
    let nested = app.join("Contents/Resources/old");
    assert_eq!(bundle_at(&nested, std::slice::from_ref(&nested)), None);
    write(
        &app.join("Contents/Info.plist"),
        &plist("org.example.Other"),
    );
    assert_eq!(
        bundle_at(&exe, std::slice::from_ref(&exe)),
        None,
        "another app's identifier"
    );
}

#[test]
fn an_update_swaps_the_whole_bundle_and_nothing_beside_it() {
    let (_tmp, app) = applications();
    let done = update(&app, &release(OURS)).expect("update");
    assert_eq!(done.exe, Some(app.join("Contents/MacOS/canopy")));
    assert_eq!(done.notes, Vec::<String>::new());
    assert_eq!(
        tree(&app),
        [
            ("Contents/Info.plist", OURS),
            ("Contents/MacOS/canopy", "new"),
            ("Contents/Resources/new", "new"),
        ]
        .map(|(path, text)| (path.to_owned(), text.to_owned()))
    );
    let apps = app.parent().expect("parent");
    assert_eq!(
        names(apps),
        ["Canopy Beta.app", "Canopy.app", "Other.app"]
            .map(String::from)
            .into()
    );
    assert_eq!(
        read(&apps.join("Canopy Beta.app/Contents/MacOS/canopy")),
        "beta"
    );
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let meta = fs::metadata(app.join("Contents/MacOS/canopy")).expect("program");
        assert_eq!(meta.permissions().mode() & 0o777, 0o755);
    }
}

#[test]
fn an_archive_that_is_not_canopys_app_changes_nothing() {
    let (_tmp, app) = applications();
    let apps = app.parent().expect("parent");
    let before = tree(apps);
    let other = release("<key>CFBundleIdentifier</key>\n<string>org.example.Other</string>\n");
    let err = update(&app, &other).expect_err("another app");
    assert!(err.contains("wrong bundle id"), "{err}");
    let empty = archive(&[file(
        "canopy-build-413-aarch64-apple-darwin/README.md",
        "readme",
    )]);
    let err = update(&app, &empty).expect_err("no app");
    assert!(err.contains("no Canopy.app"), "{err}");
    let bytes = release(OURS);
    let base = serve(vec![(format!("/{TOP}.tar.gz"), bytes)], 1);
    let err = install(&app, &plan(&base, b"other"), &mut |_| {}).expect_err("checksum");
    assert!(err.contains("nothing was installed"), "{err}");
    assert_eq!(tree(apps), before);
}

#[test]
fn an_update_waits_for_the_installer() {
    let (_tmp, app) = applications();
    let lock = app.with_file_name(".Canopy-install.lock");
    fs::create_dir(&lock).expect("the installer's lock");
    let err = install(&app, &plan("http://127.0.0.1:1", b""), &mut |_| {}).expect_err("locked");
    assert!(err.contains("another Canopy install or update"), "{err}");
    assert!(lock.is_dir());
}

#[test]
fn a_swap_that_fails_keeps_the_previous_bundle() {
    for failing in [1, 2] {
        let (tmp, app) = applications();
        let new = tmp.path().join("new.app");
        bundle(&new, APP_ID, "new");
        let before = tree(&app);
        let mut moves = 0;
        let err = swap(&app, &new, &tmp.path().join("previous.app"), &mut |a, b| {
            moves += 1;
            if moves == failing {
                return Err(io::Error::other("disk on fire"));
            }
            fs::rename(a, b)
        })
        .expect_err("failed");
        assert!(
            err.contains("nothing was changed") || err.contains("the previous version was kept"),
            "{err}"
        );
        assert_eq!(tree(&app), before, "move {failing}");
    }
}

/// The folder of an update of `app`, killed after `moves` of its two renames.
fn killed(app: &Path, moves: usize) -> PathBuf {
    let work = app.with_file_name(".Canopy-update.1-1-1");
    write(&work.join(BUNDLE_RECORD), "Canopy.app");
    let new = work.join("x").join(TOP).join("Canopy.app");
    bundle(&new, APP_ID, "new");
    if moves > 0 {
        fs::rename(app, work.join(PREVIOUS)).expect("aside");
    }
    if moves > 1 {
        fs::rename(&new, app).expect("in");
    }
    work
}

#[test]
fn a_sweep_after_a_kill_at_any_moment_leaves_one_whole_bundle() {
    for (moves, version, put_back) in [
        (0, "old", PutBack::Nothing),
        (1, "old", PutBack::Program),
        (2, "new", PutBack::Nothing),
    ] {
        let (_tmp, app) = applications();
        let work = killed(&app, moves);
        assert_eq!(sweep(&app).expect("sweep"), put_back, "after {moves} moves");
        assert_eq!(read(&program_of(&app)), version, "after {moves} moves");
        assert_eq!(read(&app.join("Contents/Resources").join(version)), version);
        assert!(!work.exists(), "after {moves} moves");
    }
}

#[test]
fn a_sweep_leaves_what_is_not_this_bundles() {
    let (_tmp, app) = applications();
    let beta = app.with_file_name(".Canopy-update.2-2-2");
    write(&beta.join(BUNDLE_RECORD), "Canopy Beta.app");
    write(&beta.join(PREVIOUS).join("x"), "the beta's");
    let unknown = app.with_file_name(".Canopy-update.3-3-3");
    write(&unknown.join("something"), "whose?");
    let begun = app.with_file_name(".Canopy-update.4-4-4");
    fs::create_dir(&begun).expect("begun");
    sweep(&app).expect("sweep");
    assert_eq!(read(&beta.join(PREVIOUS).join("x")), "the beta's");
    assert_eq!(read(&unknown.join("something")), "whose?");
    assert!(!begun.exists(), "an empty one is nobody's loss");
}
