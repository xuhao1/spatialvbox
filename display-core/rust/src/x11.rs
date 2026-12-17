//! The embedded X11 desktop as a [`WindowedCompositor`].
//!
//! The X server itself (Xvfb, supervised by the runtime core inside the guest) composes the
//! guest's windows into one framebuffer that lives in shared memory. This module is the display
//! core's side of it, a pure-Rust X11 client over the server's private Unix socket:
//!
//! * maps the server's framebuffer and reads pixels in place ([`FbMap`]);
//! * learns what changed from the DAMAGE extension, so only changed rectangles are uploaded;
//! * switches resolution tiers with RandR inside the server's fixed 4K allocation;
//! * forwards keyboard and pointer input with XTEST;
//! * hides the server-drawn pointer and exports its image with XFIXES, so the UI process can
//!   draw the pointer itself;
//! * bridges the CLIPBOARD selection in both directions (it owns the selection for text copied
//!   on the Android side, and reads what guest programs copy);
//! * types text from the Android input method, including characters no key of the layout
//!   produces, by binding spare key codes to Unicode keysyms for the moment they are pressed.

use crate::channel::{CursorImage, EventKind, InputEvent};
use crate::compositor::{Mode, SourceEvents, Transport, WindowedCompositor};
use crate::damage::Rect;
use crate::keymap;
use crate::xwd::FbLayout;
use std::os::unix::net::UnixStream;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Mutex;
use x11rb::connection::{Connection, RequestConnection};
use x11rb::protocol::xproto;
use x11rb::protocol::{damage, randr, xfixes, xtest, Event};
use x11rb::rust_connection::{DefaultStream, RustConnection};

