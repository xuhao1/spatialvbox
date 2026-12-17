//! PortGate: the host-side L4 gateway.
//!
//! Guest services (and the L0 sshd) listen on loopback only. PortGate is the single place where
//! a port becomes reachable from another machine: it listens on an explicit interface address,
//! admits a connection only when the peer address is inside the listener's source allow-list,
//! and relays bytes to the loopback target. Everything is non-blocking tokio I/O.

use crate::cidr::{self, Cidr};
use serde::Serialize;
use std::collections::HashMap;
use std::net::SocketAddr;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tokio::io::copy_bidirectional;
use tokio::net::{TcpListener, TcpStream};
use tokio::task::{JoinHandle, JoinSet};

const CONNECT_TIMEOUT: Duration = Duration::from_secs(5);
const BIND_RETRY: Duration = Duration::from_secs(3);

/// One listening socket and where it forwards to.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Listener {
    /// Rule this listener was derived from (for status and logs).
    pub rule: String,
    pub bind: SocketAddr,
    pub target: SocketAddr,
    pub allow: Vec<Cidr>,
}

#[derive(Default)]
struct Counters {
    accepted: AtomicU64,
    denied: AtomicU64,
    active: AtomicU64,
    bytes_to_target: AtomicU64,
    bytes_to_client: AtomicU64,
    state: Mutex<ListenState>,
}

#[derive(Default, Clone)]
struct ListenState {
    local: Option<SocketAddr>,
    error: Option<String>,
    last_denied: Option<String>,
}

#[derive(Clone, Debug, Serialize)]
pub struct ListenerStatus {
    pub rule: String,
    pub bind: String,
    /// Address actually bound (differs from `bind` only for port 0, used in tests).
    pub local: Option<String>,
    pub target: String,
    pub allow: Vec<String>,
    pub listening: bool,
    pub error: Option<String>,
    pub accepted: u64,
    pub denied: u64,
    pub active: u64,
    pub bytes_to_target: u64,
    pub bytes_to_client: u64,
    pub last_denied: Option<String>,
}

struct Running {
    spec: Listener,
    counters: Arc<Counters>,
    task: JoinHandle<()>,
}

#[derive(Default)]
pub struct PortGate {
    running: Mutex<HashMap<SocketAddr, Running>>,
}

impl PortGate {
    pub fn new() -> Self {
        Self::default()
    }

    /// Makes the set of open listeners equal to `wanted`. A listener whose specification changed
    /// is restarted; removing a listener also closes every connection it was relaying.
    /// Must be called from inside a tokio runtime.
    pub fn apply(&self, wanted: Vec<Listener>) {
        let mut running = self.running.lock().unwrap();
        running.retain(|bind, entry| {
            let keep = wanted.iter().any(|spec| spec.bind == *bind && *spec == entry.spec);
            if !keep {
                // Aborting the accept task drops its JoinSet, which aborts the relays too.
                entry.task.abort();
            }
            keep
        });
        for spec in wanted {
            if running.contains_key(&spec.bind) {
                continue;
            }
            let counters = Arc::new(Counters::default());
            let task = tokio::spawn(serve(spec.clone(), counters.clone()));
            running.insert(spec.bind, Running { spec, counters, task });
        }
    }

    pub fn status(&self) -> Vec<ListenerStatus> {
        let running = self.running.lock().unwrap();
        let mut list: Vec<ListenerStatus> = running
            .values()
            .map(|entry| {
                let state = entry.counters.state.lock().unwrap().clone();
                ListenerStatus {
                    rule: entry.spec.rule.clone(),
                    bind: entry.spec.bind.to_string(),
                    local: state.local.map(|addr| addr.to_string()),
                    target: entry.spec.target.to_string(),
                    allow: entry.spec.allow.iter().map(|cidr| cidr.to_string()).collect(),
                    listening: state.local.is_some(),
                    error: state.error,
                    accepted: entry.counters.accepted.load(Ordering::Relaxed),
                    denied: entry.counters.denied.load(Ordering::Relaxed),
                    active: entry.counters.active.load(Ordering::Relaxed),
                    bytes_to_target: entry.counters.bytes_to_target.load(Ordering::Relaxed),
                    bytes_to_client: entry.counters.bytes_to_client.load(Ordering::Relaxed),
                    last_denied: state.last_denied,
                }
            })
            .collect();
        list.sort_by(|a, b| a.bind.cmp(&b.bind));
        list
    }
}

