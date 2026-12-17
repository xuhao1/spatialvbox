//! Client pixels: mappings of client buffers and the copies that build a window's image.
//!
//! A Wayland client owns its buffers; the compositor reads them. Two kinds arrive:
//!
//! * `wl_shm`: a pool file descriptor the client created, mapped here read-only.
//! * `zwp_linux_dmabuf_v1`: a dma-buf. One allocated by this process (a linear
//!   `AHardwareBuffer` handed out through `svbox_allocator_v1`) is recognised by its inode and is
//!   presented by the GPU without any copy. A foreign one cannot be sampled by the vendor EGL
//!   (it has no `EGL_EXT_image_dma_buf_import`), so it is mapped and read like shared memory.
//!
//! Every top-level window is composed into one [`FrameBuf`]: its own buffer, its subsurfaces and
//! its popups. That image is what the output presents, so one PICO window shows one Linux
//! window with its menus.

use crate::damage::Rect;
use std::os::unix::io::{AsRawFd, OwnedFd};
use std::sync::Arc;

/// `wl_shm` / DRM fourcc codes this compositor accepts. All are 32 bits per pixel.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PixelFormat {
    /// Bytes in memory: B, G, R, A (premultiplied).
    Argb8888,
    /// Bytes in memory: B, G, R, unused.
    Xrgb8888,
    /// Bytes in memory: R, G, B, A (premultiplied).
    Abgr8888,
    /// Bytes in memory: R, G, B, unused.
    Xbgr8888,
}

pub const DRM_FORMAT_ARGB8888: u32 = 0x3432_5241;
pub const DRM_FORMAT_XRGB8888: u32 = 0x3432_5258;
pub const DRM_FORMAT_ABGR8888: u32 = 0x3432_4241;
pub const DRM_FORMAT_XBGR8888: u32 = 0x3432_4258;
pub const DRM_FORMAT_MOD_LINEAR: u64 = 0;
pub const DRM_FORMAT_MOD_INVALID: u64 = 0x00ff_ffff_ffff_ffff;

impl PixelFormat {
    pub const ALL: [PixelFormat; 4] = [PixelFormat::Argb8888, PixelFormat::Xrgb8888, PixelFormat::Abgr8888, PixelFormat::Xbgr8888];

    pub fn from_fourcc(code: u32) -> Option<PixelFormat> {
        match code {
            DRM_FORMAT_ARGB8888 => Some(PixelFormat::Argb8888),
            DRM_FORMAT_XRGB8888 => Some(PixelFormat::Xrgb8888),
            DRM_FORMAT_ABGR8888 => Some(PixelFormat::Abgr8888),
            DRM_FORMAT_XBGR8888 => Some(PixelFormat::Xbgr8888),
            _ => None,
        }
    }

    /// `wl_shm.format` uses 0 and 1 for the two formats every compositor must support and the
    /// DRM fourcc for the others.
    pub fn from_shm(code: u32) -> Option<PixelFormat> {
        match code {
            0 => Some(PixelFormat::Argb8888),
            1 => Some(PixelFormat::Xrgb8888),
            other => PixelFormat::from_fourcc(other),
        }
    }

    pub fn fourcc(self) -> u32 {
        match self {
            PixelFormat::Argb8888 => DRM_FORMAT_ARGB8888,
            PixelFormat::Xrgb8888 => DRM_FORMAT_XRGB8888,
            PixelFormat::Abgr8888 => DRM_FORMAT_ABGR8888,
            PixelFormat::Xbgr8888 => DRM_FORMAT_XBGR8888,
        }
    }

    pub fn has_alpha(self) -> bool {
        matches!(self, PixelFormat::Argb8888 | PixelFormat::Abgr8888)
    }

    /// Red is the first byte in memory (the frame buffer keeps blue first).
    pub fn red_first(self) -> bool {
        matches!(self, PixelFormat::Abgr8888 | PixelFormat::Xbgr8888)
    }
}

/// A read-only mapping of a client file descriptor (a `wl_shm` pool or a dma-buf).
pub struct Mapping {
    base: *mut u8,
    len: usize,
}

// SAFETY: the mapping is only read, and unmapped once in Drop.
unsafe impl Send for Mapping {}
unsafe impl Sync for Mapping {}

