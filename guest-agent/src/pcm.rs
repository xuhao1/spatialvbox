//! The raw PCM stream of the audio bridge, and two sources for it (a test tone and a WAV file).
//!
//! A guest program connects to the audio socket (`/run/svbox/audio.sock`, a Unix socket in the
//! app-private display directory), sends one 16-byte header and then interleaved samples until
//! it closes the connection. The host plays them through AAudio.
//!
//! ```text
//!  0      4     5        6          7      8            12        16
//!  +------+-----+--------+----------+------+------------+---------+
//!  | SVPC | ver | format | channels | 0    | rate (LE)  | frames  |  then PCM frames
//!  +------+-----+--------+----------+------+------------+---------+
//! ```
//!
//! `format` 1 is signed 16-bit little-endian, the only one defined. `frames` is the length of
//! the stream when the sender knows it (0 = until the connection closes); after that many frames
//! the host answers with one line of JSON saying what it played, and closes. The same header is parsed by
//! `display-core/rust/src/audio.rs`; the test vector below is shared by both crates.

use std::io::{self, Read, Write};

pub const MAGIC: [u8; 4] = *b"SVPC";
pub const VERSION: u8 = 1;
pub const HEADER_BYTES: usize = 16;
pub const FORMAT_S16LE: u8 = 1;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct StreamHeader {
    pub rate: u32,
    pub channels: u8,
    /// Total frames that follow, or 0 for an open-ended stream.
    pub frames: u32,
}

impl StreamHeader {
    pub const fn new(rate: u32, channels: u8) -> StreamHeader {
        StreamHeader { rate, channels, frames: 0 }
    }
}

impl StreamHeader {
    pub fn encode(&self) -> [u8; HEADER_BYTES] {
        let mut out = [0u8; HEADER_BYTES];
        out[..4].copy_from_slice(&MAGIC);
        out[4] = VERSION;
        out[5] = FORMAT_S16LE;
        out[6] = self.channels;
        out[8..12].copy_from_slice(&self.rate.to_le_bytes());
        out[12..16].copy_from_slice(&self.frames.to_le_bytes());
        out
    }

    pub fn parse(bytes: &[u8; HEADER_BYTES]) -> Result<StreamHeader, String> {
        if bytes[..4] != MAGIC || bytes[4] != VERSION {
            return Err("not a SpatialVBox PCM stream".into());
        }
        if bytes[5] != FORMAT_S16LE {
            return Err(format!("unsupported sample format {}", bytes[5]));
        }
        let header = StreamHeader { rate: u32::from_le_bytes([bytes[8], bytes[9], bytes[10], bytes[11]]), channels: bytes[6], frames: u32::from_le_bytes([bytes[12], bytes[13], bytes[14], bytes[15]]) };
        if !(1..=2).contains(&header.channels) || !(8_000..=192_000).contains(&header.rate) {
            return Err(format!("unsupported stream: {} Hz, {} channel(s)", header.rate, header.channels));
        }
        Ok(header)
    }
}

/// Interleaved s16le samples of a sine tone with 10 ms fades (no click at either end).
pub fn tone(header: StreamHeader, hz: f32, seconds: f32, amplitude: f32) -> Vec<u8> {
    let frames = (header.rate as f32 * seconds) as usize;
    let fade = (header.rate as usize / 100).max(1);
    let mut out = Vec::with_capacity(frames * header.channels as usize * 2);
    for frame in 0..frames {
        let envelope = (frame.min(frames - 1 - frame) as f32 / fade as f32).min(1.0);
        let phase = frame as f32 * hz * std::f32::consts::TAU / header.rate as f32;
        let sample = (phase.sin() * amplitude.clamp(0.0, 1.0) * envelope * i16::MAX as f32) as i16;
        for _ in 0..header.channels {
            out.extend_from_slice(&sample.to_le_bytes());
        }
    }
    out
}

/// The format and sample bytes of a 16-bit PCM WAV file.
pub fn parse_wav(file: &[u8]) -> Result<(StreamHeader, &[u8]), String> {
    if file.len() < 12 || &file[..4] != b"RIFF" || &file[8..12] != b"WAVE" {
        return Err("not a RIFF/WAVE file".into());
    }
    let mut header = None;
    let mut at = 12;
    while at + 8 <= file.len() {
        let id = &file[at..at + 4];
        let size = u32::from_le_bytes([file[at + 4], file[at + 5], file[at + 6], file[at + 7]]) as usize;
        let body = at + 8;
        let end = (body + size).min(file.len());
        match id {
            b"fmt " if size >= 16 && body + 16 <= file.len() => {
                let field = |offset: usize, len: usize| file[body + offset..body + offset + len].iter().rev().fold(0u32, |acc, byte| acc << 8 | *byte as u32);
                let (format, channels, rate, bits) = (field(0, 2), field(2, 2), field(4, 4), field(14, 2));
                // 1 = PCM, 0xFFFE = extensible (PCM in practice for 16-bit files).
                if (format != 1 && format != 0xFFFE) || bits != 16 {
                    return Err(format!("only 16-bit PCM WAV is supported (format {format}, {bits} bits)"));
                }
                header = Some(StreamHeader::new(rate, channels as u8));
            }
            b"data" => {
                let header = header.ok_or("WAV data chunk precedes its format chunk")?;
                StreamHeader::parse(&header.encode())?;
                return Ok((header, &file[body..end]));
            }
            _ => {}
        }
        at = body + size + (size & 1);
    }
    Err("WAV file has no data chunk".into())
}

