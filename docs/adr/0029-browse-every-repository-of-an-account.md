# ADR 0029: Browse an account's repositories on every host, by list

**Status:** accepted (owner decision on issue #80, 2026-10-14); extends [ADR 0025](0025-browse-owned-github-repositories-on-demand.md)
**Date:** 2026-12-28

## Context

ADR 0025 let Welcome list the repositories the github.com account owns. Issue #80 also asks for
GitLab and self-hosted GitLab, for organizations and groups, and for starred repositories as an
option that starts off.

## Decision

- **One picker, two choices.** The dialog has a host (github.com, gitlab.com and the GitLab servers in
  Settings) and a list: Yours, Organizations (Groups on GitLab), and Starred. It opens on the
  account's own on github.com. Picking another host or list is what asks for it, so starred and
  shared repositories are never read unless the user picks them.
- **What ADR 0025 decided still holds, for every host and list:** its off switch and Pull and merge
  requests must both be on, each page first reads the CLI's sign-in, a changed account clears the
  list, nothing is saved, filtering is local, no redirect is followed, and choosing a row only fills
  in the Clone dialog.
- **Yours means the account's own namespace** on both hosts. GitLab's own `owned` would add the
  projects of groups the account owns, and its membership list holds the account's own: those rows
  are left out of Groups.
- **Rows are checked before they are shown.** A row by another owner among the account's own refuses
  the page. A name no clone address can be built from is left out, and the clone address is built
  from the picked host.
- **Pages of 100, ten at most,** each asked for by the user. The host only confirms that the next page
  exists: GitHub's link must be the same request with the next number, GitLab's header the next
  number.
- The switch keeps its name in `settings.json` (`browse_github_repositories`) and its value. The
  privacy policy describes the wider reach, so Canopy asks everyone to accept it again before the
  first use.

## Alternatives

- One merged list of everything: several requests per opening, and starred repositories read for
  people who did not ask for them.
- A host-side search as the user types: GitHub has none for these lists, and it would send what is
  typed. A filter that finds nothing says when more can be loaded instead.

## Consequences

- **Good:** the same rules and one client (`canopy_hosting::Account`) for every host and list.
- **Bad:** an account with more than a thousand repositories in one list sees the first thousand, and
  is told so.
- **Bad:** repositories of other people that the account may only collaborate on are in no list.
