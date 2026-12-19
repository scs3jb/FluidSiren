#!/usr/bin/env bash
# Tests for scripts/replace-files.sh: bash scripts/test-replace-files.sh
# A running app has its libraries open. Installing over them must give each a
# new inode, so the app keeps reading the old bytes until it restarts.
set -euo pipefail
here="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
tmp="$(mktemp -d)"
holder=""
trap '[[ -n "$holder" ]] && kill "$holder" 2>/dev/null; rm -rf "$tmp"' EXIT
fails=0
check() { if eval "$2"; then echo "ok   $1"; else echo "FAIL $1"; fails=$((fails + 1)); fi; }

mkdir -p "$tmp/src" "$tmp/dest"
printf 'old library' >"$tmp/dest/libdemo.so"
printf 'new library' >"$tmp/src/libdemo.so"
chmod 755 "$tmp/src/libdemo.so"
old_inode="$(stat -c %i "$tmp/dest/libdemo.so")"

# Stand-in for the running app: a process holding the installed file open.
bash -c 'exec 3<"$1"; exec sleep 60' _ "$tmp/dest/libdemo.so" &
holder=$!
for _ in $(seq 50); do [[ -e "/proc/$holder/fd/3" ]] && break; sleep 0.1; done

bash "$here/replace-files.sh" "$tmp/dest" "$tmp/src/libdemo.so"

check "running app still reads the old bytes" '[[ "$(cat "/proc/$holder/fd/3")" == "old library" ]]'
check "path has the new bytes" '[[ "$(cat "$tmp/dest/libdemo.so")" == "new library" ]]'
check "new inode" '[[ "$(stat -c %i "$tmp/dest/libdemo.so")" != "$old_inode" ]]'
check "keeps the mode" '[[ "$(stat -c %a "$tmp/dest/libdemo.so")" == 755 ]]'
check "no temp files left" '[[ "$(ls -A "$tmp/dest")" == libdemo.so ]]'

(( fails == 0 )) || { echo "$fails failed"; exit 1; }
echo "all passed"
