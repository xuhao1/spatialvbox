//! The embedded Wayland compositor: the second [`crate::compositor::WindowedCompositor`] of the
//! display core, next to the X11 one.
//!
//! ```text
//!  guest clients (proot)                 :core process (this module)                 outputs
//!  ---------------------                 ---------------------------                 -------
//!  wl_shm / dma-buf mapped  --commit-->  compose window image (FrameBuf) --damage-->  upload + blit
//!  host-allocated dma-buf   --commit-->  recognised by inode             --flip--->   sampled in place
//!  Xwayland (rootful)        = one more client; its window is the X11 desktop
//! ```
//!
//! Differences from the X11 path that matter to the rest of the system:
//!
//! * **Every top-level window has its own image and its own output.** The oldest mapped window
//!   is the primary one (shown by the main desktop window and the curved Stage screen); every
//!   other window gets a PICO window of its own.
//! * **Buffers arrive as file descriptors** over the Wayland socket (`SCM_RIGHTS`), which is the
//!   only way Android lets two processes share memory (Stage 2 finding).
//! * **Zero copy needs host-allocated buffers.** The vendor EGL samples `AHardwareBuffer`s only;
//!   it has no dma-buf import. `svbox_allocator_v1` hands clients buffers the host allocated, and
//!   they come back through the standard `zwp_linux_dmabuf_v1`. Buffers a client allocated itself
//!   are read through a mapping (one copy into the window image, then the usual damage upload).
//!
//! The compositor runs on one thread. Other threads talk to it through [`Compositor`].

pub mod pixels;
mod protocol;
mod state;

use crate::channel::{CursorImage, InputEvent};
use crate::compositor::Mode;
use crate::damage::Rect;
use pixels::FrameBuf;
use serde::Serialize;
use serde_json::{json, Value};
use std::os::unix::io::{AsFd, AsRawFd, BorrowedFd, OwnedFd};
use std::path::{Path, PathBuf};
use std::sync::mpsc::{self, Receiver, Sender};
use std::sync::{Arc, Mutex};
use std::time::Duration;
use wayland_server::backend::{ClientData, ClientId, DisconnectReason};
use wayland_server::{Display, ListeningSocket};

pub use state::{Positioner, FAST_TICK_US, SLOW_TICK_US};

/// The custom allocator protocol (`protocols/svbox-allocator-v1.xml`).
#[allow(clippy::all, dead_code, non_camel_case_types, non_upper_case_globals, non_snake_case, unused_imports, missing_docs)]
pub mod svbox_allocator {
    use wayland_server;
    use wayland_server::protocol::*;

    pub mod __interfaces {
        use wayland_server::protocol::__interfaces::*;
        wayland_scanner::generate_interfaces!("protocols/svbox-allocator-v1.xml");
    }
    use self::__interfaces::*;

    wayland_scanner::generate_server_code!("protocols/svbox-allocator-v1.xml");
}

/// US layout of the standard `evdev` rules, compiled with `xkbcli compile-keymap` (xkeyboard-
/// config of Ubuntu 24.04). Clients need the whole keymap as text; key codes are Linux input
/// codes + 8, the same ones the input channel carries.
pub const KEYMAP_US: &[u8] = include_bytes!("../../assets/keymap-us.xkb");

/// A set of buffers the host allocated (linear `AHardwareBuffer`s) and their dma-bufs.
pub struct HostBuffers {
    pub id: u64,
    pub width: u32,
    pub height: u32,
    pub stride_bytes: u32,
    pub size_bytes: u64,
    /// One dma-buf per buffer, owned by this value.
    pub fds: Vec<OwnedFd>,
    /// Whatever keeps the GPU side alive (the engine's `BufferSet`).
    pub handle: Arc<dyn std::any::Any + Send + Sync>,
}

