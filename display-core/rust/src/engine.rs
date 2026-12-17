//! The running display core inside the `:core` process (Android only).
//!
//! Four threads, none of which ever spins:
//!
//! * **render**: owns the output's GPU context (vendor Vulkan, or vendor EGL as the fallback). Sleeps in a channel receive until a command arrives or a
//!   paced frame is due. Static desktop: asleep. Detached output: asleep, and no GPU context.
//! * **x11**: connects to the guest's X server (reconnecting while one is wanted) and blocks in
//!   `poll()` for DAMAGE / RANDR / XFIXES events.
//! * **input**: sleeps in `poll()` on the shared channel's eventfd and forwards events with XTEST.
//! * **scanout**: accepts one whole-screen guest at a time on a private Unix socket.

use crate::channel::{Channel, CursorImage, InputEvent, CHANNEL_BYTES};
use crate::compositor::{Mode, ScanoutSink, SourceEvents, WindowedCompositor};
use crate::damage::Rect;
use crate::dmabuf::DmabufBuffer;
use crate::png::{self, ByteOrder};
use crate::render::{Command, Presenter, Renderer, SharedFrame, Stats};
use crate::scanout::{self, Message, PixelCheck};
use crate::tier;
use crate::x11::{FbSource, X11Compositor, X11Config};
use serde_json::{json, Value};
use std::ffi::{c_char, c_int, c_void, CStr, CString};
use std::os::unix::io::{AsRawFd, IntoRawFd, OwnedFd, RawFd};
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicU8, Ordering};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError, Sender, SyncSender};
use std::sync::{Arc, Condvar, Mutex, OnceLock};
use std::time::{Duration, Instant};

// ---- NDK layer (display-core/cpp) -------------------------------------------------------------

pub mod sys {
    use std::ffi::{c_char, c_int, c_void};

    #[repr(C)]
    pub struct Svp {
        _private: [u8; 0],
    }
    #[repr(C)]
    pub struct Svb {
        _private: [u8; 0],
    }
    #[repr(C)]
    pub struct ANativeWindow {
        _private: [u8; 0],
    }
    #[repr(C)]
    pub struct Vkp {
        _private: [u8; 0],
    }
    /// `vkp_dmabuf` of display-core/cpp/vk_presenter.h.
    #[repr(C)]
    pub struct VkpDmabuf {
        pub key: u64,
        pub fd: c_int,
        pub width: c_int,
        pub height: c_int,
        pub stride_bytes: c_int,
        pub offset_bytes: c_int,
        pub fourcc: u32,
    }

    extern "C" {
        pub fn svp_create(window: *mut ANativeWindow, width: c_int, height: c_int, error: *mut c_char, error_len: c_int) -> *mut Svp;
        pub fn svp_destroy(p: *mut Svp);
        pub fn svp_info(p: *mut Svp) -> *const c_char;
        pub fn svp_set_source_size(p: *mut Svp, width: c_int, height: c_int) -> c_int;
        pub fn svp_upload(p: *mut Svp, x: c_int, y: c_int, width: c_int, height: c_int, pixels: *const c_void, stride_pixels: c_int) -> c_int;
        pub fn svp_present_staging(p: *mut Svp, bgr: c_int, rects: *const i32, count: c_int) -> c_int;
        pub fn svp_present_buffer(p: *mut Svp, buffers: *mut Svb, index: c_int, rects: *const i32, count: c_int) -> c_int;
        pub fn svp_release_buffers(p: *mut Svp);
        pub fn svp_readback(p: *mut Svp, buffers: *mut Svb, index: c_int, bgr: c_int, width: c_int, height: c_int, out_rgba: *mut c_void) -> c_int;

        pub fn vkp_probe(json: *mut c_char, json_len: c_int) -> c_int;
        pub fn vkp_create(window: *mut ANativeWindow, width: c_int, height: c_int, error: *mut c_char, error_len: c_int) -> *mut Vkp;
        pub fn vkp_destroy(p: *mut Vkp);
        pub fn vkp_info(p: *mut Vkp) -> *const c_char;
        pub fn vkp_stats(p: *mut Vkp) -> *const c_char;
        pub fn vkp_set_source_size(p: *mut Vkp, width: c_int, height: c_int) -> c_int;
        pub fn vkp_upload(p: *mut Vkp, x: c_int, y: c_int, width: c_int, height: c_int, pixels: *const c_void, stride_pixels: c_int) -> c_int;
        pub fn vkp_present_staging(p: *mut Vkp, bgr: c_int, rects: *const i32, count: c_int) -> c_int;
        pub fn vkp_present_buffer(p: *mut Vkp, buffers: *mut Svb, index: c_int, rects: *const i32, count: c_int) -> c_int;
        pub fn vkp_release_buffers(p: *mut Vkp);
        pub fn vkp_readback(p: *mut Vkp, buffers: *mut Svb, index: c_int, bgr: c_int, width: c_int, height: c_int, out_rgba: *mut c_void) -> c_int;
        pub fn vkp_present_dmabuf(p: *mut Vkp, buffer: *const VkpDmabuf, sync_fd: c_int, rects: *const i32, count: c_int) -> c_int;
        pub fn vkp_readback_dmabuf(p: *mut Vkp, buffer: *const VkpDmabuf, out_rgba: *mut c_void) -> c_int;

        pub fn svb_alloc(width: c_int, height: c_int, count: c_int, error: *mut c_char, error_len: c_int) -> *mut Svb;
        pub fn svb_free(b: *mut Svb);
        pub fn svb_count(b: *mut Svb) -> c_int;
        pub fn svb_stride_pixels(b: *mut Svb) -> c_int;
        pub fn svb_size_bytes(b: *mut Svb) -> i64;
        pub fn svb_fd(b: *mut Svb, index: c_int) -> c_int;
        pub fn svb_lock(b: *mut Svb, index: c_int, pixels: *mut *const c_void) -> c_int;
        pub fn svb_unlock(b: *mut Svb, index: c_int) -> c_int;

        pub fn ANativeWindow_acquire(window: *mut ANativeWindow);
        pub fn ANativeWindow_release(window: *mut ANativeWindow);
        pub fn __android_log_write(priority: c_int, tag: *const c_char, text: *const c_char) -> c_int;
    }
}

pub fn log(text: &str) {
    if let Ok(text) = CString::new(text.replace('\0', " ")) {
        // SAFETY: both strings are NUL terminated and live across the call. 4 = ANDROID_LOG_INFO.
        unsafe { sys::__android_log_write(4, c"SVBoxDisplay".as_ptr(), text.as_ptr()) };
    }
}

macro_rules! dlog {
    ($($arg:tt)*) => { $crate::engine::log(&format!($($arg)*)) };
}

#[path = "engine_ext.rs"]
mod ext;

fn c_error(buffer: &[c_char]) -> String {
    // SAFETY: the C side always NUL-terminates inside the buffer.
    unsafe { CStr::from_ptr(buffer.as_ptr()) }.to_string_lossy().into_owned()
}

/// An owned reference on an `ANativeWindow`.
pub struct WindowRef(*mut sys::ANativeWindow);

// SAFETY: ANativeWindow is reference counted and thread safe; the pointer is only used to create
// the EGL surface on the render thread.
unsafe impl Send for WindowRef {}

impl WindowRef {
    /// # Safety
    /// `window` must be a valid `ANativeWindow*`; this takes an additional reference.
    pub unsafe fn acquire(window: *mut sys::ANativeWindow) -> WindowRef {
        sys::ANativeWindow_acquire(window);
        WindowRef(window)
    }
}

impl Drop for WindowRef {
    fn drop(&mut self) {
        // SAFETY: releasing the reference taken in `acquire`.
        unsafe { sys::ANativeWindow_release(self.0) };
    }
}

/// A set of linear `AHardwareBuffer`s shared with a scanout guest.
pub struct BufferSet {
    raw: *mut sys::Svb,
    pub width: u32,
    pub height: u32,
}

// SAFETY: the buffer set is immutable after allocation; lock/unlock are internally synchronised
// by gralloc, and the engine never locks the same buffer from two threads.
unsafe impl Send for BufferSet {}
unsafe impl Sync for BufferSet {}

impl BufferSet {
    pub fn alloc(width: u32, height: u32, count: u32) -> Result<BufferSet, String> {
        let mut error = [0 as c_char; 256];
        // SAFETY: the error buffer is writable for its stated length.
        let raw = unsafe { sys::svb_alloc(width as c_int, height as c_int, count as c_int, error.as_mut_ptr(), error.len() as c_int) };
        if raw.is_null() {
            return Err(c_error(&error));
        }
        Ok(BufferSet { raw, width, height })
    }

