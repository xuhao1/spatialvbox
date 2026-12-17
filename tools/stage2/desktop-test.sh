#!/usr/bin/env bash
# Real-device walk-through of the Stage 2 desktop pipeline (PSW-08). Run with the headset UNWORN
# and awake (tools/stage2/keep-awake.sh), the app running, the desktop started and its window open:
#
#   tools/stage1/s1.py desktop_set enabled=true
#   tools/stage0/s0.sh desktop_open
#   tools/stage2/desktop-test.sh static     # static screen: frames, uploads and thread CPU over 30 s
#   tools/stage2/desktop-test.sh tier       # 1080p -> 2K -> 1080p without restarting anything
#   tools/stage2/desktop-test.sh headless   # Close Desktop (Keep Headless), then reopen
#
# `headless` also checks that an SSH session survives, when SVBOX_SSH holds a command that opens a
# guest shell (for example "ssh -p 8022 dev@127.0.0.1" after `adb forward tcp:8022 tcp:8022`).
# It never sends display sleep keys; it refuses to run while the headset is worn.
# Device: $STAGE2_SERIAL (default YOUR_DEVICE_SERIAL).
set -euo pipefail
SERIAL="${STAGE2_SERIAL:-YOUR_DEVICE_SERIAL}"
ROOT="$(cd "$(dirname "$0")/../.." && pwd)"
S1="$ROOT/tools/stage1/s1.py"
S0="$ROOT/tools/stage0/s0.sh"
CAPTURES=/sdcard/Android/data/com.spatialvbox.app/files/stage2/captures
export STAGE1_SERIAL="$SERIAL" STAGE0_SERIAL="$SERIAL"

# Opening a window needs the app in the foreground: Android blocks activity starts from the
# background, and after "Close Desktop (Keep Headless)" the app may have no window at all.
# Launching the app shows the control panel, exactly what a user does before reopening.
open_desktop() {
  pico-cli app launch com.spatialvbox.app --device "$SERIAL" >/dev/null 2>&1 || true
  sleep 4
  "$S0" desktop_open 1 >/dev/null 2>&1 || true
}

wear() { adb -s "$SERIAL" shell getprop sys.pxr.hmd.wear_status | tr -d '\r'; }
[[ "$(wear)" == "far" ]] || { echo "headset is worn (wear_status=$(wear)); not touching its display" >&2; exit 2; }

snap() { "$S1" snapshot "$@" | tr -d '\n ' ; echo; }
guest() { "$S1" guest_exec "sh=$1" | python3 -c 'import json,sys; r=json.load(sys.stdin); r=r.get("result",r); print(str(r.get("output", r.get("error",""))).rstrip())'; }
core_pid() { adb -s "$SERIAL" shell pidof com.spatialvbox.app:core | tr -d '\r'; }
display_threads() { adb -s "$SERIAL" shell "top -H -b -n 1 -p $(core_pid) | grep -E 'svbox-(render|x11|input|scanout)'" | awk '{printf "  %-14s cpu %5s%%  cputime %s\n", $12, $9, $11}'; }
gfx_mem() { adb -s "$SERIAL" shell "dumpsys meminfo $(core_pid) | grep -E 'Graphics:|EGL mtrack|GL mtrack'" | sed 's/^ */  /'; }
display() { snap desktop.display.display.attached desktop.display.display.mode_width desktop.display.display.mode_height desktop.display.display.output_width desktop.display.display.output_height desktop.display.display.frames desktop.display.display.fps desktop.display.display.attach_count desktop.display.display.detach_count desktop.display.gpu_bytes desktop.display.x11.state; }
capture() { "$S1" display_capture "dir=$CAPTURES" | tr -d '\n ' | sed 's/"dir":"[^"]*",//'; echo; }

case "${1:-}" in
  static)
    echo "# static desktop: nothing may be uploaded or submitted while the screen does not change"
    echo "## $(date '+%F %T') start"; display
    BEFORE="$("$S1" snapshot desktop.display.display.frames desktop.display.display.uploaded_bytes_total)"
    sleep "${2:-30}"
    AFTER="$("$S1" snapshot desktop.display.display.frames desktop.display.display.uploaded_bytes_total)"
    echo "## $(date '+%F %T') after ${2:-30} s"; display
    python3 - "$BEFORE" "$AFTER" "${2:-30}" <<'PY'
