# runtime-core

The resident `:core` process of SpatialVBox: guest supervisor, power state machine, SSH entry,
`NetManager`, `PortGate`, and since Stage 2 the supervised desktop services and the `GpuTransport`
ladder. See [architecture](../docs/site/reference/architecture.md#dataflow); real-device results
are in [docs/validation/stage1-report.md](../docs/validation/stage1-report.md) and
[docs/validation/stage2-report.md](../docs/validation/stage2-report.md).

## Language split: Rust core, thin Kotlin glue

Everything that decides or supervises is Rust. Kotlin exists only where an Android framework API
needs a JVM. Stages 2 and 3 keep the same rule (`display-core` in C++/Rust on the NDK,
`guest-agent` in Rust).

| Layer | Where | What it owns |
| :--- | :--- | :--- |
| **Rust core** | `rust/` (crate `spatialvbox-core`) | Power state machine, `PortGate` forwarder and source allow-list, network plan (`NetAttachment`: Mirrored / NAT / Mesh / None, dnsSync, autoProxy), `ExecBackend` + `ProotBackend`, `/proc` freeze engine, RAM watchdog, `SshEntry` (sshd supervision, authorized keys, session planning, rescue shell), private control socket, persisted settings |
| **Kotlin glue** | `src/main/java/com/spatialvbox/runtime/` | `RuntimeCoreService` (foreground service, notification, Binder), `CoreLink` (starts the daemon, moves JSON lines), `AndroidFacts` (display, battery, USB and network facts → core), `AndroidEffects` (wake lock, Wi-Fi lock, NSD registration ← core), `DisplayHost` (hands the UI's `Surface` and the daemon's wanted display configuration to [`display-core`](../display-core/README.md), returns its telemetry) |
| **AIDL** | `src/main/aidl/` | `IRuntimeCore`, `IRuntimeCoreCallback`: snapshot stream, control operations, desktop output attach / detach and the input channel for the UI process |
| **L0 binaries** | `src/main/jniLibs/arm64-v8a/` (fetched, not vendored) | OpenSSH 10.6p2, BusyBox 1.38.0 and their libraries; `l0-manifest.sha256` records the packaged files |

The Rust crate builds one executable, packaged as `lib/arm64-v8a/libspatialvbox_core.so` so the
installer extracts it to `nativeLibraryDir` (the only directory an app may `execve()` from). It
runs as a child of the service and is reached over a Unix socket in a `0700` directory; there is
no JNI. The same binary is the session entry sshd starts as the user's shell (through the
`<filesDir>/core/l0/bin/bash` link) and a small `ctl` client for the rescue shell.

```
UI process ──Binder (AIDL)──▶ RuntimeCoreService ──JSON lines over <filesDir>/core/run/core.sock──▶ spatialvbox-core daemon
                                   ▲ AndroidFacts / AndroidEffects                                    ├─ proot → Ubuntu guest (agent, sessions)
                                                                                                      ├─ sshd (L0) → session entry → guest shell / SFTP / rescue
                                                                                                      └─ PortGate listeners on the Wi-Fi address
```

## Rust modules

| Module | Role | Tested on the host |
| :--- | :--- | :--- |
| `power.rs` | Pure reducer: `ActiveDesktop`, `HeadlessRunning`, `GraceTimer`, `LaptopSleep`; SSH deferral, plug-in stay-awake, low-battery fallback | every transition |
| `portgate.rs`, `cidr.rs` | Non-blocking L4 relay; a connection is admitted only if its peer is in the listener's source networks | loopback sockets |
| `net.rs` | `NetAttachment` and the pure network plan; `resolv.conf`, proxy environment, `NO_PROXY`, Tailscale status | all modes and switches |
| `procfs.rs` | Process tree, guest set, SIGSTOP / SIGCONT freeze engine, PSS and cpuset readers | parsers and tree logic |
| `ram.rs` | Watchdog levels with hysteresis | yes |
| `backend.rs` | `ExecBackend` seam, `ProotBackend`, on-disk layout, guest provisioning | yes |
| `ssh.rs` | `SshEntry` seam (`HostExec`, `PortForward`), `sshd_config`, authorized keys, session planning | yes |
| `desktop.rs` | Supervised desktop services as pure plans: X server (Xvfb with a private socket, cookie and memfd framebuffer), XFCE4 session, code-server; resolution tiers; what the display core must connect to | command lines, environment, Xauthority, paths |
| `gpu.rs` | `GpuTransport`: the four rungs (L1 Turnip + Zink, L2 Vulkan wrapper, L3 Venus, L4 llvmpipe), availability, probe parsing, automatic fallback, per-rung environment | every fallback path |
| `daemon.rs`, `daemon_desktop.rs`, `session.rs` | Supervisor tasks, control socket, session entry; desktop unit supervision, framebuffer hand-off, GPU probes | on the device |

