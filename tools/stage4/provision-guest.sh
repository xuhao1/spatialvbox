#!/usr/bin/env bash
# Provision the Ubuntu 24.04 ARM64 guest for Stage 4, over the SSH entry of the running app.
# Everything lands in the guest's system tree (/opt/svbox, /usr/local); downloads are cached in
# /workspace/.svbox-fex so a guest reinstall does not fetch them again. Re-running is safe.
#
#   1. Mesa Turnip with the Wayland WSI and libdrm (tools/stage4/build-turnip-guest.sh);
#   2. the gamepad shim and its test consumer for arm64 / x86_64 / i386, the x86 test programs
#      and the PRoot compatibility shim (tools/stage4/build-guest-tools.sh);
#   3. FEX-Emu with its x86 RootFS (guest/install-fex.sh), checked with real x86 binaries;
#   4. GE-Proton (native ARM64 Wine + FEX, VKD3D-Proton, DXVK) and MangoHud (guest/install-proton.sh);
#   5. the game session launcher, the MangoHud configuration, the pointer test client and the
#      D3D12 test program (tools/stage4/dx12/build.sh).
#
#   tools/stage4/provision-guest.sh [--with-x86_64-proton] [--skip-downloads]
#
# Needs: the app running, the test key authorised (tools/stage1/s1.py ssh_key_add), network
# access from the guest, Docker for steps 1 and 2 if their outputs are not built yet. Steam
# itself is a separate step: tools/stage4/install-steam.sh.
set -euo pipefail
ROOT="$(cd "$(dirname "$0")/../.." && pwd)"
G="$ROOT/tools/stage4/gssh.sh"
SRC="$ROOT/tools/stage4/guest"
TOOLS="$ROOT/tools/stage4/.cache/guest-tools"
TURNIP="$ROOT/tools/stage4/.cache/turnip-guest"
PROTON_ARGS=""; DOWNLOADS=1
for arg in "$@"; do case "$arg" in --with-x86_64-proton) PROTON_ARGS="--with-x86_64" ;; --skip-downloads) DOWNLOADS=0 ;; esac; done

[[ -f "$TURNIP/libvulkan_freedreno.so" ]] || "$ROOT/tools/stage4/build-turnip-guest.sh"
[[ -f "$TOOLS/libsvbox-gamepad.aarch64.so" ]] || "$ROOT/tools/stage4/build-guest-tools.sh"
[[ -f "$ROOT/tools/stage4/.cache/dx12/xinput-test.exe" ]] || "$ROOT/tools/stage4/dx12/build.sh"
(cd "$TURNIP" && shasum -a 256 -c SHA256SUMS >/dev/null) || { echo "Turnip build does not match its SHA256SUMS" >&2; exit 1; }

echo "== 1/5 Mesa Turnip ($(cat "$TURNIP/MESA_COMMIT"))"
"$G" 'mkdir -p /opt/svbox/turnip/new /opt/svbox/stage4/bin /opt/svbox/stage4/lib/aarch64-linux-gnu /opt/svbox/stage4/lib/x86_64-linux-gnu /opt/svbox/stage4/lib/i386-linux-gnu /usr/local/src/svbox /usr/local/lib/svbox'
"$G" --put "$TURNIP/libvulkan_freedreno.so" "$TURNIP/freedreno_icd.aarch64.json" "$TURNIP/MESA_COMMIT" "$TURNIP/SHA256SUMS" /opt/svbox/turnip/new/
"$G" 'cd /opt/svbox/turnip/new && sha256sum -c SHA256SUMS >/dev/null && mv -f * .. && cd .. && rmdir new && ldd libvulkan_freedreno.so | grep "not found" && exit 1; VK_ICD_FILENAMES=/opt/svbox/turnip/freedreno_icd.aarch64.json vulkaninfo --summary 2>/dev/null | grep -E "deviceName|driverInfo"; VK_ICD_FILENAMES=/opt/svbox/turnip/freedreno_icd.aarch64.json vulkaninfo 2>/dev/null | grep -E "VK_KHR_(wayland|xcb)_surface" | sort -u'

echo "== 2/5 gamepad shim, test programs"
"$G" --put "$TOOLS/libsvbox-gamepad.aarch64.so" /opt/svbox/stage4/lib/aarch64-linux-gnu/libsvbox-gamepad.so
"$G" --put "$TOOLS/libsvbox-gamepad.x86_64.so" /opt/svbox/stage4/lib/x86_64-linux-gnu/libsvbox-gamepad.so
"$G" --put "$TOOLS/libsvbox-gamepad.i386.so" /opt/svbox/stage4/lib/i386-linux-gnu/libsvbox-gamepad.so
"$G" --put "$TOOLS"/svbox-pad-test.* "$TOOLS"/x86-hello.* "$SRC/verify-fex.sh" "$SRC/svbox-proton" "$SRC/svbox-hud" "$SRC/svbox-bigpicture" "$SRC/svbox-bigpicture-sync" "$SRC/svbox-game-session" "$ROOT/tools/stage4/.cache/dx12/d3d12-triangle.exe" "$ROOT/tools/stage4/.cache/dx12/xinput-test.exe" /opt/svbox/stage4/bin/
"$G" --put "$SRC/MangoHud.conf" /opt/svbox/stage4/
"$G" --put "$SRC/svbox-proot-compat.c" "$SRC/svbox-wl-pointer.c" "$SRC/build-wl-pointer.sh" "$SRC/install-fex.sh" "$SRC/install-proton.sh" /usr/local/src/svbox/
"$G" 'mv -f /opt/svbox/stage4/bin/svbox-game-session /opt/svbox/stage4/svbox-game-session; chmod -R a+rX /opt/svbox/stage4; chmod 755 /opt/svbox/stage4/bin/* /opt/svbox/stage4/svbox-game-session; export DEBIAN_FRONTEND=noninteractive; dpkg -s libsdl2-2.0-0 xdotool x11-utils x11-apps >/dev/null 2>&1 || { apt-get update -qq; apt-get install -y -qq libsdl2-2.0-0 xdotool x11-utils x11-apps x11-xserver-utils >/dev/null; }; sh /usr/local/src/svbox/build-wl-pointer.sh >/dev/null && echo "pointer test client built"'

if [[ "$DOWNLOADS" == 1 ]]; then
  echo "== 3/5 FEX-Emu"
  "$G" 'sh /usr/local/src/svbox/install-fex.sh'
  "$G" 'sh /opt/svbox/stage4/bin/verify-fex.sh | grep -E "^(#|PASS|FAIL)"'
  echo "== 4/5 Proton and MangoHud"
  "$G" "sh /usr/local/src/svbox/install-proton.sh $PROTON_ARGS"
else
  echo "== 3/5 and 4/5 skipped (--skip-downloads)"
fi
echo "== 5/5 installed"
python3 "$ROOT/tools/stage1/s1.py" snapshot game.installed
echo "guest provisioned for Stage 4. Next: tools/stage4/install-steam.sh, or the tests tools/stage4/{input,zerocopy,audio,dx12}-test.sh"
