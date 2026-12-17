#!/usr/bin/env bash
# Stage 4 regression pass over the display paths of Stages 2 and 3, now that outputs default to
# the vendor Vulkan presenter and the compositor handles subsurface scanout:
#
#   1. X11 XFCE4 desktop: the X framebuffer against what the presenter shows (CRC-32);
#   2. Wayland session: the Stage 3 zero-copy client (Turnip rendering into HOST-allocated
#      dma-bufs, svbox_allocator_v1) with its three-way pixel checks;
#   3. Wayland multi-window: three toplevels, three outputs;
#   4. Full Space curved Stage: enter and leave, the session keeps running;
#   5. App Functions (tools/stage3/functions-test.sh).
#
#   tools/stage4/display-regression.sh [out-dir]      default: docs/validation/stage4-assets
set -uo pipefail
source "$(dirname "$0")/lib.sh"
OUT="${1:-$ROOT/docs/validation/stage4-assets}"
mkdir -p "$OUT/logs"
CAPTURES=/sdcard/Android/data/com.spatialvbox.app/files/stage4/captures
windows() { python3 "$S1" snapshot desktop.display.wayland.windows | python3 -c "
import json,sys; w=json.load(sys.stdin)['desktop.display.wayland.windows'] or []
print(len(w), 'windows:', '; '.join(f\"{x['id']} {x['title'][:24]!r} {x['width']}x{x['height']} {x['buffer']} direct={x['direct']} presenting={x['presenting']}\" for x in w))"; }

require_guest_idle
keep_awake 1200
{
echo "# Stage 4 display regression on $SERIAL — $(date '+%F %T') — core $(field version)"
echo "## 1. X11 desktop under the Vulkan presenter"
python3 "$S1" desktop_set enabled=true server=X11 presenter=Auto >/dev/null
wait_field desktop.session.state Running 120; sleep 6
desktop_in_front 8; "$ROOT/tools/stage2/wait-for-wake.sh" 90
CAP="$(python3 "$S1" display_capture "dir=$CAPTURES" | tr -d '\n ')"; echo "capture: $(echo "$CAP" | sed 's/"dir":"[^"]*",//' | cut -c1-420)"
check "presenter of the X11 output is Vulkan" "vulkan" "$(field desktop.display.display | python3 -c "import json,sys; print(json.load(sys.stdin).get('presenter_kind'))")"
check "the X framebuffer and what the presenter shows have the same CRC-32" '"match":true' "$CAP"

echo "## 2. Wayland: host-allocated zero copy (Stage 3 client) under the Vulkan presenter"
python3 "$S1" desktop_set server=Wayland >/dev/null
wait_field desktop.session.state Running 120; sleep 6
desktop_in_front 8; "$ROOT/tools/stage2/wait-for-wake.sh" 90
python3 "$S1" desktop_kill >/dev/null 2>&1; sleep 2
python3 "$S1" desktop_spawn name=zc sh='exec svbox-wl-zerocopy --frames 1800 --verify-every 120' >/dev/null
sleep 40
echo "$(windows)"
ZC="$("$GSSH" 'tail -6 /tmp/svbox-spawn-zc.log')"; echo "$ZC" | cut -c1-220
check "every checked frame matched (expected = guest Vulkan = host CPU = host GPU)" "pixel_check=PASS" "$(echo "$ZC" | grep RESULT | tail -1)"

echo "## 3. Wayland: three windows, three outputs"
python3 "$S1" desktop_kill >/dev/null 2>&1; sleep 2
for n in 1 2 3; do python3 "$S1" desktop_spawn name="term$n" sh="exec foot -T regress-$n sh -c 'echo window $n; sleep 60'" >/dev/null; sleep 2; done
sleep 8
W="$(windows)"; echo "$W"
check "three Linux windows next to the desktop" "regress-3" "$W"
echo "PICO windows: $(python3 "$UI" linux_windows | tr -d '\n' | cut -c1-300)"
python3 "$S1" desktop_kill >/dev/null 2>&1

echo "## 4. Full Space curved Stage: enter and leave"
PID_BEFORE="$(field desktop.session.pid)"
require_unworn
echo "enter: $(python3 "$UI" stage_enter 2>&1 | tr -d '\n' | cut -c1-200)"; sleep 10
echo "stage: $(python3 "$UI" stage_status 2>&1 | tr -d '\n' | cut -c1-300)"
echo "leave: $(python3 "$UI" stage_leave 2>&1 | tr -d '\n' | cut -c1-200)"; sleep 8
check "the desktop session survived Stage (same pid)" "$PID_BEFORE" "$(field desktop.session.pid)"

echo "## 5. App Functions"
"$ROOT/tools/stage3/functions-test.sh" 2>&1 | grep -E "^PASS|^FAIL|result" | cut -c1-140
python3 "$S1" desktop_set server=X11 >/dev/null
} 2>&1 | tee "$OUT/logs/display-regression.log"
"$ROOT/tools/stage2/keep-awake.sh" stop
grep -q "^FAIL" "$OUT/logs/display-regression.log" && exit 1
exit 0
