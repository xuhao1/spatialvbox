//! `QemuTcgBackend`: a second [`ExecBackend`], next to proot, that boots a real guest operating
//! system in a virtual machine.
//!
//! It exists to rehearse the seams a hardware-virtualised guest (AVF) or Windows on ARM will
//! use, on a headset that offers no hypervisor to apps yet. Nothing in the VM is accelerated:
//! QEMU's TCG interprets ARM64 on ARM64. What it proves is that the rest of SpatialVBox does not
//! assume proot or Linux anywhere:
//!
//! | Seam | With proot | With this backend |
//! | :-- | :-- | :-- |
//! | `ExecBackend` | fork under ptrace | UEFI firmware boots a kernel; processes start through the GuestAgent |
//! | `DisplayCore` | windows composed for the guest | `ScanoutSink`: whole frames of the VM's virtio-gpu |
//! | `GuestAgent` | Unix socket | TCP through the NAT, or a virtio-serial port |
//! | `SshEntry` | `HostExec` (L0 sshd) | `PortForward` to the guest's own sshd |
//! | `NetAttachment` | the host's stack | its own stack behind user-mode NAT (or no NIC at all) |
//! | `GpuTransport` | Turnip / llvmpipe | virtio-gpu 2D scanout |
//! | `StorageProvider` | bind mounts | a qcow2 disk and a 9p share of `/workspace` |
//!
//! The VMM itself (`qemu-system-aarch64`) is a userland program and runs inside the Ubuntu
//! guest, where it is installed with apt; the daemon supervises it like any other service.
//! This file holds the pure parts: configuration, the QEMU command line, QMP messages, the RFB
//! (VNC) decoder and the `ScanoutSink` wire messages of the display bridge.

use crate::backend::{Capabilities, CommandSpec, ExecBackend, FreezeKind, GuestProcess, Layout};
use crate::cidr::Cidr;
use crate::desktop::{Resolution, GUEST_RUN_DIR};
use crate::net::{NetMode, NetPlan};
use crate::portgate::Listener;
use crate::ssh::{PortForwardEntry, SshEntry, SshPlan};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::net::{IpAddr, Ipv4Addr, SocketAddr};
use std::path::PathBuf;

pub const QEMU_BIN: &str = "/usr/bin/qemu-system-aarch64";
pub const QEMU_IMG_BIN: &str = "/usr/bin/qemu-img";
/// UEFI firmware of the `qemu-efi-aarch64` package.
pub const FIRMWARE: &str = "/usr/share/qemu-efi-aarch64/QEMU_EFI.fd";
/// Where the VM's files live inside the Ubuntu guest (on the persistent `/workspace`).
pub const VM_DIR: &str = "/workspace/.svbox-vm";
/// Name of the virtio-serial port the GuestAgent can be reached on without any network.
pub const AGENT_PORT_NAME: &str = "org.spatialvbox.agent";

/// Which entry a developer's `ssh -p 8022` reaches.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, Default)]
pub enum SshEntryChoice {
    /// The L0 sshd; sessions run in the proot guest (Stage 1).
    #[default]
    HostExec,
    /// The port is relayed to the sshd of the virtual machine.
    PortForward,
}

/// How the host reaches the GuestAgent inside the VM.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, Default)]
pub enum AgentTransport {
    /// TCP, forwarded by the VM's NAT. Needs a network attachment.
    #[default]
    Tcp,
    /// A virtio-serial port: works with no NIC at all.
    Serial,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct VmConfig {
    pub enabled: bool,
    pub memory_mb: u32,
    pub cpus: u32,
    /// Base disk image (qcow2), never written: the VM runs on an overlay next to it.
    pub image: String,
    /// NoCloud seed (SSH key, host name) for cloud images; empty = none.
    pub seed: String,
    /// Show the VM's screen through the display core's `ScanoutSink`.
    pub display: bool,
    pub ssh_entry: SshEntryChoice,
    pub agent_transport: AgentTransport,
    /// Loopback ports the VM's NAT forwards to its sshd and to its GuestAgent.
    pub ssh_host_port: u16,
    pub agent_host_port: u16,
    /// Share `/workspace` with the VM over 9p.
    pub share_workspace: bool,
}

impl Default for VmConfig {
    fn default() -> Self {
        VmConfig {
            enabled: false,
            memory_mb: 1024,
            cpus: 2,
            image: format!("{VM_DIR}/base.qcow2"),
            seed: format!("{VM_DIR}/seed.img"),
            display: true,
            ssh_entry: SshEntryChoice::HostExec,
            agent_transport: AgentTransport::Tcp,
            ssh_host_port: 2222,
            agent_host_port: 7700,
            share_workspace: true,
        }
    }
}

impl VmConfig {
    pub fn validate(&self) -> Result<(), String> {
        if !(256..=8192).contains(&self.memory_mb) {
            return Err("VM memory must be between 256 MB and 8 GB".into());
        }
        if !(1..=6).contains(&self.cpus) {
            return Err("VM CPU count must be between 1 and 6".into());
        }
        if self.ssh_host_port < 1024 || self.agent_host_port < 1024 || self.ssh_host_port == self.agent_host_port {
            return Err("VM forward ports must be two different ports of 1024 or higher".into());
        }
        if !self.image.starts_with('/') || self.image.contains("..") {
            return Err("the VM image must be an absolute path inside the guest".into());
        }
        Ok(())
    }

