//! Supervision of the virtual machine (part of the daemon): the QEMU process, its QMP control
//! connection, the display bridge into the display core's `ScanoutSink`, and the GuestAgent
//! links. The decisions are in [`crate::vm`].

use super::*;
use crate::agentlink::{AgentEndpoint, AgentLink};
use crate::vm::{self, AgentTransport, QemuTcgBackend, QmpMessage, RfbRect, ScanoutReply, Seam, VmConfig, VmInstalled, VmNet, VmPaths};
use std::io::{Read, Write};
use std::os::unix::io::{AsRawFd, FromRawFd, OwnedFd};
use std::os::unix::net::UnixStream as StdUnixStream;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use svbox_guest_agent::proto::{Request as AgentRequestMsg, Response as AgentResponse};

type QmpCall = (String, Option<Value>, oneshot::Sender<Result<Value, String>>);

/// Counters of the display bridge, written by its thread.
#[derive(Default)]
pub(super) struct BridgeStats {
    pub connected: AtomicBool,
    pub vm_width: AtomicU64,
    pub vm_height: AtomicU64,
    pub sink_width: AtomicU64,
    pub sink_height: AtomicU64,
    pub stride_bytes: AtomicU64,
    pub buffers: AtomicU64,
    pub updates: AtomicU64,
    pub rects: AtomicU64,
    pub bytes: AtomicU64,
    pub flips: AtomicU64,
    pub verified: AtomicU64,
    pub failed: AtomicU64,
    pub edid_ok: AtomicBool,
    pub verify_now: AtomicBool,
    pub last: Mutex<String>,
    pub last_check: Mutex<Value>,
}

/// State of the VM kept by the daemon.
pub(super) struct VmRuntime {
    pub state: &'static str,
    pub detail: String,
    pub pid: Option<i32>,
    pub since_ms: u64,
    pub started_ms: u64,
    pub starts: u32,
    pub log: Vec<String>,
    pub qmp_connected: bool,
    pub qemu_version: String,
    /// `running`, `paused`, ... as QEMU reports it.
    pub run_state: String,
    pub events: VecDeque<String>,
    pub boot_ms: Option<u64>,
    pub guest_os: Option<String>,
    pub last_pause: Value,
    pub last_exec: Value,
    pub ssh_entry: &'static str,
    pub net: VmNet,
    pub bridge: Arc<BridgeStats>,
}

impl VmRuntime {
    pub fn new() -> VmRuntime {
        VmRuntime {
            state: "Off",
            detail: String::new(),
            pid: None,
            since_ms: 0,
            started_ms: 0,
            starts: 0,
            log: Vec::new(),
            qmp_connected: false,
            qemu_version: String::new(),
            run_state: String::new(),
            events: VecDeque::new(),
            boot_ms: None,
            guest_os: None,
            last_pause: Value::Null,
            last_exec: Value::Null,
            ssh_entry: "HostExec",
            net: VmNet::UserNat,
            bridge: Arc::new(BridgeStats::default()),
        }
    }

    /// The VM process exists (booting or running).
    pub fn alive(&self) -> bool {
        matches!(self.state, "Starting" | "Booting" | "Running" | "Paused")
    }
}

/// Channels and links of the VM that live as long as the daemon.
pub(super) struct VmLinks {
    pub want: watch::Sender<bool>,
    pub restart: watch::Sender<u64>,
    pub qmp: mpsc::Sender<QmpCall>,
    pub agent_tcp: AgentLink,
    pub agent_tcp_want: watch::Sender<bool>,
    pub agent_serial: AgentLink,
    pub agent_serial_want: watch::Sender<bool>,
}

impl Shared {
    fn vm_paths(&self) -> VmPaths {
        VmPaths::new(&self.layout)
    }

    fn vm_links(&self) -> Result<&VmLinks, String> {
        self.vm.get().ok_or_else(|| "the VM supervisor is not set up".to_string())
    }

    /// The GuestAgent link selected by the configuration.
    fn vm_agent(&self) -> Result<AgentLink, String> {
        let links = self.vm_links()?;
        Ok(match self.st().config.vm.agent_transport {
            AgentTransport::Tcp => links.agent_tcp.clone(),
            AgentTransport::Serial => links.agent_serial.clone(),
        })
    }

    fn set_vm(&self, state: &'static str, detail: impl Into<String>) {
        let detail = detail.into();
        let mut st = self.st();
        if st.vm.state != state || st.vm.detail != detail {
            crate::log!("vm: {state} {detail}");
            if st.vm.state != state {
                st.vm.since_ms = now_ms();
            }
            st.vm.state = state;
            st.vm.detail = detail;
            drop(st);
            self.bump();
        }
    }

    /// The token the VM's GuestAgent must be given before it accepts `exec` requests.
    pub(super) fn vm_exec_token(&self) -> String {
        let path = QemuTcgBackend::exec_token_file(&self.layout);
        let existing = fs::read_to_string(&path).map(|text| text.trim().to_string()).unwrap_or_default();
        if existing.len() >= 32 {
            return existing;
        }
        let mut random = [0u8; 16];
        if fs::File::open("/dev/urandom").and_then(|mut file| file.read_exact(&mut random)).is_err() {
            random = (now_ms() as u128 * 0x9E37_79B9_7F4A_7C15).to_le_bytes();
        }
        let token: String = random.iter().map(|byte| format!("{byte:02x}")).collect();
        if fs::write(&path, &token).is_ok() {
            let _ = fs::set_permissions(&path, fs::Permissions::from_mode(0o600));
        }
        token
    }

    pub(super) fn apply_vm(&self) {
        let enabled = self.st().config.vm.enabled;
        if let Some(links) = self.vm.get() {
            links.want.send_if_modified(|want| std::mem::replace(want, enabled) != enabled);
        }
        self.bump();
    }

    async fn qmp(&self, command: &str, arguments: Option<Value>) -> Result<Value, String> {
        let (reply, answer) = oneshot::channel();
        self.vm_links()?.qmp.try_send((command.to_string(), arguments, reply)).map_err(|_| "QMP is busy or not connected".to_string())?;
        match tokio::time::timeout(Duration::from_secs(8), answer).await {
            Ok(Ok(result)) => result,
            Ok(Err(_)) => Err("QMP is not connected".into()),
            Err(_) => Err(format!("QEMU did not answer '{command}'")),
        }
    }

    /// Pauses the vCPUs after the guest has flushed its file systems (the VM's Laptop Sleep).
    pub(super) async fn vm_pause(&self) -> Result<Value, String> {
        let start = Instant::now();
        let prepared = match self.vm_agent() {
            Ok(link) if link.connected() => link.call(AgentRequestMsg::PrepareSuspend { reason: "pause".into() }, Duration::from_secs(5)).await.ok(),
            _ => None,
        };
        let sync_ms = match &prepared {
            Some(AgentResponse::Suspended { sync_ms }) => Some(*sync_ms),
            _ => None,
        };
        self.qmp("stop", None).await?;
        let status = self.qmp("query-status", None).await.unwrap_or(Value::Null);
        let result = json!({"t_ms": now_ms(), "guest_sync_ms": sync_ms, "pause_ms": start.elapsed().as_millis() as u64, "status": status});
        {
            let mut st = self.st();
            st.vm.last_pause = result.clone();
            st.vm.run_state = status["status"].as_str().unwrap_or("paused").to_string();
            if st.vm.state == "Running" {
                st.vm.state = "Paused";
            }
        }
        self.bump();
        Ok(result)
    }

