#!/bin/sh
# Runs inside the guest. Installs Proton (Wine + DXVK + VKD3D-Proton) and MangoHud:
#
#   1. GE-Proton, pinned by version and verified with the release's SHA-512 file. Two builds:
#        aarch64  native ARM64 Wine with FEX-Emu inside it as the x86 JIT (libarm64ecfex /
#                 libwow64fex): Valve's ARM64 route, and the one Game Mode uses;
#        x86_64   the classic build, run whole under FEX-Emu; kept as the measured comparison
#                 (`--with-x86_64`, about 1.6 GB more).
#   2. the PRoot compatibility shim in Wine's loader: Android's SELinux policy refuses
#      mprotect(PROT_EXEC) on a modified private file mapping, which is how Wine loads every PE
#      image (see tools/stage4/guest/svbox-proot-compat.c). Without it no Windows program starts.
#   3. MangoHud for the HOST architecture: with native Wine the Vulkan loader, and so every
#      Vulkan layer, is arm64.
#
# Re-running is safe. Needs install-fex.sh first (it builds the shim) and network access.
set -eu
export DEBIAN_FRONTEND=noninteractive
VERSION="GE-Proton11-17"
BASE="https://github.com/GloriousEggroll/proton-ge-custom/releases/download/$VERSION"
DEST=/opt/svbox/proton
CACHE=/workspace/.svbox-fex/dl
SHIM=/usr/local/lib/svbox/libsvbox-proot-compat.so
SRC="$(cd "$(dirname "$0")" && pwd)"
ARCHES="aarch64"
[ "${1:-}" = "--with-x86_64" ] && ARCHES="aarch64 x86_64"
[ -f "$SHIM" ] || { echo "run install-fex.sh first (it builds $SHIM)" >&2; exit 1; }
mkdir -p "$DEST" "$CACHE"

for arch in $ARCHES; do
  echo "== $VERSION ($arch)"
  if [ ! -x "$DEST/$VERSION-$arch/proton" ]; then
    curl -fSL -C - -o "$CACHE/$VERSION-$arch.tar.gz" "$BASE/$VERSION-$arch.tar.gz"
    curl -fsSL -o "$CACHE/$VERSION-$arch.tar.gz.sha512sum" "$BASE/$VERSION-$arch.sha512sum"
    (cd "$CACHE" && sha512sum -c "$VERSION-$arch.tar.gz.sha512sum")
    tar xzf "$CACHE/$VERSION-$arch.tar.gz" -C "$DEST"
  fi
  du -sh "$DEST/$VERSION-$arch" | sed 's/^/installed: /'
done
ln -sfn "$VERSION-aarch64" "$DEST/current"

echo "== PRoot compatibility shim in the native Wine loader"
# lib/wine/aarch64-unix/wine is the loader every Windows process really runs in (bin/wine only
# starts it), so that is the one that matters; the launchers are patched for good measure.
gcc -O2 -fPIC -shared -Wall -o "$SHIM" "$SRC/svbox-proot-compat.c" -ldl
for wine in "$DEST/$VERSION-aarch64/files/lib/wine/aarch64-unix/wine" "$DEST/$VERSION-aarch64/files/bin/wine" "$DEST/$VERSION-aarch64/files/bin-arm64/wine"; do
  [ -f "$wine" ] && [ ! -L "$wine" ] || continue
  [ -f "$wine.orig" ] || cp -p "$wine" "$wine.orig"
  if ! patchelf --print-needed "$wine" | grep -q libsvbox-proot-compat; then
    cp -p "$wine.orig" "$wine.new" && chmod u+w "$wine.new" && patchelf --add-needed "$SHIM" "$wine.new" && chmod 755 "$wine.new" && mv -f "$wine.new" "$wine"
  fi
  echo "$wine loads first: $(patchelf --print-needed "$wine" | head -1)"
done

echo "== MangoHud (arm64 Vulkan layer) and tools"
# libxkbregistry0: needed by Wine's Wayland driver, not pulled in by anything else here.
dpkg -s mangohud libxkbregistry0 >/dev/null 2>&1 || { apt-get update -qq; apt-get install -y -qq mangohud libxkbregistry0 >/dev/null; }
dpkg -s python3 >/dev/null 2>&1 || apt-get install -y -qq python3 >/dev/null
mangohud --version 2>/dev/null | head -1 || dpkg -s mangohud | grep '^Version'
"$DEST/current/files/bin/wine" --version
echo "Proton is installed in $DEST/current. Run a Windows program with: /opt/svbox/stage4/bin/svbox-proton <program.exe>"
