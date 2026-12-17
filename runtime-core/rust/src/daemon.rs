//! The supervisor daemon.
//!
//! One process, started by the Android foreground service from `nativeLibraryDir`. It owns the
//! guest (ExecBackend), the L0 sshd, PortGate, the power state machine, the RAM watchdog and the
//! control socket. It is single-threaded (tokio current-thread runtime): no GC, no thread pool,
//! a few MiB of RSS.
//!
//! Control protocol: one JSON object per line over a Unix socket in a 0700 directory.
//! Request `{"id":1,"op":"net_set","mode":"Nat"}`, response `{"id":1,"ok":true,"result":...}`.
//! After `{"op":"subscribe"}` the connection also receives `{"event":"snapshot","data":...}`.
//! The Android glue reports platform facts (`android_*` ops) and applies the `android` section
//! of each snapshot (wake locks, mDNS registration, notification text).

use crate::agentlink::{AgentEndpoint, AgentLink};
use crate::backend::{self, ExecBackend, GuestProcess, Layout, ProotBackend};
use crate::config::CoreConfig;
use crate::logging::now_ms;
use crate::net::{self, AndroidNet, MeshStatus, NetPlan, PortRule};
use crate::portgate::PortGate;
use crate::power::{self, Effect, Event, Machine, TimerKind};
use crate::procfs::{self, Tree};
use crate::ram;
use crate::ssh::{self, HostExecEntry, PublicKey, SessionInfo, SessionRequest, SshEntry, SshPlan};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, HashMap, VecDeque};
use std::fs;
use std::io::Read;
use std::net::SocketAddr;
use std::os::unix::fs::PermissionsExt;
use std::path::PathBuf;
use std::process::Stdio;
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::{Duration, Instant};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::net::{UnixListener, UnixStream};
use tokio::sync::{mpsc, oneshot, watch};

#[path = "daemon_desktop.rs"]
mod units;
use units::{DesktopRuntime, Unit};

#[path = "daemon_vm.rs"]
mod vmrun;
use vmrun::{VmLinks, VmRuntime};

pub struct Options {
    pub root: PathBuf,
    pub native: PathBuf,
    pub data_dir: PathBuf,
    pub ext_dir: Option<PathBuf>,
    /// Abstract socket name for the adb-only debug channel (debuggable builds only).
    pub debug_socket: Option<String>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum GuestState {
    NotInstalled,
    Installing,
    Stopped,
    Starting,
    Running,
    Failed,
}

impl GuestState {
    fn name(self) -> &'static str {
        match self {
            GuestState::NotInstalled => "NotInstalled",
            GuestState::Installing => "Installing",
            GuestState::Stopped => "Stopped",
            GuestState::Starting => "Starting",
            GuestState::Running => "Running",
            GuestState::Failed => "Failed",
        }
    }
}

type AgentRequest = (String, oneshot::Sender<Option<String>>);

#[derive(Default)]
struct RamView {
    guest_rss_mb: u64,
    guest_pss_mb: Option<u64>,
    l0_rss_mb: u64,
    core_rss_mb: u64,
    available_mb: Option<u64>,
    top: Vec<Value>,
    throttle_cycles: u64,
    events: VecDeque<Value>,
}

/// Mutable state. Guarded by a std mutex that is never held across an await.
struct St {
    config: CoreConfig,
    machine: Machine,
    timer_gen: HashMap<TimerKind, u64>,
    timer_deadline: Option<(TimerKind, Instant)>,
    hold_locks: bool,
    /// Frozen by the power state machine (Laptop Sleep).
    frozen: bool,
    /// Frozen by a manual / test request.
    manual_frozen: bool,
    /// Currently inside the frozen part of a RAM throttle cycle.
    throttle_frozen: bool,
    last_freeze: Value,
    last_thaw: Value,
    screen_on: bool,
    signal_sources: BTreeMap<String, Value>,
    signal_log: VecDeque<Value>,
    power_history: VecDeque<Value>,
    android: AndroidNet,
    usb_connected: bool,
    android_status: Value,
    guest: GuestState,
    guest_detail: String,
    agent_pid: Option<i32>,
    /// `rust` (the GuestAgent) or `shell` (the Stage 1 placeholder).
    agent_kind: &'static str,
    guest_env: BTreeMap<String, String>,
    net_notes: Vec<String>,
    mdns: Option<net::MdnsAd>,
    resolv_conf: Option<String>,
    resolv_written_ms: u64,
    sshd_pid: Option<i32>,
    sshd_listen: Option<SocketAddr>,
    sshd_error: Option<String>,
    host_key_fp: String,
    keys: Vec<PublicKey>,
    sessions: Vec<SessionInfo>,
    connections: Vec<ssh::Connection>,
    ssh_log: VecDeque<String>,
    mesh: MeshStatus,
    ram: RamView,
    ram_level: ram::Level,
    guest_procs: usize,
    l0_procs: usize,
    cpuset: Value,
    tick: u64,
    desktop: DesktopRuntime,
    vm: VmRuntime,
    avf_android: crate::avf::AndroidFacts,
    avf_host: crate::avf::HostFacts,
    avf_history: crate::avf::History,
    /// What changed since the previous observation, found during this run.
    avf_change: Option<crate::avf::Change>,
}

pub struct Shared {
    layout: Layout,
    backend: ProotBackend,
    gate: PortGate,
    st: Mutex<St>,
    started: Instant,
    pid: i32,
    seq: watch::Sender<u64>,
    power_tx: mpsc::UnboundedSender<(Event, String)>,
    agent_tx: mpsc::Sender<AgentRequest>,
    /// Framed GuestAgent connection of the proot guest; set once at start-up.
    agent: std::sync::OnceLock<AgentLink>,
    agent_want: watch::Sender<bool>,
    guest_want: watch::Sender<bool>,
    sshd_want: watch::Sender<Option<SocketAddr>>,
    mesh_want: watch::Sender<bool>,
    x_want: watch::Sender<bool>,
    session_want: watch::Sender<bool>,
    code_want: watch::Sender<bool>,
    audio_want: watch::Sender<bool>,
    audio_restart: watch::Sender<u64>,
    x_restart: watch::Sender<u64>,
    session_restart: watch::Sender<u64>,
    code_restart: watch::Sender<u64>,
    /// Calls from the daemon to the Android glue (for work that needs the `:core` JVM process,
    /// such as the display core): events on the subscribed connection, answered by `glue_reply`.
    glue_tx: tokio::sync::broadcast::Sender<String>,
    glue_pending: Mutex<HashMap<u64, oneshot::Sender<Value>>>,
    glue_seq: std::sync::atomic::AtomicU64,
    /// The virtual machine's channels and GuestAgent links; set once at start-up.
    vm: std::sync::OnceLock<VmLinks>,
    shutdown: watch::Sender<bool>,
}

pub fn run(options: Options) -> i32 {
    let runtime = match tokio::runtime::Builder::new_current_thread().enable_all().build() {
        Ok(runtime) => runtime,
        Err(error) => {
            eprintln!("spatialvbox-core: cannot start runtime: {error}");
            return 1;
        }
    };
    match runtime.block_on(serve(options)) {
        Ok(()) => 0,
        Err(error) => {
            crate::log!("fatal: {error}");
            1
        }
    }
}