    pub fn count(&self) -> u32 {
        // SAFETY: `raw` is valid for the life of `self`.
        unsafe { sys::svb_count(self.raw) as u32 }
    }

    pub fn stride_bytes(&self) -> u32 {
        // SAFETY: as above.
        unsafe { sys::svb_stride_pixels(self.raw) as u32 * 4 }
    }

    pub fn size_bytes(&self) -> u64 {
        // SAFETY: as above.
        unsafe { sys::svb_size_bytes(self.raw).max(0) as u64 }
    }

    pub fn fds(&self) -> Vec<RawFd> {
        // SAFETY: as above.
        (0..self.count()).map(|index| unsafe { sys::svb_fd(self.raw, index as c_int) }).collect()
    }

    /// CRC of buffer `index` as the host CPU sees it through its own mapping.
    pub fn cpu_crc(&self, index: u32) -> Result<u32, String> {
        let mut pixels: *const c_void = std::ptr::null();
        // SAFETY: `pixels` receives a mapping valid until svb_unlock.
        let rc = unsafe { sys::svb_lock(self.raw, index as c_int, &mut pixels) };
        if rc != 0 || pixels.is_null() {
            return Err(format!("AHardwareBuffer_lock failed ({rc})"));
        }
        let stride = self.stride_bytes() as usize;
        // SAFETY: a locked buffer maps at least stride * height bytes.
        let bytes = unsafe { std::slice::from_raw_parts(pixels as *const u8, stride * self.height as usize) };
        let crc = png::crc32_rgb(bytes, self.width, self.height, stride, ByteOrder::Rgba);
        // SAFETY: unlocking the buffer locked above.
        unsafe { sys::svb_unlock(self.raw, index as c_int) };
        Ok(crc)
    }
}

impl Drop for BufferSet {
    fn drop(&mut self) {
        // SAFETY: freeing the set allocated in `alloc`. Textures made from it hold their own
        // references on the underlying buffers.
        unsafe { sys::svb_free(self.raw) };
    }
}

/// The vendor-EGL presenter.
pub struct EglPresenter {
    raw: *mut sys::Svp,
}

fn rect_array(rects: &[Rect]) -> Vec<i32> {
    rects.iter().flat_map(|r| [r.x as i32, r.y as i32, r.w as i32, r.h as i32]).collect()
}

impl Presenter for EglPresenter {
    type Window = WindowRef;
    type Buffers = BufferSet;

    fn create(window: WindowRef, width: u32, height: u32) -> Result<Self, String> {
        let mut error = [0 as c_char; 256];
        // SAFETY: the window reference is valid; the presenter takes its own reference.
        let raw = unsafe { sys::svp_create(window.0, width as c_int, height as c_int, error.as_mut_ptr(), error.len() as c_int) };
        if raw.is_null() {
            return Err(c_error(&error));
        }
        Ok(EglPresenter { raw })
    }

    fn info(&self) -> String {
        // SAFETY: svp_info returns a NUL-terminated string owned by the presenter.
        unsafe { CStr::from_ptr(sys::svp_info(self.raw)) }.to_string_lossy().into_owned()
    }

    fn set_source_size(&mut self, mode: Mode) -> Result<(), String> {
        // SAFETY: called on the render thread that created the presenter.
        match unsafe { sys::svp_set_source_size(self.raw, mode.width as c_int, mode.height as c_int) } {
            0 => Ok(()),
            code => Err(format!("staging texture {}x{} failed ({code})", mode.width, mode.height)),
        }
    }

    fn upload(&mut self, rect: Rect, frame: &dyn SharedFrame) -> Result<(), String> {
        let stride = frame.stride_bytes();
        let pixels = frame.pixels();
        let offset = rect.y as usize * stride + rect.x as usize * 4;
        let last = (rect.bottom() as usize - 1) * stride + rect.right() as usize * 4;
        if rect.is_empty() || last > pixels.len() {
            return Err(format!("upload {rect:?} is outside the framebuffer"));
        }
        // SAFETY: the rectangle lies inside `pixels` (checked above); GL reads `rect.h` rows of
        // `rect.w` pixels, `stride` bytes apart.
        let rc = unsafe {
            sys::svp_upload(self.raw, rect.x as c_int, rect.y as c_int, rect.w as c_int, rect.h as c_int, pixels[offset..].as_ptr() as *const c_void, (stride / 4) as c_int)
        };
        if rc == 0 {
            Ok(())
        } else {
            Err(format!("texture upload {rect:?} failed ({rc})"))
        }
    }

    fn present_staging(&mut self, order: ByteOrder, damage: &[Rect]) -> Result<u32, String> {
        let rects = rect_array(damage);
        // SAFETY: `rects` holds 4 ints per rectangle.
        let spent = unsafe { sys::svp_present_staging(self.raw, (order == ByteOrder::Bgra) as c_int, rects.as_ptr(), damage.len() as c_int) };
        if spent < 0 {
            return Err(format!("present failed ({spent})"));
        }
        Ok(spent as u32)
    }

    fn present_buffer(&mut self, buffers: &BufferSet, index: u32, damage: &[Rect]) -> Result<u32, String> {
        let rects = rect_array(damage);
        // SAFETY: as above; `buffers.raw` outlives the call.
        let spent = unsafe { sys::svp_present_buffer(self.raw, buffers.raw, index as c_int, rects.as_ptr(), damage.len() as c_int) };
        if spent < 0 {
            return Err(format!("present of scanout buffer {index} failed ({spent})"));
        }
        Ok(spent as u32)
    }

    fn readback_staging(&mut self, order: ByteOrder, mode: Mode) -> Result<Vec<u8>, String> {
        let mut out = vec![0u8; mode.width as usize * mode.height as usize * 4];
        // SAFETY: `out` holds width * height RGBA pixels.
        let rc = unsafe {
            sys::svp_readback(self.raw, std::ptr::null_mut(), 0, (order == ByteOrder::Bgra) as c_int, mode.width as c_int, mode.height as c_int, out.as_mut_ptr() as *mut c_void)
        };
        if rc == 0 {
            Ok(out)
        } else {
            Err(format!("readback failed ({rc})"))
        }
    }

    fn readback_buffer(&mut self, buffers: &BufferSet, index: u32, mode: Mode) -> Result<Vec<u8>, String> {
        let mut out = vec![0u8; mode.width as usize * mode.height as usize * 4];
        // SAFETY: as above.
        let rc = unsafe { sys::svp_readback(self.raw, buffers.raw, index as c_int, 0, mode.width as c_int, mode.height as c_int, out.as_mut_ptr() as *mut c_void) };
        if rc == 0 {
            Ok(out)
        } else {
            Err(format!("readback of scanout buffer {index} failed ({rc})"))
        }
    }

    fn release_buffers(&mut self) {
        // SAFETY: render thread; the presenter is valid.
        unsafe { sys::svp_release_buffers(self.raw) };
    }
}

impl Drop for EglPresenter {
    fn drop(&mut self) {
        // SAFETY: destroying the presenter on the thread that created it.
        unsafe { sys::svp_destroy(self.raw) };
    }
}

// ---- vendor Vulkan presenter -----------------------------------------------------------------------

/// Which presenter new outputs get. Set by `configure` (`"presenter": "auto" | "vulkan" | "egl"`).
static PRESENTER_PREFERENCE: AtomicU8 = AtomicU8::new(PREFER_AUTO);
const PREFER_AUTO: u8 = 0;
const PREFER_VULKAN: u8 = 1;
const PREFER_EGL: u8 = 2;
/// Set when a Vulkan presenter could not be created for a real output: the compositor stops
/// handing out client dma-bufs, which only Vulkan can show.
static VULKAN_FAILED: AtomicBool = AtomicBool::new(false);

/// What the vendor Vulkan driver offers, probed once without a surface.
pub fn vulkan_probe() -> &'static (bool, Value) {
    static PROBE: OnceLock<(bool, Value)> = OnceLock::new();
    PROBE.get_or_init(|| {
        let mut json = [0 as c_char; 768];
        // SAFETY: the buffer is writable for its stated length and is NUL-terminated by the callee.
        let ok = unsafe { sys::vkp_probe(json.as_mut_ptr(), json.len() as c_int) } == 1;
        let value = serde_json::from_str(&c_error(&json)).unwrap_or_else(|_| json!({"ok": ok}));
        dlog!("vulkan probe: {value}");
        (ok, value)
    })
}

