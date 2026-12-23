#!/usr/bin/env bash
# FluidSiren user-local installer — builds and installs to ~/.local (no sudo).
#
# Usage:
#   scripts/install.sh            # pick the build for this machine (scripts/backend.sh):
#                                 #   NVIDIA -> cuda, AMD card -> vulkan, else cpu
#   scripts/install.sh cpu|cuda|vulkan      # force one
#   scripts/install.sh --build-only [...]   # build and check, don't install
#   ENABLE_AUTOSTART=1 scripts/install.sh   # also start at login
#   NO_START=1 scripts/install.sh           # don't start or restart the app
set -euo pipefail

build_only=0
if [[ "${1:-}" == "--build-only" ]]; then build_only=1; shift; fi
backend="${1:-auto}"
here="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
cd "$here"

# One installer at a time: two would build and download over each other.
mkdir -p target
exec 9>target/install.lock
if ! flock -n 9; then
    echo "==> Another install is running; waiting for it to finish …"
    flock -w 3600 9 || { echo "!!  Gave up after an hour" >&2; exit 1; }
fi

# bindgen (whisper-rs-sys, sherpa-rs-sys) needs libclang. Some distros (Fedora)
# ship only a versioned libclang.so.N that clang-sys doesn't discover, and
# libclang >= 22 generates broken struct layouts for whisper.cpp's headers
# ("attempt to compute `1_usize - 216_usize`"). Unless the user set
# LIBCLANG_PATH, pick the newest installed libclang older than 22, else any.
if [[ -z "${LIBCLANG_PATH:-}" ]]; then
    shopt -s nullglob
    good_dir="" good_ver=0 any_dir=""
    for lib in /usr/lib64/llvm*/lib64/libclang.so* /usr/lib/llvm*/lib/libclang.so* \
               /usr/lib/llvm-*/lib/libclang*.so* /usr/lib64/libclang.so* \
               /usr/lib/libclang.so* /usr/lib/x86_64-linux-gnu/libclang*.so*; do
        [[ "$lib" == *libclang-cpp* ]] && continue
        any_dir="${any_dir:-$(dirname "$lib")}"
        if [[ "$(basename "$lib")" =~ ^libclang(-|\.so\.)([0-9]+) ]]; then
            ver="${BASH_REMATCH[2]}"
            if (( ver < 22 && ver > good_ver )); then
                good_ver="$ver" good_dir="$(dirname "$lib")"
            fi
        fi
    done
    shopt -u nullglob
    if [[ -n "$good_dir" ]]; then
        export LIBCLANG_PATH="$good_dir"
    elif [[ -n "$any_dir" ]]; then
        export LIBCLANG_PATH="$any_dir"
        echo "warning: only libclang >= 22 found; if bindgen layout errors occur," \
             "install libclang 21 (Fedora: clang21-libs)" >&2
    fi
    [[ -n "${LIBCLANG_PATH:-}" ]] && echo "==> Using libclang from $LIBCLANG_PATH"
fi

if [[ "$backend" == auto ]]; then
    backend="$(bash scripts/backend.sh)"
fi
case "$backend" in
    cpu) features="" ;;
    cuda)
        features=cuda
        # whisper.cpp's CMake needs nvcc; Arch puts it in /opt/cuda/bin.
        if [[ -z "${CUDACXX:-}" ]] && ! command -v nvcc >/dev/null; then
            nvcc="$(bash scripts/backend.sh --nvcc)" || { echo "!!  CUDA build needs nvcc" >&2; exit 1; }
            export CUDACXX="$nvcc"
        fi ;;
    vulkan) features=vulkan ;;
    *) echo "unknown backend '$backend' (use cpu, cuda or vulkan)" >&2; exit 2 ;;
esac

# Two engines, two choices: say both, so "cpu" for the Whisper fallback does not
# read as "no GPU found".
pk_gpu="$(bash scripts/backend.sh --parakeet)"
if [[ "$pk_gpu" != none ]]; then
    echo "==> Speech (Parakeet): GPU found, building for $pk_gpu, plus a CPU copy to compare"
else
    echo "==> Speech (Parakeet): no usable GPU or GPU build tools, building for the CPU"
fi
echo "==> Fallback (Whisper): $backend"
echo "==> Building the app …"
if [[ -n "$features" ]]; then
    cargo build --release --features "$features"
else
    cargo build --release
fi
test -x target/release/fluidsiren-overlay
FLUIDSIREN_BACKEND="$backend" bash scripts/backend.sh --verify target/release/fluidsiren

