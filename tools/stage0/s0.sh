#!/usr/bin/env bash
# Stage 0 automation helper: send one command to the app's adb-only control socket and print the
# probe log it produced.
#   tools/stage0/s0.sh <cmd> [wait-seconds] [key=value ...]
# Example: tools/stage0/s0.sh guest 5 'sh=uname -a'
# Commands are listed in app-shell/.../stage0/Stage0Commands.kt.
# Device: $STAGE0_SERIAL (default YOUR_DEVICE_SERIAL).
set -euo pipefail
SERIAL="${STAGE0_SERIAL:-YOUR_DEVICE_SERIAL}"
PORT="${STAGE0_PORT:-18090}"
CMD="$1"; WAIT="${2:-3}"; shift; shift || true
LINE="$CMD"
for arg in "$@"; do LINE+=$'\t'"$arg"; done
adb -s "$SERIAL" forward "tcp:$PORT" localabstract:spatialvbox-stage0 >/dev/null
adb -s "$SERIAL" logcat -c
REPLY="$(printf '%s\n' "$LINE" | /usr/bin/nc -w 5 127.0.0.1 "$PORT" || true)"
echo "reply: ${REPLY:-<none>}"
sleep "$WAIT"
adb -s "$SERIAL" logcat -d -s SVBoxStage0:V SVBoxInput:V | grep -v -- '--------- beginning' | cut -d' ' -f6- || true
