//! Client-allocated dma-bufs: the buffers of a stock Mesa (Turnip) swapchain.
//!
//! Stage 3 could present a dma-buf without a copy only when the HOST had allocated it, because
//! the vendor EGL imports nothing else. The vendor Vulkan driver imports any dma-buf, so the
//! Vulkan presenter ([`crate::render::Presenter::present_dmabuf`]) samples a buffer the client
//! allocated itself. This module holds what does not depend on a GPU and is tested on the host:
//!
//! * [`DmabufBuffer`]: one client buffer with its explicit linear layout, validated once;
//! * [`export_sync_file`]: the client's rendering as a `sync_file`. A stock Mesa client has no
//!   explicit-sync protocol towards us; Mesa attaches its rendering fence to the dma-buf itself
//!   (`DMA_BUF_IOCTL_IMPORT_SYNC_FILE`), and this takes it back out so the GPU can wait for it;
//! * [`feedback_table`]: the format table of `zwp_linux_dmabuf_feedback_v1`.

use std::os::unix::io::{AsRawFd, BorrowedFd, OwnedFd};
use std::sync::atomic::{AtomicU64, Ordering};

pub const DRM_FORMAT_ARGB8888: u32 = 0x3432_5241;
pub const DRM_FORMAT_XRGB8888: u32 = 0x3432_5258;
pub const DRM_FORMAT_ABGR8888: u32 = 0x3432_4241;
pub const DRM_FORMAT_XBGR8888: u32 = 0x3432_4258;
pub const DRM_FORMAT_MOD_LINEAR: u64 = 0;

/// Formats a client swapchain may use: what both the vendor driver can sample and the CPU
/// fallback can read. Mesa prefers the first one it supports.
pub const FORMATS: [u32; 4] = [DRM_FORMAT_ARGB8888, DRM_FORMAT_XRGB8888, DRM_FORMAT_ABGR8888, DRM_FORMAT_XBGR8888];

static NEXT_KEY: AtomicU64 = AtomicU64::new(1);

/// A dma-buf a client allocated, with the layout the client declared for it.
#[derive(Debug)]
pub struct DmabufBuffer {
    /// Never reused: the presenter caches its import of the buffer under this key.
    pub key: u64,
    pub fd: OwnedFd,
    pub width: u32,
    pub height: u32,
    pub stride_bytes: u32,
    pub offset_bytes: u32,
    pub fourcc: u32,
}

impl DmabufBuffer {
    /// Checks the declared layout against the size of the dma-buf (`size_bytes`), so nothing
    /// downstream can be made to read past its end.
    pub fn new(fd: OwnedFd, width: u32, height: u32, stride_bytes: u32, offset_bytes: u32, fourcc: u32, size_bytes: u64) -> Result<DmabufBuffer, String> {
        check_layout(width, height, stride_bytes, offset_bytes, fourcc, size_bytes)?;
        Ok(DmabufBuffer { key: NEXT_KEY.fetch_add(1, Ordering::Relaxed), fd, width, height, stride_bytes, offset_bytes, fourcc })
    }

    /// Whether the fourth byte of a pixel is alpha (the presenter ignores it either way: the
    /// output is opaque).
    pub fn has_alpha(&self) -> bool {
        matches!(self.fourcc, DRM_FORMAT_ARGB8888 | DRM_FORMAT_ABGR8888)
    }
}

/// The rules a linear single-plane 32-bit buffer must satisfy.
pub fn check_layout(width: u32, height: u32, stride_bytes: u32, offset_bytes: u32, fourcc: u32, size_bytes: u64) -> Result<(), String> {
    if !FORMATS.contains(&fourcc) {
        return Err(format!("format {fourcc:#010x} is not a 32-bit RGB format this output presents"));
    }
    if width == 0 || height == 0 || width > 8192 || height > 8192 {
        return Err(format!("size {width}x{height} is out of range"));
    }
    if stride_bytes % 4 != 0 || offset_bytes % 4 != 0 {
        return Err(format!("stride {stride_bytes} and offset {offset_bytes} must be multiples of a pixel"));
    }
    if (stride_bytes as u64) < width as u64 * 4 {
        return Err(format!("stride {stride_bytes} is smaller than a row of {width} pixels"));
    }
    // The last row needs only `width` pixels, not a whole stride.
    let needed = offset_bytes as u64 + stride_bytes as u64 * (height as u64 - 1) + width as u64 * 4;
    if needed > size_bytes {
        return Err(format!("layout needs {needed} bytes, the dma-buf has {size_bytes}"));
    }
    Ok(())
}

/// `DMA_BUF_IOCTL_EXPORT_SYNC_FILE` (`_IOWR('b', 2, struct dma_buf_export_sync_file)`).
const DMA_BUF_IOCTL_EXPORT_SYNC_FILE: libc::c_ulong = 0xC008_6202;
/// The caller wants to read: the fence covers everyone writing to the buffer.
const DMA_BUF_SYNC_READ: u32 = 1;

#[repr(C)]
struct ExportSyncFile {
    flags: u32,
    fd: i32,
}

/// The rendering still in flight on a dma-buf, as a `sync_file` that signals when the buffer
/// may be read. `None` when the kernel has no such ioctl (before Linux 6.0) or the descriptor is
/// not a dma-buf; the caller then falls back to `poll()` on the buffer.
pub fn export_sync_file(fd: BorrowedFd<'_>) -> Option<OwnedFd> {
    use std::os::unix::io::FromRawFd;
    let mut request = ExportSyncFile { flags: DMA_BUF_SYNC_READ, fd: -1 };
    // SAFETY: the ioctl reads `flags` and writes `fd` of the struct passed; on success the new
    // descriptor is owned by the returned value.
    unsafe {
        if libc::ioctl(fd.as_raw_fd(), DMA_BUF_IOCTL_EXPORT_SYNC_FILE as _, &mut request) != 0 || request.fd < 0 {
            return None;
        }
        libc::fcntl(request.fd, libc::F_SETFD, libc::FD_CLOEXEC);
        Some(OwnedFd::from_raw_fd(request.fd))
    }
}

