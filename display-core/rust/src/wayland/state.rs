//! Compositor state: surfaces, top-level windows, their composed images, input focus,
//! the selection and text input. Everything here runs on the compositor thread.

use super::pixels::{FrameBuf, Mapping, PixelFormat, Pixels};
use super::{CmdSender, Events, HostBuffers, ToplevelInfo};
use crate::channel::{CursorImage, EventKind, InputEvent, CURSOR_MAX};
use crate::compositor::Mode;
use crate::damage::Rect;
use crate::dmabuf::{self, DmabufBuffer};
use crate::keymap;
use std::collections::{BTreeMap, HashMap};
use std::os::unix::io::{AsFd, OwnedFd};
use std::sync::Arc;
use std::time::Instant;
use wayland_protocols::wp::fractional_scale::v1::server::wp_fractional_scale_v1::WpFractionalScaleV1;
use wayland_protocols::wp::linux_explicit_synchronization::zv1::server::zwp_linux_buffer_release_v1::ZwpLinuxBufferReleaseV1;
use wayland_protocols::wp::pointer_constraints::zv1::server::{zwp_confined_pointer_v1::ZwpConfinedPointerV1, zwp_locked_pointer_v1::ZwpLockedPointerV1};
use wayland_protocols::wp::relative_pointer::zv1::server::zwp_relative_pointer_v1::ZwpRelativePointerV1;
use wayland_protocols::wp::text_input::zv3::server::zwp_text_input_v3::ZwpTextInputV3;
use wayland_protocols::xdg::shell::server::{xdg_popup::XdgPopup, xdg_surface::XdgSurface, xdg_toplevel, xdg_toplevel::XdgToplevel};
use wayland_server::backend::ObjectId;
use wayland_server::protocol::{
    wl_buffer::WlBuffer, wl_callback::WlCallback, wl_data_device::WlDataDevice, wl_data_offer::WlDataOffer, wl_data_source::WlDataSource, wl_keyboard, wl_keyboard::WlKeyboard, wl_output::WlOutput,
    wl_pointer, wl_pointer::WlPointer, wl_surface::WlSurface,
};
use wayland_server::{DisplayHandle, Resource};

/// Frame callbacks of a window that is being presented are answered at the headset's rate.
pub const FAST_TICK_US: u64 = 11_111;
/// A window nobody looks at (no output attached) still gets frame callbacks, slowly, so its
/// client neither stalls nor renders at full speed for nothing.
pub const SLOW_TICK_US: u64 = 500_000;

pub const TEXT_MIMES: [&str; 5] = ["text/plain;charset=utf-8", "text/plain", "UTF8_STRING", "STRING", "TEXT"];

/// What a `wl_buffer` refers to. Decided once, when the buffer is created.
pub struct BufferData {
    /// CPU-visible pixels (always present for `wl_shm`; for a dma-buf when it could be mapped).
    pub pixels: Option<Pixels>,
    /// Set when the dma-buf is one this process allocated: it can be presented without a copy.
    pub host: Option<(Arc<HostBuffers>, u32)>,
    /// The dma-buf itself, kept to wait for the client's rendering (implicit fences).
    pub dmabuf: Option<OwnedFd>,
    /// Set when the dma-buf is one the CLIENT allocated and its layout checked out: the Vulkan
    /// presenter can sample it in place (a stock Mesa swapchain image).
    pub client: Option<Arc<DmabufBuffer>>,
    pub width: u32,
    pub height: u32,
}

/// How a window's buffer reaches the GPU when it is not composed.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Direct {
    /// Buffer `1` of host-allocated set `0` (`svbox_allocator_v1`).
    Host(u64, u32),
    /// A buffer the client allocated, by its key.
    Client(u64),
}

/// A `zwp_locked_pointer_v1` or `zwp_confined_pointer_v1`.
pub enum ConstraintKind {
    Locked(ZwpLockedPointerV1),
    Confined(ZwpConfinedPointerV1),
}

pub struct Constraint {
    pub kind: ConstraintKind,
    pub surface: ObjectId,
    /// `persistent` lifetime: may be activated again after it was deactivated.
    pub persistent: bool,
    pub active: bool,
    /// A one-shot constraint that was deactivated; it never activates again.
    pub spent: bool,
}

impl Constraint {
    pub fn id(&self) -> ObjectId {
        match &self.kind {
            ConstraintKind::Locked(resource) => resource.id(),
            ConstraintKind::Confined(resource) => resource.id(),
        }
    }

    fn is_alive(&self) -> bool {
        match &self.kind {
            ConstraintKind::Locked(resource) => resource.is_alive(),
            ConstraintKind::Confined(resource) => resource.is_alive(),
        }
    }

    pub fn is_lock(&self) -> bool {
        matches!(self.kind, ConstraintKind::Locked(_))
    }
}

pub struct Attached {
    pub wl: WlBuffer,
    pub release: Option<ZwpLinuxBufferReleaseV1>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Role {
    None,
    Toplevel(u32),
    /// Position of the popup's window geometry relative to its parent's, in logical pixels.
    Popup { parent: Option<ObjectId>, x: i32, y: i32, toplevel: u32 },
    Subsurface { parent: ObjectId, x: i32, y: i32 },
    Cursor,
}

#[derive(Default)]
pub struct Pending {
    /// `Some(None)` = a null buffer was attached (unmap).
    pub buffer: Option<Option<WlBuffer>>,
    /// Damage in surface (logical) coordinates.
    pub damage: Vec<(i32, i32, i32, i32)>,
    /// Damage in buffer pixels.
    pub damage_buffer: Vec<(i32, i32, i32, i32)>,
    pub callbacks: Vec<WlCallback>,
    pub scale: Option<i32>,
    pub acquire_fence: Option<OwnedFd>,
    pub release: Option<ZwpLinuxBufferReleaseV1>,
    pub subsurface_position: Option<(i32, i32)>,
}

pub struct Xdg {
    pub surface: XdgSurface,
    /// `set_window_geometry`: the part of the surface that is the window (without shadows).
    pub geometry: Option<(i32, i32, i32, i32)>,
    pub configured: bool,
    pub popup: Option<XdgPopup>,
}

pub struct Surface {
    pub wl: WlSurface,
    pub role: Role,
    pub pending: Pending,
    pub buffer: Option<Attached>,
    pub scale: i32,
    /// `wp_viewport.set_destination`: logical size when it differs from buffer size / scale.
    pub viewport: Option<(i32, i32)>,
    pub callbacks: Vec<WlCallback>,
    /// Subsurfaces above this surface, bottom first.
    pub children: Vec<ObjectId>,
    pub xdg: Option<Xdg>,
    pub fractional: Vec<WpFractionalScaleV1>,
    /// `wl_surface.set_input_region`: `None` = the whole surface, an empty list = no input.
    pub input_region: Option<Vec<(i32, i32, i32, i32)>>,
}

impl Surface {
    pub fn new(wl: WlSurface) -> Surface {
        Surface { wl, role: Role::None, pending: Pending::default(), buffer: None, scale: 1, viewport: None, callbacks: Vec::new(), children: Vec::new(), xdg: None, fractional: Vec::new(), input_region: None }
    }

    /// Whether the surface takes pointer input at a position in its logical pixels.
    pub fn accepts_input(&self, x: f64, y: f64) -> bool {
        match &self.input_region {
            None => true,
            Some(rects) => rects.iter().any(|&(rx, ry, rw, rh)| x >= rx as f64 && y >= ry as f64 && x < (rx + rw) as f64 && y < (ry + rh) as f64),
        }
    }

    /// Whether a `wp_viewport` stretches the buffer instead of merely stating its scale: fewer
    /// buffer pixels than logical ones, or a different factor per axis. Such a surface says
    /// nothing about the window's scale (Wine's 1x1 placeholder under a full-size viewport, a
    /// game rendering at 720p into a 1080p window).
    pub fn stretched(&self) -> bool {
        match (self.buffer_size(), self.viewport) {
            (Some((width, height)), Some((w, h))) if w > 0 && h > 0 => {
                let (sx, sy) = (width as f64 / w as f64, height as f64 / h as f64);
                sx < 0.99 || (sx - sy).abs() > 0.05 * sx.max(sy)
            }
            _ => false,
        }
    }

    pub fn data(&self) -> Option<&BufferData> {
        self.buffer.as_ref().and_then(|attached| attached.wl.data::<BufferData>())
    }

    pub fn pixels(&self) -> Option<&Pixels> {
        self.data().and_then(|data| data.pixels.as_ref())
    }

    /// Buffer size in pixels.
    pub fn buffer_size(&self) -> Option<(u32, u32)> {
        self.data().map(|data| (data.width, data.height))
    }

    /// Size in logical (surface) pixels.
    pub fn logical_size(&self) -> Option<(f64, f64)> {
        let (width, height) = self.buffer_size()?;
        Some(match self.viewport {
            Some((w, h)) if w > 0 && h > 0 => (w as f64, h as f64),
            _ => (width as f64 / self.scale.max(1) as f64, height as f64 / self.scale.max(1) as f64),
        })
    }