/// Sends `pcm` at the pace it should be heard, so the host's buffer neither overflows nor runs
/// dry, then returns how long that took in milliseconds.
pub fn play(mut sink: impl Write, header: StreamHeader, pcm: &[u8]) -> io::Result<u64> {
    let start = std::time::Instant::now();
    let header = StreamHeader { frames: (pcm.len() / (header.channels as usize * 2)) as u32, ..header };
    sink.write_all(&header.encode())?;
    let bytes_per_second = header.rate as usize * header.channels as usize * 2;
    // 20 ms pieces, sent up to 100 ms ahead of real time.
    let piece = (bytes_per_second / 50).max(4) & !3;
    let mut sent = 0usize;
    for chunk in pcm.chunks(piece) {
        sink.write_all(chunk)?;
        sent += chunk.len();
        let due = std::time::Duration::from_micros(sent as u64 * 1_000_000 / bytes_per_second as u64);
        let ahead = due.saturating_sub(start.elapsed());
        if ahead > std::time::Duration::from_millis(100) {
            std::thread::sleep(ahead - std::time::Duration::from_millis(100));
        }
    }
    sink.flush()?;
    Ok(start.elapsed().as_millis() as u64)
}

/// Reads the reply the host sends when the stream ends: one line of JSON with what was played.
pub fn read_report(mut source: impl Read) -> String {
    let mut text = String::new();
    let _ = source.read_to_string(&mut text);
    text.trim().to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn header_matches_the_shared_test_vector() {
        let header = StreamHeader::new(48_000, 2);
        // Shared with display-core/rust/src/audio.rs.
        assert_eq!(header.encode(), [b'S', b'V', b'P', b'C', 1, 1, 2, 0, 0x80, 0xBB, 0, 0, 0, 0, 0, 0]);
        assert_eq!(StreamHeader::parse(&header.encode()), Ok(header));
        assert_eq!(StreamHeader { frames: 0x0102_0304, ..header }.encode()[12..], [4, 3, 2, 1]);
        let mut bad = header.encode();
        bad[5] = 3;
        assert!(StreamHeader::parse(&bad).is_err());
        assert!(StreamHeader::parse(&StreamHeader::new(100, 2).encode()).is_err());
        assert!(StreamHeader::parse(&StreamHeader::new(48_000, 6).encode()).is_err());
        assert!(StreamHeader::parse(&[0u8; 16]).is_err());
    }

    #[test]
    fn tone_has_the_requested_length_pitch_and_fades() {
        let header = StreamHeader::new(48_000, 2);
        let pcm = tone(header, 440.0, 0.5, 0.25);
        assert_eq!(pcm.len(), 24_000 * 2 * 2);
        let samples: Vec<i16> = pcm.chunks(4).map(|frame| i16::from_le_bytes([frame[0], frame[1]])).collect();
        assert_eq!(samples[0], 0);
        assert_eq!(*samples.last().unwrap(), 0);
        let peak = samples.iter().map(|s| s.unsigned_abs()).max().unwrap();
        assert!((8_000..=8_192).contains(&peak), "{peak}");
        // 440 Hz for half a second crosses zero upwards about 220 times.
        let crossings = samples.windows(2).filter(|pair| pair[0] < 0 && pair[1] >= 0).count();
        assert!((218..=222).contains(&crossings), "{crossings}");
        // Both channels carry the same signal.
        assert!(pcm.chunks(4).all(|frame| frame[..2] == frame[2..]));
    }

    fn wav(channels: u16, rate: u32, bits: u16, data: &[u8]) -> Vec<u8> {
        let mut file = b"RIFF\0\0\0\0WAVE".to_vec();
        file.extend(b"LIST\x03\0\0\0abc\0"); // an odd-sized chunk before fmt, with its pad byte
        file.extend(b"fmt \x10\0\0\0");
        file.extend(1u16.to_le_bytes());
        file.extend(channels.to_le_bytes());
        file.extend(rate.to_le_bytes());
        file.extend((rate * channels as u32 * bits as u32 / 8).to_le_bytes());
        file.extend((channels * bits / 8).to_le_bytes());
        file.extend(bits.to_le_bytes());
        file.extend(b"data");
        file.extend((data.len() as u32).to_le_bytes());
        file.extend(data);
        file
    }

    #[test]
    fn wav_files_are_parsed_and_unsupported_ones_refused() {
        let file = wav(2, 44_100, 16, &[1, 2, 3, 4, 5, 6, 7, 8]);
        let (header, data) = parse_wav(&file).unwrap();
        assert_eq!(header, StreamHeader::new(44_100, 2));
        assert_eq!(data, [1, 2, 3, 4, 5, 6, 7, 8]);
        assert!(parse_wav(&wav(2, 44_100, 24, &[0; 6])).unwrap_err().contains("16-bit"));
        assert!(parse_wav(b"OggS....").is_err());
        assert!(parse_wav(&file[..40]).unwrap_err().contains("no data chunk"));
    }

    #[test]
    fn play_sends_header_then_samples_at_real_time_pace() {
        let header = StreamHeader::new(8_000, 1);
        let pcm = tone(header, 440.0, 0.3, 0.1);
        let mut sink = Vec::new();
        let took = play(&mut sink, header, &pcm).unwrap();
        // The header announces how many frames follow.
        assert_eq!(&sink[..16], &StreamHeader { frames: 2_400, ..header }.encode());
        assert_eq!(&sink[16..], &pcm[..]);
        // 300 ms of audio, sent at most 100 ms ahead of time.
        assert!((150..2_000).contains(&took), "{took}");
    }
}
