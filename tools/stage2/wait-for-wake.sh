#!/usr/bin/env bash
# An UNWORN headset turns its display off about every 70 s (sleep reason `lid_switch`) and
# tools/stage2/keep-awake.sh wakes it again within a few seconds. The spatial runtime reports
# 0 FPS while the display is off, so a measurement must fit between two such cycles. This script
# returns right after the next wake-up, leaving about 60 s of uninterrupted display time.
#   tools/stage2/wait-for-wake.sh [max-wait-seconds]
set -euo pipefail
SERIAL="${STAGE2_SERIAL:-YOUR_DEVICE_SERIAL}"
END=$(( $(date +%s) + ${1:-90} ))
while [[ $(date +%s) -lt $END ]]; do
  AGO="$(adb -s "$SERIAL" shell dumpsys power | sed -n 's/.*mLastWakeTime=[0-9]* (\([0-9]*\) ms ago).*/\1/p' | head -n 1)"
  if [[ -n "$AGO" && "$AGO" -lt 4000 ]]; then
    echo "display woke ${AGO} ms ago"
    exit 0
  fi
  sleep 1
done
echo "no wake-up seen" >&2
exit 1