    /// Buffer pixels per logical pixel.
    pub fn pixel_scale(&self) -> f64 {
        match (self.buffer_size(), self.logical_size()) {
            (Some((width, _)), Some((logical, _))) if logical > 0.0 => width as f64 / logical,
            _ => self.scale.max(1) as f64,
        }
    }
}

pub struct Toplevel {
    pub id: u32,
    pub root: ObjectId,
    pub xdg: XdgToplevel,
    pub title: String,
    pub app_id: String,
    pub frame: Option<Arc<FrameBuf>>,
    /// Popups of this window, bottom first.
    pub popups: Vec<ObjectId>,
    /// An output is attached: frame callbacks run at display rate.
    pub presenting: bool,
    /// The window's buffer is currently handed to the GPU as it is (no composition).
    pub direct: Option<Direct>,
    /// Directly presented client-buffer frames since the last pixel check, and whether a check
    /// was asked for from outside.
    pub since_check: u64,
    pub check_requested: bool,
    pub mapped: bool,
    /// Size last sent in a configure (logical pixels; 0 = the client chooses).
    pub configured: (u32, u32),
    pub commits: u64,
    pub direct_frames: u64,
    pub composed_frames: u64,
    pub buffer_kind: &'static str,
    /// Buffer pixels per logical pixel, in 1/120, as of the last commit.
    pub scale_120: u32,
}

#[derive(Default)]
pub struct Positioner {
    pub size: (i32, i32),
    pub anchor_rect: (i32, i32, i32, i32),
    pub anchor: u32,
    pub gravity: u32,
    pub offset: (i32, i32),
}

impl Positioner {
    /// Position of the popup's top-left corner relative to the parent's window geometry.
    /// Anchor and gravity use the `xdg_positioner` enums: 0 none, 1 top, 2 bottom, 3 left,
    /// 4 right, 5 top-left, 6 bottom-left, 7 top-right, 8 bottom-right.
    pub fn place(&self) -> (i32, i32) {
        let (ax, ay, aw, ah) = self.anchor_rect;
        let horizontal = |value: u32| match value {
            3 | 5 | 6 => -1,
            4 | 7 | 8 => 1,
            _ => 0,
        };
        let vertical = |value: u32| match value {
            1 | 5 | 7 => -1,
            2 | 6 | 8 => 1,
            _ => 0,
        };
        let anchor_x = match horizontal(self.anchor) {
            -1 => ax,
            1 => ax + aw,
            _ => ax + aw / 2,
        };
        let anchor_y = match vertical(self.anchor) {
            -1 => ay,
            1 => ay + ah,
            _ => ay + ah / 2,
        };
        let x = match horizontal(self.gravity) {
            -1 => anchor_x - self.size.0,
            1 => anchor_x,
            _ => anchor_x - self.size.0 / 2,
        };
        let y = match vertical(self.gravity) {
            -1 => anchor_y - self.size.1,
            1 => anchor_y,
            _ => anchor_y - self.size.1 / 2,
        };
        (x + self.offset.0, y + self.offset.1)
    }
}

/// One drawable of a window, with where it lands in the window's image.
struct Layer {
    surface: ObjectId,
    /// Frame-buffer position of the surface's top-left buffer pixel.
    x: i64,
    y: i64,
    /// Size the surface occupies in the frame buffer: its buffer size, unless a viewport
    /// stretches it (`scaled`).
    w: u32,
    h: u32,
    scaled: bool,
    blend: bool,
}

#[derive(Default)]
pub struct Seat {
    pub pointers: Vec<WlPointer>,
    pub keyboards: Vec<WlKeyboard>,
    /// Surface under the pointer and the pointer position on it (logical).
    pub pointer_focus: Option<ObjectId>,
    pub pointer_at: (u32, f64, f64),
    pub keyboard_focus: Option<ObjectId>,
    /// Window that has the keyboard (the PICO window the user works in).
    pub active: Option<u32>,
    /// Windows that had the keyboard, oldest first; the keyboard returns to the latest one
    /// that still exists when the active window goes away.
    pub focus_history: Vec<u32>,
    pub pressed: Vec<u32>,
    pub mods_depressed: u32,
    pub mods_locked: u32,
    pub scroll: (i32, i32),
}

pub enum Selection {
    Empty,
    /// Text copied on the Android side.
    Host(Arc<String>),
    /// A source owned by a Wayland client.
    Client(WlDataSource),
}

/// User data of a `wl_data_offer`: where its content comes from.
pub enum OfferSource {
    Host(Arc<String>),
    Client(WlDataSource),
}

/// User data of a `wl_data_source`.
#[derive(Default)]
pub struct SourceData {
    pub mimes: std::sync::Mutex<Vec<String>>,
}

pub struct TextInput {
    pub resource: ZwpTextInputV3,
    pub enabled: bool,
    pub pending_enabled: Option<bool>,
    /// Number of `commit` requests received, echoed in `done`.
    pub commits: u32,
}

/// Running totals, readable from any thread.
#[derive(Default)]
pub struct Counters {
    pub clients: std::sync::atomic::AtomicU64,
    pub commits: std::sync::atomic::AtomicU64,
    pub shm_buffers: std::sync::atomic::AtomicU64,
    pub dmabuf_buffers: std::sync::atomic::AtomicU64,
    pub host_dmabuf_buffers: std::sync::atomic::AtomicU64,
    pub foreign_dmabuf_mapped: std::sync::atomic::AtomicU64,
    pub fences_waited: std::sync::atomic::AtomicU64,
    pub host_pools: std::sync::atomic::AtomicU64,
    pub direct_frames: std::sync::atomic::AtomicU64,
    pub composed_frames: std::sync::atomic::AtomicU64,
    pub verified: std::sync::atomic::AtomicU64,
    pub verify_failed: std::sync::atomic::AtomicU64,
    /// Client-allocated dma-bufs accepted for zero-copy presentation, and frames shown that way.
    pub client_dmabuf_buffers: std::sync::atomic::AtomicU64,
    pub client_direct_frames: std::sync::atomic::AtomicU64,
    /// Fences handed to the GPU (not waited for by this thread).
    pub fences_to_gpu: std::sync::atomic::AtomicU64,
    /// Of those, fences exported from the dma-buf itself (a client without explicit sync).
    pub fences_exported: std::sync::atomic::AtomicU64,
    pub client_verified: std::sync::atomic::AtomicU64,
    pub client_verify_failed: std::sync::atomic::AtomicU64,
    /// The last pixel check of a client buffer: (frame, host CPU CRC, host GPU CRC).
    pub client_last_check: std::sync::Mutex<Option<(u64, u32, u32)>>,
    pub relative_motions: std::sync::atomic::AtomicU64,
    pub pointer_locks: std::sync::atomic::AtomicU64,
    pub pointer_unlocks: std::sync::atomic::AtomicU64,
    pub text_commits: std::sync::atomic::AtomicU64,
    pub selections_from_guest: std::sync::atomic::AtomicU64,
    pub selections_from_host: std::sync::atomic::AtomicU64,
    pub protocol_errors: std::sync::atomic::AtomicU64,
}

impl Counters {
    pub fn json(&self) -> serde_json::Value {
        let get = |counter: &std::sync::atomic::AtomicU64| counter.load(std::sync::atomic::Ordering::Relaxed);
        serde_json::json!({
            "clients": get(&self.clients),
            "commits": get(&self.commits),
            "shm_buffers": get(&self.shm_buffers),
            "dmabuf_buffers": get(&self.dmabuf_buffers),
            "host_dmabuf_buffers": get(&self.host_dmabuf_buffers),
            "foreign_dmabuf_mapped": get(&self.foreign_dmabuf_mapped),
            "fences_waited": get(&self.fences_waited),
            "host_pools": get(&self.host_pools),
            "direct_frames": get(&self.direct_frames),
            "composed_frames": get(&self.composed_frames),
            "verified": get(&self.verified),
            "verify_failed": get(&self.verify_failed),
            "client_dmabuf_buffers": get(&self.client_dmabuf_buffers),
            "client_direct_frames": get(&self.client_direct_frames),
            "fences_to_gpu": get(&self.fences_to_gpu),
            "fences_exported": get(&self.fences_exported),
            "client_verified": get(&self.client_verified),
            "client_verify_failed": get(&self.client_verify_failed),
            "client_last_check": self.client_last_check.lock().unwrap().map(|(frame, cpu, gpu)| serde_json::json!({
                "frame": frame, "host_cpu_crc": format!("{cpu:08x}"), "host_gpu_crc": format!("{gpu:08x}"), "match": cpu == gpu,
            })),
            "relative_motions": get(&self.relative_motions),
            "pointer_locks": get(&self.pointer_locks),
            "pointer_unlocks": get(&self.pointer_unlocks),
            "text_commits": get(&self.text_commits),
            "selections_from_guest": get(&self.selections_from_guest),
            "selections_from_host": get(&self.selections_from_host),
            "protocol_errors": get(&self.protocol_errors),
        })
    }
}

pub struct State {
    pub dh: DisplayHandle,
    pub events: Arc<dyn Events>,
    pub start: Instant,
    serial: u32,
    /// Size of the virtual monitor (the desktop tier) and the preferred scale in 1/120.
    pub mode: Mode,
    pub scale_120: u32,
    pub surfaces: HashMap<ObjectId, Surface>,
    pub toplevels: BTreeMap<u32, Toplevel>,
    next_toplevel: u32,
    pub seat: Seat,
    pub outputs: Vec<WlOutput>,
    pub data_devices: Vec<WlDataDevice>,
    pub selection: Selection,
    pub text_inputs: Vec<TextInput>,
    pub keymap: Option<(OwnedFd, u32)>,
    /// Host-allocated dma-bufs by inode.
    pub host_buffers: HashMap<u64, (Arc<HostBuffers>, u32)>,
    /// The format table of `zwp_linux_dmabuf_feedback_v1`, shared with every client.
    pub dmabuf_table: Option<OwnedFd>,
    pub relative_pointers: Vec<ZwpRelativePointerV1>,
    pub constraints: Vec<Constraint>,
    /// The window whose client holds an active pointer lock, as last told to the engine.
    lock_published: Option<u32>,
    /// The user released the pointer (hot key): locks stay off until the next button press.
    pub lock_suspended: bool,
    /// Last absolute pointer position received, to derive relative motion from it.
    last_abs: Option<(u32, f64, f64)>,
    /// Game session: a window that appears takes the main screen from the oldest one.
    pub promote_new: bool,
    /// The window promoted to the main screen, while it is mapped.
    promoted: Option<u32>,
    /// The primary window as last told to the engine.
    primary_published: Option<u32>,
    pub counters: Arc<Counters>,
    last_fast_tick: u64,
    last_slow_tick: u64,
    cursor_serial: u32,
    /// Hot spot given with the last `wl_pointer.set_cursor`.
    pub cursor_hotspot: (u32, u32),
    /// Window ids are also output ids; the engine wants to know when the set changes.
    pub toplevels_dirty: bool,
    /// For helper threads (selection readers) to report back to the compositor thread.
    pub commands: CmdSender,
}

fn clip(x: f64, y: f64, w: f64, h: f64, frame: &FrameBuf) -> Option<Rect> {
    let (left, top) = (x.floor() as i64, y.floor() as i64);
    let (right, bottom) = ((x + w).ceil() as i64, (y + h).ceil() as i64);
    Rect::clipped(left, top, right - left, bottom - top, frame.width, frame.height)
}

impl State {
    pub fn new(dh: DisplayHandle, events: Arc<dyn Events>, commands: CmdSender, counters: Arc<Counters>, mode: Mode, scale_120: u32) -> State {
        State {
            dh,
            events,
            start: Instant::now(),
            serial: 0,
            mode,
            scale_120: scale_120.clamp(60, 480),
            surfaces: HashMap::new(),
            toplevels: BTreeMap::new(),
            next_toplevel: 1,
            seat: Seat::default(),
            outputs: Vec::new(),
            data_devices: Vec::new(),
            selection: Selection::Empty,
            text_inputs: Vec::new(),
            keymap: None,
            host_buffers: HashMap::new(),
            dmabuf_table: None,
            relative_pointers: Vec::new(),
            constraints: Vec::new(),
            lock_published: None,
            lock_suspended: false,
            last_abs: None,
            promote_new: false,
            promoted: None,
            primary_published: None,
            counters,
            last_fast_tick: 0,
            last_slow_tick: 0,
            cursor_serial: 0,
            cursor_hotspot: (0, 0),
            toplevels_dirty: false,
            commands,
        }
    }

