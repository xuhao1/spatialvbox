//! The desktop services the core supervises inside the guest: the X server, the XFCE4 session
//! and code-server. Pure: configuration and facts in, command lines and file contents out.
//!
//! Why the core starts them: every SSH session is its own proot tree started with
//! `--kill-on-exit`, so a display server or an editor backend started from a login shell dies
//! with that shell (Stage 1 finding). Services owned by the daemon outlive every session and
//! every UI window, which is what "close the desktop, keep working over SSH" needs.
//!
//! Privacy of the display: the X server listens only on a Unix socket inside the app-private
//! rootfs (no TCP, no abstract socket) and requires a random MIT-MAGIC-COOKIE-1; its framebuffer
//! is shared memory handed to it by the daemon.

use crate::backend::{GuestProcess, Layout};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

/// X display number of the desktop.
pub const DISPLAY_NUMBER: u32 = 0;
/// X display number of Xwayland, the X server inside the Wayland compositor.
pub const XWAYLAND_DISPLAY_NUMBER: u32 = 1;
/// Name of the compositor's socket in the display directory.
pub const WAYLAND_SOCKET_NAME: &str = "wayland-0";
/// Guest user PulseAudio runs as (it refuses to run as root).
pub const AUDIO_UID: u32 = 1000;
/// Where the host's display directory appears inside the guest.
pub const GUEST_RUN_DIR: &str = "/run/svbox";
/// Descriptor number under which the X server child inherits its framebuffer memory.
pub const FB_INHERITED_FD: i32 = 9;
pub const CODE_SERVER_DEFAULT_PORT: u16 = 8080;
/// Where tools/stage2/install-code-server.sh unpacks the pinned release.
pub const CODE_SERVER_BIN: &str = "/opt/svbox/code-server/bin/code-server";

/// Resolution tier of the virtual screen. The labels are shared with `display-core`
/// (`svbox_display::tier::Tier`) and with the control panel.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, Default)]
pub enum Resolution {
    #[serde(rename = "720p")]
    Hd,
    #[default]
    #[serde(rename = "1080p")]
    Fhd,
    #[serde(rename = "2K")]
    Qhd,
    #[serde(rename = "4K")]
    Uhd,
}

impl Resolution {
    /// The X server allocates its screen once at this size; smaller tiers are RandR modes.
    pub const MAX: Resolution = Resolution::Uhd;

    pub fn size(self) -> (u32, u32) {
        match self {
            Resolution::Hd => (1280, 720),
            Resolution::Fhd => (1920, 1080),
            Resolution::Qhd => (2560, 1440),
            Resolution::Uhd => (3840, 2160),
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Resolution::Hd => "720p",
            Resolution::Fhd => "1080p",
            Resolution::Qhd => "2K",
            Resolution::Uhd => "4K",
        }
    }

    /// Triple-buffered RGBA8 output plus the staging texture, in bytes.
    pub fn gpu_bytes(self) -> u64 {
        let (w, h) = self.size();
        w as u64 * h as u64 * 4 * 4
    }
}

/// Soft cap for everything the desktop holds on the GPU (architecture budget table).
pub const GPU_SOFT_BUDGET: u64 = 200 * 1024 * 1024;

/// How the UI process shows the desktop `Surface`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, Default)]
pub enum DisplayBackend {
    /// `SurfaceRenderTexture` + opaque `VideoMaterial` plane (the entity path; default).
    #[default]
    SurfaceRenderTexture,
    /// A classic `SurfaceView` with an explicit RGBA_8888 format (fallback).
    SurfaceView,
}

/// Which display server the desktop runs on.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, Default)]
pub enum DisplayServer {
    /// Xvfb in the guest; the display core is an X11 client of it (Stage 2).
    #[default]
    X11,
    /// The Wayland compositor embedded in the display core. X11 programs run in Xwayland, and
    /// every Wayland top-level window gets a PICO window of its own.
    Wayland,
}

/// Which driver interface of the vendor GPU draws the outputs (display core).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, Default)]
pub enum Presenter {
    /// Vendor Vulkan when the driver has what is needed, vendor EGL otherwise.
    #[default]
    Auto,
    /// Vendor Vulkan: shows buffers a guest client allocated itself (a stock Mesa swapchain)
    /// without a CPU copy. Falls back to EGL if a swapchain cannot be created.
    Vulkan,
    /// Vendor EGL, the presenter of Stages 2 and 3 (host-allocated buffers only).
    Egl,
}

impl Presenter {
    pub fn key(self) -> &'static str {
        match self {
            Presenter::Auto => "auto",
            Presenter::Vulkan => "vulkan",
            Presenter::Egl => "egl",
        }
    }
}

/// What runs on the display once the display server is up.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, Default)]
pub enum SessionKind {
    /// The XFCE4 desktop.
    #[default]
    Desktop,
    /// The lean game session of the Game Profile: no desktop environment, only the launcher
    /// (Steam Big Picture) and what it starts.
    Game,
}

/// Where the X server's framebuffer lives.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, Default)]
pub enum FramebufferKind {
    /// Anonymous shared memory inherited by the X server: never written to flash.
    #[default]
    Memfd,
    /// A regular file in the display directory (fallback; its dirty pages reach storage).
    File,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct CodeServerConfig {
    pub enabled: bool,
    pub port: u16,
    /// Require the generated password. Loopback is shared by every app on the headset, so
    /// turning this off gives any local app a shell in the guest.
    pub require_password: bool,
}

impl Default for CodeServerConfig {
    fn default() -> Self {
        CodeServerConfig { enabled: false, port: CODE_SERVER_DEFAULT_PORT, require_password: true }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct DesktopConfig {
    /// Run the X server and the XFCE4 session.
    pub enabled: bool,
    pub resolution: Resolution,
    pub backend: DisplayBackend,
    pub framebuffer: FramebufferKind,
    pub code_server: CodeServerConfig,
    pub server: DisplayServer,
    /// Preferred scale of Wayland clients in 1/120 (`wp_fractional_scale_v1`): 120 = 1x.
    pub wayland_scale_120: u32,
    /// Play the guest's sound on the headset (PCM socket and, when installed, PulseAudio).
    pub audio: bool,
    /// Game tuning of the audio path: small PulseAudio fragments, a two-burst AAudio buffer.
    pub audio_low_latency: bool,
    pub presenter: Presenter,
    /// Forward gamepads to the guest through the rootless virtual-pad bridge.
    pub gamepad: bool,
    pub session: SessionKind,
}

impl Default for DesktopConfig {
    fn default() -> Self {
        DesktopConfig {
            enabled: false,
            resolution: Resolution::default(),
            backend: DisplayBackend::default(),
            framebuffer: FramebufferKind::default(),
            code_server: CodeServerConfig::default(),
            server: DisplayServer::default(),
            wayland_scale_120: 120,
            audio: false,
            audio_low_latency: false,
            presenter: Presenter::default(),
            gamepad: false,
            session: SessionKind::default(),
        }
    }
}

impl DesktopConfig {
    pub fn validate(&self) -> Result<(), String> {
        if self.code_server.port < 1024 {
            return Err("code-server port must be 1024 or higher".into());
        }
        if !(60..=360).contains(&self.wayland_scale_120) {
            return Err("Wayland scale must be between 0.5x (60) and 3x (360)".into());
        }
        if self.resolution.gpu_bytes() > GPU_SOFT_BUDGET {
            return Err(format!("{} exceeds the {} MB GPU budget", self.resolution.label(), GPU_SOFT_BUDGET >> 20));
        }
        Ok(())
    }
}

/// Host and guest locations of everything display related.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Paths {
    /// Host directory bound at [`GUEST_RUN_DIR`] in every guest process (mode 0700).
    pub host_dir: PathBuf,
    /// Host path of the X server's Unix socket (the guest's `/tmp/.X11-unix/X0`).
    pub host_x_socket: PathBuf,
    /// Host path of the socket the display core's `ScanoutSink` listens on.
    pub host_scanout_socket: PathBuf,
    pub host_xauthority: PathBuf,
    pub host_fb_dir: PathBuf,
    /// Socket on which the daemon hands the framebuffer memfd to the display core.
    pub host_fb_handoff: PathBuf,
    pub host_code_server_password: PathBuf,
    /// Socket of the Wayland compositor embedded in the display core.
    pub host_wayland_socket: PathBuf,
    /// Host path of Xwayland's Unix socket (the guest's `/tmp/.X11-unix/X1`).
    pub host_xwayland_socket: PathBuf,
    /// Socket the display core listens on for raw PCM.
    pub host_audio_socket: PathBuf,
    /// Socket of the guest PulseAudio's simple protocol (the display core connects to it).
    pub host_pulse_pcm_socket: PathBuf,
    /// Directory of the PulseAudio native socket guest programs connect to.
    pub host_pulse_dir: PathBuf,
    /// Socket the display core's gamepad bridge listens on (guest shim connects to it).
    pub host_gamepad_socket: PathBuf,
}

impl Paths {
    pub fn new(layout: &Layout) -> Paths {
        let host_dir = layout.display_dir();
        Paths {
            host_x_socket: layout.rootfs().join(format!("tmp/.X11-unix/X{DISPLAY_NUMBER}")),
            host_scanout_socket: host_dir.join("scanout.sock"),
            host_xauthority: host_dir.join("Xauthority"),
            host_fb_dir: host_dir.join("fb"),
            host_fb_handoff: host_dir.join("fb-handoff.sock"),
            host_code_server_password: layout.root.join("code-server.password"),
            host_wayland_socket: host_dir.join(WAYLAND_SOCKET_NAME),
            host_xwayland_socket: layout.rootfs().join(format!("tmp/.X11-unix/X{XWAYLAND_DISPLAY_NUMBER}")),
            host_audio_socket: host_dir.join("audio.sock"),
            host_pulse_pcm_socket: host_dir.join("pulse-pcm.sock"),
            host_pulse_dir: host_dir.join("pulse"),
            host_gamepad_socket: host_dir.join("gamepad.sock"),
            host_dir,
        }
    }

