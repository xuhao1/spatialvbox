# display-core

The display core of SpatialVBox: it takes what a guest draws and presents it into one
`android.view.Surface` with a single blit on the vendor GPU. See
[architecture](../docs/site/reference/architecture.md#dataflow); real-device results are in
[docs/validation/stage2-report.md](../docs/validation/stage2-report.md).

## Two kinds of guest display, one output

```
WindowedCompositor  (a display server embedded for the guest: X11 now, Wayland in Stage 3)
     │  shared memory, damaged rectangles are uploaded
     ▼
  Output ── one textured draw per presented frame (vendor EGL) ──▶ android.view.Surface
     ▲
     │  dma-buf with an explicit linear layout, sampled in place (no copy)
ScanoutSink         (a guest that composes its own whole screen: VM scanout, Windows on ARM)
```

| Seam | Stage 2 implementation | Transport | Copies per changed pixel |
| :--- | :--- | :--- | :--- |
| `WindowedCompositor` | `X11Compositor`: a pure-Rust X11 client of the guest's Xvfb (DAMAGE, RANDR, XTEST, XFIXES) | the X server's framebuffer is a memfd both sides map | 1 (upload of the damaged rectangle into the staging texture); 0 for a static screen |
| `ScanoutSink` | Unix-socket protocol (`scanout.rs`), host-allocated linear `AHardwareBuffer`s, `sync_file` fences, EDID | dma-buf fds + explicit layout (`DRM_FORMAT_ABGR8888`, `DRM_FORMAT_MOD_LINEAR`, row pitch) | 0 |

Both report change as damage rectangles and are driven by the same scheduler, so these hold for
either source:

- **No damage, no frame.** A static desktop is neither uploaded nor submitted.
- **At most one frame per 11.1 ms** (the headset composites at 90 Hz); damage in between is merged.
- **A detached output holds no GPU object.** "Close Desktop (Keep Headless)" destroys the EGL
  surface and context; reattaching starts with one full frame.
- **Resolution tiers** (1080p default, 2K, 4K) switch live with RandR inside the X server's fixed
  4K allocation; a 200 MB soft budget guards everything the desktop holds on the GPU.

## Language split

Same rule as `runtime-core`: everything that decides is Rust and unit-tested on the host; C++
exists only for NDK C APIs with no Rust equivalent; Kotlin only declares the native methods.

| Layer | Where | What it owns |
| :--- | :--- | :--- |
| **Rust core** | `rust/` (crate `spatialvbox-display`, `libsvbox_display.so`) | tiers and GPU budget, damage regions, frame scheduler, render loop, X11 client, scanout protocol and sink, lock-free input / cursor channel, key translation, EDID, framebuffer layout, PNG / CRC, engine threads, JNI entry points |
| **NDK C++** | `cpp/` (compiled into the crate by `build.rs`, no C++ runtime) | `presenter.cpp`: EGL context, window surface, staging texture, blit, readback. `buffers.cpp`: linear `AHardwareBuffer` allocation, layout check, dma-buf export |
| **Kotlin** | `src/main/java/.../DisplayNative.kt` | `external` declarations |

### Rust modules

| Module | Role | Tested on the host |
| :--- | :--- | :--- |
| `compositor.rs` | `WindowedCompositor`, `ScanoutSink`, `SourceEvents`, `Mode`, `Transport` | yes |
| `tier.rs` | resolution tiers, GPU accounting, 200 MB budget | yes |
| `damage.rs` | rectangles, bounded regions, clipping | yes |
| `scheduler.rs` | when a frame is drawn; attach / detach / mode / scanout takeover | every rule above |
| `render.rs` | render loop over a `Presenter` trait (NDK presenter on the device, a recording fake in tests) | static = no blit, detach = no context, one upload per rectangle, output loss |
| `channel.rs` | shared-memory SPSC input ring with eventfd wake-up; seqlock cursor plane | ordering, overflow, wrap-around, lost-wake-up and torn-read races |
| `keymap.rs` | Android key events to X11 keycodes (evdev scan codes first), buttons, scroll | yes |
| `scanout.rs` | wire messages, `SCM_RIGHTS` transport, fence wait, pixel check verdict | yes |
| `edid.rs` | EDID 1.4 block for the virtual monitor | checksum, preferred mode |
| `xwd.rs` | layout of the Xvfb framebuffer file | header measured on the device |
| `png.rs` | CRC-32, lossless PNG writer for evidence captures | reference vectors, structure |
| `x11.rs` | `X11Compositor` | on the device |
| `engine.rs`, `jni.rs` | threads (render, x11, input, scanout), presenter and buffer bindings, JNI | on the device |

### Threads in `:core`

`svbox-render` owns the EGL context and sleeps until a command arrives or a paced frame is due.
`svbox-x11` blocks in `poll()` on the X connection. `svbox-input` blocks on the channel's eventfd
and forwards events with XTEST. `svbox-scanout` accepts one whole-screen guest at a time. None of
them spins: measured 0.0 % CPU each on a static or detached desktop.

## Stage 3: Wayland compositor, more outputs, bridges

- `src/wayland/` is a Wayland compositor (wayland-server, pure Rust) that can replace the X11
  source: `wl_shm`, `zwp_linux_dmabuf_v1`, explicit synchronisation, `xdg_shell`, fractional
  scaling, `zwp_text_input_v3`, data devices. Every top-level window has its own image and its
  own output (window id = output id; output 0 is the primary window), each with a render thread.
- Zero copy needs host-allocated buffers: the vendor EGL imports `AHardwareBuffer` but not
  dma-buf, so `svbox_allocator_v1` (`protocols/`) hands clients linear host buffers which come
  back through the standard linux-dmabuf protocol and are recognised by inode. Other dma-bufs
  are mapped and composed (one copy).
- `src/engine_ext.rs` holds the extra outputs and the operations behind `display_request`:
  window activate / resize / close, scale, clipboard set / get, text commit / preedit.
- Clipboard: the X11 client or the compositor owns the selection on Android's behalf and
  reports guest selections by serial. Text: `text-input-v3` when the focused client has it,
  otherwise Unicode keysyms through XTEST on spare key codes (also into Xwayland).
- `src/audio.rs` + `cpp/audio.cpp`: a PCM socket and a PulseAudio simple-protocol reader
  feeding one AAudio stream.

Host tests: 95 (`cargo test`), 20 of them drive the compositor with a real `wayland-client`.
Real-device results: [docs/validation/stage3-report.md](../docs/validation/stage3-report.md).

## Input and pointer

The UI process maps a shared memfd and writes fixed-size input events into a single-producer
single-consumer ring: no lock, no allocation, no Binder call per event. `:core` is woken through
an eventfd only when it has announced that it is asleep. The X server's own pointer sprite is
hidden; the pointer image travels back through a sequence-locked plane in the same mapping and
the UI process draws it itself (a small entity in front of the screen plane, or a Compose image
over a `SurfaceView`), so pointer motion needs no desktop redraw.

## Pixel integrity

Two automated checks, both available from tooling (`display_capture`, `svbox-scanout`):

- **Shared-memory path**: CRC-32 of the X framebuffer against the CRC-32 of what the blit shader
  produces, read back from the vendor GPU. Also written as two lossless PNGs.
- **Zero-copy path**: `tools/stage2/guest/svbox-scanout.c` renders a known pattern with the guest
  Vulkan driver into the shared buffers and compares four values per verified frame: expected
  pattern, guest Vulkan readback, host CPU mapping, host GPU readback.

## Build and test

```bash
(cd display-core/rust && cargo test)                   # 69 unit tests on the host
./gradlew assembleDebug testDebugUnitTest              # cross-compiles Rust + C++, runs cargo test
```

Gradle's `:display-core:cargoBuildArm64` sets the NDK clang as linker and as the `cc` crate's
C/C++ compiler, and packages `libsvbox_display.so` (about 740 KB, links only `libEGL`,
`libGLESv3`, `libandroid`, `libnativewindow`, `liblog`, `libc`).

## Constraints this module honours

- The blit always runs on the vendor Adreno driver; the guest's choice of GPU rung never touches
  the host side. The EGL context asks for high priority (`EGL_IMG_context_priority`).
- Output buffers are `RGBA_8888`, tagged `ADATASPACE_SRGB` (sRGB, full range) before the first
  buffer is dequeued, and written without colour conversion.
- Buffers shared with a guest GPU driver are allocated by the host with CPU usage bits (linear),
  their row pitch is read back, and the layout is handed to the guest explicitly. Nothing about
  the layout is left to a driver's defaults.
- Android lets an app map and pass its memfds but not re-open them through `/proc`; file
  descriptors therefore always travel over `SCM_RIGHTS` on sockets in a `0700` directory.
- A `SpatialView`'s origin is the centre of its volume: the screen plane is placed on the back
  face (the window's 2D panel) from the view's own coordinate conversion, not at `z = 0`.
