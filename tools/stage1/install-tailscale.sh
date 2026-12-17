#!/usr/bin/env bash
# Install the static Tailscale binaries into the Ubuntu guest for the `Mesh` network mode.
# The official linux/arm64 tarball is pinned by SHA256, pushed over the SFTP subsystem of the
# running SpatialVBox sshd (USB bridge) and unpacked to /usr/local/bin inside the guest.
# Nothing is installed on the Android side and no VpnService is used: Mesh mode runs
# `tailscaled --tun=userspace-networking` as an ordinary guest process.
#
#   tools/stage1/install-tailscale.sh [ssh-identity]     (default: tools/stage1/.cache/testkey)
#
# Needs `adb forward tcp:8022 tcp:8022` and an authorised key.
set -euo pipefail

ROOT="$(cd "$(dirname "$0")/../.." && pwd)"
CACHE="$ROOT/tools/stage1/.cache"
KEY="${1:-$CACHE/testkey}"
NAME="tailscale_1.106.4_arm64.tgz"
SHA256="60f9338104b1fef6cb1a9bfc2343ada46af245f31ec725851df267b8fa4d987d"
OPTS=(-i "$KEY" -o StrictHostKeyChecking=no -o UserKnownHostsFile=/dev/null -o IdentitiesOnly=yes -o LogLevel=ERROR)

mkdir -p "$CACHE"
FILE="$CACHE/$NAME"
if [[ ! -f "$FILE" ]] || [[ "$(shasum -a 256 "$FILE" | cut -d' ' -f1)" != "$SHA256" ]]; then
  echo "downloading $NAME"
  curl -fSL --max-time 600 -o "$FILE" "https://pkgs.tailscale.com/stable/$NAME"
fi
GOT="$(shasum -a 256 "$FILE" | cut -d' ' -f1)"
[[ "$GOT" == "$SHA256" ]] || { echo "SHA256 mismatch: got $GOT" >&2; exit 1; }

scp -P 8022 "${OPTS[@]}" "$FILE" "dev@127.0.0.1:/tmp/$NAME"
ssh -p 8022 "${OPTS[@]}" dev@127.0.0.1 "
  set -e
  cd /tmp && tar -xzf $NAME
  install -m 0755 ${NAME%.tgz}/tailscale ${NAME%.tgz}/tailscaled /usr/local/bin/
  rm -rf /tmp/$NAME /tmp/${NAME%.tgz}
  tailscale version | head -n 1
"
echo "tailscale installed in the guest; select network mode Mesh to start tailscaled"
