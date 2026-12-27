#!/usr/bin/env python3
"""Build a local amd64 Canopy .deb without using Canopy's in-app updater."""

from __future__ import annotations

import argparse
import datetime as dt
import json
import os
import re
import shutil
import subprocess
import tempfile
import xml.etree.ElementTree as ET
from pathlib import Path

ROOT = Path(__file__).resolve().parents[3]
APP_ID = "io.necturalabs.Canopy"
TARGET = "x86_64-unknown-linux-gnu"
DESKTOP_FILE = f"{APP_ID}.desktop"
METAINFO_FILE = f"{APP_ID}.metainfo.xml"
LEGAL_FILES = ("privacy-policy.md", "terms-of-service.md", "third-party-notices.txt")
MAINTAINER = "NecturaLabs <support@necturalabs.com>"
CONTROL = f"""Package: canopy
Section: devel
Priority: optional
Architecture: amd64
Maintainer: {MAINTAINER}
Homepage: https://canopy.necturalabs.com
Description: Desktop Git client
 Canopy shows repository history, local changes, and pull and merge requests.
"""


def run(args: list[str | Path], **options) -> str:
    return subprocess.run(args, check=True, stdout=subprocess.PIPE, text=True, **options).stdout


def dependencies(binary: Path, scratch: Path) -> str:
    """Ask the build distribution for the libraries and symbol versions the executable uses."""
    debian = scratch / "debian"
    debian.mkdir()
    (debian / "control").write_text(
        f"Source: canopy\nMaintainer: {MAINTAINER}\n\n{CONTROL}", encoding="utf-8"
    )
    output = run(["dpkg-shlibdeps", "-O", "-e" + str(binary)], cwd=scratch)
    key = "shlibs:Depends="
    lines = [line[len(key):].strip() for line in output.splitlines() if line.startswith(key)]
    if len(lines) != 1 or not re.search(r"(?:^|, )libc6(?: |,|$)", lines[0]):
        raise ValueError("dpkg-shlibdeps did not report a glibc dependency for Canopy.")
    needs = lines[0].split(", ")
    for index, requirement in enumerate(needs):
        match = re.fullmatch(r"libc6(?: \(>= ([^() ]+)\))?", requirement)
        if match is None:
            continue
        if match[1] is None:
            needs[index] = "libc6 (>= 2.35)"
        else:
            comparison = subprocess.run(["dpkg", "--compare-versions", match[1], "lt", "2.35"], check=False)
            if comparison.returncode not in (0, 1):
                comparison.check_returncode()
            if comparison.returncode == 0:
                needs[index] = "libc6 (>= 2.35)"
        break
    else:
        raise ValueError("dpkg-shlibdeps did not report a usable libc6 dependency.")
    # dpkg-shlibdeps does not report libraries winit and glutin open at runtime.
    for requirement in (
        "git (>= 1:2.30)",
        "libegl1", "libgl1",
        "libwayland-client0", "libwayland-egl1",
        "libx11-6", "libx11-xcb1", "libxcursor1", "libxi6",
        "libxkbcommon0", "libxkbcommon-x11-0",
        "xdg-desktop-portal",
    ):
        if not any(item.split(" ", 1)[0] == requirement.split(" ", 1)[0] for item in needs):
            needs.append(requirement)
    return ", ".join(needs)


def stage(root: Path, staging: Path, binary: Path, number: str, date: dt.date, depends: str) -> None:
    """Prepare Debian package contents. No file is installed in the build host's system folders."""
    def copy(source: Path, dest: str, mode: int = 0o644) -> None:
        dest = staging / dest
        dest.parent.mkdir(parents=True, exist_ok=True)
        shutil.copyfile(source, dest)
        dest.chmod(mode)

    control = staging / "DEBIAN" / "control"
    control.parent.mkdir(parents=True)
    control.write_text(
        f"Version: {number}\nDepends: {depends}\n{CONTROL}", encoding="utf-8"
    )
    copy(binary, "usr/bin/canopy", 0o755)
    linux = root / "packaging/linux"
    copy(linux / DESKTOP_FILE, f"usr/share/applications/{DESKTOP_FILE}")
    metainfo = staging / "usr/share/metainfo" / METAINFO_FILE
    metainfo.parent.mkdir(parents=True)
    tree = ET.parse(linux / METAINFO_FILE)
    releases = tree.find("releases")
    if releases is None:
        raise ValueError("Canopy AppStream metadata has no releases section.")
    releases.insert(0, ET.Element("release", version=number, date=date.isoformat()))
    ET.indent(tree, space="  ")
    tree.write(metainfo, encoding="utf-8", xml_declaration=True)
    for size in (64, 256, 512):
        copy(root / f"assets/icon-{size}.png", f"usr/share/icons/hicolor/{size}x{size}/apps/{APP_ID}.png")
    doc = staging / "usr/share/doc/canopy"
    doc.mkdir(parents=True)
    license_text = (root / "LICENSE-MIT").read_bytes() + b"\n\n" + (root / "LICENSE-APACHE").read_bytes()
    (doc / "LICENSE").write_bytes(license_text)
    (doc / "copyright").write_bytes(license_text)
    copy(root / "README.md", "usr/share/doc/canopy/README.md")
    for name in LEGAL_FILES:
        copy(root / "docs/legal" / name, f"usr/share/doc/canopy/legal/{name}")


