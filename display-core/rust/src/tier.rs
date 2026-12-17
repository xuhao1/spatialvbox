//! Resolution tiers of the virtual screen and the GPU memory budget that guards them.
//!
//! The numbers follow the architecture's budget table: RGBA8, triple-buffered output, and a soft
//! cap of 200 MB for everything the desktop holds on the GPU.

use serde::{Deserialize, Serialize};

pub const BYTES_PER_PIXEL: u64 = 4;
/// Buffers in the output `BufferQueue` (`SurfaceRenderTexture(width, height, 3)`).
pub const OUTPUT_BUFFERS: u64 = 3;
/// Soft cap for all desktop textures, in bytes.
pub const GPU_SOFT_BUDGET: u64 = 200 * 1024 * 1024;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize, Default)]
pub enum Tier {
    /// 1280x720, native performance tier for zero-copy 3D gaming.
    #[serde(rename = "720p")]
    Hd,
    /// 1920x1080, the default single virtual screen.
    #[default]
    #[serde(rename = "1080p")]
    Fhd,
    /// 2560x1440.
    #[serde(rename = "2K")]
    Qhd,
    /// 3840x2160.
    #[serde(rename = "4K")]
    Uhd,
}

impl Tier {
    pub const ALL: [Tier; 4] = [Tier::Hd, Tier::Fhd, Tier::Qhd, Tier::Uhd];
    /// The X server allocates its screen once, at the largest tier; smaller tiers are RandR modes
    /// inside that allocation.
    pub const MAX: Tier = Tier::Uhd;

    pub const fn size(self) -> (u32, u32) {
        match self {
            Tier::Hd => (1280, 720),
            Tier::Fhd => (1920, 1080),
            Tier::Qhd => (2560, 1440),
            Tier::Uhd => (3840, 2160),
        }
    }

    pub const fn label(self) -> &'static str {
        match self {
            Tier::Hd => "720p",
            Tier::Fhd => "1080p",
            Tier::Qhd => "2K",
            Tier::Uhd => "4K",
        }
    }

    pub fn from_label(label: &str) -> Option<Tier> {
        Tier::ALL.into_iter().find(|tier| tier.label().eq_ignore_ascii_case(label))
    }

    pub fn from_size(width: u32, height: u32) -> Option<Tier> {
        Tier::ALL.into_iter().find(|tier| tier.size() == (width, height))
    }

    pub const fn pixels(self) -> u64 {
        let (w, h) = self.size();
        w as u64 * h as u64
    }

    /// One RGBA8 buffer of this tier.
    pub const fn buffer_bytes(self) -> u64 {
        self.pixels() * BYTES_PER_PIXEL
    }
}

/// What the desktop holds on the GPU for one configuration.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
pub struct GpuUsage {
    /// Output swap chain (the `Surface`'s buffer queue).
    pub output_bytes: u64,
    /// Staging texture the X11 framebuffer is uploaded into.
    pub staging_bytes: u64,
    /// Buffers shared with a scanout client (`ScanoutSink`).
    pub scanout_bytes: u64,
}

impl GpuUsage {
    pub const fn total(&self) -> u64 {
        self.output_bytes + self.staging_bytes + self.scanout_bytes
    }
}

