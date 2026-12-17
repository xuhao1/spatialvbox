//! Stage 3 parts of the engine: the embedded Wayland compositor with one output per window,
//! the clipboard and input-method bridges, and the audio bridge.
//!
//! Output 0 is the output of Stage 2 (the main desktop window, or the curved Stage screen). In
//! Wayland mode it shows the primary window, the oldest mapped one. Every other window is
//! presented by an output of its own, with its own render thread and EGL context, so a slow
//! window never delays another.

use super::*;
use crate::audio::{self, Sink, SinkInfo};
use crate::wayland::pixels::FrameBuf;
use crate::wayland::{Compositor, Events as WlEvents, HostBuffers};
use std::collections::{BTreeMap, HashMap};
use std::os::unix::io::{FromRawFd, OwnedFd};

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct WlConfig {
    pub socket: PathBuf,
    pub scale_120: u32,
    /// Socket and cookie of the Xwayland server, for typing text into X11 programs.
    pub xwayland: Option<(PathBuf, Vec<u8>)>,
    /// Game session: a window that appears takes the main screen.
    pub promote_new: bool,
}

/// `app_id` of Xwayland's root window (rootful Xwayland is one Wayland client).
const XWAYLAND_APP_ID: &str = "org.freedesktop.Xwayland";

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct AudioConfig {
    /// Socket this process listens on for PCM clients.
    pub socket: PathBuf,
    /// Socket of the guest PulseAudio's simple protocol, connected to while it exists.
    pub pulse_socket: Option<PathBuf>,
    /// Game tuning of the output stream and of the pump.
    pub low_latency: bool,
}

/// One extra output: a render thread presenting one window.
struct Output {
    tx: Sender<Msg>,
    attached: bool,
}

#[derive(Default)]
struct Routing {
    /// Image of every mapped window.
    frames: BTreeMap<u32, Arc<FrameBuf>>,
    /// Window shown on output 0.
    primary: Option<u32>,
    /// The compositor's own choice of primary window (a promoted game), when it made one.
    primary_choice: Option<u32>,
    outputs: HashMap<u32, Output>,
    next_set: u64,
}

#[derive(Default)]
struct Clipboard {
    /// Counts copies made by guest programs.
    guest_serial: u64,
    guest_text: String,
    host_sets: u64,
}

pub(super) struct Ext {
    compositor: Mutex<Option<Arc<Compositor>>>,
    applied: Mutex<Option<WlConfig>>,
    routing: Mutex<Routing>,
    clipboard: Mutex<Clipboard>,
    text_input: AtomicBool,
    text_commits: AtomicU64,
    audio: Mutex<audio::Stats>,
    audio_wanted: Mutex<Option<AudioConfig>>,
    audio_wake: Condvar,
    audio_started: AtomicBool,
    /// Set while no PulseAudio stream is wanted, which ends the one being played.
    pulse_stop: AtomicBool,
    /// The rootless gamepad bridge and the server thread's stop flag while it runs.
    pub gamepad: Arc<crate::gamepad::Hub>,
    gamepad_server: Mutex<Option<(PathBuf, Arc<AtomicBool>)>>,
}

impl Ext {
    pub fn new() -> Ext {
        Ext {
            compositor: Mutex::new(None),
            applied: Mutex::new(None),
            routing: Mutex::new(Routing::default()),
            clipboard: Mutex::new(Clipboard::default()),
            text_input: AtomicBool::new(false),
            text_commits: AtomicU64::new(0),
            audio: Mutex::new(audio::Stats { state: "Off", ..audio::Stats::default() }),
            audio_wanted: Mutex::new(None),
            audio_wake: Condvar::new(),
            audio_started: AtomicBool::new(false),
            pulse_stop: AtomicBool::new(true),
            gamepad: Arc::new(crate::gamepad::Hub::new()),
            gamepad_server: Mutex::new(None),
        }
    }

    pub fn compositor(&self) -> Option<Arc<Compositor>> {
        self.compositor.lock().unwrap().clone()
    }

    /// A guest program copied text (reported by the X11 client or the Wayland compositor).
    pub fn guest_copied(&self, text: String) {
        let mut clipboard = self.clipboard.lock().unwrap();
        clipboard.guest_serial += 1;
        clipboard.guest_text = text;
    }
}

/// A window's composed image as the render loop sees it.
struct WlFrame(Arc<FrameBuf>);

impl SharedFrame for WlFrame {
    fn pixels(&self) -> &[u8] {
        self.0.bytes()
    }
    fn stride_bytes(&self) -> usize {
        self.0.stride()
    }
    fn byte_order(&self) -> ByteOrder {
        ByteOrder::Bgra
    }
}

