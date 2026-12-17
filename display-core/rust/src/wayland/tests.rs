//! Host tests: a real Wayland client (the `wayland-client` crate) talks to the compositor over
//! its socket, exactly as a guest program does. No GPU is involved; "host buffers" are plain
//! shared memory here, which is enough to test how the compositor routes them.

use super::pixels::{self, FrameBuf, DRM_FORMAT_ABGR8888, DRM_FORMAT_XRGB8888};
use super::{Compositor, Events, HostBuffers};
use crate::channel::{CursorImage, EventKind, InputEvent};
use crate::compositor::Mode;
use crate::damage::Rect;
use crate::png::{self, ByteOrder};
use std::collections::HashMap;
use std::io::{Read, Write};
use std::os::unix::io::{AsFd, AsRawFd, OwnedFd};
use std::os::unix::net::UnixStream;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use wayland_client::protocol::{
    wl_buffer::WlBuffer, wl_callback, wl_callback::WlCallback, wl_compositor::WlCompositor, wl_data_device, wl_data_device::WlDataDevice, wl_data_device_manager::WlDataDeviceManager, wl_data_offer,
    wl_data_offer::WlDataOffer, wl_data_source, wl_data_source::WlDataSource, wl_keyboard, wl_keyboard::WlKeyboard, wl_output, wl_output::WlOutput, wl_pointer, wl_pointer::WlPointer, wl_region::WlRegion, wl_registry,
    wl_seat::WlSeat, wl_shm, wl_shm::WlShm, wl_shm_pool::WlShmPool, wl_subcompositor::WlSubcompositor, wl_subsurface::WlSubsurface, wl_surface::WlSurface,
};
use wayland_client::{delegate_noop, Connection, Dispatch, EventQueue, Proxy, QueueHandle, WEnum};
use wayland_protocols::wp::fractional_scale::v1::client::{wp_fractional_scale_manager_v1::WpFractionalScaleManagerV1, wp_fractional_scale_v1, wp_fractional_scale_v1::WpFractionalScaleV1};
use wayland_protocols::wp::linux_dmabuf::zv1::client::{
    zwp_linux_buffer_params_v1, zwp_linux_buffer_params_v1::ZwpLinuxBufferParamsV1, zwp_linux_dmabuf_feedback_v1, zwp_linux_dmabuf_feedback_v1::ZwpLinuxDmabufFeedbackV1, zwp_linux_dmabuf_v1,
    zwp_linux_dmabuf_v1::ZwpLinuxDmabufV1,
};
use wayland_protocols::wp::pointer_constraints::zv1::client::{
    zwp_confined_pointer_v1, zwp_confined_pointer_v1::ZwpConfinedPointerV1, zwp_locked_pointer_v1, zwp_locked_pointer_v1::ZwpLockedPointerV1, zwp_pointer_constraints_v1,
    zwp_pointer_constraints_v1::ZwpPointerConstraintsV1,
};
use wayland_protocols::wp::relative_pointer::zv1::client::{zwp_relative_pointer_manager_v1::ZwpRelativePointerManagerV1, zwp_relative_pointer_v1, zwp_relative_pointer_v1::ZwpRelativePointerV1};
use wayland_protocols::wp::text_input::zv3::client::{zwp_text_input_manager_v3::ZwpTextInputManagerV3, zwp_text_input_v3, zwp_text_input_v3::ZwpTextInputV3};
use wayland_protocols::wp::viewporter::client::{wp_viewport::WpViewport, wp_viewporter::WpViewporter};
use wayland_protocols::xdg::shell::client::{xdg_popup, xdg_popup::XdgPopup, xdg_positioner, xdg_positioner::XdgPositioner, xdg_surface, xdg_surface::XdgSurface, xdg_toplevel, xdg_toplevel::XdgToplevel, xdg_wm_base::XdgWmBase};

/// Client side of the allocator protocol, generated from the same XML as the server side.
#[allow(clippy::all, dead_code, non_camel_case_types, non_upper_case_globals, non_snake_case, unused_imports)]
mod allocator_client {
    use wayland_client;
    use wayland_client::protocol::*;

    pub mod __interfaces {
        use wayland_client::protocol::__interfaces::*;
        wayland_scanner::generate_interfaces!("protocols/svbox-allocator-v1.xml");
    }
    use self::__interfaces::*;

    wayland_scanner::generate_client_code!("protocols/svbox-allocator-v1.xml");
}
use allocator_client::{svbox_allocator_v1::SvboxAllocatorV1, svbox_buffer_pool_v1, svbox_buffer_pool_v1::SvboxBufferPoolV1};

// ---- what the engine would be ----------------------------------------------------------------------

#[derive(Default)]
struct Recorder {
    frames: Mutex<HashMap<u32, Arc<FrameBuf>>>,
    damage: Mutex<Vec<(u32, Rect)>>,
    gone: Mutex<Vec<u32>>,
    selections: Mutex<Vec<String>>,
    cursors: Mutex<Vec<CursorImage>>,
    text_input: Mutex<Vec<bool>>,
    direct: Mutex<Vec<String>>,
    sets: Mutex<Vec<Arc<HostBuffers>>>,
    next_set: AtomicU64,
    /// Behaves like an engine whose outputs use the Vulkan presenter.
    vulkan: std::sync::atomic::AtomicBool,
    /// (window, buffer key, a fence came along) per client buffer handed to the "GPU".
    client_flips: Mutex<Vec<(u32, u64, bool)>>,
    client_buffer: Mutex<Option<Arc<crate::dmabuf::DmabufBuffer>>>,
    locks: Mutex<Vec<Option<u32>>>,
    primaries: Mutex<Vec<Option<u32>>>,
}

impl Events for Recorder {
    fn window_frame(&self, window: u32, frame: Arc<FrameBuf>) {
        self.frames.lock().unwrap().insert(window, frame);
    }
    fn window_gone(&self, window: u32) {
        self.frames.lock().unwrap().remove(&window);
        self.gone.lock().unwrap().push(window);
    }
    fn damage(&self, window: u32, rect: Rect) {
        self.damage.lock().unwrap().push((window, rect));
    }
    fn windows_changed(&self) {}
    fn cursor(&self, cursor: CursorImage) {
        self.cursors.lock().unwrap().push(cursor);
    }
    fn selection(&self, text: String) {
        self.selections.lock().unwrap().push(text);
    }
    fn text_input(&self, active: bool) {
        let mut log = self.text_input.lock().unwrap();
        if log.last() != Some(&active) {
            log.push(active);
        }
    }
    fn allocate(&self, width: u32, height: u32, count: u32) -> Result<Arc<HostBuffers>, String> {
        if width > 4096 {
            return Err("over the GPU budget".into());
        }
        // The device rounds rows up; so does this stand-in, to catch stride confusion.
        let stride = (width.div_ceil(16) * 16) * 4;
        let size = stride as u64 * height as u64;
        let fds = (0..count).map(|_| pixels::shared_memory("svbox-test-host", &vec![0u8; size as usize])).collect::<Result<Vec<_>, _>>()?;
        let set = Arc::new(HostBuffers { id: self.next_set.fetch_add(1, Ordering::SeqCst) + 1, width, height, stride_bytes: stride, size_bytes: size, fds, handle: Arc::new(()) });
        self.sets.lock().unwrap().push(set.clone());
        Ok(set)
    }
    fn direct_buffers(&self, window: u32, set: Arc<HostBuffers>) {
        self.direct.lock().unwrap().push(format!("buffers {window} set {}", set.id));
    }
    fn direct_flip(&self, window: u32, index: u32, _damage: Rect) {
        self.direct.lock().unwrap().push(format!("flip {window} {index}"));
    }
    fn direct_gone(&self, window: u32) {
        self.direct.lock().unwrap().push(format!("gone {window}"));
    }
    fn verify_direct(&self, _window: u32, index: u32) -> Option<u32> {
        // The "GPU" of the test reads the same memory.
        let sets = self.sets.lock().unwrap();
        let set = sets.last()?;
        let pixels = super::state::State::map_host(set, index)?;
        Some(png::crc32_rgb(pixels.mapping.bytes(), set.width, set.height, set.stride_bytes as usize, ByteOrder::Rgba))
    }
    fn client_dmabuf_direct(&self) -> bool {
        self.vulkan.load(Ordering::SeqCst)
    }
    fn client_dmabuf_flip(&self, window: u32, buffer: Arc<crate::dmabuf::DmabufBuffer>, fence: Option<OwnedFd>, _damage: Rect) {
        self.client_flips.lock().unwrap().push((window, buffer.key, fence.is_some()));
        *self.client_buffer.lock().unwrap() = Some(buffer);
    }
    fn verify_client_dmabuf(&self, _window: u32) -> Option<(u64, u32)> {
        // The "GPU" of the test reads the memory behind the buffer it was last given.
        let buffer = self.client_buffer.lock().unwrap().clone()?;
        let size = buffer.stride_bytes as usize * buffer.height as usize;
        let mapping = pixels::Mapping::new(&buffer.fd, size).ok()?;
        Some((buffer.key, png::crc32_rgb(mapping.bytes(), buffer.width, buffer.height, buffer.stride_bytes as usize, ByteOrder::Bgra)))
    }
    fn pointer_lock(&self, output: Option<u32>) {
        self.locks.lock().unwrap().push(output);
    }
    fn primary_changed(&self, window: Option<u32>) {
        self.primaries.lock().unwrap().push(window);
    }
}

// ---- the client ------------------------------------------------------------------------------------

#[derive(Default)]
struct Client {
    globals: Vec<(u32, String, u32)>,
    shm_formats: Vec<u32>,
    dmabuf_modifiers: Vec<(u32, u64)>,
    /// xdg_surface configure serials not yet acked, per surface object id.
    configures: Vec<(u32, u32)>,
    toplevel_configs: Vec<(i32, i32, Vec<u32>)>,
    toplevel_closed: bool,
    popup_configs: Vec<(i32, i32, i32, i32)>,
    popup_done: u32,
    frames_done: u32,
    pointer: Vec<String>,
    keyboard: Vec<String>,
    keymap: Option<(OwnedFd, u32)>,
    offers: Vec<(WlDataOffer, Vec<String>)>,
    selection: Option<Option<WlDataOffer>>,
    source_sends: Vec<(String, OwnedFd)>,
    source_cancelled: bool,
    text: Vec<String>,
    scales: Vec<u32>,
    output: Vec<String>,
    pool: Vec<String>,
    pool_fds: Vec<OwnedFd>,
    feedback: Vec<String>,
    feedback_table: Option<(OwnedFd, u32)>,
    relative: Vec<(f64, f64)>,
    constraint: Vec<&'static str>,
    params: Vec<String>,
    created: Vec<WlBuffer>,
    released: u32,
}

impl Dispatch<wl_registry::WlRegistry, ()> for Client {
    fn event(state: &mut Self, _: &wl_registry::WlRegistry, event: wl_registry::Event, _: &(), _: &Connection, _: &QueueHandle<Self>) {
        if let wl_registry::Event::Global { name, interface, version } = event {
            state.globals.push((name, interface, version));
        }
    }
}

