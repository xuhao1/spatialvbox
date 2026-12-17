//! The Wayland interfaces this compositor implements, as `Dispatch` implementations on
//! [`State`]. Each block translates requests into state changes; the logic lives in `state.rs`.
//!
//! | Interface | Version | Notes |
//! | :-- | :-- | :-- |
//! | `wl_compositor`, `wl_subcompositor` | 6, 1 | surfaces, regions (accepted, unused), subsurfaces |
//! | `wl_shm` | 1 | ARGB / XRGB / ABGR / XBGR 8888 |
//! | `zwp_linux_dmabuf_v1` | 4 | the same formats, `DRM_FORMAT_MOD_LINEAR` only; v4 clients get them as feedback |
//! | `zwp_relative_pointer_manager_v1` | 1 | unaccelerated mouse motion (mouse look) |
//! | `zwp_pointer_constraints_v1` | 1 | pointer lock and confinement, answered with Android pointer capture |
//! | `zwp_linux_explicit_synchronization_v1` | 2 | acquire fences are waited for |
//! | `svbox_allocator_v1` | 1 | host-allocated buffers for zero-copy presentation |
//! | `xdg_wm_base` | 5 | toplevels, popups, positioners |
//! | `zxdg_decoration_manager_v1` | 1 | always server side: the PICO window is the frame |
//! | `wp_viewporter`, `wp_fractional_scale_manager_v1` | 1, 1 | fractional scaling |
//! | `wl_seat` | 8 | pointer and keyboard (`xkb_v1` keymap, US layout) |
//! | `wl_data_device_manager` | 3 | the selection (clipboard); drag and drop is refused |
//! | `zwp_text_input_manager_v3` | 1 | committed and composing text from the Android IME |
//! | `wl_output` | 4 | one virtual monitor |

use super::pixels::{fd_inode, fd_size, Mapping, PixelFormat, Pixels, DRM_FORMAT_MOD_INVALID, DRM_FORMAT_MOD_LINEAR};
use super::state::{Constraint, ConstraintKind, Direct};
use super::state::{BufferData, OfferSource, Positioner, Role, Selection, SourceData, State, Surface, TextInput, Xdg, TEXT_MIMES};
use super::svbox_allocator::{svbox_allocator_v1, svbox_allocator_v1::SvboxAllocatorV1, svbox_buffer_pool_v1, svbox_buffer_pool_v1::SvboxBufferPoolV1};
use super::HostBuffers;
use crate::dmabuf::{self, DmabufBuffer};
use crate::png::{self, ByteOrder};
use std::io::{Read, Write};
use std::os::unix::io::{AsFd, OwnedFd};
use std::sync::{Arc, Mutex};
use wayland_protocols::wp::fractional_scale::v1::server::{wp_fractional_scale_manager_v1, wp_fractional_scale_manager_v1::WpFractionalScaleManagerV1, wp_fractional_scale_v1, wp_fractional_scale_v1::WpFractionalScaleV1};
use wayland_protocols::wp::linux_dmabuf::zv1::server::{
    zwp_linux_buffer_params_v1, zwp_linux_buffer_params_v1::ZwpLinuxBufferParamsV1, zwp_linux_dmabuf_feedback_v1, zwp_linux_dmabuf_feedback_v1::ZwpLinuxDmabufFeedbackV1, zwp_linux_dmabuf_v1,
    zwp_linux_dmabuf_v1::ZwpLinuxDmabufV1,
};
use wayland_protocols::wp::pointer_constraints::zv1::server::{
    zwp_confined_pointer_v1::ZwpConfinedPointerV1, zwp_locked_pointer_v1::ZwpLockedPointerV1, zwp_pointer_constraints_v1, zwp_pointer_constraints_v1::ZwpPointerConstraintsV1,
};
use wayland_protocols::wp::relative_pointer::zv1::server::{zwp_relative_pointer_manager_v1, zwp_relative_pointer_manager_v1::ZwpRelativePointerManagerV1, zwp_relative_pointer_v1::ZwpRelativePointerV1};
use wayland_protocols::wp::linux_explicit_synchronization::zv1::server::{
    zwp_linux_buffer_release_v1::ZwpLinuxBufferReleaseV1, zwp_linux_explicit_synchronization_v1, zwp_linux_explicit_synchronization_v1::ZwpLinuxExplicitSynchronizationV1, zwp_linux_surface_synchronization_v1,
    zwp_linux_surface_synchronization_v1::ZwpLinuxSurfaceSynchronizationV1,
};
use wayland_protocols::wp::text_input::zv3::server::{zwp_text_input_manager_v3, zwp_text_input_manager_v3::ZwpTextInputManagerV3, zwp_text_input_v3, zwp_text_input_v3::ZwpTextInputV3};
use wayland_protocols::wp::viewporter::server::{wp_viewport, wp_viewport::WpViewport, wp_viewporter, wp_viewporter::WpViewporter};
use wayland_protocols::xdg::decoration::zv1::server::{zxdg_decoration_manager_v1, zxdg_decoration_manager_v1::ZxdgDecorationManagerV1, zxdg_toplevel_decoration_v1, zxdg_toplevel_decoration_v1::ZxdgToplevelDecorationV1};
use wayland_protocols::xdg::shell::server::{
    xdg_popup, xdg_popup::XdgPopup, xdg_positioner, xdg_positioner::XdgPositioner, xdg_surface, xdg_surface::XdgSurface, xdg_toplevel, xdg_toplevel::XdgToplevel, xdg_wm_base, xdg_wm_base::XdgWmBase,
};
use wayland_server::backend::ClientId;
use wayland_server::protocol::{
    wl_buffer, wl_buffer::WlBuffer, wl_callback::WlCallback, wl_compositor, wl_compositor::WlCompositor, wl_data_device, wl_data_device::WlDataDevice, wl_data_device_manager, wl_data_device_manager::WlDataDeviceManager,
    wl_data_offer, wl_data_offer::WlDataOffer, wl_data_source, wl_data_source::WlDataSource, wl_keyboard, wl_keyboard::WlKeyboard, wl_output, wl_output::WlOutput, wl_pointer, wl_pointer::WlPointer,
    wl_region, wl_region::WlRegion, wl_seat, wl_seat::WlSeat, wl_shm, wl_shm::WlShm, wl_shm_pool, wl_shm_pool::WlShmPool, wl_subcompositor, wl_subcompositor::WlSubcompositor, wl_subsurface, wl_subsurface::WlSubsurface,
    wl_surface, wl_surface::WlSurface, wl_touch::WlTouch,
};
use wayland_server::{Client, DataInit, Dispatch, DisplayHandle, GlobalDispatch, New, Resource, WEnum};

/// Creates every global.
pub fn create_globals(dh: &DisplayHandle) {
    dh.create_global::<State, WlCompositor, ()>(6, ());
    dh.create_global::<State, WlSubcompositor, ()>(1, ());
    dh.create_global::<State, WlShm, ()>(1, ());
    dh.create_global::<State, WlOutput, ()>(4, ());
    dh.create_global::<State, WlSeat, ()>(8, ());
    dh.create_global::<State, WlDataDeviceManager, ()>(3, ());
    dh.create_global::<State, XdgWmBase, ()>(5, ());
    dh.create_global::<State, ZxdgDecorationManagerV1, ()>(1, ());
    dh.create_global::<State, ZwpLinuxDmabufV1, ()>(4, ());
    dh.create_global::<State, ZwpRelativePointerManagerV1, ()>(1, ());
    dh.create_global::<State, ZwpPointerConstraintsV1, ()>(1, ());
    dh.create_global::<State, ZwpLinuxExplicitSynchronizationV1, ()>(2, ());
    dh.create_global::<State, WpViewporter, ()>(1, ());
    dh.create_global::<State, WpFractionalScaleManagerV1, ()>(1, ());
    dh.create_global::<State, ZwpTextInputManagerV3, ()>(1, ());
    dh.create_global::<State, SvboxAllocatorV1, ()>(1, ());
}

