//! Minimal PNG writer and the CRC-32 used for pixel-integrity checks.
//!
//! Evidence captures must be pixel exact (what the X server holds, what the presenter put on the
//! `Surface`), so they are written losslessly here instead of going through a screenshot of the
//! spatial compositor.

use std::io::{self, Write};
use std::sync::OnceLock;

fn table() -> &'static [u32; 256] {
    static TABLE: OnceLock<[u32; 256]> = OnceLock::new();
    TABLE.get_or_init(|| {
        let mut table = [0u32; 256];
        for (index, entry) in table.iter_mut().enumerate() {
            let mut value = index as u32;
            for _ in 0..8 {
                value = if value & 1 != 0 { 0xEDB8_8320 ^ (value >> 1) } else { value >> 1 };
            }
            *entry = value;
        }
        table
    })
}

/// Streaming CRC-32 (IEEE 802.3, the zlib / PNG polynomial).
#[derive(Clone, Copy)]
pub struct Crc32(u32);

impl Crc32 {
    pub fn new() -> Crc32 {
        Crc32(0xFFFF_FFFF)
    }

    pub fn update(&mut self, bytes: &[u8]) {
        let table = table();
        let mut crc = self.0;
        for byte in bytes {
            crc = table[((crc ^ *byte as u32) & 0xFF) as usize] ^ (crc >> 8);
        }
        self.0 = crc;
    }

    pub fn finish(self) -> u32 {
        self.0 ^ 0xFFFF_FFFF
    }
}

impl Default for Crc32 {
    fn default() -> Self {
        Crc32::new()
    }
}

pub fn crc32(bytes: &[u8]) -> u32 {
    let mut crc = Crc32::new();
    crc.update(bytes);
    crc.finish()
}

