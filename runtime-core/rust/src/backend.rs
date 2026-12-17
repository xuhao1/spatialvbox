//! Execution backends: where the guest operating system runs.
//!
//! [`ExecBackend`] is the seam between the supervisor and the thing that executes guest code.
//! Stage 1 ships [`ProotBackend`] (Ubuntu ARM64 userland under proot). Later backends (QEMU TCG,
//! AVF virtual machines) implement the same trait and report what they can do through
//! [`Capabilities`], so the supervisor, the SSH entry and the power state machine do not change.

use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::fs;
use std::io;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};

/// Path of the GuestAgent inside the guest.
pub const GUEST_AGENT_PATH: &str = "/usr/local/lib/svbox/svbox-guest-agent";
/// Socket the GuestAgent of the proot guest listens on, as the guest sees it.
pub const GUEST_AGENT_SOCKET: &str = "/run/svbox/agent.sock";

/// SHA256 of `ubuntu-base-24.04.5-base-arm64.tar.gz`, the rootfs pinned since Stage 0.
pub const UBUNTU_ROOTFS_SHA256: &str = "a91d5a93010193712d346d761372b7c9db6dfcf093893161c64ca107f05914f2";

/// On-disk layout. Every path derives from canonical roots: proot canonicalises the rootfs path,
/// and link2symlink targets recorded under `/data/user/0/...` would not match `/data/data/...`.
#[derive(Clone, Debug)]
pub struct Layout {
    /// State root of the core (`<filesDir>/core`).
    pub root: PathBuf,
    /// `nativeLibraryDir`: the only directory binaries may be executed from.
    pub native: PathBuf,
    /// App data directory (`/data/data/<package>`), the retargeted Termux prefix.
    pub data_dir: PathBuf,
    /// App-specific external storage, where rootfs tarballs are pushed.
    pub ext_dir: Option<PathBuf>,
}

impl Layout {
    pub fn new(root: &Path, native: &Path, data_dir: &Path, ext_dir: Option<&Path>) -> io::Result<Self> {
        fs::create_dir_all(root)?;
        Ok(Layout {
            root: root.canonicalize()?,
            native: native.canonicalize().unwrap_or_else(|_| native.to_path_buf()),
            data_dir: data_dir.canonicalize().unwrap_or_else(|_| data_dir.to_path_buf()),
            ext_dir: ext_dir.map(Path::to_path_buf),
        })
    }

    pub fn tool(&self, name: &str) -> PathBuf {
        self.native.join(name)
    }

    pub fn core_binary(&self) -> PathBuf {
        self.tool("libspatialvbox_core.so")
    }

    pub fn run_dir(&self) -> PathBuf {
        self.root.join("run")
    }

    /// Display sockets, X authority and framebuffer; bound at `/run/svbox` in every guest process.
    /// Bound at the guest's `/dev/input`: the placeholder nodes of the virtual gamepads. They
    /// are plain files; the gamepad shim answers for them (see `display-core`'s `gamepad.rs`).
    pub fn input_dir(&self) -> PathBuf {
        self.display_dir().join("input")
    }

    /// Bound at the guest's `/sys/class/input`: the sysfs description of the virtual gamepads.
    pub fn input_sys_dir(&self) -> PathBuf {
        self.display_dir().join("input-sys")
    }

    pub fn display_dir(&self) -> PathBuf {
        self.run_dir().join("display")
    }

    pub fn control_socket(&self) -> PathBuf {
        self.run_dir().join("core.sock")
    }

    /// Socket of the GuestAgent of the proot guest (`/run/svbox/agent.sock` inside it).
    pub fn agent_socket(&self) -> PathBuf {
        self.display_dir().join("agent.sock")
    }

    /// The GuestAgent as packaged in the APK: a static Linux ARM64 executable.
    pub fn packaged_agent(&self) -> PathBuf {
        self.tool("libsvbox_guest_agent.so")
    }

    /// Where the GuestAgent is installed in the guest system tree.
    pub fn guest_agent_binary(&self) -> PathBuf {
        self.rootfs().join(GUEST_AGENT_PATH.trim_start_matches('/'))
    }

    pub fn config_file(&self) -> PathBuf {
        self.root.join("config.json")
    }

    pub fn log_file(&self) -> PathBuf {
        self.root.join("logs/core.log")
    }

    pub fn ssh_dir(&self) -> PathBuf {
        self.root.join("ssh")
    }

    pub fn host_key(&self) -> PathBuf {
        self.ssh_dir().join("ssh_host_ed25519_key")
    }

