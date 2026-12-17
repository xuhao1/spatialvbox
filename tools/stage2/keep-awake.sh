#!/usr/bin/env bash
# Keep an UNWORN headset awake for an automated test window: sends KEYCODE_WAKEUP every few
# seconds, and only while `sys.pxr.hmd.wear_status` is `far`. As soon as someone puts the headset
# on, it stops sending key events (the system keeps a worn headset awake by itself) and it never
# sends a sleep key. Changes no setting; when it stops, the headset sleeps again on its own.
#
#   tools/stage2/keep-awake.sh [max-seconds]      one instance at a time (pid file)
#   tools/stage2/keep-awake.sh stop
# Device: $STAGE2_SERIAL (default YOUR_DEVICE_SERIAL).
set -euo pipefail
SERIAL="${STAGE2_SERIAL:-YOUR_DEVICE_SERIAL}"
DIR="$(cd "$(dirname "$0")" && pwd)/.cache"
PIDFILE="$DIR/keep-awake.pid"
mkdir -p "$DIR"

if [[ "${1:-}" == "stop" ]]; then
  [[ -f "$PIDFILE" ]] && kill "$(cat "$PIDFILE")" 2>/dev/null || true
  rm -f "$PIDFILE"
  exit 0
fi
if [[ -f "$PIDFILE" ]] && kill -0 "$(cat "$PIDFILE")" 2>/dev/null; then
  echo "keep-awake already running (pid $(cat "$PIDFILE"))" >&2
  exit 1
fi
echo $$ > "$PIDFILE"
trap 'rm -f "$PIDFILE"' EXIT

MAX="${1:-600}"
END=$(( $(date +%s) + MAX ))
while [[ $(date +%s) -lt $END ]]; do
  WEAR="$(adb -s "$SERIAL" shell getprop sys.pxr.hmd.wear_status 2>/dev/null | tr -d '\r')"
  if [[ "$WEAR" == "far" ]]; then
    adb -s "$SERIAL" shell input keyevent KEYCODE_WAKEUP >/dev/null 2>&1 || true
  fi
  sleep 3
done
