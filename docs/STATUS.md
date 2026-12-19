# Status

## Done (2026-12-19)

- [x] `scripts/install.sh` picks the build (`scripts/backend.sh`): NVIDIA -> cuda,
      AMD card (4 GiB+ VRAM) -> vulkan, else cpu. Default model follows the build
      (GPU: Whisper turbo q5_0; CPU: Parakeet). `.claude-build` and the
      `/jb:build-install` skill use it, and VERIFY checks the linked GPU library.

- [x] Dictation too slow on Whisper medium. Benchmarked 80 real clips (README
      "Speech models"). Installed the CUDA build (`scripts/install.sh cuda`) and set
      `whisper_model = "large-v3-turbo-q5_0"`: 99 ms per clip on the RTX 5090.
- [x] CPU threads: one per physical core (`src/asr.rs` `cpu_threads`), for Whisper
      and Parakeet. Was 4 (Whisper) and every logical core (Parakeet).
- [x] Vulkan build crashed at exit (SIGSEGV in `whisper_free_state`): `shutdown()`
      now waits up to 5 s for the engine thread (`src/engine.rs`).
- [x] A cut-short Parakeet extract looked like a ready model and aborted every
      launch: extract to a staging folder, then move (`src/parakeet.rs`).

## Open

- [ ] Old app (pid 3081373, CPU build from 2026-12-14) segfaulted at 2026-12-19
      23:35:40 in `dlopen` while opening the mic (`snd_pcm_open` -> PipeWire).
      No system package changed under it (pacman.log). Suspect, unproven:
      `scripts/install.sh:92` rewrites `~/.local/lib/fluidsiren/*.so` in place
      with `cp -f` while the app has them loaded (installs at 02:42 and 02:45).
      Core dump kept: `coredumpctl info 3081373`.

## Not verified

- Real hotkey dictation with the new build (pid 585020, CUDA, started 23:35:40).
- Tray Quit with the crash fix (proven only in `--file` mode on the Nvidia card).
- Vulkan on a real AMD card. The Radeon 610M iGPU took 9 s per clip, slower than CPU.
- Thread count on radd-surfer (different CPU).
