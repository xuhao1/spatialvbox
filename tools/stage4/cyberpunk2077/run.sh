#!/bin/sh
# Runs inside the guest: starts Cyberpunk 2077 WITHOUT the Steam client, the way Steam's launch
# options (launch-options.txt) and the compatibility tool would. This is the command for Game
# Mode's "Custom command" launcher on this headset, where the graphical Steam client cannot run:
#
#   Game tab > Launcher: Custom command > /opt/svbox/stage4/cyberpunk2077/run.sh
#   or:  tools/stage1/s1.py game_set active=true launcher=Command command=/opt/svbox/stage4/cyberpunk2077/run.sh
#
#   run.sh [game-directory] [extra game arguments...]
GAME="${1:-/workspace/steamapps/common/Cyberpunk 2077}"; [ $# -gt 0 ] && shift
EXE="$GAME/bin/x64/Cyberpunk2077.exe"
if [ ! -f "$EXE" ]; then
  MESSAGE="Cyberpunk 2077 is not installed in $GAME (no bin/x64/Cyberpunk2077.exe). Install it with: svbox-steamcmd --install 1091500 \"$GAME\""
  echo "$MESSAGE" >&2
  # In the game session the message is the only thing on screen; it goes away by itself.
  if [ -n "${SVBOX_GAME_MODE:-}" ] && [ -n "${DISPLAY:-}" ] && command -v xmessage >/dev/null 2>&1; then
    xmessage -center -timeout 120 "$MESSAGE"
  fi
  exit 1
fi
cd "$GAME/bin/x64"
export SteamAppId=1091500 SteamGameId=1091500
export STEAM_COMPAT_DATA_PATH=/workspace/steamapps/compatdata/1091500
export MANGOHUD="${MANGOHUD:-1}" VKD3D_FRAME_RATE="${VKD3D_FRAME_RATE:-0}" MESA_VK_WSI_PRESENT_MODE="${MESA_VK_WSI_PRESENT_MODE:-mailbox}"
[ -n "${VKD3D_CONFIG:-}" ] && export VKD3D_CONFIG
# On unified-memory 16 GiB Android headsets Turnip exposes most of RAM as DEVICE_LOCAL VRAM; cap
# DXGI's reported budget so REDengine streams within Android LMKD headroom instead of filling KGSL.
export DXVK_CONFIG="${DXVK_CONFIG:-dxgi.maxDeviceMemory = 1792; dxgi.maxSharedMemory = 1024}"
# Under Steam the client hides the Wayland socket from itself; here nothing did.
export SVBOX_WAYLAND_DISPLAY="${SVBOX_WAYLAND_DISPLAY:-${WAYLAND_DISPLAY:-}}"
exec /opt/svbox/stage4/bin/svbox-proton-run waitforexitandrun "$EXE" --launcher-skip -skipStartScreen "$@"