    /// Resumes the vCPUs and measures how long the guest takes to answer again.
    pub(super) async fn vm_resume(&self) -> Result<Value, String> {
        let start = Instant::now();
        self.qmp("cont", None).await?;
        let answered = match self.vm_agent() {
            Ok(link) => link.call(AgentRequestMsg::Ping { nonce: 1 }, Duration::from_secs(10)).await.is_ok(),
            Err(_) => false,
        };
        let status = self.qmp("query-status", None).await.unwrap_or(Value::Null);
        let result = json!({"t_ms": now_ms(), "guest_answered": answered, "resume_latency_ms": start.elapsed().as_micros() as f64 / 1000.0, "status": status});
        {
            let mut st = self.st();
            st.vm.run_state = status["status"].as_str().unwrap_or("running").to_string();
            if st.vm.state == "Paused" {
                st.vm.state = "Running";
            }
        }
        self.bump();
        Ok(result)
    }

    /// Runs a program inside the VM through its GuestAgent.
    async fn vm_exec(&self, argv: Vec<String>, timeout_ms: u64) -> Result<Value, String> {
        let link = self.vm_agent()?;
        let request = AgentRequestMsg::Exec { argv: argv.clone(), env: Vec::new(), cwd: None, timeout_ms, token: self.vm_exec_token() };
        let start = Instant::now();
        let response = link.call(request, Duration::from_millis(timeout_ms + 5_000)).await?;
        let result = match response {
            AgentResponse::Exec { exit, stdout, stderr, timed_out } => json!({"exit": exit, "stdout": stdout, "stderr": stderr, "timed_out": timed_out, "ms": start.elapsed().as_millis() as u64}),
            AgentResponse::Error { code, message } => return Err(format!("{code}: {message}")),
            other => return Err(format!("unexpected answer {other:?}")),
        };
        self.st().vm.last_exec = json!({"t_ms": now_ms(), "argv": argv, "exit": result["exit"], "ms": result["ms"]});
        Ok(result)
    }

    // ---- snapshot ---------------------------------------------------------------------------

    pub(super) fn vm_snapshot(&self, st: &St, gate: &[crate::portgate::ListenerStatus]) -> Value {
        let config = &st.config.vm;
        let vm = &st.vm;
        let installed = VmInstalled::detect(&self.layout, config);
        let backend = QemuTcgBackend::new(self.layout.clone(), config.clone());
        let bridge = &vm.bridge;
        let load = |counter: &AtomicU64| counter.load(Ordering::Relaxed);
        let agent = self.vm.get().map(|links| match config.agent_transport {
            AgentTransport::Tcp => links.agent_tcp.status.lock().unwrap().clone(),
            AgentTransport::Serial => links.agent_serial.status.lock().unwrap().clone(),
        });
        let forward = gate.iter().find(|listener| listener.rule == "ssh-entry:port-forward");
        let overlay = self.layout.userdata("workspace").join(".svbox-vm/overlay.qcow2");
        let display = json!({
            "connected": bridge.connected.load(Ordering::Relaxed),
            "vm_mode": format!("{}x{}", load(&bridge.vm_width), load(&bridge.vm_height)),
            "sink_mode": format!("{}x{}", load(&bridge.sink_width), load(&bridge.sink_height)),
            "stride_bytes": load(&bridge.stride_bytes),
            "buffers": load(&bridge.buffers),
            "updates": load(&bridge.updates),
            "rects": load(&bridge.rects),
            "bytes": load(&bridge.bytes),
            "flips": load(&bridge.flips),
            "verified": load(&bridge.verified),
            "failed": load(&bridge.failed),
            "edid_matches_mode": bridge.edid_ok.load(Ordering::Relaxed),
            "last": *bridge.last.lock().unwrap(),
            "last_check": *bridge.last_check.lock().unwrap(),
        });
        let agent_ok = agent.as_ref().map(|status| status.connected).unwrap_or(false);
        let telemetry = agent.as_ref().and_then(|status| status.telemetry.clone());
        let seams = vec![
            Seam {
                name: "ExecBackend",
                implementation: format!("QemuTcgBackend (QEMU {} TCG, UEFI firmware)", if vm.qemu_version.is_empty() { "?" } else { &vm.qemu_version }),
                ok: matches!(vm.state, "Running" | "Paused") && vm.last_exec["exit"].as_i64() == Some(0),
                evidence: match &telemetry {
                    Some(telemetry) => format!("guest '{}' kernel {} on its own kernel; last exec through the agent: exit {}", telemetry.os_name, telemetry.kernel, vm.last_exec["exit"]),
                    None => format!("state {}", vm.state),
                },
            },
            Seam {
                name: "DisplayCore::ScanoutSink",
                implementation: "virtio-gpu scanout -> RFB over a private socket -> ScanoutSink (linear dma-buf, flips)".into(),
                ok: load(&bridge.flips) > 0 && load(&bridge.verified) > 0 && load(&bridge.failed) == 0,
                evidence: format!("VM {}x{} into sink {}x{}, {} flips, {} pixel checks passed, {} failed", load(&bridge.vm_width), load(&bridge.vm_height), load(&bridge.sink_width), load(&bridge.sink_height), load(&bridge.flips), load(&bridge.verified), load(&bridge.failed)),
            },
            Seam {
                name: "GuestAgent",
                implementation: format!("framed protocol over {}", match config.agent_transport { AgentTransport::Tcp => "TCP through the VM's NAT", AgentTransport::Serial => "a virtio-serial port" }),
                ok: agent_ok,
                evidence: agent.as_ref().map(|status| format!("{}: {} heartbeats, last round trip {} us", status.endpoint, status.heartbeats, status.last_rtt_us)).unwrap_or_default(),
            },
            Seam {
                name: "SshEntry",
                implementation: format!("{} mode", vm.ssh_entry),
                ok: vm.ssh_entry == "PortForward" && forward.map(|listener| listener.listening).unwrap_or(false),
                evidence: forward.map(|listener| format!("{} -> {} (the VM's sshd), {} connections accepted", listener.bind, listener.target, listener.accepted)).unwrap_or_else(|| "port 8022 is served by the L0 sshd".into()),
            },
            Seam {
                name: "NetAttachment",
                implementation: match vm.net { VmNet::UserNat => "virtio-net behind user-mode NAT (slirp)".into(), VmNet::None => "no network device".into() },
                ok: vm.alive(),
                evidence: format!("network mode {:?}; own_network_stack = {}", st.config.net.mode, backend.capabilities().own_network_stack),
            },
            Seam {
                name: "GpuTransport",
                implementation: "virtio-gpu 2D scanout (no host GL)".into(),
                ok: load(&bridge.vm_width) > 0,
                evidence: format!("guest framebuffer {}x{}", load(&bridge.vm_width), load(&bridge.vm_height)),
            },
            Seam {
                name: "StorageProvider",
                implementation: "qcow2 overlay on a read-only base image + 9p share of /workspace".into(),
                ok: overlay.exists() && installed.image,
                evidence: format!("overlay {} bytes; base image untouched", fs::metadata(&overlay).map(|meta| meta.len()).unwrap_or(0)),
            },
        ];
        json!({
            "config": config,
            "installed": installed,
            "missing": installed.missing(),
            "backend": {"name": backend.name(), "capabilities": backend.capabilities()},
            "state": vm.state,
            "detail": vm.detail,
            "pid": vm.pid,
            "since_ms": vm.since_ms,
            "starts": vm.starts,
            "boot_ms": vm.boot_ms,
            "guest_os": vm.guest_os,
            "qmp": {"connected": vm.qmp_connected, "qemu_version": vm.qemu_version, "run_state": vm.run_state, "events": vm.events},
            "agent": agent,
            "display": display,
            "ssh": {"entry": vm.ssh_entry, "forward": forward},
            "net": vm.net,
            "last_pause": vm.last_pause,
            "last_exec": vm.last_exec,
            "log": vm.log,
            "seams": seams,
            "seams_ok": seams.iter().filter(|seam| seam.ok).count(),
        })
    }

