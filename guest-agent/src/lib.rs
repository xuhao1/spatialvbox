//! SpatialVBox GuestAgent.
//!
//! One daemon, one protocol, every guest: the Ubuntu ARM64 userland under proot today, a Linux
//! or Windows on ARM virtual machine tomorrow. The host side (the `spatialvbox-core` daemon)
//! uses the same crate for the wire format, so the two cannot drift apart.
//!
//! * [`proto`]: frames and messages. No operating-system types.
//! * [`transport`]: Unix socket, TCP, vsock, serial line, stdio behind one `Stream` trait.
//! * [`agent`]: request handling over a [`agent::Platform`], the per-connection server loop,
//!   and a blocking client.
//! * [`platform`]: the Linux and Windows implementations of `Platform`.
//! * [`pcm`]: the raw PCM stream of the audio bridge and a test-tone / WAV source for it.
//!
//! The crate has no Linux-only assumption outside `platform/linux.rs`: `cargo build --target
//! aarch64-pc-windows-gnullvm` produces a Windows ARM64 executable from the same sources.

pub mod agent;
pub mod pcm;
pub mod platform;
pub mod proto;
pub mod transport;
