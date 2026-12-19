# FluidSiren

> Inspired by [FluidVoice](https://github.com/altic-dev/FluidVoice) (macOS), and a
> from-scratch successor to **plasma-s2t-whisperx** — a leaner, native take that
> replaces and improves on it. Because Linux deserves nice things too.

Local, private **English** voice-to-text dictation for **KDE Plasma and Hyprland**.
Press a hotkey, talk, and your speech is transcribed on-device (Whisper or
Parakeet) and typed into whatever window is focused — with an optional local-LLM
cleanup pass and a live waveform overlay. Nothing leaves your machine.

- **On-device ASR** — **Parakeet TDT** (fast, accurate English; NVIDIA NeMo via sherpa-onnx) or **Whisper** (`whisper.cpp`). Pick in Settings. CPU by default; CUDA / Vulkan opt-in.
- **Global hotkey** — binds from Settings on KDE or from compositor config on Hyprland. A direct evdev key is also available.
- **Inserts text into the focused window** — pastes on Hyprland or types via `ydotool` on KDE. The transcript stays on the clipboard so you can paste it again.
- **Optional cleanup** — local LLM via Ollama fixes punctuation/casing/fillers; degrades gracefully if absent.
- **Tray + overlay** — KDE StatusNotifierItem tray; a bottom-center GTK4 `layer-shell` pill with a live mic waveform while recording.

## Install

```bash
git clone https://github.com/scs3jb/FluidSiren && cd FluidSiren
scripts/install.sh                 # picks CUDA / Vulkan / CPU for this machine
ENABLE_AUTOSTART=1 scripts/install.sh   # …and start at login
fluidsiren                         # runs in the system tray
```

`install.sh` builds both binaries into `~/.local/bin` and installs the desktop
entry (required for the hotkey portal). For a system package on Arch, see
[`packaging/PKGBUILD`](packaging/PKGBUILD).

On first run it downloads a Whisper model (`base.en`, ~142 MB) to
`~/.local/share/fluidsiren/models/`. Config is `~/.config/fluidsiren/config.toml`.

To uninstall, run [`scripts/uninstall.sh`](scripts/uninstall.sh) (add `--purge`
to also remove the config, downloaded models, and Ollama; add `--keep-config`
alongside `--purge` to remove everything but keep `~/.config/fluidsiren`).

### The hotkey

On **KDE**, FluidSiren binds your hotkey on startup through the GlobalShortcuts
portal. Press **F12** by default to start or stop dictation.

To **change it**: tray → **Settings…** → *Dictation hotkey* → click the box and
press the key or combo you want (e.g. `Ctrl+Shift+D`, `Meta+Space`), then **Save**.
The change applies live.

On **Hyprland**, install `xdg-desktop-portal-hyprland`. The installer sets up
**F12** by default, and capturing a different key in Settings updates the binding.
FluidSiren adds one include to the Hyprland config and keeps the binding in a
separate `.fluidsiren-hotkey.lua` (or `.fluidsiren-hotkey.conf` for older Hyprland).
It leaves existing manual FluidSiren bindings alone; change those in Hyprland's
config instead. If F12 is already in use, choose a free key in Settings.

To rerun setup without reinstalling, run `fluidsiren --ensure-hyprland-hotkey`.
To inspect the active binding and portal registration separately, run
`bash scripts/check-hyprland-hotkey.sh` (requires `jq`). Hyprland does not expose
the target of Lua bindings, so the check uses the description on the generated
binding. Press the key yourself to confirm dictation starts.

The blue waveform means FluidSiren is processing the previous recording.
Wait for it to disappear before starting another dictation.

**Advanced — a direct evdev key** (bypasses the portal, supports true
push-to-talk) needs read access to input devices:

```bash
sudo usermod -aG input $USER   # then log out and back in
```

Set `hotkey_backend = "evdev"` to use a single key directly. In `auto` mode,
Hyprland tries the portal first and KDE tries evdev first. Evdev reads the key
passively, so pick one no app uses.

## Requirements

- **Wayland** with KDE Plasma or Hyprland, plus PipeWire audio.
- **Hyprland** uses `hyprctl` to paste the transcript as a single clipboard operation (`Ctrl+V`, or `Ctrl+Shift+V` for common terminals). If an app uses a different shortcut, paste manually from the clipboard.
- **KDE** uses **ydotool** + a running `ydotoold`, with `/dev/uinput` access (the logind uaccess
  ACL usually grants this; check `getfacl /dev/uinput`).
- **wl-clipboard** provides `wl-copy` for keeping the latest dictation on the clipboard.
- **GTK4 + layer-shell** for the overlay — Arch: `gtk4 gtk4-layer-shell`.
- *(optional)* **Ollama** for cleanup: `ollama pull llama3.2:3b && ollama serve`, then
  set `enhance = true` in the config. FluidSiren uses the raw transcript if
  cleanup takes more than two seconds.

## Build options

```bash
cargo build --release                    # CPU (works everywhere; default)
cargo build --release --features cuda    # Nvidia GPU
cargo build --release --features vulkan  # AMD GPU
```

`scripts/install.sh` picks one with `scripts/backend.sh`:

```mermaid
flowchart TD
    A{NVIDIA card?} -->|yes| B{nvcc?}
    B -->|yes| CUDA[cuda build<br/>Whisper turbo]
    B -->|no| V{glslc + Vulkan headers?}
    A -->|no| D{AMD card with<br/>4 GiB+ VRAM?}
    D -->|yes| V
    D -->|no| CPU[cpu build<br/>Parakeet]
    V -->|yes| VK[vulkan build<br/>Whisper turbo]
    V -->|no| CPU
```

Small AMD GPUs are integrated ones, slower than the CPU (Radeon 610M: ~9 s a
clip). Force a build with `scripts/install.sh cpu|cuda|vulkan`. The default
model follows the build, but only when no config file exists yet.
`bash scripts/test-backend.sh` tests the detection on fake hardware.
Installing over a running FluidSiren is safe: files are renamed into place, so
the app keeps the copies it loaded (`bash scripts/test-replace-files.sh`).

Both `fluidsiren` and `fluidsiren-overlay` land in `target/release/` and must be
installed side-by-side.

## Testing without touching the desktop

`cargo test --release --bin fluidsiren` runs without opening windows or using
live input. The delivery tests exercise the real delivery code with temporary
stand-ins for the clipboard and compositor.

For a transcription smoke test, use an audio file without `--inject`:
```bash
./target/release/fluidsiren --file clip.wav    # transcribe a WAV
```

`--seconds 5` records from the live microphone. `--inject` uses the live
clipboard and focused window; `FLUIDSIREN_NO_INJECT=1` disables insertion but
still changes the clipboard when used with `--inject`. These are manual test
options, not part of the automated suite.

## Configuration

`~/.config/fluidsiren/config.toml`:

| Key | Default | Notes |
| --- | --- | --- |
| `provider` | `whisper` | `whisper` \| `parakeet` |
| `whisper_model` | `base.en` | any whisper.cpp ggml name (`tiny.en`, `small.en`, `large-v3`, …) |
| `language` | `en` | or `auto` |
| `enhance` | `false` | Ollama cleanup pass |
| `ollama_model` / `ollama_url` | `llama3.2:3b` / `http://localhost:11434` | |
| `hotkey_backend` | `auto` | `auto` \| `portal` \| `evdev` |
| `hotkey_mode` | `toggle` | `toggle` \| `push_to_talk` (requires key release events) |
| `hotkey_key` | `F12` | hotkey (e.g. `F12`, `Ctrl+Shift+D`); change it in Settings to update the FluidSiren-managed binding |

The settings window runs as a separate process and edits this file; the running
app picks up changes live. The next dictation uses the saved provider, Whisper
model, and language. The first dictation after a switch may take longer as the
model loads or downloads. If loading fails, the app logs the error and uses the
previous model.

## Speech models

FluidSiren is focused on **English** dictation, with two on-device providers:

- **Whisper** (default) — `whisper.cpp`; runs on CPU, CUDA and Vulkan. `.en`
  models from `tiny.en` to `medium.en` are English-only. **`large-v3-turbo-q5_0`**
  (574 MB) is the best pick with a GPU: more accurate than `medium.en` and far faster.
- **Parakeet TDT 0.6B v2** — NVIDIA NeMo transducer via sherpa-onnx; CPU only here
  (no Vulkan). The best pick without a GPU. ~460 MB int8 model, downloaded on first
  use to `~/.local/share/fluidsiren/models/`. Select **parakeet** in Settings.

Measured on 80 LibriSpeech clips (2–48 s, real speech, some with silence at
each end), Ryzen 9 9950X3D (16 cores) + RTX 5090, 2026-12-19:

| Setup | Word errors | Median time per clip |
|---|---|---|
| Whisper `medium.en`, CPU | 4.4% | 2.4 s |
| Whisper `large-v3-turbo-q5_0`, CPU | 3.4% | 3.7 s |
| Whisper `large-v3-turbo-q5_0`, CUDA | 3.4% | 92 ms |
| Whisper `large-v3-turbo-q5_0`, Vulkan (RTX 5090) | 3.4% | 65 ms |
| Whisper `large-v3-turbo-q5_0`, Vulkan (Radeon 610M iGPU) | — | ~9 s |
| Parakeet, CPU (32 threads) | 3.0% | 259 ms |

CPU inference uses one thread per physical core; adding SMT siblings made
Whisper over 4x slower. Parakeet runs about 20% faster on 16 threads than 32
(8 was slightly faster still). A weak iGPU is slower than the CPU: use a CPU
build with Parakeet there. Shrinking Whisper's 30 s audio window to fit short
clips (`audio_ctx`) was tried and dropped: 41% word errors on clips under 8 s.

The transcriber is a small pluggable trait (`asr::Transcriber`), so adding a
provider is straightforward. Build without Parakeet (smaller binary, no
sherpa-onnx) via `cargo build --release --no-default-features`.

## License

GPL-3.0-only.
