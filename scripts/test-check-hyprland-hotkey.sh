#!/usr/bin/env bash
# Mock compositor IPC; no live desktop access.
set -euo pipefail

here=$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)
command -v jq >/dev/null || { echo 'These tests require jq.' >&2; exit 1; }
tmp=$(mktemp -d)
trap 'rm -rf "$tmp"' EXIT
cat > "$tmp/hyprctl" <<'EOF'
#!/usr/bin/env bash
case "$*" in
    '-j binds') [[ "${OFFLINE:-0}" == 0 ]] || exit 1; printf '%s\n' "$BINDS" ;;
    globalshortcuts) printf '%s\n' "$SHORTCUTS" ;;
    *) exit 2 ;;
esac
EOF
chmod +x "$tmp/hyprctl"
export PATH="$tmp:$PATH"

check() {
    local expected_status="$1" expected_message="$2" output status=0
    output=$(bash "$here/check-hyprland-hotkey.sh") || status=$?
    if [[ "$status" != "$expected_status" || "$output" != *"$expected_message"* ]]; then
        printf 'Expected status %s and %s; got %s:\n%s\n' "$expected_status" "$expected_message" "$status" "$output" >&2
        exit 1
    fi
}

id='dev.altic.FluidSiren:toggle_dictation'
export SHORTCUTS="${id} -> Toggle / hold FluidSiren dictation"
BINDS='[]' check 1 'No direct active Hyprland binding'
BINDS="[{\"dispatcher\":\"global\",\"arg\":\"$id\"}]" check 0 'Found active Hyprland binding'
BINDS="[{\"dispatcher\":\"global\",\"arg\":\"$id-extra\"}]" check 1 'No direct active Hyprland binding'
BINDS="[{\"dispatcher\":\"HL.Dispatcher(global)\",\"arg\":\"35\",\"description\":\"$id\"}]" check 0 'Found the marked FluidSiren Lua binding'
BINDS='[{"dispatcher":"HL.Dispatcher(global)","arg":"35","description":"Other app"}]' check 1 'Hyprland hides Lua global binding targets'
BINDS="[{\"dispatcher\":\"global\",\"arg\":\"$id\"}]" SHORTCUTS="other-$SHORTCUTS" check 1 'not registered'
BINDS='invalid' check 1 'could not read the active Hyprland bind list'
OFFLINE=1 check 1 'no reachable Hyprland session'
echo 'Hyprland hotkey checker tests passed.'
