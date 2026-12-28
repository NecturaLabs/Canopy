# Architecture decision records

Short, point-in-time records of decisions that were consequential and hard to reverse: the
problem, the options, the choice and its costs. Product rules live in `AGENTS.md`; these records
hold the reasoning behind them. An accepted record is not edited when the code moves on: write a
new one that supersedes it and change the old one's status line only. The `project-docs` skill
has the template and the test for what earns one.

Records 0008–0009 and 0011–0022 predate the consistent use of the current template; their
headings are kept as written. Records 0001–0007 and 0010 already use its structure. From 0023
on, use the template's context, options, decision and consequences headings.

| ADR | Decision | Status |
|---|---|---|
| [0001](0001-git-cli-for-mutations-libgit2-for-reads.md) | libgit2 reads; the `git` executable runs every mutation and all Git network traffic | accepted |
| [0002](0002-egui-as-the-ui-toolkit.md) | egui/eframe is the UI toolkit | accepted |
| [0003](0003-network-services-and-consent.md) | The closed list of services Canopy contacts (GitHub/GitLab APIs, update manifest, opt-in Sentry crash reports) and the consent that gates them | partially superseded by 0008; amended by 0011 |
| [0004](0004-hosting-api-tokens.md) | Where hosting API tokens come from, how a saved one is stored and which hosts may receive it | superseded by 0017 |
| [0005](0005-credential-prompts-through-canopys-askpass.md) | git and ssh ask for credentials through Canopy's own askpass | accepted |
| [0006](0006-canopy-updates-itself-in-place.md) | Canopy installs an update itself where its installer put it, and runs the installer elsewhere | accepted |
| [0007](0007-vendored-eframe-with-frame-callback-patch.md) | Canopy builds a patched copy of eframe so a window the compositor does not draw never blocks and triggers "Application Not Responding" | accepted |
| [0008](0008-author-profile-pictures.md) | Author profile pictures on approved image hosts, after consent, cached locally for twelve hours, including authors without one | accepted |
| [0009](0009-partial-clone-downloads-only-in-trusted-folders.md) | A partial clone downloads missing objects on its own only inside a folder the user trusted, because git then runs the repository's own configuration | accepted; amended by 0014 |
| [0010](0010-unsafe-code-only-for-the-backdrop-blur.md) | Unsafe code only in the backdrop blur's OpenGL module (`nectura-ui/src/kit/glass/gl.rs`), held there by lints and a policy test | accepted |
| [0011](0011-request-list-rollup-through-graphql.md) | With a token, one GraphQL query per request-list refresh, on the same host, fetches the rows' checks and reviews | accepted; extended by 0023 |
| [0012](0012-git-defaults.md) | Canopy's git defaults are today's recommended practice, passed explicitly; a pull checks for divergence and conflicts before it runs | superseded by 0024 |
| [0013](0013-hosting-credentials-from-the-cli-first.md) | Hosting credentials come from the signed-in `gh` / `glab` CLI first, then the environment, the saved token and git's credential helper; the CLI token stays in memory | accepted; steps 2 to 4 superseded by 0017 |
| [0014](0014-every-repository-is-trusted-or-read-only.md) | Every repository Canopy opens is trusted (inside a trusted folder) or read-only: its thread refuses every action, a prompt and a banner ask, folders are compared by identity, and trust safety can be turned off | accepted |
| [0015](0015-component-library-in-a-private-submodule.md) | The theme, fonts, motion, illustrations and generic widget kit live in the private repository `NecturaLabs/nectura-ui`, a submodule at `crates/nectura-ui` that CI fetches with a read-only deploy key (`SUBMODULE_DEPLOY_KEY`) | superseded in part by 0019 (now public) |
| [0016](0016-launcher-lists.md) | Launcher lists show the installed programs, then the well-known ones that are not installed (Linux and macOS only), then Custom command…; a saved program that is gone opens the system's and says so | accepted |
| [0017](0017-hosting-access-only-through-the-cli-sign-in.md) | Hosting access only through the `gh` / `glab` sign-in: no saved, pasted, environment or credential-helper token; Settings → Accounts shows each host's CLI state; `tokens.json` is deleted | accepted |
| [0018](0018-per-os-data-folders-and-atomic-settings.md) | Canopy's files live in per-OS config, data, state and cache folders marked `.canopy-data`; settings are `settings.json`, written atomically on a thread of their own, and an unreadable one is kept as `settings.json.bad` with a one-time notification | accepted |
| [0019](0019-open-source-under-mit-or-apache.md) | Canopy and its component library are open source under MIT OR Apache-2.0; the public repository starts from a cleaned history with the same commit count, the Terms cover only NecturaLabs' builds and services, and every workflow runs on GitHub-hosted runners | accepted |
| [0020](0020-dev-branch-and-maintainer-only-merges.md) | Work lands in `dev`, the default branch; `main` takes only `dev` when a build is released; rulesets let only the maintainer merge into either, and only collaborators open issues | accepted |
| [0021](0021-signed-update-manifests.md) | Update manifests are signed with an Ed25519 key only the release environment holds; Canopy trusts only manifests whose signature verifies against a built-in key | accepted |
| [0022](0022-pinned-release-toolchain.md) | Local, CI and release builds share an exact Rust pin updated by Dependabot, and releases record the toolchain for each shipped target | accepted |
| [0023](0023-search-requests-on-the-host.md) | Request search reaches unloaded rows through same-host GitHub GraphQL or GitLab REST | accepted |
| [0024](0024-follow-git-configuration-and-guard-pulls.md) | Follow existing Git choices by default, preview pulls, and make Git config writes opt-in; records the defaults audits | accepted |
| [0025](0025-browse-owned-github-repositories-on-demand.md) | List the signed-in GitHub account’s own repositories only when asked, behind a separate off switch | accepted; extended by 0029 |
| [0026](0026-hand-git-the-commit-plan-as-its-editor.md) | For an interactive rebase only, git's editors are Canopy's own executable, which copies the checked plan and messages | accepted |
| [0027](0027-show-what-the-host-says-about-a-repository.md) | What the host says about the open repository, in the sidebar's About section: asked when the section is open, behind its own switch, kept in memory | accepted |
| [0028](0028-create-repositories-after-a-confirmation.md) | Create GitHub and GitLab repositories under the account, an organization or a group: private by default, after a confirmation, in one request that is never repeated | accepted |
| [0029](0029-browse-every-repository-of-an-account.md) | The Welcome repository list covers GitHub, GitLab and self-hosted GitLab: own, organization or group, and starred lists, each read only when picked | accepted |
| [0030](0030-linux-packages-from-the-release-archives.md) | `.deb`, `.rpm`, AppImage and an AUR recipe are made from the release archives; a marker in the package leaves updating to its manager | accepted |
