#!/usr/bin/env bash
# Usage: tools/test-published-linux-arm64.sh
# Installs, starts and reinstalls one published build in a disposable home on Linux ARM64.
# This is a same-build reinstall, not an upgrade. The build and hashes are pinned to an
# authenticated build 1996 manifest in the immutable app-updates revision below.
set -euo pipefail

test "$(uname -s)" = Linux
test "$(uname -m)" = aarch64
readonly build=1996
readonly installer_sha=c8258884ba13ba521199418de5b41aa2cf63a10210faf6a2e5fb2a020410e300
readonly archive_sha=2f37cee94520bb97d4fb0ebf6f25bc34918a7084152f531371e5717c25eef971
readonly installer_url=https://raw.githubusercontent.com/NecturaLabs/app-updates/575d1e98a3dd79d50a40c2809388cabf0e18941b/canopy/install.sh

work=$(mktemp -d)
trap 'rm -rf -- "$work"' EXIT
umask 077
readonly root="$work/installation"
install_published() (
  export HOME="$work/home"
  export XDG_CACHE_HOME="$work/cache" XDG_CONFIG_HOME="$work/config" XDG_DATA_HOME="$work/data"
  export XDG_STATE_HOME="$work/state" XDG_RUNTIME_DIR="$work/runtime"
  export CANOPY_INSTALL_DIR="$root"
  unset CANOPY_INSTALL_BASE_URL
  mkdir -p "$HOME" "$XDG_RUNTIME_DIR" "$XDG_STATE_HOME"
  timeout -k 10 240 sh "$work/install.sh" --version "$build" --sha256 "$archive_sha" --no-path
)
curl --fail --show-error --silent --location --proto '=https' --proto-redir '=https' \
  --max-time 60 --output "$work/install.sh" "$installer_url"
printf '%s  %s\n' "$installer_sha" "$work/install.sh" | sha256sum --check
install_published
test "$(cat "$root/VERSION")" = "$build"
binary="$root/bin/canopy"
test -x "$binary"
# Verify native application startup and repeated Wayland compositor ping handling.
python3 tools/stall-check.py --require "$binary"
# Use the same verified executable for the keyboard workflows.
tools/test-published-linux-gui.sh "$binary"
tools/test-published-linux-gui.sh "$binary" fetch-pull
tools/test-published-linux-gui.sh "$binary" push
tools/test-published-linux-gui.sh "$binary" history-branch
printf 'Keep this across the verified reinstall.\n' > "$work/state/reinstall-sentinel"
before=$(sha256sum "$binary")
install_published | tee "$work/reinstall.log"
grep -F "Reinstalled Canopy build $build" "$work/reinstall.log"
test "$(cat "$root/VERSION")" = "$build"
test "$(sha256sum "$binary")" = "$before"
test "$(cat "$work/state/reinstall-sentinel")" = "Keep this across the verified reinstall."
printf 'Published ARM64 build %s installed, launched and reinstalled at the same version.\n' "$build"
