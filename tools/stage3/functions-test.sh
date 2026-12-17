#!/usr/bin/env bash
# Calls every App Function SpatialVBox registers, through the system's AppFunctionManagerService
# (`cmd app_function execute-app-function`), and checks each answer and its effect in the core.
# pico-cli lists registered functions (`pico-cli app-function list com.spatialvbox.app`) but has
# no command to execute a third-party one, so the platform's own shell command is used here.
# Every setting it changes is changed back.
#
#   tools/stage3/functions-test.sh
#
# Needs the app installed and in front (Open Desktop and Launch Stage open containers). It
# refuses to run while the headset is worn. Device: $STAGE1_SERIAL (default YOUR_DEVICE_SERIAL).
set -uo pipefail
ROOT="$(cd "$(dirname "$0")/../.." && pwd)"
SERIAL="${STAGE1_SERIAL:-YOUR_DEVICE_SERIAL}"
S1="$ROOT/tools/stage1/s1.py"
OWNER=com.spatialvbox.functions.SpatialVBoxFunctions
FAILED=0

[[ "$(adb -s "$SERIAL" shell getprop sys.pxr.hmd.wear_status | tr -d '\r')" == "far" ]] || { echo "the headset is worn; not running"; exit 2; }
field() { python3 "$S1" snapshot "$1" | python3 -c "import json,sys; print(json.load(sys.stdin)['$1'])"; }

# call <function> <parameters-json>  -> prints "success code message | extra"
call() {
  adb -s "$SERIAL" shell "cmd app_function execute-app-function --package com.spatialvbox.app --function '$OWNER#$1' --parameters '$2'" 2>&1 | python3 -c '
import json, sys
text = sys.stdin.read()
try:
    value = json.loads(text)["androidAppfunctionsReturnValue"][0]
    print("%s %s %s | %s" % (str(value["success"][0]).lower(), value["code"][0], value["message"][0], value["extra"][0]))
except Exception:
    print("error - " + " ".join(text.split())[:200])'
}
# expect <label> <wanted-prefix> <actual> [<state-label> <wanted-state> <actual-state>]
expect() {
  local ok=1
  [[ "$3" == "$2"* ]] || ok=0
  if [[ $# -ge 6 && "$6" != "$5" ]]; then ok=0; fi
  if [[ $ok == 1 ]]; then echo "PASS  $1: $(echo "$3" | cut -c1-120)${4:+  [$4 = $6]}"; else echo "FAIL  $1: wanted '$2'${5:+ and $4 = $5}, got: $3${6:+  [$4 = $6]}"; FAILED=$((FAILED + 1)); fi
}

echo "# App Functions on $SERIAL — $(date '+%F %T')"
pico-cli app launch com.spatialvbox.app --device "$SERIAL" >/dev/null 2>&1; sleep 3
echo "registered: $(pico-cli app-function list com.spatialvbox.app --device "$SERIAL" --format json | grep -o "SpatialVBoxFunctions#[a-zA-Z]*\"" | sort -u | wc -l | tr -d ' ') functions"

expect "getStatus" "true 0 status read" "$(call getStatus '{}')"

POWER="$(field power.config.mode)"; NET="$(field net.config.mode)"
expect "setPowerMode StayAwake" "true 0 power mode is StayAwake" "$(call setPowerMode '{"mode":"StayAwake"}')" power.config.mode StayAwake "$(field power.config.mode)"
expect "setPowerMode LaptopSleep" "true 0 power mode is LaptopSleep" "$(call setPowerMode '{"mode":"LaptopSleep"}')" power.config.mode LaptopSleep "$(field power.config.mode)"
expect "setPowerMode with a wrong value is refused" "false 400" "$(call setPowerMode '{"mode":"Turbo"}')" power.config.mode LaptopSleep "$(field power.config.mode)"
expect "setPowerMode without its parameter is refused" "false 400 missing parameter 'mode'" "$(call setPowerMode '{}')"
call setPowerMode "{\"mode\":\"$POWER\"}" >/dev/null

expect "setNetworkMode Nat" "true 0 network mode is Nat" "$(call setNetworkMode '{"mode":"Nat"}')" net.config.mode Nat "$(field net.config.mode)"
expect "setNetworkMode back to $NET" "true 0 network mode is $NET" "$(call setNetworkMode "{\"mode\":\"$NET\"}")" net.config.mode "$NET" "$(field net.config.mode)"

expect "openDesktop" "true 0 desktop" "$(call openDesktop '{}')" desktop.config.enabled True "$(field desktop.config.enabled)"
sleep 4
expect "launchStage" "true 0 Stage open" "$(call launchStage '{}')"
sleep 3
expect "getStatus sees the Stage" "true 0 status read" "$(call getStatus '{}')"
expect "leaveStage" "true 0 left the Stage" "$(call leaveStage '{}')"
sleep 4
expect "closeDesktop keeps the desktop headless" "true 0 desktop window closed" "$(call closeDesktop '{}')" desktop.config.enabled True "$(field desktop.config.enabled)"
expect "openCodeServer" "true 0 code-server is running" "$(call openCodeServer '{}')" desktop.code_server.healthy True "$(field desktop.code_server.healthy)"
python3 "$S1" desktop_set --json '{"code_server":{"enabled":false}}' >/dev/null

GUEST="$(field runtime.guest_state)"
expect "stopRuntime" "true 0 Linux is stopping" "$(call stopRuntime '{}')"
for _ in $(seq 1 20); do [[ "$(field runtime.guest_state)" == "Stopped" ]] && break; sleep 1; done
expect "runtime stopped" "Stopped" "$(field runtime.guest_state)"
expect "startRuntime" "true 0 Linux is starting" "$(call startRuntime '{}')"
for _ in $(seq 1 40); do [[ "$(field runtime.guest_state)" == "Running" ]] && break; sleep 1; done
expect "runtime running again" "Running" "$(field runtime.guest_state)"

echo "## result: $FAILED failed (power mode $(field power.config.mode), network mode $(field net.config.mode), guest was $GUEST)"
exit $((FAILED > 0))
