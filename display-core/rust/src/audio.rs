//! Audio bridge: PCM from the guest, played on the headset.
//!
//! Two sources feed one kind of sink ([`Sink`]; on the device an AAudio low-latency output
//! stream, wrapped in `display-core/cpp/audio.cpp`):
//!
//! * **The PCM socket** (`audio.sock` in the private display directory, `/run/svbox/audio.sock`
//!   inside the guest). A client sends a 16-byte header and raw signed 16-bit samples; see
//!   `guest-agent/src/pcm.rs`, which defines the header and ships a tone / WAV player for it.
//! * **PulseAudio's simple protocol** on a Unix socket: the guest's sound server exposes the
//!   monitor of its output device with `module-simple-protocol-unix`, and this module connects
//!   and plays what every Linux program sends to PulseAudio. The stream never ends, so the
//!   output is closed while it carries only silence and reopened with the first sound.
//!
//! Everything that decides is here and unit-tested with a recording sink; the NDK calls are
//! behind [`Sink`].

use serde::Serialize;
use std::io::{Read, Write};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Mutex;
use std::time::{Duration, Instant};

pub const MAGIC: [u8; 4] = *b"SVPC";
pub const VERSION: u8 = 1;
pub const HEADER_BYTES: usize = 16;
pub const FORMAT_S16LE: u8 = 1;
/// Format `module-simple-protocol-unix` is configured to send (see `runtime-core`'s desktop plan).
pub const PULSE_RATE: u32 = 48_000;
pub const PULSE_CHANNELS: u8 = 2;
/// Silence after which the PulseAudio output is closed.
pub const SILENCE_CLOSE_MS: u64 = 1_500;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct StreamHeader {
    pub rate: u32,
    pub channels: u8,
    /// Frames that follow, or 0 for a stream that ends when the connection does.
    pub frames: u32,
}

impl StreamHeader {
    pub fn parse(bytes: &[u8; HEADER_BYTES]) -> Result<StreamHeader, String> {
        if bytes[..4] != MAGIC || bytes[4] != VERSION {
            return Err("not a SpatialVBox PCM stream".into());
        }
        if bytes[5] != FORMAT_S16LE {
            return Err(format!("unsupported sample format {}", bytes[5]));
        }
        let word = |at: usize| u32::from_le_bytes([bytes[at], bytes[at + 1], bytes[at + 2], bytes[at + 3]]);
        let header = StreamHeader { rate: word(8), channels: bytes[6], frames: word(12) };
        if !(1..=2).contains(&header.channels) || !(8_000..=192_000).contains(&header.rate) {
            return Err(format!("unsupported stream: {} Hz, {} channel(s)", header.rate, header.channels));
        }
        Ok(header)
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize)]
pub struct SinkInfo {
    pub xruns: u32,
    pub burst_frames: u32,
    pub buffer_frames: u32,
    /// Largest buffer the device allows.
    pub capacity_frames: u32,
    pub rate: u32,
    /// The platform put the stream on its low-latency path.
    pub low_latency: bool,
    /// Sound written but not yet played, from the device's timestamps (0 while unknown).
    pub latency_us: u32,
}

impl SinkInfo {
    /// Latency the buffer size stands for, in microseconds: what a full device buffer holds.
    pub fn nominal_latency_us(&self) -> u32 {
        if self.rate == 0 {
            return 0;
        }
        (self.buffer_frames as u64 * 1_000_000 / self.rate as u64) as u32
    }
}

/// How a stream is driven.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Tuning {
    /// Game tuning: burst-sized writes, a bounded backlog, the GAME stream attributes.
    pub low_latency: bool,
}

/// Frames per write. The desktop profile writes 20 ms pieces (cheap); games write whole bursts
/// covering about 5 ms, so sound leaves as soon as the device has room for it and a write never
/// straddles a burst boundary.
pub fn chunk_frames(rate: u32, burst: u32, tuning: Tuning) -> u32 {
    if !tuning.low_latency {
        return (rate / 50).max(64);
    }
    let target = (rate / 200).max(32);
    if burst == 0 {
        return target;
    }
    burst * target.div_ceil(burst).max(1)
}

