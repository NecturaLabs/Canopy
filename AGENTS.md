# Canopy

A fast, beautiful, Linux-first Git client for Linux, macOS and Windows, written in Rust (edition
2024, MSRV 1.95). Three crates and the component library, a submodule that is also a workspace member: `crates/canopy-core`, the UI-agnostic Git backend (libgit2 via
`git2`, built without HTTPS/SSH, for reads; the `git` CLI for every mutation);
`crates/canopy-hosting`, the GitHub/GitLab API client (REST, plus one GraphQL query for the
request list; `ureq`, rustls); `crates/canopy-app`, the GUI (`eframe`/`egui` 0.36, glow), binary
`canopy`; `crates/nectura-ui`, a submodule of the public repository `NecturaLabs/nectura-ui`: the
component library (theme tokens, fonts, motion, the component kit) that other NecturaLabs
applications use too, with no Git or Canopy knowledge (`git submodule update --init` after a clone;
change it in its own repository, then bump the pointer here; `ui::kit`, `ui::theme`, `ui::motion`
and `ui::fonts` re-export it). Docs: `docs/README.md` maps them (architecture, decisions in `docs/adr/`, design,
features, playbook) and says which can lag.

## Product rules

These come from the owner and override anything else in the repository.

- **Hosting**: GitHub and GitLab only (including self-hosted GitLab), plus local-only repositories
  with no remote at all.
- **Network**: Canopy contacts the local `git` executable for Git traffic; the repository's own
  GitHub or GitLab API for pull/merge requests and author profile lookup: REST, plus, with a
  CLI sign-in, one GraphQL query per request-list refresh on the same host (`api.github.com/graphql`,
  `https://<host>[:port]/api/graphql`) for the rows' checks and reviews, GitHub's GraphQL
  search for a typed request filter once the list is longer than a page (ADR 0023), and one
  signed-in GitHub query only when request details exceed the review history page limit; what the
  repository's own host says about it, only while the user has the sidebar's About section open,
  behind its own off switch (ADR 0027); on the host the user picks in Create repository, who may own
  one and the one request that creates it after a confirmation (ADR 0028); profile
  pictures on that host, GitHub's `avatars.githubusercontent.com`, and exact Gravatar/Libravatar
  image hosts returned by GitLab (`canopy-hosting::avatars`, ADR 0008); the own,
  organization or group, and starred repositories of the CLI's account on GitHub, GitLab and the
  listed GitLab servers, behind their own off switch and only the list the user picks on Welcome
  (ADR 0025, ADR 0029); Canopy's update check and its download only when the user
  chooses Update; opt-in, scrubbed crash reports to Sentry.
  Every HTTP feature has an off switch and sends nothing before the user accepted the Terms and
  Privacy Policy and answered the crash question. Pictures are cached locally for 12 hours,
  including authors without one; a failed refresh keeps the previous picture. A failure that is
  not about the author (repository refused, commit not pushed, network) is never cached per
  author; it pauses lookups instead. Image requests carry no token and follow no redirects. No
  other telemetry, analytics, backend or service.
- **Credentials**: never put credentials into a URL Canopy builds or logs. Hosting access uses
  only the sign-in of the local `gh` / `glab` CLI (ADR 0017): Canopy saves no token, shows no
  token field and reads none from the environment or git's credential helper; the CLI's token
  stays in memory and goes only to its own host. Git and ssh prompts go through Canopy's own askpass
  (`crates/canopy-app/src/askpass.rs`), never a terminal.