fn windowed(frame: &Arc<FrameBuf>) -> Msg {
    Msg::Cmd(Command::Windowed(Some((Arc::new(WlFrame(frame.clone())), Mode::new(frame.width, frame.height)))))
}

/// The compositor's view of the engine.
struct Bridge(Arc<Shared>);

impl Bridge {
    /// Where the frames of `window` go: output 0 for the primary window, its own output else.
    fn send(&self, routing: &Routing, window: u32, msg: Msg) {
        if routing.primary == Some(window) {
            self.0.send(msg);
        } else if let Some(output) = routing.outputs.get(&window) {
            let _ = output.tx.send(msg);
        }
    }

    /// Recomputes which window is primary and moves images between outputs accordingly.
    fn reroute(&self, routing: &mut Routing) {
        // The compositor's choice while that window has an image, the oldest window otherwise.
        let primary = routing.primary_choice.filter(|window| routing.frames.contains_key(window)).or_else(|| routing.frames.keys().next().copied());
        if primary == routing.primary {
            return;
        }
        routing.primary = primary;
        match primary.and_then(|window| routing.frames.get(&window)) {
            Some(frame) => {
                self.0.channel.view.set_desktop_size(frame.width, frame.height);
                self.0.send(windowed(frame));
            }
            None => self.0.send(Msg::Cmd(Command::Windowed(None))),
        }
        // A window that became primary no longer needs an output of its own.
        if let Some(output) = primary.and_then(|window| routing.outputs.get(&window)) {
            let _ = output.tx.send(Msg::Cmd(Command::Windowed(None)));
        }
        self.sync_presenting(routing);
    }

    fn sync_presenting(&self, routing: &Routing) {
        let Some(compositor) = self.0.ext.compositor() else { return };
        let main = self.0.presenting.load(Ordering::SeqCst);
        for window in routing.frames.keys() {
            let presenting = if routing.primary == Some(*window) { main } else { routing.outputs.get(window).map(|output| output.attached).unwrap_or(false) };
            compositor.set_presenting(*window, presenting);
        }
    }
}

impl WlEvents for Bridge {
    fn window_frame(&self, window: u32, frame: Arc<FrameBuf>) {
        let mut routing = self.0.ext.routing.lock().unwrap();
        routing.frames.insert(window, frame.clone());
        let was_primary = routing.primary;
        self.reroute(&mut routing);
        if routing.primary == Some(window) {
            if was_primary == Some(window) {
                // Same window, new size.
                self.0.channel.view.set_desktop_size(frame.width, frame.height);
                self.0.send(windowed(&frame));
            }
        } else if let Some(output) = routing.outputs.get(&window) {
            let _ = output.tx.send(windowed(&frame));
        }
        self.sync_presenting(&routing);
    }

    fn window_gone(&self, window: u32) {
        let mut routing = self.0.ext.routing.lock().unwrap();
        routing.frames.remove(&window);
        if let Some(output) = routing.outputs.get(&window) {
            let _ = output.tx.send(Msg::Cmd(Command::Windowed(None)));
        }
        self.reroute(&mut routing);
    }

    fn damage(&self, window: u32, rect: Rect) {
        let routing = self.0.ext.routing.lock().unwrap();
        self.send(&routing, window, Msg::Cmd(Command::Damage(rect)));
    }

    fn windows_changed(&self) {}

    fn cursor(&self, cursor: CursorImage) {
        self.0.cursor_changed(cursor);
    }

    fn selection(&self, text: String) {
        self.0.ext.guest_copied(text);
    }

    fn text_input(&self, active: bool) {
        self.0.ext.text_input.store(active, Ordering::SeqCst);
    }

    fn allocate(&self, width: u32, height: u32, count: u32) -> Result<Arc<HostBuffers>, String> {
        let count = tier::scanout_buffers_for_size(width, height, count.clamp(1, 3), tier::GPU_SOFT_BUDGET);
        if count == 0 {
            return Err("no GPU budget left for these buffers".into());
        }
        let set = Arc::new(BufferSet::alloc(width, height, count)?);
        // The set keeps its own descriptors; the compositor gets duplicates it can hand out.
        let mut fds = Vec::new();
        for fd in set.fds() {
            // SAFETY: duplicating a descriptor the buffer set owns; the duplicate is owned here.
            let dup = unsafe { libc::fcntl(fd, libc::F_DUPFD_CLOEXEC, 3) };
            if dup < 0 {
                return Err(format!("dup of a dma-buf failed: {}", std::io::Error::last_os_error()));
            }
            fds.push(unsafe { OwnedFd::from_raw_fd(dup) });
        }
        let mut routing = self.0.ext.routing.lock().unwrap();
        routing.next_set += 1;
        dlog!("wayland: allocated {} linear buffers {}x{}, stride {} bytes", count, width, height, set.stride_bytes());
        Ok(Arc::new(HostBuffers { id: routing.next_set, width, height, stride_bytes: set.stride_bytes(), size_bytes: set.size_bytes(), fds, handle: set }))
    }