impl Mapping {
    pub fn new(fd: &OwnedFd, len: usize) -> Result<Mapping, String> {
        if len == 0 {
            return Err("empty mapping".into());
        }
        // SAFETY: mapping a descriptor the client passed, read-only and shared; result checked.
        let base = unsafe { libc::mmap(std::ptr::null_mut(), len, libc::PROT_READ, libc::MAP_SHARED, fd.as_raw_fd(), 0) };
        if base == libc::MAP_FAILED {
            return Err(format!("mmap of {len} bytes failed: {}", std::io::Error::last_os_error()));
        }
        Ok(Mapping { base: base as *mut u8, len })
    }

    pub fn len(&self) -> usize {
        self.len
    }

    pub fn is_empty(&self) -> bool {
        self.len == 0
    }

    /// The mapped bytes. The client may write them at any time; a torn read shows as a partly
    /// updated image that its next commit repairs. A client that shrinks the file behind a
    /// mapping would fault the reader, so `wl_shm` pools may only grow (the protocol's rule) and
    /// the size is checked against the file before mapping.
    pub fn bytes(&self) -> &[u8] {
        // SAFETY: valid for `len` bytes for the life of `self`.
        unsafe { std::slice::from_raw_parts(self.base, self.len) }
    }
}

impl Drop for Mapping {
    fn drop(&mut self) {
        // SAFETY: unmapping the mapping created in `new`.
        unsafe { libc::munmap(self.base as *mut libc::c_void, self.len) };
    }
}

/// Size of the file behind a descriptor, so a mapping never extends past it.
pub fn fd_size(fd: &OwnedFd) -> Option<u64> {
    // SAFETY: fstat on a valid descriptor writes a plain-old-data struct.
    unsafe {
        let mut stat: libc::stat = std::mem::zeroed();
        (libc::fstat(fd.as_raw_fd(), &mut stat) == 0).then_some(stat.st_size as u64)
    }
}

/// Inode of a descriptor. Every dma-buf has its own, which identifies host-allocated buffers
/// that come back from a client.
pub fn fd_inode(fd: &OwnedFd) -> Option<u64> {
    // SAFETY: as in `fd_size`.
    unsafe {
        let mut stat: libc::stat = std::mem::zeroed();
        (libc::fstat(fd.as_raw_fd(), &mut stat) == 0).then_some(stat.st_ino as u64)
    }
}

impl std::fmt::Debug for Mapping {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "Mapping({} bytes)", self.len)
    }
}

/// Where a buffer's pixels are: a mapping plus the layout inside it.
#[derive(Clone, Debug)]
pub struct Pixels {
    pub mapping: Arc<Mapping>,
    pub offset: usize,
    pub width: u32,
    pub height: u32,
    pub stride: usize,
    pub format: PixelFormat,
}

impl Pixels {
    /// Checks that `height` rows of `stride` bytes starting at `offset` lie inside the mapping.
    pub fn new(mapping: Arc<Mapping>, offset: usize, width: u32, height: u32, stride: usize, format: PixelFormat) -> Result<Pixels, String> {
        if width == 0 || height == 0 || width > 16_384 || height > 16_384 {
            return Err(format!("unusable buffer size {width}x{height}"));
        }
        if stride < width as usize * 4 {
            return Err(format!("stride {stride} is too small for {width} pixels"));
        }
        let end = offset.checked_add(stride.checked_mul(height as usize - 1).ok_or("buffer too large")?).and_then(|n| n.checked_add(width as usize * 4)).ok_or("buffer too large")?;
        if end > mapping.len() {
            return Err(format!("buffer ends at byte {end} but the pool has {}", mapping.len()));
        }
        Ok(Pixels { mapping, offset, width, height, stride, format })
    }

    fn row(&self, y: u32) -> &[u8] {
        let start = self.offset + y as usize * self.stride;
        &self.mapping.bytes()[start..start + self.width as usize * 4]
    }
}

/// The composed image of one top-level window: B, G, R, X bytes, tightly packed rows.
///
/// Written by the compositor thread, read by the render thread while it uploads. The memory is
/// a fixed allocation for the life of the value (a resize makes a new `FrameBuf`), so a reader
/// can never see freed memory; it can see a frame that is being updated, which the damage that
/// follows repairs. This is the same contract as the X server's shared framebuffer.
pub struct FrameBuf {
    base: *mut u8,
    pub width: u32,
    pub height: u32,
}

// SAFETY: see the type's documentation; the allocation is never moved or resized.
unsafe impl Send for FrameBuf {}
unsafe impl Sync for FrameBuf {}