- **Legal and data**: `docs/legal/privacy-policy.md` and `terms-of-service.md` state what leaves
  the machine. A change to that updates them and their `Last updated` date (matching
  `ui::legal::PRIVACY_VERSION`/`TERMS_VERSION`); one to what a crash report carries also bumps
  `crash_reports::DATA_VERSION`. After a dependency change run `python3 tools/notices.py` (writes
  `docs/legal/third-party-notices.txt` and the site's copy; CI checks both).
- **Logging**: JSON-lines logs per run (`logging.rs`). Never log secrets or prompt answers; pass
  URLs through `canopy_core::cli::redact_url`, git arguments through `cli::loggable`.
- **Git settings**: respect the user's git configuration; never force a choice on them. Where it
  sets one of Canopy's git choices, it decides (Settings → Git → Follow my git config, on by
  default); everywhere else Canopy passes its own choice to git explicitly, so no configuration
  value or git default changes the outcome. Canopy's choices default to today's recommended
  practice, not git's own defaults (ADR 0024; pull: fast-forward only, asking Rebase or Merge
  when branches diverged). Pull configuration lives in Settings only. Settings shows every
  choice with its recommendation and, where the user's configuration sets it, the setting, its
  value and where it is set. Covered: pull strategy, prune, tag pruning, autostash,
  follow-tags, submodule updates, `push.default`, conflict style, the first branch of `init`, commit cleanup; the
  notification center also reports configured values that differ from the recommendations.
  Canopy writes no git configuration unless Settings → Git → Edit my git config is on (off by
  default; owner, 2026-10-21); then supported values are editable at global or repository scope,
  and Use recommended writes global Git configuration after confirmation, preserving signing,
  hooks, identity and line endings, and writes only values that are safe for git outside Canopy too. A pull
  checks first and asks before it would diverge or conflict.
- **Toolkit**: egui stays (the owner chose it over React).
- **Art**: in-app illustrations are drawn in code from the active theme (`nectura-ui/src/art.rs`,
  `docs/art-prompts.md`), never shipped as SVG; the app icon is PNG only (`assets/icon-*.png`).
- **Themes**: a handful of well-designed themes, all in `nectura-ui/src/theme.rs` (`add-theme` skill), and a
  settings screen covering every needed option. Every setting must change behaviour.
