#!/usr/bin/env bash
# Exercise an already authenticated/installed Canopy binary. Architecture and archive
# authentication belong to the caller (test-published-linux-arm64.sh), not this GUI fixture.
set -euo pipefail

if [[ ${1:-} != --inside-xvfb ]]; then
  [[ $# == 1 || $# == 2 ]] ||
    { echo "Usage: $0 PATH-TO-INSTALLED-CANOPY [stage-commit|fetch-pull|push|history-branch]" >&2; exit 2; }
  mode=${2:-stage-commit}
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
    bash "$script" --inside-xvfb "$binary" "$work" "$mode" ||
    { rc=$?; cat "$work/xvfb.log" >&2; exit "$rc"; }
  exit
fi

die() { echo "Published GUI smoke: $*" >&2; exit 1; }
[[ $# == 3 || $# == 4 ]] || die "internal mode requires the binary and private work directory"
readonly mode=${4:-stage-commit}
case "$mode" in stage-commit|fetch-pull|push|history-branch) ;; *) die "unknown fixture mode: $mode" ;; esac
readonly binary=$2 work=$3 repo="$3/repo"
[[ -d $work && -O $work && ! -L $work && $(realpath -- "$work") == "$work" &&
  $(stat -c %a -- "$work") == 700 ]] || die "work directory must be owned, canonical and mode 700"
[[ ${HOME:-} == "$work/home" && ${XDG_CONFIG_HOME:-} == "$work/config" &&
  ${XDG_DATA_HOME:-} == "$work/data" && ${XDG_STATE_HOME:-} == "$work/state" &&
  ${XDG_CACHE_HOME:-} == "$work/cache" && ${XDG_RUNTIME_DIR:-} == "$work/runtime" &&
  ${TMPDIR:-} == "$work/tmp" ]] || die "use the private HOME, XDG and temporary directories"
for dir in "$HOME" "$XDG_CONFIG_HOME" "$XDG_DATA_HOME" "$XDG_STATE_HOME" \
  "$XDG_CACHE_HOME" "$XDG_RUNTIME_DIR" "$TMPDIR"; do
  [[ -d $dir && -O $dir && $(realpath -- "$dir") == "$dir" ]] ||
    die "profile directories must exist inside the private work directory"
done
test -n "${DISPLAY:?private Xvfb display required}"
authority=${XAUTHORITY:?private Xvfb authorization required}
[[ -f $authority && -O $authority && ! -L $authority && -s $authority &&
  $(realpath -- "$authority") == "$work/"* ]] || die "use an owned Xauthority file inside the private work directory"
# Direct preflight callers may supply an existing directory. Refuse occupied
# output paths (including dangling symlinks) before writing any fixture files.
for path in repo origin.git upstream empty-template app.log bare-before \
  want-base want-tracked want-new want-index want-tree; do
  [[ ! -e "$work/$path" && ! -L "$work/$path" ]] || die "fixture path already exists: $path"
done
for dir in "$HOME" "$XDG_CONFIG_HOME" "$XDG_DATA_HOME" "$XDG_STATE_HOME" \
  "$XDG_CACHE_HOME" "$XDG_RUNTIME_DIR"; do
  [[ -z $(find "$dir" -mindepth 1 -maxdepth 1 -print -quit) ]] || die "profile directories must be empty"
done
# TMPDIR may already hold the private Xauthority created by xvfb-run.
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
bare_snapshot() {
  (cd "$bare" && find . -type f -print0 | sort -z | xargs -0 sha256sum)
}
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
view=changes

if [[ $mode == stage-commit ]]; then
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
elif [[ $mode == history-branch ]]; then
  view=history
  printf 'tip of the History fixture\n' > "$work/want-tracked"
  cp "$work/want-tracked" "$repo/tracked.txt"
  git_fixture add -- tracked.txt
  git_fixture commit --quiet -m 'Fixture History tip'
  tip=$(git_fixture rev-parse HEAD)
  test "$(git_fixture rev-list --parents -n 1 "$tip")" = "$tip $base"
  before_index=$(git_fixture ls-files --stage)
  branch=fixture-history-branch
else
  export GIT_ALLOW_PROTOCOL=file
  bare="$work/origin.git"
  upstream="$work/upstream"
  remote_url=$(python3 -c 'from pathlib import Path; import sys; print(Path(sys.argv[1]).as_uri())' "$bare")
  git init --quiet --bare --initial-branch=main --object-format=sha1 --template="$work/empty-template" "$bare"
  git_fixture remote add origin "$remote_url"
  git_fixture push --quiet --set-upstream origin main
  # Newer Git can discover origin/HEAD on fetch. Begin with the usual clone
  # symref already set so the ref assertions are independent of that default.
  git_fixture symbolic-ref refs/remotes/origin/HEAD refs/remotes/origin/main
  if [[ $mode == fetch-pull ]]; then
    git clone --quiet --template="$work/empty-template" -- "$remote_url" "$upstream"
    cp "$repo/tracked.txt" "$work/want-base"
    printf 'updated on the fixture remote\n' > "$work/want-tracked"
    printf 'added on the fixture remote\n' > "$work/want-new"
    cp "$work/want-tracked" "$upstream/tracked.txt"
    cp "$work/want-new" "$upstream/new.txt"
    git -C "$upstream" add -- tracked.txt new.txt
    git -C "$upstream" -c user.name='Canopy GUI Fixture' -c user.email=gui-fixture@canopy.invalid \
      -c commit.gpgSign=false commit --quiet -m 'Fixture upstream advances'
    tip=$(git -C "$upstream" rev-parse HEAD)
    test "$(git -C "$upstream" rev-list --parents -n 1 "$tip")" = "$tip $base"
    git -C "$upstream" push --quiet origin main
    test ! -e "$repo/.git/FETCH_HEAD"
  else
    # The setup Push seeded only A. Create B locally; only the GUI may send B.
    printf 'updated in the fixture checkout\n' > "$work/want-tracked"
    printf 'added in the fixture checkout\n' > "$work/want-new"
    cp "$work/want-tracked" "$repo/tracked.txt"
    cp "$work/want-new" "$repo/new.txt"
    git_fixture add -- tracked.txt new.txt
    git_fixture commit --quiet -m 'Fixture checkout advances'
    tip=$(git_fixture rev-parse HEAD)
    before_index=$(git_fixture ls-files --stage)
  fi
  bare_snapshot > "$work/bare-before"
fi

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

"$binary" --view "$view" --size 1280x800 "$repo" > "$work/app.log" 2>&1 &
app=$!
window=
find_window() {
  window=$(timeout 3 xdotool search --onlyvisible --limit 1 --all --pid "$app" --name Canopy 2>/dev/null) &&
    [[ $window =~ ^[0-9]+$ ]]
}
wait_for "the installed executable's window" find_window
# Xvfb deliberately has no window manager. Use real keyboard events on the focused window.
timeout 5 xdotool windowfocus "$window"
test "$(timeout 5 xdotool getwindowfocus)" = "$window"
key() { timeout 5 xdotool key --clearmodifiers "$@"; }

clean_tree() {
  local status
  status=$(git_fixture --no-optional-locks status --porcelain=v1 --untracked-files=all)
  [[ -z $status ]] || die "the fixture index or worktree is not clean: $status"
}
assert_remote() {
  test "$(git_fixture remote)" = origin || die "the configured remotes changed"
  test "$(git_fixture remote get-url origin)" = "$remote_url" || die "the origin URL changed"
  test "$(git_fixture remote get-url --push origin)" = "$remote_url" || die "the origin push URL changed"
  test "$(git_fixture rev-parse --symbolic-full-name '@{upstream}')" = refs/remotes/origin/main ||
    die "the upstream changed"
  test "$(git --git-dir="$bare" symbolic-ref HEAD)" = refs/heads/main || die "the bare HEAD changed"
  test "$(git --git-dir="$bare" for-each-ref --format='%(refname) %(objectname)')" = "refs/heads/main $1" ||
    die "the bare repository does not have exactly main at $1"
}
assert_unchanged_origin() {
  assert_remote "$1"
  bare_snapshot | cmp -s "$work/bare-before" - || die "the bare repository contents changed"
}
assert_local() {
  test "$(git_fixture symbolic-ref HEAD)" = refs/heads/main || die "the checked-out branch changed"
  test "$(git_fixture symbolic-ref -q refs/remotes/origin/HEAD)" = refs/remotes/origin/main ||
    die "the origin HEAD no longer points to origin/main"
  test "$(refs)" = "$(printf 'refs/heads/main %s\nrefs/remotes/origin/HEAD %s\nrefs/remotes/origin/main %s' "$1" "$2" "$2")" ||
    die "expected local main at $1 and origin HEAD/main at $2; found $(refs)"
  clean_tree
}
# Standard structured logs tie a completed shortcut to this worker/repository.
# Ref and byte comparisons below remain the independent result checks.
logged() {
  python3 - "$XDG_STATE_HOME/canopy/logs" "$repo" "$1" "$2" "${3:-}" <<'PYLOG'
import json
from pathlib import Path
import sys

count = 0
for log in Path(sys.argv[1]).glob("canopy-*.jsonl"):
    for line in log.read_text(encoding="utf-8").splitlines():
        try:
            event = json.loads(line)
        except ValueError:  # The worker may still be writing the last record.
            continue
        if (event.get("target") == "canopy::worker" and event.get("message") == sys.argv[3]
                and event.get("operation") == sys.argv[4]
                and event.get("span", {}).get("path") == sys.argv[2]):
            count += 1
            if not sys.argv[5]:
                sys.exit(0)
sys.exit(0 if sys.argv[5] and count == int(sys.argv[5]) else 1)
PYLOG
}
run_remote_shortcut() {
  local chord=$1 operation=$2
  # Until the snapshot is ready, a mapped Changes window may ignore the shortcut.
  # Stop sending it once the worker starts, even if the command itself runs slowly.
  for _ in {1..40}; do
    kill -0 "$app" 2>/dev/null || die "app exited before $operation"
    if logged "operation started" "$operation"; then break; fi
    test "$(timeout 5 xdotool getwindowfocus)" = "$window"
    key "$chord"
    sleep 0.5
  done
  wait_for "$operation after $chord" logged "operation succeeded" "$operation"
}

assert_push_checkout() {
  assert_local "$tip" "$1"
  test "$(git_fixture ls-files --stage)" = "$before_index" || die "the checkout's index changed"
  cmp "$work/want-tracked" "$repo/tracked.txt"
  cmp "$work/want-new" "$repo/new.txt"
}
assert_pushed() {
  assert_remote "$tip"
  assert_push_checkout "$tip"
  test "$(git --git-dir="$bare" rev-list --parents -n 1 "$tip")" = "$tip $base" ||
    die "the remote tip did not fast-forward directly from the seed"
  git --git-dir="$bare" ls-tree -r --name-only "$tip" | cmp <(printf 'new.txt\ntracked.txt\n') -
  git --git-dir="$bare" cat-file blob "$tip:tracked.txt" | cmp "$work/want-tracked" -
  git --git-dir="$bare" cat-file blob "$tip:new.txt" | cmp "$work/want-new" -
}

clipboard_is() {
  timeout 2 xclip -selection clipboard -out 2>/dev/null | cmp -s <(printf '%s' "$1") -
}
select_history_end() {
  local movement=$1 expected=$2
  # Home and End are idempotent until the History snapshot is ready.
  for _ in {1..40}; do
    kill -0 "$app" 2>/dev/null || die "app exited before History selection"
    test "$(timeout 5 xdotool getwindowfocus)" = "$window"
    key "$movement" y
    if clipboard_is "$expected"; then return; fi
    sleep 0.2
  done
  die "$movement and Y did not copy the expected History commit $expected"
}
assert_history_checkout() {
  test "$(git_fixture symbolic-ref HEAD)" = "$1" || die "the active branch is not $1"
  test "$(refs)" = "$2" || die "unexpected refs in the History fixture"
  test -z "$(git_fixture remote)" || die "the History fixture must not have remotes"
  test "$(git_fixture ls-files --stage)" = "$before_index" || die "the History index changed"
  cmp "$work/want-tracked" "$repo/tracked.txt"
  clean_tree
}

if [[ $mode == fetch-pull ]]; then
  assert_unchanged_origin "$tip"
  assert_local "$base" "$base"
  cmp "$work/want-base" "$repo/tracked.txt"
  ! git_fixture cat-file -e "$tip^{commit}" 2>/dev/null || die "the tip was fetched before the shortcut"
  ! logged "operation started" Fetching || die "automatic Fetch started before the shortcut"
  run_remote_shortcut ctrl+shift+f Fetching
  assert_unchanged_origin "$tip"
  assert_local "$base" "$tip"
  test "$(git_fixture ls-files --stage)" = "$before_index"
  cmp "$work/want-base" "$repo/tracked.txt"
  test ! -e "$repo/new.txt"
  echo "Fetch: Ctrl+Shift+F advanced origin/main; origin/HEAD still points to it and local HEAD, index and files stayed at the base."

  run_remote_shortcut ctrl+shift+l Pulling
  assert_unchanged_origin "$tip"
  assert_local "$tip" "$tip"
  cmp "$work/want-tracked" "$repo/tracked.txt"
  cmp "$work/want-new" "$repo/new.txt"
  echo "Pull: Ctrl+Shift+L fast-forwarded to the exact upstream commit, with clean files and no remote changes."
elif [[ $mode == push ]]; then
  # A successful Fetch confirms the tab and worker respond without writing to the remote.
  # Unlike Fetch, Push mutates the origin; send its shortcut only once.
  ! logged "operation started" Fetching || die "automatic Fetch started before the shortcut"
  run_remote_shortcut ctrl+shift+f Fetching
  assert_unchanged_origin "$base"
  assert_push_checkout "$base"
  ! git --git-dir="$bare" cat-file -e "$tip^{commit}" 2>/dev/null || die "the bare repository already has the unpushed commit"
  ! logged "operation started" Pushing || die "Push started before the shortcut"
  test "$(timeout 5 xdotool getwindowfocus)" = "$window"
  key ctrl+shift+p
  wait_for "Pushing after Ctrl+Shift+P" logged "operation succeeded" Pushing
  assert_pushed
  echo "Push: Ctrl+Shift+P advanced bare main and origin/main to the exact local commit, without changing the checkout."
elif [[ $mode == history-branch ]]; then
  assert_history_checkout refs/heads/main "refs/heads/main $tip"
  select_history_end End "$base"
  select_history_end Home "$tip"
  select_history_end End "$base"
  assert_history_checkout refs/heads/main "refs/heads/main $tip"
  echo "History: End/Y, Home/Y and End/Y copied the exact base, tip and base SHAs."

  # Ctrl+B starts at HEAD, not the selected History row. Verify the form
  # took the typed name through the private clipboard before submitting it.
  key ctrl+b
  sleep 0.3
  timeout 5 xdotool type --clearmodifiers --delay 25 "$branch"
  key ctrl+a ctrl+c
  wait_for "the copied name in the New branch form" clipboard_is "$branch"
  assert_history_checkout refs/heads/main "refs/heads/main $tip"
  operation="Creating branch $branch"
  key Return
  wait_for "the checked-out branch after submitting New branch" logged "operation succeeded" "$operation"
  branch_refs=$(printf 'refs/heads/%s %s\nrefs/heads/main %s' "$branch" "$tip" "$tip")
  assert_history_checkout "refs/heads/$branch" "$branch_refs"
  echo "New branch: Ctrl+B created and checked out $branch at HEAD, not the selected base."
else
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
fi

key ctrl+q
for _ in {1..50}; do
  kill -0 "$app" 2>/dev/null || break
  sleep 0.2
done
! kill -0 "$app" 2>/dev/null || die "Ctrl+Q did not close Canopy"
wait "$app"
app=
if [[ $mode == fetch-pull ]]; then
  assert_unchanged_origin "$tip"
  assert_local "$tip" "$tip"
elif [[ $mode == push ]]; then
  assert_pushed
  logged "operation started" Pushing 1 || die "expected exactly one Push start"
  logged "operation succeeded" Pushing 1 || die "expected exactly one Push success"
elif [[ $mode == history-branch ]]; then
  assert_history_checkout "refs/heads/$branch" "$branch_refs"
  logged "operation started" "$operation" 1 || die "expected exactly one branch creation start"
  logged "operation succeeded" "$operation" 1 || die "expected exactly one branch creation success"
else
  test "$(refs)" = "refs/heads/main $head"
  test -z "$(git_fixture status --porcelain=v1 --untracked-files=all)"
fi
echo "Quit: the installed GUI exited normally without changing the result."
