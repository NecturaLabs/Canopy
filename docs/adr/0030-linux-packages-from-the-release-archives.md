# ADR 0030: Linux packages hold the program of the release archive

**Status:** accepted (owner decision on issue #95, 2026-10-14; the two points that rested on a
private source confirmed again on 2026-12-28)
**Date:** 2026-12-28

## Context

People install programs on Linux with their distribution's tools. Canopy had a one-line installer
and an updater of its own, and a prototype that compiled a second Canopy for a `.deb` with the
update feed switched off at compile time.

## Decision

- Every release carries a `.deb`, an `.rpm`, an AppImage and an AUR recipe (`canopy-bin`) for
  x86_64 and arm64, beside its archives and in the same `SHA256SUMS` and provenance.
- They are made from the finished archives. A marker file in the package,
  `<prefix>/lib/canopy/package`, tells the running program that something else updates it, so the
  update check and Update are off and Settings says who updates this copy.
- They depend on the system's `git`, so the user's configuration, credential helpers, SSH and
  signing work as in a terminal.
- No package repository is run. The packages are files on the release page.
- No Flatpak yet: `git`, everything it starts and Canopy's askpass program would have to run
  outside the sandbox.

## Alternatives

- **A second build with the feed off.** Ten more minutes per processor and release, and a program
  that was not the tested one.
- **`cargo-deb`, `cargo-generate-rpm`, `appimagetool`.** Each a tool to pin and trust, for a file
  layout of a dozen lines.
- **Our own apt and dnf repositories.** Updates would come by themselves, for a service to run and
  a key to keep.

## Consequences

- Anyone packaging Canopy adds the marker and gets the right behaviour without a build switch.
  `CANOPY_UPDATE_FEED` set to nothing still works for builds from source.
- An AppImage and a hand-installed package do not tell their user about a new build.
- Uploading `canopy-bin` to the AUR needs an account there.