impl FrameBuf {
    pub fn new(width: u32, height: u32) -> FrameBuf {
        let len = width as usize * height as usize * 4;
        let block = vec![0u8; len.max(4)].into_boxed_slice();
        FrameBuf { base: Box::into_raw(block) as *mut u8, width, height }
    }

    pub fn stride(&self) -> usize {
        self.width as usize * 4
    }

    pub fn len(&self) -> usize {
        self.width as usize * self.height as usize * 4
    }

    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    pub fn bytes(&self) -> &[u8] {
        // SAFETY: valid for `len` bytes for the life of `self`.
        unsafe { std::slice::from_raw_parts(self.base, self.len()) }
    }

    /// Mutable view for the compositor thread, the only writer.
    #[allow(clippy::mut_from_ref)]
    fn bytes_mut(&self) -> &mut [u8] {
        // SAFETY: valid for `len` bytes; only the compositor thread writes (see type docs).
        unsafe { std::slice::from_raw_parts_mut(self.base, self.len()) }
    }

    pub fn bounds(&self) -> Rect {
        Rect::new(0, 0, self.width, self.height)
    }

    /// Fills `rect` with opaque black.
    pub fn clear(&self, rect: Rect) {
        let Some(rect) = Rect::clipped(rect.x as i64, rect.y as i64, rect.w as i64, rect.h as i64, self.width, self.height) else { return };
        let stride = self.stride();
        let bytes = self.bytes_mut();
        for y in rect.y..rect.bottom() {
            let start = y as usize * stride + rect.x as usize * 4;
            for pixel in bytes[start..start + rect.w as usize * 4].chunks_exact_mut(4) {
                pixel.copy_from_slice(&[0, 0, 0, 255]);
            }
        }
    }

    /// Draws the part of `source` that falls inside `clip` (frame-buffer coordinates). The
    /// source's top-left pixel `(src_x, src_y)` lands at `(dst_x, dst_y)`.
    ///
    /// `blend` composes premultiplied alpha over what is already there (popups and subsurfaces
    /// with rounded corners or shadows); without it the pixels are copied.
    pub fn draw(&self, source: &Pixels, src_x: i64, src_y: i64, dst_x: i64, dst_y: i64, clip: Rect, blend: bool) {
        // The source rectangle in frame-buffer coordinates, clipped to the frame and to `clip`.
        let left = dst_x.max(clip.x as i64).max(0);
        let top = dst_y.max(clip.y as i64).max(0);
        let right = (dst_x + source.width as i64 - src_x).min(clip.right() as i64).min(self.width as i64);
        let bottom = (dst_y + source.height as i64 - src_y).min(clip.bottom() as i64).min(self.height as i64);
        // Also never read left of / above the source.
        let left = left.max(dst_x - src_x);
        let top = top.max(dst_y - src_y);
        if right <= left || bottom <= top {
            return;
        }
        let stride = self.stride();
        let bytes = self.bytes_mut();
        let blend = blend && source.format.has_alpha();
        let swap = source.format.red_first();
        let columns = (right - left) as usize;
        for y in top..bottom {
            let source_row = source.row((y - dst_y + src_y) as u32);
            let from = (left - dst_x + src_x) as usize * 4;
            let source_pixels = &source_row[from..from + columns * 4];
            let to = y as usize * stride + left as usize * 4;
            let target = &mut bytes[to..to + columns * 4];
            if !blend && !swap {
                target.copy_from_slice(source_pixels);
                continue;
            }
            for (out, pixel) in target.chunks_exact_mut(4).zip(source_pixels.chunks_exact(4)) {
                let (b, g, r, a) = if swap { (pixel[2], pixel[1], pixel[0], pixel[3]) } else { (pixel[0], pixel[1], pixel[2], pixel[3]) };
                if !blend || a == 255 {
                    out.copy_from_slice(&[b, g, r, 255]);
                } else if a != 0 {
                    // Premultiplied "over": out = src + dst * (1 - alpha).
                    let keep = 255 - a as u32;
                    let mix = |src: u8, dst: u8| (src as u32 + (dst as u32 * keep + 127) / 255).min(255) as u8;
                    out[0] = mix(b, out[0]);
                    out[1] = mix(g, out[1]);
                    out[2] = mix(r, out[2]);
                    out[3] = 255;
                }
            }
        }
    }
}

