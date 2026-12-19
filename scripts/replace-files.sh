#!/usr/bin/env bash
# replace-files.sh <dest dir> <file>...  — install files into <dest dir>.
#
# Each file is copied to a temp file in <dest dir>, then renamed over the old
# one. The rename gives it a new inode, so a running FluidSiren keeps reading
# the libraries it loaded. `cp -f` rewrote them in place under the running app
# (a suspect in its 2026-12-19 crash in dlopen). Tests: scripts/test-replace-files.sh
set -euo pipefail
dest="$1"; shift
tmp=""
trap '[[ -n "$tmp" ]] && rm -f "$tmp"' EXIT
for f in "$@"; do
    name="$(basename "$f")"
    tmp="$(mktemp "$dest/.$name.XXXXXX")"
    cp --preserve=mode -- "$f" "$tmp"
    mv -f -- "$tmp" "$dest/$name"
    tmp=""
done