/// True when outputs present with Vulkan, i.e. when a client-allocated dma-buf can be shown
/// without a CPU copy.
pub fn vulkan_wanted() -> bool {
    PRESENTER_PREFERENCE.load(Ordering::SeqCst) != PREFER_EGL && !VULKAN_FAILED.load(Ordering::SeqCst) && {
        let (ok, caps) = vulkan_probe();
        *ok && caps["swapchain"] == json!(true)
    }
}

/// Whether the Vulkan presenter can import what a stock Mesa client allocates.
pub fn dmabuf_import_available() -> bool {
    vulkan_wanted() && {
        let caps = &vulkan_probe().1;
        caps["dma_buf"] == json!(true) && (caps["linear_dmabuf_image_bgra"] == json!(true) || caps["dmabuf_buffer"] == json!(true))
    }
}

/// The vendor-Vulkan presenter (display-core/cpp/vk_presenter.cpp).
pub struct VkPresenter {
    raw: *mut sys::Vkp,
}

fn vkp_dmabuf(buffer: &DmabufBuffer) -> sys::VkpDmabuf {
    sys::VkpDmabuf {
        key: buffer.key,
        fd: buffer.fd.as_raw_fd(),
        width: buffer.width as c_int,
        height: buffer.height as c_int,
        stride_bytes: buffer.stride_bytes as c_int,
        offset_bytes: buffer.offset_bytes as c_int,
        fourcc: buffer.fourcc,
    }
}

impl VkPresenter {
    fn create(window: *mut sys::ANativeWindow, width: u32, height: u32) -> Result<Self, String> {
        let mut error = [0 as c_char; 256];
        // SAFETY: the window is valid for the call; the presenter takes its own reference.
        let raw = unsafe { sys::vkp_create(window, width as c_int, height as c_int, error.as_mut_ptr(), error.len() as c_int) };
        if raw.is_null() {
            return Err(c_error(&error));
        }
        Ok(VkPresenter { raw })
    }
}

impl Drop for VkPresenter {
    fn drop(&mut self) {
        // SAFETY: destroying the presenter on the thread that created it.
        unsafe { sys::vkp_destroy(self.raw) };
    }
}

/// The presenter of one output: vendor Vulkan when the driver has what is needed, vendor EGL
/// (the presenter of Stages 2 and 3) otherwise or when asked for.
pub enum AnyPresenter {
    Egl(EglPresenter),
    Vulkan(VkPresenter),
}

fn check_upload(rect: Rect, frame: &dyn SharedFrame) -> Result<usize, String> {
    let stride = frame.stride_bytes();
    let offset = rect.y as usize * stride + rect.x as usize * 4;
    let last = (rect.bottom() as usize).saturating_sub(1) * stride + rect.right() as usize * 4;
    if rect.is_empty() || last > frame.pixels().len() {
        return Err(format!("upload {rect:?} is outside the framebuffer"));
    }
    Ok(offset)
}

impl Presenter for AnyPresenter {
    type Window = WindowRef;
    type Buffers = BufferSet;

    fn create(window: WindowRef, width: u32, height: u32) -> Result<Self, String> {
        if vulkan_wanted() {
            match VkPresenter::create(window.0, width, height) {
                Ok(presenter) => return Ok(AnyPresenter::Vulkan(presenter)),
                Err(error) => {
                    // The proven path still works; say why the first choice did not.
                    dlog!("vulkan presenter failed ({error}); this and later outputs use EGL");
                    VULKAN_FAILED.store(true, Ordering::SeqCst);
                    if PRESENTER_PREFERENCE.load(Ordering::SeqCst) == PREFER_VULKAN {
                        dlog!("presenter preference is 'vulkan', but the fallback is taken rather than showing nothing");
                    }
                }
            }
        }
        EglPresenter::create(window, width, height).map(AnyPresenter::Egl)
    }

    fn info(&self) -> String {
        match self {
            AnyPresenter::Egl(egl) => egl.info(),
            // SAFETY: vkp_info returns a NUL-terminated string owned by the presenter.
            AnyPresenter::Vulkan(vk) => unsafe { CStr::from_ptr(sys::vkp_info(vk.raw)) }.to_string_lossy().into_owned(),
        }
    }

    fn set_source_size(&mut self, mode: Mode) -> Result<(), String> {
        match self {
            AnyPresenter::Egl(egl) => egl.set_source_size(mode),
            // SAFETY: called on the render thread that created the presenter.
            AnyPresenter::Vulkan(vk) => match unsafe { sys::vkp_set_source_size(vk.raw, mode.width as c_int, mode.height as c_int) } {
                0 => Ok(()),
                code => Err(format!("staging image {}x{} failed ({code})", mode.width, mode.height)),
            },
        }
    }

    fn upload(&mut self, rect: Rect, frame: &dyn SharedFrame) -> Result<(), String> {
        match self {
            AnyPresenter::Egl(egl) => egl.upload(rect, frame),
            AnyPresenter::Vulkan(vk) => {
                let offset = check_upload(rect, frame)?;
                // SAFETY: the rectangle lies inside `pixels` (checked above); the presenter reads
                // `rect.h` rows of `rect.w` pixels, one stride apart.
                let rc = unsafe {
                    sys::vkp_upload(vk.raw, rect.x as c_int, rect.y as c_int, rect.w as c_int, rect.h as c_int, frame.pixels()[offset..].as_ptr() as *const c_void, (frame.stride_bytes() / 4) as c_int)
                };
                if rc == 0 {
                    Ok(())
                } else {
                    Err(format!("staging upload {rect:?} failed ({rc})"))
                }
            }
        }
    }

    fn present_staging(&mut self, order: ByteOrder, damage: &[Rect]) -> Result<u32, String> {
        match self {
            AnyPresenter::Egl(egl) => egl.present_staging(order, damage),
            AnyPresenter::Vulkan(vk) => {
                let rects = rect_array(damage);
                // SAFETY: `rects` holds 4 ints per rectangle.
                let spent = unsafe { sys::vkp_present_staging(vk.raw, (order == ByteOrder::Bgra) as c_int, rects.as_ptr(), damage.len() as c_int) };
                if spent < 0 {
                    return Err(format!("vulkan present failed ({spent})"));
                }
                Ok(spent as u32)
            }
        }
    }

    fn present_buffer(&mut self, buffers: &BufferSet, index: u32, damage: &[Rect]) -> Result<u32, String> {
        match self {
            AnyPresenter::Egl(egl) => egl.present_buffer(buffers, index, damage),
            AnyPresenter::Vulkan(vk) => {
                let rects = rect_array(damage);
                // SAFETY: as above; `buffers.raw` outlives the call.
                let spent = unsafe { sys::vkp_present_buffer(vk.raw, buffers.raw, index as c_int, rects.as_ptr(), damage.len() as c_int) };
                if spent < 0 {
                    return Err(format!("vulkan present of scanout buffer {index} failed ({spent})"));
                }
                Ok(spent as u32)
            }
        }
    }

    fn readback_staging(&mut self, order: ByteOrder, mode: Mode) -> Result<Vec<u8>, String> {
        match self {
            AnyPresenter::Egl(egl) => egl.readback_staging(order, mode),
            AnyPresenter::Vulkan(vk) => {
                let mut out = vec![0u8; mode.width as usize * mode.height as usize * 4];
                // SAFETY: `out` holds width * height RGBA pixels.
                let rc = unsafe {
                    sys::vkp_readback(vk.raw, std::ptr::null_mut(), 0, (order == ByteOrder::Bgra) as c_int, mode.width as c_int, mode.height as c_int, out.as_mut_ptr() as *mut c_void)
                };
                if rc == 0 {
                    Ok(out)
                } else {
                    Err(format!("vulkan readback failed ({rc})"))
                }
            }
        }
    }

    fn readback_buffer(&mut self, buffers: &BufferSet, index: u32, mode: Mode) -> Result<Vec<u8>, String> {
        match self {
            AnyPresenter::Egl(egl) => egl.readback_buffer(buffers, index, mode),
            AnyPresenter::Vulkan(vk) => {
                let mut out = vec![0u8; mode.width as usize * mode.height as usize * 4];
                // SAFETY: as above.
                let rc = unsafe { sys::vkp_readback(vk.raw, buffers.raw, index as c_int, 0, mode.width as c_int, mode.height as c_int, out.as_mut_ptr() as *mut c_void) };
                if rc == 0 {
                    Ok(out)
                } else {
                    Err(format!("vulkan readback of scanout buffer {index} failed ({rc})"))
                }
            }
        }
    }