    pub fn sshd_config(&self) -> PathBuf {
        self.ssh_dir().join("sshd_config")
    }

    /// Home directory sshd sees for the app user (reached through `<data_dir>/h`).
    pub fn l0_home(&self) -> PathBuf {
        self.root.join("l0/home")
    }

    pub fn authorized_keys(&self) -> PathBuf {
        self.l0_home().join(".ssh/authorized_keys")
    }

    pub fn guest_dir(&self) -> PathBuf {
        self.root.join("guest/ubuntu")
    }

    pub fn rootfs(&self) -> PathBuf {
        self.guest_dir().join("rootfs")
    }

    pub fn rootfs_stamp(&self) -> PathBuf {
        self.guest_dir().join("rootfs.installed")
    }

    /// User data kept outside the rootfs so reinstalling the system never touches it.
    pub fn userdata(&self, name: &str) -> PathBuf {
        self.root.join("userdata").join(name)
    }

    pub fn rescue_bin(&self) -> PathBuf {
        self.root.join("rescue/bin")
    }

    pub fn rescue_home(&self) -> PathBuf {
        self.root.join("rescue/home")
    }

    pub fn proot_tmp(&self) -> PathBuf {
        self.root.join("tmp")
    }

    /// Creates the directory skeleton and the links the retargeted L0 binaries expect.
    pub fn prepare(&self) -> io::Result<()> {
        let private = [
            self.root.clone(),
            self.run_dir(),
            self.display_dir(),
            self.display_dir().join("fb"),
            self.input_dir(),
            self.input_sys_dir(),
            self.ssh_dir(),
            self.root.join("logs"),
            self.root.join("l0"),
            self.l0_home(),
            self.l0_home().join(".ssh"),
            self.root.join("l0/etc/ssh"),
            self.root.join("l0/tmp"),
            self.root.join("l0/var/empty"),
            self.root.join("l0/bin"),
            self.guest_dir(),
            self.guest_dir().join("shm"),
            self.userdata("root"),
            self.userdata("home"),
            self.userdata("workspace"),
            self.rescue_bin(),
            self.rescue_home(),
            self.proot_tmp(),
        ];
        for dir in private {
            fs::create_dir_all(&dir)?;
        }
        for dir in [self.root.clone(), self.run_dir(), self.display_dir(), self.ssh_dir(), self.l0_home(), self.l0_home().join(".ssh")] {
            fs::set_permissions(&dir, fs::Permissions::from_mode(0o700))?;
        }
        // The L0 binaries were built for Termux; tools/stage1/fetch-l0-binaries.sh rewrote their
        // prefix to `<data_dir>/` and their home to `<data_dir>/h`.
        relink(&self.l0_home(), &self.data_dir.join("h"))?;
        for name in ["bin", "etc", "tmp", "var"] {
            relink(&self.root.join("l0").join(name), &self.data_dir.join(name))?;
        }
        // sshd refuses users whose shell does not exist. The user's shell is the session entry.
        relink(&self.core_binary(), &self.root.join("l0/bin/bash"))?;
        Ok(())
    }
}

/// Points `link` at `target`, replacing a stale link (nativeLibraryDir moves on every update).
pub fn relink(target: &Path, link: &Path) -> io::Result<()> {
    if fs::read_link(link).map(|current| current == target).unwrap_or(false) {
        return Ok(());
    }
    if fs::symlink_metadata(link).is_ok() {
        fs::remove_file(link)?;
    }
    std::os::unix::fs::symlink(target, link)
}

/// A fully resolved process invocation.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct CommandSpec {
    pub program: String,
    /// `argv[0]` when it must differ from the program path (multi-call binaries, login shells).
    pub arg0: Option<String>,
    pub args: Vec<String>,
    pub env: BTreeMap<String, String>,
    pub cwd: Option<String>,
}

impl CommandSpec {
    pub fn to_command(&self) -> tokio::process::Command {
        let mut command = tokio::process::Command::new(&self.program);
        if let Some(arg0) = &self.arg0 {
            command.arg0(arg0);
        }
        command.args(&self.args).env_clear().envs(&self.env);
        if let Some(cwd) = &self.cwd {
            command.current_dir(cwd);
        }
        command
    }
}

