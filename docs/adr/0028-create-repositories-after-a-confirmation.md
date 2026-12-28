# ADR 0028: Create GitHub and GitLab repositories, after a confirmation

**Status:** accepted (owner decision on issue #86, 2026-10-14); amends [ADR 0003](0003-network-services-and-consent.md)
**Date:** 2026-12-28

## Context

Publishing a local-only repository meant leaving Canopy, creating an empty repository on the host and
typing its path. Creating it from Canopy is a write to the user's account that no other feature does,
and offering an owner means reading the account's organizations or groups. Both are new for ADR 0003,
so issue #86 records that the recommendation for each open question was accepted: creation under the
account and its organizations or groups, with that list read only when the dialog opens; one action to
create and push from Publish, and plain creation elsewhere, with typing an existing repository still
possible; private unless the user chooses otherwise; no first commit on the host.

## Decision

- **An account session of its own** (`canopy_hosting::Account`), since there is no repository to take a
  host from: the user picks github.com, gitlab.com or a GitLab server listed in Settings, and that
  host's CLI says who is signed in. The token goes to that host's API only, and nothing follows a
  redirect.
- **Opening the dialog is the request** for the account and one page of its organizations, or of the
  groups where it is at least a Developer. A list that cannot be read leaves the account itself as the
  owner and says why. The host decides whether an organization or group allows it.
- **Nothing is created before a confirmation** that names the host, owner, name and visibility, who can
  see it, the sign-in used and its scope. Public repositories get a warning there. The CLI is asked
  again after the confirmation: an account that changed stops it.
- **One request, never repeated.** A refusal is shown in the dialog with the host's own words. When the
  answer is lost, unreadable or a server failure, the repository may exist, so Canopy says to look on
  the host instead of trying again. The answer must name the repository that was asked for, and the
  clone address is built from the chosen host, never taken from the answer.
- **Empty**, with no README, licence or `.gitignore`, so the first push is never refused.
- **Publishing** adds the remote and pushes only after the repository exists. A failed creation leaves
  no remote. A failed push leaves both, and its message says that the repository was created.
- **The switch is Pull and merge requests**, with the start-up questions answered. Every use is the
  user's own action, so it has no switch of its own.

## Alternatives

- Run `gh repo create` and `glab repo create`: their prompts, defaults and pushes are their own, and
  each would need its own reading of failures.
- Create through the tab's hosting thread: a local-only repository has none, and it belongs to one
  project's host.
- Retry after a lost answer: a second request could fail because the first one worked, or succeed under
  another owner's rules.

## Consequences

- **Good:** a local repository is published without leaving Canopy or creating anything by hand.
- **Bad:** one page of owners: an account in more than 100 organizations or groups does not see all of
  them, and is told so.
- **Bad:** `gh`'s sign-in needs the `read:org` scope to list organizations (it has it by default).

See also [ADR 0017](0017-hosting-access-only-through-the-cli-sign-in.md), GitHub's
[repositories](https://docs.github.com/en/rest/repos/repos#create-a-repository-for-the-authenticated-user)
and GitLab's [projects](https://docs.gitlab.com/api/projects/#create-a-project) APIs.