Control operations are listed in `Shared::handle` (`rust/src/daemon.rs`) and `handle_desktop`
(`rust/src/daemon_desktop.rs`: `desktop_set`, `desktop_restart`, `gpu_set`, `gpu_probe`,
`display_capture`, `display_stats`); `tools/stage1/s1.py` sends them to a debug build over adb.

### Desktop services

Each SSH session is its own proot tree started with `--kill-on-exit`, so anything started from a
login shell dies with it. The X server, the XFCE4 session and code-server are therefore daemon
children (`unit_loop`): started when wanted and installed, restarted with back-off, stopped with
their whole process tree. They are frozen and thawed with the rest of the guest by the power state
machine. The display itself is not here: the daemon only tells the display core where the X socket
is and hands it the framebuffer memfd over `SCM_RIGHTS`.

### Stage 3 modules

| Module | Content |
| --- | --- |
| `vm.rs`, `daemon_vm.rs` | `QemuTcgBackend`: a full virtual machine behind the same seven seams (QEMU command line, QMP, RFB to `ScanoutSink` bridge, `SshEntry::PortForwardMode`, pause / resume, the seam report in the snapshot) |
| `agentlink.rs` | host side of the GuestAgent link (Unix socket for the proot guest, TCP or virtio-serial for a VM) |
| `avf.rs` | AVF capability observer: facts, assessment level, history across system updates |
| `migrate.rs` | `svbox migrate export / inspect / plan / restore`: manifest plus `/home` and `/workspace` only |
| `desktop.rs`, `daemon_desktop.rs` | display server choice (X11 or the built-in Wayland compositor), Xwayland and PulseAudio as supervised units |

Operations added to the control socket: `desktop_set server= wayland_scale_120= audio=`,
`desktop_spawn`, `display_request`, `agent_call`, `avf_probe`, `migrate_*`, `vm_set`, `vm_exec`,
`vm_agent_call`, `vm_pause`, `vm_resume`, `vm_qmp`, `vm_verify`. Real-device results:
[docs/validation/stage3-report.md](../docs/validation/stage3-report.md).

## Build and test

```bash
tools/stage1/fetch-l0-binaries.sh                      # once: pinned OpenSSH / BusyBox closure
(cd runtime-core/rust && cargo test)                   # 131 Rust unit tests on the host
./gradlew assembleDebug testDebugUnitTest              # cross-compiles the core, runs cargo test and the Kotlin tests
```

Gradle runs `cargo build --release --target aarch64-linux-android` with the NDK linker
(`cargoBuildArm64`), stages the result as `libspatialvbox_core.so` and makes `testDebugUnitTest`
depend on `cargo test`. Requirements: `rustup target add aarch64-linux-android` and NDK r27.

## Constraints this module honours

- L0 tools run only from `nativeLibraryDir`; guest binaries are loaded by `proot-loader` through `mmap`.
- Every path handed to proot is canonical (`/data/data/<package>/...`, never `/data/user/0/...`).
- The Termux-built L0 binaries have their prefix rewritten to `/data/data/com.spatialvbox.app/`
  (same length), so the application id is part of the packaged binaries.
- A proot guest is frozen tracer first, then tracees; signalling tracees alone does not stop them.
- User data (`/root`, `/home`, `/workspace`) lives outside the rootfs and is bind-mounted, so
  reinstalling the system or updating the APK does not touch it.
- The X server is reachable only through a Unix socket inside the private rootfs (no TCP, no
  abstract socket) and requires a per-run MIT-MAGIC-COOKIE-1; code-server binds 127.0.0.1 and asks
  for a generated password, because loopback is shared by every app on the headset.
- The session tells xfwm4 not to use GLX and not to composite: with OpenGL routed through Zink and
  no DRI3 on the X server its GLX path segfaults (measured), and a damage-uploaded desktop gains
  nothing from compositing.
