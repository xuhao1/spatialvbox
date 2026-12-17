#!/usr/bin/env bash
# Real-device check of the RAM watchdog: lowers the limits, starts a process inside Ubuntu that
# allocates memory in two steps, and prints the watchdog level, throttle cycles and the process state once per
# second. The original limits are restored. Does not touch the display.
#
#   tools/stage1/ram-test.sh            (device: $STAGE1_SERIAL, default YOUR_DEVICE_SERIAL)
set -uo pipefail

ROOT="$(cd "$(dirname "$0")/../.." && pwd)"
SERIAL="${STAGE1_SERIAL:-YOUR_DEVICE_SERIAL}"
S1="$ROOT/tools/stage1/s1.py"
KEY="$ROOT/tools/stage1/.cache/testkey"
SSH=(ssh -p 8022 -i "$KEY" -o StrictHostKeyChecking=no -o UserKnownHostsFile=/dev/null -o IdentitiesOnly=yes -o LogLevel=ERROR)

sample() {
  "$S1" snapshot ram.level ram.guest_pss_mb ram.guest_rss_mb ram.throttle_cycles ram.mem_available_mb ram.top.0.name runtime.frozen \
    | python3 -c 'import json,sys; d=json.load(sys.stdin); print("%s level=%-8s guest_pss=%s MB rss=%s MB throttle_cycles=%s mem_available=%s MB top=%s" % (sys.argv[1], d["ram.level"], d["ram.guest_pss_mb"], d["ram.guest_rss_mb"], d["ram.throttle_cycles"], d["ram.mem_available_mb"], (d["ram.top.0.name"] or "")[:40]))' "$(date +%T)"
}

adb -s "$SERIAL" forward tcp:8022 tcp:8022 >/dev/null
ORIGINAL="$("$S1" snapshot ram.limits)"
restore() {
  python3 -c 'import json,sys; c=json.loads(sys.argv[1])["ram.limits"]; print(" ".join(f"{k}={v}" for k,v in c.items()))' "$ORIGINAL" | xargs "$S1" ram_set >/dev/null
}
trap restore EXIT

echo "# RAM watchdog on $SERIAL ($(date '+%F %T %Z'))"
echo "production limits: $(echo "$ORIGINAL" | tr -d '\n' | sed 's/  */ /g')"
sample
echo "## limits lowered for the test: warn at 400 MB, throttle at 800 MB (frozen 70 % of every second)"
"$S1" ram_set soft_mb=400 hard_mb=800 >/dev/null
echo "## a guest process builds a 200 MB string, 8 s later a second 250 MB one (perl keeps a copy of each),"
echo "## and counts loop iterations per second"
("${SSH[@]}" dev@127.0.0.1 'perl -e '"'"'$| = 1; my $a = "a" x (200*1024*1024); my $t = time; my $n = 0; my $b; my $start = time;
  while (time - $start < 34) { $n++; if (time != $t) { print "hog: ", time - $start, " s, ", $n, " iterations in the last second\n"; $n = 0; $t = time; }
    if (!defined $b && time - $start >= 8) { $b = "b" x (250*1024*1024); print "hog: second allocation done\n"; } }'"'"'' > "$ROOT/tools/stage1/.cache/ram-hog.log" 2>&1 &)
for _ in $(seq 1 30); do sample; sleep 1; done
echo "## hog output (iterations per second collapse while throttled)"
cat "$ROOT/tools/stage1/.cache/ram-hog.log"
sleep 8
echo "## after the hog exited"
for _ in 1 2 3 4; do sample; sleep 1; done
"$S1" snapshot ram.events | python3 -c 'import json,sys
for e in json.load(sys.stdin)["ram.events"]: print("event: %s -> %s at guest %s MB" % (e["from"], e["to"], e["guest_mb"]))'
adb -s "$SERIAL" logcat -d -s SVBoxCore:V | grep -E 'ram:' | cut -d' ' -f1,2,7- | tail -n 8
restore; trap - EXIT
echo "limits restored: $("$S1" snapshot ram.limits | tr -d '\n' | sed 's/  */ /g')"
