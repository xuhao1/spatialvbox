#!/usr/bin/env bash
# Provision the Ubuntu 24.04 ARM64 guest for Stage 3, over the SSH entry of the running app:
#
#   1. apt packages: Xwayland, Wayland terminals and test clients, wl-clipboard, PulseAudio,
#      libwayland-dev / wayland-protocols (tools/stage3/guest/provision-wayland.sh);
#   2. svbox-wl-zerocopy, the guest half of the Wayland zero-copy pixel check, compiled in the
#      guest from tools/stage3/guest/svbox-wl-zerocopy.c (which includes the Stage 2 Vulkan code
#      of tools/stage2/guest/svbox-scanout.c) -> /usr/local/bin/svbox-wl-zerocopy.
#
# Everything lands in the guest's system tree; user data (/root, /home, /workspace) is untouched.
# Re-running is safe. Needs the Stage 2 provisioning (tools/stage2/provision-guest.sh) first.
#
#   tools/stage3/provision-guest.sh [ssh-identity] [--no-apt]   (default key: tools/stage3/.cache/testkey)
#
# Needs: the app running, `adb forward tcp:8022 tcp:8022`, an authorised key (control panel, SSH
# tab, or `tools/stage1/s1.py ssh_key_add key=...`), and network access from the guest for apt.
set -euo pipefail

ROOT="$(cd "$(dirname "$0")/../.." && pwd)"
KEY="$ROOT/tools/stage3/.cache/testkey"
APT=1
for arg in "$@"; do
  case "$arg" in
    --no-apt) APT=0 ;;
    *) KEY="$arg" ;;
  esac
done
OPTS=(-i "$KEY" -o StrictHostKeyChecking=no -o UserKnownHostsFile=/dev/null -o IdentitiesOnly=yes -o LogLevel=ERROR -o ServerAliveInterval=15)
run() { ssh -p 8022 "${OPTS[@]}" dev@127.0.0.1 "$@"; }
put() { scp -q -P 8022 "${OPTS[@]}" "$@"; }

if [[ "$APT" == 1 ]]; then
  echo "== 1/2 Wayland, audio and toolchain packages"
  run 'cat > /root/provision-wayland.sh && chmod +x /root/provision-wayland.sh && /root/provision-wayland.sh' < "$ROOT/tools/stage3/guest/provision-wayland.sh"
fi

echo "== 2/2 svbox-wl-zerocopy"
run 'mkdir -p /usr/local/src/svbox'
put "$ROOT/tools/stage3/guest/svbox-wl-zerocopy.c" "$ROOT/tools/stage3/guest/build-wl-zerocopy.sh" "$ROOT/tools/stage2/guest/svbox-scanout.c" \
    "$ROOT/display-core/rust/protocols/svbox-allocator-v1.xml" dev@127.0.0.1:/usr/local/src/svbox/
run 'sh /usr/local/src/svbox/build-wl-zerocopy.sh'

echo "guest provisioned for Stage 3. Switch the desktop to the Wayland compositor with:"
echo "  tools/stage1/s1.py desktop_set enabled=true server=Wayland"