- **Keybindings** follow the spirit of Omarchy: keyboard-first, a launcher-style palette, a
  cheatsheet, vim motions and single-key lazygit-style actions, from one table in `keymap.rs`
  (`add-keybinding` skill). Never bind Super (the window manager's); bare keys never fire while a
  text field has focus.

## Security-sensitive areas

`vendor/` (third-party code we build, with our patch); `askpass.rs`; the CLI sign-in lookup
(`hosting.rs`) and all of `crates/canopy-hosting/`; crash-report scrubbing (`crash_reports.rs`); URL
opening and running the chosen editor, terminal and file manager in `platform.rs` (web addresses
only; a file name only ever as a whole argument); settings import and export (`settings_file.rs`:
a file never sets consent, trust, the programs Canopy runs or the GitLab hosts Canopy signs in to);
installed-app discovery (`system_apps.rs`); git configuration reading (`repo_config.rs`); log
redaction (`logging.rs`, `cli.rs`); URL building in `forge.rs`; `nectura-ui/src/kit/glass/gl.rs` (the only
`unsafe` code); the update feed; `Cargo.toml`, `Cargo.lock`, `deny.toml`; `.gitmodules` and the `crates/nectura-ui`
pointer; `.github/` (workflows run code with the repository's token and secrets; the repository is
public, so every job stays on GitHub-hosted runners). A change there gets a security pass (`/security-review`) before the general review. A
pointer bump shows only a hash, so review it as the library's own diff (`git -C crates/nectura-ui
diff <old>..<new>`), and a change to the library's `gl.rs` gets the security pass too. Ask the
owner before storing a credential anywhere, contacting a new host or
adding a dependency.

## Commands

- Format: `cargo fmt --all`
- Lint: `cargo clippy --workspace --all-targets --locked -- -D warnings`
- Test: `cargo test --workspace --locked` (one: `cargo test -p canopy-core <name>`)
- Commit hook: `tools/install-hooks.sh` makes every commit pass clippy first (`tools/hooks/pre-commit`).
- Run: `cargo run -p canopy-app -- <repo>` (`--release` for realistic speed)
- `tools/check.sh`, on this platform: `fmt --check`, clippy, the unsafe policy
  (`crates/canopy-app/tests/unsafe_policy.rs`), workspace tests,
  `tools/check-source-headers.py` (source-file headers and guard self-test),
  `tools/check-numeric-literals.py` (unnamed numeric literals in the backends and its self-test),
  `tools/check-ui-colors.py` (theme boundary and guard self-test),
  `tools/release.py selftest`, `tools/check-pr-commits.py --selftest` (PR commit subjects and
  sign-offs), `tools/notices.py --check`, `tools/check-docs.py` (the docs map,
  paths in docs, module table and skill mirror), `tools/check-site.py` (the landing site's files,
  addresses and scripts), `tools/vendor-eframe.sh --check` (`vendor/eframe`
  is the published crate plus our patch and the build uses it; needs network access),
  `tools/stall-check.py` (a hidden window must keep answering its compositor; Linux, skipped
  without a C compiler, `pkg-config` and `libwayland-server`), `packaging/test-install.sh` on Linux
  and macOS,
  and `reuse lint`, `shellcheck` and `cargo deny check` only when installed. CI runs the docs check on every
  push; the rest is skipped only when everything changed since the last commit CI passed is
  documentation (Markdown and `docs/`, except `CHANGELOG.md` and `docs/legal/`, which the app
  embeds) or the landing site (`site/`), or when CI already passed on a commit with the same tree
  (a merge of an up-to-date branch), and runs whenever that cannot be established. `site.yml`
  checks `site/` and, on `main`, deploys it to Netlify (https://canopy.necturalabs.com).
  `stall-check.py` runs in CI's Linux test job and must pass. Run `cargo deny check`
  yourself when `Cargo.toml`, `Cargo.lock` or `deny.toml` change. CI (`ci.yml`) runs
  the workspace tests on Linux, macOS and Windows for every push that changes code and for a
  fork's pull request; its `Tests` check sums them up (and the minimum-Rust 1.95 check) and is
  required on `dev` and `main`.
  `CI_LINUX`, `CI_MACOS` and `CI_WINDOWS` pick the release platforms only.
- Demo repository: `tools/mkfixture.sh <dir> [kind]` (`fixture-repo` skill)
- Screenshot: `tools/screenshot.sh <repo> <out.png> [--light|--theme NAME|--view V|--overlay NAME]`
  (`-h` lists the options)

## Workflow

- **GitHub Issues is the sole backlog.** Read [open issues](https://github.com/NecturaLabs/Canopy/issues?q=is%3Aissue+is%3Aopen) before starting work. Take P0 critical first, then P1 high, P2 normal and P3 low (`priority:p0-critical` through `priority:p3-low`), in issue-number order within a priority; `needs-verification` means the work still needs real application or owner checks. `owner-action` is reserved for the owner's decisions and external-account tasks. `archived` marks the closed placeholders that keep pre-publication issue and pull request numbers; it takes no other label.
- **Issue content:** use specific, action-oriented titles without type/priority prefixes. State the problem or deliverable, relevant files, constraints and checkable acceptance criteria. Bugs need observed/expected behaviour, reproduction steps and environment details when known. Include a "Where to see it" route when it makes verification concrete: a safe fixture, workflow and exact command where useful. Record an owner decision with its date, answer and alternatives, preserving unresolved requirements. Write concise, direct text; remove vague praise, canned summaries and repetition. Preserve unresolved requirements and evidence; never invent test results.
- **Issue labels:** every triaged issue has one type (`bug`, `enhancement`, `maintenance`, `documentation`, `verification`, `owner-action`) and one `area:*`, except closed duplicates, which may use only `duplicate` and a canonical link. Open issues have one priority, P0 critical through P3 low, and one size (`size:small`, `size:medium`, `size:large`, `size:needs-estimate`) for remaining work; explain an unavailable estimate. Use `needs-verification` for remaining live/platform/owner checks and `security` for credential, trust, privacy or execution risks.
- **Forms and triage:** use the matching form. Forms apply type, P2 priority, `size:needs-estimate` and `needs-triage`. Maintainers confirm scope, apply one area, review priority and estimate size before removing `needs-triage`; dropdown answers do not apply labels automatically. Keep `.github/labels.json` and live labels in sync. `CONTRIBUTING.md` defines the catalogue and triage rules.
- **Keep issues updated as part of every task:** search first, create an issue for new work, link it in the implementing PR, record partial progress, tests and remaining follow-ups in the issue, and close it only once its acceptance criteria are verified (including in-app screenshots/live checks when appropriate). Never mark unrun checks as passing. A partially completed compound issue stays open, with completed subparts noted.
- Do not maintain Markdown or agent-specific shadow backlogs or TODO lists. `docs/backlog.md` is a migration pointer, not an active task board. Open issues preserve all prior tasks, including those awaiting verification or owner decisions.
- Any change to what the UI shows needs a screenshot check (`screenshot` skill), dark and light
  where colours are involved; unit tests cannot see layout or colour.
- `docs/playbook.md`: running the app live on a private Xvfb display, testing an update end to end,
  releasing and the app-updates feed. Read it before any of those.
- Recipes to follow end to end: `add-git-operation`, `hosting-api`, `add-theme`, `add-keybinding`.
- The owner has given full authority: ask only for decisions that are truly theirs
  (destructive and outward-facing actions still need the owner).
- Project agents in `.claude/agents/` (Codex: `.codex/agents/`): `canopy-review`, `canopy-git`,
  `canopy-visual-qa`, `canopy-ux-research`, `canopy-slop-check`.
- Subagents (the owner's rule): at most 3 at a time. Small things are done directly. Each builder
  gets its own `CARGO_TARGET_DIR` in a scratch directory, deleted afterwards; keep 5 GB of disk
  free.
- Branches: `dev` is the default branch and takes all work; `main` takes only `dev`, through a
  pull request, when a build is released (rulesets and `branch-policy.yml` enforce it; only the
  owner can merge into either). Branch from `dev` as `<type>/<topic>` (`feat/`, `fix/`, `docs/`,
  `ci/`, `chore/`...), open short-lived, reviewable PRs into `dev`: one focused change each (a
  refactor apart from a behaviour change), titled in commit-subject form, the template filled in
  and `Closes #N` (or `Refs #N` for part of an issue) for the relevant issues. A promotion PR from
  `dev` into `main` is titled `chore(release): promote <what> to main`; `main`'s merge commits
  are not on `dev`, and that is expected. Only collaborators can open issues; others use Discussions.
  Commit frequently and atomically using Conventional Commits. Related small backlog fixes can
  share one PR, with a separate commit per independent fix. **Never merge into `dev` or `main`
  without the owner's explicit approval.** Before recommending a merge, run
  `tools/check.sh`, check CI and perform relevant live verification. For a known failure, link
  its GitHub issue and report the actual run; do not bypass checks.
- Before declaring work done: `tools/check.sh` passes and the `canopy-review` agent has reviewed
  the diff (brief it per the `independent-review` skill); fix or answer every Blocking finding.
  Only a typo or formatting-only change skips this.
- Written words follow the `plain-writing` skill (PR text, reviews and comments, issues, UI copy,
  docs). The `canopy-slop-check` agent checks a pull request's text before it is opened and
  again before it is merged; make its cuts or answer them (owner, 2026-11-20).
- Before every release, after all planned changes: the user simulation review (`tools/usersim.sh`,
  `docs/playbook.md`), Canopy driven like a user in an isolated environment; every finding is
  fixed before the release is cut.

## Conventions

- The UI thread never calls git, libgit2, the hosting API, the network or the filesystem for
  repository data. Add a `Job` or `Op` variant in `crates/canopy-app/src/worker.rs` (hosting: a
  `HostJob` in `hosting.rs`), handle it off the UI thread and return an `Event`. Views render from
  tab state only.
- `canopy-core` has no UI dependencies. Every operation gets a test against a temporary
  repository (`tempfile`), compared with the `git` CLI where semantics are subtle.
- Every repository mutation and all Git network traffic run the `git` executable through
  `canopy_core::cli`, which sets `GIT_TERMINAL_PROMPT=0` and `GIT_EDITOR=true`. Arguments are
  separate argv entries, with `--` before user-supplied paths and refs. HTTP happens only in
  `crates/canopy-hosting` (plus Sentry's transport).
- Colours, spacing and radii come only from `crates/nectura-ui/src/theme.rs`. No hex literals
  or `Color32::from_rgb` in views. Icons come from `egui-phosphor`.
- Destructive operations (discard, hard reset, delete branch or tag, drop stash, force push) go
  through a confirmation dialog. Never force-push without `--force-with-lease`.
- Errors reach the user as toasts carrying git's own stderr (or the libgit2 or server message),
  never a generic "operation failed"; log details with `tracing`.
- Lints live in the workspace `Cargo.toml` (`[workspace.lints]`: pedantic, cargo and chosen
  nursery and restriction lints) and `clippy.toml`, which refuses the usual calls that break the
  git, libgit2 and colour rules in this section. Silence a finding only with
  `#[expect(lint, reason = "...")]` at the narrowest scope, never `allow`.
- Propagate `canopy_core::Result`; clippy rejects `unwrap`/`expect` outside tests. No `unsafe`
  except in `crates/nectura-ui/src/kit/glass/gl.rs` (the backdrop-blur OpenGL calls, approved
  by the owner): one operation per `unsafe` block, each with a `// SAFETY:` comment;
  `tools/check.sh` fails on `unsafe` anywhere else.
- Paths are `Path`/`PathBuf`, joined with `join`, never concatenated with `/`; not assumed UTF-8.
- In the same change: a feature updates `docs/features.md` and, until the first numbered build is
  released, `CHANGELOG.md` (Unreleased; afterwards the commit subject is the release note); a
  module, `docs/architecture.md`; a token or component, `docs/design.md`. A consequential,
  hard-to-reverse decision gets an ADR in `docs/adr/` (`project-docs` skill).
- Bundled fonts and assets need a licence row (fonts: `crates/nectura-ui/assets/fonts/README.md`)
  and text in the same change; only OFL, MIT, Apache-2.0, CC0 or similar.
- Commit messages follow Conventional Commits (`feat(graph): ...`); a `feat`, `fix`, `perf`,
  `revert` or `build(deps)` commit makes a build releasable and its subject becomes the release
  note (`tools/release.py`), so write it for users. A release is a numbered build (`git rev-list
  --count` on `main`): there is no version to bump. Never tag by hand: releases come from the
  manual "Create release" workflow (`release` skill). An agent's commit ends with an
  `Assisted-by:` trailer naming its tool, model and effort, never a session link; files carry no
  model attribution.

## Boundaries

- Never commit credentials, tokens or personal repository paths.
- Never run destructive git commands (reset, checkout, clean, push, branch -D, stash drop)
  against the user's real repositories, in tests or by hand. Use temporary directories and
  `tools/mkfixture.sh`.
- Do not weaken or delete tests to make a change pass.
- The repository is open source under MIT OR Apache-2.0 (`LICENSE-MIT`, `LICENSE-APACHE`; ADR 0019)
  and public: nothing personal, machine-specific or private goes into files, commits, issues or
  pull requests. Do not copy code from GPL-licensed Git clients, nor from any source whose licence
  is not compatible with MIT OR Apache-2.0.