/// What the compositor tells the rest of the display core. Called on the compositor thread.
pub trait Events: Send + Sync {
    /// A window has a new image (it was mapped or changed size).
    fn window_frame(&self, window: u32, frame: Arc<FrameBuf>);
    /// A window was unmapped or closed.
    fn window_gone(&self, window: u32);
    /// Part of a window's image changed.
    fn damage(&self, window: u32, rect: Rect);
    /// The list of windows, or something shown about one of them, changed.
    fn windows_changed(&self);
    fn cursor(&self, cursor: CursorImage);
    /// A client copied text.
    fn selection(&self, text: String);
    /// The focused client wants (or no longer wants) text from an input method.
    fn text_input(&self, active: bool);
    /// Allocates buffers a client's GPU can render into and the host GPU can sample.
    fn allocate(&self, width: u32, height: u32, count: u32) -> Result<Arc<HostBuffers>, String>;
    /// A window presents host buffers directly from now on.
    fn direct_buffers(&self, window: u32, set: Arc<HostBuffers>);
    fn direct_flip(&self, window: u32, index: u32, damage: Rect);
    /// The window is back to its composed image.
    fn direct_gone(&self, window: u32);
    /// CRC-32 of a directly presented buffer as the host GPU samples it.
    fn verify_direct(&self, window: u32, index: u32) -> Option<u32>;
    /// Whether outputs can show a buffer the CLIENT allocated without copying it (the Vulkan
    /// presenter can, the EGL presenter cannot).
    fn client_dmabuf_direct(&self) -> bool {
        false
    }
    /// A window presents a client-allocated buffer directly. `fence` signals when the client's
    /// rendering of it is complete; the presenter waits for it on the GPU.
    fn client_dmabuf_flip(&self, _window: u32, _buffer: Arc<crate::dmabuf::DmabufBuffer>, _fence: Option<OwnedFd>, _damage: Rect) {}
    /// Key and CRC-32 of the client buffer the window's output shows, as the host GPU samples it.
    fn verify_client_dmabuf(&self, _window: u32) -> Option<(u64, u32)> {
        None
    }
    /// A client locked the pointer in the window shown by output `output` (`None`: no lock).
    fn pointer_lock(&self, _output: Option<u32>) {}
    /// The window shown by the main output changed (`None`: no window is mapped).
    fn primary_changed(&self, _window: Option<u32>) {}
}

#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct ToplevelInfo {
    pub id: u32,
    pub title: String,
    pub app_id: String,
    /// Size of the window's image in pixels.
    pub width: u32,
    pub height: u32,
    pub scale_120: u32,
    pub mapped: bool,
    pub primary: bool,
    pub presenting: bool,
    /// Presented without a copy right now.
    pub direct: bool,
    /// `shm`, `dmabuf-mapped`, `host-dmabuf`, `client-dmabuf` or `none`.
    pub buffer: &'static str,
    pub commits: u64,
    pub direct_frames: u64,
    pub composed_frames: u64,
    pub popups: u32,
    pub active: bool,
    /// The window's client holds an active pointer lock.
    pub pointer_locked: bool,
}

pub(crate) enum Cmd {
    Input { window: u32, events: Vec<InputEvent> },
    Activate(u32),
    /// Ask a window for a new size (logical pixels).
    Resize { window: u32, width: u32, height: u32 },
    Close(u32),
    Presenting { window: u32, presenting: bool },
    /// Pixel-check the window's next directly presented client buffer.
    Check(u32),
    /// Something about what outputs can show changed (the presenter choice): look again.
    RefreshAll,
    /// Game session on or off: whether a window that appears takes the main screen.
    PromoteNew(bool),
    Scale(u32),
    Mode(Mode),
    HostSelection(String),
    GuestSelection(String),
    CommitText { text: String, reply: Sender<bool> },
    Preedit { text: String, reply: Sender<bool> },
    Stop,
}

/// Sends commands to the compositor thread and wakes it.
#[derive(Clone)]
pub struct CmdSender {
    tx: Sender<Cmd>,
    wake: Arc<OwnedFd>,
}

impl CmdSender {
    pub(crate) fn send(&self, cmd: Cmd) {
        if self.tx.send(cmd).is_ok() {
            // SAFETY: writing one byte to a pipe this value keeps open. A full pipe means the
            // thread is already going to wake up.
            unsafe { libc::write(self.wake.as_raw_fd(), [1u8].as_ptr() as *const libc::c_void, 1) };
        }
    }
}

struct ClientState;

impl ClientData for ClientState {
    fn initialized(&self, _client: ClientId) {}
    fn disconnected(&self, _client: ClientId, _reason: DisconnectReason) {}
}

/// Blocks until `fd` is readable (a `sync_file` has signalled, or a dma-buf has no pending
/// write) or the time is up. Returns whether it had to wait at all.
pub(crate) fn wait_fd_readable(fd: BorrowedFd<'_>, timeout_ms: i32) -> bool {
    let mut poll = libc::pollfd { fd: fd.as_raw_fd(), events: libc::POLLIN, revents: 0 };
    // SAFETY: one valid pollfd for the duration of each call.
    unsafe {
        if libc::poll(&mut poll, 1, 0) > 0 {
            return false;
        }
        libc::poll(&mut poll, 1, timeout_ms);
    }
    true
}

