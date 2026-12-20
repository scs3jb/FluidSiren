# Speech model: fast, accurate, many languages, any GPU

Summary:

- You asked for the most accurate, fastest model that runs on NVIDIA, AMD (Vulkan), Intel Xe and CPU, with languages other than English.
- My pick: **Parakeet TDT 0.6B v3**, run through **parakeet.cpp**. It uses ggml, the same library under whisper.cpp, so one Vulkan build covers AMD, Intel and NVIDIA, with CUDA and CPU builds too.
- It covers 25 European languages. Whisper turbo stays as the choice for any other language.
- Today's Parakeet (v2, English only) runs through sherpa-onnx, which has no Vulkan. That is why it is CPU only now.
- Nothing is built yet. Questions M1 to M3 below decide the scope.

Contents: [Options](#options) · [Plan](#plan) (M1, M2) · [Testing](#testing) (M3)

## Options

```mermaid
flowchart LR
  A[FluidSiren] --> P[parakeet.cpp<br/>Parakeet v3]
  A --> W[whisper.cpp<br/>Whisper turbo]
  P --> G[ggml]
  W --> G
  G --> V[Vulkan:<br/>AMD, Intel Xe, NVIDIA]
  G --> C[CUDA: NVIDIA]
  G --> CPU[CPU fallback]
```

| Model | Runtime | Languages | Vulkan | Notes |
|---|---|---|---|---|
| **Parakeet TDT 0.6B v3** | [parakeet.cpp](https://github.com/mudler/parakeet.cpp) (MIT, ggml) | 25 European | Yes | Same model family as today's v2, which scored 3.0% word errors in our test ([README](../../README.md#speech-models)). v2 is 6.05 on the [Open ASR board](https://huggingface.co/datasets/hf-audio/open-asr-leaderboard). Output matches NVIDIA's own code. |
| Whisper large-v3-turbo | whisper.cpp (in use now) | 99 | Yes | 3.4% in our test, 65 ms per clip on the RTX 5090 with Vulkan, but ~9 s on the Radeon 610M iGPU ([README](../../README.md#speech-models)). |
| Qwen3-ASR 0.6B / 1.7B | llama.cpp ([PR #19441](https://github.com/ggml-org/llama.cpp/pull/19441)) | 52 | Yes, with a bug | 1.7B is 5.76 on the board, ahead of Parakeet v2. One team measured 0.59 s / 1.07 s per clip on a Radeon 8060S ([fornax #168](https://github.com/liberation-data/fornax/pull/168)). Vulkan returns empty text on audio over ~2 min ([#21847](https://github.com/ggml-org/llama.cpp/issues/21847)). It is an LLM-style model, so slower than Parakeet. |

Known parakeet.cpp risks:
- The authors do not test GPU builds in CI ([README](https://github.com/mudler/parakeet.cpp)).
- Vulkan issues: [#62](https://github.com/mudler/parakeet.cpp/issues/62) (device fails to start when the GPU has no bf16), [#101](https://github.com/mudler/parakeet.cpp/issues/101) (one step falls back to CPU).
- No Rust bindings. It has a C API (`parakeet_capi.h`), so I would write a small binding.

## Plan

What I will build:
- A `parakeet.cpp` provider behind the existing `Transcriber` trait, with Parakeet v3 (q8_0 GGUF) as the new default on every build.
- One Vulkan build for AMD and Intel, a CUDA build for NVIDIA, and a CPU build. `scripts/backend.sh` picks one per machine; if the GPU fails at start, fall back to CPU.
- A language setting (auto, or a fixed language) if parakeet.cpp offers one for v3. Its README does not say.
- Run the 80-clip test on each machine and put the numbers in the README.

What I will not build:
- Qwen3-ASR. I would add it only if Parakeet v3 misses your language.
- Removing Whisper. It stays for languages Parakeet lacks.
- Removing the sherpa-onnx path in this change. I would remove it once the new path proves itself.

- **M1.** Which languages do you dictate in? Parakeet v3 covers 25 European languages (English, German, French, Spanish, Italian, Dutch, Polish and more); any other language means Whisper or Qwen3-ASR.
Default: English plus European languages, so Parakeet v3.
**Answer:** English mostly; Spanish would be good. (Jacob, 2026-12-20, in chat)

| Build | Runs on | Model |
|---|---|---|
| Vulkan | AMD, Intel Xe, NVIDIA | Parakeet v3 |
| CUDA | NVIDIA | Parakeet v3 |
| CPU | any | Parakeet v3 |

- **M2.** Build the plan in the table above and the lists before it?
Default: yes.
**Answer:** Yes. (Jacob, 2026-12-20, in chat)

## Testing

| Machine | GPU | How I test |
|---|---|---|
| galactus-linux | RTX 5090 (CUDA and Vulkan), Radeon iGPU, CPU | I run the 80 clips. |
| radd-surfer | Intel Xe (Panther Lake) | Over ssh, `--file` mode, no window. |
| AMD laptop | Radeon | Not known to me yet. |

- **M3.** Which machine is the AMD laptop, and may I ssh to it to run the 80-clip test in `--file` mode (no mic, no window, no typing)?
Default: you name it, I test over ssh.
**Answer:** poco-pc, for example, but it is offline. The AMD machines are Ryzen. (Jacob, 2026-12-20, in chat)