    pub fn overlay(&self) -> String {
        format!("{VM_DIR}/overlay.qcow2")
    }
}

/// The VM's network attachment for a network mode.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
pub enum VmNet {
    /// User-mode NAT (slirp): outbound connections work, inbound only through forwards.
    UserNat,
    /// No network device.
    None,
}

impl VmNet {
    /// `Mirrored`, `NAT` and `Mesh` all give the VM its own stack behind user-mode NAT (a mesh
    /// client then runs inside the VM); `None` removes the NIC.
    pub fn for_mode(mode: NetMode) -> VmNet {
        match mode {
            NetMode::None => VmNet::None,
            _ => VmNet::UserNat,
        }
    }
}

/// Host-side sockets of a running VM, in the private display directory.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct VmPaths {
    pub host_qmp: PathBuf,
    pub host_vnc: PathBuf,
    pub host_agent_serial: PathBuf,
    pub host_serial_log: PathBuf,
}

impl VmPaths {
    pub fn new(layout: &Layout) -> VmPaths {
        let dir = layout.display_dir();
        VmPaths { host_qmp: dir.join("vm-qmp.sock"), host_vnc: dir.join("vm-vnc.sock"), host_agent_serial: dir.join("vm-agent.sock"), host_serial_log: layout.userdata("workspace").join(".svbox-vm/serial.log") }
    }

    pub fn guest(name: &str) -> String {
        format!("{GUEST_RUN_DIR}/{name}")
    }
}

/// The QEMU command line. Every device is listed explicitly (`-nodefaults`).
pub fn qemu_args(config: &VmConfig, net: VmNet, resolution: Resolution) -> Vec<String> {
    let (width, height) = resolution.size();
    let mut args: Vec<String> = [
        "-name", "svbox-vm", "-nodefaults", "-display", "none", "-machine", "virt,gic-version=3", "-cpu", "max",
        // No hypervisor is available to apps on this device: pure emulation, one host thread per vCPU.
        "-accel", "tcg,thread=multi",
    ]
    .iter()
    .map(|arg| arg.to_string())
    .collect();
    let mut push = |items: &[String]| args.extend(items.iter().cloned());
    push(&["-smp".into(), config.cpus.to_string(), "-m".into(), config.memory_mb.to_string()]);
    // ExecBackend: a generic UEFI machine, nothing guest-specific.
    push(&["-bios".into(), FIRMWARE.into(), "-rtc".into(), "base=utc".into()]);
    // StorageProvider: a writable overlay on the base image, and the seed if there is one.
    push(&["-drive".into(), format!("if=virtio,format=qcow2,file={},discard=unmap", config.overlay())]);
    if !config.seed.is_empty() {
        push(&["-drive".into(), format!("if=virtio,format=raw,readonly=on,file={}", config.seed)]);
    }
    if config.share_workspace {
        push(&["-virtfs".into(), "local,path=/workspace,mount_tag=workspace,security_model=none,id=workspace".into()]);
    }
    // NetAttachment.
    match net {
        VmNet::UserNat => push(&[
            "-netdev".into(),
            format!("user,id=net0,hostfwd=tcp:127.0.0.1:{}-:22,hostfwd=tcp:127.0.0.1:{}-:7700", config.ssh_host_port, config.agent_host_port),
            "-device".into(),
            // No network boot: without `romfile=` QEMU wants the iPXE option ROM (a separate package).
            "virtio-net-pci,netdev=net0,romfile=".into(),
        ]),
        VmNet::None => push(&["-nic".into(), "none".into()]),
    }
    // GpuTransport + DisplayCore: virtio-gpu, told the size of the display core's monitor, with
    // its scanout exported over a private socket.
    push(&["-device".into(), format!("virtio-gpu-pci,xres={width},yres={height}"), "-vnc".into(), format!("unix:{}", VmPaths::guest("vm-vnc.sock"))]);
    push(&["-device".into(), "qemu-xhci".into(), "-device".into(), "usb-kbd".into(), "-device".into(), "usb-tablet".into()]);
    // Control: QMP for pause / resume / power, a serial console kept as a log.
    push(&["-qmp".into(), format!("unix:{},server=on,wait=off", VmPaths::guest("vm-qmp.sock"))]);
    push(&["-chardev".into(), format!("file,id=console,path={VM_DIR}/serial.log"), "-serial".into(), "chardev:console".into()]);
    // GuestAgent without a network: a virtio-serial port.
    push(&[
        "-device".into(),
        "virtio-serial-pci".into(),
        "-chardev".into(),
        format!("socket,id=agent,path={},server=on,wait=off", VmPaths::guest("vm-agent.sock")),
        "-device".into(),
        format!("virtserialport,chardev=agent,name={AGENT_PORT_NAME}"),
    ]);
    args
}