    pub fn guest_xauthority() -> String {
        format!("{GUEST_RUN_DIR}/Xauthority")
    }

    pub fn guest_fb_dir() -> String {
        format!("{GUEST_RUN_DIR}/fb")
    }

    pub fn guest_scanout_socket() -> String {
        format!("{GUEST_RUN_DIR}/scanout.sock")
    }

    pub fn guest_wayland_socket() -> String {
        format!("{GUEST_RUN_DIR}/{WAYLAND_SOCKET_NAME}")
    }

    pub fn guest_audio_socket() -> String {
        format!("{GUEST_RUN_DIR}/audio.sock")
    }

    pub fn guest_pulse_native() -> String {
        format!("{GUEST_RUN_DIR}/pulse/native")
    }

    pub fn guest_gamepad_socket() -> String {
        format!("{GUEST_RUN_DIR}/gamepad.sock")
    }

    /// Socket of the X server the desktop of `server` runs on.
    pub fn host_x_socket_for(&self, server: DisplayServer) -> &PathBuf {
        match server {
            DisplayServer::X11 => &self.host_x_socket,
            DisplayServer::Wayland => &self.host_xwayland_socket,
        }
    }

    /// Name Xvfb gives the framebuffer of screen 0 inside `-fbdir`.
    pub fn host_fb_file(&self) -> PathBuf {
        self.host_fb_dir.join("Xvfb_screen0")
    }
}

/// What is installed in the guest (checked on the host side of the rootfs).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize)]
pub struct Installed {
    pub x_server: bool,
    pub session: bool,
    pub code_server: bool,
    pub xwayland: bool,
    pub pulseaudio: bool,
    /// The rootless virtual gamepad shim (tools/stage4/provision-guest.sh).
    pub gamepad_shim: bool,
    /// The game session launcher of the Game Profile.
    pub game_session: bool,
}

impl Installed {
    pub fn detect(layout: &Layout) -> Installed {
        let rootfs = layout.rootfs();
        let has = |path: &str| rootfs.join(path.trim_start_matches('/')).exists();
        Installed {
            x_server: has("/usr/bin/Xvfb"),
            session: (has("/usr/local/bin/svbox-desktop-session") || has("/usr/bin/gnome-shell") || has("/usr/bin/startxfce4"))
                && has("/usr/bin/dbus-run-session"),
            code_server: has(CODE_SERVER_BIN),
            xwayland: has("/usr/bin/Xwayland"),
            pulseaudio: has("/usr/bin/pulseaudio"),
            gamepad_shim: has(GAMEPAD_SHIM_NATIVE),
            game_session: has(GAME_SESSION_BIN),
        }
    }
}

/// Variables that let a guest program reach the desktop.
pub fn display_env() -> BTreeMap<String, String> {
    BTreeMap::from([
        ("DISPLAY".to_string(), format!(":{DISPLAY_NUMBER}")),
        ("XAUTHORITY".to_string(), Paths::guest_xauthority()),
        ("SVBOX_SCANOUT_SOCKET".to_string(), Paths::guest_scanout_socket()),
    ])
}

/// Variables of a guest program on the desktop of `server`. `x_running` says whether that
/// desktop's X server (Xvfb, or Xwayland) is up, so `DISPLAY` is only set when it leads somewhere.
pub fn display_env_for(server: DisplayServer, x_running: bool) -> BTreeMap<String, String> {
    let mut env = BTreeMap::from([("SVBOX_SCANOUT_SOCKET".to_string(), Paths::guest_scanout_socket())]);
    let x_display = match server {
        DisplayServer::X11 => DISPLAY_NUMBER,
        DisplayServer::Wayland => XWAYLAND_DISPLAY_NUMBER,
    };
    if x_running {
        env.insert("DISPLAY".into(), format!(":{x_display}"));
        env.insert("XAUTHORITY".into(), Paths::guest_xauthority());
    }
    if server == DisplayServer::Wayland {
        // An absolute path: libwayland then needs no particular XDG_RUNTIME_DIR layout.
        env.insert("WAYLAND_DISPLAY".into(), Paths::guest_wayland_socket());
        env.insert("XDG_RUNTIME_DIR".into(), "/run/user/0".into());
        env.insert("XDG_SESSION_TYPE".into(), "wayland".into());
        // Toolkits prefer Wayland and fall back to Xwayland.
        env.insert("GDK_BACKEND".into(), "wayland,x11".into());
        env.insert("QT_QPA_PLATFORM".into(), "wayland;xcb".into());
        env.insert("SDL_VIDEODRIVER".into(), "wayland,x11".into());
        env.insert("MOZ_ENABLE_WAYLAND".into(), "1".into());
    }
    env
}

/// The virtual gamepad shim, as `LD_PRELOAD` gets it. `$LIB` is expanded by each program's own
/// dynamic loader to its multiarch directory (`lib/aarch64-linux-gnu`, `lib/x86_64-linux-gnu`,
/// `lib/i386-linux-gnu`), so one value serves native programs and the 64-bit and 32-bit x86
/// programs FEX-Emu runs, each getting the build of its ABI. (`$PLATFORM` cannot be used: FEX
/// hands x86_64 programs the host's platform string, measured on the device.)
pub const GAMEPAD_SHIM: &str = "/opt/svbox/stage4/$LIB/libsvbox-gamepad.so";
/// The native build, whose presence says the shim is installed.
pub const GAMEPAD_SHIM_NATIVE: &str = "/opt/svbox/stage4/lib/aarch64-linux-gnu/libsvbox-gamepad.so";
/// Launcher script of the game session (installed by tools/stage4/provision-guest.sh).
pub const GAME_SESSION_BIN: &str = "/opt/svbox/stage4/svbox-game-session";

/// Node of virtual gamepad `pad` inside the directory bound at the guest's `/dev/input`.
pub fn gamepad_node(input_dir: &Path, pad: u32) -> PathBuf {
    input_dir.join(format!("event{pad}"))
}

/// Identity of the virtual pad in sysfs terms. Not the Xbox 360 pad the bridge answers
/// `EVIOCGID` with (display-core `gamepad.rs`), but Steam Input's virtual controller,
/// 28de:11ff, which carries that same name and layout. The only reader of this description is
/// Proton's winebus, and it accepts an evdev pad on exactly this identity ("detected steam
/// input virtual controller"); every other evdev pad it leaves to its SDL backend, which
/// cannot start without a udev daemon. Steam Input itself needs /dev/uinput to make such a
/// pad, which an app does not have: the bridge takes its place. Programs that ask the node
/// itself (SDL, evdev tools, the Steam client) keep seeing a plain Xbox 360 pad.
const PAD_SYSFS_PRODUCT: &str = "3/28de/11ff/1";
const PAD_SYSFS_NAME: &str = "Microsoft X-Box 360 pad";

/// Writes what Linux's sysfs says about an input device, for virtual gamepad `pad`, into the
/// directory bound at the guest's `/sys/class/input`:
///
/// ```text
/// event0 -> svbox-pad0/event0            what /sys/class/input/event0 resolves to
/// svbox-pad0/{uevent,name,id/*}          the input device (PRODUCT=, NAME=)
/// svbox-pad0/event0/{uevent,dev}         its event node (DEVNAME=input/event0, 13:64)
/// */subsystem -> /sys/class/input        what libudev reads the subsystem "input" from
/// ```
///
/// Programs with a udev-style device scan need this to accept `/dev/input/event0`: Wine's
/// winebus resolves the sysfs path first and takes the device node name from its `uevent`.
fn write_gamepad_sysfs(sys_dir: &Path, pad: u32) -> std::io::Result<()> {
    use std::os::unix::fs::symlink;
    let device = sys_dir.join(format!("svbox-pad{pad}"));
    let event = device.join(format!("event{pad}"));
    std::fs::create_dir_all(device.join("id"))?;
    std::fs::create_dir_all(&event)?;
    std::fs::write(device.join("uevent"), format!("PRODUCT={PAD_SYSFS_PRODUCT}\nNAME=\"{PAD_SYSFS_NAME}\"\nPHYS=\"svbox/gamepad{pad}\"\nUNIQ=\"\"\nPROP=0\nEV=20000b\n"))?;
    std::fs::write(device.join("name"), format!("{PAD_SYSFS_NAME}\n"))?;
    for (file, value) in [("bustype", "0003"), ("vendor", "28de"), ("product", "11ff"), ("version", "0001")] {
        std::fs::write(device.join("id").join(file), format!("{value}\n"))?;
    }
    // evdev nodes are character devices 13:(64 + n).
    std::fs::write(event.join("uevent"), format!("MAJOR=13\nMINOR={}\nDEVNAME=input/event{pad}\n", 64 + pad))?;
    std::fs::write(event.join("dev"), format!("13:{}\n", 64 + pad))?;
    for (link, target) in [
        (device.join("subsystem"), "/sys/class/input".to_string()),
        (event.join("subsystem"), "/sys/class/input".to_string()),
        (sys_dir.join(format!("event{pad}")), format!("svbox-pad{pad}/event{pad}")),
    ] {
        if std::fs::read_link(&link).map(|current| current != Path::new(&target)).unwrap_or(true) {
            let _ = std::fs::remove_file(&link);
            symlink(&target, &link)?;
        }
    }
    Ok(())
}

/// Creates or removes the node of pad 0 and its sysfs description. They exist for as long as
/// the bridge is on (a game that starts before the controller is switched on still finds a
/// pad). Returns whether both directories now match `enabled`.
pub fn sync_gamepad_nodes(input_dir: &Path, sys_dir: &Path, enabled: bool) -> bool {
    let node = gamepad_node(input_dir, 0);
    if enabled {
        let node_ok = std::fs::create_dir_all(input_dir).is_ok() && (node.exists() || std::fs::write(&node, b"").is_ok());
        node_ok && write_gamepad_sysfs(sys_dir, 0).is_ok()
    } else {
        // Whatever is there belongs to the bridge.
        if let Ok(entries) = std::fs::read_dir(input_dir) {
            for entry in entries.flatten() {
                let _ = std::fs::remove_file(entry.path());
            }
        }
        if let Ok(entries) = std::fs::read_dir(sys_dir) {
            for entry in entries.flatten() {
                let path = entry.path();
                let _ = if path.is_dir() && !path.is_symlink() { std::fs::remove_dir_all(&path) } else { std::fs::remove_file(&path) };
            }
        }
        !node.exists()
    }
}

/// Variables that tell a guest program where the gamepad bridge is. They are harmless to any
/// program and go into every guest environment while the bridge is on.
pub fn gamepad_env() -> BTreeMap<String, String> {
    BTreeMap::from([
        ("SVBOX_GAMEPAD_SOCKET".to_string(), Paths::guest_gamepad_socket()),
        // No udev in the guest: SDL then scans /dev/input itself, which the shim answers.
        ("SDL_JOYSTICK_DISABLE_UDEV".to_string(), "1".to_string()),
        // What a login shell exports to give a program the pad: `LD_PRELOAD="$SVBOX_GAMEPAD_PRELOAD" game`.
        ("SVBOX_GAMEPAD_PRELOAD".to_string(), GAMEPAD_SHIM.to_string()),
        // The pad's sysfs description is plain files bound at /sys/class/input; libudev
        // (Wine's device scan) accepts a description outside a real sysfs only when told so.
        ("SYSTEMD_DEVICE_VERIFY_SYSFS".to_string(), "0".to_string()),
    ])
}

/// Preloads the shim that answers for `/dev/input/event*`. Only for programs of the desktop
/// (the session, the game session, `desktop_spawn`): the SSH entry also runs Android (bionic)
/// tools inside the guest environment, the built-in sftp-server among them, and bionic's linker
/// refuses to start a program whose `LD_PRELOAD` it cannot load (measured: `scp` broke).
pub fn gamepad_preload(env: &mut BTreeMap<String, String>, shim_installed: bool) {
    if shim_installed {
        env.insert("LD_PRELOAD".into(), GAMEPAD_SHIM.into());
    }
}

/// Variables that let a guest program play sound.
pub fn audio_env() -> BTreeMap<String, String> {
    BTreeMap::from([
        ("PULSE_SERVER".to_string(), format!("unix:{}", Paths::guest_pulse_native())),
        ("SVBOX_AUDIO_SOCKET".to_string(), Paths::guest_audio_socket()),
    ])
}

/// Xwayland in rootful mode: one Wayland window that is the whole X11 desktop, so XFCE and its
/// window manager run unchanged inside the Wayland compositor. `-shm` keeps it off glamor: the
/// guest has no DRM render node for it (the GPU is reached through KGSL only).
pub fn xwayland_process(env: &BTreeMap<String, String>, resolution: Resolution) -> GuestProcess {
    let (width, height) = resolution.size();
    let mut env = env.clone();
    env.extend(display_env_for(DisplayServer::Wayland, false));
    let argv = [
        "/usr/bin/Xwayland".to_string(),
        format!(":{XWAYLAND_DISPLAY_NUMBER}"),
        "-geometry".into(),
        format!("{width}x{height}"),
        "-fullscreen".into(),
        "-shm".into(),
        "-auth".into(),
        Paths::guest_xauthority(),
        "-nolisten".into(),
        "tcp".into(),
        "-nolisten".into(),
        "local".into(),
        "-dpi".into(),
        "96".into(),
        "-noreset".into(),
    ];
    // Xwayland creates XDG_RUNTIME_DIR-relative files; make sure the directory exists first.
    let script = format!("mkdir -p /run/user/0 && chmod 700 /run/user/0 && exec {} 2>&1", argv.join(" "));
    GuestProcess { argv: vec!["/bin/sh".into(), "-c".into(), script], env, cwd: Some("/".into()), ..GuestProcess::default() }
}

/// The guest's sound server. It exposes its output device to Linux programs over the native
/// protocol (anonymous: the socket lives in the private display directory) and streams what
/// they play to the display core with the simple protocol.
pub fn pulseaudio_process(env: &BTreeMap<String, String>) -> GuestProcess {
    pulseaudio_process_tuned(env, false)
}

/// Sound-server settings for games: 5 ms fragments instead of PulseAudio's 25 ms, two of them
/// per buffer, and a cheap resampler. Written as the daemon's own configuration file.
pub const PULSE_LOW_LATENCY_CONF: &str = "default-fragments = 2\ndefault-fragment-size-msec = 5\nresample-method = speex-float-1\nflat-volumes = no\n";
/// Latency a game's own PulseAudio stream asks for in the Game Profile (`PULSE_LATENCY_MSEC`).
pub const GAME_PULSE_LATENCY_MS: u32 = 20;

/// Same, with the game tuning when `low_latency` is set.
pub fn pulseaudio_process_tuned(env: &BTreeMap<String, String>, low_latency: bool) -> GuestProcess {
    let mut env = env.clone();
    env.insert("HOME".into(), format!("{GUEST_RUN_DIR}/pulse/home"));
    env.insert("XDG_RUNTIME_DIR".into(), format!("{GUEST_RUN_DIR}/pulse/run"));
    env.insert("USER".into(), "svbox".into());
    env.insert("LOGNAME".into(), "svbox".into());
    let native = Paths::guest_pulse_native();
    let pcm = format!("{GUEST_RUN_DIR}/pulse-pcm.sock");
    // The daemon reads $HOME/.config/pulse/daemon.conf; it is rewritten on every start so the
    // setting follows the switch in both directions.
    let conf = if low_latency { PULSE_LOW_LATENCY_CONF } else { "" };
    let script = format!(
        "mkdir -p {GUEST_RUN_DIR}/pulse/home/.config/pulse {GUEST_RUN_DIR}/pulse/run && printf '{conf}' > {GUEST_RUN_DIR}/pulse/home/.config/pulse/daemon.conf && rm -f {native} {pcm} && exec /usr/bin/pulseaudio -n --daemonize=no --use-pid-file=no --exit-idle-time=-1 --disable-shm=yes --log-target=stderr \\
  --load='module-null-sink sink_name=svbox rate=48000 channels=2 sink_properties=device.description=SpatialVBox' \\
  --load='module-native-protocol-unix auth-anonymous=1 socket={native}' \\
  --load='module-simple-protocol-unix socket={pcm} record=true playback=false source=svbox.monitor rate=48000 format=s16le channels=2' \\
  --load='module-always-sink' 2>&1"
    );
    GuestProcess { argv: vec!["/bin/sh".into(), "-c".into(), script], env, cwd: Some("/".into()), identity: Some((AUDIO_UID, AUDIO_UID)), ..GuestProcess::default() }
}

/// The X server. It allocates one screen at the largest tier; the display core switches tiers
/// with RandR inside that allocation, so a tier change never restarts the session.
pub fn x_server_process(env: &BTreeMap<String, String>) -> GuestProcess {
    let (width, height) = Resolution::MAX.size();
    let argv = [
        "/usr/bin/Xvfb".to_string(),
        format!(":{DISPLAY_NUMBER}"),
        "-screen".into(),
        "0".into(),
        format!("{width}x{height}x24"),
        // The framebuffer is shared memory the display core maps.
        "-fbdir".into(),
        Paths::guest_fb_dir(),
        "-auth".into(),
        Paths::guest_xauthority(),
        // Only the filesystem socket inside the private rootfs: no TCP, no abstract socket.
        "-nolisten".into(),
        "tcp".into(),
        "-nolisten".into(),
        "local".into(),
        "-dpi".into(),
        "96".into(),
        // Keep running when the last client (for example the display core) disconnects.
        "-noreset".into(),
    ];
    GuestProcess { argv: argv.to_vec(), env: env.clone(), cwd: Some("/".into()), ..GuestProcess::default() }
}

/// Start-up script of the session.
///
/// The window manager is told not to use GLX and not to composite. Measured on the device:
/// with OpenGL routed through Zink and no DRI3 on the X server, xfwm4's GLX vblank path
/// segfaults, which takes the whole session down (exit status 139, five times in a row). An
/// X11 desktop whose pixels are uploaded by damage gains nothing from a compositing manager
/// anyway: without one, programs draw straight into the shared framebuffer.
const SESSION_SCRIPT: &str = r#"mkdir -p /run/user/0 && chmod 700 /run/user/0
exec dbus-run-session -- /bin/sh -c '
if [ -x /usr/local/bin/svbox-desktop-session ]; then
  exec /usr/local/bin/svbox-desktop-session
fi
xfconf-query -c xfwm4 -p /general/vblank_mode -n -t string -s off
xfconf-query -c xfwm4 -p /general/use_compositing -n -t bool -s false
exec startxfce4' 2>&1"#;

/// The XFCE4 session, on its own D-Bus session bus.
pub fn session_process(env: &BTreeMap<String, String>) -> GuestProcess {
    session_process_for(env, DisplayServer::X11)
}

/// Lets a program present through Wayland with dma-bufs: removes the software-WSI switch the
/// GPU plan sets for X11 (`MESA_VK_WSI_DEBUG=sw`; an X server without DRI3 needs it, and it
/// applies to every window system of the process). With it gone, a stock Mesa swapchain hands
/// the compositor its own buffers, which the Vulkan presenter samples without a CPU copy. The
/// price: the same process cannot present to X11 any more, so this is for Wayland programs.
pub fn wayland_direct_env(env: &mut BTreeMap<String, String>) {
    env.remove("MESA_VK_WSI_DEBUG");
}

/// The game session of the Game Profile: the launcher script and nothing else. It keeps the
/// Wayland variables, so what it starts can present through the compositor directly.
pub fn game_session_process(env: &BTreeMap<String, String>, server: DisplayServer) -> GuestProcess {
    let mut env = env.clone();
    env.extend(display_env_for(server, true));
    // The launcher decides per program: it exports this for X11 programs (the Steam client)
    // and leaves it out for games, which present through Wayland.
    if let Some(x11_wsi) = env.remove("MESA_VK_WSI_DEBUG") {
        env.insert("SVBOX_X11_VK_WSI_DEBUG".into(), x11_wsi);
    }
    env.extend([("XDG_RUNTIME_DIR".to_string(), "/run/user/0".to_string()), ("XDG_CURRENT_DESKTOP".to_string(), "svbox-game".to_string()), ("NO_AT_BRIDGE".to_string(), "1".to_string())]);
    GuestProcess { argv: vec![GAME_SESSION_BIN.into()], env, cwd: Some("/".into()), ..GuestProcess::default() }
}

/// The XFCE4 session on the X server of `server`: Xvfb, or Xwayland inside the compositor.
pub fn session_process_for(env: &BTreeMap<String, String>, server: DisplayServer) -> GuestProcess {
    let mut env = env.clone();
    env.extend(display_env_for(server, true));
    // XFCE 4.18 is an X11 desktop: inside the compositor it and its programs stay on Xwayland.
    for wayland_only in ["WAYLAND_DISPLAY", "GDK_BACKEND", "QT_QPA_PLATFORM", "SDL_VIDEODRIVER", "MOZ_ENABLE_WAYLAND"] {
        env.remove(wayland_only);
    }
    env.extend([
        ("XDG_RUNTIME_DIR".to_string(), "/run/user/0".to_string()),
        ("XDG_SESSION_TYPE".to_string(), "x11".to_string()),
        ("XDG_CURRENT_DESKTOP".to_string(), "XFCE".to_string()),
        ("DESKTOP_SESSION".to_string(), "xfce".to_string()),
        // No accessibility bus in the guest: silences a warning from every GTK program.
        ("NO_AT_BRIDGE".to_string(), "1".to_string()),
    ]);
    let script = SESSION_SCRIPT;
    GuestProcess { argv: vec!["/bin/sh".into(), "-c".into(), script.into()], env, cwd: Some("/root".into()), ..GuestProcess::default() }
}

/// code-server, bound to loopback only. Other machines reach it through a PortGate rule.
pub fn code_server_process(config: &CodeServerConfig, password: &str, env: &BTreeMap<String, String>) -> GuestProcess {
    let mut env = env.clone();
    env.extend(display_env());
    let mut argv = vec![
        CODE_SERVER_BIN.to_string(),
        "--bind-addr".into(),
        format!("127.0.0.1:{}", config.port),
        "--disable-telemetry".into(),
        "--disable-update-check".into(),
        "--auth".into(),
    ];
    if config.require_password {
        argv.push("password".into());
        // Passed in the environment so it never shows up in a process listing.
        env.insert("PASSWORD".into(), password.to_string());
    } else {
        argv.push("none".into());
    }
    argv.push("/workspace".into());
    GuestProcess { argv, env, cwd: Some("/workspace".into()), ..GuestProcess::default() }
}

pub fn code_server_url(config: &CodeServerConfig) -> String {
    format!("http://127.0.0.1:{}/", config.port)
}

/// One `.Xauthority` record that matches every host name (`FamilyWild`), display 0.
pub fn xauthority(cookie: &[u8; 16]) -> Vec<u8> {
    const FAMILY_WILD: u16 = 0xFFFF;
    let mut out = Vec::with_capacity(64);
    let mut field = |bytes: &[u8]| {
        out.extend_from_slice(&(bytes.len() as u16).to_be_bytes());
        out.extend_from_slice(bytes);
    };
    let display = DISPLAY_NUMBER.to_string();
    field(b""); // address
    field(display.as_bytes());
    field(b"MIT-MAGIC-COOKIE-1");
    field(cookie);
    let mut file = FAMILY_WILD.to_be_bytes().to_vec();
    file.extend(out);
    file
}

/// The `.Xauthority` file of the desktop: one record per X display the core may start (Xvfb as
/// `:0`, Xwayland as `:1`), all with this run's cookie.
pub fn xauthority_all(cookie: &[u8; 16]) -> Vec<u8> {
    let first = xauthority(cookie);
    // The display field of the single record is the three bytes after the empty address.
    let mut second = first.clone();
    second[6] = b'0' + XWAYLAND_DISPLAY_NUMBER as u8;
    [first, second].concat()
}

pub fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|byte| format!("{byte:02x}")).collect()
}

