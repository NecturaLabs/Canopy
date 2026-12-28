// The swap of a Windows install folder. All but the parts that need Windows itself run everywhere.
#[cfg(windows)]
use super::super::names;
use super::super::tests::{Zipped, folder, read, serve, tree, write, zip_archive, zipped};
use super::super::{installer_name, swap};
use super::*;
use canopy_hosting::updates;

const TOP: &str = "canopy-build-413-x86_64-pc-windows-msvc";
const SCRIPT: &str = "#!/bin/sh\n# canopy-installer (new)\n";

/// An installed build 412, with files of the user's (or a driver's) in the same folder.
fn installed() -> (tempfile::TempDir, PathBuf) {
    let tmp = tempfile::tempdir().expect("tmp");
    let root = tmp.path().join("Programs").join("Canopy");
    folder(
        &root,
        &[
            ("canopy.exe", "old program"),
            ("README.md", "old readme"),
            ("LICENSE", "old licence"),
            ("legal/old.md", "old"),
            ("VERSION", "412\r\n"),
            ("uninstall.ps1", "old script"),
            ("opengl32.dll", "a driver"),
            ("notes/mine.txt", "mine"),
        ],
    );
    write(
        &root.join(RECEIPT),
        &format!(
            "\u{feff}# Written by the Canopy installer: what it created outside {0}.\r\npath=1\r\nroot={0}\r\nshortcut=C:\\Start\\Canopy.lnk\r\nversion=412\r\n",
            root.display()
        ),
    );
    (tmp, root)
}

fn release() -> Vec<u8> {
    zip_archive(&[
        Zipped {
            attributes: 0x10,
            ..zipped("canopy-build-413-x86_64-pc-windows-msvc/", b"")
        },
        zipped(
            "canopy-build-413-x86_64-pc-windows-msvc/canopy.exe",
            b"new program",
        ),
        zipped(
            "canopy-build-413-x86_64-pc-windows-msvc/README.md",
            b"new readme",
        ),
        zipped(
            "canopy-build-413-x86_64-pc-windows-msvc/LICENSE",
            b"new licence",
        ),
        zipped(
            "canopy-build-413-x86_64-pc-windows-msvc/legal/new.md",
            b"new",
        ),
    ])
}

fn plan(base: &str, archive: &[u8]) -> Plan {
    let name = format!("{TOP}.zip");
    Plan {
        build: 413,
        archive_url: format!("{base}/{name}"),
        archive_name: name,
        sha256: updates::sha256_hex(archive),
        release_url: base.to_owned(),
        installer_sha256: Some(updates::sha256_hex(SCRIPT.as_bytes())),
    }
}

fn feed(archive: &[u8]) -> String {
    serve(
        vec![
            (format!("/{TOP}.zip"), archive.to_vec()),
            (format!("/{}", installer_name()), SCRIPT.as_bytes().to_vec()),
        ],
        2,
    )
}

fn update(root: &Path) -> Result<Installed, String> {
    let archive = release();
    install(root, &plan(&feed(&archive), &archive), &mut |_| {})
}

#[test]
fn an_update_replaces_the_installers_entries_and_nothing_else() {
    let (_tmp, root) = installed();
    let receipt = read(&root.join(RECEIPT));
    let done = update(&root).expect("update");
    assert_eq!(done.exe, Some(root.join("canopy.exe")));
    assert_eq!(done.notes, Vec::<String>::new());
    let expected: Vec<_> = [
        (".canopy-install", receipt.replace("=412", "=413").as_str()),
        ("LICENSE", "new licence"),
        ("README.md", "new readme"),
        ("VERSION", "413\r\n"),
        ("canopy.exe", "new program"),
        ("legal/new.md", "new"),
        ("notes/mine.txt", "mine"),
        ("opengl32.dll", "a driver"),
        ("uninstall.ps1", SCRIPT),
    ]
    .iter()
    .map(|(path, text)| ((*path).to_owned(), (*text).to_owned()))
    .collect();
    assert_eq!(tree(&root), expected);
}

#[test]
fn an_update_that_fails_before_its_swap_changes_nothing() {
    let (_tmp, root) = installed();
    let before = tree(&root);
    let archive = release();
    let err = install(&root, &plan(&feed(&archive), b"other"), &mut |_| {}).expect_err("checksum");
    assert!(err.contains("nothing was installed"), "{err}");
    let empty = zip_archive(&[zipped(
        "canopy-build-413-x86_64-pc-windows-msvc/README.md",
        b"readme",
    )]);
    let err = install(&root, &plan(&feed(&empty), &empty), &mut |_| {}).expect_err("no program");
    assert!(err.contains("no canopy.exe"), "{err}");
    assert_eq!(tree(&root), before);
}