delegate_noop!(Client: WlCompositor);
delegate_noop!(Client: ignore WlSurface);
delegate_noop!(Client: WlRegion);
delegate_noop!(Client: WlShmPool);
delegate_noop!(Client: WlSubcompositor);
delegate_noop!(Client: WlSubsurface);
delegate_noop!(Client: ignore WlSeat);
delegate_noop!(Client: WlDataDeviceManager);
delegate_noop!(Client: ignore XdgWmBase);
delegate_noop!(Client: XdgPositioner);
delegate_noop!(Client: WpViewporter);
delegate_noop!(Client: WpViewport);
delegate_noop!(Client: WpFractionalScaleManagerV1);
delegate_noop!(Client: ZwpTextInputManagerV3);
delegate_noop!(Client: SvboxAllocatorV1);
delegate_noop!(Client: ZwpRelativePointerManagerV1);
delegate_noop!(Client: ZwpPointerConstraintsV1);

impl Dispatch<ZwpLinuxDmabufFeedbackV1, ()> for Client {
    fn event(state: &mut Self, _: &ZwpLinuxDmabufFeedbackV1, event: zwp_linux_dmabuf_feedback_v1::Event, _: &(), _: &Connection, _: &QueueHandle<Self>) {
        state.feedback.push(match event {
            zwp_linux_dmabuf_feedback_v1::Event::FormatTable { fd, size } => {
                state.feedback_table = Some((fd, size));
                format!("table {size}")
            }
            zwp_linux_dmabuf_feedback_v1::Event::MainDevice { device } => format!("main_device {}", device.len()),
            zwp_linux_dmabuf_feedback_v1::Event::TrancheTargetDevice { device } => format!("target_device {}", device.len()),
            zwp_linux_dmabuf_feedback_v1::Event::TrancheFormats { indices } => format!("formats {:?}", indices.chunks_exact(2).map(|pair| u16::from_ne_bytes([pair[0], pair[1]])).collect::<Vec<u16>>()),
            zwp_linux_dmabuf_feedback_v1::Event::TrancheFlags { .. } => "flags".into(),
            zwp_linux_dmabuf_feedback_v1::Event::TrancheDone => "tranche_done".into(),
            zwp_linux_dmabuf_feedback_v1::Event::Done => "done".into(),
            _ => return,
        });
    }
}

impl Dispatch<ZwpRelativePointerV1, ()> for Client {
    fn event(state: &mut Self, _: &ZwpRelativePointerV1, event: zwp_relative_pointer_v1::Event, _: &(), _: &Connection, _: &QueueHandle<Self>) {
        if let zwp_relative_pointer_v1::Event::RelativeMotion { dx, dy, dx_unaccel, dy_unaccel, .. } = event {
            assert_eq!((dx, dy), (dx_unaccel, dy_unaccel), "no acceleration is applied");
            state.relative.push((dx, dy));
        }
    }
}

impl Dispatch<ZwpLockedPointerV1, ()> for Client {
    fn event(state: &mut Self, _: &ZwpLockedPointerV1, event: zwp_locked_pointer_v1::Event, _: &(), _: &Connection, _: &QueueHandle<Self>) {
        state.constraint.push(match event {
            zwp_locked_pointer_v1::Event::Locked => "locked",
            zwp_locked_pointer_v1::Event::Unlocked => "unlocked",
            _ => return,
        });
    }
}

impl Dispatch<ZwpConfinedPointerV1, ()> for Client {
    fn event(state: &mut Self, _: &ZwpConfinedPointerV1, event: zwp_confined_pointer_v1::Event, _: &(), _: &Connection, _: &QueueHandle<Self>) {
        state.constraint.push(match event {
            zwp_confined_pointer_v1::Event::Confined => "confined",
            zwp_confined_pointer_v1::Event::Unconfined => "unconfined",
            _ => return,
        });
    }
}

impl Dispatch<WlShm, ()> for Client {
    fn event(state: &mut Self, _: &WlShm, event: wl_shm::Event, _: &(), _: &Connection, _: &QueueHandle<Self>) {
        if let wl_shm::Event::Format { format } = event {
            state.shm_formats.push(match format {
                WEnum::Value(format) => format as u32,
                WEnum::Unknown(raw) => raw,
            });
        }
    }
}

impl Dispatch<WlBuffer, ()> for Client {
    fn event(state: &mut Self, _: &WlBuffer, _: <WlBuffer as Proxy>::Event, _: &(), _: &Connection, _: &QueueHandle<Self>) {
        state.released += 1;
    }
}

impl Dispatch<WlCallback, ()> for Client {
    fn event(state: &mut Self, _: &WlCallback, event: wl_callback::Event, _: &(), _: &Connection, _: &QueueHandle<Self>) {
        if let wl_callback::Event::Done { .. } = event {
            state.frames_done += 1;
        }
    }
}

impl Dispatch<WlOutput, ()> for Client {
    fn event(state: &mut Self, _: &WlOutput, event: wl_output::Event, _: &(), _: &Connection, _: &QueueHandle<Self>) {
        match event {
            wl_output::Event::Mode { width, height, refresh, .. } => state.output.push(format!("mode {width}x{height}@{refresh}")),
            wl_output::Event::Scale { factor } => state.output.push(format!("scale {factor}")),
            wl_output::Event::Name { name } => state.output.push(format!("name {name}")),
            _ => {}
        }
    }
}

impl Dispatch<XdgSurface, ()> for Client {
    fn event(state: &mut Self, surface: &XdgSurface, event: xdg_surface::Event, _: &(), _: &Connection, _: &QueueHandle<Self>) {
        if let xdg_surface::Event::Configure { serial } = event {
            surface.ack_configure(serial);
            state.configures.push((surface.id().protocol_id(), serial));
        }
    }
}

impl Dispatch<XdgToplevel, ()> for Client {
    fn event(state: &mut Self, _: &XdgToplevel, event: xdg_toplevel::Event, _: &(), _: &Connection, _: &QueueHandle<Self>) {
        match event {
            xdg_toplevel::Event::Configure { width, height, states } => {
                state.toplevel_configs.push((width, height, states.chunks_exact(4).map(|chunk| u32::from_ne_bytes(chunk.try_into().unwrap())).collect()));
            }
            xdg_toplevel::Event::Close => state.toplevel_closed = true,
            _ => {}
        }
    }
}

impl Dispatch<XdgPopup, ()> for Client {
    fn event(state: &mut Self, _: &XdgPopup, event: xdg_popup::Event, _: &(), _: &Connection, _: &QueueHandle<Self>) {
        match event {
            xdg_popup::Event::Configure { x, y, width, height } => state.popup_configs.push((x, y, width, height)),
            xdg_popup::Event::PopupDone => state.popup_done += 1,
            _ => {}
        }
    }
}

impl Dispatch<WlPointer, ()> for Client {
    fn event(state: &mut Self, _: &WlPointer, event: wl_pointer::Event, _: &(), _: &Connection, _: &QueueHandle<Self>) {
        state.pointer.push(match event {
            wl_pointer::Event::Enter { surface, surface_x, surface_y, .. } => format!("enter {} {surface_x:.1} {surface_y:.1}", surface.id().protocol_id()),
            wl_pointer::Event::Leave { surface, .. } => format!("leave {}", surface.id().protocol_id()),
            wl_pointer::Event::Motion { surface_x, surface_y, .. } => format!("motion {surface_x:.1} {surface_y:.1}"),
            wl_pointer::Event::Button { button, state, .. } => format!("button {button:#x} {}", matches!(state, WEnum::Value(wl_pointer::ButtonState::Pressed)) as u8),
            wl_pointer::Event::Axis { axis, value, .. } => format!("axis {} {value:.1}", matches!(axis, WEnum::Value(wl_pointer::Axis::VerticalScroll)) as u8),
            wl_pointer::Event::AxisValue120 { value120, .. } => format!("axis120 {value120}"),
            wl_pointer::Event::Frame => "frame".into(),
            _ => return,
        });
    }
}

impl Dispatch<WlKeyboard, ()> for Client {
    fn event(state: &mut Self, _: &WlKeyboard, event: wl_keyboard::Event, _: &(), _: &Connection, _: &QueueHandle<Self>) {
        match event {
            wl_keyboard::Event::Keymap { fd, size, .. } => state.keymap = Some((fd, size)),
            wl_keyboard::Event::Enter { surface, .. } => state.keyboard.push(format!("enter {}", surface.id().protocol_id())),
            wl_keyboard::Event::Leave { .. } => state.keyboard.push("leave".into()),
            wl_keyboard::Event::Key { key, state: key_state, .. } => state.keyboard.push(format!("key {key} {}", matches!(key_state, WEnum::Value(wl_keyboard::KeyState::Pressed)) as u8)),
            wl_keyboard::Event::Modifiers { mods_depressed, mods_locked, .. } => state.keyboard.push(format!("mods {mods_depressed} {mods_locked}")),
            wl_keyboard::Event::RepeatInfo { rate, delay } => state.keyboard.push(format!("repeat {rate} {delay}")),
            _ => {}
        }
    }
}

impl Dispatch<WlDataDevice, ()> for Client {
    fn event(state: &mut Self, _: &WlDataDevice, event: wl_data_device::Event, _: &(), _: &Connection, _: &QueueHandle<Self>) {
        match event {
            wl_data_device::Event::DataOffer { id } => state.offers.push((id, Vec::new())),
            wl_data_device::Event::Selection { id } => state.selection = Some(id),
            _ => {}
        }
    }

    wayland_client::event_created_child!(Client, WlDataDevice, [
        wl_data_device::EVT_DATA_OFFER_OPCODE => (WlDataOffer, ()),
    ]);
}

impl Dispatch<WlDataOffer, ()> for Client {
    fn event(state: &mut Self, offer: &WlDataOffer, event: wl_data_offer::Event, _: &(), _: &Connection, _: &QueueHandle<Self>) {
        if let wl_data_offer::Event::Offer { mime_type } = event {
            if let Some((_, mimes)) = state.offers.iter_mut().find(|(known, _)| known == offer) {
                mimes.push(mime_type);
            }
        }
    }
}

impl Dispatch<WlDataSource, ()> for Client {
    fn event(state: &mut Self, _: &WlDataSource, event: wl_data_source::Event, _: &(), _: &Connection, _: &QueueHandle<Self>) {
        match event {
            wl_data_source::Event::Send { mime_type, fd } => state.source_sends.push((mime_type, fd)),
            wl_data_source::Event::Cancelled => state.source_cancelled = true,
            _ => {}
        }
    }
}

impl Dispatch<ZwpTextInputV3, ()> for Client {
    fn event(state: &mut Self, _: &ZwpTextInputV3, event: zwp_text_input_v3::Event, _: &(), _: &Connection, _: &QueueHandle<Self>) {
        state.text.push(match event {
            zwp_text_input_v3::Event::Enter { .. } => "enter".into(),
            zwp_text_input_v3::Event::Leave { .. } => "leave".into(),
            zwp_text_input_v3::Event::PreeditString { text, .. } => format!("preedit {}", text.unwrap_or_default()),
            zwp_text_input_v3::Event::CommitString { text } => format!("commit {}", text.unwrap_or_default()),
            zwp_text_input_v3::Event::Done { serial } => format!("done {serial}"),
            _ => return,
        });
    }
}