impl FrameBuf {
    /// Draws the whole of `source` stretched to `width` x `height` at `(dst_x, dst_y)`, inside
    /// `clip`: nearest neighbour, opaque. For a surface whose `wp_viewport` destination is not
    /// its buffer size (a game rendering below the window's size, Wine's 1x1 placeholder).
    pub fn draw_scaled(&self, source: &Pixels, dst_x: i64, dst_y: i64, width: u32, height: u32, clip: Rect) {
        let left = dst_x.max(clip.x as i64).max(0);
        let top = dst_y.max(clip.y as i64).max(0);
        let right = (dst_x + width as i64).min(clip.right() as i64).min(self.width as i64);
        let bottom = (dst_y + height as i64).min(clip.bottom() as i64).min(self.height as i64);
        if right <= left || bottom <= top || width == 0 || height == 0 || source.width == 0 || source.height == 0 {
            return;
        }
        let stride = self.stride();
        let bytes = self.bytes_mut();
        let swap = source.format.red_first();
        for y in top..bottom {
            let source_y = ((y - dst_y) as u64 * source.height as u64 / height as u64).min(source.height as u64 - 1) as u32;
            let source_row = source.row(source_y);
            let to = y as usize * stride + left as usize * 4;
            let target = &mut bytes[to..to + (right - left) as usize * 4];
            for (column, out) in target.chunks_exact_mut(4).enumerate() {
                let source_x = ((left - dst_x) as u64 + column as u64) * source.width as u64 / width as u64;
                let at = (source_x.min(source.width as u64 - 1) as usize) * 4;
                let pixel = &source_row[at..at + 4];
                let (b, g, r) = if swap { (pixel[2], pixel[1], pixel[0]) } else { (pixel[0], pixel[1], pixel[2]) };
                out.copy_from_slice(&[b, g, r, 255]);
            }
        }
    }
}

impl Drop for FrameBuf {
    fn drop(&mut self) {
        // SAFETY: rebuilding the box leaked in `new`.
        unsafe { drop(Box::from_raw(std::ptr::slice_from_raw_parts_mut(self.base, self.len().max(4)))) };
    }
}

/// Anonymous shared memory of `len` bytes holding `content` (the keymap, test pools).
pub fn shared_memory(name: &str, content: &[u8]) -> Result<OwnedFd, String> {
    use std::os::unix::io::FromRawFd;
    let fd = create_shared(name).ok_or_else(|| format!("cannot create shared memory: {}", std::io::Error::last_os_error()))?;
    // SAFETY: the descriptor was just created and is owned here.
    let fd = unsafe { OwnedFd::from_raw_fd(fd) };
    // SAFETY: plain syscalls on an owned descriptor; results are checked.
    unsafe {
        if libc::ftruncate(fd.as_raw_fd(), content.len().max(1) as libc::off_t) != 0 {
            return Err(format!("ftruncate: {}", std::io::Error::last_os_error()));
        }
        let mut written = 0usize;
        while written < content.len() {
            let n = libc::pwrite(fd.as_raw_fd(), content[written..].as_ptr() as *const libc::c_void, content.len() - written, written as libc::off_t);
            if n <= 0 {
                return Err(format!("write: {}", std::io::Error::last_os_error()));
            }
            written += n as usize;
        }
    }
    Ok(fd)
}

#[cfg(any(target_os = "linux", target_os = "android"))]
fn create_shared(name: &str) -> Option<i32> {
    let name = std::ffi::CString::new(name).ok()?;
    // SAFETY: plain syscall with a NUL-terminated name.
    let fd = unsafe { libc::memfd_create(name.as_ptr(), libc::MFD_CLOEXEC) };
    (fd >= 0).then_some(fd)
}

/// Hosts without memfd (the macOS development machine, for unit tests): an unlinked temp file.
#[cfg(not(any(target_os = "linux", target_os = "android")))]
fn create_shared(name: &str) -> Option<i32> {
    use std::os::unix::io::IntoRawFd;
    static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    let path = std::env::temp_dir().join(format!("{name}-{}-{}", std::process::id(), NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed)));
    let file = std::fs::OpenOptions::new().read(true).write(true).create_new(true).open(&path).ok()?;
    let _ = std::fs::remove_file(&path);
    Some(file.into_raw_fd())
}

#[cfg(test)]
pub mod tests {
    use super::*;