pub(crate) fn log(text: &str) {
    #[cfg(target_os = "android")]
    crate::engine::log(text);
    #[cfg(not(target_os = "android"))]
    {
        let _ = text;
    }
}

fn pipe() -> Result<(OwnedFd, OwnedFd), String> {
    use std::os::unix::io::FromRawFd;
    let mut fds = [0i32; 2];
    // SAFETY: `fds` receives two descriptors, owned by the returned values; both are made
    // non-blocking and close-on-exec.
    unsafe {
        if libc::pipe(fds.as_mut_ptr()) != 0 {
            return Err(format!("pipe: {}", std::io::Error::last_os_error()));
        }
        for fd in fds {
            libc::fcntl(fd, libc::F_SETFD, libc::FD_CLOEXEC);
            libc::fcntl(fd, libc::F_SETFL, libc::fcntl(fd, libc::F_GETFL) | libc::O_NONBLOCK);
        }
        Ok((OwnedFd::from_raw_fd(fds[0]), OwnedFd::from_raw_fd(fds[1])))
    }
}

#[derive(Default)]
struct Published {
    windows: Vec<ToplevelInfo>,
    text_input: bool,
    scale_120: u32,
    mode: (u32, u32),
}

/// Handle on a running compositor.
pub struct Compositor {
    commands: CmdSender,
    published: Arc<Mutex<Published>>,
    counters: Arc<state::Counters>,
    socket: PathBuf,
    thread: Mutex<Option<std::thread::JoinHandle<()>>>,
}

impl Compositor {
    /// Binds `socket` (a path inside the private display directory) and starts the compositor
    /// thread. Clients are accepted from the app's own uid only.
    pub fn start(socket: &Path, mode: Mode, scale_120: u32, events: Arc<dyn Events>) -> Result<Arc<Compositor>, String> {
        let _ = std::fs::remove_file(socket);
        let _ = std::fs::remove_file(socket.with_extension("lock"));
        let listener = ListeningSocket::bind_absolute(socket.to_path_buf()).map_err(|error| format!("bind {}: {error}", socket.display()))?;
        {
            use std::os::unix::fs::PermissionsExt;
            let _ = std::fs::set_permissions(socket, std::fs::Permissions::from_mode(0o600));
        }
        let (tx, rx) = mpsc::channel();
        let (wake_rx, wake_tx) = pipe()?;
        let commands = CmdSender { tx, wake: Arc::new(wake_tx) };
        let published = Arc::new(Mutex::new(Published { scale_120, mode: (mode.width, mode.height), ..Published::default() }));
        let display = Display::<state::State>::new().map_err(|error| format!("wayland display: {error}"))?;
        let counters = Arc::new(state::Counters::default());
        let thread = {
            let (commands, published, counters) = (commands.clone(), published.clone(), counters.clone());
            std::thread::Builder::new()
                .name("svbox-wayland".into())
                .spawn(move || run(display, listener, rx, wake_rx, commands, published, counters, events, mode, scale_120))
                .map_err(|error| format!("cannot start the compositor thread: {error}"))?
        };
        Ok(Arc::new(Compositor { commands, published, counters, socket: socket.to_path_buf(), thread: Mutex::new(Some(thread)) }))
    }

    pub fn socket(&self) -> &Path {
        &self.socket
    }

    /// Input events of the PICO window that shows `window` (0 = the primary window).
    pub fn input(&self, window: u32, events: Vec<InputEvent>) {
        self.commands.send(Cmd::Input { window, events });
    }

    pub fn activate(&self, window: u32) {
        self.commands.send(Cmd::Activate(window));
    }

    pub fn resize(&self, window: u32, width: u32, height: u32) {
        self.commands.send(Cmd::Resize { window, width, height });
    }

    pub fn close(&self, window: u32) {
        self.commands.send(Cmd::Close(window));
    }

    /// Whether an output shows this window (0 = the primary one).
    pub fn set_presenting(&self, window: u32, presenting: bool) {
        self.commands.send(Cmd::Presenting { window, presenting });
    }

    pub fn set_scale(&self, scale_120: u32) {
        self.commands.send(Cmd::Scale(scale_120));
    }

