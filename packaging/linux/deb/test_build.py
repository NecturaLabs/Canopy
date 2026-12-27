"""Local package layout, dependency metadata, and output-safety tests."""

import argparse
import datetime as dt
import json
import os
from pathlib import Path
import shutil
import subprocess
import tempfile
import unittest
from unittest.mock import patch
import xml.etree.ElementTree as ET

import build


class DebTests(unittest.TestCase):
    def setUp(self):
        self.tmp = tempfile.TemporaryDirectory()
        self.addCleanup(self.tmp.cleanup)
        self.root = Path(self.tmp.name)
        self.binary = self.root / "test binary"
        self.binary.write_bytes(b"test package data\n")
        self.date = dt.date(2026, 12, 7)
        self.depends = "libc6 (>= 2.35), git (>= 1:2.30), libxkbcommon0, libgl1, libegl1, xdg-desktop-portal"

    def make(self, name, number="987"):
        scratch = self.root / name
        scratch.mkdir()
        staging = scratch / "tree"
        build.stage(build.ROOT, staging, self.binary, number, self.date, self.depends)
        return scratch, staging

    def test_package_layout_and_build_identity(self):
        _, tree = self.make("staging")
        self.assertEqual((tree / "usr/bin/canopy").read_bytes(), self.binary.read_bytes())
        self.assertEqual((tree / "usr/bin/canopy").stat().st_mode & 0o777, 0o755)
        desktop = tree / "usr/share/applications" / build.DESKTOP_FILE
        self.assertIn("Exec=canopy %F", desktop.read_text())
        metainfo = tree / "usr/share/metainfo" / build.METAINFO_FILE
        release = ET.parse(metainfo).find("./releases/release")
        self.assertIsNotNone(release)
        self.assertEqual(release.attrib, {"version": "987", "date": "2026-12-07"})
        for size in (64, 256, 512):
            self.assertTrue((tree / f"usr/share/icons/hicolor/{size}x{size}/apps/{build.APP_ID}.png").is_file())
        docs = tree / "usr/share/doc/canopy"
        self.assertEqual((docs / "copyright").read_bytes(), (docs / "LICENSE").read_bytes())
        for name in build.LEGAL_FILES:
            self.assertEqual((docs / "legal" / name).read_bytes(), (build.ROOT / "docs/legal" / name).read_bytes())
        self.assertEqual((docs / "README.md").read_bytes(), (build.ROOT / "README.md").read_bytes())
        self.assertEqual(sorted(p.name for p in (tree / "DEBIAN").iterdir()), ["control"])

    @unittest.skipUnless(shutil.which("dpkg-deb"), "requires dpkg-deb")
    def test_deb_is_reproducible_and_does_not_overwrite(self):
        first = self.root / "canopy 987.deb"
        second = self.root / "other 987.deb"
        for name, output in (("first", first), ("second", second)):
            scratch, tree = self.make(name)
            build.package(tree, output, self.date, scratch)
        self.assertEqual(first.read_bytes(), second.read_bytes())
        self.assertEqual(build.run(["dpkg-deb", "-f", first, "Package", "Architecture", "Version"]).splitlines(),
                         ["Package: canopy", "Architecture: amd64", "Version: 987"])
        self.assertEqual(build.run(["dpkg-deb", "-f", first, "Depends"]).strip(), self.depends)
        extracted = self.root / "extracted"
        subprocess.run(["dpkg-deb", "-x", first, extracted], check=True)
        self.assertEqual((extracted / "usr/bin/canopy").read_bytes(), self.binary.read_bytes())

        for target in (first, self.root / "dangling.deb"):
            if not target.exists():
                target.symlink_to("missing")
            scratch, tree = self.make("blocked-" + target.stem)
            with self.assertRaises(FileExistsError):
                build.package(tree, target, self.date, scratch)
        self.assertEqual(first.read_bytes(), second.read_bytes())
        self.assertEqual(os.readlink(self.root / "dangling.deb"), "missing")

    @unittest.skipUnless(shutil.which("dpkg"), "requires dpkg")
    def test_real_dependency_tool_is_required_to_find_a_glibc_dependency(self):
        with patch.object(build, "run", return_value="shlibs:Depends=libgcc-s1 (>= 3.0), libc6 (>= 2.38)\n"):
            deps = build.dependencies(self.binary, self.root)
        self.assertIn("libc6 (>= 2.38)", deps)
        self.assertIn("git (>= 1:2.30)", deps)
        self.assertIn("xdg-desktop-portal", deps)
        self.assertIn("libxi6", deps.split(", "))

        older = self.root / "older"
        older.mkdir()
        with patch.object(build, "run", return_value="shlibs:Depends=libc6 (>= 2.34)\n"):
            self.assertIn("libc6 (>= 2.35)", build.dependencies(self.binary, older))

        missing = self.root / "missing-metadata"
        missing.mkdir()
        with patch.object(build, "run", return_value=""):
            with self.assertRaisesRegex(ValueError, "glibc dependency"):
                build.dependencies(self.binary, missing)

    @unittest.skipUnless(shutil.which("dpkg"), "requires dpkg")
    def test_package_requires_libraries_the_display_backends_load_at_runtime(self):
        with patch.object(build, "run", return_value="shlibs:Depends=libc6 (>= 2.39), libxi6 (>= 2:1.7)\n"):
            dependencies = build.dependencies(self.binary, self.root).split(", ")
        for requirement in (
            "libx11-6", "libx11-xcb1", "libxcursor1", "libxkbcommon-x11-0",
            "libwayland-client0", "libwayland-egl1", "libgl1", "libegl1",
        ):
            with self.subTest(requirement=requirement):
                self.assertIn(requirement, dependencies)
        self.assertEqual([item for item in dependencies if item.startswith("libxi6")], ["libxi6 (>= 2:1.7)"])

    def test_build_overrides_an_inherited_update_feed(self):
        notes = self.root / "notes.md"
        notes.write_text("Fixture release notes.\n", encoding="utf-8")
        commit = "1" * 40
        args = argparse.Namespace(notes=notes, output=self.root / "test.deb", number="987",
                                  commit=commit, date=self.date)
        canned = ["amd64\n", json.dumps({"target_directory": str(self.root)}), "canopy build 987 (1111111)\n"]
        with patch.dict(os.environ, {"CANOPY_UPDATE_FEED": "inherited"}), \
             patch.object(build, "verify_source"), \
             patch.object(build, "run", side_effect=canned), \
             patch.object(build.subprocess, "run") as cargo, \
             patch.object(build, "dependencies", return_value=self.depends), \
             patch.object(build, "stage"), \
             patch.object(build, "package"):
            build.build(args)
        command = cargo.call_args.args[0]
        env = cargo.call_args.kwargs["env"]
        self.assertEqual(env["CANOPY_UPDATE_FEED"], "")
        self.assertEqual(env["CANOPY_BUILD_NUMBER"], "987")
        self.assertEqual(env["CANOPY_COMMIT"], commit)
        self.assertEqual(env["CANOPY_RELEASE_NOTES_FILE"], str(notes))
        self.assertIn("--locked", command)
        self.assertIn("--offline", command)
        self.assertIn("--release", command)
        self.assertIn(build.TARGET, command)

    def test_a_binary_of_another_build_is_refused(self):
        notes = self.root / "notes.md"
        notes.write_text("Fixture release notes.\n", encoding="utf-8")
        args = argparse.Namespace(notes=notes, output=self.root / "test.deb", number="987",
                                  commit="1" * 40, date=self.date)
        for version in ("canopy build 986 (1111111)\n", "canopy build 987 (2222222)\n"):
            canned = ["amd64\n", json.dumps({"target_directory": str(self.root)}), version]
            with patch.object(build, "verify_source"), \
                 patch.object(build, "run", side_effect=canned), \
                 patch.object(build.subprocess, "run"), \
                 patch.object(build, "package") as package:
                with self.assertRaisesRegex(ValueError, "did not identify itself"):
                    build.build(args)
            package.assert_not_called()

    def test_package_sets_owner_modes_and_times(self):
        scratch, tree = self.make("modes")
        (tree / "usr/share/doc/canopy/README.md").chmod(0o600)
        (tree / "usr/share/doc").chmod(0o700)
        seen = {}

        def dpkg(args, **_):
            self.assertIn("--root-owner-group", args)
            for path in [tree, *tree.rglob("*")]:
                info = path.stat()
                seen[str(path.relative_to(tree))] = (info.st_mode & 0o777, info.st_mtime)
            args[-1].write_bytes(b"deb")

        with patch.object(build.subprocess, "run", side_effect=dpkg):
            build.package(tree, self.root / "modes.deb", self.date, scratch)
        midnight = dt.datetime(2026, 12, 7, tzinfo=dt.timezone.utc).timestamp()
        self.assertEqual({time for _, time in seen.values()}, {midnight})
        self.assertEqual(seen["usr/bin/canopy"][0], 0o755)
        self.assertEqual(seen["usr/share/doc"][0], 0o755)
        self.assertEqual(seen["usr/share/doc/canopy/README.md"][0], 0o644)

    def test_source_checks_ignore_routing_overrides(self):
        with patch.dict(os.environ, {
            "GIT_DIR": "other", "GIT_WORK_TREE": "other", "GIT_INDEX_FILE": "elsewhere",
            "GIT_NAMESPACE": "another", "GIT_CONFIG_KEY_0": "core.worktree",
        }):
            env = build.source_environment()
        for name in ("GIT_DIR", "GIT_WORK_TREE", "GIT_INDEX_FILE", "GIT_NAMESPACE"):
            self.assertNotIn(name, env)
        self.assertEqual(env["GIT_OPTIONAL_LOCKS"], "0")
        self.assertEqual(env["GIT_CONFIG_KEY_0"], "core.fsmonitor")
        self.assertEqual(env["GIT_CONFIG_VALUE_0"], "false")

    def test_untagged_source_archive_is_not_enough(self):
        with self.assertRaisesRegex(ValueError, "Git checkout"):
            build.verify_source(self.root, "1" * 40, "987", build.source_environment())

    def test_source_checkout_checks_identity_and_dirty_state(self):
        (self.root / ".git").mkdir()
        commit = "1" * 40
        env = build.source_environment()
        head = [str(self.root) + "\n", commit + "\n"]
        with patch.object(build, "run", side_effect=[*head, commit + "\n", ""]) as git:
            build.verify_source(self.root, commit, "987", env)
        self.assertTrue(all(call.kwargs["env"] is env for call in git.call_args_list))
        with patch.object(build, "run", return_value=str(self.root.parent) + "\n"):
            with self.assertRaisesRegex(ValueError, "different source directory"):
                build.verify_source(self.root, commit, "987", env)
        with patch.object(build, "run", side_effect=[*head, "2" * 40 + "\n"]):
            with self.assertRaisesRegex(ValueError, "do not match"):
                build.verify_source(self.root, commit, "987", env)
        with patch.object(build, "run", side_effect=[*head, commit + "\n", " M tracked\n"]):
            with self.assertRaisesRegex(ValueError, "clean checkout"):
                build.verify_source(self.root, commit, "987", env)


if __name__ == "__main__":
    unittest.main()
