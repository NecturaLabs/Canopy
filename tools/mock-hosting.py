#!/usr/bin/env python3
"""Usage: tools/mock-hosting.py [port] [--gitlab] [--avatar-authors FILE] [--avatar-delay SECONDS]

A stand-in for the GitHub REST API with a few canned pull requests, so the pull request view can
be developed and screenshotted without a network or a token. Point Canopy at it with
CANOPY_HOSTING_API_BASE=http://127.0.0.1:<port> (development builds and --screenshot honour it).
Every repository gets the same pull requests. POST /graphql answers the request list's checks and
reviews (the rollup query) in GitHub's GraphQL shape; other POST/PUT/PATCH requests succeed and
are logged.
``--gitlab`` serves the same requests as read-only GitLab merge requests and counts detail loads.
``--avatar-authors`` reads a JSON object of commit IDs to fixture author emails. Unmapped commits
return no author picture when a mapping is supplied. ``--avatar-delay`` holds image replies
without holding the pull request routes.
"""
import argparse
import json
import re
import time
from datetime import datetime, timedelta, timezone
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from pathlib import Path
from threading import Lock
from urllib.parse import parse_qs, unquote, urlsplit

NOW = datetime.now(timezone.utc)


def ago(**kw):
    return (NOW - timedelta(**kw)).strftime("%Y-%m-%dT%H:%M:%SZ")


LABEL_COLOURS = {"ui": "FFF3AF", "enhancement": "203579", "security": "not-a-colour"}


def pull(number, title, user, head, base="main", draft=False, state="open", merged=None, labels=(), hours=1):
    repo = {"full_name": "NecturaLabs/demo"}
    return {
        "number": number, "title": title, "user": {"login": user}, "state": state,
        "draft": draft, "merged_at": merged,
        "head": {"ref": head, "sha": f"{number:040x}", "repo": repo},
        "base": {"ref": base, "sha": "0" * 40, "repo": repo},
        "created_at": ago(hours=hours + 30), "updated_at": ago(hours=hours),
        "html_url": f"https://github.com/NecturaLabs/demo/pull/{number}",
        "labels": [{"name": label, "color": LABEL_COLOURS.get(label)} for label in labels],
        "body": None, "mergeable": True, "commits": 3, "changed_files": 7,
        "additions": 214, "deletions": 38,
    }


PULLS = [
    pull(42, "Add dark mode toggle to the header", "lucia-ortega", "feature/dark-mode",
         labels=("ui", "enhancement"), hours=2),
    pull(41, "Rate-limit login attempts", "jonas-weber", "feature/auth", labels=("security",), hours=5),
    pull(39, "Draft: graph layout for octopus merges", "priya-raman", "feature/graph", draft=True, hours=26),
    pull(37, "Fix typo in README", "sam-okafor", "fix/typo", hours=50),
]
# The list's checks and reviews per pull request, as GitHub's GraphQL API answers them: the check
# rollup's state, the branch rules' review decision (null without required reviews) and the
# reviewers' latest verdicts. #42, the row Canopy selects first, agrees with the details this mock
# serves for every pull request (one check still running, approved).
ROLLUP = {
    42: {"comments": {"totalCount": 2}, "statusCheckRollup": {"state": "PENDING"}, "reviewDecision": "APPROVED",
         "latestOpinionatedReviews": {"nodes": [{"state": "APPROVED"}]}},
    41: {"comments": {"totalCount": 1}, "statusCheckRollup": {"state": "SUCCESS"}, "reviewDecision": "REVIEW_REQUIRED",
         "latestOpinionatedReviews": {"nodes": []}},
    39: {"comments": {"totalCount": 0}, "statusCheckRollup": None, "reviewDecision": None,
         "latestOpinionatedReviews": {"nodes": []}},
    37: {"statusCheckRollup": {"state": "FAILURE"}, "reviewDecision": None,
         "latestOpinionatedReviews": {"nodes": [{"state": "APPROVED"}, {"state": "CHANGES_REQUESTED"}]}},
}
BODY = """Adds a theme toggle to the header and remembers the choice.

### Changes
- New `ThemeToggle` component in the header
- Colour tokens moved to `tokens.css`
- Respects `prefers-color-scheme` on first visit

### Testing
- Manual check in Firefox and Chromium
- Unit tests for the token loader"""


