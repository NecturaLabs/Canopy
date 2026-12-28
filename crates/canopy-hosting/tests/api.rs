//! End-to-end tests of the GitHub and GitLab clients against a canned local HTTP server.
//! Nothing here touches the network: the server listens on 127.0.0.1 and answers from a table.

#![expect(
    clippy::expect_used,
    reason = "helpers outside #[test] functions may panic too: that is a failed test"
)]

use canopy_core::forge::{Forge, ForgeKind};
use canopy_hosting::{
    CheckState, Client, Error, MergeMethod, NewRequest, RepositoryDetails, RepositoryVisibility,
    RequestQuery, RequestState, ReviewDecision, Rollup, SearchOrder, StateFilter,
};
use serde_json::{Value, json};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

mod server {
    //! A tiny HTTP/1.1 server: one request per connection, responses keyed by method and target.

    use std::collections::HashMap;
    use std::fmt::Write as _;
    use std::io::{BufRead, BufReader, Read, Write};
    use std::net::{TcpListener, TcpStream};
    use std::sync::{Arc, Mutex};

    #[derive(Debug, Clone)]
    pub struct Canned {
        pub status: u16,
        pub headers: Vec<(String, String)>,
        pub body: String,
    }

    #[derive(Debug, Clone)]
    pub struct Recorded {
        pub method: String,
        /// Path and query, as sent.
        pub target: String,
        /// Header names lower-cased.
        pub headers: Vec<(String, String)>,
        pub body: String,
    }

    impl Recorded {
        pub fn header(&self, name: &str) -> Option<&str> {
            self.headers
                .iter()
                .find(|(k, _)| k == name)
                .map(|(_, v)| v.as_str())
        }

        pub fn json(&self) -> serde_json::Value {
            serde_json::from_str(&self.body).expect("request body is JSON")
        }
    }

    type Routes = Arc<Mutex<HashMap<(String, String), Canned>>>;
    type Hooks = Arc<Mutex<HashMap<(String, String), Box<dyn Fn() + Send>>>>;

    pub struct Server {
        pub base: String,
        routes: Routes,
        hooks: Hooks,
        log: Arc<Mutex<Vec<Recorded>>>,
    }

    impl std::fmt::Debug for Server {
        fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
            f.debug_struct("Server")
                .field("base", &self.base)
                .finish_non_exhaustive()
        }
    }

    impl Server {
        pub fn start() -> Self {
            let listener = TcpListener::bind("127.0.0.1:0").expect("bind");
            let base = format!("http://{}", listener.local_addr().expect("addr"));
            let routes: Routes = Arc::default();
            let hooks: Hooks = Arc::default();
            let log: Arc<Mutex<Vec<Recorded>>> = Arc::default();
            let (r, h, l) = (Arc::clone(&routes), Arc::clone(&hooks), Arc::clone(&log));
            std::thread::spawn(move || {
                for stream in listener.incoming() {
                    let Ok(stream) = stream else { continue };
                    handle(stream, &r, &h, &l);
                }
            });
            Self {
                base,
                routes,
                hooks,
                log,
            }
        }

        /// Runs `hook` whenever `method path` (query ignored) arrives, before it is answered.
        pub fn on(&self, method: &str, path: &str, hook: impl Fn() + Send + 'static) {
            self.hooks
                .lock()
                .expect("hooks")
                .insert((method.to_owned(), path.to_owned()), Box::new(hook));
        }

        /// Answers `method target` with `status` and a JSON body. A target without `?` matches
        /// any query; one with `?` matches exactly (and wins).
        pub fn route(&self, method: &str, target: &str, status: u16, body: &str) {
            self.route_with_headers(method, target, status, &[], body);
        }

        pub fn route_with_headers(
            &self,
            method: &str,
            target: &str,
            status: u16,
            headers: &[(&str, &str)],
            body: &str,
        ) {
            self.routes.lock().expect("routes").insert(
                (method.to_owned(), target.to_owned()),
                Canned {
                    status,
                    headers: headers
                        .iter()
                        .map(|(k, v)| ((*k).to_owned(), (*v).to_owned()))
                        .collect(),
                    body: body.to_owned(),
                },
            );
        }

        pub fn requests(&self) -> Vec<Recorded> {
            self.log.lock().expect("log").clone()
        }

        /// Requests other than GETs.
        pub fn writes(&self) -> Vec<Recorded> {
            self.requests()
                .into_iter()
                .filter(|r| r.method != "GET")
                .collect()
        }
    }

    fn handle(stream: TcpStream, routes: &Routes, hooks: &Hooks, log: &Arc<Mutex<Vec<Recorded>>>) {
        let mut reader = BufReader::new(stream.try_clone().expect("clone stream"));
        let mut line = String::new();
        if reader.read_line(&mut line).unwrap_or(0) == 0 {
            return;
        }
        let mut parts = line.split_whitespace();
        let method = parts.next().unwrap_or_default().to_owned();
        let target = parts.next().unwrap_or_default().to_owned();
        let mut headers = Vec::new();
        let mut length = 0usize;
        loop {
            let mut h = String::new();
            if reader.read_line(&mut h).unwrap_or(0) == 0 {
                break;
            }
            let h = h.trim_end();
            if h.is_empty() {
                break;
            }
            if let Some((k, v)) = h.split_once(':') {
                let (k, v) = (k.trim().to_ascii_lowercase(), v.trim().to_owned());
                if k == "content-length" {
                    length = v.parse().unwrap_or(0);
                }
                headers.push((k, v));
            }
        }
        let mut body = vec![0; length];
        reader.read_exact(&mut body).expect("read body");
        log.lock().expect("log").push(Recorded {
            method: method.clone(),
            target: target.clone(),
            headers,
            body: String::from_utf8_lossy(&body).into_owned(),
        });

        let path = target.split('?').next().unwrap_or_default().to_owned();
        if let Some(hook) = hooks
            .lock()
            .expect("hooks")
            .get(&(method.clone(), path.clone()))
        {
            hook();
        }
        let canned = {
            let routes = routes.lock().expect("routes");
            routes
                .get(&(method.clone(), target))
                .or_else(|| routes.get(&(method, path)))
                .cloned()
        }
        .unwrap_or(Canned {
            status: 404,
            headers: Vec::new(),
            body: r#"{"message":"Not Found"}"#.to_owned(),
        });
        let mut out = format!(
            "HTTP/1.1 {} Canned\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n",
            canned.status,
            canned.body.len()
        );
        for (k, v) in &canned.headers {
            let _ = write!(out, "{k}: {v}\r\n");
        }
        out.push_str("\r\n");
        out.push_str(&canned.body);
        let mut stream = stream;
        let _ = stream.write_all(out.as_bytes());
        let _ = stream.flush();
    }

    /// An address on 127.0.0.1 that refuses connections and that no server in this process can
    /// be handed.
    ///
    /// Binding a listener and dropping it does not give such an address: the port is free again,
    /// and a server another test starts on port 0 can be handed it before the connection is made,
    /// then answers it. Holding a connected socket's port does not either: Windows lets another
    /// socket bind a port a connected one uses. A port below every operating system's ephemeral
    /// range is never handed to a bind to port 0, so the first one nothing listens on will do.
    pub struct Refused {
        pub address: std::net::SocketAddr,
    }

    impl Refused {
        pub fn new() -> Self {
            let address = (1..=16u16)
                .map(|port| std::net::SocketAddr::from(([127, 0, 0, 1], port)))
                .find(|address| {
                    TcpStream::connect(address)
                        .is_err_and(|e| e.kind() == std::io::ErrorKind::ConnectionRefused)
                })
                .expect("a port below 17 on 127.0.0.1 that refuses connections");
            Self { address }
        }
    }
}

use server::{Refused, Server};

const TOKEN: &str = "tok-SECRET-1234567890";

fn github(server: &Server, token: Option<&str>) -> Client {
    let forge = Forge {
        kind: ForgeKind::GitHub,
        host: "github.com".into(),
        port: None,
        path: "octo/hello".into(),
    };
    Client::with_api_base(&forge, token.map(str::to_owned), &server.base)
}

fn gitlab(server: &Server, token: Option<&str>) -> Client {
    let forge = Forge {
        kind: ForgeKind::GitLab,
        host: "gitlab.example.com".into(),
        port: None,
        path: "group/sub/proj".into(),
    };
    Client::with_api_base(
        &forge,
        token.map(str::to_owned),
        &format!("{}/api/v4", server.base),
    )
}

const GL: &str = "/api/v4/projects/group%2Fsub%2Fproj";

fn gh_pull(number: u64, state: &str, merged: bool, updated: &str) -> Value {
    json!({
        "number": number,
        "title": format!("PR {number}"),
        "node_id": format!("mock-pull-node-{number}"),
        "user": { "login": "ann" },
        "state": state,
        "draft": number == 2,
        "merged_at": if merged { json!("2024-01-03T00:00:00Z") } else { Value::Null },
        "head": { "ref": format!("feature-{number}"), "sha": "abc123", "repo": { "full_name": if number == 3 { "fork/hello" } else { "octo/hello" } } },
        "base": { "ref": "main", "sha": "def456", "repo": { "full_name": "octo/hello" } },
        "created_at": "2024-01-01T00:00:00Z",
        "updated_at": updated,
        "html_url": format!("https://github.com/octo/hello/pull/{number}"),
        "labels": [{ "name": "bug" }, { "name": "ui" }],
        "body": if number == 1 { json!("## Why\n\nFixes the [bug](https://example.test/1).") } else { Value::Null },
        "unknown_field": { "ignored": true },
    })
}

fn gl_mr(iid: u64, state: &str, updated: &str) -> Value {
    json!({
        "iid": iid,
        "id": 1000 + iid,
        "title": format!("MR {iid}"),
        "author": { "username": "bob" },
        "state": state,
        "draft": false,
        "work_in_progress": iid == 2,
        "source_branch": format!("topic-{iid}"),
        "target_branch": "main",
        "source_project_id": if iid == 3 { 99 } else { 7 },
        "target_project_id": 7,
        "created_at": "2024-02-01T10:00:00.000+01:00",
        "updated_at": updated,
        "web_url": format!("https://gitlab.example.com/group/sub/proj/-/merge_requests/{iid}"),
        "labels": ["backend"],
        "description": if iid == 1 { json!("**Adds** the backend <!-- note -->hook.") } else { Value::Null },
    })
}

/// A rate limit's reset ten minutes and `offset` seconds from now, as unix seconds and as its
/// header text (a reset is kept within a day of now).
fn reset_soon(offset: i64) -> (i64, String) {
    let at = jiff::Timestamp::now().as_second() + 600 + offset;
    (at, at.to_string())
}

fn assert_no_token_leak(client: &Client) {
    let dbg = format!("{client:?}");
    assert!(!dbg.contains(TOKEN), "token in Debug output: {dbg}");
    assert!(!dbg.contains("SECRET"), "token in Debug output: {dbg}");
}

// ----------------------------------------------------------------------------------------------
// GitHub
// ----------------------------------------------------------------------------------------------

#[test]
fn github_list_maps_fields() {
    let server = Server::start();
    let mut page: Vec<Value> = (1..=3)
        .map(|n| gh_pull(n, "open", false, "2024-01-05T00:00:00Z"))
        .collect();
    page[0]["labels"] = json!([{"name": "bug", "color": "d4214a"}, {"name": "ui", "color": 17}]);
    server.route(
        "GET",
        "/repos/octo/hello/pulls?state=all&sort=updated&direction=desc&per_page=3&page=1",
        200,
        &Value::Array(page).to_string(),
    );
    let client = github(&server, Some(TOKEN));
    let all = client.list(StateFilter::All, 3).expect("list");
    assert_eq!(
        server.requests().len(),
        1,
        "a full first page satisfies the limit"
    );
    assert_eq!(all.iter().map(|s| s.number).collect::<Vec<_>>(), [1, 2, 3]);

    let first = &all[0];
    assert_eq!(first.title, "PR 1");
    assert_eq!(first.author, "ann");
    assert_eq!(
        first.listed_comment_count(),
        None,
        "REST rows do not supply a count"
    );
    assert_eq!(first.state, RequestState::Open);
    assert!(!first.draft);
    assert!(all[1].draft);
    assert_eq!(first.source_branch, "feature-1");
    assert_eq!(first.target_branch, "main");
    assert!(!first.from_fork);
    assert!(all[2].from_fork);
    assert_eq!(first.created_at, 1_704_067_200);
    assert_eq!(first.updated_at, 1_704_412_800);
    assert_eq!(first.web_url, "https://github.com/octo/hello/pull/1");
    assert_eq!(
        first.labels,
        [
            canopy_hosting::RequestLabel {
                name: "bug".into(),
                colour: Some([0xd4, 0x21, 0x4a])
            },
            canopy_hosting::RequestLabel::from("ui"),
        ]
    );
    assert_eq!(
        first.description, "Why: Fixes the bug.",
        "the list's own body is the preview"
    );
    assert_eq!(all[1].description, "", "a pull request without a body");

    let req = &server.requests()[0];
    assert_eq!(
        req.header("authorization"),
        Some(&*format!("Bearer {TOKEN}"))
    );
    assert_eq!(req.header("accept"), Some("application/vnd.github+json"));
    assert_eq!(req.header("x-github-api-version"), Some("2022-11-28"));
    assert!(
        req.header("user-agent")
            .is_some_and(|ua| ua.starts_with("Canopy/")),
        "{:?}",
        req.header("user-agent")
    );
    assert!(!req.target.contains(TOKEN));
    assert_no_token_leak(&client);
}

#[test]
fn github_list_follows_pages_until_short_page() {
    let server = Server::start();
    // limit 250 → per_page 100; page 1 full, page 2 short.
    let full: Vec<Value> = (1..=100)
        .map(|n| gh_pull(n, "closed", n % 2 == 0, "2024-01-05T00:00:00Z"))
        .collect();
    let short: Vec<Value> = (101..=110)
        .map(|n| gh_pull(n, "closed", false, "2024-01-04T00:00:00Z"))
        .collect();
    let base = "/repos/octo/hello/pulls?state=closed&sort=updated&direction=desc&per_page=100";
    server.route(
        "GET",
        &format!("{base}&page=1"),
        200,
        &Value::Array(full).to_string(),
    );
    server.route(
        "GET",
        &format!("{base}&page=2"),
        200,
        &Value::Array(short).to_string(),
    );
    let list = github(&server, None)
        .list(StateFilter::Closed, 250)
        .expect("list");
    assert_eq!(list.len(), 110);
    assert_eq!(server.requests().len(), 2);
    assert_eq!(list[0].state, RequestState::Closed);
    assert_eq!(list[1].state, RequestState::Merged);
    assert!(
        server.requests()[0].header("authorization").is_none(),
        "no token, no Authorization header"
    );

    // A limit below a page size truncates.
    let server = Server::start();
    let items: Vec<Value> = (1..=5)
        .map(|n| gh_pull(n, "open", false, "2024-01-05T00:00:00Z"))
        .collect();
    server.route(
        "GET",
        "/repos/octo/hello/pulls",
        200,
        &Value::Array(items).to_string(),
    );
    let list = github(&server, None)
        .list(StateFilter::Open, 2)
        .expect("list");
    assert_eq!(list.len(), 2);
    assert!(server.requests()[0].target.contains("state=open"));
    assert!(server.requests()[0].target.contains("per_page=2"));
}

