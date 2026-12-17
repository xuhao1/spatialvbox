#!/usr/bin/env bash
# Real-device smoke test of the GpuTransport ladder inside the Ubuntu guest (PSW-09).
# Everything runs through the daemon's `guest_exec`, i.e. with exactly the environment the core
# gives guest programs for the rung in effect (no SSH key needed).
#
#   tools/stage2/gpu-test.sh l1          # Turnip + Zink: vulkaninfo, vkcube, glxinfo, glmark2, pixel check
#   tools/stage2/gpu-test.sh l4          # llvmpipe / lavapipe: same programs on the CPU
#   tools/stage2/gpu-test.sh fallback    # L2 / L3 requested -> automatic fallback; failing probe
#   tools/stage2/gpu-test.sh pixel       # zero-copy pixel check only (Vulkan, TU_DEBUG=sysmem, CPU)
#
# Needs the desktop started (X server running) and, for the host-GPU half of the pixel check,
# the desktop window open. Restores the L1 defaults when it is done.
# Device: $STAGE2_SERIAL (default YOUR_DEVICE_SERIAL).
set -euo pipefail
SERIAL="${STAGE2_SERIAL:-YOUR_DEVICE_SERIAL}"
ROOT="$(cd "$(dirname "$0")/../.." && pwd)"
S1="$ROOT/tools/stage1/s1.py"
export STAGE1_SERIAL="$SERIAL"

guest() { # guest <timeout-seconds> <script>
  "$S1" guest_exec "timeout_ms=$(( $1 * 1000 ))" "sh=$2" | python3 -c '
import json, sys
r = json.load(sys.stdin); r = r.get("result", r)
print(str(r.get("output", r.get("error", ""))).rstrip())
code = r.get("exit")
if code not in (0, None): print("[exit status %s]" % code)'
}
plan() { "$S1" snapshot gpu.plan.requested gpu.plan.effective gpu.plan.fell_back gpu.plan.notes | tr -d '\n' | sed 's/  */ /g'; echo; }
set_tier() { "$S1" gpu_set "$@" >/dev/null; sleep 4; plan; }

smoke() { # the same programs for every rung
  echo "### environment"; guest 10 'env | grep -E "^(SVBOX_GPU_TIER|VK_ICD_FILENAMES|VK_DRIVER_FILES|MESA_LOADER_DRIVER_OVERRIDE|GALLIUM_DRIVER|LIBGL_[A-Z0-9_]*|MESA_VK_WSI_DEBUG|TU_DEBUG|DISPLAY)=" | sort'
  echo "### vulkaninfo --summary"; guest 40 'vulkaninfo --summary 2>&1 | grep -E "apiVersion|driverVersion|deviceName|driverName|driverInfo|deviceType"'
  echo "### vkcube (600 frames, 500x500 window, presented through the X server)"
  guest 120 's=$(date +%s.%N); timeout 90 vkcube --c 600 2>&1 | grep -v "^$" | tail -3; e=$(date +%s.%N); echo "600 frames in $(echo "$e - $s" | bc -l | cut -c1-5) s = $(echo "600 / ($e - $s)" | bc -l | cut -c1-6) fps"'
  echo "### glxinfo -B (OpenGL)"; guest 40 'glxinfo -B 2>&1 | grep -E "direct rendering|OpenGL renderer|OpenGL core profile version|OpenGL version|Accelerated" | grep -v DRI3'
  echo "### glmark2 (800x600, 5 s per scene)"
  guest 240 'timeout 200 glmark2 --size 800x600 -b build:duration=5 -b texture:duration=5 -b shading:duration=5 -b bump:duration=5 -b effect2d:duration=5 -b refract:duration=5 -b terrain:duration=5 2>&1 | grep -E "GL_RENDERER|GL_VERSION|FPS|Score" | grep -v DRI3'
}

pixel() {
  echo "### zero-copy pixel check: guest Vulkan -> explicit LINEAR dma-buf -> host CPU and host GPU"
  guest 120 'svbox-scanout --frames 240 --verify-every 40 2>&1'
  "$S1" snapshot desktop.display.display.attached desktop.display.display.pixel_check | tr -d '\n '; echo
}

