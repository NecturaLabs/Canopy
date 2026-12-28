//! Recognising GitHub and GitLab remotes and building their web and clone URLs.
//!
//! Everything here is pure string handling: nothing touches the network. A remote URL is parsed
//! into a [`Forge`] (which provider, which host, which project), and the web pages Canopy opens in
//! the user's browser are derived from it. Credentials embedded in a remote URL
//! (`https://user:token@host/…`) are dropped while parsing and never appear in any URL built
//! here.

use std::fmt::Write as _;

/// A supported hosting provider.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ForgeKind {
    /// github.com.
    GitHub,
    /// gitlab.com or a self-hosted GitLab instance.
    GitLab,
}

impl ForgeKind {
    /// Display name: "GitHub" or "GitLab".
    pub fn name(self) -> &'static str {
        match self {
            Self::GitHub => "GitHub",
            Self::GitLab => "GitLab",
        }
    }

    /// What the provider calls a review request: "pull request" or "merge request".
    pub fn request_noun(self) -> &'static str {
        match self {
            Self::GitHub => "pull request",
            Self::GitLab => "merge request",
        }
    }

    /// Short form of [`Self::request_noun`]: "PR" or "MR".
    pub fn request_abbrev(self) -> &'static str {
        match self {
            Self::GitHub => "PR",
            Self::GitLab => "MR",
        }
    }

    /// The public host: `github.com` or `gitlab.com`.
    pub fn default_host(self) -> &'static str {
        match self {
            Self::GitHub => "github.com",
            Self::GitLab => "gitlab.com",
        }
    }
}

/// A web page about a commit's author on the forge: see [`Forge::author_page`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AuthorPage {
    /// The address to open.
    pub url: String,
    /// The author's own profile (from a no-reply address) rather than a search for them.
    pub profile: bool,
}

/// A project on a forge, as recognised from a remote URL.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Forge {
    /// Which provider.
    pub kind: ForgeKind,
    /// Lower-case host name without port or credentials, e.g. `github.com`. Use it to show
    /// and match the host (settings, the CLI sign-in); use [`Forge::authority`] to build URLs.
    pub host: String,
    /// The web server's port when the remote is an `https://` or `http://` URL that names one
    /// other than the scheme's default (443 or 80), e.g. `8443` for
    /// `https://gitlab.corp:8443/group/app.git`. `None` for the default port and for SSH, `git://`
    /// and scp-like remotes, whose ports are not web ports.
    pub port: Option<u16>,
    /// Project path without `.git` and without leading or trailing slashes: `owner/repo` on
    /// GitHub, `group/subgroup/repo` on GitLab.
    pub path: String,
}

/// Schemes a forge remote can use. `file://` and anything unknown are rejected.
/// A project path has at least an owner and a name.
const PATH_SEGMENTS_MIN: usize = 2;
/// The ports `https` and `http` use when a URL names none.
const HTTPS_PORT: u16 = 443;
const HTTP_PORT: u16 = 80;
const SCHEMES: [&str; 6] = ["https", "http", "ssh", "git", "git+ssh", "ssh+git"];

/// Host aliases that mean the canonical public host.
fn canonical_host(host: &str) -> &str {
    match host {
        "www.github.com" | "ssh.github.com" => "github.com",
        "www.gitlab.com" | "altssh.gitlab.com" => "gitlab.com",
        other => other,
    }
}

/// Characters allowed in a host name (DNS names and IPv4 addresses).
fn valid_host(host: &str) -> bool {
    !host.is_empty()
        && !host.starts_with(['.', '-'])
        && !host.ends_with(['.', '-'])
        && host
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'.' || b == b'-')
}

/// One path segment of a GitHub or GitLab project: letters, digits, `.`, `_` and `-`.
fn valid_segment(seg: &str) -> bool {
    !seg.is_empty()
        && seg != "."
        && seg != ".."
        && seg
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'-'))
}

/// Strips surrounding slashes and one trailing `.git` from a project path and validates it for
/// `kind`: exactly two segments on GitHub, at least two on GitLab.
fn normalise_path(kind: ForgeKind, raw: &str) -> Option<String> {
    let trimmed = raw.trim_matches('/');
    let trimmed = trimmed.strip_suffix(".git").unwrap_or(trimmed);
    let trimmed = trimmed.trim_end_matches('/');
    let segments: Vec<&str> = trimmed.split('/').collect();
    if !segments.iter().all(|s| valid_segment(s)) {
        return None;
    }
    let ok = match kind {
        ForgeKind::GitHub => segments.len() == PATH_SEGMENTS_MIN,
        ForgeKind::GitLab => segments.len() >= PATH_SEGMENTS_MIN,
    };
    ok.then(|| segments.join("/"))
}

/// Normalises a user-entered host.
///
/// Drops surrounding whitespace, a scheme, credentials, a path and a port, and lower-cases the
/// rest. Returns `None` when nothing valid remains (including IPv6 literals and names with
/// characters outside `a-z 0-9 . -`).
///
/// `"HTTPS://user@GitLab.Corp:8443/x"` becomes `gitlab.corp`, the same host [`Forge::parse`]
/// stores, so the result can be compared with [`Forge::host`].
pub fn normalise_host(raw: &str) -> Option<String> {
    let mut s = raw.trim();
    if let Some((_, rest)) = s.split_once("://") {
        s = rest;
    }
    let s = s.split('/').next().unwrap_or_default();
    let s = s.rsplit_once('@').map_or(s, |(_, host)| host);
    let s = s.split_once(':').map_or(s, |(host, _)| host);
    let host = s.to_ascii_lowercase();
    valid_host(&host).then_some(host)
}

