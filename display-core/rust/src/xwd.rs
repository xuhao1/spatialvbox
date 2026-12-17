//! Layout of the framebuffer file an `Xvfb -fbdir` server shares.
//!
//! The X server keeps its screen in one memory-mapped file in XWD format: a big-endian header,
//! a colour map, then the pixels. `DisplayCore` maps the same file and reads the pixels in place,
//! so the only copy between a guest window and the output `Surface` is the upload of the damaged
//! rectangles into the staging texture. The header is parsed (not assumed) because the row
//! stride is that of the server's maximum mode, not of the current RandR mode.

/// `sz_XWDheader`: 25 CARD32 fields.
const HEADER_FIELDS: usize = 25;
const XWD_FILE_VERSION: u32 = 7;
const Z_PIXMAP: u32 = 2;
/// `sizeof(XWDColor)`.
const COLOR_ENTRY_BYTES: u64 = 12;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct FbLayout {
    /// Offset of the first pixel from the start of the file.
    pub pixel_offset: usize,
    /// Size the server allocated (the largest mode).
    pub max_width: u32,
    pub max_height: u32,
    /// Bytes between the starts of two rows.
    pub stride_bytes: usize,
    pub bits_per_pixel: u32,
    /// Little-endian 32-bit pixels: bytes are B, G, R, X.
    pub lsb_first: bool,
    pub red_mask: u32,
    pub green_mask: u32,
    pub blue_mask: u32,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum XwdError {
    Truncated,
    BadVersion(u32),
    Unsupported(String),
}

impl std::fmt::Display for XwdError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            XwdError::Truncated => write!(f, "framebuffer file is shorter than its header says"),
            XwdError::BadVersion(version) => write!(f, "not an XWD version 7 file (version field {version})"),
            XwdError::Unsupported(what) => write!(f, "unsupported framebuffer format: {what}"),
        }
    }
}

impl FbLayout {
    /// Parses the XWD header at the start of `file` and checks that the pixels fit in `file_len`.
    pub fn parse(file: &[u8], file_len: u64) -> Result<FbLayout, XwdError> {
        if file.len() < HEADER_FIELDS * 4 {
            return Err(XwdError::Truncated);
        }
        let field = |index: usize| u32::from_be_bytes(file[index * 4..index * 4 + 4].try_into().unwrap());
        let header_size = field(0);
        let version = field(1);
        if version != XWD_FILE_VERSION {
            return Err(XwdError::BadVersion(version));
        }
        let (format, depth, width, height) = (field(2), field(3), field(4), field(5));
        let (byte_order, bits_per_pixel, bytes_per_line) = (field(7), field(11), field(12));
        let (red_mask, green_mask, blue_mask) = (field(14), field(15), field(16));
        let ncolors = field(19);
        if format != Z_PIXMAP {
            return Err(XwdError::Unsupported(format!("pixmap format {format}")));
        }
        if bits_per_pixel != 32 || !(depth == 24 || depth == 32) {
            return Err(XwdError::Unsupported(format!("depth {depth}, {bits_per_pixel} bits per pixel")));
        }
        if (red_mask, green_mask, blue_mask) != (0x00FF_0000, 0x0000_FF00, 0x0000_00FF) {
            return Err(XwdError::Unsupported(format!("channel masks {red_mask:#x}/{green_mask:#x}/{blue_mask:#x}")));
        }
        if width == 0 || height == 0 || (bytes_per_line as u64) < width as u64 * 4 {
            return Err(XwdError::Unsupported(format!("{width}x{height} with {bytes_per_line} bytes per line")));
        }
        let pixel_offset = header_size as u64 + ncolors as u64 * COLOR_ENTRY_BYTES;
        let needed = pixel_offset + bytes_per_line as u64 * height as u64;
        if needed > file_len {
            return Err(XwdError::Truncated);
        }
        Ok(FbLayout {
            pixel_offset: pixel_offset as usize,
            max_width: width,
            max_height: height,
            stride_bytes: bytes_per_line as usize,
            bits_per_pixel,
            lsb_first: byte_order == 0,
            red_mask,
            green_mask,
            blue_mask,
        })
    }

    /// Offset of pixel `(x, y)` from the start of the file.
    pub fn offset_of(&self, x: u32, y: u32) -> usize {
        self.pixel_offset + y as usize * self.stride_bytes + x as usize * 4
    }

    pub fn stride_pixels(&self) -> u32 {
        (self.stride_bytes / 4) as u32
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    /// Header exactly as Xvfb 21.1 writes it for `-screen 0 WxHx24` (captured from the device:
    /// `160 7 2 24 3840 2160 0 0 32 0 32 32 15360 4 0xff0000 0xff00 0xff 8 256 256 ...`).
    pub(crate) fn xvfb_header(width: u32, height: u32) -> Vec<u8> {
        let fields: [u32; HEADER_FIELDS] = [
            160, 7, 2, 24, width, height, 0, 0, 32, 0, 32, 32, width * 4, 4, 0x00FF_0000, 0x0000_FF00, 0x0000_00FF, 8, 256, 256,
            width, height, 0, 0, 0,
        ];
        let mut bytes: Vec<u8> = fields.iter().flat_map(|field| field.to_be_bytes()).collect();
        bytes.resize(160, 0);
        bytes
    }

    #[test]
    fn parses_the_header_measured_on_the_device() {
        let header = xvfb_header(3840, 2160);
        let file_len = 33_180_832; // size of Xvfb_screen0 for 3840x2160x24
        let layout = FbLayout::parse(&header, file_len).unwrap();
        assert_eq!(layout.pixel_offset, 3232);
        assert_eq!((layout.max_width, layout.max_height), (3840, 2160));
        assert_eq!(layout.stride_bytes, 15_360);
        assert_eq!(layout.stride_pixels(), 3840);
        assert!(layout.lsb_first);
        assert_eq!(layout.pixel_offset as u64 + 15_360 * 2160, file_len);
        // A 1080p mode inside the 4K allocation keeps the 4K stride.
        assert_eq!(layout.offset_of(400, 300), 3232 + 300 * 15_360 + 1600);
    }

    #[test]
    fn rejects_truncated_and_foreign_files() {
        let header = xvfb_header(1920, 1080);
        assert_eq!(FbLayout::parse(&header[..50], 1 << 30), Err(XwdError::Truncated));
        assert_eq!(FbLayout::parse(&header, 1000), Err(XwdError::Truncated));
        let mut wrong_version = header.clone();
        wrong_version[7] = 6;
        assert_eq!(FbLayout::parse(&wrong_version, 1 << 30), Err(XwdError::BadVersion(6)));
        let mut depth16 = header.clone();
        depth16[11 * 4 + 3] = 16;
        assert!(matches!(FbLayout::parse(&depth16, 1 << 30), Err(XwdError::Unsupported(_))));
        let mut bgr = header.clone();
        bgr[14 * 4..15 * 4].copy_from_slice(&0xFFu32.to_be_bytes());
        assert!(matches!(FbLayout::parse(&bgr, 1 << 30), Err(XwdError::Unsupported(_))));
        assert!(matches!(FbLayout::parse(&[0u8; 200], 1 << 30), Err(XwdError::BadVersion(0))));
    }
}