/// Device buffer size after `new_xruns` underruns: one burst more (the standard AAudio
/// remedy), never above the device's capacity and never smaller than before.
pub fn grown_buffer(buffer: u32, burst: u32, capacity: u32, new_xruns: u32) -> u32 {
    if new_xruns == 0 || burst == 0 {
        return buffer;
    }
    (buffer + burst).min(capacity.max(buffer))
}

/// PulseAudio sound waiting in the socket above which the oldest part is skipped (low-latency
/// mode): the stream never ends, so anything that piles up would stay as delay for good.
pub const BACKLOG_LIMIT_MS: u32 = 60;
/// Backlog kept when skipping.
pub const BACKLOG_KEEP_MS: u32 = 15;

/// Bytes of backlog to skip, as whole frames: everything above [`BACKLOG_KEEP_MS`] once the
/// backlog exceeds [`BACKLOG_LIMIT_MS`].
pub fn backlog_to_skip(pending_bytes: usize, rate: u32, frame_bytes: usize) -> usize {
    let per_ms = rate as usize * frame_bytes / 1000;
    if per_ms == 0 || pending_bytes <= per_ms * BACKLOG_LIMIT_MS as usize {
        return 0;
    }
    (pending_bytes - per_ms * BACKLOG_KEEP_MS as usize) / frame_bytes * frame_bytes
}

/// An audio output. Dropping it stops and closes the stream.
pub trait Sink: Sized {
    fn open(rate: u32, channels: u8) -> Result<Self, String>;
    /// Opens the stream with the attributes of `tuning`.
    fn open_tuned(rate: u32, channels: u8, _tuning: Tuning) -> Result<Self, String> {
        Self::open(rate, channels)
    }
    /// Resizes the device buffer; returns the size in effect.
    fn set_buffer_frames(&mut self, frames: u32) -> u32 {
        frames
    }
    /// Plays interleaved samples, blocking while the device buffer is full. Returns the frames
    /// accepted.
    fn write(&mut self, samples: &[i16]) -> Result<usize, String>;
    fn info(&self) -> SinkInfo;
}

#[derive(Clone, Debug, Default, Serialize)]
pub struct Stats {
    /// `Off`, `Listening`, `Playing`.
    pub state: &'static str,
    pub clients: u64,
    pub streams_opened: u64,
    pub frames_played: u64,
    pub xruns: u64,
    pub last_rate: u32,
    pub last_channels: u8,
    pub last_source: &'static str,
    pub last_error: String,
    pub pulse_connected: bool,
    pub pulse_frames: u64,
    pub sink: SinkInfo,
    /// Game tuning is on.
    pub low_latency: bool,
    /// Frames per write of the stream playing now.
    pub chunk_frames: u32,
    /// Latency the device buffer stands for, and the largest latency the device reported.
    pub nominal_latency_us: u32,
    pub measured_latency_us_max: u32,
    /// Times the device buffer was grown after an underrun.
    pub buffer_grown: u64,
    /// PulseAudio frames skipped to keep the backlog bounded.
    pub backlog_skipped_frames: u64,
}

/// What the host tells a PCM client after it played the announced frames.
#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct Report {
    pub ok: bool,
    pub frames: u64,
    pub rate: u32,
    pub channels: u8,
    pub ms: u64,
    pub xruns: u32,
    pub burst_frames: u32,
    pub error: String,
}

fn samples(bytes: &[u8]) -> Vec<i16> {
    bytes.chunks_exact(2).map(|pair| i16::from_le_bytes([pair[0], pair[1]])).collect()
}

/// Serves one client of the PCM socket: header, samples, then (for a stream of known length)
/// a one-line JSON report.
pub fn serve_client<S: Sink>(stream: impl Read + Write, stats: &Mutex<Stats>) -> Report {
    serve_client_tuned::<S>(stream, stats, Tuning::default())
}

