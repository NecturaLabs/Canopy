//! What a tab shows of pull and merge requests, compared with what the host holds: a real hosting
//! thread against a fake host on loopback that keeps what is written to it, for GitHub and GitLab.

use std::collections::BTreeMap;
use std::io::{BufRead, BufReader, Read, Write};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::{Duration, Instant};

use canopy_core::forge::{Forge, ForgeKind};
use canopy_hosting::{MergeMethod, RequestState, StateFilter};
use serde_json::{Value, json};

use crate::hosting::{HostJob, HostWorker};
use crate::settings::DiffPrefs;
use crate::tab::RepoTab;
use crate::worker::Worker;

const VIEWER: &str = "maya";

/// One request as the host holds it, in the words of neither provider.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Held {
    title: String,
    body: String,
    state: RequestState,
    head: String,
    /// Author and text, in order.
    comments: Vec<(String, String)>,
    approvals: Vec<String>,
}

impl Held {
    fn new(number: u64, project: &str) -> Self {
        Self {
            title: format!("Request {number} of {project}"),
            body: format!("The description of {number}"),
            state: RequestState::Open,
            head: format!("{number:040x}"),
            comments: vec![("sam".into(), format!("First words on {number}"))],
            approvals: Vec::new(),
        }
    }
}

#[derive(Default)]
struct State {
    projects: BTreeMap<String, BTreeMap<u64, Held>>,
    /// `METHOD path`, in order of arrival.
    log: Vec<String>,
    /// Details of this project's requests fail with a 500.
    broken: Option<String>,
}

/// A host on loopback whose requests change with what is written to it.
#[derive(Clone)]
struct Host {
    base: String,
    kind: ForgeKind,
    state: Arc<Mutex<State>>,
}

#[expect(
    clippy::significant_drop_tightening,
    reason = "a request is answered with the state locked, so an answer never mixes two changes"
)]
impl Host {
    fn start(kind: ForgeKind, projects: &[&str]) -> Self {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").expect("bind");
        let mut state = State::default();
        for project in projects {
            let requests = (1..=3).map(|n| (n, Held::new(n, project))).collect();
            state.projects.insert((*project).to_owned(), requests);
        }
        let host = Self {
            base: format!("http://{}", listener.local_addr().expect("address")),
            kind,
            state: Arc::new(Mutex::new(state)),
        };
        let serving = host.clone();
        std::thread::spawn(move || {
            for stream in listener.incoming().flatten() {
                let host = serving.clone();
                std::thread::spawn(move || host.serve(stream));
            }
        });
        host
    }

