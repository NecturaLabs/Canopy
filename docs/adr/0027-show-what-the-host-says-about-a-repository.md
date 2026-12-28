# ADR 0027: Show what the host says about a repository, when asked

**Status:** accepted (owner decision on issue #87, 2026-10-14); amends [ADR 0003](0003-network-services-and-consent.md)
**Date:** 2026-12-28

## Context

Canopy may read the pull and merge requests of the open repository's own host. What the host says
about the repository itself (its description, topics, visibility, counts, licence, language, last
push) is another category of data, which needs the owner's approval, a place in the privacy policy
and an off switch. Issue #87 records that the recommendation for each open question was accepted:
read-only, the open repository's own host, fetched when shown and not on a timer; its own switch;
kept in memory.

## Decision

The sidebar has an About section for a repository on GitHub or GitLab.

- **Opening it is the request.** It starts closed, in repositories whose open sections were saved
  before it existed too. While it is open, Canopy asks once, and again only when the answer is twelve
  hours old or the user chooses Refresh or Retry. A failure keeps what was shown and never retries on
  its own.
- **Its own switch**, Repository details in Integrations, on by default and only effective while
  Pull and merge requests is on and the start-up questions are answered. Turning it off stops a read
  that is under way before its next request and drops what was shown.
- **What is sent** goes to the repository's own API, with the CLI's token when there is one: the
  repository resource and one pull request on GitHub; the project, one merge request and the
  languages on GitLab. The one-entry lists only tell how many requests are open.
- **No redirect is followed**, except that a renamed project's number, taken out of a redirect that
  stays on the same API, is asked for once.
- **A missing field is hidden**, never a zero: editions, versions and signed-out reads leave fields
  out, and a value of an unexpected kind counts as missing. GitHub counts pull requests among the
  issues, so without the number of pull requests neither number is shown.
- **The host's words are plain text**, cut to a bounded length. The page a fork came from is a link
  built from the repository's own host and a path of plain characters, never an address from the
  answer.
- The reads run on a thread of their own, so they never hold up a request action.

## Alternatives

- Load the details with the repository: a request for data nobody asked to see, for every repository
  opened.
- Keep them on disk like profile pictures: more stored about private repositories, for text that is
  shown only while its section is open.
- One GraphQL query on GitHub: it needs a sign-in, so public repositories would show nothing without
  one.

## Consequences

- **Good:** a repository nobody opens the section in costs no request.
- **Bad:** GitHub calls it the last push and GitLab only knows the last activity of any kind, so the
  two hosts' lines are worded differently; watchers exist on GitHub alone.
- **Bad:** a worktree opened in place of another reads the details again.

See also [ADR 0017](0017-hosting-access-only-through-the-cli-sign-in.md), GitHub's
[repository](https://docs.github.com/en/rest/repos/repos#get-a-repository) and GitLab's
[project](https://docs.gitlab.com/api/projects/) resources.
