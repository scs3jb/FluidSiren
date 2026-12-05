#!/usr/bin/env bash
# Read-only check of the current compositor. No reload, config edits, or keypresses.
set -euo pipefail

shortcut='dev.altic.FluidSiren:toggle_dictation'

setup_instructions() {
    printf '%s\n' \
        '    Add a binding to your active Hyprland config (or its managed source):' \
        "      hyprland.lua:  hl.bind(\"F12\", hl.dsp.global(\"$shortcut\"), { desc = \"$shortcut\" })" \
        "      hyprland.conf: bind = , F12, global, $shortcut" \
        '    Reload Hyprland, launch FluidSiren, and press the configured key to test.'
}

if ! command -v hyprctl >/dev/null; then
    echo '!!  Cannot check the hotkey: hyprctl is missing (also required for automatic paste).'
    exit 1
fi
if ! binds=$(hyprctl -j binds 2>/dev/null); then
    echo '!!  Cannot check the hotkey: no reachable Hyprland session. Run this check from Hyprland.'
    exit 1
fi
if ! command -v jq >/dev/null; then
    echo '!!  Cannot check the active Hyprland binding without jq.'
    exit 1
fi

# Hyprlang exposes the exact target. Lua exposes an internal numeric arg,
# so a known description identifies our documented Lua binding, not its target.
if ! binding=$(jq -er --arg id "$shortcut" '
    if type != "array" then error("expected bind list")
    elif any(.[]; .dispatcher == "global" and .arg == $id) then "exact"
    elif any(.[]; .dispatcher == "HL.Dispatcher(global)" and .description == $id) then "marked"
    elif any(.[]; .dispatcher == "HL.Dispatcher(global)") then "unverified"
    else "missing" end
' <<< "$binds" 2>/dev/null); then
    echo '!!  Cannot check the hotkey: could not read the active Hyprland bind list.'
    exit 1
fi

case "$binding" in
    exact) echo "==> Found active Hyprland binding for $shortcut." ;;
    marked) echo '==> Found the marked FluidSiren Lua binding; Hyprland does not expose its target for inspection.' ;;
    unverified)
        echo '!!  No identifiable FluidSiren binding. Hyprland hides Lua global binding targets.'
        echo '    If you already have a direct Lua binding, add the description below rather than a duplicate.'
        setup_instructions
        ;;
    missing)
        echo '!!  No direct active Hyprland binding found for FluidSiren.'
        setup_instructions
        ;;
esac

# A persistent binding can exist even before the app is started; check the
# portal registration independently rather than assuming one proves the other.
if ! shortcuts=$(hyprctl globalshortcuts 2>/dev/null); then
    echo '!!  Could not query Hyprland portal shortcut registrations.'
    exit 1
elif [[ $'\n'"$shortcuts" == *$'\n'"$shortcut -> "* ]]; then
    echo "==> Hyprland portal shortcut registered: $shortcut."
else
    echo '!!  FluidSiren is not registered with the Hyprland GlobalShortcuts portal.'
    echo '    Launch FluidSiren in Hyprland; if still absent, check xdg-desktop-portal-hyprland and the app logs.'
    exit 1
fi

if [[ "$binding" == exact || "$binding" == marked ]]; then
    echo '    Press the configured key to confirm dictation starts (no keypress was sent by this check).'
else
    exit 1
fi