    pub fn next_serial(&mut self) -> u32 {
        self.serial = self.serial.wrapping_add(1);
        self.serial
    }

    pub fn now_ms(&self) -> u32 {
        self.start.elapsed().as_millis() as u32
    }

    pub fn now_us(&self) -> u64 {
        self.start.elapsed().as_micros() as u64
    }

    // ---- windows -----------------------------------------------------------------------------------

    pub fn add_toplevel(&mut self, root: ObjectId, xdg: XdgToplevel) -> u32 {
        let id = self.next_toplevel;
        self.next_toplevel += 1;
        self.toplevels.insert(
            id,
            Toplevel {
                id,
                root,
                xdg,
                title: String::new(),
                app_id: String::new(),
                frame: None,
                popups: Vec::new(),
                presenting: false,
                direct: None,
                since_check: 0,
                check_requested: false,
                mapped: false,
                configured: (0, 0),
                commits: 0,
                direct_frames: 0,
                composed_frames: 0,
                buffer_kind: "none",
                scale_120: 120,
            },
        );
        self.toplevels_dirty = true;
        id
    }

    pub fn remove_toplevel(&mut self, id: u32) {
        if let Some(toplevel) = self.toplevels.remove(&id) {
            if toplevel.direct.is_some() {
                self.events.direct_gone(id);
            }
            self.events.window_gone(id);
            self.sync_primary();
            self.update_constraints();
            self.seat.focus_history.retain(|window| *window != id);
            if self.seat.active == Some(id) {
                self.seat.active = None;
                self.set_keyboard_focus(None);
                self.focus_previous();
            }
            self.toplevels_dirty = true;
        }
    }

    /// Gives the keyboard back to the window that had it before the active one went away.
    fn focus_previous(&mut self) {
        let previous = self.seat.focus_history.iter().rev().copied().find(|window| self.toplevels.get(window).map(|toplevel| toplevel.mapped).unwrap_or(false));
        if let Some(window) = previous {
            self.activate(window);
        }
    }

    /// The window a surface belongs to: itself, or through its parents.
    pub fn toplevel_of(&self, surface: &ObjectId) -> Option<u32> {
        let mut at = surface.clone();
        for _ in 0..16 {
            match &self.surfaces.get(&at)?.role {
                Role::Toplevel(id) => return Some(*id),
                Role::Popup { toplevel, .. } => return Some(*toplevel),
                Role::Subsurface { parent, .. } => at = parent.clone(),
                Role::None | Role::Cursor => return None,
            }
        }
        None
    }

    /// The first configure of a window, and every later change of the size the user wants.
    /// `(0, 0)` lets the client choose. The primary window fills the virtual monitor.
    pub fn configure_toplevel(&mut self, id: u32, size: Option<(u32, u32)>) {
        let primary = self.primary() == Some(id) || (self.primary().is_none() && self.toplevels.keys().next() == Some(&id));
        let scale = self.scale_120 as f64 / 120.0;
        let serial = self.next_serial();
        let active = self.seat.active == Some(id) || self.seat.active.is_none();
        let Some(toplevel) = self.toplevels.get_mut(&id) else { return };
        let (width, height) = match size {
            Some(size) => size,
            None if primary => ((self.mode.width as f64 / scale).round() as u32, (self.mode.height as f64 / scale).round() as u32),
            None => toplevel.configured,
        };
        toplevel.configured = (width, height);
        let mut states: Vec<u8> = Vec::new();
        let mut push = |state: xdg_toplevel::State| states.extend_from_slice(&(state as u32).to_ne_bytes());
        if active {
            push(xdg_toplevel::State::Activated);
        }
        if primary {
            // No client-side decoration, no rounded corners: the window is the whole screen.
            push(xdg_toplevel::State::Fullscreen);
        } else if width > 0 && height > 0 {
            // The PICO window around it has its own frame and resize handles.
            for state in [xdg_toplevel::State::TiledLeft, xdg_toplevel::State::TiledRight, xdg_toplevel::State::TiledTop, xdg_toplevel::State::TiledBottom] {
                if toplevel.xdg.version() >= 2 {
                    push(state);
                }
            }
        }
        toplevel.xdg.configure(width as i32, height as i32, states);
        if let Some(xdg) = self.surfaces.get(&toplevel.root).and_then(|surface| surface.xdg.as_ref()) {
            xdg.surface.configure(serial);
        }
    }

    /// The window shown on the main desktop output: the promoted one while it is mapped (game
    /// session), otherwise the oldest mapped one.
    pub fn primary(&self) -> Option<u32> {
        let mapped = |id: &u32| self.toplevels.get(id).map(|toplevel| toplevel.mapped).unwrap_or(false);
        self.promoted.filter(mapped).or_else(|| self.toplevels.values().find(|toplevel| toplevel.mapped).map(|toplevel| toplevel.id))
    }

    /// Tells the engine when the primary window changed and moves the two windows involved to
    /// their new outputs: each is reconfigured (the primary one fills the monitor) and its
    /// buffer is presented again where it now belongs.
    pub fn sync_primary(&mut self) {
        // A promoted window that went away gives the main screen back.
        if let Some(promoted) = self.promoted {
            if !self.toplevels.get(&promoted).map(|toplevel| toplevel.mapped).unwrap_or(false) {
                self.promoted = None;
            }
        }
        let primary = self.primary();
        if primary == self.primary_published {
            return;
        }
        let previous = std::mem::replace(&mut self.primary_published, primary);
        self.events.primary_changed(primary);
        // The first window to appear is composed by the commit that mapped it; only a switch
        // between two windows moves anything.
        if previous.is_none() || primary.is_none() {
            self.toplevels_dirty = true;
            return;
        }
        for id in [previous, primary].into_iter().flatten() {
            if !self.toplevels.contains_key(&id) {
                continue;
            }
            if self.toplevels.get_mut(&id).and_then(|toplevel| toplevel.direct.take()).is_some() {
                self.events.direct_gone(id);
            }
            let size = if primary == Some(id) { None } else { Some((0, 0)) };
            self.configure_toplevel(id, size);
            self.refresh_window(id);
        }
        self.toplevels_dirty = true;
        self.update_constraints();
    }

    /// Switches promotion of new windows (the game session wants it, the desktop does not).
    pub fn set_promote_new(&mut self, on: bool) {
        self.promote_new = on;
        if !on {
            self.promoted = None;
        }
        self.sync_primary();
    }

    pub fn toplevel_infos(&self) -> Vec<ToplevelInfo> {
        let primary = self.primary();
        self.toplevels
            .values()
            .map(|toplevel| {
                let (width, height) = toplevel.frame.as_ref().map(|frame| (frame.width, frame.height)).unwrap_or((0, 0));
                ToplevelInfo {
                    id: toplevel.id,
                    title: toplevel.title.clone(),
                    app_id: toplevel.app_id.clone(),
                    width,
                    height,
                    scale_120: toplevel.scale_120,
                    mapped: toplevel.mapped,
                    primary: primary == Some(toplevel.id),
                    presenting: toplevel.presenting,
                    direct: toplevel.direct.is_some(),
                    buffer: toplevel.buffer_kind,
                    commits: toplevel.commits,
                    direct_frames: toplevel.direct_frames,
                    composed_frames: toplevel.composed_frames,
                    popups: toplevel.popups.len() as u32,
                    active: self.seat.active == Some(toplevel.id),
                    pointer_locked: self.lock_published == Some(toplevel.id),
                }
            })
            .collect()
    }

    // ---- composition -------------------------------------------------------------------------------

    /// Frame-buffer pixels per logical pixel of a window. A well-behaved root surface says it
    /// itself (buffer size over logical size). A root that is only a stretched placeholder says
    /// nothing; then its subsurfaces do, or the scale this compositor asked clients to use.
    pub fn window_scale(&self, root: &Surface) -> f64 {
        if !root.stretched() {
            return root.pixel_scale();
        }
        root.children
            .iter()
            .filter_map(|child| self.surfaces.get(child))
            .filter(|child| child.buffer.is_some() && !child.stretched())
            .map(Surface::pixel_scale)
            .fold(None, |best: Option<f64>, scale| Some(best.map_or(scale, |best| best.max(scale))))
            .unwrap_or(self.scale_120 as f64 / 120.0)
    }

    /// Size a surface occupies in a window's image at `scale`, and whether that is a stretch of
    /// its buffer. One pixel of rounding (fractional scales) is not a stretch.
    fn placed_size(&self, surface: &Surface, scale: f64) -> Option<((u32, u32), bool)> {
        let (width, height) = surface.buffer_size()?;
        let (logical_w, logical_h) = surface.logical_size()?;
        let w = ((logical_w * scale).round() as u32).max(1);
        let h = ((logical_h * scale).round() as u32).max(1);
        if w.abs_diff(width) <= 1 && h.abs_diff(height) <= 1 {
            Some(((width, height), false))
        } else {
            Some(((w, h), true))
        }
    }