    /// Asks for a pixel check of the window's next zero-copy frame (0 = the primary window).
    pub fn request_check(&self, window: u32) {
        self.commands.send(Cmd::Check(window));
    }

    /// Re-evaluates how every window is presented (after the presenter choice changed).
    pub fn refresh_all(&self) {
        self.commands.send(Cmd::RefreshAll);
    }

    /// Whether a window that appears takes the main screen (the game session).
    pub fn set_promote_new(&self, on: bool) {
        self.commands.send(Cmd::PromoteNew(on));
    }

    pub fn set_mode(&self, mode: Mode) {
        self.commands.send(Cmd::Mode(mode));
    }

    /// Text copied on the Android side.
    pub fn set_selection(&self, text: String) {
        self.commands.send(Cmd::HostSelection(text));
    }

    /// Text committed by the Android input method. False when the focused client takes none.
    pub fn commit_text(&self, text: &str) -> bool {
        let (reply, answer) = mpsc::channel();
        self.commands.send(Cmd::CommitText { text: text.to_string(), reply });
        answer.recv_timeout(Duration::from_secs(2)).unwrap_or(false)
    }

    pub fn preedit(&self, text: &str) -> bool {
        let (reply, answer) = mpsc::channel();
        self.commands.send(Cmd::Preedit { text: text.to_string(), reply });
        answer.recv_timeout(Duration::from_secs(2)).unwrap_or(false)
    }

    pub fn windows(&self) -> Vec<ToplevelInfo> {
        self.published.lock().unwrap().windows.clone()
    }

    pub fn status(&self) -> Value {
        let published = self.published.lock().unwrap();
        json!({
            "socket": self.socket,
            "mode": {"width": published.mode.0, "height": published.mode.1},
            "scale_120": published.scale_120,
            "windows": published.windows,
            "text_input_active": published.text_input,
            "counters": self.counters.json(),
        })
    }

    pub fn stop(&self) {
        self.commands.send(Cmd::Stop);
        if let Some(thread) = self.thread.lock().unwrap().take() {
            let _ = thread.join();
        }
        let _ = std::fs::remove_file(&self.socket);
        let _ = std::fs::remove_file(self.socket.with_extension("lock"));
    }
}

/// The uid of the process at the other end of a Unix socket.
#[cfg(any(target_os = "linux", target_os = "android"))]
fn peer_uid(stream: &std::os::unix::net::UnixStream) -> Option<u32> {
    // SAFETY: getsockopt fills a ucred of the size passed.
    unsafe {
        let mut cred: libc::ucred = std::mem::zeroed();
        let mut len = std::mem::size_of::<libc::ucred>() as libc::socklen_t;
        (libc::getsockopt(stream.as_raw_fd(), libc::SOL_SOCKET, libc::SO_PEERCRED, &mut cred as *mut _ as *mut libc::c_void, &mut len) == 0).then_some(cred.uid)
    }
}

#[cfg(not(any(target_os = "linux", target_os = "android")))]
fn peer_uid(_stream: &std::os::unix::net::UnixStream) -> Option<u32> {
    // SAFETY: getuid cannot fail.
    Some(unsafe { libc::getuid() })
}

