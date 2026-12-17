//! Supervision of the desktop services and the GPU ladder (part of the daemon).
//!
//! The decisions are in [`crate::desktop`] and [`crate::gpu`]; this file runs the processes,
//! keeps them in the wanted state and mirrors what happened into the snapshot.

use super::*;
use crate::desktop::{self, DesktopConfig, DisplayServer, Framebuffer, FramebufferKind, Installed, Paths, ServiceStatus};
use crate::gpu::{self, GpuFacts, GpuPlan, GpuTier};
use std::os::unix::io::{AsRawFd, OwnedFd};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Unit {
    XServer,
    Session,
    CodeServer,
    /// The guest's PulseAudio, feeding the audio bridge.
    Audio,
}

impl Unit {
    fn name(self) -> &'static str {
        match self {
            Unit::XServer => "x-server",
            Unit::Session => "session",
            Unit::CodeServer => "code-server",
            Unit::Audio => "audio",
        }
    }
}

/// Desktop state kept by the daemon.
pub(super) struct DesktopRuntime {
    pub x: ServiceStatus,
    pub session: ServiceStatus,
    pub code_server: ServiceStatus,
    pub audio: ServiceStatus,
    /// Programs started on the desktop with `desktop_spawn`: (pid, command).
    pub spawned: Vec<(i32, String)>,
    /// MIT-MAGIC-COOKIE-1 of this daemon run.
    pub cookie: [u8; 16],
    /// The X server's framebuffer memory while it runs in memfd mode.
    pub fb_memfd: Option<OwnedFd>,
    /// How the display core gets at the framebuffer of the running X server.
    pub fb: Option<Framebuffer>,
    pub fb_generation: u64,
    pub code_password: String,
    pub code_healthy: bool,
    pub gpu_facts: GpuFacts,
    pub gpu_plan: Option<GpuPlan>,
    /// Telemetry reported by the display core (through the Android glue).
    pub display_status: Value,
    pub probing: bool,
    /// When Game Mode was entered, and the RAM figures around that switch.
    pub game_since_ms: u64,
    pub game_reclaim: Option<crate::game::Reclaim>,
    pub offline_since_ms: u64,
}

impl DesktopRuntime {
    pub fn new() -> DesktopRuntime {
        let mut cookie = [0u8; 16];
        random_bytes(&mut cookie);
        DesktopRuntime {
            x: ServiceStatus::off(),
            session: ServiceStatus::off(),
            code_server: ServiceStatus::off(),
            audio: ServiceStatus::off(),
            spawned: Vec::new(),
            cookie,
            fb_memfd: None,
            fb: None,
            fb_generation: 0,
            code_password: String::new(),
            code_healthy: false,
            gpu_facts: GpuFacts::default(),
            gpu_plan: None,
            display_status: Value::Null,
            probing: false,
            game_since_ms: 0,
            game_reclaim: None,
            offline_since_ms: 0,
        }
    }

    fn status_mut(&mut self, unit: Unit) -> &mut ServiceStatus {
        match unit {
            Unit::XServer => &mut self.x,
            Unit::Session => &mut self.session,
            Unit::CodeServer => &mut self.code_server,
            Unit::Audio => &mut self.audio,
        }
    }
}

fn random_bytes(out: &mut [u8]) {
    use std::io::Read;
    let filled = fs::File::open("/dev/urandom").and_then(|mut file| file.read_exact(out)).is_ok();
    if !filled {
        // Never expected on Linux; fall back to something unpredictable enough to keep going.
        let seed = now_ms() ^ (std::process::id() as u64) << 32;
        for (index, byte) in out.iter_mut().enumerate() {
            *byte = (seed.rotate_left(index as u32 * 7) ^ (index as u64 * 0x9E37_79B9)) as u8;
        }
    }
}

/// Anonymous shared memory for the X framebuffer. `None` where memfd does not exist.
#[cfg(any(target_os = "linux", target_os = "android"))]
fn create_fb_memfd() -> Option<OwnedFd> {
    use std::os::unix::io::FromRawFd;
    // SAFETY: plain syscall; the returned descriptor is owned by the OwnedFd.
    let fd = unsafe { libc::memfd_create(c"svbox-x-framebuffer".as_ptr(), libc::MFD_CLOEXEC) };
    (fd >= 0).then(|| unsafe { OwnedFd::from_raw_fd(fd) })
}

#[cfg(not(any(target_os = "linux", target_os = "android")))]
fn create_fb_memfd() -> Option<OwnedFd> {
    None
}

impl Shared {
    pub(super) fn paths(&self) -> Paths {
        Paths::new(&self.layout)
    }

    /// Environment of guest processes: network, GPU rung, and the display once it is up.
    pub(super) fn guest_env_all(&self) -> BTreeMap<String, String> {
        let st = self.st();
        let mut env = st.guest_env.clone();
        if let Some(plan) = &st.desktop.gpu_plan {
            env.extend(plan.env.clone());
        }
        let config = &st.config.desktop;
        if config.enabled && (st.desktop.x.running() || config.server == DisplayServer::Wayland) {
            env.extend(desktop::display_env_for(config.server, st.desktop.x.running()));
        }
        if config.audio {
            env.extend(desktop::audio_env());
        }
        if config.gamepad {
            env.extend(desktop::gamepad_env());
        }
        env
    }

    /// Environment of a program that runs on the desktop (the session, the game session, a
    /// spawned program): the guest environment plus the gamepad shim while the bridge is on.
    pub(super) fn desktop_env(&self) -> BTreeMap<String, String> {
        let mut env = self.guest_env_all();
        if self.st().config.desktop.gamepad {
            desktop::gamepad_preload(&mut env, Installed::detect(&self.layout).gamepad_shim);
        }
        env
    }

    /// Environment of the game session: everything a desktop program gets, plus the Game
    /// Profile's variables (overlay, translator, audio latency).
    pub(super) fn game_env(&self) -> BTreeMap<String, String> {
        let mut env = self.desktop_env();
        env.extend(crate::game::session_env(&self.st().config.game));
        env
    }

