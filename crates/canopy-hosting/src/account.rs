//! The account a CLI is signed in to one host with, for what belongs to the account and not to a
//! repository: listing its repositories (ADR 0025, ADR 0029), who may own a new one, and creating
//! one (ADR 0028).
//!
//! The account's token goes to the API of its own host only, there is no anonymous fallback, no
//! redirect is followed, and an answer supplies names and at most the number of the next page,
//! never an address to ask next.

use std::fmt;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use canopy_core::forge::{Forge, ForgeKind, normalise_host_with_port};
use serde::Deserialize;
use serde_json::{Value, json};
use ureq::http::{HeaderMap, Uri, header};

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

/// Repositories on one page of a list: the most both hosts serve.
const PAGE_SIZE: usize = 100;
/// The last page of a list that is read.
const MAX_PAGE: u16 = 10;
/// The most repositories of one list that are read.
pub const MAX_LISTED: usize = PAGE_SIZE * MAX_PAGE as usize;

/// Who can see a repository. `Internal` is everyone signed in to the server (GitLab) or everyone in
/// the enterprise (GitHub).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RepositoryVisibility {
    Public,
    Private,
    Internal,
}

impl RepositoryVisibility {
    /// The visibility either host names `word`.
    pub(crate) fn named(word: Option<&str>) -> Option<Self> {
        match word? {
            "public" => Some(Self::Public),
            "private" => Some(Self::Private),
            "internal" => Some(Self::Internal),
            _ => None,
        }
    }
}

/// Which of the account's repositories a list holds.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum RepositorySource {
    /// The account's own.
    Own,
    /// Those of the organizations (GitHub) or groups (GitLab) it belongs to.
    Shared,
    /// The ones it starred, whoever owns them.
    Starred,
}

/// The few fields a row needs and a clone address is built from. Addresses in the answer are never
/// kept.
#[derive(Clone, PartialEq, Eq)]
pub struct AccountRepository {
    path: String,
    visibility: Option<RepositoryVisibility>,
    fork: Option<bool>,
}

impl fmt::Debug for AccountRepository {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("AccountRepository").finish_non_exhaustive()
    }
}

impl AccountRepository {
    /// `owner/name`, or `group/subgroup/name` on GitLab.
    pub fn path(&self) -> &str {
        &self.path
    }
    pub fn visibility(&self) -> Option<RepositoryVisibility> {
        self.visibility
    }
    pub fn is_fork(&self) -> Option<bool> {
        self.fork
    }
}

