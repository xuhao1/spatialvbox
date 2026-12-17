#!/usr/bin/env bash
# Stage 4 input walk-through on the real device (PSW-15): game controller and relative pointer,
# from a real Android input device to a real Linux consumer in the Ubuntu guest.
#
#   Android `uinput` device (kernel -> InputReader -> focused window)
#     -> app-shell (GameInput) -> lock-free ring -> display core
#     -> gamepad:  Hub -> SOCK_SEQPACKET -> libsvbox-gamepad.so -> evdev / SDL2 consumers
#                  (native arm64, and x86_64 + i386 under FEX-Emu)
#     -> pointer:  Wayland zwp_relative_pointer_v1 + zwp_pointer_constraints_v1 client,
#                  and XTEST relative motion in X11 mode (`--x11`)
#
#   tools/stage4/input-test.sh [--x11] [out-dir]     default: docs/validation/stage4-assets/logs
#
# Needs: the app running, the guest provisioned (tools/stage4/provision-guest.sh), the test key
# authorised. The headset must be unworn; the script refuses to run otherwise.
set -uo pipefail
source "$(dirname "$0")/lib.sh"
X11=0; OUT="$ROOT/docs/validation/stage4-assets/logs"
for arg in "$@"; do case "$arg" in --x11) X11=1 ;; *) OUT="$arg" ;; esac; done
mkdir -p "$OUT"
GEN="$ROOT/tools/stage4/android/gen-uinput.py"
BIN=/opt/svbox/stage4/bin
# An SSH session does not preload the shim by itself (it also runs Android tools); a program
# started from one opts in exactly like this.
PAD='LD_PRELOAD="$SVBOX_GAMEPAD_PRELOAD"' 
TMP="$(mktemp -d)"; trap 'rm -rf "$TMP"' EXIT