impl Dispatch<WpFractionalScaleV1, ()> for Client {
    fn event(state: &mut Self, _: &WpFractionalScaleV1, event: wp_fractional_scale_v1::Event, _: &(), _: &Connection, _: &QueueHandle<Self>) {
        if let wp_fractional_scale_v1::Event::PreferredScale { scale } = event {
            state.scales.push(scale);
        }
    }
}

impl Dispatch<ZwpLinuxDmabufV1, ()> for Client {
    fn event(state: &mut Self, _: &ZwpLinuxDmabufV1, event: zwp_linux_dmabuf_v1::Event, _: &(), _: &Connection, _: &QueueHandle<Self>) {
        if let zwp_linux_dmabuf_v1::Event::Modifier { format, modifier_hi, modifier_lo } = event {
            state.dmabuf_modifiers.push((format, (modifier_hi as u64) << 32 | modifier_lo as u64));
        }
    }
}

impl Dispatch<ZwpLinuxBufferParamsV1, ()> for Client {
    fn event(state: &mut Self, _: &ZwpLinuxBufferParamsV1, event: zwp_linux_buffer_params_v1::Event, _: &(), _: &Connection, _: &QueueHandle<Self>) {
        match event {
            zwp_linux_buffer_params_v1::Event::Created { buffer } => {
                state.params.push("created".into());
                state.created.push(buffer);
            }
            zwp_linux_buffer_params_v1::Event::Failed => state.params.push("failed".into()),
            _ => {}
        }
    }

    wayland_client::event_created_child!(Client, ZwpLinuxBufferParamsV1, [
        zwp_linux_buffer_params_v1::EVT_CREATED_OPCODE => (WlBuffer, ()),
    ]);
}

impl Dispatch<SvboxBufferPoolV1, ()> for Client {
    fn event(state: &mut Self, _: &SvboxBufferPoolV1, event: svbox_buffer_pool_v1::Event, _: &(), _: &Connection, _: &QueueHandle<Self>) {
        match event {
            svbox_buffer_pool_v1::Event::Layout { width, height, stride, format, modifier_hi, modifier_lo, size, count } => {
                state.pool.push(format!("layout {width}x{height} stride {stride} format {format:#x} modifier {modifier_hi}:{modifier_lo} size {size} count {count}"))
            }
            svbox_buffer_pool_v1::Event::Buffer { index, fd } => {
                state.pool.push(format!("buffer {index}"));
                state.pool_fds.push(fd);
            }
            svbox_buffer_pool_v1::Event::Done => state.pool.push("done".into()),
            svbox_buffer_pool_v1::Event::Failed { reason } => state.pool.push(format!("failed {reason}")),
            svbox_buffer_pool_v1::Event::Verified { index, frame, flags, host_cpu_crc, host_gpu_crc } => state.pool.push(format!("verified {index} {frame} flags {flags} cpu {host_cpu_crc:08x} gpu {host_gpu_crc:08x}")),
        }
    }
}

/// One compositor and one connected client.
struct Rig {
    compositor: Arc<Compositor>,
    recorder: Arc<Recorder>,
    client: Client,
    queue: EventQueue<Client>,
    qh: QueueHandle<Client>,
    registry: wl_registry::WlRegistry,
    _conn: Connection,
    socket: PathBuf,
}

static NEXT_SOCKET: AtomicU64 = AtomicU64::new(0);

impl Rig {
    fn new() -> Rig {
        Rig::with(Mode::new(1920, 1080), 120)
    }

    fn with(mode: Mode, scale_120: u32) -> Rig {
        let socket = std::env::temp_dir().join(format!("svbox-wl-{}-{}", std::process::id(), NEXT_SOCKET.fetch_add(1, Ordering::SeqCst)));
        let recorder = Arc::new(Recorder::default());
        let compositor = Compositor::start(&socket, mode, scale_120, recorder.clone()).unwrap();
        let (client, queue, qh, registry, conn) = Rig::connect(&socket);
        Rig { compositor, recorder, client, queue, qh, registry, _conn: conn, socket }
    }

    fn connect(socket: &std::path::Path) -> (Client, EventQueue<Client>, QueueHandle<Client>, wl_registry::WlRegistry, Connection) {
        let conn = Connection::from_socket(UnixStream::connect(socket).unwrap()).unwrap();
        let mut queue = conn.new_event_queue::<Client>();
        let qh = queue.handle();
        let registry = conn.display().get_registry(&qh, ());
        let mut client = Client::default();
        queue.roundtrip(&mut client).unwrap();
        (client, queue, qh, registry, conn)
    }

    fn bind<I: Proxy + 'static>(&mut self) -> I
    where
        Client: Dispatch<I, ()>,
    {
        let (name, _, version) = self.client.globals.iter().find(|(_, interface, _)| interface == I::interface().name).unwrap_or_else(|| panic!("no global {}", I::interface().name)).clone();
        self.registry.bind::<I, _, _>(name, version.min(I::interface().version), &self.qh, ())
    }

    /// Binds a global at exactly `version`, as an older client library would.
    fn bind_version<I: Proxy + 'static>(&mut self, version: u32) -> I
    where
        Client: Dispatch<I, ()>,
    {
        let (name, _, offered) = self.client.globals.iter().find(|(_, interface, _)| interface == I::interface().name).unwrap_or_else(|| panic!("no global {}", I::interface().name)).clone();
        assert!(version <= offered, "{} is offered at version {offered}", I::interface().name);
        self.registry.bind::<I, _, _>(name, version, &self.qh, ())
    }

    fn roundtrip(&mut self) {
        self.queue.roundtrip(&mut self.client).unwrap();
    }

    /// Round trips until `done` holds (events can arrive a compositor tick later).
    fn until(&mut self, what: &str, done: impl Fn(&Rig) -> bool) {
        let deadline = Instant::now() + Duration::from_secs(5);
        loop {
            self.roundtrip();
            if done(self) {
                return;
            }
            assert!(Instant::now() < deadline, "timed out waiting for {what}");
            std::thread::sleep(Duration::from_millis(5));
        }
    }

    fn pixel(&self, window: u32, x: u32, y: u32) -> [u8; 4] {
        let frames = self.recorder.frames.lock().unwrap();
        let frame = frames.get(&window).expect("window has no image");
        let at = (y * frame.width + x) as usize * 4;
        frame.bytes()[at..at + 4].try_into().unwrap()
    }
}

impl Drop for Rig {
    fn drop(&mut self) {
        self.compositor.stop();
        let _ = std::fs::remove_file(&self.socket);
    }
}

/// A shm buffer of one colour (B, G, R, X bytes) the test can repaint.
struct ShmBuffer {
    buffer: WlBuffer,
    fd: OwnedFd,
    width: u32,
    height: u32,
}

impl ShmBuffer {
    fn new(rig: &mut Rig, shm: &WlShm, width: u32, height: u32, format: wl_shm::Format, pixel: [u8; 4]) -> ShmBuffer {
        let bytes: Vec<u8> = std::iter::repeat(pixel).take((width * height) as usize).flatten().collect();
        let fd = pixels::shared_memory("svbox-test-client", &bytes).unwrap();
        let pool = shm.create_pool(fd.as_fd(), bytes.len() as i32, &rig.qh, ());
        let buffer = pool.create_buffer(0, width as i32, height as i32, width as i32 * 4, format, &rig.qh, ());
        ShmBuffer { buffer, fd, width, height }
    }

    fn fill(&self, rect: Rect, pixel: [u8; 4]) {
        let row: Vec<u8> = std::iter::repeat(pixel).take(rect.w as usize).flatten().collect();
        for y in rect.y..rect.bottom() {
            let offset = (y * self.width + rect.x) as i64 * 4;
            // SAFETY: writing a local buffer into the test's own file.
            assert!(unsafe { libc::pwrite(self.fd.as_raw_fd(), row.as_ptr() as *const libc::c_void, row.len(), offset) } > 0);
        }
        let _ = self.height;
    }
}

/// A mapped toplevel: surface, role objects, and its first buffer attached.
struct Window {
    surface: WlSurface,
    xdg: XdgSurface,
    toplevel: XdgToplevel,
    buffer: ShmBuffer,
}

fn open_window(rig: &mut Rig, compositor: &WlCompositor, shm: &WlShm, wm: &XdgWmBase, width: u32, height: u32, pixel: [u8; 4]) -> Window {
    let surface = compositor.create_surface(&rig.qh, ());
    let xdg = wm.get_xdg_surface(&surface, &rig.qh, ());
    let toplevel = xdg.get_toplevel(&rig.qh, ());
    toplevel.set_title("test window".into());
    toplevel.set_app_id("org.svbox.test".into());
    surface.commit();
    let configures = rig.client.configures.len();
    rig.until("the first configure", |rig| rig.client.configures.len() > configures);
    let buffer = ShmBuffer::new(rig, shm, width, height, wl_shm::Format::Xrgb8888, pixel);
    surface.attach(Some(&buffer.buffer), 0, 0);
    surface.damage_buffer(0, 0, width as i32, height as i32);
    surface.commit();
    rig.roundtrip();
    Window { surface, xdg, toplevel, buffer }
}

fn key(code: i32, pressed: bool) -> InputEvent {
    InputEvent::new(EventKind::Key, code, 0, pressed as i32)
}

// ---- tests -----------------------------------------------------------------------------------------

#[test]
fn globals_formats_and_the_monitor_are_advertised() {
    let mut rig = Rig::new();
    let names: Vec<&str> = rig.client.globals.iter().map(|(_, interface, _)| interface.as_str()).collect();
    for wanted in [
        "wl_compositor",
        "wl_subcompositor",
        "wl_shm",
        "wl_output",
        "wl_seat",
        "wl_data_device_manager",
        "xdg_wm_base",
        "zxdg_decoration_manager_v1",
        "zwp_linux_dmabuf_v1",
        "zwp_linux_explicit_synchronization_v1",
        "wp_viewporter",
        "wp_fractional_scale_manager_v1",
        "zwp_text_input_manager_v3",
        "svbox_allocator_v1",
        "zwp_relative_pointer_manager_v1",
        "zwp_pointer_constraints_v1",
    ] {
        assert!(names.contains(&wanted), "{wanted} missing from {names:?}");
    }
    let _shm: WlShm = rig.bind();
    // A version 3 client gets the formats as events on the global itself.
    let _dmabuf: ZwpLinuxDmabufV1 = rig.bind_version(3);
    let _output: WlOutput = rig.bind();
    rig.roundtrip();
    // ARGB and XRGB (0, 1) plus the two red-first formats.
    assert_eq!(rig.client.shm_formats, [0, 1, DRM_FORMAT_ABGR8888, 0x3432_4258]);
    // Every dma-buf format is offered with the linear modifier only.
    assert_eq!(rig.client.dmabuf_modifiers.len(), 4);
    assert!(rig.client.dmabuf_modifiers.iter().all(|(_, modifier)| *modifier == 0));
    assert!(rig.client.dmabuf_modifiers.contains(&(DRM_FORMAT_ABGR8888, 0)) && rig.client.dmabuf_modifiers.contains(&(DRM_FORMAT_XRGB8888, 0)));
    assert_eq!(rig.client.output, ["mode 1920x1080@90000", "scale 1", "name SVBOX-1"]);
}