    /// Layers of a window, bottom first, with their positions in the window's image.
    fn layers(&self, toplevel: &Toplevel) -> Vec<Layer> {
        let mut layers = Vec::new();
        let Some(root) = self.surfaces.get(&toplevel.root) else { return layers };
        let scale = self.window_scale(root);
        let geometry = |surface: &Surface| surface.xdg.as_ref().and_then(|xdg| xdg.geometry).map(|(x, y, _, _)| (x as f64, y as f64)).unwrap_or((0.0, 0.0));
        // The image's origin is the window geometry's origin, so a shadow margin is cropped.
        let (gx, gy) = geometry(root);
        let root_origin = (-gx * scale, -gy * scale);
        self.push_tree(&mut layers, &toplevel.root, root_origin, scale, false);
        // Window-geometry origin of each popup parent, in frame-buffer pixels.
        let mut geometry_origin: HashMap<ObjectId, (f64, f64)> = HashMap::new();
        geometry_origin.insert(toplevel.root.clone(), (0.0, 0.0));
        for popup in &toplevel.popups {
            let Some(surface) = self.surfaces.get(popup) else { continue };
            let Role::Popup { parent, x, y, .. } = &surface.role else { continue };
            let base = parent.as_ref().and_then(|parent| geometry_origin.get(parent)).copied().unwrap_or((0.0, 0.0));
            let window = (base.0 + *x as f64 * scale, base.1 + *y as f64 * scale);
            geometry_origin.insert(popup.clone(), window);
            let (px, py) = geometry(surface);
            self.push_tree(&mut layers, popup, (window.0 - px * scale, window.1 - py * scale), scale, true);
        }
        layers
    }

    fn push_tree(&self, layers: &mut Vec<Layer>, id: &ObjectId, origin: (f64, f64), scale: f64, blend: bool) {
        let Some(surface) = self.surfaces.get(id) else { return };
        if let Some(((w, h), scaled)) = self.placed_size(surface, scale) {
            layers.push(Layer { surface: id.clone(), x: origin.0.round() as i64, y: origin.1.round() as i64, w, h, scaled, blend });
        }
        for child in &surface.children {
            let Some(Role::Subsurface { x, y, .. }) = self.surfaces.get(child).map(|surface| &surface.role) else { continue };
            self.push_tree(layers, child, (origin.0 + *x as f64 * scale, origin.1 + *y as f64 * scale), scale, true);
        }
    }

    /// Redraws `rect` of a window's image from its layers and reports it as damage.
    fn compose(&mut self, id: u32, rect: Rect) {
        let Some(toplevel) = self.toplevels.get(&id) else { return };
        let Some(frame) = toplevel.frame.clone() else { return };
        let layers = self.layers(toplevel);
        let covered = layers
            .first()
            .map(|layer| layer.x <= rect.x as i64 && layer.y <= rect.y as i64 && layer.x + layer.w as i64 >= rect.right() as i64 && layer.y + layer.h as i64 >= rect.bottom() as i64);
        if covered != Some(true) {
            frame.clear(rect);
        }
        for layer in &layers {
            if let Some(pixels) = self.surfaces.get(&layer.surface).and_then(Surface::pixels) {
                if layer.scaled {
                    frame.draw_scaled(pixels, layer.x, layer.y, layer.w, layer.h, rect);
                } else {
                    frame.draw(pixels, 0, 0, layer.x, layer.y, rect, layer.blend);
                }
            }
        }
        self.events.damage(id, rect);
    }

    pub fn compose_all(&mut self, id: u32) {
        if let Some(bounds) = self.toplevels.get(&id).and_then(|toplevel| toplevel.frame.as_ref()).map(|frame| frame.bounds()) {
            self.compose(id, bounds);
        }
    }

    /// Area of a window's image a surface occupies.
    fn surface_rect(&self, id: u32, surface: &ObjectId) -> Option<Rect> {
        let toplevel = self.toplevels.get(&id)?;
        let frame = toplevel.frame.as_ref()?;
        let layer = self.layers(toplevel).into_iter().find(|layer| &layer.surface == surface)?;
        Rect::clipped(layer.x, layer.y, layer.w as i64, layer.h as i64, frame.width, frame.height)
    }

    /// Size the window's image must have for the root surface's current buffer.
    fn wanted_frame_size(&self, toplevel: &Toplevel) -> Option<(u32, u32)> {
        let root = self.surfaces.get(&toplevel.root)?;
        let scale = self.window_scale(root);
        let ((width, height), _) = self.placed_size(root, scale)?;
        Some(match root.xdg.as_ref().and_then(|xdg| xdg.geometry) {
            Some((x, y, w, h)) if w > 0 && h > 0 => {
                // Never larger than what the buffer has to the right of / below the origin.
                let max_w = (width as f64 - x as f64 * scale).max(1.0);
                let max_h = (height as f64 - y as f64 * scale).max(1.0);
                (((w as f64 * scale).round().min(max_w)) as u32, ((h as f64 * scale).round().min(max_h)) as u32)
            }
            _ => (width, height),
        })
    }

    /// Applies a surface's pending state. This is `wl_surface.commit`.
    pub fn commit(&mut self, id: &ObjectId) {
        self.counters.commits.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let Some(surface) = self.surfaces.get_mut(id) else { return };
        let pending = std::mem::take(&mut surface.pending);
        if let Some(scale) = pending.scale {
            surface.scale = scale.max(1);
        }
        if let (Some(position), Role::Subsurface { x, y, .. }) = (pending.subsurface_position, &mut surface.role) {
            (*x, *y) = position;
        }
        surface.callbacks.extend(pending.callbacks);
        let had_buffer = surface.buffer.is_some();
        let old_size = surface.buffer_size();
        let mut new_buffer = false;
        if let Some(buffer) = pending.buffer {
            // The previous buffer is no longer read: give it back to the client.
            if let Some(old) = surface.buffer.take() {
                if buffer.as_ref() != Some(&old.wl) {
                    old.wl.release();
                }
                if let Some(release) = old.release {
                    release.immediate_release();
                }
            }
            surface.buffer = buffer.map(|wl| Attached { wl, release: pending.release });
            new_buffer = true;
        }
        let role = surface.role.clone();
        let size_changed = surface.buffer_size() != old_size;
        let mapped_changed = had_buffer != surface.buffer.is_some();

        // The client's GPU must have finished the frame before anything samples it. A buffer
        // that goes to the Vulkan presenter as it is takes its fence along: the GPU waits for
        // it and this thread does not. Everything else is read by the CPU, which waits here.
        let mut fence: Option<OwnedFd> = pending.acquire_fence;
        let to_gpu = new_buffer && self.client_direct_candidate(id);
        // A pixel check reads the buffer from both sides, so that frame is waited for here.
        let check = to_gpu && self.check_due(id);
        if to_gpu && !check {
            if fence.is_none() {
                fence = self.surfaces.get(id).and_then(Surface::data).and_then(|data| data.dmabuf.as_ref()).and_then(|dmabuf| dmabuf::export_sync_file(dmabuf.as_fd()));
                if fence.is_some() {
                    self.counters.fences_exported.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                }
            }
        } else {
            let mut waited = false;
            if let Some(fence) = fence.take() {
                waited = super::wait_fd_readable(fence.as_fd(), 100);
            } else if new_buffer {
                if let Some(dmabuf) = self.surfaces.get(id).and_then(Surface::data).and_then(|data| data.dmabuf.as_ref()) {
                    waited = super::wait_fd_readable(dmabuf.as_fd(), 100);
                }
            }
            if waited {
                self.counters.fences_waited.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
            }
        }

        if role == Role::Cursor {
            if new_buffer {
                self.publish_cursor(id);
            }
            return;
        }
        let Some(toplevel_id) = self.toplevel_of(id) else { return };

        if let Role::Toplevel(_) = role {
            let xdg_configured = self.surfaces.get(id).and_then(|surface| surface.xdg.as_ref()).map(|xdg| xdg.configured).unwrap_or(false);
            if !xdg_configured {
                // The initial commit: answer with the first configure.
                if let Some(xdg) = self.surfaces.get_mut(id).and_then(|surface| surface.xdg.as_mut()) {
                    xdg.configured = true;
                }
                self.configure_toplevel(toplevel_id, None);
                return;
            }
        }
        if let Role::Popup { .. } = role {
            let configured = self.surfaces.get(id).and_then(|surface| surface.xdg.as_ref()).map(|xdg| xdg.configured).unwrap_or(true);
            if !configured {
                self.configure_popup(id);
            }
        }

        // The root surface decides the size of the window's image.
        let root = self.toplevels.get(&toplevel_id).map(|toplevel| &toplevel.root == id).unwrap_or(false);
        let mut full = size_changed || mapped_changed;
        let mut became_mapped = false;
        if root {
            let toplevel = self.toplevels.get(&toplevel_id).unwrap();
            let wanted = self.wanted_frame_size(toplevel);
            let current = toplevel.frame.as_ref().map(|frame| (frame.width, frame.height));
            let was_mapped = toplevel.mapped;
            let kind = match self.surfaces.get(id).and_then(Surface::data) {
                Some(data) if data.host.is_some() => "host-dmabuf",
                Some(data) if data.client.is_some() && self.events.client_dmabuf_direct() => "client-dmabuf",
                Some(data) if data.dmabuf.is_some() => "dmabuf-mapped",
                Some(_) => "shm",
                None => "none",
            };
            let scale_120 = self.surfaces.get(id).map(|surface| (self.window_scale(surface) * 120.0).round() as u32).unwrap_or(120);
            // While a subsurface is what is on screen (a game under Wine), the window's buffer
            // kind is that subsurface's, not the placeholder's underneath.
            let root_is_client = self.surfaces.get(id).and_then(Surface::data).map(|data| data.client.is_some()).unwrap_or(false);
            let toplevel = self.toplevels.get_mut(&toplevel_id).unwrap();
            let kind = if matches!(toplevel.direct, Some(Direct::Client(_))) && !root_is_client { toplevel.buffer_kind } else { kind };
            toplevel.commits += 1;
            if toplevel.buffer_kind != kind || toplevel.scale_120 != scale_120 {
                self.toplevels_dirty = true;
            }
            toplevel.buffer_kind = kind;
            toplevel.scale_120 = scale_120;
            toplevel.mapped = wanted.is_some();
            if was_mapped != toplevel.mapped {
                self.toplevels_dirty = true;
            }
            became_mapped = !was_mapped && toplevel.mapped;
            match wanted {
                Some((width, height)) if current != Some((width, height)) => {
                    let frame = Arc::new(FrameBuf::new(width, height));
                    toplevel.frame = Some(frame.clone());
                    if toplevel.direct.take().is_some() {
                        self.events.direct_gone(toplevel_id);
                    }
                    self.events.window_frame(toplevel_id, frame);
                    self.toplevels_dirty = true;
                    full = true;
                }
                None => {
                    if toplevel.direct.take().is_some() {
                        self.events.direct_gone(toplevel_id);
                    }
                    if toplevel.frame.take().is_some() {
                        self.events.window_gone(toplevel_id);
                    }
                    if was_mapped && self.seat.active == Some(toplevel_id) {
                        self.seat.active = None;
                        self.set_keyboard_focus(None);
                        self.focus_previous();
                    }
                    return;
                }
                _ => {}
            }
        }
        // A window that appears gets the keyboard, as on any desktop: the user just opened it.
        // (Clipboard tools rely on this too: they map a tiny window to be allowed to copy.)
        if became_mapped {
            // In the game session the window that just appeared is the game: it gets the main
            // screen. The X11 desktop of Xwayland (Steam's own interface) is never promoted over
            // a game, only shown when nothing else is.
            let xwayland = self.toplevels.get(&toplevel_id).map(|toplevel| toplevel.app_id == "org.freedesktop.Xwayland").unwrap_or(false);
            if self.promote_new && !xwayland && self.toplevels.len() > 1 {
                self.promoted = Some(toplevel_id);
            }
            self.activate(toplevel_id);
        }
        if root {
            self.sync_primary();
        }

        // Zero copy: a buffer that alone is the window's image goes to the GPU as it is, whether
        // the host allocated it (any presenter) or the client did (Vulkan presenter). That
        // buffer is the root's, or a subsurface's covering the whole window.
        if self.try_direct(toplevel_id, id, new_buffer, &mut fence) {
            if check {
                self.check_client_buffer(toplevel_id, id);
            }
            return;
        }
        // Not presented directly after all: the CPU reads the buffer, so the wait is here.
        if let Some(fence) = fence.take() {
            if super::wait_fd_readable(fence.as_fd(), 100) {
                self.counters.fences_waited.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
            }
        }

        if full {
            self.compose_all(toplevel_id);
            self.count_composed(toplevel_id);
            return;
        }
        let Some(toplevel) = self.toplevels.get(&toplevel_id) else { return };
        let Some(frame) = toplevel.frame.clone() else { return };
        let Some(layer) = self.layers(toplevel).into_iter().find(|layer| &layer.surface == id) else { return };
        let scale = self.surfaces.get(&toplevel.root).map(|root| self.window_scale(root)).unwrap_or(1.0);
        let mut rects: Vec<Rect> = Vec::new();
        if layer.scaled {
            // Damage of a stretched buffer is not mapped back: the surface is redrawn whole.
            if !pending.damage_buffer.is_empty() || !pending.damage.is_empty() || new_buffer {
                rects.extend(clip(layer.x as f64, layer.y as f64, layer.w as f64, layer.h as f64, &frame));
            }
        } else {
            for (x, y, w, h) in pending.damage_buffer {
                rects.extend(clip(layer.x as f64 + x as f64, layer.y as f64 + y as f64, w as f64, h as f64, &frame));
            }
            for (x, y, w, h) in pending.damage {
                rects.extend(clip(layer.x as f64 + x as f64 * scale, layer.y as f64 + y as f64 * scale, w as f64 * scale, h as f64 * scale, &frame));
            }
        }
        if rects.is_empty() {
            return;
        }
        // Many small rectangles cost more to track than to redraw their union.
        if rects.len() > 8 {
            let union = rects.iter().skip(1).fold(rects[0], |acc, rect| acc.union(rect));
            rects = vec![union];
        }
        for rect in rects {
            self.compose(toplevel_id, rect);
        }
        self.count_composed(toplevel_id);
    }