def package(
    staging: Path, target: Path, date: dt.date, scratch: Path,
) -> None:
    epoch = int(dt.datetime.combine(date, dt.time(), tzinfo=dt.timezone.utc).timestamp())
    for path in [staging, *staging.rglob("*")]:
        if path.is_dir():
            path.chmod(0o755)
        else:
            path.chmod(0o755 if path == staging / "usr/bin/canopy" else 0o644)
        os.utime(path, (epoch, epoch))
    prepared = scratch / "canopy.deb"
    env = {**os.environ, "SOURCE_DATE_EPOCH": str(epoch)}
    subprocess.run(
        ["dpkg-deb", "-Zxz", "--root-owner-group", "--build", staging, prepared],
        check=True,
        env=env,
    )
    prepared.chmod(0o644)
    # Both files are on the output filesystem. An existing package or symlink is not replaced.
    os.link(prepared, target)


def source_environment() -> dict[str, str]:
    """Do not let a parent Git command redirect or update the checkout's index."""
    env = {k: v for k, v in os.environ.items() if not k.upper().startswith("GIT_")}
    env.update(
        GIT_CONFIG_NOSYSTEM="1",
        GIT_CONFIG_GLOBAL=os.devnull,
        GIT_OPTIONAL_LOCKS="0",
        GIT_CONFIG_COUNT="1",
        GIT_CONFIG_KEY_0="core.fsmonitor",
        GIT_CONFIG_VALUE_0="false",
    )
    return env


def verify_source(root: Path, commit: str, number: str, env: dict[str, str]) -> None:
    """Require a tagged checkout rather than accepting an unverified source archive."""
    if not os.path.lexists(root / ".git"):
        raise ValueError("Build from a clean Git checkout of the release tag.")
    git = ["git", "-C", root]
    top = Path(run([*git, "rev-parse", "--show-toplevel"], env=env).rstrip("\n")).resolve()
    if top != root.resolve():
        raise ValueError("Git resolved a different source directory.")
    prefix = [*git, "rev-parse", "--verify"]
    head = run([*prefix, "HEAD"], env=env).strip()
    tagged = run([*prefix, f"refs/tags/build-{number}^{{commit}}"], env=env).strip()
    if head != commit or tagged != commit:
        raise ValueError("The supplied build tag, commit, and checkout do not match.")
    dirty = run(
        [*git, "status", "--porcelain", "--untracked-files=normal", "--ignore-submodules=none"],
        env=env,
    )
    if dirty:
        raise ValueError("Build from a clean checkout of the release tag.")


def build(args: argparse.Namespace) -> None:
    notes = args.notes.resolve(strict=True)
    if not notes.is_file():
        raise ValueError("Release notes must be a file.")
    dest = args.output.parent.resolve(strict=True) / args.output.name
    if not dest.parent.is_dir() or dest.suffix != ".deb":
        raise ValueError("Choose a .deb file in an existing folder.")
    if os.path.lexists(dest):
        raise ValueError(f"Output already exists: {dest}")
    if run(["dpkg", "--print-architecture"]).strip() != "amd64":
        raise ValueError("Build this prototype on an amd64 Debian-family system.")
    source = source_environment()
    verify_source(ROOT, args.commit, args.number, source)
    env = {
        **source,
        "CANOPY_BUILD_NUMBER": args.number,
        "CANOPY_COMMIT": args.commit,
        "CANOPY_RELEASE_NOTES_FILE": str(notes),
        "CANOPY_UPDATE_FEED": "",
    }
    info = json.loads(run(
        ["cargo", "metadata", "--no-deps", "--format-version", "1", "--locked", "--offline"],
        cwd=ROOT,
        env=env,
    ))
    subprocess.run(
        ["cargo", "build", "--release", "--locked", "--offline", "-p", "canopy-app",
         "--bin", "canopy", "--target", TARGET],
        cwd=ROOT, env=env, check=True,
    )
    binary = Path(info["target_directory"]) / TARGET / "release" / "canopy"
    wanted = f"canopy build {args.number} ({args.commit[:7]})"
    if run([binary, "--version"]).strip() != wanted:
        raise ValueError(f"The built executable did not identify itself as {wanted}.")
    with tempfile.TemporaryDirectory(prefix=".canopy-deb-", dir=dest.parent) as directory:
        scratch = Path(directory)
        staging = scratch / "package"
        stage(ROOT, staging, binary, args.number, args.date, dependencies(binary, scratch))
        package(staging, dest, args.date, scratch)
    print(dest)


def main() -> None:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--build", dest="number", required=True, help="number in the build-N tag")
    parser.add_argument("--commit", required=True, help="full lowercase commit SHA")
    parser.add_argument("--date", required=True, type=dt.date.fromisoformat, help="release date")
    parser.add_argument("--notes", required=True, type=Path, help="release notes Markdown file")
    parser.add_argument("--output", required=True, type=Path, help="new .deb destination")
    args = parser.parse_args()
    if not re.fullmatch(r"[1-9][0-9]{0,8}", args.number):
        parser.error("--build must be a positive build number (up to 9 digits).")
    if not re.fullmatch(r"[0-9a-f]{40}", args.commit):
        parser.error("--commit must be a full lowercase commit SHA.")
    if args.date < dt.date(1970, 1, 1):
        parser.error("--date must not be before 1970-01-01.")
    try:
        build(args)
    except (ValueError, OSError, subprocess.CalledProcessError) as error:
        parser.exit(1, f"Could not build package: {error}\n")


if __name__ == "__main__":
    main()