/// The format table of `zwp_linux_dmabuf_feedback_v1`: 16 bytes per entry (format, padding,
/// modifier), native endian. Entry `i` is referred to by index `i` in a tranche.
pub fn feedback_table(formats: &[(u32, u64)]) -> Vec<u8> {
    let mut table = Vec::with_capacity(formats.len() * 16);
    for (format, modifier) in formats {
        table.extend_from_slice(&format.to_ne_bytes());
        table.extend_from_slice(&0u32.to_ne_bytes());
        table.extend_from_slice(&modifier.to_ne_bytes());
    }
    table
}

/// Indices `0..count` as the `u16` array a feedback tranche carries.
pub fn feedback_indices(count: usize) -> Vec<u8> {
    (0..count as u16).flat_map(u16::to_ne_bytes).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn any_fd() -> OwnedFd {
        std::fs::File::open("/dev/null").unwrap().into()
    }

    #[test]
    fn a_tight_layout_is_accepted() {
        // 1920x1080, stride = width: exactly width * height * 4 bytes.
        assert!(check_layout(1920, 1080, 7680, 0, DRM_FORMAT_ARGB8888, 1920 * 1080 * 4).is_ok());
        // The last row may be shorter than the stride.
        assert!(check_layout(500, 2, 2048, 0, DRM_FORMAT_XBGR8888, 2048 + 2000).is_ok());
        assert!(check_layout(500, 2, 2048, 0, DRM_FORMAT_XBGR8888, 2048 + 1999).is_err());
    }

    #[test]
    fn layouts_that_would_read_outside_the_buffer_are_refused() {
        let size = 1280 * 720 * 4;
        assert!(check_layout(1280, 720, 5120, 0, DRM_FORMAT_ABGR8888, size).is_ok());
        assert!(check_layout(1280, 720, 5120, 4096, DRM_FORMAT_ABGR8888, size).is_err(), "offset pushes the last row out");
        assert!(check_layout(1280, 721, 5120, 0, DRM_FORMAT_ABGR8888, size).is_err(), "one row too many");
        assert!(check_layout(1280, 720, 5116, 0, DRM_FORMAT_ABGR8888, size).is_err(), "stride below a row");
        assert!(check_layout(1280, 720, 5122, 0, DRM_FORMAT_ABGR8888, size * 2).is_err(), "stride is not whole pixels");
        assert!(check_layout(1280, 720, 5120, 2, DRM_FORMAT_ABGR8888, size * 2).is_err(), "offset is not whole pixels");
        assert!(check_layout(0, 720, 5120, 0, DRM_FORMAT_ABGR8888, size).is_err());
        assert!(check_layout(9000, 1, 36000, 0, DRM_FORMAT_ABGR8888, 36000).is_err(), "wider than any tier");
    }

    #[test]
    fn only_32_bit_rgb_formats_are_presented() {
        for format in FORMATS {
            assert!(check_layout(16, 16, 64, 0, format, 1024).is_ok());
        }
        // NV12 and RGB565 are real DRM formats this output does not take.
        assert!(check_layout(16, 16, 64, 0, 0x3231_564e, 1024).is_err());
        assert!(check_layout(16, 16, 64, 0, 0x3631_4752, 1024).is_err());
    }

    #[test]
    fn every_buffer_has_its_own_key() {
        let a = DmabufBuffer::new(any_fd(), 16, 16, 64, 0, DRM_FORMAT_ARGB8888, 1024).unwrap();
        let b = DmabufBuffer::new(any_fd(), 16, 16, 64, 0, DRM_FORMAT_XRGB8888, 1024).unwrap();
        assert_ne!(a.key, b.key);
        assert!(a.has_alpha());
        assert!(!b.has_alpha());
        assert!(DmabufBuffer::new(any_fd(), 16, 16, 60, 0, DRM_FORMAT_ARGB8888, 1024).is_err());
    }

    #[test]
    fn a_descriptor_that_is_not_a_dmabuf_exports_no_fence() {
        use std::os::unix::io::AsFd;
        let fd = any_fd();
        assert!(export_sync_file(fd.as_fd()).is_none());
    }

    #[test]
    fn the_feedback_table_has_sixteen_bytes_per_format() {
        let table = feedback_table(&[(DRM_FORMAT_ARGB8888, DRM_FORMAT_MOD_LINEAR), (DRM_FORMAT_XBGR8888, DRM_FORMAT_MOD_LINEAR)]);
        assert_eq!(table.len(), 32);
        assert_eq!(u32::from_ne_bytes(table[0..4].try_into().unwrap()), DRM_FORMAT_ARGB8888);
        assert_eq!(u32::from_ne_bytes(table[4..8].try_into().unwrap()), 0, "padding");
        assert_eq!(u64::from_ne_bytes(table[8..16].try_into().unwrap()), DRM_FORMAT_MOD_LINEAR);
        assert_eq!(u32::from_ne_bytes(table[16..20].try_into().unwrap()), DRM_FORMAT_XBGR8888);
        assert_eq!(feedback_indices(3), [0u16, 1, 2].iter().flat_map(|index| index.to_ne_bytes()).collect::<Vec<u8>>());
    }
}