/// After a write: records what the device reports and grows its buffer if it ran dry.
fn after_write<S: Sink>(sink: &mut S, known_xruns: &mut u32, stats: &Mutex<Stats>) -> SinkInfo {
    let mut info = sink.info();
    let grown = grown_buffer(info.buffer_frames, info.burst_frames, info.capacity_frames, info.xruns.saturating_sub(*known_xruns));
    *known_xruns = info.xruns;
    let mut stats = stats.lock().unwrap();
    if grown != info.buffer_frames {
        info.buffer_frames = sink.set_buffer_frames(grown);
        stats.buffer_grown += 1;
    }
    stats.sink = info;
    stats.nominal_latency_us = info.nominal_latency_us();
    stats.measured_latency_us_max = stats.measured_latency_us_max.max(info.latency_us);
    info
}

/// Same as [`serve_client`], driven as `tuning` says.
pub fn serve_client_tuned<S: Sink>(mut stream: impl Read + Write, stats: &Mutex<Stats>, tuning: Tuning) -> Report {
    let start = Instant::now();
    let mut report = Report { ok: false, frames: 0, rate: 0, channels: 0, ms: 0, xruns: 0, burst_frames: 0, error: String::new() };
    let result = (|| -> Result<(), String> {
        let mut head = [0u8; HEADER_BYTES];
        stream.read_exact(&mut head).map_err(|e| format!("no stream header: {e}"))?;
        let header = StreamHeader::parse(&head)?;
        report.rate = header.rate;
        report.channels = header.channels;
        let mut sink = S::open_tuned(header.rate, header.channels, tuning)?;
        let chunk = chunk_frames(header.rate, sink.info().burst_frames, tuning);
        {
            let mut stats = stats.lock().unwrap();
            stats.state = "Playing";
            stats.streams_opened += 1;
            stats.last_rate = header.rate;
            stats.last_channels = header.channels;
            stats.last_source = "pcm-socket";
            stats.low_latency = tuning.low_latency;
            stats.chunk_frames = chunk;
        }
        let frame_bytes = header.channels as usize * 2;
        let total = header.frames as u64;
        let mut known_xruns = 0u32;
        let mut buffer = vec![0u8; chunk as usize * frame_bytes];
        let mut carry: Vec<u8> = Vec::new();
        loop {
            let left = if total == 0 { u64::MAX } else { total - report.frames };
            if left == 0 {
                break;
            }
            let want = buffer.len().min((left.min(usize::MAX as u64 / 8) as usize).saturating_mul(frame_bytes).saturating_sub(carry.len()).max(1));
            let read = match stream.read(&mut buffer[..want]) {
                Ok(0) => break,
                Ok(read) => read,
                Err(error) if error.kind() == std::io::ErrorKind::Interrupted => continue,
                Err(error) => return Err(format!("stream read failed: {error}")),
            };
            carry.extend_from_slice(&buffer[..read]);
            let whole = carry.len() / frame_bytes * frame_bytes;
            if whole == 0 {
                continue;
            }
            let played = sink.write(&samples(&carry[..whole]))?;
            carry.drain(..whole);
            report.frames += played as u64;
            stats.lock().unwrap().frames_played += played as u64;
            after_write(&mut sink, &mut known_xruns, stats);
        }
        let info = sink.info();
        report.xruns = info.xruns;
        report.burst_frames = info.burst_frames;
        let mut stats = stats.lock().unwrap();
        stats.sink = SinkInfo { latency_us: stats.sink.latency_us, ..info };
        stats.xruns += info.xruns as u64;
        if total != 0 && report.frames < total {
            return Err(format!("the stream ended after {} of {total} frames", report.frames));
        }
        Ok(())
    })();
    report.ms = start.elapsed().as_millis() as u64;
    match result {
        Ok(()) => report.ok = true,
        Err(error) => {
            report.error = error.clone();
            stats.lock().unwrap().last_error = error;
        }
    }
    stats.lock().unwrap().state = "Listening";
    let _ = stream.write_all(format!("{}\n", serde_json::to_string(&report).unwrap_or_default()).as_bytes());
    let _ = stream.flush();
    report
}

