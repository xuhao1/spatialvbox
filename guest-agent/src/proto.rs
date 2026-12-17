//! Wire protocol of the GuestAgent: length-prefixed frames carrying one JSON message each.
//!
//! The same bytes travel over every transport (Unix socket, TCP, vsock, a serial line), on
//! every guest operating system. Nothing in a frame depends on the guest being Linux.
//!
//! ```text
//!  0      4      5      6        8          12         16
//!  +------+------+------+--------+----------+----------+----------------+
//!  | SVGA | ver  | kind | flags  | id (LE)  | len (LE) | JSON payload   |
//!  +------+------+------+--------+----------+----------+----------------+
//! ```
//!
//! * `kind`: 1 request (host -> guest), 2 response (guest -> host, same `id`), 3 event
//!   (guest -> host, unsolicited, `id` is a sequence number).
//! * `len`: payload bytes, at most [`MAX_PAYLOAD`].
//!
//! A stream that is not clean (a serial console that also carries boot messages) is handled by
//! [`Decoder`]: it discards bytes until it finds the magic, so framing recovers by itself.

use serde::{Deserialize, Serialize};

pub const MAGIC: [u8; 4] = *b"SVGA";
pub const VERSION: u8 = 1;
pub const HEADER_BYTES: usize = 16;
/// Largest payload either side accepts. Clipboard text is the only large message.
pub const MAX_PAYLOAD: usize = 4 * 1024 * 1024;
/// Default TCP port of the agent inside a virtual machine (forwarded by the host).
pub const DEFAULT_TCP_PORT: u16 = 7700;
/// Default vsock port (AVF and other VMMs with a vsock device).
pub const DEFAULT_VSOCK_PORT: u32 = 7700;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u8)]
pub enum Kind {
    Request = 1,
    Response = 2,
    Event = 3,
}

