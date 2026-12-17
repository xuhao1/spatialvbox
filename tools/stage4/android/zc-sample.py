#!/usr/bin/env python3
"""Samples the display core while a client presents and prints what the Stage 4 zero-copy test
reports: frames per second of the client's window, how its buffers reached the GPU, how many
bytes went through the CPU meanwhile, how fences were waited for, and the pixel checks.

    zc-sample.py <window-id|title> <seconds> [--label text]

Window 0 is the main output (the X11 desktop of Xwayland). Reads the core's snapshot through
tools/stage1/s1.py (adb), twice a second.
"""
import json
import os
import subprocess
import sys
import time

ROOT = os.path.dirname(os.path.dirname(os.path.dirname(os.path.dirname(os.path.abspath(__file__)))))
S1 = os.path.join(ROOT, "tools", "stage1", "s1.py")


def snapshot():
    out = subprocess.run([sys.executable, S1, "snapshot", "desktop.display"], capture_output=True, text=True, timeout=30).stdout
    return json.loads(out)["desktop.display"]


def find_window(display, wanted):
    for window in (display.get("wayland") or {}).get("windows") or []:
        if str(window["id"]) == wanted or wanted.lower() in (window["title"] + " " + window["app_id"]).lower():
            return window
    return None


def output_of(display, window):
    if window is None or window["primary"]:
        return display.get("display") or {}
    return ((display.get("outputs") or {}).get(str(window["id"])) or {}).get("display") or {}


def main():
    wanted, seconds = sys.argv[1], float(sys.argv[2])
    label = sys.argv[sys.argv.index("--label") + 1] if "--label" in sys.argv else wanted
    first = snapshot()
    window = find_window(first, wanted) if wanted != "0" else None
    if wanted != "0" and window is None:
        print(f"FAIL  {label}: no window matching '{wanted}'")
        return
    start = time.time()
    samples, fps = [], []
    while time.time() - start < seconds:
        time.sleep(0.5)
        display = snapshot()
        current = find_window(display, str(window["id"])) if window else None
        output = output_of(display, current)
        samples.append((time.time(), display, current, output))
        if output.get("fps"):
            fps.append(output["fps"])
    (t0, d0, w0, o0), (t1, d1, w1, o1) = samples[0], samples[-1]
    elapsed = t1 - t0
    c0, c1 = (d0.get("wayland") or {}).get("counters") or {}, (d1.get("wayland") or {}).get("counters") or {}
    p0, p1 = o0.get("presenter_counters") or {}, o1.get("presenter_counters") or {}
    delta = lambda a, b, key: (b.get(key) or 0) - (a.get(key) or 0)
    frames = delta(o0, o1, "frames")
    uploaded = delta(o0, o1, "uploaded_bytes_total")
    info = json.loads(o1.get("presenter") or "{}") if o1.get("presenter") else {}
    print(f"--- {label}: {elapsed:.1f} s")
    if w1:
        print(f"window {w1['id']} \"{w1['title']}\" {w1['width']}x{w1['height']}, buffer {w1['buffer']}, direct {w1['direct']}, primary {w1['primary']}")
    print(f"presenter: {o1.get('presenter_kind')} ({info.get('renderer', '?')}, {info.get('present_mode', 'egl swap')}), source {o1.get('source')}")
    print(f"frames presented: {frames} in {elapsed:.1f} s = {frames / elapsed:.1f} fps (per-second samples: min {min(fps) if fps else 0}, max {max(fps) if fps else 0}, mean {sum(fps) / len(fps) if fps else 0:.1f})")
    print(f"blit time: {o1.get('present_us_avg')} us average, {o1.get('present_us_max')} us worst in the last second")
    print(f"CPU bytes uploaded to the GPU for this output: {uploaded} ({uploaded / max(frames, 1):.0f} per frame)")
    if o1.get("presenter_kind") == "vulkan":
        print(f"client dma-buf frames: {delta(o0, o1, 'dmabuf_frames')} (sampled in place {delta(p0, p1, 'dmabuf_in_place_frames')}, one GPU copy {delta(p0, p1, 'dmabuf_gpu_copy_frames')}); import: {p1.get('dmabuf_note')}")
        print(f"client fences: {delta(p0, p1, 'sync_gpu_waits')} waited for by the GPU (SYNC_FD semaphore), {delta(p0, p1, 'sync_cpu_waits')} by the CPU")
    print(f"compositor: {delta(c0, c1, 'client_direct_frames')} direct client frames, {delta(c0, c1, 'composed_frames')} composed frames, fences exported from the dma-buf {delta(c0, c1, 'fences_exported')}, waited by the compositor thread {delta(c0, c1, 'fences_waited')}")
    print(f"pixel checks (host CPU mapping vs host GPU readback): {c1.get('client_verified')} passed, {c1.get('client_verify_failed')} failed; last: {json.dumps(c1.get('client_last_check'))}")
    # Zero copy for THIS window: presented directly, every frame of its output came from a
    # client dma-buf, and nothing was uploaded for it. (The compositor's "composed" counter is
    # global: other windows, the X11 desktop for one, are composed meanwhile.)
    zero_copy = w1 is not None and w1["direct"] and uploaded == 0 and frames > 0 and delta(o0, o1, "dmabuf_frames") == frames
    print(f"RESULT {label}: fps={frames / elapsed:.1f} cpu_bytes_per_frame={uploaded / max(frames, 1):.0f} zero_copy={'yes' if zero_copy else 'no'}")


if __name__ == "__main__":
    main()