keep_awake 900
{
echo "# Stage 4 input test on $SERIAL — $(date '+%F %T') — core $(field version)"
python3 "$S1" desktop_set enabled=true server=Wayland gamepad=true >/dev/null
wait_field desktop.display.gamepad.state Listening 20
# A display-server switch restarts Xwayland and the session; inject only into a settled desktop.
wait_field desktop.session.state Running 90; sleep 5
desktop_in_front 8
wait_focus 30 && echo "PASS  the app has a focused window" || { echo "FAIL  no focused window of the app: controller events would be lost"; FAILED=$((FAILED + 1)); }
check "gamepad bridge" "Listening" "$(field desktop.display.gamepad.state)"
check "guest node /dev/input/event0" "event0" "$("$GSSH" 'ls /dev/input')"
check "without the shim the node is not a device" "NOT a character device" "$("$GSSH" "$BIN/svbox-pad-test.aarch64 evdev 0 | head -1")"

echo "## 1. Game controller: Android uinput pad (045e:02fd) -> Linux consumers"
# An unworn headset turns its display off about every 70 s, and a window loses focus (and
# pointer capture) with it: each part starts right after a wake-up and fits before the next.
require_unworn; "$ROOT/tools/stage2/wait-for-wake.sh" 90; wait_focus 20
"$GSSH" "$PAD $BIN/svbox-pad-test.aarch64 evdev 24" > "$TMP/evdev-arm64.log" 2>&1 &
"$GSSH" "$PAD $BIN/svbox-pad-test.aarch64 sdl 24" > "$TMP/sdl-arm64.log" 2>&1 &
"$GSSH" "$PAD FEX $BIN/svbox-pad-test.x86_64 sdl 24" > "$TMP/sdl-x86_64.log" 2>&1 &
"$GSSH" "$PAD FEX $BIN/svbox-pad-test.i386 sdl 24" > "$TMP/sdl-i386.log" 2>&1 &
"$GSSH" "$PAD FEX $BIN/svbox-pad-test.i386 evdev 24" > "$TMP/evdev-i386.log" 2>&1 &
sleep 4
python3 "$GEN" gamepad | adb -s "$SERIAL" shell uinput - >/dev/null 2>&1
wait
python3 "$GEN" --expect > "$TMP/expected.txt"
for abi in arm64 i386; do
  grep -E "^evdev: EV_(KEY|ABS) " "$TMP/evdev-$abi.log" | sed 's/^evdev: //' > "$TMP/got-$abi.txt"
  if diff -q "$TMP/expected.txt" "$TMP/got-$abi.txt" >/dev/null; then
    echo "PASS  evdev ($abi): all $(wc -l < "$TMP/expected.txt" | tr -d ' ') injected events arrived, in order, with the expected values"
  else
    echo "FAIL  evdev ($abi): $(wc -l < "$TMP/got-$abi.txt" | tr -d ' ') of $(wc -l < "$TMP/expected.txt" | tr -d ' ') events; first differences:"; diff "$TMP/expected.txt" "$TMP/got-$abi.txt" | head -8; FAILED=$((FAILED + 1))
  fi
done
for abi in arm64 x86_64 i386; do
  buttons=$(grep -c "^sdl: button " "$TMP/sdl-$abi.log"); axes=$(grep -c "^sdl: axis " "$TMP/sdl-$abi.log")
  check "SDL2 GameController ($abi) opened the pad" "opened" "$(grep -E "opened|cannot|no game" "$TMP/sdl-$abi.log" | head -1)"
  # 11 buttons and 3 D-pad directions, down and up; 6 axes to an extreme and back (left X twice).
  if [[ $buttons -eq 28 && $axes -ge 13 ]]; then echo "PASS  SDL2 ($abi): $buttons button events, $axes axis events"; else echo "FAIL  SDL2 ($abi): $buttons button events (want 28), $axes axis events (want >= 13)"; FAILED=$((FAILED + 1)); fi
done
echo "## 1b. The same pad as a Windows game sees it: XInput under Proton (ARM64 Wine, x86_64 program under FEX)"
require_unworn; "$ROOT/tools/stage2/wait-for-wake.sh" 90; wait_focus 20
"$GSSH" "cd /tmp; XDG_RUNTIME_DIR=/run/svbox /opt/svbox/stage4/bin/svbox-proton --no-hud $BIN/xinput-test.exe 30" > "$TMP/xinput.log" 2>&1 &
sleep 9
python3 "$GEN" gamepad | adb -s "$SERIAL" shell uinput - >/dev/null 2>&1
wait
check "XInput slot 0 is a gamepad" "slot 0 type 1 subtype 1" "$(grep "slot 0 type" "$TMP/xinput.log")"
xb=$(grep -c "^xinput: buttons" "$TMP/xinput.log"); xt=$(grep -c "^xinput: triggers" "$TMP/xinput.log"); xs=$(grep -c "^xinput: sticks" "$TMP/xinput.log")
# 10 XInput buttons (Guide is not in the public XInput state) and 3 D-pad directions, down and
# up; both triggers to 255 and back; 4 stick axes to an extreme and back (left X twice).
if [[ $xb -ge 25 && $xt -eq 4 && $xs -ge 9 ]]; then echo "PASS  XInput: $xb button changes, $xt trigger changes, $xs stick changes"; else echo "FAIL  XInput: $xb button changes (want >= 25), $xt trigger changes (want 4), $xs stick changes (want >= 9)"; FAILED=$((FAILED + 1)); fi
check "XInput A button" "buttons 0x1000" "$(grep -m1 "buttons 0x1000" "$TMP/xinput.log")"
check "XInput left trigger full" "triggers 255 0" "$(grep -m1 "triggers 255 0" "$TMP/xinput.log")"
check "XInput right trigger full" "triggers 0 255" "$(grep -m1 "triggers 0 255" "$TMP/xinput.log")"
# XInput's Y axes point up: evdev 0 arrives as -1 there (Wine negates with ~), so only X is compared.
check "XInput left stick fully right" "sticks 32767 " "$(grep -m1 "sticks 32767 " "$TMP/xinput.log")"
check "XInput left stick fully left" "sticks -32768 " "$(grep -m1 "sticks -32768 " "$TMP/xinput.log")"
echo "--- XInput consumer:"; grep -E "^xinput" "$TMP/xinput.log" | head -14; grep -E "^xinput: done" "$TMP/xinput.log"
echo "--- evdev consumer (arm64), device description:"; grep -E "node|Microsoft|event types|buttons|axis|sizeof" "$TMP/evdev-arm64.log"
echo "--- evdev consumer (i386 under FEX):"; grep -E "node|Microsoft|sizeof|done" "$TMP/evdev-i386.log"
echo "--- SDL2 consumer (x86_64 under FEX):"; grep -E "SDL |joystick|opened|done" "$TMP/sdl-x86_64.log"; grep -E "^sdl: (button|axis)" "$TMP/sdl-x86_64.log" | head -12
echo "--- SDL2 consumer (i386 under FEX):"; grep -E "SDL |joystick|opened|done" "$TMP/sdl-i386.log"
echo "--- UI process: $(python3 "$UI" game_input_status)"
echo "--- bridge: $(field desktop.display.gamepad)"
} 2>&1 | tee "$OUT/input-gamepad.log"