    fn set_unit(&self, unit: Unit, state: &str, detail: impl Into<String>, pid: Option<i32>) {
        let detail = detail.into();
        let mut st = self.st();
        let status = st.desktop.status_mut(unit);
        if status.state != state || status.detail != detail || status.pid != pid {
            crate::log!("desktop: {} {state} {detail}", unit.name());
            if status.state != state {
                status.since_ms = now_ms();
            }
            status.state = state.into();
            status.detail = detail;
            status.pid = pid;
            drop(st);
            if unit == Unit::XServer {
                // Sessions started from now on see (or stop seeing) DISPLAY.
                self.refresh_gpu();
            }
            self.bump();
        }
    }

    /// Pushes the persisted desktop settings into the supervision loops.
    pub(super) fn apply_desktop(&self) {
        let config: DesktopConfig = self.st().config.desktop.clone();
        self.x_want.send_if_modified(|want| std::mem::replace(want, config.enabled) != config.enabled);
        self.session_want.send_if_modified(|want| std::mem::replace(want, config.enabled) != config.enabled);
        self.code_want.send_if_modified(|want| std::mem::replace(want, config.code_server.enabled) != config.code_server.enabled);
        self.audio_want.send_if_modified(|want| std::mem::replace(want, config.audio) != config.audio);
        if !desktop::sync_gamepad_nodes(&self.layout.input_dir(), &self.layout.input_sys_dir(), config.gamepad) {
            crate::log!("desktop: cannot update the gamepad node in {}", self.layout.input_dir().display());
        }
        self.bump();
    }

    /// Makes `config` the desktop configuration: persists it, pushes it into the supervision
    /// loops and restarts what cannot pick the change up while running.
    pub(super) fn set_desktop_config(&self, config: DesktopConfig) -> Result<(), String> {
config.validate()?;
        let previous = std::mem::replace(&mut self.st().config.desktop, config.clone());
        self.save_config();
        crate::log!(
            "desktop: enabled {}, {} on {:?}, server {:?}, session {:?}, presenter {:?}, audio {}{}, gamepad {}, code-server {}",
            config.enabled,
            config.resolution.label(),
            config.backend,
            config.server,
            config.session,
            config.presenter,
            config.audio,
            if config.audio_low_latency { " (low latency)" } else { "" },
            config.gamepad,
            config.code_server.enabled
        );
        self.apply_desktop();
        // Another display server means another X server and a session on it.
        if previous.server != config.server && config.enabled {
            let _ = self.x_restart.send(now_ms());
            let _ = self.session_restart.send(now_ms());
        } else if previous.session != config.session && config.enabled {
            // Desktop and game session are different programs on the same server.
            let _ = self.session_restart.send(now_ms());
        }
        // The sound server reads its fragment settings when it starts.
        if previous.audio_low_latency != config.audio_low_latency && config.audio {
            let _ = self.audio_restart.send(now_ms());
        }
        // Settings a running service cannot pick up are applied by restarting it.
        if previous.code_server != config.code_server && config.code_server.enabled {
            let _ = self.code_restart.send(now_ms());
        }
        if previous.framebuffer != config.framebuffer && config.enabled {
            let _ = self.x_restart.send(now_ms());
        }
        Ok(())
    }

    // ---- Game Profile ---------------------------------------------------------------------------

    /// Applies a whole settings change computed by [`crate::game`]: desktop, RAM limits and
    /// network mode, each through the path a manual change takes.
    fn apply_game_change(self: &Arc<Self>, next: crate::config::CoreConfig) -> Result<(), String> {
        next.desktop.validate()?;
        next.ram.validate()?;
        let (net_changed, desktop_changed) = {
            let mut st = self.st();
            let changed = (st.config.net != next.net, st.config.desktop != next.desktop);
            st.config.game = next.game.clone();
            st.config.ram = next.ram;
            st.config.net = next.net.clone();
            changed
        };
        if desktop_changed {
            self.set_desktop_config(next.desktop.clone())?;
        } else {
            self.save_config();
        }
        if net_changed {
            crate::log!("net: mode {:?} (game profile)", next.net.mode);
            self.apply_net();
        }
        self.bump();
        Ok(())
    }

    /// Turns Game Mode on or off and measures what stopping the desktop profile gave back.
    async fn game_set(self: &Arc<Self>, request: &Value) -> Result<Value, String> {
        let mut config = self.st().config.clone();
        if let Some(value) = request.get("launcher") {
            config.game.launcher = serde_json::from_value(value.clone()).map_err(|_| format!("unknown launcher {value} (SteamBigPicture, Command)"))?;
        }
        if let Some(command) = request.get("command").and_then(Value::as_str) {
            config.game.command = command.chars().take(600).collect();
        }
        if let Some(value) = request.get("mangohud").and_then(Value::as_bool) {
            config.game.mangohud = value;
        }
        let was_active = config.game.active;
        let next = match request.get("active").and_then(Value::as_bool) {
            Some(true) => crate::game::enter(&config),
            Some(false) => crate::game::exit(&config),
            None => config,
        };
        let now_active = next.game.active;
        if now_active && !was_active {
            let mut st = self.st();
            st.desktop.game_since_ms = now_ms();
            st.desktop.game_reclaim = Some(crate::game::Reclaim { guest_before_mb: st.ram.guest_pss_mb.unwrap_or(0), available_before_mb: st.ram.available_mb.unwrap_or(0), ..crate::game::Reclaim::default() });
        }
        let launcher_changed = was_active && now_active && self.st().config.game != next.game;
        self.apply_game_change(next)?;
        if launcher_changed {
            // Same session kind, another launcher or overlay setting: start it again.
            let _ = self.session_restart.send(now_ms());
        }
        if now_active && !was_active {
            crate::log!("game: Game Mode on");
            // The desktop services need a moment to go away; then note what that freed.
            let shared = self.clone();
            tokio::spawn(async move {
                tokio::time::sleep(Duration::from_secs(25)).await;
                let mut st = shared.st();
                let (guest, available) = (st.ram.guest_pss_mb.unwrap_or(0), st.ram.available_mb.unwrap_or(0));
                if let Some(reclaim) = st.desktop.game_reclaim.as_mut() {
                    reclaim.guest_after_mb = Some(guest);
                    reclaim.available_after_mb = Some(available);
                    crate::log!("game: guest PSS {} -> {} MB, MemAvailable {} -> {} MB", reclaim.guest_before_mb, guest, reclaim.available_before_mb, available);
                }
                drop(st);
                shared.bump();
            });
        } else if !now_active && was_active {
            crate::log!("game: Game Mode off, desktop settings restored");
            self.st().desktop.game_since_ms = 0;
        }
        Ok(self.game_snapshot(&self.st()))
    }

