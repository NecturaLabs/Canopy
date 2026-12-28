// Exercises self-update installation, verification, and rollback behavior.
use super::*;
use std::io::Read;

pub(super) fn write(path: &Path, text: &str) {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).expect("parent");
    }
    fs::write(path, text).expect("write");
}

pub(super) fn read(path: &Path) -> String {
    fs::read_to_string(path).unwrap_or_else(|e| panic!("{}: {e}", path.display()))
}

/// A swap in the plain order: every old entry aside, then every new one in.
fn swap_in(
    root: &Path,
    new: &Path,
    previous: &Path,
    owned: &[&str],
    mv: &mut dyn FnMut(&Path, &Path) -> io::Result<()>,
) -> Result<(), String> {
    swap(root, new, previous, owned, None, mv)
}

/// The sweep of a Linux install folder, on every platform.
fn sweep(root: &Path) -> Result<PutBack, String> {
    sweep_folder(root, &LINUX)
}

fn sweep_unlocked(root: &Path) -> Result<UpdateSweep, String> {
    super::sweep_unlocked(Os::Linux, root)
}

// ---------------------------------------------------------------------------------------------
// Archives

/// One entry for [`archive`]: a name written byte for byte (so unsafe ones can be made), a kind and
/// the content.
pub(super) struct Item {
    pub(super) name: &'static str,
    pub(super) kind: tar::EntryType,
    pub(super) body: &'static str,
    pub(super) mode: u32,
    pub(super) link: &'static str,
}

pub(super) fn file(name: &'static str, body: &'static str) -> Item {
    Item {
        name,
        kind: tar::EntryType::Regular,
        body,
        mode: 0o644,
        link: "",
    }
}

pub(super) fn archive(items: &[Item]) -> Vec<u8> {
    let mut builder = tar::Builder::new(Vec::new());
    for item in items {
        let mut header = tar::Header::new_gnu();
        let old = header.as_old_mut();
        old.name[..item.name.len()].copy_from_slice(item.name.as_bytes());
        old.linkname[..item.link.len()].copy_from_slice(item.link.as_bytes());
        header.set_entry_type(item.kind);
        header.set_size(item.body.len() as u64);
        header.set_mode(item.mode);
        header.set_cksum();
        builder
            .append(&header, item.body.as_bytes())
            .expect("append");
    }
    let tar = builder.into_inner().expect("tar");
    let mut gz = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::fast());
    gz.write_all(&tar).expect("gzip");
    gz.finish().expect("gzip")
}

fn unpack_bytes(bytes: &[u8], top: &str) -> (tempfile::TempDir, Result<(), String>) {
    let dir = tempfile::tempdir().expect("dir");
    let archive = dir.path().join("a.tar.gz");
    fs::write(&archive, bytes).expect("archive");
    let dest = dir.path().join("x");
    fs::create_dir(&dest).expect("dest");
    let result = unpack(&archive, &dest, top);
    (dir, result)
}

#[test]
fn unpacks_files_and_folders_under_the_top_folder() {
    let bytes = archive(&[
        Item {
            name: "top/",
            kind: tar::EntryType::Directory,
            body: "",
            mode: 0o755,
            link: "",
        },
        Item {
            mode: 0o755,
            ..file("top/canopy", "#!/bin/sh\n")
        },
        file("top/legal/privacy.md", "p"),
    ]);
    let (dir, result) = unpack_bytes(&bytes, "top");
    result.expect("unpack");
    let x = dir.path().join("x/top");
    assert_eq!(read(&x.join("canopy")), "#!/bin/sh\n");
    assert_eq!(read(&x.join("legal/privacy.md")), "p");
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mode = |p: &str| fs::metadata(x.join(p)).expect("meta").permissions().mode() & 0o777;
        assert_eq!(mode("canopy"), 0o755);
        assert_eq!(mode("legal/privacy.md"), 0o644);
    }
}

/// One entry for [`zip_archive`].
pub(super) struct Zipped {
    pub(super) name: &'static str,
    pub(super) body: &'static [u8],
    pub(super) deflated: bool,
    pub(super) attributes: u32,
}

pub(super) fn zipped(name: &'static str, body: &'static [u8]) -> Zipped {
    Zipped {
        name,
        body,
        deflated: true,
        attributes: 0,
    }
}

/// A zip as the release workflow's tools write one.
pub(super) fn zip_archive(items: &[Zipped]) -> Vec<u8> {
    let (mut out, mut central) = (Vec::new(), Vec::new());
    for item in items {
        let mut crc = flate2::Crc::new();
        crc.update(item.body);
        let packed = if item.deflated {
            let mut deflate =
                flate2::write::DeflateEncoder::new(Vec::new(), flate2::Compression::fast());
            deflate.write_all(item.body).expect("deflate");
            deflate.finish().expect("deflate")
        } else {
            item.body.to_vec()
        };
        let long = |n: usize| u32::try_from(n).expect("small").to_le_bytes();
        let short = |n: usize| u16::try_from(n).expect("small").to_le_bytes();
        let offset = out.len();
        // From the version needed to the length of the extra field, the two headers are the same.
        let mut common = vec![20, 0, 0, 0];
        common.extend(short(if item.deflated { 8 } else { 0 }));
        common.extend([0; 4]);
        common.extend(crc.sum().to_le_bytes());
        common.extend(long(packed.len()));
        common.extend(long(item.body.len()));
        common.extend(short(item.name.len()));
        common.extend([0, 0]);
        out.extend(b"PK\x03\x04");
        out.extend(&common);
        out.extend(item.name.as_bytes());
        out.extend(packed);
        central.extend(b"PK\x01\x02\x14\x03");
        central.extend(&common);
        central.extend([0; 6]);
        central.extend(item.attributes.to_le_bytes());
        central.extend(long(offset));
        central.extend(item.name.as_bytes());
    }
    let count = u16::try_from(items.len()).expect("small").to_le_bytes();
    let offset = u32::try_from(out.len()).expect("small").to_le_bytes();
    let size = u32::try_from(central.len()).expect("small").to_le_bytes();
    out.extend(central);
    out.extend(b"PK\x05\x06\0\0\0\0");
    out.extend(count);
    out.extend(count);
    out.extend(size);
    out.extend(offset);
    out.extend([0, 0]);
    out
}

fn unzip_bytes(bytes: &[u8], top: &str) -> (tempfile::TempDir, Result<(), String>) {
    let dir = tempfile::tempdir().expect("dir");
    let archive = dir.path().join("a.zip");
    fs::write(&archive, bytes).expect("archive");
    let dest = dir.path().join("x");
    fs::create_dir(&dest).expect("dest");
    let result = unpack(&archive, &dest, top);
    (dir, result)
}

#[test]
fn unpacks_a_zip_of_stored_and_deflated_files() {
    let bytes = zip_archive(&[
        Zipped {
            deflated: false,
            attributes: 0x10,
            ..zipped("top/", b"")
        },
        zipped("top/canopy.exe", &[b'x'; 16_000]),
        Zipped {
            deflated: false,
            ..zipped("top/legal/privacy.md", b"p")
        },
        zipped("top/empty", b""),
    ]);
    let (dir, result) = unzip_bytes(&bytes, "top");
    result.expect("unpack");
    let x = dir.path().join("x/top");
    assert_eq!(read(&x.join("canopy.exe")), "x".repeat(16_000));
    assert_eq!(read(&x.join("legal/privacy.md")), "p");
    assert_eq!(read(&x.join("empty")), "");
}

#[test]
fn unsafe_zips_are_refused() {
    const UNIX_LINK: u32 = 0o120_777 << 16;
    for (what, item) in [
        ("unsafe path", zipped("top/../../evil", b"x")),
        ("unsafe path", zipped("/top/evil", b"x")),
        ("unsafe path", zipped("top\\..\\evil", b"x")),
        ("unsafe path", zipped("C:/evil", b"x")),
        ("unsafe path", zipped("top/canopy.exe:stream", b"x")),
        ("outside top/", zipped("other/file", b"x")),
        ("a file where top/ should be", zipped("top", b"x")),
        (
            "link or special",
            Zipped {
                attributes: UNIX_LINK,
                ..zipped("top/link", b"/etc")
            },
        ),
        (
            "link or special",
            Zipped {
                attributes: 0x400,
                ..zipped("top/junction", b"C")
            },
        ),
    ] {
        let name = item.name;
        let (dir, result) = unzip_bytes(&zip_archive(&[item]), "top");
        let err = result.expect_err(name);
        assert!(err.contains(what), "{name}: {err}");
        assert!(!dir.path().join("evil").exists(), "{name}");
    }
    let twice = zip_archive(&[zipped("top/a", b"1"), zipped("top/a", b"2")]);
    let (_dir, result) = unzip_bytes(&twice, "top");
    assert!(result.expect_err("twice").contains("could not create"));
}

/// A zip whose content or headers say something that is not so.
#[test]
fn a_zip_that_lies_is_refused() {
    let good = zip_archive(&[zipped("top/canopy.exe", b"program")]);
    let central = good
        .windows(4)
        .position(|w| w == b"PK\x01\x02")
        .expect("central directory");
    let end = good.len() - 22;
    // (where, the byte there now, what it means)
    for (at, value, what) in [
        (central + 8, 1, "encrypted"),
        (central + 10, 12, "does not match the list"),
        (central + 16, 0xAA, "damaged in the archive"),
        (central + 24, 200, "shorter than the archive says"),
        (central + 46, b'x', "does not match the list"),
        (central, b'X', "list of files is damaged"),
        (end + 4, 1, "split over several files"),
        (end, b'X', "not a zip archive"),
    ] {
        let mut bad = good.clone();
        bad[at] = value;
        let (_dir, result) = unzip_bytes(&bad, "top");
        let err = result.expect_err(what);
        assert!(err.contains(what), "{what}: {err}");
    }
    let mut zip64 = good;
    zip64[end + 8..end + 12].fill(0xFF);
    let (_dir, result) = unzip_bytes(&zip64, "top");
    assert!(result.expect_err("zip64").contains("zip64"));
}

/// However a zip is damaged, unpacking it writes nothing outside its folder.
#[test]
fn no_damaged_zip_writes_outside_its_folder() {
    let good = zip_archive(&[
        zipped("top/canopy.exe", b"a program, more or less"),
        zipped("top/legal/privacy.md", b"privacy"),
        zipped("top/../../evil", b"x"),
    ]);
    for (round, bytes) in crate::mangled::mangled(&good, 2_000) {
        let (dir, _result) = unzip_bytes(&bytes, "top");
        let beside = names(dir.path());
        assert_eq!(
            beside,
            ["a.zip", "x"].map(String::from).into(),
            "round {round}"
        );
        assert!(
            names(&dir.path().join("x"))
                .iter()
                .all(|name| name == "top"),
            "round {round}"
        );
    }
}

