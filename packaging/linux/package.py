#!/usr/bin/env python3
"""Turn a Linux release archive into a .deb, an .rpm, an AppImage and an AUR recipe.

The packages hold the very program the archive holds: nothing is compiled. Each carries a marker,
usr/lib/canopy/package, that names its kind; Canopy reads it when it starts and leaves updating to
the package manager (crates/canopy-app/src/selfupdate/package.rs).
"""

from __future__ import annotations

import argparse
import datetime as dt
import hashlib
import os
import re
import shutil
import subprocess
import sys
import tarfile
import tempfile
import urllib.request
from pathlib import Path

ROOT = Path(__file__).resolve().parents[2]
APP_ID = "io.necturalabs.Canopy"
DESKTOP = f"{APP_ID}.desktop"
METAINFO = f"{APP_ID}.metainfo.xml"
MAINTAINER = "NecturaLabs <support@necturalabs.com>"
HOMEPAGE = "https://canopy.necturalabs.com"
SUMMARY = "Desktop Git client"
DETAILS = "Canopy shows repository history, local changes, and pull and merge requests."
LICENSE = "MIT OR Apache-2.0"
# Rust's name for a processor, then Debian's; rpm, Arch and AppImage use Rust's.
ARCHES = {"x86_64": "amd64", "aarch64": "arm64"}
KINDS = ("deb", "rpm", "appimage", "aur")
# The archive is built against glibc 2.35. The libraries after git are the ones the window and
# OpenGL code opens while running, so no tool finds them in the program.
DEB_DEPENDS = (
    "libc6 (>= 2.35)", "libgcc-s1", "git (>= 1:2.30)", "libegl1", "libgl1", "libwayland-client0",
    "libwayland-egl1", "libx11-6", "libx11-xcb1", "libxcursor1", "libxi6", "libxkbcommon0",
    "libxkbcommon-x11-0", "xdg-desktop-portal",
)
# Fedora and openSUSE name the libraries' packages differently; both answer to the file.
RPM_REQUIRES = (
    "glibc >= 2.35", "git-core >= 2.30", "xdg-desktop-portal",
    *(f"{library}()(64bit)" for library in (
        "libgcc_s.so.1", "libEGL.so.1", "libGL.so.1", "libwayland-client.so.0",
        "libwayland-egl.so.1", "libX11.so.6", "libX11-xcb.so.1", "libXcursor.so.1", "libXi.so.6",
        "libxkbcommon.so.0", "libxkbcommon-x11.so.0",
    )),
)
AUR_DEPENDS = (
    "glibc", "gcc-libs", "git", "libglvnd", "wayland", "libx11", "libxcursor", "libxi",
    "libxkbcommon", "libxkbcommon-x11", "xdg-desktop-portal",
)
# The small program at the start of every AppImage, from a dated release of the AppImage project.
RUNTIME_RELEASE = "20251108"
RUNTIME_SHA256 = {
    "x86_64": "2fca8b443c92510f1483a883f60061ad09b46b978b2631c807cd873a47ec260d",
    "aarch64": "00cbdfcf917cc6c0ff6d3347d59e0ca1f7f45a6df1a428a0d6d8a78664d87444",
}
RELEASES = "https://github.com/NecturaLabs/app-updates/releases/download"


def sha256(path: Path) -> str:
    digest = hashlib.sha256()
    with path.open("rb") as file:
        for block in iter(lambda: file.read(1 << 20), b""):
            digest.update(block)
    return digest.hexdigest()


def unpack(archive: Path, scratch: Path) -> tuple[Path, str, str]:
    """The archive's one folder, its build number and its processor."""
    name = re.fullmatch(
        r"canopy-build-([1-9][0-9]{0,8})-(x86_64|aarch64)-unknown-linux-gnu\.tar\.gz", archive.name
    )
    if name is None:
        raise ValueError(f"{archive.name} is not a Linux release archive of Canopy.")
    with tarfile.open(archive) as tar:
        tar.extractall(scratch, filter="data")
    folder = scratch / archive.name.removesuffix(".tar.gz")
    if not (folder / "canopy").is_file():
        raise ValueError(f"{archive.name} has no canopy in its folder.")
    return folder, name[1], name[2]


