#!/usr/bin/env bash
# Stage 4 presentation walk-through on the real device (PSW-15): a STOCK Mesa Turnip Vulkan
# swapchain client (vkcube from vulkan-tools, unmodified, standard VK_KHR_wayland_surface) shown
# by the vendor Adreno Vulkan presenter without a CPU copy.
#
#   1. vkcube-wayland 1280x720 and 1920x1080 with the Vulkan presenter: fps, bytes through the
#      CPU (must be 0), how the buffer was imported, how fences were waited for, pixel checks
#      (host CPU mapping of the client's buffer == host GPU readback of what is presented), and
#      a PNG of the GPU readback;
#   2. the same client with the EGL presenter (the Stage 3 path: mapped and copied), for contrast;
#   3. vkcube (X11) inside Xwayland: the honest state of X11 GPU clients (shared memory).
#
#   tools/stage4/zerocopy-test.sh [out-dir]      default: docs/validation/stage4-assets
#
# Needs the guest provisioned (tools/stage4/provision-guest.sh). Refuses to run on a worn headset.
set -uo pipefail
source "$(dirname "$0")/lib.sh"
OUT="${1:-$ROOT/docs/validation/stage4-assets}"
mkdir -p "$OUT/logs"
SAMPLE="$ROOT/tools/stage4/android/zc-sample.py"
CAPTURE_DIR=/data/data/com.spatialvbox.app/files/core/run/capture-s4

spawn_cube() {  # spawn_cube <width> <height> <direct true|false> <binary>
  python3 "$S1" desktop_kill >/dev/null 2>&1; sleep 2
  python3 "$S1" desktop_spawn name=vkcube direct="$3" sh="exec $4 --width $1 --height $2 --c 1000000" >/dev/null
}
wait_window() {  # wait_window <seconds>: the vkcube window is mapped and presenting
  local end=$(( $(date +%s) + $1 ))
  while [[ $(date +%s) -lt $end ]]; do
    python3 "$S1" snapshot desktop.display.wayland.windows | python3 -c "
import json,sys
w=[x for x in json.load(sys.stdin)['desktop.display.wayland.windows'] if x['title']=='vkcube' and x['presenting']]
sys.exit(0 if w else 1)" && return 0
    sleep 1
  done
  return 1
}
window_id() { python3 "$S1" snapshot desktop.display.wayland.windows | python3 -c "import json,sys; w=[x['id'] for x in json.load(sys.stdin)['desktop.display.wayland.windows'] if x['title']=='vkcube']; print(w[0] if w else '')"; }
capture() {  # capture <window> <name>: GPU readback of the presented buffer as PNG
  python3 "$S1" display_request --json "{\"request\":\"window_capture\",\"args\":{\"window\":$1,\"path\":\"$CAPTURE_DIR/$2.png\"}}" 2>&1 | tr -d '\n'; echo
  adb -s "$SERIAL" exec-out run-as com.spatialvbox.app cat "$CAPTURE_DIR/$2.png" > "$OUT/$2.png" 2>/dev/null
  file "$OUT/$2.png" | cut -c1-120
}

keep_awake 1200
{
echo "# Stage 4 zero-copy presentation test on $SERIAL — $(date '+%F %T') — core $(field version)"
python3 "$S1" desktop_set enabled=true server=Wayland presenter=Auto >/dev/null
wait_field desktop.session.state Running 90; sleep 4
desktop_in_front 8
echo "vendor Vulkan probe: $(field desktop.display.presenter)"
echo "guest driver: $("$GSSH" 'cat /opt/svbox/turnip/MESA_COMMIT; vulkaninfo --summary 2>/dev/null | grep -E "deviceName|driverInfo" | tr -s " " | tr "\n" ";"; dpkg -s vulkan-tools | grep "^Version"')"

for size in "1280 720" "1920 1080"; do
  set -- $size
  echo "## 1. Stock vkcube-wayland ${1}x${2}, vendor Vulkan presenter"
  require_unworn; "$ROOT/tools/stage2/wait-for-wake.sh" 90
  spawn_cube "$1" "$2" true vkcube-wayland
  wait_window 25 || echo "FAIL  the vkcube window did not get an output"
  ID="$(window_id)"; sleep 3
  python3 "$S1" display_request --json "{\"request\":\"window_check\",\"args\":{\"window\":$ID}}" >/dev/null 2>&1
  python3 "$SAMPLE" "$ID" 25 --label "vkcube-wayland ${1}x${2} (vulkan presenter)"
  capture "$ID" "zerocopy-vkcube-${1}x${2}"
done

echo "## 2. The same client with the EGL presenter (Stage 3 path)"
python3 "$S1" desktop_kill >/dev/null 2>&1
python3 "$S1" desktop_set presenter=Egl >/dev/null; sleep 2
require_unworn; "$ROOT/tools/stage2/wait-for-wake.sh" 90
spawn_cube 1280 720 true vkcube-wayland
wait_window 25 || echo "FAIL  the vkcube window did not get an output"
ID="$(window_id)"; sleep 3
python3 "$SAMPLE" "$ID" 15 --label "vkcube-wayland 1280x720 (egl presenter)"
python3 "$S1" desktop_kill >/dev/null 2>&1
python3 "$S1" desktop_set presenter=Auto >/dev/null; sleep 2

echo "## 3. vkcube (X11, xcb) inside Xwayland"
require_unworn; "$ROOT/tools/stage2/wait-for-wake.sh" 90
python3 "$S1" desktop_spawn name=vkcube direct=false sh="exec vkcube --width 1280 --height 720 --c 1000000" >/dev/null
sleep 8
echo "client log: $("$GSSH" 'tail -2 /tmp/svbox-spawn-vkcube.log' | tr '\n' ' ')"
python3 "$SAMPLE" 0 15 --label "vkcube X11 in Xwayland 1280x720"
python3 "$S1" desktop_kill >/dev/null 2>&1
echo "Xwayland extensions: DRI3 $("$GSSH" 'DISPLAY=:1 xdpyinfo 2>/dev/null | grep -c "^ *DRI3"' | tr -d '\n') (0 = absent: Xwayland gets DRI3 from glamor, which needs a DRM render node; the guest has only KGSL), MIT-SHM $("$GSSH" 'DISPLAY=:1 xdpyinfo 2>/dev/null | grep -c "^ *MIT-SHM"' | tr -d '\n')"
} 2>&1 | tee "$OUT/logs/zerocopy.log"
"$ROOT/tools/stage2/keep-awake.sh" stop
grep -q "^FAIL" "$OUT/logs/zerocopy.log" && exit 1
exit 0