/// The process that runs the VM, and the script that prepares its disk first.
pub fn qemu_process(config: &VmConfig, net: VmNet, resolution: Resolution, env: &BTreeMap<String, String>) -> GuestProcess {
    let overlay = config.overlay();
    let quoted: Vec<String> = qemu_args(config, net, resolution).iter().map(|arg| format!("'{}'", arg.replace('\'', "'\\''"))).collect();
    // The overlay is created once; the base image is never written.
    let script = format!(
        "mkdir -p {VM_DIR} && rm -f {qmp} {vnc} {agent} && {{ [ -f {overlay} ] || {QEMU_IMG_BIN} create -q -f qcow2 -F qcow2 -b '{image}' {overlay}; }} && exec {QEMU_BIN} {args} 2>&1",
        qmp = VmPaths::guest("vm-qmp.sock"),
        vnc = VmPaths::guest("vm-vnc.sock"),
        agent = VmPaths::guest("vm-agent.sock"),
        image = config.image.replace('\'', ""),
        args = quoted.join(" "),
    );
    GuestProcess { argv: vec!["/bin/sh".into(), "-c".into(), script], env: env.clone(), cwd: Some("/workspace".into()), ..GuestProcess::default() }
}

/// What must be present before the VM can start, checked on the host side of the guest tree.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize)]
pub struct VmInstalled {
    pub qemu: bool,
    pub firmware: bool,
    pub image: bool,
    pub seed: bool,
}

impl VmInstalled {
    pub fn detect(layout: &Layout, config: &VmConfig) -> VmInstalled {
        // /workspace is user data bound from outside the rootfs; everything else is in it.
        let host = |guest_path: &str| match guest_path.strip_prefix("/workspace/") {
            Some(rest) => layout.userdata("workspace").join(rest),
            None => layout.rootfs().join(guest_path.trim_start_matches('/')),
        };
        VmInstalled { qemu: host(QEMU_BIN).exists() && host(QEMU_IMG_BIN).exists(), firmware: host(FIRMWARE).exists(), image: host(&config.image).exists(), seed: config.seed.is_empty() || host(&config.seed).exists() }
    }

    pub fn missing(&self) -> Option<&'static str> {
        if !self.qemu {
            Some("QEMU is not installed in the guest; run tools/stage3/provision-vm.sh")
        } else if !self.firmware {
            Some("the UEFI firmware (qemu-efi-aarch64) is not installed; run tools/stage3/provision-vm.sh")
        } else if !self.image {
            Some("the VM disk image is missing; run tools/stage3/provision-vm.sh")
        } else if !self.seed {
            Some("the VM seed image is missing; run tools/stage3/provision-vm.sh")
        } else {
            None
        }
    }
}

/// The VM as an execution backend. Processes are started inside it through the GuestAgent
/// (`vm-exec`, a mode of the core binary), authenticated with a token only the two sides know.
pub struct QemuTcgBackend {
    layout: Layout,
    config: VmConfig,
    /// What the guest said it is (from GuestAgent telemetry), once known.
    pub guest_os: Option<String>,
}

impl QemuTcgBackend {
    pub fn new(layout: Layout, config: VmConfig) -> Self {
        QemuTcgBackend { layout, config, guest_os: None }
    }

    pub fn exec_token_file(layout: &Layout) -> PathBuf {
        layout.root.join("vm-exec.token")
    }
}

impl ExecBackend for QemuTcgBackend {
    fn name(&self) -> &'static str {
        "qemu-tcg"
    }

    fn capabilities(&self) -> Capabilities {
        // A machine of its own: any init system, containers, its own network stack; it is paused
        // by stopping its vCPUs, not by signalling processes.
        Capabilities { own_kernel: true, systemd: true, containers: true, own_network_stack: true, freeze: FreezeKind::VcpuPause }
    }

    fn ready(&self) -> Result<(), String> {
        match VmInstalled::detect(&self.layout, &self.config).missing() {
            Some(missing) => Err(missing.to_string()),
            None => Ok(()),
        }
    }

    fn guest_description(&self) -> Option<String> {
        self.guest_os.clone()
    }

    fn guest_command(&self, process: &GuestProcess) -> CommandSpec {
        let mut args = vec!["vm-exec".to_string(), "--agent".into(), format!("127.0.0.1:{}", self.config.agent_host_port), "--token-file".into(), Self::exec_token_file(&self.layout).to_string_lossy().into_owned()];
        if let Some(cwd) = &process.cwd {
            args.extend(["--cwd".into(), cwd.clone()]);
        }
        for (key, value) in &process.env {
            args.extend(["--env".into(), format!("{key}={value}")]);
        }
        args.push("--".into());
        args.extend(process.argv.iter().cloned());
        CommandSpec { program: self.layout.core_binary().to_string_lossy().into_owned(), arg0: None, args, env: BTreeMap::from([("LD_LIBRARY_PATH".to_string(), self.layout.native.to_string_lossy().into_owned())]), cwd: None }
    }
}

/// Applies the SSH entry choice to a network plan. With `PortForward` and a running VM the SSH
/// port is relayed to the VM's sshd, and the L0 sshd (with its rescue shell) moves one port up
/// so the way back in is never lost.
pub fn apply_ssh_entry(plan: &mut NetPlan, config: &VmConfig, vm_running: bool, layout: &Layout) -> &'static str {
    let Some(listen) = plan.sshd_listen else { return "HostExec" };
    if config.ssh_entry != SshEntryChoice::PortForward || !vm_running {
        return "HostExec";
    }
    let entry = PortForwardEntry { target: SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), config.ssh_host_port) };
    let SshPlan::Forward { listen, target } = entry.plan(layout, listen) else { return "HostExec" };
    plan.sshd_listen = Some(SocketAddr::new(listen.ip(), listen.port() + 1));
    plan.listeners.push(Listener { rule: "ssh-entry:port-forward".into(), bind: listen, target, allow: vec![Cidr::new(IpAddr::V4(Ipv4Addr::new(127, 0, 0, 0)), 8).expect("constant")] });
    plan.notes.push(format!("SSH entry: port {} is forwarded to the virtual machine's sshd; the L0 sshd and its rescue shell are on port {}", listen.port(), listen.port() + 1));
    "PortForward"
}