def stage(source: Path, tree: Path, kind: str) -> None:
    """The installed files of a package under `tree`, from the unpacked archive."""

    def copy(origin: Path, dest: str, mode: int = 0o644) -> None:
        target = tree / dest
        target.parent.mkdir(parents=True, exist_ok=True)
        shutil.copyfile(origin, target)
        target.chmod(mode)

    copy(source / "canopy", "usr/bin/canopy", 0o755)
    copy(source / DESKTOP, f"usr/share/applications/{DESKTOP}")
    copy(source / METAINFO, f"usr/share/metainfo/{METAINFO}")
    for size in (64, 256, 512):
        copy(ROOT / f"assets/icon-{size}.png", f"usr/share/icons/hicolor/{size}x{size}/apps/{APP_ID}.png")
    copy(source / "README.md", "usr/share/doc/canopy/README.md")
    copy(source / "LICENSE", "usr/share/doc/canopy/LICENSE")
    if kind == "deb":
        copy(source / "LICENSE", "usr/share/doc/canopy/copyright")
    for page in sorted((source / "legal").iterdir()):
        copy(page, f"usr/share/doc/canopy/legal/{page.name}")
    marker = tree / "usr/lib/canopy/package"
    marker.parent.mkdir(parents=True)
    marker.write_text(f"{kind}\n", encoding="ascii")


def settle(tree: Path, epoch: int) -> None:
    """The same modes and times every time, so one archive always gives the same package."""
    for path in sorted([tree, *tree.rglob("*")], reverse=True):
        if path.is_symlink():
            continue
        executable = path.is_dir() or path.name == "AppRun" or path == tree / "usr/bin/canopy"
        path.chmod(0o755 if executable else 0o644)
        os.utime(path, (epoch, epoch))


def run(args: list[str | Path], epoch: int, **options) -> None:
    subprocess.run(args, check=True, env={**os.environ, "SOURCE_DATE_EPOCH": str(epoch)}, **options)


def deb(source: Path, build: str, arch: str, epoch: int, scratch: Path, out: Path) -> Path:
    tree = scratch / "deb"
    stage(source, tree, "deb")
    size = sum(path.stat().st_size for path in tree.rglob("*") if path.is_file()) // 1024
    control = tree / "DEBIAN" / "control"
    control.parent.mkdir()
    control.write_text(
        f"Package: canopy\nVersion: {build}\nArchitecture: {ARCHES[arch]}\nSection: devel\n"
        f"Priority: optional\nMaintainer: {MAINTAINER}\nHomepage: {HOMEPAGE}\n"
        f"Installed-Size: {size}\nDepends: {', '.join(DEB_DEPENDS)}\n"
        f"Description: {SUMMARY}\n {DETAILS}\n",
        encoding="utf-8",
    )
    settle(tree, epoch)
    target = out / f"canopy-build-{build}-{ARCHES[arch]}.deb"
    run(["dpkg-deb", "-Zxz", "--root-owner-group", "--build", tree, target], epoch, stdout=subprocess.DEVNULL)
    return target


def rpm_spec(build: str, epoch: int) -> str:
    changed = dt.datetime.fromtimestamp(epoch, dt.timezone.utc).strftime("%a %b %d %Y")
    requires = "\n".join(f"Requires: {need}" for need in RPM_REQUIRES)
    return f"""Name: canopy
Version: {build}
Release: 1
Summary: {SUMMARY}
License: {LICENSE}
URL: {HOMEPAGE}
{requires}
AutoReqProv: no
%global debug_package %{{nil}}
%global __os_install_post %{{nil}}
%global _build_id_links none

%description
{DETAILS}

%install
cp -a %{{tree}}/. %{{buildroot}}/

%files
%defattr(-,root,root,-)
/usr/bin/canopy
/usr/lib/canopy
/usr/share/applications/{DESKTOP}
/usr/share/metainfo/{METAINFO}
/usr/share/icons/hicolor/*/apps/{APP_ID}.png
/usr/share/doc/canopy

%changelog
* {changed} {MAINTAINER} - {build}-1
- Build {build}
"""