# Parakeet (the default speech model) runs in parakeet.cpp, loaded at runtime:
# a CPU copy always, plus a GPU copy (CUDA or Vulkan) when this machine has a
# GPU and the build tools. The app times both on first start.
bash scripts/build-parakeet.sh cpu
if [[ "$pk_gpu" != none ]]; then
    if ! bash scripts/build-parakeet.sh "$pk_gpu"; then
        echo "!!  Parakeet $pk_gpu build failed; Parakeet will run on the CPU" >&2
        rm -f target/parakeet/gpu/libparakeet.so
        pk_gpu=none
    fi
else
    rm -f target/parakeet/gpu/libparakeet.so
    echo "==> No GPU build tools for Parakeet; it will run on the CPU"
fi
if (( build_only )); then
    exit 0
fi

bindir="$HOME/.local/bin"
appsdir="$HOME/.local/share/applications"
mkdir -p "$bindir" "$appsdir"

# Rename into place (new inode) so a running FluidSiren is not written under.
bash scripts/replace-files.sh "$bindir" target/release/fluidsiren target/release/fluidsiren-overlay
echo "==> Installed binaries to $bindir"

# Bundle the sherpa-onnx / onnxruntime libs (Parakeet provider) into
# ~/.local/lib/fluidsiren; the binary's $ORIGIN/../lib/fluidsiren rpath finds them.
shopt -s nullglob
libs=(target/release/libsherpa-onnx-*.so* target/release/libonnxruntime.so*)
if (( ${#libs[@]} )); then
    libdir="$HOME/.local/lib/fluidsiren"
    mkdir -p "$libdir"
    bash scripts/replace-files.sh "$libdir" "${libs[@]}"
    echo "==> Installed Parakeet libs to $libdir"
fi

pkdir="$HOME/.local/lib/fluidsiren/parakeet"
for kind in cpu gpu; do
    if [[ -f "target/parakeet/$kind/libparakeet.so" ]]; then
        mkdir -p "$pkdir/$kind"
        files=("target/parakeet/$kind/libparakeet.so")
        [[ -f "target/parakeet/$kind/backend" ]] && files+=("target/parakeet/$kind/backend")
        bash scripts/replace-files.sh "$pkdir/$kind" "${files[@]}"
    else
        rm -f "$pkdir/$kind/libparakeet.so" "$pkdir/$kind/backend"
    fi
done
echo "==> Installed Parakeet engine to $pkdir (GPU: $pk_gpu)"

# Download the model "auto" picks and time GPU against CPU now, so the first
# dictation does not wait for them. Runs the installed binary: the stored
# choice is keyed to the installed GPU library.
echo "==> Preparing Parakeet (one-time download, up to 1.4 GB) …"
prepare_log="$(mktemp)"
trap 'rm -f "$prepare_log"' EXIT
if ! "$bindir/fluidsiren" --prepare | tee "$prepare_log"; then
    echo "!!  Parakeet prepare failed; the app will retry on first use" >&2
fi

# Desktop entry — its basename (dev.altic.FluidSiren) is the app id the
# GlobalShortcuts portal attributes the hotkey to, so it must be installed.
sed "s|^Exec=.*|Exec=$bindir/fluidsiren|" packaging/dev.altic.FluidSiren.desktop \
    > "$appsdir/dev.altic.FluidSiren.desktop"
update-desktop-database "$appsdir" 2>/dev/null || true
echo "==> Installed desktop entry to $appsdir"

# Overlay keep-on-top (KDE/KWin). The recording overlay is a top-layer
# wlr-layer-shell surface, but other overlay-layer windows (always-on-top IDEs
# like cmux) share that layer and win the within-layer stacking when focused. A
# small KWin script re-raises the overlay so it stays visible. Best-effort: only
# meaningful under KWin, and never fatal to the install.
kwin_script_src="$here/packaging/kwin/fluidsiren-overlay-ontop"
qbin="$(command -v qdbus6 || command -v qdbus || true)"
if command -v kpackagetool6 >/dev/null 2>&1 && [[ -d "$kwin_script_src" ]]; then
    if kpackagetool6 --type KWin/Script --install "$kwin_script_src" >/dev/null 2>&1 \
        || kpackagetool6 --type KWin/Script --upgrade "$kwin_script_src" >/dev/null 2>&1; then
        # Enable for future logins (KWin auto-loads enabled script plugins at start).
        kwriteconfig6 --file kwinrc --group Plugins \
            --key fluidsiren-overlay-ontopEnabled true 2>/dev/null || true
        # Hot-load into the running session too, so it works without a relogin.
        main_js="$HOME/.local/share/kwin/scripts/fluidsiren-overlay-ontop/contents/code/main.js"
        if [[ -n "$qbin" ]] && "$qbin" org.kde.KWin /Scripting \
            org.kde.kwin.Scripting.isScriptLoaded fluidsiren-overlay-ontop >/dev/null 2>&1; then
            "$qbin" org.kde.KWin /Scripting org.kde.kwin.Scripting.unloadScript \
                fluidsiren-overlay-ontop >/dev/null 2>&1 || true
            "$qbin" org.kde.KWin /Scripting org.kde.kwin.Scripting.loadScript \
                "$main_js" fluidsiren-overlay-ontop >/dev/null 2>&1 || true
            "$qbin" org.kde.KWin /Scripting org.kde.kwin.Scripting.start >/dev/null 2>&1 || true
        fi
        echo "==> Installed KWin overlay keep-on-top script"
    fi
fi

if [[ "${ENABLE_AUTOSTART:-}" == "1" ]]; then
    mkdir -p "$HOME/.config/autostart"
    cp "$appsdir/dev.altic.FluidSiren.desktop" "$HOME/.config/autostart/"
    echo "==> Enabled autostart"
fi

# Optional value-add: set up local Ollama for transcript enhancement. This is
# strictly best-effort — FluidSiren works fully without it (enhancement just stays
# off), so any failure here is a warning, never fatal to the install. Attempted by
# default; skip with SKIP_OLLAMA=1 (it pulls a model, a few GB). Defaults to the
# rootless user-service mode (no sudo/polkit prompts); OLLAMA_SYSTEM=1 uses the
# official system-service install. Override with OLLAMA_MODEL=… / OLLAMA_KEEP_ALIVE=…
if [[ "${SKIP_OLLAMA:-}" == "1" ]]; then
    echo "==> Skipping optional Ollama setup (SKIP_OLLAMA=1)."
else
    ollama_args=(--user)
    [[ "${OLLAMA_SYSTEM:-}" == "1" ]] && ollama_args=()
    echo "==> Setting up optional Ollama enhancement (best-effort; SKIP_OLLAMA=1 to skip)…"
    # Non-fatal by construction: a command in an `if` condition is exempt from
    # errexit, so whatever the setup script does, the install continues.
    if bash "$here/scripts/setup-ollama.sh" "${ollama_args[@]}" 9>&-; then
        : # set up successfully
    else
        echo "!!  Ollama setup didn't finish — that's fine; FluidSiren works without it." >&2
        echo "    Re-run later with: scripts/setup-ollama.sh --user" >&2
    fi
fi

if ! "$bindir/fluidsiren" --ensure-hyprland-hotkey; then
    echo '!!  Files installed, but the Hyprland binding could not be set up.' >&2
fi

desktop="${XDG_CURRENT_DESKTOP:-}"
if [[ -n "${HYPRLAND_INSTANCE_SIGNATURE:-}" || ":${desktop,,}:" == *:hyprland:* ]]; then
    if ! bash "$here/scripts/check-hyprland-hotkey.sh"; then
        echo '!!  Files installed, but Hyprland hotkey setup is not confirmed.'
        echo '    After setup, recheck with: bash scripts/check-hyprland-hotkey.sh'
    fi
elif ! pgrep -x ydotoold >/dev/null 2>&1; then
    echo "!!  ydotoold is not running — typing won't work until it is."
    echo "    Try: systemctl --user enable --now ydotool   (unit name varies by distro)"
fi
if ! command -v wl-copy >/dev/null; then
    echo "!!  Install wl-clipboard to copy each dictation to the clipboard."
fi

case ":$PATH:" in
    *":$bindir:"*) ;;
    *) echo "!!  $bindir is not on your PATH — add it to use 'fluidsiren' directly." ;;
esac

if [[ "${NO_START:-}" != 1 ]]; then
    # 9>&-: the app must not hold the install lock.
    bash scripts/restart-app.sh "$bindir/fluidsiren" 9>&- || true
fi

# "tdt-0.6b-v3-q8_0 on gpu", from the measurement above.
speech="$(sed -n 's/^==> Parakeet ready: //p' "$prepare_log")"
speech="${speech:-not ready yet; the app retries on first use}"
[[ "$speech" == *" on gpu" ]] && speech+=" ($pk_gpu)"

cat <<EOF

Done. Start it by hand with:  fluidsiren
  • Speech (Parakeet): $speech
  • Fallback (Whisper): $backend
  • KDE binds the hotkey from Settings (default F12)
  • optional: Ollama cleans up transcripts when enabled in Settings
    (set up above if it succeeded; otherwise run scripts/setup-ollama.sh --user)
  • optional: 'input' group for a direct evdev hotkey
EOF