    pub(super) fn game_snapshot(&self, st: &St) -> Value {
        let installed = Installed::detect(&self.layout);
        let rootfs = self.layout.rootfs();
        let has = |path: &str| rootfs.join(path.trim_start_matches('/')).exists();
        let reclaim = st.desktop.game_reclaim.map(|reclaim| {
            json!({
                "guest_before_mb": reclaim.guest_before_mb,
                "guest_after_mb": reclaim.guest_after_mb,
                "available_before_mb": reclaim.available_before_mb,
                "available_after_mb": reclaim.available_after_mb,
                "guest_freed_mb": reclaim.guest_freed_mb(),
                "available_gained_mb": reclaim.available_gained_mb(),
            })
        });
        json!({
            "config": st.config.game,
            "active": st.config.game.active,
            "since_ms": st.desktop.game_since_ms,
            "offline_proof": {"active": st.config.game.offline_proof(), "since_ms": st.desktop.offline_since_ms, "returns_to": st.config.game.net_before_offline},
            "net_mode": st.config.net.mode,
            "reclaim": reclaim,
            "session": st.desktop.session,
            "ram_limits": st.config.ram,
            "installed": {
                "game_session": installed.game_session,
                "gamepad_shim": installed.gamepad_shim,
                "fex": has("/usr/bin/FEX"),
                "steam": has("/opt/svbox/steam-launcher/usr/lib/steam/bin_steam.sh"),
                "big_picture": has("/opt/svbox/bigpicture/bin/pegasus-fe") && has("/opt/svbox/stage4/bin/svbox-bigpicture"),
                "cyberpunk2077": has("/opt/svbox/stage4/cyberpunk2077/run.sh"),
                "proton": has("/opt/svbox/proton/current"),
                "mangohud": has("/usr/bin/mangohud"),
                // Steam's graphical client runs its interface in a container that needs user
                // namespaces. The guest shares this process's kernel: if it has them, this file exists.
                // Pegasus Frontend + gameOS (`big_picture`) does NOT require user namespaces.
                "user_namespaces": std::path::Path::new("/proc/self/ns/user").exists(),
            },
        })
    }

    // ---- GPU ladder -------------------------------------------------------------------------

    /// Re-reads what the guest has installed, recomputes the plan and rewrites the login-shell
    /// profile so SSH sessions use the same rung as the desktop.
    pub(super) fn refresh_gpu(&self) {
        let rootfs = self.layout.rootfs();
        let has = |path: &str| rootfs.join(path.trim_start_matches('/')).exists();
        let installed = self.backend.ready().is_ok();
        let (plan, x_running) = {
            let mut st = self.st();
            let facts = &mut st.desktop.gpu_facts;
            facts.kgsl_node = std::path::Path::new(gpu::KGSL_NODE).exists();
            facts.turnip_icd = has(gpu::TURNIP_ICD);
            facts.wrapper_icd = has(gpu::WRAPPER_ICD);
            facts.venus_icd = has(gpu::VENUS_ICD);
            facts.venus_server = self.layout.display_dir().join("vtest.sock").exists();
            facts.lavapipe_icd = has(gpu::LAVAPIPE_ICD);
            let plan = gpu::plan(&st.config.gpu, &st.desktop.gpu_facts);
            if st.desktop.gpu_plan.as_ref().map(|old| (old.effective, &old.env)) != Some((plan.effective, &plan.env)) {
                crate::log!("gpu: requested {} effective {} {:?}", plan.requested.label(), plan.effective.label(), plan.notes);
            }
            st.desktop.gpu_plan = Some(plan.clone());
            let config = &st.config.desktop;
            let mut display = BTreeMap::new();
            if config.enabled && (st.desktop.x.running() || config.server == DisplayServer::Wayland) {
                display.extend(desktop::display_env_for(config.server, st.desktop.x.running()));
            }
            if config.audio {
                display.extend(desktop::audio_env());
            }
            (plan, (!display.is_empty()).then_some(display))
        };
        if installed {
            let display = x_running;
            let script = gpu::profile_script(&plan, display.as_ref());
            if let Err(error) = backend::write_if_changed(&rootfs.join("etc/profile.d/spatialvbox-gpu.sh"), &script) {
                crate::log!("gpu: cannot write profile script: {error}");
            }
        }
    }

    /// Runs `vulkaninfo` inside the guest with one rung's environment and records the result.
    pub(super) async fn gpu_probe(self: &Arc<Self>, tier: GpuTier) -> gpu::Probe {
        let config = self.st().config.gpu.clone();
        let mut env = self.st().guest_env.clone();
        env.extend(gpu::probe_env(tier, &config));
        let probe = match self.guest_exec_with(gpu::probe_script(), Duration::from_secs(40), env).await {
            Ok((code, output)) => gpu::parse_probe(code, &output, now_ms()),
            Err(error) => gpu::Probe { ok: false, detail: error, t_ms: now_ms(), ..gpu::Probe::default() },
        };
        crate::log!("gpu: probe {} -> {} ({})", tier.label(), if probe.ok { "ok" } else { "FAILED" }, probe.detail);
        self.st().desktop.gpu_facts.probes.insert(tier, probe.clone());
        self.refresh_gpu();
        self.bump();
        probe
    }

