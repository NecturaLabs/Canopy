#!/usr/bin/env bash
# Exercise an already authenticated/installed Canopy binary. Architecture and archive
# authentication belong to the caller (test-published-linux-arm64.sh), not this GUI fixture.
set -euo pipefail

if [[ ${1:-} != --inside-xvfb ]]; then
  [[ $# == 1 ]] || { echo "Usage: $0 PATH-TO-INSTALLED-CANOPY" >&2; exit 2; }
  binary=$(realpath -- "$1")
  script=$(realpath -- "$0")
  test -x "$binary"
  umask 077
  work=$(mktemp -d)
  work=$(realpath -- "$work")
  trap 'rm -rf -- "$work"' EXIT
  mkdir -p "$work"/{home,config,data,state,cache,runtime,tmp}
  # No inherited Git, display, keyring, account, proxy, or application settings.
  timeout -k 5 150 env -i PATH=/usr/bin:/bin LANG=C.UTF-8 HOME="$work/home" \
    XDG_CONFIG_HOME="$work/config" XDG_DATA_HOME="$work/data" XDG_STATE_HOME="$work/state" \
    XDG_CACHE_HOME="$work/cache" XDG_RUNTIME_DIR="$work/runtime" TMPDIR="$work/tmp" \
    LIBGL_ALWAYS_SOFTWARE=1 MESA_SHADER_CACHE_DISABLE=true \
    xvfb-run -a -e "$work/xvfb.log" -s '-screen 0 1280x800x24 -nolisten tcp' \
    bash "$script" --inside-xvfb "$binary" "$work" ||
    { rc=$?; cat "$work/xvfb.log" >&2; exit "$rc"; }
  exit
fi

die() { echo "Published GUI smoke: $*" >&2; exit 1; }
[[ $# == 3 ]] || die "internal mode requires the binary and private work directory"
readonly binary=$2 work=$3 repo="$3/repo"
[[ -d $work && -O $work && ! -L $work && $(realpath -- "$work") == "$work" &&
  $(stat -c %a -- "$work") == 700 ]] || die "work directory must be owned, canonical and mode 700"
[[ ${HOME:-} == "$work/home" && ${XDG_CONFIG_HOME:-} == "$work/config" &&
  ${XDG_DATA_HOME:-} == "$work/data" && ${XDG_STATE_HOME:-} == "$work/state" &&
  ${XDG_CACHE_HOME:-} == "$work/cache" && ${XDG_RUNTIME_DIR:-} == "$work/runtime" &&
  ${TMPDIR:-} == "$work/tmp" ]] || die "use the private HOME, XDG and temporary directories"
for dir in "$HOME" "$XDG_CONFIG_HOME" "$XDG_DATA_HOME" "$XDG_STATE_HOME"     "$XDG_CACHE_HOME" "$XDG_RUNTIME_DIR" "$TMPDIR"; do
  [[ -d $dir && -O $dir && $(realpath -- "$dir") == "$dir" ]] ||
    die "profile directories must exist inside the private work directory"
done
test -n "${DISPLAY:?private Xvfb display required}"
authority=${XAUTHORITY:?private Xvfb authorization required}
[[ -f $authority && -O $authority && ! -L $authority && -s $authority &&
  $(realpath -- "$authority") == "$work/"* ]] || die "use an owned Xauthority file inside the private work directory"
[[ ! -e $repo && ! -L $repo && ! -e "$XDG_CONFIG_HOME/canopy" && ! -L "$XDG_CONFIG_HOME/canopy" ]] ||
  die "the repository and Canopy profile must be new"
# Require an isolated launch in direct preflight mode, too. Git selectors could
# redirect fixture writes; desktop-bus endpoints would leave the test session.
[[ -z ${!GIT_*} && ! -v DBUS_SESSION_BUS_ADDRESS && ! -v DBUS_SYSTEM_BUS_ADDRESS ]] ||
  die "clear inherited Git settings and D-Bus addresses before the GUI fixture"
for name in "${!CANOPY_@}"; do unset "$name"; done
unset SSH_AUTH_SOCK WAYLAND_DISPLAY WAYLAND_SOCKET
unset GH_TOKEN GITHUB_TOKEN GH_ENTERPRISE_TOKEN GITHUB_ENTERPRISE_TOKEN GITLAB_TOKEN GLAB_TOKEN GL_TOKEN
export XDG_CONFIG_DIRS="$XDG_CONFIG_HOME"
export GIT_CONFIG_NOSYSTEM=1 GIT_CONFIG_GLOBAL=/dev/null GIT_ALLOW_PROTOCOL='' GIT_TERMINAL_PROMPT=0
app=
cleanup() {
  local rc=$?
  if [[ -n $app ]] && kill -0 "$app" 2>/dev/null; then
    kill "$app" 2>/dev/null || true
    for _ in {1..10}; do kill -0 "$app" 2>/dev/null || break; sleep 0.1; done
    kill -KILL "$app" 2>/dev/null || true
    wait "$app" 2>/dev/null || true
  fi
  if ((rc != 0)); then
    echo "Published GUI smoke failed (exit $rc)" >&2
    if [[ -f "$work/app.log" ]]; then tail -n 30 "$work/app.log" >&2; fi
  fi
}
trap cleanup EXIT
trap 'exit 130' INT
trap 'exit 143' TERM

git_fixture() { git -C "$repo" "$@"; }
refs() { git_fixture for-each-ref --format='%(refname) %(objectname)'; }
wait_for() {
  local description=$1
  shift
  for _ in {1..120}; do
    "$@" && return
    kill -0 "$app" 2>/dev/null || die "app exited while waiting for $description"
    sleep 0.2
  done
  die "timed out waiting for $description"
}

mkdir "$work/empty-template"
git init --quiet --initial-branch=main --object-format=sha1 --template="$work/empty-template" "$repo"
git_fixture config --local user.name 'Canopy GUI Fixture'
git_fixture config --local user.email 'gui-fixture@canopy.invalid'
git_fixture config --local core.autocrlf false
git_fixture config --local commit.gpgSign false
printf 'base published GUI fixture\n' > "$repo/tracked.txt"
git_fixture add -- tracked.txt
git_fixture commit --quiet -m 'Fixture base'
base=$(git_fixture rev-parse HEAD)
test "$(refs)" = "refs/heads/main $base"
test -z "$(git_fixture remote)"
test -z "$(git_fixture status --porcelain)"
before_index=$(git_fixture ls-files --stage)

# Produce expected index/tree entries from known fixture bytes, not Canopy's output.
# No Git command after the base commit stages a file or writes a ref.
printf 'edited in the signed build fixture\n' > "$work/want-tracked"
printf 'new file in the signed build fixture\n' > "$work/want-new"
cat "$work/want-tracked" > "$repo/tracked.txt"
cat "$work/want-new" > "$repo/new.txt"
tracked_blob=$(git_fixture hash-object --no-filters "$work/want-tracked")
new_blob=$(git_fixture hash-object --no-filters "$work/want-new")
printf '100644 %s 0\tnew.txt\n100644 %s 0\ttracked.txt\n' "$new_blob" "$tracked_blob" > "$work/want-index"
printf '100644 blob %s\tnew.txt\n100644 blob %s\ttracked.txt\n' "$new_blob" "$tracked_blob" > "$work/want-tree"
test "$(git_fixture ls-files --stage)" = "$before_index"
test -z "$(git_fixture diff --cached --name-only)"
subject="Published GUI smoke ${work##*.}"

mkdir -p "$XDG_CONFIG_HOME/canopy"
python3 - "$XDG_CONFIG_HOME/canopy/settings.json" "$repo" <<'PY'
import json
from pathlib import Path
import sys

# Build 1996's first-run settings for this throwaway profile only.
Path(sys.argv[1]).write_text(json.dumps({"schema": 1, "settings": {
    "accepted_terms": "2026-11-18", "accepted_privacy": "2026-11-18",
    "crash_reports": False, "crash_reports_version": 1,
    "seen_intro": True, "identity_asked": True, "trust_safety": True,
    "trusted_folders": [sys.argv[2]], "check_updates": False,
    "hosting_api": False, "auto_fetch_minutes": 0, "download_avatars": False,
}}), encoding="utf-8")
PY

"$binary" --view changes --size 1280x800 "$repo" > "$work/app.log" 2>&1 &
app=$!
window=
find_window() {
  window=$(timeout 3 xdotool search --onlyvisible --limit 1 --all --pid "$app" --name Canopy 2>/dev/null) &&
    [[ $window =~ ^[0-9]+$ ]]
}
wait_for "the installed executable's Changes window" find_window
# Xvfb deliberately has no window manager. Use real keyboard events on the focused window.
timeout 5 xdotool windowfocus "$window"
test "$(timeout 5 xdotool getwindowfocus)" = "$window"
key() { timeout 5 xdotool key --clearmodifiers "$@"; }

index_matches() { git_fixture ls-files --stage | cmp -s "$work/want-index" -; }
# A mapped window may precede the repository snapshot. Staging the same fixture again
# is harmless; stop sending input as soon as its exact index is observed.
for _ in {1..40}; do
  index_matches && break
  kill -0 "$app" 2>/dev/null || die "app exited before staging"
  key ctrl+shift+s
  sleep 0.5
done
index_matches || die "Ctrl+Shift+S did not stage the exact expected files"
git_fixture cat-file blob :tracked.txt | cmp "$work/want-tracked" -
git_fixture cat-file blob :new.txt | cmp "$work/want-new" -
test "$(git_fixture rev-parse HEAD)" = "$base"
test "$(refs)" = "refs/heads/main $base"
echo "Changes: Ctrl+Shift+S staged both exact blobs and kept the base ref unchanged."

key c
sleep 0.3
timeout 10 xdotool type --clearmodifiers --delay 25 "$subject"
test "$(git_fixture rev-parse HEAD)" = "$base"
test "$(refs)" = "refs/heads/main $base"
key ctrl+Return
committed() { [[ $(git_fixture rev-parse HEAD) != "$base" ]]; }
wait_for "a new commit after focusing the composer with C, typing the subject and pressing Ctrl+Enter" committed
head=$(git_fixture rev-parse HEAD)
test "$(git_fixture rev-list --parents -n 1 "$head")" = "$head $base"
test "$(git_fixture log -1 --format=%s "$head")" = "$subject"
git_fixture ls-tree -r "$head" | cmp "$work/want-tree" -
git_fixture cat-file blob "$head:tracked.txt" | cmp "$work/want-tracked" -
git_fixture cat-file blob "$head:new.txt" | cmp "$work/want-new" -
index_matches
test -z "$(git_fixture status --porcelain=v1 --untracked-files=all)"
test "$(git_fixture symbolic-ref HEAD)" = refs/heads/main
test "$(refs)" = "refs/heads/main $head"
test -z "$(git_fixture remote)"
echo "Ctrl+Enter: exactly one commit with the typed subject, expected parent/tree, and clean index."

key ctrl+q
for _ in {1..50}; do
  kill -0 "$app" 2>/dev/null || break
  sleep 0.2
done
! kill -0 "$app" 2>/dev/null || die "Ctrl+Q did not close Canopy"
wait "$app"
app=
test "$(refs)" = "refs/heads/main $head"
test -z "$(git_fixture status --porcelain=v1 --untracked-files=all)"
echo "Quit: the installed GUI exited normally without changing the result."
