#!/bin/sh
# Runs inside the guest. Unpacks the Steam client's launcher (Valve's steam.deb) to
# /opt/svbox/steam-launcher, for the wrapper /opt/svbox/stage4/bin/svbox-steam next to the other tools.
# The client itself (about 1.5 GB) is downloaded by Steam on its first start, into the home
# directory of the user `svbox` (Steam refuses to run as root).
set -eu
ROOTFS=/opt/svbox/fex-rootfs/Ubuntu_24_04
CACHE=/workspace/.svbox-fex/dl
URL=https://cdn.cloudflare.steamstatic.com/client/installer/steam.deb
[ -d "$ROOTFS/usr" ] || { echo "run install-fex.sh first" >&2; exit 1; }
mkdir -p "$CACHE"
[ -s "$CACHE/steam.deb" ] || curl -fL --retry 3 -o "$CACHE/steam.deb" "$URL"
echo "steam.deb: $(dpkg-deb -f "$CACHE/steam.deb" Package Version Architecture | tr '\n' ' ')"
# Unpacked beside the guest's own files, not into the x86 RootFS: Valve's launcher changes into
# its own directory, and a directory that exists only in FEX's RootFS overlay cannot be a
# working directory. The launcher finds its bootstrap archive next to itself.
LAUNCHER=/opt/svbox/steam-launcher
rm -rf "$LAUNCHER" "$ROOTFS/usr/lib/steam" "$ROOTFS/usr/bin/steam" "$ROOTFS/usr/bin/steamdeps"
# The RootFS must keep /lib as the symlink to usr/lib: the 32-bit loader is /lib/ld-linux.so.2.
# (Unpacking steam.deb INTO the RootFS turns it into a directory holding two udev rules, after
# which no i386 program starts: "Invalid or Unsupported elf file". Repaired here if it happened.)
if [ -d "$ROOTFS/lib" ] && [ ! -L "$ROOTFS/lib" ]; then
  rm -rf "$ROOTFS/lib/udev" && rmdir "$ROOTFS/lib" && ln -s usr/lib "$ROOTFS/lib" && echo "repaired $ROOTFS/lib -> usr/lib"
fi
mkdir -p "$LAUNCHER" && dpkg-deb -x "$CACHE/steam.deb" "$LAUNCHER"
chmod -R a+rX "$LAUNCHER"
ls "$LAUNCHER/usr/lib/steam/"
id svbox >/dev/null 2>&1 || useradd -m -u 1000 -s /bin/bash svbox
mkdir -p /home/svbox /workspace/steamapps
# FEX reads its configuration from the home directory of whoever runs it: the same RootFS and
# thunk settings for `svbox` as install-fex.sh wrote for root.
mkdir -p /home/svbox/.fex-emu
sed 's|/root/.fex-emu|/home/svbox/.fex-emu|g' /root/.fex-emu/Config.json > /home/svbox/.fex-emu/Config.json
cp -f /root/.fex-emu/thunks.json /home/svbox/.fex-emu/thunks.json
chown -R svbox:svbox /home/svbox /workspace/steamapps 2>/dev/null || true
# steamcmd: the command-line client, which works without containers (see svbox-steamcmd).
mkdir -p /home/svbox/steamcmd
[ -x /home/svbox/steamcmd/steamcmd.sh ] || curl -fsSL https://steamcdn-a.akamaihd.net/client/installer/steamcmd_linux.tar.gz | tar xz -C /home/svbox/steamcmd
chown -R svbox:svbox /home/svbox 2>/dev/null || true
echo "Steam launcher installed. Start it in Game Mode (Game tab), or by hand: /opt/svbox/stage4/bin/svbox-steam -gamepadui"