/// A password of `len` characters from an unambiguous alphabet, derived from random bytes.
pub fn password_from(random: &[u8], len: usize) -> String {
    const ALPHABET: &[u8] = b"abcdefghijkmnpqrstuvwxyzABCDEFGHJKLMNPQRSTUVWXYZ23456789";
    random.iter().take(len).map(|byte| ALPHABET[*byte as usize % ALPHABET.len()] as char).collect()
}

/// Lifecycle of one supervised service, as shown in the snapshot.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize)]
pub struct ServiceStatus {
    /// `Off`, `NotInstalled`, `Waiting`, `Starting`, `Running`, `Failed`.
    pub state: String,
    pub detail: String,
    pub pid: Option<i32>,
    pub restarts: u32,
    pub since_ms: u64,
    /// Last lines the service wrote.
    pub log: Vec<String>,
}

impl ServiceStatus {
    pub fn off() -> ServiceStatus {
        ServiceStatus { state: "Off".into(), ..ServiceStatus::default() }
    }

    pub fn running(&self) -> bool {
        self.state == "Running"
    }
}

/// Restart delay after `failures` consecutive failures: 1, 2, 4, ... capped at 30 seconds.
pub fn restart_delay_ms(failures: u32) -> u64 {
    (1000u64 << failures.min(5)).min(30_000)
}

