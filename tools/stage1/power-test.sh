#!/usr/bin/env bash
# Real-device walk through the power state machine (PSW-06). Drives the headset's display with
# KEYCODE_SLEEP / KEYCODE_WAKEUP, shortens the timers through the core's debug socket, and prints
# what the core logged for every step. The original power settings are restored at the end.
#
#   tools/stage1/power-test.sh            (device: $STAGE1_SERIAL, default YOUR_DEVICE_SERIAL)
#
# Needs: the debug app running with a Linux guest, tcp:8022 forwarded, and the test key from
# tools/stage1/.cache/testkey authorised. Run with the headset off the head.
set -uo pipefail

ROOT="$(cd "$(dirname "$0")/../.." && pwd)"
SERIAL="${STAGE1_SERIAL:-YOUR_DEVICE_SERIAL}"
S1="$ROOT/tools/stage1/s1.py"
KEY="$ROOT/tools/stage1/.cache/testkey"
SSH=(ssh -p 8022 -i "$KEY" -o StrictHostKeyChecking=no -o UserKnownHostsFile=/dev/null -o IdentitiesOnly=yes -o LogLevel=ERROR)
GRACE_MS=5000
LINGER_MS=12000

step() { printf '\n## %s  [%s]\n' "$1" "$(date +%T)"; }
state() { "$S1" snapshot power.state power.reason power.inputs.screen_on power.inputs.ssh_sessions runtime.frozen android.status.wake_lock android.status.wifi_lock | tr -d '\n{}"' | sed 's/  */ /g'; echo; }
core_log() { adb -s "$SERIAL" logcat -d -s SVBoxCore:V | grep -E 'signal |power:|lock (acquired|released)' | cut -d' ' -f1,2,7- | cut -c1-210; adb -s "$SERIAL" logcat -c; }
# The display is only driven while nobody wears the headset: a sleep key event would black out
# the wearer's view.
screen() {
  if [[ "$(adb -s "$SERIAL" shell getprop sys.pxr.hmd.wear_status | tr -d '\r')" == "near" ]]; then
    echo "!! the headset is being worn; not sending KEYCODE_$1. Stopping the test." >&2
    exit 3
  fi
  adb -s "$SERIAL" shell input keyevent "KEYCODE_$1"
}
guest_states() { adb -s "$SERIAL" shell "for p in \$(pgrep -f 'libproot|agent.sh'); do echo \"\$p \$(awk '{print \$3}' /proc/\$p/stat 2>/dev/null) \$(tr '\\0' ' ' < /proc/\$p/cmdline | cut -c1-60)\"; done" | sed 's#/data/app/[^ ]*/lib/arm64/##'; }

adb -s "$SERIAL" forward tcp:8022 tcp:8022 >/dev/null
ORIGINAL="$("$S1" snapshot power.config)"
restore() {
  python3 -c 'import json,sys; c=json.loads(sys.argv[1])["power.config"]; print(" ".join(f"{k}={json.dumps(v)}" for k,v in c.items()))' "$ORIGINAL" \
    | xargs "$S1" power_set >/dev/null
  "$S1" power_inject plugged=true battery_pct=100 >/dev/null 2>&1
}
trap restore EXIT

echo "# Power state machine on $SERIAL ($(date '+%F %T %Z'))"
adb -s "$SERIAL" shell "getprop sys.pxr.hmd.wear_status; dumpsys battery | grep -E 'powered: true|level'"
screen WAKEUP; sleep 2; adb -s "$SERIAL" logcat -c

step "A. Dual-signal detection, external power connected (auto stay-awake)"
"$S1" power_set mode=LaptopSleep auto_stay_awake_on_power=true grace_ms=$GRACE_MS ssh_linger_ms=$LINGER_MS >/dev/null
state; screen SLEEP; sleep 4; state; core_log
screen WAKEUP; sleep 3; state; core_log

step "B. Laptop Sleep: display off -> grace -> sync, freeze, release locks -> display on -> resume"
"$S1" power_set auto_stay_awake_on_power=false >/dev/null
state; screen SLEEP; sleep 2; echo "during grace:"; state
sleep $((GRACE_MS / 1000 + 2)); echo "after grace:"; state
echo "guest process states (T = stopped tracer, t = tracee held in ptrace stop):"; guest_states
adb -s "$SERIAL" shell "dumpsys power | grep -E 'mWakefulness='; echo \"wake locks currently held by this app: \$(dumpsys power | sed -n '/^Wake Locks: size/,/^\$/p' | grep -c spatialvbox)\""
echo "last_freeze:"; "$S1" snapshot power.last_freeze | tr -d '\n' | sed 's/  */ /g'; echo
core_log
screen WAKEUP; sleep 3; state
echo "last_thaw:"; "$S1" snapshot power.last_thaw | tr -d '\n' | sed 's/  */ /g'; echo
echo "guest process states after resume:"; guest_states
core_log

step "C. Display back on during the grace timer cancels the sleep"
screen SLEEP; sleep 2; state; screen WAKEUP; sleep 2; state; sleep $((GRACE_MS / 1000)); state; core_log

step "D. Active SSH defers sleep; ${LINGER_MS} ms after the last disconnect the guest sleeps"
TICKS="$ROOT/tools/stage1/.cache/power-ticks.log"
("${SSH[@]}" dev@127.0.0.1 'i=0; while [ $i -lt 14 ]; do i=$((i+1)); echo "tick $i $(date +%T)"; sleep 1; done' > "$TICKS" 2>&1 &)
sleep 2; state; screen SLEEP; sleep $((GRACE_MS / 1000 + 3)); echo "after grace, SSH still connected:"; state
sleep 8; echo "SSH session finished (ticks kept coming while the display was off):"; tail -n 3 "$TICKS"; state
sleep $((LINGER_MS / 1000 + 2)); echo "after the linger timer:"; state; core_log

step "E. An SSH connection arriving while asleep (kernel not suspended on external power) resumes the guest"
"${SSH[@]}" dev@127.0.0.1 'echo "guest answered at $(date +%T)"; uname -n'
state; core_log
sleep $((LINGER_MS / 1000 + 4)); echo "linger again, then asleep:"; state
screen WAKEUP; sleep 3; state; core_log

step "F. Stay-Awake mode: unplugged below 20 % falls back to Laptop Sleep (power facts injected)"
"$S1" power_set mode=StayAwake >/dev/null
"$S1" power_inject plugged=false battery_pct=50 >/dev/null
screen SLEEP; sleep 3; echo "on battery at 50 %:"; state
"$S1" power_inject plugged=false battery_pct=19 >/dev/null; sleep 2; echo "battery at 19 %:"; state
"$S1" power_inject plugged=true battery_pct=19 >/dev/null; sleep 2; echo "external power connected:"; state
core_log
screen WAKEUP; sleep 3; state; core_log

step "Restoring the original power settings"
restore; trap - EXIT
"$S1" snapshot power.config | tr -d '\n' | sed 's/  */ /g'; echo
