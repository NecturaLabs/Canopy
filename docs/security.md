# Security and trust in Canopy

You can open an unfamiliar repository read-only without giving it permission to run a
repository-controlled program through Git. Trust a folder only if you trust the repositories,
configuration and programs that live there. No folder is trusted by default, and the
safety check is on. Use bounded trusted folders, not a broad directory that receives unreviewed
clones or downloads.

Canopy is not a sandbox for Git, the programs it runs, or the files you open in other apps.
A trusted repository can use its Git hooks, filters, signing programs and credential helpers with
your account's permissions. Your chosen Git remotes and hosting services can see the traffic you
send them. Canopy cannot protect against an attacker who controls your account, operating system,
trusted executables, or the release signing key. It also cannot guarantee the confidentiality or
integrity of data after you send it to another service.

The [Privacy Policy](legal/privacy-policy.md) lists what leaves the machine and how to turn each
optional feature off. The [security policy](../SECURITY.md) tells you how to verify a download and
report a vulnerability privately.

## Threat model and controls

Canopy treats repositories and their metadata, remote responses, update-feed content and imported
preferences as untrusted inputs. A hostile input could try to run a program or change files, make
Canopy contact an unintended server, expose credentials or personal data, or install a modified
build. Each boundary below names the control that keeps the input from granting itself that
power, and where the control is enforced.

### Repository and trusted folder

- The working folder, shared Git directory and worktree's private Git directory must all be
  covered by trusted folders. Canopy compares resolved ancestors by filesystem identity and
  refuses a filesystem root as a trusted folder. This keeps a linked worktree from inheriting
  trust from its working folder alone. See
  [trust settings](../crates/canopy-app/src/trust.rs) and
  [folder identity checks](../crates/canopy-core/src/partial.rs).
- The [repository worker](../crates/canopy-app/src/worker.rs) checks trust before a Git
  operation; it does not rely on disabled buttons. Untrusted repositories can still be browsed.
  Git-backed reads use the restrictions they need, including suppressing repository-program
  execution where applicable; the [CLI wrapper](../crates/canopy-core/src/cli.rs) disables Git's
  filesystem monitor. Downloads for missing objects, signature verification and other reads that
  would invoke repository-controlled programs stay behind trust. See
  [ADR 0014](adr/0014-every-repository-is-trusted-or-read-only.md) and
  [ADR 0009](adr/0009-partial-clone-downloads-only-in-trusted-folders.md).
- Turning trust safety off in Settings removes this protection. Revoking trust affects future
  work; it does not cancel work already running. Trust is not a blanket filesystem lock:
  deliberate actions outside this boundary, such as editing Git configuration when that setting
  is enabled or opening a file in your editor, retain their own controls.

### Git and SSH prompts

Git cannot fall back to a terminal prompt. Canopy's [askpass helper](../crates/canopy-app/src/askpass.rs)
uses an authenticated loopback connection to the app. It hides sensitive answers and passes them
back to the requesting Git or SSH process without logging them. An expired or disconnected prompt
does not remain pending. This separates the answer from logs and other local clients; it does not
authenticate the meaning of a prompt from a process you have already allowed Git to start.
User-configured askpass overrides and Git credential helpers remain part of your Git environment.
Check unexpected prompts and SSH host-key requests before answering. See
[ADR 0005](adr/0005-credential-prompts-through-canopys-askpass.md) and the
[CLI environment](../crates/canopy-core/src/cli.rs).

### Hosting credentials and remote data

Canopy reads the account and token for the selected GitHub or GitLab host from the local
GitHub or GitLab CLI. It does not take a token from the environment, Git's credential helper,
or a settings file. The token stays in Canopy's memory; the original credential remains under
the CLI's control. In normal use, Canopy sends it in an authorization header to the service's
HTTPS API. It does not put the token in a URL or send it with an image request. An ordinary
API redirect on the same host can retain the header; a redirect to another host does not.
Git's own credentials are separate. See [credential lookup](../crates/canopy-hosting/src/cli_token.rs),
[API transport](../crates/canopy-hosting/src/http.rs) and
[ADR 0017](adr/0017-hosting-access-only-through-the-cli-sign-in.md).

