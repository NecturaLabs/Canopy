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
