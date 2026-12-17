#!/usr/bin/env bash
# Build Mesa Turnip (Vulkan, KGSL backend) for the Ubuntu 24.04 ARM64 guest so that a STOCK
# Vulkan client can present through Wayland with dma-bufs. Same pinned Mesa commit and container
# family as the Stage 2 build (tools/stage2/build-turnip-guest.sh); two options differ, and both
# are needed (measured on the headset):
#
#   -Dplatforms=x11,wayland      the Stage 2 build had the X11 WSI only.
#   -Dfreedreno-kmds=msm,kgsl    with `kgsl` alone Mesa's build drops libdrm on purpose
#                                ("linking to libdrm can be a compatibility hazard"), and with
#                                it the whole dma-buf side of the WSI (wsi_common_drm.c,
#                                HAVE_LIBDRM). A Wayland swapchain then runs into an
#                                UNREACHABLE and the client dies with SIGBUS in
#                                vkCreateSwapchainKHR unless MESA_VK_WSI_DEBUG=sw forces the
#                                shared-memory path. Building the DRM backend too keeps libdrm;
#                                at run time there is no DRM device in the guest, so the KGSL
#                                backend is still the one that finds the GPU.
#
# Output: tools/stage4/.cache/turnip-guest/{libvulkan_freedreno.so,freedreno_icd.aarch64.json,SHA256SUMS}
# Requirements: Docker (arm64 host or emulation), the Mesa source fetched by the Stage 2 script.
# Usage: tools/stage4/build-turnip-guest.sh [mesa-commit]
set -euo pipefail

MESA_COMMIT="${1:-aef7195d4f0eb45087c1d3c2baa596595efe6d96}"
ROOT="$(cd "$(dirname "$0")/../.." && pwd)"
CACHE="$ROOT/tools/stage4/.cache"
OUT="$CACHE/turnip-guest"
SRC="$ROOT/tools/stage0/.cache/turnip/mesa-$MESA_COMMIT"
PATCH="$ROOT/tools/stage4/patches/turnip-svbox-perf.patch"
IMAGE="svbox-guest-build-stage4:24.04"

[[ -d "$SRC" ]] || { echo "Mesa source missing: run tools/stage2/build-turnip-guest.sh once (it downloads it)" >&2; exit 1; }
if [[ -f "$PATCH" ]] && ! grep -q "SVBOX_TU_BUDGET_MB" "$SRC/src/freedreno/vulkan/tu_device.cc"; then
  (cd "$SRC" && patch -p1 < "$PATCH")
elif [[ -f "$PATCH" ]] && ! grep -q "svbox_cached_available_system_memory" "$SRC/src/freedreno/vulkan/tu_device.cc"; then
  echo "WARNING: $SRC has an older turnip-svbox-perf.patch; refresh $SRC to pick up the updated patch." >&2
fi
mkdir -p "$OUT" "$CACHE/turnip-build-drm"

docker build -t "$IMAGE" "$ROOT/tools/stage4/docker"

docker run --rm \
  -v "$SRC":/src:ro -v "$CACHE/turnip-build-drm":/build -v "$OUT":/out \
  "$IMAGE" bash -euc '
    if [[ ! -f /build/build.ninja ]]; then
      meson setup /build /src \
        -Dbuildtype=release -Db_lto=false -Db_ndebug=true \
        -Dc_args="-O3 -march=armv8.5-a+lse+rcpc+dotprod+crypto -fno-plt" \
        -Dcpp_args="-O3 -march=armv8.5-a+lse+rcpc+dotprod+crypto -fno-plt" \
        -Dplatforms=x11,wayland \
        -Dgallium-drivers= -Dvulkan-drivers=freedreno -Dfreedreno-kmds=msm,kgsl \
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
echo "mesa $MESA_COMMIT (platforms: x11,wayland; kmds: msm,kgsl)" > "$OUT/MESA_COMMIT"
(cd "$OUT" && shasum -a 256 libvulkan_freedreno.so freedreno_icd.aarch64.json > SHA256SUMS && cat SHA256SUMS)
echo "Turnip for the guest (mesa $MESA_COMMIT, X11 + Wayland WSI) -> $OUT"
