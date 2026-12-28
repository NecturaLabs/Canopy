//! What the host says about a repository: its description, topics, visibility and counts, for the
//! sidebar's About section (ADR 0027). Read-only, from the project's own API, when it is shown.

use std::collections::HashMap;

use canopy_core::forge::ForgeKind;
use serde::{Deserialize, Deserializer};
use serde_json::Value;

use crate::account_repositories::RepositoryVisibility;
use crate::client::unix;
use crate::error::{Error, Result};
use crate::http::{Http, ProjectAnswer, plain_text};

/// The longest description kept, in characters; GitHub allows 350 and GitLab 2000.
const MAX_DESCRIPTION: usize = 600;
/// The longest topic, branch, licence or language name kept, in characters.
const MAX_NAME: usize = 100;
/// The longest path of the repository a fork came from, in characters.
const MAX_PATH: usize = 300;
/// The most topics kept; GitHub allows 20.
const MAX_TOPICS: usize = 20;

/// What the host says about a repository. A field is `None` (or empty) when the host, its edition
/// or the sign-in does not give it: that is not a zero.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct RepositoryDetails {
    /// The about text.
    pub description: Option<String>,
    pub topics: Vec<String>,
    pub visibility: Option<RepositoryVisibility>,
    /// Read-only on the host.
    pub archived: bool,
    /// The path (`owner/name`) of the repository this one was forked from.
    pub fork_of: Option<String>,
    pub stars: Option<u64>,
    pub forks: Option<u64>,
    /// GitHub only.
    pub watchers: Option<u64>,
    /// `None` too where the repository has issues turned off.
    pub open_issues: Option<u64>,
    /// Open pull or merge requests.
    pub open_requests: Option<u64>,
    pub default_branch: Option<String>,
    pub licence: Option<String>,
    /// The main language.
    pub language: Option<String>,
    /// The last push on GitHub, the last activity of any kind on GitLab; unix seconds.
    pub last_activity: Option<i64>,
}

/// `text` as one visible line of at most `max` characters, or `None` when nothing is left.
fn line(text: Option<String>, max: usize) -> Option<String> {
    text.map(|t| plain_text(&t, max)).filter(|t| !t.is_empty())
}

fn topics(names: Vec<String>) -> Vec<String> {
    names
        .into_iter()
        .filter_map(|name| line(Some(name), MAX_NAME))
        .take(MAX_TOPICS)
        .collect()
}

fn visibility(word: Option<&str>) -> Option<RepositoryVisibility> {
    match word? {
        "public" => Some(RepositoryVisibility::Public),
        "private" => Some(RepositoryVisibility::Private),
        "internal" => Some(RepositoryVisibility::Internal),
        _ => None,
    }
}

/// Reads a field the way it is documented and takes anything else as missing, so one unexpected
/// value (another edition, another version) does not fail the whole answer.
fn lenient<'de, D: Deserializer<'de>, T: serde::de::DeserializeOwned>(
    value: D,
) -> std::result::Result<Option<T>, D::Error> {
    Ok(serde_json::from_value(Value::deserialize(value)?).ok())
}

#[derive(Debug, Default, Deserialize)]
#[serde(default)]
struct GitHubRepository {
    /// Every answer has it; without one this is not a repository.
    id: Option<u64>,
    #[serde(deserialize_with = "lenient")]
    description: Option<String>,
    #[serde(deserialize_with = "lenient")]
    topics: Option<Vec<String>>,
    #[serde(deserialize_with = "lenient")]
    visibility: Option<String>,
    #[serde(deserialize_with = "lenient")]
    private: Option<bool>,
    #[serde(deserialize_with = "lenient")]
    archived: Option<bool>,
    #[serde(deserialize_with = "lenient")]
    parent: Option<GitHubParent>,
    #[serde(deserialize_with = "lenient")]
    stargazers_count: Option<u64>,
    #[serde(deserialize_with = "lenient")]
    forks_count: Option<u64>,
    #[serde(deserialize_with = "lenient")]
    subscribers_count: Option<u64>,
    #[serde(deserialize_with = "lenient")]
    has_issues: Option<bool>,
    /// Issues and pull requests together.
    #[serde(deserialize_with = "lenient")]
    open_issues_count: Option<u64>,
    #[serde(deserialize_with = "lenient")]
    default_branch: Option<String>,
    #[serde(deserialize_with = "lenient")]
    license: Option<Licence>,
    #[serde(deserialize_with = "lenient")]
    language: Option<String>,
    #[serde(deserialize_with = "lenient")]
    pushed_at: Option<String>,
}