    fn direct_buffers(&self, window: u32, set: Arc<HostBuffers>) {
        let Ok(buffers) = set.handle.clone().downcast::<BufferSet>() else { return };
        let routing = self.0.ext.routing.lock().unwrap();
        self.send(&routing, window, Msg::Cmd(Command::ScanoutBuffers(buffers, Mode::new(set.width, set.height))));
    }

    fn direct_flip(&self, window: u32, index: u32, damage: Rect) {
        let routing = self.0.ext.routing.lock().unwrap();
        self.send(&routing, window, Msg::Cmd(Command::Flip { buffer: index, damage }));
    }

    fn direct_gone(&self, window: u32) {
        let routing = self.0.ext.routing.lock().unwrap();
        self.send(&routing, window, Msg::Cmd(Command::ScanoutGone));
    }

    fn verify_direct(&self, window: u32, index: u32) -> Option<u32> {
        let (tx, rx) = mpsc::sync_channel(1);
        {
            let routing = self.0.ext.routing.lock().unwrap();
            self.send(&routing, window, Msg::VerifyBuffer(index, tx));
        }
        rx.recv_timeout(Duration::from_secs(3)).ok().flatten()
    }

    fn client_dmabuf_direct(&self) -> bool {
        dmabuf_import_available()
    }

    fn client_dmabuf_flip(&self, window: u32, buffer: Arc<DmabufBuffer>, fence: Option<OwnedFd>, damage: Rect) {
        let routing = self.0.ext.routing.lock().unwrap();
        self.send(&routing, window, Msg::Cmd(Command::Dmabuf { buffer, fence, damage }));
    }

    fn verify_client_dmabuf(&self, window: u32) -> Option<(u64, u32)> {
        let (tx, rx) = mpsc::sync_channel(1);
        {
            let routing = self.0.ext.routing.lock().unwrap();
            self.send(&routing, window, Msg::VerifyDmabuf(tx));
        }
        rx.recv_timeout(Duration::from_secs(3)).ok().flatten()
    }

    fn primary_changed(&self, window: Option<u32>) {
        let mut routing = self.0.ext.routing.lock().unwrap();
        routing.primary_choice = window;
        let previous = routing.primary;
        self.reroute(&mut routing);
        // The window that left the main screen is shown by an output of its own from now on;
        // if one is already attached it needs the window's image again.
        if let Some(previous) = previous.filter(|previous| routing.primary != Some(*previous)) {
            if let (Some(frame), Some(output)) = (routing.frames.get(&previous), routing.outputs.get(&previous)) {
                let _ = output.tx.send(windowed(frame));
            }
        }
        dlog!("wayland: main screen shows window {:?}", routing.primary);
    }

    fn pointer_lock(&self, output: Option<u32>) {
        // The UI process reads this from the shared channel and takes Android pointer capture.
        self.0.channel.view.set_pointer_lock(output);
        dlog!("wayland: pointer lock {}", output.map(|output| format!("wanted by the window of output {output}")).unwrap_or_else(|| "released".into()));
    }
}