async fn serve(options: Options) -> Result<(), String> {
    let layout = Layout::new(&options.root, &options.native, &options.data_dir, options.ext_dir.as_deref())
        .map_err(|e| format!("layout: {e}"))?;
    layout.prepare().map_err(|e| format!("prepare {}: {e}", layout.root.display()))?;
    crate::logging::open_file(&layout.log_file());
    // SAFETY: getpid cannot fail.
    let pid = unsafe { libc::getpid() };
    crate::log!("spatialvbox-core {} starting, pid {pid}, root {}", crate::VERSION, layout.root.display());

    let config = CoreConfig::load(&layout.config_file());
    let machine = Machine::new(config.power.clone(), power::Inputs::default());
    let keys = ssh::parse_authorized_keys(&fs::read_to_string(layout.authorized_keys()).unwrap_or_default());
    let autostart = config.guest.autostart;

    let (seq, _) = watch::channel(0u64);
    let (power_tx, power_rx) = mpsc::unbounded_channel();
    let (agent_tx, agent_rx) = mpsc::channel(8);
    let (guest_want, guest_rx) = watch::channel(false);
    let (agent_want, agent_wanted) = watch::channel(false);
    let (sshd_want, sshd_rx) = watch::channel(None);
    let (mesh_want, mesh_rx) = watch::channel(false);
    let (x_want, x_rx) = watch::channel(false);
    let (session_want, session_rx) = watch::channel(false);
    let (code_want, code_rx) = watch::channel(false);
    let (x_restart, x_restart_rx) = watch::channel(0u64);
    let (session_restart, session_restart_rx) = watch::channel(0u64);
    let (code_restart, code_restart_rx) = watch::channel(0u64);
    let (audio_want, audio_rx) = watch::channel(false);
    let (audio_restart, audio_restart_rx) = watch::channel(0u64);
    let (shutdown, mut shutdown_rx) = watch::channel(false);

    let st = St {
        config,
        machine,
        timer_gen: HashMap::new(),
        timer_deadline: None,
        hold_locks: false,
        frozen: false,
        manual_frozen: false,
        throttle_frozen: false,
        last_freeze: Value::Null,
        last_thaw: Value::Null,
        screen_on: true,
        signal_sources: BTreeMap::new(),
        signal_log: VecDeque::new(),
        power_history: VecDeque::new(),
        android: AndroidNet::default(),
        usb_connected: false,
        android_status: json!({}),
        guest: GuestState::Stopped,
        guest_detail: String::new(),
        agent_pid: None,
        agent_kind: "none",
        guest_env: BTreeMap::new(),
        net_notes: Vec::new(),
        mdns: None,
        resolv_conf: None,
        resolv_written_ms: 0,
        sshd_pid: None,
        sshd_listen: None,
        sshd_error: None,
        host_key_fp: String::new(),
        keys,
        sessions: Vec::new(),
        connections: Vec::new(),
        ssh_log: VecDeque::new(),
        mesh: MeshStatus { state: "Off".into(), ..MeshStatus::default() },
        ram: RamView::default(),
        ram_level: ram::Level::Normal,
        guest_procs: 0,
        l0_procs: 0,
        cpuset: json!({}),
        tick: 0,
        desktop: DesktopRuntime::new(),
        vm: VmRuntime::new(),
        avf_android: crate::avf::AndroidFacts::default(),
        avf_host: crate::avf::HostFacts::default(),
        avf_history: crate::avf::History::load(&layout.root.join("avf-observer.json")),
        avf_change: None,
    };
    let shared = Arc::new(Shared {
        backend: ProotBackend::new(layout.clone()),
        layout,
        gate: PortGate::new(),
        st: Mutex::new(st),
        started: Instant::now(),
        pid,
        seq,
        power_tx,
        agent_tx,
        agent: std::sync::OnceLock::new(),
        agent_want,
        guest_want,
        sshd_want,
        mesh_want,
        x_want,
        session_want,
        code_want,
        audio_want,
        audio_restart,
        x_restart,
        session_restart,
        code_restart,
        glue_tx: tokio::sync::broadcast::channel(16).0,
        glue_pending: Mutex::new(HashMap::new()),
        glue_seq: std::sync::atomic::AtomicU64::new(1),
        vm: std::sync::OnceLock::new(),
        shutdown,
    });

    {
        let notify = shared.clone();
        let link = AgentLink::spawn(AgentEndpoint::Unix(shared.layout.agent_socket()), agent_wanted, move || notify.bump());
        let _ = shared.agent.set(link);
    }
    shared.prepare_rescue().await;
    let initial = shared.st().machine.initial_effects();
    for effect in initial {
        shared.apply_effect(effect).await;
    }

    // Private control socket: only this uid can reach it (0700 directory) and peers are verified.
    let socket_path = shared.layout.control_socket();
    let _ = fs::remove_file(&socket_path);
    let listener = UnixListener::bind(&socket_path).map_err(|e| format!("bind {}: {e}", socket_path.display()))?;
    let _ = fs::set_permissions(&socket_path, fs::Permissions::from_mode(0o600));
    tokio::spawn(accept_loop(shared.clone(), listener, Peer::Owner));
    if let Some(name) = &options.debug_socket {
        match bind_abstract(name) {
            Ok(listener) => {
                crate::log!("debug control socket @{name} enabled (adb shell only)");
                tokio::spawn(accept_loop(shared.clone(), listener, Peer::AdbShell));
            }
            Err(error) => crate::log!("debug control socket unavailable: {error}"),
        }
    }

    tokio::spawn(power_loop(shared.clone(), power_rx));
    tokio::spawn(guest_loop(shared.clone(), guest_rx, agent_rx));
    tokio::spawn(sshd_loop(shared.clone(), sshd_rx));
    tokio::spawn(mesh_loop(shared.clone(), mesh_rx));
    tokio::spawn(tick_loop(shared.clone()));
    tokio::spawn(units::unit_loop(shared.clone(), Unit::XServer, x_rx, x_restart_rx));
    tokio::spawn(units::unit_loop(shared.clone(), Unit::Session, session_rx, session_restart_rx));
    tokio::spawn(units::unit_loop(shared.clone(), Unit::CodeServer, code_rx, code_restart_rx));
    tokio::spawn(units::unit_loop(shared.clone(), Unit::Audio, audio_rx, audio_restart_rx));
    tokio::spawn(units::fb_handoff_loop(shared.clone()));

    vmrun::start(&shared);
    shared.apply_net();
    shared.refresh_gpu();
    shared.apply_desktop();
    shared.apply_vm();
    // AVF observer: what the device offers is probed on every start, without being asked.
    shared.avf_probe().await;
    if autostart {
        let _ = shared.guest_want.send(true);
    }

    // The daemon lives exactly as long as the service that started it: stdin is a pipe held by
    // the parent, so EOF means the parent is gone.
    let mut stdin = BufReader::new(tokio::io::stdin());
    let mut sink = String::new();
    loop {
        tokio::select! {
            read = stdin.read_line(&mut sink) => {
                if matches!(read, Ok(0) | Err(_)) {
                    crate::log!("parent closed stdin; shutting down");
                    break;
                }
                sink.clear();
            }
            _ = shutdown_rx.changed() => break,
        }
    }
    shared.stop_everything().await;
    let _ = fs::remove_file(&socket_path);
    Ok(())
}

#[cfg(any(target_os = "linux", target_os = "android"))]
fn bind_abstract(name: &str) -> Result<UnixListener, String> {
    #[cfg(target_os = "android")]
    use std::os::android::net::SocketAddrExt;
    #[cfg(target_os = "linux")]
    use std::os::linux::net::SocketAddrExt;
    let addr = std::os::unix::net::SocketAddr::from_abstract_name(name.as_bytes()).map_err(|e| e.to_string())?;
    let listener = std::os::unix::net::UnixListener::bind_addr(&addr).map_err(|e| e.to_string())?;
    listener.set_nonblocking(true).map_err(|e| e.to_string())?;
    UnixListener::from_std(listener).map_err(|e| e.to_string())
}