/// Accounting for a tier with `scanout_buffers` shared buffers. A detached output holds nothing:
/// "Close Desktop (Keep Headless)" releases the swap chain and the staging texture.
pub fn usage(tier: Tier, attached: bool, scanout_buffers: u32) -> GpuUsage {
    let buffer = tier.buffer_bytes();
    GpuUsage {
        output_bytes: if attached { buffer * OUTPUT_BUFFERS } else { 0 },
        staging_bytes: if attached { buffer } else { 0 },
        scanout_bytes: buffer * scanout_buffers as u64,
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BudgetVerdict {
    Fits { total: u64 },
    /// Over the soft cap: the request is refused and the current configuration is kept.
    Exceeds { total: u64, budget: u64 },
}

impl BudgetVerdict {
    pub fn fits(&self) -> bool {
        matches!(self, BudgetVerdict::Fits { .. })
    }
}

pub fn check_budget(tier: Tier, scanout_buffers: u32, budget: u64) -> BudgetVerdict {
    let total = usage(tier, true, scanout_buffers).total();
    if total <= budget {
        BudgetVerdict::Fits { total }
    } else {
        BudgetVerdict::Exceeds { total, budget }
    }
}

/// Largest number of scanout buffers (at most `wanted`) that keeps `tier` inside the budget.
pub fn scanout_buffers_within_budget(tier: Tier, wanted: u32, budget: u64) -> u32 {
    let (width, height) = tier.size();
    scanout_buffers_for_size(width, height, wanted, budget)
}

/// True when an attached output of this size (swap chain + staging texture) fits the budget.
pub fn check_budget_for_size(width: u32, height: u32, budget: u64) -> bool {
    width as u64 * height as u64 * BYTES_PER_PIXEL * (OUTPUT_BUFFERS + 1) <= budget
}

/// Same for an arbitrary mode, with the output attached (the worst case).
pub fn scanout_buffers_for_size(width: u32, height: u32, wanted: u32, budget: u64) -> u32 {
    let buffer = width as u64 * height as u64 * BYTES_PER_PIXEL;
    let fixed = buffer * (OUTPUT_BUFFERS + 1);
    (0..=wanted).rev().find(|count| fixed + buffer * *count as u64 <= budget).unwrap_or(0)
}

#[cfg(test)]
mod tests {
    use super::*;

    const MB: u64 = 1024 * 1024;

    #[test]
    fn tiers_match_the_architecture_table() {
        assert_eq!(Tier::default(), Tier::Fhd);
        assert_eq!(Tier::Fhd.size(), (1920, 1080));
        assert_eq!(Tier::Qhd.size(), (2560, 1440));
        assert_eq!(Tier::Uhd.size(), (3840, 2160));
        // "about 8 / 15 / 33 MB per buffer, about 24 / 44 / 100 MB triple-buffered"
        assert_eq!(Tier::Fhd.buffer_bytes() / MB, 7);
        assert_eq!(Tier::Fhd.buffer_bytes() * OUTPUT_BUFFERS / MB, 23);
        assert_eq!(Tier::Qhd.buffer_bytes() * OUTPUT_BUFFERS / MB, 42);
        assert_eq!(Tier::Uhd.buffer_bytes() * OUTPUT_BUFFERS / MB, 94);
    }

    #[test]
    fn labels_round_trip() {
        for tier in Tier::ALL {
            assert_eq!(Tier::from_label(tier.label()), Some(tier));
            let (w, h) = tier.size();
            assert_eq!(Tier::from_size(w, h), Some(tier));
            let json = serde_json::to_string(&tier).unwrap();
            assert_eq!(json, format!("\"{}\"", tier.label()));
            assert_eq!(serde_json::from_str::<Tier>(&json).unwrap(), tier);
        }
        assert_eq!(Tier::from_label("720p"), Some(Tier::Hd));
        assert_eq!(Tier::from_size(1280, 720), Some(Tier::Hd));
        assert_eq!(Tier::from_label("4k"), Some(Tier::Uhd));
        assert_eq!(Tier::from_label("8K"), None);
        assert_eq!(Tier::from_size(800, 600), None);
    }

    #[test]
    fn every_tier_fits_the_soft_budget_without_scanout() {
        for tier in Tier::ALL {
            assert!(check_budget(tier, 0, GPU_SOFT_BUDGET).fits(), "{tier:?}");
        }
        // 4K: 3 output buffers + staging = 4 x 31.6 MB = 126.6 MB.
        assert_eq!(usage(Tier::Uhd, true, 0).total() / MB, 126);
    }

    #[test]
    fn a_detached_output_holds_no_gpu_memory() {
        assert_eq!(usage(Tier::Uhd, false, 0).total(), 0);
        assert_eq!(usage(Tier::Fhd, false, 0).total(), 0);
    }

    #[test]
    fn scanout_buffers_are_trimmed_at_4k() {
        // 1080p and 2K can carry a triple-buffered scanout client inside 200 MB.
        assert_eq!(scanout_buffers_within_budget(Tier::Fhd, 3, GPU_SOFT_BUDGET), 3);
        assert_eq!(scanout_buffers_within_budget(Tier::Qhd, 3, GPU_SOFT_BUDGET), 3);
        // 4K: 126.6 MB + 3 x 31.6 MB = 221 MB is over; two buffers (190 MB) fit.
        assert!(!check_budget(Tier::Uhd, 3, GPU_SOFT_BUDGET).fits());
        assert_eq!(scanout_buffers_within_budget(Tier::Uhd, 3, GPU_SOFT_BUDGET), 2);
        assert_eq!(scanout_buffers_within_budget(Tier::Uhd, 3, 100 * MB), 0);
        assert_eq!(scanout_buffers_for_size(1280, 720, 4, GPU_SOFT_BUDGET), 4);
        assert!(check_budget_for_size(3840, 2160, GPU_SOFT_BUDGET));
        assert!(!check_budget_for_size(7680, 4320, GPU_SOFT_BUDGET), "8K would need 506 MB");
        match check_budget(Tier::Uhd, 3, GPU_SOFT_BUDGET) {
            BudgetVerdict::Exceeds { total, budget } => {
                assert_eq!(budget, GPU_SOFT_BUDGET);
                assert_eq!(total / MB, 221);
            }
            other => panic!("unexpected {other:?}"),
        }
    }
}
