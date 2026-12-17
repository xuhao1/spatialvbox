#!/usr/bin/env bash
# Installs Steam Big Picture (Pegasus Frontend ARM64 + PlayingKarrde/gameOS theme) inside the
# Ubuntu 24.04 ARM64 guest over SSH. Works on both the real PICO Space Pro headset and the
# arm64-v8a PICO Emulator (set STAGE1_SERIAL=emulator-5554 or <ip>:5555).
#
# If tools/stage4/.cache/bigpicture/pegasus-fe + gameOS.tar.gz exist locally, pushes them so
# installation takes seconds without compiling on the device. After a source build, pulls the
# built binary + theme back into tools/stage4/.cache/bigpicture/ for reuse.
#
#   tools/stage4/install-bigpicture.sh [--force-rebuild]
set -euo pipefail
ROOT="$(cd "$(dirname "$0")/../.." && pwd)"
G="$ROOT/tools/stage4/gssh.sh"
SRC="$ROOT/tools/stage4/guest"
CACHE="$ROOT/tools/stage4/.cache/bigpicture"
FORCE=0
[[ "${1:-}" == "--force-rebuild" ]] && FORCE=1

mkdir -p "$CACHE"
"$G" 'mkdir -p /opt/svbox/stage4/bin /usr/local/src/svbox /workspace/.svbox-bigpicture/cache'
"$G" --put "$SRC/svbox-bigpicture" "$SRC/svbox-bigpicture-sync" /opt/svbox/stage4/bin/
"$G" --put "$SRC/svbox-game-session" /opt/svbox/stage4/svbox-game-session
"$G" --put "$SRC/install-bigpicture.sh" /usr/local/src/svbox/
"$G" 'chmod 755 /opt/svbox/stage4/bin/svbox-bigpicture /opt/svbox/stage4/bin/svbox-bigpicture-sync /opt/svbox/stage4/svbox-game-session /usr/local/src/svbox/install-bigpicture.sh'

if [[ "$FORCE" == 0 && -f "$CACHE/pegasus-fe" ]]; then
  echo "Pushing cached ARM64 pegasus-fe..."
  "$G" --put "$CACHE/pegasus-fe" /workspace/.svbox-bigpicture/cache/pegasus-fe
  "$G" 'chmod 755 /workspace/.svbox-bigpicture/cache/pegasus-fe'
fi
if [[ "$FORCE" == 0 && -f "$CACHE/gameOS.tar.gz" ]]; then
  echo "Pushing cached gameOS theme..."
  "$G" --put "$CACHE/gameOS.tar.gz" /workspace/.svbox-bigpicture/cache/gameOS.tar.gz
  "$G" 'rm -rf /workspace/.svbox-bigpicture/cache/gameOS && tar xzf /workspace/.svbox-bigpicture/cache/gameOS.tar.gz -C /workspace/.svbox-bigpicture/cache/'
fi

"$G" "FORCE_REBUILD=$FORCE sh /usr/local/src/svbox/install-bigpicture.sh"

# Cache built ARM64 binary & gameOS theme locally on the host for fast future installs.
if [[ ! -f "$CACHE/pegasus-fe" || "$FORCE" == 1 ]]; then
  "$G" --get /opt/svbox/bigpicture/bin/pegasus-fe "$CACHE/pegasus-fe" && chmod 755 "$CACHE/pegasus-fe" || true
fi
if [[ ! -f "$CACHE/gameOS.tar.gz" || "$FORCE" == 1 ]]; then
  "$G" 'tar czf /tmp/gameOS.tar.gz -C /opt/svbox/bigpicture/themes gameOS' && "$G" --get /tmp/gameOS.tar.gz "$CACHE/gameOS.tar.gz" && "$G" 'rm -f /tmp/gameOS.tar.gz' || true
fi

python3 "$ROOT/tools/stage1/s1.py" snapshot game.installed