#[cfg(not(any(target_os = "linux", target_os = "android")))]
fn bind_abstract(_name: &str) -> Result<UnixListener, String> {
    Err("abstract sockets need Linux".into())
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Peer {
    /// Same uid, over the private socket: the Android glue and session entries.
    Owner,
    /// The adb shell, over the abstract debug socket.
    AdbShell,
}

async fn accept_loop(shared: Arc<Shared>, listener: UnixListener, peer: Peer) {
    // SAFETY: getuid cannot fail.
    let own_uid = unsafe { libc::getuid() };
    loop {
        let Ok((stream, _)) = listener.accept().await else {
            tokio::time::sleep(Duration::from_millis(100)).await;
            continue;
        };
        let uid = stream.peer_cred().map(|cred| cred.uid()).unwrap_or(u32::MAX);
        let allowed = match peer {
            Peer::Owner => uid == own_uid,
            // AID_SHELL (2000) or root.
            Peer::AdbShell => uid == 2000 || uid == 0,
        };
        if !allowed {
            crate::log!("control: rejected peer uid {uid}");
            continue;
        }
        tokio::spawn(connection(shared.clone(), stream));
    }
}

async fn connection(shared: Arc<Shared>, stream: UnixStream) {
    let (read, mut write) = stream.into_split();
    let mut lines = BufReader::new(read).lines();
    let mut seq = shared.seq.subscribe();
    let mut glue = shared.glue_tx.subscribe();
    let mut subscribed = false;
    loop {
        tokio::select! {
            line = lines.next_line() => {
                let Ok(Some(line)) = line else { break };
                if line.trim().is_empty() {
                    continue;
                }
                let request: Value = serde_json::from_str(&line).unwrap_or(Value::Null);
                let id = request.get("id").cloned().unwrap_or(Value::Null);
                let op = request.get("op").and_then(Value::as_str).unwrap_or("").to_string();
                let response = if op == "subscribe" {
                    subscribed = true;
                    seq.mark_changed();
                    json!({"id": id, "ok": true, "result": {}})
                } else {
                    match shared.handle(&op, &request).await {
                        Ok(result) => json!({"id": id, "ok": true, "result": result}),
                        Err(error) => json!({"id": id, "ok": false, "error": error}),
                    }
                };
                if write.write_all(format!("{response}\n").as_bytes()).await.is_err() {
                    break;
                }
            }
            call = glue.recv(), if subscribed => {
                // A lagging receiver only loses calls, whose callers time out.
                if let Ok(line) = call {
                    if write.write_all(line.as_bytes()).await.is_err() {
                        break;
                    }
                }
            }
            changed = seq.changed(), if subscribed => {
                if changed.is_err() {
                    break;
                }
                let event = json!({"event": "snapshot", "data": shared.snapshot()});
                if write.write_all(format!("{event}\n").as_bytes()).await.is_err() {
                    break;
                }
                // Coalesce bursts of changes; consumers throttle further for display.
                tokio::time::sleep(Duration::from_millis(50)).await;
            }
        }
    }
}

fn push_capped<T>(queue: &mut VecDeque<T>, item: T, cap: usize) {
    queue.push_back(item);
    while queue.len() > cap {
        queue.pop_front();
    }
}

fn mb(kb: u64) -> u64 {
    kb / 1024
}

impl Shared {
    fn st(&self) -> MutexGuard<'_, St> {
        self.st.lock().unwrap()
    }

    /// Tells subscribers that the snapshot changed.
    fn bump(&self) {
        self.seq.send_modify(|seq| *seq += 1);
    }

    fn save_config(&self) {
        let config = self.st().config.clone();
        if let Err(error) = config.save(&self.layout.config_file()) {
            crate::log!("config: save failed: {error}");
        }
    }

    fn power_post(&self, event: Event, cause: impl Into<String>) {
        let _ = self.power_tx.send((event, cause.into()));
    }

    // ---- power ----------------------------------------------------------------------------

    async fn apply_effect(self: &Arc<Self>, effect: Effect) {
        match effect {
            Effect::StartTimer(kind, ms) => {
                let generation = {
                    let mut st = self.st();
                    let generation = st.timer_gen.entry(kind).or_insert(0);
                    *generation += 1;
                    let generation = *generation;
                    st.timer_deadline = Some((kind, Instant::now() + Duration::from_millis(ms)));
                    generation
                };
                let shared = self.clone();
                tokio::spawn(async move {
                    tokio::time::sleep(Duration::from_millis(ms)).await;
                    if shared.st().timer_gen.get(&kind) == Some(&generation) {
                        shared.power_post(Event::Timer(kind), format!("{kind:?} timer expired"));
                    }
                });
            }
            Effect::CancelTimer(kind) => {
                let mut st = self.st();
                *st.timer_gen.entry(kind).or_insert(0) += 1;
                if st.timer_deadline.map(|(armed, _)| armed == kind).unwrap_or(false) {
                    st.timer_deadline = None;
                }
            }
            Effect::HoldLocks(hold) => self.st().hold_locks = hold,
            Effect::SyncGuest => {
                let start = Instant::now();
                // The guest prepares first (a VM guest flushes its own file systems; under
                // proot this is the same kernel and the call below would do), then the host.
                let guest = match self.agent.get() {
                    Some(link) if link.connected() => link.call(svbox_guest_agent::proto::Request::PrepareSuspend { reason: "laptop sleep".into() }, Duration::from_secs(3)).await.ok(),
                    _ => None,
                };
                // SAFETY: sync has no preconditions.
                unsafe { libc::sync() };
                crate::log!("power: sync took {} ms (guest agent: {:?})", start.elapsed().as_millis(), guest);
            }
            Effect::FreezeGuest => {
                // A virtual machine is paused by stopping its vCPUs (the guest was told to
                // prepare by SyncGuest); the processes around it are then frozen like any other.
                if self.st().vm.state == "Running" {
                    if let Err(error) = self.vm_pause().await {
                        crate::log!("power: cannot pause the VM: {error}");
                    }
                }
                let report = procfs::freeze(self.pid).await;
                crate::log!(
                    "power: froze guest: {} tracers, {} tracees, {} us, not frozen {:?}",
                    report.tracers, report.tracees, report.elapsed_us, report.not_frozen
                );
                let mut st = self.st();
                st.frozen = true;
                st.throttle_frozen = false;
                st.last_freeze = json!({"t_ms": now_ms(), "report": report});
            }
            Effect::ThawGuest => {
                let result = self.thaw_and_measure().await;
                crate::log!("power: thawed guest: {result}");
                if self.st().vm.state == "Paused" {
                    match self.vm_resume().await {
                        Ok(resumed) => crate::log!("power: resumed the VM: {resumed}"),
                        Err(error) => crate::log!("power: cannot resume the VM: {error}"),
                    }
                }
                let mut st = self.st();
                st.frozen = false;
                st.manual_frozen = false;
                st.last_thaw = result;
            }
        }
    }

    /// SIGCONT the guest and measure how long it takes until the guest agent answers again.
    async fn thaw_and_measure(self: &Arc<Self>) -> Value {
        let start = Instant::now();
        let report = procfs::thaw(self.pid).await;
        let signal_us = report.elapsed_us;
        let responded = self.agent_request("ping resume", Duration::from_secs(3)).await.is_some();
        let response_us = start.elapsed().as_micros() as u64;
        json!({
            "t_ms": now_ms(),
            "report": report,
            "signal_us": signal_us,
            "guest_responded": responded,
            "resume_latency_ms": if responded { json!(response_us as f64 / 1000.0) } else { Value::Null },
        })
    }

    /// Sends one line to the guest agent and waits for its one-line reply.
    async fn agent_request(&self, line: &str, limit: Duration) -> Option<String> {
        let (tx, rx) = oneshot::channel();
        self.agent_tx.try_send((line.to_string(), tx)).ok()?;
        tokio::time::timeout(limit, rx).await.ok()?.ok()?
    }

    fn screen_report(&self, on: bool, source: &str) {
        let now = now_ms();
        let mut st = self.st();
        st.signal_sources.insert(source.to_string(), json!({"screen_on": on, "t_ms": now}));
        if on != st.screen_on {
            st.screen_on = on;
            let entry = json!({"t_ms": now, "screen_on": on, "first_source": source, "confirmed_after_ms": {}});
            push_capped(&mut st.signal_log, entry, 16);
            drop(st);
            crate::log!("power: screen {} first reported by {source}", if on { "ON" } else { "OFF" });
            self.power_post(Event::Screen(on), format!("screen {} ({source})", if on { "on" } else { "off" }));
        } else if let Some(last) = st.signal_log.back_mut() {
            // Another source confirming the same transition: record how late it was.
            let first = last["first_source"].as_str().unwrap_or("") == source;
            if last["screen_on"] == json!(on) && !first && last["confirmed_after_ms"].get(source).is_none() {
                let lag = now.saturating_sub(last["t_ms"].as_u64().unwrap_or(now));
                last["confirmed_after_ms"][source] = json!(lag);
                drop(st);
                crate::log!("power: screen {} confirmed by {source} after {lag} ms", if on { "ON" } else { "OFF" });
            }
        }
    }

    // ---- network --------------------------------------------------------------------------

    /// Recomputes the network plan and applies it: PortGate listeners, sshd, mDNS request,
    /// guest DNS and proxy environment, mesh.
    fn apply_net(&self) {
        let plan: NetPlan = {
            let mut st = self.st();
            let mut plan = net::plan(&st.config.net, &st.android);
            // SshEntry: with a running VM and the PortForward entry, the SSH port leads to the
            // VM's own sshd.
            let entry = crate::vm::apply_ssh_entry(&mut plan, &st.config.vm, st.vm.alive(), &self.layout);
            st.vm.ssh_entry = entry;
            plan
        };
        self.gate.apply(plan.listeners.clone());
        self.sshd_want.send_if_modified(|current| {
            let changed = *current != plan.sshd_listen;
            *current = plan.sshd_listen;
            changed
        });
        self.mesh_want.send_if_modified(|current| {
            let changed = *current != plan.mesh;
            *current = plan.mesh;
            changed
        });
        let rootfs = self.layout.rootfs();
        let installed = self.backend.ready().is_ok();
        let mut wrote_resolv = false;
        if installed {
            if let Some(content) = &plan.resolv_conf {
                match backend::write_if_changed(&rootfs.join("etc/resolv.conf"), content) {
                    Ok(changed) => wrote_resolv = changed,
                    Err(error) => crate::log!("net: cannot write resolv.conf: {error}"),
                }
            }
            let profile = net::profile_script(&plan.guest_env);
            if let Err(error) = backend::write_if_changed(&rootfs.join("etc/profile.d/spatialvbox-net.sh"), &profile) {
                crate::log!("net: cannot write profile script: {error}");
            }
        }
        // The mode as a file the guest reads live (/run/svbox/net-mode): a running game's HUD
        // shows the switch to `none` of the offline proof, which its environment cannot.
        if let Some(mode) = plan.guest_env.get("SVBOX_NET_MODE") {
            let _ = std::fs::create_dir_all(self.layout.display_dir());
            let _ = backend::write_if_changed(&self.layout.display_dir().join("net-mode"), &format!("{mode}\n"));
        }
        // Synthesize `/proc/net/route` for PRoot guests (Wine/Proton `nsiproxy.so` reads it to
        // determine default-gateway online state; Android keeps default routes in policy tables
        // rather than table `main`).
        {
            let _ = std::fs::create_dir_all(self.layout.display_dir());
            let kernel_route = fs::read_to_string("/proc/net/route").unwrap_or_default();
            let android = self.st().android.clone();
            let content = net::proc_net_route(&android, plan.mode != net::NetMode::None, &kernel_route);
            let _ = backend::write_if_changed(&self.layout.display_dir().join("proc-net-route"), &content);
        }
        if wrote_resolv {
            crate::log!("net: dnsSync wrote guest resolv.conf: {:?}", plan.resolv_conf.as_deref().unwrap_or(""));
        }
        let mut st = self.st();
        st.mdns = plan.mdns;
        st.guest_env = plan.guest_env;
        st.net_notes = plan.notes;
        if wrote_resolv {
            st.resolv_written_ms = now_ms();
        }
        if installed {
            st.resolv_conf = fs::read_to_string(rootfs.join("etc/resolv.conf")).ok();
        }
        drop(st);
        self.bump();
    }

    // ---- guest ----------------------------------------------------------------------------

    fn set_guest(&self, state: GuestState, detail: impl Into<String>) {
        let detail = detail.into();
        crate::log!("guest: {} {}", state.name(), detail);
        let mut st = self.st();
        st.guest = state;
        st.guest_detail = detail;
        if state != GuestState::Running {
            st.agent_pid = None;
        }
        drop(st);
        self.bump();
    }

    /// Why a session cannot run inside the guest right now, if it cannot.
    fn guest_unavailable(&self) -> Option<String> {
        if let Err(reason) = self.backend.ready() {
            return Some(reason);
        }
        let st = self.st();
        match st.guest {
            GuestState::Running => None,
            other => Some(format!("guest is {}", other.name().to_lowercase())),
        }
    }

    /// Unpacks the pinned Ubuntu base tarball with the host `tar` running under proot, so hard
    /// links become link2symlink entries. User data lives outside the rootfs and is untouched.
    async fn install_rootfs(&self) -> Result<(), String> {
        let tarball = self
            .backend
            .tarball_candidates()
            .into_iter()
            .find(|path| path.is_file())
            .ok_or("no rootfs tarball found; run tools/stage1/push-rootfs.sh")?;
        let digest = {
            let path = tarball.clone();
            sha256_file(&path).map_err(|e| format!("cannot read {}: {e}", path.display()))?
        };
        if digest != backend::UBUNTU_ROOTFS_SHA256 {
            return Err(format!("{} has SHA256 {digest}, expected the pinned {}", tarball.display(), backend::UBUNTU_ROOTFS_SHA256));
        }
        let rootfs = self.layout.rootfs();
        let _ = fs::remove_file(self.layout.rootfs_stamp());
        if rootfs.exists() {
            if fs::remove_dir_all(&rootfs).is_err() {
                // Unpacked trees can contain directories without owner write permission.
                let _ = tokio::process::Command::new("/system/bin/chmod").args(["-R", "u+rwx"]).arg(&rootfs).status().await;
                fs::remove_dir_all(&rootfs).map_err(|e| format!("cannot remove old rootfs: {e}"))?;
            }
        }
        fs::create_dir_all(rootfs.join(".l2s")).map_err(|e| e.to_string())?;
        let start = Instant::now();
        let spec = self.backend.host_command(&[
            "/system/bin/tar".into(),
            "-xzf".into(),
            tarball.to_string_lossy().into_owned(),
            "-C".into(),
            rootfs.to_string_lossy().into_owned(),
            "--exclude=./dev/*".into(),
            "--exclude=dev/*".into(),
        ]);
        let output = tokio::time::timeout(Duration::from_secs(600), spec.to_command().stdin(Stdio::null()).output())
            .await
            .map_err(|_| "rootfs extraction timed out".to_string())?
            .map_err(|e| format!("cannot run tar under proot: {e}"))?;
        // tar exits non-zero for the device nodes it may not create; judge by the result.
        if !rootfs.join("usr/bin/env").exists() {
            let tail: String = String::from_utf8_lossy(&output.stderr).lines().rev().take(3).collect::<Vec<_>>().join(" | ");
            return Err(format!("rootfs extraction failed ({}): {tail}", output.status));
        }
        fs::write(self.layout.rootfs_stamp(), self.backend.stamp_text(&tarball, &digest)).map_err(|e| e.to_string())?;
        crate::log!("guest: rootfs installed from {} in {} ms", tarball.display(), start.elapsed().as_millis());
        Ok(())
    }

    /// Runs a shell command inside the guest and returns (exit code, combined output).
    async fn guest_exec(&self, script: &str, limit: Duration) -> Result<(Option<i32>, String), String> {
        self.guest_exec_with(script, limit, self.guest_env_all()).await
    }

    /// Same, with an explicit environment (used to probe a GPU rung that is not in effect).
    async fn guest_exec_with(&self, script: &str, limit: Duration, env: BTreeMap<String, String>) -> Result<(Option<i32>, String), String> {
        if let Err(reason) = self.backend.ready() {
            return Err(reason);
        }
        let process = GuestProcess {
            argv: vec!["/bin/sh".into(), "-c".into(), format!("exec 2>&1\n{script}")],
            env,
            ..GuestProcess::default()
        };
        let mut command = self.backend.guest_command(&process).to_command();
        command.stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::piped()).kill_on_drop(true);
        let child = command.spawn().map_err(|e| format!("cannot start proot: {e}"))?;
        match tokio::time::timeout(limit, child.wait_with_output()).await {
            Ok(Ok(output)) => {
                let mut text = String::from_utf8_lossy(&output.stdout).into_owned();
                text.push_str(&String::from_utf8_lossy(&output.stderr));
                text.truncate(64 * 1024);
                Ok((output.status.code(), text))
            }
            Ok(Err(error)) => Err(error.to_string()),
            Err(_) => Err(format!("timed out after {} ms", limit.as_millis())),
        }
    }

    /// Applet links for the rescue shell: `<root>/rescue/bin/<applet> -> libbusybox.so`.
    async fn prepare_rescue(&self) {
        let busybox = self.layout.tool("libbusybox.so");
        let stamp = self.layout.rescue_bin().join(".target");
        if fs::read_to_string(&stamp).map(|s| s == busybox.to_string_lossy()).unwrap_or(false) {
            return;
        }
        let output = tokio::process::Command::new(&busybox)
            .arg0("busybox")
            .arg("--list")
            .env("LD_LIBRARY_PATH", &self.layout.native)
            .stdin(Stdio::null())
            .output()
            .await;
        let Ok(output) = output else {
            crate::log!("rescue: busybox is not runnable; rescue shell will lack applets");
            return;
        };
        let mut count = 0;
        for applet in String::from_utf8_lossy(&output.stdout).lines().filter(|name| !name.is_empty() && !name.contains('/')) {
            if backend::relink(&busybox, &self.layout.rescue_bin().join(applet)).is_ok() {
                count += 1;
            }
        }
        let _ = backend::relink(&busybox, &self.layout.rescue_bin().join("busybox"));
        let _ = backend::relink(&self.layout.core_binary(), &self.layout.rescue_bin().join("svbox"));
        let _ = fs::write(&stamp, busybox.to_string_lossy().as_bytes());
        crate::log!("rescue: linked {count} busybox applets");
    }

    // ---- ssh ------------------------------------------------------------------------------

    fn l0_env(&self) -> BTreeMap<String, String> {
        ssh::rescue_env(&self.layout)
    }

    async fn prepare_sshd(&self, listen: SocketAddr) -> Result<(), String> {
        let key = self.layout.host_key();
        if !key.exists() {
            let status = tokio::process::Command::new(self.layout.tool("libssh-keygen.so"))
                .args(["-q", "-t", "ed25519", "-N", "", "-C", "spatialvbox-host", "-f"])
                .arg(&key)
                .env_clear()
                .envs(self.l0_env())
                .stdin(Stdio::null())
                .status()
                .await
                .map_err(|e| format!("cannot run ssh-keygen: {e}"))?;
            if !status.success() || !key.exists() {
                return Err(format!("ssh-keygen failed: {status}"));
            }
            crate::log!("ssh: generated host key {}", key.display());
        }
        let public = fs::read_to_string(key.with_extension("pub")).unwrap_or_default();
        self.st().host_key_fp = ssh::parse_public_key(&public).map(|k| k.fingerprint).unwrap_or_default();
        self.write_keys();
        match HostExecEntry.plan(&self.layout, listen) {
            SshPlan::RunSshd { config } => fs::write(self.layout.sshd_config(), config).map_err(|e| e.to_string()),
            SshPlan::Forward { .. } => Err("HostExec entry cannot forward".into()),
        }
    }

    fn write_keys(&self) {
        let text = ssh::render_authorized_keys(&self.st().keys);
        let path = self.layout.authorized_keys();
        if fs::write(&path, text).is_ok() {
            let _ = fs::set_permissions(&path, fs::Permissions::from_mode(0o600));
        }
    }

    fn ssh_log(&self, line: String) {
        crate::log!("sshd: {line}");
        push_capped(&mut self.st().ssh_log, format!("{} {line}", now_ms()), 60);
    }

    async fn session_open(&self, request: &Value) -> Result<Value, String> {
        let session: SessionRequest = serde_json::from_value(request.clone()).map_err(|e| e.to_string())?;
        let unavailable = self.guest_unavailable();
        let env = self.guest_env_all();
        let plan = ssh::plan_session(&self.layout, &self.backend, unavailable.as_deref(), &env, &session);
        let client: Vec<&str> = session.connection.split_whitespace().collect();
        let info = SessionInfo {
            pid: session.pid,
            target: plan.target,
            kind: plan.kind,
            command: session.command.clone().unwrap_or_default().chars().take(160).collect(),
            tty: session.tty.clone(),
            started_ms: now_ms(),
            client: if client.len() >= 2 { format!("{}:{}", client[0], client[1]) } else { String::new() },
        };
        crate::log!("ssh: session pid {} {:?}/{:?} from {}", info.pid, info.target, info.kind, info.client);
        {
            let mut st = self.st();
            st.sessions.retain(|existing| existing.pid != info.pid);
            st.sessions.push(info);
        }
        // Count the connection now instead of at the next tick. If the guest is asleep this is
        // what wakes it (the power loop thaws on the first SSH connection), and the session is
        // held back until the guest is running again so it never starts next to frozen peers.
        self.refresh_processes();
        for _ in 0..300 {
            let frozen = self.st().frozen;
            if !frozen {
                break;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        self.bump();
        Ok(json!({"command": plan.command, "banner": plan.banner}))
    }

    /// Closes one SSH connection: its monitor and everything below it.
    async fn ssh_kick(&self, monitor: i32) -> Result<Value, String> {
        let known = self.st().connections.iter().any(|connection| connection.pid == monitor);
        if !known {
            return Err(format!("no SSH connection with pid {monitor}"));
        }
        let tree = Tree::scan();
        let mut pids = vec![monitor];
        pids.extend(tree.descendants(monitor));
        procfs::terminate(&pids).await;
        crate::log!("ssh: kicked connection {monitor} ({} processes)", pids.len());
        self.refresh_processes();
        Ok(json!({"killed": pids.len()}))
    }

    // ---- periodic -------------------------------------------------------------------------

    /// Rescans the process tree: sessions, connections, memory, cpuset.
    fn refresh_processes(&self) {
        let tree = Tree::scan();
        let below = tree.descendants(self.pid);
        let guest = procfs::guest_set(&tree, self.pid);
        let guest_pids: Vec<i32> = guest.all().collect();
        let rss = |pid: &i32| tree.procs.get(pid).map(|p| p.rss_kb).unwrap_or(0);
        let guest_rss_kb: u64 = guest_pids.iter().map(rss).sum();
        let l0_rss_kb: u64 = below.iter().filter(|pid| !guest_pids.contains(pid)).map(rss).sum();
        let core_rss_kb = rss(&self.pid);

        let mut st = self.st();
        st.tick += 1;
        // PSS walks page tables (`smaps_rollup` takes mmap_lock across all VMAs). Large 64-bit
        // Wine/FEX games hold 10k+ VMAs, so sample PSS every 30 s in Game Mode instead of 3 s.
        let frozen = st.frozen || st.manual_frozen;
        let pss_interval = if st.config.game.active { 30 } else { 3 };
        let want_pss = !frozen && (st.tick % pss_interval == 1 || st.ram.guest_pss_mb.is_none());
        let sshd_pid = st.sshd_pid;
        drop(st);

        let pss_mb = want_pss.then(|| mb(guest_pids.iter().map(|pid| procfs::pss_kb(*pid).unwrap_or_else(|| rss(pid))).sum()));
        let mut top: Vec<(i32, u64)> = guest_pids.iter().map(|pid| (*pid, rss(pid))).collect();
        top.sort_by(|a, b| b.1.cmp(&a.1));
        let top: Vec<Value> = top
            .iter()
            .take(3)
            .map(|(pid, kb)| {
                // Show the program by its file name; nativeLibraryDir paths are long and opaque.
                let mut words = procfs::cmdline(*pid).into_iter().take(3).collect::<Vec<_>>();
                if let Some(program) = words.first_mut() {
                    *program = program.rsplit('/').next().unwrap_or("").to_string();
                }
                let name = words.join(" ");
                json!({"pid": pid, "rss_mb": mb(*kb), "name": name.chars().take(80).collect::<String>()})
            })
            .collect();
        let (core_group, core_cpus) = procfs::cpuset(self.pid);
        let guest_cpus = guest.tracees.first().map(|pid| procfs::cpuset(*pid));

        let mut st = self.st();
        st.sessions.retain(|session| tree.procs.contains_key(&session.pid));
        let connections = sshd_pid.map(|pid| ssh::connections(&tree, pid, &st.sessions)).unwrap_or_default();
        let count = connections.len() as u32;
        let changed = count != st.machine.inputs().ssh_sessions;
        st.connections = connections;
        st.guest_procs = guest_pids.len();
        st.l0_procs = below.len() - guest_pids.len();
        st.ram.guest_rss_mb = mb(guest_rss_kb);
        if let Some(pss) = pss_mb {
            st.ram.guest_pss_mb = Some(pss);
        }
        if guest_pids.is_empty() {
            st.ram.guest_pss_mb = Some(0);
        }
        st.ram.l0_rss_mb = mb(l0_rss_kb);
        st.ram.core_rss_mb = mb(core_rss_kb);
        st.ram.available_mb = procfs::mem_available_kb().map(mb);
        st.ram.top = top;
        st.cpuset = json!({
            "core_cgroup": core_group,
            "core_cpus": core_cpus,
            "guest_cgroup": guest_cpus.as_ref().map(|c| c.0.clone()),
            "guest_cpus": guest_cpus.as_ref().map(|c| c.1.clone()),
            "expected_cpus": "0-5",
            "ok": core_cpus == "0-5" || core_cpus == "0-3",
        });
        drop(st);
        if changed {
            self.power_post(Event::SshSessions(count), format!("{count} SSH connection(s)"));
        }
    }

    /// RAM watchdog step: evaluate the level and run one throttle cycle when needed.
    async fn ram_watchdog(self: &Arc<Self>) {
        let (level, previous, limits, guest_mb, available_mb, top_pid, busy) = {
            let mut st = self.st();
            let guest_mb = st.ram.guest_pss_mb.unwrap_or(0).max(if st.ram.guest_pss_mb.is_none() { st.ram.guest_rss_mb } else { 0 });
            let sample = ram::Sample { guest_mb, available_mb: st.ram.available_mb };
            let previous = st.ram_level;
            let level = ram::evaluate(&st.config.ram, sample, previous);
            st.ram_level = level;
            let top_pid = st.ram.top.first().and_then(|top| top["pid"].as_i64()).map(|pid| pid as i32);
            (level, previous, st.config.ram, guest_mb, st.ram.available_mb, top_pid, st.frozen || st.manual_frozen || st.throttle_frozen)
        };
        if level != previous {
            crate::log!(
                "ram: level {previous:?} -> {level:?} (guest {guest_mb} MB, avail {:?} MB, soft {} MB, hard {} MB, min_avail {} MB)",
                available_mb,
                limits.soft_mb,
                limits.hard_mb,
                limits.min_available_mb
            );
            let mut st = self.st();
            let entry = json!({"t_ms": now_ms(), "from": format!("{previous:?}"), "to": format!("{level:?}"), "guest_mb": guest_mb});
            push_capped(&mut st.ram.events, entry, 20);
        }
        if level >= ram::Level::Warn && previous == ram::Level::Normal {
            // Make the largest guest process the preferred low-memory-killer victim, so memory
            // pressure never takes the core or sshd first.
            if let Some(pid) = top_pid {
                let _ = fs::write(format!("/proc/{pid}/oom_score_adj"), "900");
            }
        }
        if level == ram::Level::Throttle && !busy {
            let freeze_ms = ram::throttle_freeze_ms(&limits);
            procfs::freeze(self.pid).await;
            {
                let mut st = self.st();
                st.throttle_frozen = true;
                st.ram.throttle_cycles += 1;
            }
            let shared = self.clone();
            tokio::spawn(async move {
                tokio::time::sleep(Duration::from_millis(freeze_ms)).await;
                let resume = {
                    let mut st = shared.st();
                    let resume = st.throttle_frozen && !st.frozen && !st.manual_frozen;
                    st.throttle_frozen = false;
                    resume
                };
                if resume {
                    procfs::thaw(shared.pid).await;
                }
            });
        }
    }

    async fn stop_everything(&self) {
        crate::log!("stopping: thawing and terminating all children");
        procfs::thaw(self.pid).await;
        let tree = Tree::scan();
        procfs::terminate(&tree.descendants(self.pid)).await;
    }

    // ---- migration -------------------------------------------------------------------------

    /// Directory new bundles are written to: app-specific external storage when there is one
    /// (so `adb pull` can fetch them), else the core's own directory.
    fn migrate_dir(&self) -> PathBuf {
        self.layout.ext_dir.clone().unwrap_or_else(|| self.layout.root.clone()).join("migrate")
    }

    /// Writes a migration bundle. The system is described by asking the guest; the data is read
    /// from the two host directories behind /home and /workspace, and from nowhere else.
    async fn migrate_export(self: &Arc<Self>, out: Option<&str>) -> Result<Value, String> {
        let out = out.map(PathBuf::from).unwrap_or_else(|| self.migrate_dir().join(format!("bundle-{}", now_ms() / 1000)));
        let (_, listing) = self.guest_exec(crate::migrate::SYSTEM_LISTING_SCRIPT, Duration::from_secs(60)).await?;
        let (packages, extras) = crate::migrate::parse_system_listing(&listing);
        let facts = {
            let st = self.st();
            crate::migrate::SystemFacts {
                source: crate::migrate::Source {
                    backend: self.backend.name().to_string(),
                    guest_os: self.backend.guest_description().unwrap_or_default(),
                    arch: std::env::consts::ARCH.to_string(),
                    app_version: crate::VERSION.to_string(),
                    rootfs_stamp: self.backend.stamp().unwrap_or_default().lines().take(2).collect::<Vec<_>>().join("; "),
                },
                packages,
                extras,
                settings: json!(st.config),
                ssh_key_fingerprints: st.keys.iter().map(|key| key.fingerprint.clone()).collect(),
                root_home: Some(self.layout.userdata("root")),
            }
        };
        let (home, workspace) = (self.layout.userdata("home"), self.layout.userdata("workspace"));
        let target = out.clone();
        let start = Instant::now();
        let manifest = tokio::task::spawn_blocking(move || crate::migrate::export(&home, &workspace, &target, &facts, now_ms())).await.map_err(|e| e.to_string())??;
        crate::log!(
            "migrate: exported {} files ({} bytes) and {} manual packages to {} in {} ms",
            manifest.userdata.files, manifest.userdata.content_bytes, manifest.packages.manual.len(), out.display(), start.elapsed().as_millis()
        );
        Ok(json!({
            "bundle": out,
            "ms": start.elapsed().as_millis() as u64,
            "manual_packages": manifest.packages.manual.len(),
            "extras": manifest.extras.len(),
            "dotfiles": manifest.dotfiles.len(),
            "userdata": manifest.userdata,
        }))
    }

    // ---- AVF observer ----------------------------------------------------------------------

    fn avf_file(&self) -> PathBuf {
        self.layout.root.join("avf-observer.json")
    }

    /// Reads the device nodes and properties again and re-evaluates.
    async fn avf_probe(self: &Arc<Self>) {
        let host = tokio::task::spawn_blocking(|| crate::avf::probe_host(&crate::avf::getprop)).await.unwrap_or_default();
        self.st().avf_host = host;
        self.avf_evaluate();
    }

    /// Compares the current verdict with the one recorded on the previous start. Nothing is
    /// recorded before the Android side has reported: half the facts would look like a loss.
    fn avf_evaluate(&self) {
        let mut st = self.st();
        if !st.avf_android.reported {
            return;
        }
        let assessment = crate::avf::assess(&st.avf_android, &st.avf_host);
        let (android, host) = (st.avf_android.clone(), st.avf_host.clone());
        let change = crate::avf::observe(&mut st.avf_history, &assessment, &android, &host, now_ms());
        if let Some(change) = change {
            crate::log!("avf: {}", change.summary);
            st.avf_change = Some(change);
        }
        let history = st.avf_history.clone();
        drop(st);
        crate::log!("avf: {} (hypervisor '{}', backend unlocked: {})", assessment.label, assessment.hypervisor, assessment.backend_unlocked);
        if let Err(error) = history.save(&self.avf_file()) {
            crate::log!("avf: cannot save the observer history: {error}");
        }
        self.bump();
    }

    fn avf_snapshot(&self, st: &St) -> Value {
        json!({
            "assessment": crate::avf::assess(&st.avf_android, &st.avf_host),
            "android": st.avf_android,
            "host": st.avf_host,
            "history": st.avf_history,
            "change": st.avf_change,
        })
    }

    // ---- snapshot -------------------------------------------------------------------------

    pub fn snapshot(&self) -> Value {
        let gate = self.gate.status();
        let st = self.st();
        let machine = &st.machine;
        let inputs = machine.inputs();
        let power_config = machine.config();
        let state = machine.state();
        let timer = st.timer_deadline.map(|(kind, deadline)| {
            json!({"kind": format!("{kind:?}"), "remaining_ms": deadline.saturating_duration_since(Instant::now()).as_millis() as u64})
        });
        let connections = st.connections.len();
        let notification = match state {
            power::State::LaptopSleep => "Sleeping · Linux frozen".to_string(),
            _ => format!("{} · {} · {} SSH", st.guest.name(), state.name(), connections),
        };
        let (desktop, gpu) = self.desktop_snapshot(&st);
        let usb_ports: Vec<u16> = std::iter::once(st.config.net.ssh_port)
            .chain(st.config.net.rules.iter().filter(|rule| rule.enabled).map(|rule| rule.port))
            .collect::<std::collections::BTreeSet<_>>()
            .into_iter()
            .collect();
        json!({
            "seq": *self.seq.borrow(),
            "version": crate::VERSION,
            "t_ms": now_ms(),
            "uptime_ms": self.started.elapsed().as_millis() as u64,
            "pid": self.pid,
            "runtime": {
                "backend": self.backend.name(),
                "capabilities": self.backend.capabilities(),
                "guest_state": st.guest.name(),
                "guest_detail": st.guest_detail,
                "guest_os": self.backend.guest_description(),
                "rootfs": self.layout.rootfs(),
                "rootfs_stamp": self.backend.stamp(),
                "agent_pid": st.agent_pid,
                "agent_kind": st.agent_kind,
                "frozen": st.frozen || st.manual_frozen,
                "guest_procs": st.guest_procs,
                "l0_procs": st.l0_procs,
                "cpuset": st.cpuset,
            },
            "ram": {
                "guest_rss_mb": st.ram.guest_rss_mb,
                "guest_pss_mb": st.ram.guest_pss_mb,
                "l0_rss_mb": st.ram.l0_rss_mb,
                "core_rss_mb": st.ram.core_rss_mb,
                "mem_available_mb": st.ram.available_mb,
                "limits": st.config.ram,
                "level": format!("{:?}", st.ram_level),
                "throttle_cycles": st.ram.throttle_cycles,
                "top": st.ram.top,
                "events": st.ram.events,
            },
            "power": {
                "state": state.name(),
                "reason": state.reason(),
                "config": power_config,
                "effective_stay_awake": machine.effective_stay_awake(),
                "inputs": inputs,
                "timer": timer,
                "last_freeze": st.last_freeze,
                "last_thaw": st.last_thaw,
                "signal_sources": st.signal_sources,
                "signal_log": st.signal_log,
                "history": st.power_history,
            },
            "net": {
                "config": st.config.net,
                "notes": st.net_notes,
                "android": st.android,
                "vpn_active": st.android.vpn_active(),
                "lan_addresses": st.android.lan_addresses(),
                "gate": gate,
                "mdns": st.mdns,
                "resolv_conf": st.resolv_conf,
                "resolv_written_ms": st.resolv_written_ms,
                "guest_env": st.guest_env,
                "mesh": st.mesh,
                "usb": {"connected": st.usb_connected, "ports": usb_ports},
            },
            "ssh": {
                "entry": st.vm.ssh_entry,
                "running": st.sshd_pid.is_some(),
                "pid": st.sshd_pid,
                "listen": st.sshd_listen.map(|addr| addr.to_string()),
                "error": st.sshd_error,
                "port": st.config.net.ssh_port,
                "host_key_fingerprint": st.host_key_fp,
                "keys": st.keys,
                "connections": st.connections,
                "log": st.ssh_log,
            },
            "agent": self.agent.get().map(|link| json!({"kind": st.agent_kind, "pid": st.agent_pid, "link": &*link.status.lock().unwrap()})),
            "desktop": desktop,
            "gpu": gpu,
            "game": self.game_snapshot(&st),
            "avf": self.avf_snapshot(&st),
            "vm": self.vm_snapshot(&st, &gate),
            "android": {
                "hold_wake_lock": st.hold_locks,
                "hold_wifi_lock": st.hold_locks,
                "mdns": st.mdns,
                "notification": notification,
                "status": st.android_status,
            },
        })
    }

    // ---- control operations ---------------------------------------------------------------

    async fn handle(self: &Arc<Self>, op: &str, request: &Value) -> Result<Value, String> {
        let flag = |name: &str| request.get(name).and_then(Value::as_bool);
        let number = |name: &str| request.get(name).and_then(Value::as_u64);
        let text = |name: &str| request.get(name).and_then(Value::as_str);
        match op {
            "ping" => Ok(json!({"pong": true, "pid": self.pid, "version": crate::VERSION})),
            "snapshot" => Ok(self.snapshot()),

            // -- facts reported by the Android glue --
            "android_screen" => {
                self.screen_report(flag("on").ok_or("missing 'on'")?, text("source").unwrap_or("unknown"));
                Ok(json!({}))
            }
            "android_battery" => {
                let plugged = flag("plugged").ok_or("missing 'plugged'")?;
                let percent = number("percent").unwrap_or(100).min(100) as u8;
                self.st().usb_connected = flag("usb").unwrap_or(false);
                self.power_post(Event::Power { plugged, battery_pct: percent }, format!("power: plugged={plugged} battery={percent}%"));
                Ok(json!({}))
            }
            "android_network" => {
                let android: AndroidNet = serde_json::from_value(request.clone()).map_err(|e| e.to_string())?;
                let changed = {
                    let mut st = self.st();
                    let changed = st.android != android;
                    st.android = android;
                    changed
                };
                if changed {
                    crate::log!("net: Android network changed ({})", text("reason").unwrap_or("update"));
                    self.apply_net();
                }
                Ok(json!({"changed": changed}))
            }
            "android_status" => {
                self.st().android_status = request.get("status").cloned().unwrap_or(json!({}));
                self.bump();
                Ok(json!({}))
            }
            // Framework-side virtualization facts (features, VirtualMachineManager, permissions).
            "android_avf" => {
                let mut facts: crate::avf::AndroidFacts = serde_json::from_value(request.clone()).map_err(|e| e.to_string())?;
                facts.reported = true;
                let changed = std::mem::replace(&mut self.st().avf_android, facts.clone()) != facts;
                if changed {
                    self.avf_evaluate();
                }
                Ok(json!({"changed": changed}))
            }
            "avf_probe" => {
                self.avf_probe().await;
                Ok(self.avf_snapshot(&self.st()))
            }
            "ui_attached" => {
                let attached = flag("attached").ok_or("missing 'attached'")?;
                self.power_post(Event::Desktop(attached), format!("UI {}", if attached { "attached" } else { "detached" }));
                Ok(json!({}))
            }

            // -- power --
            "power_set" => {
                let mut config = self.st().machine.config().clone();
                if let Some(mode) = text("mode") {
                    config.mode = serde_json::from_value(json!(mode)).map_err(|_| format!("unknown power mode '{mode}'"))?;
                }
                if let Some(value) = flag("auto_stay_awake_on_power") {
                    config.auto_stay_awake_on_power = value;
                }
                if let Some(value) = flag("ssh_deferral") {
                    config.ssh_deferral = value;
                }
                if let Some(value) = number("low_battery_pct") {
                    config.low_battery_pct = value.min(100) as u8;
                }
                if let Some(value) = number("grace_ms") {
                    config.grace_ms = value.clamp(500, 600_000);
                }
                if let Some(value) = number("ssh_linger_ms") {
                    config.ssh_linger_ms = value.clamp(1_000, 86_400_000);
                }
                self.st().config.power = config.clone();
                self.save_config();
                self.power_post(Event::Config(config.clone()), "power settings changed");
                Ok(json!(config))
            }
            // Test hook: feed the state machine as if the platform had reported these facts.
            "power_inject" => {
                if let Some(on) = flag("screen_on") {
                    self.screen_report(on, "debug");
                }
                if let Some(plugged) = flag("plugged") {
                    let percent = number("battery_pct").unwrap_or(100).min(100) as u8;
                    self.power_post(Event::Power { plugged, battery_pct: percent }, "injected power facts");
                }
                Ok(json!({}))
            }
            "freeze" => {
                let report = procfs::freeze(self.pid).await;
                let mut st = self.st();
                st.manual_frozen = true;
                st.last_freeze = json!({"t_ms": now_ms(), "report": report, "manual": true});
                Ok(st.last_freeze.clone())
            }
            "thaw" => {
                let result = self.thaw_and_measure().await;
                let mut st = self.st();
                st.manual_frozen = false;
                st.last_thaw = result.clone();
                Ok(result)
            }
            // Freeze, hold, thaw; repeated. Returns every measured resume latency.
            "latency_probe" => {
                let rounds = number("rounds").unwrap_or(5).clamp(1, 50);
                let hold = Duration::from_millis(number("hold_ms").unwrap_or(1_000).min(60_000));
                let mut results = Vec::new();
                for _ in 0..rounds {
                    let freeze = procfs::freeze(self.pid).await;
                    self.st().manual_frozen = true;
                    tokio::time::sleep(hold).await;
                    // While frozen the agent must not answer.
                    let answered_while_frozen = self.agent_request("ping frozen", Duration::from_millis(300)).await.is_some();
                    let thaw = self.thaw_and_measure().await;
                    self.st().manual_frozen = false;
                    results.push(json!({"freeze": freeze, "answered_while_frozen": answered_while_frozen, "thaw": thaw}));
                    tokio::time::sleep(Duration::from_millis(300)).await;
                }
                Ok(json!(results))
            }

            // -- network --
            "net_set" => {
                let mut config = self.st().config.net.clone();
                if let Some(mode) = text("mode") {
                    config.mode = serde_json::from_value(json!(mode)).map_err(|_| format!("unknown network mode '{mode}'"))?;
                }
                if let Some(value) = flag("dns_sync") {
                    config.dns_sync = value;
                }
                if let Some(value) = flag("usb_bridge") {
                    config.usb_bridge = value;
                }
                if let Some(value) = text("mdns_name").filter(|name| !name.trim().is_empty()) {
                    config.mdns_name = value.trim().chars().take(40).collect();
                }
                if let Some(value) = number("ssh_port") {
                    if !(1024..=65535).contains(&value) {
                        return Err("ssh_port must be between 1024 and 65535".into());
                    }
                    config.ssh_port = value as u16;
                }
                if let Some(list) = request.get("mirrored_allow") {
                    let list: Vec<String> = serde_json::from_value(list.clone()).map_err(|e| e.to_string())?;
                    crate::cidr::parse_list(&list)?;
                    config.mirrored_allow = list;
                }
                if let Some(proxy) = request.get("proxy") {
                    let proxy: net::ProxyConfig = serde_json::from_value(proxy.clone()).map_err(|e| e.to_string())?;
                    if proxy.enabled {
                        net::proxy_env(&proxy, &AndroidNet::default())?;
                    }
                    config.proxy = proxy;
                }
                self.st().config.net = config.clone();
                self.save_config();
                crate::log!("net: mode {:?}, dnsSync {}, usbBridge {}, autoProxy {}", config.mode, config.dns_sync, config.usb_bridge, config.proxy.enabled);
                self.apply_net();
                Ok(json!(config))
            }
            "rule_put" => {
                let rule: PortRule = serde_json::from_value(request.get("rule").cloned().unwrap_or(Value::Null)).map_err(|e| e.to_string())?;
                rule.validate()?;
                {
                    let mut st = self.st();
                    st.config.net.rules.retain(|existing| existing.id != rule.id);
                    st.config.net.rules.push(rule);
                }
                self.save_config();
                self.apply_net();
                Ok(json!(self.st().config.net.rules))
            }
            "rule_del" => {
                let id = text("id").ok_or("missing 'id'")?;
                self.st().config.net.rules.retain(|rule| rule.id != id);
                self.save_config();
                self.apply_net();
                Ok(json!(self.st().config.net.rules))
            }
            "ram_set" => {
                let mut limits = self.st().config.ram;
                if let Some(value) = number("soft_mb") {
                    limits.soft_mb = value;
                }
                if let Some(value) = number("hard_mb") {
                    limits.hard_mb = value;
                }
                if let Some(value) = number("min_available_mb") {
                    limits.min_available_mb = value;
                }
                if let Some(value) = number("throttle_freeze_pct") {
                    limits.throttle_freeze_pct = value.min(100) as u8;
                }
                limits.validate()?;
                self.st().config.ram = limits;
                self.save_config();
                Ok(json!(limits))
            }
            "mesh_up" => {
                let hostname = self.st().config.net.mesh_hostname.clone();
                let mut script = format!("tailscale --socket=/run/tailscale/tailscaled.sock up --timeout=8s --hostname={hostname}");
                if let Some(key) = text("authkey").filter(|key| key.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')) {
                    script.push_str(&format!(" --authkey={key}"));
                }
                let (code, output) = self.guest_exec(&script, Duration::from_secs(20)).await?;
                Ok(json!({"exit": code, "output": output}))
            }

            // -- ssh --
            "ssh_key_add" => {
                let added = {
                    let mut st = self.st();
                    ssh::add_keys(&mut st.keys, text("key").ok_or("missing 'key'")?)?
                };
                self.write_keys();
                self.bump();
                Ok(json!({"added": added, "keys": self.st().keys}))
            }
            "ssh_key_del" => {
                let removed = {
                    let mut st = self.st();
                    ssh::remove_key(&mut st.keys, text("fingerprint").ok_or("missing 'fingerprint'")?)
                };
                self.write_keys();
                self.bump();
                Ok(json!({"removed": removed, "keys": self.st().keys}))
            }
            "ssh_kick" => self.ssh_kick(number("pid").ok_or("missing 'pid'")? as i32).await,
            "session_open" => self.session_open(request).await,

            // -- guest --
            "guest_start" => {
                let _ = self.guest_want.send(true);
                Ok(json!({}))
            }
            "guest_stop" => {
                let _ = self.guest_want.send(false);
                Ok(json!({}))
            }
            // Rebuilds the system tree from the pinned tarball. /root, /home and /workspace live
            // outside the rootfs and are kept.
            "guest_reinstall" => {
                let _ = self.guest_want.send(false);
                for _ in 0..100 {
                    if self.st().guest == GuestState::Stopped {
                        break;
                    }
                    tokio::time::sleep(Duration::from_millis(100)).await;
                }
                let _ = fs::remove_file(self.layout.rootfs_stamp());
                let _ = self.guest_want.send(true);
                Ok(json!({}))
            }
            "guest_exec" => {
                let limit = Duration::from_millis(number("timeout_ms").unwrap_or(30_000).min(900_000));
                let (code, output) = self.guest_exec(text("sh").ok_or("missing 'sh'")?, limit).await?;
                Ok(json!({"exit": code, "output": output}))
            }
            // Declarative migration: describe the system, archive only /home and /workspace.
            "migrate_export" => self.migrate_export(text("out")).await,
            "migrate_inspect" | "migrate_plan" | "migrate_restore" => {
                let bundle = PathBuf::from(text("bundle").ok_or("missing 'bundle'")?);
                let target = text("target").unwrap_or("linux-vm").to_string();
                let into = text("into").map(PathBuf::from);
                let op = op.to_string();
                tokio::task::spawn_blocking(move || -> Result<Value, String> {
                    match op.as_str() {
                        "migrate_inspect" => Ok(json!(crate::migrate::inspect(&bundle)?)),
                        "migrate_plan" => {
                            let plan = crate::migrate::plan(&crate::migrate::load_manifest(&bundle)?, crate::migrate::Target::parse(&target)?);
                            let path = bundle.join(crate::migrate::PLAN_FILE);
                            fs::write(&path, &plan.script).map_err(|e| format!("{}: {e}", path.display()))?;
                            Ok(json!({"target": plan.target, "steps": plan.steps, "script": path}))
                        }
                        _ => Ok(json!(crate::migrate::restore(&bundle, &into.ok_or("missing 'into'")?)?)),
                    }
                })
                .await
                .map_err(|e| e.to_string())?
            }
            // One GuestAgent request over the framed connection, for example
            // `{"op":"agent_call","request":{"op":"telemetry"}}`.
            "agent_call" => {
                let request: svbox_guest_agent::proto::Request = serde_json::from_value(request.get("request").cloned().unwrap_or(Value::Null)).map_err(|e| format!("invalid agent request: {e}"))?;
                let link = self.agent.get().ok_or("the agent link is not set up")?;
                let limit = Duration::from_millis(number("timeout_ms").unwrap_or(10_000).min(120_000));
                let response = link.call(request, limit).await?;
                Ok(json!({"response": response, "rtt_us": link.status.lock().unwrap().last_rtt_us}))
            }
            "shutdown" => {
                let _ = self.shutdown.send(true);
                Ok(json!({}))
            }
            other => match self.handle_desktop(other, request).await {
                Some(result) => result,
                None => match self.handle_vm(other, request).await {
                    Some(result) => result,
                    None => Err(format!("unknown op '{other}'")),
                },
            },
        }
    }
}

fn sha256_file(path: &std::path::Path) -> std::io::Result<String> {
    let mut file = fs::File::open(path)?;
    let mut hasher = Sha256::new();
    let mut buffer = vec![0u8; 1 << 20];
    loop {
        let read = file.read(&mut buffer)?;
        if read == 0 {
            break;
        }
        hasher.update(&buffer[..read]);
    }
    Ok(hasher.finalize().iter().map(|byte| format!("{byte:02x}")).collect())
}

/// Applies power events one at a time, so transitions and their effects never interleave.
async fn power_loop(shared: Arc<Shared>, mut events: mpsc::UnboundedReceiver<(Event, String)>) {
    while let Some((event, cause)) = events.recv().await {
        let (effects, previous, next) = {
            let mut st = shared.st();
            let previous = st.machine.state();
            let effects = st.machine.handle(event);
            (effects, previous, st.machine.state())
        };
        if previous != next {
            crate::log!("power: {:?} -> {:?} ({cause}); effects {:?}", previous, next, effects);
            let mut st = shared.st();
            let entry = json!({
                "t_ms": now_ms(),
                "from": previous.name(),
                "to": next.name(),
                "reason": next.reason(),
                "cause": cause,
                "effects": effects.iter().map(|effect| format!("{effect:?}")).collect::<Vec<_>>(),
            });
            push_capped(&mut st.power_history, entry, 40);
        }
        for effect in effects {
            shared.apply_effect(effect).await;
        }
        shared.bump();
    }
}

async fn tick_loop(shared: Arc<Shared>) {
    let mut interval = tokio::time::interval(Duration::from_secs(1));
    interval.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
    loop {
        interval.tick().await;
        shared.refresh_processes();
        shared.ram_watchdog().await;
        shared.bump();
    }
}

/// Keeps the guest in the wanted state: installs the rootfs when missing, runs the guest agent,
/// restarts it with back-off, and stops every guest process on request.
async fn guest_loop(shared: Arc<Shared>, mut want: watch::Receiver<bool>, mut requests: mpsc::Receiver<AgentRequest>) {
    let mut failures = 0u32;
    loop {
        if !*want.borrow_and_update() {
            if shared.backend.ready().is_ok() {
                shared.set_guest(GuestState::Stopped, "");
            } else {
                shared.set_guest(GuestState::NotInstalled, shared.backend.ready().unwrap_err());
            }
            if want.changed().await.is_err() {
                return;
            }
            continue;
        }
        if let Err(reason) = shared.backend.ready() {
            shared.set_guest(GuestState::Installing, reason);
            if let Err(error) = shared.install_rootfs().await {
                shared.set_guest(GuestState::NotInstalled, error);
                tokio::select! {
                    _ = tokio::time::sleep(Duration::from_secs(30)) => {}
                    _ = want.changed() => {}
                }
                continue;
            }
        }
        if let Err(error) = backend::provision_guest(&shared.layout) {
            shared.set_guest(GuestState::Failed, format!("cannot provision guest: {error}"));
            tokio::time::sleep(Duration::from_secs(10)).await;
            continue;
        }
        shared.apply_net();
        shared.set_guest(GuestState::Starting, "");
        let env = shared.st().guest_env.clone();
        // A stale socket of an agent that was killed would look like a live one.
        let _ = fs::remove_file(shared.layout.agent_socket());
        let (process, rust_agent) = backend::guest_agent_process(&shared.layout, &env);
        let mut command = shared.backend.guest_command(&process).to_command();
        command.stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::inherit()).kill_on_drop(true);
        let mut child = match command.spawn() {
            Ok(child) => child,
            Err(error) => {
                shared.set_guest(GuestState::Failed, format!("cannot start proot: {error}"));
                tokio::time::sleep(Duration::from_secs(10)).await;
                continue;
            }
        };
        let mut stdin = child.stdin.take().expect("piped stdin");
        let mut lines = BufReader::new(child.stdout.take().expect("piped stdout")).lines();
        let ready = tokio::time::timeout(Duration::from_secs(30), lines.next_line()).await;
        let started = matches!(&ready, Ok(Ok(Some(line))) if line.starts_with("ready"));
        if started {
            failures = 0;
            // Requests queued while the agent was down are stale.
            while requests.try_recv().is_ok() {}
            shared.st().agent_pid = child.id().map(|pid| pid as i32);
            shared.set_guest(GuestState::Running, "");
            {
                let mut st = shared.st();
                st.agent_pid = child.id().map(|pid| pid as i32);
                st.agent_kind = if rust_agent { "rust" } else { "shell" };
            }
            // The framed connection only exists for the Rust agent.
            let _ = shared.agent_want.send(rust_agent);
            // The guest is usable: find out which GPU rungs really work in it.
            shared.spawn_gpu_probes();
            loop {
                tokio::select! {
                    status = child.wait() => {
                        crate::log!("guest: agent exited: {status:?}");
                        break;
                    }
                    changed = want.changed() => {
                        if changed.is_err() || !*want.borrow() {
                            break;
                        }
                    }
                    Some((line, reply)) = requests.recv() => {
                        let answer = async {
                            stdin.write_all(format!("{line}\n").as_bytes()).await.ok()?;
                            lines.next_line().await.ok()?
                        };
                        let _ = reply.send(tokio::time::timeout(Duration::from_secs(10), answer).await.ok().flatten());
                    }
                }
            }
        } else {
            crate::log!("guest: agent did not report ready: {ready:?}");
        }
        // Whatever ended the session, leave no guest process behind before the next attempt.
        let _ = shared.agent_want.send(false);
        shared.st().agent_kind = "none";
        drop(stdin);
        let _ = child.start_kill();
        procfs::thaw(shared.pid).await;
        let tree = Tree::scan();
        let guest: Vec<i32> = procfs::guest_set(&tree, shared.pid).all().collect();
        procfs::terminate(&guest).await;
        let _ = child.wait().await;
        if *want.borrow() {
            failures += 1;
            let delay = Duration::from_secs(1u64 << failures.min(5));
            shared.set_guest(GuestState::Failed, format!("guest agent stopped; restarting in {} s", delay.as_secs()));
            tokio::select! {
                _ = tokio::time::sleep(delay) => {}
                _ = want.changed() => {}
            }
        }
    }
}