/// One page of a list. `truncated` means the host holds more than [`MAX_LISTED`].
#[derive(Debug)]
pub struct RepositoriesPage {
    pub repositories: Vec<AccountRepository>,
    pub next_page: Option<u16>,
    pub truncated: bool,
}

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

    /// Reads page `page` (from 1) of one list, in one request. The caller asks for the next one with
    /// `next_page`, when the user wants it.
    pub fn repositories(&self, source: RepositorySource, page: u16) -> Result<RepositoriesPage> {
        if !(1..=MAX_PAGE).contains(&page) {
            return Err(Error::Parse("Invalid repository page number".into()));
        }
        let (path, query) = self.list(source);
        let target = format!("{path}?{query}&per_page={PAGE_SIZE}&page={page}");
        let (headers, rows): (_, Vec<Row>) = self.http.get_single_origin_page(&target)?;
        // Turned off while the answer was on its way: it is nobody's any more.
        if !self.is_on() {
            return Err(Error::Stopped);
        }
        if rows.len() > PAGE_SIZE {
            return Err(Error::Parse("Too many repositories on one page".into()));
        }
        let mut repositories = Vec::with_capacity(rows.len());
        for row in rows {
            repositories.extend(self.row(source, row)?);
        }
        let next = match self.kind {
            ForgeKind::GitHub => next_page(self.http.base(), &headers, &path, query, page)?,
            ForgeKind::GitLab => next_numbered(&headers, page)?,
        };
        Ok(RepositoriesPage {
            repositories,
            next_page: next.filter(|&n| n <= MAX_PAGE),
            truncated: next.is_some_and(|n| n > MAX_PAGE),
        })
    }

    /// The path of a list and what is asked of it.
    fn list(&self, source: RepositorySource) -> (String, &'static str) {
        let (path, query) = match (self.kind, source) {
            (ForgeKind::GitHub, RepositorySource::Own) => {
                ("/user/repos", "affiliation=owner&visibility=all")
            }
            (ForgeKind::GitHub, RepositorySource::Shared) => (
                "/user/repos",
                "affiliation=organization_member&visibility=all",
            ),
            (ForgeKind::GitHub, RepositorySource::Starred) => ("/user/starred", "sort=created"),
            // The projects in the account's own namespace; `owned` would add its groups'.
            (ForgeKind::GitLab, RepositorySource::Own) => {
                let path = format!("/users/{}/projects", encode(&self.login));
                return (path, "order_by=last_activity_at");
            }
            (ForgeKind::GitLab, RepositorySource::Shared) => {
                ("/projects", "membership=true&order_by=last_activity_at")
            }
            (ForgeKind::GitLab, RepositorySource::Starred) => {
                ("/projects", "starred=true&order_by=last_activity_at")
            }
        };
        (path.to_owned(), query)
    }

    /// One row, or `None` for one that does not belong in the list or whose name no clone address
    /// can be built from: that one is left out and the others stay. Another account's row among the
    /// account's own refuses the whole page.
    fn row(&self, source: RepositorySource, row: Row) -> Result<Option<AccountRepository>> {
        let path = row
            .full_name
            .or(row.path_with_namespace)
            .ok_or_else(|| Error::Parse("a repository without a name".into()))?;
        let (owner, name) = path
            .rsplit_once('/')
            .ok_or_else(|| Error::Parse("a repository without an owner".into()))?;
        let own = owner.eq_ignore_ascii_case(&self.login);
        if source == RepositorySource::Own && !own {
            return Err(Error::Parse(
                "Repository does not match the signed-in account".into(),
            ));
        }
        // GitLab counts the account's own projects among its memberships.
        if source == RepositorySource::Shared && own {
            return Ok(None);
        }
        // The rules for a new name on GitHub are the ones a clone address needs on both.
        if !is_project_path(owner)
            || repository_name_problem(ForgeKind::GitHub, name).is_some()
            || !self.http.safe_identifier(&path)
        {
            tracing::warn!("leaving out a repository with a name Canopy cannot clone");
            return Ok(None);
        }
        Ok(Some(AccountRepository {
            visibility: RepositoryVisibility::named(row.visibility.as_deref()),
            fork: row.fork.or_else(|| {
                // GitLab names a fork's origin and says nothing otherwise.
                (self.kind == ForgeKind::GitLab).then(|| row.forked_from_project.is_some())
            }),
            path,
        }))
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

/// A repository in either host's words.
#[derive(Deserialize)]
struct Row {
    /// GitHub's.
    full_name: Option<String>,
    /// GitLab's.
    path_with_namespace: Option<String>,
    visibility: Option<String>,
    /// GitHub's.
    fork: Option<bool>,
    /// GitLab's.
    forked_from_project: Option<Value>,
}

fn invalid_pagination() -> Error {
    Error::Parse("Invalid repository pagination".into())
}

/// GitHub names the next page by its whole address. It can only confirm the next page of the same
/// request: the origin, path and query are compared, and the next request is built here.
fn next_page(
    base: &str,
    headers: &HeaderMap,
    path: &str,
    query: &str,
    page: u16,
) -> Result<Option<u16>> {
    let origin = base
        .parse::<Uri>()
        .map_err(|_malformed| invalid_pagination())?;
    let expected = page + 1;
    let own = format!("{query}&per_page={PAGE_SIZE}&page={expected}");
    let mut wanted: Vec<&str> = own.split('&').collect();
    wanted.sort_unstable();
    let mut next = None;
    for header in headers.get_all(header::LINK) {
        let header = header.to_str().map_err(|_malformed| invalid_pagination())?;
        for element in header.split(',') {
            let Some((target, attrs)) = element.trim().split_once('>') else {
                return Err(invalid_pagination());
            };
            if !attrs
                .split(';')
                .any(|attr| matches!(attr.trim(), "rel=\"next\"" | "rel=next"))
            {
                continue;
            }
            let raw = target.strip_prefix('<').ok_or_else(invalid_pagination)?;
            if raw.contains('#') {
                return Err(invalid_pagination());
            }
            let uri = raw
                .parse::<Uri>()
                .map_err(|_malformed| invalid_pagination())?;
            let mut parts: Vec<&str> = uri
                .query()
                .ok_or_else(invalid_pagination)?
                .split('&')
                .collect();
            parts.sort_unstable();
            if next.is_some()
                || uri.scheme() != origin.scheme()
                || uri.authority() != origin.authority()
                || uri.path() != path
                || parts != wanted
            {
                return Err(invalid_pagination());
            }
            next = Some(expected);
        }
    }
    Ok(next)
}

/// GitLab gives the next page's number, empty on the last one.
fn next_numbered(headers: &HeaderMap, page: u16) -> Result<Option<u16>> {
    let Some(value) = headers.get("x-next-page") else {
        return Ok(None);
    };
    match value.to_str().map(str::trim) {
        Ok("") => Ok(None),
        Ok(next) if next.parse() == Ok(page + 1) => Ok(Some(page + 1)),
        _ => Err(invalid_pagination()),
    }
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
    ) -> (std::result::Result<String, CreateError>, Vec<String>, Value) {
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

    const ROW: &str = r#"[{
        "full_name":"MaYa/notes","name":"notes","visibility":"private","fork":false,
        "clone_url":"https://unused.invalid/bogus"
    }]"#;

    /// Reads page 1 of `source` from a server that answers with `rows`.
    fn listed(kind: ForgeKind, source: RepositorySource, rows: &str) -> Result<RepositoriesPage> {
        let rows = rows.to_owned();
        let server = Scripted::start(move |_| Reply::Status(200, String::new(), rows.clone()));
        account(kind, &server.base).repositories(source, 1)
    }

    fn paths(page: &RepositoriesPage) -> Vec<&str> {
        let rows = page.repositories.iter();
        rows.map(AccountRepository::path).collect()
    }

    #[test]
    fn a_list_reads_exactly_one_page_and_keeps_only_the_safe_fields() {
        let server = Scripted::start(|_| Reply::Status(200, String::new(), ROW.into()));
        let account = account(ForgeKind::GitHub, &server.base);
        let result = account
            .repositories(RepositorySource::Own, 1)
            .expect("page");
        assert_eq!(
            server.seen(),
            ["/user/repos?affiliation=owner&visibility=all&per_page=100&page=1"]
        );
        assert_eq!(server.authorization(), [Some(format!("Bearer {TOKEN}"))]);
        assert_eq!(account.login(), "maya");
        let row = result.repositories.first().expect("row");
        assert_eq!(row.path(), "MaYa/notes");
        assert_eq!(row.visibility(), Some(RepositoryVisibility::Private));
        assert_eq!(row.is_fork(), Some(false));
        assert_eq!(result.next_page, None);
        assert!(!result.truncated);
        let shown = format!("{account:?} {result:?}");
        for hidden in [TOKEN, "notes", "unused.invalid"] {
            assert!(!shown.contains(hidden), "{hidden} in {shown}");
        }
        for page in [0, MAX_PAGE + 1, u16::MAX] {
            let refused = account.repositories(RepositorySource::Own, page);
            assert!(matches!(refused, Err(Error::Parse(_))));
        }
        account.on.store(false, Ordering::SeqCst);
        let stopped = account.repositories(RepositorySource::Own, 1);
        assert_eq!(stopped.err(), Some(Error::Stopped));
        assert_eq!(server.seen().len(), 1);
    }

    #[test]
    fn each_list_asks_its_own_question_of_each_host() {
        for (kind, source, target) in [
            (
                ForgeKind::GitHub,
                RepositorySource::Shared,
                "/user/repos?affiliation=organization_member&visibility=all&per_page=100&page=2",
            ),
            (
                ForgeKind::GitHub,
                RepositorySource::Starred,
                "/user/starred?sort=created&per_page=100&page=2",
            ),
            (
                ForgeKind::GitLab,
                RepositorySource::Own,
                "/users/maya/projects?order_by=last_activity_at&per_page=100&page=2",
            ),
            (
                ForgeKind::GitLab,
                RepositorySource::Shared,
                "/projects?membership=true&order_by=last_activity_at&per_page=100&page=2",
            ),
            (
                ForgeKind::GitLab,
                RepositorySource::Starred,
                "/projects?starred=true&order_by=last_activity_at&per_page=100&page=2",
            ),
        ] {
            let server = Scripted::start(|_| Reply::Status(200, String::new(), "[]".into()));
            let page = account(kind, &server.base).repositories(source, 2);
            assert_eq!(paths(&page.expect("page")), Vec::<&str>::new());
            assert_eq!(server.seen(), [target]);
        }
    }

    #[test]
    fn gitlab_rows_say_their_visibility_and_whether_they_are_forks() {
        let rows = r#"[
            {"path_with_namespace":"team/tools/tides","visibility":"internal","new":1},
            {"path_with_namespace":"team/fork","visibility":"public",
             "forked_from_project":{"path_with_namespace":"else/where"}},
            {"path_with_namespace":"maya/mine","visibility":"private"}
        ]"#;
        let page = listed(ForgeKind::GitLab, RepositorySource::Shared, rows).expect("page");
        assert_eq!(
            paths(&page),
            ["team/tools/tides", "team/fork"],
            "the account's own are in their own list"
        );
        let marks: Vec<_> = page
            .repositories
            .iter()
            .map(|r| (r.visibility(), r.is_fork()))
            .collect();
        assert_eq!(
            marks,
            [
                (Some(RepositoryVisibility::Internal), Some(false)),
                (Some(RepositoryVisibility::Public), Some(true)),
            ]
        );
    }

    #[test]
    fn a_list_does_not_expose_foreign_owners_or_invalid_names() {
        for kind in [ForgeKind::GitHub, ForgeKind::GitLab] {
            let page_with = |path: &str| {
                let rows = json!([
                    { "full_name": path, "path_with_namespace": path },
                    { "full_name": "maya/good", "path_with_namespace": "maya/good" },
                ]);
                listed(kind, RepositorySource::Own, &rows.to_string())
            };
            let err = page_with("foreign/notes").expect_err("another account's row");
            assert!(matches!(err, Error::Parse(_)));
            let token_name = format!("maya/{TOKEN}");
            for path in [
                "maya/r.git",
                "maya/r.",
                token_name.as_str(),
                "maya/r%2fnotes",
                "maya/",
                "maya/a b",
            ] {
                let page = page_with(path).expect("the other rows stay");
                assert_eq!(paths(&page), ["maya/good"], "{path}");
            }
            let rows = json!([{ "full_name": "../../x", "path_with_namespace": "../../x" }]);
            let page = listed(kind, RepositorySource::Starred, &rows.to_string());
            assert_eq!(paths(&page.expect("page")), Vec::<&str>::new());
        }
        let row = r#"[{"full_name":"maya/notes","visibility":"unknown"}]"#;
        let page = listed(ForgeKind::GitHub, RepositorySource::Own, row).expect("optional");
        assert_eq!(page.repositories[0].visibility(), None);
        assert_eq!(page.repositories[0].is_fork(), None);
    }

    #[test]
    fn github_pagination_is_consecutive_and_of_the_same_request() {
        let origin = "https://api.github.com";
        let query = "affiliation=owner&visibility=all";
        let next = |url: &str| {
            let mut h = HeaderMap::new();
            let link = format!("<{url}>; rel=\"next\"").parse().expect("header");
            h.insert(header::LINK, link);
            next_page(origin, &h, "/user/repos", query, 1)
        };
        let first =
            format!("{origin}/user/repos?page=2&per_page=100&visibility=all&affiliation=owner");
        assert_eq!(next(&first).expect("next"), Some(2));
        for changed in [
            first.replace("page=2", "page=3"),
            first.replace("page=2", "page=2&page=2"),
            first.replace("affiliation=owner", "affiliation=collaborator"),
            first.replace("/user/repos", "/other"),
            first.replace("https://", "http://"),
            first.replace("api.github.com", "api.example.com"),
            format!("{first}#fragment"),
        ] {
            assert!(matches!(next(&changed), Err(Error::Parse(_))), "{changed}");
        }
    }

    #[test]
    fn gitlab_pagination_is_a_number_and_consecutive() {
        for (header, expected) in [
            ("", Some(None)),
            ("X-Next-Page: \r\n", Some(None)),
            ("X-Next-Page: 2\r\n", Some(Some(2))),
            ("X-Next-Page: 3\r\n", None),
            ("X-Next-Page: https://evil.example\r\n", None),
        ] {
            let server = Scripted::start(move |_| Reply::Status(200, header.into(), "[]".into()));
            let page =
                account(ForgeKind::GitLab, &server.base).repositories(RepositorySource::Starred, 1);
            assert_eq!(page.ok().map(|p| p.next_page), expected, "{header:?}");
        }
    }

    #[test]
    fn a_page_limit_does_not_look_like_the_last_available_page() {
        let after = MAX_PAGE + 1;
        let base = Arc::new(std::sync::OnceLock::<String>::new());
        let mock_origin = Arc::clone(&base);
        let server = Scripted::start(move |_| {
            let base = mock_origin.get().expect("mock origin");
            Reply::Status(
                200,
                format!(
                    "X-Next-Page: {after}\r\nLink: <{base}/user/starred?page={after}&per_page=100&sort=created>; rel=\"next\"\r\n"
                ),
                "[]".into(),
            )
        });
        base.set(server.base.clone()).expect("set mock origin");
        for kind in [ForgeKind::GitHub, ForgeKind::GitLab] {
            let page = account(kind, &server.base)
                .repositories(RepositorySource::Starred, MAX_PAGE)
                .expect("bounded");
            assert_eq!(page.next_page, None);
            assert!(page.truncated);
        }
        assert_eq!(server.seen().len(), 2);
    }

    #[test]
    fn a_list_never_falls_back_to_an_anonymous_call_nor_follows_a_redirect() {
        let server = Scripted::start(|_| Reply::Status(200, String::new(), ROW.into()));
        let on = Arc::new(AtomicBool::new(true));
        let anonymous = Account {
            kind: ForgeKind::GitHub,
            login: "maya".into(),
            http: Http::new(ForgeKind::GitHub, &server.base, None),
            on,
        };
        let refused = anonymous.repositories(RepositorySource::Own, 1);
        assert!(matches!(refused, Err(Error::Unauthorized(_))));
        assert_eq!(server.seen(), Vec::<String>::new());

        let server = Scripted::start(|_| {
            let to = "Location: /not-an-account-page\r\n";
            Reply::Status(302, to.into(), String::new())
        });
        let refused = account(ForgeKind::GitHub, &server.base)
            .repositories(RepositorySource::Own, 1)
            .expect_err("redirect");
        assert!(matches!(refused, Error::Api { status: 302, .. }));
        assert_eq!(server.seen().len(), 1);
    }

    #[test]
    fn a_list_reports_failures_without_retrying() {
        type Expected = fn(&Error) -> bool;
        let cases: [(u16, &str, &str, Expected); 6] = [
            (401, "", "{}", |e| matches!(e, Error::Unauthorized(_))),
            (403, "", "{}", |e| matches!(e, Error::Unauthorized(_))),
            (404, "", "{}", |e| matches!(e, Error::NotFound(_))),
            (429, "Retry-After: 2\r\n", "{}", |e| {
                matches!(e, Error::RateLimited { reset: Some(_) })
            }),
            (503, "", "<html>", |e| {
                matches!(e, Error::Api { status: 503, .. })
            }),
            (200, "", "not json", |e| matches!(e, Error::Parse(_))),
        ];
        for kind in [ForgeKind::GitHub, ForgeKind::GitLab] {
            for (status, headers, body, expected) in cases {
                let server =
                    Scripted::start(move |_| Reply::Status(status, headers.into(), body.into()));
                let error = account(kind, &server.base)
                    .repositories(RepositorySource::Own, 1)
                    .expect_err("failure");
                assert!(expected(&error), "{status}: {error:?}");
                assert_eq!(server.seen().len(), 1);
            }
        }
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
