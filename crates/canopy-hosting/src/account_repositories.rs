//! The signed-in account's own repositories on github.com, read on demand.
//!
//! This client has no project, configurable origin, unauthenticated fallback, or write methods.
//! It uses the exact active account confirmed by `gh` and sends its token only to the fixed API
//! origin. A response offers at most a validated page number, never another request destination.

use std::fmt;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use canopy_core::forge::ForgeKind;
use serde::Deserialize;
use ureq::http::{HeaderMap, Uri, header};

use crate::cli_token::{CliError, github_account_from_cli, github_account_login};
use crate::error::{Error, Result};
use crate::http::{GITHUB_API_ROOT, Http};

const PATH: &str = "/user/repos";
const PAGE_SIZE: usize = 50;
const MAX_PAGE: u16 = 5;
const MAX_REPOSITORY_NAME: usize = 100;

/// A verified account session. Use a fresh switch when opening or refreshing the list. Turning
/// off its switch prevents remaining sends; never retain it after close, sign-out or retargeting.
pub struct GitHubAccountRepositories {
    login: String,
    http: Http,
    on: Arc<AtomicBool>,
}

impl fmt::Debug for GitHubAccountRepositories {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("GitHubAccountRepositories")
            .finish_non_exhaustive()
    }
}

impl GitHubAccountRepositories {
    /// Blocking: reads the named active github.com account from the GitHub CLI. The caller must
    /// first verify consent and both switches. A disabled switch runs neither CLI command.
    pub fn from_cli(on: Arc<AtomicBool>) -> Result<Self, CliError> {
        let (token, account) = github_account_from_cli(&on)?.into_parts();
        let login = account.user.ok_or_else(|| CliError::Failed {
            kind: ForgeKind::GitHub,
            message: "GitHub CLI did not identify the account's login".into(),
        })?;
        let mut http = Http::new(ForgeKind::GitHub, GITHUB_API_ROOT, Some(token));
        http.set_switch(Arc::clone(&on));
        if !on.load(Ordering::SeqCst) || !http.safe_identifier(&login) {
            return Err(CliError::Failed {
                kind: ForgeKind::GitHub,
                message: "GitHub CLI account is no longer available for the repository list".into(),
            });
        }
        Ok(Self { login, http, on })
    }

    /// The verified GitHub account whose owned repositories this client can list.
    pub fn login(&self) -> &str {
        &self.login
    }

    /// Reads one explicit page, numbered 1 through 5, without following redirects. The caller
    /// uses `next_page` to choose the next page on demand. No API response supplies a host or path.
    pub fn page(&self, page: u16) -> Result<OwnedRepositoriesPage> {
        if !self.on.load(Ordering::SeqCst) {
            return Err(Error::Stopped);
        }
        if !(1..=MAX_PAGE).contains(&page) {
            return Err(Error::Parse(
                "Invalid account repository page number".into(),
            ));
        }
        let path =
            format!("{PATH}?affiliation=owner&visibility=all&per_page={PAGE_SIZE}&page={page}");
        let (headers, rows): (_, Vec<WireRepository>) = self.http.get_single_origin_page(&path)?;
        if !self.on.load(Ordering::SeqCst) {
            return Err(Error::Stopped);
        }
        if rows.len() > PAGE_SIZE {
            return Err(Error::Parse(
                "Too many account repositories on one page".into(),
            ));
        }
        let mut repositories = Vec::with_capacity(rows.len());
        for row in rows {
            repositories.extend(self.owned(row)?);
        }
        let next = next_page(self.http.base(), &headers, page)?;
        Ok(OwnedRepositoriesPage {
            repositories,
            next_page: next.filter(|&n| n <= MAX_PAGE),
            truncated: next.is_some_and(|n| n > MAX_PAGE),
        })
    }