    /// Probes every rung that is installed, starting with the requested one, so the ladder
    /// shown to the user (and the automatic fallback) rests on what the drivers really did.
    pub(super) fn spawn_gpu_probes(self: &Arc<Self>) {
        {
            let mut st = self.st();
            if st.desktop.probing || st.guest != GuestState::Running {
                return;
            }
            st.desktop.probing = true;
        }
        let shared = self.clone();
        tokio::spawn(async move {
            shared.refresh_gpu();
            let (requested, facts) = {
                let st = shared.st();
                (st.config.gpu.tier, st.desktop.gpu_facts.clone())
            };
            let installed = |tier: GpuTier| match tier {
                GpuTier::L1 => facts.kgsl_node && facts.turnip_icd,
                GpuTier::L2 => facts.wrapper_icd,
                GpuTier::L3 => facts.venus_icd && facts.venus_server,
                GpuTier::L4 => facts.lavapipe_icd,
            };
            let mut order = vec![requested];
            order.extend(GpuTier::LADDER.into_iter().filter(|tier| *tier != requested));
            for tier in order.into_iter().filter(|tier| installed(*tier)) {
                shared.gpu_probe(tier).await;
            }
            shared.st().desktop.probing = false;
            shared.bump();
        });
    }

    // ---- snapshot ---------------------------------------------------------------------------

    pub(super) fn desktop_snapshot(&self, st: &St) -> (Value, Value) {
        let paths = self.paths();
        let desktop = &st.desktop;
        let config = &st.config.desktop;
        let display_core = desktop::display_core_config_for(&paths, config, desktop.x.running(), desktop.fb.as_ref(), &desktop.cookie);
        let (width, height) = config.resolution.size();
        let value = json!({
            "config": config,
            "installed": Installed::detect(&self.layout),
            "width": width,
            "height": height,
            "x": desktop.x,
            "session": desktop.session,
            "audio": desktop.audio,
            "spawned": desktop.spawned.iter().map(|(pid, command)| json!({"pid": pid, "command": command})).collect::<Vec<_>>(),
            "code_server": {
                "status": desktop.code_server,
                "url": desktop::code_server_url(&config.code_server),
                "healthy": desktop.code_healthy,
                "password": if config.code_server.require_password { desktop.code_password.as_str() } else { "" },
            },
            "framebuffer": match &desktop.fb {
                Some(Framebuffer::File(path)) => json!({"kind": "file", "path": path}),
                Some(Framebuffer::Handoff { generation }) => json!({"kind": "memfd", "generation": generation}),
                None => Value::Null,
            },
            "display_core": display_core,
            "display": desktop.display_status,
            "gpu_budget_mb": desktop::GPU_SOFT_BUDGET >> 20,
            "gpu_estimate_mb": config.resolution.gpu_bytes() >> 20,
        });
        let gpu = json!({
            "config": st.config.gpu,
            "plan": desktop.gpu_plan,
            "facts": desktop.gpu_facts,
            "probing": desktop.probing,
        });
        (value, gpu)
    }

    // ---- control operations -----------------------------------------------------------------