/// CRC-32 over the visible `width x height` pixels of a buffer whose rows are `stride_bytes`
/// apart, hashing only R, G and B of each 4-byte pixel. Padding and the unused fourth byte never
/// take part, so two views of the same image compare equal whatever their stride or alpha.
pub fn crc32_rgb(pixels: &[u8], width: u32, height: u32, stride_bytes: usize, order: ByteOrder) -> u32 {
    let mut crc = Crc32::new();
    let mut row = vec![0u8; width as usize * 3];
    for y in 0..height as usize {
        let line = &pixels[y * stride_bytes..y * stride_bytes + width as usize * 4];
        for (rgb, pixel) in row.chunks_exact_mut(3).zip(line.chunks_exact(4)) {
            match order {
                ByteOrder::Rgba => rgb.copy_from_slice(&pixel[..3]),
                ByteOrder::Bgra => {
                    rgb[0] = pixel[2];
                    rgb[1] = pixel[1];
                    rgb[2] = pixel[0];
                }
            }
        }
        crc.update(&row);
    }
    crc.finish()
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ByteOrder {
    /// Bytes are R, G, B, A (GL readback, `AHARDWAREBUFFER_FORMAT_R8G8B8A8_UNORM`).
    Rgba,
    /// Bytes are B, G, R, X (the X11 framebuffer on a little-endian machine).
    Bgra,
}

fn chunk<W: Write>(out: &mut W, kind: &[u8; 4], data: &[u8]) -> io::Result<()> {
    out.write_all(&(data.len() as u32).to_be_bytes())?;
    out.write_all(kind)?;
    out.write_all(data)?;
    let mut crc = Crc32::new();
    crc.update(kind);
    crc.update(data);
    out.write_all(&crc.finish().to_be_bytes())
}

/// Writes an opaque 8-bit RGB PNG from 4-byte pixels (the fourth byte is ignored).
pub fn write_rgb<W: Write>(out: &mut W, pixels: &[u8], width: u32, height: u32, stride_bytes: usize, order: ByteOrder) -> io::Result<()> {
    if width == 0 || height == 0 || pixels.len() < (height as usize - 1) * stride_bytes + width as usize * 4 {
        return Err(io::Error::new(io::ErrorKind::InvalidInput, "pixel buffer is smaller than the image"));
    }
    out.write_all(&[0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A])?;
    let mut header = Vec::with_capacity(13);
    header.extend_from_slice(&width.to_be_bytes());
    header.extend_from_slice(&height.to_be_bytes());
    header.extend_from_slice(&[8, 2, 0, 0, 0]); // 8 bits, truecolour, deflate, adaptive, no interlace
    chunk(out, b"IHDR", &header)?;
    // sRGB chunk: the pixels are sRGB encoded, rendering intent perceptual.
    chunk(out, b"sRGB", &[0])?;

    // Scanlines with filter type 0 (none), then one zlib stream.
    let row_bytes = width as usize * 3 + 1;
    let mut raw = vec![0u8; row_bytes * height as usize];
    for y in 0..height as usize {
        let line = &pixels[y * stride_bytes..y * stride_bytes + width as usize * 4];
        let target = &mut raw[y * row_bytes + 1..(y + 1) * row_bytes];
        for (rgb, pixel) in target.chunks_exact_mut(3).zip(line.chunks_exact(4)) {
            match order {
                ByteOrder::Rgba => rgb.copy_from_slice(&pixel[..3]),
                ByteOrder::Bgra => {
                    rgb[0] = pixel[2];
                    rgb[1] = pixel[1];
                    rgb[2] = pixel[0];
                }
            }
        }
    }
    let compressed = miniz_oxide::deflate::compress_to_vec_zlib(&raw, 6);
    drop(raw);
    for part in compressed.chunks(1 << 20) {
        chunk(out, b"IDAT", part)?;
    }
    chunk(out, b"IEND", &[])
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn crc32_matches_the_reference_vectors() {
        assert_eq!(crc32(b""), 0);
        assert_eq!(crc32(b"123456789"), 0xCBF4_3926);
        assert_eq!(crc32(b"IEND"), 0xAE42_6082);
        let mut streamed = Crc32::new();
        streamed.update(b"1234");
        streamed.update(b"56789");
        assert_eq!(streamed.finish(), 0xCBF4_3926);
    }

    #[test]
    fn rgb_crc_ignores_stride_alpha_and_byte_order() {
        // A 2x2 image: red, green / blue, white.
        let rgba_tight: [u8; 16] = [255, 0, 0, 255, 0, 255, 0, 255, 0, 0, 255, 255, 255, 255, 255, 255];
        // The same image as BGRX with 4 bytes of row padding and a zero X byte.
        let bgrx_padded: [u8; 24] = [0, 0, 255, 0, 0, 255, 0, 0, 9, 9, 9, 9, 255, 0, 0, 0, 255, 255, 255, 0, 9, 9, 9, 9];
        let a = crc32_rgb(&rgba_tight, 2, 2, 8, ByteOrder::Rgba);
        let b = crc32_rgb(&bgrx_padded, 2, 2, 12, ByteOrder::Bgra);
        assert_eq!(a, b);
        assert_eq!(a, crc32(&[255, 0, 0, 0, 255, 0, 0, 0, 255, 255, 255, 255]));
        let mut changed = rgba_tight;
        changed[5] = 254;
        assert_ne!(crc32_rgb(&changed, 2, 2, 8, ByteOrder::Rgba), a);
    }

    #[test]
    fn png_has_valid_structure_and_decodes_back() {
        let (width, height) = (5u32, 3u32);
        let stride = 24; // one pixel of padding per row
        let mut pixels = vec![0u8; stride * height as usize];
        for y in 0..height as usize {
            for x in 0..width as usize {
                // B, G, R, X
                pixels[y * stride + x * 4..y * stride + x * 4 + 4].copy_from_slice(&[x as u8 * 10, y as u8 * 20, 200, 0]);
            }
        }
        let mut png = Vec::new();
        write_rgb(&mut png, &pixels, width, height, stride, ByteOrder::Bgra).unwrap();
        assert_eq!(&png[..8], &[0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A]);

        // Walk the chunks, verifying every CRC, and collect the IDAT stream.
        let mut offset = 8;
        let mut kinds = Vec::new();
        let mut idat = Vec::new();
        while offset < png.len() {
            let len = u32::from_be_bytes(png[offset..offset + 4].try_into().unwrap()) as usize;
            let kind = &png[offset + 4..offset + 8];
            let data = &png[offset + 8..offset + 8 + len];
            let stored = u32::from_be_bytes(png[offset + 8 + len..offset + 12 + len].try_into().unwrap());
            assert_eq!(stored, crc32(&png[offset + 4..offset + 8 + len]));
            kinds.push(String::from_utf8_lossy(kind).into_owned());
            if kind == b"IDAT" {
                idat.extend_from_slice(data);
            }
            if kind == b"IHDR" {
                assert_eq!(&data[..8], &[0, 0, 0, 5, 0, 0, 0, 3]);
                assert_eq!(&data[8..], &[8, 2, 0, 0, 0]);
            }
            offset += 12 + len;
        }
        assert_eq!(kinds, ["IHDR", "sRGB", "IDAT", "IEND"]);
        let raw = miniz_oxide::inflate::decompress_to_vec_zlib(&idat).unwrap();
        assert_eq!(raw.len(), (width as usize * 3 + 1) * height as usize);
        // Row 2, pixel 4: filter byte 0, then R=200, G=40, B=40.
        let row = &raw[2 * 16..3 * 16];
        assert_eq!(row[0], 0);
        assert_eq!(&row[1 + 4 * 3..1 + 5 * 3], &[200, 40, 40]);
    }

    #[test]
    fn short_buffers_are_rejected() {
        let mut out = Vec::new();
        assert!(write_rgb(&mut out, &[0u8; 10], 4, 4, 16, ByteOrder::Rgba).is_err());
        assert!(write_rgb(&mut out, &[], 0, 0, 0, ByteOrder::Rgba).is_err());
    }
}
