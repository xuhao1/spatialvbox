#!/usr/bin/env bash
# Provision the QEMU rehearsal VM of Stage 3 (PSW-11) inside the Ubuntu guest, over the SSH entry
# of the running app: QEMU + UEFI firmware (apt), a pinned Alpine Linux aarch64 UEFI cloud image,
# and a NoCloud seed carrying the SSH key, the GuestAgent and its exec token
# (tools/stage3/guest/provision-vm.sh). Everything lands in /workspace/.svbox-vm and the guest's
# system tree. Re-running is safe; it resets the VM to a fresh first boot.
#
#   tools/stage3/provision-vm.sh [ssh-identity] [--no-apt]   (default key: tools/stage3/.cache/testkey)
#
# Afterwards:  tools/stage1/s1.py vm_set enabled=true     and watch   tools/stage1/s1.py snapshot vm
# Needs: the app running, `adb forward tcp:8022 tcp:8022`, an authorised key, guest network access.
set -euo pipefail

ROOT="$(cd "$(dirname "$0")/../.." && pwd)"
KEY="$ROOT/tools/stage3/.cache/testkey"
APT=""
for arg in "$@"; do
  case "$arg" in
    --no-apt) APT="--no-apt" ;;
    *) KEY="$arg" ;;
  esac
done
OPTS=(-i "$KEY" -o StrictHostKeyChecking=no -o UserKnownHostsFile=/dev/null -o IdentitiesOnly=yes -o LogLevel=ERROR -o ServerAliveInterval=15)
run() { ssh -p 8022 "${OPTS[@]}" dev@127.0.0.1 "$@"; }

# The token that lets the core run commands in the VM through the GuestAgent. It never leaves
# the device: the core generates it and it travels inside the seed image.
TOKEN="$(python3 "$ROOT/tools/stage1/s1.py" vm_token | python3 -c 'import json,sys; print(json.load(sys.stdin)["token"])')"
run 'cat > /root/provision-vm.sh && chmod +x /root/provision-vm.sh' < "$ROOT/tools/stage3/guest/provision-vm.sh"
run 'cat > /root/svbox-vm-key.pub' < "$KEY.pub"
run "/root/provision-vm.sh /root/svbox-vm-key.pub '$TOKEN' $APT"
echo "VM provisioned. Start it with:  tools/stage1/s1.py vm_set enabled=true"