#[derive(Debug, Deserialize)]
struct GitHubParent {
    full_name: String,
}

#[derive(Debug, Default, Deserialize)]
#[serde(default)]
struct Licence {
    name: Option<String>,
    /// GitHub's short identifier, `NOASSERTION` for a file it does not recognise.
    spdx_id: Option<String>,
    /// GitLab's everyday name, where a licence has one.
    nickname: Option<String>,
}

impl Licence {
    fn name(self) -> Option<String> {
        let short = self
            .spdx_id
            .filter(|id| id != "NOASSERTION")
            .or(self.nickname);
        line(short.or(self.name), MAX_NAME)
    }
}

#[derive(Debug, Default, Deserialize)]
#[serde(default)]
struct GitLabProject {
    id: Option<u64>,
    #[serde(deserialize_with = "lenient")]
    description: Option<String>,
    #[serde(deserialize_with = "lenient")]
    topics: Option<Vec<String>>,
    /// What releases before 14.0 call the topics.
    #[serde(deserialize_with = "lenient")]
    tag_list: Option<Vec<String>>,
    #[serde(deserialize_with = "lenient")]
    visibility: Option<String>,
    #[serde(deserialize_with = "lenient")]
    archived: Option<bool>,
    #[serde(deserialize_with = "lenient")]
    forked_from_project: Option<GitLabParent>,
    #[serde(deserialize_with = "lenient")]
    star_count: Option<u64>,
    #[serde(deserialize_with = "lenient")]
    forks_count: Option<u64>,
    /// Left out where the project has issues turned off.
    #[serde(deserialize_with = "lenient")]
    open_issues_count: Option<u64>,
    #[serde(deserialize_with = "lenient")]
    default_branch: Option<String>,
    #[serde(deserialize_with = "lenient")]
    license: Option<Licence>,
    #[serde(deserialize_with = "lenient")]
    last_activity_at: Option<String>,
}

#[derive(Debug, Deserialize)]
struct GitLabParent {
    path_with_namespace: String,
}

fn time(stamp: Option<&str>) -> Option<i64> {
    Some(unix(stamp)).filter(|&at| at != 0)
}

/// The project at `path` and where it answers: `path`, or the numeric path the host gives for a
/// project that was renamed or moved. That one is followed once, on the same API only.
fn project<T: serde::de::DeserializeOwned>(
    http: &Http,
    path: &str,
    query: &str,
) -> Result<(String, T)> {
    let at = match http.project(&format!("{path}{query}"))? {
        ProjectAnswer::Here(found) => return Ok((path.to_owned(), found)),
        ProjectAnswer::Moved(to) => to,
    };
    match http.project(&format!("{at}{query}"))? {
        ProjectAnswer::Here(found) => Ok((at, found)),
        ProjectAnswer::Moved(_) => Err(moved()),
    }
}

/// The host keeps sending the request somewhere else.
pub(crate) fn moved() -> Error {
    Error::Api {
        status: crate::http::status::MOVED_PERMANENTLY,
        message: "The repository has moved. Point the remote at its new address.".into(),
    }
}

/// A part of the details that may be missing without hiding the rest: `None` on a failure, except
/// for one that means nothing more may be sent.
fn part<T>(what: &str, result: Result<Option<T>>) -> Result<Option<T>> {
    match result {
        Err(Error::Stopped) => Err(Error::Stopped),
        Err(error) => {
            tracing::debug!(part = what, %error, "leaving out part of the repository details");
            Ok(None)
        }
        found => found,
    }
}

