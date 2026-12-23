#!/usr/bin/env bash
# Restart the installed tray app, or start it if it is not running:
#   scripts/restart-app.sh [path-to-fluidsiren]
# Stops only copies started from that path with no arguments, so Settings and
# test runs are left alone.
set -euo pipefail
bin="$(realpath "${1:-$HOME/.local/bin/fluidsiren}")"

# After an install the running copy's file reads "<path> (deleted)".
running() {
    local d exe
    for d in /proc/[0-9]*; do
        exe="$(readlink "$d/exe" 2>/dev/null)" || continue
        [[ "${exe% (deleted)}" == "$bin" ]] || continue
        [[ "$(tr -cd '\0' <"$d/cmdline" 2>/dev/null | wc -c)" == 1 ]] || continue
        echo "${d#/proc/}"
    done
}

if [[ -z "${WAYLAND_DISPLAY:-}" ]]; then
    echo "!!  No desktop session here (ssh?). Start or restart FluidSiren from the desktop." >&2
    exit 1
fi

old="$(running)"
if [[ -n "$old" ]]; then
    # shellcheck disable=SC2086  # one pid per word
    kill $old
    for _ in $(seq 50); do [[ -z "$(running)" ]] && break; sleep 0.2; done
    if [[ -n "$(running)" ]]; then
        echo "!!  The old FluidSiren did not stop; quit it from the tray." >&2
        exit 1
    fi
fi

log="${XDG_STATE_HOME:-$HOME/.local/state}/fluidsiren/app.log"
mkdir -p "$(dirname "$log")"
env -u FLUIDSIREN_REEXEC setsid nohup "$bin" >"$log" 2>&1 </dev/null &
sleep 2
if [[ -z "$(running)" ]]; then
    echo "!!  FluidSiren did not stay running; see $log" >&2
    exit 1
fi
if [[ -n "$old" ]]; then echo "==> Restarted FluidSiren (log: $log)"
else echo "==> Started FluidSiren (log: $log)"; fi