#[test]
fn a_shm_window_is_composed_and_only_damage_is_redrawn() {
    let mut rig = Rig::new();
    let (compositor, shm, wm): (WlCompositor, WlShm, XdgWmBase) = (rig.bind(), rig.bind(), rig.bind());
    let window = open_window(&mut rig, &compositor, &shm, &wm, 64, 48, [10, 20, 30, 0]);
    // The first window is the primary one: it is asked to fill the virtual monitor.
    let (width, height, states) = rig.client.toplevel_configs[0].clone();
    assert_eq!((width, height), (1920, 1080));
    assert!(states.contains(&(xdg_toplevel::State::Fullscreen as u32)) && states.contains(&(xdg_toplevel::State::Activated as u32)));

    rig.until("the window image", |rig| rig.recorder.frames.lock().unwrap().contains_key(&1));
    assert_eq!(rig.pixel(1, 0, 0), [10, 20, 30, 0]);
    assert_eq!(rig.pixel(1, 63, 47), [10, 20, 30, 0]);
    assert_eq!(rig.recorder.damage.lock().unwrap().as_slice(), [(1, Rect::new(0, 0, 64, 48))]);
    let info = &rig.compositor.windows()[0];
    assert_eq!((info.id, info.width, info.height, info.primary, info.mapped, info.buffer), (1, 64, 48, true, true, "shm"));
    assert_eq!((info.title.as_str(), info.app_id.as_str()), ("test window", "org.svbox.test"));

    // The client repaints a small area and says so: only that area is recomposed.
    window.buffer.fill(Rect::new(8, 4, 16, 2), [1, 2, 3, 0]);
    window.surface.attach(Some(&window.buffer.buffer), 0, 0);
    window.surface.damage_buffer(8, 4, 16, 2);
    window.surface.commit();
    rig.until("the partial damage", |rig| rig.recorder.damage.lock().unwrap().len() == 2);
    assert_eq!(rig.recorder.damage.lock().unwrap()[1], (1, Rect::new(8, 4, 16, 2)));
    assert_eq!(rig.pixel(1, 8, 4), [1, 2, 3, 0]);
    assert_eq!(rig.pixel(1, 7, 4), [10, 20, 30, 0]);

    // A commit without damage changes nothing and reports nothing.
    window.surface.commit();
    rig.roundtrip();
    assert_eq!(rig.recorder.damage.lock().unwrap().len(), 2);

    // Unmapping (a null buffer) removes the image; destroying the role removes the window.
    window.surface.attach(None, 0, 0);
    window.surface.commit();
    rig.until("the unmap", |rig| rig.recorder.gone.lock().unwrap().contains(&1));
    window.toplevel.destroy();
    window.xdg.destroy();
    rig.until("the window to go", |rig| rig.compositor.windows().is_empty());
}

#[test]
fn frame_callbacks_follow_whether_an_output_is_attached() {
    let mut rig = Rig::new();
    let (compositor, shm, wm): (WlCompositor, WlShm, XdgWmBase) = (rig.bind(), rig.bind(), rig.bind());
    let window = open_window(&mut rig, &compositor, &shm, &wm, 32, 32, [0; 4]);
    let request_frame = |rig: &mut Rig| {
        window.surface.frame(&rig.qh, ());
        window.surface.commit();
        let start = Instant::now();
        let before = rig.client.frames_done;
        rig.until("a frame callback", |rig| rig.client.frames_done > before);
        start.elapsed()
    };
    // Nobody is looking: callbacks come at the slow rate.
    request_frame(&mut rig);
    let unattended = request_frame(&mut rig);
    assert!(unattended >= Duration::from_millis(300), "{unattended:?}");
    // An output is attached: callbacks come at display rate.
    rig.compositor.set_presenting(0, true);
    rig.until("presenting", |rig| rig.compositor.windows()[0].presenting);
    request_frame(&mut rig);
    let attended = request_frame(&mut rig);
    assert!(attended < Duration::from_millis(100), "{attended:?}");
}

#[test]
fn each_toplevel_is_its_own_window() {
    let mut rig = Rig::new();
    let (compositor, shm, wm): (WlCompositor, WlShm, XdgWmBase) = (rig.bind(), rig.bind(), rig.bind());
    let _first = open_window(&mut rig, &compositor, &shm, &wm, 40, 30, [1, 1, 1, 0]);
    let second = open_window(&mut rig, &compositor, &shm, &wm, 20, 10, [2, 2, 2, 0]);
    rig.until("both images", |rig| rig.recorder.frames.lock().unwrap().len() == 2);
    // The second window chooses its own size and is not full screen.
    let own_size = rig.client.toplevel_configs.iter().find(|(width, height, _)| (*width, *height) == (0, 0)).cloned().expect("a configure that leaves the size to the client");
    assert!(!own_size.2.contains(&(xdg_toplevel::State::Fullscreen as u32)));
    // The window that appeared last has the keyboard.
    rig.until("the second window is active", |rig| rig.compositor.windows().iter().map(|w| (w.id, w.active)).collect::<Vec<_>>() == [(1, false), (2, true)]);
    assert_eq!(rig.pixel(1, 0, 0), [1, 1, 1, 0]);
    assert_eq!(rig.pixel(2, 19, 9), [2, 2, 2, 0]);
    let windows = rig.compositor.windows();
    assert_eq!(windows.iter().map(|w| (w.id, w.width, w.height, w.primary)).collect::<Vec<_>>(), [(1, 40, 30, true), (2, 20, 10, false)]);

    // The PICO window of the second one is resized by the user: the client is asked for it.
    rig.compositor.resize(2, 300, 200);
    rig.until("the resize configure", |rig| rig.client.toplevel_configs.iter().any(|(w, h, _)| (*w, *h) == (300, 200)));
    // And closed from the PICO side.
    rig.compositor.close(2);
    rig.until("close", |rig| rig.client.toplevel_closed);
    second.toplevel.destroy();
    rig.until("one window left", |rig| rig.compositor.windows().len() == 1);
    assert!(rig.recorder.gone.lock().unwrap().contains(&2));
    // The keyboard goes back to the window that had it before.
    rig.until("the first window is active again", |rig| rig.compositor.windows()[0].active);
}

#[test]
fn popups_are_composed_into_their_window_and_repaired_when_closed() {
    let mut rig = Rig::new();
    let (compositor, shm, wm): (WlCompositor, WlShm, XdgWmBase) = (rig.bind(), rig.bind(), rig.bind());
    let window = open_window(&mut rig, &compositor, &shm, &wm, 100, 80, [50, 50, 50, 0]);
    rig.until("the window image", |rig| rig.recorder.frames.lock().unwrap().contains_key(&1));

    // A 20x10 menu whose top-left corner hangs below the anchor rectangle (10,10 30x5).
    let positioner = wm.create_positioner(&rig.qh, ());
    positioner.set_size(20, 10);
    positioner.set_anchor_rect(10, 10, 30, 5);
    positioner.set_anchor(xdg_positioner::Anchor::BottomLeft);
    positioner.set_gravity(xdg_positioner::Gravity::BottomRight);
    let surface = compositor.create_surface(&rig.qh, ());
    let xdg = wm.get_xdg_surface(&surface, &rig.qh, ());
    let popup = xdg.get_popup(Some(&window.xdg), &positioner, &rig.qh, ());
    surface.commit();
    rig.until("the popup configure", |rig| !rig.client.popup_configs.is_empty());
    assert_eq!(rig.client.popup_configs[0], (10, 15, 20, 10));
    // Half-transparent red (premultiplied) over the grey window.
    let menu = ShmBuffer::new(&mut rig, &shm, 20, 10, wl_shm::Format::Argb8888, [0, 0, 128, 128]);
    surface.attach(Some(&menu.buffer), 0, 0);
    surface.damage_buffer(0, 0, 20, 10);
    surface.commit();
    rig.until("the popup in the image", |rig| rig.pixel(1, 10, 15) != [50, 50, 50, 0]);
    let mixed = rig.pixel(1, 10, 15);
    assert!((24..=26).contains(&mixed[0]) && (152..=154).contains(&mixed[2]), "{mixed:?}");
    assert_eq!(rig.pixel(1, 9, 15), [50, 50, 50, 0]);
    assert_eq!(rig.pixel(1, 30, 25), [50, 50, 50, 0]);
    assert_eq!(rig.compositor.windows()[0].popups, 1);

    // The pointer over the popup goes to the popup's surface, in its own coordinates.
    rig.compositor.input(1, vec![InputEvent::new(EventKind::PointerAbs, 12, 18, 0)]);
    let _pointer: WlPointer = { let seat: WlSeat = rig.bind(); seat.get_pointer(&rig.qh, ()) };
    rig.roundtrip();
    rig.compositor.input(1, vec![InputEvent::new(EventKind::PointerAbs, 13, 19, 0)]);
    rig.until("pointer on the popup", |rig| rig.client.pointer.iter().any(|event| event == "motion 3.0 4.0"));

    // A press outside the popup dismisses it; destroying it repairs the window image.
    rig.compositor.input(1, vec![InputEvent::new(EventKind::PointerAbs, 90, 70, 0), InputEvent::new(EventKind::Button, 1, 0, 1)]);
    rig.until("popup_done", |rig| rig.client.popup_done == 1);
    popup.destroy();
    xdg.destroy();
    surface.destroy();
    rig.until("the repair", |rig| rig.pixel(1, 10, 15) == [50, 50, 50, 0]);
    assert_eq!(rig.compositor.windows()[0].popups, 0);
}

#[test]
fn a_popup_that_would_leave_the_window_slides_back_inside() {
    let mut rig = Rig::new();
    let (compositor, shm, wm): (WlCompositor, WlShm, XdgWmBase) = (rig.bind(), rig.bind(), rig.bind());
    let window = open_window(&mut rig, &compositor, &shm, &wm, 100, 80, [0; 4]);
    rig.until("the window image", |rig| rig.recorder.frames.lock().unwrap().contains_key(&1));
    let positioner = wm.create_positioner(&rig.qh, ());
    positioner.set_size(40, 30);
    positioner.set_anchor_rect(90, 70, 5, 5);
    positioner.set_anchor(xdg_positioner::Anchor::BottomRight);
    positioner.set_gravity(xdg_positioner::Gravity::BottomRight);
    let surface = compositor.create_surface(&rig.qh, ());
    let xdg = wm.get_xdg_surface(&surface, &rig.qh, ());
    let _popup = xdg.get_popup(Some(&window.xdg), &positioner, &rig.qh, ());
    surface.commit();
    rig.until("the popup configure", |rig| !rig.client.popup_configs.is_empty());
    // Unconstrained it would start at (95, 75); the window is 100x80, so it is moved to fit.
    assert_eq!(rig.client.popup_configs[0], (60, 50, 40, 30));
}

