#!/usr/bin/env bash
# Stage 3 regression pass over the earlier stages, on the real device: the Stage 0 diagnostics
# tab, Stage 1 SSH / SFTP / rescue shell / power modes / network modes, and Stage 2 code-server.
# (The Stage 2 desktop walk-through is tools/stage2/desktop-test.sh.) Changes no setting for
# good: every mode it switches is switched back.
#
#   tools/stage3/regression.sh [ssh-identity]      (default key: tools/stage3/.cache/testkey)
#
# Needs: the app running and in front, `adb forward tcp:8022 tcp:8022`, the key authorised.
# Device: $STAGE1_SERIAL (default YOUR_DEVICE_SERIAL).
set -uo pipefail
ROOT="$(cd "$(dirname "$0")/../.." && pwd)"
SERIAL="${STAGE1_SERIAL:-YOUR_DEVICE_SERIAL}"
KEY="${1:-$ROOT/tools/stage3/.cache/testkey}"
S1="$ROOT/tools/stage1/s1.py"
UI="$ROOT/tools/stage3/ui.py"
OPTS=(-i "$KEY" -o StrictHostKeyChecking=no -o UserKnownHostsFile=/dev/null -o IdentitiesOnly=yes -o LogLevel=ERROR -o ConnectTimeout=10)
FAILED=0
check() {  # check <name> <expected-substring> <actual>
  if [[ "$3" == *"$2"* ]]; then echo "PASS  $1: $(echo "$3" | head -1 | cut -c1-110)"; else echo "FAIL  $1: wanted '$2', got: $(echo "$3" | head -3)"; FAILED=$((FAILED + 1)); fi
}
field() { python3 "$S1" snapshot "$1" | python3 -c "import json,sys; print(json.load(sys.stdin)['$1'])"; }

echo "# Stage 3 regression on $SERIAL — $(date '+%F %T') — core $(field version)"
adb -s "$SERIAL" forward tcp:8022 tcp:8022 >/dev/null

echo "## Stage 0: diagnostics tab"
check "Stage 0 Diagnostics tab is shown" "ok" "$("$UI" panel_tab tab=Diagnostics scroll=0)"
check "back to Overview" "ok" "$("$UI" panel_tab tab=Overview scroll=0)"

echo "## Stage 1: SSH, SFTP, rescue shell"
check "ssh into Linux" "Linux" "$(ssh -p 8022 "${OPTS[@]}" dev@127.0.0.1 'uname -sm; . /etc/os-release; echo $PRETTY_NAME' 2>&1 | tr '\n' ' ')"
check "ssh rescue shell (L0)" "rescue-ok" "$(ssh -p 8022 "${OPTS[@]}" rescue@127.0.0.1 'echo rescue-ok; uname -r' 2>&1 | tr '\n' ' ')"
TMP="$(mktemp -d)"; head -c 1048576 /dev/urandom > "$TMP/up.bin"
printf 'put %s /workspace/.svbox-regress.bin\nget /workspace/.svbox-regress.bin %s\nrm /workspace/.svbox-regress.bin\n' "$TMP/up.bin" "$TMP/down.bin" | sftp -q -P 8022 "${OPTS[@]}" -b - dev@127.0.0.1 >/dev/null 2>&1
check "sftp 1 MiB round trip (SHA-256)" "$(shasum -a 256 < "$TMP/up.bin" | cut -d' ' -f1)" "$(shasum -a 256 < "$TMP/down.bin" 2>&1 | cut -d' ' -f1)"
rm -rf "$TMP"

echo "## Stage 1: power modes"
BEFORE="$(field power.config.mode)"
[[ "$BEFORE" == "LaptopSleep" || "$BEFORE" == "StayAwake" ]] || { echo "cannot read the power mode ($BEFORE); not touching it"; exit 2; }
python3 "$S1" power_set mode=StayAwake >/dev/null; sleep 2
check "power mode StayAwake" "StayAwake" "$(field power.config.mode)"
python3 "$S1" power_set mode=LaptopSleep >/dev/null; sleep 2
check "power mode LaptopSleep" "LaptopSleep" "$(field power.config.mode)"
python3 "$S1" power_set mode="$BEFORE" >/dev/null; sleep 1
check "power mode restored" "$BEFORE" "$(field power.config.mode)"
check "power state machine" "Active" "$(field power.state)"

echo "## Stage 1: network modes"
NET="$(field net.config.mode)"
case "$NET" in Mirrored|Nat|Mesh|None) ;; *) echo "cannot read the network mode ($NET); not touching it"; exit 2 ;; esac
for mode in Nat None Mirrored; do
  python3 "$S1" net_set mode=$mode >/dev/null; sleep 3
  check "network mode $mode" "$mode" "$(field net.config.mode)"
  check "ssh over the USB bridge in $mode" "bridge-ok" "$(ssh -p 8022 "${OPTS[@]}" dev@127.0.0.1 'echo bridge-ok' 2>&1)"
done
python3 "$S1" net_set mode="$NET" >/dev/null; sleep 2
check "network mode restored" "$NET" "$(field net.config.mode)"

echo "## Stage 2: code-server"
python3 "$S1" desktop_set --json '{"code_server":{"enabled":true}}' >/dev/null
for _ in $(seq 1 40); do [[ "$(field desktop.code_server.healthy)" == "True" ]] && break; sleep 2; done
check "code-server healthy" "True" "$(field desktop.code_server.healthy)"
check "code-server answers inside the guest" "200" "$(ssh -p 8022 "${OPTS[@]}" dev@127.0.0.1 'curl -s -o /dev/null -w "%{http_code}" http://127.0.0.1:8080/healthz' 2>&1)"
python3 "$S1" desktop_set --json '{"code_server":{"enabled":false}}' >/dev/null

echo "## result: $FAILED failed"
exit $((FAILED > 0))