    fn count_composed(&mut self, id: u32) {
        self.counters.composed_frames.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        if let Some(toplevel) = self.toplevels.get_mut(&id) {
            toplevel.composed_frames += 1;
        }
    }

    /// The surface whose buffer alone is the window's image, if there is one: the topmost
    /// layer, covering the whole image, with no popup open. For most clients that is a lone
    /// root surface; for a game under Wine it is the subsurface the game renders to, over a
    /// placeholder root. A buffer of another size than the image is fine: the GPU scales it.
    fn scanout_surface(&self, toplevel: &Toplevel) -> Option<ObjectId> {
        if !toplevel.presenting || !toplevel.popups.is_empty() {
            return None;
        }
        let frame = toplevel.frame.as_ref()?;
        let layers = self.layers(toplevel);
        let top = layers.last()?;
        (top.x == 0 && top.y == 0 && top.w == frame.width && top.h == frame.height).then(|| top.surface.clone())
    }

    /// Whether a commit of `surface` would hand a client-allocated buffer to the GPU directly.
    fn client_direct_candidate(&self, surface: &ObjectId) -> bool {
        let Some(toplevel) = self.toplevel_of(surface).and_then(|id| self.toplevels.get(&id)) else { return false };
        let client = self.surfaces.get(surface).and_then(Surface::data).map(|data| data.client.is_some()).unwrap_or(false);
        client && self.events.client_dmabuf_direct() && self.scanout_surface(toplevel).as_ref() == Some(surface)
    }

    /// Whether the next directly presented client buffer of the window is to be pixel-checked:
    /// early (the second and the thirtieth frame), then every 600 frames, and on request.
    fn check_due(&self, surface: &ObjectId) -> bool {
        let Some(toplevel) = self.toplevel_of(surface).and_then(|id| self.toplevels.get(&id)) else { return false };
        toplevel.check_requested || matches!(toplevel.direct_frames, 1 | 29) || toplevel.since_check >= 600
    }

    /// Compares the client buffer on screen as the host CPU reads it with what the host GPU
    /// samples from it. Equal values prove the zero-copy path shows the client's pixels.
    fn check_client_buffer(&mut self, id: u32, root: &ObjectId) {
        let frame = self.toplevels.get(&id).map(|toplevel| toplevel.direct_frames).unwrap_or(0);
        let cpu = self.surfaces.get(root).and_then(Surface::pixels).map(|pixels| {
            let order = if pixels.format.red_first() { crate::png::ByteOrder::Rgba } else { crate::png::ByteOrder::Bgra };
            crate::png::crc32_rgb(&pixels.mapping.bytes()[pixels.offset..], pixels.width, pixels.height, pixels.stride, order)
        });
        let key = self.surfaces.get(root).and_then(Surface::data).and_then(|data| data.client.as_ref()).map(|buffer| buffer.key);
        let gpu = self.events.verify_client_dmabuf(id);
        if let Some(toplevel) = self.toplevels.get_mut(&id) {
            toplevel.since_check = 0;
            toplevel.check_requested = false;
        }
        let (Some(cpu), Some(key), Some((gpu_key, gpu))) = (cpu, key, gpu) else { return };
        if gpu_key != key {
            // The output moved on to a newer buffer in between; this check says nothing.
            return;
        }
        *self.counters.client_last_check.lock().unwrap() = Some((frame, cpu, gpu));
        let counter = if cpu == gpu { &self.counters.client_verified } else { &self.counters.client_verify_failed };
        counter.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        super::log(&format!("wayland: client dma-buf pixel check, window {id} frame {frame}: host-cpu {cpu:08x} host-gpu {gpu:08x} -> {}", if cpu == gpu { "MATCH" } else { "MISMATCH" }));
    }

    /// Asks for a pixel check of the window's next directly presented client buffer.
    pub fn request_check(&mut self, id: u32) {
        if let Some(toplevel) = self.toplevels.get_mut(&id) {
            toplevel.check_requested = true;
        }
    }

    /// Presents the window's scanout buffer directly when there is one (see `scanout_surface`).
    /// `committed` is the surface whose commit asks; `new_buffer` whether that commit attached a
    /// buffer. Returns whether the window is presented directly: nothing is composed then.
    /// `fence` is taken when the buffer goes to a presenter that waits for it on the GPU.
    fn try_direct(&mut self, id: u32, committed: &ObjectId, new_buffer: bool, fence: &mut Option<OwnedFd>) -> bool {
        let Some(toplevel) = self.toplevels.get(&id) else { return false };
        let Some(frame) = toplevel.frame.as_ref() else { return false };
        let target = self.scanout_surface(toplevel);
        let surface = target.as_ref().and_then(|target| self.surfaces.get(target));
        // Only the scanout surface's own commit brings a new frame.
        let new_buffer = new_buffer && target.as_ref() == Some(committed);
        // Host-allocated sets are presented unscaled and only from the root surface.
        let host = surface
            .filter(|_| target.as_ref() == Some(&toplevel.root))
            .and_then(|surface| surface.data())
            .and_then(|data| data.host.clone())
            .filter(|(set, _)| set.width == frame.width && set.height == frame.height);
        let client = surface.and_then(|surface| surface.data()).and_then(|data| data.client.clone()).filter(|_| host.is_none() && self.events.client_dmabuf_direct());
        let was_direct = toplevel.direct;
        if let Some((set, index)) = host {
            if !matches!(was_direct, Some(Direct::Host(current, _)) if current == set.id) {
                self.events.direct_buffers(id, set.clone());
            }
            if new_buffer || was_direct != Some(Direct::Host(set.id, index)) {
                self.events.direct_flip(id, index, Rect::new(0, 0, set.width, set.height));
                self.counters.direct_frames.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
            }
            let toplevel = self.toplevels.get_mut(&id).unwrap();
            if toplevel.direct.is_none() {
                self.toplevels_dirty = true;
            }
            toplevel.direct = Some(Direct::Host(set.id, index));
            if new_buffer {
                toplevel.direct_frames += 1;
            }
            return true;
        }
        if let Some(buffer) = client {
            if new_buffer || was_direct != Some(Direct::Client(buffer.key)) {
                let fence = fence.take();
                if fence.is_some() {
                    self.counters.fences_to_gpu.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                }
                let damage = Rect::new(0, 0, buffer.width, buffer.height);
                self.events.client_dmabuf_flip(id, buffer.clone(), fence, damage);
                self.counters.direct_frames.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                self.counters.client_direct_frames.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
            }
            let toplevel = self.toplevels.get_mut(&id).unwrap();
            if toplevel.direct.is_none() || toplevel.buffer_kind != "client-dmabuf" {
                self.toplevels_dirty = true;
            }
            toplevel.buffer_kind = "client-dmabuf";
            toplevel.direct = Some(Direct::Client(buffer.key));
            if new_buffer {
                toplevel.direct_frames += 1;
                toplevel.since_check += 1;
            }
            return true;
        }
        if was_direct.is_some() {
            // Back to the composed image (a menu opened, or the output went away).
            self.toplevels.get_mut(&id).unwrap().direct = None;
            self.toplevels_dirty = true;
            self.events.direct_gone(id);
            self.compose_all(id);
        }
        false
    }

