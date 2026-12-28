//! The account a CLI is signed in to one host with, for what belongs to the account and not to a
//! repository: who may own a new repository, and creating one (ADR 0028).
//!
//! The account's token goes to the API of its own host only, no redirect is followed, and an
//! answer supplies names, never an address to ask next.

use std::fmt;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use canopy_core::forge::{Forge, ForgeKind, normalise_host_with_port};
use serde::Deserialize;
use serde_json::json;

use crate::account_repositories::RepositoryVisibility;
use crate::cli_token::{CliError, github_account_from_cli, github_account_login, login_from_cli};
use crate::client::{default_api_base, is_login};
use crate::error::{Error, Result};
use crate::http::{Http, encode, is_loopback_base, plain_text, status, visible_name};

/// The most organizations or groups offered as an owner: one page.
pub const MAX_OWNERS: usize = 100;
/// The longest repository name either host takes (GitHub's limit; GitLab allows 255).
const MAX_NAME: usize = 100;
/// The longest description sent, in characters: GitHub's limit.
pub const MAX_DESCRIPTION: usize = 350;
/// GitLab's Developer role, the least that may create projects in a group by default.
const GITLAB_DEVELOPER: u32 = 30;

/// Who owns a new repository.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Owner {
    /// The signed-in account.
    Account(String),
    /// A GitHub organization, by its login.
    Organization(String),
    /// A GitLab group, by its number and full path (`team/tools`).
    Group { id: u64, path: String },
}

impl Owner {
    /// The first part of the repository's path.
    pub fn path(&self) -> &str {
        match self {
            Self::Account(path) | Self::Organization(path) | Self::Group { path, .. } => path,
        }
    }
}

/// Who the account may create a repository for: itself first, then its organizations or groups.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Owners {
    pub owners: Vec<Owner>,
    /// There are more than the [`MAX_OWNERS`] listed.
    pub more: bool,
}

/// What [`Account::create`] creates: an empty repository, with no first commit.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NewRepository {
    pub owner: Owner,
    pub name: String,
    pub description: String,
    pub visibility: RepositoryVisibility,
}

/// Why a repository was not created, or may have been.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CreateError {
    /// The host said no, or nothing was sent.
    Refused(Error),
    /// The request was sent and its outcome is not known: the repository may exist. Asking again
    /// could fail because it does, so nothing is ever retried.
    Unknown(Error),
}

impl fmt::Display for CreateError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Refused(error) => error.fmt(f),
            Self::Unknown(error) => write!(
                f,
                "{error}. The repository may have been created anyway: look for it on the host before you try again."
            ),
        }
    }
}

/// Why `name` cannot be the name of a new repository on `kind`'s host, in words for the user;
/// `None` for one the host can take. GitLab is the stricter of the two.
pub fn repository_name_problem(kind: ForgeKind, name: &str) -> Option<&'static str> {
    let dotted = name
        .rsplit_once('.')
        .map(|(_, suffix)| suffix.to_ascii_lowercase());
    if name.is_empty() {
        Some("Enter a name")
    } else if name.len() > MAX_NAME {
        Some("Use at most 100 characters")
    } else if !name
        .bytes()
        .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.'))
    {
        Some("Use only letters, digits, dots, dashes and underscores")
    } else if dotted.as_deref() == Some("git") || name.ends_with('.') || name.starts_with("..") {
        Some("The name cannot end in .git or with a dot")
    } else if kind == ForgeKind::GitLab
        && !(name.starts_with(|c: char| c.is_ascii_alphanumeric())
            && name.ends_with(|c: char| c.is_ascii_alphanumeric()))
    {
        Some("Start and end with a letter or a digit")
    } else {
        None
    }
}

/// An account session on one host. Use a fresh switch for each; once it is off, nothing more is
/// sent.
pub struct Account {
    kind: ForgeKind,
    login: String,
    http: Http,
    on: Arc<AtomicBool>,
}

impl fmt::Debug for Account {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Account")
            .field("kind", &self.kind)
            .finish_non_exhaustive()
    }
}