/// Up to two requests on GitHub (the repository, and how many pull requests are open) and three on
/// GitLab (the project, its merge requests' count and its languages).
pub(crate) fn details(http: &Http, kind: ForgeKind, path: &str) -> Result<RepositoryDetails> {
    match kind {
        ForgeKind::GitHub => github(http, path),
        ForgeKind::GitLab => gitlab(http, path),
    }
}

fn github(http: &Http, path: &str) -> Result<RepositoryDetails> {
    let (at, repo): (_, GitHubRepository) = project(http, path, "")?;
    if repo.id.is_none() {
        return Err(Error::Parse("the answer describes no repository".into()));
    }
    let open_requests = part(
        "open pull requests",
        http.count(&format!("{at}/pulls"), "state=open"),
    )?;
    // GitHub counts pull requests among the issues, so without their number neither is known.
    let open_issues = repo
        .open_issues_count
        .zip(open_requests)
        .filter(|_| repo.has_issues != Some(false))
        .map(|(all, requests)| all.saturating_sub(requests));
    let shown = visibility(repo.visibility.as_deref()).or_else(|| {
        repo.private.map(|private| {
            if private {
                RepositoryVisibility::Private
            } else {
                RepositoryVisibility::Public
            }
        })
    });
    Ok(RepositoryDetails {
        description: line(repo.description, MAX_DESCRIPTION),
        topics: topics(repo.topics.unwrap_or_default()),
        visibility: shown,
        archived: repo.archived == Some(true),
        fork_of: repo
            .parent
            .and_then(|parent| line(Some(parent.full_name), MAX_PATH)),
        stars: repo.stargazers_count,
        forks: repo.forks_count,
        watchers: repo.subscribers_count,
        open_issues,
        open_requests,
        default_branch: line(repo.default_branch, MAX_NAME),
        licence: repo.license.and_then(Licence::name),
        language: line(repo.language, MAX_NAME),
        last_activity: time(repo.pushed_at.as_deref()),
    })
}

fn gitlab(http: &Http, path: &str) -> Result<RepositoryDetails> {
    let (at, project): (_, GitLabProject) = project(http, path, "?license=true")?;
    if project.id.is_none() {
        return Err(Error::Parse("the answer describes no project".into()));
    }
    let open_requests = part(
        "open merge requests",
        http.count(&format!("{at}/merge_requests"), "state=opened"),
    )?;
    let language = part("languages", main_language(http, &at))?;
    Ok(RepositoryDetails {
        description: line(project.description, MAX_DESCRIPTION),
        topics: topics(project.topics.or(project.tag_list).unwrap_or_default()),
        visibility: visibility(project.visibility.as_deref()),
        archived: project.archived == Some(true),
        fork_of: project
            .forked_from_project
            .and_then(|parent| line(Some(parent.path_with_namespace), MAX_PATH)),
        stars: project.star_count,
        forks: project.forks_count,
        watchers: None,
        open_issues: project.open_issues_count,
        open_requests,
        default_branch: line(project.default_branch, MAX_NAME),
        licence: project.license.and_then(Licence::name),
        language,
        last_activity: time(project.last_activity_at.as_deref()),
    })
}

/// The language with the largest share, from GitLab's `{"Rust": 91.2, "Shell": 8.8}`.
fn main_language(http: &Http, project: &str) -> Result<Option<String>> {
    match http.project::<HashMap<String, f64>>(&format!("{project}/languages"))? {
        ProjectAnswer::Here(shares) => Ok(shares
            .into_iter()
            .max_by(|a, b| a.1.total_cmp(&b.1).then_with(|| b.0.cmp(&a.0)))
            .and_then(|(name, _)| line(Some(name), MAX_NAME))),
        ProjectAnswer::Moved(_) => Ok(None),
    }
}