#[test]
fn an_uninstaller_that_cannot_be_fetched_stays_the_old_one() {
    let (_tmp, root) = installed();
    let archive = release();
    let base = feed(&archive);
    let unsigned = Plan {
        installer_sha256: None,
        ..plan(&base, &archive)
    };
    let done = install(&root, &unsigned, &mut |_| {}).expect("update");
    assert_eq!(done.notes.len(), 1, "{:?}", done.notes);
    assert!(done.notes[0].contains("the previous one was kept"));
    assert_eq!(read(&root.join("uninstall.ps1")), "old script");
    assert_eq!(read(&root.join("canopy.exe")), "new program");
}

#[cfg(unix)]
#[test]
fn a_linked_entry_is_not_canopys_to_move() {
    let (tmp, root) = installed();
    let theirs = tmp.path().join("theirs");
    write(&theirs.join("x"), "theirs");
    fs::remove_dir_all(root.join("legal")).expect("legal");
    std::os::unix::fs::symlink(&theirs, root.join("legal")).expect("link");
    let err = update(&root).expect_err("a link");
    assert!(err.contains("is a link"), "{err}");
    assert_eq!(read(&root.join("canopy.exe")), "old program");
    assert_eq!(read(&theirs.join("x")), "theirs");
}

#[test]
fn only_the_folder_its_receipt_names_is_the_installers() {
    let (tmp, root) = installed();
    assert_eq!(folder_of(&root.join("canopy.exe")), Some(root.clone()));
    assert_eq!(folder_of(&root.join("Canopy.EXE")), Some(root.clone()));
    assert_eq!(folder_of(&root.join("other.exe")), None);
    let moved = tmp.path().join("moved");
    fs::create_dir(&moved).expect("moved");
    fs::copy(root.join(RECEIPT), moved.join(RECEIPT)).expect("receipt");
    assert_eq!(folder_of(&moved.join("canopy.exe")), None, "a copy of it");
    fs::remove_file(root.join(RECEIPT)).expect("receipt");
    assert_eq!(folder_of(&root.join("canopy.exe")), None, "a source build");
}

/// Swaps in a staged build 413 and stops as a kill would after `moves` renames. Returns how many
/// renames there were.
fn killed(root: &Path, moves: usize) -> usize {
    let new = root.join(".staging.9-9-9").join("new");
    folder(
        &new,
        &[
            ("canopy.exe", "new program"),
            ("README.md", "new readme"),
            ("extra", "only in the new version"),
            ("legal/new.md", "new"),
            ("VERSION", "413\r\n"),
        ],
    );
    let mut done = 0;
    let stopped = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        swap(
            root,
            &new,
            &root.join(".previous.canopy-9-9-9"),
            LAYOUT.entries,
            Some(LAYOUT.last),
            &mut |from, to| {
                assert!(done < moves, "killed");
                done += 1;
                fs::rename(from, to)
            },
        )
    }));
    assert_eq!(stopped.is_err(), done == moves && moves < 11);
    done
}

#[test]
fn a_sweep_after_a_kill_at_any_rename_leaves_one_whole_version() {
    // Six old entries aside and five new ones in.
    for moves in 0..=11 {
        let (_tmp, root) = installed();
        let before = tree(&root);
        assert_eq!(killed(&root, moves), moves);
        assert_eq!(
            root.join("canopy.exe").exists(),
            moves != 10,
            "it starts, but between the last two renames: {moves}"
        );
        let restored = sweep(&root).expect("sweep");
        if moves < 11 {
            assert_eq!(tree(&root), before, "after {moves} renames");
            let expected = match moves {
                10 => PutBack::Program,
                _ => PutBack::Files,
            };
            assert_eq!(restored, expected, "after {moves} renames");
        } else {
            assert_eq!(restored, PutBack::Nothing);
            assert_eq!(read(&root.join("canopy.exe")), "new program");
            assert_eq!(read(&root.join("extra")), "only in the new version");
            assert!(
                read(&root.join(RECEIPT)).contains("version=413\r\n"),
                "what the killed update had left to do"
            );
            assert!(!lingers(&root));
        }
    }
}