/// Starts, restarts or stops the compositor so that it matches the wanted configuration.
pub(super) fn apply_wayland(shared: &Arc<Shared>) {
    let (wanted, mode) = {
        let desired = shared.desired.lock().unwrap();
        (desired.wayland.clone(), desired.mode.unwrap_or_else(|| Mode::from(tier::Tier::default())))
    };
    let mut applied = shared.ext.applied.lock().unwrap();
    if *applied == wanted {
        if let (Some(config), Some(compositor)) = (&wanted, shared.ext.compositor()) {
            // Same socket: mode and scale are applied live.
            compositor.set_mode(mode);
            compositor.set_scale(config.scale_120);
            compositor.set_promote_new(config.promote_new);
        }
        return;
    }
    let socket_changed = applied.as_ref().map(|config| &config.socket) != wanted.as_ref().map(|config| &config.socket);
    if !socket_changed {
        if let (Some(config), Some(compositor)) = (&wanted, shared.ext.compositor()) {
            compositor.set_mode(mode);
            compositor.set_scale(config.scale_120);
            compositor.set_promote_new(config.promote_new);
            *applied = wanted;
            return;
        }
    }
    // Take the handle out before stopping: stop() joins the compositor thread, which may be
    // inside one of the callbacks above.
    let old = shared.ext.compositor.lock().unwrap().take();
    if let Some(old) = old {
        old.stop();
        let mut routing = shared.ext.routing.lock().unwrap();
        routing.frames.clear();
        routing.primary = None;
        routing.primary_choice = None;
        for output in routing.outputs.values() {
            let _ = output.tx.send(Msg::Cmd(Command::Windowed(None)));
        }
        shared.send(Msg::Cmd(Command::ScanoutGone));
        shared.send(Msg::Cmd(Command::Windowed(None)));
        dlog!("wayland: compositor stopped");
    }
    if let Some(config) = &wanted {
        match Compositor::start(&config.socket, mode, config.scale_120, Arc::new(Bridge(shared.clone()))) {
            Ok(compositor) => {
                compositor.set_promote_new(config.promote_new);
                dlog!("wayland: compositor on {}", config.socket.display());
                *shared.ext.compositor.lock().unwrap() = Some(compositor);
            }
            Err(error) => {
                dlog!("wayland: cannot start the compositor: {error}");
                *applied = None;
                return;
            }
        }
    }
    *applied = wanted;
}

/// Applies the Stage 4 parts of the configuration: starts or stops the gamepad bridge
/// (`"gamepad": {"socket": path} | null`).
pub(super) fn apply_stage4(shared: &Arc<Shared>, config: &Value) {
    let wanted = config.get("gamepad").and_then(|gamepad| gamepad.get("socket")).and_then(Value::as_str).map(PathBuf::from);
    let mut server = shared.ext.gamepad_server.lock().unwrap();
    if server.as_ref().map(|(socket, _)| socket) == wanted.as_ref() {
        return;
    }
    if let Some((socket, stop)) = server.take() {
        stop.store(true, Ordering::SeqCst);
        dlog!("gamepad: bridge on {} stopped", socket.display());
    }
    if let Some(socket) = wanted {
        let stop = Arc::new(AtomicBool::new(false));
        let (hub, thread_stop, path) = (shared.ext.gamepad.clone(), stop.clone(), socket.clone());
        match std::thread::Builder::new().name("svbox-gamepad".into()).spawn(move || hub.serve(&path, &thread_stop)) {
            Ok(_) => {
                dlog!("gamepad: bridge listening on {}", socket.display());
                *server = Some((socket, stop));
            }
            Err(error) => dlog!("gamepad: cannot start the bridge thread: {error}"),
        }
    }
}

/// Gives gamepad events to the pad bridge. Returns whether the batch held anything else.
pub(super) fn route_gamepad(shared: &Shared, batch: &[InputEvent]) -> bool {
    use crate::channel::EventKind;
    let is_pad = |event: &InputEvent| matches!(EventKind::from_u16(event.kind), Some(EventKind::GamepadButton | EventKind::GamepadAxis | EventKind::GamepadDevice));
    if !batch.iter().any(is_pad) {
        return true;
    }
    for pad in shared.ext.gamepad.apply(batch) {
        let state = shared.ext.gamepad.pad(pad);
        dlog!("gamepad: pad {pad} {}", if state.connected { format!("connected (Android {:04x}:{:04x})", state.android_vendor_product >> 16, state.android_vendor_product & 0xffff) } else { "disconnected".into() });
    }
    batch.iter().any(|event| !is_pad(event))
}

/// Output 0 was attached or detached.
pub(super) fn main_output_changed(shared: &Arc<Shared>) {
    let routing = shared.ext.routing.lock().unwrap();
    Bridge(shared.clone()).sync_presenting(&routing);
}

/// Routes a batch of input events. Returns false when no Wayland compositor is running (the
/// caller then gives them to the X11 desktop).
pub(super) fn route_input(shared: &Shared, batch: &[InputEvent]) -> bool {
    let Some(compositor) = shared.ext.compositor() else { return false };
    // `flags` carries the window the events were captured in (0 = the main desktop window).
    let mut start = 0;
    while start < batch.len() {
        let window = batch[start].flags as u32;
        let end = batch[start..].iter().position(|event| event.flags as u32 != window).map(|offset| start + offset).unwrap_or(batch.len());
        compositor.input(window, batch[start..end].to_vec());
        start = end;
    }
    true
}

