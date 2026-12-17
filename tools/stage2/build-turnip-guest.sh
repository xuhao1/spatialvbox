#!/usr/bin/env bash
# Build Mesa Turnip (Vulkan, KGSL backend, X11 WSI) for the Ubuntu 24.04 ARM64 guest: the L1 rung
# of the GpuTransport ladder. Same pinned upstream commit as the Android build of Stage 0
# (tools/stage0/build-turnip.sh), but linked against glibc inside a container that matches the
# guest userland. Ubuntu's own Mesa packages build Turnip for the DRM/msm kernel driver only and
# predate Adreno 840 support, so they cannot drive /dev/kgsl-3d0.
#
# Output: tools/stage2/.cache/turnip-guest/{libvulkan_freedreno.so,freedreno_icd.aarch64.json,SHA256SUMS}
# Requirements: Docker (arm64 host or emulation), about 3 GB of disk. Nothing is installed on the host.
# Usage: tools/stage2/build-turnip-guest.sh [mesa-commit]
set -euo pipefail

MESA_COMMIT="${1:-aef7195d4f0eb45087c1d3c2baa596595efe6d96}"
ROOT="$(cd "$(dirname "$0")/../.." && pwd)"
CACHE="$ROOT/tools/stage2/.cache"
OUT="$CACHE/turnip-guest"
SRC_CACHE="$ROOT/tools/stage0/.cache/turnip"
SRC="$SRC_CACHE/mesa-$MESA_COMMIT"
IMAGE="svbox-guest-build:24.04"

mkdir -p "$OUT" "$CACHE/turnip-build" "$SRC_CACHE"
if [[ ! -d "$SRC" ]]; then
  echo "downloading mesa $MESA_COMMIT"
  curl -fSL --max-time 900 -o "$SRC_CACHE/mesa.tar.gz" \
    "https://gitlab.freedesktop.org/mesa/mesa/-/archive/$MESA_COMMIT/mesa-$MESA_COMMIT.tar.gz"
  tar xzf "$SRC_CACHE/mesa.tar.gz" -C "$SRC_CACHE" && rm "$SRC_CACHE/mesa.tar.gz"
fi

docker build --platform linux/arm64 -t "$IMAGE" "$ROOT/tools/stage2/docker"

docker run --rm --platform linux/arm64 \
  -v "$SRC":/src:ro -v "$CACHE/turnip-build":/build -v "$OUT":/out \
  "$IMAGE" bash -euc '
    if [[ ! -f /build/build.ninja ]]; then
      meson setup /build /src \
        -Dbuildtype=release -Db_lto=false -Db_ndebug=true \
        -Dplatforms=x11 \
        -Dgallium-drivers= -Dvulkan-drivers=freedreno -Dfreedreno-kmds=kgsl \
        -Degl=disabled -Dgbm=disabled -Dglx=disabled -Dopengl=false -Dgles1=disabled -Dgles2=disabled \
        -Dllvm=disabled -Dxlib-lease=disabled -Dvalgrind=disabled -Dlibunwind=disabled -Dzstd=enabled
    fi
    ninja -C /build src/freedreno/vulkan/libvulkan_freedreno.so
    strip -o /out/libvulkan_freedreno.so /build/src/freedreno/vulkan/libvulkan_freedreno.so
    ldd /out/libvulkan_freedreno.so
  '

cat > "$OUT/freedreno_icd.aarch64.json" <<JSON
{
    "ICD": {
        "api_version": "1.4.335",
        "library_path": "/opt/svbox/turnip/libvulkan_freedreno.so"
    },
    "file_format_version": "1.0.1"
}
JSON
echo "mesa $MESA_COMMIT" > "$OUT/MESA_COMMIT"
(cd "$OUT" && shasum -a 256 libvulkan_freedreno.so freedreno_icd.aarch64.json > SHA256SUMS && cat SHA256SUMS)
echo "Turnip for the guest (mesa $MESA_COMMIT) -> $OUT"