command -v bc >/dev/null || true
case "${1:-}" in
  l1)
    echo "# GpuTransport L1 (Mesa Turnip on KGSL + Zink) on $SERIAL — $(date '+%F %T')"
    set_tier tier=L1 tu_sysmem=false
    smoke
    pixel
    ;;
  l4)
    echo "# GpuTransport L4 (llvmpipe / lavapipe) on $SERIAL — $(date '+%F %T')"
    set_tier tier=L4
    smoke
    echo "### pixel check through the shared buffers without any GPU driver (CPU via mmap)"
    guest 120 'svbox-scanout --cpu --frames 120 --verify-every 40 2>&1'
    echo "## back to L1"; set_tier tier=L1
    ;;
  pixel)
    echo "# zero-copy pixel check on $SERIAL — $(date '+%F %T')"
    echo "## L1 Turnip, default (tiled / GMEM rendering)"; set_tier tier=L1 tu_sysmem=false; pixel
    echo "## L1 Turnip, TU_DEBUG=sysmem"; set_tier tu_sysmem=true
    guest 10 'echo "TU_DEBUG=$TU_DEBUG"'; pixel
    set_tier tu_sysmem=false
    echo "## reference without a guest GPU driver: CPU writes through an mmap of the same dma-bufs"
    guest 120 'svbox-scanout --cpu --frames 120 --verify-every 40 2>&1'
    ;;
  fallback)
    echo "# GpuTransport fallback behaviour on $SERIAL — $(date '+%F %T')"
    echo "## ladder as probed"
    "$S1" snapshot gpu.plan.ladder | python3 -c '
import json, sys
for rung in json.load(sys.stdin)["gpu.plan.ladder"]:
    probe = (rung.get("probe") or {}).get("detail", "")
    state = "available" if rung["available"] else "unavailable"
    print("  %s %s: %s. %s" % (rung["tier"], rung["title"], state, probe or rung["reason"]))'
    echo "## request L2 (Vulkan Wrapper)"; set_tier tier=L2 auto_fallback=true
    guest 40 'echo "tier in effect: $SVBOX_GPU_TIER"; vulkaninfo --summary 2>&1 | grep -E "deviceName|driverName"'
    echo "## request L3 (Venus / gfxstream)"; set_tier tier=L3
    guest 40 'echo "tier in effect: $SVBOX_GPU_TIER"; vulkaninfo --summary 2>&1 | grep -E "deviceName|driverName"'
    echo "## request L2 with automatic fallback OFF: the request stands and programs fail visibly"
    set_tier tier=L2 auto_fallback=false
    guest 40 'echo "tier in effect: $SVBOX_GPU_TIER"; vulkaninfo --summary 2>&1 | tail -2'
    echo "## L1 with a broken Turnip ICD: the probe fails and the ladder steps down by itself"
    set_tier tier=L1 auto_fallback=true
    guest 10 'mv /opt/svbox/turnip/libvulkan_freedreno.so /opt/svbox/turnip/libvulkan_freedreno.so.off && echo "Turnip library moved away"'
    "$S1" gpu_probe tier=L1 | python3 -c 'import json,sys; r=json.load(sys.stdin); r=r.get("result",r); print("probe L1:", json.dumps(r["probes"]["L1"])[:260])'
    plan
    guest 40 'echo "tier in effect: $SVBOX_GPU_TIER"; vulkaninfo --summary 2>&1 | grep -E "deviceName|driverName"'
    guest 10 'mv /opt/svbox/turnip/libvulkan_freedreno.so.off /opt/svbox/turnip/libvulkan_freedreno.so && echo "Turnip library restored"'
    "$S1" gpu_probe tier=L1 | python3 -c 'import json,sys; r=json.load(sys.stdin); r=r.get("result",r); print("probe L1:", json.dumps(r["probes"]["L1"])[:200])'
    plan
    ;;
  *)
    sed -n '2,14p' "$0" | sed 's/^# \{0,1\}//'
    exit 1
    ;;
esac