/// Where the display core finds the X server's framebuffer.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Framebuffer {
    /// A regular file both sides open by path.
    File(String),
    /// Anonymous memory: the descriptor is received from the daemon's hand-off socket. Android's
    /// SELinux policy lets apps map and pass their memfds but not re-open them through `/proc`
    /// (measured: `avc: denied { open } ... appdomain_tmpfs`), so the fd has to travel.
    Handoff { generation: u64 },
}

/// What the display core (in the `:core` Android process) must connect to. `x11` is null while
/// the X server is not running.
pub fn display_core_config(paths: &Paths, x_running: bool, framebuffer: Option<&Framebuffer>, cookie: &[u8; 16], resolution: Resolution) -> serde_json::Value {
    display_core_config_for(paths, &DesktopConfig { resolution, ..DesktopConfig::default() }, x_running, framebuffer, cookie)
}

/// Same, for the whole desktop configuration: in Wayland mode the display core runs the
/// compositor itself (and is no X client), and with audio on it listens for PCM.
pub fn display_core_config_for(paths: &Paths, config: &DesktopConfig, x_running: bool, framebuffer: Option<&Framebuffer>, cookie: &[u8; 16]) -> serde_json::Value {
    let mut value = display_core_x11(paths, x_running && config.server == DisplayServer::X11, framebuffer, cookie, config.resolution);
    value["wayland"] = if config.enabled && config.server == DisplayServer::Wayland {
        // The X server here is Xwayland; the display core only connects to it to type text.
        serde_json::json!({
            "socket": paths.host_wayland_socket,
            "scale_120": config.wayland_scale_120,
            "xwayland": {"socket": paths.host_xwayland_socket, "cookie": hex(cookie)},
            // In the game session a window that appears (the game) takes the main screen.
            "promote_new": config.session == SessionKind::Game,
        })
    } else {
        serde_json::Value::Null
    };
    value["audio"] = if config.audio {
        serde_json::json!({"socket": paths.host_audio_socket, "pulse_socket": paths.host_pulse_pcm_socket, "low_latency": config.audio_low_latency})
    } else {
        serde_json::Value::Null
    };
    value["presenter"] = serde_json::json!(config.presenter.key());
    value["gamepad"] = if config.gamepad { serde_json::json!({"socket": paths.host_gamepad_socket}) } else { serde_json::Value::Null };
    value
}

