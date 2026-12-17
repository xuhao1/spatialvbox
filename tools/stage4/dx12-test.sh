#!/usr/bin/env bash
# Stage 4 DirectX 12 smoke test on the real device (PSW-13): a real Direct3D 12 program
# (tools/stage4/dx12/d3d12-triangle.cpp, x86_64 Windows) through the whole game path:
#
#   x86_64 code -- FEX-Emu inside Wine --> ARM64 Wine 11 (GE-Proton) -- VKD3D-Proton -->
#   Vulkan -- Mesa Turnip --> Adreno 840 -- winewayland swapchain (dma-buf) --> SpatialVBox
#   compositor -- vendor Vulkan presenter --> the window on the headset, MangoHud on top.
#
#   1. unthrottled, without a window on screen being measured: what the translation stack costs;
#   2. with vsync and MangoHud in a compositor window: fps, CPU bytes per frame (0 = zero copy),
#      pixel checks, and a PNG read back from the vendor GPU (the in-app framebuffer);
#
# Wine's X11 driver is not part of this test: X11 clients have no zero-copy path here (no DRI3,
# see zerocopy-test.sh), and Proton games use the Wayland driver in the Game Profile.
#
#   tools/stage4/dx12-test.sh [out-dir]      default: docs/validation/stage4-assets
#
# Needs the guest provisioned (tools/stage4/provision-guest.sh). Refuses to run on a worn headset.
set -uo pipefail
source "$(dirname "$0")/lib.sh"
OUT="${1:-$ROOT/docs/validation/stage4-assets}"
mkdir -p "$OUT/logs"
SAMPLE="$ROOT/tools/stage4/android/zc-sample.py"
CAPTURE_DIR=/data/data/com.spatialvbox.app/files/core/run/capture-s4
EXE=/opt/svbox/stage4/bin/d3d12-triangle.exe
TITLE="D3D12 triangle"

wait_window() {
  local end=$(( $(date +%s) + $1 ))
  while [[ $(date +%s) -lt $end ]]; do
    python3 "$S1" snapshot desktop.display.wayland.windows | python3 -c "
import json,sys
w=[x for x in json.load(sys.stdin)['desktop.display.wayland.windows'] if '$TITLE' in x['title'] and x['presenting']]
sys.exit(0 if w else 1)" && return 0
    sleep 1
  done
  return 1
}
window_id() { python3 "$S1" snapshot desktop.display.wayland.windows | python3 -c "import json,sys; w=[x['id'] for x in json.load(sys.stdin)['desktop.display.wayland.windows'] if '$TITLE' in x['title']]; print(w[0] if w else '')"; }
capture() {
  python3 "$S1" display_request --json "{\"request\":\"window_capture\",\"args\":{\"window\":$1,\"path\":\"$CAPTURE_DIR/$2.png\"}}" 2>&1 | tr -d '\n'; echo
  adb -s "$SERIAL" exec-out run-as com.spatialvbox.app cat "$CAPTURE_DIR/$2.png" > "$OUT/$2.png" 2>/dev/null
  file "$OUT/$2.png" | cut -c1-120
}

keep_awake 900
{
echo "# Stage 4 DirectX 12 (VKD3D-Proton) test on $SERIAL — $(date '+%F %T') — core $(field version)"
python3 "$S1" desktop_set enabled=true server=Wayland presenter=Auto >/dev/null
wait_field desktop.session.state Running 90; sleep 4
desktop_in_front 8
echo "stack: $("$GSSH" 'P=/opt/svbox/proton/current; echo "$(basename $(readlink -f $P)), $($P/files/bin/wine --version), VKD3D-Proton $(head -1 $P/files/lib/wine/vkd3d-proton/version | cut -d" " -f3-), FEX-Emu $(FEXGetConfig --version), Mesa $(cat /opt/svbox/turnip/MESA_COMMIT | head -1), $(dpkg -s mangohud | grep ^Version | sed "s/Version/MangoHud/")"; file -b /opt/svbox/stage4/bin/d3d12-triangle.exe')"

echo "## 1. Unthrottled, 3000 frames (no vsync, no HUD)"
"$GSSH" "cd /tmp; XDG_RUNTIME_DIR=/run/svbox /opt/svbox/stage4/bin/svbox-proton --no-hud $EXE --frames 3000 2>&1 | grep -E '^d3d12-triangle|^svbox-proton|swapchain images|vkd3d-proton - build'"

echo "## 2. With vsync and MangoHud in a compositor window (Wayland swapchain, vendor Vulkan presenter)"
require_unworn; "$ROOT/tools/stage2/wait-for-wake.sh" 90
python3 "$S1" desktop_kill >/dev/null 2>&1; sleep 2
python3 "$S1" desktop_spawn name=dx12 sh="cd /tmp; exec /opt/svbox/stage4/bin/svbox-proton $EXE --frames 1000000 --vsync" >/dev/null
wait_window 40 || echo "FAIL  the Direct3D 12 window did not appear"
ID="$(window_id)"; sleep 4
python3 "$S1" display_request --json "{\"request\":\"window_check\",\"args\":{\"window\":$ID}}" >/dev/null 2>&1
python3 "$SAMPLE" "$ID" 20 --label "d3d12-triangle 1280x720 vsync (vkd3d-proton, wayland, vulkan presenter)"
capture "$ID" "dx12-vkd3d-mangohud-wayland"
echo "program output: $("$GSSH" 'grep -E "^d3d12-triangle" /tmp/svbox-spawn-dx12.log | tail -3' | tr '\n' '|')"
python3 "$S1" desktop_kill >/dev/null 2>&1
"$GSSH" '/opt/svbox/proton/current/files/bin/wineserver -k 2>/dev/null; true'
} 2>&1 | tee "$OUT/logs/dx12.log"
"$ROOT/tools/stage2/keep-awake.sh" stop
grep -q "^FAIL" "$OUT/logs/dx12.log" && exit 1
exit 0
