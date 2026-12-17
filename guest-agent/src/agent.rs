//! The agent itself: one request in, one response out, on top of a [`Platform`].
//!
//! Everything here is independent of the guest operating system and of the transport. The
//! operating system is behind [`Platform`] (`platform/linux.rs`, `platform/windows.rs`), the
//! bytes are behind [`crate::transport::Stream`].

use crate::proto::{Decoder, Event, Frame, Kind, Request, Response, ServiceHealth, Telemetry};
use crate::transport::{Listener, Stream};
use std::io::{Read, Write};
use std::net::{SocketAddr, TcpStream};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

pub const AGENT_NAME: &str = "svbox-guest-agent";
pub const AGENT_VERSION: &str = concat!(env!("CARGO_PKG_VERSION"), "-stage3");
/// Largest stdout / stderr an `exec` returns.
pub const EXEC_OUTPUT_LIMIT: usize = 256 * 1024;

/// What the agent needs from the guest operating system.
pub trait Platform: Send + Sync {
    /// `linux`, `windows`, ...
    fn os(&self) -> &'static str;
    /// Fills the operating-system part of the telemetry.
    fn telemetry(&self) -> Telemetry;
    /// Switches the guest screen. `Ok` describes what was done.
    fn resize(&self, width: u32, height: u32, refresh_hz: u32, scale_120: u32) -> Result<String, String>;
    /// The system clipboard as text; `None` when the guest has no clipboard service.
    fn clipboard_get(&self) -> Option<String>;
    fn clipboard_set(&self, text: &str) -> Result<(), String>;
    /// Flushes file systems to stable storage.
    fn sync(&self);
    /// Whether a process with this name is running; `None` when it cannot be told.
    fn process_running(&self, name: &str) -> Option<bool>;
    /// Extra capability strings (`clipboard:wl-clipboard`, `resize:xrandr`, ...).
    fn capabilities(&self) -> Vec<String>;
}

#[derive(Default)]
struct Clipboard {
    text: String,
    serial: u64,
}

pub struct Agent {
    platform: Box<dyn Platform>,
    started: Instant,
    exec_token: Option<String>,
    clipboard: Mutex<Clipboard>,
    pub shutdown: AtomicBool,
}

impl Agent {
    pub fn new(platform: Box<dyn Platform>, exec_token: Option<String>) -> Agent {
        Agent { platform, started: Instant::now(), exec_token: exec_token.filter(|token| !token.is_empty()), clipboard: Mutex::new(Clipboard::default()), shutdown: AtomicBool::new(false) }
    }

    pub fn telemetry(&self) -> Telemetry {
        let mut telemetry = self.platform.telemetry();
        telemetry.os = self.platform.os().to_string();
        telemetry.arch = std::env::consts::ARCH.to_string();
        telemetry.agent_version = AGENT_VERSION.to_string();
        telemetry.agent_pid = std::process::id();
        telemetry.agent_uptime_ms = self.started.elapsed().as_millis() as u64;
        telemetry
    }

    pub fn capabilities(&self) -> Vec<String> {
        let mut capabilities: Vec<String> = ["telemetry", "resize", "clipboard", "suspend", "health"].iter().map(|c| c.to_string()).collect();
        if self.exec_token.is_some() {
            capabilities.push("exec".into());
        }
        capabilities.extend(self.platform.capabilities());
        capabilities
    }

    /// The clipboard as the guest sees it now: the system clipboard when there is one, else
    /// what the host stored last.
    fn clipboard_now(&self) -> (String, u64, &'static str) {
        let system = self.platform.clipboard_get();
        let mut clipboard = self.clipboard.lock().unwrap();
        match system {
            Some(text) => {
                if text != clipboard.text {
                    clipboard.text = text;
                    clipboard.serial += 1;
                }
                (clipboard.text.clone(), clipboard.serial, "system")
            }
            None => (clipboard.text.clone(), clipboard.serial, "agent"),
        }
    }