/// What a backend can offer. The UI and guest tooling read this instead of assuming proot.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
pub struct Capabilities {
    /// A real kernel of its own (systemd, namespaces, containers).
    pub own_kernel: bool,
    pub systemd: bool,
    pub containers: bool,
    /// Its own network stack (true NAT / bridged attachments instead of the host's stack).
    pub own_network_stack: bool,
    /// How the guest is paused in Laptop Sleep.
    pub freeze: FreezeKind,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
pub enum FreezeKind {
    /// SIGSTOP / SIGCONT over the process tree (tracers first).
    SignalStop,
    /// Pause vCPUs / ACPI S3 (future VM backends).
    VcpuPause,
}

/// A process to run inside the guest.
#[derive(Clone, Debug, Default)]
pub struct GuestProcess {
    pub argv: Vec<String>,
    /// Variables added to (or overriding) the guest base environment.
    pub env: BTreeMap<String, String>,
    pub cwd: Option<String>,
    /// Host paths to expose in the guest, `host[:guest]`.
    pub extra_binds: Vec<String>,
    /// Keep background children alive after the first process exits.
    pub keep_children: bool,
    /// Run as this uid and gid inside the guest instead of root (programs such as PulseAudio
    /// refuse to run as root).
    pub identity: Option<(u32, u32)>,
}

pub trait ExecBackend: Send + Sync {
    fn name(&self) -> &'static str;
    fn capabilities(&self) -> Capabilities;
    /// `Ok` when the guest system is installed and usable; `Err` explains what is missing.
    fn ready(&self) -> Result<(), String>;
    /// Human-readable identity of the installed guest, for example `Ubuntu 24.04.5 LTS`.
    fn guest_description(&self) -> Option<String>;
    /// Host command that runs `process` inside the guest.
    fn guest_command(&self, process: &GuestProcess) -> CommandSpec;
}

pub struct ProotBackend {
    layout: Layout,
}

impl ProotBackend {
    pub fn new(layout: Layout) -> Self {
        ProotBackend { layout }
    }

    pub fn layout(&self) -> &Layout {
        &self.layout
    }

    /// Environment of the proot process itself (not of the guest).
    fn proot_env(&self) -> BTreeMap<String, String> {
        let l = &self.layout;
        BTreeMap::from([
            ("PROOT_LOADER".into(), path(&l.tool("libproot-loader.so"))),
            ("PROOT_TMP_DIR".into(), path(&l.proot_tmp())),
            // Hard links are emulated with symlinks kept inside the rootfs (apps may not link()).
            ("PROOT_L2S_DIR".into(), path(&l.rootfs().join(".l2s"))),
            ("LD_LIBRARY_PATH".into(), path(&l.native)),
        ])
    }

    /// Runs a host (bionic) program under proot's fake-root identity, without a guest rootfs.
    pub fn host_command(&self, argv: &[String]) -> CommandSpec {
        let mut args = vec!["--link2symlink".to_string(), "-0".to_string()];
        args.extend(argv.iter().cloned());
        CommandSpec {
            program: path(&self.layout.tool("libproot.so")),
            arg0: None,
            args,
            env: self.proot_env(),
            cwd: None,
        }
    }

    /// Candidate rootfs tarballs, newest location first.
    pub fn tarball_candidates(&self) -> Vec<PathBuf> {
        let Some(ext) = &self.layout.ext_dir else { return Vec::new() };
        vec![ext.join("guest/rootfs.tar.gz"), ext.join("stage0/rootfs.tar.gz")]
    }

    pub fn stamp(&self) -> Option<String> {
        fs::read_to_string(self.layout.rootfs_stamp()).ok()
    }

    pub fn stamp_text(&self, tarball: &Path, sha256: &str) -> String {
        format!(
            "ubuntu-base 24.04 arm64\nsha256 {sha256}\nsource {}\nat {}\n",
            tarball.display(),
            self.layout.rootfs().display()
        )
    }

    /// Base environment of every guest process.
    pub fn guest_env() -> BTreeMap<String, String> {
        BTreeMap::from([
            ("HOME".into(), "/root".into()),
            ("USER".into(), "root".into()),
            ("LOGNAME".into(), "root".into()),
            ("SHELL".into(), "/bin/bash".into()),
            ("PATH".into(), "/usr/local/sbin:/usr/local/bin:/usr/sbin:/usr/bin:/sbin:/bin".into()),
            ("LANG".into(), "C.UTF-8".into()),
            ("TERM".into(), "xterm-256color".into()),
        ])
    }
}

fn path(p: &Path) -> String {
    p.to_string_lossy().into_owned()
}

impl ExecBackend for ProotBackend {
    fn name(&self) -> &'static str {
        "proot"
    }

    fn capabilities(&self) -> Capabilities {
        Capabilities {
            own_kernel: false,
            systemd: false,
            containers: false,
            own_network_stack: false,
            freeze: FreezeKind::SignalStop,
        }
    }