    /// Re-evaluates direct presentation after something other than a commit changed
    /// (a popup appeared, the output was attached or detached).
    pub fn refresh_window(&mut self, id: u32) {
        let Some(root) = self.toplevels.get(&id).map(|toplevel| toplevel.root.clone()) else { return };
        if !self.try_direct(id, &root, false, &mut None) {
            self.compose_all(id);
        }
    }

    pub fn configure_popup(&mut self, id: &ObjectId) {
        let serial = self.next_serial();
        let Some(surface) = self.surfaces.get_mut(id) else { return };
        let Role::Popup { x, y, .. } = surface.role else { return };
        let Some(xdg) = surface.xdg.as_mut() else { return };
        let Some(popup) = xdg.popup.as_ref() else { return };
        let (width, height) = xdg.geometry.map(|(_, _, w, h)| (w, h)).unwrap_or((0, 0));
        popup.configure(x, y, width, height);
        xdg.surface.configure(serial);
        xdg.configured = true;
    }

    /// Forgets a surface (destroyed, or its role object went away) and repairs the image.
    pub fn unmap_surface(&mut self, id: &ObjectId) {
        let toplevel = self.toplevel_of(id);
        let rect = toplevel.and_then(|toplevel| self.surface_rect(toplevel, id));
        if self.seat.pointer_focus.as_ref() == Some(id) {
            self.seat.pointer_focus = None;
        }
        if self.seat.keyboard_focus.as_ref() == Some(id) {
            self.seat.keyboard_focus = None;
        }
        self.update_constraints();
        for other in self.toplevels.values_mut() {
            let before = other.popups.len();
            other.popups.retain(|popup| popup != id);
            if other.popups.len() != before {
                self.toplevels_dirty = true;
            }
        }
        for surface in self.surfaces.values_mut() {
            surface.children.retain(|child| child != id);
        }
        if let Some(surface) = self.surfaces.get_mut(id) {
            if let Some(buffer) = surface.buffer.take() {
                buffer.wl.release();
            }
            if matches!(surface.role, Role::Popup { .. } | Role::Subsurface { .. }) {
                surface.role = Role::None;
            }
        }
        if let (Some(toplevel), Some(rect)) = (toplevel, rect) {
            if self.toplevels.contains_key(&toplevel) {
                self.compose(toplevel, rect);
                self.refresh_direct_only(toplevel);
            }
        }
    }

    fn refresh_direct_only(&mut self, id: u32) {
        if let Some(root) = self.toplevels.get(&id).map(|toplevel| toplevel.root.clone()) {
            self.try_direct(id, &root, false, &mut None);
        }
    }

    // ---- frame callbacks ---------------------------------------------------------------------------

    /// Microseconds until the next frame-callback tick is due, if any callback is waiting.
    pub fn next_tick_in(&self) -> Option<u64> {
        let now = self.now_us();
        let mut wait: Option<u64> = None;
        for (id, surface) in &self.surfaces {
            if surface.callbacks.is_empty() {
                continue;
            }
            let fast = self.toplevel_of(id).and_then(|toplevel| self.toplevels.get(&toplevel)).map(|toplevel| toplevel.presenting).unwrap_or(false);
            let (last, period) = if fast { (self.last_fast_tick, FAST_TICK_US) } else { (self.last_slow_tick, SLOW_TICK_US) };
            let left = (last + period).saturating_sub(now);
            wait = Some(wait.map_or(left, |current| current.min(left)));
        }
        wait
    }

    /// Answers the frame callbacks that are due.
    pub fn tick(&mut self) {
        let now = self.now_us();
        let fast_due = now >= self.last_fast_tick + FAST_TICK_US;
        let slow_due = now >= self.last_slow_tick + SLOW_TICK_US;
        if !fast_due && !slow_due {
            return;
        }
        let time = self.now_ms();
        let ids: Vec<ObjectId> = self.surfaces.iter().filter(|(_, surface)| !surface.callbacks.is_empty()).map(|(id, _)| id.clone()).collect();
        let (mut fired_fast, mut fired_slow) = (false, false);
        for id in ids {
            let fast = self.toplevel_of(&id).and_then(|toplevel| self.toplevels.get(&toplevel)).map(|toplevel| toplevel.presenting).unwrap_or(false);
            if (fast && !fast_due) || (!fast && !slow_due) {
                continue;
            }
            if fast {
                fired_fast = true;
            } else {
                fired_slow = true;
            }
            if let Some(surface) = self.surfaces.get_mut(&id) {
                for callback in surface.callbacks.drain(..) {
                    callback.done(time);
                }
            }
        }
        if fast_due && (fired_fast || self.last_fast_tick == 0) {
            self.last_fast_tick = now;
        } else if fast_due {
            // Nothing was waiting: the next callback is answered one period after it arrives.
            self.last_fast_tick = now.saturating_sub(FAST_TICK_US);
        }
        if slow_due && fired_slow {
            self.last_slow_tick = now;
        } else if slow_due {
            self.last_slow_tick = now.saturating_sub(SLOW_TICK_US);
        }
    }

    // ---- pointer -----------------------------------------------------------------------------------

    /// Topmost surface of a window at an image position, with the position on that surface in
    /// logical pixels.
    fn surface_at(&self, id: u32, x: f64, y: f64) -> Option<(ObjectId, f64, f64)> {
        let toplevel = self.toplevels.get(&id)?;
        let scale = self.surfaces.get(&toplevel.root).map(|root| self.window_scale(root)).unwrap_or(1.0);
        let layers = self.layers(toplevel);
        for layer in layers.iter().rev() {
            let (lx, ly) = (x - layer.x as f64, y - layer.y as f64);
            let accepts = self.surfaces.get(&layer.surface).map(|surface| surface.accepts_input(lx / scale, ly / scale)).unwrap_or(false);
            if accepts && lx >= 0.0 && ly >= 0.0 && lx < layer.w as f64 && ly < layer.h as f64 {
                return Some((layer.surface.clone(), lx / scale, ly / scale));
            }
        }
        // Outside every layer (a shadow margin, or nothing mapped yet): the root still gets it.
        let root_layer = layers.first()?;
        Some((root_layer.surface.clone(), (x - root_layer.x as f64) / scale, (y - root_layer.y as f64) / scale))
    }

    fn pointers_of(&self, surface: &ObjectId) -> Vec<WlPointer> {
        let client = self.surfaces.get(surface).and_then(|surface| surface.wl.client()).map(|client| client.id());
        self.seat.pointers.iter().filter(|pointer| pointer.is_alive() && pointer.client().map(|c| c.id()) == client).cloned().collect()
    }

    fn keyboards_of(&self, surface: &ObjectId) -> Vec<WlKeyboard> {
        let client = self.surfaces.get(surface).and_then(|surface| surface.wl.client()).map(|client| client.id());
        self.seat.keyboards.iter().filter(|keyboard| keyboard.is_alive() && keyboard.client().map(|c| c.id()) == client).cloned().collect()
    }

    fn pointer_frame(pointers: &[WlPointer]) {
        for pointer in pointers {
            if pointer.version() >= 5 {
                pointer.frame();
            }
        }
    }

    fn pointer_motion(&mut self, window: u32, x: f64, y: f64) {
        let target = self.surface_at(window, x, y);
        let time = self.now_ms();
        let focus = target.as_ref().map(|(surface, _, _)| surface.clone());
        if focus != self.seat.pointer_focus {
            if let Some(old) = self.seat.pointer_focus.take() {
                let serial = self.next_serial();
                let pointers = self.pointers_of(&old);
                if let Some(surface) = self.surfaces.get(&old) {
                    for pointer in &pointers {
                        pointer.leave(serial, &surface.wl);
                    }
                }
                Self::pointer_frame(&pointers);
            }
            if let Some((surface_id, sx, sy)) = &target {
                let serial = self.next_serial();
                let pointers = self.pointers_of(surface_id);
                if let Some(surface) = self.surfaces.get(surface_id) {
                    for pointer in &pointers {
                        pointer.enter(serial, &surface.wl, *sx, *sy);
                    }
                }
                Self::pointer_frame(&pointers);
                self.seat.pointer_focus = Some(surface_id.clone());
            }
            self.update_constraints();
        }
        if let Some((surface_id, sx, sy)) = target {
            self.seat.pointer_at = (window, x, y);
            let pointers = self.pointers_of(&surface_id);
            for pointer in &pointers {
                pointer.motion(time, sx, sy);
            }
            Self::pointer_frame(&pointers);
        }
    }

