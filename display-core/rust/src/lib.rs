//! SpatialVBox display core.
//!
//! One output (`android.view.Surface`), two kinds of guest display behind the same seam:
//!
//! * [`compositor::WindowedCompositor`]: a display server embedded for the guest. Stage 2 ships
//!   the X11 implementation ([`x11`]); Stage 3 adds a Wayland compositor behind the same trait.
//! * [`compositor::ScanoutSink`]: whole-screen frames from a guest that composes by itself
//!   (a VM's virtio-gpu scanout, Windows on ARM), over dma-bufs with an explicit linear layout
//!   ([`scanout`]).
//!
//! Language split (same rule as `runtime-core`): everything that decides lives in this crate
//! and is unit-tested on the host with `cargo test`: tiers and the GPU budget ([`tier`]), damage
//! ([`damage`]), frame scheduling ([`scheduler`]), the render loop ([`render`]), the lock-free
//! input and cursor channel ([`channel`]), key translation ([`keymap`]), EDID ([`edid`]), the
//! framebuffer layout ([`xwd`]), the scanout wire protocol ([`scanout`]). The C++ files in
//! `display-core/cpp` only wrap the NDK C APIs that have no Rust equivalent (EGL, GLES,
//! `ANativeWindow`, `AHardwareBuffer`), and Kotlin only passes the `Surface` and the file
//! descriptors across Binder.

pub mod audio;
pub mod channel;
pub mod compositor;
pub mod damage;
pub mod dmabuf;
pub mod edid;
pub mod gamepad;
#[cfg(target_os = "android")]
pub mod engine;
#[cfg(target_os = "android")]
pub mod jni;
pub mod keymap;
pub mod png;
pub mod render;
pub mod scanout;
pub mod scheduler;
pub mod tier;
pub mod wayland;
pub mod x11;
pub mod xwd;

pub const VERSION: &str = concat!(env!("CARGO_PKG_VERSION"), "-stage4");