    // ---- control operations -----------------------------------------------------------------

    pub(super) async fn handle_vm(self: &Arc<Self>, op: &str, request: &Value) -> Option<Result<Value, String>> {
        let flag = |name: &str| request.get(name).and_then(Value::as_bool);
        let number = |name: &str| request.get(name).and_then(Value::as_u64);
        let text = |name: &str| request.get(name).and_then(Value::as_str);
        Some(match op {
            "vm_set" => (|| {
                let mut config: VmConfig = self.st().config.vm.clone();
                if let Some(value) = flag("enabled") {
                    config.enabled = value;
                }
                if let Some(value) = number("memory_mb") {
                    config.memory_mb = value.min(1 << 20) as u32;
                }
                if let Some(value) = number("cpus") {
                    config.cpus = value.min(64) as u32;
                }
                if let Some(value) = flag("display") {
                    config.display = value;
                }
                if let Some(value) = flag("share_workspace") {
                    config.share_workspace = value;
                }
                if let Some(value) = text("image") {
                    config.image = value.to_string();
                }
                if let Some(value) = text("seed") {
                    config.seed = value.to_string();
                }
                if let Some(value) = request.get("ssh_entry") {
                    config.ssh_entry = serde_json::from_value(value.clone()).map_err(|_| format!("unknown SSH entry {value} (HostExec, PortForward)"))?;
                }
                if let Some(value) = request.get("agent_transport") {
                    config.agent_transport = serde_json::from_value(value.clone()).map_err(|_| format!("unknown agent transport {value} (Tcp, Serial)"))?;
                }
                config.validate()?;
                self.st().config.vm = config.clone();
                self.save_config();
                crate::log!("vm: enabled {}, {} MB, {} CPUs, ssh entry {:?}, agent over {:?}", config.enabled, config.memory_mb, config.cpus, config.ssh_entry, config.agent_transport);
                self.apply_vm();
                self.vm_sync_agents();
                self.apply_net();
                Ok(json!(config))
            })(),
            "vm_restart" => self.vm_links().and_then(|links| links.restart.send(now_ms()).map(|_| json!({})).map_err(|e| e.to_string())),
            "vm_pause" => self.vm_pause().await,
            "vm_resume" => self.vm_resume().await,
            "vm_token" => Ok(json!({"token": self.vm_exec_token()})),
            "vm_exec" => {
                let argv: Vec<String> = match (request.get("argv"), text("sh")) {
                    (Some(argv), _) => match serde_json::from_value(argv.clone()) {
                        Ok(argv) => argv,
                        Err(error) => return Some(Err(error.to_string())),
                    },
                    (None, Some(script)) => vec!["/bin/sh".into(), "-c".into(), script.to_string()],
                    (None, None) => return Some(Err("missing 'argv' or 'sh'".into())),
                };
                self.vm_exec(argv, number("timeout_ms").unwrap_or(30_000).min(600_000)).await
            }
            "vm_agent_call" => match serde_json::from_value::<AgentRequestMsg>(request.get("request").cloned().unwrap_or(Value::Null)) {
                Ok(message) => match self.vm_agent() {
                    Ok(link) => link.call(message, Duration::from_millis(number("timeout_ms").unwrap_or(10_000).min(120_000))).await.map(|response| json!({"response": response, "rtt_us": link.status.lock().unwrap().last_rtt_us})),
                    Err(error) => Err(error),
                },
                Err(error) => Err(format!("invalid agent request: {error}")),
            },
            "vm_qmp" => self.qmp(text("execute").unwrap_or("query-status"), request.get("arguments").cloned()).await,
            // Ask the display bridge to verify its next frame against the host CPU and GPU.
            "vm_verify" => {
                self.st().vm.bridge.verify_now.store(true, Ordering::SeqCst);
                Ok(json!({}))
            }
            _ => return None,
        })
    }

    /// Connects the agent link of the selected transport (and only that one) while the VM lives.
    fn vm_sync_agents(&self) {
        let Some(links) = self.vm.get() else { return };
        let (alive, transport) = {
            let st = self.st();
            (st.vm.alive(), st.config.vm.agent_transport)
        };
        let _ = links.agent_tcp_want.send(alive && transport == AgentTransport::Tcp);
        let _ = links.agent_serial_want.send(alive && transport == AgentTransport::Serial);
    }
}

/// Creates the VM's channels, links and tasks. Called once at daemon start.
pub(super) fn start(shared: &Arc<Shared>) {
    let (want, wanted) = watch::channel(false);
    let (restart, restarted) = watch::channel(0u64);
    let (qmp, qmp_calls) = mpsc::channel(8);
    let (agent_tcp_want, tcp_wanted) = watch::channel(false);
    let (agent_serial_want, serial_wanted) = watch::channel(false);
    let port = shared.st().config.vm.agent_host_port;
    let notify = shared.clone();
    let agent_tcp = AgentLink::spawn(AgentEndpoint::Tcp(SocketAddr::from(([127, 0, 0, 1], port))), tcp_wanted, move || notify.bump());
    let notify = shared.clone();
    let agent_serial = AgentLink::spawn(AgentEndpoint::Unix(shared.vm_paths().host_agent_serial), serial_wanted, move || notify.bump());
    let _ = shared.vm.set(VmLinks { want, restart, qmp, agent_tcp, agent_tcp_want, agent_serial, agent_serial_want });
    tokio::spawn(vm_loop(shared.clone(), wanted, restarted));
    tokio::spawn(qmp_loop(shared.clone(), qmp_calls));
}