    pub fn handle(&self, request: Request) -> Response {
        match request {
            Request::Hello { .. } => Response::Hello {
                agent: AGENT_NAME.into(),
                version: AGENT_VERSION.into(),
                protocol: crate::proto::VERSION,
                os: self.platform.os().into(),
                arch: std::env::consts::ARCH.into(),
                capabilities: self.capabilities(),
            },
            Request::Ping { nonce } => Response::Pong { nonce, uptime_ms: self.started.elapsed().as_millis() as u64 },
            Request::Telemetry => Response::Telemetry(self.telemetry()),
            Request::Resize { width, height, refresh_hz, scale_120 } => {
                if !(320..=8192).contains(&width) || !(200..=8192).contains(&height) {
                    return error("bad_request", format!("{width}x{height} is not a usable screen size"));
                }
                match self.platform.resize(width, height, refresh_hz, scale_120) {
                    Ok(detail) => Response::Resize { applied: true, detail, width, height },
                    Err(detail) => Response::Resize { applied: false, detail, width, height },
                }
            }
            Request::ClipboardGet => {
                let (text, serial, source) = self.clipboard_now();
                Response::Clipboard { text, serial, source: source.into() }
            }
            Request::ClipboardSet { text } => {
                let system = self.platform.clipboard_set(&text);
                let mut clipboard = self.clipboard.lock().unwrap();
                if clipboard.text != text {
                    clipboard.text = text;
                    clipboard.serial += 1;
                }
                Response::Clipboard { text: clipboard.text.clone(), serial: clipboard.serial, source: if system.is_ok() { "system".into() } else { "agent".into() } }
            }
            Request::PrepareSuspend { .. } => {
                let start = Instant::now();
                self.platform.sync();
                Response::Suspended { sync_ms: start.elapsed().as_millis() as u64 }
            }
            Request::Health { services } => Response::Health { services: services.iter().map(|probe| self.probe(probe)).collect() },
            Request::Exec { argv, env, cwd, timeout_ms, token } => match &self.exec_token {
                None => error("exec_disabled", "this agent was started without an exec token".into()),
                Some(expected) if !constant_time_eq(expected.as_bytes(), token.as_bytes()) => error("forbidden", "wrong exec token".into()),
                Some(_) => exec(&argv, &env, cwd.as_deref(), Duration::from_millis(if timeout_ms == 0 { 30_000 } else { timeout_ms.min(900_000) })),
            },
            Request::Shutdown => {
                self.shutdown.store(true, Ordering::SeqCst);
                Response::Ok
            }
        }
    }

    fn probe(&self, probe: &str) -> ServiceHealth {
        let (kind, target) = probe.split_once(':').unwrap_or(("", probe));
        let (ok, detail) = match kind {
            "tcp" => match target.parse::<u16>() {
                Ok(port) => match TcpStream::connect_timeout(&SocketAddr::from(([127, 0, 0, 1], port)), Duration::from_millis(800)) {
                    Ok(_) => (true, format!("127.0.0.1:{port} accepts connections")),
                    Err(error) => (false, format!("127.0.0.1:{port}: {error}")),
                },
                Err(_) => (false, "port is not a number".into()),
            },
            "proc" => match self.platform.process_running(target) {
                Some(true) => (true, "running".into()),
                Some(false) => (false, "not running".into()),
                None => (false, "process list is not available".into()),
            },
            _ => (false, "unknown probe (tcp:<port>, proc:<name>)".into()),
        };
        ServiceHealth { probe: probe.to_string(), ok, detail }
    }