    /// One row, or `None` for a repository whose name no clone address can be built from: that one
    /// is left out and the others stay. Another account's row refuses the whole page.
    fn owned(&self, row: WireRepository) -> Result<Option<OwnedRepository>> {
        let owner = row.owner.login;
        if !github_account_login(&owner)
            || !owner.eq_ignore_ascii_case(&self.login)
            || !self.http.safe_identifier(&owner)
        {
            return Err(Error::Parse(
                "Repository does not match the signed-in account".into(),
            ));
        }
        let name = row.name;
        if !repository_name(&name) || !self.http.safe_identifier(&name) {
            tracing::warn!("leaving out a repository with a name Canopy cannot clone");
            return Ok(None);
        }
        Ok(Some(OwnedRepository {
            owner,
            name,
            visibility: match row.visibility.as_deref() {
                Some("public") => Some(RepositoryVisibility::Public),
                Some("private") => Some(RepositoryVisibility::Private),
                Some("internal") => Some(RepositoryVisibility::Internal),
                _ => None,
            },
            fork: row.fork,
        }))
    }
}

fn repository_name(name: &str) -> bool {
    !name.is_empty()
        && name.len() <= MAX_REPOSITORY_NAME
        && !name.ends_with('.')
        && name.bytes().all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_' | b'.'))
        // The existing clone URL builder reserves a final .git for the transport suffix.
        && !name.rsplit_once('.').is_some_and(|(_, suffix)| suffix.eq_ignore_ascii_case("git"))
}

#[derive(Deserialize)]
struct WireRepository {
    name: String,
    owner: WireOwner,
    visibility: Option<String>,
    fork: Option<bool>,
}

#[derive(Deserialize)]
struct WireOwner {
    login: String,
}

/// A page of verified owned repositories. `truncated` means more results exist beyond the bound.
#[derive(Debug)]
pub struct OwnedRepositoriesPage {
    pub repositories: Vec<OwnedRepository>,
    pub next_page: Option<u16>,
    pub truncated: bool,
}

/// The few safe fields needed for a row and for constructing a clone URL from the fixed host.
/// API-supplied URLs and credentials are never kept in this type.
#[derive(Clone, PartialEq, Eq)]
pub struct OwnedRepository {
    owner: String,
    name: String,
    visibility: Option<RepositoryVisibility>,
    fork: Option<bool>,
}

impl fmt::Debug for OwnedRepository {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("OwnedRepository").finish_non_exhaustive()
    }
}

impl OwnedRepository {
    pub fn owner(&self) -> &str {
        &self.owner
    }
    pub fn name(&self) -> &str {
        &self.name
    }
    pub fn visibility(&self) -> Option<RepositoryVisibility> {
        self.visibility
    }
    pub fn is_fork(&self) -> Option<bool> {
        self.fork
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RepositoryVisibility {
    Public,
    Private,
    Internal,
}

fn invalid_pagination() -> Error {
    Error::Parse("Invalid account repository pagination".into())
}

/// The server can only confirm another consecutive page of the same fixed request. Compare the
/// exact origin and path, and reconstruct the next request instead of using the response URL.
fn next_page(base: &str, headers: &HeaderMap, page: u16) -> Result<Option<u16>> {
    let origin = base
        .parse::<Uri>()
        .map_err(|_malformed| invalid_pagination())?;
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
            if next.is_some()
                || uri.scheme() != origin.scheme()
                || uri.authority() != origin.authority()
                || uri.path() != PATH
            {
                return Err(invalid_pagination());
            }
            let query = uri.query().ok_or_else(invalid_pagination)?;
            let mut parts = query.split('&').collect::<Vec<_>>();
            parts.sort_unstable();
            let expected = page + 1;
            let page_field = format!("page={expected}");
            let size_field = format!("per_page={PAGE_SIZE}");
            if parts
                != [
                    "affiliation=owner",
                    &page_field,
                    &size_field,
                    "visibility=all",
                ]
            {
                return Err(invalid_pagination());
            }
            next = Some(expected);
        }
    }
    Ok(next)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_server::{Reply, Scripted};

