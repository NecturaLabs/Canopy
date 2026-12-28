#!/usr/bin/env python3
"""Usage: tools/mock-hosting.py [port] [--gitlab] [--avatar-authors FILE] [--avatar-delay SECONDS]

A stand-in for the GitHub REST API with a few canned pull requests, so the pull request view can
be developed and screenshotted without a network or a token. Point Canopy at it with
CANOPY_HOSTING_API_BASE=http://127.0.0.1:<port> (development builds and --screenshot honour it).
The account's own, shared and starred repositories are listed, 120 of its own so that there is a
second page. It may create repositories for itself, and for an organization or group; creating one that
exists is refused. Every repository starts with the same pull requests and keeps its own copy: creating, commenting,
approving, closing, reopening and merging change what later reads return, until the mock stops.
POST /graphql answers the request list's checks and reviews (the rollup query) in GitHub's GraphQL
shape. Writes are logged with their body.
``--gitlab`` serves the same requests as GitLab merge requests and numbers each detail load.
``--avatar-authors`` reads a JSON object of commit IDs to fixture author emails. Unmapped commits
return no author picture when a mapping is supplied. ``--avatar-delay`` holds image replies
without holding the pull request routes.
"""
import argparse
import copy
import json
import re
import time
from datetime import datetime, timedelta, timezone
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from pathlib import Path
from threading import RLock
from urllib.parse import parse_qs, quote, unquote, urlencode, urlsplit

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
    41: {"comments": {"totalCount": 2}, "statusCheckRollup": {"state": "SUCCESS"}, "reviewDecision": "REVIEW_REQUIRED",
         "latestOpinionatedReviews": {"nodes": []}},
    39: {"comments": {"totalCount": 2}, "statusCheckRollup": None, "reviewDecision": None,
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


VIEWER = "maya-chen"
ORGANIZATIONS = ["demo-org", "tide-lab"]
GROUPS = {11: "demo-group", 12: "demo-group/tools"}


def listed(owner, name, visibility, fork=False):
    """A repository in the words of both providers."""
    origin = {"path_with_namespace": f"upstream/{name}"} if fork else None
    row = {"full_name": f"{owner}/{name}", "path_with_namespace": f"{owner}/{name}", "visibility": visibility, "fork": fork}
    return {**row, "forked_from_project": origin} if origin else row


SHARED = [("demo-org", "harbor", "private", False), ("demo-org", "tide-tables", "internal", False),
          ("demo-org", "chart-viewer", "public", True)]
STARRED = [("someone", "tiny-weather", "public", True), ("demo-org", "tide-tables", "internal", False)]


def account_lists(viewer):
    """The account's own, shared and starred repositories."""
    own = [listed(viewer, f"notes-{n:03}", "public" if n % 3 == 0 else "private", n % 10 == 0) for n in range(1, 121)]
    return own, [listed(*row) for row in SHARED], [listed(*row) for row in STARRED]


ABOUT = {"description": "A paste service with a small API and a dark theme", "topics": ["paste", "rust", "self-hosted"]}


class Refused(Exception):
    """A write the provider would refuse, with its status and message."""

    def __init__(self, status, message):
        super().__init__(message)
        self.status, self.message = status, message


class Project:
    """One repository's requests and what was done to them."""

    def __init__(self):
        self.pulls = copy.deepcopy(PULLS)
        self.reviews = {p["number"]: [(VIEWER, "APPROVED"), ("sam-okafor", "COMMENTED")] for p in self.pulls}
        self.comments = {p["number"]: [
            ("sam-okafor", "Looks great. Could the toggle remember the choice per device?", ago(hours=3)),
            ("lucia-ortega", "Done in the latest commit: it uses local storage.", ago(hours=2)),
        ] for p in self.pulls}
        self.rollup = copy.deepcopy(ROLLUP)
        self.reads = {}

    def pull(self, number):
        found = next((p for p in self.pulls if p["number"] == number), None)
        if found is None:
            raise Refused(404, "Not Found")
        return found

    def listed(self, state):
        """The requests in `state` (open, closed, all), most recently updated first."""
        rows = [p for p in self.pulls if state == "all" or p["state"] == state]
        return sorted(rows, key=lambda p: p["updated_at"], reverse=True)

    def touch(self, pull):
        pull["updated_at"] = datetime.now(timezone.utc).strftime("%Y-%m-%dT%H:%M:%SZ")

    def create(self, title, head, base, body, draft):
        if not title or not head or not base:
            raise Refused(422, "Validation Failed: title, head and base are required")
        number = max(p["number"] for p in self.pulls) + 1
        made = pull(number, title, VIEWER, head, base=base, draft=bool(draft))
        made["body"] = body
        self.touch(made)
        self.pulls.append(made)
        self.reviews[number], self.comments[number] = [], []
        self.rollup[number] = {"comments": {"totalCount": 0}, "statusCheckRollup": None, "reviewDecision": None,
                               "latestOpinionatedReviews": {"nodes": []}}
        return made

    def comment(self, number, body):
        pull = self.pull(number)
        if not body:
            raise Refused(422, "Validation Failed: body is required")
        self.touch(pull)
        self.comments[number].append((VIEWER, body, pull["updated_at"]))
        self.rollup[number]["comments"] = {"totalCount": len(self.comments[number])}

    def approve(self, number):
        pull = self.pull(number)
        self.touch(pull)
        self.reviews[number].append((VIEWER, "APPROVED"))
        self.rollup[number]["reviewDecision"] = "APPROVED"

    def set_open(self, number, is_open):
        pull = self.pull(number)
        if pull["merged_at"]:
            raise Refused(422, "Validation Failed: a merged request cannot be reopened or closed")
        pull["state"] = "open" if is_open else "closed"
        self.touch(pull)

    def merge(self, number, sha):
        pull = self.pull(number)
        if pull["state"] != "open" or pull["draft"]:
            raise Refused(405, "Pull Request is not mergeable")
        if sha and sha != pull["head"]["sha"]:
            raise Refused(409, "Head branch was modified. Review and try the merge again.")
        pull["state"] = "closed"
        self.touch(pull)
        pull["merged_at"] = pull["updated_at"]


class MockServer(ThreadingHTTPServer):
    """The fixture's state, one project per path, shared by the request threads."""

    def __init__(self, address, handler):
        super().__init__(address, handler)
        self.avatar_authors = None
        self.avatar_delay = 0
        self.lock = RLock()
        self.projects = {}
        self.created = {}

    def create_repository(self, path, visibility):
        """Records a new repository, or refuses the name as the providers do."""
        name = path.rsplit("/", 1)[-1]
        if not re.fullmatch(r"[A-Za-z0-9._-]+", name):
            raise Refused(422, "Repository creation failed.: name is invalid")
        if path.lower() in self.created:
            raise Refused(422, "Repository creation failed.: name already exists on this account")
        self.created[path.lower()] = {"path": path, "visibility": visibility}

    def project(self, path):
        return self.projects.setdefault(path.lower(), Project())


class Handler(BaseHTTPRequestHandler):
    def parse_request(self):
        """Also answers under a self-hosted instance's API root, where its CLI looks."""
        parsed = super().parse_request()
        if parsed:
            self.path = re.sub(r"^/api/(v[34]|(?=graphql))/?", "/", self.path)
        return parsed

    def reply(self, data, status=200, headers=()):
        body = json.dumps(data).encode()
        self.send_response(status)
        for name, value in headers:
            self.send_header(name, value)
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
            return self.reply({"login": VIEWER})
        if path in {"/user/repos", "/user/starred"}:
            own, shared, starred = account_lists(VIEWER)
            affiliation = parse_qs(urlsplit(self.path).query).get("affiliation", [""])[0]
            rows = starred if path.endswith("starred") else shared if affiliation == "organization_member" else own
            return self.answer(self.page, rows, path)
        if path == "/user/orgs":
            return self.reply([{"login": name} for name in ORGANIZATIONS])
        if len(parts) == 3 and parts[0] == "repos":
            return self.answer(self.read_repository, "/".join(parts[1:3]))
        if len(parts) >= 4 and parts[0] == "repos" and parts[3] in {"pulls", "issues"}:
            return self.answer(self.read_requests, "/".join(parts[1:3]), parts[4:])
        if parts[-1] == "check-runs":
            return self.reply({"check_runs": [
                {"name": "build (ubuntu)", "status": "completed", "conclusion": "success", "html_url": "https://example.invalid/1"},
                {"name": "test (ubuntu)", "status": "completed", "conclusion": "success", "html_url": "https://example.invalid/2"},
                {"name": "lint", "status": "in_progress", "conclusion": None, "html_url": "https://example.invalid/3"},
            ]})
        if parts[-1] == "status":
            return self.reply({"statuses": []})
        return self.reply({"message": "Not Found"}, 404)

    def answer(self, handle, *args):
        """Replies with what `handle` returns (data, data and a status, or those and headers) or the
        refusal it raises."""
        headers = ()
        try:
            with self.server.lock:
                result = handle(*args)
                data, status, *rest = result if isinstance(result, tuple) else (result, 200)
                headers = rest[0] if rest else ()
                # A copy: another request may change the project once the lock is gone.
                data = copy.deepcopy(data)
        except Refused as refused:
            data, status = {"message": refused.message}, refused.status
        self.reply(data, status, headers)

    def page(self, rows, base):
        """The page of `rows` the query asks for, with GitHub's links and GitLab's totals."""
        query = parse_qs(urlsplit(self.path).query)
        size, number = (int(query.get(key, [default])[0]) for key, default in (("per_page", "100"), ("page", "1")))
        last = max(1, -(-len(rows) // size))
        kept = [(k, v[0]) for k, v in query.items() if k != "page"]
        address = f"http://127.0.0.1:{self.server.server_port}{base}?{urlencode(kept)}"
        links = [f'<{address}&page={to}>; rel="{rel}"' for rel, to in (("next", number + 1), ("last", last))
                 if number < last]
        headers = [("X-Total", str(len(rows))), ("X-Next-Page", str(number + 1) if number < last else "")]
        if links:
            headers.append(("Link", ", ".join(links)))
        return rows[(number - 1) * size:number * size], 200, headers

    def read_repository(self, repo):
        """What GitHub says about one repository; its issue count holds the pull requests too."""
        requests = len(self.server.project(repo).listed("open"))
        return {"id": 7, "full_name": repo, "description": ABOUT["description"], "topics": ABOUT["topics"],
                "visibility": "public", "private": False, "archived": False, "fork": True,
                "parent": {"full_name": "upstream-org/demo"}, "stargazers_count": 2310, "forks_count": 1,
                "subscribers_count": 48, "has_issues": True, "open_issues_count": 17 + requests,
                "default_branch": "main", "license": {"name": "MIT License", "spdx_id": "MIT"},
                "language": "Rust", "pushed_at": ago(hours=3)}

    def read_requests(self, repo, rest):
        """`/pulls`, `/pulls/N`, `/pulls/N/reviews` and `/issues/N/comments` of one repository."""
        project = self.server.project(repo)
        if not rest:
            state = parse_qs(urlsplit(self.path).query).get("state", ["open"])[0]
            return self.page(project.listed(state), f"/repos/{repo}/pulls")
        number = request_number(rest[0])
        found = project.pull(number)
        if rest[1:] == ["reviews"]:
            return [{"user": {"login": who}, "state": state} for who, state in project.reviews[number]]
        if rest[1:] == ["comments"]:
            return [{"user": {"login": who}, "body": body, "created_at": at}
                    for who, body, at in project.comments[number]]
        if rest[1:]:
            raise Refused(404, "Not Found")
        body = BODY if found["body"] is None else found["body"]
        return dict(found, body=body, mergeable=found["state"] == "open" and not found["draft"])

    def body(self):
        text = self.rfile.read(int(self.headers.get("Content-Length") or 0)).decode()
        self.log_message("%s", text)
        return json.loads(text or "{}")

    def do_POST(self):
        body = self.body()
        if self.path.split("?")[0] == "/graphql":
            return self.answer(self.graphql, body)
        self.answer(self.write, body)

    def write(self, body):
        """The writes Canopy sends: create, merge, close, reopen, comment and approve."""
        parts = self.path.split("?")[0].strip("/").split("/")
        if self.command == "POST" and (parts == ["user", "repos"] or (parts[0], parts[2:]) == ("orgs", ["repos"])):
            owner = VIEWER if parts[0] == "user" else parts[1]
            if owner == "tide-lab":
                raise Refused(403, "You need admin access to the organization before adding a repository to it.")
            path, private = f"{owner}/{body.get('name')}", body.get("private") is not False
            self.server.create_repository(path, "private" if private else "public")
            return {"id": 8, "full_name": path, "private": private}, 201
        if len(parts) < 4 or parts[0] != "repos":
            raise Refused(404, "Not Found")
        project, rest = self.server.project("/".join(parts[1:3])), parts[3:]
        if self.command == "POST" and rest == ["pulls"]:
            return project.create(body.get("title"), body.get("head"), body.get("base"),
                                  body.get("body"), body.get("draft")), 201
        if len(rest) < 2 or rest[0] not in {"pulls", "issues"}:
            raise Refused(404, "Not Found")
        number, action = request_number(rest[1]), (self.command, rest[0], *rest[2:])
        if action == ("PATCH", "pulls"):
            project.set_open(number, body.get("state") == "open")
            return project.pull(number)
        if action == ("PUT", "pulls", "merge"):
            project.merge(number, body.get("sha"))
            return {"merged": True}
        if action == ("POST", "issues", "comments"):
            project.comment(number, body.get("body"))
            return {}, 201
        if action == ("POST", "pulls", "reviews") and body.get("event") == "APPROVE":
            project.approve(number)
            return {}
        raise Refused(404, "Not Found")

    def graphql(self, request):
        """The request list's rollup: `pN: pullRequest(number: N)` per listed pull request."""
        variables = request.get("variables") or {}
        rollup = self.server.project(f"{variables.get('owner')}/{variables.get('name')}").rollup
        found, errors = {}, []
        for alias, number in re.findall(r"(p\d+): pullRequest\(number: (\d+)\)", request.get("query", "")):
            number = int(number)
            if number in rollup:
                found[alias] = dict(rollup[number], number=number)
            else:
                found[alias] = None
                errors.append({"type": "NOT_FOUND", "path": ["repository", alias],
                               "message": f"Could not resolve to a PullRequest with the number of {number}."})
        answer = {"data": {"repository": found}}
        if errors:
            answer["errors"] = errors
        return answer

    do_PUT = do_PATCH = do_POST


def request_number(text):
    if not text.isdigit():
        raise Refused(404, "Not Found")
    return int(text)


def merge_request(pull_request, project, *, reads=None):
    """Translate the shared fixture into the fields used by GitLab's REST adapter."""
    iid = pull_request["number"]
    state = "merged" if pull_request["merged_at"] else {"open": "opened"}.get(pull_request["state"], "closed")
    return {
        "iid": iid,
        "title": pull_request["title"],
        "author": {"username": pull_request["user"]["login"]},
        "state": state,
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
    project_route = re.compile(r"/projects/([^/]+(?:/[^/]+)+?)(/languages)?")
    route = re.compile(r"/projects/([^/]+(?:/[^/]+)+)/merge_requests(?:/(\d+)(?:/(\w+))?)?")

    def requested(self):
        """The project, request number and last path segment of a merge request URL."""
        match = self.route.fullmatch(unquote(urlsplit(self.path).path))
        if not match:
            raise Refused(404, "404 Not Found")
        path, iid, part = match.groups()
        return path, self.server.project(path), iid and int(iid), part

    def do_GET(self):
        if urlsplit(self.path).path == "/user":
            return self.reply({"id": 1, "username": "canopy-fixture"})
        lists = urlsplit(self.path)
        if lists.path in {"/projects", "/users/canopy-fixture/projects"}:
            own, shared, starred = account_lists("canopy-fixture")
            query = parse_qs(lists.query)
            rows = starred if "starred" in query else shared + own if "membership" in query else own
            return self.answer(self.page, rows, lists.path)
        if urlsplit(self.path).path == "/groups":
            return self.reply([{"id": number, "full_path": path} for number, path in GROUPS.items()])
        project = self.project_route.fullmatch(unquote(urlsplit(self.path).path))
        if project and "/merge_requests" not in project[1]:
            return self.answer(self.read_project, project[1], project[2])
        self.answer(self.read_merge_requests)

    def read_project(self, path, languages):
        if languages:
            return {"Rust": 91.5, "Shell": 8.5}
        self.server.project(path)
        return {"id": 9, "path_with_namespace": path, "description": ABOUT["description"], "topics": ABOUT["topics"],
                "visibility": "internal", "archived": False, "star_count": 12, "forks_count": 2,
                "open_issues_count": 5, "default_branch": "main",
                "license": {"key": "mit", "name": "MIT License", "nickname": None},
                "last_activity_at": ago(hours=1)}

    def read_merge_requests(self):
        path, project, iid, part = self.requested()
        if iid is None:
            state = parse_qs(urlsplit(self.path).query).get("state", ["opened"])[0]
            rows = [merge_request(pr, path) for pr in project.listed("all")]
            rows = [row for row in rows if state in {"all", row["state"]}]
            return self.page(rows, f"/projects/{quote(path, safe='')}/merge_requests")
        found = project.pull(iid)
        if part == "approvals":
            # An approval counts once however often it is given.
            names = dict.fromkeys(who for who, state in project.reviews[iid] if state == "APPROVED")
            return {"approved_by": [{"user": {"username": who}} for who in names]}
        if part == "notes":
            return [{"author": {"username": who}, "body": body, "created_at": at, "system": False}
                    for who, body, at in project.comments[iid]]
        if part:
            raise Refused(404, "404 Not Found")
        project.reads[iid] = project.reads.get(iid, 0) + 1
        return merge_request(found, path, reads=project.reads[iid])

    def graphql(self, _request):
        return {"data": {"project": {"mergeRequests": {"nodes": []}}}}

    def write(self, body):
        if self.command == "POST" and urlsplit(self.path).path == "/projects":
            owner = GROUPS.get(body.get("namespace_id")) if "namespace_id" in body else "canopy-fixture"
            if owner is None:
                raise Refused(400, "namespace: is not valid")
            path = f"{owner}/{body.get('path')}"
            self.server.create_repository(path, body.get("visibility"))
            return {"id": 9, "path_with_namespace": path, "visibility": body.get("visibility")}, 201
        path, project, iid, part = self.requested()
        action = (self.command, part)
        if iid is None and self.command == "POST":
            title = body.get("title") or ""
            made = project.create(title, body.get("source_branch"), body.get("target_branch"),
                                  body.get("description"), title.lower().startswith("draft:"))
            return merge_request(made, path), 201
        if iid is None:
            raise Refused(404, "404 Not Found")
        if action == ("PUT", None):
            project.set_open(iid, body.get("state_event") == "reopen")
        elif action == ("PUT", "merge"):
            project.merge(iid, body.get("sha"))
        elif action == ("PUT", "rebase"):
            project.pull(iid)
            return {"rebase_in_progress": True}, 202
        elif action == ("POST", "notes"):
            project.comment(iid, body.get("body"))
            return {}, 201
        elif action == ("POST", "approve"):
            project.approve(iid)
            return {}, 201
        else:
            raise Refused(404, "404 Not Found")
        return merge_request(project.pull(iid), path)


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
    with MockServer(("127.0.0.1", args.port), handler) as server:
        server.avatar_authors = authors
        server.avatar_delay = args.avatar_delay
        print(f"mock {forge} API on http://127.0.0.1:{server.server_port}", flush=True)
        server.serve_forever()


if __name__ == "__main__":
    main()