#[test]
fn window_geometry_crops_client_side_shadows() {
    let mut rig = Rig::new();
    let (compositor, shm, wm): (WlCompositor, WlShm, XdgWmBase) = (rig.bind(), rig.bind(), rig.bind());
    let window = open_window(&mut rig, &compositor, &shm, &wm, 60, 40, [9, 9, 9, 0]);
    // The real window is the 40x20 area at (10, 10); the rest is shadow.
    window.buffer.fill(Rect::new(10, 10, 40, 20), [200, 100, 50, 0]);
    window.xdg.set_window_geometry(10, 10, 40, 20);
    window.surface.attach(Some(&window.buffer.buffer), 0, 0);
    window.surface.damage_buffer(0, 0, 60, 40);
    window.surface.commit();
    rig.until("the cropped image", |rig| rig.compositor.windows().first().map(|w| (w.width, w.height)) == Some((40, 20)));
    assert_eq!(rig.pixel(1, 0, 0), [200, 100, 50, 0]);
    assert_eq!(rig.pixel(1, 39, 19), [200, 100, 50, 0]);
}

#[test]
fn pointer_and_keyboard_reach_the_focused_client() {
    let mut rig = Rig::new();
    let (compositor, shm, wm, seat): (WlCompositor, WlShm, XdgWmBase, WlSeat) = (rig.bind(), rig.bind(), rig.bind(), rig.bind());
    let window = open_window(&mut rig, &compositor, &shm, &wm, 200, 100, [0; 4]);
    rig.until("the window image", |rig| rig.recorder.frames.lock().unwrap().contains_key(&1));
    let _pointer = seat.get_pointer(&rig.qh, ());
    let _keyboard = seat.get_keyboard(&rig.qh, ());
    rig.roundtrip();
    // The keymap is the complete xkb text, shared as a file descriptor.
    let (fd, size) = rig.client.keymap.take().expect("keymap");
    let mut keymap = String::new();
    std::fs::File::from(fd).take(size as u64).read_to_string(&mut keymap).unwrap();
    assert!(keymap.starts_with("xkb_keymap {") && keymap.contains("<AD01>") && keymap.contains("xkb_symbols"));
    // A window that appears has the keyboard: a new keyboard object enters it at once.
    let surface = window.surface.id().protocol_id();
    assert_eq!(rig.client.keyboard, ["repeat 25 400".to_string(), format!("enter {surface}"), "mods 0 0".to_string()]);

    rig.compositor.input(
        0,
        vec![
            InputEvent::new(EventKind::PointerAbs, 50, 20, 0),
            InputEvent::new(EventKind::Button, 1, 0, 1),
            InputEvent::new(EventKind::Button, 1, 0, 0),
            InputEvent::new(EventKind::Button, 2, 0, 1),
            InputEvent::new(EventKind::Scroll, 0, 120, 0),
        ],
    );
    rig.until("pointer events", |rig| rig.client.pointer.iter().any(|event| event.starts_with("axis ")));
    assert_eq!(
        rig.client.pointer,
        [format!("enter {surface} 50.0 20.0").as_str(), "frame", "motion 50.0 20.0", "frame", "button 0x110 1", "frame", "button 0x110 0", "frame", "button 0x111 1", "frame", "axis120 -120", "axis 1 -15.0", "frame"]
    );
    // Pointer input does not move a keyboard that is already there.
    assert_eq!(rig.client.keyboard.len(), 3);

    // Shift + A, by Linux key code (hardware keyboard) and by Android key code (injected).
    rig.client.keyboard.clear();
    rig.compositor.input(0, vec![key(42, true), key(30, true), key(30, false), key(42, false), InputEvent::new(EventKind::Key, 0, 29, 1), InputEvent::new(EventKind::Key, 0, 29, 0)]);
    rig.until("key events", |rig| rig.client.keyboard.len() >= 8);
    assert_eq!(rig.client.keyboard, ["key 42 1", "mods 1 0", "key 30 1", "key 30 0", "key 42 0", "mods 0 0", "key 30 1", "key 30 0"]);
    // Caps Lock toggles the locked modifier on press.
    rig.client.keyboard.clear();
    rig.compositor.input(0, vec![key(58, true), key(58, false)]);
    rig.until("caps lock", |rig| rig.client.keyboard.len() >= 3);
    assert_eq!(rig.client.keyboard, ["key 58 1", "mods 0 2", "key 58 0"]);
}

#[test]
fn text_copied_on_android_reaches_a_client_and_back() {
    let mut rig = Rig::new();
    let (compositor, shm, wm, seat, manager): (WlCompositor, WlShm, XdgWmBase, WlSeat, WlDataDeviceManager) = (rig.bind(), rig.bind(), rig.bind(), rig.bind(), rig.bind());
    let _window = open_window(&mut rig, &compositor, &shm, &wm, 50, 50, [0; 4]);
    rig.until("the window image", |rig| rig.recorder.frames.lock().unwrap().contains_key(&1));
    let device = manager.get_data_device(&seat, &rig.qh, ());
    rig.compositor.activate(0);
    rig.roundtrip();

    // Android -> Linux.
    rig.compositor.set_selection("从头显复制的文字".into());
    rig.until("the selection offer", |rig| matches!(rig.client.selection, Some(Some(_))));
    let offer = rig.client.selection.clone().unwrap().unwrap();
    let mimes = rig.client.offers.iter().find(|(known, _)| known == &offer).map(|(_, mimes)| mimes.clone()).unwrap();
    assert!(mimes.contains(&"text/plain;charset=utf-8".to_string()) && mimes.contains(&"UTF8_STRING".to_string()));
    let (mut read, write) = UnixStream::pair().unwrap();
    offer.receive("text/plain;charset=utf-8".into(), write.as_fd());
    drop(write);
    rig.roundtrip();
    let mut pasted = String::new();
    read.read_to_string(&mut pasted).unwrap();
    assert_eq!(pasted, "从头显复制的文字");

    // Linux -> Android.
    let source = manager.create_data_source(&rig.qh, ());
    source.offer("text/html".into());
    source.offer("text/plain;charset=utf-8".into());
    device.set_selection(Some(&source), 1);
    rig.until("the compositor asking for the text", |rig| !rig.client.source_sends.is_empty());
    let (mime, fd) = rig.client.source_sends.remove(0);
    assert_eq!(mime, "text/plain;charset=utf-8");
    std::fs::File::from(fd).write_all("来自 Linux 的剪贴板".as_bytes()).unwrap();
    rig.until("the text on the Android side", |rig| !rig.recorder.selections.lock().unwrap().is_empty());
    assert_eq!(rig.recorder.selections.lock().unwrap()[0], "来自 Linux 的剪贴板");

    // A new copy on the Android side replaces the client's selection.
    rig.compositor.set_selection("newer".into());
    rig.until("the source being cancelled", |rig| rig.client.source_cancelled);
    let counters = rig.compositor.status()["counters"].clone();
    assert_eq!((counters["selections_from_host"].as_u64(), counters["selections_from_guest"].as_u64()), (Some(2), Some(1)));
}

#[test]
fn input_method_text_is_committed_through_text_input_v3() {
    let mut rig = Rig::new();
    let (compositor, shm, wm, seat, manager): (WlCompositor, WlShm, XdgWmBase, WlSeat, ZwpTextInputManagerV3) = (rig.bind(), rig.bind(), rig.bind(), rig.bind(), rig.bind());
    let _window = open_window(&mut rig, &compositor, &shm, &wm, 50, 50, [0; 4]);
    rig.until("the window image", |rig| rig.recorder.frames.lock().unwrap().contains_key(&1));
    // No text field has asked for an input method yet.
    rig.compositor.activate(0);
    assert!(!rig.compositor.commit_text("早"));

    let input = manager.get_text_input(&seat, &rig.qh, ());
    rig.until("text-input enter", |rig| rig.client.text == ["enter"]);
    input.enable();
    input.commit();
    rig.until("the IME being wanted", |rig| rig.recorder.text_input.lock().unwrap().last() == Some(&true));
    assert!(rig.compositor.status()["text_input_active"].as_bool().unwrap());

    assert!(rig.compositor.preedit("ni hao"));
    assert!(rig.compositor.commit_text("你好，世界"));
    rig.until("the committed text", |rig| rig.client.text.iter().any(|event| event.starts_with("commit")));
    assert_eq!(rig.client.text, ["enter", "preedit ni hao", "done 1", "commit 你好，世界", "done 1"]);

    input.disable();
    input.commit();
    rig.until("the IME no longer being wanted", |rig| rig.recorder.text_input.lock().unwrap().last() == Some(&false));
    assert!(!rig.compositor.commit_text("x"));
}

#[test]
fn fractional_scale_is_announced_and_changes_the_logical_size() {
    let mut rig = Rig::with(Mode::new(1920, 1080), 150);
    let (compositor, shm, wm, manager, viewporter): (WlCompositor, WlShm, XdgWmBase, WpFractionalScaleManagerV1, WpViewporter) = (rig.bind(), rig.bind(), rig.bind(), rig.bind(), rig.bind());
    let window = open_window(&mut rig, &compositor, &shm, &wm, 150, 75, [7, 7, 7, 0]);
    // At 1.25x the monitor is 1536x864 logical pixels.
    assert_eq!((rig.client.toplevel_configs[0].0, rig.client.toplevel_configs[0].1), (1536, 864));
    let _scale = manager.get_fractional_scale(&window.surface, &rig.qh, ());
    rig.until("the preferred scale", |rig| rig.client.scales == [150]);

    // The client renders 150x75 pixels for a 120x60 logical surface.
    let viewport = viewporter.get_viewport(&window.surface, &rig.qh, ());
    viewport.set_destination(120, 60);
    window.surface.attach(Some(&window.buffer.buffer), 0, 0);
    window.surface.damage(0, 0, 120, 60);
    window.surface.commit();
    rig.until("the scaled window", |rig| rig.compositor.windows().first().map(|w| w.scale_120) == Some(150));
    let info = rig.compositor.windows()[0].clone();
    // The image keeps every buffer pixel; logical damage is scaled into it.
    assert_eq!((info.width, info.height), (150, 75));
    assert_eq!(rig.recorder.damage.lock().unwrap().last(), Some(&(1, Rect::new(0, 0, 150, 75))));
    // The pointer is reported in logical coordinates.
    let seat: WlSeat = rig.bind();
    let _pointer = seat.get_pointer(&rig.qh, ());
    rig.roundtrip();
    rig.compositor.input(0, vec![InputEvent::new(EventKind::PointerAbs, 75, 30, 0)]);
    rig.until("the pointer", |rig| rig.client.pointer.iter().any(|event| event == "motion 60.0 24.0"));

    // The user picks another scale: every surface hears about it and the monitor's logical
    // size follows.
    rig.compositor.set_scale(240);
    rig.until("the new scale", |rig| rig.client.scales == [150, 240]);
    rig.until("the new logical size", |rig| rig.client.toplevel_configs.last().map(|c| (c.0, c.1)) == Some((960, 540)));
    assert_eq!(rig.compositor.status()["scale_120"], 240);
}

fn allocate_pool(rig: &mut Rig, width: u32, height: u32, count: u32) -> SvboxBufferPoolV1 {
    let allocator: SvboxAllocatorV1 = rig.bind();
    let pool = allocator.create_pool(width, height, count, &rig.qh, ());
    rig.until("the pool", |rig| rig.client.pool.iter().any(|event| event == "done" || event.starts_with("failed")));
    pool
}