    fn ready(&self) -> Result<(), String> {
        let rootfs = self.layout.rootfs();
        let stamp = self.stamp().ok_or("guest rootfs is not installed")?;
        // The stamp records the canonical install location: a tree unpacked for another path
        // has dangling link2symlink targets.
        if !stamp.contains(&format!("at {}\n", rootfs.display())) {
            return Err("guest rootfs was installed for a different path".into());
        }
        if !rootfs.join("bin/sh").exists() && fs::symlink_metadata(rootfs.join("bin")).is_err() {
            return Err("guest rootfs has no /bin".into());
        }
        if !rootfs.join("usr/bin/env").exists() {
            return Err("guest rootfs is incomplete (/usr/bin/env missing)".into());
        }
        Ok(())
    }

    fn guest_description(&self) -> Option<String> {
        let release = fs::read_to_string(self.layout.rootfs().join("usr/lib/os-release")).ok()?;
        release
            .lines()
            .find_map(|line| line.strip_prefix("PRETTY_NAME="))
            .map(|value| value.trim_matches('"').to_string())
    }

    fn guest_command(&self, process: &GuestProcess) -> CommandSpec {
        let l = &self.layout;
        let mut args: Vec<String> = Vec::new();
        if !process.keep_children {
            args.push("--kill-on-exit".into());
        }
        let identity = match process.identity {
            Some((uid, gid)) => vec!["-i".to_string(), format!("{uid}:{gid}")],
            None => vec!["-0".to_string()],
        };
        args.push("--link2symlink".into());
        args.extend(identity);
        args.extend(["-r".into(), path(&l.rootfs())]);
        // System V IPC (semget, shmget, msgget) emulated by PRoot: Android kernels are built
        // without it and the calls fail with ENOSYS, which Steam's tools take as fatal
        // (steamcmd: "threadtools.cpp: Assertion Failed: Function not implemented").
        args.push("--sysvipc".into());
        let mut binds = vec![
            "/dev".to_string(),
            "/proc".to_string(),
            "/sys".to_string(),
            // Android's /dev has neither of these; shells and many tools expect them.
            "/proc/self/fd:/dev/fd".to_string(),
            "/proc/self/fd/0:/dev/stdin".to_string(),
            "/proc/self/fd/1:/dev/stdout".to_string(),
            "/proc/self/fd/2:/dev/stderr".to_string(),
            format!("{}:/dev/shm", path(&l.guest_dir().join("shm"))),
            // User data lives outside the rootfs and survives a system reinstall.
            format!("{}:/root", path(&l.userdata("root"))),
            format!("{}:/home", path(&l.userdata("home"))),
            format!("{}:/workspace", path(&l.userdata("workspace"))),
            // Display plumbing (X authority, framebuffer, scanout socket), see `desktop`.
            format!("{}:{}", path(&l.display_dir()), crate::desktop::GUEST_RUN_DIR),
            // Android's own /dev/input is closed to apps; the guest sees this directory instead,
            // which holds a node per virtual gamepad while the gamepad bridge is on.
            format!("{}:/dev/input", path(&l.input_dir())),
            // ... and its description where udev-style programs look a device node up (Wine
            // resolves /sys/class/input/eventN before it opens /dev/input/eventN). Android's
            // own entries there describe devices the guest cannot open anyway.
            format!("{}:/sys/class/input", path(&l.input_sys_dir())),
        ];
        binds.extend(process.extra_binds.iter().cloned());
        for bind in binds {
            args.push("-b".into());
            args.push(bind);
        }
        args.push("-w".into());
        args.push(process.cwd.clone().unwrap_or_else(|| "/root".into()));
        args.push("/usr/bin/env".into());
        args.push("-i".into());
        let mut env = Self::guest_env();
        env.extend(process.env.clone());
        for (key, value) in &env {
            args.push(format!("{key}={value}"));
        }
        // `env` reads any leading word containing '=' as an assignment, and nativeLibraryDir
        // paths do contain '=' (/data/app/~~...==/...). Such a program is started through sh.
        if process.argv.first().map(|program| program.contains('=')).unwrap_or(false) {
            args.extend(["/bin/sh".to_string(), "-c".to_string(), "exec \"$0\" \"$@\"".to_string()]);
        }
        args.extend(process.argv.iter().cloned());
        let mut proot_env = self.proot_env();
        if process.env.get("SVBOX_GAME_MODE").map(|v| v == "1").unwrap_or(false) {
            // Game sessions use connected Unix/Wayland/Wine sockets (dest_addr == NULL); allow
            // those sendto/recvfrom calls directly in the PRoot seccomp-BPF filter.
            proot_env.insert("PROOT_FAST_SOCKET_IO".into(), "1".into());
        }
        CommandSpec { program: path(&l.tool("libproot.so")), arg0: None, args, env: proot_env, cwd: None }
    }
}

