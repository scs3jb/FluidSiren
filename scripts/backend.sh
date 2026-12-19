#!/usr/bin/env bash
# Pick FluidSiren's inference backend for this machine.
#
#   scripts/backend.sh                 # print cpu | cuda | vulkan
#   scripts/backend.sh --verify <bin>  # check <bin> links what this machine needs
#   scripts/backend.sh --nvcc          # print the nvcc path, if any
#
# Rules (measured 2026-12-19, see README "Speech models"):
#   NVIDIA card            -> cuda   (falls back to vulkan, then cpu, if the
#                                     CUDA toolkit is missing)
#   AMD card, >= 4 GiB VRAM -> vulkan (smaller AMD GPUs are integrated ones; the
#                                     Radeon 610M took 9 s a clip, CPU Parakeet 0.26 s)
#   anything else          -> cpu    (the app then defaults to Parakeet)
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