import json, sys
before, after, seconds = json.loads(sys.argv[1]), json.loads(sys.argv[2]), int(sys.argv[3])
frames = after["desktop.display.display.frames"] - before["desktop.display.display.frames"]
uploaded = after["desktop.display.display.uploaded_bytes_total"] - before["desktop.display.display.uploaded_bytes_total"]
print(f"frames submitted in {seconds} s: {frames}  (the panel clock repaints once a minute)")
print(f"bytes uploaded in {seconds} s: {uploaded}  ({uploaded / (1920*1080*4) * 100:.3f}% of one 1080p frame)")
PY
    echo "## display core threads (top, one sample)"; display_threads
    echo "## :core graphics memory"; gfx_mem
    echo "## X framebuffer vs. what the blit produces (CRC-32 over RGB)"; capture
    ;;
  tier)
    echo "# resolution tier switch on $SERIAL — $(date '+%F %T')"
    echo "## before"; snap desktop.config.resolution desktop.x.pid desktop.session.pid; display
    for tier in 2K 1080p; do
      echo "## desktop_set resolution=$tier"
      "$S1" desktop_set "resolution=$tier" >/dev/null
      sleep 6
      snap desktop.config.resolution desktop.x.pid desktop.session.pid desktop.display.x11.detail; display
      echo "guest: $(guest 'xdpyinfo | grep dimensions | xargs; xwininfo -root -tree | grep -c Xfdesktop')"
      capture
    done
    ;;
  headless)
    echo "# Close Desktop (Keep Headless) and reopen on $SERIAL — $(date '+%F %T')"
    MARK="svbox-headless-$$"
    guest "nohup sh -c 'echo started > /tmp/$MARK; sleep 600' >/dev/null 2>&1 & echo marker job started" || true
    if [[ -n "${SVBOX_SSH:-}" ]]; then
      ( $SVBOX_SSH "for i in \$(seq 1 40); do date +%s; sleep 1; done" > "/tmp/$MARK.ssh" 2>&1 & )
      echo "ssh: ticking session started"
    fi
    echo "## before"; snap desktop.x.pid desktop.session.pid power.state; display; gfx_mem
    XTERM_BEFORE="$(guest 'pgrep -c xfce4-terminal; pgrep -x xfwm4; pgrep -x xfce4-panel' | xargs)"
    echo "desktop programs (terminal count, xfwm4 pid, panel pid): $XTERM_BEFORE"
    echo "## close from inside the app (same call as the window's button)"
    "$S0" desktop_close 1 >/dev/null 2>&1 || true
    sleep 6
    snap desktop.x.pid desktop.session.pid power.state; display; gfx_mem
    echo "display core threads while headless:"; display_threads
    echo "app processes: $(adb -s "$SERIAL" shell pidof com.spatialvbox.app com.spatialvbox.app:core | tr -d '\r')"
    echo "## the desktop keeps running without an output: draw something while headless"
    guest "xsetroot -solid '#204060' 2>/dev/null; xdpyinfo | grep dimensions | xargs" || true
    sleep 3; display
    echo "## reopen"
    open_desktop
    sleep 8
    snap desktop.x.pid desktop.session.pid power.state; display; gfx_mem
    echo "desktop programs after reopen: $(guest 'pgrep -c xfce4-terminal; pgrep -x xfwm4; pgrep -x xfce4-panel' | xargs)  (before: $XTERM_BEFORE)"
    capture
    if [[ -n "${SVBOX_SSH:-}" ]]; then
      sleep 2
      python3 - "/tmp/$MARK.ssh" <<'PY'
import sys
ticks = [int(line) for line in open(sys.argv[1]).read().split() if line.isdigit()]
gaps = [b - a for a, b in zip(ticks, ticks[1:])]
print(f"ssh: {len(ticks)} ticks received across close and reopen, largest gap {max(gaps) if gaps else 'n/a'} s")
PY
    fi
    ;;
  *)
    sed -n '2,14p' "$0" | sed 's/^# \{0,1\}//'
    exit 1
    ;;
esac
