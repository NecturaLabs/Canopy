# Native checks

Recipes for checking one flow at a time in the running app, for what tests and still screenshots
cannot show. Start each from a [private Canopy session](../playbook.md#running-the-app-live-private-xvfb)
on disposable repositories. A result describes the commit and platform it names, not later builds;
when you run a recipe again, replace its result instead of adding another.

## Legacy partial-clone confirmation

Use a disposable copy of a real blobless clone. Put its promisor remote in
`extensions.partialClone` instead of `remote.<name>.promisor` to simulate the older layout.
Leave the copy outside every trusted folder, and point its origin at an unavailable local
location so the check does not need the network.

Open the copy in the Linux app. Check that the conversion prompt names the two settings and
leaves the Git configuration unchanged until you answer. Cancel, compare the file byte for
byte, then reopen the clone. Confirm **Convert and open**. Compare the configuration again:
the old key should be gone, the remote should be marked as a promisor, and the other settings
should be unchanged. Decline the separate trust prompt and check that History opens read-only.

On `dev` (`0f4c62da`, Git 2.56.1), this passed on a copy of the GitHub ripgrep fixture from
[#117](https://github.com/NecturaLabs/Canopy/issues/117). Cancel left the config byte for byte
unchanged. Approval changed only those two settings. History opened without trusting the
folder, and the app log had no fetch. This checks conversion from the older settings layout,
not an old Git executable.

## Author pictures: budgets, cache and slow lookups

Use the private Xvfb setup on an isolated Linux profile. Block non-loopback traffic,
disable update checks and automatic fetching, and enable Hosting and author pictures for the
fixture. Use a GitHub-shaped remote only to select the provider; all API traffic goes to a
loopback mock via `CANOPY_HOSTING_API_BASE`. Do not use a real account or token.

1. Create 45 empty commits with distinct synthetic author addresses. Adjust the commit lookup
   route in a local copy of `tools/mock-hosting.py` to return the fixture author matching each
   requested commit and the bundled PNG. Hold the first author lookup until you open Requests,
   select another pull request and see its details. Log both requests and when you release the
   lookup. Age two probe files in the profile's avatar cache by 31 days and one day respectively
   before starting. The older one should be gone after the first picture load; the newer stays.
2. Scroll through History in small steps so adjacent viewports overlap. With no `gh` on the
   fixture PATH, count the profile lookups separately from PNG downloads. Select an uncached
   commit after the limit and open its author card to see **Picture lookups paused** and the
   countdown. When the countdown reaches zero, return to those uncached rows and check that
   requests resume.
3. Repeat with 520 distinct authors and a fake `gh` that answers only `auth status` and
   `auth token` for the fixture host. Count the provider lookups and check that image requests
   carry no authorization header. Return to the top of History and check that the first author's
   picture reappears without another profile lookup or image download. Record resident memory
   before and after the sweep and after revisiting; those samples do not measure the texture count.

On Linux x86-64, `dev` at `8df64c7` rendered the selected pull request while the first author lookup
was still held. The request details arrived 1.12 seconds after the hold began; the lookup was
released at 2.04 seconds. The 31-day probe was removed and the one-day probe stayed. The anonymous
run stopped at 30 lookups and showed the pause card. Advancing only the fixture app's wall clock by
one hour let it load the remaining 15 authors; neither the system clock nor monotonic time was
changed. The fake signed-in run stopped at 500 profile lookups; all 500 PNG requests carried no
authorization header. Returning to the top restored the first author's picture without another
profile lookup or image download. Resident memory was 126 MiB before the sweep, 133 MiB after it
and 134 MiB after revisiting (rounded). The 256-texture limit is covered by the existing cache unit
test; live macOS and Windows were not checked.

## Saving a two-region merge conflict

In a disposable repository, make a base file with a first line, 12 distinct numbered
middle lines, and a last line. On each of two branches, edit the first and last lines
differently. Set `merge.conflictStyle=zdiff3`, merge the second branch into the first, and
open Changes in Canopy. **Show ancestor** should show the base text with the correct
current and incoming branch text.

1. Save `git ls-files -u -- <file>` before resolving anything. Choose **Accept current** in
   the first region, then **Save progress**. Compare the complete file against the expected
   partial result: the first choice is written and the second conflict block remains intact.
   Run `git ls-files -u -- <file>` again; all three entries should match the saved output.
2. Choose **Accept incoming** in the remaining region, then **Save resolved file**.
   Compare the file and `git show :<file>` against the expected result. `git ls-files -u`
   should be empty. Conclude the merge and confirm it has two parents and leaves a clean tree.

On December 17, 2026, this passed in the Linux app on `main` (`c02ce269`, Midnight and Daylight)
and `dev` (`8df64c7`, Midnight). Separate fixtures on the same `main` build also checked:

- A full marker block in the result was refused without changing the file or staging it.
  After a marker-free external edit, **Mark resolved** staged exactly what was on disk.
- Both whole-file choices for each delete/modify direction and for a binary conflict
  left the expected bytes or deletion in the working tree and index. An added-on-both-sides
  text conflict resolved with the current region choice.
- **Continue** finished a rebase and a cherry-pick on their expected branches after staging
  the incoming choice. The resulting commits contained the expected bytes.

## History click frames

Use a disposable repository checked out on `main`, with three commits that each change one
line of the same file, and a `beta` branch at the first commit. Open History on a private display. In Midnight and
Daylight at 1440×900 with Full motion, move the pointer onto the second commit, capture the
hover state, hold the primary button down, then release and capture through the settled state.
Use separate `mousedown 1` and `mouseup 1` events so the held state is visible. Repeat on
`beta`. Check the row fill, the commit shown in Details, and the top edge of the Details pane
across the click. A single branch click should show its commit without checking out the branch.

On Linux/X11 with software rendering (December 17, 2026, `dev` at `8df64c7`), both rows showed
distinct hover, pressed and selected fills in both themes. The commit click showed the second
commit; the branch click showed the first, with `main` still checked out. The Details pane's
top edge stayed at the same pixel across all sampled frames. This pass covers the two named
themes only. It did not test a deliberately slow details load.

## Component gallery at wide and compact widths

Use `--overlay gallery --gallery-page N` with the screenshot tool. The argument starts at 0; the
footer starts at 1. Pass `99` to reach the last page without assuming the page count. Read adjacent
pages before calling a cut at a vertical page boundary a defect. Compare `On content` with
`On chrome`, including their labels, focus rings and outside borders.

On Linux/X11 with software rendering (December 17, 2026, `dev` at `8df64c7`), the Daylight,
Standard, Comfortable gallery at 1440×900 had 20 pages. We inspected pages 5–8 and 17–20 with
high contrast off. A debug build showed duplicate widget-ID warnings on the small Select and
several Document tabs examples ([#420](https://github.com/NecturaLabs/Canopy/issues/420)).
Use a debug build for that check: egui enables duplicate-ID warnings by default only in debug builds.

At 900×560 in Deeper, Dense and High contrast, the Fields caption ran across its panel border
and the last page hid the chrome panel's Deeper style example in Midnight and Daylight
([#419](https://github.com/NecturaLabs/Canopy/issues/419)). In the running Daylight app, resizing
to 1440×900 revealed the example; resizing back hid it again. These checks cover the gallery at
scale 1, with translucency off and Reduced motion. They do not cover the full gallery matrix or
the controls in regular app windows.

## Line staging against Git

Use two disposable copies at the same commit. From one repository's root, apply an independent
patch for only the line you plan to stage: `git apply --cached --unidiff-zero selected.patch`. Open the other
copy in Canopy, select the same line in Changes, and choose **Stage 1 line**. Read the index
with `git show :path` in each copy and compare the bytes. For a new file, the patch should create a file with just the
selected line; for a deleted file, remove one line from the index rather than deleting the
index entry. Include a CRLF file marked `-text` in `.gitattributes` and a file whose last line
has no newline. Compare a changed file in Unified and Side by side on fresh copies.

On December 17, 2026, the Linux app on `dev` at `8df64c7` matched Git's index bytes for
each case. The same selected deletion in Unified (Midnight) and Side by side (Daylight)
produced identical index bytes, and the file appeared in both lists. With **Ignore all** set,
clicking a changed line did not select it and the hunk offered no actions; **Stage file**
remained available for staging the whole file.

In Side by side, **Unstage 1 line** restored the index, and **Discard 1 line…** asked before
changing the working file. Confirming removed only the selected addition; a separate Cancel
left the index and working file unchanged. This run did not cover native macOS or Windows.

## Contrast in Appearance

In a private Linux session, open **Settings → Appearance**. Select Midnight, Daylight and
Observatory, and inspect each with **High contrast** on and off. With contrast on, the selected
card and controls should still be distinct, and **Translucent surfaces** should be unavailable.
At a small window size, Tab into the theme grid, use arrows to reach a lower card, and press
Space to select it. Focus and the active card must stay visible when the grid scrolls.

On December 17, 2026, on `dev` at `8df64c7`, the six built-in variants passed in Appearance at
1440×900. The 960×600 run at 160% zoom used High contrast: Right and Down reached Custom in
the two-column grid, and Space selected it and brought the full card into view. In a separate
1440×900 run, a violet accent on Custom's Midnight base and a warm accent on its Daylight base
were visible in History and Changes with contrast off and on. The contrast switch also
responded to Space after keyboard focus reached it. This pass covered those three views only.
It did not measure contrast ratios.

## Request-list recovery

In a disposable development profile, use a GitHub-shaped fixture remote so Canopy selects GitHub.
Point the app's API traffic at the loopback mock with `CANOPY_HOSTING_API_BASE`, as shown in
[the tools guide](../../tools/README.md). Use a stand-in for the GitHub CLI that returns a dummy
sign-in and token, never a real credential. Keep the mock REST routes available
and have only its GraphQL endpoint return HTTP 503. Open Requests: a row that has not been
opened should say **Checks and reviews not loaded** on hover. The selected request can still
show its own checks and reviews from Details.

Restore the GraphQL response and click **Refresh** without switching repositories or
restarting Canopy. Check that unopened rows now show the returned check and review states,
not the earlier unknown state. Count the mock requests: one rollup call on initial load and
one on refresh, not one per row.

On Linux, this passed on `dev` (`8df64c79`) in Midnight and Daylight. Fixture #41 showed
passing checks and review required; #37 showed failing checks and changes requested.
This verifies recovery with a loopback fixture, not a signed-in GitHub or GitLab account.

## Apply recommended Git settings with signing on

In a disposable profile (not your own Git config), enable commit signing, pick SSH
as the signing format, and set a fixture signing key. Set global `pull.rebase=true`,
`pull.ff=false`, and `push.default=upstream`, with `push.default=current` in the
fixture repository. Open **Settings → Git**. Check that **Use recommended** is
hidden until **Edit my git config** is on. Open the confirmation, cancel, and
compare the Git config files before opening it again and applying the changes.

On Linux in Midnight and Daylight at `8df64c7` (Git 2.56.1), Cancel left the
global config byte for byte unchanged. Applying set `pull.ff=only` and
`pull.rebase=false` globally, with `push.default=simple` there and the
repository's effective `push.default` still `current`. The repository config
did not change. Signing, its format and key, line endings and hooks stayed as
set; Canopy's auto-fetch interval and stale-branch threshold also stayed set.
This checked configuration, not creating or verifying a signed commit.
See [#158](https://github.com/NecturaLabs/Canopy/issues/158).

## Submodule recursion over HTTPS

Checked in the Linux app built from `main` at `c02ce26` (build 1996, Git
2.56.1), with the switch off in Daylight and on in Midnight. The disposable
parent was the public
[Canopy repository](https://github.com/NecturaLabs/Canopy), cloned over
HTTPS. Its `dev` head was `8df64c7` and it recorded `ffba268` for
`crates/nectura-ui`. No account or credential was used.

| App action | Update submodules off | Update submodules on |
| --- | --- | --- |
| Clone | The parent opened; the child was not initialized. | The parent opened with the child at its recorded commit, `ffba268`. |
| Checkout `dev` | The parent moved from `26ca43a` to `8df64c7`; the initialized child stayed at `3d71b00`. | The parent made the same move and the child updated to `ffba268`. |
| Fast-forward pull | The parent moved to `8df64c7`; the child stayed at `3d71b00`. | The parent moved to `8df64c7` and the child to `ffba268`. |
| Pull with Merge or Rebase | Each strategy integrated `8df64c7` and preserved the local change; the child stayed at `3d71b00`. | Each strategy integrated the same remote and local changes and moved the child to `ffba268`. |

For checkout and Pull, use fresh copies of the recursive clone. Start each parent at
`26ca43a` on a scratch branch tracking `origin/dev`, with the child at
the earlier parent's recorded commit. Turn off **Follow my git config** so
the app's **Update submodules** switch decides. To check checkout, double-click
`dev` in the sidebar. For a divergent pull, make one unrelated local change
and commit it, then select Merge or Rebase as the pull strategy. After each
action check the parent HEAD, then compare the child HEAD with the parent's
recorded gitlink. With **Follow my git config** on, checkout and all three
pull strategies followed `submodule.recurse` in both directions when the app
switch was set to the opposite value.

All three pull strategies fetched from the public HTTPS origin. The newer
child objects were already in the copies, so the checkout and pull checks
do not establish a fresh child download. They also do not cover nested
submodules, authenticated HTTPS, SSH, or other desktop platforms.
See [#60](https://github.com/NecturaLabs/Canopy/issues/60).

## External links through the Linux browser

Use an isolated Linux X11 session, a disposable repository with a GitHub
origin, and a separate home and XDG profile. Register a real browser for
`x-scheme-handler/https` in that profile. Do not replace `xdg-open` with a
script that only records its arguments.

With Canopy `main` at `c02ce26` (build 1996) and NetSurf 3.11 registered
in the test profile, these actions opened visible GitHub pages:

| Canopy action | Address verified in the browser |
| --- | --- |
| Command palette → **Open repository on GitHub** (Midnight) | `https://github.com/NecturaLabs/Canopy` |
| Sidebar → **dev** branch context menu → **Open on GitHub** (Daylight) | `https://github.com/NecturaLabs/Canopy/tree/dev` |
| History → commit context menu → **Open commit on GitHub** (Daylight) | `https://github.com/NecturaLabs/Canopy/commit/8df64c79550bced13e5f8c6d70cf07c02debc501` |

The browser had no signed-in account. This verifies the Linux X11 default
handler and those destinations, not another browser, desktop or operating
system. It does not verify the other environment checks in
[#118](https://github.com/NecturaLabs/Canopy/issues/118).

## Credential prompts

Use only disposable repositories, keys and passwords.

- For HTTPS, serve a bare Git repository on loopback through `git http-backend`. Use a
  fixture certificate for the loopback address and configure its CA only in the fixture
  repository. Require fixture credentials and put Git's credential store in the scratch
  folder. Fetch with a wrong password, cancel at a fresh prompt, retry with the correct
  password, then fetch again to check that Git reuses its helper without prompting.
- For the OpenSSH key reader, use a disposable encrypted key and a local Git fixture that
  runs `ssh-keygen -y` in place of Fetch. Keep the app's askpass environment so the real key
  reader requests the passphrase. Test wrong, cancelled and correct replies. Repeat with
  an external `SSH_ASKPASS` program that supplies only the fixture passphrase and records
  that it was called. This tests the helper, not a connection to an SSH server.

On December 17, 2026, on Linux `dev` at `8df64c7` (Git 2.56.1, OpenSSH 10.0p2),
the HTTPS password was masked, refusal and cancellation produced separate messages,
and the helper handled the second authenticated Fetch without a dialog. Both Normal
and Detailed logs and the saved session and settings files were checked for the fixture
passwords; neither password appeared. The remote URL held no credential.

The OpenSSH key reader opened Canopy's **Unlock SSH key** dialog, failed on an incorrect
or cancelled reply, and succeeded after a retry with the right passphrase. With an
external helper set, it used that helper and showed no Canopy dialog. The fixture
passphrase did not appear in the Detailed logs or settings. Host-key acceptance and
the SSH confirmation and notice prompts were not verified by this run.

## Local git-flow setup, update and finish

Use the private Xvfb setup with a disposable repository that has one commit on `main`. In
the command palette, choose **Flow: Set up git-flow…** with the default branches. Check that
`develop` starts at the same commit as `main`. Choose **Flow: Start…**, keep **Feature** and
`develop` as the base, and name the feature `qa/ready`. History's sidebar shows it under
`feature → qa`. Add a commit, then use **Flow: Finish…** with branch deletion on and squash
and rebase off. Verify that `develop` is now checked out at the exact feature tip, the feature
ref is gone, `main` has not moved, and the worktree is clean.

To check **Update from develop…**, start from a clean feature pointing to the parent of the
local `develop` tip. Confirm **Fast-forward** and verify that the feature stays checked out at
that tip and includes the incoming file. The dialog only suggests fetching when the comparison
uses a remote-tracking ref. To check that case, fetch a local bare repository with a newer
`main`, then set the fixture checkout's default branch for `origin` with
`git remote set-head origin main`. Open **Update from origin/main…** from an ordinary branch
behind it. Do not use a git-flow branch for this case: its base is local.

To check the optional finish push without a provider, add one more feature commit and use a new local bare repository as the fixture's only remote. Turn on
**Push afterwards**, leave remote branch deletion off, and verify that only `develop` was
created in the bare repository at the feature tip.

On Linux x86-64 with Git 2.47.3, build `8df64c7` passed Setup, Start and Finish in Midnight,
and the local update and optional push to a bare repository in Daylight. A filesystem-only
push does not verify an authenticated provider. Release and hotfix, macOS and Windows
were not checked in this pass.

## Publishing to a local fixture

Use the private display, home and Git configuration. Set `S=$(mktemp -d)`. Create a
source repository with `git init -b main "$S/source"` and an empty destination with
`git init --bare "$S/destination"`. Open the source in Canopy and trust only the fixture.

1. In Changes, open the sidebar's Remotes section. Look for the local-only labels in the
   toolbar, status bar, sidebar and clean Changes summary.
2. From the sidebar choose **Publish…**, select **URL** and enter the absolute path to the bare
   destination. Before the first commit, the form says to create one. Clicking **Add and push**
   or pressing Enter must leave the source with no remotes and the destination with no refs.
3. Make a first commit with fixture identity: `git -C "$S/source" -c user.name="Canopy Fixture"
   -c user.email=fixture@example.invalid commit --allow-empty -m "First commit"`. Open **Publish**
   from the toolbar, select **URL**, enter the same path, and choose **Add and push**.
   Check that `git -C "$S/source" remote get-url origin` returns the
   destination and that the source's `HEAD`, its upstream and the destination's `refs/heads/main`
   resolve to the same commit. The local-only labels should give way to the branch's sync status.

Checked on Linux (private Xvfb, 1440×900), build 2210 at `8df64c7`:
the first attempt left both repositories unchanged; after the first commit, Canopy pushed
`main` and showed “Up to date with origin/main.” This does not verify publishing to GitHub or
GitLab, or links that open a page on either provider.