    /// A client buffer holding `pixels` (4 bytes each, in the format's memory order).
    pub fn buffer(width: u32, height: u32, format: PixelFormat, pixels: &[[u8; 4]]) -> Pixels {
        assert_eq!(pixels.len(), (width * height) as usize);
        let bytes: Vec<u8> = pixels.iter().flatten().copied().collect();
        let fd = shared_memory("svbox-test-pool", &bytes).unwrap();
        let mapping = Arc::new(Mapping::new(&fd, bytes.len()).unwrap());
        Pixels::new(mapping, 0, width, height, width as usize * 4, format).unwrap()
    }

    fn pixel(frame: &FrameBuf, x: u32, y: u32) -> [u8; 4] {
        let at = (y * frame.width + x) as usize * 4;
        frame.bytes()[at..at + 4].try_into().unwrap()
    }

    #[test]
    fn formats_map_between_shm_and_fourcc_codes() {
        assert_eq!(PixelFormat::from_shm(0), Some(PixelFormat::Argb8888));
        assert_eq!(PixelFormat::from_shm(1), Some(PixelFormat::Xrgb8888));
        assert_eq!(PixelFormat::from_shm(DRM_FORMAT_ABGR8888), Some(PixelFormat::Abgr8888));
        assert_eq!(PixelFormat::from_fourcc(0x3231_564E), None); // NV12
        for format in PixelFormat::ALL {
            assert_eq!(PixelFormat::from_fourcc(format.fourcc()), Some(format));
        }
        // The fourcc codes spell their names: 'A','B','2','4' for ABGR8888.
        assert_eq!(&DRM_FORMAT_ABGR8888.to_le_bytes(), b"AB24");
        assert_eq!(&DRM_FORMAT_XRGB8888.to_le_bytes(), b"XR24");
    }

    #[test]
    fn buffers_must_lie_inside_their_pool() {
        let fd = shared_memory("svbox-test-pool", &[0u8; 64]).unwrap();
        assert_eq!(fd_size(&fd), Some(64));
        let mapping = Arc::new(Mapping::new(&fd, 64).unwrap());
        assert!(Pixels::new(mapping.clone(), 0, 4, 4, 16, PixelFormat::Xrgb8888).is_ok());
        assert!(Pixels::new(mapping.clone(), 0, 4, 5, 16, PixelFormat::Xrgb8888).unwrap_err().contains("pool has 64"));
        assert!(Pixels::new(mapping.clone(), 16, 4, 4, 16, PixelFormat::Xrgb8888).is_err());
        assert!(Pixels::new(mapping.clone(), 0, 4, 4, 12, PixelFormat::Xrgb8888).unwrap_err().contains("stride"));
        assert!(Pixels::new(mapping.clone(), 0, 0, 4, 16, PixelFormat::Xrgb8888).is_err());
        // A stride larger than the width is fine as long as the last row's pixels fit.
        assert!(Pixels::new(mapping.clone(), 0, 3, 4, 16, PixelFormat::Xrgb8888).is_ok());
        assert!(Pixels::new(mapping, usize::MAX - 8, 4, 4, 16, PixelFormat::Xrgb8888).is_err());
        // Two descriptors of different files have different inodes.
        let other = shared_memory("svbox-test-pool", &[0u8; 8]).unwrap();
        assert_ne!(fd_inode(&fd), fd_inode(&other));
    }

    #[test]
    fn a_stretched_source_fills_its_destination_by_nearest_pixel() {
        // 2x1 stretched to 4x2 at (1, 0) of a 6x3 frame: each source pixel becomes a 2x2 block.
        let frame = FrameBuf::new(6, 3);
        let (left, right) = ([10, 20, 30, 0], [40, 50, 60, 0]);
        let source = buffer(2, 1, PixelFormat::Xrgb8888, &[left, right]);
        frame.draw_scaled(&source, 1, 0, 4, 2, frame.bounds());
        for (x, y, want) in [(1, 0, left), (2, 1, left), (3, 0, right), (4, 1, right)] {
            assert_eq!(pixel(&frame, x, y), [want[0], want[1], want[2], 255], "({x}, {y})");
        }
        // Outside the destination and outside the clip nothing is written.
        assert_eq!(pixel(&frame, 0, 0), [0, 0, 0, 0]);
        assert_eq!(pixel(&frame, 5, 0), [0, 0, 0, 0]);
        assert_eq!(pixel(&frame, 1, 2), [0, 0, 0, 0]);
        let frame = FrameBuf::new(6, 3);
        frame.draw_scaled(&source, 1, 0, 4, 2, Rect::new(3, 1, 1, 1));
        assert_eq!(pixel(&frame, 3, 1), [40, 50, 60, 255]);
        assert_eq!(pixel(&frame, 2, 1), [0, 0, 0, 0]);
        // A 1x1 placeholder over a whole window (Wine), partly off-frame, with red-first bytes.
        let frame = FrameBuf::new(4, 3);
        let dot = buffer(1, 1, PixelFormat::Xbgr8888, &[[7, 8, 9, 0]]);
        frame.draw_scaled(&dot, -2, -1, 8, 6, frame.bounds());
        assert_eq!(pixel(&frame, 0, 0), [9, 8, 7, 255]);
        assert_eq!(pixel(&frame, 3, 2), [9, 8, 7, 255]);
    }

