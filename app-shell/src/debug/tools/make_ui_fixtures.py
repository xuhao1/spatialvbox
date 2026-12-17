#!/usr/bin/env python3
"""Builds the debug-only UI preview snapshots in ../assets/ui-fixtures/.

Every fixture is `base-snapshot.json` with a few fields changed. The base is a real snapshot,
taken unmodified from the `:core` service of a debug build (`tools/stage1/s1.py snapshot` on the
PICO emulator, fresh install), so the structure is exactly what `CoreSnapshot.parse` receives.
The changed values mirror states measured on the headset in Stages 1 to 4 (see
docs/validation/stage*-report.md); they illustrate layouts and state mapping, they are not
measurements. A fixture file is `{"env": {...}, "snapshot": {...}}`: `env` holds the UI-process
facts a snapshot does not carry (is the desktop window open, is the Stage open).
A `since_ms` below zero means "that many milliseconds ago" and is resolved when loaded.

    python3 app-shell/src/debug/tools/make_ui_fixtures.py
"""
import copy, json, os

HERE = os.path.dirname(os.path.abspath(__file__))
BASE = json.load(open(os.path.join(HERE, "base-snapshot.json")))
OUT = os.path.join(HERE, "..", "assets", "ui-fixtures")


def patch(target, changes):
    for key, value in changes.items():
        if isinstance(value, dict) and isinstance(target.get(key), dict):
            patch(target[key], value)
        else:
            target[key] = value
    return target


def running(snapshot):
    """Linux installed and running with the desktop packages present (headset, Stage 2)."""
    patch(snapshot, {
        "uptime_ms": 5_412_000,
        "runtime": {"guest_state": "Running", "guest_detail": "", "guest_os": "Ubuntu 24.04.3 LTS", "frozen": False, "guest_procs": 87, "l0_procs": 4,
                    "cpuset": {"core_cgroup": "top-app", "core_cpus": "0-3", "guest_cpus": "0-3", "ok": True}},
        "ram": {"guest_rss_mb": 2410, "guest_pss_mb": 2148, "l0_rss_mb": 21, "core_rss_mb": 46, "mem_available_mb": 6120, "level": "Normal",
                "limits": {"soft_mb": 3072, "hard_mb": 5120}},
        "power": {"state": "ActiveDesktop", "reason": "", "inputs": {"screen_on": True, "plugged": False, "battery_pct": 82, "ssh_sessions": 1}},
        "ssh": {"running": True, "listen": "127.0.0.1:8022", "host_key_fingerprint": "SHA256:Qm9vdHN0cmFwLWZpeHR1cmUta2V5LW5vdC1yZWFs",
                "keys": [{"key_type": "ssh-ed25519", "comment": "dev@macbook", "fingerprint": "SHA256:ZXhhbXBsZS1maW5nZXJwcmludC1vbmx5"}],
                "connections": [{"pid": 4312, "client": "192.168.1.23:52114", "sessions": [{"pid": 4320, "target": "Linux", "kind": "Shell", "command": "", "tty": "pts/1"}]}]},
        "net": {"lan_addresses": ["192.168.1.57"],
                "config": {"rules": [
                    {"id": "ssh", "label": "SSH", "port": 8022, "target_port": 8022, "allow": ["192.168.1.0/24"], "enabled": True},
                    {"id": "code", "label": "VS Code Web", "port": 8080, "target_port": 8080, "allow": [], "enabled": False}]},
                "gate": [{"rule": "ssh", "bind": "0.0.0.0:8022", "target": "127.0.0.1:8022", "allow": ["192.168.1.0/24"], "listening": True, "accepted": 12, "denied": 0, "active": 1, "error": None}],
                "usb": {"connected": True, "ports": [8022, 8080]}},
        "desktop": {"width": 1920, "height": 1080, "gpu_estimate_mb": 48,
                    "installed": {"x_server": True, "session": True, "code_server": True, "xwayland": True, "pulseaudio": True, "game_session": True, "gamepad_shim": True},
                    "config": {"enabled": True, "audio": True, "code_server": {"enabled": True}},
                    "x": {"state": "Running", "detail": ""}, "session": {"state": "Running", "detail": ""},
                    "display": {"display": {"attached": True, "output_width": 1920, "output_height": 1080, "fps": 60, "frames": 184220, "full_frames": 310, "source": "x11", "transport": "shm"},
                                "gamepad": {"state": "Listening", "pads": 0, "clients": 0, "events_in": 0}},
                    "code_server": {"healthy": True, "url": "http://127.0.0.1:8080/", "password": "preview-only-pass", "status": {"state": "Running", "detail": ""}}},
        "gpu": {"probing": False, "config": {"tier": "L1", "auto_fallback": True},
                "plan": {"requested": "L1", "effective": "L1", "fell_back": False, "notes": [], "ladder": [
                    {"tier": "L1", "title": "Turnip + Zink", "available": True, "reason": "", "probe": {"detail": "Turnip Adreno (TM) 740"}},
                    {"tier": "L2", "title": "Vulkan Wrapper", "available": True, "reason": "", "probe": None},
                    {"tier": "L3", "title": "Venus / gfxstream", "available": False, "reason": "Needs a virtual machine backend", "probe": None},
                    {"tier": "L4", "title": "llvmpipe", "available": True, "reason": "", "probe": None}]}},
        "game": {"installed": {"fex": True, "game_session": True, "gamepad_shim": True, "mangohud": True, "proton": True, "steam": True, "user_namespaces": False}},
        "agent": {"kind": "guest-agent", "link": {"connected": True, "endpoint": "unix:/run/svbox/agent.sock", "heartbeats": 5120, "last_rtt_us": 410, "hello": {"version": "0.4.0"},
                                                  "telemetry": {"os_name": "Ubuntu 24.04.3 LTS", "kernel": "5.15.180", "hosting": "proot"}}},
        "vm": {"missing": None, "state": "Off", "config": {"enabled": False, "memory_mb": 1024, "cpus": 2}, "seams_ok": 7},
    })
    for seam in snapshot["vm"].get("seams", []):
        seam["ok"] = True
    return snapshot