impl Drop for PortGate {
    fn drop(&mut self) {
        for entry in self.running.lock().unwrap().values() {
            entry.task.abort();
        }
    }
}

async fn serve(spec: Listener, counters: Arc<Counters>) {
    // The interface address may not be usable yet (network still coming up), so keep retrying.
    let listener = loop {
        match TcpListener::bind(spec.bind).await {
            Ok(listener) => break listener,
            Err(error) => {
                counters.state.lock().unwrap().error = Some(error.to_string());
                tokio::time::sleep(BIND_RETRY).await;
            }
        }
    };
    {
        let mut state = counters.state.lock().unwrap();
        state.local = listener.local_addr().ok();
        state.error = None;
    }
    crate::log!("portgate: {} listening on {} -> {}", spec.rule, spec.bind, spec.target);
    let mut relays = JoinSet::new();
    loop {
        tokio::select! {
            accepted = listener.accept() => {
                let (client, peer) = match accepted {
                    Ok(pair) => pair,
                    Err(error) => {
                        counters.state.lock().unwrap().error = Some(error.to_string());
                        tokio::time::sleep(Duration::from_millis(200)).await;
                        continue;
                    }
                };
                if !cidr::allows(&spec.allow, peer.ip()) {
                    counters.denied.fetch_add(1, Ordering::Relaxed);
                    counters.state.lock().unwrap().last_denied = Some(peer.to_string());
                    crate::log!("portgate: {} denied {} (not in source allow-list)", spec.rule, peer);
                    drop(client);
                    continue;
                }
                counters.accepted.fetch_add(1, Ordering::Relaxed);
                relays.spawn(relay(client, spec.target, counters.clone()));
            }
            Some(_) = relays.join_next(), if !relays.is_empty() => {}
        }
    }
}

struct ActiveGuard(Arc<Counters>);

impl Drop for ActiveGuard {
    fn drop(&mut self) {
        self.0.active.fetch_sub(1, Ordering::Relaxed);
    }
}

