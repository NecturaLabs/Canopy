# ADR 0025: Browse owned GitHub repositories on demand

**Status:** accepted (owner decision on issue #80, 2026-10-14); extended to GitLab, organizations,
groups and starred repositories by [ADR 0029](0029-browse-every-repository-of-an-account.md)
**Date:** 2026-12-07

## Context

Canopy's request worker starts with a repository and can only talk to its forge. The Welcome
screen has no repository. Issue #80 records the decision to allow browsing a signed-in account's
repositories only when asked, with its own switch. A first useful slice is GitHub.com repositories
owned by that account; GitLab, organization repositories and stars can follow separately.

## Decision

Offer a separate, initially off switch under Integrations. With hosting on and the current
consent recorded, choosing Browse my GitHub repositories on Welcome starts an isolated, bounded
background check. Each requested page first obtains the existing GitHub CLI credential for the
named active account, and reads only its owned repositories at the GitHub.com API. The CLI may
call GitHub to verify its sign-in. Canopy does not redirect the API call, request additional scopes,
or read another credential source. The CLI is asked for the active account only and not
to refresh its credential. A CLI without the option to refrain (before 2.103.0) has no refresh, and
one that cannot name only the active account lists them all; Canopy takes the active one.
If a requested page finds a different active CLI account, clear the list rather than mixing
results.

The reply contains validated owner and repository names, visibility and fork state, not a
provider-supplied clone URL. Filtering is local to the loaded rows. The list and credential are
never saved. Leaving the browser, turning it off or losing consent prevents new requests and
discards any response already in flight. Selecting a row fills the existing Clone dialog using the selected clone protocol.
That dialog still asks before it starts Git, which keeps its own authorization.

## Alternatives

- Reuse the per-tab host worker: it needs a real repository and could borrow the wrong
  authority when no repository is open.
- Let the CLI list and clone repositories itself: that mixes account discovery, provider
  network traffic and Git execution, and would not reuse Canopy's existing confirmation.
- Poll or cache account repositories: this stores private names or makes repeated requests
  without an explicit action.

See also [ADR 0003](0003-network-services-and-consent.md), [ADR 0017](0017-hosting-access-only-through-the-cli-sign-in.md),
the GitHub [repositories API](https://docs.github.com/en/rest/repos/repos#list-repositories-for-the-authenticated-user)
and [GitHub CLI documentation](https://cli.github.com/manual/gh_auth_token).
