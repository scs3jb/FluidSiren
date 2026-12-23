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

- [x] Speech model "auto" (default): best model for the machine. NVIDIA -> v3
      f16 on CUDA; AMD -> v3 on Vulkan (q8_0 or f16, whichever tests better on
      the AMD laptop); Intel Xe / CPU -> v3, GPU or CPU by timing. Settings shows
      what auto chose and hides the Whisper boxes unless whisper is picked.
      (Jacob, 2026-12-20)
- [x] First run was ~17 s (model download + GPU/CPU timing on the first
      dictation). Installer downloads the model and runs the timing; the app
      loads a new model when Settings is saved, not at the next dictation.
- [x] Remove "uh"/"um" fillers from transcripts (Jacob, 2026-12-20).
- [x] Remove more fillers: "um" with no comma after it, "ah", "er", "eh"
      (Jacob, 2026-12-23). `src/fillers.rs`.
- [x] Remove words said twice by mistake: "the um the um the" (Jacob,
      2026-12-23). `src/fillers.rs`.
- [x] Free the GPU memory when idle; it held up to 8 GB (Jacob, 2026-12-23).
      `src/worker.rs`; numbers in README "GPU memory".
- [x] `install.sh` leaves a working app (Jacob, 2026-12-23): one install and one
      model download at a time, the old default Whisper `base.en` moves to
      `auto`, and the app restarts or starts (`scripts/restart-app.sh`).
- [x] Short words came out in Russian letters: "test" gave "Эмокс." (Jacob,
      2026-12-23). `patches/parakeet-latin-only.patch`; test
      `short_words_stay_in_latin_letters`; numbers in README "Speech models".
- [x] Settings "numbers as digits" and "dates as digits", on by default; off
      writes them in words (Jacob, 2026-12-22). `src/numbers.rs`.

## Not verified

- Idle unload on Vulkan (AMD laptop). On CUDA it works in the tray app with a
  real hotkey and mic (Jacob, 2026-12-23).
- The two number and date checkboxes in the Settings window (needs a person; all
  four on/off pairs were checked with `--file` on synthetic speech).
- Settings window with the new "auto" option and the hidden Whisper boxes
  (needs a person; automated tests open no windows).
- Loading a model the moment Settings saves (tray app only; `--file` runs and
  the installer's `--prepare` were checked).
- `install.sh --prepare` on the AMD laptop.

- Parakeet on Intel Xe: tested on the Intel laptop (Arc B390, Core Ultra X7
  368H) on 2026-12-23. `--time-parakeet` (8 s clip, q8_0): Vulkan 92 ms, CPU
  390 ms, so "auto" uses the GPU. `--file` gives the right text. The
  tray app works there with a real hotkey and mic.
- Parakeet in the tray app with a real hotkey and mic (only `--file` mode and
  tests ran). Jacob's config says `provider = "whisper"`, so he must pick
  parakeet in Settings first.
- Full installer run on the AMD laptop (only the Vulkan library build was run there).

- Tray Quit with the crash fix (proven only in `--file` mode on the Nvidia card).
- Vulkan on a real AMD card. The Radeon 610M iGPU took 9 s per clip, slower than CPU.
- Thread count on the Intel laptop (different CPU).