    pub(super) async fn handle_desktop(self: &Arc<Self>, op: &str, request: &Value) -> Option<Result<Value, String>> {
        let flag = |name: &str| request.get(name).and_then(Value::as_bool);
        let text = |name: &str| request.get(name).and_then(Value::as_str);
        Some(match op {
            "desktop_set" => (|| {
                let mut config = self.st().config.desktop.clone();
                if let Some(value) = flag("enabled") {
                    config.enabled = value;
                }
                if let Some(value) = request.get("resolution") {
                    config.resolution = serde_json::from_value(value.clone()).map_err(|_| format!("unknown resolution {value} (1080p, 2K, 4K)"))?;
                }
                if let Some(value) = request.get("backend") {
                    config.backend = serde_json::from_value(value.clone()).map_err(|_| format!("unknown display backend {value}"))?;
                }
                if let Some(value) = request.get("framebuffer") {
                    config.framebuffer = serde_json::from_value(value.clone()).map_err(|_| format!("unknown framebuffer kind {value}"))?;
                }
                if let Some(value) = request.get("server") {
                    config.server = serde_json::from_value(value.clone()).map_err(|_| format!("unknown display server {value} (X11, Wayland)"))?;
                }
                if let Some(value) = request.get("wayland_scale_120").and_then(Value::as_u64) {
                    config.wayland_scale_120 = value.min(10_000) as u32;
                }
                if let Some(value) = flag("audio") {
                    config.audio = value;
                }
                if let Some(value) = flag("audio_low_latency") {
                    config.audio_low_latency = value;
                }
                if let Some(value) = flag("gamepad") {
                    config.gamepad = value;
                }
                if let Some(value) = request.get("presenter") {
                    config.presenter = serde_json::from_value(value.clone()).map_err(|_| format!("unknown presenter {value} (Auto, Vulkan, Egl)"))?;
                }
                if let Some(value) = request.get("session") {
                    config.session = serde_json::from_value(value.clone()).map_err(|_| format!("unknown session {value} (Desktop, Game)"))?;
                }
                if let Some(code) = request.get("code_server") {
                    if let Some(value) = code.get("enabled").and_then(Value::as_bool) {
                        config.code_server.enabled = value;
                    }
                    if let Some(value) = code.get("port").and_then(Value::as_u64) {
                        config.code_server.port = u16::try_from(value).map_err(|_| "port out of range".to_string())?;
                    }
                    if let Some(value) = code.get("require_password").and_then(Value::as_bool) {
                        config.code_server.require_password = value;
                    }
                }
                self.set_desktop_config(config.clone())?;
                Ok(json!(config))
            })(),
            // One switch for the whole Game Profile: `{"op":"game_set","active":true}`. Optional
            // `launcher` (SteamBigPicture, Command), `command`, `mangohud`.
            "game_set" => self.game_set(request).await,
            // The offline proof, to be flipped while a game runs: network mode None and back.
            "game_offline" => (|| {
                let on = flag("enabled").ok_or("missing 'enabled'")?;
                let config = self.st().config.clone();
                let next = crate::game::set_offline_proof(&config, on);
                if on && !next.game.offline_proof() {
                    return Err("the network mode already is None; there is nothing to switch off".to_string());
                }
                self.st().desktop.offline_since_ms = if next.game.offline_proof() { now_ms() } else { 0 };
                crate::log!("game: offline proof {}", if next.game.offline_proof() { "on (network mode None)" } else { "off" });
                self.apply_game_change(next)?;
                Ok(self.game_snapshot(&self.st()))
            })(),
            "desktop_restart" => match text("unit") {
                Some("x") => self.x_restart.send(now_ms()).map(|_| json!({})).map_err(|e| e.to_string()),
                Some("session") => self.session_restart.send(now_ms()).map(|_| json!({})).map_err(|e| e.to_string()),
                Some("code_server") => self.code_restart.send(now_ms()).map(|_| json!({})).map_err(|e| e.to_string()),
                Some("audio") => self.audio_restart.send(now_ms()).map(|_| json!({})).map_err(|e| e.to_string()),
                other => Err(format!("unknown unit {other:?} (x, session, code_server, audio)")),
            },
            // Starts a program on the desktop that outlives this request (SSH sessions take
            // their children with them). Its output goes to a log file in the guest's /tmp.
            // `direct=true`: a Wayland program that presents with its own dma-bufs (no software WSI).
            "desktop_spawn" => self.desktop_spawn(text("sh").unwrap_or_default(), text("name").unwrap_or("app"), flag("direct").unwrap_or(false)).await,
            "desktop_kill" => {
                let pid = request.get("pid").and_then(Value::as_i64).map(|pid| pid as i32);
                let targets: Vec<i32> = self.st().desktop.spawned.iter().map(|(spawned, _)| *spawned).filter(|spawned| pid.is_none() || pid == Some(*spawned)).collect();
                let tree = Tree::scan();
                let mut pids = Vec::new();
                for target in &targets {
                    pids.push(*target);
                    pids.extend(tree.descendants(*target));
                }
                procfs::terminate(&pids).await;
                self.st().desktop.spawned.retain(|(spawned, _)| !targets.contains(spawned));
                self.bump();
                Ok(json!({"killed": targets}))
            }
            "gpu_set" => (|| {
                let mut config = self.st().config.gpu.clone();
                if let Some(value) = request.get("tier") {
                    config.tier = serde_json::from_value(value.clone()).map_err(|_| format!("unknown GPU tier {value} (L1..L4)"))?;
                }
                if let Some(value) = flag("auto_fallback") {
                    config.auto_fallback = value;
                }
                if let Some(value) = flag("tu_sysmem") {
                    config.tu_sysmem = value;
                }
                self.st().config.gpu = config.clone();
                self.save_config();
                self.refresh_gpu();
                self.spawn_gpu_probes();
                self.bump();
                Ok(json!({"config": config, "plan": self.st().desktop.gpu_plan}))
            })(),
            "gpu_probe" => {
                let tiers: Vec<GpuTier> = match request.get("tier") {
                    Some(value) => match serde_json::from_value(value.clone()) {
                        Ok(tier) => vec![tier],
                        Err(_) => return Some(Err(format!("unknown GPU tier {value}"))),
                    },
                    None => GpuTier::LADDER.to_vec(),
                };
                let mut results = serde_json::Map::new();
                for tier in tiers {
                    results.insert(tier.label().into(), json!(self.gpu_probe(tier).await));
                }
                Ok(json!({"probes": results, "plan": self.st().desktop.gpu_plan}))
            }
            // Answer of the Android glue to a `call` event.
            "glue_reply" => {
                let id = request.get("call_id").and_then(Value::as_u64).unwrap_or(0);
                if let Some(reply) = self.glue_pending.lock().unwrap().remove(&id) {
                    let _ = reply.send(request.get("result").cloned().unwrap_or(Value::Null));
                }
                Ok(json!({}))
            }
            // Pixel-exact captures and live statistics come from the display core, which lives
            // in the Android `:core` process next to its Surface.
            "display_capture" | "display_stats" => {
                let args = json!({"dir": text("dir")});
                self.glue_call(op, args, Duration::from_secs(40)).await
            }
            // Window management, clipboard and input-method operations of the display core, for
            // tooling: `{"op":"display_request","request":"clipboard_get","args":{}}`.
            "display_request" => {
                let args = json!({"request": text("request").unwrap_or(""), "args": request.get("args").cloned().unwrap_or_else(|| json!({}))});
                self.glue_call(op, args, Duration::from_secs(15)).await
            }
            // Telemetry of the display core, forwarded by the Android glue about once a second.
            "display_status" => {
                self.st().desktop.display_status = request.get("status").cloned().unwrap_or(Value::Null);
                Ok(json!({}))
            }
            _ => return None,
        })
    }

    /// Asks the Android glue (the subscribed control connection) to run `op` and waits for its
    /// `glue_reply`.
    pub(super) async fn glue_call(&self, op: &str, args: Value, limit: Duration) -> Result<Value, String> {
        let id = self.glue_seq.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let (tx, rx) = oneshot::channel();
        self.glue_pending.lock().unwrap().insert(id, tx);
        let line = format!("{}\n", json!({"event": "call", "call_id": id, "op": op, "args": args}));
        if self.glue_tx.send(line).is_err() {
            self.glue_pending.lock().unwrap().remove(&id);
            return Err("the Android service is not connected".into());
        }
        let answer = tokio::time::timeout(limit, rx).await;
        self.glue_pending.lock().unwrap().remove(&id);
        match answer {
            Ok(Ok(value)) => Ok(value),
            Ok(Err(_)) => Err("call was dropped".into()),
            Err(_) => Err(format!("the Android service did not answer '{op}' within {} s", limit.as_secs())),
        }
    }