impl Engine {
    /// Hot-plugs the output of one window (not the primary one, which is output 0).
    pub fn attach_output(&self, window: u32, surface: WindowRef, width: u32, height: u32) -> Result<(), String> {
        if window == 0 {
            return self.attach(surface, width, height);
        }
        if width == 0 || height == 0 {
            return Err("surface has no size".into());
        }
        if !tier::check_budget_for_size(width, height, tier::GPU_SOFT_BUDGET) {
            return Err(format!("{width}x{height} output exceeds the {} MB GPU budget", tier::GPU_SOFT_BUDGET >> 20));
        }
        let shared = &self.shared;
        let tx = {
            let mut routing = shared.ext.routing.lock().unwrap();
            if !routing.frames.contains_key(&window) {
                return Err(format!("window {window} is not mapped"));
            }
            if !routing.outputs.contains_key(&window) {
                let (tx, rx) = mpsc::channel();
                let thread_shared = shared.clone();
                std::thread::Builder::new().name(format!("svbox-out-{window}")).spawn(move || render_thread(thread_shared, rx)).map_err(|e| format!("cannot start an output thread: {e}"))?;
                routing.outputs.insert(window, Output { tx, attached: false });
            }
            let frame = routing.frames.get(&window).cloned();
            let output = routing.outputs.get_mut(&window).unwrap();
            if let Some(frame) = frame {
                let _ = output.tx.send(windowed(&frame));
            }
            let _ = output.tx.send(Msg::Cmd(Command::Attach { window: surface, width, height }));
            output.attached = true;
            output.tx.clone()
        };
        sync_output(&tx);
        if let Some(compositor) = shared.ext.compositor() {
            compositor.set_presenting(window, true);
        }
        dlog!("output {window} attached ({width}x{height})");
        Ok(())
    }

    /// Hot-unplugs the output of one window and ends its render thread.
    pub fn detach_output(&self, window: u32) {
        if window == 0 {
            return self.detach();
        }
        let output = self.shared.ext.routing.lock().unwrap().outputs.remove(&window);
        if let Some(output) = output {
            let _ = output.tx.send(Msg::Cmd(Command::Detach));
            sync_output(&output.tx);
            // Dropping the sender ends the thread, which drops its renderer.
        }
        if let Some(compositor) = self.shared.ext.compositor() {
            compositor.set_presenting(window, false);
        }
        dlog!("output {window} detached");
    }

