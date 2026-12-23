#!/usr/bin/env bash
# Tests for scripts/restart-app.sh: bash scripts/test-restart-app.sh
# A copy of `cat` stands in for the app; with no arguments it waits on its input.
set -euo pipefail
here="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
tmp="$(mktemp -d)"
pids=()
trap 'kill "${pids[@]}" 2>/dev/null || true; rm -rf "$tmp"' EXIT
fails=0
check() { if eval "$2"; then echo "ok   $1"; else echo "FAIL $1"; fails=$((fails + 1)); fi; }
alive() { kill -0 "$1" 2>/dev/null && [[ "$(ps -o stat= -p "$1")" != Z* ]]; }

cp "$(command -v cat)" "$tmp/app"; cp "$(command -v cat)" "$tmp/other"
mkfifo "$tmp/in"; exec 7<>"$tmp/in"
"$tmp/app" <&7 & app=$!
"$tmp/app" - <&7 & with_args=$!
"$tmp/other" <&7 & other=$!
pids=("$app" "$with_args" "$other")
sleep 0.3
# What an install does: a new file under the running app.
cp "$tmp/app" "$tmp/app.new"; mv "$tmp/app.new" "$tmp/app"

check "no desktop: fails and stops nothing" \
    '! WAYLAND_DISPLAY= bash "$here/restart-app.sh" "$tmp/app" 2>/dev/null && alive $app'
# The new copy gets no input and ends at once, so the script must say so.
check "reports a new copy that does not stay up" \
    '! WAYLAND_DISPLAY=none XDG_STATE_HOME="$tmp" bash "$here/restart-app.sh" "$tmp/app" 2>/dev/null'
check "stops the old app" '! alive $app'
check "leaves a run with arguments" 'alive $with_args'
check "leaves other programs" 'alive $other'

(( fails == 0 )) || { echo "$fails failed"; exit 1; }
echo "all passed"
