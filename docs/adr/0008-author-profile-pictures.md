# ADR 0008: Author profile pictures with a bounded local cache

**Status:** accepted
**Date:** 2026-10-03 (amended 2026-10-06: failures that are not about the author)

## Context

The owner requested GitHub/GitLab profile pictures instead of initials, then approved direct Gravatar and Libravatar image links if they need no API keys. This replaces ADR 0003's exclusion of avatar downloads; its other network and consent rules remain.

## Decision

Use GitHub's commit API account mapping and GitLab's public-email Avatar API. Download only the returned direct image URL, restricted to the repository host, GitHub's avatar CDN, and exact Gravatar/Libravatar HTTPS image hosts returned by GitLab. Never use a profile API key, send credentials with image requests, follow image redirects, or discover arbitrary federated servers. Keep initials for unsupported or unavailable pictures.

The owner required a local twelve-hour cache, one lookup when due, and retention of the current picture on failure. Cache bounded 64×64 RGBA thumbnails and failed lookups on the hosting worker, scoped by host and email. A global cache lock prevents duplicate lookups across tabs. Files have opaque hashed names and no stored email or source URL. A failed refresh advances the due time while retaining the old thumbnail. Only answers about the author advance it. A repository the provider refuses (GitHub's 404 for the repository, 401/403, a redirect) stops the tab's lookups until its hosting thread restarts. A commit the provider does not have (GitHub's 404 for the commit, told apart by a separate request for the repository, sent only while pictures are still on and charged to the hourly budget first) is skipped and up to three other commits of the author are tried; a tab remembers at most 1024 such commits. An unreachable provider or picture host, or a 5xx, postpones lookups ten minutes; a picture host's rate limit postpones them until its reset time, and its refusal or redirect for an hour. None of these writes a record. GitLab's Gravatar and Libravatar links are rewritten to ask for a 404 (`d=404`, same host and path) instead of a generated stand-in, and a picture host's 404 or 410 records the author as having no picture, dropping an older thumbnail. Show cached pictures across restarts and retry only when the author is visible after expiry. Disabling downloads shows initials and leaves the disk cache available for re-enabling; deleting the cache folder removes it. Pictures share the provider's request limit with pull and merge requests, so they take at most 30 provider lookups an hour without a token and 500 with one; a lookup the limit postpones leaves the record untouched and is retried after the hour or the provider's reset time. Each host has a picture thread of its own, so a slow image host never delays a pull request action. A tab keeps at most 256 textures and drops the least recently shown (its record stays on disk), and cache files not refreshed for 30 days are deleted at start-up (see the [implementation note](#implementation-note-2026-12-07) on when this runs).

The hosting consent gate, a Privacy switch, Author avatars and the hosting API switch all apply. Bump the legal document versions so existing users see and accept the new network behavior. Limit downloads to 2 MiB and PNG/JPEG decoding to 2048×2048 with a 32 MiB allocation budget before reducing to thumbnails.

## Implementation note (2026-12-07)

Canopy checks for old avatar cache files once per process, on the first avatar lookup, including a
lookup served from disk. The cleanup does no disk work at application startup when no avatar is
needed. The retention threshold is unchanged: files last refreshed more than 30 days ago are deleted.

## Alternatives and costs

Keeping initials would not satisfy the request. Downloading arbitrary API-provided URLs or following redirects would widen the network boundary without review. Profile APIs add keys and unrelated data while image URLs suffice. Memory-only caching would re-fetch after every restart. Caching forever would miss profile updates. A disk cache retains publicly available pictures for 30 days after their last refresh, or until users delete them, and can temporarily show an old picture after failure. External image services receive the image URL and IP address; email hashes can identify people and are not anonymous.

## References

- [GitHub commit API](https://docs.github.com/en/rest/commits/commits)
- [GitLab Avatar API](https://docs.gitlab.com/api/avatar/)
- [Gravatar image URLs](https://docs.gravatar.com/sdk/images/)
- [Libravatar image API](https://wiki.libravatar.org/api/)
- [ADR 0003](0003-network-services-and-consent.md), superseded here only for author pictures.