// ---- QMP -------------------------------------------------------------------------------------------

/// A QMP command line.
pub fn qmp_command(name: &str, id: u64) -> String {
    format!("{}\n", serde_json::json!({"execute": name, "id": id}))
}

pub fn qmp_command_with(name: &str, arguments: serde_json::Value, id: u64) -> String {
    format!("{}\n", serde_json::json!({"execute": name, "arguments": arguments, "id": id}))
}

#[derive(Clone, Debug, PartialEq)]
pub enum QmpMessage {
    /// The banner QEMU sends on connect, with its version.
    Greeting { version: String },
    Return { id: Option<u64>, value: serde_json::Value },
    Error { id: Option<u64>, class: String, desc: String },
    Event { name: String, data: serde_json::Value },
}

pub fn parse_qmp(line: &str) -> Option<QmpMessage> {
    let value: serde_json::Value = serde_json::from_str(line.trim()).ok()?;
    let id = value.get("id").and_then(serde_json::Value::as_u64);
    if let Some(qmp) = value.get("QMP") {
        let version = &qmp["version"]["qemu"];
        return Some(QmpMessage::Greeting { version: format!("{}.{}.{}", version["major"], version["minor"], version["micro"]) });
    }
    if let Some(result) = value.get("return") {
        return Some(QmpMessage::Return { id, value: result.clone() });
    }
    if let Some(error) = value.get("error") {
        return Some(QmpMessage::Error { id, class: error["class"].as_str().unwrap_or("").into(), desc: error["desc"].as_str().unwrap_or("").into() });
    }
    value.get("event").and_then(serde_json::Value::as_str).map(|name| QmpMessage::Event { name: name.into(), data: value.get("data").cloned().unwrap_or(serde_json::Value::Null) })
}

// ---- RFB (VNC), the wire QEMU exports its scanout on -----------------------------------------------

pub const RFB_VERSION: &[u8; 12] = b"RFB 003.008\n";
pub const RFB_ENCODING_RAW: i32 = 0;
pub const RFB_ENCODING_DESKTOP_SIZE: i32 = -223;

/// `SetPixelFormat`: 32 bits per pixel, bytes in memory R, G, B, X: the layout of the display
/// core's scanout buffers (`DRM_FORMAT_ABGR8888`), so rectangles are copied without conversion.
pub fn rfb_set_pixel_format() -> [u8; 20] {
    let mut message = [0u8; 20];
    message[0] = 0; // SetPixelFormat
    message[4] = 32; // bits per pixel
    message[5] = 24; // depth
    message[6] = 0; // little endian
    message[7] = 1; // true colour
    message[8..10].copy_from_slice(&255u16.to_be_bytes());
    message[10..12].copy_from_slice(&255u16.to_be_bytes());
    message[12..14].copy_from_slice(&255u16.to_be_bytes());
    message[14] = 0; // red shift
    message[15] = 8; // green shift
    message[16] = 16; // blue shift
    message
}

pub fn rfb_set_encodings() -> Vec<u8> {
    let encodings = [RFB_ENCODING_RAW, RFB_ENCODING_DESKTOP_SIZE];
    let mut message = vec![2u8, 0];
    message.extend((encodings.len() as u16).to_be_bytes());
    for encoding in encodings {
        message.extend(encoding.to_be_bytes());
    }
    message
}

pub fn rfb_update_request(incremental: bool, width: u16, height: u16) -> [u8; 10] {
    let mut message = [0u8; 10];
    message[0] = 3;
    message[1] = incremental as u8;
    message[6..8].copy_from_slice(&width.to_be_bytes());
    message[8..10].copy_from_slice(&height.to_be_bytes());
    message
}

/// Header of one rectangle of a `FramebufferUpdate`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct RfbRect {
    pub x: u16,
    pub y: u16,
    pub width: u16,
    pub height: u16,
    pub encoding: i32,
}

impl RfbRect {
    pub fn parse(bytes: &[u8; 12]) -> RfbRect {
        let word = |at: usize| u16::from_be_bytes([bytes[at], bytes[at + 1]]);
        RfbRect { x: word(0), y: word(2), width: word(4), height: word(6), encoding: i32::from_be_bytes([bytes[8], bytes[9], bytes[10], bytes[11]]) }
    }

    pub fn payload_bytes(&self) -> usize {
        if self.encoding == RFB_ENCODING_RAW {
            self.width as usize * self.height as usize * 4
        } else {
            0
        }
    }
}

// ---- ScanoutSink wire messages (display-core/rust/src/scanout.rs, protocol version 1) -------------

