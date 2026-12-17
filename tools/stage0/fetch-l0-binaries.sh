#!/usr/bin/env bash
# Fetch the third-party L0 ARM64 binaries used by the Stage 0 jniLibs/proot gate (PSW-04) and
# place them in app-shell/src/main/jniLibs/arm64-v8a/ under lib*.so names, which is the only
# naming pattern the Android package installer extracts into nativeLibraryDir.
#
# Sources are the official Termux apt repository. Every download is pinned by SHA256.
#   proot            5.1.107.104  (GPL-2.0)   -> libproot.so, libproot-loader.so
#   libtalloc        2.5.0        (LGPL-3.0)  -> libtalloc.so
#   libandroid-shmem 0.7          (BSD-3)     -> libandroid-shmem.so
#
# Usage: tools/stage0/fetch-l0-binaries.sh
set -euo pipefail

ROOT="$(cd "$(dirname "$0")/../.." && pwd)"
CACHE="$ROOT/tools/stage0/.cache"
OUT="$ROOT/app-shell/src/main/jniLibs/arm64-v8a"
REPO="https://packages.termux.dev/apt/termux-main"

fetch() { # <relative-url> <sha256>
  local url="$1" sum="$2" file="$CACHE/$(basename "$1")"
  if [[ ! -f "$file" ]] || [[ "$(shasum -a 256 "$file" | cut -d' ' -f1)" != "$sum" ]]; then
    echo "downloading $(basename "$url")" >&2
    curl -fsSL --max-time 120 -o "$file" "$REPO/$url"
  fi
  local got; got="$(shasum -a 256 "$file" | cut -d' ' -f1)"
  if [[ "$got" != "$sum" ]]; then
    echo "SHA256 mismatch for $file: got $got, want $sum" >&2
    exit 1
  fi
  echo "$file"
}

unpack() { # <deb> <dest-dir>
  rm -rf "$2" && mkdir -p "$2"
  (cd "$2" && tar xf "$1" && tar xf data.tar.xz)
}

mkdir -p "$CACHE" "$OUT"

PROOT_DEB="$(fetch pool/main/p/proot/proot_5.1.107.104_aarch64.deb deecd14c8f2e05f2235d9edddc211ba288033091e10dbc06c0619a5af6f064db)"
TALLOC_DEB="$(fetch pool/main/libt/libtalloc/libtalloc_2.5.0_aarch64.deb 556591f43bb773ad8777e1a29522640866a55f95dab71914418b94a8c58ad5a7)"
SHMEM_DEB="$(fetch pool/main/liba/libandroid-shmem/libandroid-shmem_0.7_aarch64.deb 0da3a24d558b93c92bcf8d611e0826a99ff96e396b148e6cdf33b47c47c57ff6)"

unpack "$PROOT_DEB" "$CACHE/x/proot"
unpack "$TALLOC_DEB" "$CACHE/x/libtalloc"
unpack "$SHMEM_DEB" "$CACHE/x/libandroid-shmem"

USR=data/data/com.termux/files/usr
cp "$CACHE/x/proot/$USR/libexec/proot/loader" "$OUT/libproot-loader.so"
cp "$CACHE/x/libtalloc/$USR/lib/libtalloc.so.2.5.0" "$OUT/libtalloc.so"
cp "$CACHE/x/libandroid-shmem/$USR/lib/libandroid-shmem.so" "$OUT/libandroid-shmem.so"

# proot links against "libtalloc.so.2". That name cannot be packaged (the installer only extracts
# lib*.so), so rewrite the DT_NEEDED string in place to "libtalloc.so" (same .dynstr slot, NUL padded).
python3 - "$CACHE/x/proot/$USR/bin/proot" "$OUT/libproot.so" <<'PY'
import sys
src, dst = sys.argv[1], sys.argv[2]
data = open(src, "rb").read()
old, new = b"libtalloc.so.2\x00", b"libtalloc.so\x00\x00\x00"
if data.count(old) != 1:
    sys.exit(f"expected exactly one {old!r} in proot, found {data.count(old)}")
open(dst, "wb").write(data.replace(old, new))
PY

chmod 755 "$OUT"/libproot.so "$OUT"/libproot-loader.so "$OUT"/libtalloc.so "$OUT"/libandroid-shmem.so
echo "L0 binaries ready in $OUT:"
(cd "$OUT" && shasum -a 256 libproot.so libproot-loader.so libtalloc.so libandroid-shmem.so)
