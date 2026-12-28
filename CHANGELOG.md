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
- Keyboard first: a command palette, a shortcut cheatsheet, vim motions and single-key actions. Every
  control can be reached without a pointer, and every action can have keys of your own.
- Themes with high-contrast variants and an option to match the system's light or dark mode,
  interface zoom, reduced motion, and settings that show your git configuration beside Canopy's
  recommendations.
- In-app updates, opt-in crash reports, and no telemetry.
- Undo the last operation: a commit, amend, merge, pull, rebase, cherry-pick, revert, reset,
  checkout, or a branch, tag or stash created or deleted. Canopy says what moves where before it
  does it, and never throws uncommitted work away.
- A reflog view, with the way back to commits no branch holds any more.
- Edit commits from History: reorder, reword, edit, squash, fix up or drop the commits after one you
  choose, from the first one on, or on their way onto another branch, with the mouse or with single
  keys. Canopy checks the plan first, warns about commits already on the upstream, and keeps
  the branch's old tip.

[Unreleased]: https://github.com/NecturaLabs/Canopy/commits/main