#[test]
fn host_allocated_dmabufs_are_presented_without_composition() {
    let mut rig = Rig::new();
    let (compositor, shm, wm, dmabuf): (WlCompositor, WlShm, XdgWmBase, ZwpLinuxDmabufV1) = (rig.bind(), rig.bind(), rig.bind(), rig.bind());
    let window = open_window(&mut rig, &compositor, &shm, &wm, 100, 60, [5, 5, 5, 0]);
    rig.until("the window image", |rig| rig.recorder.frames.lock().unwrap().contains_key(&1));
    rig.compositor.set_presenting(0, true);

    let pool = allocate_pool(&mut rig, 100, 60, 2);
    // 100 pixels are padded to 112 per row by the allocator: the layout says so explicitly.
    assert_eq!(rig.client.pool, [format!("layout 100x60 stride 448 format {DRM_FORMAT_ABGR8888:#x} modifier 0:0 size 26880 count 2").as_str(), "buffer 0", "buffer 1", "done"]);
    // The "GPU" renders into buffer 0: R=200, G=100, B=50 everywhere.
    let frame: Vec<u8> = std::iter::repeat([200u8, 100, 50, 255]).take(112 * 60).flatten().collect();
    // SAFETY: writing a local buffer into a descriptor the test received.
    assert!(unsafe { libc::pwrite(rig.client.pool_fds[0].as_raw_fd(), frame.as_ptr() as *const libc::c_void, frame.len(), 0) } > 0);

    let mut buffers = Vec::new();
    for index in 0..2 {
        let params = dmabuf.create_params(&rig.qh, ());
        params.add(rig.client.pool_fds[index].as_fd(), 0, 0, 448, 0, 0);
        buffers.push(params.create_immed(100, 60, DRM_FORMAT_ABGR8888, zwp_linux_buffer_params_v1::Flags::empty(), &rig.qh, ()));
    }
    let damage_before = rig.recorder.damage.lock().unwrap().len();
    window.surface.attach(Some(&buffers[0]), 0, 0);
    window.surface.damage_buffer(0, 0, 100, 60);
    window.surface.commit();
    rig.until("the direct flip", |rig| rig.recorder.direct.lock().unwrap().len() == 2);
    assert_eq!(rig.recorder.direct.lock().unwrap().as_slice(), ["buffers 1 set 1", "flip 1 0"]);
    // Nothing was copied into the window image and no damage upload was asked for.
    assert_eq!(rig.recorder.damage.lock().unwrap().len(), damage_before);
    assert_eq!(rig.pixel(1, 0, 0), [5, 5, 5, 0]);
    let info = rig.compositor.windows()[0].clone();
    assert!(info.direct && info.buffer == "host-dmabuf", "{info:?}");

    // Pixel check: the CRC the client computed from its own rendering against the host's views.
    let expected = png::crc32_rgb(&frame, 100, 60, 448, ByteOrder::Rgba);
    pool.verify(0, 7, expected);
    rig.until("the verdict", |rig| rig.client.pool.iter().any(|event| event.starts_with("verified")));
    assert_eq!(rig.client.pool.last().unwrap(), &format!("verified 0 7 flags 7 cpu {expected:08x} gpu {expected:08x}"));
    pool.verify(0, 8, expected ^ 1);
    rig.until("the second verdict", |rig| rig.client.pool.iter().filter(|event| event.starts_with("verified")).count() == 2);
    assert!(rig.client.pool.last().unwrap().starts_with("verified 0 8 flags 4 "));

    // The next frame flips to the other buffer; the first one is released to the client.
    window.surface.attach(Some(&buffers[1]), 0, 0);
    window.surface.commit();
    rig.until("the second flip", |rig| rig.recorder.direct.lock().unwrap().last().map(String::as_str) == Some("flip 1 1"));

    // The output goes away (window closed, headless): back to the composed image, which now
    // shows what the host buffer holds.
    rig.compositor.set_presenting(0, false);
    rig.until("leaving direct mode", |rig| rig.recorder.direct.lock().unwrap().last().map(String::as_str) == Some("gone 1"));
    window.surface.attach(Some(&buffers[0]), 0, 0);
    window.surface.damage_buffer(0, 0, 100, 60);
    window.surface.commit();
    rig.until("the composed host buffer", |rig| rig.pixel(1, 0, 0) == [50, 100, 200, 255]);
    let counters = rig.compositor.status()["counters"].clone();
    assert_eq!((counters["host_dmabuf_buffers"].as_u64(), counters["host_pools"].as_u64(), counters["verified"].as_u64(), counters["verify_failed"].as_u64()), (Some(2), Some(1), Some(1), Some(1)));
    assert_eq!(counters["direct_frames"].as_u64(), Some(2));
}

#[test]
fn a_wrong_layout_for_a_host_buffer_is_refused() {
    let mut rig = Rig::new();
    let dmabuf: ZwpLinuxDmabufV1 = rig.bind();
    let _pool = allocate_pool(&mut rig, 100, 60, 1);
    // The client ignores the announced row pitch (448) and assumes width * 4.
    let params = dmabuf.create_params(&rig.qh, ());
    params.add(rig.client.pool_fds[0].as_fd(), 0, 0, 400, 0, 0);
    params.create(100, 60, DRM_FORMAT_ABGR8888, zwp_linux_buffer_params_v1::Flags::empty());
    rig.until("the refusal", |rig| !rig.client.params.is_empty());
    assert_eq!(rig.client.params, ["failed"]);
    // With the right layout the same descriptor is accepted.
    let params = dmabuf.create_params(&rig.qh, ());
    params.add(rig.client.pool_fds[0].as_fd(), 0, 0, 448, 0, 0);
    params.create(100, 60, DRM_FORMAT_ABGR8888, zwp_linux_buffer_params_v1::Flags::empty());
    rig.until("the buffer", |rig| rig.client.params.len() == 2);
    assert_eq!(rig.client.params[1], "created");
}

#[test]
fn a_client_allocated_dmabuf_is_read_through_a_mapping() {
    let mut rig = Rig::new();
    let (compositor, shm, wm, dmabuf): (WlCompositor, WlShm, XdgWmBase, ZwpLinuxDmabufV1) = (rig.bind(), rig.bind(), rig.bind(), rig.bind());
    let window = open_window(&mut rig, &compositor, &shm, &wm, 16, 8, [0; 4]);
    rig.compositor.set_presenting(0, true);
    // A buffer the host did not allocate (shared memory stands in for the guest's dma-buf).
    let bytes: Vec<u8> = std::iter::repeat([11u8, 22, 33, 255]).take(16 * 8).flatten().collect();
    let foreign = pixels::shared_memory("svbox-test-foreign", &bytes).unwrap();
    let params = dmabuf.create_params(&rig.qh, ());
    params.add(foreign.as_fd(), 0, 0, 64, 0, 0);
    let buffer = params.create_immed(16, 8, DRM_FORMAT_XRGB8888, zwp_linux_buffer_params_v1::Flags::empty(), &rig.qh, ());
    window.surface.attach(Some(&buffer), 0, 0);
    window.surface.damage_buffer(0, 0, 16, 8);
    window.surface.commit();
    rig.until("the mapped buffer in the image", |rig| rig.recorder.frames.lock().unwrap().get(&1).map(|frame| frame.bytes()[..4] == [11, 22, 33, 255]).unwrap_or(false));
    let info = rig.compositor.windows()[0].clone();
    assert!(!info.direct && info.buffer == "dmabuf-mapped", "{info:?}");
    assert!(rig.recorder.direct.lock().unwrap().is_empty());
    assert_eq!(rig.compositor.status()["counters"]["foreign_dmabuf_mapped"], 1);

    // Non-linear modifiers and multi-plane formats are refused, not misread.
    let params = dmabuf.create_params(&rig.qh, ());
    params.add(foreign.as_fd(), 0, 0, 64, 0x0500_0000, 1);
    params.create(16, 8, DRM_FORMAT_XRGB8888, zwp_linux_buffer_params_v1::Flags::empty());
    let params = dmabuf.create_params(&rig.qh, ());
    params.add(foreign.as_fd(), 0, 0, 64, 0, 0);
    params.create(16, 8, 0x3231_564E, zwp_linux_buffer_params_v1::Flags::empty());
    rig.until("both refusals", |rig| rig.client.params.len() == 2);
    assert_eq!(rig.client.params, ["failed", "failed"]);
}

#[test]
fn a_disconnecting_client_takes_its_windows_with_it() {
    let mut rig = Rig::new();
    let (compositor, shm, wm): (WlCompositor, WlShm, XdgWmBase) = (rig.bind(), rig.bind(), rig.bind());
    let _window = open_window(&mut rig, &compositor, &shm, &wm, 10, 10, [0; 4]);
    // A second client with a window of its own.
    {
        let (mut client, mut queue, qh, registry, _conn) = Rig::connect(&rig.socket);
        let bind = |interface: &str| client.globals.iter().find(|(_, name, _)| name == interface).map(|(name, _, version)| (*name, *version)).unwrap();
        let (name, version) = bind("wl_compositor");
        let other_compositor: WlCompositor = registry.bind(name, version.min(6), &qh, ());
        let (name, version) = bind("xdg_wm_base");
        let other_wm: XdgWmBase = registry.bind(name, version.min(5), &qh, ());
        let surface = other_compositor.create_surface(&qh, ());
        let xdg = other_wm.get_xdg_surface(&surface, &qh, ());
        let _toplevel = xdg.get_toplevel(&qh, ());
        surface.commit();
        queue.roundtrip(&mut client).unwrap();
        rig.until("two windows", |rig| rig.compositor.windows().len() == 2);
        // The connection is dropped here, as when a guest program is killed.
    }
    rig.until("the second window to disappear", |rig| rig.compositor.windows().len() == 1);
    assert_eq!(rig.compositor.windows()[0].id, 1);
    assert_eq!(rig.compositor.status()["counters"]["clients"], 2);
}

#[test]
fn a_version_4_client_learns_the_formats_from_feedback() {
    let mut rig = Rig::new();
    assert!(rig.client.globals.iter().any(|(_, interface, version)| interface == "zwp_linux_dmabuf_v1" && *version == 4));
    // What current Mesa does: bind version 4 and ask for the default feedback.
    let dmabuf: ZwpLinuxDmabufV1 = rig.bind();
    assert_eq!(dmabuf.version(), 4);
    let _feedback = dmabuf.get_default_feedback(&rig.qh, ());
    rig.until("the feedback", |rig| rig.client.feedback.last().map(String::as_str) == Some("done"));
    assert!(rig.client.dmabuf_modifiers.is_empty(), "no legacy modifier events at version 4");
    assert_eq!(rig.client.feedback, ["table 64", "main_device 8", "target_device 8", "formats [0, 1, 2, 3]", "flags", "tranche_done", "done"]);
    // The table holds the four 32-bit formats, each with the linear modifier.
    let (fd, size) = rig.client.feedback_table.take().unwrap();
    let mut table = Vec::new();
    std::fs::File::from(fd).take(size as u64).read_to_end(&mut table).unwrap();
    let entries: Vec<(u32, u64)> = table.chunks_exact(16).map(|entry| (u32::from_ne_bytes(entry[0..4].try_into().unwrap()), u64::from_ne_bytes(entry[8..16].try_into().unwrap()))).collect();
    assert_eq!(entries.len(), 4);
    assert!(entries.iter().all(|(_, modifier)| *modifier == 0));
    assert!(entries.contains(&(DRM_FORMAT_XRGB8888, 0)) && entries.contains(&(DRM_FORMAT_ABGR8888, 0)));

    // A surface's own feedback is the same single tranche.
    let compositor: WlCompositor = rig.bind();
    let surface = compositor.create_surface(&rig.qh, ());
    rig.client.feedback.clear();
    let _surface_feedback = dmabuf.get_surface_feedback(&surface, &rig.qh, ());
    rig.until("the surface feedback", |rig| rig.client.feedback.last().map(String::as_str) == Some("done"));
    assert_eq!(rig.client.feedback.len(), 7);
}