impl Account {
    /// Blocking: reads the account that `gh` or `glab` is signed in to `host` (`name[:port]`) with.
    /// The caller must first verify consent and the settings. A switch that is off runs no CLI.
    /// `api_base` stands in for the host's API in development and is used only when it is a
    /// loopback address.
    pub fn from_cli(
        kind: ForgeKind,
        host: &str,
        on: Arc<AtomicBool>,
        api_base: Option<&str>,
    ) -> Result<Self, CliError> {
        let failed = |message: &str| CliError::Failed {
            kind,
            message: message.to_owned(),
        };
        if !on.load(Ordering::SeqCst) {
            return Err(failed("the check was stopped"));
        }
        let (name, port) =
            normalise_host_with_port(host).ok_or_else(|| failed("the host name is not valid"))?;
        let forge = Forge {
            kind,
            host: name,
            port,
            path: String::new(),
        };
        // The one host with several accounts at once: the active one, by its name.
        let login = if kind == ForgeKind::GitHub && forge.host == "github.com" {
            github_account_from_cli(&on)?
        } else {
            login_from_cli(kind, &forge.authority())?
        };
        let (token, account) = login.into_parts();
        let login = account
            .user
            .filter(|user| match kind {
                ForgeKind::GitHub => github_account_login(user),
                ForgeKind::GitLab => is_login(user),
            })
            .ok_or_else(|| failed("it did not identify the account"))?;
        let base = api_base
            .filter(|base| is_loopback_base(base))
            .map_or_else(|| default_api_base(&forge), str::to_owned);
        Self::new(kind, login, token, &base, on).ok_or_else(|| failed("the check was stopped"))
    }

    fn new(
        kind: ForgeKind,
        login: String,
        token: String,
        base: &str,
        on: Arc<AtomicBool>,
    ) -> Option<Self> {
        let mut http = Http::new(kind, base, Some(token));
        http.set_switch(Arc::clone(&on));
        (on.load(Ordering::SeqCst) && http.safe_identifier(&login)).then_some(Self {
            kind,
            login,
            http,
            on,
        })
    }

    /// The signed-in account's login (GitHub) or username (GitLab).
    pub fn login(&self) -> &str {
        &self.login
    }

    /// Who the account may create a repository for. One request: the account's organizations on
    /// GitHub, the groups it has at least the Developer role in on GitLab. Whether an organization
    /// or group lets it create repositories is for the host to say when one is created.
    pub fn owners(&self) -> Result<Owners> {
        let mut owners = vec![Owner::Account(self.login.clone())];
        let more = match self.kind {
            ForgeKind::GitHub => {
                let rows: Vec<Organization> = self
                    .http
                    .get_single_origin_page(&format!("/user/orgs?per_page={MAX_OWNERS}"))?
                    .1;
                let more = rows.len() >= MAX_OWNERS;
                owners.extend(
                    rows.into_iter()
                        .map(|row| row.login)
                        .filter(|login| {
                            github_account_login(login) && self.http.safe_identifier(login)
                        })
                        .map(Owner::Organization),
                );
                more
            }
            ForgeKind::GitLab => {
                let rows: Vec<Group> = self
                    .http
                    .get_single_origin_page(&format!(
                        "/groups?min_access_level={GITLAB_DEVELOPER}&order_by=path&per_page={MAX_OWNERS}"
                    ))?
                    .1;
                let more = rows.len() >= MAX_OWNERS;
                owners.extend(
                    rows.into_iter()
                        .filter(|row| {
                            is_project_path(&row.full_path)
                                && self.http.safe_identifier(&row.full_path)
                        })
                        .map(|row| Owner::Group {
                            id: row.id,
                            path: row.full_path,
                        }),
                );
                more
            }
        };
        Ok(Owners { owners, more })
    }