/// The old files of a finished update stay while the old program runs. A later update that is
/// killed before its own swap must not bring them back.
#[test]
fn the_files_of_a_finished_update_are_never_put_back() {
    let (_tmp, root) = installed();
    let before = tree(&root);
    write(&root.join(".previous.canopy-1-1-1/canopy.exe"), "ancient");
    write(&root.join(".staging.2-2-2/new/canopy.exe"), "newer");
    assert_eq!(sweep(&root).expect("sweep"), PutBack::Nothing);
    assert_eq!(tree(&root), before);
}

/// An installer that was killed halfway: its folders carry no record of Canopy's.
#[test]
fn a_killed_installer_is_undone_too() {
    let (_tmp, root) = installed();
    let before = tree(&root);
    let previous = root.join(".previous.abc.def");
    fs::create_dir(&previous).expect("previous");
    for name in ["README.md", "legal"] {
        fs::rename(root.join(name), previous.join(name)).expect("aside");
    }
    write(&root.join(".staging.abc.def/new/canopy.exe"), "new program");
    write(&root.join(".staging.abc.def/new/README.md"), "new readme");
    assert_eq!(sweep(&root).expect("sweep"), PutBack::Files);
    assert_eq!(tree(&root), before);
}

#[test]
fn a_receipt_changes_in_its_version_only() {
    assert_eq!(
        with_version("\u{feff}# x\r\npath=1\r\nversion=412\r\n", "413"),
        "\u{feff}# x\r\npath=1\r\nversion=413\r\n"
    );
    assert_eq!(
        with_version("version=412\nroot=/a\n", "9"),
        "version=9\nroot=/a\n"
    );
    assert_eq!(with_version("version=412", "413"), "version=413");
    assert_eq!(
        with_version("root=C:\\a", "413"),
        "root=C:\\a\r\nversion=413\r\n"
    );
}

/// The program that is being replaced still runs, as it does in every real update.
#[cfg(windows)]
#[expect(
    clippy::disallowed_methods,
    reason = "runs a copy of cmd.exe that waits for its input to end"
)]
#[test]
fn a_program_that_runs_is_replaced_and_cleared_away_later() {
    use std::process::{Command, Stdio};
    let (_tmp, root) = installed();
    let system = PathBuf::from(std::env::var_os("SystemRoot").expect("SystemRoot"));
    let exe = root.join("canopy.exe");
    fs::copy(system.join("System32").join("cmd.exe"), &exe).expect("a program");
    let mut running = Command::new(&exe)
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .spawn()
        .expect("start");
    let done = update(&root).expect("update");
    assert_eq!(done.notes, Vec::<String>::new());
    assert_eq!(read(&exe), "new program");
    assert!(
        running.try_wait().expect("state").is_none(),
        "the old program runs on"
    );
    assert!(lingers(&root), "its file cannot go yet");
    sweep(&root).expect("a sweep meanwhile");
    assert_eq!(read(&exe), "new program");

    drop(running.stdin.take());
    running.wait().expect("ended");
    for _ in 0..100 {
        sweep(&root).expect("sweep");
        if !lingers(&root) {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(100));
    }
    assert!(!lingers(&root), "{:?}", names(&root));
    assert_eq!(read(&exe), "new program");
}

/// A registry key of the test's own stands in for the one in Apps & features.
#[cfg(windows)]
#[expect(
    clippy::disallowed_methods,
    reason = "makes, reads and deletes a registry key of this test's own"
)]
#[test]
fn the_apps_entry_follows_only_its_own_copy() {
    use std::process::Command;
    let (_tmp, root) = installed();
    let key = format!(r"HKCU\Software\CanopyTest-{}", std::process::id());
    let reg = |args: &[&str]| {
        let out = Command::new("reg.exe").args(args).output().expect("reg");
        (
            out.status.success(),
            String::from_utf8_lossy(&out.stdout).into_owned(),
        )
    };
    let shown = || reg(&["query", &key]).1;
    let add = |name: &str, value: &str| {
        assert!(reg(&["add", &key, "/v", name, "/d", value, "/f"]).0);
    };
    add("DisplayVersion", "412");
    add("InstallLocation", r"C:\Elsewhere\Canopy");
    register(&key, &root, "413").expect("left alone");
    let other = shown();
    add("InstallLocation", root.to_str().expect("path"));
    let registered = register(&key, &root, "413");
    let ours = shown();
    reg(&["delete", &key, "/f"]);

    assert!(other.contains("412") && !other.contains("413"), "{other}");
    registered.expect("registered");
    assert!(ours.contains("413") && !ours.contains("412"), "{ours}");
    assert!(
        ours.contains("EstimatedSize") && ours.contains("REG_DWORD"),
        "{ours}"
    );
}
