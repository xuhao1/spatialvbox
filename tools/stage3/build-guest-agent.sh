#!/usr/bin/env bash
# Builds the GuestAgent for both guest operating systems from the same sources:
#
#   linux    aarch64-unknown-linux-musl   static ELF, packaged in the APK as
#                                         lib/arm64-v8a/libsvbox_guest_agent.so (Gradle does this
#                                         build itself; this script is for stand-alone use)
#   windows  aarch64-pc-windows-gnullvm   PE32+ ARM64 console executable
#
#   tools/stage3/build-guest-agent.sh [linux|windows|all]
#
# Needs: rustup targets aarch64-unknown-linux-musl and aarch64-pc-windows-gnullvm. The Linux
# target links with the rust-lld that ships with the toolchain. The Windows target needs the
# llvm-mingw linker and import libraries; the pinned release is downloaded into
# tools/stage3/.cache on first use (not vendored).
set -euo pipefail
ROOT="$(cd "$(dirname "$0")/../.." && pwd)"
CACHE="$ROOT/tools/stage3/.cache"
export PATH="$HOME/.cargo/bin:$PATH"
WHAT="${1:-all}"
LLVM_MINGW_TAG="20261202"
LLVM_MINGW_SHA256="cbf33e0d169989c45f250c01e22f6db85471def1c53474a9b408419de2f2e4fa"

cd "$ROOT/guest-agent"

build_linux() {
  local lld
  lld="$(rustc --print sysroot)/lib/rustlib/$(rustc -vV | sed -n 's/^host: //p')/bin/rust-lld"
  CARGO_TARGET_AARCH64_UNKNOWN_LINUX_MUSL_LINKER="$lld" \
  CARGO_TARGET_AARCH64_UNKNOWN_LINUX_MUSL_RUSTFLAGS="-C linker-flavor=ld.lld -C target-feature=+crt-static" \
    cargo build --release --locked --target aarch64-unknown-linux-musl
  file target/aarch64-unknown-linux-musl/release/svbox-guest-agent
}

build_windows() {
  local dir="$CACHE/llvm-mingw-$LLVM_MINGW_TAG-ucrt-macos-universal"
  if [[ ! -x "$dir/bin/aarch64-w64-mingw32-clang" ]]; then
    mkdir -p "$CACHE"
    local archive="$CACHE/llvm-mingw.tar.xz"
    curl -L -s -o "$archive" "https://github.com/mstorsjo/llvm-mingw/releases/download/$LLVM_MINGW_TAG/llvm-mingw-$LLVM_MINGW_TAG-ucrt-macos-universal.tar.xz"
    echo "$LLVM_MINGW_SHA256  $archive" | shasum -a 256 -c -
    tar -xf "$archive" -C "$CACHE"
  fi
  CARGO_TARGET_AARCH64_PC_WINDOWS_GNULLVM_LINKER="$dir/bin/aarch64-w64-mingw32-clang" \
    cargo build --release --locked --target aarch64-pc-windows-gnullvm
  file target/aarch64-pc-windows-gnullvm/release/svbox-guest-agent.exe
}

case "$WHAT" in
  linux) build_linux ;;
  windows) build_windows ;;
  all) build_linux; build_windows ;;
  *) echo "usage: $0 [linux|windows|all]" >&2; exit 2 ;;
esac