    /// Creates an empty repository and returns its path on the host (`owner/name`). Exactly one
    /// request is sent, and never a second one: see [`CreateError::Unknown`].
    pub fn create(&self, new: &NewRepository) -> std::result::Result<String, CreateError> {
        if let Some(problem) = repository_name_problem(self.kind, &new.name) {
            return Err(CreateError::Refused(Error::Parse(problem.into())));
        }
        let description = plain_text(&new.description, MAX_DESCRIPTION);
        let (path, body) = match (self.kind, &new.owner) {
            (ForgeKind::GitHub, owner) => {
                let path = match owner {
                    Owner::Organization(login) => format!("/orgs/{}/repos", encode(login)),
                    _ => "/user/repos".to_owned(),
                };
                let body = json!({
                    "name": new.name,
                    "description": description,
                    "private": new.visibility != RepositoryVisibility::Public,
                    "auto_init": false,
                });
                (path, body)
            }
            (ForgeKind::GitLab, owner) => {
                let mut body = json!({
                    "name": new.name,
                    "path": new.name,
                    "description": description,
                    "visibility": match new.visibility {
                        RepositoryVisibility::Public => "public",
                        RepositoryVisibility::Internal => "internal",
                        RepositoryVisibility::Private => "private",
                    },
                    "initialize_with_readme": false,
                });
                if let Owner::Group { id, .. } = owner {
                    body["namespace_id"] = json!(id);
                }
                ("/projects".to_owned(), body)
            }
        };
        let created: Created = self
            .http
            .post_once(&path, &body)
            .map_err(|error| match &error {
                Error::Network(_) | Error::Parse(_) => CreateError::Unknown(error),
                Error::Api { status, .. } if *status >= status::SERVER_ERROR => {
                    CreateError::Unknown(error)
                }
                _ => CreateError::Refused(error),
            })?;
        // The host has the last word on the path, but not on what a path is.
        let expected = format!("{}/{}", new.owner.path(), new.name);
        created
            .full_name
            .or(created.path_with_namespace)
            .filter(|path| path.eq_ignore_ascii_case(&expected))
            .ok_or_else(|| {
                CreateError::Unknown(Error::Parse(
                    "the answer does not name the repository that was asked for".into(),
                ))
            })
    }

    /// Whether the session may still send anything.
    pub fn is_on(&self) -> bool {
        self.on.load(Ordering::SeqCst)
    }
}

/// Whether `path` is a path of names as the hosts write them, so it can go into an address.
pub(crate) fn is_project_path(path: &str) -> bool {
    !path.is_empty()
        && path.split('/').all(|part| {
            !matches!(part, "" | "." | "..")
                && part
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.'))
        })
        && visible_name(path) == path
}

#[derive(Deserialize)]
struct Organization {
    login: String,
}

#[derive(Deserialize)]
struct Group {
    id: u64,
    full_path: String,
}

#[derive(Deserialize)]
struct Created {
    /// GitHub's.
    full_name: Option<String>,
    /// GitLab's.
    path_with_namespace: Option<String>,
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_server::{Reply, Scripted};
    use std::sync::Mutex;

    const TOKEN: &str = "synthetic-fake-token";

    fn account(kind: ForgeKind, base: &str) -> Account {
        assert!(is_loopback_base(base));
        let on = Arc::new(AtomicBool::new(true));
        Account::new(kind, "maya".into(), TOKEN.into(), base, on).expect("a session")
    }

    fn new(owner: Owner, visibility: RepositoryVisibility) -> NewRepository {
        NewRepository {
            owner,
            name: "tide-tables".into(),
            description: "Tides,\n for\u{202e} harbours ".into(),
            visibility,
        }
    }

    /// Creates against a server that answers `status` with `reply`, and returns the outcome, the
    /// request target and the JSON that arrived.
    fn created(
        kind: ForgeKind,
        repository: &NewRepository,
        status: u16,
        reply: &str,
    ) -> (
        std::result::Result<String, CreateError>,
        Vec<String>,
        serde_json::Value,
    ) {
        let reply = reply.to_owned();
        let server = Scripted::start(move |_| Reply::Status(status, String::new(), reply.clone()));
        let account = account(kind, &server.base);
        let outcome = account.create(repository);
        assert_eq!(
            server.authorization(),
            vec![Some(format!("Bearer {TOKEN}")); server.seen().len()]
        );
        let shown = format!("{account:?} {outcome:?}");
        assert!(!shown.contains(TOKEN), "{shown}");
        let body = server
            .bodies()
            .first()
            .and_then(|b| serde_json::from_str(b).ok())
            .unwrap_or_default();
        (outcome, server.seen(), body)
    }