#[test]
fn github_details_collects_parts_and_tolerates_failures() {
    let server = Server::start();
    let mut pull = gh_pull(5, "open", false, "2024-01-05T00:00:00Z");
    pull["body"] = json!("Fixes the thing.");
    pull["mergeable"] = json!(true);
    pull["commits"] = json!(3);
    pull["changed_files"] = json!(4);
    pull["additions"] = json!(10);
    pull["deletions"] = json!(2);
    server.route("GET", "/repos/octo/hello/pulls/5", 200, &pull.to_string());
    server.route(
        "GET",
        "/repos/octo/hello/pulls/5/reviews",
        200,
        &json!([
            { "user": { "login": "cy" }, "state": "COMMENTED" },
            { "user": { "login": "cy" }, "state": "APPROVED" },
            { "user": { "login": "dee" }, "state": "CHANGES_REQUESTED" },
        ])
        .to_string(),
    );
    server.route(
        "GET",
        "/repos/octo/hello/issues/5/comments",
        200,
        &json!([
            { "user": { "login": "dee" }, "body": "Looks good", "created_at": "2024-01-02T00:00:00Z" },
            { "user": null, "body": "From a deleted account", "created_at": "2024-01-02T01:00:00Z" },
        ])
        .to_string(),
    );
    // The token lacks the checks scope.
    server.route(
        "GET",
        "/repos/octo/hello/commits/abc123/check-runs",
        403,
        r#"{"message":"Resource not accessible by personal access token"}"#,
    );
    server.route(
        "GET",
        "/repos/octo/hello/commits/abc123/status",
        200,
        &json!({ "state": "failure", "statuses": [
            { "context": "ci/lint", "state": "success", "target_url": "https://ci.example/1" },
            { "context": "ci/test", "state": "error", "target_url": "" },
            { "context": "ci/slow", "state": "pending" },
        ]})
        .to_string(),
    );

    let d = github(&server, Some(TOKEN)).details(5).expect("details");
    assert!(d.incomplete.checks, "the first check-runs request failed");
    assert!(!d.incomplete.reviews);
    assert!(!d.incomplete.comments);
    assert_eq!(d.summary.number, 5);
    assert_eq!(d.body, "Fixes the thing.");
    assert_eq!(d.head_sha.as_deref(), Some("abc123"));
    assert_eq!(d.mergeable, Some(true));
    assert_eq!(
        (d.commits, d.changed_files, d.additions, d.deletions),
        (Some(3), Some(4), Some(10), Some(2))
    );
    assert_eq!(d.reviews.len(), 2);
    assert_eq!(
        (d.reviews[0].author.as_str(), d.reviews[0].state.as_str()),
        ("cy", "Approved")
    );
    assert_eq!(d.reviews[1].state, "Changes requested");
    assert_eq!(d.comments.len(), 2);
    assert_eq!(d.comments[0].author, "dee");
    assert_eq!(d.comments[0].body, "Looks good");
    assert_eq!(d.comments[0].created_at, 1_704_153_600);
    assert_eq!(d.comments[1].author, "ghost");
    let checks: Vec<(&str, CheckState, Option<&str>)> = d
        .checks
        .iter()
        .map(|c| (c.name.as_str(), c.state, c.url.as_deref()))
        .collect();
    assert_eq!(
        checks,
        [
            ("ci/lint", CheckState::Success, Some("https://ci.example/1")),
            ("ci/test", CheckState::Failure, None),
            ("ci/slow", CheckState::Pending, None),
        ]
    );

    // Check runs when they are readable.
    server.route(
        "GET",
        "/repos/octo/hello/commits/abc123/check-runs",
        200,
        &json!({ "total_count": 2, "check_runs": [
            { "name": "build", "status": "completed", "conclusion": "success", "html_url": "https://github.com/octo/hello/runs/1" },
            { "name": "test", "status": "in_progress", "conclusion": null, "details_url": "https://ci.example/t" },
        ]})
        .to_string(),
    );
    let d = github(&server, Some(TOKEN)).details(5).expect("details");
    assert_eq!(d.checks.len(), 5);
    assert!(!d.incomplete.checks);
    assert_eq!(d.checks[0].name, "build");
    assert_eq!(d.checks[0].state, CheckState::Success);
    assert_eq!(d.checks[1].state, CheckState::Pending);
    assert_eq!(d.checks[1].url.as_deref(), Some("https://ci.example/t"));
}

#[test]
fn github_details_warns_if_an_advertised_comments_page_was_not_reached() {
    for second in [false, true] {
        let server = Server::start();
        let pull = gh_pull(5, "open", false, "2024-01-05T00:00:00Z");
        server.route("GET", "/repos/octo/hello/pulls/5", 200, &pull.to_string());
        let route = "/repos/octo/hello/issues/5/comments";
        let later = format!("{route}?per_page=100&page=2");
        let last = format!("<{}{route}?per_page=100&page=3>; rel=\"last\"", server.base);
        let links = if second {
            server.route(
                "GET",
                &later,
                200,
                &json!([{ "user": { "login": "lee" }, "body": "Next comment" }]).to_string(),
            );
            format!("{last}, <{}{later}>; rel=\"next\"", server.base)
        } else {
            last
        };
        server.route_with_headers(
            "GET",
            route,
            200,
            &[("link", &links)],
            &json!([{ "user": { "login": "sam" }, "body": "First comment" }]).to_string(),
        );

        let d = github(&server, Some(TOKEN)).details(5).expect("details");
        assert_eq!(d.comments.len(), if second { 2 } else { 1 });
        assert!(d.incomplete.comments);
        assert!(
            d.incomplete.reviews,
            "the first reviews request was unavailable"
        );
        assert!(
            !server
                .requests()
                .iter()
                .any(|r| r.target.contains("&page=3"))
        );
    }
}

#[test]
fn github_details_main_request_failure_is_an_error() {
    let server = Server::start();
    let err = github(&server, Some(TOKEN)).details(77).expect_err("404");
    assert_eq!(err, Error::NotFound("Not Found".into()));
    assert!(err.to_string().contains("the repository is private"));
}

#[test]
fn a_switched_off_client_sends_nothing_more() {
    // The tab drops its hosting thread (pull and merge requests turned off, the token changed)
    // while a request's details load: the parts still to come are not asked for, nor anything
    // after them.
    let server = Server::start();
    let pull = gh_pull(5, "open", false, "2024-01-05T00:00:00Z").to_string();
    server.route("GET", "/repos/octo/hello/pulls/5", 200, &pull);
    let on = Arc::new(AtomicBool::new(true));
    let off = Arc::clone(&on);
    server.on("GET", "/repos/octo/hello/pulls/5", move || {
        off.store(false, Ordering::SeqCst);
    });
    let client = github(&server, Some(TOKEN)).with_switch(on);
    let _ = client.details(5);
    let sent: Vec<String> = server.requests().into_iter().map(|r| r.target).collect();
    assert_eq!(sent, ["/repos/octo/hello/pulls/5"]);
    assert_eq!(client.rollup(&[5]), Err(Error::Stopped));
    assert_eq!(client.list(StateFilter::Open, 10), Err(Error::Stopped));
    assert_eq!(client.comment(5, "late"), Err(Error::Stopped));
    assert_eq!(server.requests().len(), 1, "nothing more was sent");
}

#[test]
fn github_writes() {
    let server = Server::start();
    server.route(
        "POST",
        "/repos/octo/hello/pulls",
        201,
        &gh_pull(9, "open", false, "2024-01-05T00:00:00Z").to_string(),
    );
    server.route(
        "PUT",
        "/repos/octo/hello/pulls/9/merge",
        200,
        r#"{"merged":true,"sha":"x"}"#,
    );
    server.route("PATCH", "/repos/octo/hello/pulls/9", 200, "{}");
    server.route("POST", "/repos/octo/hello/issues/9/comments", 201, "{}");
    server.route("POST", "/repos/octo/hello/pulls/9/reviews", 200, "{}");
    let client = github(&server, Some(TOKEN));

    let created = client
        .create(&NewRequest {
            title: "Add feature".into(),
            body: "Details".into(),
            source: "feature-9".into(),
            target: "main".into(),
            draft: true,
        })
        .expect("create");
    assert_eq!(created.number, 9);
    client
        .merge(9, MergeMethod::Squash, Some("abc123"))
        .expect("merge");
    client.set_open(9, false).expect("close");
    client.set_open(9, true).expect("reopen");
    client.comment(9, "Thanks!").expect("comment");
    client.approve(9).expect("approve");

    let writes = server.writes();
    let calls: Vec<(&str, &str)> = writes
        .iter()
        .map(|r| (r.method.as_str(), r.target.as_str()))
        .collect();
    assert_eq!(
        calls,
        [
            ("POST", "/repos/octo/hello/pulls"),
            ("PUT", "/repos/octo/hello/pulls/9/merge"),
            ("PATCH", "/repos/octo/hello/pulls/9"),
            ("PATCH", "/repos/octo/hello/pulls/9"),
            ("POST", "/repos/octo/hello/issues/9/comments"),
            ("POST", "/repos/octo/hello/pulls/9/reviews"),
        ]
    );
    assert_eq!(
        writes[0].json(),
        json!({ "title": "Add feature", "body": "Details", "head": "feature-9", "base": "main", "draft": true })
    );
    assert_eq!(
        writes[1].json(),
        json!({ "merge_method": "squash", "sha": "abc123" })
    );
    assert_eq!(writes[2].json(), json!({ "state": "closed" }));
    assert_eq!(writes[3].json(), json!({ "state": "open" }));
    assert_eq!(writes[4].json(), json!({ "body": "Thanks!" }));
    assert_eq!(writes[5].json(), json!({ "event": "APPROVE" }));
    for w in &writes {
        assert_eq!(w.header("content-type"), Some("application/json"));
        assert_eq!(w.header("authorization"), Some(&*format!("Bearer {TOKEN}")));
        assert!(!w.target.contains(TOKEN) && !w.body.contains(TOKEN));
    }
}

#[test]
fn github_error_mapping() {
    let server = Server::start();
    let r0 = reset_soon(0);
    server.route(
        "GET",
        "/user",
        401,
        r#"{"message":"Bad credentials","documentation_url":"https://docs.github.com/rest"}"#,
    );
    server.route_with_headers(
        "GET",
        "/repos/octo/hello/pulls",
        403,
        &[
            ("x-ratelimit-remaining", "0"),
            ("x-ratelimit-reset", r0.1.as_str()),
        ],
        r#"{"message":"API rate limit exceeded for user ID 1."}"#,
    );
    server.route(
        "PUT",
        "/repos/octo/hello/pulls/3/merge",
        405,
        r#"{"message":"Pull Request is not mergeable"}"#,
    );
    server.route(
        "POST",
        "/repos/octo/hello/pulls",
        422,
        r#"{"message":"Validation Failed","errors":[{"resource":"PullRequest","code":"custom","message":"A pull request already exists for octo:feature."}]}"#,
    );
    server.route(
        "POST",
        "/repos/octo/hello/pulls/3/reviews",
        403,
        r#"{"message":"Must have admin rights to Repository."}"#,
    );
    server.route("PATCH", "/repos/octo/hello/pulls/3", 200, "not json at all");
    server.route("GET", "/repos/octo/hello/pulls/3", 200, "not json at all");
    let client = github(&server, Some(TOKEN));

    let err = client.viewer().expect_err("401");
    assert_eq!(err, Error::Unauthorized("Bad credentials".into()));
    assert!(err.to_string().contains("Bad credentials"));
    assert_eq!(
        client
            .list(StateFilter::Open, 10)
            .expect_err("rate limited"),
        Error::RateLimited { reset: Some(r0.0) }
    );
    let err = client.merge(3, MergeMethod::Merge, None).expect_err("405");
    assert_eq!(
        err,
        Error::Api {
            status: 405,
            message: "Pull Request is not mergeable".into()
        }
    );
    assert!(err.to_string().contains("Pull Request is not mergeable"));
    let err = client
        .create(&NewRequest {
            title: "t".into(),
            body: String::new(),
            source: "feature".into(),
            target: "main".into(),
            draft: false,
        })
        .expect_err("422");
    assert_eq!(
        err,
        Error::Api {
            status: 422,
            message: "Validation Failed; A pull request already exists for octo:feature.".into()
        }
    );
    assert_eq!(
        client.approve(3).expect_err("403"),
        Error::Unauthorized("Must have admin rights to Repository.".into())
    );
    // A write whose response body is ignored does not need JSON.
    client.set_open(3, false).expect("close ignores the body");
    assert!(matches!(
        client.details(3).expect_err("bad json"),
        Error::Parse(_)
    ));

    // Nothing listening.
    let dead = Refused::new();
    let forge = Forge {
        kind: ForgeKind::GitHub,
        host: "github.com".into(),
        port: None,
        path: "octo/hello".into(),
    };
    let offline = Client::with_api_base(
        &forge,
        Some(TOKEN.into()),
        &format!("http://{}", dead.address),
    );
    let err = offline.viewer().expect_err("connection refused");
    assert!(matches!(err, Error::Network(_)), "{err:?}");
    assert!(!err.to_string().contains(TOKEN));
    assert!(!format!("{err:?}").contains(TOKEN));
}

#[test]
fn a_refused_address_stays_refused_and_is_never_handed_to_a_server() {
    let refused = Refused::new();
    let connect = std::net::TcpStream::connect(refused.address).expect_err("refused");
    assert_eq!(connect.kind(), std::io::ErrorKind::ConnectionRefused);
    assert!(
        refused.address.port() < 1024,
        "below every operating system's ephemeral range"
    );
    // The servers of the other tests bind to port 0 and keep what they are given.
    let servers: Vec<_> = (0..64)
        .map(|_| std::net::TcpListener::bind("127.0.0.1:0").expect("bind"))
        .collect();
    assert!(
        servers
            .iter()
            .all(|s| s.local_addr().expect("addr") != refused.address)
    );
}