def fixture(name, env=None, snapshot=None, base=running, null=False):
    data = None if null else patch(base(copy.deepcopy(BASE)), snapshot or {})
    with open(os.path.join(OUT, name + ".json"), "w") as out:
        json.dump({"env": env or {}, "snapshot": data}, out, indent=1, sort_keys=True)
        out.write("\n")


def raw(snapshot):
    return snapshot


GAME = {"game": {"active": True, "since_ms": -1_260_000, "net_mode": "Mirrored", "session": {"state": "Running", "detail": ""},
                 "reclaim": {"guest_before_mb": 2148, "guest_after_mb": 1236, "available_before_mb": 6120, "available_after_mb": 7010}},
        "desktop": {"config": {"server": "Wayland", "audio_low_latency": True},
                    "display": {"presenter": {"preference": "auto", "vulkan": True, "client_dmabuf_zero_copy": True}, "display": {"presenter_kind": "vulkan", "attached": True, "fps": 60},
                                "gamepad": {"state": "Listening", "pads": 1, "clients": 1, "events_in": 48211}, "audio": {"low_latency": True, "state": "Playing"}}}}

os.makedirs(OUT, exist_ok=True)
fixture("connecting", null=True)
fixture("not-installed", base=raw)
fixture("installing", base=raw, snapshot={"runtime": {"guest_state": "Installing", "guest_detail": "Unpacking ubuntu-24.04-arm64 (1.9 GB)"}})
fixture("error", base=raw, snapshot={"runtime": {"guest_state": "Failed", "guest_detail": "The system image failed its checksum. Download it again and retry."}})
fixture("stopped", snapshot={"runtime": {"guest_state": "Stopped", "guest_procs": 0}, "ssh": {"connections": []}, "desktop": {"x": {"state": "Off"}, "session": {"state": "Off"}},
                             "power": {"state": "HeadlessRunning", "reason": "NoDesktop", "inputs": {"ssh_sessions": 0}}, "agent": {"link": {"connected": False}}})
fixture("running-desktop", env={"window_open": True})
fixture("headless", snapshot={"power": {"state": "HeadlessRunning", "reason": "NoDesktop"}})
fixture("sleeping", snapshot={"runtime": {"frozen": True}, "power": {"state": "LaptopSleep", "reason": "", "inputs": {"screen_on": False, "ssh_sessions": 0}}, "ssh": {"connections": []}})
fixture("setup-required", snapshot={"desktop": {"installed": {"x_server": False, "session": False, "code_server": False}, "config": {"enabled": False, "code_server": {"enabled": False}},
                                                "x": {"state": "NotInstalled"}, "session": {"state": "NotInstalled"}},
                                    "power": {"state": "HeadlessRunning", "reason": "NoDesktop"}})
fixture("wayland-windows", env={"window_open": True}, snapshot={"desktop": {"config": {"server": "Wayland", "wayland_scale_120": 150}, "display": {"wayland": {
    "counters": {"clients": 3, "commits": 9120, "composed_frames": 4100, "direct_frames": 880, "shm_buffers": 6, "dmabuf_buffers": 12},
    "windows": [{"id": 1, "title": "Xwayland desktop", "app_id": "xwayland", "width": 1920, "height": 1080, "scale_120": 120, "mapped": True, "primary": True, "presenting": True, "direct": False, "buffer": "shm"},
                {"id": 4, "title": "Terminal", "app_id": "foot", "width": 1484, "height": 854, "scale_120": 150, "mapped": True, "primary": False, "presenting": True, "direct": True, "buffer": "host-dmabuf"},
                {"id": 6, "title": "Files", "app_id": "org.gnome.Nautilus", "width": 1280, "height": 800, "scale_120": 150, "mapped": True, "primary": False, "presenting": True, "direct": False, "buffer": "shm"}]}}}})
fixture("game-idle", snapshot={"desktop": {"config": {"enabled": False}, "x": {"state": "Off"}, "session": {"state": "Off"}}, "power": {"state": "HeadlessRunning", "reason": "NoDesktop"}})
fixture("game-offline", env={"stage_active": True}, snapshot=patch(copy.deepcopy(GAME), {"game": {"net_mode": "None", "offline_proof": {"active": True, "since_ms": -185_000, "returns_to": "Mirrored"}}}))
fixture("game-window", env={"window_open": True}, snapshot=GAME)
fixture("alpine-stopped", snapshot={"desktop": {"config": {"enabled": False}}})
fixture("alpine-running", snapshot={"vm": {"state": "Running", "guest_os": "Alpine Linux v3.21", "boot_ms": 41200, "config": {"enabled": True},
                                           "qmp": {"qemu_version": "9.2.0", "run_state": "running"}, "ssh": {"entry": "HostExec"}}})
print(sorted(os.listdir(OUT)))
