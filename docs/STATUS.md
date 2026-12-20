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

- [x] Faster, multilingual speech model on Vulkan (AMD, Intel Xe), CUDA and CPU
      (2026-12-20). Parakeet v3 via parakeet.cpp is the default: CUDA 19 ms,
      Radeon 890M 137 ms, CPU 165-316 ms per clip; English 1.4%, Spanish 3.2%
      word errors. Results: README "Speech models"; review:
      `docs/reviews/2026-12-20-speech-model.md`.

- [x] Old app (pid 3081373, CPU build from 2026-12-14) segfaulted at 2026-12-19
      23:35:40 in `dlopen` while opening the mic. No system package changed under
      it (pacman.log). Cause unproven. Main suspect fixed: `install.sh` rewrote
      `~/.local/lib/fluidsiren/*.so` in place (`cp -f`) under the running app. It
      now renames new files into place (`scripts/replace-files.sh`, test:
      `scripts/test-replace-files.sh`). Checked on the live app: its libs show
      "(deleted)", new paths have new inodes, app kept running.
      Core dump kept: `coredumpctl info 3081373`.

## Not verified

- Parakeet on Intel Xe (the Intel laptop was offline on 2026-12-20).
- Parakeet in the tray app with a real hotkey and mic (only `--file` mode and
  tests ran). Jacob's config says `provider = "whisper"`, so he must pick
  parakeet in Settings first.
- Full installer run on the AMD laptop (only the Vulkan library build was run there).

- Tray Quit with the crash fix (proven only in `--file` mode on the Nvidia card).
- Vulkan on a real AMD card. The Radeon 610M iGPU took 9 s per clip, slower than CPU.
- Thread count on the Intel laptop (different CPU).