pub const SCANOUT_MAGIC: u32 = 0x4F53_5653;
pub const SCANOUT_VERSION: u32 = 1;
pub const SCANOUT_MESSAGE_BYTES: usize = 64;
pub const SCANOUT_FLIP_VERIFY: u32 = 2;
pub const SCANOUT_DONE_CPU_MATCH: u32 = 2;
pub const SCANOUT_DONE_GPU_MATCH: u32 = 4;

pub(crate) fn scanout_message(kind: u32, words: &[u32]) -> [u8; SCANOUT_MESSAGE_BYTES] {
    let mut all = [0u32; SCANOUT_MESSAGE_BYTES / 4];
    all[0] = SCANOUT_MAGIC;
    all[1] = kind;
    all[2..2 + words.len()].copy_from_slice(words);
    let mut bytes = [0u8; SCANOUT_MESSAGE_BYTES];
    for (chunk, word) in bytes.chunks_exact_mut(4).zip(all) {
        chunk.copy_from_slice(&word.to_le_bytes());
    }
    bytes
}

pub fn scanout_hello(width: u32, height: u32, buffers: u32) -> [u8; SCANOUT_MESSAGE_BYTES] {
    scanout_message(1, &[SCANOUT_VERSION, width, height, buffers])
}

#[allow(clippy::too_many_arguments)]
pub fn scanout_flip(buffer: u32, frame: u32, x: u32, y: u32, w: u32, h: u32, flags: u32, guest_crc: u32) -> [u8; SCANOUT_MESSAGE_BYTES] {
    scanout_message(4, &[buffer, frame, x, y, w, h, flags, guest_crc])
}

pub fn scanout_bye() -> [u8; SCANOUT_MESSAGE_BYTES] {
    scanout_message(7, &[])
}

/// Messages the sink sends to a scanout guest.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ScanoutReply {
    Config { width: u32, height: u32, stride_bytes: u32, format: u32, modifier: u64, buffers: u32, size_bytes: u32, refresh_hz: u32 },
    /// The next 128 bytes on the stream are the monitor's EDID.
    Edid,
    FlipDone { buffer: u32, frame: u32, flags: u32, host_cpu_crc: u32, host_gpu_crc: u32, present_us: u32 },
    Bye,
    Refused { code: u32 },
}

pub fn parse_scanout(bytes: &[u8]) -> Result<ScanoutReply, String> {
    if bytes.len() != SCANOUT_MESSAGE_BYTES {
        return Err(format!("scanout message is {} bytes", bytes.len()));
    }
    let words: Vec<u32> = bytes.chunks_exact(4).map(|chunk| u32::from_le_bytes(chunk.try_into().unwrap())).collect();
    if words[0] != SCANOUT_MAGIC {
        return Err(format!("bad scanout magic {:#x}", words[0]));
    }
    Ok(match words[1] {
        2 => ScanoutReply::Config { width: words[3], height: words[4], stride_bytes: words[5], format: words[6], modifier: words[7] as u64 | (words[8] as u64) << 32, buffers: words[9], size_bytes: words[10], refresh_hz: words[11] },
        3 => ScanoutReply::Edid,
        5 => ScanoutReply::FlipDone { buffer: words[2], frame: words[3], flags: words[4], host_cpu_crc: words[5], host_gpu_crc: words[6], present_us: words[7] },
        7 => ScanoutReply::Bye,
        8 => ScanoutReply::Refused { code: words[2] },
        other => return Err(format!("unexpected scanout message kind {other}")),
    })
}

/// CRC-32 (IEEE) of the R, G, B bytes of an RGBX frame, row by row: the value the display core
/// computes for the same buffer through its CPU mapping and through the GPU.
pub fn crc32_rgb(pixels: &[u8], width: u32, height: u32, stride: usize) -> u32 {
    let mut crc = 0xFFFF_FFFFu32;
    for y in 0..height as usize {
        let row = &pixels[y * stride..y * stride + width as usize * 4];
        for pixel in row.chunks_exact(4) {
            for byte in &pixel[..3] {
                crc ^= *byte as u32;
                for _ in 0..8 {
                    crc = (crc >> 1) ^ (0xEDB8_8320 & 0u32.wrapping_sub(crc & 1));
                }
            }
        }
    }
    !crc
}