    #[test]
    fn github_creates_for_the_account_or_an_organization_and_never_adds_a_commit() {
        let mine = new(Owner::Account("maya".into()), RepositoryVisibility::Private);
        let reply = r#"{"full_name":"Maya/tide-tables","clone_url":"https://evil.example/x"}"#;
        let (outcome, seen, body) = created(ForgeKind::GitHub, &mine, 201, reply);
        assert_eq!(outcome, Ok("Maya/tide-tables".into()));
        assert_eq!(seen, ["/user/repos"]);
        assert_eq!(
            body,
            json!({
                "name": "tide-tables",
                "description": "Tides, for harbours",
                "private": true,
                "auto_init": false,
            })
        );
        let theirs = new(
            Owner::Organization("tide-lab".into()),
            RepositoryVisibility::Public,
        );
        let reply = r#"{"full_name":"tide-lab/tide-tables"}"#;
        let (outcome, seen, body) = created(ForgeKind::GitHub, &theirs, 201, reply);
        assert_eq!(outcome, Ok("tide-lab/tide-tables".into()));
        assert_eq!(seen, ["/orgs/tide-lab/repos"]);
        assert_eq!(body["private"], json!(false));
    }

    #[test]
    fn gitlab_creates_in_a_group_by_its_number_with_every_visibility() {
        for (visibility, word) in [
            (RepositoryVisibility::Private, "private"),
            (RepositoryVisibility::Internal, "internal"),
            (RepositoryVisibility::Public, "public"),
        ] {
            let group = Owner::Group {
                id: 12,
                path: "team/tools".into(),
            };
            let reply = r#"{"path_with_namespace":"team/tools/tide-tables"}"#;
            let (outcome, seen, body) =
                created(ForgeKind::GitLab, &new(group, visibility), 201, reply);
            assert_eq!(outcome, Ok("team/tools/tide-tables".into()));
            assert_eq!(seen, ["/projects"]);
            assert_eq!(
                body,
                json!({
                    "name": "tide-tables",
                    "path": "tide-tables",
                    "description": "Tides, for harbours",
                    "visibility": word,
                    "initialize_with_readme": false,
                    "namespace_id": 12,
                })
            );
        }
        let mine = new(Owner::Account("maya".into()), RepositoryVisibility::Private);
        let reply = r#"{"path_with_namespace":"maya/tide-tables"}"#;
        let (_, _, body) = created(ForgeKind::GitLab, &mine, 201, reply);
        assert_eq!(body.get("namespace_id"), None, "the account's own space");
    }

