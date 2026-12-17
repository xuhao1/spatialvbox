//! Host side of the GuestAgent: one framed connection per guest, kept up while it is wanted.
//!
//! The wire format comes from the `spatialvbox-guest-agent` crate, so host and guest cannot
//! disagree about it. The link does not care what the guest is: the proot Ubuntu is reached over
//! a Unix socket in the private display directory, a virtual machine over a TCP port forwarded
//! by its network attachment (vsock once a hypervisor offers it).

use serde::Serialize;
use serde_json::Value;
use std::net::SocketAddr;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use svbox_guest_agent::proto::{Decoder, Event, Frame, Kind, Request, Response, Telemetry};
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};
use tokio::sync::{mpsc, oneshot, watch};

/// How often the link refreshes the guest's telemetry by itself.
pub const TELEMETRY_INTERVAL: Duration = Duration::from_secs(10);

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum AgentEndpoint {
    Unix(PathBuf),
    Tcp(SocketAddr),
}

impl AgentEndpoint {
    pub fn describe(&self) -> String {
        match self {
            AgentEndpoint::Unix(path) => format!("unix:{}", path.display()),
            AgentEndpoint::Tcp(address) => format!("tcp:{address}"),
        }
    }
}

#[derive(Clone, Debug, Default, Serialize)]
pub struct AgentStatus {
    pub endpoint: String,
    pub connected: bool,
    pub connects: u64,
    /// The agent's answer to `hello`: name, version, protocol, os, arch, capabilities.
    pub hello: Value,
    pub telemetry: Option<Telemetry>,
    pub telemetry_t_ms: u64,
    pub heartbeats: u64,
    pub last_heartbeat_ms: u64,
    /// Round trip of the last request, in microseconds.
    pub last_rtt_us: u64,
    pub requests: u64,
    pub clipboard_events: u64,
    /// Text the guest reported as copied (VM guests; the proot desktop uses the display core).
    pub clipboard_text: String,
    pub last_error: String,
}

type Call = (Request, oneshot::Sender<Result<Response, String>>);

#[derive(Clone)]
pub struct AgentLink {
    tx: mpsc::Sender<Call>,
    pub status: Arc<Mutex<AgentStatus>>,
}

impl AgentLink {
    /// Starts the link task. It connects while `wanted` is true and reconnects when the
    /// connection drops; `changed` is called whenever the status changed noticeably.
    pub fn spawn(endpoint: AgentEndpoint, wanted: watch::Receiver<bool>, changed: impl Fn() + Send + Sync + 'static) -> AgentLink {
        let (tx, rx) = mpsc::channel(8);
        let status = Arc::new(Mutex::new(AgentStatus { endpoint: endpoint.describe(), ..AgentStatus::default() }));
        tokio::spawn(run(endpoint, wanted, rx, status.clone(), Arc::new(changed)));
        AgentLink { tx, status }
    }

    pub async fn call(&self, request: Request, limit: Duration) -> Result<Response, String> {
        let (reply, answer) = oneshot::channel();
        self.tx.try_send((request, reply)).map_err(|_| "the guest agent link is busy or stopped".to_string())?;
        match tokio::time::timeout(limit, answer).await {
            Ok(Ok(result)) => result,
            Ok(Err(_)) => Err("the guest agent is not connected".into()),
            Err(_) => Err(format!("the guest agent did not answer within {} ms", limit.as_millis())),
        }
    }

    pub fn connected(&self) -> bool {
        self.status.lock().unwrap().connected
    }
}

async fn run(endpoint: AgentEndpoint, mut wanted: watch::Receiver<bool>, mut calls: mpsc::Receiver<Call>, status: Arc<Mutex<AgentStatus>>, changed: Arc<dyn Fn() + Send + Sync>) {
    loop {
        if !*wanted.borrow_and_update() {
            // Calls made while the link is down fail at once instead of waiting.
            tokio::select! {
                result = wanted.changed() => if result.is_err() { return },
                Some((_, reply)) = calls.recv() => { let _ = reply.send(Err("the guest agent is not running".into())); }
            }
            continue;
        }
        let outcome = match &endpoint {
            AgentEndpoint::Unix(path) => match tokio::net::UnixStream::connect(path).await {
                Ok(stream) => serve(stream, &mut wanted, &mut calls, &status, &changed).await,
                Err(error) => Err(format!("connect: {error}")),
            },
            AgentEndpoint::Tcp(address) => match tokio::time::timeout(Duration::from_secs(3), tokio::net::TcpStream::connect(address)).await {
                Ok(Ok(stream)) => {
                    let _ = stream.set_nodelay(true);
                    serve(stream, &mut wanted, &mut calls, &status, &changed).await
                }
                Ok(Err(error)) => Err(format!("connect: {error}")),
                Err(_) => Err("connect timed out".into()),
            },
        };
        let was_connected = {
            let mut status = status.lock().unwrap();
            if let Err(error) = &outcome {
                status.last_error = error.clone();
            }
            std::mem::replace(&mut status.connected, false)
        };
        if was_connected {
            changed();
        }
        tokio::select! {
            _ = tokio::time::sleep(Duration::from_millis(1_000)) => {}
            _ = wanted.changed() => {}
            Some((_, reply)) = calls.recv() => { let _ = reply.send(Err("the guest agent is not connected".into())); }
        }
    }
}