    /// Display operations other than attach / detach: window management, clipboard, text.
    pub fn request(&self, op: &str, args: &Value) -> Result<Value, String> {
        let shared = &self.shared;
        let number = |name: &str| args.get(name).and_then(Value::as_u64).map(|value| value as u32);
        let text = |name: &str| args.get(name).and_then(Value::as_str).map(str::to_string);
        let wayland = || shared.ext.compositor().ok_or_else(|| "the Wayland compositor is not running".to_string());
        match op {
            "windows" => Ok(json!(shared.ext.compositor().map(|compositor| compositor.windows()).unwrap_or_default())),
            "window_activate" => {
                wayland()?.activate(number("window").unwrap_or(0));
                Ok(json!({}))
            }
            "window_resize" => {
                wayland()?.resize(number("window").ok_or("missing 'window'")?, number("width").ok_or("missing 'width'")?, number("height").ok_or("missing 'height'")?);
                Ok(json!({}))
            }
            "window_close" => {
                wayland()?.close(number("window").ok_or("missing 'window'")?);
                Ok(json!({}))
            }
            "scale" => {
                wayland()?.set_scale(number("scale_120").ok_or("missing 'scale_120'")?);
                Ok(json!({}))
            }
            // Pixel-check the window's next zero-copy frame (result: counters.client_last_check).
            "window_check" => {
                wayland()?.request_check(number("window").unwrap_or(0));
                Ok(json!({}))
            }
            // The directly presented buffer of a window as the vendor GPU samples it, as a PNG:
            // the in-app framebuffer of a full-screen GPU client. `window` 0 = the main output.
            "window_capture" => {
                let path = PathBuf::from(text("path").ok_or("missing 'path'")?);
                let window = number("window").unwrap_or(0);
                let (reply, answer) = mpsc::sync_channel(1);
                if window == 0 {
                    shared.send(Msg::CaptureDirect(path, reply));
                } else {
                    let routing = shared.ext.routing.lock().unwrap();
                    let output = routing.outputs.get(&window).ok_or_else(|| format!("window {window} has no output"))?;
                    let _ = output.tx.send(Msg::CaptureDirect(path, reply));
                }
                let result = answer.recv_timeout(Duration::from_secs(20)).map_err(|_| "the render thread did not answer".to_string())?;
                match result.get("error").and_then(Value::as_str) {
                    Some(error) => Err(error.to_string()),
                    None => Ok(result),
                }
            }
            // Text copied on the Android side becomes the desktop's selection.
            "clipboard_set" => {
                let content = text("text").ok_or("missing 'text'")?;
                let via = if let Some(compositor) = shared.ext.compositor() {
                    compositor.set_selection(content);
                    "wayland"
                } else if let Some(x11) = shared.compositor() {
                    x11.set_selection(content)?;
                    "x11"
                } else {
                    return Err("no display server is running".into());
                };
                shared.ext.clipboard.lock().unwrap().host_sets += 1;
                Ok(json!({"via": via}))
            }
            // What a guest program copied last.
            "clipboard_get" => {
                let clipboard = shared.ext.clipboard.lock().unwrap();
                Ok(json!({"serial": clipboard.guest_serial, "text": clipboard.guest_text}))
            }
            // Text committed by the Android input method.
            "text_commit" => {
                let content = text("text").ok_or("missing 'text'")?;
                let via = if let Some(compositor) = shared.ext.compositor() {
                    if compositor.commit_text(&content) {
                        "text-input-v3"
                    } else {
                        // X11 programs have no text-input protocol: when Xwayland has the
                        // keyboard, type the text into it as Unicode keysyms.
                        let xwayland_active = compositor.windows().iter().any(|window| window.active && window.app_id == XWAYLAND_APP_ID);
                        let xwayland = shared.ext.applied.lock().unwrap().as_ref().and_then(|config| config.xwayland.clone());
                        match (xwayland_active, xwayland) {
                            (true, Some((socket, cookie))) => {
                                crate::x11::type_text_once(&socket, &cookie, &content)?;
                                "xwayland-keysym-injection"
                            }
                            _ => return Err("the focused Wayland client has no enabled text input (zwp_text_input_v3)".into()),
                        }
                    }
                } else if let Some(x11) = shared.compositor() {
                    x11.type_text(&content)?;
                    "x11-keysym-injection"
                } else {
                    return Err("no display server is running".into());
                };
                shared.ext.text_commits.fetch_add(1, Ordering::Relaxed);
                Ok(json!({"via": via, "chars": content.chars().count()}))
            }
            "text_preedit" => {
                let content = text("text").unwrap_or_default();
                // Only Wayland clients can show composing text; elsewhere it is simply not shown.
                let shown = shared.ext.compositor().map(|compositor| compositor.preedit(&content)).unwrap_or(false);
                Ok(json!({"shown": shown}))
            }
            other => Err(format!("unknown display request '{other}'")),
        }
    }
}

fn sync_output(tx: &Sender<Msg>) {
    let (reply, done) = mpsc::sync_channel(1);
    if tx.send(Msg::Sync(reply)).is_ok() {
        let _ = done.recv_timeout(Duration::from_secs(5));
    }
}

/// The Stage 3 part of the engine's statistics.
pub(super) fn stats(shared: &Shared) -> Value {
    let outputs: Vec<(u32, Sender<Msg>, bool)> = shared.ext.routing.lock().unwrap().outputs.iter().map(|(window, output)| (*window, output.tx.clone(), output.attached)).collect();
    let mut output_stats = serde_json::Map::new();
    for (window, tx, attached) in outputs {
        let (reply, answer) = mpsc::sync_channel(1);
        let stats = if tx.send(Msg::Stats(reply)).is_ok() { answer.recv_timeout(Duration::from_secs(1)).ok() } else { None };
        output_stats.insert(window.to_string(), json!({"attached": attached, "display": stats}));
    }
    let clipboard = shared.ext.clipboard.lock().unwrap();
    let primary = shared.ext.routing.lock().unwrap().primary;
    json!({
        "wayland": shared.ext.compositor().map(|compositor| {
            let mut status = compositor.status();
            status["primary"] = json!(primary);
            status
        }),
        "outputs": output_stats,
        "clipboard": {"guest_serial": clipboard.guest_serial, "guest_bytes": clipboard.guest_text.len(), "host_sets": clipboard.host_sets},
        "text": {"input_active": shared.ext.text_input.load(Ordering::SeqCst), "commits": shared.ext.text_commits.load(Ordering::Relaxed)},
        "audio": &*shared.ext.audio.lock().unwrap(),
        "gamepad": shared.ext.gamepad.stats(),
        "pointer_lock": shared.channel.view.pointer_lock().1,
    })
}

// ---- audio ---------------------------------------------------------------------------------------

mod aaudio {
    use std::ffi::{c_char, c_int};