/// Files the core owns inside the guest. Rewritten on every start so they track the app version.
pub fn provision_guest(layout: &Layout) -> io::Result<()> {
    let rootfs = layout.rootfs();
    for dir in ["workspace", "run", "tmp", "usr/local/lib/svbox", "etc/profile.d", "etc/apt/apt.conf.d"] {
        fs::create_dir_all(rootfs.join(dir))?;
    }
    fs::set_permissions(rootfs.join("tmp"), fs::Permissions::from_mode(0o1777))?;
    write_if_changed(&rootfs.join("usr/local/lib/svbox/agent.sh"), GUEST_AGENT)?;
    install_guest_agent(layout)?;
    write_if_changed(&rootfs.join("etc/hostname"), "spatialvbox\n")?;
    write_if_changed(
        &rootfs.join("etc/hosts"),
        "127.0.0.1 localhost spatialvbox\n::1 localhost ip6-localhost ip6-loopback\n",
    )?;
    // Under proot every uid is the app's; apt must not try to drop to the _apt user.
    write_if_changed(&rootfs.join("etc/apt/apt.conf.d/99spatialvbox"), "APT::Sandbox::User \"root\";\n")?;
    // Prefer IPv4 over unreachable AAAA records on IPv4-only Android Wi-Fi (keeps IPv6 fallback
    // working when a host only publishes AAAA).
    let gai_file = rootfs.join("etc/gai.conf");
    let gai_rule = "precedence ::ffff:0:0/96  100";
    let gai_cur = fs::read_to_string(&gai_file).unwrap_or_default();
    if !gai_cur.lines().any(|line| line.trim() == gai_rule) {
        let mut updated = gai_cur;
        if !updated.is_empty() && !updated.ends_with('\n') {
            updated.push('\n');
        }
        updated.push_str(gai_rule);
        updated.push('\n');
        let _ = write_if_changed(&gai_file, &updated);
    }
    // The app's Android supplementary groups (inet, cache, ...) are visible inside the guest.
    // Give them names so login shells do not print "cannot find name for group ID".
    let group_file = rootfs.join("etc/group");
    if let Ok(current) = fs::read_to_string(&group_file) {
        write_if_changed(&group_file, &with_android_groups(&current, &supplementary_groups()))?;
    }
    Ok(())
}

/// Copies the packaged GuestAgent into the guest when it is missing or differs (an app update
/// brings a new one). Returns whether the guest has the agent afterwards.
pub fn install_guest_agent(layout: &Layout) -> io::Result<bool> {
    let source = layout.packaged_agent();
    let target = layout.guest_agent_binary();
    let Ok(packaged) = fs::read(&source) else { return Ok(target.exists()) };
    if fs::read(&target).map(|installed| installed != packaged).unwrap_or(true) {
        if let Some(parent) = target.parent() {
            fs::create_dir_all(parent)?;
        }
        let tmp = target.with_extension("svbox-tmp");
        fs::write(&tmp, &packaged)?;
        fs::set_permissions(&tmp, fs::Permissions::from_mode(0o755))?;
        fs::rename(&tmp, &target)?;
    }
    // On PATH too, for the audio test tone and for people at a shell.
    let bin = layout.rootfs().join("usr/local/bin");
    fs::create_dir_all(&bin)?;
    relink(Path::new("../lib/svbox/svbox-guest-agent"), &bin.join("svbox-guest-agent"))?;
    Ok(true)
}

/// The process that is the guest's agent: the Rust GuestAgent when the guest has it, else the
/// shell placeholder of Stage 1 (same line protocol on stdin / stdout, nothing else).
pub fn guest_agent_process(layout: &Layout, env: &BTreeMap<String, String>) -> (GuestProcess, bool) {
    if layout.guest_agent_binary().exists() {
        let argv = vec![GUEST_AGENT_PATH.to_string(), "serve".into(), "--listen".into(), format!("unix:{GUEST_AGENT_SOCKET}"), "--stdio-lines".into(), "--heartbeat-ms".into(), "5000".into()];
        (GuestProcess { argv, env: env.clone(), ..GuestProcess::default() }, true)
    } else {
        (GuestProcess { argv: vec!["/bin/sh".into(), "/usr/local/lib/svbox/agent.sh".into()], env: env.clone(), ..GuestProcess::default() }, false)
    }
}

