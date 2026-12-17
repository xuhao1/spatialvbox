#!/usr/bin/env bash
# Stage 4 Game Profile walk-through on the real device (PSW-13): what one tap on "Launch Game
# Mode" does, with a real Direct3D 12 program as the game (the Steam client itself cannot start
# on this kernel, see the report), then the offline proof, then leaving Game Mode.
#
#   1. desktop as a user has it (X11 XFCE4, audio); note the settings;
#   2. game_set active=true: XFCE4 and code-server are gone, the lean Wayland session runs the
#      game with MangoHud, Turnip zero-copy, low-latency audio, the gamepad bridge; the game's
#      window takes the main screen; RAM limits are the game ones;
#   3. offline proof: network mode None while the game keeps running; back again;
#   4. the default launcher (Steam Big Picture): what the session shows;
#   5. game_set active=false: every setting is back, XFCE4 runs again.
#
#   tools/stage4/game-mode-test.sh [out-dir]      default: docs/validation/stage4-assets
set -uo pipefail
source "$(dirname "$0")/lib.sh"
OUT="${1:-$ROOT/docs/validation/stage4-assets}"
mkdir -p "$OUT/logs"
SAMPLE="$ROOT/tools/stage4/android/zc-sample.py"
CAPTURE_DIR=/data/data/com.spatialvbox.app/files/core/run/capture-s4
# The stand-in game goes through the same script a real game does (the Steam compatibility
# tool's svbox-proton-run, which tools/stage4/cyberpunk2077/run.sh calls), into the test prefix.
GAME='cd /tmp; SteamAppId=svbox exec /opt/svbox/stage4/bin/svbox-proton-run waitforexitandrun /opt/svbox/stage4/bin/d3d12-triangle.exe --frames 100000000 --vsync'
settings() { python3 "$S1" snapshot desktop.config net.config.mode game.ram_limits | python3 -c "
import json,sys; d=json.load(sys.stdin); c=d['desktop.config']
print(f\"server {c['server']}, session {c['session']}, presenter {c['presenter']}, audio {c['audio']}/low-latency {c['audio_low_latency']}, gamepad {c['gamepad']}, code-server {c['code_server']['enabled']}, net {d['net.config.mode']}, ram soft/hard {d['game.ram_limits']['soft_mb']}/{d['game.ram_limits']['hard_mb']} MiB\")"; }
window_field() { python3 "$S1" snapshot desktop.display.wayland.windows | python3 -c "
import json,sys; w=[x for x in (json.load(sys.stdin)['desktop.display.wayland.windows'] or []) if 'D3D12' in x['title']]
print(w[0]['$1'] if w else '')"; }
capture() {
  python3 "$S1" display_request --json "{\"request\":\"window_capture\",\"args\":{\"window\":$1,\"path\":\"$CAPTURE_DIR/$2.png\"}}" 2>&1 | tr -d '\n' | cut -c1-220; echo
  adb -s "$SERIAL" exec-out run-as com.spatialvbox.app cat "$CAPTURE_DIR/$2.png" > "$OUT/$2.png" 2>/dev/null
  file "$OUT/$2.png" | cut -c1-110
}
guest_net() { "$GSSH" 'code=$(curl -m 6 -s -o /dev/null -w "%{http_code}" https://store.steampowered.com/ 2>/dev/null); echo "https store.steampowered.com -> ${code:-000}; /run/svbox/net-mode: $(cat /run/svbox/net-mode)"'; }

require_guest_idle
keep_awake 1200
{
echo "# Stage 4 Game Profile test on $SERIAL — $(date '+%F %T') — core $(field version)"
echo "## 1. Before: the desktop"
python3 "$S1" desktop_set enabled=true server=X11 audio=true audio_low_latency=false >/dev/null
wait_field desktop.session.state Running 120; sleep 6
desktop_in_front 8
BEFORE="$(settings)"; echo "settings: $BEFORE"
check "XFCE4 is the session" "XFCE4" "$(field game.session.detail)"
echo "guest processes: xfce4-session $("$GSSH" 'pgrep -c xfce4-session')"
echo "memory: $(adb -s "$SERIAL" shell cat /proc/meminfo | grep -E "MemAvailable|GfxTotal" | tr -s ' ' | tr '\n' ' ')"

echo "## 2. One tap: Launch Game Mode (launcher = custom command, a Direct3D 12 program)"
require_unworn
START=$(python3 -c 'import time; print(time.time())')
python3 "$S1" game_set active=true launcher=Command "command=$GAME" mangohud=true | grep -i error
wait_field game.session.state Running 120
desktop_in_front 4
end=$(( $(date +%s) + 90 )); while [[ $(date +%s) -lt $end && "$(window_field presenting)" != "True" ]]; do sleep 1; done
echo "time from the tap to the game presenting: $(python3 -c "import time; print(round(time.time() - $START, 1))") s"
echo "settings: $(settings)"
check "Game Mode is active" "True" "$(field game.active)"
check "session is the game session" "Game" "$(field desktop.config.session)"
check "display server is the Wayland compositor" "Wayland" "$(field desktop.config.server)"
check "low-latency audio is on" "True" "$(field desktop.config.audio_low_latency)"
check "gamepad bridge is on" "Listening" "$(field desktop.display.gamepad.state)"
check "code-server is off" "False" "$(python3 "$S1" snapshot desktop.config | python3 -c "import json,sys; print(json.load(sys.stdin)['desktop.config']['code_server']['enabled'])")"
check "XFCE4 is gone" "0" "$("$GSSH" 'pgrep -c xfce4-session')"
check "the game's window has the main screen" "True" "$(window_field primary)"
check "it is presented without composition" "True" "$(window_field direct)"
echo "RAM reclaim (the core measures it 25 s after entering): before $(field game.reclaim | cut -c1-120)"
echo "RAM limits: $(field game.ram_limits)"
ID="$(window_field id)"
python3 "$S1" display_request --json "{\"request\":\"window_check\",\"args\":{\"window\":$ID}}" >/dev/null 2>&1
"$ROOT/tools/stage2/wait-for-wake.sh" 90
python3 "$SAMPLE" "$ID" 20 --label "game in Game Mode (d3d12, vkd3d-proton, 1280x720 on the main screen)"
capture 0 "game-mode-dx12-mangohud"
echo "RAM reclaim, measured: $(field game.reclaim)"
echo "memory: $(adb -s "$SERIAL" shell cat /proc/meminfo | grep -E "MemAvailable|GfxTotal" | tr -s ' ' | tr '\n' ' ')"

echo "## 3. Offline proof: network mode None while the game runs"
require_guest_idle   # the next step takes the VM off the network for about a minute
echo "before: $(guest_net)"
python3 "$S1" game_offline enabled=true >/dev/null; sleep 6
check "offline proof is active" "True" "$(python3 "$S1" snapshot game.offline_proof | python3 -c "import json,sys; print(json.load(sys.stdin)['game.offline_proof']['active'])")"
check "network mode is None" "None" "$(field net.config.mode)"
OFF="$(guest_net)"; echo "offline: $OFF"
check "the VM cannot reach the network" "-> 000" "$OFF"
check "the VM sees the mode" "none" "$OFF"
"$ROOT/tools/stage2/wait-for-wake.sh" 90
python3 "$SAMPLE" "$ID" 12 --label "game during the offline proof"
capture 0 "game-mode-offline-proof"
python3 "$ROOT/tools/stage4/cyberpunk2077/telemetry.py" --seconds 22 --interval 5 --capture-every 15 --out "$OUT/telemetry" | sed 's/^/telemetry: /'
python3 "$S1" game_offline enabled=false >/dev/null; sleep 8
check "network mode is back" "Mirrored" "$(field net.config.mode)"
echo "after: $(guest_net)"
check "the game survived the offline proof" "True" "$(window_field direct)"

echo "## 4. The default launcher: Steam Big Picture"
python3 "$S1" game_set active=true launcher=SteamBigPicture | grep -i error; sleep 25
echo "session: $(field game.session.state) / $(field game.session.detail)"
echo "session log: $("$GSSH" 'grep -E "^== game|^NOTICE" /tmp/svbox-game-session.log | tail -2 | cut -c1-260' | tr '\n' '|')"
echo "user namespaces in this kernel: $("$GSSH" '[ -e /proc/self/ns/user ] && echo yes || echo "no (/proc/self/ns/user does not exist)"')"

echo "## 5. Leaving Game Mode"
python3 "$S1" game_set active=false >/dev/null
wait_field desktop.config.session Desktop 30; wait_field game.session.state Running 120; sleep 8
AFTER="$(settings)"; echo "settings: $AFTER"
if [[ "$AFTER" == "$BEFORE" ]]; then echo "PASS  every setting is what it was before Game Mode"; else echo "FAIL  settings differ: before [$BEFORE] after [$AFTER]"; fi
check "XFCE4 is back" "XFCE4" "$(field game.session.detail)"
check "Game Mode is off" "False" "$(field game.active)"
echo "guest processes: xfce4-session $("$GSSH" 'pgrep -c xfce4-session'), wine $("$GSSH" 'pgrep -c -f "[w]ineserver"')"
python3 "$S1" desktop_set audio=false >/dev/null
} 2>&1 | tee "$OUT/logs/game-mode.log"
"$ROOT/tools/stage2/keep-awake.sh" stop
grep -q "^FAIL" "$OUT/logs/game-mode.log" && exit 1
exit 0
