#!/usr/bin/env bash
# SSH into the Ubuntu guest of the running app through the USB bridge (adb forward tcp:8022).
#   tools/stage4/gssh.sh '<command>'          run a command in the guest (as the guest's root)
#   tools/stage4/gssh.sh --put <local>... <remote-dir-or-file>
#   tools/stage4/gssh.sh --get <remote> <local>
# Key: $SVBOX_SSH_KEY (default tools/stage4/.cache/testkey), authorised with
#   tools/stage1/s1.py ssh_key_add key="$(cat <key>.pub)"
set -euo pipefail
ROOT="$(cd "$(dirname "$0")/../.." && pwd)"
SERIAL="${STAGE1_SERIAL:-YOUR_DEVICE_SERIAL}"
KEY="${SVBOX_SSH_KEY:-$ROOT/tools/stage4/.cache/testkey}"
OPTS=(-i "$KEY" -o StrictHostKeyChecking=no -o UserKnownHostsFile=/dev/null -o IdentitiesOnly=yes -o LogLevel=ERROR -o ServerAliveInterval=15 -o ConnectTimeout=10)
adb -s "$SERIAL" forward tcp:8022 tcp:8022 >/dev/null
case "${1:-}" in
  --put) shift; dest="${*: -1}"; scp -q -P 8022 "${OPTS[@]}" "${@:1:$#-1}" "dev@127.0.0.1:$dest" ;;
  --get) scp -q -P 8022 "${OPTS[@]}" "dev@127.0.0.1:$2" "$3" ;;
  *) ssh -p 8022 "${OPTS[@]}" dev@127.0.0.1 "$@" ;;
esac