    #[repr(C)]
    pub struct Sva {
        _private: [u8; 0],
    }

    extern "C" {
        pub fn sva_open_tuned(rate: c_int, channels: c_int, game: c_int, error: *mut c_char, error_len: c_int) -> *mut Sva;
        pub fn sva_set_buffer_frames(a: *mut Sva, frames: c_int) -> c_int;
        pub fn sva_capacity_frames(a: *mut Sva) -> c_int;
        pub fn sva_rate(a: *mut Sva) -> c_int;
        pub fn sva_low_latency(a: *mut Sva) -> c_int;
        pub fn sva_latency_micros(a: *mut Sva) -> c_int;
        pub fn sva_write(a: *mut Sva, samples: *const i16, frames: c_int) -> c_int;
        pub fn sva_xruns(a: *mut Sva) -> c_int;
        pub fn sva_burst_frames(a: *mut Sva) -> c_int;
        pub fn sva_buffer_frames(a: *mut Sva) -> c_int;
        pub fn sva_close(a: *mut Sva);
    }
}

/// An AAudio low-latency output stream.
struct AAudioSink {
    raw: *mut aaudio::Sva,
    channels: usize,
}

impl Sink for AAudioSink {
    fn open(rate: u32, channels: u8) -> Result<Self, String> {
        Self::open_tuned(rate, channels, audio::Tuning::default())
    }

    fn open_tuned(rate: u32, channels: u8, tuning: audio::Tuning) -> Result<Self, String> {
        let mut error = [0 as c_char; 256];
        // SAFETY: the error buffer is writable for its stated length.
        let raw = unsafe { aaudio::sva_open_tuned(rate as c_int, channels as c_int, tuning.low_latency as c_int, error.as_mut_ptr(), error.len() as c_int) };
        if raw.is_null() {
            return Err(c_error(&error));
        }
        Ok(AAudioSink { raw, channels: channels as usize })
    }

    fn set_buffer_frames(&mut self, frames: u32) -> u32 {
        // SAFETY: the stream is open for the life of `self`.
        unsafe { aaudio::sva_set_buffer_frames(self.raw, frames as c_int).max(0) as u32 }
    }

    fn write(&mut self, samples: &[i16]) -> Result<usize, String> {
        let frames = samples.len() / self.channels;
        // SAFETY: `samples` holds `frames * channels` values, as the stream was opened.
        let written = unsafe { aaudio::sva_write(self.raw, samples.as_ptr(), frames as c_int) };
        if written < 0 {
            return Err(format!("AAudioStream_write failed ({written})"));
        }
        Ok(written as usize)
    }

    fn info(&self) -> SinkInfo {
        // SAFETY: the stream is open for the life of `self`.
        unsafe {
            SinkInfo {
                xruns: aaudio::sva_xruns(self.raw).max(0) as u32,
                burst_frames: aaudio::sva_burst_frames(self.raw).max(0) as u32,
                buffer_frames: aaudio::sva_buffer_frames(self.raw).max(0) as u32,
                capacity_frames: aaudio::sva_capacity_frames(self.raw).max(0) as u32,
                rate: aaudio::sva_rate(self.raw).max(0) as u32,
                low_latency: aaudio::sva_low_latency(self.raw) == 1,
                latency_us: aaudio::sva_latency_micros(self.raw).max(0) as u32,
            }
        }
    }
}

impl Drop for AAudioSink {
    fn drop(&mut self) {
        // SAFETY: closing the stream opened in `open`.
        unsafe { aaudio::sva_close(self.raw) };
    }
}

/// Applies the wanted audio configuration; starts the audio threads on first use.
pub(super) fn apply_audio(shared: &Arc<Shared>) {
    let wanted = shared.desired.lock().unwrap().audio.clone();
    *shared.ext.audio_wanted.lock().unwrap() = wanted.clone();
    shared.ext.pulse_stop.store(wanted.as_ref().and_then(|config| config.pulse_socket.as_ref()).is_none(), Ordering::SeqCst);
    shared.ext.audio_wake.notify_all();
    if wanted.is_some() && !shared.ext.audio_started.swap(true, Ordering::SeqCst) {
        let listener = shared.clone();
        let _ = std::thread::Builder::new().name("svbox-audio".into()).spawn(move || audio_thread(listener));
        let pulse = shared.clone();
        let _ = std::thread::Builder::new().name("svbox-audio-pa".into()).spawn(move || pulse_thread(pulse));
    }
}