#[allow(clippy::too_many_arguments)]
fn run(mut display: Display<state::State>, listener: ListeningSocket, rx: Receiver<Cmd>, wake: OwnedFd, commands: CmdSender, published: Arc<Mutex<Published>>, counters: Arc<state::Counters>, events: Arc<dyn Events>, mode: Mode, scale_120: u32) {
    let dh = display.handle();
    protocol::create_globals(&dh);
    let mut state = state::State::new(dh.clone(), events.clone(), commands, counters, mode, scale_120);
    state.keymap = pixels::shared_memory("svbox-keymap", KEYMAP_US).ok().map(|fd| (fd, KEYMAP_US.len() as u32));
    // SAFETY: getuid cannot fail.
    let own_uid = unsafe { libc::getuid() };
    let mut text_input = false;
    log(&format!("wayland: compositor listening, {}x{} at scale {}/120", mode.width, mode.height, scale_120));
    'run: loop {
        let timeout_ms = match state.next_tick_in() {
            Some(micros) => micros.div_ceil(1000).clamp(0, 1000) as i32,
            None => 1000,
        };
        let mut fds = [
            libc::pollfd { fd: listener.as_raw_fd(), events: libc::POLLIN, revents: 0 },
            libc::pollfd { fd: display.backend().poll_fd().as_raw_fd(), events: libc::POLLIN, revents: 0 },
            libc::pollfd { fd: wake.as_raw_fd(), events: libc::POLLIN, revents: 0 },
        ];
        // SAFETY: three valid pollfds for the duration of the call.
        unsafe { libc::poll(fds.as_mut_ptr(), fds.len() as libc::nfds_t, timeout_ms) };

        while let Ok(Some(stream)) = listener.accept() {
            if peer_uid(&stream) != Some(own_uid) {
                log("wayland: rejected a client of another uid");
                continue;
            }
            if dh.clone().insert_client(stream, Arc::new(ClientState)).is_ok() {
                state.counters.clients.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
            }
        }
        if display.dispatch_clients(&mut state).is_err() {
            log("wayland: dispatch failed");
        }

        // Drain the wake pipe, then the commands it announced.
        let mut sink = [0u8; 64];
        // SAFETY: reading into a local buffer from a non-blocking pipe.
        while unsafe { libc::read(wake.as_raw_fd(), sink.as_mut_ptr() as *mut libc::c_void, sink.len()) } > 0 {}
        while let Ok(cmd) = rx.try_recv() {
            match cmd {
                Cmd::Input { window, events } => state.input(window, &events),
                Cmd::Activate(window) => {
                    let window = if window == 0 { state.primary() } else { Some(window) };
                    if let Some(window) = window {
                        state.activate(window);
                    }
                }
                Cmd::Resize { window, width, height } => state.configure_toplevel(window, Some((width, height))),
                Cmd::Close(window) => {
                    if let Some(toplevel) = state.toplevels.get(&window) {
                        toplevel.xdg.close();
                    }
                }
                Cmd::Presenting { window, presenting } => {
                    let window = if window == 0 { state.primary() } else { Some(window) };
                    if let Some(toplevel) = window.and_then(|window| state.toplevels.get_mut(&window)) {
                        if toplevel.presenting != presenting {
                            toplevel.presenting = presenting;
                            let id = toplevel.id;
                            state.refresh_window(id);
                            state.toplevels_dirty = true;
                        }
                    }
                }
                Cmd::Check(window) => {
                    let window = if window == 0 { state.primary() } else { Some(window) };
                    if let Some(window) = window {
                        state.request_check(window);
                    }
                }
                Cmd::RefreshAll => {
                    let ids: Vec<u32> = state.toplevels.keys().copied().collect();
                    for id in ids {
                        state.refresh_window(id);
                    }
                    state.toplevels_dirty = true;
                }
                Cmd::PromoteNew(on) => state.set_promote_new(on),
                Cmd::Scale(scale) => {
                    state.set_scale(scale);
                    state.toplevels_dirty = true;
                }
                Cmd::Mode(mode) => {
                    state.mode = mode;
                    for output in &state.outputs {
                        use wayland_server::protocol::wl_output;
                        use wayland_server::Resource;
                        if output.is_alive() {
                            output.mode(wl_output::Mode::Current | wl_output::Mode::Preferred, mode.width as i32, mode.height as i32, 90_000);
                            if output.version() >= 2 {
                                output.done();
                            }
                        }
                    }
                    if let Some(primary) = state.primary() {
                        state.configure_toplevel(primary, None);
                    }
                    state.toplevels_dirty = true;
                }
                Cmd::HostSelection(text) => state.set_host_selection(text),
                Cmd::GuestSelection(text) => events.selection(text),
                Cmd::CommitText { text, reply } => {
                    let _ = reply.send(state.commit_text(&text));
                }
                Cmd::Preedit { text, reply } => {
                    let _ = reply.send(state.preedit_text(&text));
                }
                Cmd::Stop => break 'run,
            }
        }

        state.tick();
        let active = state.text_input_active();
        if state.toplevels_dirty || active != text_input {
            state.toplevels_dirty = false;
            text_input = active;
            let mut published = published.lock().unwrap();
            published.windows = state.toplevel_infos();
            published.text_input = active;
            published.scale_120 = state.scale_120;
            published.mode = (state.mode.width, state.mode.height);
            drop(published);
            events.windows_changed();
        }
        let _ = display.flush_clients();
    }
    log("wayland: compositor stopped");
    drop(state);
    let _ = wake.as_fd();
}

#[cfg(test)]
mod tests;
