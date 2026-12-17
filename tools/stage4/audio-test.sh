#!/usr/bin/env bash
# Stage 4 audio walk-through on the real device (PSW-15): the low-latency AAudio path under a
# sustained PulseAudio stream, as a game produces it.
#
#   guest program -> PulseAudio (2 x 5 ms fragments, PULSE_LATENCY_MSEC=20) -> monitor source ->
#   display-core audio pump (burst-aligned chunks, backlog skipping) -> AAudio LOW_LATENCY stream
#
#   1. low latency ON:  90 s of a quiet 440 Hz tone; burst size, buffer size, the stream's own
#      latency estimate (AAudio timestamps), frames delivered against wall-clock, underruns;
#   2. low latency OFF: 30 s of the same, for contrast (the Stage 2 path).
#
#   tools/stage4/audio-test.sh [out-dir]      default: docs/validation/stage4-assets
#
# Refuses to run on a worn headset (it plays a tone, quietly, through the headset's speakers).
set -uo pipefail
source "$(dirname "$0")/lib.sh"
OUT="${1:-$ROOT/docs/validation/stage4-assets}"
mkdir -p "$OUT/logs"

tone() {  # tone <seconds>: a -30 dB 440 Hz sine, 48 kHz stereo s16le, through PulseAudio
  "$GSSH" "python3 -c '
import math, struct, sys
rate, seconds = 48000, $1
table = [int(1000 * math.sin(2 * math.pi * 440 * n / rate)) for n in range(rate)]
second = b\"\".join(struct.pack(\"<hh\", v, v) for v in table)
for _ in range(seconds): sys.stdout.buffer.write(second)
' | PULSE_SERVER=unix:/run/svbox/pulse/native PULSE_LATENCY_MSEC=20 pacat --raw --rate=48000 --channels=2 --format=s16le --latency-msec=20 --stream-name=svbox-audio-test"
}
audio() { python3 "$S1" snapshot desktop.display.audio | python3 -c "import json,sys; print(json.dumps(json.load(sys.stdin)['desktop.display.audio']))"; }
report() {  # report <label> <json-before> <json-after> <seconds>
  python3 - "$@" <<'PY'
import json, sys
label, before, after, seconds = sys.argv[1], json.loads(sys.argv[2]), json.loads(sys.argv[3]), float(sys.argv[4])
sink = after["sink"]; rate = sink["rate"] or 48000
ms = lambda frames: frames * 1000.0 / rate
played = after["frames_played"] - before["frames_played"]
xruns = sink["xruns"] - before["sink"]["xruns"]
print(f"--- {label}: {seconds:.0f} s between samples")
print(f"stream: {rate} Hz, low latency mode {'granted' if sink['low_latency'] else 'not granted / not asked'}, state {after['state']}, source {after['last_source']}")
print(f"burst {sink['burst_frames']} frames = {ms(sink['burst_frames']):.2f} ms; buffer {sink['buffer_frames']} frames = {ms(sink['buffer_frames']):.2f} ms (capacity {sink['capacity_frames']}); pump chunk {after['chunk_frames']} frames = {ms(after['chunk_frames']):.2f} ms")
print(f"nominal latency (buffer + one chunk): {after['nominal_latency_us'] / 1000:.1f} ms; stream's own estimate from AAudio timestamps: {sink['latency_us'] / 1000:.1f} ms now, {after['measured_latency_us_max'] / 1000:.1f} ms worst")
print(f"frames played: {played} in {seconds:.1f} s = {played / seconds:.0f} per second ({played / seconds / rate * 100:.2f}% of real time)")
print(f"underruns (AAudio xrun count): {xruns}; buffer grown {after['buffer_grown'] - before['buffer_grown']} times; backlog skipped {after['backlog_skipped_frames'] - before['backlog_skipped_frames']} frames")
ok = xruns == 0 and abs(played / seconds / rate - 1) < 0.02
print(f"RESULT {label}: burst_ms={ms(sink['burst_frames']):.2f} buffer_ms={ms(sink['buffer_frames']):.2f} latency_ms={sink['latency_us'] / 1000:.1f} xruns={xruns} realtime={'yes' if abs(played / seconds / rate - 1) < 0.02 else 'no'} -> {'PASS' if ok else 'FAIL'}")
PY
}
run() {  # run <label> <low_latency true|false> <seconds>
  python3 "$S1" desktop_set audio=true audio_low_latency="$2" >/dev/null
  wait_field desktop.audio.state Running 40; sleep 4
  require_unworn
  tone $(( $3 + 12 )) &
  local player=$!
  sleep 8
  wait_field desktop.display.audio.state Playing 20 || true
  local before; before="$(audio)"; local start; start=$(date +%s.%N 2>/dev/null || date +%s)
  local t0; t0=$(python3 -c 'import time; print(time.time())')
  sleep "$3"
  local after; after="$(audio)"
  local t1; t1=$(python3 -c 'import time; print(time.time())')
  report "$1" "$before" "$after" "$(python3 -c "print($t1 - $t0)")"
  wait "$player" 2>/dev/null
}

keep_awake 600
{
echo "# Stage 4 audio test on $SERIAL — $(date '+%F %T') — core $(field version)"
python3 "$S1" desktop_set enabled=true >/dev/null
wait_field desktop.session.state Running 90
echo "PulseAudio: $("$GSSH" 'pulseaudio --version; cat /run/svbox/pulse/home/.config/pulse/daemon.conf 2>/dev/null | tr "\n" " "')"
run "low latency ON (Game Profile audio)" true 90
echo "daemon.conf (low latency): $("$GSSH" 'cat /run/svbox/pulse/home/.config/pulse/daemon.conf 2>/dev/null | tr "\n" " "')"
run "low latency OFF (desktop audio, Stage 2)" false 30
python3 "$S1" desktop_set audio=false audio_low_latency=false >/dev/null
} 2>&1 | tee "$OUT/logs/audio.log"
"$ROOT/tools/stage2/keep-awake.sh" stop
grep -q -E "^FAIL|-> FAIL" "$OUT/logs/audio.log" && exit 1
exit 0