    /// Serves one connection until the peer goes away.
    pub fn serve(self: &Arc<Self>, stream: Box<dyn Stream>, heartbeat: Duration) {
        let mut reader = stream;
        let writer: Arc<Mutex<Box<dyn Stream>>> = match reader.try_clone_stream() {
            Ok(writer) => Arc::new(Mutex::new(writer)),
            Err(_) => return,
        };
        let alive = Arc::new(AtomicBool::new(true));
        // Serial of the clipboard content this peer set itself: not news to it.
        let own_serial = Arc::new(AtomicU64::new(u64::MAX));
        let mut events_started = false;
        let mut decoder = Decoder::new();
        let mut buffer = [0u8; 16 * 1024];
        'connection: loop {
            let read = match reader.read(&mut buffer) {
                Ok(0) | Err(_) => break,
                Ok(read) => read,
            };
            decoder.push(&buffer[..read]);
            while let Some(frame) = decoder.next() {
                if frame.kind != Kind::Request {
                    continue;
                }
                let request = frame.parse::<Request>();
                let wants_events = matches!(request, Ok(Request::Hello { events: true, .. }));
                let sets_clipboard = matches!(request, Ok(Request::ClipboardSet { .. }));
                let response = match request {
                    Ok(request) => self.handle(request),
                    Err(message) => error("bad_request", message),
                };
                if let (true, Response::Clipboard { serial, .. }) = (sets_clipboard, &response) {
                    own_serial.store(*serial, Ordering::SeqCst);
                }
                if send(&writer, &Frame::response(frame.id, &response)).is_err() {
                    break 'connection;
                }
                if wants_events && !events_started {
                    events_started = true;
                    let (agent, writer, alive, own) = (self.clone(), writer.clone(), alive.clone(), own_serial.clone());
                    std::thread::spawn(move || agent.event_loop(writer, alive, own, heartbeat));
                }
                if self.shutdown.load(Ordering::SeqCst) {
                    break 'connection;
                }
            }
        }
        alive.store(false, Ordering::SeqCst);
    }

    /// Heartbeats and clipboard changes for one subscribed connection.
    fn event_loop(&self, writer: Arc<Mutex<Box<dyn Stream>>>, alive: Arc<AtomicBool>, own_serial: Arc<AtomicU64>, heartbeat: Duration) {
        let mut seq = 0u64;
        let mut last_serial = self.clipboard.lock().unwrap().serial;
        let mut next_heartbeat = Instant::now() + heartbeat;
        while alive.load(Ordering::SeqCst) && !self.shutdown.load(Ordering::SeqCst) {
            std::thread::sleep(Duration::from_millis(250).min(heartbeat));
            let (text, serial, source) = self.clipboard_now();
            // Only what the guest itself copied is news to the host.
            if serial != last_serial {
                last_serial = serial;
                if source == "system" && own_serial.load(Ordering::SeqCst) != serial {
                    seq += 1;
                    if send(&writer, &Frame::event(seq as u32, &Event::ClipboardChanged { text, serial })).is_err() {
                        return;
                    }
                }
            }
            if Instant::now() >= next_heartbeat {
                next_heartbeat += heartbeat;
                seq += 1;
                let telemetry = self.platform.telemetry();
                let event = Event::Heartbeat { seq, uptime_ms: telemetry.uptime_ms, ram_available_mb: telemetry.ram_available_mb, load_1m: telemetry.load_1m };
                if send(&writer, &Frame::event(seq as u32, &event)).is_err() {
                    return;
                }
            }
        }
    }

    /// Accepts connections until shut down; one thread per connection.
    pub fn serve_listener(self: &Arc<Self>, listener: Box<dyn Listener>, heartbeat: Duration) {
        loop {
            let stream = match listener.accept() {
                Ok(stream) => stream,
                Err(_) => {
                    if self.shutdown.load(Ordering::SeqCst) {
                        return;
                    }
                    std::thread::sleep(Duration::from_millis(200));
                    continue;
                }
            };
            if self.shutdown.load(Ordering::SeqCst) {
                return;
            }
            let agent = self.clone();
            std::thread::spawn(move || agent.serve(stream, heartbeat));
        }
    }
}

fn send(writer: &Arc<Mutex<Box<dyn Stream>>>, frame: &Frame) -> std::io::Result<()> {
    let mut writer = writer.lock().unwrap();
    writer.write_all(&frame.encode())?;
    writer.flush()
}

fn error(code: &str, message: String) -> Response {
    Response::Error { code: code.into(), message }
}

fn constant_time_eq(a: &[u8], b: &[u8]) -> bool {
    a.len() == b.len() && a.iter().zip(b).fold(0u8, |acc, (x, y)| acc | (x ^ y)) == 0
}

