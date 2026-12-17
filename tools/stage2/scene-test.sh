#!/usr/bin/env bash
# Entity-count gate for the desktop window (PERF-K062): the window owns exactly two entities (the
# screen plane and its pointer) under the scene root, the count does not grow while frames are
# presented or the pointer moves, and open / close cycles and resolution switches leave nothing
# behind. Uses `pico-cli scene-inspector` on the UI process of a debug
# build (read the scene-inspector Skill first: attaching loads an agent into the process, and
# after the last lease is closed the app must be restarted before the next attach).
#
#   tools/stage2/scene-test.sh [cycles]        (default 3)
#
# Needs the headset unworn and awake, the app running, the desktop started and its window open.
# Device: $STAGE2_SERIAL (default YOUR_DEVICE_SERIAL).
set -euo pipefail
SERIAL="${STAGE2_SERIAL:-YOUR_DEVICE_SERIAL}"
ROOT="$(cd "$(dirname "$0")/../.." && pwd)"
S1="$ROOT/tools/stage1/s1.py"
S0="$ROOT/tools/stage0/s0.sh"
PACKAGE=com.spatialvbox.app
CYCLES="${1:-3}"
export STAGE1_SERIAL="$SERIAL" STAGE0_SERIAL="$SERIAL"

# Opening a window needs the app in the foreground: Android blocks activity starts from the
# background, and after "Close Desktop (Keep Headless)" the app may have no window at all.
# Launching the app shows the control panel, exactly what a user does before reopening.
open_desktop() {
  pico-cli app launch com.spatialvbox.app --device "$SERIAL" >/dev/null 2>&1 || true
  sleep 4
  "$S0" desktop_open 1 >/dev/null 2>&1 || true
}
OUT="$(mktemp -d)"

[[ "$(adb -s "$SERIAL" shell getprop sys.pxr.hmd.wear_status | tr -d '\r')" == "far" ]] || { echo "headset is worn; not opening or closing windows" >&2; exit 2; }
PID="$(adb -s "$SERIAL" shell pidof "$PACKAGE" | tr -d '\r' | awk '{print $1}')"
echo "# scene-inspector entity gate on $SERIAL, UI process $PID — $(date '+%F %T')"
pico-cli scene-inspector start --device "$SERIAL" --package "$PACKAGE" --pid "$PID" --format json > "$OUT/start.json"
python3 - "$OUT/start.json" <<'PY'
import json, sys
d = json.load(open(sys.argv[1]))
data = d.get("data", {})
print(f"attach: {d.get('tool_status')} sdk {data.get('sdkVersion')} agent {data.get('agentVersion')} state {data.get('state')}")
if d.get("tool_status") != "SUCCESS": sys.exit(json.dumps(d.get("errors")))
PY

count() { # count <label>: prints entity and component counts of a fresh device snapshot
  pico-cli scene-inspector hierarchy --refresh --format json > "$OUT/h.json"
  python3 - "$OUT/h.json" "$1" <<'PY'
import json, sys
d = json.load(open(sys.argv[1]))
data = d.get("data", {})
if data.get("resultFile"): data = json.load(open(data["resultFile"]["path"]))
entities = data.get("entities") or []
has = lambda e, name: any(c.get("componentName") == name for c in e.get("components", []))
screens = [e for e in entities if has(e, "VideoComponent")]
pointers = [e for e in entities if has(e, "ModelComponent")]
components = sum(len(e.get("components", [])) for e in entities)
detail = ""
if screens:
    t = next((c for c in screens[0]["components"] if c.get("componentName") == "TransformComponent"), {})
    p = t.get("position", {})
    detail = f" screen z={p.get('z', 0):.4f} m"
print(f"{sys.argv[2]:<46} entities={len(entities)} screen={len(screens)} pointer={len(pointers)} components={components}{detail}")
PY
}
frames() { "$S1" snapshot desktop.display.display.frames | tr -dc '0-9'; }

count "window open, static desktop"
echo "## while frames are presented (glmark2 on the desktop for about 12 s)"
"$S1" guest_exec timeout_ms=30000 "sh=timeout 14 glmark2 --size 800x600 -b build:duration=6 -b shading:duration=6 >/dev/null 2>&1" >/dev/null &
for i in 1 2 3 4; do sleep 3; count "  presenting, frame counter $(frames)"; done
wait || true

for cycle in $(seq 1 "$CYCLES"); do
  echo "## cycle $cycle: Close Desktop (Keep Headless), then reopen"
  "$S0" desktop_close 1 >/dev/null 2>&1 || true
  sleep 5; count "  closed (headless)"
  open_desktop
  sleep 7; count "  reopened"
done

# The window was just reopened, so it has input focus.
echo "## while the pointer moves (a 6 s drag across the desktop)"
adb -s "$SERIAL" shell input mouse swipe 600 500 1900 1100 6000 &
for i in 1 2; do sleep 2; count "  pointer moving, input events $("$S1" snapshot desktop.display.input.events | tr -dc '0-9')"; done
wait || true

echo "## resolution switch 1080p -> 2K -> 1080p (the screen entity is replaced, not added)"
"$S1" desktop_set resolution=2K >/dev/null; sleep 6; count "  2K"
"$S1" desktop_set resolution=1080p >/dev/null; sleep 6; count "  1080p"

cp "$OUT/h.json" "${SCENE_SNAPSHOT_OUT:-$OUT/final-hierarchy.json}"
pico-cli scene-inspector stop --close --format json | python3 -c 'import json,sys; d=json.load(sys.stdin); print("released:", d.get("data",{}).get("released"), "(restart the app before the next attach)")'