{
echo "# Stage 4 pointer test on $SERIAL — $(date '+%F %T')"
echo "## 2. Relative pointer and pointer lock (Wayland)"
python3 "$S1" desktop_kill >/dev/null 2>&1
require_unworn; "$ROOT/tools/stage2/wait-for-wake.sh" 90
python3 "$S1" desktop_spawn name=wlptr sh="exec $BIN/svbox-wl-pointer 45" >/dev/null
sleep 5
WINDOW="$(python3 "$S1" snapshot desktop.display.wayland.windows | python3 -c "import json,sys; w=[x['id'] for x in json.load(sys.stdin)['desktop.display.wayland.windows'] if x['app_id']=='org.svbox.pointer-test']; print(w[0] if w else '')")"
check "test client has a window" "" "$WINDOW"
echo "test client is Linux window $WINDOW; PICO windows: $(python3 "$UI" linux_windows)"
# A pointer event from Android puts the pointer over the client's surface (it locks on enter).
# A tap, not a swipe: motion still under way when the lock is granted would be reported to the
# client as relative motion too and blur the comparison below.
adb -s "$SERIAL" shell input mouse tap 300 200
sleep 2
"$GSSH" 'cat /tmp/svbox-spawn-wlptr.log' > "$TMP/wl1.log"
check "pointer entered the client's window" "enter" "$(grep -E "enter" "$TMP/wl1.log" | head -1)"
check "client asked for the lock" "lock requested" "$(grep "lock requested" "$TMP/wl1.log")"
check "compositor granted the lock" "pointer: locked" "$(grep "pointer: locked" "$TMP/wl1.log" | head -1)"
check "lock is published to the UI process" "$WINDOW" "$(field desktop.display.pointer_lock)"
sleep 2
echo "UI capture state: $(python3 "$UI" game_input_status)"
# A real relative mouse: 40 reports of (+5, -3).
python3 "$GEN" mouse | adb -s "$SERIAL" shell uinput - >/dev/null 2>&1
sleep 1
echo "UI capture state after the mouse: $(python3 "$UI" game_input_status)"
python3 "$UI" pointer_capture window="$WINDOW" on=false >/dev/null
sleep 2
"$GSSH" 'cat /tmp/svbox-spawn-wlptr.log' > "$TMP/wl2.log"
cat "$TMP/wl2.log"
HELD="$(grep "while locked" "$TMP/wl2.log" | tail -1)"
# The mouse is 40 reports of (+5, -3) = (+200, -120); the click that follows is one button
# press and release. Nothing may arrive as absolute motion while the lock is held.
python3 "$ROOT/tools/stage4/android/check-pointer.py" "$HELD"
check "user release ends the lock" "unlocked" "$(grep "pointer: unlocked" "$TMP/wl2.log")"
for counter in relative_motions pointer_locks pointer_unlocks; do echo "compositor $counter: $(field desktop.display.wayland.counters.$counter)"; done
python3 "$S1" desktop_kill >/dev/null 2>&1
} 2>&1 | tee "$OUT/input-pointer.log"

if [[ $X11 == 1 ]]; then
{
echo "## 3. Relative pointer through XTEST (X11 mode)"
require_unworn
python3 "$S1" desktop_set server=X11 >/dev/null
wait_field desktop.session.state Running 60; sleep 6
desktop_in_front 8
"$GSSH" 'which xdotool >/dev/null || DEBIAN_FRONTEND=noninteractive apt-get install -y -qq xdotool >/dev/null 2>&1'
"$ROOT/tools/stage2/wait-for-wake.sh" 90; wait_focus 20
"$GSSH" 'xdotool mousemove 900 500; xdotool getmouselocation' > "$TMP/x-before.txt" 2>&1
python3 "$UI" pointer_capture window=0 on=true >/dev/null; sleep 2
echo "UI capture state: $(python3 "$UI" game_input_status)"
python3 "$GEN" mouse | adb -s "$SERIAL" shell uinput - >/dev/null 2>&1
python3 "$UI" pointer_capture window=0 on=false >/dev/null; sleep 1
"$GSSH" 'xdotool getmouselocation' > "$TMP/x-after.txt" 2>&1
echo "X pointer before: $(cat "$TMP/x-before.txt")"
echo "X pointer after:  $(cat "$TMP/x-after.txt")"
# 40 reports of (+5, -3) from (900, 500): XTEST relative motion applies no acceleration.
check "X pointer moved by exactly (+200, -120)" "x:1100 y:380" "$(cat "$TMP/x-after.txt")"
echo "UI capture state: $(python3 "$UI" game_input_status)"
python3 "$S1" desktop_set server=Wayland >/dev/null
} 2>&1 | tee "$OUT/input-pointer-x11.log"
fi

"$ROOT/tools/stage2/keep-awake.sh" stop
grep -h "^FAIL" "$OUT"/input-gamepad.log "$OUT"/input-pointer.log "$OUT"/input-pointer-x11.log >/dev/null 2>&1 && { echo "## result: failures (see FAIL lines)"; exit 1; }
echo "## result: no failed check"