    /// Runs `script` as a daemon child inside the guest, with the desktop environment.
    async fn desktop_spawn(self: &Arc<Self>, script: &str, name: &str, direct: bool) -> Result<Value, String> {
        if script.trim().is_empty() {
            return Err("missing 'sh'".into());
        }
        if let Some(reason) = self.guest_unavailable() {
            return Err(reason);
        }
        let name: String = name.chars().filter(|c| c.is_ascii_alphanumeric() || *c == '-' || *c == '_').take(32).collect();
        let log = format!("/tmp/svbox-spawn-{name}.log");
        let mut env = self.desktop_env();
        if direct {
            desktop::wayland_direct_env(&mut env);
        }
        let process = GuestProcess { argv: vec!["/bin/sh".into(), "-c".into(), format!("exec >{log} 2>&1\n{script}")], env, ..GuestProcess::default() };
        let mut command = self.backend.guest_command(&process).to_command();
        command.stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null());
        let mut child = command.spawn().map_err(|e| format!("cannot start proot: {e}"))?;
        let pid = child.id().map(|pid| pid as i32).ok_or("the process exited at once")?;
        crate::log!("desktop: spawned '{name}' as pid {pid}");
        self.st().desktop.spawned.push((pid, script.chars().take(120).collect()));
        let shared = self.clone();
        tokio::spawn(async move {
            let status = child.wait().await;
            crate::log!("desktop: spawned pid {pid} exited: {status:?}");
            shared.st().desktop.spawned.retain(|(spawned, _)| *spawned != pid);
            shared.bump();
        });
        self.bump();
        Ok(json!({"pid": pid, "log": log}))
    }

    // ---- service preparation ----------------------------------------------------------------

    /// Everything the X server needs on disk before it starts. Returns the descriptor it must
    /// inherit as its framebuffer, if it runs in memfd mode.
    fn prepare_x(&self) -> Result<Option<i32>, String> {
        let paths = self.paths();
        let rootfs = self.layout.rootfs();
        fs::create_dir_all(&paths.host_fb_dir).map_err(|e| e.to_string())?;
        fs::create_dir_all(rootfs.join("tmp/.X11-unix")).map_err(|e| e.to_string())?;
        let server = self.st().config.desktop.server;
        let display = match server {
            DisplayServer::X11 => desktop::DISPLAY_NUMBER,
            DisplayServer::Wayland => desktop::XWAYLAND_DISPLAY_NUMBER,
        };
        // Leftovers of a server that was killed would make the new one refuse to start.
        let _ = fs::remove_file(paths.host_x_socket_for(server));
        let _ = fs::remove_file(rootfs.join(format!("tmp/.X{display}-lock")));
        let cookie = self.st().desktop.cookie;
        fs::write(&paths.host_xauthority, desktop::xauthority_all(&cookie)).map_err(|e| format!("Xauthority: {e}"))?;
        let _ = fs::set_permissions(&paths.host_xauthority, fs::Permissions::from_mode(0o600));
        if server == DisplayServer::Wayland {
            // Xwayland draws into buffers of the compositor; there is no framebuffer to share.
            let mut st = self.st();
            st.desktop.fb_memfd = None;
            st.desktop.fb = None;
            return Ok(None);
        }

        let fb_file = paths.host_fb_file();
        let _ = fs::remove_file(&fb_file);
        let kind = self.st().config.desktop.framebuffer;
        let memfd = if kind == FramebufferKind::Memfd { create_fb_memfd() } else { None };
        let mut st = self.st();
        match memfd {
            Some(fd) => {
                // Xvfb opens `<fbdir>/Xvfb_screen0`; the link makes that its inherited memfd.
                std::os::unix::fs::symlink(format!("/proc/self/fd/{}", desktop::FB_INHERITED_FD), &fb_file).map_err(|e| format!("framebuffer link: {e}"))?;
                let raw = fd.as_raw_fd();
                st.desktop.fb_generation += 1;
                st.desktop.fb = Some(Framebuffer::Handoff { generation: st.desktop.fb_generation });
                st.desktop.fb_memfd = Some(fd);
                Ok(Some(raw))
            }
            None => {
                st.desktop.fb_memfd = None;
                st.desktop.fb = Some(Framebuffer::File(fb_file.to_string_lossy().into_owned()));
                Ok(None)
            }
        }
    }

    fn code_server_password(&self) -> String {
        let path = self.paths().host_code_server_password;
        let existing = fs::read_to_string(&path).map(|text| text.trim().to_string()).unwrap_or_default();
        let password = if existing.len() >= 16 {
            existing
        } else {
            let mut random = [0u8; 24];
            random_bytes(&mut random);
            let fresh = desktop::password_from(&random, 24);
            if fs::write(&path, &fresh).is_ok() {
                let _ = fs::set_permissions(&path, fs::Permissions::from_mode(0o600));
            }
            fresh
        };
        self.st().desktop.code_password = password.clone();
        password
    }

    /// Why `unit` cannot start right now, if it cannot.
    fn unit_blocked(&self, unit: Unit) -> Option<(&'static str, String)> {
        let st = self.st();
        if st.guest != GuestState::Running {
            return Some(("Waiting", format!("waiting for the Linux guest ({})", st.guest.name().to_lowercase())));
        }
        let x_running = st.desktop.x.running();
        let server = st.config.desktop.server;
        let session = st.config.desktop.session;
        drop(st);
        let installed = Installed::detect(&self.layout);
        match unit {
            Unit::XServer if server == DisplayServer::Wayland && !installed.xwayland => {
                Some(("NotInstalled", "Xwayland is not installed in the guest; run tools/stage3/provision-guest.sh".into()))
            }
            Unit::XServer if server == DisplayServer::Wayland && !self.paths().host_wayland_socket.exists() => {
                Some(("Waiting", "waiting for the Wayland compositor (it starts with the desktop)".into()))
            }
            Unit::Audio if !installed.pulseaudio => Some(("NotInstalled", "PulseAudio is not installed in the guest; run tools/stage3/provision-guest.sh (the PCM socket works without it)".into())),
            Unit::XServer if server == DisplayServer::X11 && !installed.x_server => Some(("NotInstalled", "Xvfb is not installed in the guest; run tools/stage2/provision-guest.sh".into())),
            Unit::Session if session == desktop::SessionKind::Game && !installed.game_session => {
                Some(("NotInstalled", "the game session is not installed in the guest; run tools/stage4/provision-guest.sh".into()))
            }
            Unit::Session if session == desktop::SessionKind::Desktop && !installed.session => Some(("NotInstalled", "XFCE4 is not installed in the guest; run tools/stage2/provision-guest.sh".into())),
            Unit::Session if !x_running => Some(("Waiting", "waiting for the X server".into())),
            Unit::CodeServer if !installed.code_server => Some(("NotInstalled", "code-server is not installed in the guest; run tools/stage2/install-code-server.sh".into())),
            _ => None,
        }
    }
}