    fn release_buffers(&mut self) {
        match self {
            AnyPresenter::Egl(egl) => egl.release_buffers(),
            // SAFETY: render thread; the presenter is valid.
            AnyPresenter::Vulkan(vk) => unsafe { sys::vkp_release_buffers(vk.raw) },
        }
    }

    fn kind(&self) -> &'static str {
        match self {
            AnyPresenter::Egl(_) => "egl",
            AnyPresenter::Vulkan(_) => "vulkan",
        }
    }

    fn supports_dmabuf(&self) -> bool {
        matches!(self, AnyPresenter::Vulkan(_)) && dmabuf_import_available()
    }

    fn present_dmabuf(&mut self, buffer: &DmabufBuffer, fence: Option<OwnedFd>, damage: &[Rect]) -> Result<u32, String> {
        let AnyPresenter::Vulkan(vk) = self else { return Err("the EGL presenter cannot import a client-allocated dma-buf".into()) };
        let rects = rect_array(damage);
        let description = vkp_dmabuf(buffer);
        // The presenter consumes the fence descriptor, whatever the outcome.
        let sync_fd = fence.map(IntoRawFd::into_raw_fd).unwrap_or(-1);
        // SAFETY: `description` and `rects` live across the call; `sync_fd` is handed over.
        let spent = unsafe { sys::vkp_present_dmabuf(vk.raw, &description, sync_fd, rects.as_ptr(), damage.len() as c_int) };
        if spent < 0 {
            return Err(format!("vulkan present of a client dma-buf failed ({spent})"));
        }
        Ok(spent as u32)
    }

    fn readback_dmabuf(&mut self, buffer: &DmabufBuffer) -> Result<Vec<u8>, String> {
        let AnyPresenter::Vulkan(vk) = self else { return Err("the EGL presenter cannot import a client-allocated dma-buf".into()) };
        let mut out = vec![0u8; buffer.width as usize * buffer.height as usize * 4];
        let description = vkp_dmabuf(buffer);
        // SAFETY: `out` holds width * height RGBA pixels of the buffer described.
        let rc = unsafe { sys::vkp_readback_dmabuf(vk.raw, &description, out.as_mut_ptr() as *mut c_void) };
        if rc == 0 {
            Ok(out)
        } else {
            Err(format!("vulkan readback of a client dma-buf failed ({rc})"))
        }
    }

    fn counters(&self) -> Option<String> {
        match self {
            AnyPresenter::Egl(_) => None,
            // SAFETY: vkp_stats returns a NUL-terminated string owned by the presenter.
            AnyPresenter::Vulkan(vk) => Some(unsafe { CStr::from_ptr(sys::vkp_stats(vk.raw)) }.to_string_lossy().into_owned()),
        }
    }
}

/// The X server's framebuffer as the render loop sees it.
struct XFrame(Arc<X11Compositor>);

impl SharedFrame for XFrame {
    fn pixels(&self) -> &[u8] {
        self.0.fb.pixels()
    }
    fn stride_bytes(&self) -> usize {
        self.0.fb.layout.stride_bytes
    }
    fn byte_order(&self) -> ByteOrder {
        ByteOrder::Bgra
    }
}

// ---- shared-memory channel owned by `:core` ---------------------------------------------------

struct ChannelMap {
    view: Channel,
    memory: RawFd,
    event: RawFd,
}

impl ChannelMap {
    fn create() -> Result<ChannelMap, String> {
        // SAFETY: plain syscalls; every result is checked.
        unsafe {
            let memory = libc::memfd_create(c"svbox-display-channel".as_ptr(), libc::MFD_CLOEXEC);
            if memory < 0 {
                return Err(format!("memfd_create: {}", std::io::Error::last_os_error()));
            }
            if libc::ftruncate(memory, CHANNEL_BYTES as libc::off_t) != 0 {
                return Err(format!("ftruncate: {}", std::io::Error::last_os_error()));
            }
            let base = libc::mmap(std::ptr::null_mut(), CHANNEL_BYTES, libc::PROT_READ | libc::PROT_WRITE, libc::MAP_SHARED, memory, 0);
            if base == libc::MAP_FAILED {
                return Err(format!("mmap: {}", std::io::Error::last_os_error()));
            }
            let event = libc::eventfd(0, libc::EFD_CLOEXEC | libc::EFD_NONBLOCK);
            if event < 0 {
                return Err(format!("eventfd: {}", std::io::Error::last_os_error()));
            }
            let view = Channel::from_raw(base as *mut u8);
            view.init();
            Ok(ChannelMap { view, memory, event })
        }
    }
}

// ---- engine --------------------------------------------------------------------------------------

type Cmd = Command<AnyPresenter>;

enum Msg {
    Cmd(Cmd),
    Stats(SyncSender<Stats>),
    /// Reply after everything queued before it was handled.
    Sync(SyncSender<()>),
    Capture(PathBuf, SyncSender<Value>),
    VerifyBuffer(u32, SyncSender<Option<u32>>),
    /// CRC-32 of the client dma-buf on screen as the GPU samples it, with the buffer's key.
    VerifyDmabuf(SyncSender<Option<(u64, u32)>>),
    /// Writes what the blit produces for the directly presented buffer as a PNG.
    CaptureDirect(PathBuf, SyncSender<Value>),
    PixelCheck(PixelCheck),
}

#[derive(Clone, Default, PartialEq)]
struct Desired {
    x11: Option<X11Config>,
    mode: Option<Mode>,
    scanout_socket: Option<PathBuf>,
    /// The embedded Wayland compositor (the desktop's display server when set).
    wayland: Option<ext::WlConfig>,
    audio: Option<ext::AudioConfig>,
}

#[derive(Default)]
struct Status {
    x11_state: &'static str,
    x11_detail: String,
    x11_connects: u64,
    scanout_state: &'static str,
    scanout_detail: String,
    scanout_clients: u64,
    scanout_flips: u64,
    scanout_verified: u64,
    scanout_failed: u64,
    scanout_fences: u64,
    scanout_buffers: u32,
    scanout_bytes: u64,
    cursor: Option<(u32, u32, u32)>,
}

struct Shared {
    desired: Mutex<Desired>,
    wake: Condvar,
    compositor: Mutex<Option<Arc<X11Compositor>>>,
    presenting: AtomicBool,
    channel: ChannelMap,
    status: Mutex<Status>,
    input_events: AtomicU64,
    input_errors: AtomicU64,
    tx: Mutex<Sender<Msg>>,
    started: Instant,
    ext: ext::Ext,
}

impl Shared {
    fn send(&self, msg: Msg) {
        let _ = self.tx.lock().unwrap().send(msg);
    }

    fn now_us(&self) -> u64 {
        self.started.elapsed().as_micros() as u64
    }

    fn compositor(&self) -> Option<Arc<X11Compositor>> {
        self.compositor.lock().unwrap().clone()
    }

    /// Keeps the X11 status line in step with the current RandR mode.
    fn note_mode(&self, mode: Mode) {
        let mut status = self.status.lock().unwrap();
        if status.x11_state == "Running" {
            let stride = self.compositor().map(|compositor| compositor.fb.layout.stride_pixels()).unwrap_or(0);
            status.x11_detail = format!("{}x{} via x11 ({stride} px stride)", mode.width, mode.height);
        }
    }
}

impl SourceEvents for Shared {
    fn damage(&self, rect: Rect) {
        self.send(Msg::Cmd(Command::Damage(rect)));
    }

    fn mode_changed(&self, mode: Mode) {
        self.note_mode(mode);
        self.channel.view.set_desktop_size(mode.width, mode.height);
        self.send(Msg::Cmd(Command::Mode(mode)));
    }

    fn cursor_changed(&self, cursor: CursorImage) {
        self.status.lock().unwrap().cursor = Some((cursor.serial, cursor.width, cursor.height));
        self.channel.view.write_cursor(&cursor);
    }

    fn selection_changed(&self, text: String) {
        self.ext.guest_copied(text);
    }
}

pub struct Engine {
    shared: Arc<Shared>,
}

static ENGINE: OnceLock<Result<Engine, String>> = OnceLock::new();