class Handler(BaseHTTPRequestHandler):
    def reply(self, data, status=200):
        body = json.dumps(data).encode()
        self.send_response(status)
        self.send_header("Content-Type", "application/json")
        self.send_header("Content-Length", str(len(body)))
        self.end_headers()
        self.wfile.write(body)

    def do_GET(self):
        path = self.path.split("?")[0]
        parts = path.strip("/").split("/")
        if len(parts) == 4 and parts[3] == "commits":
            sha = parse_qs(urlsplit(self.path).query).get("sha", [""])[0]
            authors = self.server.avatar_authors
            email = authors.get(sha) if authors is not None else "maya.chen@example.com"
            if email is None:
                # What the providers send for a commit whose author has no account.
                return self.reply([{"sha": sha, "author": None, "committer": None,
                                    "commit": {"author": {"email": "nobody@example.invalid"},
                                               "committer": {"email": "nobody@example.invalid"}}}])
            picture = {"avatar_url": f"http://127.0.0.1:{self.server.server_port}/avatar.png"}
            return self.reply([{"sha": sha, "author": picture, "committer": picture,
                                "commit": {"author": {"email": email},
                                           "committer": {"email": email}}}])
        if path == "/avatar.png":
            if self.server.avatar_delay:
                self.log_message("holding avatar.png for %.1fs", self.server.avatar_delay)
                time.sleep(self.server.avatar_delay)
            # A bundled PNG fixture; never fetch a real person's picture for the demo.
            body = (Path(__file__).resolve().parent.parent / "assets" / "icon-512.png").read_bytes()
            self.send_response(200)
            self.send_header("Content-Type", "image/png")
            self.send_header("Content-Length", str(len(body)))
            self.end_headers()
            self.wfile.write(body)
            return
        if path == "/user":
            return self.reply({"login": "maya-chen"})
        if len(parts) == 4 and parts[3] == "pulls":
            return self.reply(PULLS)
        if len(parts) == 5 and parts[3] == "pulls":
            p = next((p for p in PULLS if p["number"] == int(parts[4])), None)
            if not p:
                return self.reply({"message": "Not Found"}, 404)
            return self.reply(dict(p, body=BODY, mergeable=not p["draft"]))
        if parts[-1] == "reviews":
            return self.reply([{"user": {"login": "maya-chen"}, "state": "APPROVED"},
                               {"user": {"login": "sam-okafor"}, "state": "COMMENTED"}])
        if parts[-1] == "comments":
            return self.reply([
                {"user": {"login": "sam-okafor"}, "body": "Looks great. Could the toggle remember the choice per device?", "created_at": ago(hours=3)},
                {"user": {"login": "lucia-ortega"}, "body": "Done in the latest commit: it uses local storage.", "created_at": ago(hours=2)},
            ])
        if parts[-1] == "check-runs":
            return self.reply({"check_runs": [
                {"name": "build (ubuntu)", "status": "completed", "conclusion": "success", "html_url": "https://example.invalid/1"},
                {"name": "test (ubuntu)", "status": "completed", "conclusion": "success", "html_url": "https://example.invalid/2"},
                {"name": "lint", "status": "in_progress", "conclusion": None, "html_url": "https://example.invalid/3"},
            ]})
        if parts[-1] == "status":
            return self.reply({"statuses": []})
        return self.reply({"message": "Not Found"}, 404)

    def do_POST(self):
        body = self.rfile.read(int(self.headers.get("Content-Length") or 0)).decode()
        self.log_message("%s", body)
        if self.path.split("?")[0] == "/graphql":
            return self.graphql(json.loads(body or "{}"))
        self.reply(dict(PULLS[0], number=43, title="Created from Canopy"), 201)

    def graphql(self, request):
        """The request list's rollup: `pN: pullRequest(number: N)` per listed pull request."""
        found, errors = {}, []
        for alias, number in re.findall(r"(p\d+): pullRequest\(number: (\d+)\)", request.get("query", "")):
            number = int(number)
            if number in ROLLUP:
                found[alias] = dict(ROLLUP[number], number=number)
            else:
                found[alias] = None
                errors.append({"type": "NOT_FOUND", "path": ["repository", alias],
                               "message": f"Could not resolve to a PullRequest with the number of {number}."})
        answer = {"data": {"repository": found}}
        if errors:
            answer["errors"] = errors
        self.reply(answer)

    do_PUT = do_PATCH = do_POST


