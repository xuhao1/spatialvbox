//! EDID 1.4 base block for the virtual monitor.
//!
//! The X11 path does not need an EDID (the mode is set over RandR). A whole-screen guest does:
//! a VM firmware or a Windows on ARM display driver asks the `ScanoutSink` for the monitor's
//! identity and preferred mode before it produces the first frame. The block is generated here so
//! the X11 desktop, the scanout protocol and the Stage 3 VM backends describe the same monitor.

use crate::tier::Tier;

pub const EDID_LEN: usize = 128;
const HEADER: [u8; 8] = [0x00, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0x00];

/// Refresh rate advertised to scanout guests. The headset composites at 90 Hz; the virtual
/// monitor asks for 60 Hz frames, which the damage-driven presenter resamples for free.
pub const REFRESH_HZ: u32 = 60;

/// Nominal physical size: a 27-inch 16:9 panel, so guests pick a sensible default scale.
const WIDTH_MM: u32 = 598;
const HEIGHT_MM: u32 = 336;

/// CVT reduced-blanking style timing: fixed 160-pixel horizontal blanking.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Timing {
    pub pixel_clock_khz: u32,
    pub h_active: u32,
    pub h_blank: u32,
    pub h_front: u32,
    pub h_sync: u32,
    pub v_active: u32,
    pub v_blank: u32,
    pub v_front: u32,
    pub v_sync: u32,
}

pub fn timing(width: u32, height: u32, refresh_hz: u32) -> Timing {
    let h_blank = 160;
    // Enough lines for the 460 us minimum vertical blanking of CVT-RB at this line rate.
    let v_blank = (height * 460 * refresh_hz).div_ceil(1_000_000 - 460 * refresh_hz).max(23) + 3;
    let total = (width + h_blank) as u64 * (height + v_blank) as u64;
    let clock_khz = (total * refresh_hz as u64 / 1000) as u32;
    // Detailed timings store the clock in 10 kHz units.
    let pixel_clock_khz = clock_khz / 10 * 10;
    Timing { pixel_clock_khz, h_active: width, h_blank, h_front: 48, h_sync: 32, v_active: height, v_blank, v_front: 3, v_sync: 5 }
}

/// Builds the 128-byte base block whose preferred detailed timing is `tier`.
pub fn build(tier: Tier) -> [u8; EDID_LEN] {
    let (width, height) = tier.size();
    let mut edid = [0u8; EDID_LEN];
    edid[..8].copy_from_slice(&HEADER);
    // Manufacturer "SVB" (5 bits per letter, 'A' = 1), product code and serial.
    let id = |c: u8| (c - b'A' + 1) as u16;
    let manufacturer = id(b'S') << 10 | id(b'V') << 5 | id(b'B');
    edid[8] = (manufacturer >> 8) as u8;
    edid[9] = manufacturer as u8;
    edid[10..12].copy_from_slice(&(height as u16).to_le_bytes());
    edid[12..16].copy_from_slice(&1u32.to_le_bytes());
    edid[16] = 49; // week
    edid[17] = (2026 - 1990) as u8; // year
    edid[18] = 1;
    edid[19] = 4; // EDID 1.4
    edid[20] = 0xA5; // digital input, 8 bits per colour, DisplayPort
    edid[21] = (WIDTH_MM / 10) as u8;
    edid[22] = (HEIGHT_MM / 10) as u8;
    edid[23] = 120; // gamma 2.2
    edid[24] = 0x06; // RGB 4:4:4, sRGB default colour space, preferred timing is native
    // sRGB primaries and D65 white point.
    edid[25..35].copy_from_slice(&[0xEE, 0x91, 0xA3, 0x54, 0x4C, 0x99, 0x26, 0x0F, 0x50, 0x54]);
    // No established or standard timings.
    for slot in edid[38..54].chunks_mut(2) {
        slot.copy_from_slice(&[0x01, 0x01]);
    }
    write_detailed_timing(&mut edid[54..72], &timing(width, height, REFRESH_HZ));
    write_descriptor(&mut edid[72..90], 0xFC, b"SpatialVBox");
    write_descriptor(&mut edid[90..108], 0xFF, format!("SVB-{}", tier.label()).as_bytes());
    // Range limits: 50-90 Hz vertical, 30-160 kHz horizontal, 600 MHz pixel clock.
    edid[108..126].copy_from_slice(&[0, 0, 0, 0xFD, 0, 50, 90, 30, 160, 60, 0x00, 0x0A, 0x20, 0x20, 0x20, 0x20, 0x20, 0x20]);
    edid[126] = 0; // no extension blocks
    edid[127] = checksum(&edid[..127]);
    edid
}