impl Engine {
    /// The process-wide engine, started on first use.
    pub fn global() -> Result<&'static Engine, String> {
        ENGINE.get_or_init(Engine::start).as_ref().map_err(Clone::clone)
    }

    fn start() -> Result<Engine, String> {
        let channel = ChannelMap::create()?;
        let (tx, rx) = mpsc::channel();
        let shared = Arc::new(Shared {
            desired: Mutex::new(Desired::default()),
            wake: Condvar::new(),
            compositor: Mutex::new(None),
            presenting: AtomicBool::new(false),
            channel,
            status: Mutex::new(Status { x11_state: "Idle", scanout_state: "Off", ..Status::default() }),
            input_events: AtomicU64::new(0),
            input_errors: AtomicU64::new(0),
            tx: Mutex::new(tx),
            started: Instant::now(),
            ext: ext::Ext::new(),
        });
        let spawn = |name: &str, body: Box<dyn FnOnce() + Send>| {
            std::thread::Builder::new().name(name.into()).spawn(body).map(|_| ()).map_err(|e| format!("cannot start {name} thread: {e}"))
        };
        let render = shared.clone();
        spawn("svbox-render", Box::new(move || render_thread(render, rx)))?;
        let x11 = shared.clone();
        spawn("svbox-x11", Box::new(move || x11_thread(x11)))?;
        let input = shared.clone();
        spawn("svbox-input", Box::new(move || input_thread(input)))?;
        let scanout = shared.clone();
        spawn("svbox-scanout", Box::new(move || scanout_thread(scanout)))?;
        dlog!("display engine {} started", crate::VERSION);
        Ok(Engine { shared })
    }

    /// Applies the wanted configuration:
    /// `{"x11": {"socket", "framebuffer", "cookie"} | null, "mode": {"width", "height"}, "scanout_socket": path | null,
    ///   "wayland": {"socket", "scale_120", "xwayland": {"socket", "cookie"}} | null, "audio": {"socket", "pulse_socket"} | null}`.
    pub fn configure(&self, config: &Value) -> Result<(), String> {
        let x11 = match config.get("x11") {
            Some(Value::Object(x)) => Some(X11Config {
                socket: PathBuf::from(x.get("socket").and_then(Value::as_str).ok_or("x11.socket missing")?),
                framebuffer: match (x.get("framebuffer").and_then(Value::as_str), x.get("framebuffer_socket").and_then(Value::as_str)) {
                    (Some(path), _) => FbSource::File(PathBuf::from(path)),
                    (None, Some(socket)) => FbSource::Handoff {
                        socket: PathBuf::from(socket),
                        generation: x.get("framebuffer_generation").and_then(Value::as_u64).unwrap_or(0),
                    },
                    (None, None) => return Err("x11.framebuffer or x11.framebuffer_socket missing".into()),
                },
                cookie: decode_hex(x.get("cookie").and_then(Value::as_str).unwrap_or(""))?,
            }),
            _ => None,
        };
        let mode = config.get("mode").and_then(|mode| {
            let width = mode.get("width")?.as_u64()? as u32;
            let height = mode.get("height")?.as_u64()? as u32;
            (width > 0 && height > 0 && width <= 8192 && height <= 8192).then_some(Mode::new(width, height))
        });
        let scanout_socket = config.get("scanout_socket").and_then(Value::as_str).map(PathBuf::from);
        let wayland = config.get("wayland").and_then(|wayland| {
            let xwayland = wayland.get("xwayland").and_then(|x| {
                Some((PathBuf::from(x.get("socket")?.as_str()?), decode_hex(x.get("cookie").and_then(Value::as_str).unwrap_or("")).ok()?))
            });
            Some(ext::WlConfig {
                socket: PathBuf::from(wayland.get("socket")?.as_str()?),
                scale_120: wayland.get("scale_120").and_then(Value::as_u64).unwrap_or(120) as u32,
                xwayland,
                promote_new: wayland.get("promote_new").and_then(Value::as_bool).unwrap_or(false),
            })
        });
        let audio = config.get("audio").and_then(|audio| {
            Some(ext::AudioConfig {
                socket: PathBuf::from(audio.get("socket")?.as_str()?),
                pulse_socket: audio.get("pulse_socket").and_then(Value::as_str).map(PathBuf::from),
                low_latency: audio.get("low_latency").and_then(Value::as_bool).unwrap_or(false),
            })
        });
        let preference = match config.get("presenter").and_then(Value::as_str) {
            Some("egl") => PREFER_EGL,
            Some("vulkan") => PREFER_VULKAN,
            _ => PREFER_AUTO,
        };
        if PRESENTER_PREFERENCE.swap(preference, Ordering::SeqCst) != preference {
            // A new choice gets a fresh chance; outputs pick it up the next time they attach.
            VULKAN_FAILED.store(false, Ordering::SeqCst);
            dlog!("presenter preference: {}", ["auto", "vulkan", "egl"][preference as usize]);
            if let Some(compositor) = self.shared.ext.compositor() {
                compositor.refresh_all();
            }
        }
        ext::apply_stage4(&self.shared, config);
        let wanted = Desired { x11, mode, scanout_socket, wayland, audio };
        let (x11_changed, mode_changed) = {
            let mut desired = self.shared.desired.lock().unwrap();
            let changed = (desired.x11 != wanted.x11, desired.mode != wanted.mode);
            *desired = wanted.clone();
            changed
        };
        self.shared.wake.notify_all();
        ext::apply_wayland(&self.shared);
        ext::apply_audio(&self.shared);
        if x11_changed {
            // The X thread reconnects with the new configuration (or waits if there is none).
            if let Some(compositor) = self.shared.compositor() {
                compositor.close();
            }
        } else if mode_changed {
            if let (Some(mode), Some(compositor)) = (wanted.mode, self.shared.compositor()) {
                apply_mode(&self.shared, &compositor, mode)?;
            }
        }
        Ok(())
    }

    /// Hot-plugs the output. The presenter is created on the render thread.
    pub fn attach(&self, window: WindowRef, width: u32, height: u32) -> Result<(), String> {
        if width == 0 || height == 0 {
            return Err("surface has no size".into());
        }
        if !tier::check_budget_for_size(width, height, tier::GPU_SOFT_BUDGET) {
            return Err(format!("{width}x{height} output exceeds the {} MB GPU budget", tier::GPU_SOFT_BUDGET >> 20));
        }
        self.shared.presenting.store(true, Ordering::SeqCst);
        if let Some(compositor) = self.shared.compositor() {
            compositor.set_presenting(true)?;
        }
        self.shared.send(Msg::Cmd(Command::Attach { window, width, height }));
        self.sync();
        ext::main_output_changed(&self.shared);
        Ok(())
    }

    /// Hot-unplugs the output. Returns after the GPU context is gone.
    pub fn detach(&self) {
        self.shared.presenting.store(false, Ordering::SeqCst);
        if let Some(compositor) = self.shared.compositor() {
            let _ = compositor.set_presenting(false);
        }
        self.shared.send(Msg::Cmd(Command::Detach));
        self.sync();
        ext::main_output_changed(&self.shared);
    }

    fn sync(&self) {
        let (tx, rx) = mpsc::sync_channel(1);
        self.shared.send(Msg::Sync(tx));
        let _ = rx.recv_timeout(Duration::from_secs(5));
    }

    pub fn stats(&self) -> Value {
        let (tx, rx) = mpsc::sync_channel(1);
        self.shared.send(Msg::Stats(tx));
        let display = rx.recv_timeout(Duration::from_secs(2)).ok();
        let status = self.shared.status.lock().unwrap();
        let channel = &self.shared.channel.view;
        let gpu_bytes = display.as_ref().map(|stats| stats.gpu_bytes).unwrap_or(0) + status.scanout_bytes;
        let extension = ext::stats(&self.shared);
        let preference = PRESENTER_PREFERENCE.load(Ordering::SeqCst);
        // Probing creates a Vulkan device: report it only when Vulkan may actually be used.
        let preference_name = ["auto", "vulkan", "egl"][preference.min(2) as usize];
        let probe = if preference == PREFER_EGL { Value::Null } else { vulkan_probe().1.clone() };
        let mut stats = json!({
            "version": crate::VERSION,
            "presenter": {
                "preference": preference_name,
                "vulkan": vulkan_wanted(),
                "vulkan_failed": VULKAN_FAILED.load(Ordering::SeqCst),
                "client_dmabuf_zero_copy": dmabuf_import_available(),
                "probe": probe,
            },
            "uptime_ms": self.shared.started.elapsed().as_millis() as u64,
            "display": display,
            "gpu_bytes": gpu_bytes,
            "gpu_budget_bytes": tier::GPU_SOFT_BUDGET,
            "x11": {
                "state": status.x11_state,
                "detail": status.x11_detail,
                "connects": status.x11_connects,
                "presenting": self.shared.presenting.load(Ordering::SeqCst),
            },
            "input": {
                "events": self.shared.input_events.load(Ordering::Relaxed),
                "errors": self.shared.input_errors.load(Ordering::Relaxed),
                "dropped": channel.dropped(),
                "pending": channel.pending(),
            },
            "cursor": status.cursor.map(|(serial, width, height)| json!({"serial": serial, "width": width, "height": height, "generation": channel.cursor_generation()})),
            "scanout": {
                "state": status.scanout_state,
                "detail": status.scanout_detail,
                "clients": status.scanout_clients,
                "flips": status.scanout_flips,
                "fences": status.scanout_fences,
                "verified": status.scanout_verified,
                "failed": status.scanout_failed,
                "buffers": status.scanout_buffers,
                "bytes": status.scanout_bytes,
            },
        });
        if let (Some(stats), Some(extension)) = (stats.as_object_mut(), extension.as_object()) {
            stats.extend(extension.clone());
        }
        stats
    }

    /// Writes pixel-exact PNGs of the desktop into `dir` and reports their checksums.
    pub fn capture(&self, dir: &Path) -> Value {
        let (tx, rx) = mpsc::sync_channel(1);
        self.shared.send(Msg::Capture(dir.to_path_buf(), tx));
        rx.recv_timeout(Duration::from_secs(30)).unwrap_or_else(|_| json!({"error": "render thread did not answer"}))
    }

    /// Duplicates of the channel's shared memory and eventfd, for the UI process.
    pub fn channel_fds(&self) -> Result<(RawFd, RawFd), String> {
        // SAFETY: duplicating descriptors this process owns.
        let (memory, event) = unsafe { (libc::fcntl(self.shared.channel.memory, libc::F_DUPFD_CLOEXEC, 3), libc::fcntl(self.shared.channel.event, libc::F_DUPFD_CLOEXEC, 3)) };
        if memory < 0 || event < 0 {
            return Err(format!("dup: {}", std::io::Error::last_os_error()));
        }
        Ok((memory, event))
    }
}