/// Plays the endless stream of PulseAudio's simple protocol until it ends or `stop` is set.
/// The output only exists while there is something to hear.
pub fn pump_pulse<S: Sink>(stream: impl Read, stats: &Mutex<Stats>, stop: &AtomicBool) {
    pump_pulse_tuned::<S>(stream, || 0, Tuning::default(), stats, stop)
}

/// Same as [`pump_pulse`], driven as `tuning` says. `pending` tells how many bytes wait in the
/// socket; in low-latency mode a backlog above [`BACKLOG_LIMIT_MS`] is skipped instead of
/// played late.
pub fn pump_pulse_tuned<S: Sink>(mut stream: impl Read, pending: impl Fn() -> usize, tuning: Tuning, stats: &Mutex<Stats>, stop: &AtomicBool) {
    let frame_bytes = PULSE_CHANNELS as usize * 2;
    let mut chunk_bytes = chunk_frames(PULSE_RATE, 0, tuning) as usize * frame_bytes;
    let mut buffer = vec![0u8; (PULSE_RATE as usize / 50) * frame_bytes];
    let mut known_xruns = 0u32;
    stats.lock().unwrap().low_latency = tuning.low_latency;
    let mut carry: Vec<u8> = Vec::new();
    let mut sink: Option<S> = None;
    let mut silent_frames = 0u64;
    let close_after = PULSE_RATE as u64 * SILENCE_CLOSE_MS / 1000;
    while !stop.load(Ordering::SeqCst) {
        if tuning.low_latency {
            // Sound that piled up while the device was busy is skipped, oldest first.
            let mut skip = backlog_to_skip(pending(), PULSE_RATE, frame_bytes);
            let skipped = skip;
            while skip > 0 {
                let want = skip.min(buffer.len());
                match stream.read(&mut buffer[..want]) {
                    Ok(0) | Err(_) => break,
                    Ok(read) => skip -= read.min(skip),
                }
            }
            if skipped > 0 {
                carry.clear();
                stats.lock().unwrap().backlog_skipped_frames += ((skipped - skip) / frame_bytes) as u64;
            }
        }
        let want = chunk_bytes.min(buffer.len());
        let read = match stream.read(&mut buffer[..want]) {
            Ok(0) => break,
            Ok(read) => read,
            Err(error) if matches!(error.kind(), std::io::ErrorKind::Interrupted | std::io::ErrorKind::WouldBlock | std::io::ErrorKind::TimedOut) => continue,
            Err(_) => break,
        };
        carry.extend_from_slice(&buffer[..read]);
        let whole = carry.len() / frame_bytes * frame_bytes;
        if whole == 0 {
            continue;
        }
        let chunk = samples(&carry[..whole]);
        carry.drain(..whole);
        let frames = (chunk.len() / PULSE_CHANNELS as usize) as u64;
        if chunk.iter().all(|sample| *sample == 0) {
            silent_frames += frames;
            if silent_frames >= close_after && sink.take().is_some() {
                stats.lock().unwrap().state = "Listening";
            }
            if sink.is_none() {
                continue;
            }
        } else {
            silent_frames = 0;
        }
        if sink.is_none() {
            match S::open_tuned(PULSE_RATE, PULSE_CHANNELS, tuning) {
                Ok(opened) => {
                    // From here on a write is a whole number of the device's bursts.
                    chunk_bytes = chunk_frames(PULSE_RATE, opened.info().burst_frames, tuning) as usize * frame_bytes;
                    known_xruns = 0;
                    let mut stats = stats.lock().unwrap();
                    stats.state = "Playing";
                    stats.streams_opened += 1;
                    stats.last_rate = PULSE_RATE;
                    stats.last_channels = PULSE_CHANNELS;
                    stats.last_source = "pulseaudio";
                    stats.chunk_frames = (chunk_bytes / frame_bytes) as u32;
                    sink = Some(opened);
                }
                Err(error) => {
                    stats.lock().unwrap().last_error = error;
                    std::thread::sleep(Duration::from_millis(500));
                    continue;
                }
            }
        }
        if let Some(active) = sink.as_mut() {
            match active.write(&chunk) {
                Ok(played) => {
                    let before = known_xruns;
                    let info = after_write(active, &mut known_xruns, stats);
                    let mut stats = stats.lock().unwrap();
                    stats.frames_played += played as u64;
                    stats.pulse_frames += played as u64;
                    stats.xruns += info.xruns.saturating_sub(before) as u64;
                }
                Err(error) => {
                    stats.lock().unwrap().last_error = error;
                    sink = None;
                }
            }
        }
    }
    if sink.is_some() {
        stats.lock().unwrap().state = "Listening";
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Cursor;

    static PLAYED: Mutex<Vec<(u32, u8, Vec<i16>)>> = Mutex::new(Vec::new());
    static OPEN_SINKS: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
    static SERIAL: Mutex<()> = Mutex::new(());

    struct FakeSink {
        rate: u32,
        channels: u8,
    }

    impl Sink for FakeSink {
        fn open(rate: u32, channels: u8) -> Result<Self, String> {
            if rate == 11_025 {
                return Err("the device refuses 11025 Hz".into());
            }
            OPEN_SINKS.fetch_add(1, Ordering::SeqCst);
            PLAYED.lock().unwrap().push((rate, channels, Vec::new()));
            Ok(FakeSink { rate, channels })
        }
        fn write(&mut self, samples: &[i16]) -> Result<usize, String> {
            let mut played = PLAYED.lock().unwrap();
            let last = played.last_mut().unwrap();
            assert_eq!((last.0, last.1), (self.rate, self.channels));
            last.2.extend_from_slice(samples);
            Ok(samples.len() / self.channels as usize)
        }
        fn info(&self) -> SinkInfo {
            SinkInfo { xruns: 0, burst_frames: 96, buffer_frames: 192, capacity_frames: 1920, rate: self.rate, ..SinkInfo::default() }
        }
    }

    /// A device that underruns on its third and seventh write and records every write size.
    static GAME_WRITES: Mutex<Vec<usize>> = Mutex::new(Vec::new());
    static GAME_OPENED: Mutex<Vec<Tuning>> = Mutex::new(Vec::new());

    struct GameSink {
        writes: u32,
        buffer: u32,
    }

    impl Sink for GameSink {
        fn open(_rate: u32, _channels: u8) -> Result<Self, String> {
            unreachable!("the pump must open the device with its tuning")
        }
        fn open_tuned(_rate: u32, _channels: u8, tuning: Tuning) -> Result<Self, String> {
            GAME_OPENED.lock().unwrap().push(tuning);
            Ok(GameSink { writes: 0, buffer: 192 })
        }
        fn write(&mut self, samples: &[i16]) -> Result<usize, String> {
            self.writes += 1;
            GAME_WRITES.lock().unwrap().push(samples.len() / 2);
            Ok(samples.len() / 2)
        }
        fn info(&self) -> SinkInfo {
            let xruns = (self.writes >= 3) as u32 + (self.writes >= 7) as u32;
            SinkInfo { xruns, burst_frames: 96, buffer_frames: self.buffer, capacity_frames: 384, rate: 48_000, low_latency: true, latency_us: self.buffer * 1_000_000 / 48_000 + 1_000 }
        }
        fn set_buffer_frames(&mut self, frames: u32) -> u32 {
            self.buffer = frames;
            frames
        }
    }

    impl Drop for FakeSink {
        fn drop(&mut self) {
            OPEN_SINKS.fetch_sub(1, Ordering::SeqCst);
        }
    }

    /// A client connection: what the client sends, and what the host writes back.
    struct Duplex {
        input: Cursor<Vec<u8>>,
        output: Vec<u8>,
    }

    impl Read for Duplex {
        fn read(&mut self, buffer: &mut [u8]) -> std::io::Result<usize> {
            // Deliver odd-sized pieces so frames are split across reads.
            let limit = buffer.len().min(7);
            self.input.read(&mut buffer[..limit])
        }
    }

    impl Write for Duplex {
        fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
            self.output.extend_from_slice(bytes);
            Ok(bytes.len())
        }
        fn flush(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }

    fn header(rate: u32, channels: u8, frames: u32) -> Vec<u8> {
        // The test vector shared with guest-agent/src/pcm.rs, with rate, channels and length set.
        let mut bytes = vec![b'S', b'V', b'P', b'C', 1, 1, channels, 0];
        bytes.extend(rate.to_le_bytes());
        bytes.extend(frames.to_le_bytes());
        bytes
    }

    #[test]
    fn header_matches_the_guest_agent_test_vector() {
        let bytes: [u8; 16] = [b'S', b'V', b'P', b'C', 1, 1, 2, 0, 0x80, 0xBB, 0, 0, 0, 0, 0, 0];
        assert_eq!(StreamHeader::parse(&bytes), Ok(StreamHeader { rate: 48_000, channels: 2, frames: 0 }));
        assert_eq!(StreamHeader::parse(&header(44_100, 1, 7).try_into().unwrap()), Ok(StreamHeader { rate: 44_100, channels: 1, frames: 7 }));
        assert!(StreamHeader::parse(&[0u8; 16]).is_err());
        assert!(StreamHeader::parse(&header(48_000, 6, 0).try_into().unwrap()).is_err());
        assert!(StreamHeader::parse(&header(1_000, 2, 0).try_into().unwrap()).is_err());
    }

    #[test]
    fn a_client_stream_is_played_whole_and_reported() {
        let _serial = SERIAL.lock().unwrap();
        PLAYED.lock().unwrap().clear();
        let stats = Mutex::new(Stats::default());
        let pcm: Vec<i16> = (0..2_000).map(|n| (n * 13 % 2_000) as i16 - 1_000).collect();
        let mut bytes = header(48_000, 2, 1_000);
        bytes.extend(pcm.iter().flat_map(|sample| sample.to_le_bytes()));
        // Bytes after the announced length belong to nobody and are not played.
        bytes.extend([1u8, 2, 3, 4]);
        let mut client = Duplex { input: Cursor::new(bytes), output: Vec::new() };
        let report = serve_client::<FakeSink>(&mut client, &stats);
        assert!(report.ok, "{report:?}");
        assert_eq!((report.frames, report.rate, report.channels, report.burst_frames), (1_000, 48_000, 2, 96));
        assert_eq!(PLAYED.lock().unwrap().last().unwrap().2, pcm);
        // The client gets one line of JSON.
        let line = String::from_utf8(client.output).unwrap();
        assert!(line.ends_with('\n') && line.contains(r#""ok":true"#) && line.contains(r#""frames":1000"#), "{line}");
        let stats = stats.lock().unwrap();
        assert_eq!((stats.state, stats.streams_opened, stats.frames_played, stats.last_source), ("Listening", 1, 1_000, "pcm-socket"));
        assert_eq!(OPEN_SINKS.load(Ordering::SeqCst), 0, "the output is closed after the stream");
    }

    #[test]
    fn truncated_streams_bad_headers_and_refused_formats_are_reported() {
        let _serial = SERIAL.lock().unwrap();
        let stats = Mutex::new(Stats::default());
        // The client promised 100 frames and sent 10.
        let mut bytes = header(48_000, 1, 100);
        bytes.extend([0u8; 20]);
        let report = serve_client::<FakeSink>(&mut Duplex { input: Cursor::new(bytes), output: Vec::new() }, &stats);
        assert!(!report.ok && report.frames == 10 && report.error.contains("10 of 100"), "{report:?}");
        // Not a PCM stream at all.
        let report = serve_client::<FakeSink>(&mut Duplex { input: Cursor::new(b"GET / HTTP/1.1\r\n\r\n".to_vec()), output: Vec::new() }, &stats);
        assert!(!report.ok && report.error.contains("not a SpatialVBox PCM stream"));
        // The device refuses the rate.
        let report = serve_client::<FakeSink>(&mut Duplex { input: Cursor::new(header(11_025, 2, 0)), output: Vec::new() }, &stats);
        assert!(!report.ok && report.error.contains("refuses"));
        assert_eq!(stats.lock().unwrap().last_error, "the device refuses 11025 Hz");
        // An open-ended stream plays until the client closes.
        let mut bytes = header(8_000, 1, 0);
        bytes.extend([0u8, 1, 0, 2, 0, 3]);
        let report = serve_client::<FakeSink>(&mut Duplex { input: Cursor::new(bytes), output: Vec::new() }, &stats);
        assert!(report.ok && report.frames == 3);
    }

    #[test]
    fn pulseaudio_output_exists_only_while_there_is_sound() {
        let _serial = SERIAL.lock().unwrap();
        PLAYED.lock().unwrap().clear();
        let stats = Mutex::new(Stats::default());
        let stop = AtomicBool::new(false);
        let frame = |value: i16| [value.to_le_bytes(), value.to_le_bytes()].concat();
        let mut bytes = Vec::new();
        // One second of silence: nothing is opened.
        bytes.extend(std::iter::repeat(frame(0)).take(48_000).flatten());
        // Half a second of sound, then three seconds of silence, then sound again.
        bytes.extend(std::iter::repeat(frame(1_000)).take(24_000).flatten());
        bytes.extend(std::iter::repeat(frame(0)).take(144_000).flatten());
        bytes.extend(std::iter::repeat(frame(-500)).take(4_800).flatten());
        pump_pulse::<FakeSink>(Cursor::new(bytes), &stats, &stop);
        let played = PLAYED.lock().unwrap();
        assert_eq!(played.len(), 2, "one output per burst of sound");
        // The first output played the sound and then silence until it was closed after 1.5 s.
        let sound = played[0].2.iter().filter(|sample| **sample == 1_000).count();
        let trailing_silence = played[0].2.iter().filter(|sample| **sample == 0).count();
        assert_eq!(sound, 48_000);
        assert!((140_000..=148_000).contains(&trailing_silence), "{trailing_silence}");
        assert_eq!(played[1].2.len(), 9_600);
        let stats = stats.lock().unwrap();
        assert_eq!((stats.streams_opened, stats.last_source, stats.last_rate), (2, "pulseaudio", 48_000));
        assert_eq!(OPEN_SINKS.load(Ordering::SeqCst), 0);
    }

    #[test]
    fn games_write_whole_bursts_and_the_desktop_writes_20_ms() {
        let game = Tuning { low_latency: true };
        // 5 ms at 48 kHz is 240 frames: the next whole number of bursts.
        assert_eq!(chunk_frames(48_000, 96, game), 288);
        assert_eq!(chunk_frames(48_000, 240, game), 240);
        assert_eq!(chunk_frames(48_000, 192, game), 384);
        assert_eq!(chunk_frames(48_000, 1024, game), 1024, "a large burst is still written whole");
        assert_eq!(chunk_frames(48_000, 0, game), 240, "burst unknown before the device is open");
        assert_eq!(chunk_frames(48_000, 96, Tuning::default()), 960, "desktop profile: 20 ms, as before");
        assert_eq!(chunk_frames(8_000, 96, Tuning::default()), 160);
    }

    #[test]
    fn the_device_buffer_grows_one_burst_per_underrun_up_to_its_capacity() {
        assert_eq!(grown_buffer(192, 96, 1920, 0), 192, "no underrun, no change");
        assert_eq!(grown_buffer(192, 96, 1920, 1), 288);
        assert_eq!(grown_buffer(192, 96, 1920, 5), 288, "one step per check, however many underruns");
        assert_eq!(grown_buffer(336, 96, 384, 1), 384, "never above the capacity");
        assert_eq!(grown_buffer(384, 96, 384, 1), 384);
        assert_eq!(grown_buffer(192, 0, 1920, 1), 192, "burst unknown: left alone");
        let info = SinkInfo { buffer_frames: 192, rate: 48_000, ..SinkInfo::default() };
        assert_eq!(info.nominal_latency_us(), 4_000, "two 96-frame bursts are 4 ms");
        assert_eq!(SinkInfo::default().nominal_latency_us(), 0);
    }

    #[test]
    fn a_backlog_above_60_ms_is_cut_back_to_15_ms() {
        let per_ms = 48 * 4; // 48 kHz stereo s16
        assert_eq!(backlog_to_skip(per_ms * 60, 48_000, 4), 0, "at the limit nothing is skipped");
        assert_eq!(backlog_to_skip(per_ms * 100, 48_000, 4), per_ms * 85);
        assert_eq!(backlog_to_skip(per_ms * 61 + 3, 48_000, 4) % 4, 0, "whole frames only");
        assert_eq!(backlog_to_skip(0, 48_000, 4), 0);
    }

    #[test]
    fn low_latency_playback_is_burst_aligned_and_recovers_from_underruns() {
        let _guard = SERIAL.lock().unwrap();
        GAME_WRITES.lock().unwrap().clear();
        GAME_OPENED.lock().unwrap().clear();
        // Half a second of a constant non-zero level from PulseAudio.
        let frames = 24_000usize;
        let bytes: Vec<u8> = std::iter::repeat([0x10u8, 0x20, 0x10, 0x20]).take(frames).flatten().collect();
        let stats = Mutex::new(Stats::default());
        pump_pulse_tuned::<GameSink>(Cursor::new(bytes), || 0, Tuning { low_latency: true }, &stats, &AtomicBool::new(false));
        assert_eq!(GAME_OPENED.lock().unwrap().as_slice(), [Tuning { low_latency: true }]);
        let writes = GAME_WRITES.lock().unwrap().clone();
        // The first read happens before the device is open (burst unknown, 240 frames); every
        // later write is three whole 96-frame bursts.
        assert_eq!(writes[0], 240);
        assert!(writes[1..writes.len() - 1].iter().all(|frames| *frames == 288), "{writes:?}");
        assert_eq!(writes.iter().sum::<usize>(), frames, "nothing lost, nothing repeated");
        let stats = stats.lock().unwrap();
        assert!(stats.low_latency);
        assert_eq!(stats.chunk_frames, 288);
        assert_eq!(stats.xruns, 2);
        assert_eq!(stats.buffer_grown, 2, "192 -> 288 -> 384 frames");
        assert_eq!(stats.sink.buffer_frames, 384);
        assert_eq!(stats.nominal_latency_us, 8_000);
        assert_eq!(stats.measured_latency_us_max, 9_000);
        assert_eq!(stats.backlog_skipped_frames, 0);
    }

    #[test]
    fn a_backlog_is_skipped_only_in_low_latency_mode() {
        let _guard = SERIAL.lock().unwrap();
        GAME_WRITES.lock().unwrap().clear();
        let frames = 48_000usize; // one second waiting in the socket when the pump looks
        let bytes: Vec<u8> = std::iter::repeat([1u8, 1, 1, 1]).take(frames).flatten().collect();
        let total = bytes.len();
        let cursor = std::cell::RefCell::new(Cursor::new(bytes));
        struct Shared<'a>(&'a std::cell::RefCell<Cursor<Vec<u8>>>);
        impl Read for Shared<'_> {
            fn read(&mut self, buffer: &mut [u8]) -> std::io::Result<usize> {
                self.0.borrow_mut().read(buffer)
            }
        }
        let stats = Mutex::new(Stats::default());
        let pending = || total - cursor.borrow().position() as usize;
        pump_pulse_tuned::<GameSink>(Shared(&cursor), pending, Tuning { low_latency: true }, &stats, &AtomicBool::new(false));
        let played: usize = GAME_WRITES.lock().unwrap().iter().sum();
        let skipped = stats.lock().unwrap().backlog_skipped_frames as usize;
        assert_eq!(played + skipped, frames);
        assert_eq!(skipped, 48 * 985, "all but the newest 15 ms of the first second");
        assert!(played <= 48 * 60, "what is played is recent: {played} frames");
    }
}
