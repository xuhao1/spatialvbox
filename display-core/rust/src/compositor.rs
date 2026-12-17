//! The `DisplayCore` abstraction: two kinds of guest display feeding one output.
//!
//! ```text
//!   WindowedCompositor  (guest windows composed by a display server we embed:
//!        |               X11 now, an in-process Wayland compositor in Stage 3)
//!        |   Frame::Shared  - CPU-visible pixels, damaged rectangles are uploaded
//!        v
//!   +-----------+   one blit per presented frame   +-----------------------+
//!   |  Output   | -------------------------------> | android.view.Surface  |
//!   +-----------+        (vendor GPU, EGL)         +-----------------------+
//!        ^
//!        |   Frame::Buffer  - a GPU buffer shared with the guest, sampled in place
//!   ScanoutSink         (a guest that composes its own whole screen: a VM's virtio-gpu
//!                        scanout, Windows on ARM, or a full-screen Vulkan client)
//! ```
//!
//! Both sources describe change the same way (damage rectangles in desktop pixels) and are
//! driven by the same [`crate::scheduler::Scheduler`], so "static screen means zero blits" and
//! the hot-plug behaviour of the output hold for either of them.

use crate::channel::{CursorImage, InputEvent};
use crate::damage::Rect;
use crate::tier::Tier;
use serde::Serialize;

/// Size of the guest screen in pixels.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
pub struct Mode {
    pub width: u32,
    pub height: u32,
}

impl Mode {
    pub const fn new(width: u32, height: u32) -> Mode {
        Mode { width, height }
    }

    pub fn tier(&self) -> Option<Tier> {
        Tier::from_size(self.width, self.height)
    }
}

impl From<Tier> for Mode {
    fn from(tier: Tier) -> Mode {
        let (width, height) = tier.size();
        Mode { width, height }
    }
}

/// How the pixels of a frame reach the presenter.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
pub enum Transport {
    /// Shared memory with the display server; one upload of the damaged rectangles.
    SharedMemory,
    /// A dma-buf with an explicit linear layout shared with the guest GPU driver; no copy.
    LinearDmabuf,
}

/// What a source reports to the engine. Implemented by the engine; called from the source's
/// own thread.
pub trait SourceEvents: Send + Sync {
    /// Part of the screen changed.
    fn damage(&self, rect: Rect);
    /// The guest screen changed size (RandR, or a scanout guest set a new mode).
    fn mode_changed(&self, mode: Mode);
    /// The pointer image changed.
    fn cursor_changed(&self, cursor: CursorImage);
    /// A guest program copied text (the CLIPBOARD selection changed owner).
    fn selection_changed(&self, _text: String) {}
}

/// A display server embedded for the guest: it owns the guest's windows and composes them into
/// one desktop. The X11 implementation is [`crate::x11::X11Compositor`]; Stage 3 adds a Wayland
/// compositor behind the same trait (one output per top-level window then becomes possible).
pub trait WindowedCompositor: Send + Sync {
    fn name(&self) -> &'static str;
    fn transport(&self) -> Transport;
    fn mode(&self) -> Mode;
    /// Switches the guest screen to another resolution tier without restarting the session.
    fn set_mode(&self, mode: Mode) -> Result<(), String>;
    /// Starts or stops damage reporting. A detached output asks for none, so an unwatched
    /// desktop costs the display core nothing.
    fn set_presenting(&self, presenting: bool) -> Result<(), String>;
    /// Delivers input events to the guest, in order.
    fn inject(&self, events: &[InputEvent]) -> Result<(), String>;
    /// The current pointer image, if the server has one.
    fn cursor(&self) -> Option<CursorImage>;
}

/// Receives whole-screen frames from a guest that does its own composition. This is the seam
/// for `QemuTcgBackend` and AVF virtual machines (virtio-gpu scanout) and for Windows on ARM:
/// the guest gets a monitor description, a set of scanout buffers, and flips between them.
pub trait ScanoutSink: Send + Sync {
    /// EDID of the virtual monitor (preferred mode = the current tier).
    fn edid(&self) -> [u8; crate::edid::EDID_LEN];
    /// The guest presented `buffer`; `damage` is what changed since its previous flip.
    fn flip(&self, buffer: u32, damage: Rect);
    /// Hardware cursor plane: position in screen pixels, and whether it is shown.
    fn move_cursor(&self, x: i32, y: i32, visible: bool);
    /// The guest replaced the cursor image.
    fn set_cursor(&self, cursor: CursorImage);
    /// The guest went away; the windowed desktop (if any) takes the output back.
    fn disconnected(&self);
}

/// Which source currently owns the output.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
pub enum ActiveSource {
    None,
    Windowed,
    Scanout,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn modes_map_to_tiers() {
        assert_eq!(Mode::from(Tier::Qhd), Mode::new(2560, 1440));
        assert_eq!(Mode::new(1920, 1080).tier(), Some(Tier::Fhd));
        assert_eq!(Mode::new(1280, 720).tier(), Some(Tier::Hd));
        assert_eq!(Mode::new(800, 600).tier(), None);
    }
}