/// Sends one byte with `fd` attached (`SCM_RIGHTS`), or the byte `N` alone when there is none.
fn send_fd(socket: i32, fd: Option<i32>) -> std::io::Result<()> {
    let byte = [if fd.is_some() { b'F' } else { b'N' }];
    let mut iov = libc::iovec { iov_base: byte.as_ptr() as *mut libc::c_void, iov_len: 1 };
    let mut control = [0u64; 8];
    // SAFETY: a zeroed msghdr is valid; every pointer set below outlives the call, and the
    // control buffer (64 bytes, 8-byte aligned) is larger than CMSG_SPACE(4).
    unsafe {
        let mut header: libc::msghdr = std::mem::zeroed();
        header.msg_iov = &mut iov;
        header.msg_iovlen = 1;
        if let Some(fd) = fd {
            header.msg_control = control.as_mut_ptr() as *mut libc::c_void;
            header.msg_controllen = libc::CMSG_SPACE(4) as _;
            let cmsg = libc::CMSG_FIRSTHDR(&header);
            (*cmsg).cmsg_level = libc::SOL_SOCKET;
            (*cmsg).cmsg_type = libc::SCM_RIGHTS;
            (*cmsg).cmsg_len = libc::CMSG_LEN(4) as _;
            std::ptr::copy_nonoverlapping(&fd as *const i32 as *const u8, libc::CMSG_DATA(cmsg), 4);
        }
        if libc::sendmsg(socket, &header, 0) < 0 {
            return Err(std::io::Error::last_os_error());
        }
    }
    Ok(())
}

/// Hands the X framebuffer memfd to the display core. Each connection gets one message: the
/// current descriptor, or `N` when the X server is not running in memfd mode.
pub(super) async fn fb_handoff_loop(shared: Arc<Shared>) {
    let path = shared.paths().host_fb_handoff;
    let _ = fs::remove_file(&path);
    let listener = match UnixListener::bind(&path) {
        Ok(listener) => listener,
        Err(error) => {
            crate::log!("desktop: framebuffer hand-off socket unavailable: {error}");
            return;
        }
    };
    let _ = fs::set_permissions(&path, fs::Permissions::from_mode(0o600));
    // SAFETY: getuid cannot fail.
    let own_uid = unsafe { libc::getuid() };
    loop {
        let Ok((stream, _)) = listener.accept().await else {
            tokio::time::sleep(Duration::from_millis(200)).await;
            continue;
        };
        if stream.peer_cred().map(|cred| cred.uid()).unwrap_or(u32::MAX) != own_uid {
            continue;
        }
        let _ = stream.writable().await;
        let result = {
            let st = shared.st();
            let fd = st.desktop.fb_memfd.as_ref().map(|fd| fd.as_raw_fd());
            send_fd(stream.as_raw_fd(), fd)
        };
        if let Err(error) = result {
            crate::log!("desktop: framebuffer hand-off failed: {error}");
        }
    }
}

async fn code_server_alive(port: u16) -> bool {
    use tokio::io::AsyncReadExt;
    let attempt = async {
        let mut stream = tokio::net::TcpStream::connect(("127.0.0.1", port)).await.ok()?;
        stream.write_all(b"GET /healthz HTTP/1.0\r\nHost: 127.0.0.1\r\n\r\n").await.ok()?;
        let mut head = [0u8; 32];
        let read = stream.read(&mut head).await.ok()?;
        Some(String::from_utf8_lossy(&head[..read]).contains(" 200"))
    };
    tokio::time::timeout(Duration::from_secs(3), attempt).await.ok().flatten().unwrap_or(false)
}