def merge_request(pull_request, project, *, reads=None):
    """Translate the shared fixture into the fields used by GitLab's REST adapter."""
    iid = pull_request["number"]
    return {
        "iid": iid,
        "title": pull_request["title"],
        "author": {"username": pull_request["user"]["login"]},
        "state": "opened",
        "draft": pull_request["draft"],
        "source_branch": pull_request["head"]["ref"],
        "target_branch": pull_request["base"]["ref"],
        "created_at": pull_request["created_at"],
        "updated_at": pull_request["updated_at"],
        "web_url": f"https://gitlab.com/{project}/-/merge_requests/{iid}",
        "description": f"Fixture detail for request {iid}; load {reads}." if reads is not None else None,
        "detailed_merge_status": "mergeable",
        "changes_count": str(pull_request["changed_files"]),
        "sha": pull_request["head"]["sha"],
    }


class GitLabHandler(Handler):
    project_pattern = re.compile(r"/projects/([^/]+(?:/[^/]+)+)/merge_requests(?:/(\d+)(/notes|/approvals)?)?")
    counts = {}
    counts_lock = Lock()

    def do_GET(self):
        url = urlsplit(self.path)
        if url.path == "/user":
            return self.reply({"id": 1, "username": "canopy-fixture"})
        match = self.project_pattern.fullmatch(unquote(url.path))
        if not match:
            return self.reply({"message": "Not found"}, 404)
        project, iid, suffix = match.groups()
        if iid is None:
            states = parse_qs(url.query).get("state", ["opened"])
            return self.reply(
                [merge_request(pr, project) for pr in PULLS] if states[0] in {"opened", "all"} else []
            )
        pr = next((pr for pr in PULLS if str(pr["number"]) == iid), None)
        if not pr:
            return self.reply({"message": "Not found"}, 404)
        if suffix == "/approvals":
            return self.reply({"approved_by": []})
        if suffix == "/notes":
            return self.reply([])
        key = (project, iid)
        with self.counts_lock:
            reads = self.counts.get(key, 0) + 1
            self.counts[key] = reads
        return self.reply(merge_request(pr, project, reads=reads))

    def do_POST(self):
        self.rfile.read(int(self.headers.get("Content-Length") or 0))
        if urlsplit(self.path).path != "/graphql":
            return self.reply({"message": "This fixture is read-only"}, 405)
        return self.reply({"data": {"project": {"mergeRequests": {"nodes": []}}}})

    do_PUT = do_PATCH = do_POST


def main():
    parser = argparse.ArgumentParser(description="Local GitHub and GitLab API fixture")
    parser.add_argument("port", nargs="?", type=int, default=8787)
    parser.add_argument("--gitlab", action="store_true", help="serve the GitLab fixture")
    parser.add_argument("--avatar-authors", type=Path, help="JSON mapping of fixture commit IDs to emails")
    parser.add_argument("--avatar-delay", type=float, default=0, metavar="SECONDS",
                        help="delay image responses by up to 15 seconds")
    args = parser.parse_args()
    if not 0 <= args.avatar_delay <= 15:
        parser.error("--avatar-delay must be between 0 and 15 seconds")
    authors = None
    if args.avatar_authors:
        try:
            authors = json.loads(args.avatar_authors.read_text(encoding="utf-8"))
        except (OSError, ValueError) as error:
            parser.error(f"cannot read --avatar-authors: {error}")
        if not isinstance(authors, dict) or any(
            not re.fullmatch(r"(?:[0-9a-f]{40}|[0-9a-f]{64})", sha)
            or not isinstance(email, str) or not email.strip()
            for sha, email in authors.items()
        ):
            parser.error("--avatar-authors must map commit IDs to nonempty email strings")
    forge, handler = ("GitLab", GitLabHandler) if args.gitlab else ("GitHub", Handler)
    with ThreadingHTTPServer(("127.0.0.1", args.port), handler) as server:
        server.avatar_authors = authors
        server.avatar_delay = args.avatar_delay
        print(f"mock {forge} API on http://127.0.0.1:{server.server_port}", flush=True)
        server.serve_forever()


if __name__ == "__main__":
    main()