fn display_core_x11(paths: &Paths, x_running: bool, framebuffer: Option<&Framebuffer>, cookie: &[u8; 16], resolution: Resolution) -> serde_json::Value {
    let (width, height) = resolution.size();
    let x11 = match (x_running, framebuffer) {
        (true, Some(Framebuffer::File(path))) => serde_json::json!({
            "socket": paths.host_x_socket,
            "framebuffer": path,
            "cookie": hex(cookie),
        }),
        // The generation changes with every X server start, so the display core reconnects
        // and fetches the new memory.
        (true, Some(Framebuffer::Handoff { generation })) => serde_json::json!({
            "socket": paths.host_x_socket,
            "framebuffer_socket": paths.host_fb_handoff,
            "framebuffer_generation": generation,
            "cookie": hex(cookie),
        }),
        _ => serde_json::Value::Null,
    };
    serde_json::json!({
        "x11": x11,
        "mode": {"width": width, "height": height},
        "scanout_socket": paths.host_scanout_socket,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::backend::{ExecBackend, ProotBackend};

    fn layout(tag: &str) -> Layout {
        let dir = std::env::temp_dir().join(format!("svbox-desktop-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let layout = Layout::new(&dir.join("core"), &dir.join("native"), &dir.join("data"), None).unwrap();
        std::fs::create_dir_all(&layout.data_dir).unwrap();
        layout.prepare().unwrap();
        layout
    }

    #[test]
    fn defaults_follow_the_stage_0_verdicts() {
        let config = DesktopConfig::default();
        assert!(!config.enabled, "the desktop starts when the user asks for it");
        assert_eq!(config.resolution, Resolution::Fhd);
        assert_eq!(config.backend, DisplayBackend::SurfaceRenderTexture);
        assert_eq!(config.framebuffer, FramebufferKind::Memfd);
        assert_eq!((config.code_server.enabled, config.code_server.port, config.code_server.require_password), (false, 8080, true));
        config.validate().unwrap();
    }

    #[test]
    fn resolutions_serialise_by_label_and_fit_the_budget() {
        for (resolution, label, size) in [(Resolution::Hd, "720p", (1280, 720)), (Resolution::Fhd, "1080p", (1920, 1080)), (Resolution::Qhd, "2K", (2560, 1440)), (Resolution::Uhd, "4K", (3840, 2160))] {
            assert_eq!(resolution.label(), label);
            assert_eq!(resolution.size(), size);
            assert_eq!(serde_json::to_string(&resolution).unwrap(), format!("\"{label}\""));
            assert!(resolution.gpu_bytes() <= GPU_SOFT_BUDGET);
        }
        assert_eq!(Resolution::Fhd.gpu_bytes() >> 20, 31);
        assert_eq!(Resolution::Uhd.gpu_bytes() >> 20, 126);
        assert!(serde_json::from_str::<Resolution>("\"8K\"").is_err());
        assert_eq!(serde_json::to_string(&DisplayBackend::SurfaceView).unwrap(), "\"SurfaceView\"");
    }

    #[test]
    fn config_survives_older_files_and_rejects_bad_ports() {
        let partial: DesktopConfig = serde_json::from_str(r#"{"enabled":true,"resolution":"2K"}"#).unwrap();
        assert!(partial.enabled);
        assert_eq!(partial.resolution, Resolution::Qhd);
        assert_eq!(partial.code_server, CodeServerConfig::default());
        let mut bad = DesktopConfig::default();
        bad.code_server.port = 80;
        assert!(bad.validate().is_err());
    }

    #[test]
    fn x_server_is_private_and_allocates_the_largest_tier() {
        let process = x_server_process(&BTreeMap::new());
        let line = process.argv.join(" ");
        assert!(line.starts_with("/usr/bin/Xvfb :0 -screen 0 3840x2160x24 "));
        assert!(line.contains("-fbdir /run/svbox/fb"));
        assert!(line.contains("-auth /run/svbox/Xauthority"));
        assert!(line.contains("-nolisten tcp") && line.contains("-nolisten local"));
        assert!(line.contains("-noreset"));
        assert!(!line.contains("-ac"), "access control stays on");
        // It is a daemon-owned process: it must not be tied to any login session.
        assert!(!process.keep_children);
    }

    #[test]
    fn session_gets_display_gpu_and_network_environment() {
        let base = BTreeMap::from([
            ("VK_ICD_FILENAMES".to_string(), "/opt/svbox/turnip/freedreno_icd.aarch64.json".to_string()),
            ("HTTP_PROXY".to_string(), "http://127.0.0.1:7890".to_string()),
        ]);
        let process = session_process(&base);
        assert_eq!(process.env["DISPLAY"], ":0");
        assert_eq!(process.env["XAUTHORITY"], "/run/svbox/Xauthority");
        assert_eq!(process.env["XDG_RUNTIME_DIR"], "/run/user/0");
        assert_eq!(process.env["XDG_CURRENT_DESKTOP"], "XFCE");
        assert_eq!(process.env["VK_ICD_FILENAMES"], "/opt/svbox/turnip/freedreno_icd.aarch64.json");
        assert_eq!(process.env["HTTP_PROXY"], "http://127.0.0.1:7890");
        assert!(process.argv[2].contains("exec dbus-run-session -- "));
        assert!(process.argv[2].contains("exec startxfce4"));
        // The window manager must be configured before it starts.
        let vblank = process.argv[2].find("/general/vblank_mode -n -t string -s off").unwrap();
        let compositing = process.argv[2].find("/general/use_compositing -n -t bool -s false").unwrap();
        assert!(vblank < process.argv[2].find("exec startxfce4").unwrap() && compositing > vblank);
    }

    #[test]
    fn code_server_binds_loopback_and_keeps_the_password_out_of_argv() {
        let config = CodeServerConfig { enabled: true, port: 8080, require_password: true };
        let process = code_server_process(&config, "s3cretPass", &BTreeMap::new());
        let line = process.argv.join(" ");
        assert!(line.contains("--bind-addr 127.0.0.1:8080"));
        assert!(line.contains("--auth password"));
        assert!(!line.contains("s3cretPass"));
        assert_eq!(process.env["PASSWORD"], "s3cretPass");
        assert!(line.ends_with("/workspace"));
        assert_eq!(code_server_url(&config), "http://127.0.0.1:8080/");

        let open = code_server_process(&CodeServerConfig { require_password: false, port: 9000, ..config }, "unused", &BTreeMap::new());
        assert!(open.argv.join(" ").contains("--bind-addr 127.0.0.1:9000") && open.argv.join(" ").contains("--auth none"));
        assert!(!open.env.contains_key("PASSWORD"));
    }

    #[test]
    fn every_guest_process_sees_the_display_directory() {
        let layout = layout("bind");
        let backend = ProotBackend::new(layout.clone());
        let spec = backend.guest_command(&x_server_process(&BTreeMap::new()));
        let args = spec.args.join(" ");
        assert!(args.contains(&format!("-b {}:/run/svbox", layout.display_dir().display())));
        assert!(args.starts_with("--kill-on-exit "), "stopping the service takes its children with it");
        // A plain SSH session gets the same bind, so tools there can reach the X authority file
        // and the scanout socket.
        let shell = backend.guest_command(&GuestProcess { argv: vec!["/bin/bash".into()], ..GuestProcess::default() });
        assert!(shell.args.join(" ").contains(":/run/svbox"));
    }

    #[test]
    fn paths_stay_inside_private_storage() {
        let layout = layout("paths");
        let paths = Paths::new(&layout);
        assert!(paths.host_x_socket.starts_with(layout.rootfs()));
        assert!(paths.host_x_socket.ends_with("tmp/.X11-unix/X0"));
        assert!(paths.host_scanout_socket.starts_with(layout.run_dir()));
        assert_eq!(paths.host_fb_file(), layout.display_dir().join("fb/Xvfb_screen0"));
        // sun_path is 108 bytes; the real device path must fit with room to spare.
        let device = "/data/data/com.spatialvbox.app/files/core/guest/ubuntu/rootfs/tmp/.X11-unix/X0";
        assert!(device.len() < 100, "{}", device.len());
        use std::os::unix::fs::PermissionsExt;
        let mode = std::fs::metadata(layout.display_dir()).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode, 0o700);
    }

    #[test]
    fn xauthority_record_has_the_documented_layout() {
        let cookie = [0xABu8; 16];
        let file = xauthority(&cookie);
        // family, then four length-prefixed big-endian fields.
        assert_eq!(&file[..2], &[0xFF, 0xFF]);
        assert_eq!(&file[2..4], &[0, 0]); // empty address
        assert_eq!(&file[4..7], &[0, 1, b'0']); // display "0"
        assert_eq!(&file[7..9], &[0, 18]);
        assert_eq!(&file[9..27], b"MIT-MAGIC-COOKIE-1");
        assert_eq!(&file[27..29], &[0, 16]);
        assert_eq!(&file[29..], &cookie);
        assert_eq!(file.len(), 45);
        assert_eq!(hex(&cookie), "ab".repeat(16));
    }

    #[test]
    fn xauthority_file_covers_the_xwayland_display_too() {
        let cookie = [7u8; 16];
        let file = xauthority_all(&cookie);
        assert_eq!(file.len(), 90);
        assert_eq!(&file[..45], &xauthority(&cookie)[..]);
        // Second record: same cookie, display "1".
        assert_eq!(&file[45..47], &[0xFF, 0xFF]);
        assert_eq!(&file[49..52], &[0, 1, b'1']);
        assert_eq!(&file[74..], &cookie);
    }

    #[test]
    fn wayland_mode_points_the_display_core_at_its_own_socket() {
        let layout = layout("wl");
        let paths = Paths::new(&layout);
        let cookie = [1u8; 16];
        let fb = Framebuffer::Handoff { generation: 1 };
        let mut config = DesktopConfig { enabled: true, server: DisplayServer::Wayland, wayland_scale_120: 150, ..DesktopConfig::default() };
        let value = display_core_config_for(&paths, &config, true, Some(&fb), &cookie);
        // The display core is the display server now, not an X client.
        assert!(value["x11"].is_null());
        assert_eq!(value["wayland"]["socket"], paths.host_wayland_socket.to_string_lossy().as_ref());
        assert_eq!(value["wayland"]["scale_120"], 150);
        assert!(value["audio"].is_null());
        assert!(paths.host_wayland_socket.starts_with(layout.display_dir()));
        // sun_path is 108 bytes; the device path must fit.
        assert!("/data/data/com.spatialvbox.app/files/core/run/display/wayland-0".len() < 100);
        // A disabled desktop runs no compositor; audio is independent of the display server.
        config.enabled = false;
        config.audio = true;
        let value = display_core_config_for(&paths, &config, false, None, &cookie);
        assert!(value["wayland"].is_null());
        assert_eq!(value["audio"]["socket"], paths.host_audio_socket.to_string_lossy().as_ref());
        assert_eq!(value["audio"]["pulse_socket"], paths.host_pulse_pcm_socket.to_string_lossy().as_ref());
        // X11 mode is unchanged by the new fields.
        let x11 = DesktopConfig { enabled: true, ..DesktopConfig::default() };
        let value = display_core_config_for(&paths, &x11, true, Some(&fb), &cookie);
        assert!(!value["x11"].is_null() && value["wayland"].is_null());
        assert_eq!(value["x11"], display_core_config(&paths, true, Some(&fb), &cookie, Resolution::Fhd)["x11"]);
    }

    #[test]
    fn wayland_environment_prefers_wayland_and_keeps_x11_reachable() {
        let env = display_env_for(DisplayServer::Wayland, true);
        assert_eq!(env["WAYLAND_DISPLAY"], "/run/svbox/wayland-0");
        assert_eq!(env["DISPLAY"], ":1");
        assert_eq!(env["GDK_BACKEND"], "wayland,x11");
        assert_eq!(env["XDG_RUNTIME_DIR"], "/run/user/0");
        // Until Xwayland is up there is no DISPLAY to offer.
        assert!(!display_env_for(DisplayServer::Wayland, false).contains_key("DISPLAY"));
        // X11 mode is what Stage 2 exported.
        let x11 = display_env_for(DisplayServer::X11, true);
        assert_eq!(x11, display_env());
        assert!(!x11.contains_key("WAYLAND_DISPLAY"));
    }

    #[test]
    fn xwayland_is_rootful_private_and_sized_like_the_monitor() {
        let process = xwayland_process(&BTreeMap::new(), Resolution::Qhd);
        let script = &process.argv[2];
        assert!(script.contains("exec /usr/bin/Xwayland :1 -geometry 2560x1440 -fullscreen -shm "), "{script}");
        assert!(script.contains("-auth /run/svbox/Xauthority") && script.contains("-nolisten tcp") && script.contains("-nolisten local"));
        assert!(!script.contains("-rootless") && !script.contains("-ac"));
        assert_eq!(process.env["WAYLAND_DISPLAY"], "/run/svbox/wayland-0");
        assert!(!process.env.contains_key("DISPLAY"), "Xwayland is the X server; it has no DISPLAY of its own");
    }

    #[test]
    fn the_xfce_session_inside_the_compositor_stays_an_x11_session() {
        let base = BTreeMap::from([("GDK_BACKEND".to_string(), "wayland,x11".to_string()), ("WAYLAND_DISPLAY".to_string(), "/run/svbox/wayland-0".to_string())]);
        let process = session_process_for(&base, DisplayServer::Wayland);
        assert_eq!(process.env["DISPLAY"], ":1");
        assert_eq!(process.env["XDG_SESSION_TYPE"], "x11");
        assert!(!process.env.contains_key("WAYLAND_DISPLAY") && !process.env.contains_key("GDK_BACKEND"));
        // The Stage 2 session is exactly what it was.
        assert_eq!(session_process(&BTreeMap::new()).env["DISPLAY"], ":0");
    }

    #[test]
    fn pulseaudio_runs_unprivileged_and_streams_to_the_display_core() {
        let process = pulseaudio_process(&BTreeMap::new());
        assert_eq!(process.identity, Some((1000, 1000)), "PulseAudio refuses to run as root");
        let script = &process.argv[2];
        assert!(script.contains("module-null-sink sink_name=svbox rate=48000 channels=2"));
        assert!(script.contains("module-native-protocol-unix auth-anonymous=1 socket=/run/svbox/pulse/native"));
        assert!(script.contains("module-simple-protocol-unix socket=/run/svbox/pulse-pcm.sock record=true playback=false source=svbox.monitor rate=48000 format=s16le channels=2"));
        assert!(!script.contains("tcp"), "no network listener");
        let env = audio_env();
        assert_eq!(env["PULSE_SERVER"], "unix:/run/svbox/pulse/native");
        assert_eq!(env["SVBOX_AUDIO_SOCKET"], "/run/svbox/audio.sock");
    }

    #[test]
    fn stage_3_settings_default_to_the_stage_2_behaviour_and_are_validated() {
        let config = DesktopConfig::default();
        assert_eq!((config.server, config.wayland_scale_120, config.audio), (DisplayServer::X11, 120, false));
        // A Stage 2 settings file has none of the new fields.
        let old: DesktopConfig = serde_json::from_str(r#"{"enabled":true,"resolution":"2K","backend":"SurfaceView"}"#).unwrap();
        assert_eq!((old.server, old.wayland_scale_120, old.audio), (DisplayServer::X11, 120, false));
        assert_eq!(serde_json::to_string(&DisplayServer::Wayland).unwrap(), "\"Wayland\"");
        let mut bad = DesktopConfig::default();
        bad.wayland_scale_120 = 30;
        assert!(bad.validate().is_err());
        bad.wayland_scale_120 = 180;
        bad.validate().unwrap();
    }

    #[test]
    fn passwords_use_only_unambiguous_characters() {
        let random: Vec<u8> = (0..=255).collect();
        let password = password_from(&random, 24);
        assert_eq!(password.len(), 24);
        assert!(password.chars().all(|c| c.is_ascii_alphanumeric() && !"0O1lIo".contains(c)), "{password}");
        assert_ne!(password_from(&random[10..], 24), password);
    }

    #[test]
    fn restart_backoff_is_capped() {
        assert_eq!(restart_delay_ms(0), 1000);
        assert_eq!(restart_delay_ms(1), 2000);
        assert_eq!(restart_delay_ms(4), 16_000);
        assert_eq!(restart_delay_ms(5), 30_000);
        assert_eq!(restart_delay_ms(50), 30_000);
    }

    #[test]
    fn display_core_is_only_pointed_at_a_running_server() {
        let layout = layout("dc");
        let paths = Paths::new(&layout);
        let cookie = [1u8; 16];
        let file = Framebuffer::File("/tmp/fb/Xvfb_screen0".into());
        let stopped = display_core_config(&paths, false, Some(&file), &cookie, Resolution::Fhd);
        assert!(stopped["x11"].is_null());
        assert_eq!(stopped["mode"]["width"], 1920);
        let running = display_core_config(&paths, true, Some(&file), &cookie, Resolution::Qhd);
        assert_eq!(running["x11"]["framebuffer"], "/tmp/fb/Xvfb_screen0");
        assert!(running["x11"]["framebuffer_socket"].is_null());
        // Shared memory: the display core is told where to fetch the descriptor, and a new
        // server start changes the configuration so it fetches again.
        let memfd = display_core_config(&paths, true, Some(&Framebuffer::Handoff { generation: 3 }), &cookie, Resolution::Fhd);
        assert_eq!(memfd["x11"]["framebuffer_socket"], paths.host_fb_handoff.to_string_lossy().as_ref());
        assert!(memfd["x11"]["framebuffer"].is_null());
        assert_ne!(memfd, display_core_config(&paths, true, Some(&Framebuffer::Handoff { generation: 4 }), &cookie, Resolution::Fhd));
        assert_eq!(running["x11"]["cookie"], "01".repeat(16));
        assert_eq!(running["x11"]["socket"], paths.host_x_socket.to_string_lossy().as_ref());
        assert_eq!((running["mode"]["width"].as_u64(), running["mode"]["height"].as_u64()), (Some(2560), Some(1440)));
        assert_eq!(running["scanout_socket"], paths.host_scanout_socket.to_string_lossy().as_ref());
        assert!(display_core_config(&paths, true, None, &cookie, Resolution::Fhd)["x11"].is_null());
    }

    #[test]
    fn installation_is_detected_from_the_rootfs() {
        let layout = layout("installed");
        assert_eq!(Installed::detect(&layout), Installed::default());
        let rootfs = layout.rootfs();
        for path in ["usr/bin/Xvfb", "usr/bin/startxfce4", "usr/bin/dbus-run-session", "opt/svbox/code-server/bin/code-server"] {
            std::fs::create_dir_all(rootfs.join(path).parent().unwrap()).unwrap();
            std::fs::write(rootfs.join(path), "").unwrap();
        }
        assert_eq!(Installed::detect(&layout), Installed { x_server: true, session: true, code_server: true, xwayland: false, pulseaudio: false, ..Installed::default() });
        for path in ["usr/bin/Xwayland", "usr/bin/pulseaudio"] {
            std::fs::write(rootfs.join(path), "").unwrap();
        }
        assert_eq!(Installed::detect(&layout), Installed { x_server: true, session: true, code_server: true, xwayland: true, pulseaudio: true, ..Installed::default() });
    }

    #[test]
    fn stage4_settings_reach_the_display_core() {
        let layout = layout("stage4");
        let paths = Paths::new(&layout);
        let cookie = [7u8; 16];
        // Defaults: presenter left to the display core, no gamepad bridge, no game promotion.
        let plain = display_core_config_for(&paths, &DesktopConfig { enabled: true, server: DisplayServer::Wayland, ..DesktopConfig::default() }, true, None, &cookie);
        assert_eq!(plain["presenter"], "auto");
        assert!(plain["gamepad"].is_null());
        assert_eq!(plain["wayland"]["promote_new"], false);

        let game = DesktopConfig {
            enabled: true,
            server: DisplayServer::Wayland,
            session: SessionKind::Game,
            presenter: Presenter::Vulkan,
            gamepad: true,
            audio: true,
            audio_low_latency: true,
            ..DesktopConfig::default()
        };
        let value = display_core_config_for(&paths, &game, true, None, &cookie);
        assert_eq!(value["presenter"], "vulkan");
        assert_eq!(value["gamepad"]["socket"], paths.host_gamepad_socket.to_string_lossy().as_ref());
        assert!(paths.host_gamepad_socket.starts_with(&paths.host_dir), "inside the private display directory");
        assert_eq!(value["audio"]["low_latency"], true);
        assert_eq!(value["wayland"]["promote_new"], true, "a game window takes the main screen");
        assert_eq!(display_core_config_for(&paths, &DesktopConfig { presenter: Presenter::Egl, ..DesktopConfig::default() }, false, None, &cookie)["presenter"], "egl");
    }

    #[test]
    fn the_gamepad_environment_preloads_the_shim_only_when_it_exists() {
        let mut env = gamepad_env();
        assert_eq!(env["SVBOX_GAMEPAD_SOCKET"], Paths::guest_gamepad_socket());
        assert_eq!(env["SDL_JOYSTICK_DISABLE_UDEV"], "1");
        assert_eq!(env["SVBOX_GAMEPAD_PRELOAD"], GAMEPAD_SHIM);
        // The general guest environment never preloads: SSH sessions run Android tools in it.
        assert!(!env.contains_key("LD_PRELOAD"));
        gamepad_preload(&mut env, false);
        assert!(!env.contains_key("LD_PRELOAD"), "a missing library would make every program print an error");
        gamepad_preload(&mut env, true);
        assert_eq!(env["LD_PRELOAD"], GAMEPAD_SHIM);
        // One value for the three ABIs of a Steam session: the loader of each fills in its own.
        assert!(GAMEPAD_SHIM.contains("/$LIB/"));
        assert_eq!(GAMEPAD_SHIM.replace("$LIB", "lib/aarch64-linux-gnu"), GAMEPAD_SHIM_NATIVE);
    }

    #[test]
    fn the_sound_server_gets_small_fragments_only_in_low_latency_mode() {
        let env = BTreeMap::new();
        let normal = pulseaudio_process(&env).argv.join(" ");
        let tuned = pulseaudio_process_tuned(&env, true).argv.join(" ");
        assert!(tuned.contains("default-fragment-size-msec = 5") && tuned.contains("default-fragments = 2"));
        assert!(!normal.contains("default-fragment"), "the desktop profile keeps PulseAudio's defaults");
        // Both rewrite the daemon's own configuration file, so switching back takes effect.
        for script in [&normal, &tuned] {
            assert!(script.contains("pulse/home/.config/pulse/daemon.conf"));
            assert!(script.contains("module-simple-protocol-unix"));
        }
        assert_eq!(GAME_PULSE_LATENCY_MS, 20);
    }

    #[test]
    fn the_game_session_runs_the_launcher_with_wayland_variables() {
        let env = BTreeMap::from([("SVBOX_GAME_LAUNCHER".to_string(), "steam".to_string())]);
        let process = game_session_process(&env, DisplayServer::Wayland);
        assert_eq!(process.argv, [GAME_SESSION_BIN]);
        // Unlike the XFCE session it keeps the Wayland socket: games present through it.
        assert_eq!(process.env["WAYLAND_DISPLAY"], Paths::guest_wayland_socket());
        assert_eq!(process.env["DISPLAY"], format!(":{XWAYLAND_DISPLAY_NUMBER}"));
        assert_eq!(process.env["SVBOX_GAME_LAUNCHER"], "steam");
        assert!(session_process_for(&env, DisplayServer::Wayland).env.get("WAYLAND_DISPLAY").is_none());
        // The software-WSI switch of the GPU plan is not inherited by games (they would fall
        // back to shared memory); the launcher gets it under another name for X11 programs.
        let planned = BTreeMap::from([("MESA_VK_WSI_DEBUG".to_string(), "sw".to_string())]);
        let process = game_session_process(&planned, DisplayServer::Wayland);
        assert!(!process.env.contains_key("MESA_VK_WSI_DEBUG"));
        assert_eq!(process.env["SVBOX_X11_VK_WSI_DEBUG"], "sw");
        let mut direct = planned.clone();
        wayland_direct_env(&mut direct);
        assert!(direct.is_empty());
    }

    #[test]
    fn the_gamepad_node_exists_exactly_while_the_bridge_is_on() {
        let layout = layout("padnode");
        let dir = layout.input_dir();
        let sys = layout.input_sys_dir();
        assert!(dir.is_dir() && sys.is_dir(), "created with the rest of the layout");
        assert!(!gamepad_node(&dir, 0).exists());
        assert!(sync_gamepad_nodes(&dir, &sys, true));
        assert!(gamepad_node(&dir, 0).is_file());
        assert_eq!(gamepad_node(&dir, 0).file_name().unwrap(), "event0", "the name SDL and evdev tools look for");
        // The sysfs side: /sys/class/input/event0 leads to an event node of an input device
        // that names /dev/input/event0 and the Xbox 360 pad.
        assert_eq!(std::fs::read_link(sys.join("event0")).unwrap(), Path::new("svbox-pad0/event0"));
        let event = std::fs::read_to_string(sys.join("event0/uevent")).unwrap();
        assert!(event.contains("DEVNAME=input/event0") && event.contains("MAJOR=13") && event.contains("MINOR=64"), "{event}");
        let device = std::fs::read_to_string(sys.join("svbox-pad0/uevent")).unwrap();
        assert!(device.contains("PRODUCT=3/28de/11ff/1") && device.contains("NAME=\"Microsoft X-Box 360 pad\""), "{device}");
        assert_eq!(std::fs::read_link(sys.join("svbox-pad0/event0/subsystem")).unwrap(), Path::new("/sys/class/input"));
        assert_eq!(std::fs::read_to_string(sys.join("svbox-pad0/id/vendor")).unwrap().trim(), "28de");
        // Switching on twice is harmless; switching off removes every node and description.
        assert!(sync_gamepad_nodes(&dir, &sys, true));
        std::fs::write(gamepad_node(&dir, 1), b"").unwrap();
        assert!(sync_gamepad_nodes(&dir, &sys, false));
        assert_eq!(std::fs::read_dir(&dir).unwrap().count(), 0);
        assert_eq!(std::fs::read_dir(&sys).unwrap().count(), 0);
    }
}
