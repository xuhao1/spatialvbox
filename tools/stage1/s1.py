#!/usr/bin/env python3
"""Send one control operation to the SpatialVBox Rust core on a debug build and print the result.

The core's debug socket is an abstract Unix socket that only accepts the adb shell uid, reached
through `adb forward`. The same operations are used by the control panel (over Binder).

    tools/stage1/s1.py snapshot                        # whole snapshot
    tools/stage1/s1.py snapshot power.state ssh        # selected dotted paths only
    tools/stage1/s1.py net_set mode=Nat dns_sync=true
    tools/stage1/s1.py guest_exec sh='uname -a'
    tools/stage1/s1.py rule_put --json '{"rule": {...}}'

Arguments are key=value pairs; values that parse as JSON (true, 5, [..]) are sent as such.
Device: $STAGE1_SERIAL (default YOUR_DEVICE_SERIAL). Operations: runtime-core/rust/src/daemon.rs.
"""
import json
import os
import socket
import subprocess
import sys

SERIAL = os.environ.get("STAGE1_SERIAL", "YOUR_DEVICE_SERIAL")
PORT = int(os.environ.get("STAGE1_PORT", "18091"))


def call(op, args, timeout=120.0):
    subprocess.run(
        ["adb", "-s", SERIAL, "forward", f"tcp:{PORT}", "localabstract:spatialvbox-core"],
        check=True, stdout=subprocess.DEVNULL,
    )
    with socket.create_connection(("127.0.0.1", PORT), timeout=timeout) as conn:
        conn.sendall((json.dumps({"id": 1, "op": op, **args}) + "\n").encode())
        line = conn.makefile("r", encoding="utf-8").readline()
    if not line:
        sys.exit("no response: is the app running (debug build) and the :core service up?")
    return json.loads(line)


def pick(value, path):
    for part in path.split("."):
        value = value[int(part)] if isinstance(value, list) else value.get(part)
        if value is None:
            break
    return value


def main():
    if len(sys.argv) < 2:
        sys.exit(__doc__)
    op, rest = sys.argv[1], sys.argv[2:]
    args, paths = {}, []
    if rest[:1] == ["--json"]:
        args, rest = json.loads(rest[1]), rest[2:]
    for item in rest:
        if "=" in item and op != "snapshot":
            key, value = item.split("=", 1)
            try:
                args[key] = json.loads(value)
            except ValueError:
                args[key] = value
        else:
            paths.append(item)
    response = call(op, args)
    if not response.get("ok"):
        sys.exit(f"error: {response.get('error')}")
    result = response.get("result")
    if paths:
        result = {path: pick(result, path) for path in paths}
    print(json.dumps(result, indent=1, ensure_ascii=False))


if __name__ == "__main__":
    main()