fn audio_thread(shared: Arc<Shared>) {
    // SAFETY: getuid cannot fail.
    let own_uid = unsafe { libc::getuid() };
    loop {
        let config = {
            let mut wanted = shared.ext.audio_wanted.lock().unwrap();
            loop {
                if let Some(config) = wanted.clone() {
                    break config;
                }
                shared.ext.audio.lock().unwrap().state = "Off";
                wanted = shared.ext.audio_wake.wait(wanted).unwrap();
            }
        };
        let _ = std::fs::remove_file(&config.socket);
        let listener = match UnixListener::bind(&config.socket) {
            Ok(listener) => listener,
            Err(error) => {
                shared.ext.audio.lock().unwrap().last_error = format!("bind {}: {error}", config.socket.display());
                std::thread::sleep(Duration::from_secs(2));
                continue;
            }
        };
        {
            use std::os::unix::fs::PermissionsExt;
            let _ = std::fs::set_permissions(&config.socket, std::fs::Permissions::from_mode(0o600));
        }
        shared.ext.audio.lock().unwrap().state = "Listening";
        dlog!("audio: listening on {}", config.socket.display());
        let _ = listener.set_nonblocking(true);
        loop {
            if shared.ext.audio_wanted.lock().unwrap().as_ref() != Some(&config) {
                break;
            }
            match listener.accept() {
                Ok((stream, _)) => {
                    let _ = stream.set_nonblocking(false);
                    let _ = stream.set_read_timeout(Some(Duration::from_secs(5)));
                    let mut cred: libc::ucred = unsafe { std::mem::zeroed() };
                    let mut len = std::mem::size_of::<libc::ucred>() as libc::socklen_t;
                    // SAFETY: getsockopt fills a ucred of the size passed.
                    let known = unsafe { libc::getsockopt(stream.as_raw_fd(), libc::SOL_SOCKET, libc::SO_PEERCRED, &mut cred as *mut _ as *mut c_void, &mut len) } == 0;
                    if !known || cred.uid != own_uid {
                        continue;
                    }
                    shared.ext.audio.lock().unwrap().clients += 1;
                    // One stream at a time on this thread: a second client waits its turn.
                    let tuning = audio::Tuning { low_latency: config.low_latency };
                    let report = audio::serve_client_tuned::<AAudioSink>(&stream, &shared.ext.audio, tuning);
                    dlog!("audio: client played {} frames at {} Hz x{} in {} ms, {} xruns{}", report.frames, report.rate, report.channels, report.ms, report.xruns, if report.ok { String::new() } else { format!(" ({})", report.error) });
                }
                Err(error) if error.kind() == std::io::ErrorKind::WouldBlock => {
                    let mut poll = libc::pollfd { fd: listener.as_raw_fd(), events: libc::POLLIN, revents: 0 };
                    // SAFETY: one valid pollfd.
                    unsafe { libc::poll(&mut poll, 1, 2_000) };
                }
                Err(_) => std::thread::sleep(Duration::from_millis(500)),
            }
        }
        let _ = std::fs::remove_file(&config.socket);
    }
}

fn pulse_thread(shared: Arc<Shared>) {
    loop {
        let (socket, low_latency) = {
            let wanted = shared.ext.audio_wanted.lock().unwrap();
            (wanted.as_ref().and_then(|config| config.pulse_socket.clone()), wanted.as_ref().map(|config| config.low_latency).unwrap_or(false))
        };
        let connected = socket.as_ref().filter(|path| path.exists()).and_then(|path| UnixStream::connect(path).ok());
        match connected {
            Some(stream) => {
                // Wake up regularly to notice that audio was turned off.
                let _ = stream.set_read_timeout(Some(Duration::from_secs(2)));
                shared.ext.audio.lock().unwrap().pulse_connected = true;
                dlog!("audio: connected to the guest PulseAudio");
                let fd = stream.as_raw_fd();
                // Bytes PulseAudio has sent that this thread has not read yet.
                let pending = move || {
                    let mut bytes: c_int = 0;
                    // SAFETY: FIONREAD writes one int for a socket this thread keeps open.
                    if unsafe { libc::ioctl(fd, libc::FIONREAD as _, &mut bytes) } == 0 {
                        bytes.max(0) as usize
                    } else {
                        0
                    }
                };
                audio::pump_pulse_tuned::<AAudioSink>(&stream, pending, audio::Tuning { low_latency }, &shared.ext.audio, &shared.ext.pulse_stop);
                shared.ext.audio.lock().unwrap().pulse_connected = false;
                dlog!("audio: guest PulseAudio stream ended");
                std::thread::sleep(Duration::from_secs(1));
            }
            None => std::thread::sleep(Duration::from_secs(2)),
        }
    }
}