/// Keeps the VM in the wanted state.
async fn vm_loop(shared: Arc<Shared>, mut want: watch::Receiver<bool>, mut restart: watch::Receiver<u64>) {
    let mut failures = 0u32;
    loop {
        if !*want.borrow_and_update() {
            failures = 0;
            shared.set_vm("Off", "");
            shared.vm_sync_agents();
            if want.changed().await.is_err() {
                return;
            }
            continue;
        }
        // The VMM is a program of the Ubuntu userland.
        let guest_running = shared.st().guest == GuestState::Running;
        let config = shared.st().config.vm.clone();
        let blocked = if !guest_running {
            Some(("Waiting", "waiting for the Linux guest that hosts QEMU".to_string()))
        } else {
            VmInstalled::detect(&shared.layout, &config).missing().map(|missing| ("NotInstalled", missing.to_string()))
        };
        if let Some((state, detail)) = blocked {
            shared.set_vm(state, detail);
            tokio::select! {
                _ = tokio::time::sleep(Duration::from_secs(2)) => {}
                _ = want.changed() => {}
            }
            continue;
        }

        let (net, resolution, env) = {
            let st = shared.st();
            (VmNet::for_mode(st.config.net.mode), st.config.desktop.resolution, st.guest_env.clone())
        };
        shared.vm_exec_token();
        let process = vm::qemu_process(&config, net, resolution, &env);
        let mut command = shared.backend.guest_command(&process).to_command();
        command.stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::piped()).kill_on_drop(true);
        let mut child = match command.spawn() {
            Ok(child) => child,
            Err(error) => {
                shared.set_vm("Failed", format!("cannot start proot: {error}"));
                tokio::time::sleep(Duration::from_secs(5)).await;
                continue;
            }
        };
        let pid = child.id().map(|pid| pid as i32);
        {
            let mut st = shared.st();
            st.vm.pid = pid;
            st.vm.started_ms = now_ms();
            st.vm.starts += 1;
            st.vm.boot_ms = None;
            st.vm.guest_os = None;
            st.vm.net = net;
            st.vm.log.clear();
            st.vm.events.clear();
            st.vm.last_exec = Value::Null;
            st.vm.bridge = Arc::new(BridgeStats::default());
        }
        shared.set_vm("Starting", format!("QEMU TCG, {} MB, {} vCPUs", config.memory_mb, config.cpus));
        for stream in [child.stdout.take().map(|s| Box::new(s) as Box<dyn tokio::io::AsyncRead + Unpin + Send>), child.stderr.take().map(|s| Box::new(s) as Box<dyn tokio::io::AsyncRead + Unpin + Send>)].into_iter().flatten() {
            let logger = shared.clone();
            tokio::spawn(async move {
                let mut lines = BufReader::new(stream).lines();
                while let Ok(Some(line)) = lines.next_line().await {
                    crate::log!("qemu: {line}");
                    let mut st = logger.st();
                    st.vm.log.push(line.chars().take(240).collect());
                    if st.vm.log.len() > 12 {
                        st.vm.log.remove(0);
                    }
                }
            });
        }
        shared.vm_sync_agents();
        shared.apply_net();

        // The display bridge is a plain thread: its protocols are sequential and blocking.
        let stop_bridge = Arc::new(AtomicBool::new(false));
        if config.display {
            let (paths, display, stats, stop) = (shared.vm_paths(), shared.paths(), shared.st().vm.bridge.clone(), stop_bridge.clone());
            let watching = shared.clone();
            let _ = std::thread::Builder::new().name("svbox-vm-display".into()).spawn(move || {
                bridge_thread(paths.host_vnc, display.host_scanout_socket, stats, stop, move || watching.st().desktop.display_status["display"]["attached"].as_bool().unwrap_or(false))
            });
        }

        let started = Instant::now();
        let mut stop_wanted = false;
        let exit = loop {
            tokio::select! {
                status = child.wait() => break Some(status),
                changed = want.changed() => {
                    if changed.is_err() || !*want.borrow() {
                        stop_wanted = true;
                        break None;
                    }
                }
                changed = restart.changed() => {
                    if changed.is_ok() {
                        crate::log!("vm: restart requested");
                        break None;
                    }
                }
                _ = tokio::time::sleep(Duration::from_millis(500)) => {
                    let agent = shared.vm_agent().ok();
                    let connected = agent.as_ref().map(|link| link.connected()).unwrap_or(false);
                    let (state, qmp_connected) = { let st = shared.st(); (st.vm.state, st.vm.qmp_connected) };
                    if connected && matches!(state, "Starting" | "Booting") {
                        let telemetry = agent.and_then(|link| link.status.lock().unwrap().telemetry.clone());
                        {
                            let mut st = shared.st();
                            st.vm.boot_ms = Some(started.elapsed().as_millis() as u64);
                            st.vm.guest_os = telemetry.as_ref().map(|telemetry| telemetry.os_name.clone());
                        }
                        shared.set_vm("Running", format!("guest agent answered {} s after power-on", started.elapsed().as_secs()));
                        shared.apply_net();
                    } else if qmp_connected && state == "Starting" {
                        shared.set_vm("Booting", "firmware and kernel are starting; waiting for the guest agent");
                    }
                    if state == "Running" && shared.st().vm.guest_os.is_none() {
                        if let Some(telemetry) = shared.vm_agent().ok().and_then(|link| link.status.lock().unwrap().telemetry.clone()) {
                            shared.st().vm.guest_os = Some(telemetry.os_name);
                        }
                    }
                }
            }
        };

        stop_bridge.store(true, Ordering::SeqCst);
        if exit.is_none() {
            // Ask the guest to shut down like a power button would, then insist.
            shared.set_vm("Stopping", "ACPI power-down sent");
            let _ = shared.qmp("system_powerdown", None).await;
            if tokio::time::timeout(Duration::from_secs(20), child.wait()).await.is_err() {
                crate::log!("vm: the guest did not power down; terminating QEMU");
            }
        }
        if let Some(pid) = pid {
            let tree = Tree::scan();
            let mut pids = vec![pid];
            pids.extend(tree.descendants(pid));
            procfs::terminate(&pids).await;
        }
        let _ = child.wait().await;
        {
            let mut st = shared.st();
            st.vm.pid = None;
            st.vm.qmp_connected = false;
            st.vm.run_state.clear();
        }
        match exit {
            Some(status) => {
                failures = if started.elapsed() > Duration::from_secs(120) { 0 } else { failures + 1 };
                let delay = crate::desktop::restart_delay_ms(failures.saturating_sub(1)).max(5_000);
                let tail = shared.st().vm.log.iter().rev().take(2).rev().cloned().collect::<Vec<_>>().join(" | ");
                shared.set_vm("Failed", format!("QEMU exited ({}); restarting in {} s. {tail}", exit_text(&status), delay / 1000));
                shared.vm_sync_agents();
                shared.apply_net();
                tokio::select! {
                    _ = tokio::time::sleep(Duration::from_millis(delay)) => {}
                    _ = want.changed() => {}
                }
            }
            None => {
                shared.set_vm(if stop_wanted { "Off" } else { "Starting" }, "");
                shared.vm_sync_agents();
                shared.apply_net();
            }
        }
    }
}