/// A window whose buffers the client allocated itself, as a stock Vulkan swapchain does
/// (shared memory stands in for the guest's dma-bufs).
fn client_swapchain(rig: &mut Rig, dmabuf: &ZwpLinuxDmabufV1, width: u32, height: u32, colours: &[[u8; 4]]) -> Vec<(WlBuffer, OwnedFd)> {
    colours
        .iter()
        .map(|colour| {
            let bytes: Vec<u8> = std::iter::repeat(*colour).take((width * height) as usize).flatten().collect();
            let fd = pixels::shared_memory("svbox-test-swapchain", &bytes).unwrap();
            let params = dmabuf.create_params(&rig.qh, ());
            params.add(fd.as_fd(), 0, 0, width * 4, 0, 0);
            let buffer = params.create_immed(width as i32, height as i32, DRM_FORMAT_XRGB8888, zwp_linux_buffer_params_v1::Flags::empty(), &rig.qh, ());
            (buffer, fd)
        })
        .collect()
}

#[test]
fn a_client_allocated_dmabuf_goes_to_a_vulkan_output_without_composition() {
    let mut rig = Rig::new();
    rig.recorder.vulkan.store(true, Ordering::SeqCst);
    let (compositor, shm, wm, dmabuf): (WlCompositor, WlShm, XdgWmBase, ZwpLinuxDmabufV1) = (rig.bind(), rig.bind(), rig.bind(), rig.bind());
    let window = open_window(&mut rig, &compositor, &shm, &wm, 16, 8, [0; 4]);
    rig.compositor.set_presenting(0, true);
    rig.roundtrip();
    let composed_before = rig.compositor.status()["counters"]["composed_frames"].as_u64().unwrap();
    let damage_before = rig.recorder.damage.lock().unwrap().len();

    // Three images, presented in turn like a swapchain.
    let images = client_swapchain(&mut rig, &dmabuf, 16, 8, &[[10, 20, 30, 255], [40, 50, 60, 255], [70, 80, 90, 255]]);
    for frame in 0..6usize {
        let (buffer, _) = &images[frame % 3];
        window.surface.attach(Some(buffer), 0, 0);
        window.surface.damage_buffer(0, 0, 16, 8);
        window.surface.commit();
        rig.until("the flip", |rig| rig.recorder.client_flips.lock().unwrap().len() == frame + 1);
    }
    let flips = rig.recorder.client_flips.lock().unwrap().clone();
    assert!(flips.iter().all(|(window, _, _)| *window == 1));
    // Each image keeps its key: the presenter imports it once and finds it again.
    assert_eq!(flips[0].1, flips[3].1);
    assert_eq!(flips[1].1, flips[4].1);
    assert_ne!(flips[0].1, flips[1].1);

    let status = rig.compositor.status();
    let counters = &status["counters"];
    assert_eq!(counters["client_dmabuf_buffers"], 3);
    assert_eq!(counters["client_direct_frames"], 6);
    assert_eq!(counters["composed_frames"].as_u64().unwrap(), composed_before, "nothing was composed for the client's frames");
    assert_eq!(rig.recorder.damage.lock().unwrap().len(), damage_before, "no rectangle was reported for upload");
    let info = rig.compositor.windows()[0].clone();
    assert!(info.direct && info.buffer == "client-dmabuf", "{info:?}");
    // The second frame was pixel-checked: host CPU and "GPU" read the same picture.
    assert_eq!(counters["client_verified"], 1);
    assert_eq!(counters["client_verify_failed"], 0);
    assert_eq!(counters["client_last_check"]["match"], true);

    // A check on request, and one that fails when the "GPU" shows something else.
    rig.compositor.request_check(0);
    // Commands are taken after the socket in each loop turn: let the request land first.
    rig.roundtrip();
    window.surface.attach(Some(&images[0].0), 0, 0);
    window.surface.commit();
    rig.until("the requested check", |rig| rig.compositor.status()["counters"]["client_verified"] == 2);

    // The output goes away (window hidden): back to the composed image, read through a mapping.
    rig.compositor.set_presenting(0, false);
    rig.until("leaving direct mode", |rig| rig.recorder.direct.lock().unwrap().last().map(String::as_str) == Some("gone 1"));
    rig.until("the composed image", |rig| rig.recorder.frames.lock().unwrap().get(&1).map(|frame| frame.bytes()[..4] == [10, 20, 30, 255]).unwrap_or(false));
    assert!(!rig.compositor.windows()[0].direct);
}

#[test]
fn an_egl_output_keeps_reading_client_dmabufs_through_a_mapping() {
    // The same client, but outputs present with EGL (the fallback): one copy, as in Stage 3.
    let mut rig = Rig::new();
    let (compositor, shm, wm, dmabuf): (WlCompositor, WlShm, XdgWmBase, ZwpLinuxDmabufV1) = (rig.bind(), rig.bind(), rig.bind(), rig.bind());
    let window = open_window(&mut rig, &compositor, &shm, &wm, 16, 8, [0; 4]);
    rig.compositor.set_presenting(0, true);
    let images = client_swapchain(&mut rig, &dmabuf, 16, 8, &[[1, 2, 3, 255]]);
    window.surface.attach(Some(&images[0].0), 0, 0);
    window.surface.damage_buffer(0, 0, 16, 8);
    window.surface.commit();
    rig.until("the mapped buffer in the image", |rig| rig.recorder.frames.lock().unwrap().get(&1).map(|frame| frame.bytes()[..4] == [1, 2, 3, 255]).unwrap_or(false));
    assert!(rig.recorder.client_flips.lock().unwrap().is_empty());
    let info = rig.compositor.windows()[0].clone();
    assert!(!info.direct && info.buffer == "dmabuf-mapped", "{info:?}");

    // The presenter choice changes to Vulkan while the window is up: the next look takes it.
    rig.recorder.vulkan.store(true, Ordering::SeqCst);
    rig.compositor.refresh_all();
    rig.until("the direct flip", |rig| rig.recorder.client_flips.lock().unwrap().len() == 1);
    assert!(rig.compositor.windows()[0].direct);
}

#[test]
fn relative_motion_and_a_pointer_lock_reach_a_first_person_client() {
    let mut rig = Rig::new();
    let (compositor, shm, wm, seat): (WlCompositor, WlShm, XdgWmBase, WlSeat) = (rig.bind(), rig.bind(), rig.bind(), rig.bind());
    let (relative, constraints): (ZwpRelativePointerManagerV1, ZwpPointerConstraintsV1) = (rig.bind(), rig.bind());
    let window = open_window(&mut rig, &compositor, &shm, &wm, 200, 100, [0; 4]);
    rig.until("the window image", |rig| rig.recorder.frames.lock().unwrap().contains_key(&1));
    let pointer = seat.get_pointer(&rig.qh, ());
    let _relative = relative.get_relative_pointer(&pointer, &rig.qh, ());
    rig.roundtrip();

    // Absolute motion is also reported as relative motion (the difference between positions).
    rig.compositor.input(0, vec![InputEvent::new(EventKind::PointerAbs, 50, 20, 0), InputEvent::new(EventKind::PointerAbs, 53, 18, 0)]);
    rig.until("derived relative motion", |rig| !rig.client.relative.is_empty());
    assert_eq!(rig.client.relative, [(3.0, -2.0)]);

    // The client locks the pointer (mouse look). The pointer is over its surface and the
    // window has the keyboard, so the lock is granted at once and the engine is told.
    let lock = constraints.lock_pointer(&window.surface, &pointer, None, zwp_pointer_constraints_v1::Lifetime::Persistent, &rig.qh, ());
    rig.until("the lock", |rig| rig.client.constraint == ["locked"]);
    assert_eq!(rig.recorder.locks.lock().unwrap().as_slice(), [Some(0)], "output 0 shows the primary window");
    assert!(rig.compositor.windows()[0].pointer_locked);

    // Captured mouse: relative events only. The client gets every delta and no wl_pointer.motion.
    rig.client.pointer.clear();
    rig.client.relative.clear();
    rig.compositor.input(0, vec![InputEvent::new(EventKind::PointerCapture, 0, 0, 1), InputEvent::new(EventKind::PointerRel, 400, -300, 0), InputEvent::new(EventKind::PointerRel, -7, 9, 0)]);
    rig.until("relative motion", |rig| rig.client.relative.len() == 2);
    assert_eq!(rig.client.relative, [(400.0, -300.0), (-7.0, 9.0)], "far beyond the 200x100 window, unclamped");
    assert!(!rig.client.pointer.iter().any(|event| event.starts_with("motion")), "a locked pointer does not move: {:?}", rig.client.pointer);
    // Buttons still arrive while locked.
    rig.compositor.input(0, vec![InputEvent::new(EventKind::Button, 1, 0, 1), InputEvent::new(EventKind::Button, 1, 0, 0)]);
    rig.until("the click", |rig| rig.client.pointer.iter().any(|event| event == "button 0x110 0"));

    // The user presses the release key: the client is told, the engine drops the capture.
    rig.compositor.input(0, vec![InputEvent::new(EventKind::PointerCapture, 0, 0, 0)]);
    rig.until("the unlock", |rig| rig.client.constraint == ["locked", "unlocked"]);
    assert_eq!(rig.recorder.locks.lock().unwrap().as_slice(), [Some(0), None]);
    // Unlocked, relative motion moves the pointer again, inside the window.
    rig.client.pointer.clear();
    rig.compositor.input(0, vec![InputEvent::new(EventKind::PointerRel, 1000, 1000, 0)]);
    rig.until("clamped motion", |rig| rig.client.pointer.iter().any(|event| event.starts_with("motion")));
    assert!(rig.client.pointer.contains(&"motion 199.0 99.0".to_string()), "{:?}", rig.client.pointer);
    // A click into the window gives a persistent lock back.
    rig.compositor.input(0, vec![InputEvent::new(EventKind::Button, 1, 0, 1), InputEvent::new(EventKind::Button, 1, 0, 0)]);
    rig.until("the lock again", |rig| rig.client.constraint == ["locked", "unlocked", "locked"]);
    assert_eq!(rig.recorder.locks.lock().unwrap().last(), Some(&Some(0)));

    // The client ends the lock itself (a menu opened).
    lock.destroy();
    rig.until("the engine hears it", |rig| rig.recorder.locks.lock().unwrap().last() == Some(&None));
    let counters = rig.compositor.status()["counters"].clone();
    assert_eq!(counters["pointer_locks"], 2);
    assert!(counters["relative_motions"].as_u64().unwrap() >= 4);
}

