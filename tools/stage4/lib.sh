# Shared by the Stage 4 real-device scripts (source it). Everything here refuses to act on a
# worn headset: no wake key, no launch, no window is touched while someone has it on.
ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/../.." && pwd)"
SERIAL="${STAGE1_SERIAL:-YOUR_DEVICE_SERIAL}"
export STAGE1_SERIAL="$SERIAL" STAGE0_SERIAL="$SERIAL" STAGE2_SERIAL="$SERIAL"
S1="$ROOT/tools/stage1/s1.py"
UI="$ROOT/tools/stage3/ui.py"
GSSH="$ROOT/tools/stage4/gssh.sh"
FAILED=0

wear() { adb -s "$SERIAL" shell getprop sys.pxr.hmd.wear_status 2>/dev/null | tr -d '\r'; }
require_unworn() {
  local state; state="$(wear)"
  [[ "$state" == "far" ]] || { echo "headset is worn or unreachable (wear_status='$state'): not touching it" >&2; exit 2; }
}
# Wakes an unworn headset and keeps it awake for the test (one keep-awake instance).
keep_awake() {
  require_unworn
  "$ROOT/tools/stage2/keep-awake.sh" stop
  (nohup "$ROOT/tools/stage2/keep-awake.sh" "${1:-1800}" >/dev/null 2>&1 &)
  sleep 4
}
# The app in front with its desktop window open (a window can only be opened from the foreground).
desktop_in_front() {
  require_unworn
  pico-cli app launch com.spatialvbox.app --device "$SERIAL" >/dev/null 2>&1
  sleep 2
  python3 "$UI" desktop_open >/dev/null
  sleep "${1:-6}"
}
# Waits until Android's input dispatcher has a focused window of this app: only then do key and
# controller events reach it (a window that is still opening, or a desktop that is restarting,
# gets none and the events are simply lost).
wait_focus() {
  local end=$(( $(date +%s) + ${1:-30} ))
  while [[ $(date +%s) -lt $end ]]; do
    adb -s "$SERIAL" shell dumpsys input 2>/dev/null | grep -A2 "FocusedWindows:" | grep -q "com.spatialvbox.app" && return 0
    sleep 1
  done
  return 1
}
# field <dotted.path>: one value of the core snapshot.
field() { python3 "$S1" snapshot "$1" | python3 -c "import json,sys; v=json.load(sys.stdin)['$1']; print(json.dumps(v) if isinstance(v,(dict,list)) else v)"; }
check() {  # check <name> <expected-substring> <actual>
  if [[ "$3" == *"$2"* ]]; then echo "PASS  $1: $(echo "$3" | head -1 | cut -c1-120)"; else echo "FAIL  $1: wanted '$2', got: $(echo "$3" | head -3 | cut -c1-200)"; FAILED=$((FAILED + 1)); fi
}
wait_field() {  # wait_field <path> <substring> <seconds>
  local end=$(( $(date +%s) + ${3:-30} ))
  while [[ $(date +%s) -lt $end ]]; do [[ "$(field "$1" 2>/dev/null)" == *"$2"* ]] && return 0; sleep 1; done
  return 1
}
# Refuses to go on while someone's download or Steam session runs in the guest: the callers
# restart the desktop session or switch the network off for a moment, which would interrupt it.
# (steamcmd, the Steam client, and any SSH session other than this script's own.)
require_guest_idle() {
  local busy
  busy="$("$GSSH" 'ps -eo args 2>/dev/null | grep -E "steamcmd|[s]team\.sh|ubuntu12_32/steam|app_update" | grep -v -E "grep|ps -eo" | head -3' 2>/dev/null)"
  if [[ -n "$busy" ]]; then
    echo "a Steam download or session is running in the guest, not interrupting it: $(echo "$busy" | head -1 | cut -c1-120)" >&2
    exit 3
  fi
}
