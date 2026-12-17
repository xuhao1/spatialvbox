#!/usr/bin/env bash
# Runs cargo for the Android target with the same NDK compilers Gradle uses, for quick
# cross-compile checks without a Gradle round trip.
#   tools/stage4/cargo-android.sh <crate-dir> [cargo args...]     e.g. display-core/rust check
set -euo pipefail
ROOT="$(cd "$(dirname "$0")/../.." && pwd)"
CRATE="$1"; shift
NDK="${ANDROID_NDK_HOME:-$HOME/Library/Android/sdk/ndk/27.3.13750724}"
BIN="$NDK/toolchains/llvm/prebuilt/darwin-x86_64/bin"
export PATH="$HOME/.cargo/bin:$PATH"
export CARGO_TARGET_AARCH64_LINUX_ANDROID_LINKER="$BIN/aarch64-linux-android35-clang"
export CC_aarch64_linux_android="$BIN/aarch64-linux-android35-clang"
export CXX_aarch64_linux_android="$BIN/aarch64-linux-android35-clang++"
export AR_aarch64_linux_android="$BIN/llvm-ar"
cd "$ROOT/$CRATE"
exec cargo "${@:-check}" --target aarch64-linux-android
