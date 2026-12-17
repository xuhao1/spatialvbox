# guest-agent

`svbox-guest-agent`: the small daemon SpatialVBox runs **inside** every guest operating system.
One Rust crate, two targets: Linux ARM64 (a static musl executable, 768 KB) and Windows ARM64
(`svbox-guest-agent.exe`, 567 KB). The host side (`runtime-core`) talks to it for the things only
the guest can do: say that it is alive, report memory and load, switch the screen size, exchange
the clipboard, and flush its disks before the host freezes it.

It is seam 7 (`GuestAgent`) of the seven interfaces in the
[architecture](../docs/site/reference/architecture.md#dataflow). Real-device results are in
[docs/validation/stage3-report.md](../docs/validation/stage3-report.md).

Not a Gradle module. Gradle only calls the build script and packages the Linux binary into the
APK as `libsvbox_guest_agent.so` (`runtime-core/build.gradle.kts`, tasks `cargoBuildGuestAgent`
and `packageGuestAgent`); the core copies it to `/usr/local/lib/svbox/svbox-guest-agent` in the
guest when the guest starts.

## One protocol, any transport

Nothing in the protocol depends on the guest being Linux or on how the bytes travel. A message
is a 16-byte header followed by one JSON document (`src/proto.rs`):

```text
 0      4      5      6        8          12         16
 +------+------+------+--------+----------+----------+----------------+
 | SVGA | ver  | kind | flags  | id (LE)  | len (LE) | JSON payload   |
 +------+------+------+--------+----------+----------+----------------+
```

`kind` is 1 for a request (host to guest), 2 for its response (same `id`) and 3 for an event the
guest sends by itself. The decoder discards bytes until it finds the `SVGA` magic, so a serial
line that also carries boot messages re-synchronises without help.

| Endpoint | Used for |
| --- | --- |
| `unix:<path>` | the proot guest: `/run/svbox/agent.sock`, a private directory |
| `tcp:<host>:<port>` | a virtual machine behind NAT (port 7700, forwarded to loopback) |
| `serial:<path>` | a virtual machine without network: a virtio-serial port |
| `vsock:<cid>:<port>` | AVF and other hypervisors with a vsock device (Linux and Android only) |
| `stdio` | tests, and the Stage 1 line protocol (below) |

Requests (`Request` in `src/proto.rs`):

| Request | Answer |
| --- | --- |
| `hello` | agent name and version, operating system, capabilities; `events: true` subscribes |
| `ping` | `pong` with the same nonce (round-trip time) |
| `telemetry` | OS, kernel, uptime, load, memory, process count, hosting (`proot`, `vm`, ...) |
| `resize` | switches the guest's screen mode and scale (xrandr / wlr-randr, or Win32) |
| `clipboard_get` / `clipboard_set` | text clipboard of the guest |
| `prepare_suspend` | flushes file systems; the host freezes the guest after the answer |
| `health` | `tcp:<port>` and `proc:<name>` probes |
| `exec` | runs a program; refused unless the agent was started with an exec token |
| `shutdown` | ends the agent |

Events: `heartbeat` (every `--heartbeat-ms`, with memory and load) and `clipboard_changed`.

`exec` is how `QemuTcgBackend` implements `ExecBackend` for a virtual machine. It is off unless
`--exec-token-file` names a file; the request must carry the same token (compared in constant
time). The token is generated on the device by the core and reaches the VM inside its seed
image, never over the network.

## Command line

```text
svbox-guest-agent serve --listen <endpoint> [--listen <endpoint>]... [--stdio-lines]
                        [--exec-token-file FILE] [--heartbeat-ms N]
svbox-guest-agent call <endpoint> '<json request>' [--timeout-ms N]
svbox-guest-agent telemetry
svbox-guest-agent tone <endpoint> [--hz 440] [--seconds 2] [--amplitude 0.2] [--rate 48000]
svbox-guest-agent play <endpoint> <file.wav>
svbox-guest-agent version
```

`serve --stdio-lines` additionally keeps the Stage 1 supervisor protocol on stdin/stdout
(`ready <pid>`, `ping X` answered by `pong X`, `sync` answered by `synced`, `quit`), so the Rust
agent is a drop-in replacement for the Stage 1 `agent.sh` and the Stage 1 power tests are
unchanged. `tone` and `play` are audio test tools: they send 16-bit PCM with a small header
(`SVPC`, `src/pcm.rs`) to the host's audio socket and print what the host played.

```sh
# inside the Ubuntu guest
svbox-guest-agent call unix:/run/svbox/agent.sock '{"op":"telemetry"}'
svbox-guest-agent tone unix:/run/svbox/audio.sock --hz 440 --seconds 2
```

From the host side every request is reachable through the core:
`tools/stage1/s1.py agent_call --json '{"request":{"op":"telemetry"}}'`, and
`tools/stage1/s1.py vm_agent_call ...` for the agent inside the virtual machine.

## Source layout

| File | Content |
| --- | --- |
| `src/proto.rs` | frame header, resynchronising decoder, requests, responses, events |
| `src/transport.rs` | `Endpoint` parsing, connect and listen for every transport |
| `src/agent.rs` | request handling, heartbeats, the blocking `Client` the host uses |
| `src/platform/linux.rs` | `/proc`, `uname`, xrandr / wlr-randr, wl-clipboard / xclip / xsel |
| `src/platform/windows.rs` | Win32: clipboard, `ChangeDisplaySettingsExW`, memory, `FlushFileBuffers` |
| `src/platform/generic.rs` | other hosts (macOS during development): telemetry only |
| `src/pcm.rs` | PCM stream header, tone generator, WAV reader |
| `src/main.rs` | the command line above; reopens a serial endpoint whenever the host side detaches |

## Build and test

```sh
cd guest-agent && cargo test                 # 21 tests, on the development machine
tools/stage3/build-guest-agent.sh linux      # static aarch64 musl ELF (linked with rust-lld)
tools/stage3/build-guest-agent.sh windows    # aarch64-pc-windows-gnullvm PE (llvm-mingw)
tools/stage3/build-guest-agent.sh all
```

The Linux build needs only `rustup target add aarch64-unknown-linux-musl`. The Windows build
downloads a pinned llvm-mingw toolchain (SHA-256 checked) into `tools/stage3/.cache/` on first
use. `./gradlew assembleDebug` runs the Linux build and `testDebugUnitTest` runs `cargo test`.

## State

- **Linux ARM64: in use on the device.** It runs in the Ubuntu guest (round trip 0.1 to 0.25 ms
  over the Unix socket) and in the Alpine virtual machine of the QEMU rehearsal, over TCP
  (about 38 ms through the emulated NIC) and over the virtio-serial port (about 7 ms).
- **Windows ARM64: builds, not run.** The executable is produced and checked to be a PE32+
  image for AArch64. No Windows guest exists yet (Stage 4 and later), so the Win32 code paths
  have not been executed.
- **vsock: written, not exercised.** No VMM on the device offers a vsock device to apps (see the
  AVF observer result in the Stage 3 report).
- Clipboard is text only. `resize` needs xrandr or wlr-randr in a Linux guest; with the built-in
  Wayland compositor the host changes the mode itself and does not need the agent for it.