const AUTH_NAME: &[u8] = b"MIT-MAGIC-COOKIE-1";

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct X11Config {
    /// Host path of the server's Unix socket (inside the guest it is `/tmp/.X11-unix/X<n>`).
    pub socket: PathBuf,
    /// Where the server's framebuffer (`Xvfb -fbdir`) is found.
    pub framebuffer: FbSource,
    /// MIT-MAGIC-COOKIE-1 value; empty when the server runs without access control.
    pub cookie: Vec<u8>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum FbSource {
    /// A regular file, opened by path.
    File(PathBuf),
    /// Anonymous shared memory: connect to this socket and receive its descriptor. The
    /// generation only makes configurations of different server starts compare unequal.
    Handoff { socket: PathBuf, generation: u64 },
}

/// Read-only mapping of the X server's framebuffer.
pub struct FbMap {
    base: *const u8,
    len: usize,
    pub layout: FbLayout,
}

// SAFETY: the mapping is read-only and never remapped while the value lives.
unsafe impl Send for FbMap {}
unsafe impl Sync for FbMap {}

impl FbMap {
    pub fn open(source: &FbSource) -> Result<FbMap, String> {
        match source {
            FbSource::File(path) => {
                let file = std::fs::File::open(path).map_err(|e| format!("open {}: {e}", path.display()))?;
                Self::map(file, &path.display().to_string())
            }
            FbSource::Handoff { socket, .. } => {
                use std::os::unix::io::{AsRawFd, FromRawFd};
                let stream = UnixStream::connect(socket).map_err(|e| format!("connect {}: {e}", socket.display()))?;
                let fd = crate::scanout::socket::recv_one_fd(stream.as_raw_fd())
                    .map_err(|e| format!("framebuffer hand-off: {e}"))?
                    .ok_or("the X server has no shared-memory framebuffer right now")?;
                // SAFETY: the descriptor was just received and is owned here.
                Self::map(unsafe { std::fs::File::from_raw_fd(fd) }, "X framebuffer memfd")
            }
        }
    }

    fn map(file: std::fs::File, name: &str) -> Result<FbMap, String> {
        use std::os::unix::io::AsRawFd;
        let path = Path::new(name);
        let len = file.metadata().map_err(|e| e.to_string())?.len() as usize;
        if len < 4096 {
            return Err(format!("{} is only {len} bytes; the X server has not sized it yet", path.display()));
        }
        // SAFETY: mapping a file we just opened, read-only and shared; the result is checked.
        let base = unsafe { libc::mmap(std::ptr::null_mut(), len, libc::PROT_READ, libc::MAP_SHARED, file.as_raw_fd(), 0) };
        if base == libc::MAP_FAILED {
            return Err(format!("mmap {}: {}", path.display(), std::io::Error::last_os_error()));
        }
        // SAFETY: `base` is a valid mapping of `len` bytes.
        let head = unsafe { std::slice::from_raw_parts(base as *const u8, len.min(4096)) };
        match FbLayout::parse(head, len as u64) {
            Ok(layout) => Ok(FbMap { base: base as *const u8, len, layout }),
            Err(error) => {
                // SAFETY: unmapping the mapping created above.
                unsafe { libc::munmap(base, len) };
                Err(format!("{}: {error}", path.display()))
            }
        }
    }

    /// The whole file, header included.
    pub fn bytes(&self) -> &[u8] {
        // SAFETY: valid for `len` bytes for the life of `self`. The server writes concurrently;
        // a torn read shows as a partially updated frame that the next damage event repairs.
        unsafe { std::slice::from_raw_parts(self.base, self.len) }
    }

    /// Pixels from `(0, 0)`, rows `layout.stride_bytes` apart.
    pub fn pixels(&self) -> &[u8] {
        &self.bytes()[self.layout.pixel_offset..]
    }
}

impl Drop for FbMap {
    fn drop(&mut self) {
        // SAFETY: unmapping the mapping this value owns.
        unsafe { libc::munmap(self.base as *mut libc::c_void, self.len) };
    }
}

struct Randr {
    crtc: randr::Crtc,
    output: randr::Output,
}

/// Atoms of the clipboard bridge.
struct Atoms {
    clipboard: xproto::Atom,
    targets: xproto::Atom,
    utf8_string: xproto::Atom,
    text_plain_utf8: xproto::Atom,
    incr: xproto::Atom,
    /// Property on the helper window that receives converted selections.
    transfer: xproto::Atom,
}

/// Largest clipboard text carried in either direction (larger X transfers use INCR, which is
/// not implemented).
pub const CLIPBOARD_LIMIT: usize = 256 * 1024;

/// The keysym a character is typed with: Latin-1 maps to itself, everything else to the
/// Unicode range `0x01000000 + code point`; Enter, Tab and Backspace have their own.
pub fn keysym_for(character: char) -> u32 {
    match character {
        '\n' | '\r' => 0xff0d,
        '\t' => 0xff09,
        '\u{8}' => 0xff08,
        c if (' '..='~').contains(&c) || ('\u{a0}'..='\u{ff}').contains(&c) => c as u32,
        c => 0x0100_0000 | c as u32,
    }
}

/// Splits text into runs that can be typed with `slots` spare key codes each: at most that
/// many distinct keysyms per run, in typing order.
pub fn typing_runs(text: &str, slots: usize) -> Vec<Vec<u32>> {
    let mut runs: Vec<Vec<u32>> = Vec::new();
    let mut distinct: Vec<u32> = Vec::new();
    let mut current: Vec<u32> = Vec::new();
    for keysym in text.chars().map(keysym_for) {
        if !distinct.contains(&keysym) {
            if distinct.len() == slots.max(1) {
                runs.push(std::mem::take(&mut current));
                distinct.clear();
            }
            distinct.push(keysym);
        }
        current.push(keysym);
    }
    if !current.is_empty() {
        runs.push(current);
    }
    runs
}

/// Key codes of the server's keymap that have no keysym bound, highest first (at most eight).
fn find_spare_keys(conn: &RustConnection<DefaultStream>) -> Result<Vec<u8>, String> {
    let setup = conn.setup();
    let (first, last) = (setup.min_keycode, setup.max_keycode);
    let mapping = xproto::get_keyboard_mapping(conn, first, last - first + 1).map_err(err("GetKeyboardMapping"))?.reply().map_err(err("keyboard mapping"))?;
    let per = mapping.keysyms_per_keycode.max(1) as usize;
    Ok(mapping.keysyms.chunks(per).enumerate().filter(|(_, syms)| syms.iter().all(|sym| *sym == 0)).map(|(index, _)| first + index as u8).rev().take(8).collect())
}

/// The typing itself, on any connection: bind spare key codes to the text's keysyms a run at a
/// time, press them through XTEST, and leave the key codes unbound again.
fn type_with(conn: &RustConnection<DefaultStream>, spare_keys: &[u8], text: &str) -> Result<usize, String> {
    if spare_keys.is_empty() {
        return Err("the X keymap has no spare key code".into());
    }
    let slots = spare_keys.len();
    // The spare codes are contiguous from the top of the range; bind them lowest first.
    let lowest = *spare_keys.iter().min().unwrap();
    let contiguous = spare_keys.iter().all(|code| (*code as usize) < lowest as usize + slots);
    let slots = if contiguous { slots } else { 1 };
    let fake = |kind: u8, code: u8| xtest::fake_input(conn, kind, code, x11rb::CURRENT_TIME, x11rb::NONE, 0, 0, 0).map(|_| ()).map_err(err("XTestFakeInput"));
    let sync = || xproto::get_input_focus(conn).map_err(err("sync"))?.reply().map(|_| ()).map_err(err("sync"));
    let mut typed = 0;
    for run in typing_runs(text, slots) {
        let mut bound: Vec<u32> = Vec::new();
        for keysym in &run {
            if !bound.contains(keysym) {
                bound.push(*keysym);
            }
        }
        let mut table = bound.clone();
        table.resize(slots, 0);
        xproto::change_keyboard_mapping(conn, slots as u8, lowest, 1, &table).map_err(err("ChangeKeyboardMapping"))?;
        sync()?;
        // Clients re-read the keymap when they see MappingNotify; give them a moment.
        std::thread::sleep(std::time::Duration::from_millis(30));
        for keysym in &run {
            let code = lowest + bound.iter().position(|bound| bound == keysym).unwrap() as u8;
            fake(xproto::KEY_PRESS_EVENT, code)?;
            fake(xproto::KEY_RELEASE_EVENT, code)?;
            typed += 1;
        }
        sync()?;
        std::thread::sleep(std::time::Duration::from_millis(30));
    }
    xproto::change_keyboard_mapping(conn, slots as u8, lowest, 1, &vec![0u32; slots]).map_err(err("ChangeKeyboardMapping"))?;
    conn.flush().map_err(err("flush"))?;
    Ok(typed)
}

/// Types `text` into an X server this process is not otherwise connected to: Xwayland, whose
/// pixels and input arrive through the Wayland compositor. One short connection per text.
pub fn type_text_once(socket: &std::path::Path, cookie: &[u8], text: &str) -> Result<usize, String> {
    static TYPING: Mutex<()> = Mutex::new(());
    let _typing = TYPING.lock().unwrap();
    let stream = UnixStream::connect(socket).map_err(|e| format!("connect {}: {e}", socket.display()))?;
    let (stream, _) = DefaultStream::from_unix_stream(stream).map_err(err("X11 stream"))?;
    let (auth_name, auth_data) = if cookie.is_empty() { (Vec::new(), Vec::new()) } else { (AUTH_NAME.to_vec(), cookie.to_vec()) };
    let conn = RustConnection::connect_to_stream_with_auth_info(stream, 0, auth_name, auth_data).map_err(err("X11 setup"))?;
    if conn.extension_information(xtest::X11_EXTENSION_NAME).map_err(err("query extension"))?.is_none() {
        return Err("the X server lacks the XTEST extension".into());
    }
    xtest::get_version(&conn, 2, 2).map_err(err("XTEST"))?.reply().map_err(err("XTEST version"))?;
    let spare = find_spare_keys(&conn)?;
    type_with(&conn, &spare, text)
}

pub struct X11Compositor {
    conn: RustConnection<DefaultStream>,
    /// Second handle on the socket, used only to interrupt the event loop.
    interrupt: UnixStream,
    root: xproto::Window,
    randr: Randr,
    damage: Mutex<Option<damage::Damage>>,
    mode: Mutex<Mode>,
    scroll: Mutex<(i32, i32)>,
    closed: AtomicBool,
    pub fb: FbMap,
    /// Unmapped window that owns the selection and receives conversions.
    helper: xproto::Window,
    atoms: Atoms,
    /// Text this client offers as the CLIPBOARD selection (copied on the Android side).
    offered: Mutex<Option<String>>,
    /// Spare key codes (no keysym bound) used to type arbitrary characters.
    spare_keys: Vec<u8>,
    typing: Mutex<()>,
}

fn err<E: std::fmt::Display>(context: &'static str) -> impl FnOnce(E) -> String {
    move |error| format!("{context}: {error}")
}

impl X11Compositor {
    pub fn connect(config: &X11Config) -> Result<X11Compositor, String> {
        let fb = FbMap::open(&config.framebuffer)?;
        let socket = UnixStream::connect(&config.socket).map_err(|e| format!("connect {}: {e}", config.socket.display()))?;
        let interrupt = socket.try_clone().map_err(err("clone socket"))?;
        let (stream, _) = DefaultStream::from_unix_stream(socket).map_err(err("X11 stream"))?;
        let (auth_name, auth_data) =
            if config.cookie.is_empty() { (Vec::new(), Vec::new()) } else { (AUTH_NAME.to_vec(), config.cookie.clone()) };
        let conn = RustConnection::connect_to_stream_with_auth_info(stream, 0, auth_name, auth_data).map_err(err("X11 setup"))?;
        let screen = conn.setup().roots.first().ok_or("X server has no screen")?;
        let root = screen.root;
        let mode = Mode::new(screen.width_in_pixels as u32, screen.height_in_pixels as u32);

        for name in [damage::X11_EXTENSION_NAME, xfixes::X11_EXTENSION_NAME, xtest::X11_EXTENSION_NAME, randr::X11_EXTENSION_NAME] {
            if conn.extension_information(name).map_err(err("query extension"))?.is_none() {
                return Err(format!("X server lacks the {name} extension"));
            }
        }
        damage::query_version(&conn, 1, 1).map_err(err("DAMAGE"))?.reply().map_err(err("DAMAGE version"))?;
        xfixes::query_version(&conn, 5, 0).map_err(err("XFIXES"))?.reply().map_err(err("XFIXES version"))?;
        xtest::get_version(&conn, 2, 2).map_err(err("XTEST"))?.reply().map_err(err("XTEST version"))?;
        randr::query_version(&conn, 1, 5).map_err(err("RANDR"))?.reply().map_err(err("RANDR version"))?;

        let resources = randr::get_screen_resources(&conn, root).map_err(err("RANDR"))?.reply().map_err(err("RANDR resources"))?;
        let crtc = *resources.crtcs.first().ok_or("X server has no CRTC")?;
        let output = *resources.outputs.first().ok_or("X server has no output")?;
        randr::select_input(&conn, root, randr::NotifyMask::SCREEN_CHANGE).map_err(err("RANDR select"))?;
        xfixes::select_cursor_input(&conn, root, xfixes::CursorNotifyMask::DISPLAY_CURSOR).map_err(err("XFIXES select"))?;
        // The UI process draws the pointer; keep the server's software sprite out of the
        // framebuffer. The server undoes this by itself when this client disconnects.
        xfixes::hide_cursor(&conn, root).map_err(err("hide cursor"))?;
        conn.flush().map_err(err("flush"))?;

        if mode.width > fb.layout.max_width || mode.height > fb.layout.max_height {
            return Err(format!("X screen {}x{} is larger than the framebuffer file", mode.width, mode.height));
        }

        // Clipboard bridge: a window nobody sees, told whenever CLIPBOARD changes owner.
        let atom = |name: &str| -> Result<xproto::Atom, String> { Ok(xproto::intern_atom(&conn, false, name.as_bytes()).map_err(err("InternAtom"))?.reply().map_err(err("InternAtom"))?.atom) };
        let atoms = Atoms {
            clipboard: atom("CLIPBOARD")?,
            targets: atom("TARGETS")?,
            utf8_string: atom("UTF8_STRING")?,
            text_plain_utf8: atom("text/plain;charset=utf-8")?,
            incr: atom("INCR")?,
            transfer: atom("SVBOX_CLIPBOARD")?,
        };
        let helper = conn.generate_id().map_err(err("generate id"))?;
        xproto::create_window(&conn, 0, helper, root, -10, -10, 1, 1, 0, xproto::WindowClass::INPUT_ONLY, x11rb::COPY_FROM_PARENT, &xproto::CreateWindowAux::new().event_mask(xproto::EventMask::PROPERTY_CHANGE))
            .map_err(err("CreateWindow"))?
            .check()
            .map_err(err("CreateWindow"))?;
        xfixes::select_selection_input(&conn, helper, atoms.clipboard, xfixes::SelectionEventMask::SET_SELECTION_OWNER).map_err(err("XFIXES selection"))?;

        // Key codes without any keysym, highest first: scratch space for typing Unicode text.
        let spare_keys = find_spare_keys(&conn)?;
        conn.flush().map_err(err("flush"))?;
        Ok(X11Compositor {
            conn,
            interrupt,
            root,
            randr: Randr { crtc, output },
            damage: Mutex::new(None),
            mode: Mutex::new(mode),
            scroll: Mutex::new((0, 0)),
            closed: AtomicBool::new(false),
            fb,
            helper,
            atoms,
            offered: Mutex::new(None),
            spare_keys,
            typing: Mutex::new(()),
        })
    }

    /// Runs the event loop on the calling thread until the connection ends or [`close`] is
    /// called. Blocks in `poll()` between events: an idle desktop costs no CPU here.
    ///
    /// [`close`]: X11Compositor::close
    pub fn run(&self, events: &dyn SourceEvents) -> Result<(), String> {
        loop {
            let event = match self.conn.wait_for_event() {
                Ok(event) => event,
                Err(error) => {
                    return if self.closed.load(Ordering::SeqCst) { Ok(()) } else { Err(format!("X connection lost: {error}")) };
                }
            };
            match event {
                Event::DamageNotify(notify) => {
                    let mode = self.mode();
                    let area = notify.area;
                    if let Some(rect) = Rect::clipped(area.x as i64, area.y as i64, area.width as i64, area.height as i64, mode.width, mode.height) {
                        events.damage(rect);
                    }
                }
                Event::RandrScreenChangeNotify(change) => {
                    let mode = Mode::new(change.width as u32, change.height as u32);
                    let changed = {
                        let mut current = self.mode.lock().unwrap();
                        let changed = *current != mode;
                        *current = mode;
                        changed
                    };
                    if changed {
                        events.mode_changed(mode);
                    }
                }
                Event::XfixesCursorNotify(_) => {
                    if let Some(cursor) = self.cursor() {
                        events.cursor_changed(cursor);
                    }
                }
                // A guest program copied something: ask for it as UTF-8 text.
                Event::XfixesSelectionNotify(notify) if notify.selection == self.atoms.clipboard && notify.owner != self.helper && notify.owner != x11rb::NONE => {
                    let _ = xproto::convert_selection(&self.conn, self.helper, self.atoms.clipboard, self.atoms.utf8_string, self.atoms.transfer, notify.timestamp);
                    let _ = self.conn.flush();
                }
                Event::SelectionNotify(notify) if notify.requestor == self.helper && notify.property != x11rb::NONE => {
                    if let Some(text) = self.read_transfer() {
                        events.selection_changed(text);
                    }
                }
                // A guest program pastes what was copied on the Android side.
                Event::SelectionRequest(request) => self.answer_selection_request(&request),
                Event::SelectionClear(clear) if clear.selection == self.atoms.clipboard => {
                    *self.offered.lock().unwrap() = None;
                }
                _ => {}
            }
        }
    }

    /// Reads (and deletes) the property a selection conversion was delivered into.
    fn read_transfer(&self) -> Option<String> {
        let reply = xproto::get_property(&self.conn, true, self.helper, self.atoms.transfer, xproto::GetPropertyType::ANY, 0, (CLIPBOARD_LIMIT / 4) as u32).ok()?.reply().ok()?;
        if reply.type_ == self.atoms.incr || reply.format != 8 {
            return None;
        }
        Some(String::from_utf8_lossy(&reply.value).into_owned())
    }

    fn answer_selection_request(&self, request: &xproto::SelectionRequestEvent) {
        let offered = self.offered.lock().unwrap().clone();
        // Old clients leave the property empty and expect the target's name to be used.
        let property = if request.property == x11rb::NONE { request.target } else { request.property };
        let text_targets = [self.atoms.utf8_string, self.atoms.text_plain_utf8, xproto::Atom::from(xproto::AtomEnum::STRING)];
        let delivered = match offered {
            Some(_) if request.target == self.atoms.targets => {
                let mut targets = vec![self.atoms.targets];
                targets.extend(text_targets);
                {
                    let data: Vec<u8> = targets.iter().flat_map(|atom| atom.to_ne_bytes()).collect();
                    xproto::change_property(&self.conn, xproto::PropMode::REPLACE, request.requestor, property, xproto::AtomEnum::ATOM, 32, targets.len() as u32, &data).is_ok()
                }
            }
            Some(text) if text_targets.contains(&request.target) => xproto::change_property(&self.conn, xproto::PropMode::REPLACE, request.requestor, property, request.target, 8, text.len() as u32, text.as_bytes()).is_ok(),
            _ => false,
        };
        let notify = xproto::SelectionNotifyEvent {
            response_type: xproto::SELECTION_NOTIFY_EVENT,
            sequence: 0,
            time: request.time,
            requestor: request.requestor,
            selection: request.selection,
            target: request.target,
            property: if delivered { property } else { x11rb::NONE },
        };
        let _ = xproto::send_event(&self.conn, false, request.requestor, xproto::EventMask::NO_EVENT, notify);
        let _ = self.conn.flush();
    }

    /// Makes `text` the CLIPBOARD selection of the desktop (text copied on the Android side).
    pub fn set_selection(&self, text: String) -> Result<(), String> {
        if text.len() > CLIPBOARD_LIMIT {
            return Err(format!("clipboard text of {} bytes exceeds the {CLIPBOARD_LIMIT} byte limit", text.len()));
        }
        *self.offered.lock().unwrap() = Some(text);
        xproto::set_selection_owner(&self.conn, self.helper, self.atoms.clipboard, x11rb::CURRENT_TIME).map_err(err("SetSelectionOwner"))?;
        self.conn.flush().map_err(err("flush"))
    }

    /// Types `text` into whatever has the keyboard focus, as key presses. Characters outside the
    /// layout (Chinese, for example) are typed by binding spare key codes to their Unicode
    /// keysyms, pressing them, and unbinding them again.
    pub fn type_text(&self, text: &str) -> Result<usize, String> {
        // One text at a time: two interleaved remaps would type each other's characters.
        let _typing = self.typing.lock().unwrap();
        type_with(&self.conn, &self.spare_keys, text)
    }

    /// Ends [`run`] from another thread.
    ///
    /// [`run`]: X11Compositor::run
    pub fn close(&self) {
        self.closed.store(true, Ordering::SeqCst);
        let _ = self.interrupt.shutdown(std::net::Shutdown::Both);
    }

    fn mode_name(mode: Mode) -> String {
        format!("svbox-{}x{}", mode.width, mode.height)
    }

    /// Finds or creates the RandR mode for `mode` and makes sure the output accepts it.
    fn ensure_mode(&self, mode: Mode) -> Result<randr::Mode, String> {
        let resources = randr::get_screen_resources(&self.conn, self.root).map_err(err("RANDR"))?.reply().map_err(err("RANDR resources"))?;
        // The server's built-in mode for its maximum size has an arbitrary name; match by size.
        let existing = resources.modes.iter().find(|info| (info.width as u32, info.height as u32) == (mode.width, mode.height)).map(|info| info.id);
        let id = match existing {
            Some(id) => id,
            None => {
                let name = Self::mode_name(mode);
                let timing = crate::edid::timing(mode.width, mode.height, crate::edid::REFRESH_HZ);
                let info = randr::ModeInfo {
                    id: 0,
                    width: mode.width as u16,
                    height: mode.height as u16,
                    dot_clock: timing.pixel_clock_khz * 1000,
                    hsync_start: (mode.width + timing.h_front) as u16,
                    hsync_end: (mode.width + timing.h_front + timing.h_sync) as u16,
                    htotal: (mode.width + timing.h_blank) as u16,
                    hskew: 0,
                    vsync_start: (mode.height + timing.v_front) as u16,
                    vsync_end: (mode.height + timing.v_front + timing.v_sync) as u16,
                    vtotal: (mode.height + timing.v_blank) as u16,
                    name_len: name.len() as u16,
                    mode_flags: randr::ModeFlag::HSYNC_POSITIVE | randr::ModeFlag::VSYNC_NEGATIVE,
                };
                randr::create_mode(&self.conn, self.root, info, name.as_bytes()).map_err(err("RRCreateMode"))?.reply().map_err(err("RRCreateMode"))?.mode
            }
        };
        let output = randr::get_output_info(&self.conn, self.randr.output, resources.config_timestamp)
            .map_err(err("RRGetOutputInfo"))?
            .reply()
            .map_err(err("RRGetOutputInfo"))?;
        if !output.modes.contains(&id) {
            randr::add_output_mode(&self.conn, self.randr.output, id).map_err(err("RRAddOutputMode"))?.check().map_err(err("RRAddOutputMode"))?;
        }
        Ok(id)
    }

    fn set_crtc(&self, mode: randr::Mode, outputs: &[randr::Output]) -> Result<(), String> {
        let reply = randr::set_crtc_config(&self.conn, self.randr.crtc, x11rb::CURRENT_TIME, x11rb::CURRENT_TIME, 0, 0, mode, randr::Rotation::ROTATE0, outputs)
            .map_err(err("RRSetCrtcConfig"))?
            .reply()
            .map_err(err("RRSetCrtcConfig"))?;
        if reply.status != randr::SetConfig::SUCCESS {
            return Err(format!("RRSetCrtcConfig status {:?}", reply.status));
        }
        Ok(())
    }

    fn inject_one(&self, event: &InputEvent) -> Result<(), String> {
        let fake = |kind: u8, detail: u8, root: xproto::Window, x: i32, y: i32| {
            xtest::fake_input(&self.conn, kind, detail, x11rb::CURRENT_TIME, root, x.clamp(i16::MIN as i32, i16::MAX as i32) as i16, y.clamp(i16::MIN as i32, i16::MAX as i32) as i16, 0)
                .map(|_| ())
                .map_err(err("XTestFakeInput"))
        };
        match EventKind::from_u16(event.kind) {
            Some(EventKind::Key) => {
                let Some(keycode) = keymap::x11_keycode(event.a.max(0) as u32, event.b.max(0) as u32) else { return Ok(()) };
                let kind = if event.c != 0 { xproto::KEY_PRESS_EVENT } else { xproto::KEY_RELEASE_EVENT };
                fake(kind, keycode, x11rb::NONE, 0, 0)
            }
            Some(EventKind::PointerAbs) => fake(xproto::MOTION_NOTIFY_EVENT, 0, self.root, event.a, event.b),
            Some(EventKind::PointerRel) => fake(xproto::MOTION_NOTIFY_EVENT, 1, x11rb::NONE, event.a, event.b),
            Some(EventKind::Button) => {
                let Some(button) = keymap::x11_button(event.a.max(0) as u32) else { return Ok(()) };
                let kind = if event.c != 0 { xproto::BUTTON_PRESS_EVENT } else { xproto::BUTTON_RELEASE_EVENT };
                fake(kind, button, x11rb::NONE, 0, 0)
            }
            Some(EventKind::Scroll) => {
                let (horizontal, vertical) = {
                    let mut scroll = self.scroll.lock().unwrap();
                    (keymap::scroll_clicks(&mut scroll.0, event.a), keymap::scroll_clicks(&mut scroll.1, event.b))
                };
                let click = |count: i32, positive: u8, negative: u8| -> Result<(), String> {
                    let button = if count > 0 { positive } else { negative };
                    for _ in 0..count.unsigned_abs().min(20) {
                        fake(xproto::BUTTON_PRESS_EVENT, button, x11rb::NONE, 0, 0)?;
                        fake(xproto::BUTTON_RELEASE_EVENT, button, x11rb::NONE, 0, 0)?;
                    }
                    Ok(())
                };
                click(vertical, keymap::BUTTON_SCROLL_UP, keymap::BUTTON_SCROLL_DOWN)?;
                click(horizontal, keymap::BUTTON_SCROLL_RIGHT, keymap::BUTTON_SCROLL_LEFT)
            }
            // Gamepads go to the pad bridge, not to the X server; pointer capture needs no
            // answer here (X11 has no lock protocol: relative motion simply keeps arriving).
            Some(EventKind::GamepadButton | EventKind::GamepadAxis | EventKind::GamepadDevice | EventKind::PointerCapture) => Ok(()),
            None => Ok(()),
        }
    }
}

impl WindowedCompositor for X11Compositor {
    fn name(&self) -> &'static str {
        "x11"
    }

    fn transport(&self) -> Transport {
        Transport::SharedMemory
    }

    fn mode(&self) -> Mode {
        *self.mode.lock().unwrap()
    }

    fn set_mode(&self, mode: Mode) -> Result<(), String> {
        if mode.width > self.fb.layout.max_width || mode.height > self.fb.layout.max_height {
            return Err(format!("{}x{} exceeds the server's {}x{} allocation", mode.width, mode.height, self.fb.layout.max_width, self.fb.layout.max_height));
        }
        if self.mode() == mode {
            return Ok(());
        }
        let id = self.ensure_mode(mode)?;
        // The screen may not shrink below an enabled CRTC, nor a CRTC outgrow the screen:
        // disable, resize, enable (the sequence a remote-desktop host uses on Xvfb).
        self.set_crtc(x11rb::NONE, &[])?;
        let mm = |pixels: u32| (pixels as f64 * 25.4 / 96.0).round() as u32;
        randr::set_screen_size(&self.conn, self.root, mode.width as u16, mode.height as u16, mm(mode.width), mm(mode.height))
            .map_err(err("RRSetScreenSize"))?
            .check()
            .map_err(err("RRSetScreenSize"))?;
        self.set_crtc(id, &[self.randr.output])?;
        self.conn.flush().map_err(err("flush"))?;
        *self.mode.lock().unwrap() = mode;
        Ok(())
    }

    fn set_presenting(&self, presenting: bool) -> Result<(), String> {
        let mut current = self.damage.lock().unwrap();
        match (presenting, *current) {
            (true, None) => {
                let id = self.conn.generate_id().map_err(err("generate id"))?;
                damage::create(&self.conn, id, self.root, damage::ReportLevel::RAW_RECTANGLES).map_err(err("DamageCreate"))?.check().map_err(err("DamageCreate"))?;
                *current = Some(id);
            }
            (false, Some(id)) => {
                damage::destroy(&self.conn, id).map_err(err("DamageDestroy"))?;
                self.conn.flush().map_err(err("flush"))?;
                *current = None;
            }
            _ => {}
        }
        Ok(())
    }

    fn inject(&self, events: &[InputEvent]) -> Result<(), String> {
        for event in events {
            self.inject_one(event)?;
        }
        self.conn.flush().map_err(err("flush"))
    }

    fn cursor(&self) -> Option<CursorImage> {
        let image = xfixes::get_cursor_image(&self.conn).ok()?.reply().ok()?;
        Some(CursorImage {
            serial: image.cursor_serial,
            width: image.width as u32,
            height: image.height as u32,
            xhot: image.xhot as u32,
            yhot: image.yhot as u32,
            argb: image.cursor_image,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn characters_map_to_the_keysyms_x_clients_decode() {
        assert_eq!(keysym_for('a'), 0x61);
        assert_eq!(keysym_for('~'), 0x7e);
        assert_eq!(keysym_for('é'), 0xe9);
        assert_eq!(keysym_for('你'), 0x0100_4f60);
        assert_eq!(keysym_for('😀'), 0x0101_f600);
        assert_eq!(keysym_for('\n'), 0xff0d);
        assert_eq!(keysym_for('\t'), 0xff09);
        // Latin Extended-A is not Latin-1: it goes through the Unicode range.
        assert_eq!(keysym_for('ő'), 0x0100_0151);
    }

    #[test]
    fn text_is_split_by_the_number_of_spare_key_codes() {
        // Eight spare codes: a short Chinese sentence is one run.
        let runs = typing_runs("你好，世界", 8);
        assert_eq!(runs.len(), 1);
        assert_eq!(runs[0], [0x0100_4f60, 0x0100_597d, 0x0100_ff0c, 0x0100_4e16, 0x0100_754c]);
        // Repeated characters reuse their slot and do not force a new run.
        assert_eq!(typing_runs("aaaa", 1), [vec![0x61; 4]]);
        // Three distinct characters with two slots: the third starts a new run.
        assert_eq!(typing_runs("abca", 2), [vec![0x61, 0x62], vec![0x63, 0x61]]);
        assert!(typing_runs("", 8).is_empty());
        // Never an empty run, even with zero slots reported.
        assert_eq!(typing_runs("ab", 0), [vec![0x61], vec![0x62]]);
    }
}