    /// Input of one PICO window. `window` is the window id the events were pushed for.
    pub fn input(&mut self, window: u32, events: &[InputEvent]) {
        let Some(window) = (if self.toplevels.contains_key(&window) { Some(window) } else { self.primary() }) else { return };
        for event in events {
            let Some(kind) = EventKind::from_u16(event.kind) else { continue };
            match kind {
                EventKind::PointerAbs => {
                    let (x, y) = (event.a as f64, event.b as f64);
                    // An absolute position also is a motion: clients that asked for relative
                    // motion get the difference (mouse look works until the window's edge even
                    // when Android gives the app no pointer capture).
                    if let Some((last_window, last_x, last_y)) = self.last_abs.replace((window, x, y)) {
                        if last_window == window && (last_x != x || last_y != y) {
                            self.relative_motion(x - last_x, y - last_y);
                        }
                    }
                    if !self.pointer_locked() {
                        self.pointer_motion(window, x, y);
                    }
                }
                EventKind::PointerRel => {
                    let (dx, dy) = (event.a as f64, event.b as f64);
                    self.last_abs = None;
                    self.relative_motion(dx, dy);
                    // A locked pointer does not move; an unlocked one follows, inside the window.
                    if !self.pointer_locked() {
                        let (_, x, y) = self.seat.pointer_at;
                        let (max_x, max_y) = self.toplevels.get(&window).and_then(|toplevel| toplevel.frame.as_ref()).map(|frame| (frame.width as f64 - 1.0, frame.height as f64 - 1.0)).unwrap_or((f64::MAX, f64::MAX));
                        self.pointer_motion(window, (x + dx).clamp(0.0, max_x.max(0.0)), (y + dy).clamp(0.0, max_y.max(0.0)));
                    }
                }
                EventKind::PointerCapture => {
                    // The user gave the pointer back (hot key, or the window lost focus): the
                    // client is told its lock ended, and may have it again on the next click.
                    if event.c == 0 && self.pointer_locked() {
                        self.lock_suspended = true;
                        self.update_constraints();
                    }
                }
                // Gamepads do not belong to a window; the engine routes them to the pad bridge.
                EventKind::GamepadButton | EventKind::GamepadAxis | EventKind::GamepadDevice => {}
                EventKind::Button => {
                    // Linux input codes for the Android button bits.
                    let code = match event.a {
                        1 => 0x110,
                        2 => 0x111,
                        4 => 0x112,
                        8 => 0x116,
                        16 => 0x115,
                        _ => continue,
                    };
                    if event.c != 0 && self.seat.active != Some(window) {
                        self.activate(window);
                    }
                    if event.c != 0 {
                        self.dismiss_popups_outside(window);
                        if self.lock_suspended {
                            // A click into the window gives a persistent lock back to its client.
                            self.lock_suspended = false;
                            self.update_constraints();
                        }
                    }
                    let Some(focus) = self.seat.pointer_focus.clone() else { continue };
                    let (serial, time) = (self.next_serial(), self.now_ms());
                    let pointers = self.pointers_of(&focus);
                    let state = if event.c != 0 { wl_pointer::ButtonState::Pressed } else { wl_pointer::ButtonState::Released };
                    for pointer in &pointers {
                        pointer.button(serial, time, code, state);
                    }
                    Self::pointer_frame(&pointers);
                }
                EventKind::Scroll => {
                    let Some(focus) = self.seat.pointer_focus.clone() else { continue };
                    let time = self.now_ms();
                    let pointers = self.pointers_of(&focus);
                    // The channel carries 120 units per wheel detent; Wayland scrolls 15 logical
                    // pixels per detent, positive = down / right.
                    for (axis, units) in [(wl_pointer::Axis::HorizontalScroll, event.a), (wl_pointer::Axis::VerticalScroll, -event.b)] {
                        if units == 0 {
                            continue;
                        }
                        for pointer in &pointers {
                            if pointer.version() >= 5 {
                                pointer.axis_source(wl_pointer::AxisSource::Wheel);
                            }
                            if pointer.version() >= 8 {
                                pointer.axis_value120(axis, units);
                            } else if pointer.version() >= 5 {
                                let clicks = keymap::scroll_clicks(if axis == wl_pointer::Axis::VerticalScroll { &mut self.seat.scroll.1 } else { &mut self.seat.scroll.0 }, units);
                                if clicks != 0 {
                                    pointer.axis_discrete(axis, clicks);
                                }
                            }
                            pointer.axis(time, axis, units as f64 * 15.0 / 120.0);
                        }
                    }
                    Self::pointer_frame(&pointers);
                }
                EventKind::Key => self.key(event.a as u32, event.b as u32, event.c != 0),
            }
        }
    }

    // ---- relative pointer and pointer constraints ---------------------------------------------------

    /// Sends a relative motion to the client under the pointer (`zwp_relative_pointer_v1`).
    fn relative_motion(&mut self, dx: f64, dy: f64) {
        let Some(focus) = self.seat.pointer_focus.clone() else { return };
        let client = self.surfaces.get(&focus).and_then(|surface| surface.wl.client()).map(|client| client.id());
        self.relative_pointers.retain(Resource::is_alive);
        let targets: Vec<ZwpRelativePointerV1> = self.relative_pointers.iter().filter(|pointer| pointer.client().map(|c| c.id()) == client).cloned().collect();
        if targets.is_empty() {
            return;
        }
        let micros = self.now_us();
        for pointer in &targets {
            // The same value accelerated and unaccelerated: no pointer acceleration is applied
            // on this side, the motion is what the mouse reported.
            pointer.relative_motion((micros >> 32) as u32, micros as u32, dx, dy, dx, dy);
        }
        Self::pointer_frame(&self.pointers_of(&focus));
        self.counters.relative_motions.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    }

    /// True while a client holds an active `zwp_locked_pointer_v1`.
    pub fn pointer_locked(&self) -> bool {
        self.constraints.iter().any(|constraint| constraint.active && constraint.is_lock())
    }

    /// Activates and deactivates constraints after anything they depend on changed: the pointer
    /// focus, the active window, a constraint being created or destroyed, the user's release.
    /// A constraint is active while its surface has the pointer and its window the keyboard.
    pub fn update_constraints(&mut self) {
        self.constraints.retain(Constraint::is_alive);
        let focus = self.seat.pointer_focus.clone();
        let active_window = self.seat.active;
        let mut changes: Vec<(usize, bool)> = Vec::new();
        for (index, constraint) in self.constraints.iter().enumerate() {
            let window = self.toplevel_of(&constraint.surface);
            let wanted = !constraint.spent && !self.lock_suspended && focus.as_ref() == Some(&constraint.surface) && window.is_some() && window == active_window;
            if wanted != constraint.active {
                changes.push((index, wanted));
            }
        }
        for (index, active) in changes {
            let constraint = &mut self.constraints[index];
            constraint.active = active;
            match (&constraint.kind, active) {
                (ConstraintKind::Locked(resource), true) => resource.locked(),
                (ConstraintKind::Locked(resource), false) => resource.unlocked(),
                (ConstraintKind::Confined(resource), true) => resource.confined(),
                (ConstraintKind::Confined(resource), false) => resource.unconfined(),
            }
            if !active && !constraint.persistent {
                constraint.spent = true;
            }
            let counter = if active { &self.counters.pointer_locks } else { &self.counters.pointer_unlocks };
            counter.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        }
        // Tell the engine which window wants the pointer captured (the UI process answers with
        // Android pointer capture, so the mouse can turn the camera past the window's edge).
        let locked = self.constraints.iter().find(|constraint| constraint.active && constraint.is_lock()).and_then(|constraint| self.toplevel_of(&constraint.surface));
        if locked != self.lock_published {
            self.lock_published = locked;
            // Output 0 shows the primary window, whatever its id.
            let output = locked.map(|window| if self.primary() == Some(window) { 0 } else { window });
            self.events.pointer_lock(output);
            self.toplevels_dirty = true;
        }
    }

    /// A press outside every popup of the window closes them, as a seat grab would.
    fn dismiss_popups_outside(&mut self, window: u32) {
        let Some(toplevel) = self.toplevels.get(&window) else { return };
        if toplevel.popups.is_empty() {
            return;
        }
        let over_popup = self.seat.pointer_focus.as_ref().map(|focus| self.popup_root_of(focus).is_some()).unwrap_or(false);
        if over_popup {
            return;
        }
        let popups: Vec<ObjectId> = toplevel.popups.iter().rev().cloned().collect();
        for popup in popups {
            if let Some(resource) = self.surfaces.get(&popup).and_then(|surface| surface.xdg.as_ref()).and_then(|xdg| xdg.popup.clone()) {
                resource.popup_done();
            }
        }
    }

    /// The popup a surface belongs to (itself, or through subsurface parents).
    fn popup_root_of(&self, surface: &ObjectId) -> Option<ObjectId> {
        let mut at = surface.clone();
        for _ in 0..16 {
            match &self.surfaces.get(&at)?.role {
                Role::Popup { .. } => return Some(at),
                Role::Subsurface { parent, .. } => at = parent.clone(),
                _ => return None,
            }
        }
        None
    }

    // ---- keyboard ----------------------------------------------------------------------------------

    /// Gives the keyboard to a window (the user works in its PICO window).
    pub fn activate(&mut self, window: u32) {
        if !self.toplevels.contains_key(&window) {
            return;
        }
        let previous = self.seat.active.replace(window);
        self.seat.focus_history.retain(|other| *other != window);
        self.seat.focus_history.push(window);
        let root = self.toplevels.get(&window).map(|toplevel| toplevel.root.clone());
        self.set_keyboard_focus(root);
        if previous != Some(window) {
            if let Some(previous) = previous {
                let size = self.toplevels.get(&previous).map(|toplevel| toplevel.configured);
                self.configure_toplevel(previous, size);
            }
            let size = self.toplevels.get(&window).map(|toplevel| toplevel.configured);
            self.configure_toplevel(window, size);
            self.toplevels_dirty = true;
        }
        self.update_constraints();
    }