/// Normalises a user-entered host, preserving a validated non-default web port.
///
/// Scheme, credentials and path are ignored as in [`normalise_host`]; a zero, non-numeric or
/// out-of-range port is rejected. `http` defaults to 80 and every other scheme to 443.
pub fn normalise_host_with_port(raw: &str) -> Option<(String, Option<u16>)> {
    let mut s = raw.trim();
    let mut default_port = HTTPS_PORT;
    if let Some((scheme, rest)) = s.split_once("://") {
        if scheme.eq_ignore_ascii_case("http") {
            default_port = HTTP_PORT;
        }
        s = rest;
    }
    let authority = s.split('/').next().unwrap_or_default();
    let authority = authority
        .rsplit_once('@')
        .map_or(authority, |(_, host)| host);
    let (host, port) = if let Some((host, port)) = authority.rsplit_once(':') {
        let port = port.parse::<u16>().ok().filter(|port| *port != 0)?;
        (host, Some(port))
    } else {
        (authority, None)
    };
    let host = host.to_ascii_lowercase();
    if !valid_host(&host) {
        return None;
    }
    let port = port.filter(|port| *port != default_port);
    Some((host, port))
}

/// Which forge `host` belongs to, given the user's self-hosted GitLab hosts.
fn kind_of(host: &str, gitlab_hosts: &[String]) -> Option<ForgeKind> {
    if host == "github.com" {
        return Some(ForgeKind::GitHub);
    }
    let first_label = host.split('.').next().unwrap_or_default();
    if host == "gitlab.com"
        || first_label.contains("gitlab")
        || gitlab_hosts
            .iter()
            .filter_map(|h| normalise_host(h))
            .any(|h| h == host)
    {
        return Some(ForgeKind::GitLab);
    }
    None
}

/// A remote URL split by [`split_url`].
struct Parts<'a> {
    /// Host as written (case kept), without credentials or port.
    host: &'a str,
    /// The web port of an `https://` or `http://` URL, unless it is the scheme's default.
    port: Option<u16>,
    /// Everything after the host (and port).
    path: &'a str,
}

/// Splits a remote URL into host, web port and path, or `None` for local paths, `file://`,
/// unknown schemes and malformed ports. Credentials are removed. Only `https://` and `http://`
/// URLs yield a port (SSH and `git://` ports are not web ports); a non-numeric port, or an
/// out-of-range or zero port on a web URL, rejects the URL.
#[expect(
    clippy::string_slice,
    reason = "offsets come from find, match_indices and ASCII lengths, so they fall between characters"
)]
fn split_url(url: &str) -> Option<Parts<'_>> {
    if let Some((scheme, rest)) = url.split_once("://") {
        let scheme = scheme.to_ascii_lowercase();
        if !SCHEMES.contains(&scheme.as_str()) {
            return None;
        }
        let (authority, path) = rest.split_once('/')?;
        let host_port = authority.rsplit_once('@').map_or(authority, |(_, h)| h);
        let (host, port) = match host_port.split_once(':') {
            Some((host, port)) => {
                if !port.bytes().all(|b| b.is_ascii_digit()) {
                    return None;
                }
                (host, port)
            }
            None => (host_port, ""),
        };
        let default_port = match scheme.as_str() {
            "https" => Some(HTTPS_PORT),
            "http" => Some(HTTP_PORT),
            _ => None,
        };
        let port = match default_port {
            // An empty port means the default, as in git.
            Some(_) if port.is_empty() => None,
            Some(default) => match port.parse::<u16>() {
                Ok(0) | Err(_) => return None,
                Ok(p) if p == default => None,
                Ok(p) => Some(p),
            },
            None => None,
        };
        return Some(Parts { host, port, path });
    }
    // scp-like syntax `[user@]host:path`. As in git, it only counts when the colon comes before
    // any slash; otherwise the string is a local path.
    let colon = url.find(':')?;
    if url[..colon].contains('/') {
        return None;
    }
    let (user_host, path) = (&url[..colon], &url[colon + 1..]);
    let host = user_host.rsplit_once('@').map_or(user_host, |(_, h)| h);
    // A single letter before the colon is a Windows drive (`C:/repo`), which git treats as local.
    if host.len() == 1 {
        return None;
    }
    Some(Parts {
        host,
        port: None,
        path,
    })
}

/// Percent-encodes `s`, keeping RFC 3986 unreserved characters and, when `keep_slash`, `/`.
fn encode(s: &str, keep_slash: bool) -> String {
    let mut out = String::with_capacity(s.len());
    for b in s.bytes() {
        if b.is_ascii_alphanumeric()
            || matches!(b, b'-' | b'.' | b'_' | b'~')
            || (keep_slash && b == b'/')
        {
            out.push(char::from(b));
        } else {
            let _ = write!(out, "%{b:02X}");
        }
    }
    out
}

/// Encodes a branch, tag, revision or file path for use in a URL path (keeps `/`).
fn path_part(s: &str) -> String {
    encode(s, true)
}

/// Encodes a query parameter value (encodes `/` too).
fn query_value(s: &str) -> String {
    encode(s, false)
}