/// Runs the L0 sshd while a listen address is wanted. Changing the address (or clearing it)
/// closes every connection of the old instance.
async fn sshd_loop(shared: Arc<Shared>, mut want: watch::Receiver<Option<SocketAddr>>) {
    loop {
        let Some(listen) = *want.borrow_and_update() else {
            {
                let mut st = shared.st();
                st.sshd_pid = None;
                st.sshd_listen = None;
            }
            shared.bump();
            if want.changed().await.is_err() {
                return;
            }
            continue;
        };
        if let Err(error) = shared.prepare_sshd(listen).await {
            crate::log!("ssh: cannot prepare sshd: {error}");
            shared.st().sshd_error = Some(error);
            shared.bump();
            tokio::select! {
                _ = tokio::time::sleep(Duration::from_secs(10)) => {}
                _ = want.changed() => {}
            }
            continue;
        }
        let mut command = tokio::process::Command::new(shared.layout.tool("libsshd.so"));
        command
            .args(["-D", "-e", "-f"])
            .arg(shared.layout.sshd_config())
            .env_clear()
            .envs(shared.l0_env())
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::piped());
        let mut child = match command.spawn() {
            Ok(child) => child,
            Err(error) => {
                shared.st().sshd_error = Some(format!("cannot start sshd: {error}"));
                shared.bump();
                tokio::time::sleep(Duration::from_secs(10)).await;
                continue;
            }
        };
        let pid = child.id().map(|pid| pid as i32);
        {
            let mut st = shared.st();
            st.sshd_pid = pid;
            st.sshd_listen = Some(listen);
            st.sshd_error = None;
        }
        crate::log!("ssh: sshd started, pid {pid:?}, listening on {listen}");
        shared.bump();
        if let Some(stderr) = child.stderr.take() {
            let logger = shared.clone();
            tokio::spawn(async move {
                let mut lines = BufReader::new(stderr).lines();
                while let Ok(Some(line)) = lines.next_line().await {
                    logger.ssh_log(line);
                }
            });
        }
        tokio::select! {
            status = child.wait() => {
                crate::log!("ssh: sshd exited: {status:?}");
                {
                    let mut st = shared.st();
                    st.sshd_pid = None;
                    st.sshd_error = Some(format!("sshd exited: {status:?}"));
                }
                shared.bump();
                tokio::select! {
                    _ = tokio::time::sleep(Duration::from_secs(3)) => {}
                    _ = want.changed() => {}
                }
            }
            _ = want.changed() => {
                if let Some(pid) = pid {
                    let tree = Tree::scan();
                    let mut pids = vec![pid];
                    pids.extend(tree.descendants(pid));
                    procfs::terminate(&pids).await;
                }
                let _ = child.wait().await;
                crate::log!("ssh: sshd stopped for reconfiguration");
            }
        }
    }
}