#[test]
fn a_one_shot_lock_is_not_granted_twice_and_a_second_constraint_is_an_error() {
    let mut rig = Rig::new();
    let (compositor, shm, wm, seat, constraints): (WlCompositor, WlShm, XdgWmBase, WlSeat, ZwpPointerConstraintsV1) = (rig.bind(), rig.bind(), rig.bind(), rig.bind(), rig.bind());
    let window = open_window(&mut rig, &compositor, &shm, &wm, 200, 100, [0; 4]);
    rig.until("the window image", |rig| rig.recorder.frames.lock().unwrap().contains_key(&1));
    let pointer = seat.get_pointer(&rig.qh, ());
    // Requested before the pointer is over the surface: granted when it enters.
    let _lock = constraints.lock_pointer(&window.surface, &pointer, None, zwp_pointer_constraints_v1::Lifetime::Oneshot, &rig.qh, ());
    rig.roundtrip();
    assert!(rig.client.constraint.is_empty());
    rig.compositor.input(0, vec![InputEvent::new(EventKind::PointerAbs, 10, 10, 0)]);
    rig.until("the lock on enter", |rig| rig.client.constraint == ["locked"]);
    rig.compositor.input(0, vec![InputEvent::new(EventKind::PointerCapture, 0, 0, 0)]);
    rig.until("the unlock", |rig| rig.client.constraint == ["locked", "unlocked"]);
    // One shot: a click does not bring it back.
    rig.compositor.input(0, vec![InputEvent::new(EventKind::Button, 1, 0, 1), InputEvent::new(EventKind::Button, 1, 0, 0)]);
    rig.until("the click", |rig| rig.client.pointer.iter().any(|event| event == "button 0x110 0"));
    assert_eq!(rig.client.constraint, ["locked", "unlocked"]);

    // A spent constraint does not block a new one; a live one does (protocol error).
    let _confine = constraints.confine_pointer(&window.surface, &pointer, None, zwp_pointer_constraints_v1::Lifetime::Persistent, &rig.qh, ());
    rig.until("the confinement", |rig| rig.client.constraint == ["locked", "unlocked", "confined"]);
    let _second = constraints.lock_pointer(&window.surface, &pointer, None, zwp_pointer_constraints_v1::Lifetime::Persistent, &rig.qh, ());
    let deadline = Instant::now() + Duration::from_secs(5);
    while rig.queue.roundtrip(&mut rig.client).is_ok() {
        assert!(Instant::now() < deadline, "the second constraint was not refused");
        std::thread::sleep(Duration::from_millis(5));
    }
}

#[test]
fn in_the_game_session_a_new_window_takes_the_main_screen_and_gives_it_back() {
    let mut rig = Rig::new();
    let (compositor, shm, wm): (WlCompositor, WlShm, XdgWmBase) = (rig.bind(), rig.bind(), rig.bind());
    // The launcher's own window (Steam's interface) is up first and fills the monitor.
    let launcher = open_window(&mut rig, &compositor, &shm, &wm, 64, 36, [1, 1, 1, 255]);
    rig.until("the first window", |rig| rig.compositor.windows().iter().any(|window| window.id == 1 && window.primary));
    assert_eq!(rig.recorder.primaries.lock().unwrap().as_slice(), [Some(1)]);
    let fullscreen = xdg_toplevel::State::Fullscreen as u32;
    assert!(rig.client.toplevel_configs.last().unwrap().2.contains(&fullscreen));

    // Desktop behaviour: a second window is just a second window.
    let other = open_window(&mut rig, &compositor, &shm, &wm, 32, 32, [2, 2, 2, 255]);
    rig.until("two windows", |rig| rig.compositor.windows().len() == 2);
    assert_eq!(rig.recorder.primaries.lock().unwrap().as_slice(), [Some(1)], "the oldest stays primary");
    other.toplevel.destroy();
    other.xdg.destroy();
    other.surface.destroy();
    rig.until("one window again", |rig| rig.compositor.windows().len() == 1);

    // Game session: the game's window appears and is promoted; it is told to fill the monitor.
    rig.compositor.set_promote_new(true);
    rig.roundtrip();
    rig.client.toplevel_configs.clear();
    let game = open_window(&mut rig, &compositor, &shm, &wm, 48, 27, [9, 9, 9, 255]);
    rig.until("the promotion", |rig| rig.recorder.primaries.lock().unwrap().last() == Some(&Some(3)));
    rig.until("the published list", |rig| rig.compositor.windows().iter().any(|window| window.id == 3 && window.primary));
    assert!(rig.compositor.windows().iter().any(|window| window.id == 1 && !window.primary));
    rig.until("the game's full-screen configure", |rig| rig.client.toplevel_configs.iter().any(|(width, height, states)| (*width, *height) == (1920, 1080) && states.contains(&fullscreen)));
    // Input of the main screen (window 0) now goes to the game.
    let seat: WlSeat = rig.bind();
    let _pointer = seat.get_pointer(&rig.qh, ());
    rig.roundtrip();
    rig.compositor.input(0, vec![InputEvent::new(EventKind::PointerAbs, 5, 5, 0)]);
    let game_surface = game.surface.id().protocol_id();
    rig.until("the pointer in the game", |rig| rig.client.pointer.iter().any(|event| event.starts_with(&format!("enter {game_surface} "))));

    // The game exits: the launcher has the main screen again.
    game.toplevel.destroy();
    game.xdg.destroy();
    game.surface.destroy();
    rig.until("the launcher back on the main screen", |rig| rig.recorder.primaries.lock().unwrap().last() == Some(&Some(1)));
    rig.until("the published list", |rig| rig.compositor.windows().iter().any(|window| window.id == 1 && window.primary));
    let _ = launcher;
}

#[test]
fn a_game_under_wine_presents_its_subsurface_directly() {
    // What Wine's Wayland driver does for a Direct3D / Vulkan window: the toplevel surface
    // carries a 1x1 placeholder stretched to the window size by a viewport, and the game's
    // swapchain is a desynchronised subsurface over it that takes no input.
    let mut rig = Rig::new();
    rig.recorder.vulkan.store(true, Ordering::SeqCst);
    let (compositor, shm, wm, dmabuf): (WlCompositor, WlShm, XdgWmBase, ZwpLinuxDmabufV1) = (rig.bind(), rig.bind(), rig.bind(), rig.bind());
    let (subcompositor, viewporter, seat): (WlSubcompositor, WpViewporter, WlSeat) = (rig.bind(), rig.bind(), rig.bind());
    let _pointer = seat.get_pointer(&rig.qh, ());

    let root = compositor.create_surface(&rig.qh, ());
    let xdg = wm.get_xdg_surface(&root, &rig.qh, ());
    let toplevel = xdg.get_toplevel(&rig.qh, ());
    toplevel.set_title("game.exe".into());
    root.commit();
    let configures = rig.client.configures.len();
    rig.until("the first configure", |rig| rig.client.configures.len() > configures);
    let root_viewport = viewporter.get_viewport(&root, &rig.qh, ());
    root_viewport.set_destination(32, 16);
    xdg.set_window_geometry(0, 0, 32, 16);
    let placeholder = ShmBuffer::new(&mut rig, &shm, 1, 1, wl_shm::Format::Xrgb8888, [9, 9, 9, 255]);
    root.attach(Some(&placeholder.buffer), 0, 0);
    root.damage_buffer(0, 0, 1, 1);
    root.commit();
    // The window is as large as the viewport says, filled with the stretched placeholder.
    rig.until("the window image", |rig| rig.recorder.frames.lock().unwrap().get(&1).map(|frame| (frame.width, frame.height) == (32, 16)).unwrap_or(false));
    rig.until("the placeholder", |rig| rig.pixel(1, 31, 15) == [9, 9, 9, 255]);
    assert_eq!(rig.pixel(1, 0, 0), [9, 9, 9, 255]);

    let game = compositor.create_surface(&rig.qh, ());
    let subsurface = subcompositor.get_subsurface(&game, &root, &rig.qh, ());
    subsurface.set_desync();
    subsurface.set_position(0, 0);
    let nothing = compositor.create_region(&rig.qh, ());
    game.set_input_region(Some(&nothing));
    let game_viewport = viewporter.get_viewport(&game, &rig.qh, ());
    game_viewport.set_destination(32, 16);
    rig.compositor.set_presenting(0, true);
    rig.roundtrip();
    let composed_before = rig.compositor.status()["counters"]["composed_frames"].as_u64().unwrap();

    // The swapchain at the window's size: every frame goes to the GPU as it is.
    let images = client_swapchain(&mut rig, &dmabuf, 32, 16, &[[10, 20, 30, 255], [40, 50, 60, 255]]);
    for frame in 0..4usize {
        game.attach(Some(&images[frame % 2].0), 0, 0);
        game.damage_buffer(0, 0, i32::MAX, i32::MAX);
        game.commit();
        rig.until("the flip", |rig| rig.recorder.client_flips.lock().unwrap().len() == frame + 1);
    }
    let info = rig.compositor.windows()[0].clone();
    assert!(info.direct && info.buffer == "client-dmabuf" && (info.width, info.height) == (32, 16), "{info:?}");
    assert_eq!(rig.compositor.status()["counters"]["composed_frames"].as_u64().unwrap(), composed_before, "the game's frames are not composed");
    assert_eq!(rig.compositor.status()["counters"]["client_verified"], 1, "the second frame was pixel-checked");
    // The placeholder underneath may be committed again: still nothing to compose.
    root.attach(Some(&placeholder.buffer), 0, 0);
    root.damage_buffer(0, 0, 1, 1);
    root.commit();
    rig.roundtrip();
    assert!(rig.compositor.windows()[0].direct);
    assert_eq!(rig.compositor.status()["counters"]["composed_frames"].as_u64().unwrap(), composed_before);

    // The game renders at half the window's size (720p in a 1080p window): still direct, the
    // GPU scales it; the window keeps its size.
    let small = client_swapchain(&mut rig, &dmabuf, 16, 8, &[[70, 80, 90, 255]]);
    game.attach(Some(&small[0].0), 0, 0);
    game.damage_buffer(0, 0, i32::MAX, i32::MAX);
    game.commit();
    rig.until("the scaled flip", |rig| rig.recorder.client_flips.lock().unwrap().len() == 5);
    assert_eq!(rig.recorder.client_buffer.lock().unwrap().as_ref().map(|buffer| (buffer.width, buffer.height)), Some((16, 8)));
    let info = rig.compositor.windows()[0].clone();
    assert!(info.direct && (info.width, info.height) == (32, 16), "{info:?}");

    // Pointer input goes to the toplevel surface: the game's subsurface has an empty input region.
    rig.compositor.input(0, vec![InputEvent::new(EventKind::PointerAbs, 20, 10, 0)]);
    rig.until("the pointer", |rig| !rig.client.pointer.is_empty());
    assert_eq!(rig.client.pointer[0], format!("enter {} 20.0 10.0", root.id().protocol_id()));

    // Without an output the image is composed: the half-size frame stretched over the window.
    rig.compositor.set_presenting(0, false);
    rig.until("the composed image", |rig| rig.pixel(1, 31, 15) == [70, 80, 90, 255]);
    assert_eq!(rig.pixel(1, 0, 0), [70, 80, 90, 255]);
    assert!(!rig.compositor.windows()[0].direct);
}
