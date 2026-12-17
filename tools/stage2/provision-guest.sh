#!/usr/bin/env bash
# Provision the Ubuntu 24.04 ARM64 guest for Stage 2, over the SSH entry of the running app:
#
#   1. apt packages: Xvfb, XFCE4, Mesa (Zink, llvmpipe, lavapipe), vulkan-tools, glmark2, gcc
#      (tools/stage2/guest/provision-desktop.sh, run inside the guest);
#   2. Mesa Turnip built for the guest by tools/stage2/build-turnip-guest.sh -> /opt/svbox/turnip
#      (the L1 rung of GpuTransport);
#   3. svbox-scanout, the guest half of the zero-copy pixel check, compiled in the guest from
#      tools/stage2/guest/svbox-scanout.c -> /usr/local/bin/svbox-scanout.
#
# Everything lands in the guest's system tree; user data (/root, /home, /workspace) is untouched.
# Re-running is safe. A guest reinstall (`guest_reinstall`) removes all of it again.
#
#   tools/stage2/provision-guest.sh [ssh-identity]      (default: tools/stage1/.cache/testkey)
#
# Needs: the app running, `adb forward tcp:8022 tcp:8022`, an authorised key (control panel, SSH
# tab), network access from the guest for apt, and tools/stage2/build-turnip-guest.sh run once.
set -euo pipefail

ROOT="$(cd "$(dirname "$0")/../.." && pwd)"
KEY="${1:-${SVBOX_SSH_KEY:-$ROOT/tools/stage1/.cache/testkey}}"
TURNIP="$ROOT/tools/stage2/.cache/turnip-guest"
OPTS=(-i "$KEY" -o StrictHostKeyChecking=no -o UserKnownHostsFile=/dev/null -o IdentitiesOnly=yes -o LogLevel=ERROR -o ServerAliveInterval=15)
run() { ssh -p 8022 "${OPTS[@]}" dev@127.0.0.1 "$@"; }
put() { scp -q -P 8022 "${OPTS[@]}" "$@"; }

[[ -f "$TURNIP/libvulkan_freedreno.so" ]] || { echo "run tools/stage2/build-turnip-guest.sh first" >&2; exit 1; }
(cd "$TURNIP" && shasum -a 256 -c SHA256SUMS >/dev/null) || { echo "Turnip build does not match its SHA256SUMS" >&2; exit 1; }

echo "== 1/3 desktop packages"
run 'cat > /root/provision-desktop.sh && chmod +x /root/provision-desktop.sh && /root/provision-desktop.sh' < "$ROOT/tools/stage2/guest/provision-desktop.sh"

echo "== 2/3 Mesa Turnip ($(cat "$TURNIP/MESA_COMMIT"))"
run 'mkdir -p /opt/svbox/turnip'
put "$TURNIP/libvulkan_freedreno.so" "$TURNIP/freedreno_icd.aarch64.json" "$TURNIP/MESA_COMMIT" "$TURNIP/SHA256SUMS" dev@127.0.0.1:/opt/svbox/turnip/
run 'cd /opt/svbox/turnip && sha256sum -c SHA256SUMS && ldd libvulkan_freedreno.so | grep "not found" && exit 1; VK_DRIVER_FILES=/opt/svbox/turnip/freedreno_icd.aarch64.json VK_ICD_FILENAMES=/opt/svbox/turnip/freedreno_icd.aarch64.json vulkaninfo --summary | grep -E "deviceName|apiVersion|driverInfo"'

echo "== 3/3 svbox-scanout"
put "$ROOT/tools/stage2/guest/svbox-scanout.c" dev@127.0.0.1:/usr/local/src/svbox-scanout.c 2>/dev/null || { run 'mkdir -p /usr/local/src'; put "$ROOT/tools/stage2/guest/svbox-scanout.c" dev@127.0.0.1:/usr/local/src/svbox-scanout.c; }
run 'gcc -O2 -o /usr/local/bin/svbox-scanout /usr/local/src/svbox-scanout.c -lvulkan && ls -la /usr/local/bin/svbox-scanout'

echo "guest provisioned. Start the desktop from the control panel (Desktop tab) or: tools/stage1/s1.py desktop_set enabled=true"