fn decode_hex(text: &str) -> Result<Vec<u8>, String> {
    if text.len() % 2 != 0 {
        return Err("cookie is not hex".into());
    }
    (0..text.len()).step_by(2).map(|at| u8::from_str_radix(&text[at..at + 2], 16).map_err(|_| "cookie is not hex".to_string())).collect()
}

fn apply_mode(shared: &Shared, compositor: &X11Compositor, mode: Mode) -> Result<(), String> {
    compositor.set_mode(mode)?;
    shared.note_mode(mode);
    shared.channel.view.set_desktop_size(mode.width, mode.height);
    shared.send(Msg::Cmd(Command::Mode(mode)));
    dlog!("x11: mode {}x{}", mode.width, mode.height);
    Ok(())
}

fn render_thread(shared: Arc<Shared>, rx: Receiver<Msg>) {
    let mut renderer = Renderer::<AnyPresenter>::new(Mode::from(tier::Tier::default()));
    let mut wait: Option<u64> = None;
    loop {
        let first = match wait {
            None => match rx.recv() {
                Ok(msg) => Some(msg),
                Err(_) => return,
            },
            Some(micros) => match rx.recv_timeout(Duration::from_micros(micros)) {
                Ok(msg) => Some(msg),
                Err(RecvTimeoutError::Timeout) => None,
                Err(RecvTimeoutError::Disconnected) => return,
            },
        };
        let mut next = first;
        while let Some(msg) = next {
            match msg {
                Msg::Cmd(command) => {
                    let lifecycle = matches!(command, Command::Attach { .. } | Command::Detach);
                    let vulkan_failed = VULKAN_FAILED.load(Ordering::SeqCst);
                    renderer.handle(command);
                    if VULKAN_FAILED.load(Ordering::SeqCst) != vulkan_failed {
                        // This output fell back to EGL: windows that were handing client
                        // buffers to the GPU must be composed again.
                        if let Some(compositor) = shared.ext.compositor() {
                            compositor.refresh_all();
                        }
                    }
                    if lifecycle {
                        dlog!("output {}", if renderer.attached() { "attached" } else { "detached: GPU context released" });
                    }
                }
                Msg::Stats(reply) => {
                    let _ = reply.send(renderer.stats(shared.now_us()));
                }
                Msg::Sync(reply) => {
                    let _ = reply.send(());
                }
                Msg::Capture(dir, reply) => {
                    let _ = reply.send(capture(&mut renderer, &dir));
                }
                Msg::VerifyBuffer(index, reply) => {
                    let mode = renderer.mode();
                    let crc = renderer.readback_buffer(index).ok().map(|rgba| png::crc32_rgb(&rgba, mode.width, mode.height, mode.width as usize * 4, ByteOrder::Rgba));
                    let _ = reply.send(crc);
                }
                Msg::VerifyDmabuf(reply) => {
                    let key = renderer.current_dmabuf().map(|buffer| buffer.key);
                    let crc = renderer.readback_dmabuf().ok().map(|(rgba, width, height)| png::crc32_rgb(&rgba, width, height, width as usize * 4, ByteOrder::Rgba));
                    let _ = reply.send(key.zip(crc));
                }
                Msg::CaptureDirect(path, reply) => {
                    let _ = reply.send(capture_direct(&mut renderer, &path));
                }
                Msg::PixelCheck(check) => renderer.record_pixel_check(check),
            }
            next = rx.try_recv().ok();
        }
        wait = renderer.step(shared.now_us());
    }
}

fn capture(renderer: &mut Renderer<AnyPresenter>, dir: &Path) -> Value {
    let mode = renderer.mode();
    let mut result = json!({"width": mode.width, "height": mode.height, "dir": dir});
    if let Err(error) = std::fs::create_dir_all(dir) {
        result["error"] = json!(format!("{}: {error}", dir.display()));
        return result;
    }
    let write = |name: &str, pixels: &[u8], stride: usize, order: ByteOrder| -> Result<String, String> {
        let path = dir.join(name);
        let mut file = std::io::BufWriter::new(std::fs::File::create(&path).map_err(|e| e.to_string())?);
        png::write_rgb(&mut file, pixels, mode.width, mode.height, stride, order).map_err(|e| e.to_string())?;
        Ok(path.to_string_lossy().into_owned())
    };
    if let Some(frame) = renderer.shared_frame() {
        // What the X server holds.
        match write("x11-framebuffer.png", frame.pixels(), frame.stride_bytes(), frame.byte_order()) {
            Ok(path) => result["framebuffer_png"] = json!(path),
            Err(error) => result["framebuffer_error"] = json!(error),
        }
    }
    // What the blit puts on the Surface, read back from the vendor GPU.
    match renderer.verify_staging() {
        Ok(check) => {
            result["source_crc"] = json!(format!("{:08x}", check.source_crc));
            result["presented_crc"] = json!(format!("{:08x}", check.presented_crc));
            result["match"] = json!(check.matches);
            result["source_stable"] = json!(check.stable);
            match write("presented.png", &check.rgba, mode.width as usize * 4, ByteOrder::Rgba) {
                Ok(path) => result["presented_png"] = json!(path),
                Err(error) => result["presented_error"] = json!(error),
            }
        }
        Err(error) => result["presented_error"] = json!(error),
    }
    result
}

/// Writes the directly presented buffer (a client dma-buf, or host scanout buffer 0..) to
/// `path` as the vendor GPU samples it: the in-app framebuffer of a full-screen GPU client.
fn capture_direct(renderer: &mut Renderer<AnyPresenter>, path: &Path) -> Value {
    let (source, read) = match renderer.current_dmabuf() {
        Some(buffer) => (format!("client dma-buf {}x{} (key {})", buffer.width, buffer.height, buffer.key), renderer.readback_dmabuf()),
        None => ("host scanout buffer".to_string(), renderer.readback_scanout(renderer.current_scanout_index())),
    };
    match read {
        Ok((rgba, width, height)) => {
            let crc = png::crc32_rgb(&rgba, width, height, width as usize * 4, ByteOrder::Rgba);
            if let Some(parent) = path.parent() {
                let _ = std::fs::create_dir_all(parent);
            }
            let written = std::fs::File::create(path).map_err(|e| e.to_string()).and_then(|file| {
                let mut file = std::io::BufWriter::new(file);
                png::write_rgb(&mut file, &rgba, width, height, width as usize * 4, ByteOrder::Rgba).map_err(|e| e.to_string())
            });
            match written {
                Ok(()) => json!({"png": path, "width": width, "height": height, "gpu_crc": format!("{crc:08x}"), "source": source}),
                Err(error) => json!({"error": format!("{}: {error}", path.display()), "source": source}),
            }
        }
        Err(error) => json!({"error": error, "source": source}),
    }
}