def rpm(source: Path, build: str, arch: str, epoch: int, scratch: Path, out: Path) -> Path:
    tree = scratch / "rpm"
    stage(source, tree, "rpm")
    settle(tree, epoch)
    spec = scratch / "canopy.spec"
    spec.write_text(rpm_spec(build, epoch), encoding="utf-8")
    run(
        ["rpmbuild", "-bb", "--quiet", "--target", f"{arch}-linux", "--define", f"_topdir {scratch / 'rpmbuild'}",
         "--define", f"tree {tree}", "--define", "_buildhost canopy.invalid",
         "--define", "use_source_date_epoch_as_buildtime 1",
         "--define", "clamp_mtime_to_source_date_epoch 1", spec],
        epoch,
    )
    built = list((scratch / "rpmbuild/RPMS").rglob("*.rpm"))
    if len(built) != 1:
        raise ValueError(f"rpmbuild made {len(built)} packages instead of one.")
    target = out / f"canopy-build-{build}-{arch}.rpm"
    shutil.copyfile(built[0], target)
    return target


def runtime(arch: str, scratch: Path) -> Path:
    """The AppImage runtime, checked against its pinned checksum."""
    target = scratch / f"runtime-{arch}"
    address = f"https://github.com/AppImage/type2-runtime/releases/download/{RUNTIME_RELEASE}/runtime-{arch}"
    with urllib.request.urlopen(address, timeout=60) as answer:
        target.write_bytes(answer.read())
    if sha256(target) != RUNTIME_SHA256[arch]:
        raise ValueError(f"{address} is not the file this script expects.")
    return target


def appimage(source: Path, build: str, arch: str, epoch: int, scratch: Path, out: Path) -> Path:
    tree = scratch / "appimage"
    stage(source, tree, "appimage")
    shutil.copyfile(source / DESKTOP, tree / DESKTOP)
    shutil.copyfile(ROOT / "assets/icon-256.png", tree / f"{APP_ID}.png")
    (tree / ".DirIcon").symlink_to(f"{APP_ID}.png")
    # git starts Canopy again to ask for a password: by its path inside the mounted image, which
    # stays mounted while Canopy runs.
    (tree / "AppRun").write_text('#!/bin/sh\nexec "${APPDIR:?}/usr/bin/canopy" "$@"\n', encoding="ascii")
    settle(tree, epoch)
    image = scratch / "image.squashfs"
    # The time comes from SOURCE_DATE_EPOCH; mksquashfs refuses the switches for it beside that.
    run(["mksquashfs", tree, image, "-root-owned", "-noappend", "-comp", "zstd", "-no-progress", "-quiet"], epoch)
    target = out / f"canopy-build-{build}-{arch}.AppImage"
    with target.open("wb") as joined:
        for part in (runtime(arch, scratch), image):
            with part.open("rb") as file:
                shutil.copyfileobj(file, joined)
    target.chmod(0o755)
    return target