/// QMP: connects whenever a VM is alive, keeps its run state current, and serves commands.
async fn qmp_loop(shared: Arc<Shared>, mut calls: mpsc::Receiver<QmpCall>) {
    let path = shared.vm_paths().host_qmp;
    loop {
        let alive = shared.st().vm.alive();
        let stream = if alive { UnixStream::connect(&path).await.ok() } else { None };
        let Some(stream) = stream else {
            tokio::select! {
                _ = tokio::time::sleep(Duration::from_millis(500)) => {}
                Some((_, _, reply)) = calls.recv() => { let _ = reply.send(Err("QMP is not connected".into())); }
            }
            continue;
        };
        let (read, mut write) = stream.into_split();
        let mut lines = BufReader::new(read).lines();
        let mut next_id = 1u64;
        let mut pending: HashMap<u64, oneshot::Sender<Result<Value, String>>> = HashMap::new();
        // Capabilities negotiation is the first command of every QMP session.
        if write.write_all(vm::qmp_command("qmp_capabilities", 0).as_bytes()).await.is_err() {
            continue;
        }
        let mut poll = tokio::time::interval(Duration::from_secs(5));
        let mut status_id = 0u64;
        loop {
            tokio::select! {
                line = lines.next_line() => {
                    let Ok(Some(line)) = line else { break };
                    match vm::parse_qmp(&line) {
                        Some(QmpMessage::Greeting { version }) => {
                            let mut st = shared.st();
                            st.vm.qemu_version = version;
                            st.vm.qmp_connected = true;
                        }
                        Some(QmpMessage::Return { id, value }) => {
                            if id == Some(status_id) {
                                if let Some(status) = value["status"].as_str() {
                                    shared.st().vm.run_state = status.to_string();
                                }
                            }
                            if let Some(reply) = id.and_then(|id| pending.remove(&id)) {
                                let _ = reply.send(Ok(value));
                            }
                        }
                        Some(QmpMessage::Error { id, class, desc }) => {
                            if let Some(reply) = id.and_then(|id| pending.remove(&id)) {
                                let _ = reply.send(Err(format!("{class}: {desc}")));
                            }
                        }
                        Some(QmpMessage::Event { name, .. }) => {
                            crate::log!("vm: QMP event {name}");
                            let mut st = shared.st();
                            match name.as_str() {
                                "STOP" => st.vm.run_state = "paused".into(),
                                "RESUME" => st.vm.run_state = "running".into(),
                                _ => {}
                            }
                            push_capped(&mut st.vm.events, format!("{} {name}", now_ms()), 12);
                            drop(st);
                            shared.bump();
                        }
                        None => {}
                    }
                }
                Some((command, arguments, reply)) = calls.recv() => {
                    let id = next_id;
                    next_id += 1;
                    let line = match arguments {
                        Some(arguments) => vm::qmp_command_with(&command, arguments, id),
                        None => vm::qmp_command(&command, id),
                    };
                    pending.insert(id, reply);
                    if write.write_all(line.as_bytes()).await.is_err() {
                        break;
                    }
                }
                _ = poll.tick() => {
                    status_id = next_id;
                    next_id += 1;
                    if write.write_all(vm::qmp_command("query-status", status_id).as_bytes()).await.is_err() {
                        break;
                    }
                }
            }
        }
        shared.st().vm.qmp_connected = false;
        for (_, reply) in pending {
            let _ = reply.send(Err("QMP connection lost".into()));
        }
    }
}

// ---- display bridge: QEMU's scanout (RFB) into the display core's ScanoutSink ----------------------

/// Received descriptors are close-on-exec where the platform can do that atomically.
#[cfg(any(target_os = "linux", target_os = "android"))]
const RECV_FLAGS: libc::c_int = libc::MSG_CMSG_CLOEXEC;
#[cfg(not(any(target_os = "linux", target_os = "android")))]
const RECV_FLAGS: libc::c_int = 0;

/// Receives up to 64 bytes and the file descriptors sent with them.
fn recv_with_fds(socket: &StdUnixStream, buffer: &mut [u8]) -> std::io::Result<(usize, Vec<OwnedFd>)> {
    let mut iov = libc::iovec { iov_base: buffer.as_mut_ptr() as *mut libc::c_void, iov_len: buffer.len() };
    let mut control = [0u64; 16];
    // SAFETY: a zeroed msghdr is valid; the buffers set below outlive the call.
    unsafe {
        let mut header: libc::msghdr = std::mem::zeroed();
        header.msg_iov = &mut iov;
        header.msg_iovlen = 1;
        header.msg_control = control.as_mut_ptr() as *mut libc::c_void;
        header.msg_controllen = std::mem::size_of_val(&control) as _;
        let read = libc::recvmsg(socket.as_raw_fd(), &mut header, RECV_FLAGS);
        if read < 0 {
            return Err(std::io::Error::last_os_error());
        }
        let mut fds = Vec::new();
        let mut cmsg = libc::CMSG_FIRSTHDR(&header);
        while !cmsg.is_null() {
            if (*cmsg).cmsg_level == libc::SOL_SOCKET && (*cmsg).cmsg_type == libc::SCM_RIGHTS {
                let count = ((*cmsg).cmsg_len as usize - libc::CMSG_LEN(0) as usize) / 4;
                let data = libc::CMSG_DATA(cmsg) as *const i32;
                for index in 0..count {
                    fds.push(OwnedFd::from_raw_fd(std::ptr::read_unaligned(data.add(index))));
                }
            }
            cmsg = libc::CMSG_NXTHDR(&header, cmsg);
        }
        Ok((read as usize, fds))
    }
}

/// A scanout buffer mapped for writing.
struct Mapped {
    base: *mut u8,
    len: usize,
}

impl Mapped {
    fn new(fd: &OwnedFd, len: usize) -> Result<Mapped, String> {
        // SAFETY: mapping a dma-buf this process was handed, shared and writable; result checked.
        let base = unsafe { libc::mmap(std::ptr::null_mut(), len, libc::PROT_READ | libc::PROT_WRITE, libc::MAP_SHARED, fd.as_raw_fd(), 0) };
        if base == libc::MAP_FAILED {
            return Err(format!("cannot map a scanout buffer: {}", std::io::Error::last_os_error()));
        }
        Ok(Mapped { base: base as *mut u8, len })
    }

    fn bytes(&mut self) -> &mut [u8] {
        // SAFETY: valid for `len` bytes for the life of `self`; the bridge is the only writer.
        unsafe { std::slice::from_raw_parts_mut(self.base, self.len) }
    }
}

impl Drop for Mapped {
    fn drop(&mut self) {
        // SAFETY: unmapping the mapping created in `new`.
        unsafe { libc::munmap(self.base as *mut libc::c_void, self.len) };
    }
}

/// A rectangle of the sink that still has to be copied into one buffer.
#[derive(Clone, Copy, Default)]
struct Dirty {
    x0: u32,
    y0: u32,
    x1: u32,
    y1: u32,
}

impl Dirty {
    fn add(&mut self, x: u32, y: u32, w: u32, h: u32) {
        if self.x1 <= self.x0 || self.y1 <= self.y0 {
            *self = Dirty { x0: x, y0: y, x1: x + w, y1: y + h };
        } else {
            *self = Dirty { x0: self.x0.min(x), y0: self.y0.min(y), x1: self.x1.max(x + w), y1: self.y1.max(y + h) };
        }
    }

    fn take(&mut self) -> Option<(u32, u32, u32, u32)> {
        let rect = (self.x1 > self.x0 && self.y1 > self.y0).then_some((self.x0, self.y0, self.x1 - self.x0, self.y1 - self.y0));
        *self = Dirty::default();
        rect
    }
}

fn bridge_thread(vnc_path: PathBuf, scanout_path: PathBuf, stats: Arc<BridgeStats>, stop: Arc<AtomicBool>, watched: impl Fn() -> bool) {
    while !stop.load(Ordering::SeqCst) {
        if !vnc_path.exists() || !scanout_path.exists() {
            *stats.last.lock().unwrap() = if vnc_path.exists() { "waiting for the display core (open the desktop window)".into() } else { "waiting for QEMU's display socket".into() };
            std::thread::sleep(Duration::from_millis(500));
            continue;
        }
        let outcome = bridge_session(&vnc_path, &scanout_path, &stats, &stop, &watched);
        stats.connected.store(false, Ordering::SeqCst);
        if let Err(error) = outcome {
            crate::log!("vm: display bridge: {error}");
            *stats.last.lock().unwrap() = error;
        }
        std::thread::sleep(Duration::from_millis(1_000));
    }
}

