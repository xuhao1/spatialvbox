#!/usr/bin/env python3
"""Live telemetry and demo capture for a game running in SpatialVBox's Game Profile (written for
the Cyberpunk 2077 demo, works for any game). Runs on the computer, reads the headset over adb
and the guest over the app's SSH entry, and writes a CSV, a log and optional PNG frames:

    telemetry.py [--seconds 600] [--interval 5] [--capture-every 60] [--out DIR]

One line every `interval` seconds:
    spatial_fps      frames per second the game's window was presented with on the headset
    cpu_copy_bytes   bytes per frame that went through the CPU (0 = zero-copy presentation)
    mem_available    Android MemAvailable                    (MiB)
    app_pss          PSS of com.spatialvbox.app, both processes plus the guest (MiB, every 6th line)
    gpu_mem          system GPU memory, /proc/meminfo GfxTotal (MiB)
    gpu_busy         Adreno busy time since the last sample (%, KGSL gpubusy)
    gpu_temp/cpu_temp/skin_temp   hottest gpuss / cpu sensor, skin sensor (°C)
    net_mode         network mode of the VM; "None" is the offline proof

While the mode is None the log gets an OFFLINE CHECK every minute: the VM has no route and no
DNS (a download from inside the guest must fail) while the game keeps presenting frames.
`--capture-every N` saves the game's framebuffer, read back from the headset's GPU, every N
seconds (PNG, with the MangoHud overlay in it).

It only reads. It never wakes, launches or touches the headset, so it is safe while worn.
"""
import argparse
import csv
import json
import os
import subprocess
import sys
import time

HERE = os.path.dirname(os.path.abspath(__file__))
ROOT = os.path.dirname(os.path.dirname(os.path.dirname(HERE)))
S1 = os.path.join(ROOT, "tools", "stage1", "s1.py")
GSSH = os.path.join(ROOT, "tools", "stage4", "gssh.sh")
SERIAL = os.environ.get("STAGE1_SERIAL", "YOUR_DEVICE_SERIAL")
CAPTURE_DIR = "/data/data/com.spatialvbox.app/files/core/run/capture-s4"
GUEST_PROBE = r'''
read a t < /sys/class/kgsl/kgsl-3d0/gpubusy 2>/dev/null; echo "gpubusy ${a:-0} ${t:-0}"
g=0; c=0; s=0
for z in /sys/class/thermal/thermal_zone*; do
  read -r ty < $z/type 2>/dev/null || continue
  case "$ty" in
    gpuss-*) read -r v < $z/temp 2>/dev/null && [ "$v" -gt "$g" ] && g=$v ;;
    cpu-[0-9]-*) read -r v < $z/temp 2>/dev/null && [ "$v" -gt "$c" ] && c=$v ;;
    skin3-therm) read -r v < $z/temp 2>/dev/null && s=$v ;;
  esac
done
echo "temp $g $c $s"
'''
OFFLINE_PROBE = r'''
code=$(curl -m 5 -s -o /dev/null -w "%{http_code}" https://store.steampowered.com/ 2>/dev/null); echo "http ${code:-000}"
getent hosts store.steampowered.com >/dev/null 2>&1 && echo "dns resolves" || echo "dns fails"
cat /run/svbox/net-mode 2>/dev/null
'''


def run(argv, timeout=30):
    try:
        return subprocess.run(argv, capture_output=True, text=True, timeout=timeout).stdout
    except (subprocess.TimeoutExpired, OSError):
        return ""


def snapshot(*paths):
    try:
        return json.loads(run([sys.executable, S1, "snapshot", *paths]))
    except ValueError:
        return {}


def meminfo():
    values = {}
    for line in run(["adb", "-s", SERIAL, "shell", "cat", "/proc/meminfo"]).splitlines():
        parts = line.split()
        if len(parts) >= 2 and parts[1].isdigit():
            values[parts[0].rstrip(":")] = int(parts[1]) // 1024
    return values


def app_pss():
    total = 0
    for line in run(["adb", "-s", SERIAL, "shell", "dumpsys", "meminfo", "--package", "com.spatialvbox.app"], timeout=60).splitlines():
        parts = line.split()
        if len(parts) >= 2 and parts[0] == "TOTAL" and parts[1].isdigit():
            total += int(parts[1]) // 1024
        elif len(parts) >= 3 and parts[0] == "TOTAL" and parts[1] == "PSS:":
            pass
    return total


def game_window(display):
    """The window on the main screen (the game in the Game Profile), and its output."""
    windows = (display.get("wayland") or {}).get("windows") or []
    promoted = [w for w in windows if w.get("primary")] or windows
    if not promoted:
        return None, display.get("display") or {}
    window = promoted[0]
    output = display.get("display") or {} if window.get("primary") else ((display.get("outputs") or {}).get(str(window["id"])) or {}).get("display") or {}
    return window, output