impl Forge {
    /// Recognises a GitHub or GitLab remote URL: `https://`, `http://`, `ssh://` (with or without
    /// a port), `git://` and scp-like `git@host:path`, with or without credentials, a trailing
    /// `.git` or a trailing slash. `gitlab_hosts` lists self-hosted GitLab instances; any host
    /// whose first label contains `gitlab` is recognised without being listed (matching ignores
    /// ports). Returns `None` for local paths, `file://` URLs, other providers, malformed project
    /// paths and malformed ports. An `https://` or `http://` URL's non-default port is kept in
    /// [`Forge::port`].
    pub fn parse(url: &str, gitlab_hosts: &[String]) -> Option<Self> {
        let url = url.trim();
        if url.is_empty() || url.chars().any(char::is_whitespace) || url.contains('\\') {
            return None;
        }
        let Parts { host, port, path } = split_url(url)?;
        let host = host.to_ascii_lowercase();
        if !valid_host(&host) {
            return None;
        }
        let canonical = canonical_host(&host);
        let kind = kind_of(canonical, gitlab_hosts)?;
        // A non-default GitLab port belongs to the original web authority, even on an alias.
        let host = if kind == ForgeKind::GitLab && port.is_some() {
            host
        } else {
            canonical.to_owned()
        };
        let path = normalise_path(kind, path)?;
        Some(Self {
            kind,
            host,
            port,
            path,
        })
    }

    /// The host with its web port when one is set (`gitlab.corp:8443`), else just the host: the
    /// authority for web and API URLs on this forge.
    pub fn authority(&self) -> String {
        match self.port {
            Some(port) => format!("{}:{port}", self.host),
            None => self.host.clone(),
        }
    }

    /// The project's home page: `https://host[:port]/path`.
    pub fn web_url(&self) -> String {
        format!("https://{}/{}", self.authority(), self.path)
    }

    /// GitLab puts project sub-pages under `/-/`.
    fn page(&self, rest: &str) -> String {
        match self.kind {
            ForgeKind::GitHub => format!("{}/{rest}", self.web_url()),
            ForgeKind::GitLab => format!("{}/-/{rest}", self.web_url()),
        }
    }

    /// The page of one commit.
    pub fn commit_url(&self, sha: &str) -> String {
        self.page(&format!("commit/{}", query_value(sha)))
    }

    /// The web page of the author behind `email`: their profile when it is the forge's no-reply
    /// address (`ID+login@users.noreply.github.com`, `ID-login@users.noreply.<gitlab host>`), a
    /// GitHub App's page for its `name[bot]` address, else the forge's user search for the
    /// address. Building the link sends nothing; the address leaves the machine only when the
    /// user opens it.
    pub fn author_page(&self, email: &str) -> AuthorPage {
        let noreply = format!("@users.noreply.{}", self.host);
        let separator = match self.kind {
            ForgeKind::GitHub => '+',
            ForgeKind::GitLab => '-',
        };
        let is_login = |login: &str| {
            !login.is_empty()
                && login
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.'))
        };
        let login =
            email
                .strip_suffix(noreply.as_str())
                .map(|local| match local.split_once(separator) {
                    Some((id, login)) if id.bytes().all(|b| b.is_ascii_digit()) => login,
                    _ => local,
                });
        // A GitHub App commits as `name[bot]`, which is no user: its page is under `apps`.
        let app = login
            .filter(|_| self.kind == ForgeKind::GitHub)
            .and_then(|login| login.strip_suffix("[bot]"))
            .filter(|name| is_login(name))
            .map(|name| format!("apps/{name}"));
        if let Some(page) = app.or_else(|| login.filter(|l| is_login(l)).map(str::to_owned)) {
            return AuthorPage {
                url: format!("https://{}/{page}", self.authority()),
                profile: true,
            };
        }
        let query = query_value(email);
        let url = match self.kind {
            ForgeKind::GitHub => {
                format!("https://{}/search?q={query}&type=users", self.authority())
            }
            ForgeKind::GitLab => {
                format!(
                    "https://{}/search?search={query}&scope=users",
                    self.authority()
                )
            }
        };
        AuthorPage {
            url,
            profile: false,
        }
    }

    /// The file tree of a branch.
    pub fn branch_url(&self, branch: &str) -> String {
        self.page(&format!("tree/{}", path_part(branch)))
    }

    /// A tag: the release page on GitHub, the tag page on GitLab.
    pub fn tag_url(&self, tag: &str) -> String {
        match self.kind {
            ForgeKind::GitHub => self.page(&format!("releases/tag/{}", path_part(tag))),
            ForgeKind::GitLab => self.page(&format!("tags/{}", path_part(tag))),
        }
    }

    /// One file at a revision (commit, branch or tag).
    pub fn file_url(&self, rev: &str, path: &str) -> String {
        let path = path.trim_start_matches('/');
        self.page(&format!("blob/{}/{}", path_part(rev), path_part(path)))
    }

    /// The page that opens a new pull or merge request from `source`, against `target` or the
    /// project's default branch.
    pub fn new_request_url(&self, source: &str, target: Option<&str>) -> String {
        match self.kind {
            ForgeKind::GitHub => {
                let range = match target {
                    Some(t) => format!("{}...{}", path_part(t), path_part(source)),
                    None => path_part(source),
                };
                self.page(&format!("compare/{range}?expand=1"))
            }
            ForgeKind::GitLab => {
                let mut q = format!(
                    "merge_requests/new?merge_request%5Bsource_branch%5D={}",
                    query_value(source)
                );
                if let Some(t) = target {
                    q.push_str("&merge_request%5Btarget_branch%5D=");
                    q.push_str(&query_value(t));
                }
                self.page(&q)
            }
        }
    }