/// Keeps one desktop service in the wanted state: start when wanted and possible, restart with
/// back-off when it exits, stop (with everything below it) when no longer wanted.
pub(super) async fn unit_loop(shared: Arc<Shared>, unit: Unit, mut want: watch::Receiver<bool>, mut restart: watch::Receiver<u64>) {
    let mut failures = 0u32;
    loop {
        if !*want.borrow_and_update() {
            failures = 0;
            shared.set_unit(unit, "Off", "", None);
            if unit == Unit::XServer {
                let mut st = shared.st();
                st.desktop.fb_memfd = None;
                st.desktop.fb = None;
            }
            if want.changed().await.is_err() {
                return;
            }
            continue;
        }
        if let Some((state, detail)) = shared.unit_blocked(unit) {
            shared.set_unit(unit, state, detail, None);
            tokio::select! {
                _ = tokio::time::sleep(Duration::from_secs(1)) => {}
                _ = want.changed() => {}
            }
            continue;
        }

        // Build the process.
        let mut inherit_fd = None;
        let process = match unit {
            Unit::XServer => {
                match shared.prepare_x() {
                    Ok(fd) => inherit_fd = fd,
                    Err(error) => {
                        shared.set_unit(unit, "Failed", error, None);
                        tokio::time::sleep(Duration::from_secs(5)).await;
                        continue;
                    }
                }
                let (env, server, resolution) = {
                    let st = shared.st();
                    (st.guest_env.clone(), st.config.desktop.server, st.config.desktop.resolution)
                };
                match server {
                    DisplayServer::X11 => desktop::x_server_process(&env),
                    DisplayServer::Wayland => {
                        inherit_fd = None;
                        desktop::xwayland_process(&env, resolution)
                    }
                }
            }
            Unit::Session => {
                let (server, session) = {
                    let st = shared.st();
                    (st.config.desktop.server, st.config.desktop.session)
                };
                match session {
                    desktop::SessionKind::Desktop => desktop::session_process_for(&shared.desktop_env(), server),
                    desktop::SessionKind::Game => desktop::game_session_process(&shared.game_env(), server),
                }
            }
            Unit::Audio => {
                let paths = shared.paths();
                let _ = fs::create_dir_all(&paths.host_pulse_dir);
                let (env, low_latency) = {
                    let st = shared.st();
                    (st.guest_env.clone(), st.config.desktop.audio_low_latency)
                };
                desktop::pulseaudio_process_tuned(&env, low_latency)
            }
            Unit::CodeServer => {
                let password = shared.code_server_password();
                let config = shared.st().config.desktop.code_server.clone();
                desktop::code_server_process(&config, &password, &shared.guest_env_all())
            }
        };
        let mut command = shared.backend.guest_command(&process).to_command();
        command.stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::piped()).kill_on_drop(true);
        if let Some(fd) = inherit_fd {
            // SAFETY: only async-signal-safe calls between fork and exec. The duplicate has no
            // close-on-exec flag, so proot and then the X server inherit it under a fixed number.
            unsafe {
                command.pre_exec(move || {
                    if libc::dup2(fd, desktop::FB_INHERITED_FD) < 0 {
                        return Err(std::io::Error::last_os_error());
                    }
                    Ok(())
                });
            }
        }
        shared.set_unit(unit, "Starting", "", None);
        let mut child = match command.spawn() {
            Ok(child) => child,
            Err(error) => {
                shared.set_unit(unit, "Failed", format!("cannot start proot: {error}"), None);
                tokio::time::sleep(Duration::from_secs(5)).await;
                continue;
            }
        };
        let pid = child.id().map(|pid| pid as i32);
        shared.st().desktop.status_mut(unit).log.clear();
        for stream in [child.stdout.take().map(|s| Box::new(s) as Box<dyn tokio::io::AsyncRead + Unpin + Send>), child.stderr.take().map(|s| Box::new(s) as Box<dyn tokio::io::AsyncRead + Unpin + Send>)]
            .into_iter()
            .flatten()
        {
            let logger = shared.clone();
            tokio::spawn(async move {
                let mut lines = BufReader::new(stream).lines();
                while let Ok(Some(line)) = lines.next_line().await {
                    let mut st = logger.st();
                    let log = &mut st.desktop.status_mut(unit).log;
                    log.push(line.chars().take(240).collect());
                    if log.len() > 12 {
                        log.remove(0);
                    }
                }
            });
        }

        let started = Instant::now();
        let mut ready = false;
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
                        crate::log!("desktop: {} restart requested", unit.name());
                        break None;
                    }
                }
                _ = tokio::time::sleep(Duration::from_millis(if ready { 3_000 } else { 200 })) => {
                    match unit {
                        Unit::XServer => {
                            let server = shared.st().config.desktop.server;
                            if !ready && shared.paths().host_x_socket_for(server).exists() {
                                ready = true;
                                let detail = match server {
                                    DisplayServer::X11 => {
                                        let (width, height) = desktop::Resolution::MAX.size();
                                        format!("Xvfb :{} ({width}x{height} allocation)", desktop::DISPLAY_NUMBER)
                                    }
                                    DisplayServer::Wayland => format!("Xwayland :{} (rootful, inside the Wayland compositor)", desktop::XWAYLAND_DISPLAY_NUMBER),
                                };
                                shared.set_unit(unit, "Running", detail, pid);
                            }
                            // The compositor went away (desktop window core restarted): so must Xwayland.
                            if server == DisplayServer::Wayland && !shared.paths().host_wayland_socket.exists() {
                                crate::log!("desktop: Xwayland stopped because the compositor went away");
                                break None;
                            }
                        }
                        Unit::Audio => {
                            if !ready && shared.paths().host_pulse_pcm_socket.exists() {
                                ready = true;
                                shared.set_unit(unit, "Running", "PulseAudio: null sink 'svbox' streamed to the headset", pid);
                            }
                        }
                        Unit::Session => {
                            // The session is only meaningful on a live X server.
                            if !shared.st().desktop.x.running() {
                                crate::log!("desktop: session stopped because the X server went away");
                                break None;
                            }
                            if !ready && started.elapsed() > Duration::from_secs(3) {
                                ready = true;
                                let what = match shared.st().config.desktop.session {
                                    desktop::SessionKind::Desktop => "XFCE4",
                                    desktop::SessionKind::Game => "game session (Steam Big Picture)",
                                };
                                shared.set_unit(unit, "Running", what, pid);
                            }
                        }
                        Unit::CodeServer => {
                            let port = shared.st().config.desktop.code_server.port;
                            let alive = code_server_alive(port).await;
                            let changed = std::mem::replace(&mut shared.st().desktop.code_healthy, alive) != alive;
                            if alive && !ready {
                                ready = true;
                                shared.set_unit(unit, "Running", format!("answering on 127.0.0.1:{port} after {} s", started.elapsed().as_secs()), pid);
                            } else if changed {
                                shared.bump();
                            }
                        }
                    }
                }
            }
        };

        // Stop the proot tree of this service, whatever ended the wait. Game sessions get a
        // longer SIGTERM grace period so Wine / wineserver can flush registry and cloud/local
        // save files before SIGKILL.
        if let Some(pid) = pid {
            let tree = Tree::scan();
            let mut pids = vec![pid];
            pids.extend(tree.descendants(pid));
            let grace = if unit == Unit::Session && shared.st().config.desktop.session == desktop::SessionKind::Game {
                Duration::from_millis(5_000)
            } else {
                Duration::from_millis(1_500)
            };
            procfs::terminate_timeout(&pids, grace).await;
        }
        let _ = child.wait().await;
        if unit == Unit::CodeServer {
            shared.st().desktop.code_healthy = false;
        }
        match exit {
            Some(status) => {
                let tail = shared.st().desktop.status_mut(unit).log.iter().rev().take(3).rev().cloned().collect::<Vec<_>>().join(" | ");
                // A service that ran for a while and then died starts again promptly.
                failures = if started.elapsed() > Duration::from_secs(60) { 0 } else { failures + 1 };
                let delay = desktop::restart_delay_ms(failures.saturating_sub(1));
                {
                    let mut st = shared.st();
                    st.desktop.status_mut(unit).restarts += 1;
                }
                shared.set_unit(unit, "Failed", format!("exited ({status:?}); restarting in {} s. {tail}", delay / 1000), None);
                tokio::select! {
                    _ = tokio::time::sleep(Duration::from_millis(delay)) => {}
                    _ = want.changed() => {}
                }
            }
            None if stop_wanted => {}
            None => {
                // Restart request or lost prerequisite: go around immediately.
                shared.set_unit(unit, "Starting", "restarting", None);
            }
        }
    }
}
