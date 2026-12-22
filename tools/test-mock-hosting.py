#!/usr/bin/env python3
"""Exercise the local mock's default and mapped avatar responses (no live provider)."""

import json
from pathlib import Path
import runpy
import subprocess
import sys
import tempfile
from threading import Thread
import unittest
from urllib.request import ProxyHandler, build_opener


SCRIPT = Path(__file__).with_name("mock-hosting.py")
MOCK = runpy.run_path(str(SCRIPT))
FIRST = "a" * 40
SECOND = "b" * 40
THIRD = "c" * 40


class AvatarFixtures(unittest.TestCase):
    def call(self, authors, visit):
        with MOCK["ThreadingHTTPServer"](("127.0.0.1", 0), MOCK["Handler"]) as server:
            server.avatar_authors = authors
            server.avatar_delay = 0
            thread = Thread(target=server.serve_forever)
            thread.start()
            opener = build_opener(ProxyHandler({}))

            def get(path):
                with opener.open(f"http://127.0.0.1:{server.server_port}{path}", timeout=3) as result:
                    return result.headers["Content-Type"], result.read()

            try:
                visit(get)
            finally:
                server.shutdown()
                thread.join()

    def test_default_keeps_the_demo_picture(self):
        def visit(get):
            _, body = get(f"/repos/acme/demo/commits?sha={FIRST}")
            (commit,) = json.loads(body)
            self.assertEqual(commit["commit"]["author"]["email"], "maya.chen@example.com")
            self.assertEqual(commit["sha"], FIRST)
            kind, image = get("/avatar.png")
            self.assertEqual(kind, "image/png")
            self.assertTrue(image.startswith(b"\x89PNG\r\n\x1a\n"))

        self.call(None, visit)

    def test_mapped_authors_are_independent_and_unmapped_commits_have_no_picture(self):
        authors = {FIRST: "alpha@example.invalid", SECOND: "beta@example.invalid"}

        def visit(get):
            for sha, expected in authors.items():
                _, body = get(f"/repos/acme/demo/commits?sha={sha}")
                (commit,) = json.loads(body)
                self.assertEqual(commit["commit"]["author"]["email"], expected)
                self.assertEqual(commit["sha"], sha)
            _, body = get(f"/repos/acme/demo/commits?sha={THIRD}")
            (commit,) = json.loads(body)
            self.assertEqual(commit["sha"], THIRD)
            self.assertIsNone(commit["author"])
            self.assertIsNone(commit["committer"])
            _, body = get("/repos/acme/demo/pulls")
            self.assertEqual([entry["number"] for entry in json.loads(body)], [42, 41, 39, 37])

        self.call(authors, visit)

    def test_invalid_fixture_options_exit_without_serving(self):
        with tempfile.TemporaryDirectory() as temporary:
            path = Path(temporary) / "bad.json"
            path.write_text(json.dumps({"wrong-commit-id": "fixture@example.invalid"}), encoding="utf-8")
            for options, problem in [
                (["--avatar-authors", str(path)], "must map commit IDs"),
                (["--avatar-delay", "nan"], "between 0 and 15 seconds"),
            ]:
                result = subprocess.run(
                    [sys.executable, str(SCRIPT), "0", *options],
                    capture_output=True, text=True, timeout=3, check=False,
                )
                self.assertEqual(result.returncode, 2, result.stderr)
                self.assertIn(problem, result.stderr)


if __name__ == "__main__":
    unittest.main()