fn capped(bytes: Vec<u8>) -> String {
    let mut text = String::from_utf8_lossy(&bytes[..bytes.len().min(EXEC_OUTPUT_LIMIT)]).into_owned();
    if bytes.len() > EXEC_OUTPUT_LIMIT {
        text.push_str("\n[output truncated]");
    }
    text
}

fn exec(argv: &[String], env: &[(String, String)], cwd: Option<&str>, limit: Duration) -> Response {
    let Some(program) = argv.first() else { return error("bad_request", "empty argv".into()) };
    let mut command = Command::new(program);
    command.args(&argv[1..]).envs(env.iter().cloned()).stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::piped());
    if let Some(cwd) = cwd {
        command.current_dir(cwd);
    }
    let mut child = match command.spawn() {
        Ok(child) => child,
        Err(error_) => return error("exec_failed", format!("{program}: {error_}")),
    };
    // Drain both pipes on their own threads so a chatty child never blocks on a full pipe.
    let drain = |pipe: Option<Box<dyn Read + Send>>| {
        std::thread::spawn(move || {
            let mut bytes = Vec::new();
            if let Some(mut pipe) = pipe {
                let _ = pipe.read_to_end(&mut bytes);
            }
            bytes
        })
    };
    let stdout = drain(child.stdout.take().map(|pipe| Box::new(pipe) as Box<dyn Read + Send>));
    let stderr = drain(child.stderr.take().map(|pipe| Box::new(pipe) as Box<dyn Read + Send>));
    let deadline = Instant::now() + limit;
    let (exit, timed_out) = loop {
        match child.try_wait() {
            Ok(Some(status)) => break (status.code(), false),
            Ok(None) if Instant::now() >= deadline => {
                let _ = child.kill();
                let _ = child.wait();
                break (None, true);
            }
            Ok(None) => std::thread::sleep(Duration::from_millis(20)),
            Err(_) => break (None, false),
        }
    };
    Response::Exec { exit, stdout: capped(stdout.join().unwrap_or_default()), stderr: capped(stderr.join().unwrap_or_default()), timed_out }
}

// ---- client --------------------------------------------------------------------------------------------

/// A blocking client: used by the command-line `call` mode, by tests, and by host tooling.
pub struct Client {
    stream: Box<dyn Stream>,
    decoder: Decoder,
    next_id: u32,
    /// Events that arrived while waiting for a response.
    pub events: Vec<Event>,
}

impl Client {
    pub fn new(stream: Box<dyn Stream>) -> Client {
        Client { stream, decoder: Decoder::new(), next_id: 1, events: Vec::new() }
    }

    fn read_frame(&mut self, timeout: Duration) -> Result<Frame, String> {
        let deadline = Instant::now() + timeout;
        let mut buffer = [0u8; 16 * 1024];
        loop {
            if let Some(frame) = self.decoder.next() {
                return Ok(frame);
            }
            let left = deadline.saturating_duration_since(Instant::now());
            if left.is_zero() {
                return Err("timed out waiting for the guest agent".into());
            }
            let _ = self.stream.set_read_timeout(Some(left));
            match self.stream.read(&mut buffer) {
                Ok(0) => return Err("the guest agent closed the connection".into()),
                Ok(read) => self.decoder.push(&buffer[..read]),
                Err(error) if matches!(error.kind(), std::io::ErrorKind::WouldBlock | std::io::ErrorKind::TimedOut | std::io::ErrorKind::Interrupted) => {}
                Err(error) => return Err(error.to_string()),
            }
        }
    }

    pub fn call(&mut self, request: &Request, timeout: Duration) -> Result<Response, String> {
        let id = self.next_id;
        self.next_id = self.next_id.wrapping_add(1).max(1);
        self.stream.write_all(&Frame::request(id, request).encode()).map_err(|e| e.to_string())?;
        self.stream.flush().map_err(|e| e.to_string())?;
        let deadline = Instant::now() + timeout;
        loop {
            let frame = self.read_frame(deadline.saturating_duration_since(Instant::now()))?;
            match frame.kind {
                Kind::Response if frame.id == id => return frame.parse(),
                Kind::Event => {
                    if let Ok(event) = frame.parse() {
                        self.events.push(event);
                    }
                }
                _ => {}
            }
        }
    }

