# ADR 0023: Search requests on the repository's host

**Status:** accepted; extends ADR 0011
**Date:** 2026-12-06 (records the decisions shipped on 2026-10-12 and 2026-11-20)

## Context and problem statement

The request list filtered only the first page it had loaded. In a larger repository, a search
could miss a request that existed. GitHub's REST search did not provide the branches Canopy
needs to draw each row.

## Considered options

1. Continue filtering only the rows already loaded.
2. Search through GitHub REST and make additional requests to fill in each row.
3. Use GitHub's existing same-host GraphQL endpoint and GitLab's REST list filters.

## Decision outcome

Use option 3 so the host can search the full list without per-row REST requests.

When the host holds more requests than the first page, the request list's text, draft choice,
author and newest/oldest sort are put to the host (`Client::search_page`), so a search reaches
requests that are not loaded. GitHub's REST search does not return the branches a row needs, so
GitHub uses the same GraphQL endpoint and token as the rollup: `search(type: ISSUE)` on
`repo:<owner>/<name> is:pr`, paged by cursor, each typed word quoted without quotes, colons or
backslashes so it cannot become a qualifier, at most eight words, the author only when it can be a
login. Without a token GitHub is not searched (GraphQL refuses anonymous calls); the loaded rows
are filtered locally as before. GitLab's list endpoint takes `search`, `in`, `author_username`,
`draft` (`wip` before GitLab 19.0), `order_by` and `sort` directly.

### Consequences

Search sends one request per page, after 400 ms without typing. The list discards results for
an older search. GitHub's search has its own
limit of 30 requests a minute and 1,000 results per query; a limit answer pauses the list the way
the timed refresh already pauses. The typed text now reaches the repository's own host, which the
privacy policy says.

## Related

- [ADR 0011](0011-request-list-rollup-through-graphql.md): the existing same-host GraphQL transport.
- [ADR 0017](0017-hosting-access-only-through-the-cli-sign-in.md): the current credential source.
