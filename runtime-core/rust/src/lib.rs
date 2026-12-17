//! SpatialVBox runtime core.
//!
//! Language split (see runtime-core/README.md): everything that decides or supervises lives in
//! this crate and is unit-tested on the host with `cargo test`. The Kotlin side only wraps the
//! Android framework APIs that need a JVM (foreground service, Binder, wake locks, connectivity
//! and display callbacks, NSD) and forwards their facts to the daemon over a private socket.
//!
//! * [`power`]    – three-mode laptop power state machine (pure).
//! * [`portgate`] – L4 forwarder with a source-network allow-list.
//! * [`net`]      – network modes and switches as a pure plan.
//! * [`procfs`]   – process tree, SIGSTOP / SIGCONT freeze engine, memory sampling.
//! * [`ram`]      – RAM watchdog policy (pure).
//! * [`backend`]  – `ExecBackend` seam and the proot implementation.
//! * [`agentlink`] – host side of the GuestAgent protocol (Unix socket or TCP).
//! * [`avf`]      – AVF OTA capability observer (pure assessment, host probes, history).
//! * [`ssh`]      – `SshEntry` seam, sshd configuration, authorized keys, session planning.
//! * [`desktop`]  – supervised display services: X server, XFCE4 session, code-server (pure plans).
//! * [`gpu`]      – `GpuTransport`: the four-rung GPU ladder and its fallback (pure).
//! * [`migrate`]  – declarative environment migration (manifest + /home and /workspace only).
//! * [`vm`]       – `QemuTcgBackend`: a VM guest through every cross-OS seam (pure parts).
//! * [`daemon`]   – the supervisor process and its control socket.
//! * [`session`]  – the per-session entry sshd starts as the user's shell.

pub mod agentlink;
pub mod avf;
pub mod backend;
pub mod cidr;
pub mod config;
pub mod daemon;
pub mod desktop;
pub mod game;
pub mod gpu;
pub mod logging;
pub mod migrate;
pub mod net;
pub mod portgate;
pub mod power;
pub mod procfs;
pub mod ram;
pub mod session;
pub mod ssh;
pub mod vm;

pub const VERSION: &str = concat!(env!("CARGO_PKG_VERSION"), "-stage4");

#[macro_export]
macro_rules! log {
    ($($arg:tt)*) => {
        $crate::logging::write(format_args!($($arg)*))
    };
}