    fn state(&self) -> MutexGuard<'_, State> {
        self.state.lock().expect("state")
    }

    fn held(&self, project: &str, number: u64) -> Held {
        self.state().projects[project][&number].clone()
    }

    /// Someone else edits a request on the host.
    fn edit(&self, project: &str, number: u64, change: impl FnOnce(&mut Held)) {
        let mut state = self.state();
        let request = state
            .projects
            .get_mut(project)
            .and_then(|p| p.get_mut(&number))
            .expect("request");
        change(request);
    }

    /// How often the details of a request were asked for.
    fn details_loads(&self, project: &str, number: u64) -> usize {
        let path = match self.kind {
            ForgeKind::GitHub => format!("GET /repos/{project}/pulls/{number}"),
            ForgeKind::GitLab => format!(
                "GET /projects/{}/merge_requests/{number}",
                project.replace('/', "%2F")
            ),
        };
        self.state().log.iter().filter(|l| **l == path).count()
    }

    #[expect(
        clippy::needless_pass_by_value,
        reason = "the connection ends with its request"
    )]
    fn serve(&self, stream: std::net::TcpStream) {
        let mut reader = BufReader::new(&stream);
        let mut line = String::new();
        if reader.read_line(&mut line).unwrap_or(0) == 0 {
            return;
        }
        let mut length = 0;
        loop {
            let mut header = String::new();
            if reader.read_line(&mut header).unwrap_or(0) == 0 || header.trim().is_empty() {
                break;
            }
            if let Some((name, value)) = header.split_once(':')
                && name.eq_ignore_ascii_case("content-length")
            {
                length = value.trim().parse().unwrap_or(0);
            }
        }
        let mut body = vec![0; length];
        let _ = reader.read_exact(&mut body);
        let body: Value = serde_json::from_slice(&body).unwrap_or(Value::Null);
        let mut words = line.split_whitespace();
        let (method, target) = (words.next().unwrap_or(""), words.next().unwrap_or(""));
        let path = target.split('?').next().unwrap_or("");
        let (status, reply) = self.answer(method, path, &body);
        let reply = reply.to_string();
        let _ = write!(
            &stream,
            "HTTP/1.1 {status} Answer\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{reply}",
            reply.len()
        );
    }

    fn answer(&self, method: &str, path: &str, body: &Value) -> (u16, Value) {
        let mut state = self.state();
        state.log.push(format!("{method} {path}"));
        let missing = (404, json!({ "message": "Not Found" }));
        let parts: Vec<&str> = path.trim_matches('/').split('/').collect();
        let (project, rest) = match (self.kind, parts.as_slice()) {
            (ForgeKind::GitHub, ["repos", owner, name, rest @ ..]) => {
                (format!("{owner}/{name}"), rest)
            }
            (ForgeKind::GitLab, ["projects", project, rest @ ..]) => {
                (project.replace("%2F", "/"), rest)
            }
            // The list's checks and reviews: none.
            (_, [.., "graphql"]) => return (200, json!({ "data": {} })),
            _ => return missing,
        };
        let broken = state.broken.as_deref() == Some(project.as_str());
        let Some(requests) = state.projects.get_mut(&project) else {
            return missing;
        };
        let show = |n: u64, held: &Held| match self.kind {
            ForgeKind::GitHub => github_json(&project, n, held),
            ForgeKind::GitLab => gitlab_json(n, held),
        };
        // `.../commits/SHA/check-runs` and `/status`: no checks.
        if rest.first() == Some(&"commits") {
            return (200, json!({}));
        }
        if rest.is_empty() {
            return (200, json!({ "id": 7, "description": project }));
        }
        let Some(number) = rest.get(1) else {
            let rows = requests.iter().map(|(&n, held)| show(n, held)).collect();
            return (200, Value::Array(rows));
        };
        let Some((number, request)) = number
            .parse::<u64>()
            .ok()
            .and_then(|n| Some((n, requests.get_mut(&n)?)))
        else {
            return missing;
        };
        let text = |key: &str| body[key].as_str().unwrap_or_default().to_owned();
        match (method, rest.get(2).copied()) {
            ("GET", None) if broken => (500, json!({ "message": "This project is resting" })),
            ("GET", None) => (200, show(number, request)),
            ("GET", Some("comments" | "notes")) => {
                let who = match self.kind {
                    ForgeKind::GitHub => "user",
                    ForgeKind::GitLab => "author",
                };
                let rows = request.comments.iter().map(|(author, body)| {
                    json!({ who: { "login": author, "username": author }, "body": body })
                });
                (200, rows.collect())
            }
            ("GET", Some("reviews")) => {
                let rows = request.approvals.iter();
                let rows = rows.map(|who| json!({ "user": { "login": who }, "state": "APPROVED" }));
                (200, rows.collect())
            }
            ("GET", Some("approvals")) => {
                let rows = request.approvals.iter();
                let rows: Value = rows
                    .map(|who| json!({ "user": { "username": who } }))
                    .collect();
                (200, json!({ "approved_by": rows }))
            }
            ("POST", Some("comments" | "notes")) => {
                request.comments.push((VIEWER.into(), text("body")));
                (201, json!({}))
            }
            ("POST", Some("reviews" | "approve")) => {
                request.approvals.push(VIEWER.into());
                (200, json!({}))
            }
            ("PATCH" | "PUT", None) => {
                let open = text("state") == "open" || text("state_event") == "reopen";
                request.state = if open {
                    RequestState::Open
                } else {
                    RequestState::Closed
                };
                (200, json!({}))
            }
            ("PUT", Some("merge")) if text("sha") == request.head => {
                request.state = RequestState::Merged;
                (200, json!({}))
            }
            ("PUT", Some("merge")) => (409, json!({ "message": "The head moved" })),
            _ => missing,
        }
    }
}

