#!/usr/bin/env bash
# Cross-compile Termux PRoot with SpatialVBox's aarch64 seccomp-BPF fast-path patch
# (tools/stage0/patches/proot-bpf-fastpath.patch) using the Android NDK and update
# app-shell/src/main/jniLibs/arm64-v8a/{libproot.so,libproot-loader.so}.
#
# Requires tools/stage0/fetch-l0-binaries.sh to have been run once (provides libtalloc and
# libandroid-shmem headers/libraries in tools/stage0/.cache/x/).
#
# Usage: tools/stage0/build-proot.sh
set -euo pipefail

ROOT="$(cd "$(dirname "$0")/../.." && pwd)"
CACHE="$ROOT/tools/stage0/.cache"
OUT="$ROOT/app-shell/src/main/jniLibs/arm64-v8a"
PATCH="$ROOT/tools/stage0/patches/proot-bpf-fastpath.patch"
PSRC="$CACHE/proot-src"
PROOT_COMMIT="a0072006f5fd02cc8a33a7a8858b25a5d4109d4b"

NDK="${ANDROID_NDK_HOME:-$HOME/Library/Android/sdk/ndk/27.3.13750724}"
HOST_TAG="darwin-x86_64"
[[ "$(uname -s)" == "Linux" ]] && HOST_TAG="linux-x86_64"
TOOLCHAIN="$NDK/toolchains/llvm/prebuilt/$HOST_TAG/bin"
CC="$TOOLCHAIN/aarch64-linux-android34-clang"
OBJCOPY="$TOOLCHAIN/llvm-objcopy"
OBJDUMP="$TOOLCHAIN/llvm-objdump"
READELF="$TOOLCHAIN/llvm-readelf"
STRIP="$TOOLCHAIN/llvm-strip"

[[ -x "$CC" ]] || { echo "NDK clang not found at $CC (set ANDROID_NDK_HOME)" >&2; exit 1; }
TALLOC_INC="$CACHE/x/libtalloc/data/data/com.termux/files/usr/include"
SHMEM_INC="$CACHE/x/libandroid-shmem/data/data/com.termux/files/usr/include"
[[ -f "$TALLOC_INC/talloc.h" ]] || { echo "Run tools/stage0/fetch-l0-binaries.sh first" >&2; exit 1; }

if [[ ! -d "$PSRC/.git" ]]; then
  git clone --depth 1 https://github.com/termux/proot.git "$PSRC"
fi
if [[ "$(git -C "$PSRC" rev-parse HEAD 2>/dev/null || true)" != "$PROOT_COMMIT" ]]; then
  git -C "$PSRC" fetch --depth 1 origin "$PROOT_COMMIT" 2>/dev/null || true
  git -C "$PSRC" checkout -f "$PROOT_COMMIT" 2>/dev/null || true
fi
git -C "$PSRC" checkout -- .
git -C "$PSRC" apply --check "$PATCH"
git -C "$PSRC" apply "$PATCH"

mkdir -p "$CACHE/proot-libs"
cp -f "$OUT/libtalloc.so" "$CACHE/proot-libs/libtalloc.so"
cp -f "$OUT/libandroid-shmem.so" "$CACHE/proot-libs/libandroid-shmem.so"

cd "$PSRC/src"
make clean || true

cat > build.h << 'EOF'
#ifndef BUILD_H
#define BUILD_H

#undef VERSION
#define VERSION "5.1.107-svbox-bpf"
#define HOST_CPU "aarch64"
#define HAVE_SECCOMP_FILTER 1
#define HAVE_PROCESS_VM 1
#define HAVE_SWAPON_SWAPOFF 1

#endif /* BUILD_H */
EOF
touch -t 203001010000 build.h

CFLAGS="-O3 -march=armv8.2-a+lse -fPIE -I. -I$TALLOC_INC -I$SHMEM_INC -D__ANDROID__ -DWITH_LIBANDROID_SHMEM -DHAVE_SECCOMP_FILTER -DHAVE_PROCESS_VM -DPROOT_UNBUNDLE_LOADER='\"/data/data/com.termux/files/usr/libexec/proot\"'"
LDFLAGS="-pie -Wl,--gc-sections -Wl,-z,noexecstack -L$CACHE/proot-libs -ltalloc -landroid-shmem"

make CC="$CC" LD="$CC" OBJCOPY="$OBJCOPY" OBJDUMP="$OBJDUMP" STRIP="$STRIP" \
  HAS_LOADER_32BIT= PROOT_UNBUNDLE_LOADER="/data/data/com.termux/files/usr/libexec/proot" \
  PROOT_WITH_LIBANDROID_SHMEM=1 CFLAGS="$CFLAGS" LDFLAGS="$LDFLAGS" loader/loader

# Compute offset_to_pokedata_workaround portably (BSD awk on macOS lacks \y and strtonum).
python3 - "$READELF" loader/loader loader/loader-info.c <<'PY'
import subprocess, sys
readelf, loader, out = sys.argv[1], sys.argv[2], sys.argv[3]
syms = subprocess.check_output([readelf, "-sW", loader], text=True)
vals = {}
for line in syms.splitlines():
    parts = line.split()
    if len(parts) >= 8 and parts[-1] in ("_start", "pokedata_workaround"):
        vals[parts[-1]] = int(parts[1], 16)
assert "_start" in vals and "pokedata_workaround" in vals, f"missing symbols: {vals}"
with open(out, "w") as f:
    f.write("#include <unistd.h>\n")
    f.write(f"const ssize_t offset_to_pokedata_workaround={vals['pokedata_workaround'] - vals['_start']};\n")
PY
touch -t 203001010000 loader/loader-info.c

make -j8 CC="$CC" LD="$CC" OBJCOPY="$OBJCOPY" OBJDUMP="$OBJDUMP" STRIP="$STRIP" \
  HAS_LOADER_32BIT= PROOT_UNBUNDLE_LOADER="/data/data/com.termux/files/usr/libexec/proot" \
  PROOT_WITH_LIBANDROID_SHMEM=1 CFLAGS="$CFLAGS" LDFLAGS="$LDFLAGS" proot

"$STRIP" proot loader/loader

python3 - proot "$OUT/libproot.so" <<'PY'
import sys
src, dst = sys.argv[1], sys.argv[2]
data = open(src, "rb").read()
old, new = b"libtalloc.so.2\x00", b"libtalloc.so\x00\x00\x00"
if data.count(old) != 1:
    sys.exit(f"expected exactly one {old!r} in proot, found {data.count(old)}")
open(dst, "wb").write(data.replace(old, new))
PY
cp -f loader/loader "$OUT/libproot-loader.so"
chmod 755 "$OUT/libproot.so" "$OUT/libproot-loader.so"
(cd "$OUT" && shasum -a 256 libproot.so libproot-loader.so)
