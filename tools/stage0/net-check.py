#!/usr/bin/env python3
"""Probe the Stage 0 network-mode listeners of com.spatialvbox.app from the host Mac (PSW-03).

Usage: tools/stage0/net-check.py <headset-lan-ip> [adb-serial]

Checks the same four ports over the LAN and over `adb forward` (usbBridge):
  8022 Mirrored service   8023 gate (LAN allowed)   8024 gate (loopback only)   8122 NAT guest (127.0.0.1)
"""
import socket
import subprocess
import sys
import time

PORTS = [(8022, "mirrored"), (8023, "gate-lan -> nat-guest"), (8024, "gate-loopback-only"), (8122, "nat-guest (127.0.0.1 only)")]


def probe(host, port, timeout=3.0):
    start = time.perf_counter()
    try:
        with socket.create_connection((host, port), timeout=timeout) as s:
            connect_ms = (time.perf_counter() - start) * 1000
            s.settimeout(timeout)
            try:
                banner = s.recv(200).decode(errors="replace").strip()
            except (socket.timeout, ConnectionResetError) as e:
                return f"connected in {connect_ms:.1f}ms, no banner ({type(e).__name__})"
            if not banner:
                return f"connected in {connect_ms:.1f}ms, closed by peer without data (dropped by gate)"
            rtts = []
            reader = s.makefile("rb")
            t0 = time.perf_counter()
            s.sendall(b"ping\n")
            reply = reader.readline().decode(errors="replace").strip()
            rtts.append((time.perf_counter() - t0) * 1000)
            return f"connected in {connect_ms:.1f}ms banner='{banner}' echo='{reply}' echo_rtt={rtts[0]:.2f}ms"
    except Exception as e:  # noqa: BLE001 - report every failure mode verbatim
        return f"FAILED after {(time.perf_counter() - start) * 1000:.0f}ms: {type(e).__name__} {e}"


def main():
    lan_ip = sys.argv[1]
    serial = sys.argv[2] if len(sys.argv) > 2 else "YOUR_DEVICE_SERIAL"
    print(f"== LAN: Mac -> {lan_ip}")
    for port, name in PORTS:
        print(f"  :{port} {name}: {probe(lan_ip, port)}")
    print("== usbBridge: adb forward tcp:1<port> -> tcp:<port>")
    for port, name in PORTS:
        local = 10000 + port
        subprocess.run(["adb", "-s", serial, "forward", f"tcp:{local}", f"tcp:{port}"], check=True, capture_output=True)
        results = [probe("127.0.0.1", local) for _ in range(3)]
        print(f"  127.0.0.1:{local} -> :{port} {name}: {results[-1]}")
        subprocess.run(["adb", "-s", serial, "forward", "--remove", f"tcp:{local}"], capture_output=True)


if __name__ == "__main__":
    main()