fn x11_thread(shared: Arc<Shared>) {
    let set = |state: &'static str, detail: String| {
        let mut status = shared.status.lock().unwrap();
        if status.x11_state != state || status.x11_detail != detail {
            dlog!("x11: {state} {detail}");
        }
        status.x11_state = state;
        status.x11_detail = detail;
    };
    loop {
        let config = {
            let mut desired = shared.desired.lock().unwrap();
            loop {
                if let Some(config) = desired.x11.clone() {
                    break config;
                }
                set("Idle", String::new());
                desired = shared.wake.wait(desired).unwrap();
            }
        };
        let compositor = match X11Compositor::connect(&config) {
            Ok(compositor) => Arc::new(compositor),
            Err(error) => {
                set("Connecting", error);
                let desired = shared.desired.lock().unwrap();
                let _ = shared.wake.wait_timeout(desired, Duration::from_millis(500)).unwrap();
                continue;
            }
        };
        let wanted = shared.desired.lock().unwrap().mode;
        if let Some(mode) = wanted {
            if let Err(error) = compositor.set_mode(mode) {
                dlog!("x11: cannot set {}x{}: {error}", mode.width, mode.height);
            }
        }
        let mode = compositor.mode();
        shared.channel.view.set_desktop_size(mode.width, mode.height);
        if shared.presenting.load(Ordering::SeqCst) {
            if let Err(error) = compositor.set_presenting(true) {
                dlog!("x11: cannot start damage reporting: {error}");
            }
        }
        if let Some(cursor) = compositor.cursor() {
            shared.cursor_changed(cursor);
        }
        *shared.compositor.lock().unwrap() = Some(compositor.clone());
        // Attach may have raced with the line above; setting it twice is harmless.
        if shared.presenting.load(Ordering::SeqCst) {
            let _ = compositor.set_presenting(true);
        }
        shared.status.lock().unwrap().x11_connects += 1;
        shared.send(Msg::Cmd(Command::Windowed(Some((Arc::new(XFrame(compositor.clone())), mode)))));
        set("Running", format!("{}x{} via {} ({} px stride)", mode.width, mode.height, compositor.name(), compositor.fb.layout.stride_pixels()));

        let result = compositor.run(shared.as_ref());
        *shared.compositor.lock().unwrap() = None;
        shared.send(Msg::Cmd(Command::Windowed(None)));
        match result {
            Ok(()) => set("Idle", "reconfiguring".into()),
            Err(error) => {
                set("Connecting", error);
                std::thread::sleep(Duration::from_millis(300));
            }
        }
    }
}

fn input_thread(shared: Arc<Shared>) {
    let channel = shared.channel.view;
    let event = shared.channel.event;
    let mut batch: Vec<InputEvent> = Vec::with_capacity(256);
    loop {
        batch.clear();
        while batch.len() < 256 {
            match channel.pop() {
                Some(event) => batch.push(event),
                None => break,
            }
        }
        if !batch.is_empty() {
            shared.input_events.fetch_add(batch.len() as u64, Ordering::Relaxed);
            // Gamepads go to the pad bridge whatever display server runs.
            if !ext::route_gamepad(&shared, &batch) {
                continue;
            }
            if ext::route_input(&shared, &batch) {
                continue;
            }
            if let Some(compositor) = shared.compositor() {
                if compositor.inject(&batch).is_err() {
                    shared.input_errors.fetch_add(1, Ordering::Relaxed);
                }
            }
            continue;
        }
        if channel.prepare_wait() {
            let mut poll = libc::pollfd { fd: event, events: libc::POLLIN, revents: 0 };
            // SAFETY: one valid pollfd; the eventfd lives as long as the process.
            unsafe { libc::poll(&mut poll, 1, 5_000) };
            let mut counter = 0u64;
            // SAFETY: reading the 8-byte eventfd counter (non-blocking).
            unsafe { libc::read(event, &mut counter as *mut u64 as *mut c_void, 8) };
            channel.finish_wait();
        }
    }
}

// ---- scanout sink --------------------------------------------------------------------------------

/// The engine as a [`ScanoutSink`]: what a whole-screen guest connection drives.
struct Sink<'a> {
    shared: &'a Shared,
    mode: Mode,
}

impl ScanoutSink for Sink<'_> {
    fn edid(&self) -> [u8; crate::edid::EDID_LEN] {
        crate::edid::build(self.mode.tier().unwrap_or_default())
    }

    fn flip(&self, buffer: u32, damage: Rect) {
        self.shared.status.lock().unwrap().scanout_flips += 1;
        self.shared.send(Msg::Cmd(Command::Flip { buffer, damage }));
    }

    fn move_cursor(&self, _x: i32, _y: i32, _visible: bool) {
        // The pointer of a scanout guest is drawn by the UI process from its own input events;
        // the guest-reported position matters only for guests that warp the pointer (Stage 3).
    }

    fn set_cursor(&self, cursor: CursorImage) {
        self.shared.cursor_changed(cursor);
    }

    fn disconnected(&self) {
        self.shared.send(Msg::Cmd(Command::ScanoutGone));
    }
}

fn scanout_thread(shared: Arc<Shared>) {
    let set = |state: &'static str, detail: String| {
        let mut status = shared.status.lock().unwrap();
        if status.scanout_state != state || status.scanout_detail != detail {
            dlog!("scanout: {state} {detail}");
        }
        status.scanout_state = state;
        status.scanout_detail = detail;
    };
    loop {
        let path = {
            let mut desired = shared.desired.lock().unwrap();
            loop {
                if let Some(path) = desired.scanout_socket.clone() {
                    break path;
                }
                set("Off", String::new());
                desired = shared.wake.wait(desired).unwrap();
            }
        };
        let _ = std::fs::remove_file(&path);
        let listener = match UnixListener::bind(&path) {
            Ok(listener) => listener,
            Err(error) => {
                set("Error", format!("bind {}: {error}", path.display()));
                std::thread::sleep(Duration::from_secs(2));
                continue;
            }
        };
        use std::os::unix::fs::PermissionsExt;
        let _ = std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o600));
        set("Listening", path.display().to_string());
        // One guest at a time. Check every few seconds whether the socket is still wanted.
        let _ = listener.set_nonblocking(true);
        loop {
            if shared.desired.lock().unwrap().scanout_socket.as_ref() != Some(&path) {
                break;
            }
            match listener.accept() {
                Ok((stream, _)) => {
                    let _ = stream.set_nonblocking(false);
                    shared.status.lock().unwrap().scanout_clients += 1;
                    set("Connected", String::new());
                    let outcome = serve_scanout(&shared, stream);
                    {
                        let mut status = shared.status.lock().unwrap();
                        status.scanout_buffers = 0;
                        status.scanout_bytes = 0;
                    }
                    set("Listening", outcome.err().unwrap_or_else(|| "last guest disconnected".into()));
                }
                Err(error) if error.kind() == std::io::ErrorKind::WouldBlock => {
                    let mut poll = libc::pollfd { fd: listener.as_raw_fd(), events: libc::POLLIN, revents: 0 };
                    // SAFETY: one valid pollfd.
                    unsafe { libc::poll(&mut poll, 1, 3_000) };
                }
                Err(error) => {
                    set("Error", format!("accept: {error}"));
                    std::thread::sleep(Duration::from_secs(1));
                }
            }
        }
        let _ = std::fs::remove_file(&path);
    }
}