    /// A refusal is the host's own words; an answer that leaves the outcome open says to look
    /// first. Neither is ever sent again.
    #[test]
    fn a_failure_says_whether_the_repository_may_exist_and_is_never_retried() {
        let taken = r#"{"message":"Repository creation failed.","errors":[{"message":"name already exists on this account"}]}"#;
        let mine = new(Owner::Account("maya".into()), RepositoryVisibility::Private);
        for kind in [ForgeKind::GitHub, ForgeKind::GitLab] {
            for (status, reply, unknown) in [
                (401, r#"{"message":"Bad credentials"}"#, false),
                (403, r#"{"message":"Not allowed here"}"#, false),
                (404, r#"{"message":"Not Found"}"#, false),
                (422, taken, false),
                (429, "{}", false),
                (307, "{}", false),
                (500, "{}", true),
                (502, "<html>", true),
                (201, "not json", true),
                (201, "{}", true),
                (
                    201,
                    r#"{"full_name":"someone/else","path_with_namespace":"someone/else"}"#,
                    true,
                ),
            ] {
                let (outcome, seen, _) = created(kind, &mine, status, reply);
                let error = outcome.expect_err("a failure");
                assert_eq!(
                    matches!(error, CreateError::Unknown(_)),
                    unknown,
                    "{status}: {error:?}"
                );
                assert_eq!(
                    error.to_string().contains("may have been created"),
                    unknown,
                    "{error}"
                );
                assert_eq!(seen.len(), 1, "{status}: sent once");
            }
            let (outcome, _, _) = created(kind, &mine, 422, taken);
            let words = outcome.expect_err("taken").to_string();
            assert!(
                words.contains("name already exists on this account"),
                "{words}"
            );
        }
        // The connection ends without an answer.
        let server = Scripted::start(|_| Reply::HangUp);
        let outcome = account(ForgeKind::GitHub, &server.base).create(&mine);
        assert!(matches!(outcome, Err(CreateError::Unknown(_))));
        assert_eq!(server.seen().len(), 1, "sent once");
    }

    #[test]
    fn a_name_no_host_takes_and_a_switch_that_is_off_send_nothing() {
        let server = Scripted::start(|_| Reply::Status(201, String::new(), "{}".into()));
        let session = account(ForgeKind::GitLab, &server.base);
        for name in ["", "a b", "../x", "x.git", "x.", "-x", "x-", "é", "a/b"] {
            let mut bad = new(Owner::Account("maya".into()), RepositoryVisibility::Private);
            name.clone_into(&mut bad.name);
            assert!(repository_name_problem(ForgeKind::GitLab, name).is_some());
            let refused = session.create(&bad).expect_err(name);
            assert!(matches!(refused, CreateError::Refused(_)), "{name}");
        }
        assert_eq!(repository_name_problem(ForgeKind::GitHub, "-x.y_z-"), None);
        assert_eq!(repository_name_problem(ForgeKind::GitLab, "x.y_z"), None);
        session.on.store(false, Ordering::SeqCst);
        let good = new(Owner::Account("maya".into()), RepositoryVisibility::Private);
        assert_eq!(
            session.create(&good),
            Err(CreateError::Refused(Error::Stopped))
        );
        assert_eq!(session.owners(), Err(Error::Stopped));
        assert!(!session.is_on());
        assert_eq!(server.seen(), Vec::<String>::new());
    }

    #[test]
    fn the_owners_are_the_account_and_what_it_may_create_in() {
        let ask = |kind, reply: String| {
            let server = Scripted::start(move |_| Reply::Status(200, String::new(), reply.clone()));
            let owners = account(kind, &server.base).owners();
            (owners, server.seen())
        };
        let (owners, seen) = ask(
            ForgeKind::GitHub,
            r#"[{"login":"tide-lab","x":1},{"login":"../evil"},{"login":"synthetic-fake-token"}]"#
                .into(),
        );
        assert_eq!(seen, ["/user/orgs?per_page=100"]);
        let me = Owner::Account("maya".into());
        assert_eq!(
            owners,
            Ok(Owners {
                owners: vec![me.clone(), Owner::Organization("tide-lab".into())],
                more: false,
            }),
            "names that cannot be one are left out"
        );
        let (owners, seen) = ask(
            ForgeKind::GitLab,
            r#"[{"id":3,"full_path":"team/tools"},{"id":4,"full_path":"team/../x"}]"#.into(),
        );
        assert_eq!(
            seen,
            ["/groups?min_access_level=30&order_by=path&per_page=100"]
        );
        let group = Owner::Group {
            id: 3,
            path: "team/tools".into(),
        };
        assert_eq!(group.path(), "team/tools");
        assert_eq!(owners.expect("owners").owners, [me, group]);
        let many: Vec<_> = (0..MAX_OWNERS)
            .map(|n| json!({ "login": format!("org-{n}") }))
            .collect();
        let (owners, _) = ask(ForgeKind::GitHub, json!(many).to_string());
        assert!(owners.expect("owners").more, "a full page may not be all");
    }

    #[test]
    fn owners_fail_with_the_hosts_words_and_follow_no_redirect() {
        let asked = Arc::new(Mutex::new(0));
        for (status, headers) in [
            (302, "Location: /elsewhere\r\n"),
            (403, ""),
            (429, "Retry-After: 2\r\n"),
            (500, ""),
        ] {
            let count = Arc::clone(&asked);
            let server = Scripted::start(move |_| {
                *count.lock().expect("count") += 1;
                Reply::Status(status, headers.into(), r#"{"message":"No"}"#.into())
            });
            let error = account(ForgeKind::GitHub, &server.base)
                .owners()
                .expect_err("a failure");
            match status {
                403 => assert_eq!(error, Error::Unauthorized("No".into())),
                429 => assert!(matches!(error, Error::RateLimited { reset: Some(_) })),
                _ => assert!(matches!(error, Error::Api { .. }), "{error:?}"),
            }
        }
        assert_eq!(*asked.lock().expect("count"), 4, "one request each");
    }
}
