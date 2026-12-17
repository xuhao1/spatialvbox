#!/usr/bin/env python3
"""Judges the summary line svbox-wl-pointer prints when its pointer lock ends:

    pointer: while locked: <n> relative events, sum <dx> <dy>, <m> absolute motions

against the mouse sequence of gen-uinput.py (40 reports of (+5, -3)). Prints PASS / FAIL lines
in the format of the Stage 4 test scripts.
"""
import re
import sys

REPORTS, DX, DY = 40, 5, -3
line = sys.argv[1] if len(sys.argv) > 1 else ""
match = re.search(r"while locked: (\d+) relative events, sum ([+-][\d.]+) ([+-][\d.]+), (\d+) absolute", line)
if not match:
    print(f"FAIL  no summary from the client: {line!r}")
    sys.exit(0)
events, dx, dy, absolute = int(match[1]), float(match[2]), float(match[3]), int(match[4])
print(f"while the lock was held: {events} relative events, sum ({dx:+.0f}, {dy:+.0f}), {absolute} absolute motions")
exact = (events, dx, dy) == (REPORTS, REPORTS * DX, REPORTS * DY)
print(("PASS" if exact else "FAIL") + f"  relative motion is exact: {REPORTS} reports of ({DX:+d}, {DY:+d}) arrived as ({REPORTS * DX:+d}, {REPORTS * DY:+d})")
print(("PASS" if absolute == 0 else "FAIL") + "  a locked pointer got relative motion only (no wl_pointer.motion)")
