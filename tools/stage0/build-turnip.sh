#!/usr/bin/env bash
# Build Mesa Turnip (Vulkan, KGSL backend) for Android arm64 from a pinned upstream Mesa commit and
# place it in app-shell/src/main/jniLibs/arm64-v8a/libvulkan_freedreno.so, where the Stage 0
# `vulkan_turnip` probe loads it as a direct ICD (PSW-02, GPU ladder rung L1).
#
# Clang rejects a few implicit narrowing initialisers that upstream builds with GCC accept, hence
# -Wno-c++11-narrowing in the cross file.
#
# Host requirements: Android NDK r27, Homebrew bison >= 3 and pkg-config. Python build tools
# (meson, ninja, mako, pyyaml, packaging) go into a private venv under .cache/, and Khronos'
# prebuilt glslangValidator is unpacked next to it; nothing is installed system-wide.
#
# Usage: tools/stage0/build-turnip.sh [mesa-commit]
set -euo pipefail

MESA_COMMIT="${1:-aef7195d4f0eb45087c1d3c2baa596595efe6d96}"
ROOT="$(cd "$(dirname "$0")/../.." && pwd)"
CACHE="$ROOT/tools/stage0/.cache/turnip"
OUT="$ROOT/app-shell/src/main/jniLibs/arm64-v8a/libvulkan_freedreno.so"
NDK="${ANDROID_NDK_HOME:-$HOME/Library/Android/sdk/ndk/27.3.13750724}"
TOOLCHAIN="$NDK/toolchains/llvm/prebuilt/darwin-x86_64/bin"
API=35

mkdir -p "$CACHE"
cd "$CACHE"

if [[ ! -d venv ]]; then
  python3 -m venv venv
  venv/bin/pip install --quiet meson ninja mako pyyaml packaging
fi
if [[ ! -x glslang-bin/glslangValidator ]]; then
  curl -fSL --max-time 300 -o glslang.zip \
    "https://github.com/KhronosGroup/glslang/releases/download/16.7.0/glslang-16.7.0-macos-universal-release.zip"
  rm -rf glslang glslang-bin && mkdir glslang glslang-bin && (cd glslang && unzip -q ../glslang.zip) && rm glslang.zip
  # The archive layout and tool name vary between releases; Mesa looks for `glslangValidator`.
  TOOL="$(find "$CACHE/glslang" -type f \( -name glslang -o -name glslangValidator \) -perm +111 | head -n 1)"
  [[ -n "$TOOL" ]] || { echo "glslang binary not found in archive" >&2; exit 1; }
  ln -sf "$TOOL" glslang-bin/glslangValidator
fi
export PATH="$CACHE/venv/bin:$CACHE/glslang-bin:/opt/homebrew/opt/bison/bin:$PATH"

SRC="$CACHE/mesa-$MESA_COMMIT"
if [[ ! -d "$SRC" ]]; then
  echo "downloading mesa $MESA_COMMIT"
  curl -fSL --max-time 900 -o mesa.tar.gz \
    "https://gitlab.freedesktop.org/mesa/mesa/-/archive/$MESA_COMMIT/mesa-$MESA_COMMIT.tar.gz"
  tar xzf mesa.tar.gz
  rm mesa.tar.gz
fi

cat > android-aarch64.ini <<CROSS
[binaries]
ar = '$TOOLCHAIN/llvm-ar'
c = ['$TOOLCHAIN/aarch64-linux-android$API-clang']
cpp = ['$TOOLCHAIN/aarch64-linux-android$API-clang++', '-fno-exceptions', '-fno-unwind-tables', '-fno-asynchronous-unwind-tables', '-static-libstdc++', '-Wno-c++11-narrowing']
c_ld = 'lld'
cpp_ld = 'lld'
strip = '$TOOLCHAIN/llvm-strip'
pkg-config = ['env', 'PKG_CONFIG_LIBDIR=$CACHE/empty-pkgconfig', '$(command -v pkg-config)']

[host_machine]
system = 'android'
cpu_family = 'aarch64'
cpu = 'armv8'
endian = 'little'
CROSS
mkdir -p empty-pkgconfig

BUILD="$CACHE/build-$MESA_COMMIT"
if [[ ! -f "$BUILD/build.ninja" ]]; then
  meson setup "$BUILD" "$SRC" \
    --cross-file "$CACHE/android-aarch64.ini" \
    -Dbuildtype=release \
    -Dplatforms=android \
    -Dplatform-sdk-version=$API \
    -Dandroid-stub=true \
    -Dgallium-drivers= \
    -Dvulkan-drivers=freedreno \
    -Dfreedreno-kmds=kgsl \
    -Degl=disabled -Dgbm=disabled -Dglx=disabled -Dopengl=false -Dgles1=disabled -Dgles2=disabled \
    -Dllvm=disabled -Dzstd=disabled \
    -Db_lto=false
fi
ninja -C "$BUILD" src/freedreno/vulkan/libvulkan_freedreno.so

"$TOOLCHAIN/llvm-strip" -o "$OUT" "$BUILD/src/freedreno/vulkan/libvulkan_freedreno.so"
echo "Turnip ICD (mesa $MESA_COMMIT) -> $OUT"
shasum -a 256 "$OUT"