/// Runs one connection until it ends or is no longer wanted.
async fn serve<S: AsyncRead + AsyncWrite + Unpin>(
    mut stream: S,
    wanted: &mut watch::Receiver<bool>,
    calls: &mut mpsc::Receiver<Call>,
    status: &Arc<Mutex<AgentStatus>>,
    changed: &Arc<dyn Fn() + Send + Sync>,
) -> Result<(), String> {
    let mut decoder = Decoder::new();
    let mut next_id = 1u32;
    // The request in flight: its id, who waits for it, when it was sent. One at a time keeps the
    // guest side simple and is plenty for control traffic.
    let mut pending: Option<(u32, Option<oneshot::Sender<Result<Response, String>>>, Instant)> = None;
    let mut queue: std::collections::VecDeque<(Request, Option<oneshot::Sender<Result<Response, String>>>)> = std::collections::VecDeque::new();
    queue.push_back((Request::Hello { client: format!("spatialvbox-core {}", crate::VERSION), events: true }, None));
    queue.push_back((Request::Telemetry, None));
    let mut telemetry_tick = tokio::time::interval_at(tokio::time::Instant::now() + TELEMETRY_INTERVAL, TELEMETRY_INTERVAL);
    let mut buffer = vec![0u8; 16 * 1024];
    loop {
        if pending.is_none() {
            if let Some((request, reply)) = queue.pop_front() {
                let id = next_id;
                next_id = next_id.wrapping_add(1).max(1);
                stream.write_all(&Frame::request(id, &request).encode()).await.map_err(|e| format!("write: {e}"))?;
                pending = Some((id, reply, Instant::now()));
            }
        }
        tokio::select! {
            read = stream.read(&mut buffer) => {
                let read = read.map_err(|e| format!("read: {e}"))?;
                if read == 0 {
                    return Err("the guest agent closed the connection".into());
                }
                decoder.push(&buffer[..read]);
                while let Some(frame) = decoder.next() {
                    match frame.kind {
                        Kind::Response => {
                            let Some((id, reply, sent)) = pending.take() else { continue };
                            if frame.id != id {
                                pending = Some((id, reply, sent));
                                continue;
                            }
                            let response = frame.parse::<Response>();
                            let mut notify = false;
                            {
                                let mut status = status.lock().unwrap();
                                status.requests += 1;
                                status.last_rtt_us = sent.elapsed().as_micros() as u64;
                                match &response {
                                    Ok(Response::Hello { .. }) => {
                                        status.hello = serde_json::to_value(response.as_ref().unwrap()).unwrap_or(Value::Null);
                                        status.connected = true;
                                        status.connects += 1;
                                        status.last_error.clear();
                                        notify = true;
                                    }
                                    Ok(Response::Telemetry(telemetry)) => {
                                        notify = status.telemetry.is_none();
                                        status.telemetry = Some(telemetry.clone());
                                        status.telemetry_t_ms = crate::logging::now_ms();
                                    }
                                    _ => {}
                                }
                            }
                            if notify {
                                changed();
                            }
                            if let Some(reply) = reply {
                                let _ = reply.send(response);
                            }
                        }
                        Kind::Event => {
                            let mut status = status.lock().unwrap();
                            match frame.parse::<Event>() {
                                Ok(Event::Heartbeat { .. }) => {
                                    status.heartbeats += 1;
                                    status.last_heartbeat_ms = crate::logging::now_ms();
                                }
                                Ok(Event::ClipboardChanged { text, .. }) => {
                                    status.clipboard_events += 1;
                                    status.clipboard_text = text;
                                }
                                Err(_) => {}
                            }
                        }
                        Kind::Request => {}
                    }
                }
            }
            Some((request, reply)) = calls.recv() => queue.push_back((request, Some(reply))),
            _ = telemetry_tick.tick() => {
                if queue.is_empty() {
                    queue.push_back((Request::Telemetry, None));
                }
            }
            result = wanted.changed() => {
                if result.is_err() || !*wanted.borrow() {
                    return Ok(());
                }
            }
        }
        // A guest that stops answering (frozen, crashed) must not block the queue for ever.
        if let Some((_, _, sent)) = &pending {
            if sent.elapsed() > Duration::from_secs(15) {
                return Err("the guest agent stopped answering".into());
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use svbox_guest_agent::agent::Agent;
    use svbox_guest_agent::platform;
    use svbox_guest_agent::transport::Endpoint;

    /// A real agent (the one the guest runs) serving on a loopback TCP port in this process.
    fn start_agent(heartbeat_ms: u64) -> (SocketAddr, Arc<Agent>) {
        let agent = Arc::new(Agent::new(platform::native(), Some("tok".into())));
        let listener = Endpoint::Tcp("127.0.0.1:0".into()).listen().unwrap();
        let address: SocketAddr = listener.describe().trim_start_matches("tcp:").parse().unwrap();
        let server = agent.clone();
        std::thread::spawn(move || server.serve_listener(listener, Duration::from_millis(heartbeat_ms)));
        (address, agent)
    }

    async fn until(what: &str, check: impl Fn() -> bool) {
        for _ in 0..500 {
            if check() {
                return;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        panic!("timed out waiting for {what}");
    }

    #[tokio::test]
    async fn the_link_says_hello_reads_telemetry_and_counts_heartbeats() {
        let (address, _agent) = start_agent(50);
        let (want, wanted) = watch::channel(true);
        let changes = Arc::new(std::sync::atomic::AtomicU32::new(0));
        let counter = changes.clone();
        let link = AgentLink::spawn(AgentEndpoint::Tcp(address), wanted, move || {
            counter.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        });
        until("the connection", || link.connected()).await;
        until("telemetry", || link.status.lock().unwrap().telemetry.is_some()).await;
        until("heartbeats", || link.status.lock().unwrap().heartbeats >= 2).await;
        {
            let status = link.status.lock().unwrap();
            assert_eq!(status.hello["type"], "hello");
            assert_eq!(status.hello["agent"], "svbox-guest-agent");
            assert_eq!(status.hello["protocol"], 1);
            let telemetry = status.telemetry.as_ref().unwrap();
            assert_eq!(telemetry.arch, std::env::consts::ARCH);
            assert_eq!(telemetry.agent_pid, std::process::id());
            assert!(status.endpoint.starts_with("tcp:127.0.0.1:"));
        }
        assert!(changes.load(std::sync::atomic::Ordering::SeqCst) >= 2, "connected and first telemetry are reported");

        // Requests from the daemon go through the same connection.
        let limit = Duration::from_secs(5);
        assert!(matches!(link.call(Request::Ping { nonce: 9 }, limit).await, Ok(Response::Pong { nonce: 9, .. })));
        assert!(matches!(link.call(Request::PrepareSuspend { reason: "test".into() }, limit).await, Ok(Response::Suspended { .. })));
        let Ok(Response::Clipboard { text, .. }) = link.call(Request::ClipboardSet { text: "跨系统".into() }, limit).await else { panic!() };
        assert_eq!(text, "跨系统");
        assert!(link.status.lock().unwrap().last_rtt_us > 0);

        // No longer wanted: the link disconnects and calls fail fast.
        want.send(false).unwrap();
        until("the disconnect", || !link.connected()).await;
        assert!(link.call(Request::Ping { nonce: 1 }, limit).await.unwrap_err().contains("not"));
    }

    #[tokio::test]
    async fn a_guest_that_is_not_there_yet_is_retried() {
        // Reserve a port, then release it: nothing listens there now.
        let address = std::net::TcpListener::bind("127.0.0.1:0").unwrap().local_addr().unwrap();
        let (_want, wanted) = watch::channel(true);
        let link = AgentLink::spawn(AgentEndpoint::Tcp(address), wanted, || {});
        until("the first failed attempt", || !link.status.lock().unwrap().last_error.is_empty()).await;
        assert!(!link.connected());
        assert!(link.call(Request::Telemetry, Duration::from_secs(3)).await.is_err());
        // The guest comes up on that port: the link finds it by itself.
        let agent = Arc::new(Agent::new(platform::native(), None));
        let listener = Endpoint::Tcp(address.to_string()).listen().unwrap();
        std::thread::spawn(move || agent.serve_listener(listener, Duration::from_secs(60)));
        until("the reconnect", || link.connected()).await;
        assert_eq!(link.status.lock().unwrap().connects, 1);
    }

    #[tokio::test]
    async fn the_proot_guest_is_reached_over_a_unix_socket() {
        let path = std::env::temp_dir().join(format!("svbox-agentlink-{}.sock", std::process::id()));
        let agent = Arc::new(Agent::new(platform::native(), None));
        let listener = Endpoint::Unix(path.to_string_lossy().into_owned()).listen().unwrap();
        std::thread::spawn(move || agent.serve_listener(listener, Duration::from_secs(60)));
        let (_want, wanted) = watch::channel(true);
        let link = AgentLink::spawn(AgentEndpoint::Unix(path.clone()), wanted, || {});
        until("the connection", || link.connected()).await;
        assert!(matches!(link.call(Request::Telemetry, Duration::from_secs(5)).await, Ok(Response::Telemetry(_))));
        assert_eq!(link.status.lock().unwrap().endpoint, format!("unix:{}", path.display()));
        let _ = std::fs::remove_file(path);
    }
}