fn supplementary_groups() -> Vec<u32> {
    let mut groups = vec![0 as libc::gid_t; 64];
    // SAFETY: the buffer holds `groups.len()` entries, as passed.
    let count = unsafe { libc::getgroups(groups.len() as libc::c_int, groups.as_mut_ptr()) };
    groups.truncate(count.max(0) as usize);
    groups
}

/// Appends an `android_<gid>` entry for every gid that `/etc/group` does not know yet.
pub fn with_android_groups(group_file: &str, gids: &[u32]) -> String {
    let mut text = group_file.to_string();
    if !text.is_empty() && !text.ends_with('\n') {
        text.push('\n');
    }
    for gid in gids {
        let known = text.lines().any(|line| line.split(':').nth(2) == Some(gid.to_string().as_str()));
        if !known {
            text.push_str(&format!("android_{gid}:x:{gid}:\n"));
        }
    }
    text
}

pub fn write_if_changed(path: &Path, content: &str) -> io::Result<bool> {
    if fs::read_to_string(path).map(|current| current == content).unwrap_or(false) {
        return Ok(false);
    }
    // A dangling symlink (for example Ubuntu's /etc/resolv.conf -> ../run/...) is replaced.
    if fs::symlink_metadata(path).map(|meta| meta.file_type().is_symlink()).unwrap_or(false) {
        fs::remove_file(path)?;
    }
    let tmp = path.with_extension("svbox-tmp");
    fs::write(&tmp, content)?;
    fs::rename(&tmp, path)?;
    Ok(true)
}

/// Line protocol placeholder for the Stage 3 GuestAgent. It only uses shell built-ins, so an idle
/// agent costs no CPU and a `ping` round trip measures how quickly the guest answers.
const GUEST_AGENT: &str = r#"#!/bin/sh
# SpatialVBox guest agent (Stage 1 placeholder). Managed by the core; edits are overwritten.
echo "ready $$"
while IFS= read -r line; do
  case "$line" in
    ping*) echo "pong${line#ping}" ;;
    sync) sync; echo "synced" ;;
    quit) exit 0 ;;
    *) echo "error unknown request" ;;
  esac
done
"#;

#[cfg(test)]
mod tests {
    use super::*;