fn write_detailed_timing(out: &mut [u8], t: &Timing) {
    let clock = (t.pixel_clock_khz / 10) as u16;
    out[0..2].copy_from_slice(&clock.to_le_bytes());
    out[2] = t.h_active as u8;
    out[3] = t.h_blank as u8;
    out[4] = ((t.h_active >> 8) as u8) << 4 | (t.h_blank >> 8) as u8;
    out[5] = t.v_active as u8;
    out[6] = t.v_blank as u8;
    out[7] = ((t.v_active >> 8) as u8) << 4 | (t.v_blank >> 8) as u8;
    out[8] = t.h_front as u8;
    out[9] = t.h_sync as u8;
    out[10] = ((t.v_front & 0xF) as u8) << 4 | (t.v_sync & 0xF) as u8;
    out[11] = ((t.h_front >> 8) as u8 & 3) << 6 | ((t.h_sync >> 8) as u8 & 3) << 4 | ((t.v_front >> 4) as u8 & 3) << 2 | ((t.v_sync >> 4) as u8 & 3);
    out[12] = WIDTH_MM as u8;
    out[13] = HEIGHT_MM as u8;
    out[14] = ((WIDTH_MM >> 8) as u8) << 4 | (HEIGHT_MM >> 8) as u8;
    out[15] = 0;
    out[16] = 0;
    out[17] = 0x1A; // digital separate sync, +hsync -vsync (reduced blanking)
}

fn write_descriptor(out: &mut [u8], tag: u8, text: &[u8]) {
    out[..5].copy_from_slice(&[0, 0, 0, tag, 0]);
    let field = &mut out[5..18];
    field.fill(0x20);
    let len = text.len().min(13);
    field[..len].copy_from_slice(&text[..len]);
    if len < 13 {
        field[len] = 0x0A;
    }
}

fn checksum(bytes: &[u8]) -> u8 {
    0u8.wrapping_sub(bytes.iter().fold(0u8, |sum, byte| sum.wrapping_add(*byte)))
}

/// Preferred mode `(width, height, refresh_hz)` read back from a base block. Used by the tests
/// and by scanout clients that want to verify what they were given.
pub fn preferred_mode(edid: &[u8]) -> Option<(u32, u32, u32)> {
    if edid.len() < EDID_LEN || edid[..8] != HEADER {
        return None;
    }
    if edid[..EDID_LEN].iter().fold(0u8, |sum, byte| sum.wrapping_add(*byte)) != 0 {
        return None;
    }
    let d = &edid[54..72];
    let clock_khz = u16::from_le_bytes([d[0], d[1]]) as u64 * 10;
    if clock_khz == 0 {
        return None;
    }
    let h_active = d[2] as u32 | ((d[4] >> 4) as u32) << 8;
    let h_blank = d[3] as u32 | ((d[4] & 0xF) as u32) << 8;
    let v_active = d[5] as u32 | ((d[7] >> 4) as u32) << 8;
    let v_blank = d[6] as u32 | ((d[7] & 0xF) as u32) << 8;
    let total = (h_active + h_blank) as u64 * (v_active + v_blank) as u64;
    let refresh = ((clock_khz * 1000 + total / 2) / total) as u32;
    Some((h_active, v_active, refresh))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_tier_produces_a_valid_block() {
        for tier in Tier::ALL {
            let edid = build(tier);
            assert_eq!(edid[..8], HEADER);
            assert_eq!(edid.iter().fold(0u8, |sum, byte| sum.wrapping_add(*byte)), 0, "checksum for {tier:?}");
            assert_eq!((edid[18], edid[19]), (1, 4));
            let (width, height) = tier.size();
            assert_eq!(preferred_mode(&edid), Some((width, height, REFRESH_HZ)), "{tier:?}");
        }
    }

    #[test]
    fn monitor_name_and_manufacturer_are_encoded() {
        let edid = build(Tier::Fhd);
        assert_eq!(&edid[77..88], b"SpatialVBox");
        assert_eq!(edid[88], 0x0A);
        assert_eq!(&edid[95..104], b"SVB-1080p");
        // "SVB": S=19, V=22, B=2.
        let manufacturer = (edid[8] as u16) << 8 | edid[9] as u16;
        assert_eq!(manufacturer, 19 << 10 | 22 << 5 | 2);
    }

    #[test]
    fn timings_stay_inside_detailed_timing_field_widths() {
        for tier in Tier::ALL {
            let (width, height) = tier.size();
            let t = timing(width, height, REFRESH_HZ);
            assert!(t.h_active < 4096 && t.v_active < 4096 && t.h_blank < 4096 && t.v_blank < 4096);
            assert!(t.pixel_clock_khz / 10 <= u16::MAX as u32, "pixel clock of {tier:?} fits 16 bits");
            assert!(t.v_front + t.v_sync < t.v_blank);
        }
        // 1080p60 reduced blanking is the familiar 138.5 MHz class timing.
        let fhd = timing(1920, 1080, 60);
        assert!((130_000..150_000).contains(&fhd.pixel_clock_khz), "{}", fhd.pixel_clock_khz);
    }

    #[test]
    fn corrupt_blocks_are_rejected() {
        let mut edid = build(Tier::Qhd);
        edid[60] ^= 0xFF;
        assert_eq!(preferred_mode(&edid), None);
        assert_eq!(preferred_mode(&edid[..64]), None);
        assert_eq!(preferred_mode(&[0u8; EDID_LEN]), None);
    }
}
