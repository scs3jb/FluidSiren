#!/usr/bin/env bash
# Pick FluidSiren's inference backend for this machine.
#
#   scripts/backend.sh                 # print cpu | cuda | vulkan
#   scripts/backend.sh --verify <bin>  # check <bin> links what this machine needs
#   scripts/backend.sh --nvcc          # print the nvcc path, if any
#   scripts/backend.sh --parakeet      # print cuda | vulkan | none: the GPU
#                                      # copy of parakeet.cpp to build
#
# Rules (measured 2026-12-19, see README "Speech models"):
#   NVIDIA card            -> cuda   (falls back to vulkan, then cpu, if the
#                                     CUDA toolkit is missing)
#   AMD card, >= 4 GiB VRAM -> vulkan (smaller AMD GPUs are integrated ones; the
#                                     Radeon 610M took 9 s a clip, CPU Parakeet 0.26 s)
#   anything else          -> cpu    (the app then defaults to Parakeet)
# Parakeet (--parakeet) builds a GPU copy for any GPU, built-in ones too: the
# app times it against the CPU copy on first start and keeps the faster
# (Radeon 890M: 125 ms GPU, 338 ms CPU; Radeon 610M: slower than CPU).
#   NVIDIA card with CUDA toolkit -> cuda
#   any GPU, glslc and libvulkan.so -> vulkan
#   else                           -> none (CPU copy only)
# FLUIDSIREN_BACKEND=cpu|cuda|vulkan skips detection.
# FLUIDSIREN_SYSFS and FLUIDSIREN_TOOLS (a PATH) exist for scripts/test-backend.sh.
set -euo pipefail

sysfs="${FLUIDSIREN_SYSFS:-/sys}"
[[ -n "${FLUIDSIREN_TOOLS:-}" ]] && PATH="$FLUIDSIREN_TOOLS"
min_amd_vram=$((4 << 30))

# nvcc on PATH, or in a standard CUDA folder (not searched under test).
cuda_nvcc() {
    command -v nvcc 2>/dev/null && return
    [[ -n "${FLUIDSIREN_TOOLS:-}" ]] && return 1
    local n
    for n in /opt/cuda/bin/nvcc /usr/local/cuda/bin/nvcc; do
        [[ -x "$n" ]] && { echo "$n"; return; }
    done
    return 1
}
have_cuda_toolkit() { cuda_nvcc >/dev/null; }
have_vulkan_toolkit() {
    command -v glslc >/dev/null 2>&1 && [[ -f "${FLUIDSIREN_VULKAN_H:-/usr/include/vulkan/vulkan.h}" ]]
}

# Enough to build parakeet.cpp for Vulkan: glslc and the loader to link
# against. build-parakeet.sh fetches the headers it lacks.
have_vulkan_loader() {
    command -v glslc >/dev/null 2>&1 || return 1
    [[ -n "${FLUIDSIREN_TOOLS:-}" ]] && return 0   # under test: glslc is enough
    local l
    for l in /usr/lib/libvulkan.so /usr/lib64/libvulkan.so /usr/lib/x86_64-linux-gnu/libvulkan.so; do
        [[ -e "$l" ]] && return 0
    done
    return 1
}

detect() {
    local nvidia=0 amd=0 d class vendor vram
    for d in "$sysfs"/bus/pci/devices/*; do
        [[ -r "$d/class" && -r "$d/vendor" ]] || continue
        class="$(<"$d/class")" vendor="$(<"$d/vendor")"
        [[ "$class" == 0x03* ]] || continue          # display controllers only
        case "$vendor" in
            0x10de) nvidia=1 ;;
            0x1002)
                vram=0
                [[ -r "$d/mem_info_vram_total" ]] && vram="$(<"$d/mem_info_vram_total")"
                (( vram >= min_amd_vram )) && amd=1 ;;
        esac
    done
    if (( nvidia )); then
        if have_cuda_toolkit; then echo cuda; return; fi
        echo "warning: NVIDIA card found but no CUDA toolkit (nvcc); install it for the CUDA build" >&2
        if have_vulkan_toolkit; then echo vulkan; return; fi
    elif (( amd )); then
        if have_vulkan_toolkit; then echo vulkan; return; fi
        echo "warning: AMD card found but no Vulkan build tools (glslc, vulkan headers)" >&2
    fi
    echo cpu
}

# Print the GPU copy of parakeet.cpp to build: cuda, vulkan or none.
detect_parakeet() {
    local nvidia=0 gpu=0 d class vendor
    for d in "$sysfs"/bus/pci/devices/*; do
        [[ -r "$d/class" && -r "$d/vendor" ]] || continue
        class="$(<"$d/class")" vendor="$(<"$d/vendor")"
        [[ "$class" == 0x03* ]] || continue
        gpu=1
        [[ "$vendor" == 0x10de ]] && nvidia=1
    done
    if (( nvidia )) && have_cuda_toolkit; then echo cuda
    elif (( gpu )) && have_vulkan_loader; then echo vulkan
    else echo none
    fi
}

if [[ "${1:-}" == "--parakeet" ]]; then
    detect_parakeet
    exit
fi

backend="${FLUIDSIREN_BACKEND:-}"
if [[ -z "$backend" ]]; then backend="$(detect)"; fi
case "$backend" in cpu|cuda|vulkan) ;; *) echo "unknown backend '$backend'" >&2; exit 2 ;; esac

if [[ "${1:-}" == "--nvcc" ]]; then
    cuda_nvcc
    exit
fi
if [[ "${1:-}" == "--verify" ]]; then
    bin="${2:?usage: backend.sh --verify <binary>}"
    libs="$(ldd "$bin")"
    has() { grep -q "$1" <<<"$libs"; }
    case "$backend" in
        cuda)   has libcudart && ok=1 || ok=0 ;;
        vulkan) has libvulkan && ! has libcudart && ok=1 || ok=0 ;;
        cpu)    ! has libcudart && ! has libvulkan && ok=1 || ok=0 ;;
    esac
    if (( ok )); then echo "$bin: $backend build, as expected"; exit 0; fi
    echo "$bin is not a $backend build (wrong features?)" >&2
    exit 1
fi
echo "$backend"
