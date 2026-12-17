#!/usr/bin/env python3
"""Send one command to the app's adb-only UI control socket (debug builds) and print the reply.

Same socket and commands as tools/stage0/s0.sh, but it prints the reply (the Stage 3 status
commands answer with text) and leaves logcat alone.

    tools/stage3/ui.py stage_enter
    tools/stage3/ui.py stage_status
    tools/stage3/ui.py ime_commit text=你好 window=0
    tools/stage3/ui.py panel_tab tab=System scroll=0

Commands: app-shell/src/main/java/com/spatialvbox/app/stage0/Stage0Commands.kt.
Device: $STAGE0_SERIAL (default YOUR_DEVICE_SERIAL).
"""
import os
import socket
import subprocess
import sys

SERIAL = os.environ.get("STAGE0_SERIAL", "YOUR_DEVICE_SERIAL")
PORT = int(os.environ.get("STAGE0_PORT", "18090"))


def call(command, args):
    subprocess.run(["adb", "-s", SERIAL, "forward", f"tcp:{PORT}", "localabstract:spatialvbox-stage0"], check=True, stdout=subprocess.DEVNULL)
    with socket.create_connection(("127.0.0.1", PORT), timeout=15) as link:
        link.sendall(("\t".join([command] + args) + "\n").encode())
        reply = b""
        while True:
            chunk = link.recv(65536)
            if not chunk:
                break
            reply += chunk
    return reply.decode(errors="replace").strip()


if __name__ == "__main__":
    if len(sys.argv) < 2:
        sys.exit(__doc__)
    print(call(sys.argv[1], sys.argv[2:]) or "<no reply>")
