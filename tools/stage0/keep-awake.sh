#!/usr/bin/env bash
# Keep an unworn headset awake for an automated test window by sending KEYCODE_WAKEUP every few
# seconds. Changes no setting; stop it and the headset sleeps again on its own.
#   tools/stage0/keep-awake.sh [max-seconds]     stop early with: touch tools/stage0/.cache/keep-awake.stop
set -euo pipefail
SERIAL="${STAGE0_SERIAL:-YOUR_DEVICE_SERIAL}"
MAX="${1:-600}"
STOP="$(cd "$(dirname "$0")" && pwd)/.cache/keep-awake.stop"
mkdir -p "$(dirname "$STOP")"; rm -f "$STOP"
END=$(( $(date +%s) + MAX ))
while [[ ! -f "$STOP" && $(date +%s) -lt $END ]]; do
  adb -s "$SERIAL" shell input keyevent KEYCODE_WAKEUP >/dev/null 2>&1 || true
  sleep 3
done
rm -f "$STOP"