/// Globals whose bind only creates the manager object.
macro_rules! plain_global {
    ($($interface:ty),* $(,)?) => {$(
        impl GlobalDispatch<$interface, ()> for State {
            fn bind(_state: &mut Self, _dh: &DisplayHandle, _client: &Client, resource: New<$interface>, _data: &(), data_init: &mut DataInit<'_, Self>) {
                data_init.init(resource, ());
            }
        }
    )*};
}

plain_global!(
    WlCompositor,
    WlSubcompositor,
    WlDataDeviceManager,
    XdgWmBase,
    ZxdgDecorationManagerV1,
    ZwpLinuxExplicitSynchronizationV1,
    WpViewporter,
    WpFractionalScaleManagerV1,
    ZwpTextInputManagerV3,
    SvboxAllocatorV1,
    ZwpRelativePointerManagerV1,
    ZwpPointerConstraintsV1,
);

/// Interfaces with no request that needs handling.
macro_rules! inert {
    ($($interface:ty => $data:ty),* $(,)?) => {$(
        impl Dispatch<$interface, $data> for State {
            fn request(_: &mut Self, _: &Client, _: &$interface, _: <$interface as Resource>::Request, _: &$data, _: &DisplayHandle, _: &mut DataInit<'_, Self>) {}
        }
    )*};
}

inert!(WlCallback => (), WlTouch => (), WlKeyboard => (), WlOutput => (), ZwpLinuxBufferReleaseV1 => (), ZwpLinuxDmabufFeedbackV1 => (), ZwpRelativePointerV1 => ());

// ---- wl_compositor, wl_surface ---------------------------------------------------------------------

impl Dispatch<WlCompositor, ()> for State {
    fn request(state: &mut Self, _: &Client, _: &WlCompositor, request: wl_compositor::Request, _: &(), _: &DisplayHandle, data_init: &mut DataInit<'_, Self>) {
        match request {
            wl_compositor::Request::CreateSurface { id } => {
                let surface = data_init.init(id, ());
                if surface.version() >= 6 {
                    surface.preferred_buffer_scale(state.scale_120.div_ceil(120) as i32);
                }
                state.surfaces.insert(surface.id(), Surface::new(surface));
            }
            wl_compositor::Request::CreateRegion { id } => {
                data_init.init(id, RegionData::default());
            }
            _ => {}
        }
    }
}

impl Dispatch<WlSurface, ()> for State {
    fn request(state: &mut Self, _: &Client, resource: &WlSurface, request: wl_surface::Request, _: &(), _: &DisplayHandle, data_init: &mut DataInit<'_, Self>) {
        let id = resource.id();
        if let wl_surface::Request::Commit = request {
            state.commit(&id);
            return;
        }
        let Some(surface) = state.surfaces.get_mut(&id) else { return };
        match request {
            wl_surface::Request::Attach { buffer, .. } => surface.pending.buffer = Some(buffer),
            wl_surface::Request::Damage { x, y, width, height } => surface.pending.damage.push((x, y, width, height)),
            wl_surface::Request::DamageBuffer { x, y, width, height } => surface.pending.damage_buffer.push((x, y, width, height)),
            wl_surface::Request::Frame { callback } => {
                let callback = data_init.init(callback, ());
                surface.pending.callbacks.push(callback);
            }
            wl_surface::Request::SetBufferScale { scale } => surface.pending.scale = Some(scale),
            // Only the input region is used: a surface with an EMPTY one takes no pointer input
            // (Wine puts a game's image in such a subsurface and expects events on its parent).
            wl_surface::Request::SetInputRegion { region } => {
                surface.input_region = region.and_then(|region| region.data::<RegionData>().map(|data| data.lock().unwrap().clone()));
            }
            _ => {}
        }
    }

    fn destroyed(state: &mut Self, _: ClientId, resource: &WlSurface, _: &()) {
        let id = resource.id();
        if let Some(Role::Toplevel(toplevel)) = state.surfaces.get(&id).map(|surface| surface.role.clone()) {
            state.remove_toplevel(toplevel);
        }
        state.unmap_surface(&id);
        state.surfaces.remove(&id);
    }
}

/// Rectangles added to a `wl_region` (subtractions are ignored: no client here cuts holes).
pub type RegionData = std::sync::Mutex<Vec<(i32, i32, i32, i32)>>;

impl Dispatch<WlRegion, RegionData> for State {
    fn request(_: &mut Self, _: &Client, _: &WlRegion, request: wl_region::Request, data: &RegionData, _: &DisplayHandle, _: &mut DataInit<'_, Self>) {
        if let wl_region::Request::Add { x, y, width, height } = request {
            if width > 0 && height > 0 {
                data.lock().unwrap().push((x, y, width, height));
            }
        }
    }
}

// ---- wl_shm ----------------------------------------------------------------------------------------

impl GlobalDispatch<WlShm, ()> for State {
    fn bind(_: &mut Self, _: &DisplayHandle, _: &Client, resource: New<WlShm>, _: &(), data_init: &mut DataInit<'_, Self>) {
        let shm = data_init.init(resource, ());
        for format in [wl_shm::Format::Argb8888, wl_shm::Format::Xrgb8888, wl_shm::Format::Abgr8888, wl_shm::Format::Xbgr8888] {
            shm.format(format);
        }
    }
}

pub struct Pool {
    fd: OwnedFd,
    mapping: Option<Arc<Mapping>>,
}

/// Maps `size` bytes of a pool, never more than its file holds.
fn map_pool(fd: &OwnedFd, size: i32) -> Option<Arc<Mapping>> {
    let size = usize::try_from(size).ok().filter(|size| *size > 0)?;
    if fd_size(fd)? < size as u64 {
        return None;
    }
    Mapping::new(fd, size).ok().map(Arc::new)
}

impl Dispatch<WlShm, ()> for State {
    fn request(_: &mut Self, _: &Client, resource: &WlShm, request: wl_shm::Request, _: &(), _: &DisplayHandle, data_init: &mut DataInit<'_, Self>) {
        if let wl_shm::Request::CreatePool { id, fd, size } = request {
            let mapping = map_pool(&fd, size);
            if mapping.is_none() {
                resource.post_error(wl_shm::Error::InvalidFd, format!("cannot map a pool of {size} bytes"));
            }
            data_init.init(id, Mutex::new(Pool { fd, mapping }));
        }
    }
}

impl Dispatch<WlShmPool, Mutex<Pool>> for State {
    fn request(state: &mut Self, _: &Client, resource: &WlShmPool, request: wl_shm_pool::Request, pool: &Mutex<Pool>, _: &DisplayHandle, data_init: &mut DataInit<'_, Self>) {
        match request {
            wl_shm_pool::Request::CreateBuffer { id, offset, width, height, stride, format } => {
                let format = PixelFormat::from_shm(match format {
                    WEnum::Value(value) => value as u32,
                    WEnum::Unknown(value) => value,
                });
                let pixels = match (format, pool.lock().unwrap().mapping.clone()) {
                    (None, _) => Err("unsupported pixel format".to_string()),
                    (_, None) => Err("the pool is not mapped".to_string()),
                    (Some(format), Some(mapping)) => match (usize::try_from(offset), u32::try_from(width), u32::try_from(height), usize::try_from(stride)) {
                        (Ok(offset), Ok(width), Ok(height), Ok(stride)) => Pixels::new(mapping, offset, width, height, stride, format),
                        _ => Err("negative buffer parameter".to_string()),
                    },
                };
                let data = match pixels {
                    Ok(pixels) => {
                        state.counters.shm_buffers.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                        BufferData { width: pixels.width, height: pixels.height, pixels: Some(pixels), host: None, dmabuf: None, client: None }
                    }
                    Err(error) => {
                        state.counters.protocol_errors.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                        resource.post_error(if format.is_none() { wl_shm::Error::InvalidFormat } else { wl_shm::Error::InvalidStride }, error);
                        BufferData { width: 0, height: 0, pixels: None, host: None, dmabuf: None, client: None }
                    }
                };
                data_init.init(id, data);
            }
            wl_shm_pool::Request::Resize { size } => {
                // Buffers made before keep the old mapping, which stays valid: a pool only grows.
                let mut pool = pool.lock().unwrap();
                if let Some(mapping) = map_pool(&pool.fd, size) {
                    pool.mapping = Some(mapping);
                }
            }
            _ => {}
        }
    }
}

impl Dispatch<WlBuffer, BufferData> for State {
    fn request(_: &mut Self, _: &Client, _: &WlBuffer, _: wl_buffer::Request, _: &BufferData, _: &DisplayHandle, _: &mut DataInit<'_, Self>) {}
}

// ---- wl_subcompositor ------------------------------------------------------------------------------

impl Dispatch<WlSubcompositor, ()> for State {
    fn request(state: &mut Self, _: &Client, _: &WlSubcompositor, request: wl_subcompositor::Request, _: &(), _: &DisplayHandle, data_init: &mut DataInit<'_, Self>) {
        if let wl_subcompositor::Request::GetSubsurface { id, surface, parent } = request {
            data_init.init(id, surface.clone());
            if let Some(child) = state.surfaces.get_mut(&surface.id()) {
                child.role = Role::Subsurface { parent: parent.id(), x: 0, y: 0 };
            }
            if let Some(parent) = state.surfaces.get_mut(&parent.id()) {
                parent.children.push(surface.id());
            }
        }
    }
}

impl Dispatch<WlSubsurface, WlSurface> for State {
    fn request(state: &mut Self, _: &Client, _: &WlSubsurface, request: wl_subsurface::Request, surface: &WlSurface, _: &DisplayHandle, _: &mut DataInit<'_, Self>) {
        let id = surface.id();
        match request {
            wl_subsurface::Request::SetPosition { x, y } => {
                if let Some(surface) = state.surfaces.get_mut(&id) {
                    surface.pending.subsurface_position = Some((x, y));
                }
            }
            wl_subsurface::Request::PlaceAbove { ref sibling } | wl_subsurface::Request::PlaceBelow { ref sibling } => {
                let above = matches!(request, wl_subsurface::Request::PlaceAbove { .. });
                let Some(Role::Subsurface { parent, .. }) = state.surfaces.get(&id).map(|surface| surface.role.clone()) else { return };
                if let Some(parent) = state.surfaces.get_mut(&parent) {
                    parent.children.retain(|child| child != &id);
                    let at = parent.children.iter().position(|child| child == &sibling.id());
                    let index = match (at, above) {
                        (Some(at), true) => at + 1,
                        (Some(at), false) => at,
                        // The sibling is the parent itself.
                        (None, true) => 0,
                        (None, false) => 0,
                    };
                    parent.children.insert(index.min(parent.children.len()), id);
                }
            }
            _ => {}
        }
    }

    fn destroyed(state: &mut Self, _: ClientId, _: &WlSubsurface, surface: &WlSurface) {
        state.unmap_surface(&surface.id());
    }
}

// ---- wl_output -------------------------------------------------------------------------------------

impl GlobalDispatch<WlOutput, ()> for State {
    fn bind(state: &mut Self, _: &DisplayHandle, _: &Client, resource: New<WlOutput>, _: &(), data_init: &mut DataInit<'_, Self>) {
        let output = data_init.init(resource, ());
        // Physical size of the default window: 0.8 mm per dp at two pixels per dp.
        let (width_mm, height_mm) = ((state.mode.width as f32 * 0.4) as i32, (state.mode.height as f32 * 0.4) as i32);
        output.geometry(0, 0, width_mm, height_mm, wl_output::Subpixel::Unknown, "SpatialVBox".into(), "PICO spatial window".into(), wl_output::Transform::Normal);
        output.mode(wl_output::Mode::Current | wl_output::Mode::Preferred, state.mode.width as i32, state.mode.height as i32, 90_000);
        if output.version() >= 2 {
            output.scale(state.scale_120.div_ceil(120) as i32);
        }
        if output.version() >= 4 {
            output.name("SVBOX-1".into());
            output.description("SpatialVBox virtual monitor".into());
        }
        if output.version() >= 2 {
            output.done();
        }
        state.outputs.push(output);
    }
}

// ---- wl_seat ---------------------------------------------------------------------------------------

impl GlobalDispatch<WlSeat, ()> for State {
    fn bind(_: &mut Self, _: &DisplayHandle, _: &Client, resource: New<WlSeat>, _: &(), data_init: &mut DataInit<'_, Self>) {
        let seat = data_init.init(resource, ());
        seat.capabilities(wl_seat::Capability::Pointer | wl_seat::Capability::Keyboard);
        if seat.version() >= 2 {
            seat.name("seat0".into());
        }
    }
}

impl Dispatch<WlSeat, ()> for State {
    fn request(state: &mut Self, client: &Client, _: &WlSeat, request: wl_seat::Request, _: &(), _: &DisplayHandle, data_init: &mut DataInit<'_, Self>) {
        match request {
            wl_seat::Request::GetPointer { id } => {
                let pointer = data_init.init(id, ());
                state.seat.pointers.retain(Resource::is_alive);
                state.seat.pointers.push(pointer);
            }
            wl_seat::Request::GetKeyboard { id } => {
                let keyboard = data_init.init(id, ());
                if let Some((fd, size)) = &state.keymap {
                    keyboard.keymap(wl_keyboard::KeymapFormat::XkbV1, fd.as_fd(), *size);
                }
                if keyboard.version() >= 4 {
                    keyboard.repeat_info(25, 400);
                }
                // A client that binds the seat after it already has the focus still gets `enter`.
                let focus = state.seat.keyboard_focus.clone().and_then(|focus| state.surfaces.get(&focus)).filter(|surface| surface.wl.client().map(|c| c.id()) == Some(client.id())).map(|surface| surface.wl.clone());
                if let Some(surface) = focus {
                    let serial = state.next_serial();
                    keyboard.enter(serial, &surface, Vec::new());
                    let serial = state.next_serial();
                    keyboard.modifiers(serial, state.seat.mods_depressed, 0, state.seat.mods_locked, 0);
                }
                state.seat.keyboards.retain(Resource::is_alive);
                state.seat.keyboards.push(keyboard);
            }
            wl_seat::Request::GetTouch { id } => {
                data_init.init(id, ());
            }
            _ => {}
        }
    }
}

impl Dispatch<WlPointer, ()> for State {
    fn request(state: &mut Self, _: &Client, _: &WlPointer, request: wl_pointer::Request, _: &(), _: &DisplayHandle, _: &mut DataInit<'_, Self>) {
        if let wl_pointer::Request::SetCursor { surface, hotspot_x, hotspot_y, .. } = request {
            match surface {
                Some(surface) => {
                    state.cursor_hotspot = (hotspot_x.max(0) as u32, hotspot_y.max(0) as u32);
                    let id = surface.id();
                    let has_buffer = match state.surfaces.get_mut(&id) {
                        Some(entry) => {
                            entry.role = Role::Cursor;
                            entry.buffer.is_some()
                        }
                        None => false,
                    };
                    if has_buffer {
                        state.publish_cursor(&id);
                    }
                }
                None => state.hide_cursor(),
            }
        }
    }
}

// ---- selection: wl_data_device_manager ---------------------------------------------------------------

impl Dispatch<WlDataDeviceManager, ()> for State {
    fn request(state: &mut Self, _: &Client, _: &WlDataDeviceManager, request: wl_data_device_manager::Request, _: &(), _: &DisplayHandle, data_init: &mut DataInit<'_, Self>) {
        match request {
            wl_data_device_manager::Request::CreateDataSource { id } => {
                data_init.init(id, SourceData::default());
            }
            wl_data_device_manager::Request::GetDataDevice { id, .. } => {
                let device = data_init.init(id, ());
                state.data_devices.retain(Resource::is_alive);
                state.data_devices.push(device);
                state.offer_selection_to_focus();
            }
            _ => {}
        }
    }
}

impl Dispatch<WlDataSource, SourceData> for State {
    fn request(_: &mut Self, _: &Client, _: &WlDataSource, request: wl_data_source::Request, data: &SourceData, _: &DisplayHandle, _: &mut DataInit<'_, Self>) {
        if let wl_data_source::Request::Offer { mime_type } = request {
            data.mimes.lock().unwrap().push(mime_type);
        }
    }

    fn destroyed(state: &mut Self, _: ClientId, resource: &WlDataSource, _: &SourceData) {
        if matches!(&state.selection, Selection::Client(source) if source == resource) {
            state.selection = Selection::Empty;
            state.offer_selection_to_focus();
        }
    }
}

/// A pipe whose ends are closed on drop.
fn pipe() -> Option<(OwnedFd, OwnedFd)> {
    use std::os::unix::io::FromRawFd;
    let mut fds = [0i32; 2];
    // SAFETY: `fds` receives two descriptors owned by the returned values.
    if unsafe { libc::pipe(fds.as_mut_ptr()) } != 0 {
        return None;
    }
    // SAFETY: both descriptors were just created.
    unsafe {
        libc::fcntl(fds[0], libc::F_SETFD, libc::FD_CLOEXEC);
        libc::fcntl(fds[1], libc::F_SETFD, libc::FD_CLOEXEC);
        Some((OwnedFd::from_raw_fd(fds[0]), OwnedFd::from_raw_fd(fds[1])))
    }
}

/// Largest selection text carried between the two clipboards.
pub const SELECTION_LIMIT: usize = 1024 * 1024;

impl Dispatch<WlDataDevice, ()> for State {
    fn request(state: &mut Self, _: &Client, _: &WlDataDevice, request: wl_data_device::Request, _: &(), _: &DisplayHandle, _: &mut DataInit<'_, Self>) {
        match request {
            wl_data_device::Request::SetSelection { source, .. } => {
                if let Selection::Client(old) = &state.selection {
                    if source.as_ref() != Some(old) {
                        old.cancelled();
                    }
                }
                state.selection = match source.clone() {
                    Some(source) => Selection::Client(source),
                    None => Selection::Empty,
                };
                state.offer_selection_to_focus();
                // Read the text ourselves so it can go to the Android clipboard.
                let Some(source) = source else { return };
                let mimes = source.data::<SourceData>().map(|data| data.mimes.lock().unwrap().clone()).unwrap_or_default();
                let Some(mime) = TEXT_MIMES.iter().find(|mime| mimes.iter().any(|offered| offered == *mime)) else { return };
                let Some((read, write)) = pipe() else { return };
                source.send(mime.to_string(), write.as_fd());
                drop(write);
                state.counters.selections_from_guest.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                let reply = state.commands.clone();
                std::thread::spawn(move || {
                    let mut text = Vec::new();
                    let _ = std::fs::File::from(read).take(SELECTION_LIMIT as u64).read_to_end(&mut text);
                    reply.send(super::Cmd::GuestSelection(String::from_utf8_lossy(&text).into_owned()));
                });
            }
            wl_data_device::Request::StartDrag { source: Some(source), .. } => source.cancelled(),
            _ => {}
        }
    }
}

impl Dispatch<WlDataOffer, OfferSource> for State {
    fn request(_: &mut Self, _: &Client, _: &WlDataOffer, request: wl_data_offer::Request, source: &OfferSource, _: &DisplayHandle, _: &mut DataInit<'_, Self>) {
        if let wl_data_offer::Request::Receive { mime_type, fd } = request {
            match source {
                // The reader may be slow; never block the compositor on its pipe.
                OfferSource::Host(text) => {
                    let text = text.clone();
                    std::thread::spawn(move || {
                        let _ = std::fs::File::from(fd).write_all(text.as_bytes());
                    });
                }
                OfferSource::Client(source) => {
                    if source.is_alive() {
                        source.send(mime_type, fd.as_fd());
                    }
                }
            }
        }
    }
}

// ---- xdg_shell -------------------------------------------------------------------------------------

impl Dispatch<XdgWmBase, ()> for State {
    fn request(state: &mut Self, _: &Client, _: &XdgWmBase, request: xdg_wm_base::Request, _: &(), _: &DisplayHandle, data_init: &mut DataInit<'_, Self>) {
        match request {
            xdg_wm_base::Request::CreatePositioner { id } => {
                data_init.init(id, Mutex::new(Positioner::default()));
            }
            xdg_wm_base::Request::GetXdgSurface { id, surface } => {
                let xdg = data_init.init(id, surface.clone());
                if let Some(entry) = state.surfaces.get_mut(&surface.id()) {
                    entry.xdg = Some(Xdg { surface: xdg, geometry: None, configured: false, popup: None });
                }
            }
            _ => {}
        }
    }
}

impl Dispatch<XdgPositioner, Mutex<Positioner>> for State {
    fn request(_: &mut Self, _: &Client, _: &XdgPositioner, request: xdg_positioner::Request, data: &Mutex<Positioner>, _: &DisplayHandle, _: &mut DataInit<'_, Self>) {
        let mut positioner = data.lock().unwrap();
        let value = |value: u32| value;
        match request {
            xdg_positioner::Request::SetSize { width, height } => positioner.size = (width, height),
            xdg_positioner::Request::SetAnchorRect { x, y, width, height } => positioner.anchor_rect = (x, y, width, height),
            xdg_positioner::Request::SetAnchor { anchor } => {
                positioner.anchor = value(match anchor {
                    WEnum::Value(anchor) => anchor as u32,
                    WEnum::Unknown(raw) => raw,
                })
            }
            xdg_positioner::Request::SetGravity { gravity } => {
                positioner.gravity = value(match gravity {
                    WEnum::Value(gravity) => gravity as u32,
                    WEnum::Unknown(raw) => raw,
                })
            }
            xdg_positioner::Request::SetOffset { x, y } => positioner.offset = (x, y),
            _ => {}
        }
    }
}

impl Dispatch<XdgSurface, WlSurface> for State {
    fn request(state: &mut Self, _: &Client, _: &XdgSurface, request: xdg_surface::Request, surface: &WlSurface, _: &DisplayHandle, data_init: &mut DataInit<'_, Self>) {
        let id = surface.id();
        match request {
            xdg_surface::Request::GetToplevel { id: toplevel } => {
                // The id is only known after the resource exists; it is filled in right below.
                let slot = Arc::new(Mutex::new(0u32));
                let resource = data_init.init(toplevel, slot.clone());
                let window = state.add_toplevel(id.clone(), resource);
                *slot.lock().unwrap() = window;
                if let Some(entry) = state.surfaces.get_mut(&id) {
                    entry.role = Role::Toplevel(window);
                }
            }
            xdg_surface::Request::GetPopup { id: popup, parent, positioner } => {
                let resource = data_init.init(popup, surface.clone());
                let parent_surface = parent.as_ref().and_then(|parent| parent.data::<WlSurface>()).map(|surface| surface.id());
                let (place, size) = positioner.data::<Mutex<Positioner>>().map(|positioner| { let positioner = positioner.lock().unwrap(); (positioner.place(), positioner.size) }).unwrap_or(((0, 0), (0, 0)));
                let window = parent_surface.as_ref().and_then(|parent| state.toplevel_of(parent));
                let Some(window) = window else {
                    // A popup without a parent in this compositor cannot be shown anywhere.
                    resource.popup_done();
                    return;
                };
                // Keep the popup inside the window's image: it is all one PICO window shows.
                let (frame_w, frame_h, scale) = state
                    .toplevels
                    .get(&window)
                    .and_then(|toplevel| Some((toplevel.frame.as_ref()?, state.window_scale(state.surfaces.get(&toplevel.root)?))))
                    .map(|(frame, scale)| ((frame.width as f64 / scale) as i32, (frame.height as f64 / scale) as i32, scale))
                    .unwrap_or((i32::MAX, i32::MAX, 1.0));
                let _ = scale;
                // Position relative to the root window, through the parent chain.
                let mut base = (0, 0);
                let mut at = parent_surface.clone();
                while let Some(current) = at {
                    match state.surfaces.get(&current).map(|surface| &surface.role) {
                        Some(Role::Popup { parent, x, y, .. }) => {
                            base = (base.0 + x, base.1 + y);
                            at = parent.clone();
                        }
                        _ => break,
                    }
                }
                let absolute = (base.0 + place.0, base.1 + place.1);
                let slide = |position: i32, size: i32, limit: i32| if size >= limit { 0 } else { position.clamp(0, limit - size) };
                let fitted = (slide(absolute.0, size.0, frame_w), slide(absolute.1, size.1, frame_h));
                let (x, y) = (place.0 + fitted.0 - absolute.0, place.1 + fitted.1 - absolute.1);
                if let Some(entry) = state.surfaces.get_mut(&id) {
                    entry.role = Role::Popup { parent: parent_surface, x, y, toplevel: window };
                    if let Some(xdg) = entry.xdg.as_mut() {
                        xdg.popup = Some(resource);
                        if xdg.geometry.is_none() {
                            xdg.geometry = Some((0, 0, size.0, size.1));
                        }
                    }
                }
                if let Some(toplevel) = state.toplevels.get_mut(&window) {
                    toplevel.popups.push(id.clone());
                    state.toplevels_dirty = true;
                }
            }
            xdg_surface::Request::SetWindowGeometry { x, y, width, height } => {
                if let Some(xdg) = state.surfaces.get_mut(&id).and_then(|entry| entry.xdg.as_mut()) {
                    xdg.geometry = Some((x, y, width, height));
                }
            }
            _ => {}
        }
    }
}

impl Dispatch<XdgToplevel, Arc<Mutex<u32>>> for State {
    fn request(state: &mut Self, _: &Client, _: &XdgToplevel, request: xdg_toplevel::Request, window: &Arc<Mutex<u32>>, _: &DisplayHandle, _: &mut DataInit<'_, Self>) {
        let window = *window.lock().unwrap();
        let Some(toplevel) = state.toplevels.get_mut(&window) else { return };
        match request {
            xdg_toplevel::Request::SetTitle { title } => {
                toplevel.title = title;
                state.toplevels_dirty = true;
            }
            xdg_toplevel::Request::SetAppId { app_id } => {
                toplevel.app_id = app_id;
                state.toplevels_dirty = true;
            }
            _ => {}
        }
    }

    fn destroyed(state: &mut Self, _: ClientId, _: &XdgToplevel, window: &Arc<Mutex<u32>>) {
        let window = *window.lock().unwrap();
        let root = state.toplevels.get(&window).map(|toplevel| toplevel.root.clone());
        state.remove_toplevel(window);
        if let Some(surface) = root.and_then(|root| state.surfaces.get_mut(&root)) {
            surface.role = Role::None;
        }
    }
}

impl Dispatch<XdgPopup, WlSurface> for State {
    fn request(state: &mut Self, _: &Client, _: &XdgPopup, request: xdg_popup::Request, surface: &WlSurface, _: &DisplayHandle, _: &mut DataInit<'_, Self>) {
        if let xdg_popup::Request::Grab { .. } = request {
            // Menus take the keyboard while they are open.
            state.set_keyboard_focus(Some(surface.id()));
        }
    }

    fn destroyed(state: &mut Self, _: ClientId, _: &XdgPopup, surface: &WlSurface) {
        let id = surface.id();
        let window = state.toplevel_of(&id);
        let had_keyboard = state.seat.keyboard_focus.as_ref() == Some(&id);
        state.unmap_surface(&id);
        if let Some(xdg) = state.surfaces.get_mut(&id).and_then(|entry| entry.xdg.as_mut()) {
            xdg.popup = None;
            xdg.configured = false;
        }
        if had_keyboard {
            let root = window.and_then(|window| state.toplevels.get(&window)).map(|toplevel| toplevel.root.clone());
            state.set_keyboard_focus(root);
        }
    }
}

// ---- xdg-decoration --------------------------------------------------------------------------------

impl Dispatch<ZxdgDecorationManagerV1, ()> for State {
    fn request(_: &mut Self, _: &Client, _: &ZxdgDecorationManagerV1, request: zxdg_decoration_manager_v1::Request, _: &(), _: &DisplayHandle, data_init: &mut DataInit<'_, Self>) {
        if let zxdg_decoration_manager_v1::Request::GetToplevelDecoration { id, .. } = request {
            // The PICO window container draws the frame, so clients are asked not to.
            let decoration = data_init.init(id, ());
            decoration.configure(zxdg_toplevel_decoration_v1::Mode::ServerSide);
        }
    }
}

impl Dispatch<ZxdgToplevelDecorationV1, ()> for State {
    fn request(_: &mut Self, _: &Client, resource: &ZxdgToplevelDecorationV1, request: zxdg_toplevel_decoration_v1::Request, _: &(), _: &DisplayHandle, _: &mut DataInit<'_, Self>) {
        if matches!(request, zxdg_toplevel_decoration_v1::Request::SetMode { .. } | zxdg_toplevel_decoration_v1::Request::UnsetMode) {
            resource.configure(zxdg_toplevel_decoration_v1::Mode::ServerSide);
        }
    }
}

// ---- zwp_linux_dmabuf_v1 ---------------------------------------------------------------------------

impl GlobalDispatch<ZwpLinuxDmabufV1, ()> for State {
    fn bind(_: &mut Self, _: &DisplayHandle, _: &Client, resource: New<ZwpLinuxDmabufV1>, _: &(), data_init: &mut DataInit<'_, Self>) {
        let dmabuf = data_init.init(resource, ());
        if dmabuf.version() >= 4 {
            // Version 4 clients (current Mesa) learn the formats from feedback objects instead.
            return;
        }
        for format in PixelFormat::ALL {
            if dmabuf.version() >= 3 {
                // Linear only: the layout the host verified, and the only one it can read.
                dmabuf.modifier(format.fourcc(), (DRM_FORMAT_MOD_LINEAR >> 32) as u32, DRM_FORMAT_MOD_LINEAR as u32);
            } else {
                dmabuf.format(format.fourcc());
            }
        }
    }
}

#[derive(Default)]
pub struct Params {
    planes: Vec<(OwnedFd, u32, u32, u32, u64)>,
    used: bool,
}

impl Dispatch<ZwpLinuxDmabufV1, ()> for State {
    fn request(state: &mut Self, _: &Client, _: &ZwpLinuxDmabufV1, request: zwp_linux_dmabuf_v1::Request, _: &(), _: &DisplayHandle, data_init: &mut DataInit<'_, Self>) {
        match request {
            zwp_linux_dmabuf_v1::Request::CreateParams { params_id } => {
                data_init.init(params_id, Mutex::new(Params::default()));
            }
            // One answer for both: every surface is shown by the same GPU with the same formats.
            zwp_linux_dmabuf_v1::Request::GetDefaultFeedback { id } | zwp_linux_dmabuf_v1::Request::GetSurfaceFeedback { id, .. } => {
                let feedback = data_init.init(id, ());
                state.send_dmabuf_feedback(&feedback);
            }
            _ => {}
        }
    }
}

/// `dev_t` of the GPU every buffer is rendered and sampled by. The guest has no DRM node (the
/// KGSL device is all there is), so this is the KGSL device number where it exists; a client
/// that insists on opening a DRM node for it finds none and falls back to `wl_shm`, while Mesa's
/// KGSL Turnip has no DRM device to compare with and simply takes the formats.
pub fn gpu_device() -> u64 {
    for path in [c"/dev/kgsl-3d0", c"/dev/dri/renderD128", c"/dev/null"] {
        // SAFETY: `stat` fills the zeroed struct for a NUL-terminated path.
        unsafe {
            let mut info: libc::stat = std::mem::zeroed();
            if libc::stat(path.as_ptr(), &mut info) == 0 {
                return info.st_rdev as u64;
            }
        }
    }
    0
}

impl State {
    /// One complete `zwp_linux_dmabuf_feedback_v1` batch: a single tranche with every format,
    /// linear only (the layout the presenter verifies, and the only one the CPU can read).
    fn send_dmabuf_feedback(&mut self, feedback: &ZwpLinuxDmabufFeedbackV1) {
        let formats: Vec<(u32, u64)> = PixelFormat::ALL.iter().map(|format| (format.fourcc(), DRM_FORMAT_MOD_LINEAR)).collect();
        let table = dmabuf::feedback_table(&formats);
        if self.dmabuf_table.is_none() {
            self.dmabuf_table = super::pixels::shared_memory("svbox-dmabuf-formats", &table).ok();
        }
        let Some(fd) = self.dmabuf_table.as_ref() else {
            super::log("wayland: cannot share the dma-buf format table");
            return;
        };
        let device = gpu_device().to_ne_bytes().to_vec();
        feedback.format_table(fd.as_fd(), table.len() as u32);
        feedback.main_device(device.clone());
        feedback.tranche_target_device(device);
        feedback.tranche_formats(dmabuf::feedback_indices(formats.len()));
        feedback.tranche_flags(zwp_linux_dmabuf_feedback_v1::TrancheFlags::empty());
        feedback.tranche_done();
        feedback.done();
    }
}

// ---- relative pointer, pointer constraints ---------------------------------------------------------

impl Dispatch<ZwpRelativePointerManagerV1, ()> for State {
    fn request(state: &mut Self, _: &Client, _: &ZwpRelativePointerManagerV1, request: zwp_relative_pointer_manager_v1::Request, _: &(), _: &DisplayHandle, data_init: &mut DataInit<'_, Self>) {
        if let zwp_relative_pointer_manager_v1::Request::GetRelativePointer { id, .. } = request {
            let pointer = data_init.init(id, ());
            state.relative_pointers.retain(Resource::is_alive);
            state.relative_pointers.push(pointer);
        }
    }
}

impl Dispatch<ZwpPointerConstraintsV1, ()> for State {
    fn request(state: &mut Self, _: &Client, resource: &ZwpPointerConstraintsV1, request: zwp_pointer_constraints_v1::Request, _: &(), _: &DisplayHandle, data_init: &mut DataInit<'_, Self>) {
        let persistent = |lifetime: WEnum<zwp_pointer_constraints_v1::Lifetime>| lifetime == WEnum::Value(zwp_pointer_constraints_v1::Lifetime::Persistent);
        let (surface, kind, lifetime) = match request {
            zwp_pointer_constraints_v1::Request::LockPointer { id, surface, lifetime, .. } => (surface, ConstraintKind::Locked(data_init.init(id, ())), lifetime),
            zwp_pointer_constraints_v1::Request::ConfinePointer { id, surface, lifetime, .. } => (surface, ConstraintKind::Confined(data_init.init(id, ())), lifetime),
            _ => return,
        };
        let surface = surface.id();
        if state.constraints.iter().any(|constraint| constraint.surface == surface && !constraint.spent) {
            resource.post_error(zwp_pointer_constraints_v1::Error::AlreadyConstrained, "the surface already has a pointer constraint");
            return;
        }
        state.constraints.push(Constraint { kind, surface, persistent: persistent(lifetime), active: false, spent: false });
        state.update_constraints();
    }
}

impl Dispatch<ZwpLockedPointerV1, ()> for State {
    fn request(_: &mut Self, _: &Client, _: &ZwpLockedPointerV1, _: <ZwpLockedPointerV1 as Resource>::Request, _: &(), _: &DisplayHandle, _: &mut DataInit<'_, Self>) {
        // The position hint and the region are accepted and unused: the pointer image is drawn
        // by the UI process and stays where it was when the lock began.
    }

    fn destroyed(state: &mut Self, _: ClientId, resource: &ZwpLockedPointerV1, _: &()) {
        let id = resource.id();
        state.constraints.retain(|constraint| constraint.id() != id);
        state.update_constraints();
    }
}

impl Dispatch<ZwpConfinedPointerV1, ()> for State {
    fn request(_: &mut Self, _: &Client, _: &ZwpConfinedPointerV1, _: <ZwpConfinedPointerV1 as Resource>::Request, _: &(), _: &DisplayHandle, _: &mut DataInit<'_, Self>) {
        // The pointer never leaves the window it is in: every window is its own output.
    }

    fn destroyed(state: &mut Self, _: ClientId, resource: &ZwpConfinedPointerV1, _: &()) {
        let id = resource.id();
        state.constraints.retain(|constraint| constraint.id() != id);
        state.update_constraints();
    }
}

impl State {
    /// Turns the planes of a `zwp_linux_buffer_params_v1` into a buffer.
    fn import_dmabuf(&mut self, params: &mut Params, width: i32, height: i32, format: u32) -> Result<BufferData, String> {
        if std::mem::replace(&mut params.used, true) {
            return Err("the parameters were already used".into());
        }
        if params.planes.len() != 1 {
            return Err(format!("{} planes; only single-plane RGB buffers are supported", params.planes.len()));
        }
        let (fd, plane, offset, stride, modifier) = params.planes.pop().unwrap();
        if plane != 0 {
            return Err("plane index must be 0".into());
        }
        let format = PixelFormat::from_fourcc(format).ok_or_else(|| format!("unsupported format {format:#x}"))?;
        if modifier != DRM_FORMAT_MOD_LINEAR && modifier != DRM_FORMAT_MOD_INVALID {
            return Err(format!("modifier {modifier:#x} is not linear"));
        }
        let (width, height) = (u32::try_from(width).map_err(|_| "negative width")?, u32::try_from(height).map_err(|_| "negative height")?);
        self.counters.dmabuf_buffers.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        // One of ours? Then the GPU can sample it in place.
        if let Some((set, index)) = fd_inode(&fd).and_then(|inode| self.host_buffers.get(&inode)).cloned() {
            if set.width != width || set.height != height || set.stride_bytes != stride || offset != 0 {
                return Err(format!("host buffer is {}x{} with a {} byte stride; the client described {width}x{height}, stride {stride}, offset {offset}", set.width, set.height, set.stride_bytes));
            }
            self.counters.host_dmabuf_buffers.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
            let pixels = State::map_host(&set, index).map(|pixels| Pixels { format, ..pixels });
            return Ok(BufferData { pixels, host: Some((set, index)), dmabuf: Some(fd), client: None, width, height });
        }
        // A buffer the client allocated: readable through a mapping only.
        let size = fd_size(&fd).filter(|size| *size > 0).ok_or("cannot tell the size of the dma-buf")?;
        let mapping = Arc::new(Mapping::new(&fd, size as usize).map_err(|error| format!("the dma-buf cannot be mapped for reading: {error}"))?);
        let pixels = Pixels::new(mapping, offset as usize, width, height, stride as usize, format)?;
        self.counters.foreign_dmabuf_mapped.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        // The same buffer, described for the GPU: the Vulkan presenter samples it where it is
        // (the mapping above stays, for menus composed over it and for pixel checks).
        let client = fd.try_clone().ok().and_then(|copy| DmabufBuffer::new(copy, width, height, stride, offset, format.fourcc(), size).ok()).map(Arc::new);
        if client.is_some() {
            self.counters.client_dmabuf_buffers.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        }
        Ok(BufferData { pixels: Some(pixels), host: None, dmabuf: Some(fd), client, width, height })
    }
}

impl Dispatch<ZwpLinuxBufferParamsV1, Mutex<Params>> for State {
    fn request(state: &mut Self, client: &Client, resource: &ZwpLinuxBufferParamsV1, request: zwp_linux_buffer_params_v1::Request, params: &Mutex<Params>, dh: &DisplayHandle, data_init: &mut DataInit<'_, Self>) {
        let mut params = params.lock().unwrap();
        match request {
            zwp_linux_buffer_params_v1::Request::Add { fd, plane_idx, offset, stride, modifier_hi, modifier_lo } => {
                params.planes.push((fd, plane_idx, offset, stride, (modifier_hi as u64) << 32 | modifier_lo as u64));
            }
            zwp_linux_buffer_params_v1::Request::Create { width, height, format, .. } => match state.import_dmabuf(&mut params, width, height, format) {
                Ok(data) => match client.create_resource::<WlBuffer, BufferData, State>(dh, 1, data) {
                    Ok(buffer) => resource.created(&buffer),
                    Err(_) => resource.failed(),
                },
                Err(error) => {
                    super::log(&format!("wayland: dma-buf refused: {error}"));
                    resource.failed();
                }
            },
            zwp_linux_buffer_params_v1::Request::CreateImmed { buffer_id, width, height, format, .. } => match state.import_dmabuf(&mut params, width, height, format) {
                Ok(data) => {
                    data_init.init(buffer_id, data);
                }
                Err(error) => {
                    super::log(&format!("wayland: dma-buf refused: {error}"));
                    state.counters.protocol_errors.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                    data_init.init(buffer_id, BufferData { pixels: None, host: None, dmabuf: None, client: None, width: 0, height: 0 });
                    resource.post_error(zwp_linux_buffer_params_v1::Error::InvalidWlBuffer, error);
                }
            },
            _ => {}
        }
    }
}

// ---- explicit synchronisation ----------------------------------------------------------------------

impl Dispatch<ZwpLinuxExplicitSynchronizationV1, ()> for State {
    fn request(_: &mut Self, _: &Client, _: &ZwpLinuxExplicitSynchronizationV1, request: zwp_linux_explicit_synchronization_v1::Request, _: &(), _: &DisplayHandle, data_init: &mut DataInit<'_, Self>) {
        if let zwp_linux_explicit_synchronization_v1::Request::GetSynchronization { id, surface } = request {
            data_init.init(id, surface);
        }
    }
}

impl Dispatch<ZwpLinuxSurfaceSynchronizationV1, WlSurface> for State {
    fn request(state: &mut Self, _: &Client, _: &ZwpLinuxSurfaceSynchronizationV1, request: zwp_linux_surface_synchronization_v1::Request, surface: &WlSurface, _: &DisplayHandle, data_init: &mut DataInit<'_, Self>) {
        match request {
            zwp_linux_surface_synchronization_v1::Request::SetAcquireFence { fd } => {
                if let Some(entry) = state.surfaces.get_mut(&surface.id()) {
                    entry.pending.acquire_fence = Some(fd);
                }
            }
            zwp_linux_surface_synchronization_v1::Request::GetRelease { release } => {
                let release = data_init.init(release, ());
                if let Some(entry) = state.surfaces.get_mut(&surface.id()) {
                    entry.pending.release = Some(release);
                }
            }
            _ => {}
        }
    }
}

// ---- viewporter and fractional scale ---------------------------------------------------------------

impl Dispatch<WpViewporter, ()> for State {
    fn request(_: &mut Self, _: &Client, _: &WpViewporter, request: wp_viewporter::Request, _: &(), _: &DisplayHandle, data_init: &mut DataInit<'_, Self>) {
        if let wp_viewporter::Request::GetViewport { id, surface } = request {
            data_init.init(id, surface);
        }
    }
}

impl Dispatch<WpViewport, WlSurface> for State {
    fn request(state: &mut Self, _: &Client, _: &WpViewport, request: wp_viewport::Request, surface: &WlSurface, _: &DisplayHandle, _: &mut DataInit<'_, Self>) {
        if let wp_viewport::Request::SetDestination { width, height } = request {
            if let Some(entry) = state.surfaces.get_mut(&surface.id()) {
                entry.viewport = (width > 0 && height > 0).then_some((width, height));
            }
        }
    }

    fn destroyed(state: &mut Self, _: ClientId, _: &WpViewport, surface: &WlSurface) {
        if let Some(entry) = state.surfaces.get_mut(&surface.id()) {
            entry.viewport = None;
        }
    }
}

impl Dispatch<WpFractionalScaleManagerV1, ()> for State {
    fn request(state: &mut Self, _: &Client, _: &WpFractionalScaleManagerV1, request: wp_fractional_scale_manager_v1::Request, _: &(), _: &DisplayHandle, data_init: &mut DataInit<'_, Self>) {
        if let wp_fractional_scale_manager_v1::Request::GetFractionalScale { id, surface } = request {
            let fractional = data_init.init(id, ());
            fractional.preferred_scale(state.scale_120);
            if let Some(entry) = state.surfaces.get_mut(&surface.id()) {
                entry.fractional.retain(Resource::is_alive);
                entry.fractional.push(fractional);
            }
        }
    }
}

impl Dispatch<WpFractionalScaleV1, ()> for State {
    fn request(_: &mut Self, _: &Client, _: &WpFractionalScaleV1, _: wp_fractional_scale_v1::Request, _: &(), _: &DisplayHandle, _: &mut DataInit<'_, Self>) {}
}

// ---- text input (IME) ------------------------------------------------------------------------------

impl Dispatch<ZwpTextInputManagerV3, ()> for State {
    fn request(state: &mut Self, client: &Client, _: &ZwpTextInputManagerV3, request: zwp_text_input_manager_v3::Request, _: &(), _: &DisplayHandle, data_init: &mut DataInit<'_, Self>) {
        if let zwp_text_input_manager_v3::Request::GetTextInput { id, .. } = request {
            let resource = data_init.init(id, ());
            let focus = state.seat.keyboard_focus.clone().and_then(|focus| state.surfaces.get(&focus)).filter(|surface| surface.wl.client().map(|c| c.id()) == Some(client.id())).map(|surface| surface.wl.clone());
            if let Some(surface) = focus {
                resource.enter(&surface);
            }
            state.text_inputs.retain(|input| input.resource.is_alive());
            state.text_inputs.push(TextInput { resource, enabled: false, pending_enabled: None, commits: 0 });
        }
    }
}

impl Dispatch<ZwpTextInputV3, ()> for State {
    fn request(state: &mut Self, _: &Client, resource: &ZwpTextInputV3, request: zwp_text_input_v3::Request, _: &(), _: &DisplayHandle, _: &mut DataInit<'_, Self>) {
        let Some(input) = state.text_inputs.iter_mut().find(|input| &input.resource == resource) else { return };
        match request {
            zwp_text_input_v3::Request::Enable => input.pending_enabled = Some(true),
            zwp_text_input_v3::Request::Disable => input.pending_enabled = Some(false),
            zwp_text_input_v3::Request::Commit => {
                input.commits = input.commits.wrapping_add(1);
                if let Some(enabled) = input.pending_enabled.take() {
                    input.enabled = enabled;
                }
                state.report_text_input();
            }
            _ => {}
        }
    }

    fn destroyed(state: &mut Self, _: ClientId, resource: &ZwpTextInputV3, _: &()) {
        state.text_inputs.retain(|input| &input.resource != resource);
        state.report_text_input();
    }
}

// ---- svbox_allocator_v1: host-allocated buffers ----------------------------------------------------

impl Dispatch<SvboxAllocatorV1, ()> for State {
    fn request(state: &mut Self, _: &Client, _: &SvboxAllocatorV1, request: svbox_allocator_v1::Request, _: &(), _: &DisplayHandle, data_init: &mut DataInit<'_, Self>) {
        if let svbox_allocator_v1::Request::CreatePool { id, width, height, count } = request {
            let allocation = if !(16..=8192).contains(&width) || !(16..=8192).contains(&height) || !(1..=4).contains(&count) {
                Err(format!("{count} buffers of {width}x{height} is outside what the host offers"))
            } else {
                state.events.allocate(width, height, count)
            };
            match allocation {
                Ok(set) => {
                    let pool = data_init.init(id, Some(set.clone()));
                    pool.layout(set.width, set.height, set.stride_bytes, super::pixels::DRM_FORMAT_ABGR8888, 0, 0, set.size_bytes as u32, set.fds.len() as u32);
                    for (index, fd) in set.fds.iter().enumerate() {
                        if let Some(inode) = fd_inode(fd) {
                            state.host_buffers.insert(inode, (set.clone(), index as u32));
                        }
                        pool.buffer(index as u32, fd.as_fd());
                    }
                    pool.done();
                    state.counters.host_pools.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                }
                Err(reason) => {
                    let pool = data_init.init(id, None);
                    pool.failed(reason);
                }
            }
        }
    }
}

impl Dispatch<SvboxBufferPoolV1, Option<Arc<HostBuffers>>> for State {
    fn request(state: &mut Self, _: &Client, resource: &SvboxBufferPoolV1, request: svbox_buffer_pool_v1::Request, set: &Option<Arc<HostBuffers>>, _: &DisplayHandle, _: &mut DataInit<'_, Self>) {
        let (svbox_buffer_pool_v1::Request::Verify { index, frame, guest_crc }, Some(set)) = (request, set) else { return };
        // What the host CPU reads through its own mapping of the buffer...
        let cpu = State::map_host(set, index).map(|pixels| png::crc32_rgb(pixels.mapping.bytes(), set.width, set.height, set.stride_bytes as usize, ByteOrder::Rgba));
        // ...and what the host GPU samples from it, read back from the blit shader.
        let window = state.toplevels.values().find(|toplevel| toplevel.direct == Some(Direct::Host(set.id, index))).map(|toplevel| toplevel.id);
        let gpu = window.and_then(|window| state.events.verify_direct(window, index));
        let mut flags = 0;
        if cpu == Some(guest_crc) {
            flags |= 1;
        }
        if gpu == Some(guest_crc) {
            flags |= 2;
        }
        if window.is_some() {
            flags |= 4;
        }
        if flags & 3 == 3 {
            state.counters.verified.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        } else {
            state.counters.verify_failed.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        }
        super::log(&format!(
            "wayland: pixel check frame {frame}: guest {guest_crc:08x} host-cpu {} host-gpu {} direct {} -> {}",
            cpu.map(|crc| format!("{crc:08x}")).unwrap_or_else(|| "n/a".into()),
            gpu.map(|crc| format!("{crc:08x}")).unwrap_or_else(|| "n/a".into()),
            window.is_some(),
            if flags & 3 == 3 { "MATCH" } else { "MISMATCH" }
        ));
        resource.verified(index, frame, flags, cpu.unwrap_or(0), gpu.unwrap_or(0));
    }

    fn destroyed(state: &mut Self, _: ClientId, _: &SvboxBufferPoolV1, set: &Option<Arc<HostBuffers>>) {
        if let Some(set) = set {
            // Buffers already wrapped in wl_buffers keep the set alive; new imports of these
            // descriptors are no longer recognised.
            state.host_buffers.retain(|_, (other, _)| other.id != set.id);
        }
    }
}