    const TOKEN: &str = "synthetic-fake-token";
    const ROW: &str = r#"[{
        "name":"notes","owner":{"login":"OcToCaT"},"visibility":"private","fork":false,
        "clone_url":"https://unused.invalid/bogus"
    }]"#;

    fn client(base: &str, on: Arc<AtomicBool>) -> GitHubAccountRepositories {
        assert!(crate::http::is_loopback_base(base));
        let mut http = Http::new(ForgeKind::GitHub, base, Some(TOKEN.into()));
        http.set_switch(Arc::clone(&on));
        GitHubAccountRepositories {
            login: "octocat".into(),
            http,
            on,
        }
    }

    #[test]
    fn the_account_list_reads_exactly_one_owned_page_and_keeps_only_the_safe_fields() {
        let server = Scripted::start(|_| Reply::Status(200, String::new(), ROW.into()));
        let on = Arc::new(AtomicBool::new(true));
        let client = client(&server.base, Arc::clone(&on));
        let result = client.page(1).expect("owned page");
        assert_eq!(
            server.seen(),
            ["/user/repos?affiliation=owner&visibility=all&per_page=50&page=1"]
        );
        assert_eq!(server.authorization(), [Some(format!("Bearer {TOKEN}"))]);
        let row = result.repositories.first().expect("row");
        assert_eq!(client.login(), "octocat");
        assert_eq!((row.owner(), row.name()), ("OcToCaT", "notes"));
        assert_eq!(row.visibility(), Some(RepositoryVisibility::Private));
        assert_eq!(row.is_fork(), Some(false));
        assert_eq!(result.next_page, None);
        assert!(!result.truncated);
        assert!(!format!("{client:?} {result:?}").contains(TOKEN));
        assert!(!format!("{result:?}").contains("notes"));
        assert!(!format!("{result:?}").contains("unused.invalid"));
        for page in [0, MAX_PAGE + 1, u16::MAX] {
            assert!(matches!(client.page(page), Err(Error::Parse(_))));
        }
        on.store(false, Ordering::SeqCst);
        assert_eq!(client.page(1).err(), Some(Error::Stopped));
        assert_eq!(server.seen().len(), 1);
    }

    #[test]
    fn account_repository_response_does_not_expose_foreign_owners_or_invalid_names() {
        let page_with = |owner: &str, name: &str| {
            let body = serde_json::json!([
                { "name": name, "owner": {"login": owner} },
                { "name": "good", "owner": {"login": "octocat"} },
            ])
            .to_string();
            let server = Scripted::start(move |_| Reply::Status(200, String::new(), body.clone()));
            client(&server.base, Arc::new(AtomicBool::new(true))).page(1)
        };
        let err = page_with("foreign", "notes").expect_err("another account's row");
        assert!(matches!(err, Error::Parse(_)));
        for name in ["../notes", "r.git", "r.", TOKEN, "r%2fnotes"] {
            let page = page_with("octocat", name).expect("the other rows stay");
            let names: Vec<_> = page
                .repositories
                .iter()
                .map(OwnedRepository::name)
                .collect();
            assert_eq!(names, ["good"], "{name}");
        }
        let server = Scripted::start(|_| {
            Reply::Status(
                200,
                String::new(),
                r#"[{"name":"notes","owner":{"login":"octocat"},"visibility":"unknown"}]"#.into(),
            )
        });
        let page = client(&server.base, Arc::new(AtomicBool::new(true)))
            .page(1)
            .expect("optional");
        assert_eq!(page.repositories[0].visibility(), None);
        assert_eq!(page.repositories[0].is_fork(), None);
    }

    #[test]
    fn account_repository_pagination_is_consecutive_and_capped() {
        let origin = GITHUB_API_ROOT;
        let make = |url: &str| {
            let mut h = HeaderMap::new();
            h.insert(
                header::LINK,
                format!("<{url}>; rel=\"next\"").parse().expect("header"),
            );
            h
        };
        let first =
            format!("{origin}/user/repos?page=2&per_page=50&visibility=all&affiliation=owner");
        assert_eq!(next_page(origin, &make(&first), 1).expect("next"), Some(2));
        for changed in [
            first.replace("page=2", "page=3"),
            first.replace("page=2", "page=2&page=2"),
            first.replace("affiliation=owner", "affiliation=collaborator"),
            first.replace("/user/repos", "/other"),
            first.replace("https://", "http://"),
            first.replace("api.github.com", "api.example.com"),
            format!("{first}#fragment"),
        ] {
            assert!(matches!(
                next_page(origin, &make(&changed), 1),
                Err(Error::Parse(_))
            ));
        }

        let server = Scripted::start(|_| Reply::Status(200, String::new(), "[]".into()));
        let client = client(&server.base, Arc::new(AtomicBool::new(true)));
        let h = make(&format!(
            "{}/user/repos?page=6&per_page=50&visibility=all&affiliation=owner",
            server.base
        ));
        assert_eq!(
            next_page(client.http.base(), &h, MAX_PAGE).expect("next"),
            Some(6)
        );
        client.page(MAX_PAGE + 1).expect_err("page beyond the cap");
        assert_eq!(server.seen(), Vec::<String>::new());
    }

    #[test]
    fn a_page_limit_does_not_look_like_the_last_available_page() {
        let base = Arc::new(std::sync::OnceLock::<String>::new());
        let mock_origin = Arc::clone(&base);
        let server = Scripted::start(move |_| {
            let base = mock_origin.get().expect("mock origin");
            Reply::Status(
                200,
                format!(
                    "Link: <{base}/user/repos?page=6&per_page=50&visibility=all&affiliation=owner>; rel=\"next\"\r\n"
                ),
                ROW.into(),
            )
        });
        base.set(server.base.clone()).expect("set mock origin");
        let page = client(&server.base, Arc::new(AtomicBool::new(true)))
            .page(MAX_PAGE)
            .expect("bounded");
        assert_eq!(page.next_page, None);
        assert!(page.truncated);
        assert_eq!(server.seen().len(), 1);
    }

    #[test]
    fn an_account_request_never_falls_back_to_an_anonymous_call() {
        let server = Scripted::start(|_| Reply::Status(200, String::new(), ROW.into()));
        let client = GitHubAccountRepositories {
            login: "octocat".into(),
            http: Http::new(ForgeKind::GitHub, &server.base, None),
            on: Arc::new(AtomicBool::new(true)),
        };
        assert!(matches!(client.page(1), Err(Error::Unauthorized(_))));
        assert_eq!(server.seen(), Vec::<String>::new());
    }

    #[test]
    fn account_repository_requests_never_follow_even_same_origin_redirects() {
        let server = Scripted::start(|_| {
            Reply::Status(
                302,
                "Location: /not-an-account-page\r\n".into(),
                String::new(),
            )
        });
        let err = client(&server.base, Arc::new(AtomicBool::new(true)))
            .page(1)
            .expect_err("redirect");
        assert!(matches!(err, Error::Api { status: 302, .. }));
        assert_eq!(server.seen().len(), 1);
    }

    #[test]
    fn an_account_page_reports_rate_limit_and_forbidden_without_retrying() {
        for (status, headers) in [(403, ""), (429, "Retry-After: 2\r\n")] {
            let server =
                Scripted::start(move |_| Reply::Status(status, headers.into(), String::new()));
            let err = client(&server.base, Arc::new(AtomicBool::new(true)))
                .page(1)
                .expect_err("failure");
            if status == 403 {
                assert!(matches!(err, Error::Unauthorized(_)));
            } else {
                assert!(matches!(err, Error::RateLimited { reset: Some(_) }));
            }
            assert_eq!(server.seen().len(), 1);
        }
    }
}
