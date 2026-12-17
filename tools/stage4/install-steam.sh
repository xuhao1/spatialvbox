#!/usr/bin/env bash
# Installs in the guest: the Steam client's launcher and steamcmd (guest/install-steam.sh), the
# wrappers svbox-steam and svbox-steamcmd, the SpatialVBox compatibility tool for Proton games
# and the Cyberpunk 2077 kit (tools/stage4/cyberpunk2077). Needs tools/stage4/provision-guest.sh first.
#   tools/stage4/install-steam.sh
set -euo pipefail
ROOT="$(cd "$(dirname "$0")/../.." && pwd)"
G="$ROOT/tools/stage4/gssh.sh"
SRC="$ROOT/tools/stage4/guest"
"$G" --put "$SRC/install-steam.sh" /usr/local/src/svbox/
"$G" --put "$SRC/svbox-steam" "$SRC/svbox-steamcmd" /opt/svbox/stage4/bin/
"$G" 'chmod 755 /opt/svbox/stage4/bin/svbox-steam /opt/svbox/stage4/bin/svbox-steamcmd && sh /usr/local/src/svbox/install-steam.sh'
# The Cyberpunk 2077 kit and the compatibility tool for games started from Steam.
# Note: Steam's compatibility tool key must NOT contain "arm64" because the x86 Steam client
# filters out tools whose name implies a foreign target platform.
KIT="$ROOT/tools/stage4/cyberpunk2077"
"$G" 'rm -rf /home/svbox/.local/share/Steam/compatibilitytools.d/svbox-proton-arm64 && mkdir -p /opt/svbox/stage4/cyberpunk2077 /home/svbox/.local/share/Steam/compatibilitytools.d/svbox-proton'
"$G" --put "$KIT/apply-settings.py" "$KIT/settings-720p-low.json" "$KIT/UserSettings.template.json" "$KIT/prewarm.sh" "$KIT/run.sh" "$KIT/launch-options.txt" /opt/svbox/stage4/cyberpunk2077/
# The compatibility tool's script also where a game started without the Steam client finds it.
"$G" --put "$KIT/compatibilitytool/svbox-proton-run" /opt/svbox/stage4/bin/
"$G" --put "$KIT/compatibilitytool/compatibilitytool.vdf" "$KIT/compatibilitytool/toolmanifest.vdf" "$KIT/compatibilitytool/svbox-proton-run" /home/svbox/.local/share/Steam/compatibilitytools.d/svbox-proton/
"$G" 'chmod 755 /opt/svbox/stage4/bin/svbox-proton-run /opt/svbox/stage4/cyberpunk2077/*.sh /opt/svbox/stage4/cyberpunk2077/*.py /home/svbox/.local/share/Steam/compatibilitytools.d/svbox-proton/svbox-proton-run; chown -R svbox:svbox /home/svbox 2>/dev/null; true'
python3 "$ROOT/tools/stage1/s1.py" snapshot game.installed
