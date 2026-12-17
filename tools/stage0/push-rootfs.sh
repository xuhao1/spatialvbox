#!/usr/bin/env bash
# Download the Ubuntu base ARM64 rootfs used by the Stage 0 proot gate (PSW-04) and push it to the
# app-specific external storage of com.spatialvbox.app, where the `proot_guest` probe picks it up.
# The tarball is pinned by SHA256 and never committed.
#
# Usage: tools/stage0/push-rootfs.sh [adb-serial]      (default: YOUR_DEVICE_SERIAL)
set -euo pipefail

SERIAL="${1:-YOUR_DEVICE_SERIAL}"
ROOT="$(cd "$(dirname "$0")/../.." && pwd)"
CACHE="$ROOT/tools/stage0/.cache"
NAME="ubuntu-base-24.04.5-base-arm64.tar.gz"
URL="https://cdimage.ubuntu.com/ubuntu-base/releases/24.04/release/$NAME"
SHA256="a91d5a93010193712d346d761372b7c9db6dfcf093893161c64ca107f05914f2"
DEST="/sdcard/Android/data/com.spatialvbox.app/files/stage0"

mkdir -p "$CACHE"
FILE="$CACHE/$NAME"
if [[ ! -f "$FILE" ]] || [[ "$(shasum -a 256 "$FILE" | cut -d' ' -f1)" != "$SHA256" ]]; then
  echo "downloading $NAME"
  curl -fSL --max-time 900 -o "$FILE" "$URL"
fi
GOT="$(shasum -a 256 "$FILE" | cut -d' ' -f1)"
[[ "$GOT" == "$SHA256" ]] || { echo "SHA256 mismatch: got $GOT" >&2; exit 1; }

adb -s "$SERIAL" shell "mkdir -p $DEST"
adb -s "$SERIAL" push "$FILE" "$DEST/rootfs.tar.gz"
adb -s "$SERIAL" shell "ls -l $DEST"