    /// `https://host[:port]/path.git`.
    pub fn https_clone_url(&self) -> String {
        format!("https://{}/{}.git", self.authority(), self.path)
    }

    /// `git@host:path.git` (the SSH port is unknown; [`Forge::port`] is a web port).
    pub fn ssh_clone_url(&self) -> String {
        format!("git@{}:{}.git", self.host, self.path)
    }
}

/// Normalises a Host field for an HTTPS clone. The selected protocol sets the default port,
/// not any scheme pasted into the field.
pub fn normalise_https_clone_host(raw: &str) -> Option<(String, Option<u16>)> {
    let raw = raw.trim();
    let authority = raw.split_once("://").map_or(raw, |(_, rest)| rest);
    normalise_host_with_port(authority)
}

/// Builds a clone URL for `project` (`owner/repo`, or `group/sub/repo` on GitLab) on `host` (the
/// provider's public host when `None` or empty).
///
/// HTTPS keeps a non-default host port. SSH does not reuse the web port.
/// Surrounding slashes and a trailing `.git` in `project` are tolerated. Returns `None` when the
/// host or the project path is invalid.
pub fn clone_url(kind: ForgeKind, host: Option<&str>, project: &str, ssh: bool) -> Option<String> {
    let (host, port) = match host.map(str::trim).filter(|h| !h.is_empty()) {
        Some(h) if ssh => (normalise_host(h)?, None),
        Some(h) => normalise_https_clone_host(h)?,
        None => (kind.default_host().to_owned(), None),
    };
    let project = project.trim();
    if project.chars().any(char::is_whitespace) {
        return None;
    }
    let path = normalise_path(kind, project)?;
    // An explicit non-default port belongs to the host the user entered, not its alias.
    let host = if kind == ForgeKind::GitLab && port.is_some() {
        host
    } else {
        canonical_host(&host).to_owned()
    };
    let forge = Forge {
        kind,
        host,
        port,
        path,
    };
    Some(if ssh {
        forge.ssh_clone_url()
    } else {
        forge.https_clone_url()
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    use ForgeKind::{GitHub, GitLab};

    fn forge(url: &str) -> Forge {
        Forge::parse(url, &[]).expect("a forge")
    }

    /// A GitHub App commits as `name[bot]`; its page is the app's, and a search finds nobody.
    #[test]
    fn a_github_apps_address_names_the_apps_page() {
        let github = Forge::parse("https://github.com/o/r.git", &[]).expect("a forge");
        for email in [
            "41898282+github-actions[bot]@users.noreply.github.com",
            "github-actions[bot]@users.noreply.github.com",
        ] {
            let page = github.author_page(email);
            assert_eq!(page.url, "https://github.com/apps/github-actions");
            assert!(page.profile);
        }
        for email in [
            "1+[bot]@users.noreply.github.com",
            "1+a/b[bot]@users.noreply.github.com",
        ] {
            assert!(!github.author_page(email).profile, "{email}");
        }
        let gitlab = Forge::parse("https://gitlab.com/o/r.git", &[]).expect("a forge");
        assert!(
            !gitlab
                .author_page("1-x[bot]@users.noreply.gitlab.com")
                .profile
        );
    }

    #[test]
    fn a_no_reply_address_names_the_profile_and_any_other_a_search() {
        let github = forge("https://github.com/o/r.git");
        let page = |email| github.author_page(email);
        for email in [
            "583231+octocat@users.noreply.github.com",
            "octocat@users.noreply.github.com",
        ] {
            assert_eq!(
                page(email),
                AuthorPage {
                    url: "https://github.com/octocat".into(),
                    profile: true
                }
            );
        }
        assert_eq!(
            page("ada@example.com"),
            AuthorPage {
                url: "https://github.com/search?q=ada%40example.com&type=users".into(),
                profile: false
            }
        );
        // Not a login: a path or query smuggled into the local part is never put in the address.
        for email in ["a/b@users.noreply.github.com", "@users.noreply.github.com"] {
            assert!(!page(email).profile, "{email}");
        }
        let gitlab = forge("https://gitlab.com/g/p.git");
        assert_eq!(
            gitlab.author_page("42-ada@users.noreply.gitlab.com").url,
            "https://gitlab.com/ada"
        );
        assert_eq!(
            gitlab.author_page("ada@example.com").url,
            "https://gitlab.com/search?search=ada%40example.com&scope=users"
        );
        // Another forge's no-reply address proves nothing here.
        assert!(!github.author_page("ada@users.noreply.gitlab.com").profile);
    }

    fn hosts(list: &[&str]) -> Vec<String> {
        list.iter().map(|s| (*s).to_owned()).collect()
    }

    #[test]
    fn kind_names() {
        assert_eq!(GitHub.name(), "GitHub");
        assert_eq!(GitLab.name(), "GitLab");
        assert_eq!(GitHub.request_noun(), "pull request");
        assert_eq!(GitLab.request_noun(), "merge request");
        assert_eq!(GitHub.request_abbrev(), "PR");
        assert_eq!(GitLab.request_abbrev(), "MR");
        assert_eq!(GitHub.default_host(), "github.com");
        assert_eq!(GitLab.default_host(), "gitlab.com");
    }

    #[test]
    fn parses_supported_urls() {
        let custom = hosts(&["  HTTPS://Code.Example.NET:8443/  ", "git.corp"]);
        let cases: &[(&str, ForgeKind, &str, &str)] = &[
            // GitHub, every transport.
            (
                "https://github.com/owner/repo.git",
                GitHub,
                "github.com",
                "owner/repo",
            ),
            (
                "https://github.com/owner/repo",
                GitHub,
                "github.com",
                "owner/repo",
            ),
            (
                "https://github.com/owner/repo/",
                GitHub,
                "github.com",
                "owner/repo",
            ),
            (
                "https://github.com/owner/repo.git/",
                GitHub,
                "github.com",
                "owner/repo",
            ),
            (
                "http://github.com/owner/repo",
                GitHub,
                "github.com",
                "owner/repo",
            ),
            (
                "HTTPS://GitHub.COM/Owner/Repo.git",
                GitHub,
                "github.com",
                "Owner/Repo",
            ),
            (
                "https://user@github.com/owner/repo.git",
                GitHub,
                "github.com",
                "owner/repo",
            ),
            (
                "https://user:ghp_secret@github.com/owner/repo.git",
                GitHub,
                "github.com",
                "owner/repo",
            ),
            (
                "https://www.github.com/owner/repo",
                GitHub,
                "github.com",
                "owner/repo",
            ),
            (
                "git@github.com:owner/repo.git",
                GitHub,
                "github.com",
                "owner/repo",
            ),
            (
                "git@github.com:owner/repo",
                GitHub,
                "github.com",
                "owner/repo",
            ),
            (
                "git@github.com:/owner/repo.git",
                GitHub,
                "github.com",
                "owner/repo",
            ),
            (
                "github.com:owner/repo.git",
                GitHub,
                "github.com",
                "owner/repo",
            ),
            (
                "ssh://git@github.com/owner/repo.git",
                GitHub,
                "github.com",
                "owner/repo",
            ),
            (
                "ssh://git@ssh.github.com:443/owner/repo.git",
                GitHub,
                "github.com",
                "owner/repo",
            ),
            (
                "git+ssh://git@github.com/owner/repo.git",
                GitHub,
                "github.com",
                "owner/repo",
            ),
            (
                "git://github.com/owner/repo.git",
                GitHub,
                "github.com",
                "owner/repo",
            ),
            (
                "  https://github.com/owner/repo.git\n",
                GitHub,
                "github.com",
                "owner/repo",
            ),
            (
                "https://github.com/o-w_n.er/.github",
                GitHub,
                "github.com",
                "o-w_n.er/.github",
            ),
            // GitLab.com with subgroups.
            (
                "https://gitlab.com/group/repo.git",
                GitLab,
                "gitlab.com",
                "group/repo",
            ),
            (
                "https://gitlab.com/group/sub/deeper/repo.git",
                GitLab,
                "gitlab.com",
                "group/sub/deeper/repo",
            ),
            (
                "git@gitlab.com:group/sub/repo.git",
                GitLab,
                "gitlab.com",
                "group/sub/repo",
            ),
            (
                "ssh://git@altssh.gitlab.com:443/group/repo.git",
                GitLab,
                "gitlab.com",
                "group/repo",
            ),
            (
                "https://oauth2:glpat-xyz@gitlab.com/group/repo",
                GitLab,
                "gitlab.com",
                "group/repo",
            ),
            // Self-hosted GitLab recognised by its first label.
            (
                "https://gitlab.example.org/team/app.git",
                GitLab,
                "gitlab.example.org",
                "team/app",
            ),
            (
                "git@my-gitlab.corp:team/app.git",
                GitLab,
                "my-gitlab.corp",
                "team/app",
            ),
            (
                "ssh://git@GITLAB.Example.org:2222/team/sub/app.git",
                GitLab,
                "gitlab.example.org",
                "team/sub/app",
            ),
            ("https://gitlab/team/app", GitLab, "gitlab", "team/app"),
            // Self-hosted GitLab from settings, entries normalised.
            (
                "https://code.example.net/team/app.git",
                GitLab,
                "code.example.net",
                "team/app",
            ),
            (
                "git@CODE.example.net:team/app.git",
                GitLab,
                "code.example.net",
                "team/app",
            ),
            (
                "ssh://git@git.corp:7999/a/b/c.git",
                GitLab,
                "git.corp",
                "a/b/c",
            ),
        ];
        for (url, kind, host, path) in cases {
            let forge = Forge::parse(url, &custom).unwrap_or_else(|| panic!("{url} not parsed"));
            assert_eq!(
                forge,
                Forge {
                    kind: *kind,
                    host: (*host).to_owned(),
                    port: None,
                    path: (*path).to_owned()
                },
                "{url}"
            );
        }
    }

    #[test]
    fn rejects_everything_else() {
        let custom = hosts(&["code.example.net"]);
        let cases = [
            "",
            "   ",
            "/home/me/repo",
            "/home/me/repo.git",
            "./repo",
            "../repo",
            "repo",
            "C:/Users/me/repo",
            "C:\\Users\\me\\repo",
            "\\\\server\\share\\repo",
            "file:///home/me/repo.git",
            "file://github.com/owner/repo.git",
            "ftp://github.com/owner/repo.git",
            "https://bitbucket.org/owner/repo.git",
            "git@bitbucket.org:owner/repo.git",
            "https://codeberg.org/owner/repo.git",
            "https://github.example.com/owner/repo.git",
            "https://notgithub.com/owner/repo.git",
            "https://example.com/gitlab/repo.git",
            // Malformed GitHub paths: exactly owner/repo.
            "https://github.com/owner",
            "https://github.com/owner/",
            "https://github.com/",
            "https://github.com",
            "https://github.com/owner/repo/tree/main",
            "https://github.com/owner//repo",
            "https://github.com/owner/re po",
            "https://github.com/owner/repo?tab=readme",
            "https://github.com/owner/repo#readme",
            "https://github.com/owner/%72epo",
            "https://github.com/../repo",
            "git@github.com:owner",
            "git@github.com:",
            "ssh://git@github.com:notaport/owner/repo.git",
            "ssh://git@github.com/~owner/repo.git",
            // Malformed GitLab paths: at least two segments.
            "https://gitlab.com/group",
            "https://gitlab.com/group//repo",
            "https://code.example.net/onlyone.git",
            // Bad hosts.
            "https://-gitlab.com/group/repo",
            "https://git_lab.com/group/repo",
            "https://[::1]/group/repo",
        ];
        for url in cases {
            assert_eq!(Forge::parse(url, &custom), None, "{url}");
        }
    }

    #[test]
    fn never_keeps_credentials() {
        let f = Forge::parse("https://me:s3cr3t@github.com/owner/repo.git", &[]).expect("parsed");
        for url in [
            f.web_url(),
            f.commit_url("abc"),
            f.branch_url("main"),
            f.tag_url("v1"),
            f.file_url("main", "a.txt"),
            f.new_request_url("topic", Some("main")),
            f.https_clone_url(),
            f.ssh_clone_url(),
        ] {
            assert!(!url.contains("s3cr3t") && !url.contains("me@"), "{url}");
        }
    }

    fn gh() -> Forge {
        Forge {
            kind: GitHub,
            host: "github.com".into(),
            port: None,
            path: "owner/repo".into(),
        }
    }

    fn gl() -> Forge {
        Forge {
            kind: GitLab,
            host: "gitlab.example.org".into(),
            port: None,
            path: "group/sub/repo".into(),
        }
    }

    #[test]
    fn builds_web_urls() {
        let (gh, gl) = (gh(), gl());
        let cases: Vec<(String, &str)> = vec![
            (gh.web_url(), "https://github.com/owner/repo"),
            (gl.web_url(), "https://gitlab.example.org/group/sub/repo"),
            (
                gh.commit_url("0123abc"),
                "https://github.com/owner/repo/commit/0123abc",
            ),
            (
                gl.commit_url("0123abc"),
                "https://gitlab.example.org/group/sub/repo/-/commit/0123abc",
            ),
            (
                gh.branch_url("main"),
                "https://github.com/owner/repo/tree/main",
            ),
            (
                gh.branch_url("feature/login"),
                "https://github.com/owner/repo/tree/feature/login",
            ),
            (
                gl.branch_url("feature/login"),
                "https://gitlab.example.org/group/sub/repo/-/tree/feature/login",
            ),
            (
                gh.branch_url("a b#c?d%e"),
                "https://github.com/owner/repo/tree/a%20b%23c%3Fd%25e",
            ),
            (
                gh.branch_url("fix-1.2_x~y"),
                "https://github.com/owner/repo/tree/fix-1.2_x~y",
            ),
            (
                gh.branch_url("café"),
                "https://github.com/owner/repo/tree/caf%C3%A9",
            ),
            (
                gh.branch_url("a+b@c"),
                "https://github.com/owner/repo/tree/a%2Bb%40c",
            ),
            (
                gh.tag_url("v1.0.0"),
                "https://github.com/owner/repo/releases/tag/v1.0.0",
            ),
            (
                gl.tag_url("v1.0.0"),
                "https://gitlab.example.org/group/sub/repo/-/tags/v1.0.0",
            ),
            (
                gh.tag_url("release/2024 q1"),
                "https://github.com/owner/repo/releases/tag/release/2024%20q1",
            ),
            (
                gh.file_url("main", "src/lib.rs"),
                "https://github.com/owner/repo/blob/main/src/lib.rs",
            ),
            (
                gl.file_url("0123abc", "docs/read me.md"),
                "https://gitlab.example.org/group/sub/repo/-/blob/0123abc/docs/read%20me.md",
            ),
            (
                gh.file_url("feature/x", "/a#b.txt"),
                "https://github.com/owner/repo/blob/feature/x/a%23b.txt",
            ),
            (gh.https_clone_url(), "https://github.com/owner/repo.git"),
            (gh.ssh_clone_url(), "git@github.com:owner/repo.git"),
            (
                gl.https_clone_url(),
                "https://gitlab.example.org/group/sub/repo.git",
            ),
            (
                gl.ssh_clone_url(),
                "git@gitlab.example.org:group/sub/repo.git",
            ),
        ];
        for (got, want) in cases {
            assert_eq!(got, want);
        }
    }

    #[test]
    fn builds_request_urls() {
        let (gh, gl) = (gh(), gl());
        let cases: Vec<(String, &str)> = vec![
            (
                gh.new_request_url("topic", Some("main")),
                "https://github.com/owner/repo/compare/main...topic?expand=1",
            ),
            (
                gh.new_request_url("feature/x y", None),
                "https://github.com/owner/repo/compare/feature/x%20y?expand=1",
            ),
            (
                gh.new_request_url("feat/a", Some("release/1.x")),
                "https://github.com/owner/repo/compare/release/1.x...feat/a?expand=1",
            ),
            (
                gl.new_request_url("topic", None),
                "https://gitlab.example.org/group/sub/repo/-/merge_requests/new?merge_request%5Bsource_branch%5D=topic",
            ),
            (
                gl.new_request_url("feature/x&y=1", Some("main")),
                "https://gitlab.example.org/group/sub/repo/-/merge_requests/new?merge_request%5Bsource_branch%5D=feature%2Fx%26y%3D1&merge_request%5Btarget_branch%5D=main",
            ),
        ];
        for (got, want) in cases {
            assert_eq!(got, want);
        }
    }

    /// `(kind, host, project, ssh, expected URL)`.
    type CloneCase<'a> = (ForgeKind, Option<&'a str>, &'a str, bool, Option<&'a str>);

    #[test]
    fn builds_clone_urls() {
        let cases: &[CloneCase<'_>] = &[
            (
                GitHub,
                None,
                "owner/repo",
                false,
                Some("https://github.com/owner/repo.git"),
            ),
            (
                GitHub,
                None,
                "owner/repo",
                true,
                Some("git@github.com:owner/repo.git"),
            ),
            (
                GitHub,
                Some(""),
                " /owner/repo.git/ ",
                false,
                Some("https://github.com/owner/repo.git"),
            ),
            (
                GitHub,
                Some("  "),
                "owner/repo/",
                true,
                Some("git@github.com:owner/repo.git"),
            ),
            (
                GitHub,
                Some("WWW.GitHub.com"),
                "owner/repo",
                false,
                Some("https://github.com/owner/repo.git"),
            ),
            (
                GitLab,
                None,
                "group/sub/repo",
                false,
                Some("https://gitlab.com/group/sub/repo.git"),
            ),
            (
                GitLab,
                None,
                "group/repo",
                true,
                Some("git@gitlab.com:group/repo.git"),
            ),
            (
                GitLab,
                Some("GitLab.Example.org"),
                "team/app",
                true,
                Some("git@gitlab.example.org:team/app.git"),
            ),
            (
                GitLab,
                Some("https://user:pw@git.corp:8443/x"),
                "team/app",
                false,
                Some("https://git.corp:8443/team/app.git"),
            ),
            // Invalid projects.
            (GitHub, None, "", false, None),
            (GitHub, None, "owner", false, None),
            (GitHub, None, "owner/repo/extra", false, None),
            (GitHub, None, "owner//repo", false, None),
            (GitHub, None, "owner/re po", false, None),
            (GitHub, None, "owner /repo", false, None),
            (GitHub, None, "https://github.com/owner/repo", false, None),
            (GitHub, None, "git@github.com:owner/repo.git", true, None),
            (GitLab, None, "group", false, None),
            (GitLab, None, "/group/", false, None),
            (GitLab, None, "group/../repo", false, None),
            // Invalid hosts.
            (GitLab, Some("bad host"), "team/app", false, None),
            (GitLab, Some("https://"), "team/app", false, None),
        ];
        for (kind, host, project, ssh, want) in cases {
            assert_eq!(
                clone_url(*kind, *host, project, *ssh).as_deref(),
                *want,
                "{kind:?} {host:?} {project:?} ssh={ssh}"
            );
        }
    }

    #[test]
    fn keeps_web_ports_only() {
        let custom = hosts(&["https://code.corp:9443"]);
        // (url, host, port)
        let cases: &[(&str, &str, Option<u16>)] = &[
            (
                "https://gitlab.corp:8443/group/app.git",
                "gitlab.corp",
                Some(8443),
            ),
            (
                "https://u:pw@gitlab.corp:8443/group/app",
                "gitlab.corp",
                Some(8443),
            ),
            (
                "http://gitlab.corp:8080/group/app.git",
                "gitlab.corp",
                Some(8080),
            ),
            (
                "HTTPS://GitLab.Corp:8443/group/app.git",
                "gitlab.corp",
                Some(8443),
            ),
            // The scheme's default port is no port.
            ("https://gitlab.corp:443/group/app.git", "gitlab.corp", None),
            ("http://gitlab.corp:80/group/app.git", "gitlab.corp", None),
            ("https://gitlab.corp:/group/app.git", "gitlab.corp", None),
            // SSH and git:// ports are not web ports.
            (
                "ssh://git@gitlab.corp:2222/group/app.git",
                "gitlab.corp",
                None,
            ),
            ("git://gitlab.corp:9418/group/app.git", "gitlab.corp", None),
            ("git@gitlab.corp:group/app.git", "gitlab.corp", None),
            // A host from settings matches whatever port the remote uses.
            (
                "https://code.corp:8443/group/app.git",
                "code.corp",
                Some(8443),
            ),
            ("https://code.corp/group/app.git", "code.corp", None),
        ];
        for (url, host, port) in cases {
            let f = Forge::parse(url, &custom).unwrap_or_else(|| panic!("{url} not parsed"));
            assert_eq!((f.host.as_str(), f.port), (*host, *port), "{url}");
        }
        for url in [
            "https://gitlab.corp:0/group/app.git",
            "https://gitlab.corp:65536/group/app.git",
            "https://gitlab.corp:99999999999/group/app.git",
            "https://gitlab.corp:84a3/group/app.git",
        ] {
            assert_eq!(Forge::parse(url, &[]), None, "{url}");
        }
    }

    #[test]
    fn urls_carry_the_web_port() {
        let f = Forge::parse("https://gitlab.corp:8443/group/app.git", &[]).expect("parsed");
        assert_eq!(f.authority(), "gitlab.corp:8443");
        assert_eq!(f.web_url(), "https://gitlab.corp:8443/group/app");
        assert_eq!(
            f.commit_url("abc"),
            "https://gitlab.corp:8443/group/app/-/commit/abc"
        );
        assert_eq!(
            f.new_request_url("topic", None),
            "https://gitlab.corp:8443/group/app/-/merge_requests/new?merge_request%5Bsource_branch%5D=topic"
        );
        assert_eq!(
            f.https_clone_url(),
            "https://gitlab.corp:8443/group/app.git"
        );
        // The SSH port is unknown, so the SSH clone URL has none.
        assert_eq!(f.ssh_clone_url(), "git@gitlab.corp:group/app.git");
        // Without a port nothing changes.
        assert_eq!(gl().authority(), "gitlab.example.org");
        assert_eq!(gl().web_url(), "https://gitlab.example.org/group/sub/repo");
        // Credentials never come along with the port.
        let f = Forge::parse("https://me:s3cr3t@gitlab.corp:8443/g/a.git", &[]).expect("parsed");
        assert!(!f.web_url().contains("s3cr3t") && !f.https_clone_url().contains("me@"));
    }

    #[test]
    fn normalises_hosts() {
        let cases: &[(&str, Option<&str>)] = &[
            ("gitlab.com", Some("gitlab.com")),
            ("  GitLab.Corp  ", Some("gitlab.corp")),
            ("https://gitlab.corp", Some("gitlab.corp")),
            ("HTTPS://user:pw@GitLab.Corp:8443/x/y", Some("gitlab.corp")),
            ("gitlab.corp:8443", Some("gitlab.corp")),
            ("", None),
            ("https://", None),
            ("bad host", None),
            ("[::1]", None),
        ];
        for (raw, want) in cases {
            assert_eq!(normalise_host(raw).as_deref(), *want, "{raw:?}");
        }
    }

    #[test]
    fn normalises_hosts_with_their_web_ports() {
        for (raw, want) in [
            (
                "GitLab.Corp:8443",
                Some(("gitlab.corp".to_owned(), Some(8443))),
            ),
            (
                "https://gitlab.corp:443/x",
                Some(("gitlab.corp".to_owned(), None)),
            ),
            (
                "http://gitlab.corp:80/x",
                Some(("gitlab.corp".to_owned(), None)),
            ),
            (
                "http://gitlab.corp:443/x",
                Some(("gitlab.corp".to_owned(), Some(443))),
            ),
            ("gitlab.corp:0", None),
            ("gitlab.corp:65536", None),
            ("gitlab.corp:nope", None),
            ("gitlab.corp:", None),
            ("[::1]", None),
        ] {
            assert_eq!(normalise_host_with_port(raw), want, "{raw:?}");
        }
    }

    #[test]
    fn clone_url_uses_the_selected_protocol_and_keeps_the_https_port() {
        for (host, ssh, expected) in [
            (
                "GitLab.Corp:8443",
                false,
                Some("https://gitlab.corp:8443/group/app.git"),
            ),
            (
                "www.gitlab.com:8443",
                false,
                Some("https://www.gitlab.com:8443/group/app.git"),
            ),
            (
                "http://gitlab.corp:80",
                false,
                Some("https://gitlab.corp:80/group/app.git"),
            ),
            (
                "gitlab.corp:443",
                false,
                Some("https://gitlab.corp/group/app.git"),
            ),
            (
                "gitlab.corp:8443",
                true,
                Some("git@gitlab.corp:group/app.git"),
            ),
            ("gitlab.corp:", false, None),
            ("gitlab.corp:0", false, None),
            ("gitlab.corp:abc", false, None),
            ("gitlab.corp:65536", false, None),
        ] {
            assert_eq!(
                clone_url(GitLab, Some(host), "group/app", ssh).as_deref(),
                expected
            );
        }
    }

    #[test]
    fn gitlab_alias_with_non_default_port_keeps_the_same_web_authority() {
        let host = "www.gitlab.com:8443";
        let url = clone_url(GitLab, Some(host), "group/app", false).expect("clone URL");
        let parsed = Forge::parse(&url, &[]).expect("GitLab project");
        assert_eq!(parsed.authority(), host);
        assert_eq!(parsed.web_url(), "https://www.gitlab.com:8443/group/app");
    }

    #[test]
    fn clone_urls_round_trip_through_parse() {
        for ssh in [false, true] {
            for (kind, project) in [(GitHub, "owner/repo"), (GitLab, "a/b/c")] {
                let url = clone_url(kind, None, project, ssh).expect("url");
                let forge = Forge::parse(&url, &[]).expect("parsed");
                assert_eq!((forge.kind, forge.path.as_str()), (kind, project), "{url}");
            }
        }
    }
}