fn github_json(project: &str, number: u64, held: &Held) -> Value {
    json!({
        "number": number,
        "title": held.title,
        "body": held.body,
        "user": { "login": "ann" },
        "state": if held.state == RequestState::Open { "open" } else { "closed" },
        "merged_at": (held.state == RequestState::Merged).then_some("2026-01-02T00:00:00Z"),
        "head": { "ref": "topic", "sha": held.head, "repo": { "full_name": project } },
        "base": { "ref": "main", "sha": "0", "repo": { "full_name": project } },
        "html_url": format!("https://github.com/{project}/pull/{number}"),
    })
}

fn gitlab_json(iid: u64, held: &Held) -> Value {
    json!({
        "iid": iid,
        "title": held.title,
        "description": held.body,
        "author": { "username": "ann" },
        "state": match held.state {
            RequestState::Open => "opened",
            RequestState::Closed => "closed",
            RequestState::Merged => "merged",
        },
        "source_branch": "topic",
        "target_branch": "main",
        "sha": held.head,
    })
}

fn forge(kind: ForgeKind, path: &str) -> Forge {
    let host = match kind {
        ForgeKind::GitHub => "github.com",
        ForgeKind::GitLab => "gitlab.com",
    };
    Forge {
        kind,
        host: host.into(),
        port: None,
        path: path.into(),
    }
}

/// Puts `tab` on `project`, as when its remote, or the worktree it shows, changes.
fn show_project(tab: &mut RepoTab, host: &Host, project: &str) {
    tab.forges = vec![("origin".into(), forge(host.kind, project))];
    tab.ensure_host_with(true, |forge| {
        HostWorker::against(forge, Some("tok-secret".into()), &host.base).0
    });
}

fn tab() -> RepoTab {
    let (worker, _, _) = Worker::detached();
    let mut tab = RepoTab::with_worker("fixture".into(), 100, DiffPrefs::default(), worker);
    tab.requests.filter = StateFilter::All;
    tab
}

/// Polls until everything asked of the host has been answered.
fn settle(tab: &mut RepoTab) {
    let end = Instant::now() + Duration::from_secs(20);
    loop {
        tab.poll(&[]);
        let r = &tab.requests;
        if r.busy.is_none() && !r.loading && !r.details_loading && r.list.is_some() {
            return;
        }
        assert!(Instant::now() < end, "the host never answered: {r:?}");
        std::thread::sleep(Duration::from_millis(5));
    }
}

/// The open request as the tab shows it.
fn shown(tab: &RepoTab) -> Held {
    let Some(Ok(d)) = &tab.requests.details else {
        panic!("no details: {:?}", tab.requests.details);
    };
    let row = match &tab.requests.list {
        Some(Ok(rows)) => rows.iter().find(|r| r.number == d.summary.number),
        other => panic!("no list: {other:?}"),
    };
    let row = row.expect("the open request is listed");
    assert_eq!(
        (&row.title, row.state),
        (&d.summary.title, d.summary.state),
        "the row and the details agree"
    );
    Held {
        title: d.summary.title.clone(),
        body: d.body.clone(),
        state: d.summary.state,
        head: d.head_sha.clone().unwrap_or_default(),
        comments: d
            .comments
            .iter()
            .map(|c| (c.author.clone(), c.body.clone()))
            .collect(),
        approvals: d.reviews.iter().map(|r| r.author.clone()).collect(),
    }
}

const BOTH: [(ForgeKind, &str, &str); 2] = [
    (ForgeKind::GitHub, "acme/demo", "acme/other"),
    (ForgeKind::GitLab, "acme/team/demo", "acme/other"),
];

/// #29: what the tab shows is what the host holds after a refresh and after each action.
#[test]
fn what_is_shown_is_what_the_host_holds_after_a_refresh_and_after_every_action() {
    for (kind, project, _) in BOTH {
        let host = Host::start(kind, &[project]);
        let mut tab = tab();
        show_project(&mut tab, &host, project);
        settle(&mut tab);
        tab.select_request(2);
        settle(&mut tab);
        assert_eq!(shown(&tab), host.held(project, 2), "{kind:?}: opened");

        host.edit(project, 2, |r| {
            r.title = "Edited on the host".into();
            r.body = "A new description".into();
            r.head = "f".repeat(40);
            r.comments.push(("ann".into(), "Pushed again".into()));
            r.approvals.push("sam".into());
        });
        tab.load_requests();
        settle(&mut tab);
        assert_eq!(shown(&tab), host.held(project, 2), "{kind:?}: refreshed");

        let head = host.held(project, 2).head;
        let actions = [
            (HostJob::Comment(2, "Looks good".into()), RequestState::Open),
            (HostJob::Approve(2), RequestState::Open),
            (HostJob::SetOpen(2, false), RequestState::Closed),
            (HostJob::SetOpen(2, true), RequestState::Open),
            (
                HostJob::Merge(2, MergeMethod::Merge, Some(head)),
                RequestState::Merged,
            ),
        ];
        for (job, state) in actions {
            let step = format!("{kind:?}: {job:?}");
            let before = host.held(project, 2);
            tab.host_action(job);
            settle(&mut tab);
            let after = host.held(project, 2);
            assert_ne!(after, before, "{step}: the host took it");
            assert_eq!(after.state, state, "{step}");
            assert_eq!(shown(&tab), after, "{step}");
        }
    }
}