const TAILSCALE_SOCKET: &str = "/run/tailscale/tailscaled.sock";

/// Mesh mode: runs a user-space `tailscaled` inside the guest (no TUN device, no VpnService) and
/// mirrors its state into the snapshot.
async fn mesh_loop(shared: Arc<Shared>, mut want: watch::Receiver<bool>) {
    let set = |state: &str, detail: String| {
        let mut st = shared.st();
        if st.mesh.state != state || st.mesh.detail != detail {
            st.mesh = MeshStatus { state: state.into(), detail, ..MeshStatus::default() };
        }
    };
    loop {
        if !*want.borrow_and_update() {
            set("Off", String::new());
            if want.changed().await.is_err() {
                return;
            }
            continue;
        }
        let rootfs = shared.layout.rootfs();
        let daemon = ["usr/sbin/tailscaled", "usr/local/bin/tailscaled", "usr/bin/tailscaled"]
            .iter()
            .find(|path| rootfs.join(path).exists())
            .map(|path| format!("/{path}"));
        let running = shared.st().guest == GuestState::Running;
        let (Some(daemon), true) = (daemon, running) else {
            if running {
                set("NotInstalled", "tailscaled is not installed in the guest; run tools/stage1/install-tailscale.sh".into());
            } else {
                set("Starting", "waiting for the guest".into());
            }
            tokio::select! {
                _ = tokio::time::sleep(Duration::from_secs(3)) => {}
                _ = want.changed() => {}
            }
            continue;
        };
        set("Starting", String::new());
        let env = shared.st().guest_env.clone();
        let script = format!(
            "mkdir -p /run/tailscale /var/lib/tailscale && exec {daemon} --tun=userspace-networking \
             --statedir=/var/lib/tailscale --socket={TAILSCALE_SOCKET} \
             --socks5-server=127.0.0.1:1055 --outbound-http-proxy-listen=127.0.0.1:1056 2>&1"
        );
        let process = GuestProcess { argv: vec!["/bin/sh".into(), "-c".into(), script], env, ..GuestProcess::default() };
        let mut command = shared.backend.guest_command(&process).to_command();
        command.stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::null()).kill_on_drop(true);
        let Ok(mut child) = command.spawn() else {
            set("Error", "cannot start proot for tailscaled".into());
            tokio::time::sleep(Duration::from_secs(10)).await;
            continue;
        };
        let pid = child.id().map(|pid| pid as i32);
        let last_lines = Arc::new(Mutex::new(VecDeque::new()));
        if let Some(stdout) = child.stdout.take() {
            let sink = last_lines.clone();
            tokio::spawn(async move {
                let mut lines = BufReader::new(stdout).lines();
                while let Ok(Some(line)) = lines.next_line().await {
                    push_capped(&mut sink.lock().unwrap(), line, 12);
                }
            });
        }
        loop {
            tokio::select! {
                status = child.wait() => {
                    let tail = last_lines.lock().unwrap().iter().cloned().collect::<Vec<_>>().join(" | ");
                    crate::log!("mesh: tailscaled exited: {status:?}: {tail}");
                    set("Error", format!("tailscaled exited: {}", tail.chars().rev().take(400).collect::<String>().chars().rev().collect::<String>()));
                    tokio::select! {
                        _ = tokio::time::sleep(Duration::from_secs(15)) => {}
                        _ = want.changed() => {}
                    }
                    break;
                }
                _ = want.changed() => {
                    if !*want.borrow() {
                        if let Some(pid) = pid {
                            let tree = Tree::scan();
                            let mut pids = vec![pid];
                            pids.extend(tree.descendants(pid));
                            procfs::terminate(&pids).await;
                        }
                        let _ = child.wait().await;
                        crate::log!("mesh: tailscaled stopped");
                        break;
                    }
                }
                _ = tokio::time::sleep(Duration::from_secs(4)) => {
                    let query = format!("tailscale --socket={TAILSCALE_SOCKET} status --json");
                    if let Ok((_, output)) = shared.guest_exec(&query, Duration::from_secs(8)).await {
                        match net::parse_tailscale_status(&output) {
                            Ok(status) => shared.st().mesh = status,
                            Err(_) => set("Starting", output.lines().next().unwrap_or("").chars().take(200).collect()),
                        }
                    }
                }
            }
        }
    }
}