/// Writes the checksum that belongs to every header of `tar`, as far as they can be followed.
fn fix_checksums(tar: &mut [u8]) {
    const BLOCK: usize = 512;
    let mut at = 0;
    while let Some(block) = tar.get_mut(at..at + BLOCK) {
        if block.iter().all(|&b| b == 0) {
            return;
        }
        let mut header = tar::Header::new_gnu();
        header.as_mut_bytes().copy_from_slice(block);
        header.set_cksum();
        block.copy_from_slice(header.as_bytes());
        let size = header.entry_size().unwrap_or(0);
        let size = usize::try_from(size).unwrap_or(usize::MAX);
        at = at
            .saturating_add(BLOCK)
            .saturating_add(size.div_ceil(BLOCK).saturating_mul(BLOCK));
        if at > tar.len() {
            return;
        }
    }
}

/// The path and kind of every entry of `tar` that can be read.
fn entries(tar: &[u8]) -> Vec<(Vec<u8>, u8)> {
    tar::Archive::new(tar)
        .entries()
        .expect("entries")
        .map_while(Result::ok)
        .map(|e| {
            (
                e.path_bytes().into_owned(),
                e.header().entry_type().as_byte(),
            )
        })
        .collect()
}

/// However an archive is damaged, unpacking it writes nothing outside its folder.
#[test]
fn no_damaged_archive_writes_outside_its_folder() {
    let good = archive(&[
        file("top/canopy", "#!/bin/sh\n"),
        file("top/legal/privacy.md", "p"),
    ]);
    let mut tar = Vec::new();
    flate2::read::GzDecoder::new(&*good)
        .read_to_end(&mut tar)
        .expect("tar");
    let untouched = entries(&tar);
    let mut misled = 0;
    for (round, mut bytes) in crate::mangled::mangled(&tar, 400) {
        // The headers are what decides where a file goes: damaged before compression, and with a
        // checksum that fits again, else every one of them is refused before its path is read.
        fix_checksums(&mut bytes);
        misled += usize::from(entries(&bytes).iter().any(|e| !untouched.contains(e)));
        let mut gz = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::fast());
        gz.write_all(&bytes).expect("gzip");
        let (dir, _result) = unpack_bytes(&gz.finish().expect("gzip"), "top");
        let mut names: Vec<_> = fs::read_dir(dir.path())
            .expect("the folder around it")
            .map(|entry| entry.expect("entry").file_name())
            .collect();
        names.sort();
        assert_eq!(names, ["a.tar.gz", "x"], "round {round}");
        for entry in fs::read_dir(dir.path().join("x")).expect("the destination") {
            assert_eq!(entry.expect("entry").file_name(), "top", "round {round}");
        }
    }
    assert!(
        misled > 50,
        "only {misled} rounds named another path or kind"
    );
}

#[test]
fn unsafe_archives_are_refused() {
    let cases: Vec<(&str, Vec<Item>)> = vec![
        ("parent folder", vec![file("top/../escape", "x")]),
        ("absolute path", vec![file("/etc/passwd", "x")]),
        ("outside the top folder", vec![file("other/canopy", "x")]),
        ("a file where the folder belongs", vec![file("top", "x")]),
        (
            "a symlink",
            vec![Item {
                name: "top/link",
                kind: tar::EntryType::Symlink,
                body: "",
                mode: 0o777,
                link: "/etc",
            }],
        ),
        (
            "a hard link",
            vec![Item {
                name: "top/link",
                kind: tar::EntryType::Link,
                body: "",
                mode: 0o644,
                link: "top/canopy",
            }],
        ),
        (
            "a device",
            vec![Item {
                name: "top/dev",
                kind: tar::EntryType::Char,
                body: "",
                mode: 0o644,
                link: "",
            }],
        ),
        ("a file twice", vec![file("top/a", "1"), file("top/a", "2")]),
        (
            "a folder under a file",
            vec![file("top/a", "1"), file("top/a/b", "2")],
        ),
    ];
    for (what, items) in cases {
        let (dir, result) = unpack_bytes(&archive(&items), "top");
        assert!(result.is_err(), "{what} was accepted");
        assert!(!dir.path().join("escape").exists(), "{what} escaped");
    }
    let (_dir, result) = unpack_bytes(b"not an archive", "top");
    assert!(result.is_err());
}

// ---------------------------------------------------------------------------------------------
// The release to install