    #[test]
    fn copy_respects_clip_offsets_and_frame_edges() {
        let frame = FrameBuf::new(4, 3);
        frame.clear(frame.bounds());
        assert_eq!(pixel(&frame, 0, 0), [0, 0, 0, 255]);
        let red = [0, 0, 200, 255];
        let source = buffer(2, 2, PixelFormat::Xrgb8888, &[red, [1, 1, 1, 0], [2, 2, 2, 0], [3, 3, 3, 0]]);
        // Whole source at (1, 1).
        frame.draw(&source, 0, 0, 1, 1, frame.bounds(), false);
        assert_eq!(pixel(&frame, 1, 1), red);
        assert_eq!(pixel(&frame, 2, 2), [3, 3, 3, 0]);
        assert_eq!(pixel(&frame, 0, 0), [0, 0, 0, 255]);
        // Only the clip rectangle is touched.
        let frame = FrameBuf::new(4, 3);
        frame.draw(&source, 0, 0, 1, 1, Rect::new(2, 1, 1, 1), false);
        assert_eq!(pixel(&frame, 2, 1), [1, 1, 1, 0]);
        assert_eq!(pixel(&frame, 1, 1), [0, 0, 0, 0]);
        // A source that hangs over the right / bottom edge and starts off-frame is clipped.
        let frame = FrameBuf::new(4, 3);
        frame.draw(&source, 0, 0, 3, 2, frame.bounds(), false);
        assert_eq!(pixel(&frame, 3, 2), red);
        frame.draw(&source, 0, 0, -1, -1, frame.bounds(), false);
        assert_eq!(pixel(&frame, 0, 0), [3, 3, 3, 0]);
        // A source offset (window geometry cropping a shadow) skips the leading pixels.
        let frame = FrameBuf::new(4, 3);
        frame.draw(&source, 1, 1, 0, 0, frame.bounds(), false);
        assert_eq!(pixel(&frame, 0, 0), [3, 3, 3, 0]);
        assert_eq!(pixel(&frame, 1, 0), [0, 0, 0, 0]);
    }

    #[test]
    fn red_first_formats_are_swapped_into_the_frame_order() {
        let frame = FrameBuf::new(1, 1);
        // R=10, G=20, B=30 in memory for ABGR8888.
        frame.draw(&buffer(1, 1, PixelFormat::Xbgr8888, &[[10, 20, 30, 0]]), 0, 0, 0, 0, frame.bounds(), false);
        assert_eq!(pixel(&frame, 0, 0), [30, 20, 10, 255]);
    }

    #[test]
    fn premultiplied_alpha_is_composed_over_the_window() {
        let frame = FrameBuf::new(3, 1);
        let base = buffer(3, 1, PixelFormat::Xrgb8888, &[[100, 100, 100, 0]; 3]);
        frame.draw(&base, 0, 0, 0, 0, frame.bounds(), false);
        // Opaque, half transparent (premultiplied 50% white), fully transparent.
        let popup = buffer(3, 1, PixelFormat::Argb8888, &[[10, 20, 30, 255], [128, 128, 128, 128], [0, 0, 0, 0]]);
        frame.draw(&popup, 0, 0, 0, 0, frame.bounds(), true);
        assert_eq!(pixel(&frame, 0, 0), [10, 20, 30, 255]);
        let mixed = pixel(&frame, 1, 0);
        assert!((177..=179).contains(&mixed[0]), "{mixed:?}"); // 128 + 100 * 127/255
        assert_eq!(pixel(&frame, 2, 0), [100, 100, 100, 0]);
        // Without blending (the window's own buffer) alpha is ignored.
        frame.draw(&popup, 0, 0, 0, 0, frame.bounds(), false);
        assert_eq!(pixel(&frame, 2, 0), [0, 0, 0, 0]);
    }
}
