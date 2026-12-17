#!/bin/sh
# Runs inside the guest. Prepares what makes the first minutes of Cyberpunk 2077 less of a
# stutter: the persistent cache directories, the settings profile, and (optionally) a first
# start of the game that stays in the main menu while VKD3D-Proton compiles its pipelines.
#
#   prewarm.sh [--run <seconds>]      --run starts the game without Steam (needs it installed
#                                     in /workspace/steamapps/common/Cyberpunk 2077 and Steam
#                                     running or offline mode set up, as the game expects)
#
# Nothing here invents cache contents: a shader cache only fills by running the game.
set -eu
APP=1091500
GAME="/workspace/steamapps/common/Cyberpunk 2077"
CACHE="/workspace/steamapps/shadercache/svbox/$APP"
KIT="$(cd "$(dirname "$0")" && pwd)"
mkdir -p "$CACHE/vkd3d" "$CACHE/mesa"
echo "caches: $(du -sh "$CACHE/vkd3d" "$CACHE/mesa" | tr '\n' ' ')"
if [ ! -d "$GAME" ]; then
  echo "the game is not installed in $GAME yet (see README.md, step 3)"; exit 0
fi
SETTINGS="$(python3 "$KIT/apply-settings.py" --find "/workspace/steamapps/compatdata/$APP/pfx" 2>/dev/null || true)"
if [ -n "$SETTINGS" ]; then
  python3 "$KIT/apply-settings.py" "$SETTINGS"
else
  echo "no UserSettings.json yet: start the game once from Steam, quit at the main menu, run this again"
fi
if [ "${1:-}" = "--run" ]; then
  SECONDS_TO_RUN="${2:-600}"
  echo "starting the game for $SECONDS_TO_RUN s to fill the caches"
  timeout "$SECONDS_TO_RUN" "$KIT/run.sh" "$GAME" || true
  echo "caches now: $(du -sh "$CACHE/vkd3d" "$CACHE/mesa" | tr '\n' ' ')"
fi