    pub fn set_keyboard_focus(&mut self, focus: Option<ObjectId>) {
        if focus == self.seat.keyboard_focus {
            return;
        }
        if let Some(old) = self.seat.keyboard_focus.take() {
            let serial = self.next_serial();
            if let Some(surface) = self.surfaces.get(&old) {
                for keyboard in self.keyboards_of(&old) {
                    keyboard.leave(serial, &surface.wl);
                }
                let client = surface.wl.client().map(|client| client.id());
                for input in self.text_inputs.iter().filter(|input| input.resource.is_alive() && input.resource.client().map(|c| c.id()) == client) {
                    input.resource.leave(&surface.wl);
                }
            }
        }
        self.seat.pressed.clear();
        self.seat.keyboard_focus = focus.clone();
        if let Some(new) = focus {
            let serial = self.next_serial();
            let mods_serial = self.next_serial();
            if let Some(surface) = self.surfaces.get(&new) {
                for keyboard in self.keyboards_of(&new) {
                    keyboard.enter(serial, &surface.wl, Vec::new());
                    keyboard.modifiers(mods_serial, self.seat.mods_depressed, 0, self.seat.mods_locked, 0);
                }
                let client = surface.wl.client().map(|client| client.id());
                for input in self.text_inputs.iter().filter(|input| input.resource.is_alive() && input.resource.client().map(|c| c.id()) == client) {
                    input.resource.enter(&surface.wl);
                }
            }
            self.offer_selection_to_focus();
        }
        self.report_text_input();
    }

    /// Modifier bits of the standard `evdev` keymap for a key code, and whether the key locks.
    fn modifier_of(evdev: u32) -> Option<(u32, bool)> {
        match evdev {
            42 | 54 => Some((1 << 0, false)),   // Shift
            58 => Some((1 << 1, true)),         // Caps Lock
            29 | 97 => Some((1 << 2, false)),   // Control
            56 | 100 => Some((1 << 3, false)),  // Alt (Mod1)
            69 => Some((1 << 4, true)),         // Num Lock (Mod2)
            125 | 126 => Some((1 << 6, false)), // Super (Mod4)
            _ => None,
        }
    }

    fn key(&mut self, scan_code: u32, android_key_code: u32, pressed: bool) {
        // Hardware keys carry their Linux code; injected ones are looked up by Android key code.
        let Some(evdev) = (if scan_code != 0 { Some(scan_code) } else { keymap::evdev_from_android(android_key_code) }) else { return };
        if pressed {
            if self.seat.pressed.contains(&evdev) {
                return;
            }
            self.seat.pressed.push(evdev);
        } else {
            self.seat.pressed.retain(|code| *code != evdev);
        }
        let mut mods_changed = false;
        if let Some((bit, locks)) = Self::modifier_of(evdev) {
            if locks {
                if pressed {
                    self.seat.mods_locked ^= bit;
                    mods_changed = true;
                }
            } else {
                let held = self.seat.pressed.iter().any(|code| Self::modifier_of(*code).map(|(other, locks)| other == bit && !locks).unwrap_or(false));
                let before = self.seat.mods_depressed;
                if held {
                    self.seat.mods_depressed |= bit;
                } else {
                    self.seat.mods_depressed &= !bit;
                }
                mods_changed = before != self.seat.mods_depressed;
            }
        }
        let Some(focus) = self.seat.keyboard_focus.clone() else { return };
        let (serial, time) = (self.next_serial(), self.now_ms());
        let mods_serial = self.next_serial();
        let state = if pressed { wl_keyboard::KeyState::Pressed } else { wl_keyboard::KeyState::Released };
        for keyboard in self.keyboards_of(&focus) {
            keyboard.key(serial, time, evdev, state);
            if mods_changed {
                keyboard.modifiers(mods_serial, self.seat.mods_depressed, 0, self.seat.mods_locked, 0);
            }
        }
    }

    // ---- pointer image -----------------------------------------------------------------------------

    pub fn publish_cursor(&mut self, surface: &ObjectId) {
        let Some(pixels) = self.surfaces.get(surface).and_then(Surface::pixels) else { return };
        let (width, height) = (pixels.width.min(CURSOR_MAX), pixels.height.min(CURSOR_MAX));
        let bytes = pixels.mapping.bytes();
        let mut argb = Vec::with_capacity((width * height) as usize);
        for y in 0..height {
            let row = pixels.offset + y as usize * pixels.stride;
            for x in 0..width {
                let p = &bytes[row + x as usize * 4..row + x as usize * 4 + 4];
                let (b, g, r, a) = if pixels.format.red_first() { (p[2], p[1], p[0], p[3]) } else { (p[0], p[1], p[2], p[3]) };
                let a = if pixels.format.has_alpha() { a } else { 255 };
                argb.push((a as u32) << 24 | (r as u32) << 16 | (g as u32) << 8 | b as u32);
            }
        }
        self.cursor_serial += 1;
        let (xhot, yhot) = self.cursor_hotspot;
        self.events.cursor(CursorImage { serial: self.cursor_serial, width, height, xhot: xhot.min(width.saturating_sub(1)), yhot: yhot.min(height.saturating_sub(1)), argb });
    }

    pub fn hide_cursor(&mut self) {
        self.cursor_serial += 1;
        self.events.cursor(CursorImage { serial: self.cursor_serial, width: 1, height: 1, xhot: 0, yhot: 0, argb: vec![0] });
    }

    // ---- selection (clipboard) ---------------------------------------------------------------------

    /// Text copied on the Android side becomes the selection.
    pub fn set_host_selection(&mut self, text: String) {
        if let Selection::Client(source) = &self.selection {
            source.cancelled();
        }
        self.selection = if text.is_empty() { Selection::Empty } else { Selection::Host(Arc::new(text)) };
        self.counters.selections_from_host.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        self.offer_selection_to_focus();
    }

    /// Announces the current selection to the client that has the keyboard.
    pub fn offer_selection_to_focus(&mut self) {
        let Some(focus) = self.seat.keyboard_focus.clone() else { return };
        let Some(client) = self.surfaces.get(&focus).and_then(|surface| surface.wl.client()) else { return };
        let devices: Vec<WlDataDevice> = self.data_devices.iter().filter(|device| device.is_alive() && device.client().map(|c| c.id()) == Some(client.id())).cloned().collect();
        for device in devices {
            let (source, mimes): (OfferSource, Vec<String>) = match &self.selection {
                Selection::Empty => {
                    device.selection(None);
                    continue;
                }
                Selection::Host(text) => (OfferSource::Host(text.clone()), TEXT_MIMES.iter().map(|mime| mime.to_string()).collect()),
                Selection::Client(source) => {
                    if !source.is_alive() {
                        device.selection(None);
                        continue;
                    }
                    let mimes = source.data::<SourceData>().map(|data| data.mimes.lock().unwrap().clone()).unwrap_or_default();
                    (OfferSource::Client(source.clone()), mimes)
                }
            };
            let Ok(offer) = client.create_resource::<WlDataOffer, OfferSource, State>(&self.dh, device.version(), source) else { continue };
            device.data_offer(&offer);
            for mime in mimes {
                offer.offer(mime);
            }
            device.selection(Some(&offer));
        }
    }

    // ---- text input (IME) --------------------------------------------------------------------------

    /// Text inputs of the focused client that are enabled.
    fn active_text_inputs(&self) -> Vec<usize> {
        let Some(focus) = self.seat.keyboard_focus.as_ref() else { return Vec::new() };
        let client = self.surfaces.get(focus).and_then(|surface| surface.wl.client()).map(|client| client.id());
        self.text_inputs.iter().enumerate().filter(|(_, input)| input.enabled && input.resource.is_alive() && input.resource.client().map(|c| c.id()) == client).map(|(index, _)| index).collect()
    }

    pub fn text_input_active(&self) -> bool {
        !self.active_text_inputs().is_empty()
    }

    pub fn report_text_input(&mut self) {
        self.events.text_input(self.text_input_active());
    }

    /// Text committed by the Android input method. Returns false when the focused client has no
    /// enabled `zwp_text_input_v3` (the caller then falls back to key events).
    pub fn commit_text(&mut self, text: &str) -> bool {
        let active = self.active_text_inputs();
        for index in &active {
            let input = &self.text_inputs[*index];
            input.resource.commit_string(Some(text.to_string()));
            input.resource.done(input.commits);
        }
        if !active.is_empty() {
            self.counters.text_commits.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        }
        !active.is_empty()
    }

    /// Composing text of the input method (shown underlined by the client until committed).
    pub fn preedit_text(&mut self, text: &str) -> bool {
        let active = self.active_text_inputs();
        for index in &active {
            let input = &self.text_inputs[*index];
            let end = text.len() as i32;
            input.resource.preedit_string(if text.is_empty() { None } else { Some(text.to_string()) }, end, end);
            input.resource.done(input.commits);
        }
        !active.is_empty()
    }

    // ---- scale -------------------------------------------------------------------------------------

    /// Changes the preferred scale (1/120 units) and tells every surface.
    pub fn set_scale(&mut self, scale_120: u32) {
        self.scale_120 = scale_120.clamp(60, 480);
        let integer = self.scale_120.div_ceil(120) as i32;
        for surface in self.surfaces.values() {
            for fractional in &surface.fractional {
                if fractional.is_alive() {
                    fractional.preferred_scale(self.scale_120);
                }
            }
            if surface.wl.version() >= 6 {
                surface.wl.preferred_buffer_scale(integer);
            }
        }
        for output in &self.outputs {
            if output.is_alive() && output.version() >= 2 {
                output.scale(integer);
                output.done();
            }
        }
        let ids: Vec<u32> = self.toplevels.keys().copied().collect();
        for id in ids {
            // The primary window keeps filling the monitor: its logical size changes.
            let size = if self.primary() == Some(id) { None } else { self.toplevels.get(&id).map(|toplevel| toplevel.configured) };
            self.configure_toplevel(id, size);
        }
    }

    /// Mapping of a host buffer for CPU reads (pixel checks, composing it under a menu).
    pub fn map_host(set: &HostBuffers, index: u32) -> Option<Pixels> {
        let fd = set.fds.get(index as usize)?;
        let mapping = Arc::new(Mapping::new(fd, set.size_bytes as usize).ok()?);
        Pixels::new(mapping, 0, set.width, set.height, set.stride_bytes as usize, PixelFormat::Xbgr8888).ok()
    }
}
