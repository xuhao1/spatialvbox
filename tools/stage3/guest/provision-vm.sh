#!/bin/sh
# Runs inside the Ubuntu guest. Prepares everything the QEMU rehearsal VM needs:
#
#   1. QEMU (system emulator for aarch64, qemu-img), the UEFI firmware and genisoimage;
#   2. the base disk: Alpine Linux "nocloud" UEFI cloud image for aarch64 (about 150 MB), pinned
#      by version and SHA-512, downloaded once into /workspace/.svbox-vm/base.qcow2;
#   3. the NoCloud seed (/workspace/.svbox-vm/seed.img, ISO 9660 labelled "cidata"): host name,
#      the SSH public key, the GuestAgent binary and its exec token, and the first-boot script
#      that installs and starts the agent.
#
# The VM itself is started by the core (`vm_set enabled=true`), never by this script.
#
#   provision-vm.sh <public-key-file> <exec-token> [--no-apt]
set -eu
KEY_FILE="$1"; TOKEN="$2"; APT="${3:-}"
VM=/workspace/.svbox-vm
VERSION=3.21.7
IMAGE="nocloud_alpine-$VERSION-aarch64-uefi-tiny-r0.qcow2"
URL="https://dl-cdn.alpinelinux.org/alpine/v3.21/releases/cloud/$IMAGE"
SHA512=831d4de74ed85cc4dc3c7ee56660afc6a33c0b88d0f2641b62013d266636b7c51681fc09d7f848a09686ce4ec7f8d5fcbaa4c96b96199392543c87eeee31ff1c
AGENT=/usr/local/lib/svbox/svbox-guest-agent

if [ "$APT" != "--no-apt" ]; then
  export DEBIAN_FRONTEND=noninteractive
  apt-get update -qq
  apt-get install -y -qq --no-install-recommends qemu-system-arm qemu-efi-aarch64 qemu-utils genisoimage curl ca-certificates >/dev/null
fi
qemu-system-aarch64 --version | head -1
[ -f /usr/share/qemu-efi-aarch64/QEMU_EFI.fd ] || { echo "UEFI firmware missing" >&2; exit 1; }
[ -x "$AGENT" ] || { echo "$AGENT missing: start the app once so the core installs the GuestAgent" >&2; exit 1; }

mkdir -p "$VM"
check() { echo "$SHA512  $VM/base.qcow2" | sha512sum -c - >/dev/null 2>&1; }
if ! check; then
  echo "downloading $IMAGE"
  curl -fL --retry 3 -o "$VM/base.qcow2.part" "$URL"
  mv "$VM/base.qcow2.part" "$VM/base.qcow2"
  check || { echo "SHA-512 of the downloaded image does not match the pinned value" >&2; rm -f "$VM/base.qcow2"; exit 1; }
fi
echo "base image: $(qemu-img info "$VM/base.qcow2" | grep -E 'virtual size|file format' | tr '\n' ' ')"

# A new seed means a new first boot: the overlay holds the old instance's state.
SEED="$(mktemp -d)"
trap 'rm -rf "$SEED"' EXIT
cat > "$SEED/meta-data" <<META
instance-id: svbox-vm-$(date +%s)
local-hostname: svbox-vm
META
cp "$AGENT" "$SEED/svbox-guest-agent"
printf '%s\n' "$TOKEN" > "$SEED/agent.token"
cp "$KEY_FILE" "$SEED/authorized_keys"
# First-boot script, run by tiny-cloud as root. Everything it needs is on the seed itself, so it
# works with the network off (NetAttachment `None`) too.
cat > "$SEED/user-data" <<'USER'
#!/bin/sh
exec >/var/log/svbox-firstboot.log 2>&1
set -x
mkdir -p /mnt/seed
mount -o ro /dev/disk/by-label/cidata /mnt/seed 2>/dev/null || mount -o ro -t iso9660 /dev/vdb /mnt/seed
install -m 0755 /mnt/seed/svbox-guest-agent /usr/local/bin/svbox-guest-agent
install -m 0600 /mnt/seed/agent.token /etc/svbox-agent.token
for home in /root /home/alpine; do
  mkdir -p "$home/.ssh"
  cat /mnt/seed/authorized_keys >> "$home/.ssh/authorized_keys"
  chmod 700 "$home/.ssh"; chmod 600 "$home/.ssh/authorized_keys"
done
chown -R alpine:alpine /home/alpine/.ssh 2>/dev/null || true
umount /mnt/seed
# The host's /workspace, when the VM shares it (9p).
mkdir -p /workspace
grep -q '^workspace ' /etc/fstab || echo 'workspace /workspace 9p trans=virtio,version=9p2000.L,msize=262144,nofail 0 0' >> /etc/fstab
modprobe 9pnet_virtio 2>/dev/null; mount /workspace 2>/dev/null || true
# The GuestAgent as a service: TCP for the NAT, the virtio-serial port for a VM without network.
cat > /etc/init.d/svbox-agent <<'SERVICE'
#!/sbin/openrc-run
description="SpatialVBox GuestAgent"
command=/usr/local/bin/svbox-guest-agent
command_args="serve --listen tcp:0.0.0.0:7700 --listen serial:/dev/virtio-ports/org.spatialvbox.agent --exec-token-file /etc/svbox-agent.token --heartbeat-ms 5000"
command_background=true
pidfile=/run/svbox-agent.pid
output_log=/var/log/svbox-agent.log
error_log=/var/log/svbox-agent.log
depend() { after net; }
SERVICE
chmod +x /etc/init.d/svbox-agent
rc-update add svbox-agent default
rc-service svbox-agent start
USER
genisoimage -quiet -output "$VM/seed.img" -volid cidata -joliet -rock "$SEED/user-data" "$SEED/meta-data" "$SEED/svbox-guest-agent" "$SEED/agent.token" "$SEED/authorized_keys"
rm -f "$VM/overlay.qcow2" "$VM/serial.log"
ls -la "$VM"
echo "VM provisioned: Alpine $VERSION, seed $(stat -c %s "$VM/seed.img") bytes"