/// #29: A, B and A again asks for A once; a refresh asks again.
#[test]
fn returning_to_a_request_asks_the_host_once_until_a_refresh() {
    for (kind, project, _) in BOTH {
        let host = Host::start(kind, &[project]);
        let mut tab = tab();
        show_project(&mut tab, &host, project);
        settle(&mut tab);
        for number in [2, 3, 2] {
            tab.select_request(number);
            settle(&mut tab);
            assert_eq!(shown(&tab), host.held(project, number), "{kind:?}");
        }
        assert_eq!(host.details_loads(project, 2), 1, "{kind:?}: from memory");
        tab.load_requests();
        settle(&mut tab);
        assert_eq!(host.details_loads(project, 2), 2, "{kind:?}: refreshed");
    }
}

/// #29: request 2 of one project and request 2 of another have nothing in common: neither the
/// text, nor a comment being written, nor a failure.
#[test]
fn a_draft_and_a_failure_stay_with_the_project_they_belong_to() {
    for (kind, project, other) in BOTH {
        let host = Host::start(kind, &[project, other]);
        host.state().broken = Some(other.to_owned());
        let mut tab = tab();
        show_project(&mut tab, &host, project);
        settle(&mut tab);
        tab.select_request(2);
        settle(&mut tab);
        tab.requests.comment = "Half a thought".into();

        show_project(&mut tab, &host, other);
        settle(&mut tab);
        tab.select_request(2);
        settle(&mut tab);
        assert_eq!(tab.requests.comment, "", "{kind:?}: another project");
        let failed = tab.requests.details.as_ref().and_then(|d| d.as_ref().err());
        assert!(
            failed.is_some_and(|e| e.contains("This project is resting")),
            "{kind:?}: {failed:?}"
        );

        show_project(&mut tab, &host, project);
        settle(&mut tab);
        tab.select_request(2);
        settle(&mut tab);
        assert_eq!(tab.requests.comment, "Half a thought", "{kind:?}");
        assert_eq!(tab.requests.details_error, None, "{kind:?}");
        assert_eq!(shown(&tab), host.held(project, 2), "{kind:?}");
    }
}

/// #87: what is asked about the repository goes to its host only while the setting is on, and
/// never holds up the requests.
#[test]
fn the_about_section_asks_the_host_only_while_it_is_on() {
    for (kind, project, _) in BOTH {
        let host = Host::start(kind, &[project]);
        let asked = |host: &Host| {
            let root = match kind {
                ForgeKind::GitHub => format!("GET /repos/{project}"),
                ForgeKind::GitLab => format!("GET /projects/{}", project.replace('/', "%2F")),
            };
            host.state().log.iter().filter(|l| **l == root).count()
        };
        let mut tab = tab();
        show_project(&mut tab, &host, project);
        settle(&mut tab);
        tab.show_repository_details();
        assert_eq!(asked(&host), 0, "{kind:?}: off");

        tab.set_repository_details_enabled(true);
        tab.show_repository_details();
        let end = Instant::now() + Duration::from_secs(20);
        while tab.about.loading {
            assert!(Instant::now() < end, "{kind:?}: the host never answered");
            tab.poll(&[]);
            std::thread::sleep(Duration::from_millis(5));
        }
        let shown = tab.about.details.as_ref().expect("details");
        assert_eq!(shown.description.as_deref(), Some(project), "{kind:?}");
        assert_eq!(asked(&host), 1, "{kind:?}");
    }
}
