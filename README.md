# FluidSiren

> Inspired by [FluidVoice](https://github.com/altic-dev/FluidVoice) (macOS), and a
> from-scratch successor to **plasma-s2t-whisperx** — a leaner, native take that
> replaces and improves on it. Because Linux deserves nice things too.

Local, private voice-to-text dictation for **KDE Plasma and Hyprland**, in
English, Spanish and 23 more European languages.
Press a hotkey, talk, and your speech is transcribed on-device (Parakeet or
Whisper) and typed into whatever window is focused — with an optional local-LLM
cleanup pass and a live waveform overlay. Nothing leaves your machine.

- **On-device ASR** — **Parakeet TDT v3** (default; fast and accurate, 25 European languages; via [parakeet.cpp](https://github.com/mudler/parakeet.cpp)) or **Whisper** (`whisper.cpp`, 99 languages). Runs on NVIDIA (CUDA), AMD and Intel GPUs (Vulkan), or the CPU.
- **Global hotkey** — binds from Settings on KDE or from compositor config on Hyprland. A direct evdev key is also available.
- **Inserts text into the focused window** — pastes on Hyprland or types via `ydotool` on KDE. The transcript stays on the clipboard so you can paste it again.
- **Optional cleanup** — local LLM via Ollama fixes punctuation/casing/fillers; degrades gracefully if absent.
- **Tray + overlay** — KDE StatusNotifierItem tray; a bottom-center GTK4 `layer-shell` pill with a live mic waveform while recording.

## Install

```bash
git clone https://github.com/scs3jb/FluidSiren && cd FluidSiren
scripts/install.sh                 # picks CUDA / Vulkan / CPU for this machine
ENABLE_AUTOSTART=1 scripts/install.sh   # …and start at login
NO_START=1 scripts/install.sh      # …and don't start or restart the app
```

`install.sh` builds both binaries into `~/.local/bin` and installs the desktop
entry (required for the hotkey portal). For a system package on Arch, see
[`packaging/PKGBUILD`](packaging/PKGBUILD).

To update, run `git pull && scripts/install.sh`. It ends by restarting the tray
app, or starting it. An old config that still has the first default (Whisper
`base.en`) moves to `auto`; a model you picked yourself stays.

The installer downloads the speech model to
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

These features set how **Whisper** runs. Parakeet is built separately, by
`scripts/build-parakeet.sh`, into `target/parakeet/{gpu,cpu}/libparakeet.so`;
the app loads one of them at runtime (see "Speech models").

`scripts/install.sh` picks one with `scripts/backend.sh`:

```mermaid
flowchart TD
    A{NVIDIA card?} -->|yes| B{nvcc?}
    B -->|yes| CUDA[cuda build<br/>Whisper turbo]
    B -->|no| V{glslc + Vulkan headers?}
    A -->|no| D{AMD card with<br/>4 GiB+ VRAM?}
    D -->|yes| V
    D -->|no| CPU[cpu build<br/>Whisper base.en]
    V -->|yes| VK[vulkan build<br/>Whisper turbo]
    V -->|no| CPU
```

Small AMD GPUs are integrated ones, slower than the CPU (Radeon 610M: ~9 s a
clip). Force a build with `scripts/install.sh cpu|cuda|vulkan`.

For Parakeet the installer always builds a CPU copy, plus a GPU copy:
CUDA on NVIDIA with `nvcc`, else Vulkan on any GPU when `glslc` and the Vulkan
headers are there (`scripts/backend.sh --parakeet`). The Vulkan build fetches
SPIR-V headers itself if the system has none.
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
| `provider` | `auto` | `auto` (best Parakeet v3 model for this machine) \| `parakeet` (uses `parakeet_model`) \| `whisper` |
| `parakeet_model` | `tdt-0.6b-v3-q8_0` | any name from [parakeet-cpp-gguf](https://huggingface.co/mudler/parakeet-cpp-gguf); `tdt-0.6b-v2-q8_0` is English only |
| `parakeet_device` | `auto` | `auto` (time GPU and CPU once, keep the faster) \| `gpu` \| `cpu` |
| `whisper_model` | `large-v3-turbo-q5_0` (GPU build), `base.en` (CPU) | any whisper.cpp ggml name (`tiny.en`, `small.en`, `large-v3`, …) |
| `language` | `en` | or `auto`, `es`, … Whisper listens for this language. Parakeet finds the language itself, but writes only Latin letters unless this is `auto`, `bg`, `el`, `ru` or `uk` |
| `unload_after_secs` | `60` | unload the speech model after this many idle seconds, to free GPU memory; `0` keeps it loaded |
| `remove_fillers` | `true` | drop words said twice by mistake ("the um the"; English only) and "uh", "uhm", "erm", "hmm", and in English text also "um", "ah", "er", "eh". In other languages "um" goes only before a comma or full stop, since it is a word in German and Portuguese ([`src/fillers.rs`](src/fillers.rs)) |
| `format_numbers` | `true` | on: "twenty three" becomes "23"; off: "23" becomes "twenty-three". A lone "one", and "first" to "third" outside dates, stay words. English only ([`src/numbers.rs`](src/numbers.rs)) |
| `format_dates` | `true` | the same for days and years: "the twentieth" and "the 20th", "nineteen eighty four" and "1984" |
| `enhance` | `false` | Ollama cleanup pass |
| `ollama_model` / `ollama_url` | `llama3.2:3b` / `http://localhost:11434` | |
| `hotkey_backend` | `auto` | `auto` \| `portal` \| `evdev` |
| `hotkey_mode` | `toggle` | `toggle` \| `push_to_talk` (requires key release events) |
| `hotkey_key` | `F12` | hotkey (e.g. `F12`, `Ctrl+Shift+D`); change it in Settings to update the FluidSiren-managed binding |

The settings window runs as a separate process and edits this file; the running
app picks up changes live. When you save a new speech model, the app loads it
(and downloads it if needed) at once; a dictation started meanwhile waits for
it. If loading fails, the app logs the error and uses the previous model.

## Speech models

```mermaid
flowchart LR
  A[FluidSiren] -->|auto, default| P[Parakeet v3<br/>parakeet.cpp<br/>f16 on CUDA, q8_0 else]
  A -->|Settings| W[Whisper<br/>whisper.cpp]
  P --> G{install or first start:<br/>time GPU and CPU}
  G -->|faster| GPU[gpu/libparakeet.so<br/>CUDA or Vulkan]
  G -->|faster| CPU[cpu/libparakeet.so]
```

- **Parakeet TDT 0.6B v3** (default) — NVIDIA's model, run by
  [parakeet.cpp](https://github.com/mudler/parakeet.cpp) (MIT, on ggml). 25
  European languages, found by itself. Provider `auto` picks the f16 model
  (1.4 GB) when the GPU copy is CUDA, else q8_0 (940 MB). `install.sh` runs
  `fluidsiren --prepare`, which downloads it to
  `~/.local/share/fluidsiren/models/` and times GPU against CPU, so the first
  dictation does not wait. The GPU engine (CUDA or Vulkan) is chosen when
  `install.sh` builds it (recorded in `parakeet/gpu/backend`); run the installer
  again after changing the GPU. Model licence: CC-BY-4.0
  ([model card](https://huggingface.co/nvidia/parakeet-tdt-0.6b-v3)).
  On one short word v3 can guess Russian: "test" came out as "Эмокс.". So with
  a Latin-alphabet `language` (the default is `en`) the decoder skips Cyrillic
  and Greek ([patch](patches/parakeet-latin-only.patch)). On 800 one-word English
  clips with half a second of silence on each side (2026-12-23, f16, CUDA),
  Russian or Greek results went from 41 to 0 and right words from 643 to 662.
- **Whisper** — `whisper.cpp`; 99 languages; set `language` for non-English.
- If parakeet.cpp cannot load, the app falls back to the older English-only
  Parakeet v2 (sherpa-onnx, CPU), then to Whisper.

### GPU memory

```mermaid
stateDiagram-v2
  [*] --> Loaded: app starts
  Loaded --> Unloaded: 60 s idle, helper process ends
  Unloaded --> Loading: hotkey pressed, recording starts
  Loading --> Loaded: about 1 s, while you speak
```

The model runs in a helper process ([`src/worker.rs`](src/worker.rs)). Ending it
frees all its GPU memory. If the helper fails, for example because the GPU is
full, that dictation runs on the CPU. Set the time with `unload_after_secs`.

Measured 2026-12-23, Parakeet v3 f16 on an RTX 5090. The work buffer grows with
the longest clip and stays that size until the helper ends:

| State | GPU memory |
|---|---|
| Loaded, after a 10 s clip | 2.1 GB |
| Loaded, after a 1 min clip | 2.5 GB |
| Loaded, after a 4 min clip | 4.4 GB |
| Model freed without ending the process | 0.6 GB |
| Helper ended | 0 |

On install (or first start) the app runs `fluidsiren --time-parakeet gpu|cpu` in child
processes, keeps the faster copy, and stores the choice in
`~/.local/share/fluidsiren/parakeet-device.txt` (redone when the model or GPU
library changes; delete the file to redo it).

Measured 2026-12-20 on 80 LibriSpeech test-clean clips (English) and 80 FLEURS
clips (Spanish); word errors after lowercasing and removing punctuation; time
per clip with the model loaded:

| Setup | English errors | Spanish errors | Median time (en / es) |
|---|---|---|---|
| Parakeet v3 q8_0, CUDA (RTX 5090) | 1.4% | 3.2% | 19 / 22 ms |
| Parakeet v3 f16, Vulkan (RTX 5090) | 1.4% | 3.2% | 34 / 36 ms |
| Parakeet v3 q8_0, Vulkan (Radeon 890M, Ryzen AI 9 HX 370) | 1.4% | 3.2% | 137 / 187 ms |
| Parakeet v3 q8_0, CPU (Ryzen AI 9 HX 370) | 1.4% | 3.2% | 316 / 526 ms |
| Parakeet v3 q8_0, CPU (Ryzen 9 9950X3D) | 1.4% | 3.2% | 165 / 279 ms |
| Parakeet v3 q8_0, Vulkan (Radeon 610M, 2 CUs) | 1.4% | 3.2% | 501 / 784 ms |
| Parakeet v2 q8_0 (English only), CPU (9950X3D) | 1.1% | — | 196 ms |
| Whisper large-v3-turbo-q5_0, CUDA, `language` set | 1.4% | 2.8% | — |

The f16 model (1.4 GB) gave the same errors (±0.05%). It was faster only on
the RTX 5090: 36 ms against 71 ms for q8_0 with Vulkan (Spanish), 17 ms
against 19 ms with CUDA. On the Radeon 890M and the CPUs, q8_0 was as fast or
faster, so `auto` uses f16 only on CUDA. Timing the installed app on the 890M
(8 s clip, 2026-12-20): q8_0 109 ms, f16 129 ms on the GPU; 315 / 297 ms on the
CPU. On the weak Radeon 610M the GPU is slower than
the CPU, which is why the app times both.

Earlier (2026-12-19, a different 80-clip English set): Whisper turbo 3.4% and
92 ms on CUDA, 3.7 s on CPU; sherpa-onnx Parakeet v2 3.0% and 259 ms on CPU.

Known issue: on NVIDIA's Vulkan driver, a process that used parakeet.cpp
sometimes segfaults while exiting (after all work is done). NVIDIA machines
use the CUDA copy, which does not.

The transcriber is a small pluggable trait (`asr::Transcriber`). Build without
the sherpa-onnx fallback (smaller binary) via
`cargo build --release --no-default-features`.

## License

GPL-3.0-only. parakeet.cpp is MIT. The Parakeet model weights are CC-BY-4.0
(NVIDIA).
