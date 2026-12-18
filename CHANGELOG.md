# Changelog

Notable changes to Canopy, in the [Keep a Changelog](https://keepachangelog.com/en/1.1.0/) format.
A release is a build named by its number. This file holds the notes of the first public build;
from then on each build's notes are generated from its commits and published with its release;
only the current build keeps a release, and the notes of every build stay in
[the release notes](https://github.com/NecturaLabs/app-updates/blob/main/canopy/CHANGELOG.md).

## [Unreleased]

### Added

- The first public build of Canopy, now open source under MIT OR Apache-2.0: a fast, Linux-first
  Git client for Linux, macOS and Windows.
- History with a commit graph, search, blame and file history; staging by file, hunk or line;
  commits, amends and stashes; branches, tags, remotes, worktrees and submodules; merge, rebase,
  cherry-pick and revert, with three-way conflict resolution.
- GitHub and GitLab (self-hosted included) pull and merge requests through your `gh` or `glab`
  sign-in, with checks and reviews; Canopy stores no token.
- Keyboard first: a command palette, a shortcut cheatsheet, vim motions and single-key actions.
- Themes with high-contrast variants, interface zoom, reduced motion, and settings that show your
  git configuration beside Canopy's recommendations.
- In-app updates, opt-in crash reports, and no telemetry.
- In History, preview a new commit order and mark actions without running or saving them. The
  preview checks the last recorded upstream without contacting the server. With Reword, draft a
  replacement commit message. Squash drafts a message from the receiving commit and the
  commits marked Squash. Neither action saves the plan or changes a commit.

[Unreleased]: https://github.com/NecturaLabs/Canopy/commits/main
