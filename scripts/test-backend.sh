#!/usr/bin/env bash
# Tests for scripts/backend.sh on fake hardware: bash scripts/test-backend.sh
set -euo pipefail
here="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
tmp="$(mktemp -d)"
trap 'rm -rf "$tmp"' EXIT
fails=0

# gpu <sysfs> <slot> <class> <vendor> [vram bytes]
gpu() {
    local d="$1/bus/pci/devices/$2"
    mkdir -p "$d"
    echo "$3" >"$d/class"
    echo "$4" >"$d/vendor"
    [[ -n "${5:-}" ]] && echo "$5" >"$d/mem_info_vram_total"
    return 0
}

# expect <want> <name> <tools: none|cuda|vulkan|both> <gpu specs...>
expect() {
    local want="$1" name="$2" tools="$3"; shift 3
    local sys="$tmp/$name/sys" bin="$tmp/$name/bin" hdr="$tmp/$name/vulkan.h"
    mkdir -p "$sys/bus/pci/devices" "$bin"
    [[ "$tools" == cuda || "$tools" == both ]] && touch "$bin/nvcc" && chmod +x "$bin/nvcc"
    if [[ "$tools" == vulkan || "$tools" == both ]]; then
        touch "$bin/glslc" "$hdr"
        chmod +x "$bin/glslc"
    fi
    local i=0 spec
    for spec in "$@"; do
        # shellcheck disable=SC2086
        gpu "$sys" "0000:0$i:00.0" $spec
        i=$((i + 1))
    done
    local got
    got="$(FLUIDSIREN_SYSFS="$sys" FLUIDSIREN_TOOLS="$bin" FLUIDSIREN_VULKAN_H="$hdr" \
        bash "$here/backend.sh" ${MODE:-} 2>/dev/null)"
    if [[ "$got" == "$want" ]]; then
        echo "ok   $name -> $got"
    else
        echo "FAIL $name: want $want, got $got"
        fails=$((fails + 1))
    fi
}

nvidia="0x030000 0x10de"
amd_card="0x030000 0x1002 $((16 << 30))"
amd_igpu="0x030000 0x1002 $((2 << 30))"
intel="0x030000 0x8086"
nvidia_audio="0x040300 0x10de"

expect cuda   nvidia-with-cuda           both   "$nvidia"
expect vulkan nvidia-no-cuda-has-vulkan  vulkan "$nvidia"
expect cpu    nvidia-no-toolkits         none   "$nvidia"
expect vulkan amd-card                   both   "$amd_card"
expect cpu    amd-card-no-vulkan-tools   cuda   "$amd_card"
expect cpu    amd-igpu-only              both   "$amd_igpu"
expect cuda   nvidia-and-amd-igpu        both   "$amd_igpu" "$nvidia"
expect cpu    intel-only                 both   "$intel"
expect cpu    nvidia-audio-not-a-gpu     both   "$nvidia_audio"

# Parakeet's GPU copy: any GPU with build tools, built-in GPUs included.
MODE=--parakeet expect cuda   pk-nvidia-with-cuda    both   "$nvidia"
MODE=--parakeet expect vulkan pk-nvidia-no-cuda      vulkan "$nvidia"
MODE=--parakeet expect vulkan pk-amd-igpu            both   "$amd_igpu"
MODE=--parakeet expect vulkan pk-intel-only          vulkan "$intel"
MODE=--parakeet expect none   pk-intel-no-tools      none   "$intel"
MODE=--parakeet expect none   pk-no-gpu              both   "$nvidia_audio"
MODE=--parakeet expect cuda   pk-nvidia-and-igpu     both   "$amd_igpu" "$nvidia"
expect cpu    no-gpu                     both

# Forcing a backend skips detection.
got="$(FLUIDSIREN_BACKEND=vulkan FLUIDSIREN_SYSFS="$tmp/none" bash "$here/backend.sh")"
[[ "$got" == vulkan ]] && echo "ok   forced -> vulkan" || { echo "FAIL forced: got $got"; fails=$((fails + 1)); }

(( fails == 0 )) || { echo "$fails failed"; exit 1; }
echo "all passed"