async fn relay(mut client: TcpStream, target: SocketAddr, counters: Arc<Counters>) {
    counters.active.fetch_add(1, Ordering::Relaxed);
    let _guard = ActiveGuard(counters.clone());
    let mut upstream = match tokio::time::timeout(CONNECT_TIMEOUT, TcpStream::connect(target)).await {
        Ok(Ok(stream)) => stream,
        _ => return,
    };
    let _ = client.set_nodelay(true);
    let _ = upstream.set_nodelay(true);
    if let Ok((to_target, to_client)) = copy_bidirectional(&mut client, &mut upstream).await {
        counters.bytes_to_target.fetch_add(to_target, Ordering::Relaxed);
        counters.bytes_to_client.fetch_add(to_client, Ordering::Relaxed);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};

    async fn echo_server() -> SocketAddr {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        tokio::spawn(async move {
            loop {
                let (mut socket, _) = listener.accept().await.unwrap();
                tokio::spawn(async move {
                    let mut buf = [0u8; 1024];
                    while let Ok(n) = socket.read(&mut buf).await {
                        if n == 0 || socket.write_all(&buf[..n]).await.is_err() {
                            break;
                        }
                    }
                });
            }
        });
        addr
    }

    fn listener(target: SocketAddr, allow: &[&str]) -> Listener {
        Listener {
            rule: "test".into(),
            bind: "127.0.0.1:0".parse().unwrap(),
            target,
            allow: allow.iter().map(|text| text.parse().unwrap()).collect(),
        }
    }

    async fn bound(gate: &PortGate) -> SocketAddr {
        for _ in 0..200 {
            if let Some(local) = gate.status().first().and_then(|status| status.local.clone()) {
                return local.parse().unwrap();
            }
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
        panic!("listener did not come up");
    }

    /// Returns what the client could read back after sending `ping`.
    async fn roundtrip(addr: SocketAddr) -> Vec<u8> {
        let mut client = TcpStream::connect(addr).await.unwrap();
        let _ = client.write_all(b"ping").await;
        let mut buf = [0u8; 4];
        match tokio::time::timeout(Duration::from_secs(2), client.read_exact(&mut buf)).await {
            Ok(Ok(_)) => buf.to_vec(),
            _ => Vec::new(),
        }
    }

    #[tokio::test]
    async fn forwards_allowed_sources() {
        let target = echo_server().await;
        let gate = PortGate::new();
        gate.apply(vec![listener(target, &["127.0.0.0/8"])]);
        let addr = bound(&gate).await;
        assert_eq!(roundtrip(addr).await, b"ping");
        let status = &gate.status()[0];
        assert_eq!((status.accepted, status.denied), (1, 0));
        assert!(status.listening);
    }

    #[tokio::test]
    async fn drops_sources_outside_the_allow_list() {
        let target = echo_server().await;
        let gate = PortGate::new();
        gate.apply(vec![listener(target, &["10.0.0.0/8", "192.168.0.0/16"])]);
        let addr = bound(&gate).await;
        assert!(roundtrip(addr).await.is_empty());
        let status = &gate.status()[0];
        assert_eq!((status.accepted, status.denied), (0, 1));
        assert!(status.last_denied.as_deref().unwrap().starts_with("127.0.0.1:"));
    }

    #[tokio::test]
    async fn empty_allow_list_denies_everyone() {
        let target = echo_server().await;
        let gate = PortGate::new();
        gate.apply(vec![listener(target, &[])]);
        let addr = bound(&gate).await;
        assert!(roundtrip(addr).await.is_empty());
    }

    #[tokio::test]
    async fn removing_a_listener_closes_the_port_and_its_connections() {
        let target = echo_server().await;
        let gate = PortGate::new();
        gate.apply(vec![listener(target, &["127.0.0.0/8"])]);
        let addr = bound(&gate).await;
        let mut held = TcpStream::connect(addr).await.unwrap();
        held.write_all(b"ping").await.unwrap();
        let mut buf = [0u8; 4];
        held.read_exact(&mut buf).await.unwrap();

        gate.apply(Vec::new());
        assert!(gate.status().is_empty());
        // The established relay is torn down: the client sees EOF or a reset.
        let closed = tokio::time::timeout(Duration::from_secs(2), held.read(&mut buf)).await.unwrap();
        assert!(matches!(closed, Ok(0) | Err(_)));
        // And nothing accepts on the port any more.
        tokio::time::sleep(Duration::from_millis(50)).await;
        assert!(TcpStream::connect(addr).await.is_err());
    }

    #[tokio::test]
    async fn changing_the_allow_list_restarts_the_listener_with_the_new_policy() {
        let target = echo_server().await;
        let gate = PortGate::new();
        let open = listener(target, &["127.0.0.0/8"]);
        gate.apply(vec![open.clone()]);
        let addr = bound(&gate).await;
        assert_eq!(roundtrip(addr).await, b"ping");

        // Same port, different policy. The old socket closes asynchronously, so the new listener
        // may need one bind retry before it answers.
        gate.apply(vec![Listener { bind: addr, allow: vec!["10.0.0.0/8".parse().unwrap()], ..open }]);
        let mut listening = false;
        for _ in 0..300 {
            tokio::time::sleep(Duration::from_millis(20)).await;
            if gate.status().first().map(|s| s.listening).unwrap_or(false) {
                listening = true;
                break;
            }
        }
        assert!(listening);
        assert!(roundtrip(addr).await.is_empty());
        assert_eq!(gate.status()[0].denied, 1);
        assert_eq!(gate.status()[0].allow, vec!["10.0.0.0/8"]);
    }

    #[tokio::test]
    async fn unreachable_target_does_not_break_the_listener() {
        let dead = {
            let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
            listener.local_addr().unwrap()
        };
        let gate = PortGate::new();
        gate.apply(vec![listener(dead, &["127.0.0.0/8"])]);
        let addr = bound(&gate).await;
        assert!(roundtrip(addr).await.is_empty());
        assert!(roundtrip(addr).await.is_empty());
        assert_eq!(gate.status()[0].accepted, 2);
    }
}