/// One of the seven seams, as shown in the snapshot.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct Seam {
    pub name: &'static str,
    pub implementation: String,
    pub ok: bool,
    pub evidence: String,
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::net::{AndroidNet, NetConfig};

    fn layout(tag: &str) -> Layout {
        let dir = std::env::temp_dir().join(format!("svbox-vm-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let layout = Layout::new(&dir.join("core"), &dir.join("native"), &dir.join("data"), None).unwrap();
        std::fs::create_dir_all(&layout.data_dir).unwrap();
        layout.prepare().unwrap();
        layout
    }

    #[test]
    fn defaults_are_small_and_validated() {
        let config = VmConfig::default();
        assert!(!config.enabled, "a VM only starts when asked for");
        assert_eq!((config.memory_mb, config.cpus, config.ssh_host_port, config.agent_host_port), (1024, 2, 2222, 7700));
        assert_eq!((config.ssh_entry, config.agent_transport), (SshEntryChoice::HostExec, AgentTransport::Tcp));
        config.validate().unwrap();
        for bad in [VmConfig { memory_mb: 64, ..config.clone() }, VmConfig { cpus: 0, ..config.clone() }, VmConfig { ssh_host_port: 22, ..config.clone() }, VmConfig { agent_host_port: 2222, ..config.clone() }, VmConfig { image: "../x".into(), ..config.clone() }] {
            assert!(bad.validate().is_err(), "{bad:?}");
        }
        // Settings files written before Stage 3 have no VM section.
        assert_eq!(serde_json::from_str::<VmConfig>("{}").unwrap(), VmConfig::default());
        assert_eq!(serde_json::to_string(&SshEntryChoice::PortForward).unwrap(), "\"PortForward\"");
    }

    #[test]
    fn qemu_command_line_lists_every_seam_and_nothing_guest_specific() {
        let config = VmConfig::default();
        let line = qemu_args(&config, VmNet::UserNat, Resolution::Fhd).join(" ");
        assert!(line.starts_with("-name svbox-vm -nodefaults -display none -machine virt,gic-version=3 -cpu max -accel tcg,thread=multi -smp 2 -m 1024"), "{line}");
        // A generic UEFI machine: no kernel, initrd or command line of a particular OS.
        assert!(line.contains("-bios /usr/share/qemu-efi-aarch64/QEMU_EFI.fd"));
        assert!(!line.contains("-kernel") && !line.contains("-append") && !line.contains("-initrd"));
        assert!(line.contains("-drive if=virtio,format=qcow2,file=/workspace/.svbox-vm/overlay.qcow2"));
        assert!(!line.contains("file=/workspace/.svbox-vm/base.qcow2"), "the base image is never attached writable");
        assert!(line.contains("-drive if=virtio,format=raw,readonly=on,file=/workspace/.svbox-vm/seed.img"));
        assert!(line.contains("-virtfs local,path=/workspace,mount_tag=workspace,security_model=none"));
        // Both forwards bind loopback only.
        assert!(line.contains("-netdev user,id=net0,hostfwd=tcp:127.0.0.1:2222-:22,hostfwd=tcp:127.0.0.1:7700-:7700 -device virtio-net-pci,netdev=net0,romfile="));
        assert!(!line.contains("0.0.0.0") && !line.contains("hostfwd=tcp::"));
        assert!(line.contains("-device virtio-gpu-pci,xres=1920,yres=1080 -vnc unix:/run/svbox/vm-vnc.sock"));
        assert!(line.contains("-qmp unix:/run/svbox/vm-qmp.sock,server=on,wait=off"));
        assert!(line.contains("virtserialport,chardev=agent,name=org.spatialvbox.agent"));
        // The monitor follows the display tier.
        assert!(qemu_args(&config, VmNet::UserNat, Resolution::Qhd).join(" ").contains("xres=2560,yres=1440"));
        // Offline mode: no NIC at all; the agent is still reachable over the serial port.
        let offline = qemu_args(&config, VmNet::None, Resolution::Fhd).join(" ");
        assert!(offline.contains("-nic none") && !offline.contains("hostfwd") && !offline.contains("virtio-net"));
        assert!(offline.contains("virtserialport"));
        let bare = qemu_args(&VmConfig { seed: String::new(), share_workspace: false, ..config }, VmNet::UserNat, Resolution::Fhd).join(" ");
        assert!(!bare.contains("seed.img") && !bare.contains("-virtfs"));
    }

    #[test]
    fn the_vm_process_creates_its_overlay_once_and_keeps_the_base_pristine() {
        let process = qemu_process(&VmConfig::default(), VmNet::UserNat, Resolution::Fhd, &BTreeMap::new());
        let script = &process.argv[2];
        assert!(script.contains("[ -f /workspace/.svbox-vm/overlay.qcow2 ] || /usr/bin/qemu-img create -q -f qcow2 -F qcow2 -b '/workspace/.svbox-vm/base.qcow2' /workspace/.svbox-vm/overlay.qcow2"));
        assert!(script.contains("exec /usr/bin/qemu-system-aarch64 '-name' 'svbox-vm'"));
        assert!(script.contains("rm -f /run/svbox/vm-qmp.sock /run/svbox/vm-vnc.sock /run/svbox/vm-agent.sock"));
        assert_eq!(process.cwd.as_deref(), Some("/workspace"));
        assert!(!process.keep_children, "stopping the unit stops the VM");
    }

    #[test]
    fn network_modes_map_to_vm_attachments() {
        assert_eq!(VmNet::for_mode(NetMode::Mirrored), VmNet::UserNat);
        assert_eq!(VmNet::for_mode(NetMode::Nat), VmNet::UserNat);
        assert_eq!(VmNet::for_mode(NetMode::Mesh), VmNet::UserNat);
        assert_eq!(VmNet::for_mode(NetMode::None), VmNet::None);
    }

    #[test]
    fn the_backend_reports_what_a_machine_can_do_and_what_it_needs() {
        let layout = layout("backend");
        let config = VmConfig::default();
        let mut backend = QemuTcgBackend::new(layout.clone(), config.clone());
        assert_eq!(backend.name(), "qemu-tcg");
        let caps = backend.capabilities();
        assert!(caps.own_kernel && caps.systemd && caps.containers && caps.own_network_stack);
        assert_eq!(caps.freeze, FreezeKind::VcpuPause);
        // Nothing installed yet.
        assert!(backend.ready().unwrap_err().contains("QEMU is not installed"));
        let rootfs = layout.rootfs();
        for path in ["usr/bin/qemu-system-aarch64", "usr/bin/qemu-img"] {
            std::fs::create_dir_all(rootfs.join(path).parent().unwrap()).unwrap();
            std::fs::write(rootfs.join(path), "").unwrap();
        }
        assert!(backend.ready().unwrap_err().contains("UEFI firmware"));
        std::fs::create_dir_all(rootfs.join("usr/share/qemu-efi-aarch64")).unwrap();
        std::fs::write(rootfs.join("usr/share/qemu-efi-aarch64/QEMU_EFI.fd"), "").unwrap();
        assert!(backend.ready().unwrap_err().contains("disk image"));
        // The image lives on /workspace, which is outside the rootfs.
        let vm_dir = layout.userdata("workspace").join(".svbox-vm");
        std::fs::create_dir_all(&vm_dir).unwrap();
        std::fs::write(vm_dir.join("base.qcow2"), "").unwrap();
        assert!(backend.ready().unwrap_err().contains("seed image"));
        std::fs::write(vm_dir.join("seed.img"), "").unwrap();
        assert_eq!(backend.ready(), Ok(()));
        assert_eq!(VmInstalled::detect(&layout, &config), VmInstalled { qemu: true, firmware: true, image: true, seed: true });

        // Whatever the guest is, it describes itself.
        assert_eq!(backend.guest_description(), None);
        backend.guest_os = Some("Alpine Linux v3.21".into());
        assert_eq!(backend.guest_description().as_deref(), Some("Alpine Linux v3.21"));

        // A guest process is started through the agent, not by forking under ptrace.
        let spec = backend.guest_command(&GuestProcess { argv: vec!["uname".into(), "-a".into()], env: BTreeMap::from([("A".to_string(), "1".to_string())]), cwd: Some("/tmp".into()), ..GuestProcess::default() });
        assert_eq!(spec.program, layout.core_binary().to_string_lossy());
        let args = spec.args.join(" ");
        assert!(args.starts_with("vm-exec --agent 127.0.0.1:7700 --token-file "), "{args}");
        assert!(args.ends_with("--cwd /tmp --env A=1 -- uname -a"), "{args}");
        assert!(!args.contains("proot") && !spec.program.contains("proot"));
    }

    #[test]
    fn port_forward_entry_relays_ssh_to_the_vm_and_keeps_the_rescue_path() {
        let layout = layout("ssh");
        let net = NetConfig::default();
        let config = VmConfig { ssh_entry: SshEntryChoice::PortForward, ..VmConfig::default() };
        // The VM is not running: nothing changes (SSH must not point at a dead port).
        let mut plan = crate::net::plan(&net, &AndroidNet::default());
        assert_eq!(apply_ssh_entry(&mut plan, &config, false, &layout), "HostExec");
        assert_eq!(plan.sshd_listen, Some("127.0.0.1:8022".parse().unwrap()));
        assert!(plan.listeners.is_empty());
        // Running: 8022 goes to the VM, the L0 sshd moves to 8023.
        assert_eq!(apply_ssh_entry(&mut plan, &config, true, &layout), "PortForward");
        assert_eq!(plan.sshd_listen, Some("127.0.0.1:8023".parse().unwrap()));
        let forward = plan.listeners.iter().find(|listener| listener.rule == "ssh-entry:port-forward").unwrap();
        assert_eq!((forward.bind, forward.target), ("127.0.0.1:8022".parse().unwrap(), "127.0.0.1:2222".parse().unwrap()));
        assert_eq!(forward.allow, [Cidr::new(IpAddr::V4(Ipv4Addr::new(127, 0, 0, 0)), 8).unwrap()]);
        assert!(plan.notes.last().unwrap().contains("rescue shell are on port 8023"));
        // HostExec chosen: untouched even with a running VM.
        let mut plan = crate::net::plan(&net, &AndroidNet::default());
        assert_eq!(apply_ssh_entry(&mut plan, &VmConfig::default(), true, &layout), "HostExec");
        assert!(plan.listeners.is_empty());
        // Offline without the USB bridge: there is no SSH port to forward.
        let offline = NetConfig { mode: NetMode::None, usb_bridge: false, ..NetConfig::default() };
        let mut plan = crate::net::plan(&offline, &AndroidNet::default());
        assert_eq!(apply_ssh_entry(&mut plan, &config, true, &layout), "HostExec");
    }

    #[test]
    fn qmp_messages_are_built_and_parsed() {
        assert_eq!(qmp_command("stop", 3), "{\"execute\":\"stop\",\"id\":3}\n");
        assert!(qmp_command_with("send-key", serde_json::json!({"keys": []}), 4).contains("\"arguments\":{\"keys\":[]}"));
        let greeting = r#"{"QMP": {"version": {"qemu": {"micro": 2, "minor": 2, "major": 8}, "package": "Debian 1:8.2.2"}, "capabilities": ["oob"]}}"#;
        assert_eq!(parse_qmp(greeting), Some(QmpMessage::Greeting { version: "8.2.2".into() }));
        assert_eq!(parse_qmp(r#"{"return": {"status": "paused", "running": false}, "id": 7}"#), Some(QmpMessage::Return { id: Some(7), value: serde_json::json!({"status": "paused", "running": false}) }));
        assert_eq!(parse_qmp(r#"{"error": {"class": "GenericError", "desc": "nope"}, "id": 8}"#), Some(QmpMessage::Error { id: Some(8), class: "GenericError".into(), desc: "nope".into() }));
        assert_eq!(parse_qmp(r#"{"timestamp": {"seconds": 1, "microseconds": 2}, "event": "STOP"}"#), Some(QmpMessage::Event { name: "STOP".into(), data: serde_json::Value::Null }));
        assert_eq!(parse_qmp("not json"), None);
    }

    #[test]
    fn rfb_messages_ask_for_the_scanout_buffer_layout() {
        let format = rfb_set_pixel_format();
        assert_eq!(format[0], 0);
        assert_eq!((format[4], format[5], format[6], format[7]), (32, 24, 0, 1));
        // Red in the first byte, as in DRM_FORMAT_ABGR8888.
        assert_eq!((format[14], format[15], format[16]), (0, 8, 16));
        assert_eq!(rfb_set_encodings(), [2, 0, 0, 2, 0, 0, 0, 0, 0xFF, 0xFF, 0xFF, 0x21]);
        assert_eq!(rfb_update_request(true, 1920, 1080), [3, 1, 0, 0, 0, 0, 0x07, 0x80, 0x04, 0x38]);
        let rect = RfbRect::parse(&[0, 16, 0, 32, 0x02, 0x80, 0x01, 0xE0, 0, 0, 0, 0]);
        assert_eq!(rect, RfbRect { x: 16, y: 32, width: 640, height: 480, encoding: RFB_ENCODING_RAW });
        assert_eq!(rect.payload_bytes(), 640 * 480 * 4);
        let resize = RfbRect::parse(&[0, 0, 0, 0, 0x04, 0x00, 0x03, 0x00, 0xFF, 0xFF, 0xFF, 0x21]);
        assert_eq!((resize.encoding, resize.payload_bytes(), resize.width, resize.height), (RFB_ENCODING_DESKTOP_SIZE, 0, 1024, 768));
    }

    #[test]
    fn scanout_messages_match_the_display_core_wire_format() {
        // Byte-for-byte what display-core's `Message::Hello { version: 1, 1920, 1080, 2 }` encodes to.
        let hello = scanout_hello(1920, 1080, 2);
        assert_eq!(&hello[..4], &0x4F53_5653u32.to_le_bytes());
        assert_eq!(&hello[4..24], &[1, 0, 0, 0, 1, 0, 0, 0, 0x80, 0x07, 0, 0, 0x38, 0x04, 0, 0, 2, 0, 0, 0]);
        assert!(hello[24..].iter().all(|byte| *byte == 0));
        let flip = scanout_flip(1, 9, 10, 20, 30, 40, SCANOUT_FLIP_VERIFY, 0xDEAD_BEEF);
        let words: Vec<u32> = flip.chunks_exact(4).map(|chunk| u32::from_le_bytes(chunk.try_into().unwrap())).collect();
        assert_eq!(&words[1..10], &[4, 1, 9, 10, 20, 30, 40, 2, 0xDEAD_BEEF]);
        assert_eq!(scanout_bye()[4], 7);

        // Replies, as display-core encodes them.
        let config = scanout_message(2, &[1, 1920, 1080, 7680, 0x3432_4241, 0, 0, 2, 8_359_936, 90]);
        assert_eq!(parse_scanout(&config), Ok(ScanoutReply::Config { width: 1920, height: 1080, stride_bytes: 7680, format: 0x3432_4241, modifier: 0, buffers: 2, size_bytes: 8_359_936, refresh_hz: 90 }));
        assert_eq!(parse_scanout(&scanout_message(3, &[])), Ok(ScanoutReply::Edid));
        let done = scanout_message(5, &[1, 9, SCANOUT_DONE_CPU_MATCH | SCANOUT_DONE_GPU_MATCH | 8 | 1, 0xAAAA, 0xAAAA, 850]);
        assert_eq!(parse_scanout(&done), Ok(ScanoutReply::FlipDone { buffer: 1, frame: 9, flags: 15, host_cpu_crc: 0xAAAA, host_gpu_crc: 0xAAAA, present_us: 850 }));
        assert_eq!(parse_scanout(&scanout_message(8, &[2])), Ok(ScanoutReply::Refused { code: 2 }));
        assert!(parse_scanout(&[0u8; 64]).is_err());
        assert!(parse_scanout(&[0u8; 10]).is_err());
    }

    #[test]
    fn frame_crc_covers_rgb_only_and_honours_the_stride() {
        // The standard CRC-32 check value.
        assert_eq!(crc32_rgb(b"123X456X789X", 3, 1, 12), 0xCBF4_3926);
        // Padding after the row and the fourth byte of each pixel do not count.
        let padded = b"123A456B789C....123A456B789C....";
        assert_eq!(crc32_rgb(padded, 3, 2, 16), crc32_rgb(b"123X456X789X123Y456Y789Y", 3, 2, 12));
        assert_ne!(crc32_rgb(b"123X456X789X", 3, 1, 12), crc32_rgb(b"123X456X780X", 3, 1, 12));
    }
}