Profile image downloads use a narrow host allowlist, no credential header and no redirects.
Opening a web link requires a web URL; opening a local file passes its path as a separate
argument to the chosen program. These checks limit where remote data can send Canopy and stop
file names from becoming commands. See [image loading](../crates/canopy-hosting/src/avatars/mod.rs)
and [external app launching](../crates/canopy-app/src/platform.rs).

### Update feed and installers

The in-app update verifies the manifest with a built-in public key before accepting it. The
signature is bound to the channel and build, and Canopy does not offer a build older than the
installed one. Choosing Update authorizes a download, not arbitrary code from the feed: the
archive must match its signed SHA-256. When the updater needs to run a downloaded installer, it
checks the script against the signed manifest and passes the signed archive checksum to it.
See [manifest verification](../crates/canopy-hosting/src/updates.rs),
[update selection](../crates/canopy-app/src/updater.rs) and
[installation](../crates/canopy-app/src/selfupdate/mod.rs).

First-time one-line installs do not inherit the running app's signing check. The bootstrap scripts
come from GitHub over HTTPS and check the archive checksum; that is not independent verification
of the script itself. Use the verification instructions in the [security policy](../SECURITY.md)
before running an installer or archive you want to verify independently. The update check cannot
prevent a feed outage or a signing-key compromise. See
[ADR 0006](adr/0006-canopy-updates-itself-in-place.md) and
[ADR 0021](adr/0021-signed-update-manifests.md).

### Crash reports and local diagnostics

Sending crash reports is opt-in. Before sending, the
[report scrubber](../crates/canopy-app/src/crash_reports.rs) removes user and request fields,
breadcrumbs and other identifying metadata, and redacts recognized secrets, email addresses and
personal paths from included text. Reports do not attach local logs. The scrubber cannot
guarantee that arbitrary error text contains no sensitive detail. Local logs and crash files may
name paths, branches or remotes; read them before sharing. See the
[Privacy Policy](legal/privacy-policy.md) for the exact data and retention.

### Settings import

A [settings import](../crates/canopy-app/src/settings_file.rs) merges preferences into existing
settings. It cannot grant trust or consent, pick executables or GitLab hosts, re-enable an optional
HTTP feature, or make automatic fetching more frequent. It skips Git settings that would
grant write access to Git configuration or relax protected choices. A shared theme or shortcut
file therefore does not carry authority from the machine that exported it.

## Design principles and evidence

These controls apply the principles from Saltzer and Schroeder's
[The Protection of Information in Computer Systems](https://web.mit.edu/Saltzer/www/publications/protection/):

| Principle | How Canopy applies it |
|---|---|
| Fail-safe defaults | Open outside trusted folders read-only; leave crash sending off without consent; reject an invalid update signature. |
| Complete mediation | Check repository authority in the worker where work runs, and check the artifact at install time before using it. |
| Least privilege | Keep hosting tokens at their own API; allow settings files to change preferences without granting trust, consent or program execution. |
| Separation of privilege | An update requires the user's choice, a valid publisher signature and matching download checksums; a settings file cannot grant the local authority it lacks. |
| Economy of mechanism | Use one Git launch wrapper and check folder trust at the repository worker, not in each view. |
| Least common mechanism | Keep Git/SSH credential prompts separate from hosting API authentication, and send no hosting credentials with image requests. |
| Open design | The source, public verification key and verification procedure are visible; protection depends on the private signing key, not on a hidden design. |
| Psychological acceptability | Use a read-only banner and explicit Trust control, put consent and its off switch together, and hide sensitive prompt answers by default. |

These controls are designed to stop untrusted input from granting itself permission across the
boundaries above. Regression tests exercise those controls. In particular, the
[worktree trust tests](../crates/canopy-core/tests/worktree_trust.rs) check folder identity and
linked worktrees; the [worker tests](../crates/canopy-app/src/worker.rs) check refusal before Git
runs; the [updater tests](../crates/canopy-hosting/src/updates.rs) and
[installer tests](../crates/canopy-app/src/selfupdate/tests.rs) cover signatures and installation
checks. The askpass, hosting transport, settings importer and crash scrubber also have tests
beside their implementations. These tests cover known boundary behavior, not every input or
third-party executable.