fn serve_scanout(shared: &Arc<Shared>, stream: UnixStream) -> Result<(), String> {
    let socket = stream.as_raw_fd();
    let send = |message: Message, fds: &[RawFd]| scanout::socket::send(socket, &message.encode(), fds).map_err(|e| format!("send: {e}"));
    let (bytes, fds) = scanout::socket::recv(socket).map_err(|e| format!("recv: {e}"))?.ok_or("guest closed before hello")?;
    scanout::socket::close_all(&fds);
    let Message::Hello { version, buffers: wanted, .. } = Message::decode(&bytes)? else { return Err("expected hello".into()) };
    if version != scanout::VERSION {
        send(Message::Refused { code: scanout::REFUSE_VERSION }, &[])?;
        return Err(format!("guest speaks protocol {version}"));
    }
    // The monitor has the mode of the current tier; the guest renders at exactly that size.
    let mode = shared.desired.lock().unwrap().mode.unwrap_or_else(|| Mode::from(tier::Tier::default()));
    let count = tier::scanout_buffers_for_size(mode.width, mode.height, wanted.clamp(1, 3), tier::GPU_SOFT_BUDGET);
    if count == 0 {
        send(Message::Refused { code: scanout::REFUSE_BUDGET }, &[])?;
        return Err("no GPU budget left for scanout buffers".into());
    }
    let buffers = match BufferSet::alloc(mode.width, mode.height, count) {
        Ok(buffers) => Arc::new(buffers),
        Err(error) => {
            send(Message::Refused { code: scanout::REFUSE_ALLOCATION }, &[])?;
            return Err(format!("buffer allocation failed: {error}"));
        }
    };
    {
        let mut status = shared.status.lock().unwrap();
        status.scanout_buffers = buffers.count();
        status.scanout_bytes = buffers.size_bytes() * buffers.count() as u64;
        status.scanout_detail = format!("{} x {}x{} stride {} bytes", buffers.count(), mode.width, mode.height, buffers.stride_bytes());
    }
    let sink = Sink { shared, mode };
    send(
        Message::Config {
            width: mode.width,
            height: mode.height,
            stride_bytes: buffers.stride_bytes(),
            format: scanout::DRM_FORMAT_ABGR8888,
            modifier: scanout::DRM_FORMAT_MOD_LINEAR,
            buffers: buffers.count(),
            size_bytes: buffers.size_bytes() as u32,
            refresh_hz: crate::edid::REFRESH_HZ,
        },
        &buffers.fds(),
    )?;
    send(Message::Edid, &[])?;
    {
        use std::io::Write;
        (&stream).write_all(&sink.edid()).map_err(|e| format!("send EDID: {e}"))?;
    }
    shared.send(Msg::Cmd(Command::ScanoutBuffers(buffers.clone(), mode)));

    let result = (|| -> Result<(), String> {
        loop {
            let Some((bytes, fds)) = scanout::socket::recv(socket).map_err(|e| format!("recv: {e}"))? else { return Ok(()) };
            let message = Message::decode(&bytes);
            match message {
                Ok(Message::Flip { buffer, frame, damage, flags, guest_crc }) => {
                    // The guest's rendering must be complete before the buffer is sampled.
                    if let Some(fence) = fds.first() {
                        if flags & scanout::FLIP_HAS_FENCE != 0 {
                            shared.status.lock().unwrap().scanout_fences += 1;
                            let _ = scanout::socket::wait_fence(*fence, 2_000);
                        }
                    }
                    scanout::socket::close_all(&fds);
                    if buffer >= buffers.count() {
                        return Err(format!("flip of unknown buffer {buffer}"));
                    }
                    let start = Instant::now();
                    sink.flip(buffer, damage);
                    let mut done_flags = scanout::DONE_PRESENTED;
                    let (mut cpu_crc, mut gpu_crc) = (0, 0);
                    if flags & scanout::FLIP_VERIFY != 0 {
                        cpu_crc = buffers.cpu_crc(buffer)?;
                        let (tx, rx) = mpsc::sync_channel(1);
                        shared.send(Msg::VerifyBuffer(buffer, tx));
                        let gpu = rx.recv_timeout(Duration::from_secs(5)).ok().flatten();
                        gpu_crc = gpu.unwrap_or(0);
                        let check = PixelCheck::evaluate(frame, guest_crc, cpu_crc, gpu);
                        {
                            let mut status = shared.status.lock().unwrap();
                            if check.passed() {
                                status.scanout_verified += 1;
                            } else {
                                status.scanout_failed += 1;
                            }
                        }
                        dlog!(
                            "scanout: pixel check frame {frame}: guest {guest_crc:08x} host-cpu {cpu_crc:08x} host-gpu {} -> {}",
                            gpu.map(|crc| format!("{crc:08x}")).unwrap_or_else(|| "n/a (detached)".into()),
                            if check.passed() { "MATCH" } else { "MISMATCH" }
                        );
                        done_flags |= check.done_flags();
                        shared.send(Msg::PixelCheck(check));
                    }
                    send(
                        Message::FlipDone { buffer, frame, flags: done_flags, host_cpu_crc: cpu_crc, host_gpu_crc: gpu_crc, present_us: start.elapsed().as_micros() as u32 },
                        &[],
                    )?;
                }
                Ok(Message::Cursor { x, y, visible }) => {
                    scanout::socket::close_all(&fds);
                    sink.move_cursor(x, y, visible);
                }
                Ok(Message::Bye) => {
                    scanout::socket::close_all(&fds);
                    return Ok(());
                }
                Ok(other) => {
                    scanout::socket::close_all(&fds);
                    return Err(format!("unexpected message {other:?}"));
                }
                Err(error) => {
                    scanout::socket::close_all(&fds);
                    return Err(error);
                }
            }
        }
    })();
    sink.disconnected();
    // The render thread drops its textures before this thread frees the buffers.
    let (tx, rx) = mpsc::sync_channel(1);
    shared.send(Msg::Sync(tx));
    let _ = rx.recv_timeout(Duration::from_secs(5));
    result
}

// ---- UI-process side of the channel --------------------------------------------------------------

/// The UI process's mapping of the shared channel.
pub struct UiChannel {
    view: Channel,
    base: *mut c_void,
    event: RawFd,
    /// Gamepad state of the UI process: what was last sent for each controller.
    pads: Mutex<crate::gamepad::Tracker>,
}

// SAFETY: see `Channel`; the eventfd is only written.
unsafe impl Send for UiChannel {}
unsafe impl Sync for UiChannel {}

impl UiChannel {
    /// Maps the channel from descriptors received over Binder. The descriptors are duplicated;
    /// the caller keeps ownership of the originals.
    pub fn open(memory: RawFd, event: RawFd) -> Result<UiChannel, String> {
        // SAFETY: mapping a descriptor of at least CHANNEL_BYTES (validated right after).
        unsafe {
            let base = libc::mmap(std::ptr::null_mut(), CHANNEL_BYTES, libc::PROT_READ | libc::PROT_WRITE, libc::MAP_SHARED, memory, 0);
            if base == libc::MAP_FAILED {
                return Err(format!("mmap: {}", std::io::Error::last_os_error()));
            }
            let view = Channel::from_raw(base as *mut u8);
            if !view.is_valid() {
                libc::munmap(base, CHANNEL_BYTES);
                return Err("channel was created by an incompatible build".into());
            }
            let event = libc::fcntl(event, libc::F_DUPFD_CLOEXEC, 3);
            if event < 0 {
                libc::munmap(base, CHANNEL_BYTES);
                return Err(format!("dup: {}", std::io::Error::last_os_error()));
            }
            Ok(UiChannel { view, base, event, pads: Mutex::new(crate::gamepad::Tracker::new()) })
        }
    }

    /// Queues one input event. Lock-free; the only syscall is the wake-up of a sleeping consumer.
    pub fn push(&self, event: InputEvent) {
        if self.view.push(event) == crate::channel::PushResult::Wake {
            let one = 1u64;
            // SAFETY: writing the 8-byte increment to an eventfd.
            unsafe { libc::write(self.event, &one as *const u64 as *const c_void, 8) };
        }
    }

    pub fn view(&self) -> Channel {
        self.view
    }

    /// A key event of a game controller. Returns false when the key is not a gamepad control.
    pub fn gamepad_key(&self, device: i32, vendor_product: u32, key_code: u32, down: bool) -> bool {
        let mut events = Vec::new();
        let consumed = self.pads.lock().unwrap().key(device, vendor_product, key_code, down, &mut events);
        events.into_iter().for_each(|event| self.push(event));
        consumed
    }

    /// The axes of one joystick `MotionEvent`, in the order of `gamepad::ANDROID_AXES`.
    pub fn gamepad_axes(&self, device: i32, vendor_product: u32, values: &[f32; 8]) {
        let mut events = Vec::new();
        self.pads.lock().unwrap().axes(device, vendor_product, values, &mut events);
        events.into_iter().for_each(|event| self.push(event));
    }

    pub fn gamepad_removed(&self, device: i32) {
        let mut events = Vec::new();
        self.pads.lock().unwrap().removed(device, &mut events);
        events.into_iter().for_each(|event| self.push(event));
    }
}

impl Drop for UiChannel {
    fn drop(&mut self) {
        // SAFETY: releasing the mapping and descriptor owned by this value.
        unsafe {
            libc::munmap(self.base, CHANNEL_BYTES);
            libc::close(self.event);
        }
    }
}
