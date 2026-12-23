#!/usr/bin/env bash
# Build parakeet.cpp (the Parakeet speech engine, on ggml) as a self-contained
# shared library that FluidSiren loads at runtime.
#
#   scripts/build-parakeet.sh cpu|vulkan|cuda [out-dir]
#
# Output: <out-dir>/libparakeet.so (default target/parakeet/<gpu|cpu>/). ggml
# is linked in statically and its symbols are hidden, so the GPU and the CPU
# copy can both be loaded in one process, next to whisper.cpp's own ggml.
# Vulkan needs glslc and the Vulkan loader (libvulkan.so). The Vulkan and
# SPIR-V headers are fetched into the build folder when the system has none.
set -euo pipefail

backend="${1:?usage: build-parakeet.sh cpu|vulkan|cuda [out-dir]}"
here="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
kind=gpu; [[ "$backend" == cpu ]] && kind=cpu
out="${2:-$here/target/parakeet/$kind}"

# Pinned upstream commit (2026-11-25). Bump on purpose, then rerun the tests in
# README "Speech models".
repo=https://github.com/mudler/parakeet.cpp
commit=01abde80dd018570f7590bf59fcb46a495e8c0c2
spirv_repo=https://github.com/KhronosGroup/SPIRV-Headers
spirv_tag=vulkan-sdk-1.4.363.0
vkh_repo=https://github.com/KhronosGroup/Vulkan-Headers

work="$here/target/parakeet-build"
src="$work/src"
mkdir -p "$work"

if [[ "$(git -C "$src" rev-parse HEAD 2>/dev/null)" != "$commit" ]]; then
    rm -rf "$src"
    git init -q "$src"
    git -C "$src" remote add origin "$repo"
    git -C "$src" fetch -q --depth 1 origin "$commit"
    git -C "$src" checkout -q FETCH_HEAD
    git -C "$src" submodule update -q --init --depth 1 third_party/ggml
    rm -f "$work/applied.patch"
fi

# Our change: a call that writes only Latin letters. Applied again only when the
# patch changes, so an unchanged build stays quick.
patch="$here/patches/parakeet-latin-only.patch"
if ! cmp -s "$patch" "$work/applied.patch"; then
    git -C "$src" checkout -q -- src include
    git -C "$src" apply "$patch"
    cp "$patch" "$work/applied.patch"
fi

flags=(
    -DCMAKE_BUILD_TYPE=Release
    -DGGML_NATIVE=OFF                       # portable: runs on any x86-64 with AVX2
    -DBUILD_SHARED_LIBS=OFF                 # ggml inside libparakeet.so
    -DCMAKE_POSITION_INDEPENDENT_CODE=ON
    "-DCMAKE_SHARED_LINKER_FLAGS=-Wl,--exclude-libs,ALL"   # hide ggml's symbols
    -DPARAKEET_SHARED=ON
    -DPARAKEET_BUILD_CLI=OFF
    -DPARAKEET_BUILD_SERVER=OFF
    -DPARAKEET_WITH_CED=OFF
    -DPARAKEET_WITH_VOICEDETECT=OFF
)
cxxflags=""
case "$backend" in
    cpu) ;;
    vulkan)
        flags+=(-DPARAKEET_GGML_VULKAN=ON)
        if [[ ! -f /usr/include/vulkan/vulkan.h ]]; then
            vkh="$work/vulkan-headers"
            if [[ ! -f "$vkh/include/vulkan/vulkan.h" ]]; then
                rm -rf "$vkh"
                git clone -q --depth 1 --branch "$spirv_tag" "$vkh_repo" "$vkh"
            fi
            flags+=("-DVulkan_INCLUDE_DIR=$vkh/include")
            cxxflags="-I$vkh/include"
        fi
        if [[ ! -f /usr/include/spirv/unified1/spirv.hpp ]]; then
            spirv="$work/spirv-headers"
            if [[ ! -f "$spirv/include/spirv/unified1/spirv.hpp" ]]; then
                rm -rf "$spirv"
                git clone -q --depth 1 --branch "$spirv_tag" "$spirv_repo" "$spirv"
            fi
            flags+=("-DSPIRV-Headers_DIR=$work/spirv-cmake")
            mkdir -p "$work/spirv-cmake"
            # A minimal package file: ggml only needs the include folder.
            cat > "$work/spirv-cmake/SPIRV-HeadersConfig.cmake" <<EOF
add_library(SPIRV-Headers::SPIRV-Headers INTERFACE IMPORTED)
set_target_properties(SPIRV-Headers::SPIRV-Headers PROPERTIES
    INTERFACE_INCLUDE_DIRECTORIES "$spirv/include")
EOF
            cxxflags="$cxxflags -I$spirv/include"
        fi ;;
    cuda)
        nvcc="${CUDACXX:-$(command -v nvcc || bash "$here/scripts/backend.sh" --nvcc)}"
        flags+=(-DPARAKEET_GGML_CUDA=ON "-DCMAKE_CUDA_COMPILER=$nvcc"
                "-DCMAKE_CUDA_ARCHITECTURES=${CUDA_ARCHITECTURES:-native}") ;;
    *) echo "unknown backend '$backend' (use cpu, vulkan or cuda)" >&2; exit 2 ;;
esac

build="$work/build-$backend"
echo "==> Building parakeet.cpp ($backend) …"
cmake -S "$src" -B "$build" "${flags[@]}" ${cxxflags:+"-DCMAKE_CXX_FLAGS=$cxxflags"} >/dev/null
cmake --build "$build" -j "$(nproc)" --target parakeet >/dev/null

lib="$build/libparakeet.so"
if ldd "$lib" | grep -q libggml; then
    echo "!!  $lib links a shared ggml; expected it built in" >&2; exit 1
fi
if nm -D --defined-only "$lib" | grep -q ' ggml_'; then
    echo "!!  $lib exports ggml symbols; expected them hidden" >&2; exit 1
fi
mkdir -p "$out"
# The app reads `backend` to pick the model for this GPU engine.
printf '%s\n' "$backend" > "$work/backend"
bash "$here/scripts/replace-files.sh" "$out" "$lib" "$work/backend"
echo "==> $out/libparakeet.so ($backend)"