fn bridge_session(vnc_path: &std::path::Path, scanout_path: &std::path::Path, stats: &BridgeStats, stop: &AtomicBool, watched: &dyn Fn() -> bool) -> Result<(), String> {
    let io = |context: &'static str| move |error: std::io::Error| format!("{context}: {error}");
    // ---- RFB handshake with QEMU ----
    let mut vnc = StdUnixStream::connect(vnc_path).map_err(io("connect to QEMU's display socket"))?;
    vnc.set_read_timeout(Some(Duration::from_secs(10))).map_err(io("timeout"))?;
    let mut version = [0u8; 12];
    vnc.read_exact(&mut version).map_err(io("RFB version"))?;
    vnc.write_all(vm::RFB_VERSION).map_err(io("RFB version"))?;
    let mut count = [0u8; 1];
    vnc.read_exact(&mut count).map_err(io("RFB security types"))?;
    let mut types = vec![0u8; count[0] as usize];
    vnc.read_exact(&mut types).map_err(io("RFB security types"))?;
    if !types.contains(&1) {
        return Err(format!("QEMU offers no unauthenticated display on its private socket (types {types:?})"));
    }
    vnc.write_all(&[1]).map_err(io("RFB security"))?;
    let mut result = [0u8; 4];
    vnc.read_exact(&mut result).map_err(io("RFB security result"))?;
    vnc.write_all(&[1]).map_err(io("RFB ClientInit"))?;
    let mut init = [0u8; 24];
    vnc.read_exact(&mut init).map_err(io("RFB ServerInit"))?;
    let (mut vm_width, mut vm_height) = (u16::from_be_bytes([init[0], init[1]]) as u32, u16::from_be_bytes([init[2], init[3]]) as u32);
    let mut name = vec![0u8; u32::from_be_bytes([init[20], init[21], init[22], init[23]]).min(4096) as usize];
    vnc.read_exact(&mut name).map_err(io("RFB name"))?;
    vnc.write_all(&vm::rfb_set_pixel_format()).map_err(io("RFB SetPixelFormat"))?;
    vnc.write_all(&vm::rfb_set_encodings()).map_err(io("RFB SetEncodings"))?;

    // ---- ScanoutSink handshake with the display core ----
    let mut sink = StdUnixStream::connect(scanout_path).map_err(io("connect to the scanout sink"))?;
    sink.set_read_timeout(Some(Duration::from_secs(10))).map_err(io("timeout"))?;
    sink.write_all(&vm::scanout_hello(vm_width, vm_height, 2)).map_err(io("scanout hello"))?;
    let mut message = [0u8; vm::SCANOUT_MESSAGE_BYTES];
    let (read, fds) = recv_with_fds(&sink, &mut message).map_err(io("scanout config"))?;
    if read != message.len() {
        return Err("the scanout sink closed the connection".into());
    }
    let ScanoutReply::Config { width, height, stride_bytes, buffers, size_bytes, .. } = vm::parse_scanout(&message)? else {
        return Err(format!("the scanout sink refused the VM: {:?}", vm::parse_scanout(&message)));
    };
    if fds.len() != buffers as usize || fds.is_empty() {
        return Err(format!("expected {buffers} scanout buffers, received {}", fds.len()));
    }
    sink.read_exact(&mut message).map_err(io("scanout EDID header"))?;
    let mut edid = [0u8; 128];
    sink.read_exact(&mut edid).map_err(io("EDID"))?;
    // The monitor the VM was told about (virtio-gpu xres / yres) is the one the sink describes:
    // the preferred mode sits in the first detailed timing descriptor.
    let edid_width = edid[56] as u32 | ((edid[58] as u32 >> 4) << 8);
    let edid_height = edid[59] as u32 | ((edid[61] as u32 >> 4) << 8);
    stats.edid_ok.store((edid_width, edid_height) == (width, height), Ordering::SeqCst);
    let mut mapped: Vec<Mapped> = fds.iter().map(|fd| Mapped::new(fd, size_bytes as usize)).collect::<Result<_, _>>()?;
    let stride = stride_bytes as usize;
    stats.sink_width.store(width as u64, Ordering::Relaxed);
    stats.sink_height.store(height as u64, Ordering::Relaxed);
    stats.stride_bytes.store(stride_bytes as u64, Ordering::Relaxed);
    stats.buffers.store(buffers as u64, Ordering::Relaxed);
    stats.connected.store(true, Ordering::SeqCst);
    crate::log!("vm: display bridge up: VM {vm_width}x{vm_height} -> sink {width}x{height}, {buffers} buffers, stride {stride_bytes}, EDID {edid_width}x{edid_height}");

    // The frame as the bridge believes it should be shown: tight rows, R G B X.
    let row = width as usize * 4;
    let mut frame = vec![0u8; row * height as usize];
    for pixel in frame.chunks_exact_mut(4) {
        pixel[3] = 255;
    }
    let mut dirty = vec![Dirty { x0: 0, y0: 0, x1: width, y1: height }; mapped.len()];
    let mut back = 0usize;
    let mut flips = 0u32;
    let mut first = true;
    vnc.write_all(&vm::rfb_update_request(false, vm_width as u16, vm_height as u16)).map_err(io("RFB update request"))?;
    vnc.set_read_timeout(Some(Duration::from_millis(1_000))).map_err(io("timeout"))?;

    while !stop.load(Ordering::SeqCst) {
        let mut kind = [0u8; 1];
        match vnc.read_exact(&mut kind) {
            Ok(()) => {}
            Err(error) if matches!(error.kind(), std::io::ErrorKind::WouldBlock | std::io::ErrorKind::TimedOut) => continue,
            Err(error) => return Err(format!("QEMU's display socket: {error}")),
        }
        // A whole message must arrive once it has started.
        vnc.set_read_timeout(Some(Duration::from_secs(10))).map_err(io("timeout"))?;
        match kind[0] {
            0 => {
                let mut head = [0u8; 3];
                vnc.read_exact(&mut head).map_err(io("RFB update"))?;
                let rects = u16::from_be_bytes([head[1], head[2]]);
                stats.updates.fetch_add(1, Ordering::Relaxed);
                // Where the VM's screen sits on the monitor: centred when smaller, cropped when larger.
                let (offset_x, offset_y) = (width.saturating_sub(vm_width) / 2, height.saturating_sub(vm_height) / 2);
                let mut damage = Dirty::default();
                for _ in 0..rects {
                    let mut header = [0u8; 12];
                    vnc.read_exact(&mut header).map_err(io("RFB rectangle"))?;
                    let rect = RfbRect::parse(&header);
                    if rect.encoding == vm::RFB_ENCODING_DESKTOP_SIZE {
                        (vm_width, vm_height) = (rect.width as u32, rect.height as u32);
                        for pixel in frame.chunks_exact_mut(4) {
                            pixel.copy_from_slice(&[0, 0, 0, 255]);
                        }
                        damage.add(0, 0, width, height);
                        continue;
                    }
                    if rect.encoding != vm::RFB_ENCODING_RAW {
                        return Err(format!("QEMU sent encoding {} which was not asked for", rect.encoding));
                    }
                    let mut line = vec![0u8; rect.width as usize * 4];
                    for y in 0..rect.height as u32 {
                        vnc.read_exact(&mut line).map_err(io("RFB pixels"))?;
                        let (target_x, target_y) = (rect.x as u32 + offset_x, rect.y as u32 + y + offset_y);
                        if target_y >= height || target_x >= width {
                            continue;
                        }
                        let visible = (rect.width as u32).min(width - target_x) as usize * 4;
                        let at = target_y as usize * row + target_x as usize * 4;
                        frame[at..at + visible].copy_from_slice(&line[..visible]);
                    }
                    stats.rects.fetch_add(1, Ordering::Relaxed);
                    stats.bytes.fetch_add(rect.payload_bytes() as u64, Ordering::Relaxed);
                    let (x, y) = ((rect.x as u32 + offset_x).min(width), (rect.y as u32 + offset_y).min(height));
                    damage.add(x, y, (rect.width as u32).min(width - x), (rect.height as u32).min(height - y));
                }
                stats.vm_width.store(vm_width as u64, Ordering::Relaxed);
                stats.vm_height.store(vm_height as u64, Ordering::Relaxed);
                if let Some((x, y, w, h)) = damage.take() {
                    for pending in dirty.iter_mut() {
                        pending.add(x, y, w, h);
                    }
                    // Bring the back buffer up to date with everything it missed, then flip.
                    if let Some((bx, by, bw, bh)) = dirty[back].take() {
                        let target = mapped[back].bytes();
                        for line in by..by + bh {
                            let from = line as usize * row + bx as usize * 4;
                            let to = line as usize * stride + bx as usize * 4;
                            target[to..to + bw as usize * 4].copy_from_slice(&frame[from..from + bw as usize * 4]);
                        }
                    }
                    flips += 1;
                    // Verify the first frame, every 300th, and on request.
                    let verify = first || flips % 300 == 0 || stats.verify_now.swap(false, Ordering::SeqCst);
                    first = false;
                    let crc = if verify { vm::crc32_rgb(&frame, width, height, row) } else { 0 };
                    sink.write_all(&vm::scanout_flip(back as u32, flips, x, y, w, h, if verify { vm::SCANOUT_FLIP_VERIFY } else { 0 }, crc)).map_err(io("scanout flip"))?;
                    sink.read_exact(&mut message).map_err(io("scanout flip-done"))?;
                    if let (true, ScanoutReply::FlipDone { flags, host_cpu_crc, host_gpu_crc, present_us, .. }) = (verify, vm::parse_scanout(&message)?) {
                        let cpu_ok = flags & vm::SCANOUT_DONE_CPU_MATCH != 0;
                        let gpu_ok = flags & vm::SCANOUT_DONE_GPU_MATCH != 0;
                        // Without an attached output the host GPU has nothing to read back.
                        let gpu_checked = host_gpu_crc != 0 || gpu_ok;
                        let passed = cpu_ok && (gpu_ok || !gpu_checked);
                        if passed && gpu_checked {
                            stats.verified.fetch_add(1, Ordering::Relaxed);
                        } else if !passed {
                            stats.failed.fetch_add(1, Ordering::Relaxed);
                        }
                        *stats.last_check.lock().unwrap() = json!({
                            "frame": flips, "vm_crc": format!("{crc:08x}"), "host_cpu_crc": format!("{host_cpu_crc:08x}"),
                            "host_gpu_crc": if gpu_checked { json!(format!("{host_gpu_crc:08x}")) } else { Value::Null },
                            "cpu_match": cpu_ok, "gpu_match": gpu_ok, "present_us": present_us,
                        });
                        crate::log!("vm: pixel check frame {flips}: vm {crc:08x} host-cpu {host_cpu_crc:08x} host-gpu {host_gpu_crc:08x} -> {}", if passed { "MATCH" } else { "MISMATCH" });
                    }
                    stats.flips.fetch_add(1, Ordering::Relaxed);
                    back = (back + 1) % mapped.len();
                    *stats.last.lock().unwrap() = format!("presenting {vm_width}x{vm_height}");
                }
                // Nobody is looking: ask for the next update only once in a while.
                if !watched() {
                    std::thread::sleep(Duration::from_millis(500));
                }
                vnc.write_all(&vm::rfb_update_request(true, vm_width as u16, vm_height as u16)).map_err(io("RFB update request"))?;
            }
            // SetColourMapEntries: not used with true colour, but skip it correctly.
            1 => {
                let mut head = [0u8; 5];
                vnc.read_exact(&mut head).map_err(io("RFB colour map"))?;
                let mut skip = vec![0u8; u16::from_be_bytes([head[3], head[4]]) as usize * 6];
                vnc.read_exact(&mut skip).map_err(io("RFB colour map"))?;
            }
            2 => {}
            // ServerCutText: the VM's clipboard, announced by its console.
            3 => {
                let mut head = [0u8; 7];
                vnc.read_exact(&mut head).map_err(io("RFB cut text"))?;
                let mut text = vec![0u8; u32::from_be_bytes([head[3], head[4], head[5], head[6]]).min(1 << 20) as usize];
                vnc.read_exact(&mut text).map_err(io("RFB cut text"))?;
            }
            other => return Err(format!("unknown RFB message {other}")),
        }
        vnc.set_read_timeout(Some(Duration::from_millis(1_000))).map_err(io("timeout"))?;
    }
    let _ = sink.write_all(&vm::scanout_bye());
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::net::UnixListener as StdUnixListener;

    /// Sends one scanout message with file descriptors attached.
    fn send_with_fds(socket: &StdUnixStream, bytes: &[u8], fds: &[i32]) {
        let mut iov = libc::iovec { iov_base: bytes.as_ptr() as *mut libc::c_void, iov_len: bytes.len() };
        let mut control = [0u64; 16];
        // SAFETY: test helper; buffers outlive the call and the control block fits `fds`.
        unsafe {
            let mut header: libc::msghdr = std::mem::zeroed();
            header.msg_iov = &mut iov;
            header.msg_iovlen = 1;
            header.msg_control = control.as_mut_ptr() as *mut libc::c_void;
            header.msg_controllen = libc::CMSG_SPACE((fds.len() * 4) as u32) as _;
            let cmsg = libc::CMSG_FIRSTHDR(&header);
            (*cmsg).cmsg_level = libc::SOL_SOCKET;
            (*cmsg).cmsg_type = libc::SCM_RIGHTS;
            (*cmsg).cmsg_len = libc::CMSG_LEN((fds.len() * 4) as u32) as _;
            std::ptr::copy_nonoverlapping(fds.as_ptr() as *const u8, libc::CMSG_DATA(cmsg), fds.len() * 4);
            assert!(libc::sendmsg(socket.as_raw_fd(), &header, 0) > 0);
        }
    }

    /// A VM with a 4x2 screen on a monitor of 8x4 pixels whose rows are 12 pixels apart: the
    /// bridge must centre the picture, honour the row pitch, keep both buffers complete, and
    /// its pixel check must agree with what the sink reads from the shared memory.
    #[test]
    fn the_display_bridge_carries_vm_frames_into_scanout_buffers() {
        let dir = std::env::temp_dir().join(format!("svbox-bridge-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        let (vnc_path, sink_path) = (dir.join("vnc.sock"), dir.join("scanout.sock"));
        let vnc_listener = StdUnixListener::bind(&vnc_path).unwrap();
        let sink_listener = StdUnixListener::bind(&sink_path).unwrap();
        const STRIDE: usize = 48;
        const SIZE: usize = STRIDE * 4;
        let buffer_files: Vec<fs::File> = (0..2)
            .map(|index| {
                let path = dir.join(format!("buffer{index}"));
                let file = fs::OpenOptions::new().read(true).write(true).create(true).truncate(true).open(&path).unwrap();
                file.set_len(SIZE as u64).unwrap();
                file
            })
            .collect();

        // The first frame: eight distinct pixels. The second: one pixel changes.
        let first: Vec<u8> = (0..8u8).flat_map(|n| [10 + n, 100 + n, 200 + n, 0]).collect();
        let first_frame = first.clone();
        let qemu = std::thread::spawn(move || {
            let (mut stream, _) = vnc_listener.accept().unwrap();
            stream.write_all(b"RFB 003.008\n").unwrap();
            let mut version = [0u8; 12];
            stream.read_exact(&mut version).unwrap();
            assert_eq!(&version, vm::RFB_VERSION);
            stream.write_all(&[1, 1]).unwrap(); // one security type: None
            let mut choice = [0u8; 1];
            stream.read_exact(&mut choice).unwrap();
            stream.write_all(&[0, 0, 0, 0]).unwrap();
            stream.read_exact(&mut choice).unwrap(); // ClientInit
            let mut init = vec![0, 4, 0, 2];
            init.extend([0u8; 16]);
            init.extend(4u32.to_be_bytes());
            init.extend(b"QEMU");
            stream.write_all(&init).unwrap();
            // SetPixelFormat (20) + SetEncodings (12) + the first, non-incremental request (10).
            let mut setup = [0u8; 42];
            stream.read_exact(&mut setup).unwrap();
            assert_eq!(&setup[..20], &vm::rfb_set_pixel_format());
            assert_eq!(setup[32..34], [3, 0]);
            let mut update = vec![0u8, 0, 0, 1, 0, 0, 0, 0, 0, 4, 0, 2, 0, 0, 0, 0];
            update.extend(&first_frame);
            stream.write_all(&update).unwrap();
            let mut request = [0u8; 10];
            stream.read_exact(&mut request).unwrap();
            assert_eq!(request[..2], [3, 1], "later requests are incremental");
            // One pixel at (3, 1) turns white.
            stream.write_all(&[0, 0, 0, 1, 0, 3, 0, 1, 0, 1, 0, 1, 0, 0, 0, 0, 255, 255, 255, 0]).unwrap();
            stream.read_exact(&mut request).unwrap();
            // Keep the connection open until the bridge is told to stop.
            let _ = stream.read(&mut request);
        });

        let fds: Vec<i32> = buffer_files.iter().map(|file| file.as_raw_fd()).collect();
        let files_dir = dir.clone();
        let sink = std::thread::spawn(move || {
            let (mut stream, _) = sink_listener.accept().unwrap();
            let mut hello = [0u8; 64];
            stream.read_exact(&mut hello).unwrap();
            assert_eq!(hello, vm::scanout_hello(4, 2, 2));
            send_with_fds(&stream, &vm::scanout_message(2, &[1, 8, 4, STRIDE as u32, 0x3432_4241, 0, 0, 2, SIZE as u32, 90]), &fds);
            stream.write_all(&vm::scanout_message(3, &[])).unwrap();
            // An EDID whose preferred mode is 8x4.
            let mut edid = [0u8; 128];
            edid[56] = 8;
            edid[59] = 4;
            stream.write_all(&edid).unwrap();
            let mut flips = Vec::new();
            loop {
                let mut message = [0u8; 64];
                if stream.read_exact(&mut message).is_err() {
                    break;
                }
                let words: Vec<u32> = message.chunks_exact(4).map(|chunk| u32::from_le_bytes(chunk.try_into().unwrap())).collect();
                if words[1] != 4 {
                    break;
                }
                let (buffer, frame, flags, guest_crc) = (words[2], words[3], words[8], words[9]);
                let content = fs::read(files_dir.join(format!("buffer{buffer}"))).unwrap();
                let host_crc = vm::crc32_rgb(&content, 8, 4, STRIDE);
                let matches = if flags & vm::SCANOUT_FLIP_VERIFY != 0 && host_crc == guest_crc { vm::SCANOUT_DONE_CPU_MATCH | vm::SCANOUT_DONE_GPU_MATCH } else { 0 };
                flips.push((buffer, frame, [words[4], words[5], words[6], words[7]], flags, content));
                stream.write_all(&vm::scanout_message(5, &[buffer, frame, matches | 8, host_crc, host_crc, 100])).unwrap();
            }
            flips
        });

        let stats = Arc::new(BridgeStats::default());
        let stop = Arc::new(AtomicBool::new(false));
        let (bridge_stats, bridge_stop) = (stats.clone(), stop.clone());
        let bridge = std::thread::spawn(move || bridge_session(&vnc_path, &sink_path, &bridge_stats, &bridge_stop, &|| true));
        for _ in 0..500 {
            if stats.flips.load(Ordering::SeqCst) >= 2 {
                break;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        stop.store(true, Ordering::SeqCst);
        assert_eq!(bridge.join().unwrap(), Ok(()));
        let flips = sink.join().unwrap();
        drop(qemu);

        assert_eq!(flips.len(), 2);
        // Frame 1 goes to buffer 0 with the whole monitor as damage (it starts out black).
        let (buffer, frame, damage, flags, content) = &flips[0];
        assert_eq!((*buffer, *frame, *damage), (0, 1, [2, 1, 4, 2]));
        assert_ne!(flags & vm::SCANOUT_FLIP_VERIFY, 0, "the first frame is verified");
        // The 4x2 picture sits centred: columns 2..6, rows 1..3, rows 48 bytes apart.
        assert_eq!(&content[STRIDE + 8..STRIDE + 24], &first[..16]);
        assert_eq!(&content[2 * STRIDE + 8..2 * STRIDE + 24], &first[16..]);
        // Around it the monitor is black and opaque.
        assert_eq!(&content[..4], &[0, 0, 0, 255]);
        assert_eq!(&content[STRIDE + 24..STRIDE + 28], &[0, 0, 0, 255]);
        // Frame 2 goes to the other buffer, which must hold the whole picture, not only the
        // pixel that changed.
        let (buffer, frame, damage, _, content) = &flips[1];
        assert_eq!((*buffer, *frame, *damage), (1, 2, [5, 2, 1, 1]));
        assert_eq!(&content[STRIDE + 8..STRIDE + 24], &first[..16]);
        assert_eq!(&content[2 * STRIDE + 8..2 * STRIDE + 20], &first[16..28]);
        assert_eq!(&content[2 * STRIDE + 20..2 * STRIDE + 24], &[255, 255, 255, 0]);

        assert_eq!(stats.verified.load(Ordering::SeqCst), 1);
        assert_eq!(stats.failed.load(Ordering::SeqCst), 0);
        assert!(stats.edid_ok.load(Ordering::SeqCst));
        assert_eq!((stats.vm_width.load(Ordering::SeqCst), stats.vm_height.load(Ordering::SeqCst), stats.stride_bytes.load(Ordering::SeqCst)), (4, 2, 48));
        assert_eq!(stats.last_check.lock().unwrap()["cpu_match"], true);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn dirty_rectangles_accumulate_per_buffer() {
        let mut dirty = Dirty::default();
        assert_eq!(dirty.take(), None);
        dirty.add(10, 10, 5, 5);
        dirty.add(0, 12, 4, 20);
        assert_eq!(dirty.take(), Some((0, 10, 15, 22)));
        assert_eq!(dirty.take(), None);
    }
}

/// "exit status 1" / "signal 9" for a finished child, however the wait result came back.
fn exit_text(status: &std::io::Result<std::process::ExitStatus>) -> String {
    use std::os::unix::process::ExitStatusExt;
    match status {
        Ok(status) => match (status.code(), status.signal()) {
            (Some(code), _) => format!("exit status {code}"),
            (None, Some(signal)) => format!("signal {signal}"),
            (None, None) => "unknown status".to_string(),
        },
        Err(error) => format!("wait failed: {error}"),
    }
}