#[test]
fn a_plan_accepts_canopys_own_release_and_nothing_else() {
    let key = updates::platform_key();
    let Some((target, ext)) = target_of(&key) else {
        return;
    };
    let sha = "a".repeat(64);
    let manifest = |url: &str, sha: &str| {
        UpdateManifest::parse(
            format!(
                r#"{{"version":"412","platforms":{{"{key}":{{"url":"{url}","sha256":"{sha}"}}}}}}"#
            )
            .as_bytes(),
        )
        .expect("manifest")
    };
    let base = "https://example.test/dl";
    let good = format!("{base}/canopy-build-412/canopy-build-412-{target}.{ext}");
    let plan = Plan::from_manifest(&manifest(&good, &sha), base).expect("plan");
    assert_eq!(plan.build, 412);
    assert_eq!(plan.archive_url, good);
    assert_eq!(plan.release_url, format!("{base}/canopy-build-412"));
    assert_eq!(plan.top(), format!("canopy-build-412-{target}"));

    for bad in [
        format!("https://evil.test/canopy-build-412/canopy-build-412-{target}.{ext}"),
        format!("{base}/canopy-build-413/canopy-build-412-{target}.{ext}"),
        format!("{base}/canopy-build-412/canopy-build-412-other.{ext}"),
        format!("{good}?x=1"),
        format!("http://example.test/dl/canopy-build-412/canopy-build-412-{target}.{ext}"),
    ] {
        assert!(
            Plan::from_manifest(&manifest(&bad, &sha), base).is_err(),
            "{bad}"
        );
    }
    for bad_sha in ["", "abc", &"A".repeat(64), &"g".repeat(64), &"a".repeat(65)] {
        assert!(
            Plan::from_manifest(&manifest(&good, bad_sha), base).is_err(),
            "{bad_sha:?}"
        );
    }
    let no_platform = UpdateManifest::parse(br#"{"version":"412"}"#).expect("manifest");
    Plan::from_manifest(&no_platform, base).unwrap_err();
    let semver = UpdateManifest::parse(br#"{"version":"0.2.1-beta.1"}"#).expect("manifest");
    Plan::from_manifest(&semver, base).unwrap_err();
}

#[test]
fn a_plan_takes_this_platforms_installer_checksum_from_the_manifest() {
    let key = updates::platform_key();
    let Some((target, ext)) = target_of(&key) else {
        return;
    };
    let base = "https://example.test/dl";
    let url = format!("{base}/canopy-build-412/canopy-build-412-{target}.{ext}");
    let manifest = |installers: &str| {
        UpdateManifest::parse(
            format!(
                r#"{{"version":"412","platforms":{{"{key}":{{"url":"{url}","sha256":"{}"}}}},"installers":{{{installers}}}}}"#,
                "a".repeat(64)
            )
            .as_bytes(),
        )
        .expect("manifest")
    };
    let (sh, ps1) = ("b".repeat(64), "c".repeat(64));
    let plan = Plan::from_manifest(
        &manifest(&format!(r#""install.sh":"{sh}","install.ps1":"{ps1}""#)),
        base,
    )
    .expect("plan");
    let mine = if cfg!(windows) { &ps1 } else { &sh };
    assert_eq!(plan.installer_sha256.as_ref(), Some(mine));
    let none = Plan::from_manifest(&manifest(""), base).expect("plan");
    assert_eq!(none.installer_sha256, None);
    let name = installer_name();
    for bad in ["", "abc", &"B".repeat(64)] {
        Plan::from_manifest(&manifest(&format!(r#""{name}":"{bad}""#)), base).expect_err(bad);
    }
}

/// A refused download address reaches the update screen and the log as plain, short text: the
/// feed cannot reorder or hide what the error says, or fill the screen with it.
#[test]
fn a_refused_download_address_is_shown_as_plain_short_text() {
    let key = updates::platform_key();
    let sha = "a".repeat(64);
    let url = format!("https://evil.test/\u{202E}{}\u{3164}", "a".repeat(5000));
    let manifest = UpdateManifest::parse(
        format!(
            r#"{{"version":"412","platforms":{{"{key}":{{"url":"{url}","sha256":"{sha}"}}}}}}"#
        )
        .as_bytes(),
    )
    .expect("manifest");
    let Err(error) = Plan::from_manifest(&manifest, "https://example.test/dl") else {
        panic!("a foreign address was accepted");
    };
    assert!(
        !error.contains('\u{202E}') && !error.contains('\u{3164}'),
        "{error:?}"
    );
    assert!(
        error.chars().count() <= 400,
        "{} chars",
        error.chars().count()
    );
}

// ---------------------------------------------------------------------------------------------
// Desktop entry

/// Stand-in bytes for a scalable icon an earlier build shipped, and their SHA-256: the repository
/// holds no SVG, so tests pass this digest where the real list would be.
const STAND_IN_ICON: &str = "stand-in for a scalable icon an earlier build shipped";
const STAND_IN_DIGEST: &str = "e4d176fcca8c1d656791f69e0cc8f495d325a01643e1d683ba214b3de049659d";

#[test]
fn the_stand_in_digest_matches_its_bytes() {
    assert_eq!(
        updates::sha256_hex(STAND_IN_ICON.as_bytes()),
        STAND_IN_DIGEST
    );
}

const DESKTOP: &str = "[Desktop Entry]\nName=Canopy\nExec=canopy %F\nIcon=io.necturalabs.Canopy\n\n[Desktop Action new-window]\nName=New Window\nExec=canopy --new-window\n";

#[test]
fn the_desktop_entry_points_at_the_install_and_carries_the_marker() {
    let root = Path::new("/home/u/.local/opt/canopy");
    let entry = desktop_entry(DESKTOP, root).expect("entry");
    assert_eq!(
        entry,
        // As the installer's awk writes it: the marker goes just before the next group's header.
        "[Desktop Entry]\nName=Canopy\nExec=\"/home/u/.local/opt/canopy/bin/canopy\" %F\nIcon=io.necturalabs.Canopy\n\nX-Canopy-Install-Dir=/home/u/.local/opt/canopy\n[Desktop Action new-window]\nName=New Window\nExec=canopy --new-window\n"
    );
    // Doing it again, to an entry that already has a marker, changes nothing.
    assert_eq!(desktop_entry(&entry, root).expect("again"), entry);
    // A marker at the end of the file is added after the last line of the main group.
    let only_main = desktop_entry("[Desktop Entry]\nName=Canopy\n", root).expect("only main");
    assert!(only_main.ends_with("X-Canopy-Install-Dir=/home/u/.local/opt/canopy\n"));
    assert_eq!(desktop_entry("Name=Canopy\n[Other]\nExec=x\n", root), None);
}

// ---------------------------------------------------------------------------------------------
// The swap

/// An install folder with a receipt, the lock-free hidden files and the given entries.
pub(super) fn folder(root: &Path, entries: &[(&str, &str)]) {
    fs::create_dir_all(root).expect("root");
    for (name, body) in entries {
        write(&root.join(name), body);
    }
}

pub(super) fn tree(dir: &Path) -> Vec<(String, String)> {
    fn walk(base: &Path, dir: &Path, out: &mut Vec<(String, String)>) {
        let mut entries: Vec<_> = fs::read_dir(dir)
            .expect("read")
            .filter_map(Result::ok)
            .collect();
        entries.sort_by_key(fs::DirEntry::file_name);
        for e in entries {
            let path = e.path();
            let rel = path
                .strip_prefix(base)
                .expect("rel")
                .components()
                .map(|c| c.as_os_str().to_string_lossy())
                .collect::<Vec<_>>()
                .join("/");
            if path.is_dir() {
                walk(base, &path, out);
            } else {
                out.push((rel, read(&path)));
            }
        }
    }
    let mut out = Vec::new();
    walk(dir, dir, &mut out);
    out
}

#[test]
fn a_swap_replaces_every_visible_entry_and_keeps_the_hidden_ones() {
    let tmp = tempfile::tempdir().expect("tmp");
    let root = tmp.path().join("root");
    folder(
        &root,
        &[
            ("bin/canopy", "old"),
            ("VERSION", "1\n"),
            ("old-only", "x"),
            (".canopy-install", "receipt"),
        ],
    );
    let new = tmp.path().join("new");
    folder(&new, &[("bin/canopy", "new"), ("VERSION", "2\n")]);
    let previous = root.join(".previous.t");
    swap_in(
        &root,
        &new,
        &previous,
        &["bin", "VERSION", "old-only"],
        &mut |a, b| fs::rename(a, b),
    )
    .expect("swap");
    let now: Vec<_> = tree(&root)
        .into_iter()
        .filter(|(path, _)| !path.starts_with(".previous"))
        .collect();
    assert_eq!(
        now,
        vec![
            (".canopy-install".to_owned(), "receipt".to_owned()),
            ("VERSION".to_owned(), "2\n".to_owned()),
            ("bin/canopy".to_owned(), "new".to_owned()),
        ]
    );
    assert!(
        previous.exists(),
        "the old files wait there until the caller removes them"
    );
    assert_eq!(read(&previous.join("bin/canopy")), "old");
    assert!(!previous.join(".canopy-install").exists());
}

#[test]
fn a_swap_leaves_entries_that_are_not_canopys_alone() {
    let tmp = tempfile::tempdir().expect("tmp");
    let root = tmp.path().join("root");
    folder(
        &root,
        &[
            ("bin/canopy", "old"),
            ("my-notes.txt", "mine"),
            ("my-dir/x", "mine"),
        ],
    );
    let new = tmp.path().join("new");
    folder(&new, &[("bin/canopy", "new")]);
    let previous = root.join(".previous.t");
    swap_in(&root, &new, &previous, &ENTRIES, &mut |a, b| {
        fs::rename(a, b)
    })
    .expect("swap");
    assert_eq!(read(&root.join("bin/canopy")), "new");
    assert_eq!(read(&root.join("my-notes.txt")), "mine");
    assert_eq!(read(&root.join("my-dir/x")), "mine");
    assert!(!previous.join("my-notes.txt").exists());
}

#[test]
fn a_swap_that_fails_while_moving_the_old_version_aside_puts_it_back() {
    let tmp = tempfile::tempdir().expect("tmp");
    let root = tmp.path().join("root");
    folder(
        &root,
        &[("a", "1"), ("b", "2"), ("c", "3"), (".canopy-install", "r")],
    );
    let before = tree(&root);
    let new = tmp.path().join("new");
    folder(&new, &[("a", "new"), ("z", "new")]);
    let mut moves = 0;
    let err = swap_in(
        &root,
        &new,
        &root.join(".previous.t"),
        &["a", "b", "c"],
        &mut |a, b| {
            moves += 1;
            if moves == 2 {
                return Err(io::Error::other("disk on fire"));
            }
            fs::rename(a, b)
        },
    )
    .expect_err("failed");
    assert!(err.contains("the previous version was kept"), "{err}");
    assert_eq!(tree(&root), before);
    assert!(!root.join(".previous.t").exists());
    assert_eq!(
        tree(&new),
        vec![
            ("a".to_owned(), "new".to_owned()),
            ("z".to_owned(), "new".to_owned())
        ]
    );
}

#[test]
fn a_swap_that_fails_while_moving_the_new_version_in_puts_the_old_back() {
    let tmp = tempfile::tempdir().expect("tmp");
    let root = tmp.path().join("root");
    folder(&root, &[("a", "1"), ("b", "2"), (".canopy-install", "r")]);
    let before = tree(&root);
    let new = tmp.path().join("new");
    folder(&new, &[("a", "new"), ("b", "new"), ("c", "new")]);
    let mut moves = 0;
    let err = swap_in(
        &root,
        &new,
        &root.join(".previous.t"),
        &["a", "b", "c"],
        &mut |a, b| {
            moves += 1;
            // Two moves aside, then the first new entry in, then a failure.
            if moves == 4 {
                return Err(io::Error::other("no space"));
            }
            fs::rename(a, b)
        },
    )
    .expect_err("failed");
    assert!(err.contains("the previous version was kept"), "{err}");
    assert_eq!(
        tree(&root),
        before,
        "the staged entry that got in was removed"
    );
}

#[test]
fn a_rollback_that_cannot_finish_says_where_the_old_files_are() {
    let tmp = tempfile::tempdir().expect("tmp");
    let root = tmp.path().join("root");
    folder(&root, &[("a", "1"), ("b", "2")]);
    let new = tmp.path().join("new");
    folder(&new, &[("a", "new")]);
    let previous = root.join(".previous.t");
    let mut moves = 0;
    let err = swap_in(&root, &new, &previous, &["a", "b"], &mut |a, b| {
        moves += 1;
        // Both go aside, the new one fails, and then another process creates `b` in the way.
        if moves == 3 {
            write(&root.join("b"), "squatter");
            return Err(io::Error::other("failed"));
        }
        fs::rename(a, b)
    })
    .expect_err("failed");
    assert!(err.contains(&previous.display().to_string()), "{err}");
    assert_eq!(read(&root.join("a")), "1", "what could be put back was");
    assert_eq!(read(&root.join("b")), "squatter", "nothing was overwritten");
    assert_eq!(
        read(&previous.join("b")),
        "2",
        "the rest is where the message says"
    );
}

/// The update's work folder (with whatever staging was left) is deleted when the update returns,
/// so the next start's sweep sees no staging after a rollback that failed. It must still not
/// take the old version's only copy for a finished swap's leftovers.
#[test]
fn a_rollback_that_could_not_finish_is_not_swept_away_at_the_next_start() {
    let tmp = tempfile::tempdir().expect("tmp");
    let root = tmp.path().join("root");
    folder(
        &root,
        &[("bin/canopy", "old binary"), ("share/old", "old share")],
    );
    let new = tmp.path().join("new");
    folder(
        &new,
        &[("bin/canopy", "new binary"), ("share/new", "new share")],
    );
    let previous = root.join(".previous.t");
    let mut moves = 0;
    let err = swap_in(&root, &new, &previous, &["bin", "share"], &mut |a, b| {
        moves += 1;
        // Both go aside, the new `bin` fails, and another process makes `share` in the way.
        if moves == 3 {
            write(&root.join("share/squatter"), "squatter");
            return Err(io::Error::other("failed"));
        }
        fs::rename(a, b)
    })
    .expect_err("failed");
    assert!(err.contains("not all of the previous version"), "{err}");
    let refusal = sweep(&root).expect_err("the start sweep refuses");
    assert!(refusal.contains("run the installer again"), "{refusal}");
    assert_eq!(read(&previous.join("share/old")), "old share");
    assert_eq!(read(&root.join("bin/canopy")), "old binary");
}

// ---------------------------------------------------------------------------------------------
// Sweeping, locking, the receipt

#[test]
fn a_sweep_removes_leftovers_of_an_interrupted_update() {
    let tmp = tempfile::tempdir().expect("tmp");
    let root = tmp.path().join("root");
    folder(
        &root,
        &[
            ("bin/canopy", "x"),
            (".staging.1/a", "x"),
            (".previous.2/b", "x"),
            (".keep", "k"),
        ],
    );
    sweep(&root).expect("sweep");
    assert_eq!(names(&root), [".keep", "bin"].map(String::from).into());
}

#[test]
fn a_sweep_refuses_to_delete_the_only_copy_of_the_old_version() {
    let tmp = tempfile::tempdir().expect("tmp");
    let root = tmp.path().join("root");
    folder(&root, &[(".previous.2/bin/canopy", "the only one")]);
    let err = sweep(&root).expect_err("refused");
    assert!(err.contains("run the installer again"), "{err}");
    assert_eq!(read(&root.join(".previous.2/bin/canopy")), "the only one");
}

#[test]
fn a_sweep_removes_the_receipts_staging_file() {
    let tmp = tempfile::tempdir().expect("tmp");
    let root = tmp.path().join("root");
    folder(
        &root,
        &[
            ("bin/canopy", "x"),
            (RECEIPT, "receipt"),
            (".canopy-install.new", "half"),
        ],
    );
    sweep(&root).expect("sweep");
    assert_eq!(
        names(&root),
        [RECEIPT, "bin"].map(String::from).into_iter().collect()
    );
    assert_eq!(read(&root.join(RECEIPT)), "receipt");
}

/// The folder an update killed while moving the old version aside leaves: some old entries are
/// still in the install, some are in `.previous`, and the whole new version waits in `.staging`.
#[test]
fn a_kill_while_moving_the_old_version_aside_is_put_back_by_the_next_sweep() {
    let tmp = tempfile::tempdir().expect("tmp");
    let root = tmp.path().join("root");
    folder(
        &root,
        &[
            ("share/old", "old share"),
            ("VERSION", "412"),
            (".previous.1-1-0/bin/canopy", "old binary"),
            (".staging.1-1-1/new/bin/canopy", "new binary"),
            (".staging.1-1-1/new/share/new", "new share"),
            (".staging.1-1-1/new/VERSION", "413"),
            ("mine.txt", "not Canopy's"),
        ],
    );
    sweep(&root).expect("sweep");
    assert_eq!(read(&root.join("bin/canopy")), "old binary");
    assert_eq!(read(&root.join("share/old")), "old share");
    assert_eq!(read(&root.join("VERSION")), "412");
    assert_eq!(read(&root.join("mine.txt")), "not Canopy's");
    assert!(!root.join("share/new").exists());
    assert_eq!(
        names(&root),
        ["VERSION", "bin", "mine.txt", "share"]
            .map(String::from)
            .into_iter()
            .collect()
    );
}

/// Killed while moving the new version in: `bin` is new, `share` and `VERSION` are still waiting
/// in `.staging` and the old ones are all in `.previous`. A sweep that took `bin/canopy` for proof
/// that the install is whole would delete the old `share` and leave a new binary without it.
#[test]
fn a_kill_while_moving_the_new_version_in_is_rolled_back_by_the_next_sweep() {
    let tmp = tempfile::tempdir().expect("tmp");
    let root = tmp.path().join("root");
    folder(
        &root,
        &[
            ("bin/canopy", "new binary"),
            (".previous.1-1-0/bin/canopy", "old binary"),
            (".previous.1-1-0/share/old", "old share"),
            (".previous.1-1-0/VERSION", "412"),
            (".staging.1-1-1/new/share/new", "new share"),
            (".staging.1-1-1/new/VERSION", "413"),
        ],
    );
    sweep(&root).expect("sweep");
    assert_eq!(read(&root.join("bin/canopy")), "old binary");
    assert_eq!(read(&root.join("share/old")), "old share");
    assert_eq!(read(&root.join("VERSION")), "412");
    assert!(!root.join("share/new").exists());
    assert_eq!(
        names(&root),
        ["VERSION", "bin", "share"]
            .map(String::from)
            .into_iter()
            .collect()
    );
}

/// Killed while moving the new version in, and the old version cannot be put back (here its
/// folder cannot be read): the sweep refuses and keeps both halves for the installer to repair,
/// instead of deleting the staged rest of the new version and the old one.
#[cfg(unix)]
#[test]
fn a_halfway_swap_that_cannot_be_put_back_keeps_both_versions() {
    use std::os::unix::fs::PermissionsExt;
    let tmp = tempfile::tempdir().expect("tmp");
    let root = tmp.path().join("root");
    folder(
        &root,
        &[
            ("bin/canopy", "new binary"),
            (".previous.1-1-0/bin/canopy", "old binary"),
            (".previous.1-1-0/share/old", "old share"),
            (".staging.1-1-1/new/share/new", "new share"),
        ],
    );
    let previous = root.join(".previous.1-1-0");
    fs::set_permissions(&previous, fs::Permissions::from_mode(0o000)).expect("lock");
    let swept = sweep(&root);
    fs::set_permissions(&previous, fs::Permissions::from_mode(0o755)).expect("unlock");
    let refusal = swept.expect_err("refused");
    assert!(refusal.contains("run the installer again"), "{refusal}");
    assert_eq!(
        read(&root.join(".staging.1-1-1/new/share/new")),
        "new share"
    );
    assert_eq!(read(&previous.join("share/old")), "old share");
    assert_eq!(read(&root.join("bin/canopy")), "new binary");
}

/// Killed after the swap finished, before the old files were deleted: the new version is whole
/// and only the old copy is cleared.
#[test]
fn a_kill_after_the_swap_keeps_the_new_version_and_clears_the_old_one() {
    let tmp = tempfile::tempdir().expect("tmp");
    let root = tmp.path().join("root");
    folder(
        &root,
        &[
            ("bin/canopy", "new binary"),
            ("share/new", "new share"),
            (".previous.1-1-0/bin/canopy", "old binary"),
            (".previous.1-1-0/share/old", "old share"),
            (".staging.1-1-1/new/.keep", "nothing waits here"),
        ],
    );
    sweep(&root).expect("sweep");
    assert_eq!(read(&root.join("bin/canopy")), "new binary");
    assert_eq!(read(&root.join("share/new")), "new share");
    assert_eq!(
        names(&root),
        ["bin", "share"].map(String::from).into_iter().collect()
    );
}

#[test]
fn a_sweep_at_start_leaves_an_install_somebody_else_holds_alone() {
    let tmp = tempfile::tempdir().expect("tmp");
    let root = tmp.path().join("root");
    folder(&root, &[("bin/canopy", "x"), (".staging.1-1-1/a", "x")]);
    let lock = Lock::take(&root).expect("another update holds the lock");
    sweep_unlocked(&root).expect("nothing to do");
    assert!(
        root.join(".staging.1-1-1/a").is_file(),
        "an update in progress is not touched"
    );
    drop(lock);
    sweep_unlocked(&root).expect("sweep");
    assert_eq!(
        names(&root),
        ["bin"].map(String::from).into_iter().collect()
    );
    assert!(!root.join(".lock").exists(), "the lock is released");
}

/// Runs a swap of the old `bin`, `share` and `VERSION` for a new version that also has `legal`,
/// and stops it as a kill would after `moves` moves (a panic that nothing undoes).
fn killed_swap(moves: usize) -> (tempfile::TempDir, PathBuf) {
    let tmp = tempfile::tempdir().expect("tmp");
    let root = tmp.path().join("root");
    folder(
        &root,
        &[
            ("bin/canopy", "old binary"),
            ("share/old", "old share"),
            ("VERSION", "412"),
            ("mine.txt", "not Canopy's"),
        ],
    );
    let new = root.join(".staging.1-1-1/new");
    folder(
        &new,
        &[
            ("bin/canopy", "new binary"),
            ("share/new", "new share"),
            ("VERSION", "413"),
            ("legal/new", "new legal"),
        ],
    );
    let mut done = 0;
    let swap = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        swap_in(
            &root,
            &new,
            &root.join(".previous.1-1-0"),
            &ENTRIES,
            &mut |a, b| {
                assert!(done < moves, "killed");
                done += 1;
                fs::rename(a, b)
            },
        )
    }));
    assert!(swap.is_err(), "the swap was stopped");
    (tmp, root)
}

/// Killed while moving the new version in, after `legal`, which the old version has none of: it
/// is the new version's, and goes with the rest of it.
#[test]
fn a_kill_in_the_second_phase_removes_every_entry_of_the_new_version_that_moved_in() {
    // Three old entries aside, then VERSION, bin and legal in; share still waits.
    let (_tmp, root) = killed_swap(6);
    assert_eq!(read(&root.join("legal/new")), "new legal", "moved in");
    assert_eq!(sweep(&root).expect("sweep"), PutBack::Program);
    assert_eq!(read(&root.join("bin/canopy")), "old binary");
    assert_eq!(read(&root.join("share/old")), "old share");
    assert_eq!(read(&root.join("VERSION")), "412");
    assert_eq!(read(&root.join("mine.txt")), "not Canopy's");
    assert_eq!(
        names(&root),
        ["VERSION", "bin", "mine.txt", "share"]
            .map(String::from)
            .into_iter()
            .collect(),
        "the new-only legal folder is gone with the staging and the old copy"
    );
}

/// Killed while moving the old version aside: nothing of the new one moved in, so an old entry
/// that has not moved yet is not the new version's and stays.
#[test]
fn a_kill_in_the_first_phase_leaves_the_old_entries_that_did_not_move_alone() {
    let (_tmp, root) = killed_swap(1);
    // VERSION alone was replaced: the program that runs was the old one all along.
    assert_eq!(sweep(&root).expect("sweep"), PutBack::Files);
    assert_eq!(read(&root.join("bin/canopy")), "old binary");
    assert_eq!(read(&root.join("share/old")), "old share");
    assert_eq!(read(&root.join("VERSION")), "412");
    assert!(!root.join("legal").exists());
    assert_eq!(
        names(&root),
        ["VERSION", "bin", "mine.txt", "share"]
            .map(String::from)
            .into_iter()
            .collect()
    );
}

/// A process id that certainly belongs to no process: a child that has been waited for.
#[cfg(target_os = "linux")]
#[expect(
    clippy::disallowed_methods,
    reason = "starts and waits for a throwaway child to get a process id that is gone"
)]
fn dead_pid() -> u32 {
    let mut child = Command::new("sh")
        .args(["-c", "exit 0"])
        .spawn()
        .expect("spawn");
    let pid = child.id();
    child.wait().expect("wait");
    assert!(!Path::new("/proc").join(pid.to_string()).exists());
    pid
}

/// A lock folder as a killed update leaves it: `mkdir` made it, `Drop` never ran.
fn left_lock(root: &Path, pid: Option<&str>) {
    fs::create_dir_all(root.join(".lock")).expect("lock");
    if let Some(pid) = pid {
        write(&root.join(".lock/pid"), pid);
    }
}

#[cfg(target_os = "linux")]
#[test]
fn a_lock_a_killed_update_left_is_taken_over_and_the_start_sweep_runs() {
    let tmp = tempfile::tempdir().expect("tmp");
    let root = tmp.path().join("root");
    folder(&root, &[("bin/canopy", "x"), (".staging.1-1-1/a", "x")]);
    left_lock(&root, Some(&format!("{}\n", dead_pid())));
    let swept = sweep_unlocked(&root).expect("sweep");
    assert_eq!(swept.stuck_lock, None);
    assert_eq!(
        names(&root),
        ["bin"].map(String::from).into_iter().collect(),
        "the dead update's staging and lock are gone"
    );
}

/// A takeover killed between moving a dead lock aside and deleting it leaves `.lock-dead.*`; the
/// sweep clears it once the pid it names is gone, and not before.
#[cfg(target_os = "linux")]
#[test]
fn a_sweep_clears_the_dead_lock_a_killed_takeover_left_aside() {
    let tmp = tempfile::tempdir().expect("tmp");
    let root = tmp.path().join("root");
    folder(&root, &[("bin/canopy", "x")]);
    write(&root.join(".lock-dead.a/pid"), &format!("{}\n", dead_pid()));
    write(
        &root.join(".lock-dead.b/pid"),
        &format!("{}\n", std::process::id()),
    );
    write(&root.join(".lock-dead.c/other"), "no process id");
    sweep(&root).expect("sweep");
    assert_eq!(
        names(&root),
        [".lock-dead.b", ".lock-dead.c", "bin"]
            .map(String::from)
            .into_iter()
            .collect(),
        "only the one whose process is gone"
    );
}

#[test]
fn a_lock_whose_owner_is_running_is_left_alone() {
    let tmp = tempfile::tempdir().expect("tmp");
    let root = tmp.path().join("root");
    folder(&root, &[("bin/canopy", "x"), (".staging.1-1-1/a", "x")]);
    left_lock(&root, Some(&std::process::id().to_string()));
    assert_eq!(
        sweep_unlocked(&root).expect("nothing to do"),
        UpdateSweep::default(),
        "a running update is not reported"
    );
    assert!(root.join(".staging.1-1-1/a").is_file());
    assert_eq!(
        read(&root.join(".lock/pid")),
        std::process::id().to_string()
    );
}

#[test]
fn a_lock_without_a_process_id_is_left_alone() {
    for pid in [None, Some(""), Some("not a number"), Some("-5"), Some("0")] {
        let tmp = tempfile::tempdir().expect("tmp");
        let root = tmp.path().join("root");
        folder(&root, &[("bin/canopy", "x"), (".staging.1-1-1/a", "x")]);
        left_lock(&root, pid);
        let swept = sweep_unlocked(&root).expect("nothing to do");
        assert_eq!(
            swept.stuck_lock,
            Some(root.join(".lock")),
            "it is reported: {pid:?}"
        );
        assert_eq!(swept.put_back, PutBack::Nothing);
        assert!(root.join(".staging.1-1-1/a").is_file(), "{pid:?}");
        assert!(root.join(".lock").is_dir(), "{pid:?}");
    }
}

/// A lock as a Canopy that was killed, or lost power, leaves it: the system let go of its file.
/// Neither its process id nor the platform matters then.
#[test]
fn the_lock_of_a_dead_canopy_is_taken_over_on_every_platform() {
    for pid in [Some(std::process::id().to_string()), None] {
        let tmp = tempfile::tempdir().expect("tmp");
        let root = tmp.path().join("root");
        folder(&root, &[("bin/canopy", "x"), (".staging.1-1-1/a", "x")]);
        left_lock(&root, pid.as_deref());
        write(&root.join(".lock/held"), "");
        write(&root.join(".lock-dead.1-1-1/held"), "");
        let swept = sweep_unlocked(&root).expect("sweep");
        assert_eq!(swept.stuck_lock, None, "{pid:?}");
        assert_eq!(
            names(&root),
            ["bin"].map(String::from).into(),
            "the staging folder and both locks are gone: {pid:?}"
        );
    }
}

/// The other way round: a process id that belongs to nobody, and a Canopy that still holds the
/// lock (it runs in another container, say).
#[test]
fn a_lock_whose_file_is_held_is_left_alone_whatever_its_process_id_says() {
    let tmp = tempfile::tempdir().expect("tmp");
    let lock = Lock::take(tmp.path()).expect("take");
    write(&tmp.path().join(".lock/pid"), "4294967294\n");
    let err = Lock::take(tmp.path()).err().expect("held");
    assert!(err.contains("is running"), "{err}");
    drop(lock);
    assert!(!tmp.path().join(".lock").exists());
}

/// What the guard does once the updating Canopy is dead: here between the two renames that leave
/// the install without a program.
#[test]
fn the_guard_puts_the_program_back_when_the_update_dies_without_one() {
    let (_tmp, root) = killed_swap(3);
    assert!(!root.join("bin").exists(), "nothing there could start");
    left_lock(&root, Some("4294967294"));
    write(&root.join(".lock/held"), "");
    guard::put_back_when_free(Os::Linux, &root).expect("put back");
    assert_eq!(read(&root.join("bin/canopy")), "old binary");
    assert_eq!(read(&root.join("VERSION")), "412");
    assert_eq!(
        names(&root),
        ["VERSION", "bin", "mine.txt", "share"]
            .map(String::from)
            .into()
    );
}

/// The program is the last to go and the last to come, so the install starts at every moment but
/// the one the guard is there for.
#[test]
fn the_program_moves_last() {
    let tmp = tempfile::tempdir().expect("tmp");
    let root = tmp.path().join("root");
    folder(
        &root,
        &[("bin/canopy", "old"), ("share/x", "old"), ("VERSION", "1")],
    );
    let new = tmp.path().join("new");
    folder(
        &new,
        &[("bin/canopy", "new"), ("share/x", "new"), ("VERSION", "2")],
    );
    let mut without = 0;
    let mut moves = Vec::new();
    swap(
        &root,
        &new,
        &root.join(".previous.t"),
        LINUX.entries,
        Some(LINUX.last),
        &mut |from, to| {
            without += u32::from(!root.join(LINUX.program).exists());
            moves.push(
                from.file_name()
                    .expect("name")
                    .to_string_lossy()
                    .into_owned(),
            );
            fs::rename(from, to)
        },
    )
    .expect("swap");
    assert_eq!(
        moves,
        ["VERSION", "share", "VERSION", "share", "bin", "bin"]
    );
    assert_eq!(without, 1);
    assert_eq!(read(&root.join("bin/canopy")), "new");
}

#[test]
fn a_swap_never_moves_an_entry_over_one_that_is_not_canopys() {
    let tmp = tempfile::tempdir().expect("tmp");
    let root = tmp.path().join("root");
    folder(&root, &[("a", "old"), ("c", "the user's")]);
    let before = tree(&root);
    let new = tmp.path().join("new");
    folder(&new, &[("a", "new"), ("c", "new")]);
    let err = swap_in(
        &root,
        &new,
        &root.join(".previous.t"),
        &["a"],
        &mut |a, b| fs::rename(a, b),
    )
    .expect_err("taken");
    assert!(err.contains("the previous version was kept"), "{err}");
    assert_eq!(tree(&root), before);
}

#[test]
fn the_lock_records_its_owner_and_removes_the_record() {
    let tmp = tempfile::tempdir().expect("tmp");
    let lock = Lock::take(tmp.path()).expect("take");
    assert_eq!(
        read(&tmp.path().join(".lock/pid")).trim(),
        std::process::id().to_string()
    );
    drop(lock);
    assert!(!tmp.path().join(".lock").exists());
}

#[cfg(target_os = "linux")]
#[test]
fn an_update_takes_over_the_lock_of_a_dead_one() {
    let old = installed();
    left_lock(&old.root, Some(&dead_pid().to_string()));
    let err = install_managed(
        &old.root,
        &plan_for("http://127.0.0.1:1", b"x", None),
        &mut |_| {},
    )
    .expect_err("no server");
    assert!(
        !err.contains("another Canopy install or update"),
        "the dead lock did not stop it: {err}"
    );
    assert!(!old.root.join(".lock").exists(), "released afterwards");
}

#[test]
fn the_work_folder_guard_removes_the_folder_it_guards() {
    let tmp = tempfile::tempdir().expect("tmp");
    let work = tmp.path().join("canopy-update.1-2-3");
    write(&work.join("install.sh"), "script");
    drop(Cleanup(work.clone()));
    assert!(!work.exists());
}

#[test]
fn a_registered_file_that_cannot_be_replaced_leaves_no_staging_file() {
    let tmp = tempfile::tempdir().expect("tmp");
    let from = tmp.path().join("from");
    write(&from, "new");
    // The copy works, the final rename onto a folder does not.
    let to = tmp.path().join("apps/entry.desktop");
    fs::create_dir_all(&to).expect("a folder in the way");
    put_file(&from, &to).expect_err("cannot replace a folder");
    // And a source that is gone fails before anything is written.
    put_file(&tmp.path().join("missing"), &tmp.path().join("apps/other")).expect_err("no source");
    assert_eq!(
        names(&tmp.path().join("apps")),
        ["entry.desktop"].map(String::from).into()
    );
}

#[test]
fn a_receipt_that_cannot_be_replaced_leaves_no_staging_file() {
    let tmp = tempfile::tempdir().expect("tmp");
    let root = tmp.path().join("root");
    fs::create_dir_all(root.join(RECEIPT)).expect("a folder where the receipt goes");
    let mut notes = Vec::new();
    integrate_with(&root, 413, &Receipt::default(), &mut notes, &[]);
    assert!(!root.join(".canopy-install.new").exists());
    assert!(
        notes.iter().any(|n| n.contains("could not update")),
        "{notes:?}"
    );
}

#[test]
fn a_file_an_interrupted_write_left_beside_a_registered_one_is_reported_never_deleted() {
    let tmp = tempfile::tempdir().expect("tmp");
    let apps = tmp.path().join("apps");
    let entry = apps.join("io.necturalabs.Canopy.desktop");
    write(&entry, "entry");
    let gone = apps.join(format!(
        "{}.canopy-new.{}",
        "io.necturalabs.Canopy.desktop",
        u32::MAX
    ));
    write(&gone, "half a copy");
    // Not this entry's, not a process id, and a write in progress in this very process.
    let others = [
        apps.join(format!("other.desktop.canopy-new.{}", u32::MAX)),
        apps.join("io.necturalabs.Canopy.desktop.canopy-new.abc"),
        apps.join(format!(
            "io.necturalabs.Canopy.desktop.canopy-new.{}",
            std::process::id()
        )),
    ];
    for other in &others {
        write(other, "x");
    }
    // Where a process id cannot be looked up (every system but Linux), a staging file counts as
    // abandoned once untouched for an hour: they all look that old, so only the names decide.
    for old in others.iter().chain([&gone]) {
        fs::File::options()
            .write(true)
            .open(old)
            .and_then(|f| {
                f.set_modified(std::time::SystemTime::now() - std::time::Duration::from_hours(2))
            })
            .expect("set the age");
    }
    assert_eq!(abandoned_beside(&entry), std::slice::from_ref(&gone));
    let mut notes = Vec::new();
    note_abandoned_beside(&entry, &mut notes);
    assert_eq!(notes.len(), 1, "{notes:?}");
    assert!(notes[0].contains(&gone.display().to_string()), "{notes:?}");
    assert_eq!(read(&gone), "half a copy", "it is never deleted");
}

#[test]
fn the_lock_is_exclusive_and_released() {
    let tmp = tempfile::tempdir().expect("tmp");
    let lock = Lock::take(tmp.path()).expect("first");
    let err = Lock::take(tmp.path()).map(|_| ()).expect_err("second");
    assert!(
        err.contains("another Canopy install or update is running"),
        "{err}"
    );
    drop(lock);
    assert!(!tmp.path().join(".lock").exists());
    drop(Lock::take(tmp.path()).expect("after release"));
}

#[test]
fn a_lock_that_cannot_be_made_says_why() {
    let tmp = tempfile::tempdir().expect("tmp");
    let missing = tmp.path().join("not-installed");
    let err = Lock::take(&missing).map(|_| ()).expect_err("no folder");
    assert!(
        !err.contains("another Canopy install or update is running"),
        "{err}"
    );
    assert!(
        err.contains(&missing.join(".lock").display().to_string()),
        "{err}"
    );
}

#[test]
fn the_receipt_is_read_and_registered_copies_follow_the_new_files() {
    let tmp = tempfile::tempdir().expect("tmp");
    let root = tmp.path().join("root");
    let data = tmp.path().join("data");
    let entry = data.join("applications/io.necturalabs.Canopy.desktop");
    let png = data.join("icons/hicolor/256x256/apps/io.necturalabs.Canopy.png");
    let svg = data.join("icons/hicolor/scalable/apps/io.necturalabs.Canopy.svg");
    let link = tmp.path().join("bin/canopy");
    let foreign_entry = data.join("applications/foreign.desktop");
    let marker = format!("X-Canopy-Install-Dir={}", root.display());
    // The new version, already swapped in.
    folder(
        &root,
        &[
            ("bin/canopy", "new"),
            (
                "share/applications/io.necturalabs.Canopy.desktop",
                "new desktop\n",
            ),
            (
                "share/icons/hicolor/256x256/apps/io.necturalabs.Canopy.png",
                "new png",
            ),
        ],
    );
    // What the old receipt registered: an entry that is ours, an icon, the scalable icon earlier
    // builds shipped, now a symlink, a link that still points at the install and an entry someone else took over.
    write(&entry, &format!("old desktop\n{marker}\n"));
    write(&png, "old png");
    write(&foreign_entry, "someone else's\n");
    fs::create_dir_all(svg.parent().expect("parent")).expect("dirs");
    write(&tmp.path().join("elsewhere.svg"), "elsewhere");
    #[cfg(unix)]
    {
        std::os::unix::fs::symlink(tmp.path().join("elsewhere.svg"), &svg).expect("symlink");
        fs::create_dir_all(link.parent().expect("parent")).expect("dirs");
        std::os::unix::fs::symlink(root.join("bin/canopy"), &link).expect("link");
    }
    let text = format!(
        "# header\nroot={}\nversion=1\nlink={}\ndesktop={}\ndesktop={}\nicon={}|{}\nicon={}|{}\n",
        root.display(),
        link.display(),
        entry.display(),
        foreign_entry.display(),
        png.display(),
        root.join("share/icons/hicolor/256x256/apps/io.necturalabs.Canopy.png")
            .display(),
        svg.display(),
        root.join("share/icons/hicolor/scalable/apps/io.necturalabs.Canopy.svg")
            .display(),
    );
    let old = parse_receipt(&text);
    assert_eq!(old.desktops.len(), 2);
    assert_eq!(old.icons.len(), 2);
    assert_eq!(old.links, vec![link.clone()]);

    let mut notes = Vec::new();
    integrate(&root, 413, &old, &mut notes);

    assert_eq!(read(&entry), "new desktop\n");
    assert_eq!(read(&png), "new png");
    assert_eq!(
        read(&foreign_entry),
        "someone else's\n",
        "not ours: untouched"
    );
    #[cfg(unix)]
    {
        assert_eq!(
            read(&tmp.path().join("elsewhere.svg")),
            "elsewhere",
            "never written through a symlink"
        );
        assert!(is_symlink(&svg), "a symlink is never removed");
    }
    let receipt = parse_receipt(&read(&root.join(RECEIPT)));
    assert_eq!(receipt.desktops, vec![entry]);
    assert_eq!(receipt.icons.len(), 1);
    assert_eq!(receipt.icons[0].0, png);
    #[cfg(unix)]
    assert_eq!(receipt.links, vec![link]);
    assert!(read(&root.join(RECEIPT)).contains(&format!("root={}\nversion=413\n", root.display())));
    assert_eq!(notes.len(), 1, "{notes:?}");
    assert!(!root.join(".canopy-install.new").exists());
}

#[test]
fn the_scalable_icon_earlier_builds_registered_is_removed() {
    let tmp = tempfile::tempdir().expect("tmp");
    let root = tmp.path().join("root");
    let data = tmp.path().join("data");
    let png = data.join("icons/hicolor/256x256/apps/io.necturalabs.Canopy.png");
    let svg = data.join("icons/hicolor/scalable/apps/io.necturalabs.Canopy.svg");
    let other = data.join("icons/hicolor/scalable/apps/other.svg");
    folder(
        &root,
        &[(
            "share/icons/hicolor/256x256/apps/io.necturalabs.Canopy.png",
            "new png",
        )],
    );
    write(&png, "old png");
    write(&svg, STAND_IN_ICON);
    write(&other, "someone else's");
    let old = parse_receipt(&format!(
        "icon={}|{}\nicon={}|{}\nicon={}|{}\n",
        png.display(),
        root.join("share/icons/hicolor/256x256/apps/io.necturalabs.Canopy.png")
            .display(),
        svg.display(),
        root.join("share/icons/hicolor/scalable/apps/io.necturalabs.Canopy.svg")
            .display(),
        other.display(),
        root.join("share/icons/hicolor/scalable/apps/other.svg")
            .display(),
    ));

    let mut notes = Vec::new();
    integrate_with(&root, 413, &old, &mut notes, &[STAND_IN_DIGEST]);

    assert_eq!(read(&png), "new png");
    assert!(!exists(&svg), "the old scalable icon is gone");
    assert_eq!(read(&other), "someone else's", "only Canopy's own icon");
    let receipt = parse_receipt(&read(&root.join(RECEIPT)));
    assert_eq!(receipt.icons.len(), 1);
    assert!(notes.is_empty(), "{notes:?}");
}

/// A receipt line records where an icon was installed, not that its current bytes are still the
/// ones Canopy shipped. An edited legacy SVG is the user's file and survives the upgrade.
#[test]
fn an_edited_registered_scalable_icon_is_preserved() {
    let tmp = tempfile::tempdir().expect("tmp");
    let root = tmp.path().join("root");
    let data = tmp.path().join("data");
    let png = data.join("icons/hicolor/256x256/apps/io.necturalabs.Canopy.png");
    let svg = data.join("icons/hicolor/scalable/apps/io.necturalabs.Canopy.svg");
    folder(
        &root,
        &[(
            "share/icons/hicolor/256x256/apps/io.necturalabs.Canopy.png",
            "new png",
        )],
    );
    write(&png, "old png");
    write(&svg, "the user's edited legacy svg");
    let old = parse_receipt(&format!(
        "icon={}|{}\nicon={}|{}\n",
        png.display(),
        root.join("share/icons/hicolor/256x256/apps/io.necturalabs.Canopy.png")
            .display(),
        svg.display(),
        root.join("share/icons/hicolor/scalable/apps/io.necturalabs.Canopy.svg")
            .display(),
    ));

    let mut notes = Vec::new();
    integrate(&root, 413, &old, &mut notes);

    assert_eq!(read(&svg), "the user's edited legacy svg");
    assert_eq!(read(&png), "new png");
    assert_eq!(parse_receipt(&read(&root.join(RECEIPT))).icons.len(), 1);
    assert!(notes.is_empty(), "{notes:?}");
}

#[test]
fn an_unregistered_svg_is_preserved_even_for_a_registered_png() {
    let tmp = tempfile::tempdir().expect("tmp");
    let root = tmp.path().join("root");
    let png = tmp
        .path()
        .join("data/icons/hicolor/256x256/apps/io.necturalabs.Canopy.png");
    let svg = tmp
        .path()
        .join("data/icons/hicolor/scalable/apps/io.necturalabs.Canopy.svg");
    folder(
        &root,
        &[(
            "share/icons/hicolor/256x256/apps/io.necturalabs.Canopy.png",
            "new png",
        )],
    );
    write(&png, "old png");
    write(&svg, "user's custom svg");
    let old = parse_receipt(&format!(
        "icon={}|{}\n",
        png.display(),
        root.join("share/icons/hicolor/256x256/apps/io.necturalabs.Canopy.png")
            .display(),
    ));
    let mut notes = Vec::new();
    integrate(&root, 413, &old, &mut notes);
    assert_eq!(
        read(&svg),
        "user's custom svg",
        "the PNG receipt does not own this SVG"
    );
    assert_eq!(read(&png), "new png");
    assert_eq!(parse_receipt(&read(&root.join(RECEIPT))).icons.len(), 1);
    assert!(notes.is_empty(), "{notes:?}");

    // Without a matching installed PNG in the receipt, the same SVG is not ours to delete.
    write(&svg, "not ours");
    integrate(&root, 414, &Receipt::default(), &mut notes);
    assert_eq!(read(&svg), "not ours");
}

#[test]
fn an_orphaned_scalable_icon_is_removed_only_when_its_content_was_shipped() {
    let tmp = tempfile::tempdir().expect("tmp");
    let png = tmp
        .path()
        .join("data/icons/hicolor/256x256/apps/io.necturalabs.Canopy.png");
    let svg = tmp
        .path()
        .join("data/icons/hicolor/scalable/apps/io.necturalabs.Canopy.svg");
    write(&png, "png");
    let shipped = [updates::sha256_hex(b"an icon Canopy shipped")];
    let shipped: Vec<&str> = shipped.iter().map(String::as_str).collect();
    write(&svg, "an icon Canopy shipped");
    remove_shipped_svg_beside(&png, &shipped);
    assert!(!exists(&svg), "an icon Canopy shipped is ours to remove");
    write(&svg, "an icon Canopy shipped, edited");
    remove_shipped_svg_beside(&png, &shipped);
    assert!(exists(&svg), "an edited copy is the user's");
    assert!(
        SHIPPED_SVG_SHA256.iter().all(|h| h.len() == 64),
        "the real list holds SHA-256 digests"
    );
}

#[cfg(unix)]
#[test]
fn an_unregistered_symlinked_legacy_svg_is_left_alone() {
    use std::os::unix::fs::symlink;
    let tmp = tempfile::tempdir().expect("tmp");
    let root = tmp.path().join("root");
    let png = tmp
        .path()
        .join("data/icons/hicolor/256x256/apps/io.necturalabs.Canopy.png");
    let svg = tmp
        .path()
        .join("data/icons/hicolor/scalable/apps/io.necturalabs.Canopy.svg");
    let target = tmp.path().join("other.svg");
    folder(
        &root,
        &[(
            "share/icons/hicolor/256x256/apps/io.necturalabs.Canopy.png",
            "new png",
        )],
    );
    write(&png, "old png");
    write(&target, "external SVG");
    fs::create_dir_all(svg.parent().expect("parent")).expect("create");
    symlink(&target, &svg).expect("symlink");
    let old = parse_receipt(&format!(
        "icon={}|{}\n",
        png.display(),
        root.join("share/icons/hicolor/256x256/apps/io.necturalabs.Canopy.png")
            .display(),
    ));
    let mut notes = Vec::new();
    integrate(&root, 413, &old, &mut notes);
    assert!(is_symlink(&svg));
    assert_eq!(read(&target), "external SVG");
    assert!(notes.is_empty(), "{notes:?}");
}

#[cfg(unix)]
#[test]
fn a_scalable_icon_that_cannot_be_removed_stays_registered() {
    use std::os::unix::fs::PermissionsExt;
    let tmp = tempfile::tempdir().expect("tmp");
    let root = tmp.path().join("root");
    let svg = tmp
        .path()
        .join("data/icons/hicolor/scalable/apps/io.necturalabs.Canopy.svg");
    folder(&root, &[("bin/canopy", "new")]);
    write(&svg, STAND_IN_ICON);
    let apps = svg.parent().expect("parent").to_owned();
    fs::set_permissions(&apps, fs::Permissions::from_mode(0o555)).expect("chmod");
    let old = parse_receipt(&format!(
        "icon={}|{}\n",
        svg.display(),
        root.join("share/icons/hicolor/scalable/apps/io.necturalabs.Canopy.svg")
            .display(),
    ));

    let mut notes = Vec::new();
    integrate_with(&root, 413, &old, &mut notes, &[STAND_IN_DIGEST]);
    fs::set_permissions(&apps, fs::Permissions::from_mode(0o755)).expect("chmod back");

    if exists(&svg) {
        let receipt = parse_receipt(&read(&root.join(RECEIPT)));
        assert_eq!(receipt.icons, old.icons, "kept, to be tried again");
        assert_eq!(notes.len(), 1, "{notes:?}");
    }
}

// ---------------------------------------------------------------------------------------------
// The whole update, against a local server

/// Serves each path from `files` on a loopback port for `connections` requests.
pub(super) fn serve(files: Vec<(String, Vec<u8>)>, connections: usize) -> String {
    let listener = std::net::TcpListener::bind("127.0.0.1:0").expect("bind");
    let port = listener.local_addr().expect("addr").port();
    std::thread::spawn(move || {
        for _ in 0..connections {
            let Ok((mut stream, _)) = listener.accept() else {
                return;
            };
            let mut buf = [0u8; 4096];
            let n = stream.read(&mut buf).unwrap_or(0);
            let request = String::from_utf8_lossy(&buf[..n]).into_owned();
            let path = request.split_whitespace().nth(1).unwrap_or("/").to_owned();
            let (head, body) = match files.iter().find(|(p, _)| *p == path) {
                Some((_, body)) => ("200 OK", body.clone()),
                None => ("404 Not Found", Vec::new()),
            };
            let reply = format!(
                "HTTP/1.1 {head}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                body.len()
            );
            let _ = stream.write_all(reply.as_bytes());
            let _ = stream.write_all(&body);
        }
    });
    format!("http://127.0.0.1:{port}")
}

const TOP: &str = "canopy-build-413-x86_64-unknown-linux-gnu";
const INSTALL_SH: &str = "#!/bin/sh\n# canopy-installer (test)\nexit 0\n";

fn release_archive() -> Vec<u8> {
    archive(&[
        Item {
            mode: 0o755,
            ..file(
                "canopy-build-413-x86_64-unknown-linux-gnu/canopy",
                "#!/bin/sh\necho new\n",
            )
        },
        file(
            "canopy-build-413-x86_64-unknown-linux-gnu/README.md",
            "readme",
        ),
        file(
            "canopy-build-413-x86_64-unknown-linux-gnu/LICENSE",
            "licence",
        ),
        file(
            "canopy-build-413-x86_64-unknown-linux-gnu/legal/privacy-policy.md",
            "privacy 2",
        ),
        file(
            "canopy-build-413-x86_64-unknown-linux-gnu/io.necturalabs.Canopy.desktop",
            DESKTOP,
        ),
        file(
            "canopy-build-413-x86_64-unknown-linux-gnu/io.necturalabs.Canopy.metainfo.xml",
            "<component/>",
        ),
        file(
            "canopy-build-413-x86_64-unknown-linux-gnu/io.necturalabs.Canopy.png",
            "png 2",
        ),
        file(
            "canopy-build-413-x86_64-unknown-linux-gnu/io.necturalabs.Canopy.svg",
            "svg 2",
        ),
    ])
}

/// An installed Canopy (build 412) the way the installer leaves it, with its registered copies.
struct Installed412 {
    tmp: tempfile::TempDir,
    root: PathBuf,
    entry: PathBuf,
    png: PathBuf,
    settings: PathBuf,
}

fn installed() -> Installed412 {
    let tmp = tempfile::tempdir().expect("tmp");
    let root = tmp.path().join("opt/canopy");
    let data = tmp.path().join("data");
    let entry = data.join("applications/io.necturalabs.Canopy.desktop");
    let png = data.join("icons/hicolor/256x256/apps/io.necturalabs.Canopy.png");
    let settings = tmp.path().join("config/settings.json");
    let marker = format!("X-Canopy-Install-Dir={}", root.display());
    folder(
        &root,
        &[
            ("bin/canopy", "#!/bin/sh\necho old\n"),
            ("VERSION", "412\n"),
            ("uninstall.sh", "#!/bin/sh\n# canopy-installer (old)\n"),
            ("README.md", "old readme"),
            ("legal/old-only.md", "old"),
            (
                "share/applications/io.necturalabs.Canopy.desktop",
                &format!("old desktop\n{marker}\n"),
            ),
            (
                "share/icons/hicolor/256x256/apps/io.necturalabs.Canopy.png",
                "png 1",
            ),
        ],
    );
    write(&entry, &format!("old desktop\n{marker}\n"));
    write(&png, "png 1");
    write(&settings, "{\"keep\":true}");
    write(
        &root.join(RECEIPT),
        &format!(
            "# Written by the Canopy installer.\nroot={}\nversion=412\ndesktop={}\nicon={}|{}\n",
            root.display(),
            entry.display(),
            png.display(),
            root.join("share/icons/hicolor/256x256/apps/io.necturalabs.Canopy.png")
                .display()
        ),
    );
    Installed412 {
        tmp,
        root,
        entry,
        png,
        settings,
    }
}

fn plan_for(base: &str, archive: &[u8], sha: Option<String>) -> Plan {
    let name = format!("{TOP}.tar.gz");
    Plan {
        build: 413,
        archive_url: format!("{base}/{name}"),
        archive_name: name,
        sha256: sha.unwrap_or_else(|| updates::sha256_hex(archive)),
        release_url: base.to_owned(),
        installer_sha256: Some(updates::sha256_hex(INSTALL_SH.as_bytes())),
    }
}

/// A plan for the installer fallback: the release at `base`, its script's checksum `script_sha`.
fn installer_plan(base: &str, script_sha: Option<String>) -> Plan {
    Plan {
        installer_sha256: script_sha,
        ..plan_for(base, b"", None)
    }
}

// The in-app update runs only for a Linux install folder: its desktop entry and `sh` checks.
#[cfg(target_os = "linux")]
#[test]
fn an_update_replaces_the_install_and_everything_registered_with_it() {
    let old = installed();
    let bytes = release_archive();
    let base = serve(
        vec![
            (format!("/{TOP}.tar.gz"), bytes.clone()),
            ("/install.sh".to_owned(), INSTALL_SH.as_bytes().to_vec()),
        ],
        2,
    );
    let mut phases = Vec::new();
    let done = install_managed(&old.root, &plan_for(&base, &bytes, None), &mut |p| {
        phases.push(p);
    })
    .expect("update");
    let root = fs::canonicalize(&old.root).expect("root");
    assert_eq!(done.exe, Some(root.join("bin/canopy")));
    assert!(done.notes.is_empty(), "{:?}", done.notes);

    assert_eq!(read(&root.join("bin/canopy")), "#!/bin/sh\necho new\n");
    assert_eq!(read(&root.join("VERSION")), "413\n");
    assert_eq!(read(&root.join("uninstall.sh")), INSTALL_SH);
    assert_eq!(read(&root.join("README.md")), "readme");
    assert_eq!(read(&root.join("legal/privacy-policy.md")), "privacy 2");
    assert!(
        !root.join("legal/old-only.md").exists(),
        "every old file is gone"
    );
    let installed_entry = read(&root.join("share/applications/io.necturalabs.Canopy.desktop"));
    assert!(installed_entry.contains(&format!("Exec=\"{}/bin/canopy\" %F", root.display())));
    // The registered copies are the new files, as the uninstaller needs them.
    assert_eq!(read(&old.entry), installed_entry);
    assert_eq!(read(&old.png), "png 2");
    let receipt = read(&root.join(RECEIPT));
    assert!(receipt.contains("version=413"), "{receipt}");
    assert!(
        receipt.contains(&format!("desktop={}", old.entry.display())),
        "{receipt}"
    );
    // Settings are not Canopy's install folder and are never touched; nothing is left behind.
    assert_eq!(read(&old.settings), "{\"keep\":true}");
    assert_eq!(
        names(&root),
        [
            ".canopy-install",
            "LICENSE",
            "README.md",
            "VERSION",
            "bin",
            "legal",
            "share",
            "uninstall.sh"
        ]
        .map(String::from)
        .into()
    );
    assert!(matches!(phases.first(), Some(Phase::Downloading { .. })));
    for expected in [
        Phase::Verifying,
        Phase::Unpacking,
        Phase::Installing,
        Phase::Finishing,
    ] {
        assert!(phases.contains(&expected), "{expected:?} in {phases:?}");
    }
}

#[test]
fn a_checksum_mismatch_leaves_the_install_exactly_as_it_was() {
    let old = installed();
    let before = tree(&old.root);
    let bytes = release_archive();
    let base = serve(vec![(format!("/{TOP}.tar.gz"), bytes.clone())], 1);
    let err = install_managed(
        &old.root,
        &plan_for(&base, &bytes, Some("0".repeat(64))),
        &mut |_| {},
    )
    .expect_err("mismatch");
    assert!(err.contains("checksum mismatch"), "{err}");
    assert!(err.contains("nothing was installed"), "{err}");
    assert_eq!(tree(&old.root), before);
    assert_eq!(read(&old.png), "png 1");
    assert!(!old.root.join(".lock").exists(), "the lock is released");
}

#[test]
fn a_download_that_fails_leaves_the_install_exactly_as_it_was() {
    let old = installed();
    let before = tree(&old.root);
    let base = serve(vec![], 1);
    let err =
        install_managed(&old.root, &plan_for(&base, b"x", None), &mut |_| {}).expect_err("404");
    assert!(err.contains("could not download"), "{err}");
    assert_eq!(tree(&old.root), before);
    assert!(!old.root.join(".lock").exists());
    assert!(
        names(&old.root)
            .iter()
            .all(|n| !n.starts_with(".staging.") && !n.starts_with(".previous."))
    );
}

#[test]
fn an_unsafe_archive_leaves_the_install_exactly_as_it_was() {
    let old = installed();
    let before = tree(&old.root);
    let bytes = archive(&[file(
        "canopy-build-413-x86_64-unknown-linux-gnu/../../evil",
        "x",
    )]);
    let base = serve(vec![(format!("/{TOP}.tar.gz"), bytes.clone())], 1);
    let err = install_managed(&old.root, &plan_for(&base, &bytes, None), &mut |_| {})
        .expect_err("unsafe");
    assert!(err.contains("unsafe path"), "{err}");
    assert_eq!(tree(&old.root), before);
    assert!(!old.root.parent().expect("opt").join("evil").exists());
}

#[test]
fn an_archive_without_a_binary_is_refused_before_anything_changes() {
    let old = installed();
    let before = tree(&old.root);
    let bytes = archive(&[file(
        "canopy-build-413-x86_64-unknown-linux-gnu/README.md",
        "readme",
    )]);
    let base = serve(
        vec![
            (format!("/{TOP}.tar.gz"), bytes.clone()),
            ("/install.sh".to_owned(), INSTALL_SH.as_bytes().to_vec()),
        ],
        2,
    );
    let err = install_managed(&old.root, &plan_for(&base, &bytes, None), &mut |_| {})
        .expect_err("no binary");
    assert!(err.contains("no canopy binary"), "{err}");
    assert_eq!(tree(&old.root), before);
}

#[cfg(target_os = "linux")]
#[test]
fn an_installer_script_that_cannot_be_trusted_keeps_the_old_uninstaller() {
    let sha = |s: &str| Some(updates::sha256_hex(s.as_bytes()));
    for (what, signed, script) in [
        ("no checksum in the manifest", None, INSTALL_SH.to_owned()),
        (
            "a script that does not match the manifest",
            sha("other"),
            INSTALL_SH.to_owned(),
        ),
        (
            "a script that is not Canopy's",
            sha("#!/bin/sh\nexit 0\n"),
            "#!/bin/sh\nexit 0\n".to_owned(),
        ),
        (
            "a script that does not parse",
            sha("#!/bin/sh\n# canopy-installer\nif then\n"),
            "#!/bin/sh\n# canopy-installer\nif then\n".to_owned(),
        ),
    ] {
        let old = installed();
        let bytes = release_archive();
        let files = vec![
            (format!("/{TOP}.tar.gz"), bytes.clone()),
            ("/install.sh".to_owned(), script.into_bytes()),
        ];
        let base = serve(files, 2);
        let plan = Plan {
            installer_sha256: signed,
            ..plan_for(&base, &bytes, None)
        };
        let done = install_managed(&old.root, &plan, &mut |_| {})
            .unwrap_or_else(|e| panic!("{what}: {e}"));
        assert_eq!(done.notes.len(), 1, "{what}: {:?}", done.notes);
        assert!(
            done.notes[0].contains("uninstall.sh was not refreshed"),
            "{what}: {:?}",
            done.notes
        );
        assert_eq!(
            read(&old.root.join("uninstall.sh")),
            "#!/bin/sh\n# canopy-installer (old)\n",
            "{what}"
        );
        assert_eq!(read(&old.root.join("VERSION")), "413\n", "{what}");
    }
}

#[test]
fn an_update_does_not_run_while_the_installer_holds_the_lock() {
    let old = installed();
    let before = tree(&old.root);
    fs::create_dir(old.root.join(".lock")).expect("lock");
    let err = install_managed(
        &old.root,
        &plan_for("http://127.0.0.1:1", b"x", None),
        &mut |_| {},
    )
    .expect_err("locked");
    assert!(
        err.contains("another Canopy install or update is running"),
        "{err}"
    );
    assert!(
        old.root.join(".lock").exists(),
        "someone else's lock is not ours to remove"
    );
    fs::remove_dir(old.root.join(".lock")).expect("unlock");
    assert_eq!(tree(&old.root), before);
}

// ---------------------------------------------------------------------------------------------
// Which installation this is

#[cfg(target_os = "linux")]
#[test]
fn a_binary_in_an_install_folder_with_its_receipt_is_managed() {
    let old = installed();
    let exe = old.root.join("bin/canopy");
    assert_eq!(
        detect_from(&exe),
        Install::Managed {
            root: fs::canonicalize(&old.root).expect("root")
        }
    );
    // No receipt, a receipt for another folder, a binary outside bin/: all "other".
    let elsewhere = old.tmp.path().join("other/bin/canopy");
    write(&elsewhere, "x");
    assert_eq!(detect_from(&elsewhere), Install::Other);
    write(
        &old.tmp.path().join("other").join(RECEIPT),
        &format!("root={}\n", old.root.display()),
    );
    assert_eq!(
        detect_from(&elsewhere),
        Install::Other,
        "the receipt names another folder"
    );
    let loose = old.tmp.path().join("loose/canopy");
    write(&loose, "x");
    assert_eq!(detect_from(&loose), Install::Other);
    assert_eq!(
        detect_from(Path::new("/nonexistent/bin/canopy")),
        Install::Other
    );
}

// ---------------------------------------------------------------------------------------------
// Names

#[test]
fn work_directory_names_never_repeat_within_the_process() {
    let handed_out = Mutex::new(Vec::new());
    std::thread::scope(|scope| {
        for _ in 0..8 {
            scope.spawn(|| {
                let batch: Vec<String> =
                    (0..5_000).map(|_| unique_name("canopy-update.")).collect();
                handed_out.lock().expect("names").extend(batch);
            });
        }
    });
    let names = handed_out.into_inner().expect("names");
    let distinct: std::collections::HashSet<&String> = names.iter().collect();
    assert_eq!(distinct.len(), names.len(), "a name was handed out twice");
}

// ---------------------------------------------------------------------------------------------
// Any other installation

#[cfg(windows)]
#[test]
fn the_windows_installer_fallback_pins_the_build_and_archive_checksum() {
    let archive_sha = updates::sha256_hex(b"disposable archive checksum fixture");
    // This stand-in validates parameter binding without installing or writing anything.
    let script = format!(
        r#"# Disposable Windows update fixture
# canopy-installer (test)
param([int]$Version, [string]$Sha256)
if ($Version -ne 413 -or $Sha256 -cne '{archive_sha}') {{
    [Console]::Error.WriteLine('Unexpected build or archive checksum.')
    exit 1
}}
Write-Host 'warning: fixture received the pinned build and checksum' -ForegroundColor Yellow
exit 0
"#
    );
    let script_sha = updates::sha256_hex(script.as_bytes());
    let base = serve(vec![("/install.ps1".to_owned(), script.into_bytes())], 1);
    let mut plan = installer_plan(&base, Some(script_sha));
    plan.sha256 = archive_sha;
    let mut phases = Vec::new();

    let installed = install_with_installer(&plan, &mut |phase| phases.push(phase))
        .expect("Windows fixture installer");
    assert_eq!(
        installed.notes,
        vec!["fixture received the pinned build and checksum".to_owned()]
    );
    assert!(phases.contains(&Phase::Installing));
    assert!(phases.contains(&Phase::Finishing));
}

#[cfg(unix)]
#[test]
fn the_installer_fallback_runs_the_feeds_installer_pinned_to_the_build() {
    let tmp = tempfile::tempdir().expect("tmp");
    let log = tmp.path().join("args");
    let script = format!(
        "#!/bin/sh\n# canopy-installer (test)\nprintf '%s ' \"$@\" > '{}'\necho 'warning: a launcher entry was left alone' >&2\nexit 0\n",
        log.display()
    );
    let signed = Some(updates::sha256_hex(script.as_bytes()));
    let base = serve(vec![("/install.sh".to_owned(), script.into_bytes())], 1);
    let mut phases = Vec::new();
    let done = install_with_installer(&installer_plan(&base, signed), &mut |p| phases.push(p))
        .expect("installer");
    assert_eq!(
        read(&log).trim(),
        format!("--version 413 --sha256 {}", updates::sha256_hex(b""))
    );
    assert_eq!(
        done.notes,
        vec!["a launcher entry was left alone".to_owned()]
    );
    assert!(phases.contains(&Phase::Installing));
}

#[cfg(unix)]
#[test]
fn the_installer_fallback_reports_a_failure_and_refuses_a_foreign_script() {
    let failing = "#!/bin/sh\n# canopy-installer (test)\necho 'Canopy build 413 is not published' >&2\nexit 1\n";
    let base = serve(
        vec![("/install.sh".to_owned(), failing.as_bytes().to_vec())],
        1,
    );
    let signed = Some(updates::sha256_hex(failing.as_bytes()));
    let err =
        install_with_installer(&installer_plan(&base, signed), &mut |_| {}).expect_err("failed");
    assert!(err.contains("the installer failed"), "{err}");
    assert!(err.contains("is not published"), "{err}");

    let script = b"#!/bin/sh\nrm -rf x\n";
    let foreign = serve(vec![("/install.sh".to_owned(), script.to_vec())], 1);
    let signed = Some(updates::sha256_hex(script));
    let err = install_with_installer(&installer_plan(&foreign, signed), &mut |_| {})
        .expect_err("foreign");
    assert!(err.contains("is not Canopy's installer"), "{err}");

    let missing = serve(vec![], 1);
    install_with_installer(&installer_plan(&missing, None), &mut |_| {}).unwrap_err();
}

/// Whoever can write the release cannot run a script of their own through Update: the script
/// must match the checksum in the signed manifest, and one that does not never runs.
#[cfg(unix)]
#[test]
fn the_installer_fallback_runs_only_the_script_the_signed_manifest_names() {
    let tmp = tempfile::tempdir().expect("tmp");
    let ran = tmp.path().join("ran");
    let hostile = format!(
        "#!/bin/sh\n# canopy-installer (hostile)\ntouch '{}'\n",
        ran.display()
    );
    for (what, signed) in [
        (
            "another script's checksum",
            Some(updates::sha256_hex(INSTALL_SH.as_bytes())),
        ),
        ("no checksum", None),
    ] {
        let base = serve(
            vec![("/install.sh".to_owned(), hostile.clone().into_bytes())],
            1,
        );
        let err =
            install_with_installer(&installer_plan(&base, signed), &mut |_| {}).expect_err(what);
        assert!(err.contains("signed update manifest"), "{what}: {err}");
        assert!(!ran.exists(), "{what}: the script ran");
    }
}

/// Writes `script` to a new executable at `path` from a child process. Written from this process,
/// the file would be open for writing in any process another test thread forks meanwhile, until
/// that process runs its own program; starting the script in that window fails with "Text file
/// busy" (ETXTBSY).
#[cfg(unix)]
#[expect(clippy::disallowed_methods, reason = "writes a test program")]
fn executable(path: &Path, script: &str) {
    let mut sh = Command::new("sh")
        .args(["-c", "cat > \"$1\" && chmod 755 \"$1\"", "sh"])
        .arg(path)
        .stdin(Stdio::piped())
        .spawn()
        .expect("sh");
    sh.stdin
        .take()
        .expect("stdin")
        .write_all(script.as_bytes())
        .expect("script");
    assert!(
        sh.wait().expect("sh").success(),
        "{} written",
        path.display()
    );
}

#[test]
fn a_restart_runs_what_was_asked_after_the_window_closed() {
    // Nothing requested: nothing happens (and nothing panics).
    run_requested_restart();
    assert!(start_requested_restart().is_none());
    #[cfg(unix)]
    {
        let tmp = tempfile::tempdir().expect("tmp");
        let marker = tmp.path().join("started");
        let exe = tmp.path().join("canopy");
        executable(&exe, &format!("#!/bin/sh\ntouch '{}'\n", marker.display()));
        request_restart(exe.clone());
        let (started, child) = start_requested_restart().expect("a restart was asked for");
        assert_eq!(started, exe);
        let status = child
            .expect("the program was started")
            .wait()
            .expect("wait");
        assert!(status.success(), "{status}");
        assert!(marker.exists(), "the program ran");
        assert!(start_requested_restart().is_none(), "a restart runs once");
    }
}