    /// Waits for the next event (after a `Hello` with `events: true`).
    pub fn next_event(&mut self, timeout: Duration) -> Result<Event, String> {
        if !self.events.is_empty() {
            return Ok(self.events.remove(0));
        }
        let deadline = Instant::now() + timeout;
        loop {
            let frame = self.read_frame(deadline.saturating_duration_since(Instant::now()))?;
            if frame.kind == Kind::Event {
                return frame.parse();
            }
        }
    }
}

#[cfg(test)]
pub mod tests {
    use super::*;
    use crate::transport::Endpoint;

    /// A guest that is neither Linux nor Windows: the agent logic must not care.
    #[derive(Default)]
    pub struct FakePlatform {
        pub clipboard: Mutex<Option<String>>,
        pub resized: Mutex<Vec<(u32, u32, u32, u32)>>,
        pub synced: AtomicBool,
        pub has_clipboard: bool,
    }

    impl Platform for FakePlatform {
        fn os(&self) -> &'static str {
            "plan9"
        }
        fn telemetry(&self) -> Telemetry {
            Telemetry { os_name: "Plan 9".into(), kernel: "4e".into(), uptime_ms: 1234, ram_total_mb: 2048, ram_available_mb: 1024, cpus: 4, hosting: "vm".into(), ..Telemetry::default() }
        }
        fn resize(&self, width: u32, height: u32, refresh_hz: u32, scale_120: u32) -> Result<String, String> {
            if width == 3840 {
                return Err("mode not offered by the monitor".into());
            }
            self.resized.lock().unwrap().push((width, height, refresh_hz, scale_120));
            Ok("fake".into())
        }
        fn clipboard_get(&self) -> Option<String> {
            if self.has_clipboard {
                Some(self.clipboard.lock().unwrap().clone().unwrap_or_default())
            } else {
                None
            }
        }
        fn clipboard_set(&self, text: &str) -> Result<(), String> {
            if !self.has_clipboard {
                return Err("no clipboard".into());
            }
            *self.clipboard.lock().unwrap() = Some(text.to_string());
            Ok(())
        }
        fn sync(&self) {
            self.synced.store(true, Ordering::SeqCst);
        }
        fn process_running(&self, name: &str) -> Option<bool> {
            Some(name == "sshd")
        }
        fn capabilities(&self) -> Vec<String> {
            vec!["fake".into()]
        }
    }

    fn agent(token: Option<&str>, has_clipboard: bool) -> Agent {
        Agent::new(Box::new(FakePlatform { has_clipboard, ..FakePlatform::default() }), token.map(str::to_string))
    }

    #[test]
    fn hello_reports_identity_and_capabilities() {
        let Response::Hello { agent: name, protocol, os, capabilities, .. } = agent(None, false).handle(Request::Hello { client: "t".into(), events: false }) else { panic!() };
        assert_eq!((name.as_str(), protocol, os.as_str()), ("svbox-guest-agent", 1, "plan9"));
        assert!(capabilities.contains(&"telemetry".to_string()) && capabilities.contains(&"fake".to_string()));
        assert!(!capabilities.contains(&"exec".to_string()), "exec is off without a token");
        let Response::Hello { capabilities, .. } = agent(Some("s3cret"), false).handle(Request::Hello { client: "t".into(), events: false }) else { panic!() };
        assert!(capabilities.contains(&"exec".to_string()));
    }

    #[test]
    fn telemetry_merges_platform_and_agent_facts() {
        let Response::Telemetry(telemetry) = agent(None, false).handle(Request::Telemetry) else { panic!() };
        assert_eq!(telemetry.os, "plan9");
        assert_eq!(telemetry.os_name, "Plan 9");
        assert_eq!(telemetry.arch, std::env::consts::ARCH);
        assert_eq!((telemetry.ram_total_mb, telemetry.cpus), (2048, 4));
        assert_eq!(telemetry.agent_pid, std::process::id());
        assert!(telemetry.agent_version.ends_with("-stage3"));
    }

    #[test]
    fn resize_validates_and_reports_refusals() {
        let agent = agent(None, false);
        assert_eq!(agent.handle(Request::Resize { width: 2560, height: 1440, refresh_hz: 90, scale_120: 150 }), Response::Resize { applied: true, detail: "fake".into(), width: 2560, height: 1440 });
        assert!(matches!(agent.handle(Request::Resize { width: 3840, height: 2160, refresh_hz: 0, scale_120: 0 }), Response::Resize { applied: false, .. }));
        assert!(matches!(agent.handle(Request::Resize { width: 10, height: 10, refresh_hz: 0, scale_120: 0 }), Response::Error { .. }));
    }

    #[test]
    fn clipboard_round_trips_with_and_without_a_system_clipboard() {
        // No clipboard service in the guest: the agent keeps the text itself.
        let headless = agent(None, false);
        assert_eq!(headless.handle(Request::ClipboardGet), Response::Clipboard { text: String::new(), serial: 0, source: "agent".into() });
        assert_eq!(headless.handle(Request::ClipboardSet { text: "从头显复制".into() }), Response::Clipboard { text: "从头显复制".into(), serial: 1, source: "agent".into() });
        assert_eq!(headless.handle(Request::ClipboardGet), Response::Clipboard { text: "从头显复制".into(), serial: 1, source: "agent".into() });
        // Setting the same text again is not a change.
        assert!(matches!(headless.handle(Request::ClipboardSet { text: "从头显复制".into() }), Response::Clipboard { serial: 1, .. }));

        let desktop = agent(None, true);
        assert!(matches!(desktop.handle(Request::ClipboardSet { text: "a".into() }), Response::Clipboard { serial: 1, ref source, .. } if source == "system"));
        assert_eq!(desktop.handle(Request::ClipboardGet), Response::Clipboard { text: "a".into(), serial: 1, source: "system".into() });
    }

    #[test]
    fn suspend_preparation_syncs() {
        let agent = agent(None, false);
        assert!(matches!(agent.handle(Request::PrepareSuspend { reason: "laptop sleep".into() }), Response::Suspended { .. }));
    }

    #[test]
    fn health_probes_ports_and_processes() {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        let Response::Health { services } = agent(None, false).handle(Request::Health { services: vec![format!("tcp:{port}"), "tcp:1".into(), "proc:sshd".into(), "proc:nginx".into(), "weird".into()] }) else {
            panic!()
        };
        let ok: Vec<bool> = services.iter().map(|service| service.ok).collect();
        assert_eq!(ok, [true, false, true, false, false]);
        assert_eq!(services[0].probe, format!("tcp:{port}"));
    }

    #[test]
    fn exec_needs_the_token_and_is_bounded() {
        let no_token = agent(None, false);
        let request = |token: &str, argv: &[&str], timeout_ms: u64| Request::Exec { argv: argv.iter().map(|a| a.to_string()).collect(), env: vec![("SVBOX_T".into(), "42".into())], cwd: None, timeout_ms, token: token.into() };
        assert!(matches!(no_token.handle(request("x", &["true"], 0)), Response::Error { ref code, .. } if code == "exec_disabled"));
        let agent = agent(Some("s3cret"), false);
        assert!(matches!(agent.handle(request("wrong", &["true"], 0)), Response::Error { ref code, .. } if code == "forbidden"));
        assert!(matches!(agent.handle(request("s3cret", &[], 0)), Response::Error { ref code, .. } if code == "bad_request"));
        if cfg!(unix) {
            let Response::Exec { exit, stdout, stderr, timed_out } = agent.handle(request("s3cret", &["/bin/sh", "-c", "echo out $SVBOX_T; echo err >&2; exit 3"], 5_000)) else { panic!() };
            assert_eq!((exit, stdout.as_str(), stderr.as_str(), timed_out), (Some(3), "out 42\n", "err\n", false));
            let Response::Exec { exit, timed_out, .. } = agent.handle(request("s3cret", &["/bin/sh", "-c", "sleep 30"], 200)) else { panic!() };
            assert_eq!((exit, timed_out), (None, true));
        }
        assert!(matches!(agent.handle(request("s3cret", &["/nonexistent/program"], 0)), Response::Error { ref code, .. } if code == "exec_failed"));
    }

    #[test]
    fn a_connection_is_served_end_to_end_with_events() {
        let agent = Arc::new(Agent::new(Box::new(FakePlatform { has_clipboard: true, ..FakePlatform::default() }), None));
        let listener = Endpoint::Tcp("127.0.0.1:0".into()).listen().unwrap();
        let address = listener.describe();
        let server = agent.clone();
        std::thread::spawn(move || server.serve_listener(listener, Duration::from_millis(100)));

        let mut client = Client::new(Endpoint::parse(&address).unwrap().connect(Duration::from_secs(2)).unwrap());
        let limit = Duration::from_secs(5);
        assert!(matches!(client.call(&Request::Hello { client: "test".into(), events: true }, limit), Ok(Response::Hello { .. })));
        assert_eq!(client.call(&Request::Ping { nonce: 5 }, limit).map(|r| matches!(r, Response::Pong { nonce: 5, .. })), Ok(true));
        // Heartbeats arrive on their own.
        let mut saw_heartbeat = false;
        for _ in 0..10 {
            if let Ok(Event::Heartbeat { uptime_ms, .. }) = client.next_event(limit) {
                assert_eq!(uptime_ms, 1234);
                saw_heartbeat = true;
                break;
            }
        }
        assert!(saw_heartbeat);
        // A second connection is independent of the first.
        let mut other = Client::new(Endpoint::parse(&address).unwrap().connect(Duration::from_secs(2)).unwrap());
        assert!(matches!(other.call(&Request::Telemetry, limit), Ok(Response::Telemetry(_))));
        // Malformed JSON in a well-formed frame gets an error response, not a dropped connection.
        other.stream.write_all(&Frame { kind: Kind::Request, id: 99, payload: b"{not json".to_vec() }.encode()).unwrap();
        let frame = other.read_frame(limit).unwrap();
        assert_eq!(frame.id, 99);
        assert!(matches!(frame.parse::<Response>(), Ok(Response::Error { .. })));
        assert!(matches!(other.call(&Request::Ping { nonce: 1 }, limit), Ok(Response::Pong { .. })));
    }

    #[test]
    fn guest_side_copies_reach_a_subscribed_host() {
        let platform = FakePlatform { has_clipboard: true, ..FakePlatform::default() };
        let agent = Arc::new(Agent::new(Box::new(platform), None));
        let listener = Endpoint::Tcp("127.0.0.1:0".into()).listen().unwrap();
        let address = listener.describe();
        let server = agent.clone();
        std::thread::spawn(move || server.serve_listener(listener, Duration::from_secs(60)));
        let mut host = Client::new(Endpoint::parse(&address).unwrap().connect(Duration::from_secs(2)).unwrap());
        let limit = Duration::from_secs(5);
        host.call(&Request::Hello { client: "core".into(), events: true }, limit).unwrap();
        // What the host itself sets is not echoed back to it as a change made by the guest.
        let Ok(Response::Clipboard { serial, .. }) = host.call(&Request::ClipboardSet { text: "from host".into() }, limit) else { panic!() };
        assert_eq!(serial, 1);
        // The guest copies something (simulated through a second connection to the same agent).
        let mut guest_app = Client::new(Endpoint::parse(&address).unwrap().connect(Duration::from_secs(2)).unwrap());
        guest_app.call(&Request::ClipboardSet { text: "来自客体".into() }, limit).unwrap();
        let mut seen = None;
        for _ in 0..5 {
            match host.next_event(limit) {
                Ok(Event::ClipboardChanged { text, serial }) => {
                    assert_eq!(serial, 2, "the host's own copy must not come back as an event");
                    seen = Some(text);
                    break;
                }
                Ok(_) => continue,
                Err(error) => panic!("{error}"),
            }
        }
        assert_eq!(seen.as_deref(), Some("来自客体"));
    }
}