def aur(archives: list[Path], out: Path) -> Path:
    """PKGBUILD of `canopy-bin`, which downloads the release archives, and its .SRCINFO."""
    sums = {}
    for archive in archives:
        name = re.fullmatch(r"canopy-build-([0-9]+)-(x86_64|aarch64)-unknown-linux-gnu\.tar\.gz", archive.name)
        if name is None:
            raise ValueError(f"{archive.name} is not a Linux release archive of Canopy.")
        sums[name[2]] = (name[1], sha256(archive))
    builds = {build for build, _ in sums.values()}
    if len(builds) != 1:
        raise ValueError("The archives are from different builds.")
    build = builds.pop()

    def address(arch: str, number: str) -> str:
        return f"{RELEASES}/canopy-build-{number}/canopy-build-{number}-{arch}-unknown-linux-gnu.tar.gz"

    arches = sorted(sums)
    needs = " ".join(f"'{need}'" for need in AUR_DEPENDS)
    lines = [
        "# Maintainer: NecturaLabs <support@necturalabs.com>",
        "pkgname=canopy-bin",
        f"pkgver={build}",
        "pkgrel=1",
        f"pkgdesc='{SUMMARY}'",
        "arch=(" + " ".join(f"'{arch}'" for arch in arches) + ")",
        f"url='{HOMEPAGE}'",
        "license=('MIT' 'Apache-2.0')",
        f"depends=({needs})",
        "provides=('canopy')",
        "conflicts=('canopy')",
        "options=('!strip' '!debug')",
    ]
    for arch in arches:
        lines.append(f"source_{arch}=(\"{address(arch, '${pkgver}')}\")")
        lines.append(f"sha256sums_{arch}=('{sums[arch][1]}')")
    lines += [
        "",
        "package() {",
        "    cd \"canopy-build-$pkgver-$CARCH-unknown-linux-gnu\"",
        "    install -Dm755 canopy \"$pkgdir/usr/bin/canopy\"",
        f"    install -Dm644 {DESKTOP} -t \"$pkgdir/usr/share/applications\"",
        f"    install -Dm644 {METAINFO} -t \"$pkgdir/usr/share/metainfo\"",
        f"    install -Dm644 {APP_ID}.png -t \"$pkgdir/usr/share/icons/hicolor/256x256/apps\"",
        "    install -Dm644 LICENSE -t \"$pkgdir/usr/share/licenses/$pkgname\"",
        "    install -Dm644 README.md legal/* -t \"$pkgdir/usr/share/doc/canopy\"",
        "    install -dm755 \"$pkgdir/usr/lib/canopy\"",
        "    echo aur > \"$pkgdir/usr/lib/canopy/package\"",
        "}",
        "",
    ]
    folder = out / "aur"
    folder.mkdir()
    (folder / "PKGBUILD").write_text("\n".join(lines), encoding="ascii")
    info = [
        "pkgbase = canopy-bin", f"\tpkgdesc = {SUMMARY}", f"\tpkgver = {build}", "\tpkgrel = 1",
        f"\turl = {HOMEPAGE}", *(f"\tarch = {arch}" for arch in arches), "\tlicense = MIT",
        "\tlicense = Apache-2.0", *(f"\tdepends = {need}" for need in AUR_DEPENDS),
        "\tprovides = canopy", "\tconflicts = canopy", "\toptions = !strip", "\toptions = !debug",
    ]
    for arch in arches:
        info += [f"\tsource_{arch} = {address(arch, build)}", f"\tsha256sums_{arch} = {sums[arch][1]}"]
    (folder / ".SRCINFO").write_text("\n".join([*info, "", "pkgname = canopy-bin", ""]), encoding="ascii")
    return folder


def main() -> None:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("archives", nargs="+", type=Path, help="canopy-build-N-<arch>-unknown-linux-gnu.tar.gz")
    parser.add_argument("--date", required=True, type=dt.date.fromisoformat, help="the release's date")
    parser.add_argument("--output", required=True, type=Path, help="an existing folder")
    parser.add_argument("--kind", action="append", choices=KINDS, help="only these (default: all)")
    args = parser.parse_args()
    epoch = int(dt.datetime.combine(args.date, dt.time(), tzinfo=dt.timezone.utc).timestamp())
    kinds = args.kind or KINDS
    try:
        if not args.output.is_dir():
            raise ValueError(f"{args.output} is not a folder.")
        for archive in args.archives:
            for kind, make in (("deb", deb), ("rpm", rpm), ("appimage", appimage)):
                if kind not in kinds:
                    continue
                with tempfile.TemporaryDirectory(prefix="canopy-package-") as directory:
                    scratch = Path(directory)
                    source, build, arch = unpack(archive, scratch)
                    print(make(source, build, arch, epoch, scratch, args.output))
        if "aur" in kinds:
            print(aur(args.archives, args.output))
    except (ValueError, OSError, tarfile.TarError, subprocess.CalledProcessError) as error:
        sys.exit(f"Could not make the packages: {error}")


if __name__ == "__main__":
    main()