    fn layout(tag: &str) -> Layout {
        let base = std::env::temp_dir().join(format!("svbox-backend-{tag}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&base);
        fs::create_dir_all(base.join("data/files/core")).unwrap();
        fs::create_dir_all(base.join("native")).unwrap();
        Layout::new(&base.join("data/files/core"), &base.join("native"), &base.join("data"), Some(&base.join("ext"))).unwrap()
    }

    #[test]
    fn prepare_creates_private_dirs_and_retarget_links() {
        let l = layout("prepare");
        l.prepare().unwrap();
        l.prepare().unwrap(); // idempotent
        assert_eq!(fs::metadata(l.run_dir()).unwrap().permissions().mode() & 0o777, 0o700);
        assert_eq!(fs::read_link(l.data_dir.join("h")).unwrap(), l.l0_home());
        assert_eq!(fs::read_link(l.data_dir.join("bin")).unwrap(), l.root.join("l0/bin"));
        assert_eq!(fs::read_link(l.root.join("l0/bin/bash")).unwrap(), l.core_binary());
        for name in ["root", "home", "workspace"] {
            assert!(l.userdata(name).is_dir());
        }
    }

    #[test]
    fn relink_replaces_a_stale_target() {
        let l = layout("relink");
        l.prepare().unwrap();
        let link = l.root.join("l0/bin/bash");
        relink(Path::new("/old/native/libspatialvbox_core.so"), &link).unwrap();
        l.prepare().unwrap();
        assert_eq!(fs::read_link(&link).unwrap(), l.core_binary());
    }

    #[test]
    fn guest_command_uses_canonical_rootfs_and_persistent_binds() {
        let l = layout("command");
        let backend = ProotBackend::new(l.clone());
        let spec = backend.guest_command(&GuestProcess {
            argv: vec!["/bin/bash".into(), "-l".into()],
            env: BTreeMap::from([("TERM".into(), "vt100".into()), ("HTTP_PROXY".into(), "http://127.0.0.1:7890".into())]),
            ..GuestProcess::default()
        });
        assert_eq!(spec.program, l.tool("libproot.so").to_string_lossy());
        let args = spec.args.join(" ");
        assert!(args.starts_with("--kill-on-exit --link2symlink -0 -r "));
        assert!(args.contains(&format!("-r {}", l.rootfs().display())));
        assert!(args.contains(&format!("-b {}:/workspace", l.userdata("workspace").display())));
        assert!(args.contains(&format!("-b {}:/home", l.userdata("home").display())));
        assert!(args.contains(&format!("-b {}:/root", l.userdata("root").display())));
        assert!(args.contains(&format!("-b {}:/dev/input", l.input_dir().display())));
        assert!(args.contains(&format!("-b {}:/sys/class/input", l.input_sys_dir().display())));
        assert!(args.contains(" --sysvipc "), "System V IPC is emulated for the guest");
        assert!(l.input_dir().starts_with(l.display_dir()), "inside the private display directory");
        assert!(args.contains("-w /root /usr/bin/env -i "));
        assert!(args.contains("TERM=vt100"));
        assert!(args.contains("HTTP_PROXY=http://127.0.0.1:7890"));
        assert!(args.ends_with("/bin/bash -l"));
        assert_eq!(spec.env["PROOT_L2S_DIR"], l.rootfs().join(".l2s").to_string_lossy());
        assert!(!spec.env["PROOT_L2S_DIR"].contains("/data/user/0"));
        assert_eq!(spec.env["PROOT_LOADER"], l.tool("libproot-loader.so").to_string_lossy());
        assert!(!spec.env.contains_key("PROOT_FAST_SOCKET_IO"));

        let game_spec = backend.guest_command(&GuestProcess {
            argv: vec!["/opt/svbox/stage4/svbox-game-session".into()],
            env: BTreeMap::from([("SVBOX_GAME_MODE".into(), "1".into())]),
            ..GuestProcess::default()
        });
        assert_eq!(game_spec.env.get("PROOT_FAST_SOCKET_IO").map(String::as_str), Some("1"));
    }

    #[test]
    fn keep_children_and_extra_binds_are_honoured() {
        let backend = ProotBackend::new(layout("binds"));
        let spec = backend.guest_command(&GuestProcess {
            argv: vec!["/x".into()],
            cwd: Some("/workspace".into()),
            extra_binds: vec!["/system".into()],
            keep_children: true,
            ..GuestProcess::default()
        });
        assert!(!spec.args.contains(&"--kill-on-exit".to_string()));
        let args = spec.args.join(" ");
        assert!(args.contains("-b /system -w /workspace"));
    }

    #[test]
    fn a_process_can_run_as_an_unprivileged_guest_user() {
        let backend = ProotBackend::new(layout("identity"));
        let spec = backend.guest_command(&GuestProcess { argv: vec!["/usr/bin/pulseaudio".into()], identity: Some((1000, 1000)), ..GuestProcess::default() });
        let args = spec.args.join(" ");
        assert!(args.starts_with("--kill-on-exit --link2symlink -i 1000:1000 -r "), "{args}");
        assert!(!spec.args.contains(&"-0".to_string()));
    }

    #[test]
    fn program_paths_containing_equals_are_not_parsed_as_assignments() {
        let backend = ProotBackend::new(layout("equals"));
        let program = "/data/app/~~KZaIwg==/com.spatialvbox.app-GEtY==/lib/arm64/libsftp-server.so";
        let spec = backend.guest_command(&GuestProcess { argv: vec![program.into(), "-e".into()], ..GuestProcess::default() });
        let tail = &spec.args[spec.args.len() - 5..];
        assert_eq!(tail, ["/bin/sh", "-c", "exec \"$0\" \"$@\"", program, "-e"]);
        // Ordinary programs are passed to env directly.
        let spec = backend.guest_command(&GuestProcess { argv: vec!["/bin/ls".into()], ..GuestProcess::default() });
        assert!(!spec.args.contains(&"exec \"$0\" \"$@\"".to_string()));
    }

    #[test]
    fn readiness_requires_a_stamp_for_this_exact_path() {
        let l = layout("ready");
        l.prepare().unwrap();
        let backend = ProotBackend::new(l.clone());
        assert!(backend.ready().unwrap_err().contains("not installed"));

        fs::create_dir_all(l.rootfs().join("usr/bin")).unwrap();
        fs::create_dir_all(l.rootfs().join("bin")).unwrap();
        fs::write(l.rootfs().join("usr/bin/env"), "").unwrap();
        fs::write(l.rootfs_stamp(), "sha256 x\nat /data/user/0/com.spatialvbox.app/files/core/guest/ubuntu/rootfs\n").unwrap();
        assert!(backend.ready().unwrap_err().contains("different path"));

        fs::write(l.rootfs_stamp(), backend.stamp_text(Path::new("/sdcard/rootfs.tar.gz"), "abc")).unwrap();
        assert_eq!(backend.ready(), Ok(()));
        fs::remove_file(l.rootfs().join("usr/bin/env")).unwrap();
        assert!(backend.ready().unwrap_err().contains("incomplete"));
    }

    #[test]
    fn provisioning_is_idempotent_and_replaces_dangling_links() {
        let l = layout("provision");
        l.prepare().unwrap();
        fs::create_dir_all(l.rootfs().join("etc")).unwrap();
        std::os::unix::fs::symlink("../run/systemd/resolve/stub-resolv.conf", l.rootfs().join("etc/resolv.conf")).unwrap();
        provision_guest(&l).unwrap();
        provision_guest(&l).unwrap();
        assert!(fs::read_to_string(l.rootfs().join("usr/local/lib/svbox/agent.sh")).unwrap().contains("pong"));
        assert!(write_if_changed(&l.rootfs().join("etc/resolv.conf"), "nameserver 1.1.1.1\n").unwrap());
        assert!(!write_if_changed(&l.rootfs().join("etc/resolv.conf"), "nameserver 1.1.1.1\n").unwrap());
        assert_eq!(fs::read_to_string(l.rootfs().join("etc/resolv.conf")).unwrap(), "nameserver 1.1.1.1\n");
        assert!(!fs::symlink_metadata(l.rootfs().join("etc/resolv.conf")).unwrap().file_type().is_symlink());
    }

    #[test]
    fn the_packaged_guest_agent_is_installed_and_replaced_on_update() {
        let l = layout("agent");
        l.prepare().unwrap();
        fs::create_dir_all(l.rootfs().join("etc")).unwrap();
        // Without a packaged agent the guest falls back to the shell placeholder.
        provision_guest(&l).unwrap();
        let (process, rust) = guest_agent_process(&l, &BTreeMap::new());
        assert!(!rust);
        assert_eq!(process.argv, ["/bin/sh", "/usr/local/lib/svbox/agent.sh"]);

        fs::write(l.packaged_agent(), b"agent v1").unwrap();
        provision_guest(&l).unwrap();
        assert_eq!(fs::read(l.guest_agent_binary()).unwrap(), b"agent v1");
        assert_eq!(fs::metadata(l.guest_agent_binary()).unwrap().permissions().mode() & 0o777, 0o755);
        assert_eq!(fs::read_link(l.rootfs().join("usr/local/bin/svbox-guest-agent")).unwrap(), Path::new("../lib/svbox/svbox-guest-agent"));
        let (process, rust) = guest_agent_process(&l, &BTreeMap::from([("HTTP_PROXY".to_string(), "x".to_string())]));
        assert!(rust);
        assert_eq!(process.argv.join(" "), "/usr/local/lib/svbox/svbox-guest-agent serve --listen unix:/run/svbox/agent.sock --stdio-lines --heartbeat-ms 5000");
        assert_eq!(process.env["HTTP_PROXY"], "x");
        // The socket is in the directory every guest process has bound at /run/svbox.
        assert_eq!(l.agent_socket(), l.display_dir().join("agent.sock"));

        // An app update ships a new agent: it replaces the installed one.
        fs::write(l.packaged_agent(), b"agent v2 with more bytes").unwrap();
        assert!(install_guest_agent(&l).unwrap());
        assert_eq!(fs::read(l.guest_agent_binary()).unwrap(), b"agent v2 with more bytes");
    }

    #[test]
    fn android_groups_are_named_once() {
        let base = "root:x:0:\ninet:x:3003:\n";
        let named = with_android_groups(base, &[0, 3003, 9997, 20167]);
        assert_eq!(named, "root:x:0:\ninet:x:3003:\nandroid_9997:x:9997:\nandroid_20167:x:20167:\n");
        assert_eq!(with_android_groups(&named, &[9997, 20167]), named);
        assert_eq!(with_android_groups("root:x:0:", &[5]), "root:x:0:\nandroid_5:x:5:\n");
    }

    #[test]
    fn capabilities_describe_proot_limits() {
        let backend = ProotBackend::new(layout("caps"));
        let caps = backend.capabilities();
        assert!(!caps.systemd && !caps.containers && !caps.own_kernel && !caps.own_network_stack);
        assert_eq!(caps.freeze, FreezeKind::SignalStop);
        assert_eq!(backend.name(), "proot");
    }
}