#[test]
fn github_viewer() {
    let server = Server::start();
    server.route("GET", "/user", 200, r#"{"login":"octocat","id":1}"#);
    let client = github(&server, Some(TOKEN));
    assert!(client.has_token());
    assert_eq!(client.viewer().expect("viewer"), "octocat");
    assert_no_token_leak(&client);
}

// ----------------------------------------------------------------------------------------------
// GitLab
// ----------------------------------------------------------------------------------------------

#[test]
fn gitlab_list_maps_fields_and_merges_closed_states() {
    let server = Server::start();
    let mut commented = gl_mr(1, "opened", "2024-02-03T00:00:00Z");
    commented["user_notes_count"] = json!(11);
    let mut no_comments = gl_mr(2, "locked", "2024-02-02T00:00:00Z");
    no_comments["user_notes_count"] = json!(0);
    commented["labels"] =
        json!([{"name": "backend", "color": "#112a68", "description_html": "<b>ignored</b>"}]);
    server.route(
        "GET",
        &format!("{GL}/merge_requests"),
        200,
        &json!([
            commented,
            no_comments,
            gl_mr(3, "opened", "2024-02-01T00:00:00Z"),
        ])
        .to_string(),
    );
    let client = gitlab(&server, Some(TOKEN));
    let list = client.list(StateFilter::Open, 20).expect("list");
    assert_eq!(list.len(), 3);
    let req = &server.requests()[0];
    assert_eq!(
        req.target,
        format!(
            "{GL}/merge_requests?state=opened&order_by=updated_at&sort=desc&per_page=20&page=1&with_labels_details=true"
        )
    );
    assert_eq!(
        req.header("authorization"),
        Some(&*format!("Bearer {TOKEN}"))
    );
    assert!(req.header("x-github-api-version").is_none());
    let counts: Vec<_> = list
        .iter()
        .map(canopy_hosting::RequestSummary::listed_comment_count)
        .collect();
    assert_eq!(counts, [Some(11), Some(0), None]);

    let mr = &list[0];
    assert_eq!(mr.number, 1);
    assert_eq!(mr.title, "MR 1");
    assert_eq!(mr.author, "bob");
    assert_eq!(mr.state, RequestState::Open);
    assert_eq!(list[1].state, RequestState::Open, "locked counts as open");
    assert!(list[1].draft, "work_in_progress is a draft");
    assert!(!mr.from_fork);
    assert!(list[2].from_fork);
    assert_eq!(mr.source_branch, "topic-1");
    assert_eq!(mr.target_branch, "main");
    assert_eq!(mr.created_at, 1_706_778_000);
    assert_eq!(
        mr.labels,
        [canopy_hosting::RequestLabel {
            name: "backend".into(),
            colour: Some([0x11, 0x2a, 0x68])
        }]
    );
    assert_eq!(mr.description, "Adds the backend hook.");
    assert_eq!(list[1].description, "");

    // Closed = closed + merged, interleaved by update time.
    let server = Server::start();
    server.route(
        "GET",
        &format!(
            "{GL}/merge_requests?state=closed&order_by=updated_at&sort=desc&per_page=3&page=1&with_labels_details=true"
        ),
        200,
        &json!([
            gl_mr(10, "closed", "2024-03-05T00:00:00Z"),
            gl_mr(11, "closed", "2024-03-01T00:00:00Z"),
        ])
        .to_string(),
    );
    server.route(
        "GET",
        &format!(
            "{GL}/merge_requests?state=merged&order_by=updated_at&sort=desc&per_page=3&page=1&with_labels_details=true"
        ),
        200,
        &json!([
            gl_mr(20, "merged", "2024-03-06T00:00:00Z"),
            gl_mr(21, "merged", "2024-03-02T00:00:00Z"),
        ])
        .to_string(),
    );
    let list = gitlab(&server, None)
        .list(StateFilter::Closed, 3)
        .expect("list");
    assert_eq!(
        list.iter().map(|m| m.number).collect::<Vec<_>>(),
        [20, 10, 21]
    );
    assert_eq!(list[0].state, RequestState::Merged);
    assert_eq!(list[1].state, RequestState::Closed);
}

#[test]
fn gitlab_details_collects_parts_and_tolerates_failures() {
    let server = Server::start();
    let mut mr = gl_mr(4, "opened", "2024-02-03T00:00:00Z");
    mr["labels"] = json!(["backend"]);
    mr["description"] = json!("Implements it.");
    mr["sha"] = json!("cafe01");
    mr["has_conflicts"] = json!(false);
    mr["detailed_merge_status"] = json!("mergeable");
    mr["changes_count"] = json!("1000+");
    mr["head_pipeline"] =
        json!({ "id": 55, "status": "running", "web_url": "https://gitlab.example.com/p/55" });
    server.route(
        "GET",
        &format!("{GL}/merge_requests/4"),
        200,
        &mr.to_string(),
    );
    server.route(
        "GET",
        &format!("{GL}/merge_requests/4/approvals"),
        200,
        &json!({ "approved": true, "approved_by": [{ "user": { "username": "eve" } }] })
            .to_string(),
    );
    server.route(
        "GET",
        &format!("{GL}/merge_requests/4/notes"),
        200,
        &json!([
            { "author": { "username": "eve" }, "body": "LGTM", "created_at": "2024-02-02T00:00:00Z", "system": false },
            { "author": { "username": "eve" }, "body": "approved this merge request", "created_at": "2024-02-02T00:01:00Z", "system": true },
        ])
        .to_string(),
    );
    // Jobs are forbidden for this token: tolerated.
    server.route(
        "GET",
        &format!("{GL}/pipelines/55/jobs"),
        403,
        r#"{"message":"403 Forbidden"}"#,
    );
    let d = gitlab(&server, Some(TOKEN)).details(4).expect("details");
    assert_eq!(d.summary.number, 4);
    assert_eq!(d.summary.labels, ["backend".into()]);
    assert_eq!(d.body, "Implements it.");
    assert_eq!(d.head_sha.as_deref(), Some("cafe01"));
    assert_eq!(d.mergeable, Some(true));
    assert_eq!(d.changed_files, Some(1000));
    assert_eq!((d.commits, d.additions, d.deletions), (None, None, None));
    assert_eq!(d.reviews.len(), 1);
    assert_eq!(
        (d.reviews[0].author.as_str(), d.reviews[0].state.as_str()),
        ("eve", "Approved")
    );
    assert_eq!(d.comments.len(), 1, "system notes are dropped");
    assert_eq!(d.comments[0].body, "LGTM");
    assert_eq!(d.checks.len(), 1);
    assert_eq!(d.checks[0].name, "Pipeline #55");
    assert_eq!(d.checks[0].state, CheckState::Pending);
    assert_eq!(
        d.checks[0].url.as_deref(),
        Some("https://gitlab.example.com/p/55")
    );
    let notes = server
        .requests()
        .into_iter()
        .find(|r| r.target.contains("/notes"))
        .expect("notes requested");
    assert!(notes.target.contains("sort=asc"), "{}", notes.target);

    // Jobs readable; approvals failing.
    server.route(
        "GET",
        &format!("{GL}/pipelines/55/jobs"),
        200,
        &json!([
            { "name": "build", "stage": "build", "status": "success", "web_url": "https://gitlab.example.com/j/1", "allow_failure": false },
            { "name": "lint", "stage": "test", "status": "failed", "allow_failure": true },
            { "name": "deploy", "stage": "deploy", "status": "manual" },
        ])
        .to_string(),
    );
    server.route(
        "GET",
        &format!("{GL}/merge_requests/4/approvals"),
        500,
        r#"{"message":"500 Internal Server Error"}"#,
    );
    let d = gitlab(&server, Some(TOKEN)).details(4).expect("details");
    assert!(d.reviews.is_empty(), "{:?}", d.reviews);
    let checks: Vec<(&str, CheckState)> = d
        .checks
        .iter()
        .map(|c| (c.name.as_str(), c.state))
        .collect();
    assert_eq!(
        checks,
        [
            ("Pipeline #55", CheckState::Pending),
            ("build: build", CheckState::Success),
            ("test: lint", CheckState::Neutral),
            ("deploy: deploy", CheckState::Neutral),
        ]
    );
}

#[test]
fn gitlab_writes() {
    let server = Server::start();
    server.route(
        "POST",
        &format!("{GL}/merge_requests"),
        201,
        &gl_mr(12, "opened", "2024-02-03T00:00:00Z").to_string(),
    );
    server.route("PUT", &format!("{GL}/merge_requests/12/merge"), 200, "{}");
    server.route("PUT", &format!("{GL}/merge_requests/12"), 200, "{}");
    server.route("POST", &format!("{GL}/merge_requests/12/notes"), 201, "{}");
    server.route(
        "POST",
        &format!("{GL}/merge_requests/12/approve"),
        201,
        "{}",
    );
    let client = gitlab(&server, Some(TOKEN));

    let created = client
        .create(&NewRequest {
            title: "Add feature".into(),
            body: "Details".into(),
            source: "topic-12".into(),
            target: "main".into(),
            draft: true,
        })
        .expect("create");
    assert_eq!(created.number, 12);
    client
        .merge(12, MergeMethod::Squash, Some("def456"))
        .expect("squash");
    client.merge(12, MergeMethod::Merge, None).expect("merge");
    client.set_open(12, false).expect("close");
    client.set_open(12, true).expect("reopen");
    client.comment(12, "Thanks!").expect("comment");
    client.approve(12).expect("approve");

    let writes = server.writes();
    let calls: Vec<(&str, String)> = writes
        .iter()
        .map(|r| (r.method.as_str(), r.target.replace(GL, "")))
        .collect();
    assert_eq!(
        calls,
        [
            ("POST", "/merge_requests".to_owned()),
            ("PUT", "/merge_requests/12/merge".to_owned()),
            ("PUT", "/merge_requests/12/merge".to_owned()),
            ("PUT", "/merge_requests/12".to_owned()),
            ("PUT", "/merge_requests/12".to_owned()),
            ("POST", "/merge_requests/12/notes".to_owned()),
            ("POST", "/merge_requests/12/approve".to_owned()),
        ]
    );
    assert_eq!(
        writes[0].json(),
        json!({ "source_branch": "topic-12", "target_branch": "main", "title": "Draft: Add feature", "description": "Details" })
    );
    assert_eq!(writes[1].json(), json!({ "squash": true, "sha": "def456" }));
    assert_eq!(writes[2].json(), json!({ "squash": false }));
    assert_eq!(writes[3].json(), json!({ "state_event": "close" }));
    assert_eq!(writes[4].json(), json!({ "state_event": "reopen" }));
    assert_eq!(writes[5].json(), json!({ "body": "Thanks!" }));
    assert!(writes[6].body.is_empty(), "{:?}", writes[6].body);
    for w in &writes {
        assert_eq!(w.header("authorization"), Some(&*format!("Bearer {TOKEN}")));
    }
}

#[test]
fn gitlab_rebase_merge_rebases_then_merges_the_new_head() {
    let server = Server::start();
    let mut mr = gl_mr(8, "opened", "2024-02-03T00:00:00Z");
    mr["sha"] = json!("rebased1");
    mr["rebase_in_progress"] = json!(false);
    server.route(
        "GET",
        &format!("{GL}/merge_requests/8"),
        200,
        &mr.to_string(),
    );
    server.route(
        "PUT",
        &format!("{GL}/merge_requests/8/rebase"),
        202,
        r#"{"rebase_in_progress":true}"#,
    );
    server.route("PUT", &format!("{GL}/merge_requests/8/merge"), 200, "{}");
    gitlab(&server, Some(TOKEN))
        .merge(8, MergeMethod::Rebase, None)
        .expect("rebase and merge");
    let reqs = server.requests();
    let calls: Vec<(&str, String)> = reqs
        .iter()
        .map(|r| (r.method.as_str(), r.target.replace(GL, "")))
        .collect();
    assert_eq!(
        calls,
        [
            (
                "GET",
                "/merge_requests/8?include_rebase_in_progress=true".to_owned()
            ),
            ("PUT", "/merge_requests/8/rebase".to_owned()),
            (
                "GET",
                "/merge_requests/8?include_rebase_in_progress=true".to_owned()
            ),
            ("PUT", "/merge_requests/8/merge".to_owned()),
        ]
    );
    assert_eq!(
        reqs[3].json(),
        json!({ "squash": false, "sha": "rebased1" })
    );

    // A failed rebase stops before merging, with GitLab's reason.
    let server = Server::start();
    mr["merge_error"] = json!("Rebase failed: conflicts");
    server.route(
        "GET",
        &format!("{GL}/merge_requests/8"),
        200,
        &mr.to_string(),
    );
    server.route(
        "PUT",
        &format!("{GL}/merge_requests/8/rebase"),
        202,
        r#"{"rebase_in_progress":true}"#,
    );
    let err = gitlab(&server, Some(TOKEN))
        .merge(8, MergeMethod::Rebase, None)
        .expect_err("rebase failed");
    assert!(
        err.to_string().contains("Rebase failed: conflicts"),
        "{err}"
    );
    assert!(!server.writes().iter().any(|r| r.target.ends_with("/merge")));
}

/// The message for a merge refused because the head moved after the review.
fn head_changed(noun: &str) -> Error {
    Error::Api {
        status: 409,
        message: format!(
            "The {noun} changed since you loaded it. Refresh and review before merging."
        ),
    }
}

#[test]
fn github_merge_refuses_a_head_that_moved() {
    let server = Server::start();
    server.route(
        "PUT",
        "/repos/octo/hello/pulls/9/merge",
        409,
        r#"{"message":"Head branch was modified. Review and try the merge again.","documentation_url":"https://docs.github.com/rest"}"#,
    );
    let client = github(&server, Some(TOKEN));
    let err = client
        .merge(9, MergeMethod::Merge, Some(" reviewed1 "))
        .expect_err("409");
    assert_eq!(err, head_changed("pull request"));
    assert!(
        err.to_string()
            .contains("changed since you loaded it. Refresh and review before merging."),
        "{err}"
    );
    let writes = server.writes();
    assert_eq!(
        writes[0].json(),
        json!({ "merge_method": "merge", "sha": "reviewed1" })
    );

    // Without an expected head (or a blank one) no sha is sent and a 409 keeps its own message.
    let err = client
        .merge(9, MergeMethod::Merge, Some("  "))
        .expect_err("409");
    assert_eq!(
        err,
        Error::Api {
            status: 409,
            message: "Head branch was modified. Review and try the merge again.".into()
        }
    );
    assert_eq!(
        server.writes()[1].json(),
        json!({ "merge_method": "merge" })
    );
}

#[test]
fn gitlab_merge_refuses_a_head_that_moved() {
    let server = Server::start();
    server.route(
        "PUT",
        &format!("{GL}/merge_requests/12/merge"),
        409,
        r#"{"message":"SHA does not match HEAD of source branch: 0123abc"}"#,
    );
    let client = gitlab(&server, Some(TOKEN));
    let err = client
        .merge(12, MergeMethod::Squash, Some("reviewed1"))
        .expect_err("409");
    assert_eq!(err, head_changed("merge request"));
    assert_eq!(
        server.writes()[0].json(),
        json!({ "squash": true, "sha": "reviewed1" })
    );
}

#[test]
fn gitlab_rebase_merge_checks_the_head_before_rebasing() {
    let server = Server::start();
    let mut mr = gl_mr(8, "opened", "2024-02-03T00:00:00Z");
    mr["sha"] = json!("pushed-after-review");
    mr["rebase_in_progress"] = json!(false);
    server.route(
        "GET",
        &format!("{GL}/merge_requests/8"),
        200,
        &mr.to_string(),
    );
    server.route(
        "PUT",
        &format!("{GL}/merge_requests/8/rebase"),
        202,
        r#"{"rebase_in_progress":true}"#,
    );
    server.route("PUT", &format!("{GL}/merge_requests/8/merge"), 200, "{}");
    let client = gitlab(&server, Some(TOKEN));

    // The head moved: nothing is rebased or merged.
    let err = client
        .merge(8, MergeMethod::Rebase, Some("reviewed1"))
        .expect_err("stale head");
    assert_eq!(err, head_changed("merge request"));
    assert!(server.writes().is_empty(), "{:?}", server.writes());

    // The head is the reviewed one: rebased, then the rebased head is merged.
    client
        .merge(8, MergeMethod::Rebase, Some("pushed-after-review"))
        .expect("rebase and merge");
    let writes = server.writes();
    let targets: Vec<String> = writes.iter().map(|r| r.target.replace(GL, "")).collect();
    assert_eq!(
        targets,
        ["/merge_requests/8/rebase", "/merge_requests/8/merge"]
    );
    assert_eq!(
        writes[1].json(),
        json!({ "squash": false, "sha": "pushed-after-review" })
    );
}

#[test]
fn gitlab_error_mapping() {
    let server = Server::start();
    let r123 = reset_soon(123);
    server.route(
        "GET",
        "/api/v4/user",
        401,
        r#"{"message":"401 Unauthorized"}"#,
    );
    server.route_with_headers(
        "GET",
        &format!("{GL}/merge_requests"),
        429,
        &[("ratelimit-reset", r123.1.as_str())],
        "Retry later",
    );
    server.route(
        "POST",
        &format!("{GL}/merge_requests"),
        409,
        r#"{"message":["Another open merge request already exists for this source branch: !3"]}"#,
    );
    server.route(
        "PUT",
        &format!("{GL}/merge_requests/3/merge"),
        405,
        r#"{"message":"405 Method Not Allowed"}"#,
    );
    server.route(
        "POST",
        &format!("{GL}/merge_requests/3/approve"),
        403,
        r#"{"message":"403 Forbidden"}"#,
    );
    let client = gitlab(&server, Some(TOKEN));
    assert_eq!(
        client.viewer().expect_err("401"),
        Error::Unauthorized("401 Unauthorized".into())
    );
    assert_eq!(
        client.list(StateFilter::All, 5).expect_err("429"),
        Error::RateLimited {
            reset: Some(r123.0)
        }
    );
    let err = client
        .create(&NewRequest {
            title: "t".into(),
            body: String::new(),
            source: "topic".into(),
            target: "main".into(),
            draft: false,
        })
        .expect_err("409");
    assert_eq!(
        err,
        Error::Api {
            status: 409,
            message: "Another open merge request already exists for this source branch: !3".into()
        }
    );
    assert_eq!(
        client.merge(3, MergeMethod::Squash, None).expect_err("405"),
        Error::Api {
            status: 405,
            message: "405 Method Not Allowed".into()
        }
    );
    assert_eq!(
        client.approve(3).expect_err("403"),
        Error::Unauthorized("403 Forbidden".into())
    );
    let err = client.details(404).expect_err("404");
    assert_eq!(err, Error::NotFound("Not Found".into()));
    // The server's "Not Found" adds nothing to the sentence, so it is not repeated.
    assert_eq!(err.to_string(), "Not found, or the repository is private");
}

#[test]
fn gitlab_viewer_and_debug() {
    let server = Server::start();
    server.route("GET", "/api/v4/user", 200, r#"{"username":"bob","id":3}"#);
    let client = gitlab(&server, Some(TOKEN));
    assert_eq!(client.viewer().expect("viewer"), "bob");
    assert_eq!(client.kind(), ForgeKind::GitLab);
    assert_no_token_leak(&client);
    let dbg = format!("{client:?}");
    assert!(dbg.contains("group%2Fsub%2Fproj"), "{dbg}");
}

// ----------------------------------------------------------------------------------------------
// List rollup (checks and reviews for a page of requests, one GraphQL query)
// ----------------------------------------------------------------------------------------------

/// The one request a rollup sent: a POST of JSON to `target` carrying the token as a bearer
/// header (when there is one) and nowhere else.
fn rollup_request(server: &Server, target: &str, token: Option<&str>) -> Value {
    let requests = server.requests();
    assert_eq!(requests.len(), 1, "one query per rollup: {requests:?}");
    let req = &requests[0];
    assert_eq!((req.method.as_str(), req.target.as_str()), ("POST", target));
    assert_eq!(
        req.header("authorization"),
        token.map(|t| format!("Bearer {t}")).as_deref()
    );
    assert_eq!(req.header("content-type"), Some("application/json"));
    assert!(
        req.header("user-agent")
            .is_some_and(|ua| ua.starts_with("Canopy/"))
    );
    assert!(!req.body.contains(TOKEN) && !req.target.contains(TOKEN));
    req.json()
}

#[test]
fn github_rollup_maps_a_page_in_one_query() {
    let server = Server::start();
    server.route(
        "POST",
        "/graphql",
        200,
        &json!({
            "data": { "repository": {
                "p7": {
                    "number": 7,
                    "reviewDecision": "APPROVED",
                    "comments": {"totalCount": 12},
                    "statusCheckRollup": { "state": "SUCCESS", "unknown": 1 },
                    "latestOpinionatedReviews": { "nodes": [{ "state": "APPROVED" }] },
                    "unknown_field": true,
                },
                "p8": {
                    "number": 8,
                    "reviewDecision": null,
                    "comments": {"totalCount": 0},
                    "statusCheckRollup": { "state": "FAILURE" },
                    "latestOpinionatedReviews": { "nodes": [
                        { "state": "APPROVED" }, { "state": "CHANGES_REQUESTED" }
                    ] },
                },
                "p9": {
                    "number": 9,
                    "reviewDecision": "REVIEW_REQUIRED",
                    "statusCheckRollup": null,
                    "latestOpinionatedReviews": { "nodes": [] },
                },
                "p404": null,
            } },
            "errors": [{
                "type": "NOT_FOUND",
                "path": ["repository", "p404"],
                "message": "Could not resolve to a PullRequest with the number of 404."
            }],
        })
        .to_string(),
    );
    let client = github(&server, Some(TOKEN));
    let rollup = client.rollup(&[7, 8, 9, 404, 7]).expect("rollup");
    assert_eq!(
        rollup,
        [
            (
                7,
                Rollup {
                    checks: Some(CheckState::Success),
                    review: Some(ReviewDecision::Approved),
                    comment_count: Some(12)
                }
            ),
            (
                8,
                Rollup {
                    checks: Some(CheckState::Failure),
                    review: Some(ReviewDecision::ChangesRequested),
                    comment_count: Some(0)
                }
            ),
            (
                9,
                Rollup {
                    checks: None,
                    review: Some(ReviewDecision::Required),
                    comment_count: None
                }
            ),
        ],
        "a missing pull request is left out; the rest of the data stands"
    );

    let body = rollup_request(&server, "/graphql", Some(TOKEN));
    assert_eq!(
        body["variables"],
        json!({ "owner": "octo", "name": "hello" })
    );
    let query = body["query"].as_str().expect("query");
    assert_eq!(
        query.matches("pullRequest(").count(),
        4,
        "each number once: {query}"
    );
    for n in [7, 8, 9, 404] {
        assert!(
            query.contains(&format!("p{n}: pullRequest(number: {n})")),
            "{query}"
        );
    }
    for field in [
        "reviewDecision",
        "statusCheckRollup",
        "latestOpinionatedReviews",
        "comments(first: 1) { totalCount }",
    ] {
        assert!(query.contains(field), "{field} in {query}");
    }
    assert_no_token_leak(&client);

    // Nothing to ask about: nothing is sent.
    let quiet = Server::start();
    assert_eq!(github(&quiet, Some(TOKEN)).rollup(&[]), Ok(Vec::new()));
    assert!(quiet.requests().is_empty());
}

#[test]
fn github_rollup_errors_and_empty_data() {
    let server = Server::start();
    let (r0, r5, r6) = (reset_soon(0), reset_soon(5), reset_soon(6));
    let client = github(&server, Some(TOKEN));
    let rollup = |status: u16, headers: &[(&str, &str)], body: &str| {
        server.route_with_headers("POST", "/graphql", status, headers, body);
        client.rollup(&[1])
    };
    assert_eq!(
        rollup(401, &[], r#"{"message":"Bad credentials"}"#),
        Err(Error::Unauthorized("Bad credentials".into()))
    );
    assert_eq!(
        rollup(
            403,
            &[
                ("x-ratelimit-remaining", "0"),
                ("x-ratelimit-reset", r0.1.as_str())
            ],
            r#"{"message":"API rate limit exceeded"}"#
        ),
        Err(Error::RateLimited { reset: Some(r0.0) })
    );
    // GitHub can also answer an exhausted GraphQL quota with 200 and a typed error.
    assert_eq!(
        rollup(
            200,
            &[("x-ratelimit-reset", r5.1.as_str())],
            r#"{"errors":[{"type":"RATE_LIMITED","message":"API rate limit exceeded for user ID 1."}]}"#
        ),
        Err(Error::RateLimited { reset: Some(r5.0) })
    );
    // …or with any error and no requests left (GitHub's documented primary-limit answer).
    assert_eq!(
        rollup(
            200,
            &[
                ("x-ratelimit-remaining", "0"),
                ("x-ratelimit-reset", r6.1.as_str())
            ],
            r#"{"data":null,"errors":[{"message":"Something went wrong."}]}"#
        ),
        Err(Error::RateLimited { reset: Some(r6.0) })
    );
    // The answer that took the last request still counts when it carries data beside an error
    // that is not about the limit (GitHub's NOT_FOUND for a missing pull request).
    assert_eq!(
        rollup(
            200,
            &[
                ("x-ratelimit-remaining", "0"),
                ("x-ratelimit-reset", r6.1.as_str())
            ],
            r#"{"data":{"repository":null},"errors":[{"type":"NOT_FOUND","message":"Could not resolve to a PullRequest with the number of 1."}]}"#
        ),
        Ok(Vec::new())
    );
    // A secondary limit: 200, a message saying so, and how long to wait.
    let before = jiff::Timestamp::now().as_second();
    let secondary = rollup(
        200,
        &[("retry-after", "60")],
        r#"{"errors":[{"message":"You have exceeded a secondary rate limit. Please wait a few minutes before you try again."}]}"#,
    );
    let Err(Error::RateLimited { reset: Some(reset) }) = secondary else {
        panic!("a secondary limit is a rate limit: {secondary:?}");
    };
    assert!((before + 59..=before + 62).contains(&reset), "{reset}");
    assert_eq!(
        rollup(
            200,
            &[],
            r#"{"data":null,"errors":[{"message":"Field 'statusCheckRollup' doesn't exist on type 'PullRequest'"}]}"#
        ),
        Err(Error::Api {
            status: 200,
            message: "Field 'statusCheckRollup' doesn't exist on type 'PullRequest'".into()
        })
    );
    assert_eq!(
        rollup(502, &[], "<html>bad gateway</html>"),
        Err(Error::Api {
            status: 502,
            message: "Bad Gateway".into()
        })
    );
    assert!(matches!(rollup(200, &[], "not json"), Err(Error::Parse(_))));
    // A repository the token cannot see: no data, no rows, no error.
    assert_eq!(
        rollup(200, &[], r#"{"data":{"repository":null}}"#),
        Ok(Vec::new())
    );
    assert_eq!(rollup(200, &[], r#"{"data":{}}"#), Ok(Vec::new()));

    // Without a token nothing is sent at all.
    let anonymous = Server::start();
    anonymous.route(
        "POST",
        "/graphql",
        401,
        r#"{"message":"This endpoint requires you to be authenticated."}"#,
    );
    assert_eq!(github(&anonymous, None).rollup(&[1]), Ok(Vec::new()));
    assert!(
        anonymous.requests().is_empty(),
        "{:?}",
        anonymous.requests()
    );
}

#[test]
fn server_words_are_made_plain_before_they_are_shown_or_logged() {
    // A message that hides or reorders text, spans lines and runs long.
    let dirty = format!(
        "Bad\u{202E}gnirts\u{202C} query\u{200B}\nline two\u{1b}[31m red\u{2066} {}",
        "x".repeat(1_000)
    );
    let is_plain = |m: &str| {
        m.chars().count() <= 300
            && m.ends_with('…')
            && m.starts_with("Badgnirts query line two [31m red x")
            && !m.chars().any(|c| {
                c.is_control() || matches!(c, '\u{200B}' | '\u{202C}' | '\u{202E}' | '\u{2066}')
            })
    };
    let server = Server::start();
    // A GraphQL answer with errors and no data…
    let errors = json!({ "data": null, "errors": [{ "message": dirty }] }).to_string();
    server.route("POST", "/graphql", 200, &errors);
    match github(&server, Some(TOKEN)).rollup(&[1]) {
        Err(Error::Api {
            status: 200,
            message,
        }) => assert!(is_plain(&message), "{message:?}"),
        other => panic!("{other:?}"),
    }
    // …a refused GraphQL query, and a refused REST call.
    server.route(
        "POST",
        "/graphql",
        502,
        &json!({ "message": dirty }).to_string(),
    );
    match github(&server, Some(TOKEN)).rollup(&[1]) {
        Err(Error::Api {
            status: 502,
            message,
        }) => assert!(is_plain(&message), "{message:?}"),
        other => panic!("{other:?}"),
    }
    server.route("POST", "/repos/octo/hello/issues/1/comments", 422, &dirty);
    match github(&server, Some(TOKEN)).comment(1, "hi") {
        Err(Error::Api {
            status: 422,
            message,
        }) => assert!(is_plain(&message), "{message:?}"),
        other => panic!("{other:?}"),
    }
}

#[test]
fn rollup_redirects_are_never_followed() {
    let server = Server::start();
    let other = Server::start();
    let elsewhere = format!("{}/graphql", other.base);
    server.route_with_headers("POST", "/graphql", 307, &[("Location", &elsewhere)], "");
    github(&server, Some(TOKEN))
        .rollup(&[1])
        .expect_err("a redirect is an error");
    server.route_with_headers("POST", "/api/graphql", 308, &[("Location", &elsewhere)], "");
    gitlab(&server, Some(TOKEN))
        .rollup(&[1])
        .expect_err("a redirect is an error");
    assert!(other.requests().is_empty(), "{:?}", other.requests());
}

/// The port of a test server's address, to reach it by another name for the same machine.
fn port_of(server: &Server) -> &str {
    server.base.rsplit(':').next().expect("a port")
}

/// Builds a client for a test server, with or without a token.
type ClientFor = fn(&Server, Option<&str>) -> Client;

#[test]
fn a_rest_redirect_to_another_host_never_carries_the_token() {
    let clients: [(ClientFor, &str); 2] = [(github, "/user"), (gitlab, "/api/v4/user")];
    for (client_for, path) in clients {
        let server = Server::start();
        let other = Server::start();
        // `localhost` and `127.0.0.1` are two hosts to the client, though one machine.
        let elsewhere = format!("http://localhost:{}/stolen", port_of(&other));
        server.route_with_headers("GET", path, 307, &[("Location", &elsewhere)], "");
        other.route(
            "GET",
            "/stolen",
            200,
            r#"{"login":"octocat","username":"octocat"}"#,
        );

        client_for(&server, Some(TOKEN))
            .viewer()
            .expect("the redirect is followed");

        let first = server.requests();
        assert!(
            first
                .iter()
                .any(|r| r.header("authorization").is_some() || r.header("private-token").is_some()),
            "the first request is authenticated: {first:?}"
        );
        let followed = other.requests();
        assert_eq!(followed.len(), 1, "{followed:?}");
        for (name, value) in &followed[0].headers {
            assert!(!value.contains(TOKEN), "{name} forwards the token");
        }
        assert_eq!(followed[0].header("authorization"), None);
        assert_eq!(followed[0].header("private-token"), None);
    }
}

#[test]
fn a_rest_redirect_on_the_same_host_keeps_the_token() {
    // GitHub redirects a renamed repository to the same host; the sign-in must survive that.
    let server = Server::start();
    let moved = Server::start();
    let same_host = format!("http://127.0.0.1:{}/user", port_of(&moved));
    server.route_with_headers("GET", "/user", 301, &[("Location", &same_host)], "");
    moved.route("GET", "/user", 200, r#"{"login":"octocat"}"#);
    github(&server, Some(TOKEN)).viewer().expect("viewer");
    let followed = moved.requests();
    assert_eq!(followed.len(), 1, "{followed:?}");
    assert!(
        followed[0].header("authorization").is_some(),
        "{followed:?}"
    );
}

/// Whether an error's server-derived text is fit to show and log: at most 300 characters, with no
/// control character and nothing that hides or reorders text.
fn is_plain_server_text(text: &str) -> bool {
    text.chars().count() <= 300
        && !text.chars().any(|c| {
            c.is_control() || matches!(c, '\u{200B}' | '\u{202A}'..='\u{202E}' | '\u{3164}')
        })
}

#[test]
fn a_gitlab_rebase_failure_shows_its_reason_as_plain_text() {
    let server = Server::start();
    let mut mr = gl_mr(8, "opened", "2024-02-03T00:00:00Z");
    mr["sha"] = json!("unchanged");
    mr["rebase_in_progress"] = json!(false);
    mr["merge_error"] = json!(format!("x\u{202E}y\n{}", "z".repeat(1_000)));
    server.route(
        "GET",
        &format!("{GL}/merge_requests/8"),
        200,
        &mr.to_string(),
    );
    server.route(
        "PUT",
        &format!("{GL}/merge_requests/8/rebase"),
        202,
        r#"{"rebase_in_progress":true}"#,
    );
    match gitlab(&server, Some(TOKEN)).merge(8, MergeMethod::Rebase, None) {
        Err(Error::Api {
            status: 409,
            message,
        }) => {
            assert!(is_plain_server_text(&message), "{message:?}");
            assert!(message.contains("xy z"), "{message:?}");
        }
        other => panic!("{other:?}"),
    }
}

#[test]
fn a_malformed_redirect_is_reported_as_plain_text() {
    // The server's redirect target, quoted by the transport's error, hides and reorders text.
    let server = Server::start();
    let location = format!("/a\u{202E}b{}", "c".repeat(2_000));
    server.route_with_headers(
        "GET",
        "/repos/octo/hello/pulls",
        301,
        &[("Location", &location)],
        "",
    );
    match github(&server, Some(TOKEN)).list(StateFilter::Open, 10) {
        Err(Error::Network(message)) => assert!(is_plain_server_text(&message), "{message:?}"),
        other => panic!("{other:?}"),
    }
}

#[test]
fn an_unexpected_answer_quotes_the_server_as_plain_text() {
    // A field of the wrong type: the parser quotes the server's whole string.
    let server = Server::start();
    let filler = "\u{3164}".repeat(100_000);
    server.route(
        "GET",
        "/repos/octo/hello/pulls",
        200,
        &json!([{ "number": filler }]).to_string(),
    );
    match github(&server, Some(TOKEN)).list(StateFilter::Open, 10) {
        Err(Error::Parse(message)) => assert!(is_plain_server_text(&message), "{message:?}"),
        other => panic!("{other:?}"),
    }
}

/// The rollup reads no more of a response than any other request does (under 10 MiB).
#[test]
fn rollup_bodies_are_bounded() {
    const LIMIT: usize = 10 * 1024 * 1024;
    let server = Server::start();
    let client = github(&server, Some(TOKEN));
    let padded = |len: usize| {
        let head = r#"{"data":{"repository":{}},"pad":""#;
        let tail = r#""}"#;
        format!("{head}{}{tail}", " ".repeat(len - head.len() - tail.len()))
    };
    server.route("POST", "/graphql", 200, &padded(LIMIT));
    assert_eq!(
        client.rollup(&[1]),
        Ok(Vec::new()),
        "a body of exactly the limit is read"
    );
    server.route("POST", "/graphql", 200, &padded(LIMIT + 1));
    assert!(
        matches!(client.rollup(&[1]), Err(Error::Network(_))),
        "a body over the limit is refused"
    );
}

#[test]
fn gitlab_rollup_maps_a_page_in_one_query() {
    let server = Server::start();
    server.route(
        "POST",
        "/api/graphql",
        200,
        &json!({ "data": { "project": { "mergeRequests": { "nodes": [
            {
                "iid": "2",
                "headPipeline": { "status": "FAILED", "id": "gid://gitlab/Ci::Pipeline/1" },
                "approvedBy": { "nodes": [] },
            },
            {
                "iid": "1",
                "headPipeline": null,
                "approvedBy": { "nodes": [{ "username": "amy" }] },
                "unknown_field": [1, 2],
            },
            {
                "iid": "3",
                "headPipeline": { "status": "RUNNING" },
                "approvedBy": null,
            },
        ] } } } })
        .to_string(),
    );
    let client = gitlab(&server, Some(TOKEN));
    let rollup = client.rollup(&[1, 2, 3, 5]).expect("rollup");
    assert_eq!(
        rollup,
        [
            (
                1,
                Rollup {
                    checks: None,
                    review: Some(ReviewDecision::Approved),
                    comment_count: None
                }
            ),
            (
                2,
                Rollup {
                    checks: Some(CheckState::Failure),
                    review: None,
                    comment_count: None
                }
            ),
            (
                3,
                Rollup {
                    checks: Some(CheckState::Pending),
                    review: None,
                    comment_count: None
                }
            ),
        ],
        "in the order asked; an iid the project lacks is left out"
    );
    // The REST root is /api/v4; GraphQL is /api/graphql on the same host.
    let body = rollup_request(&server, "/api/graphql", Some(TOKEN));
    assert_eq!(
        body["variables"],
        json!({ "path": "group/sub/proj", "iids": ["1", "2", "3", "5"] })
    );
    let query = body["query"].as_str().expect("query");
    for field in ["mergeRequests(iids: $iids", "headPipeline", "approvedBy"] {
        assert!(query.contains(field), "{field} in {query}");
    }
    assert_no_token_leak(&client);

    // Without a token nothing is sent, even for a project anyone can read.
    let anonymous = Server::start();
    anonymous.route(
        "POST",
        "/api/graphql",
        200,
        r#"{"data":{"project":{"mergeRequests":{"nodes":[]}}}}"#,
    );
    assert_eq!(gitlab(&anonymous, None).rollup(&[4]), Ok(Vec::new()));
    assert!(
        anonymous.requests().is_empty(),
        "{:?}",
        anonymous.requests()
    );
}

#[test]
fn gitlab_rollup_errors_and_empty_data() {
    let server = Server::start();
    let r1 = reset_soon(1);
    let client = gitlab(&server, Some(TOKEN));
    let rollup = |status: u16, headers: &[(&str, &str)], body: &str| {
        server.route_with_headers("POST", "/api/graphql", status, headers, body);
        client.rollup(&[1])
    };
    assert_eq!(
        rollup(401, &[], r#"{"message":"401 Unauthorized"}"#),
        Err(Error::Unauthorized("401 Unauthorized".into()))
    );
    assert_eq!(
        rollup(429, &[("ratelimit-reset", r1.1.as_str())], "Retry later"),
        Err(Error::RateLimited { reset: Some(r1.0) })
    );
    assert_eq!(
        rollup(
            200,
            &[],
            r#"{"errors":[{"message":"Query has complexity of 300, which exceeds max complexity of 250"}]}"#
        ),
        Err(Error::Api {
            status: 200,
            message: "Query has complexity of 300, which exceeds max complexity of 250".into()
        })
    );
    assert_eq!(
        rollup(200, &[], r#"{"errors":[]}"#),
        Err(Error::Api {
            status: 200,
            message: "The GraphQL response carried no data".into()
        })
    );
    assert_eq!(
        rollup(500, &[], r#"{"message":"500 Internal Server Error"}"#),
        Err(Error::Api {
            status: 500,
            message: "500 Internal Server Error".into()
        })
    );
    assert!(matches!(rollup(200, &[], "{"), Err(Error::Parse(_))));
    // A project the token cannot see reads as null.
    assert_eq!(
        rollup(200, &[], r#"{"data":{"project":null}}"#),
        Ok(Vec::new())
    );
    assert_eq!(
        rollup(
            200,
            &[],
            r#"{"data":{"project":{"mergeRequests":{"nodes":[{"iid":"not a number"}]}}}}"#
        ),
        Ok(Vec::new())
    );
}

#[test]
fn checkout_refs() {
    assert_eq!(
        canopy_hosting::checkout_ref(ForgeKind::GitHub, 12),
        "refs/pull/12/head"
    );
    assert_eq!(
        canopy_hosting::checkout_ref(ForgeKind::GitLab, 12),
        "refs/merge-requests/12/head"
    );
}

#[test]
fn a_committers_picture_is_not_the_authors_picture() {
    let server = Server::start();
    let sha = "0123456789abcdef0123456789abcdef01234567";
    let author = format!("{}/author.png", server.base);
    let committer = format!("{}/committer.png", server.base);
    server.route(
        "GET",
        "/repos/octo/hello/commits",
        200,
        &json!([{
            "sha": sha,
            "author": {"avatar_url": author},
            "committer": {"avatar_url": committer},
            "commit": {
                "author": {"email": "author@example.com"},
                "committer": {"email": "committer@example.com"}
            },
            "unknown": true
        }])
        .to_string(),
    );
    server.route(
        "GET",
        "/api/v4/avatar?email=committer%40example.com&size=64",
        200,
        &json!({"avatar_url": committer}).to_string(),
    );
    server.route("GET", "/author.png", 200, "author");
    server.route("GET", "/committer.png", 200, "committer");
    for client in [github(&server, None), gitlab(&server, Some(TOKEN))] {
        let picture = client
            .author_avatar(sha, "committer@example.com")
            .expect("lookup")
            .expect("picture");
        assert_eq!(picture.download().expect("download"), b"committer");
    }
    let picture = github(&server, None)
        .author_avatar(sha, "author@example.com")
        .expect("lookup")
        .expect("picture");
    assert_eq!(picture.download().expect("download"), b"author");
    let requests = server.requests();
    assert_eq!(
        requests[0].target,
        format!("/repos/octo/hello/commits?sha={sha}&per_page=1")
    );
    assert_eq!(
        requests[2].header("authorization"),
        Some(&*format!("Bearer {TOKEN}"))
    );
    for i in [0, 1, 3, 4, 5] {
        assert!(requests[i].header("authorization").is_none());
    }
}

#[test]
fn a_missing_commit_identity_never_uses_someone_elses_picture() {
    let server = Server::start();
    let client = github(&server, None);
    let sha = "0123456789abcdef0123456789abcdef01234567";
    for people in [
        Value::Null,
        json!({"author": {"email": "other@example.com"}}),
        json!({"committer": {"email": "me@example.com"}}),
    ] {
        server.route(
            "GET",
            "/repos/octo/hello/commits",
            200,
            &json!([{
                "sha": sha,
                "author": {"avatar_url": format!("{}/other.png", server.base)},
                "committer": null,
                "commit": people
            }])
            .to_string(),
        );
        assert!(
            client
                .commit_avatar(sha, "me@example.com")
                .expect("lookup")
                .is_none()
        );
    }
    assert_eq!(server.requests().len(), 3, "no picture downloads");
}

#[test]
fn author_pictures_resolve_both_providers_and_download_without_tokens() {
    let server = Server::start();
    let sha = "0123456789abcdef0123456789abcdef01234567";
    let picture = format!("{}/picture.png", server.base);
    // The list endpoint answers with the commit and its author account but without the changed
    // files, which for a large commit would not fit the lookup's size limit.
    server.route(
        "GET",
        "/repos/octo/hello/commits",
        200,
        &json!([{"sha": sha, "author": {"avatar_url": picture}, "commit": {"author": {"email": "author+git@example.com"}}, "unknown": true}]).to_string(),
    );
    server.route(
        "GET",
        "/api/v4/avatar?email=author%2Bgit%40example.com&size=64",
        200,
        &json!({"avatar_url": picture}).to_string(),
    );
    server.route("GET", "/picture.png", 200, "image fixture bytes");
    for client in [github(&server, Some(TOKEN)), gitlab(&server, Some(TOKEN))] {
        let avatar = client
            .author_avatar(sha, "author+git@example.com")
            .unwrap()
            .unwrap();
        assert!(!format!("{avatar:?}").contains(TOKEN));
        assert_eq!(avatar.download().unwrap(), b"image fixture bytes");
    }
    let requests = server.requests();
    assert_eq!(requests.len(), 4);
    assert_eq!(
        requests[0].target,
        format!("/repos/octo/hello/commits?sha={sha}&per_page=1")
    );
    assert_eq!(
        requests[0].header("authorization"),
        Some(&*format!("Bearer {TOKEN}"))
    );
    assert_eq!(
        requests[2].header("authorization"),
        Some(&*format!("Bearer {TOKEN}"))
    );
    for request in [&requests[1], &requests[3]] {
        assert!(request.header("authorization").is_none());
        assert!(request.header("cookie").is_none());
        assert_eq!(request.target, "/picture.png");
    }
}

#[test]
fn a_switched_off_client_looks_up_no_author() {
    let server = Server::start();
    let sha = "0123456789abcdef0123456789abcdef01234567";
    let picture = format!("{}/picture.png", server.base);
    server.route(
        "GET",
        "/repos/octo/hello/commits",
        200,
        &json!([{"sha": sha, "author": {"avatar_url": picture}, "commit": {"author": {"email": "a@example.com"}}}]).to_string(),
    );
    server.route("GET", "/repos/octo/hello", 200, r#"{"id":1}"#);
    server.route(
        "GET",
        "/api/v4/avatar",
        200,
        &json!({"avatar_url": picture}).to_string(),
    );
    let on = Arc::new(AtomicBool::new(true));
    let client = github(&server, Some(TOKEN)).with_switch(Arc::clone(&on));
    client
        .author_avatar(sha, "a@example.com")
        .expect("lookup")
        .expect("a picture");
    // The tab lets the thread go: profile lookups stop like every other request.
    on.store(false, Ordering::SeqCst);
    assert!(matches!(
        client.author_avatar(sha, "a@example.com"),
        Err(Error::Stopped)
    ));
    assert_eq!(client.author_repository(), Err(Error::Stopped));
    let gitlab = gitlab(&server, Some(TOKEN)).with_switch(Arc::clone(&on));
    assert!(matches!(
        gitlab.author_avatar(sha, "a@example.com"),
        Err(Error::Stopped)
    ));
    let sent: Vec<String> = server.requests().into_iter().map(|r| r.target).collect();
    assert_eq!(
        sent,
        [format!("/repos/octo/hello/commits?sha={sha}&per_page=1")]
    );
}

#[test]
fn author_picture_redirects_and_off_host_urls_are_never_followed() {
    let server = Server::start();
    let other = Server::start();
    let sha = "0123456789abcdef0123456789abcdef01234567";
    let path = "/repos/octo/hello/commits".to_owned();
    let external = format!("{}/stolen", other.base);
    let client = github(&server, Some(TOKEN));
    server.route_with_headers("GET", &path, 302, &[("Location", &external)], "");
    client.author_avatar(sha, "a@example.com").unwrap_err();
    assert!(other.requests().is_empty());
    server.route(
        "GET",
        &path,
        200,
        &json!([{"sha":sha,"author":{"avatar_url":external},"commit":{"author":{"email":"a@example.com"}}}]).to_string(),
    );
    assert!(
        client
            .author_avatar(sha, "a@example.com")
            .unwrap()
            .is_none()
    );
    let own = format!("{}/picture", server.base);
    server.route(
        "GET",
        &path,
        200,
        &json!([{"sha":sha,"author":{"avatar_url":own},"commit":{"author":{"email":"a@example.com"}}}]).to_string(),
    );
    server.route_with_headers("GET", "/picture", 302, &[("Location", &external)], "");
    client
        .author_avatar(sha, "a@example.com")
        .unwrap()
        .unwrap()
        .download()
        .unwrap_err();
    assert!(other.requests().is_empty());
}

#[test]
fn author_picture_missing_accounts_errors_and_limits_keep_the_fallback() {
    let server = Server::start();
    let sha = "0123456789abcdef0123456789abcdef01234567";
    let path = "/repos/octo/hello/commits".to_owned();
    let client = github(&server, None);
    server.route(
        "GET",
        &path,
        200,
        &json!([{"sha":sha,"author":null}]).to_string(),
    );
    assert!(
        client
            .author_avatar(sha, "a@example.com")
            .unwrap()
            .is_none()
    );
    assert!(server.requests()[0].header("authorization").is_none());
    let count = server.requests().len();
    client
        .author_avatar("../../users", "a@example.com")
        .unwrap_err();
    assert_eq!(server.requests().len(), count);
    for status in [401, 403, 404, 429, 500] {
        server.route("GET", &path, status, r#"{"message":"Unavailable"}"#);
        client.author_avatar(sha, "a@example.com").unwrap_err();
        server.route(
            "GET",
            "/api/v4/avatar",
            status,
            r#"{"message":"Unavailable"}"#,
        );
        gitlab(&server, None)
            .author_avatar(sha, "a@example.com")
            .unwrap_err();
    }
    // No commit, or a different one than asked for, never yields someone else's picture.
    server.route("GET", &path, 200, "[]");
    assert!(
        client
            .author_avatar(sha, "a@example.com")
            .unwrap()
            .is_none()
    );
    server.route(
        "GET",
        &path,
        200,
        &json!([{"sha":"f".repeat(40),"author":{"avatar_url":format!("{}/picture",server.base)}}])
            .to_string(),
    );
    assert!(
        client
            .author_avatar(sha, "a@example.com")
            .unwrap()
            .is_none()
    );
    server.route("GET", &path, 200, "malformed");
    assert!(matches!(
        client.author_avatar(sha, "a@example.com"),
        Err(Error::Parse(_))
    ));
    server.route("GET", "/api/v4/avatar", 200, "malformed");
    assert!(matches!(
        gitlab(&server, None).author_avatar(sha, "a@example.com"),
        Err(Error::Parse(_))
    ));
    server.route(
        "GET",
        &path,
        200,
        &json!([{"sha":sha,"author":{"avatar_url":format!("{}/oversized",server.base)},"commit":{"author":{"email":"a@example.com"}}}])
            .to_string(),
    );
    server.route("GET", "/oversized", 200, &"x".repeat(2 * 1024 * 1024 + 1));
    client
        .author_avatar(sha, "a@example.com")
        .unwrap()
        .unwrap()
        .download()
        .unwrap_err();
}

#[test]
fn author_picture_lookups_tell_an_unpushed_commit_from_a_hidden_repository() {
    use canopy_hosting::avatars::is_unknown_commit;
    let server = Server::start();
    let sha = "0123456789abcdef0123456789abcdef01234567";
    let list = format!("/repos/octo/hello/commits?sha={sha}&per_page=1");
    let client = github(&server, None);
    // GitHub answers 404 on the list both for a commit it does not have and for a repository it
    // will not show. The lookup reports the 404 as it came; the caller asks about the repository
    // separately, once it has checked its off switch and budget.
    let miss = client.author_avatar(sha, "a@example.com").unwrap_err();
    assert!(matches!(miss, Error::NotFound(_)), "{miss:?}");
    assert!(!is_unknown_commit(&miss));
    let targets = |server: &Server| -> Vec<String> {
        server.requests().into_iter().map(|r| r.target).collect()
    };
    assert_eq!(targets(&server), [list.as_str()]);
    let hidden = client.author_repository().unwrap_err();
    assert!(matches!(hidden, Error::NotFound(_)), "{hidden:?}");
    server.route("GET", "/repos/octo/hello", 200, r#"{"id":1}"#);
    client
        .author_repository()
        .expect("a visible repository: the commit is the unknown one");
    assert_eq!(
        targets(&server),
        [list.as_str(), "/repos/octo/hello", "/repos/octo/hello"]
    );
    // The repository check carries the token only to its own host and follows no redirect.
    let signed_in = github(&server, Some(TOKEN));
    signed_in.author_repository().unwrap();
    assert_eq!(
        server.requests()[3].header("authorization"),
        Some(&*format!("Bearer {TOKEN}"))
    );
    server.route_with_headers(
        "GET",
        "/repos/octo/hello",
        301,
        &[("Location", "https://example.invalid/moved")],
        "",
    );
    assert!(matches!(
        signed_in.author_repository(),
        Err(Error::Api { status: 301, .. })
    ));
    // GitLab looks authors up by email, with no repository to ask about.
    let gitlab_miss = gitlab(&server, None)
        .author_avatar(sha, "a@example.com")
        .unwrap_err();
    assert!(matches!(gitlab_miss, Error::NotFound(_)));
    let count = server.requests().len();
    assert!(matches!(
        gitlab(&server, None).author_repository(),
        Err(Error::NotFound(_))
    ));
    assert_eq!(server.requests().len(), count, "GitLab sends nothing");
}

mod capture {
    //! Records every log event's fields, so a test can check what reached the log.

    use std::fmt::Write as _;
    use std::sync::{Arc, Mutex, PoisonError};

    use tracing::field::{Field, Visit};
    use tracing::span::{Attributes, Id, Record};
    use tracing::{Event, Metadata, Subscriber};

    #[derive(Clone, Default)]
    pub struct Logs(Arc<Mutex<Vec<String>>>);

    impl Logs {
        pub fn lines(&self) -> Vec<String> {
            self.0
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .clone()
        }
    }

    struct Line(String);

    impl Visit for Line {
        fn record_debug(&mut self, field: &Field, value: &dyn std::fmt::Debug) {
            let _ = write!(self.0, " {}={value:?}", field.name());
        }
    }

    impl Subscriber for Logs {
        fn enabled(&self, _: &Metadata<'_>) -> bool {
            true
        }
        fn new_span(&self, _: &Attributes<'_>) -> Id {
            Id::from_u64(1)
        }
        fn record(&self, _: &Id, _: &Record<'_>) {}
        fn record_follows_from(&self, _: &Id, _: &Id) {}
        fn event(&self, event: &Event<'_>) {
            let mut line = Line(String::new());
            event.record(&mut line);
            self.0
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .push(line.0);
        }
        fn enter(&self, _: &Id) {}
        fn exit(&self, _: &Id) {}
    }
}

/// A server that echoes the client's own token (of any form) or another token back: neither
/// reaches an error, which the app shows and logs, nor this crate's own log lines, even where
/// the message is cut short.
#[test]
fn tokens_in_server_words_never_reach_an_error_or_the_log() {
    // No known prefix: only the client's knowing its own token can find it.
    const OWN: &str = "plainsecretvalue0123456789";
    let logs = capture::Logs::default();
    let server = Server::start();
    let mut shown = Vec::new();
    // With one subscriber alive, tracing decides whether a log line is wanted by asking the
    // subscriber of the thread that first reaches it, and other tests' threads have none. A
    // second one makes it ask every live subscriber, this test's among them.
    let _second = tracing::Dispatch::new(capture::Logs::default());
    tracing::subscriber::with_default(logs.clone(), || {
        tracing::callsite::rebuild_interest_cache();
        let echo = format!("invalid token: {OWN}, also glpat-review-sentinel and ghp_abcdef123456");
        server.route(
            "POST",
            "/graphql",
            200,
            &json!({ "data": null, "errors": [{ "message": echo }] }).to_string(),
        );
        shown.push(github(&server, Some(OWN)).rollup(&[1]).map(drop));
        // The token straddles where a long message is cut.
        let long = format!("{} {OWN}", "x".repeat(290));
        server.route(
            "POST",
            "/graphql",
            401,
            &json!({ "message": long }).to_string(),
        );
        shown.push(github(&server, Some(OWN)).rollup(&[1]).map(drop));
        server.route(
            "POST",
            "/repos/octo/hello/issues/1/comments",
            422,
            &format!("bad credentials {OWN}"),
        );
        shown.push(github(&server, Some(OWN)).comment(1, "hi").map(drop));
        // A response of the wrong shape: the parser quotes the string it met.
        server.route(
            "GET",
            "/repos/octo/hello/pulls?state=all&sort=updated&direction=desc&per_page=3&page=1",
            200,
            &json!([OWN]).to_string(),
        );
        shown.push(
            github(&server, Some(OWN))
                .list(StateFilter::All, 3)
                .map(drop),
        );
    });
    let lines = logs.lines();
    assert!(
        lines.iter().any(|l| l.contains("hosting request")),
        "the log was captured: {lines:?}"
    );
    for result in &shown {
        let Err(e) = result else {
            panic!("every call fails: {shown:?}");
        };
        let text = e.to_string();
        assert!(text.contains("<redact"), "the token was replaced: {text}");
        for secret in ["plainsec", "glpat-review", "ghp_abc"] {
            assert!(!text.contains(secret), "{secret} in {text}");
        }
    }
    for line in &lines {
        for secret in ["plainsec", "glpat-review", "ghp_abc"] {
            assert!(!line.contains(secret), "{secret} in the log: {line}");
        }
    }
}

#[test]
fn a_list_page_is_one_request_and_says_whether_more_follow() {
    let server = Server::start();
    let full: Vec<Value> = (1..=100)
        .map(|n| gh_pull(n, "open", false, "2024-01-05T00:00:00Z"))
        .collect();
    let short: Vec<Value> = (101..=105)
        .map(|n| gh_pull(n, "open", false, "2024-01-04T00:00:00Z"))
        .collect();
    let base = "/repos/octo/hello/pulls?state=open&sort=updated&direction=desc&per_page=100";
    server.route(
        "GET",
        &format!("{base}&page=1"),
        200,
        &Value::Array(full).to_string(),
    );
    server.route(
        "GET",
        &format!("{base}&page=2"),
        200,
        &Value::Array(short).to_string(),
    );
    let client = github(&server, None);
    let first = client.list_page(StateFilter::Open, 1).expect("page 1");
    assert_eq!((first.rows.len(), first.more), (100, true));
    assert_eq!(server.requests().len(), 1);
    let second = client.list_page(StateFilter::Open, 2).expect("page 2");
    assert_eq!((second.rows.len(), second.more), (5, false));
    assert_eq!(second.rows[0].number, 101);
    assert_eq!(server.requests().len(), 2, "page 1 was not fetched again");
}

#[test]
fn a_closed_gitlab_page_interleaves_closed_and_merged_by_update_time() {
    let server = Server::start();
    let page = |state: &str| {
        format!(
            "{GL}/merge_requests?state={state}&order_by=updated_at&sort=desc&per_page=100&page=2&with_labels_details=true"
        )
    };
    server.route(
        "GET",
        &page("closed"),
        200,
        &json!([gl_mr(1, "closed", "2024-01-03T00:00:00Z")]).to_string(),
    );
    server.route(
        "GET",
        &page("merged"),
        200,
        &json!([
            gl_mr(2, "merged", "2024-01-05T00:00:00Z"),
            gl_mr(3, "merged", "2024-01-01T00:00:00Z")
        ])
        .to_string(),
    );
    let got = gitlab(&server, None)
        .list_page(StateFilter::Closed, 2)
        .expect("page 2");
    let order: Vec<u64> = got.rows.iter().map(|r| r.number).collect();
    assert_eq!(order, [2, 1, 3]);
    assert!(!got.more, "neither state filled its page");
}

fn gh_search_node(number: u64, state: &str) -> Value {
    json!({
        "number": number,
        "title": format!("Found {number}"),
        "isDraft": number == 2,
        "state": state,
        "createdAt": "2024-01-01T00:00:00Z",
        "updatedAt": "2024-01-02T00:00:00Z",
        "url": format!("https://github.com/octo/hello/pull/{number}"),
        "body": "A **long** description",
        "headRefName": format!("feature-{number}"),
        "baseRefName": "main",
        "isCrossRepository": number == 3,
        "author": { "login": "ann" },
        "labels": { "nodes": [{ "name": "bug" }] },
    })
}

fn search_variables(server: &Server, index: usize) -> Value {
    server.requests()[index].json()["variables"].clone()
}

#[test]
fn a_github_search_runs_on_the_host_and_pages_by_cursor() {
    let server = Server::start();
    let mut commented = gh_search_node(7, "OPEN");
    commented["comments"] = json!({"totalCount": 2});
    commented["labels"] = json!({"nodes": [{"name": "bug", "color": "FEF4BD"}]});
    server.route(
        "POST",
        "/graphql",
        200,
        &json!({ "data": { "search": {
            "pageInfo": { "hasNextPage": true, "endCursor": "CUR1" },
            "nodes": [commented, {}, gh_search_node(3, "MERGED")],
        } } })
        .to_string(),
    );
    let client = github(&server, Some(TOKEN));
    let query = RequestQuery {
        text: "needle".into(),
        author: Some("ann".into()),
        draft: Some(false),
        order: SearchOrder::Oldest,
    };
    let first = client
        .search_page(StateFilter::Open, &query, 1, None)
        .expect("page 1");
    let numbers: Vec<u64> = first.rows.iter().map(|r| r.number).collect();
    assert_eq!(numbers, [7, 3], "the empty node of another kind is skipped");
    assert_eq!(first.rows[1].state, RequestState::Merged);
    assert!(first.rows[1].from_fork);
    assert_eq!(first.rows[0].source_branch, "feature-7");
    assert_eq!(first.rows[0].description, "A long description");
    assert_eq!(first.rows[0].listed_comment_count(), Some(2));
    assert_eq!(first.rows[1].listed_comment_count(), None);
    assert_eq!(first.rows[0].labels[0].colour, Some([0xfe, 0xf4, 0xbd]));
    let body = server.requests()[0].json();
    assert!(
        body["query"]
            .as_str()
            .expect("query")
            .contains("nodes { name color }")
    );
    assert!(
        body["query"]
            .as_str()
            .expect("query")
            .contains("comments(first: 1) { totalCount }")
    );
    assert_eq!((first.more, first.cursor.as_deref()), (true, Some("CUR1")));
    let variables = search_variables(&server, 0);
    assert_eq!(
        variables["q"],
        "repo:octo/hello is:pr is:open draft:false author:ann \"needle\" in:title,body \
         sort:created-asc"
    );
    assert_eq!(variables["after"], Value::Null);

    client
        .search_page(StateFilter::Open, &query, 2, first.cursor.as_deref())
        .expect("page 2");
    assert_eq!(search_variables(&server, 1)["after"], "CUR1");

    let before = server.requests().len();
    assert!(
        client
            .search_page(StateFilter::Open, &query, 3, None)
            .is_err(),
        "a later page cannot start without the cursor of the one before"
    );
    assert_eq!(server.requests().len(), before, "nothing was sent");
}

#[test]
fn a_github_search_word_stays_plain_text() {
    let server = Server::start();
    server.route(
        "POST",
        "/graphql",
        200,
        &json!({ "data": { "search": { "pageInfo": {}, "nodes": [] } } }).to_string(),
    );
    let query = RequestQuery {
        text: "fix \"x\" repo:other/secret is:issue -label:wip \\\" a\u{7}b".into(),
        author: Some("ann org:evil".into()),
        ..RequestQuery::default()
    };
    let page = github(&server, Some(TOKEN))
        .search_page(StateFilter::All, &query, 1, None)
        .expect("page");
    assert!(!page.more && page.cursor.is_none());
    let q = search_variables(&server, 0)["q"]
        .as_str()
        .expect("string")
        .to_owned();
    assert_eq!(
        q,
        "repo:octo/hello is:pr \"fix\" \"x\" \"repoother/secret\" \"isissue\" \"-labelwip\" \"ab\" \
         in:title,body sort:updated-desc",
        "an author that is not a login is dropped, every word is quoted without its colon"
    );
}

#[test]
fn a_github_search_sends_at_most_eight_words() {
    let server = Server::start();
    server.route(
        "POST",
        "/graphql",
        200,
        &json!({ "data": { "search": { "nodes": [] } } }).to_string(),
    );
    let query = RequestQuery {
        text: "a b c d e f g h i j".into(),
        ..RequestQuery::default()
    };
    github(&server, Some(TOKEN))
        .search_page(StateFilter::Closed, &query, 1, None)
        .expect("page");
    let q = search_variables(&server, 0)["q"]
        .as_str()
        .expect("q")
        .to_owned();
    assert_eq!(q.matches('"').count(), 2 * canopy_hosting::SEARCH_WORDS);
    assert!(q.contains("is:closed") && !q.contains("\"i\""));
}

#[test]
fn an_empty_query_is_the_plain_list_and_search_needs_a_token_on_github_only() {
    let server = Server::start();
    server.route(
        "GET",
        "/repos/octo/hello/pulls?state=open&sort=updated&direction=desc&per_page=100&page=1",
        200,
        &json!([gh_pull(1, "open", false, "2024-01-05T00:00:00Z")]).to_string(),
    );
    let client = github(&server, None);
    assert!(!client.can_search());
    assert!(github(&server, Some(TOKEN)).can_search());
    assert!(gitlab(&server, None).can_search());
    let page = client
        .search_page(StateFilter::Open, &RequestQuery::default(), 1, None)
        .expect("page");
    assert_eq!(page.rows.len(), 1);
    assert_eq!(server.requests()[0].method, "GET");
}

#[test]
fn a_gitlab_search_uses_the_list_parameters_and_interleaves_closed_and_merged() {
    let server = Server::start();
    server.route(
        "GET",
        "/api/v4/version",
        200,
        r#"{"version":"18.11.0","revision":"abc"}"#,
    );
    let target = |state: &str| {
        format!(
            "{GL}/merge_requests?state={state}&order_by=created_at&sort=asc&per_page=100&page=1&with_labels_details=true\
             &search=two%20words&in=title,description&author_username=bob&wip=no"
        )
    };
    let mr = |iid, state, created: &str| {
        let mut v = gl_mr(iid, state, "2024-03-01T00:00:00Z");
        v["created_at"] = json!(created);
        v
    };
    server.route(
        "GET",
        &target("closed"),
        200,
        &json!([mr(1, "closed", "2024-01-03T00:00:00Z")]).to_string(),
    );
    server.route(
        "GET",
        &target("merged"),
        200,
        &json!([
            mr(2, "merged", "2024-01-01T00:00:00Z"),
            mr(3, "merged", "2024-01-09T00:00:00Z")
        ])
        .to_string(),
    );
    let query = RequestQuery {
        text: "two  words".into(),
        author: Some("bob".into()),
        draft: Some(false),
        order: SearchOrder::Oldest,
    };
    let page = gitlab(&server, Some(TOKEN))
        .search_page(StateFilter::Closed, &query, 1, None)
        .expect("page");
    let order: Vec<u64> = page.rows.iter().map(|r| r.number).collect();
    assert_eq!(order, [2, 1, 3]);
    assert!(!page.more && page.cursor.is_none());
}

/// The merge request list targets a GitLab client asked for, in order.
fn gitlab_list_targets(server: &Server) -> Vec<String> {
    server
        .requests()
        .into_iter()
        .filter(|r| r.target.contains("/merge_requests"))
        .map(|r| r.target)
        .collect()
}

/// The `GET /version` requests the server saw.
fn version_requests(server: &Server) -> Vec<server::Recorded> {
    server
        .requests()
        .into_iter()
        .filter(|r| r.target == "/api/v4/version")
        .collect()
}

fn draft_query(draft: bool) -> RequestQuery {
    RequestQuery {
        draft: Some(draft),
        ..RequestQuery::default()
    }
}

#[test]
fn gitlab_19_and_newer_filters_drafts_with_draft() {
    for version in ["19.0.0", "19.6.1-ee", "20.0.0-pre"] {
        let server = Server::start();
        server.route(
            "GET",
            "/api/v4/version",
            200,
            &json!({ "version": version, "revision": "abc" }).to_string(),
        );
        server.route("GET", &format!("{GL}/merge_requests"), 200, "[]");
        let client = gitlab(&server, Some(TOKEN));
        client
            .search_page(StateFilter::Open, &draft_query(true), 1, None)
            .expect("drafts");
        client
            .search_page(StateFilter::Open, &draft_query(false), 1, None)
            .expect("ready");
        let targets = gitlab_list_targets(&server);
        assert_eq!(targets.len(), 2, "{version}: {targets:?}");
        assert!(
            targets[0].ends_with("&draft=true"),
            "{version}: {targets:?}"
        );
        assert!(
            targets[1].ends_with("&draft=false"),
            "{version}: {targets:?}"
        );
        assert!(
            targets.iter().all(|t| !t.contains("wip")),
            "{version}: {targets:?}"
        );
        let seen = version_requests(&server);
        assert_eq!(seen.len(), 1, "{version}: the version is read once");
        assert_eq!(
            seen[0].header("authorization"),
            Some(&*format!("Bearer {TOKEN}")),
            "the version is read with the host's own sign-in"
        );
        assert_no_token_leak(&client);
    }
}

#[test]
fn gitlab_before_19_filters_drafts_with_wip() {
    for version in ["18.11.3-ee", "17.0.0", "9.5.0"] {
        let server = Server::start();
        server.route(
            "GET",
            "/api/v4/version",
            200,
            &json!({ "version": version, "revision": "abc" }).to_string(),
        );
        server.route("GET", &format!("{GL}/merge_requests"), 200, "[]");
        let client = gitlab(&server, Some(TOKEN));
        client
            .search_page(StateFilter::Open, &draft_query(true), 1, None)
            .expect("drafts");
        client
            .search_page(StateFilter::Open, &draft_query(false), 1, None)
            .expect("ready");
        let targets = gitlab_list_targets(&server);
        assert!(targets[0].ends_with("&wip=yes"), "{version}: {targets:?}");
        assert!(targets[1].ends_with("&wip=no"), "{version}: {targets:?}");
        assert!(
            targets.iter().all(|t| !t.contains("draft")),
            "{version}: {targets:?}"
        );
        assert_eq!(version_requests(&server).len(), 1, "{version}");
    }
}

/// Two draft searches (drafts, then the rest) on a GitLab whose `/version` answers `status`
/// with `body` and `headers`; returns the list targets and how many version requests were made.
fn two_draft_searches_after(
    status: u16,
    headers: &[(&str, &str)],
    body: &str,
) -> (Vec<String>, usize) {
    let server = Server::start();
    server.route_with_headers("GET", "/api/v4/version", status, headers, body);
    server.route("GET", &format!("{GL}/merge_requests"), 200, "[]");
    let client = gitlab(&server, Some(TOKEN));
    for draft in [true, false] {
        client
            .search_page(StateFilter::Open, &draft_query(draft), 1, None)
            .expect("the search still runs");
    }
    (
        gitlab_list_targets(&server),
        version_requests(&server).len(),
    )
}

#[test]
fn gitlab_that_answers_without_a_version_uses_wip_and_is_not_asked_again() {
    let answers: [(u16, &str); 7] = [
        (401, r#"{"message":"401 Unauthorized"}"#),
        (403, r#"{"message":"403 Forbidden"}"#),
        (404, r#"{"message":"404 Not Found"}"#),
        (400, r#"{"message":"400 Bad request"}"#),
        (422, r#"{"message":"422 Unprocessable"}"#),
        (200, r#"{"version":"soon","revision":"abc"}"#),
        (200, "{}"),
    ];
    for (status, body) in answers {
        let (targets, asked) = two_draft_searches_after(status, &[], body);
        assert!(targets[0].ends_with("&wip=yes"), "{status}: {targets:?}");
        assert!(targets[1].ends_with("&wip=no"), "{status}: {targets:?}");
        assert_eq!(asked, 1, "{status} {body}: the answer is final");
    }
}

/// Status, headers and body of one canned answer.
type Answer<'a> = (u16, Vec<(&'a str, &'a str)>, &'a str);

#[test]
fn gitlab_failing_in_passing_uses_wip_but_is_asked_again() {
    let (_, reset_text) = reset_soon(0);
    let answers: [Answer<'_>; 5] = [
        (500, vec![], "oops"),
        (502, vec![], r#"{"message":"Bad Gateway"}"#),
        (503, vec![], r#"{"message":"unavailable"}"#),
        (
            429,
            vec![("ratelimit-reset", reset_text.as_str())],
            r#"{"message":"Retry later"}"#,
        ),
        (200, vec![], "<html>a proxy page</html>"),
    ];
    for (status, headers, body) in answers {
        let (targets, asked) = two_draft_searches_after(status, &headers, body);
        assert!(targets[0].ends_with("&wip=yes"), "{status}: {targets:?}");
        assert!(targets[1].ends_with("&wip=no"), "{status}: {targets:?}");
        assert_eq!(asked, 2, "{status}: a failure that may pass is not kept");
    }
}

#[test]
fn gitlab_asks_again_after_a_failure_and_keeps_the_answer() {
    let server = Server::start();
    server.route("GET", &format!("{GL}/merge_requests"), 200, "[]");
    server.route("GET", "/api/v4/version", 503, r#"{"message":"down"}"#);
    let client = gitlab(&server, Some(TOKEN));
    client
        .search_page(StateFilter::Open, &draft_query(true), 1, None)
        .expect("drafts while it is down");
    server.route(
        "GET",
        "/api/v4/version",
        200,
        r#"{"version":"19.2.0-ee","revision":"abc"}"#,
    );
    for _ in 0..2 {
        client
            .search_page(StateFilter::Open, &draft_query(true), 1, None)
            .expect("drafts");
    }
    let targets = gitlab_list_targets(&server);
    assert!(targets[0].ends_with("&wip=yes"), "{targets:?}");
    assert!(targets[1].ends_with("&draft=true"), "{targets:?}");
    assert!(targets[2].ends_with("&draft=true"), "{targets:?}");
    assert_eq!(version_requests(&server).len(), 2, "down once, then kept");
}

#[test]
fn gitlab_reads_no_version_without_a_draft_filter() {
    let server = Server::start();
    server.route("GET", &format!("{GL}/merge_requests"), 200, "[]");
    let query = RequestQuery {
        text: "fix".into(),
        ..RequestQuery::default()
    };
    gitlab(&server, Some(TOKEN))
        .search_page(StateFilter::Open, &query, 1, None)
        .expect("page");
    assert!(version_requests(&server).is_empty());
    let targets = gitlab_list_targets(&server);
    assert!(
        targets
            .iter()
            .all(|t| !t.contains("wip") && !t.contains("draft")),
        "{targets:?}"
    );
}

#[test]
fn a_gitlab_client_without_a_sign_in_filters_drafts_with_wip_and_reads_no_version() {
    let server = Server::start();
    server.route(
        "GET",
        "/api/v4/version",
        200,
        r#"{"version":"19.0.0","revision":"abc"}"#,
    );
    server.route("GET", &format!("{GL}/merge_requests"), 200, "[]");
    let client = gitlab(&server, None);
    for draft in [true, false] {
        client
            .search_page(StateFilter::Open, &draft_query(draft), 1, None)
            .expect("the list is public");
    }
    let targets = gitlab_list_targets(&server);
    assert!(targets[0].ends_with("&wip=yes"), "{targets:?}");
    assert!(targets[1].ends_with("&wip=no"), "{targets:?}");
    assert!(
        version_requests(&server).is_empty(),
        "GitLab refuses it without a sign-in"
    );
}

#[test]
fn a_stopped_gitlab_client_sends_no_search() {
    let server = Server::start();
    let switch = Arc::new(AtomicBool::new(false));
    let client = gitlab(&server, Some(TOKEN)).with_switch(Arc::clone(&switch));
    let err = client
        .search_page(StateFilter::Open, &draft_query(true), 1, None)
        .expect_err("stopped");
    assert!(matches!(err, Error::Stopped), "{err:?}");
    assert!(server.requests().is_empty());
}

#[test]
fn github_details_folds_reviews_from_the_next_page() {
    let server = Server::start();
    let pull = gh_pull(5, "open", false, "2024-01-05T00:00:00Z");
    server.route("GET", "/repos/octo/hello/pulls/5", 200, &pull.to_string());
    let reviews = "/repos/octo/hello/pulls/5/reviews";
    server.route_with_headers(
        "GET",
        reviews,
        200,
        &[(
            "Link",
            "</repositories/42/pulls/5/reviews?page=2&per_page=100>; rel=\"next\"",
        )],
        r#"[{"user":{"login":"cy"},"state":"CHANGES_REQUESTED"}]"#,
    );
    server.route(
        "GET",
        &format!("{reviews}?per_page=100&page=2"),
        200,
        r#"[{"user":{"login":"cy"},"state":"APPROVED"}]"#,
    );
    let d = github(&server, Some(TOKEN)).details(5).expect("details");
    assert_eq!(d.reviews[0].state, "Approved");
}

#[test]
fn gitlab_details_fetches_another_page_of_notes_before_filtering_system_notes() {
    let server = Server::start();
    let mr = gl_mr(4, "opened", "2024-02-03T00:00:00Z");
    server.route(
        "GET",
        &format!("{GL}/merge_requests/4"),
        200,
        &mr.to_string(),
    );
    let notes = format!("{GL}/merge_requests/4/notes");
    server.route_with_headers(
        "GET",
        &notes,
        200,
        &[("X-Next-Page", "2")],
        r#"[{"system":true,"body":"Automatically updated"}]"#,
    );
    server.route(
        "GET",
        &format!("{notes}?sort=asc&order_by=created_at&per_page=100&page=2"),
        200,
        r#"[{"body":"Human comment","author":{"username":"eve"}}]"#,
    );
    let d = gitlab(&server, Some(TOKEN)).details(4).expect("details");
    assert_eq!(d.comments.len(), 1);
    assert_eq!(d.comments[0].author, "eve");
}

fn capped_github_review_history(server: &Server) {
    let pull = gh_pull(5, "open", false, "2024-01-05T00:00:00Z");
    server.route("GET", "/repos/octo/hello/pulls/5", 200, &pull.to_string());
    let reviews = "/repos/octo/hello/pulls/5/reviews";
    let first = format!("<{reviews}?page=2>; rel=\"next\", <{reviews}?page=8>; rel=\"last\"");
    server.route_with_headers(
        "GET",
        reviews,
        200,
        &[("Link", &first)],
        r#"[{"user":{"login":"cy"},"state":"CHANGES_REQUESTED"}]"#,
    );
    for page in 5..8 {
        let next = format!("<{reviews}?page={}>; rel=\"next\"", page + 1);
        server.route_with_headers(
            "GET",
            &format!("{reviews}?per_page=100&page={page}"),
            200,
            &[("Link", &next)],
            "[]",
        );
    }
    server.route(
        "GET",
        &format!("{reviews}?per_page=100&page=8"),
        200,
        r#"[{"user":{"login":"cy"},"state":"APPROVED"}]"#,
    );
}

fn review_decision_reply(number: u64, head: &str, decision: Option<&str>) -> String {
    json!({ "data": { "repository": { "pullRequest": {
        "id": "mock-pull-node-5", "number": number, "headRefOid": head, "reviewDecision": decision,
    } } } })
    .to_string()
}

#[test]
fn github_capped_history_uses_current_review_decision_without_relabeling_history() {
    let server = Server::start();
    capped_github_review_history(&server);
    let mut pull = gh_pull(5, "open", false, "2024-01-05T00:00:00Z");
    pull["base"]["repo"]["full_name"] = json!("Octo/Hello");
    server.route("GET", "/repos/octo/hello/pulls/5", 200, &pull.to_string());
    server.route(
        "POST",
        "/graphql",
        200,
        &review_decision_reply(5, "abc123", Some("REVIEW_REQUIRED")),
    );
    let d = github(&server, Some(TOKEN)).details(5).expect("details");
    assert!(d.incomplete.reviews);
    assert_eq!(d.reviews[0].state, "Approved");
    assert_eq!(d.current_review_decision, Some(ReviewDecision::Required));
    let requests = server.requests();
    let verdict_calls: Vec<_> = requests.iter().filter(|r| r.target == "/graphql").collect();
    assert_eq!(verdict_calls.len(), 1);
    assert_eq!(
        verdict_calls[0].header("authorization"),
        Some(format!("Bearer {TOKEN}").as_str())
    );
    let body = verdict_calls[0].json();
    assert_eq!(
        body["variables"],
        json!({"owner":"octo","name":"hello","number":5})
    );
    let query = body["query"].as_str().expect("query");
    assert!(query.contains("id number headRefOid reviewDecision"));
    assert!(!query.contains("latestOpinionatedReviews"));
    let reviews = "/repos/octo/hello/pulls/5/reviews";
    assert_eq!(
        server
            .requests()
            .iter()
            .filter(|r| r.target.starts_with(reviews))
            .count(),
        5
    );
}

#[test]
fn github_capped_history_cannot_supply_an_unverified_verdict() {
    for reply in [
        review_decision_reply(5, "stale", Some("APPROVED")),
        review_decision_reply(5, "abc123", Some("APPROVED"))
            .replace("mock-pull-node-5", "other-pull-node"),
        review_decision_reply(6, "abc123", Some("APPROVED")),
        review_decision_reply(5, "abc123", None),
        review_decision_reply(5, "abc123", Some("UNKNOWN")),
    ] {
        let server = Server::start();
        capped_github_review_history(&server);
        server.route("POST", "/graphql", 200, &reply);
        let d = github(&server, Some(TOKEN)).details(5).expect("details");
        assert!(d.incomplete.reviews);
        assert_eq!(d.current_review_decision, None);
    }
    let server = Server::start();
    capped_github_review_history(&server);
    let d = github(&server, None).details(5).expect("anonymous details");
    assert!(d.incomplete.reviews);
    assert_eq!(d.current_review_decision, None);
    assert!(server.requests().iter().all(|r| r.target != "/graphql"));
    let server = Server::start();
    capped_github_review_history(&server);
    server.route("POST", "/graphql", 404, "{}");
    let d = github(&server, Some(TOKEN))
        .details(5)
        .expect("REST details");
    assert!(d.incomplete.reviews);
    assert_eq!(d.current_review_decision, None);
}

#[test]
fn github_capped_history_does_not_query_the_old_name_of_a_renamed_repo() {
    for (repository, node_id) in [
        (
            json!({"full_name": "octo/renamed"}),
            json!("mock-pull-node-5"),
        ),
        (Value::Null, json!("mock-pull-node-5")),
        (json!({"full_name": "octo/hello"}), Value::Null),
    ] {
        let server = Server::start();
        capped_github_review_history(&server);
        let mut pull = gh_pull(5, "open", false, "2024-01-05T00:00:00Z");
        pull["base"]["repo"] = repository;
        pull["node_id"] = node_id;
        server.route("GET", "/repos/octo/hello/pulls/5", 200, &pull.to_string());
        let d = github(&server, Some(TOKEN))
            .details(5)
            .expect("REST details");
        assert!(d.incomplete.reviews);
        assert_eq!(d.current_review_decision, None);
        assert!(server.requests().iter().all(|r| r.target != "/graphql"));
    }
}

#[test]
fn disabling_the_host_during_rest_details_cancels_the_verdict_request() {
    let server = Server::start();
    capped_github_review_history(&server);
    let on = Arc::new(AtomicBool::new(true));
    let switch = Arc::clone(&on);
    server.on(
        "GET",
        "/repos/octo/hello/commits/abc123/status",
        move || {
            switch.store(false, Ordering::SeqCst);
        },
    );
    let error = github(&server, Some(TOKEN))
        .with_switch(on)
        .details(5)
        .expect_err("disabled");
    assert!(matches!(error, Error::Stopped));
    assert!(server.requests().iter().all(|r| r.target != "/graphql"));
}

#[test]
fn github_a_limited_verdict_keeps_rest_details_and_waits_before_retrying() {
    let server = Server::start();
    capped_github_review_history(&server);
    server.route_with_headers("POST", "/graphql", 429, &[("Retry-After", "60")], "{}");
    let client = github(&server, Some(TOKEN));
    for _ in 0..2 {
        let d = client.details(5).expect("REST details");
        assert!(d.incomplete.reviews);
        assert_eq!(d.reviews[0].state, "Approved");
        assert_eq!(d.current_review_decision, None);
    }
    assert_eq!(
        server
            .requests()
            .iter()
            .filter(|r| r.target == "/graphql")
            .count(),
        1
    );
}

#[test]
fn a_rate_limited_rollup_holds_the_capped_review_verdict_on_the_same_client() {
    let server = Server::start();
    capped_github_review_history(&server);
    server.route_with_headers("POST", "/graphql", 429, &[("Retry-After", "60")], "{}");
    let client = github(&server, Some(TOKEN));
    assert!(matches!(
        client.rollup(&[5]),
        Err(Error::RateLimited { .. })
    ));
    let d = client.details(5).expect("REST details remain usable");
    assert!(d.incomplete.reviews);
    assert_eq!(d.current_review_decision, None);
    assert_eq!(
        server
            .requests()
            .iter()
            .filter(|r| r.target == "/graphql")
            .count(),
        1
    );
}

#[test]
fn github_review_verdict_does_not_run_for_an_early_failure_or_five_complete_pages() {
    for fail in [true, false] {
        let server = Server::start();
        let pull = gh_pull(5, "open", false, "2024-01-05T00:00:00Z");
        server.route("GET", "/repos/octo/hello/pulls/5", 200, &pull.to_string());
        let reviews = "/repos/octo/hello/pulls/5/reviews";
        for page in 1..=5 {
            let target = if page == 1 {
                reviews.to_owned()
            } else {
                format!("{reviews}?per_page=100&page={page}")
            };
            if page == 2 && fail {
                server.route("GET", &target, 404, "{}");
                break;
            }
            if page < 5 {
                let next = format!("<{reviews}?page={}>; rel=\"next\"", page + 1);
                server.route_with_headers("GET", &target, 200, &[("Link", &next)], "[]");
            } else {
                server.route("GET", &target, 200, "[]");
            }
        }
        let d = github(&server, Some(TOKEN)).details(5).expect("details");
        assert_eq!(d.incomplete.reviews, fail);
        assert_eq!(d.current_review_decision, None);
        assert!(server.requests().iter().all(|r| r.target != "/graphql"));
    }
}

#[test]
fn a_rate_limit_on_a_later_detail_page_is_reported_without_requesting_other_lists() {
    let server = Server::start();
    let pull = gh_pull(5, "open", false, "2024-01-05T00:00:00Z");
    server.route("GET", "/repos/octo/hello/pulls/5", 200, &pull.to_string());
    let reviews = "/repos/octo/hello/pulls/5/reviews";
    server.route_with_headers(
        "GET",
        reviews,
        200,
        &[(
            "Link",
            "</repos/octo/hello/pulls/5/reviews?page=2>; rel=\"next\"",
        )],
        "[]",
    );
    server.route_with_headers(
        "GET",
        &format!("{reviews}?per_page=100&page=2"),
        429,
        &[("Retry-After", "120")],
        r#"{"message":"Rate limit exceeded"}"#,
    );
    let err = github(&server, Some(TOKEN))
        .details(5)
        .expect_err("page rate limit");
    assert!(matches!(err, Error::RateLimited { reset: Some(_) }));
    assert_eq!(server.requests().len(), 3);
}

#[test]
fn a_noncontiguous_next_page_does_not_make_comments_look_complete() {
    let server = Server::start();
    let pull = gh_pull(5, "open", false, "2024-01-05T00:00:00Z");
    server.route("GET", "/repos/octo/hello/pulls/5", 200, &pull.to_string());
    let comments = "/repos/octo/hello/issues/5/comments";
    server.route_with_headers(
        "GET",
        comments,
        200,
        &[(
            "Link",
            "</repos/octo/hello/issues/5/comments?page=3>; rel=\"next\"",
        )],
        r#"[{"body":"First comment","user":{"login":"cy"}}]"#,
    );
    let d = github(&server, Some(TOKEN)).details(5).expect("details");
    assert!(d.incomplete.comments);
    assert_eq!(d.comments.len(), 1);
    assert_eq!(
        server
            .requests()
            .iter()
            .filter(|r| r.target.starts_with(comments))
            .count(),
        1
    );
}

/// GitHub's repository resource, with a field nobody knows.
fn gh_repository() -> Value {
    json!({
        "id": 7,
        "full_name": "octo/hello",
        "description": "  A greeting\u{202e}, twice\na day ",
        "topics": ["cli", "rust", " "],
        "visibility": "public",
        "private": false,
        "archived": true,
        "fork": true,
        "parent": { "full_name": "upstream/hello", "html_url": "https://evil.example/" },
        "stargazers_count": 1200,
        "forks_count": 34,
        "subscribers_count": 5,
        "has_issues": true,
        "open_issues_count": 12,
        "default_branch": "main",
        "license": { "name": "MIT License", "spdx_id": "MIT" },
        "language": "Rust",
        "pushed_at": "2024-01-05T00:00:00Z",
        "a_field_from_the_future": { "x": 1 },
    })
}

#[test]
fn github_repository_details_map_every_field_and_tell_issues_from_pull_requests() {
    let server = Server::start();
    server.route(
        "GET",
        "/repos/octo/hello",
        200,
        &gh_repository().to_string(),
    );
    let base = &server.base;
    // GitHub's own links name the repository by its number.
    server.route_with_headers(
        "GET",
        "/repos/octo/hello/pulls?state=open&per_page=1",
        200,
        &[(
            "Link",
            &format!(
                "<{base}/repositories/7/pulls?state=open&per_page=1&page=2>; rel=\"next\", \
                 <{base}/repositories/7/pulls?state=open&per_page=1&page=4>; rel=\"last\""
            ),
        )],
        "[{}]",
    );
    let client = github(&server, Some(TOKEN));
    let details = client.repository().expect("details");
    assert_eq!(
        details,
        RepositoryDetails {
            description: Some("A greeting, twice a day".into()),
            topics: vec!["cli".into(), "rust".into()],
            visibility: Some(RepositoryVisibility::Public),
            archived: true,
            fork_of: Some("upstream/hello".into()),
            stars: Some(1200),
            forks: Some(34),
            watchers: Some(5),
            open_issues: Some(8),
            open_requests: Some(4),
            default_branch: Some("main".into()),
            licence: Some("MIT".into()),
            language: Some("Rust".into()),
            last_activity: Some(1_704_412_800),
        }
    );
    let requests = server.requests();
    assert_eq!(requests.len(), 2, "{requests:?}");
    for request in &requests {
        assert_eq!(
            request.header("authorization"),
            Some(&*format!("Bearer {TOKEN}"))
        );
        assert!(!request.target.contains(TOKEN));
    }
    assert_no_token_leak(&client);
}

#[test]
fn gitlab_project_details_map_every_field() {
    let server = Server::start();
    let project = GL;
    let answer = json!({
        "id": 9,
        "description": "Tools",
        "topics": ["ci"],
        "visibility": "internal",
        "archived": false,
        "forked_from_project": { "path_with_namespace": "group/origin" },
        "star_count": 3,
        "forks_count": 0,
        "open_issues_count": 2,
        "default_branch": "trunk",
        "license": { "key": "gpl-3.0", "name": "GNU General Public License v3.0", "nickname": "GNU GPLv3" },
        "last_activity_at": "2024-01-05T00:00:00.000Z",
        "a_field_from_the_future": [],
    });
    server.route(
        "GET",
        &format!("{project}?license=true"),
        200,
        &answer.to_string(),
    );
    server.route_with_headers(
        "GET",
        &format!("{project}/merge_requests?state=opened&per_page=1"),
        200,
        &[("X-Total", "17")],
        "[{}]",
    );
    server.route(
        "GET",
        &format!("{project}/languages"),
        200,
        r#"{"Shell": 8.5, "Go": 91.5}"#,
    );
    let details = gitlab(&server, None).repository().expect("details");
    assert_eq!(
        details,
        RepositoryDetails {
            description: Some("Tools".into()),
            topics: vec!["ci".into()],
            visibility: Some(RepositoryVisibility::Internal),
            archived: false,
            fork_of: Some("group/origin".into()),
            stars: Some(3),
            forks: Some(0),
            watchers: None,
            open_issues: Some(2),
            open_requests: Some(17),
            default_branch: Some("trunk".into()),
            licence: Some("GNU GPLv3".into()),
            language: Some("Go".into()),
            last_activity: Some(1_704_412_800),
        }
    );
    let requests = server.requests();
    assert_eq!(requests.len(), 3);
    assert!(
        requests.iter().all(|r| r.header("authorization").is_none()),
        "signed out"
    );
}

/// What a host, edition or sign-in leaves out, or sends in a shape nobody expects, is missing and
/// not a zero; the rest still shows.
#[test]
fn repository_details_leave_out_what_the_host_does_not_give() {
    let server = Server::start();
    let bare = json!({
        "id": 7, "description": null, "topics": 4, "has_issues": false, "open_issues_count": 3,
        "stargazers_count": "many", "license": { "name": "Other", "spdx_id": "NOASSERTION" },
        "private": true,
    });
    server.route("GET", "/repos/octo/hello", 200, &bare.to_string());
    server.route("GET", "/repos/octo/hello/pulls", 200, "[{}]");
    let details = github(&server, Some(TOKEN)).repository().expect("details");
    assert_eq!(
        details,
        RepositoryDetails {
            visibility: Some(RepositoryVisibility::Private),
            open_requests: Some(1),
            licence: Some("Other".into()),
            ..RepositoryDetails::default()
        },
        "issues are off, so there is no count of them"
    );

    // Without the number of pull requests, GitHub's count of issues says nothing.
    server.route(
        "GET",
        "/repos/octo/hello",
        200,
        &gh_repository().to_string(),
    );
    server.route("GET", "/repos/octo/hello/pulls", 403, r#"{"message":"No"}"#);
    let details = github(&server, Some(TOKEN)).repository().expect("details");
    assert_eq!((details.open_issues, details.open_requests), (None, None));
    assert_eq!(details.stars, Some(1200));

    // GitLab past 10 000: pages, but no total. A failure of either extra part hides only itself.
    let project = GL;
    server.route("GET", project, 200, r#"{"id": 9, "star_count": 1}"#);
    server.route_with_headers(
        "GET",
        &format!("{project}/merge_requests"),
        200,
        &[("X-Next-Page", "2")],
        "[{}]",
    );
    server.route("GET", &format!("{project}/languages"), 500, "");
    let details = gitlab(&server, Some(TOKEN)).repository().expect("details");
    assert_eq!(
        details,
        RepositoryDetails {
            stars: Some(1),
            ..RepositoryDetails::default()
        }
    );
}

#[test]
fn a_renamed_repository_is_read_by_its_number_on_the_same_api_and_nowhere_else() {
    let server = Server::start();
    let elsewhere = Server::start();
    let moved = |to: &str| {
        server.route_with_headers(
            "GET",
            "/repos/octo/hello",
            301,
            &[("Location", to)],
            r#"{"message":"Moved Permanently"}"#,
        );
        github(&server, Some(TOKEN)).repository()
    };
    server.route("GET", "/repositories/7", 200, &gh_repository().to_string());
    server.route("GET", "/repositories/7/pulls", 200, "[]");
    let details = moved(&format!("{}/repositories/7", server.base)).expect("followed");
    assert_eq!(
        (details.stars, details.open_requests),
        (Some(1200), Some(0))
    );

    for to in [
        format!("{}/repositories/7", elsewhere.base),
        "//evil.example/repositories/7".into(),
        "/repositories/7/../../user".into(),
        "/user".into(),
        "/repositories/seven".into(),
    ] {
        let before = server.requests().len();
        let error = moved(&to).expect_err("not followed");
        assert!(matches!(error, Error::Api { status: 301, .. }), "{error:?}");
        assert_eq!(server.requests().len(), before + 1, "{to}");
    }
    assert!(elsewhere.requests().is_empty(), "nothing leaves the API");

    // A number that points on: not followed forever.
    server.route_with_headers(
        "GET",
        "/repositories/8",
        301,
        &[("Location", "/repositories/8")],
        "{}",
    );
    let error = moved("/repositories/8").expect_err("a loop");
    assert!(matches!(error, Error::Api { status: 301, .. }), "{error:?}");
}

/// A canned failure: status, headers, body, and whether the error is the one it stands for.
type Failure<'a> = (u16, &'a [(&'a str, &'a str)], &'a str, fn(&Error) -> bool);

#[test]
fn repository_details_errors_and_the_switch() {
    let server = Server::start();
    let (_, reset) = reset_soon(600);
    let answers: [Failure<'_>; 7] = [
        (
            401,
            &[],
            r#"{"message":"Bad credentials"}"#,
            |e| matches!(e, Error::Unauthorized(m) if m == "Bad credentials"),
        ),
        (403, &[], r#"{"message":"Forbidden here"}"#, |e| {
            matches!(e, Error::Unauthorized(_))
        }),
        (
            403,
            &[
                ("X-RateLimit-Remaining", "0"),
                ("X-RateLimit-Reset", &reset),
            ],
            "{}",
            |e| matches!(e, Error::RateLimited { reset: Some(_) }),
        ),
        (404, &[], r#"{"message":"Not Found"}"#, |e| {
            matches!(e, Error::NotFound(_))
        }),
        (429, &[("Retry-After", "30")], "{}", |e| {
            matches!(e, Error::RateLimited { reset: Some(_) })
        }),
        (502, &[], "<html>", |e| {
            matches!(e, Error::Api { status: 502, .. })
        }),
        (200, &[], "not json", |e| matches!(e, Error::Parse(_))),
    ];
    for (status, headers, body, expected) in answers {
        for (path, client) in [
            ("/repos/octo/hello", github(&server, Some(TOKEN))),
            (GL, gitlab(&server, Some(TOKEN))),
        ] {
            server.route_with_headers("GET", path, status, headers, body);
            let before = server.requests().len();
            let error = client.repository().expect_err("a failure");
            assert!(expected(&error), "{status}: {error:?}");
            assert_eq!(server.requests().len(), before + 1, "nothing more is asked");
        }
    }
    // An answer that is JSON and no repository.
    server.route("GET", "/repos/octo/hello", 200, r#"{"message":"hello"}"#);
    let error = github(&server, None)
        .repository()
        .expect_err("no repository");
    assert!(matches!(error, Error::Parse(_)), "{error:?}");

    // Off, nothing is sent; turned off after the first answer, the rest is not asked for.
    let on = Arc::new(AtomicBool::new(false));
    let before = server.requests().len();
    let client = github(&server, Some(TOKEN)).with_switch(Arc::clone(&on));
    assert_eq!(client.repository(), Err(Error::Stopped));
    assert_eq!(server.requests().len(), before);
    on.store(true, Ordering::SeqCst);
    server.route(
        "GET",
        "/repos/octo/hello",
        200,
        &gh_repository().to_string(),
    );
    let off = Arc::clone(&on);
    server.on("GET", "/repos/octo/hello", move || {
        off.store(false, Ordering::SeqCst);
    });
    assert_eq!(client.repository(), Err(Error::Stopped));
    assert_eq!(server.requests().len(), before + 1);
}
