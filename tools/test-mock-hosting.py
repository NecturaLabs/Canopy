#!/usr/bin/env python3
"""Exercise the local mock's author pictures, and what it remembers of writes (no live provider)."""

import json
from pathlib import Path
import runpy
import subprocess
import sys
import tempfile
from threading import Thread
import unittest
from urllib.error import HTTPError
from urllib.request import ProxyHandler, Request, build_opener


SCRIPT = Path(__file__).with_name("mock-hosting.py")
MOCK = runpy.run_path(str(SCRIPT))
FIRST = "a" * 40
SECOND = "b" * 40
THIRD = "c" * 40


class AvatarFixtures(unittest.TestCase):
    def call(self, authors, visit):
        with MOCK["MockServer"](("127.0.0.1", 0), MOCK["Handler"]) as server:
            server.avatar_authors = authors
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


class Writes(unittest.TestCase):
    """What Canopy's actions change is what later reads return, in the project they were sent to."""

    def serve(self, handler, visit):
        class Quiet(MOCK[handler]):
            def log_message(self, *_):
                pass

        with MOCK["MockServer"](("127.0.0.1", 0), Quiet) as server:
            thread = Thread(target=server.serve_forever)
            thread.start()
            opener = build_opener(ProxyHandler({}))

            def call(method, path, body=None):
                data = None if body is None else json.dumps(body).encode()
                request = Request(f"http://127.0.0.1:{server.server_port}{path}", data=data, method=method)
                try:
                    with opener.open(request, timeout=3) as result:
                        return result.status, json.loads(result.read())
                except HTTPError as refused:
                    with refused:
                        return refused.code, json.loads(refused.read())

            try:
                visit(call)
            finally:
                server.shutdown()
                thread.join()

    def test_github_remembers_every_action(self):
        def visit(call):
            repo = "/repos/acme/demo"
            self.assertEqual(call("POST", f"{repo}/issues/41/comments", {"body": "Checked"})[0], 201)
            self.assertEqual(call("GET", f"{repo}/issues/41/comments")[1][-1]["body"], "Checked")
            call("POST", f"{repo}/pulls/41/reviews", {"event": "APPROVE"})
            self.assertEqual(call("GET", f"{repo}/pulls/41/reviews")[1][-1]["state"], "APPROVED")
            query = {"query": "p41: pullRequest(number: 41)", "variables": {"owner": "acme", "name": "demo"}}
            rollup = call("POST", "/graphql", query)[1]["data"]["repository"]["p41"]
            self.assertEqual((rollup["reviewDecision"], rollup["comments"]["totalCount"]), ("APPROVED", 3))
            call("PATCH", f"{repo}/pulls/41", {"state": "closed"})
            self.assertNotIn(41, [p["number"] for p in call("GET", f"{repo}/pulls?state=open")[1]])
            self.assertEqual([p["number"] for p in call("GET", f"{repo}/pulls?state=closed")[1]], [41])
            call("PATCH", f"{repo}/pulls/41", {"state": "open"})
            head = call("GET", f"{repo}/pulls/41")[1]["head"]["sha"]
            self.assertEqual(call("PUT", f"{repo}/pulls/41/merge", {"sha": "0" * 40})[0], 409)
            self.assertEqual(call("PUT", f"{repo}/pulls/41/merge", {"sha": head})[0], 200)
            merged = call("GET", f"{repo}/pulls/41")[1]
            self.assertEqual((merged["state"], bool(merged["merged_at"])), ("closed", True))
            made = {"title": "New", "head": "topic", "base": "main", "body": "Why", "draft": False}
            status, created = call("POST", f"{repo}/pulls", made)
            self.assertEqual((status, created["number"]), (201, 43))
            self.assertEqual(call("GET", f"{repo}/pulls/43")[1]["body"], "Why")
            about = call("GET", repo)[1]
            self.assertEqual((about["full_name"], about["open_issues_count"]), ("acme/demo", 17 + 4))
            self.assertEqual(len(call("GET", f"{repo}/pulls?state=open&per_page=1")[1]), 1)
            # Another repository keeps its own requests.
            other = call("GET", "/repos/acme/other/pulls/41")[1]
            self.assertEqual((other["state"], other["merged_at"]), ("open", None))
            self.assertEqual(call("GET", f"{repo}/pulls/999")[0], 404)

        self.serve("Handler", visit)

    def test_the_accounts_lists_have_their_own_rows_and_pages(self):
        def github(call):
            own = "/user/repos?affiliation=owner&visibility=all&per_page=100&page="
            self.assertEqual([len(call("GET", f"{own}{n}")[1]) for n in (1, 2)], [100, 20])
            shared = call("GET", "/user/repos?affiliation=organization_member&visibility=all&per_page=100&page=1")[1]
            self.assertEqual({row["full_name"].split("/")[0] for row in shared}, {"demo-org"})
            self.assertEqual(len(call("GET", "/user/starred?per_page=100&page=1")[1]), 2)

        def gitlab(call):
            own = call("GET", "/users/canopy-fixture/projects?per_page=100&page=2")[1]
            self.assertEqual(len(own), 20)
            self.assertEqual(len(call("GET", "/projects?membership=true&per_page=100&page=2")[1]), 23)
            self.assertEqual(len(call("GET", "/projects?starred=true&per_page=100&page=1")[1]), 2)

        self.serve("Handler", github)
        self.serve("GitLabHandler", gitlab)

    def test_a_repository_is_created_once_for_its_owner(self):
        def github(call):
            self.assertEqual([o["login"] for o in call("GET", "/user/orgs")[1]], ["demo-org", "tide-lab"])
            status, made = call("POST", "/orgs/demo-org/repos", {"name": "new", "private": True})
            self.assertEqual((status, made["full_name"], made["private"]), (201, "demo-org/new", True))
            self.assertEqual(call("POST", "/orgs/demo-org/repos", {"name": "NEW"})[0], 422)
            self.assertEqual(call("POST", "/user/repos", {"name": "new"})[1]["full_name"], "maya-chen/new")
            self.assertEqual(call("POST", "/orgs/tide-lab/repos", {"name": "new"})[0], 403)

        def gitlab(call):
            group = call("GET", "/groups?min_access_level=30")[1][1]
            body = {"name": "new", "path": "new", "visibility": "internal", "namespace_id": group["id"]}
            status, made = call("POST", "/projects", body)
            self.assertEqual((status, made["path_with_namespace"]), (201, "demo-group/tools/new"))
            self.assertEqual(call("POST", "/projects", body)[0], 422)

        self.serve("Handler", github)
        self.serve("GitLabHandler", gitlab)

    def test_gitlab_remembers_every_action(self):
        def visit(call):
            path = "/projects/acme%2Fteam%2Fdemo/merge_requests"
            self.assertEqual(call("POST", f"{path}/41/notes", {"body": "Checked"})[0], 201)
            self.assertEqual(call("GET", f"{path}/41/notes?sort=asc")[1][-1]["body"], "Checked")
            call("POST", f"{path}/41/approve")
            approvers = [a["user"]["username"] for a in call("GET", f"{path}/41/approvals")[1]["approved_by"]]
            self.assertEqual(approvers, ["maya-chen"])
            call("PUT", f"{path}/41", {"state_event": "close"})
            self.assertEqual([m["iid"] for m in call("GET", f"{path}?state=closed")[1]], [41])
            call("PUT", f"{path}/41", {"state_event": "reopen"})
            first = call("GET", f"{path}/41")[1]
            self.assertIn("load 1", first["description"])
            self.assertEqual(call("PUT", f"{path}/41/merge", {"sha": first["sha"]})[0], 200)
            self.assertEqual(call("GET", f"{path}/41")[1]["state"], "merged")
            self.assertEqual([m["iid"] for m in call("GET", f"{path}?state=merged")[1]], [41])
            project = call("GET", "/projects/acme%2Fteam%2Fdemo?license=true")[1]
            self.assertEqual((project["path_with_namespace"], project["visibility"]), ("acme/team/demo", "internal"))
            self.assertEqual(max(call("GET", "/projects/acme%2Fteam%2Fdemo/languages")[1].items(), key=lambda i: i[1])[0], "Rust")
            other = call("GET", "/projects/acme%2Fother/merge_requests/41")[1]
            self.assertEqual(other["state"], "opened")

        self.serve("GitLabHandler", visit)


if __name__ == "__main__":
    unittest.main()
