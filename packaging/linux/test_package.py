"""Layout, metadata and safety of the Linux packages, from a small made-up release archive."""

import hashlib
import io
from pathlib import Path
import shutil
import subprocess
import tarfile
import tempfile
import unittest
from unittest.mock import patch

import package

EPOCH = 1_798_000_000


class PackageTests(unittest.TestCase):
    def setUp(self):
        self.tmp = tempfile.TemporaryDirectory()
        self.addCleanup(self.tmp.cleanup)
        self.root = Path(self.tmp.name)
        self.out = self.root / "out"
        self.out.mkdir()

    def archive(self, build="987", arch="x86_64", extra=()):
        name = f"canopy-build-{build}-{arch}-unknown-linux-gnu"
        path = self.root / f"{name}.tar.gz"
        files = {
            "canopy": b"#!/bin/sh\necho canopy\n", "README.md": b"readme", "LICENSE": b"licence",
            package.DESKTOP: b"[Desktop Entry]\n", package.METAINFO: b"<component/>",
            f"{package.APP_ID}.png": b"png", "legal/privacy-policy.md": b"privacy",
        }
        with tarfile.open(path, "w:gz") as tar:
            for file, data in files.items():
                info = tarfile.TarInfo(f"{name}/{file}")
                info.size = len(data)
                info.mode = 0o755 if file == "canopy" else 0o600
                tar.addfile(info, io.BytesIO(data))
            for info in extra:
                tar.addfile(info)
        return path

    def unpacked(self, name="scratch", **options):
        scratch = self.root / name
        scratch.mkdir()
        return package.unpack(self.archive(**options), scratch), scratch

    def test_every_package_has_the_program_its_files_and_the_marker(self):
        (source, build, arch), _ = self.unpacked()
        self.assertEqual((build, arch), ("987", "x86_64"))
        for kind in ("deb", "rpm", "appimage"):
            tree = self.root / f"tree-{kind}"
            package.stage(source, tree, kind)
            package.settle(tree, EPOCH)
            self.assertEqual((tree / "usr/lib/canopy/package").read_text(), f"{kind}\n")
            self.assertEqual((tree / "usr/bin/canopy").stat().st_mode & 0o777, 0o755)
            self.assertEqual((tree / "usr/share/doc/canopy/legal/privacy-policy.md").stat().st_mode & 0o777, 0o644)
            for size in (64, 256, 512):
                icon = tree / f"usr/share/icons/hicolor/{size}x{size}/apps/{package.APP_ID}.png"
                self.assertEqual(icon.read_bytes(), (package.ROOT / f"assets/icon-{size}.png").read_bytes())
            self.assertEqual({path.stat().st_mtime for path in tree.rglob("*")}, {EPOCH})
            self.assertEqual((tree / "usr/share/doc/canopy/copyright").exists(), kind == "deb")

    @unittest.skipUnless(shutil.which("dpkg-deb"), "requires dpkg-deb")
    def test_a_deb_is_the_same_every_time_and_names_what_it_needs(self):
        made = []
        for name in ("one", "two"):
            (source, build, arch), scratch = self.unpacked(name)
            out = self.root / f"out-{name}"
            out.mkdir()
            made.append(package.deb(source, build, arch, EPOCH, scratch, out))
        self.assertEqual(made[0].name, "canopy-build-987-amd64.deb")
        self.assertEqual(made[0].read_bytes(), made[1].read_bytes())
        fields = subprocess.run(["dpkg-deb", "-f", made[0]], check=True, capture_output=True, text=True).stdout
        self.assertIn("Version: 987\n", fields)
        self.assertIn("git (>= 1:2.30)", fields)
        self.assertIn("libc6 (>= 2.35)", fields)

    def test_the_rpm_leaves_the_program_alone(self):
        spec = package.rpm_spec("987", EPOCH)
        self.assertIn("%global __os_install_post %{nil}", spec)
        self.assertIn("Requires: git-core >= 2.30", spec)
        self.assertIn("Version: 987", spec)

    def test_only_a_release_archive_is_taken(self):
        for name in ("canopy.tar.gz", "canopy-build-012-x86_64-unknown-linux-gnu.tar.gz",
                     "canopy-build-987-x86_64-apple-darwin.tar.gz"):
            path = self.root / name
            path.write_bytes(b"")
            with self.assertRaisesRegex(ValueError, "not a Linux release archive"):
                package.unpack(path, self.root)

    def test_an_archive_that_leaves_its_folder_is_refused(self):
        for name, link in (("../outside", None), ("canopy-build-987-x86_64-unknown-linux-gnu/link", "/etc/passwd")):
            info = tarfile.TarInfo(name)
            if link:
                info.type, info.linkname = tarfile.SYMTYPE, link
            path = self.archive(extra=[info])
            scratch = self.root / hashlib.sha256(name.encode()).hexdigest()[:8]
            scratch.mkdir()
            with self.assertRaises(tarfile.TarError):
                package.unpack(path, scratch)
            self.assertFalse((self.root / "outside").exists())

    def test_an_unexpected_appimage_runtime_is_refused(self):
        with patch.object(package.urllib.request, "urlopen", return_value=io.BytesIO(b"other")):
            with self.assertRaisesRegex(ValueError, "not the file"):
                package.runtime("x86_64", self.root)

    def test_the_aur_recipe_checks_what_it_downloads(self):
        archives = [self.archive(), self.archive(arch="aarch64")]
        folder = package.aur(archives, self.out)
        recipe = (folder / "PKGBUILD").read_text()
        info = (folder / ".SRCINFO").read_text()
        for path, arch in zip(archives, ("x86_64", "aarch64")):
            digest = hashlib.sha256(path.read_bytes()).hexdigest()
            self.assertIn(f"sha256sums_{arch}=('{digest}')", recipe)
            self.assertIn(f"\tsha256sums_{arch} = {digest}", info)
        self.assertIn('echo aur > "$pkgdir/usr/lib/canopy/package"', recipe)
        self.assertEqual(subprocess.run(["bash", "-n", folder / "PKGBUILD"], check=False).returncode, 0)
        other = self.archive(build="988", arch="aarch64")
        with self.assertRaisesRegex(ValueError, "different builds"):
            package.aur([archives[0], other], self.out)


if __name__ == "__main__":
    unittest.main()
