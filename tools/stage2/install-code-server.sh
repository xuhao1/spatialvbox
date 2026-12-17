#!/usr/bin/env bash
# Install code-server (VS Code in the browser) into the Ubuntu guest. The official linux-arm64
# release tarball is pinned by SHA256, pushed over the SFTP subsystem of the running SpatialVBox
# sshd (USB bridge) and unpacked to /opt/svbox/code-server. The `:core` daemon supervises it
# (Desktop tab, or `tools/stage1/s1.py desktop_set --json '{"code_server":{"enabled":true}}'`);
# it listens on 127.0.0.1 only and asks for the password shown in the control panel.
#
#   tools/stage2/install-code-server.sh [ssh-identity]   (default: tools/stage1/.cache/testkey)
#
# Needs `adb forward tcp:8022 tcp:8022` and an authorised key. About 270 MB download, 800 MB on disk.
set -euo pipefail

ROOT="$(cd "$(dirname "$0")/../.." && pwd)"
CACHE="$ROOT/tools/stage2/.cache"
KEY="${1:-${SVBOX_SSH_KEY:-$ROOT/tools/stage1/.cache/testkey}}"
VERSION="4.146.0"
NAME="code-server-$VERSION-linux-arm64.tar.gz"
SHA256="3df88f7f1feecce3583ab0109c5f6bf14f90ae3a44939b4257ccd9850ef37a6e"
OPTS=(-i "$KEY" -o StrictHostKeyChecking=no -o UserKnownHostsFile=/dev/null -o IdentitiesOnly=yes -o LogLevel=ERROR -o ServerAliveInterval=15)

mkdir -p "$CACHE"
FILE="$CACHE/$NAME"
if [[ ! -f "$FILE" ]] || [[ "$(shasum -a 256 "$FILE" | cut -d' ' -f1)" != "$SHA256" ]]; then
  echo "downloading $NAME"
  curl -fSL --max-time 1500 --retry 3 -o "$FILE" "https://github.com/coder/code-server/releases/download/v$VERSION/$NAME"
fi
GOT="$(shasum -a 256 "$FILE" | cut -d' ' -f1)"
[[ "$GOT" == "$SHA256" ]] || { echo "SHA256 mismatch: got $GOT" >&2; exit 1; }

scp -P 8022 "${OPTS[@]}" "$FILE" "dev@127.0.0.1:/tmp/$NAME"
ssh -p 8022 "${OPTS[@]}" dev@127.0.0.1 "
  set -e
  echo '$SHA256  /tmp/$NAME' | sha256sum -c -
  rm -rf /opt/svbox/code-server /opt/svbox/code-server.new
  mkdir -p /opt/svbox/code-server.new
  tar -xzf /tmp/$NAME -C /opt/svbox/code-server.new --strip-components=1
  mv /opt/svbox/code-server.new /opt/svbox/code-server
  rm -f /tmp/$NAME
  /opt/svbox/code-server/bin/code-server --version
"
echo "code-server $VERSION installed in the guest at /opt/svbox/code-server"