impl Kind {
    pub fn from_u8(value: u8) -> Option<Kind> {
        match value {
            1 => Some(Kind::Request),
            2 => Some(Kind::Response),
            3 => Some(Kind::Event),
            _ => None,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Header {
    pub kind: Kind,
    pub flags: u16,
    pub id: u32,
    pub len: u32,
}

impl Header {
    pub fn encode(&self) -> [u8; HEADER_BYTES] {
        let mut out = [0u8; HEADER_BYTES];
        out[..4].copy_from_slice(&MAGIC);
        out[4] = VERSION;
        out[5] = self.kind as u8;
        out[6..8].copy_from_slice(&self.flags.to_le_bytes());
        out[8..12].copy_from_slice(&self.id.to_le_bytes());
        out[12..16].copy_from_slice(&self.len.to_le_bytes());
        out
    }

    pub fn parse(bytes: &[u8; HEADER_BYTES]) -> Result<Header, String> {
        if bytes[..4] != MAGIC {
            return Err("bad magic".into());
        }
        if bytes[4] != VERSION {
            return Err(format!("unsupported protocol version {}", bytes[4]));
        }
        let kind = Kind::from_u8(bytes[5]).ok_or_else(|| format!("unknown frame kind {}", bytes[5]))?;
        let len = u32::from_le_bytes([bytes[12], bytes[13], bytes[14], bytes[15]]);
        if len as usize > MAX_PAYLOAD {
            return Err(format!("frame of {len} bytes exceeds the {MAX_PAYLOAD} byte limit"));
        }
        Ok(Header { kind, flags: u16::from_le_bytes([bytes[6], bytes[7]]), id: u32::from_le_bytes([bytes[8], bytes[9], bytes[10], bytes[11]]), len })
    }
}

/// One complete frame.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Frame {
    pub kind: Kind,
    pub id: u32,
    pub payload: Vec<u8>,
}

impl Frame {
    pub fn encode(&self) -> Vec<u8> {
        let header = Header { kind: self.kind, flags: 0, id: self.id, len: self.payload.len() as u32 };
        let mut out = Vec::with_capacity(HEADER_BYTES + self.payload.len());
        out.extend_from_slice(&header.encode());
        out.extend_from_slice(&self.payload);
        out
    }

    pub fn request(id: u32, request: &Request) -> Frame {
        Frame { kind: Kind::Request, id, payload: serde_json::to_vec(request).unwrap_or_default() }
    }

    pub fn response(id: u32, response: &Response) -> Frame {
        Frame { kind: Kind::Response, id, payload: serde_json::to_vec(response).unwrap_or_default() }
    }

    pub fn event(id: u32, event: &Event) -> Frame {
        Frame { kind: Kind::Event, id, payload: serde_json::to_vec(event).unwrap_or_default() }
    }

    pub fn parse<'a, T: Deserialize<'a>>(&'a self) -> Result<T, String> {
        serde_json::from_slice(&self.payload).map_err(|e| format!("invalid payload: {e}"))
    }
}

/// Incremental frame decoder that resynchronises on the magic.
#[derive(Default)]
pub struct Decoder {
    buffer: Vec<u8>,
    /// Bytes thrown away while looking for a frame (boot noise on a serial line).
    pub skipped: u64,
}

impl Decoder {
    pub fn new() -> Decoder {
        Decoder::default()
    }

    pub fn push(&mut self, bytes: &[u8]) {
        self.buffer.extend_from_slice(bytes);
    }

    /// The next complete frame, if the buffer holds one.
    pub fn next(&mut self) -> Option<Frame> {
        loop {
            // Drop everything before the first possible magic.
            let start = self.buffer.windows(4).position(|window| window == MAGIC);
            match start {
                Some(0) => {}
                Some(at) => {
                    self.skipped += at as u64;
                    self.buffer.drain(..at);
                }
                None => {
                    // Keep a possible partial magic at the end.
                    let keep = self.buffer.len().min(3);
                    let drop = self.buffer.len() - keep;
                    self.skipped += drop as u64;
                    self.buffer.drain(..drop);
                    return None;
                }
            }
            if self.buffer.len() < HEADER_BYTES {
                return None;
            }
            let header: [u8; HEADER_BYTES] = self.buffer[..HEADER_BYTES].try_into().unwrap();
            match Header::parse(&header) {
                Ok(header) => {
                    let total = HEADER_BYTES + header.len as usize;
                    if self.buffer.len() < total {
                        return None;
                    }
                    let payload = self.buffer[HEADER_BYTES..total].to_vec();
                    self.buffer.drain(..total);
                    return Some(Frame { kind: header.kind, id: header.id, payload });
                }
                Err(_) => {
                    // The four bytes only looked like a frame: skip them and search again.
                    self.skipped += 4;
                    self.buffer.drain(..4);
                }
            }
        }
    }
}

// ---- messages ---------------------------------------------------------------------------------------

/// Host -> guest.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "op", rename_all = "snake_case")]
pub enum Request {
    /// First message of a connection. `events` subscribes to heartbeats and clipboard changes.
    Hello {
        client: String,
        #[serde(default)]
        events: bool,
    },
    Ping {
        #[serde(default)]
        nonce: u64,
    },
    Telemetry,
    /// Ask the guest to switch its screen (EDID / mode change after a window resize).
    Resize {
        width: u32,
        height: u32,
        #[serde(default)]
        refresh_hz: u32,
        /// Scale in 1/120 (`wp_fractional_scale_v1` units); 0 = unchanged.
        #[serde(default)]
        scale_120: u32,
    },
    ClipboardGet,
    ClipboardSet {
        text: String,
    },
    /// Flush file systems and report when the guest may be frozen or its vCPUs paused.
    PrepareSuspend {
        #[serde(default)]
        reason: String,
    },
    /// `tcp:<port>` and `proc:<name>` probes.
    Health {
        #[serde(default)]
        services: Vec<String>,
    },
    /// Run a program. Refused unless the agent was started with an exec token.
    Exec {
        argv: Vec<String>,
        #[serde(default)]
        env: Vec<(String, String)>,
        #[serde(default)]
        cwd: Option<String>,
        #[serde(default)]
        timeout_ms: u64,
        #[serde(default)]
        token: String,
    },
    Shutdown,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Telemetry {
    /// `linux`, `windows`, ...
    pub os: String,
    /// Human-readable name, for example `Ubuntu 24.04.5 LTS` or `Windows 11 Pro 26100`.
    pub os_name: String,
    pub kernel: String,
    pub arch: String,
    pub hostname: String,
    pub uptime_ms: u64,
    pub ram_total_mb: u64,
    pub ram_available_mb: u64,
    pub cpus: u32,
    pub load_1m: f32,
    /// `proot`, `vm`, `bare` or `unknown`: how the guest believes it is hosted.
    pub hosting: String,
    pub agent_version: String,
    pub agent_pid: u32,
    pub agent_uptime_ms: u64,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct ServiceHealth {
    pub probe: String,
    pub ok: bool,
    pub detail: String,
}

/// Guest -> host, answering the request with the same frame id.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum Response {
    Hello { agent: String, version: String, protocol: u8, os: String, arch: String, capabilities: Vec<String> },
    Pong { nonce: u64, uptime_ms: u64 },
    Telemetry(Telemetry),
    Resize { applied: bool, detail: String, width: u32, height: u32 },
    Clipboard { text: String, serial: u64, source: String },
    Suspended { sync_ms: u64 },
    Health { services: Vec<ServiceHealth> },
    Exec { exit: Option<i32>, stdout: String, stderr: String, timed_out: bool },
    Ok,
    Error { code: String, message: String },
}

/// Guest -> host, unsolicited (only on connections that asked for events).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "event", rename_all = "snake_case")]
pub enum Event {
    Heartbeat { seq: u64, uptime_ms: u64, ram_available_mb: u64, load_1m: f32 },
    ClipboardChanged { text: String, serial: u64 },
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn header_round_trips_and_rejects_garbage() {
        let header = Header { kind: Kind::Response, flags: 0, id: 0xDEAD_BEEF, len: 42 };
        let bytes = header.encode();
        assert_eq!(&bytes[..4], b"SVGA");
        assert_eq!(Header::parse(&bytes), Ok(header));

        let mut bad = bytes;
        bad[0] = b'X';
        assert!(Header::parse(&bad).is_err());
        let mut version = bytes;
        version[4] = 9;
        assert!(Header::parse(&version).unwrap_err().contains("version"));
        let mut kind = bytes;
        kind[5] = 0;
        assert!(Header::parse(&kind).is_err());
        let mut huge = bytes;
        huge[12..16].copy_from_slice(&(MAX_PAYLOAD as u32 + 1).to_le_bytes());
        assert!(Header::parse(&huge).unwrap_err().contains("limit"));
    }

    #[test]
    fn frames_survive_arbitrary_chunking() {
        let frames = [
            Frame::request(1, &Request::Hello { client: "core".into(), events: true }),
            Frame::request(2, &Request::Resize { width: 2560, height: 1440, refresh_hz: 90, scale_120: 150 }),
            Frame::response(2, &Response::Resize { applied: true, detail: "xrandr".into(), width: 2560, height: 1440 }),
            Frame::event(7, &Event::ClipboardChanged { text: "你好，世界".into(), serial: 3 }),
        ];
        let stream: Vec<u8> = frames.iter().flat_map(Frame::encode).collect();
        for chunk in [1usize, 3, 7, 16, 17, 1024] {
            let mut decoder = Decoder::new();
            let mut seen = Vec::new();
            for piece in stream.chunks(chunk) {
                decoder.push(piece);
                while let Some(frame) = decoder.next() {
                    seen.push(frame);
                }
            }
            assert_eq!(seen, frames, "chunk size {chunk}");
            assert_eq!(decoder.skipped, 0);
        }
    }

    #[test]
    fn decoder_resynchronises_after_serial_noise() {
        let frame = Frame::request(9, &Request::Ping { nonce: 77 });
        let mut stream = b"[    0.000000] Booting Linux on physical CPU 0x0\r\nSVG".to_vec();
        stream.extend(frame.encode());
        stream.extend(b"login: ");
        // A magic that is not followed by a valid header must not swallow the next frame.
        stream.extend(b"SVGA\xFF\xFFnoise");
        stream.extend(frame.encode());
        let mut decoder = Decoder::new();
        decoder.push(&stream);
        assert_eq!(decoder.next(), Some(frame.clone()));
        assert_eq!(decoder.next(), Some(frame));
        assert_eq!(decoder.next(), None);
        assert!(decoder.skipped > 50);
    }

    #[test]
    fn messages_have_a_stable_json_shape() {
        let request = Request::Exec { argv: vec!["uname".into(), "-a".into()], env: vec![], cwd: None, timeout_ms: 5000, token: "t".into() };
        let text = serde_json::to_string(&request).unwrap();
        assert!(text.starts_with(r#"{"op":"exec","argv":["uname","-a"]"#), "{text}");
        // Optional fields may be left out by hand-written clients.
        assert_eq!(serde_json::from_str::<Request>(r#"{"op":"ping"}"#).unwrap(), Request::Ping { nonce: 0 });
        assert_eq!(serde_json::from_str::<Request>(r#"{"op":"telemetry"}"#).unwrap(), Request::Telemetry);
        assert_eq!(
            serde_json::from_str::<Request>(r#"{"op":"resize","width":1920,"height":1080}"#).unwrap(),
            Request::Resize { width: 1920, height: 1080, refresh_hz: 0, scale_120: 0 }
        );
        assert!(serde_json::from_str::<Request>(r#"{"op":"format_disk"}"#).is_err());

        let response = Response::Telemetry(Telemetry { os: "windows".into(), arch: "aarch64".into(), ..Telemetry::default() });
        let text = serde_json::to_string(&response).unwrap();
        assert!(text.contains(r#""type":"telemetry""#) && text.contains(r#""os":"windows""#), "{text}");
        assert_eq!(serde_json::from_str::<Response>(&text).unwrap(), response);
        let event = Event::Heartbeat { seq: 1, uptime_ms: 2, ram_available_mb: 3, load_1m: 0.5 };
        assert_eq!(serde_json::from_str::<Event>(&serde_json::to_string(&event).unwrap()).unwrap(), event);
    }

    #[test]
    fn frame_payload_parses_into_the_right_type() {
        let frame = Frame::request(4, &Request::ClipboardSet { text: "数据".into() });
        assert_eq!(frame.parse::<Request>().unwrap(), Request::ClipboardSet { text: "数据".into() });
        assert!(frame.parse::<Response>().is_err());
    }
}
