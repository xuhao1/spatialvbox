#!/bin/sh
# Runs inside the Ubuntu 24.04 ARM64 guest (as its root). Installs the x86 / x86_64 translation
# layer of Stage 4:
#
#   1. FEX-Emu from the project's PPA (ppa:fex-emu/fex, package fex-emu-armv8.4);
#   2. the x86_64 + i386 RootFS FEX needs on an ARM64 host (Ubuntu 24.04 image from
#      rootfs.fex-emu.gg, verified by size, unpacked to /opt/svbox/fex-rootfs/Ubuntu_24_04;
#      FEX normally mounts the image with FUSE, which a PRoot guest does not have);
#   3. libsvbox-proot-compat.so, added to the FEX binary as a DT_NEEDED entry: under PRoot FEX
#      cannot start child programs without it (see tools/stage4/guest/svbox-proot-compat.c);
#   4. FEX's configuration: the RootFS, and the Vulkan thunk so x86 Vulkan reaches the native
#      (arm64) Turnip driver.
#
# Re-running is safe: finished steps are skipped. Needs network access for steps 1 and 2.
set -eu
export DEBIAN_FRONTEND=noninteractive
ROOTFS_URL="https://rootfs.fex-emu.gg/Ubuntu_24_04/2026-08-11/Ubuntu_24_04.sqsh"
ROOTFS_BYTES=525615104
ROOTFS=/opt/svbox/fex-rootfs/Ubuntu_24_04
CACHE=/workspace/.svbox-fex
SHIM=/usr/local/lib/svbox/libsvbox-proot-compat.so
SRC=/usr/local/src/svbox

echo "== 1/4 FEX-Emu"
if ! command -v FEX >/dev/null 2>&1; then
  apt-get update -qq
  apt-get install -y -qq software-properties-common squashfs-tools patchelf file curl gcc libc6-dev >/dev/null
  add-apt-repository -y ppa:fex-emu/fex >/dev/null 2>&1
  apt-get install -y -qq fex-emu-armv8.4 >/dev/null
fi
command -v patchelf >/dev/null 2>&1 || apt-get install -y -qq patchelf >/dev/null
FEXGetConfig --version | sed 's/^/FEX-Emu /'

echo "== 2/4 x86 RootFS"
if [ ! -e "$ROOTFS/usr/lib/x86_64-linux-gnu/libc.so.6" ]; then
  mkdir -p "$CACHE" "$(dirname "$ROOTFS")"
  curl -fSL -C - -o "$CACHE/Ubuntu_24_04.sqsh" "$ROOTFS_URL"
  [ "$(stat -c %s "$CACHE/Ubuntu_24_04.sqsh")" = "$ROOTFS_BYTES" ] || { echo "RootFS image has the wrong size" >&2; exit 1; }
  # Device nodes cannot be created by an unprivileged process; the RootFS does not need them.
  unsquashfs -f -no-xattrs -ignore-errors -d "$ROOTFS" "$CACHE/Ubuntu_24_04.sqsh" >/dev/null
fi
du -sh "$ROOTFS" | sed 's/^/RootFS: /'

echo "== 3/4 PRoot compatibility shim"
mkdir -p "$(dirname "$SHIM")"
gcc -O2 -fPIC -shared -Wall -o "$SHIM" "$SRC/svbox-proot-compat.c" -ldl
chmod 755 "$SHIM"
[ -f /usr/bin/FEX.orig ] || cp -p /usr/bin/FEX /usr/bin/FEX.orig
if ! patchelf --print-needed /usr/bin/FEX | grep -q libsvbox-proot-compat; then
  cp -p /usr/bin/FEX.orig /usr/bin/FEX.new
  patchelf --add-needed "$SHIM" /usr/bin/FEX.new
  mv /usr/bin/FEX.new /usr/bin/FEX
fi
patchelf --print-needed /usr/bin/FEX | head -1 | sed 's/^/FEX loads first: /'

echo "== 4/4 configuration"
for home in /root /home/svbox; do
  [ -d "$home" ] || continue
  mkdir -p "$home/.fex-emu"
  cat > "$home/.fex-emu/Config.json" <<JSON
{"Config":{"RootFS":"$ROOTFS","ThunkHostLibs":"/usr/lib/aarch64-linux-gnu/fex-emu/HostThunks","ThunkGuestLibs":"/usr/share/fex-emu/GuestThunks","ThunkConfig":"$home/.fex-emu/thunks.json"}}
JSON
  # Vulkan only. The Wayland thunk lacks symbols libdecor needs (SDL2 then fails to load).
  echo '{"ThunksDB":{"Vulkan":1}}' > "$home/.fex-emu/thunks.json"
done
[ -d /home/svbox ] && chown -R svbox:svbox /home/svbox/.fex-emu 2>/dev/null || true
echo "FEX-Emu is installed. Check it with: sh /opt/svbox/stage4/bin/verify-fex.sh"
