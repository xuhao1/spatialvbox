#!/usr/bin/env bash
# Builds the debug APK, installs it on the headset (keeping its data) and starts it again.
# Refuses to touch a worn headset. Usage: tools/stage4/deploy.sh [--no-build]
set -euo pipefail
ROOT="$(cd "$(dirname "$0")/../.." && pwd)"
SERIAL="${STAGE1_SERIAL:-YOUR_DEVICE_SERIAL}"
export JAVA_HOME="${JAVA_HOME:-/Applications/Android Studio.app/Contents/jbr/Contents/Home}"
export PATH="$HOME/.cargo/bin:$PATH"
cd "$ROOT"
if [[ "${1:-}" != "--no-build" ]]; then
  ./gradlew assembleDebug -q 2>&1 | grep -E "error|warning: unused|FAILED|Finished" || true
fi
WEAR="$(adb -s "$SERIAL" shell getprop sys.pxr.hmd.wear_status | tr -d '\r')"
[[ "$WEAR" == "far" ]] || { echo "headset is worn ($WEAR): not installing" >&2; exit 2; }
pico-cli app install app-shell/build/outputs/apk/debug/app-shell-debug.apk --replace --device "$SERIAL" 2>&1 | tail -1
pico-cli app launch com.spatialvbox.app --device "$SERIAL" >/dev/null 2>&1
for _ in $(seq 1 30); do
  sleep 1
  python3 tools/stage1/s1.py snapshot runtime.guest_state 2>/dev/null | grep -q Running && break
done
python3 tools/stage1/s1.py snapshot version runtime.guest_state | tr -d '\n'; echo