def main():
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    parser.add_argument("--seconds", type=int, default=600)
    parser.add_argument("--interval", type=int, default=5)
    parser.add_argument("--capture-every", type=int, default=0)
    parser.add_argument("--out", default=os.path.join(ROOT, "docs", "validation", "stage4-assets", "telemetry"))
    args = parser.parse_args()
    os.makedirs(args.out, exist_ok=True)
    stamp = time.strftime("%Y%m%d-%H%M%S")
    log = open(os.path.join(args.out, f"telemetry-{stamp}.log"), "w")
    table = open(os.path.join(args.out, f"telemetry-{stamp}.csv"), "w", newline="")
    fields = ["time", "elapsed_s", "window", "spatial_fps", "cpu_copy_bytes", "mem_available", "app_pss", "gpu_mem", "dmabuf_mem", "gpu_busy", "gpu_temp", "cpu_temp", "skin_temp", "net_mode", "wear"]
    writer = csv.DictWriter(table, fieldnames=fields)
    writer.writeheader()

    def say(text):
        line = f"{time.strftime('%H:%M:%S')} {text}"
        print(line, flush=True)
        log.write(line + "\n")
        log.flush()

    say(f"telemetry on {SERIAL}: {args.seconds} s, every {args.interval} s -> {args.out}")
    start, last_frames, last_uploaded, last_time, last_offline, last_capture, sample = time.time(), None, None, None, 0.0, 0.0, 0
    while time.time() - start < args.seconds:
        now = time.time()
        data = snapshot("desktop.display", "game")
        display, game = data.get("desktop.display") or {}, data.get("game") or {}
        window, output = game_window(display)
        frames, uploaded = output.get("frames") or 0, output.get("uploaded_bytes_total") or 0
        fps = copy = ""
        if last_frames is not None and now > last_time and frames >= last_frames:
            fps = round((frames - last_frames) / (now - last_time), 1)
            copy = round((uploaded - last_uploaded) / max(frames - last_frames, 1))
        last_frames, last_uploaded, last_time = frames, uploaded, now
        memory = meminfo()
        guest = dict(line.split(None, 1) for line in run([GSSH, GUEST_PROBE]).splitlines() if " " in line)
        busy = [int(v) for v in guest.get("gpubusy", "0 0").split()]
        temps = [int(v) // 1000 for v in guest.get("temp", "0 0 0").split()]
        row = {
            "time": time.strftime("%H:%M:%S"), "elapsed_s": round(now - start), "window": (window or {}).get("title", "")[:40],
            "spatial_fps": fps, "cpu_copy_bytes": copy, "mem_available": memory.get("MemAvailable", ""),
            "app_pss": app_pss() if sample % 6 == 0 else "", "gpu_mem": memory.get("GfxTotal", ""), "dmabuf_mem": memory.get("DMABUF", ""),
            "gpu_busy": round(busy[0] * 100 / busy[1]) if len(busy) == 2 and busy[1] else "",
            "gpu_temp": temps[0], "cpu_temp": temps[1], "skin_temp": temps[2], "net_mode": game.get("net_mode", ""),
            "wear": run(["adb", "-s", SERIAL, "shell", "getprop", "sys.pxr.hmd.wear_status"]).strip(),
        }
        writer.writerow(row)
        table.flush()
        say(" ".join(f"{key}={row[key]}" for key in fields[2:] if row[key] != ""))
        if str(row["net_mode"]).lower() == "none" and fps != "" and now - last_offline >= 60:
            last_offline = now
            probe = " | ".join(run([GSSH, OFFLINE_PROBE], timeout=40).split("\n")).strip(" |")
            verdict = "the VM is offline" if "http 000" in probe and "dns fails" in probe else "UNEXPECTED: the VM reached the network"
            say(f"OFFLINE CHECK: {probe} -> {verdict}; the game presented {fps} fps meanwhile (offline proof since {game.get('offline_proof', {}).get('since_ms')})")
        if args.capture_every and window and now - last_capture >= args.capture_every:
            last_capture = now
            name = f"frame-{stamp}-{round(now - start):05d}.png"
            request = json.dumps({"request": "window_capture", "args": {"window": 0 if window.get("primary") else window["id"], "path": f"{CAPTURE_DIR}/{name}"}})
            answer = run([sys.executable, S1, "display_request", "--json", request])
            if '"ok": true' in answer:
                with open(os.path.join(args.out, name), "wb") as handle:
                    handle.write(subprocess.run(["adb", "-s", SERIAL, "exec-out", "run-as", "com.spatialvbox.app", "cat", f"{CAPTURE_DIR}/{name}"], capture_output=True, timeout=60).stdout)
                say(f"captured {name}")
            else:
                say(f"capture failed: {answer.strip()[:160]}")
        sample += 1
        time.sleep(max(0.0, args.interval - (time.time() - now)))
    say("done")


if __name__ == "__main__":
    main()
