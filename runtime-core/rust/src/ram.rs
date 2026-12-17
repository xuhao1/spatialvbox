//! RAM watchdog policy.
//!
//! The headset has about 15 GiB of RAM and the XR runtime keeps several GiB resident, so the
//! Linux guest is budgeted to a 3-5 GiB zone: above the soft limit the user is warned and the
//! largest guest process is made the preferred low-memory-killer victim; above the hard limit
//! the guest is throttled by duty-cycled freezing, which slows its allocation rate without
//! killing anything. The decision logic is pure; sampling and actuation live in the daemon.

use serde::{Deserialize, Serialize};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Limits {
    /// Guest memory above this is reported as a warning.
    pub soft_mb: u64,
    /// Guest memory above this is throttled.
    pub hard_mb: u64,
    /// Throttle regardless of guest size when system MemAvailable drops below this.
    pub min_available_mb: u64,
    /// While throttled, the guest is frozen for this share of every second.
    pub throttle_freeze_pct: u8,
}

impl Default for Limits {
    fn default() -> Self {
        Limits { soft_mb: 3072, hard_mb: 5120, min_available_mb: 512, throttle_freeze_pct: 70 }
    }
}

impl Limits {
    pub fn validate(&self) -> Result<(), String> {
        if self.soft_mb == 0 || self.hard_mb <= self.soft_mb {
            return Err(format!("hard limit ({} MB) must be above the soft limit ({} MB)", self.hard_mb, self.soft_mb));
        }
        if !(10..=90).contains(&self.throttle_freeze_pct) {
            return Err("throttle_freeze_pct must be between 10 and 90".into());
        }
        Ok(())
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize)]
pub enum Level {
    Normal,
    Warn,
    Throttle,
}

#[derive(Clone, Copy, Debug)]
pub struct Sample {
    pub guest_mb: u64,
    /// `None` when /proc/meminfo could not be read.
    pub available_mb: Option<u64>,
}

/// Next watchdog level. Leaving a level needs the reading to fall 10 % below the limit that
/// triggered it, so a guest hovering at a limit does not flap.
pub fn evaluate(limits: &Limits, sample: Sample, previous: Level) -> Level {
    let relax = |limit: u64| limit - limit / 10;
    let starving = sample.available_mb.map(|mb| mb < limits.min_available_mb).unwrap_or(false);
    let still_starving =
        sample.available_mb.map(|mb| mb < limits.min_available_mb + limits.min_available_mb / 10).unwrap_or(false);
    let throttle = sample.guest_mb >= limits.hard_mb
        || starving
        || (previous == Level::Throttle && (sample.guest_mb >= relax(limits.hard_mb) || still_starving));
    if throttle {
        return Level::Throttle;
    }
    let warn = sample.guest_mb >= limits.soft_mb || (previous >= Level::Warn && sample.guest_mb >= relax(limits.soft_mb));
    if warn {
        Level::Warn
    } else {
        Level::Normal
    }
}

/// Milliseconds per second the guest stays frozen while throttled.
pub fn throttle_freeze_ms(limits: &Limits) -> u64 {
    limits.throttle_freeze_pct.clamp(10, 90) as u64 * 10
}

#[cfg(test)]
mod tests {
    use super::*;

    fn at(guest_mb: u64) -> Sample {
        Sample { guest_mb, available_mb: Some(4000) }
    }

    #[test]
    fn levels_follow_the_three_to_five_gib_zone() {
        let limits = Limits::default();
        assert_eq!(evaluate(&limits, at(500), Level::Normal), Level::Normal);
        assert_eq!(evaluate(&limits, at(3071), Level::Normal), Level::Normal);
        assert_eq!(evaluate(&limits, at(3072), Level::Normal), Level::Warn);
        assert_eq!(evaluate(&limits, at(5119), Level::Normal), Level::Warn);
        assert_eq!(evaluate(&limits, at(5120), Level::Normal), Level::Throttle);
        assert_eq!(evaluate(&limits, at(9000), Level::Warn), Level::Throttle);
    }

    #[test]
    fn hysteresis_keeps_the_level_until_ten_percent_below_the_limit() {
        let limits = Limits::default();
        // Warn is kept down to 90 % of the soft limit (2765 MB).
        assert_eq!(evaluate(&limits, at(2900), Level::Warn), Level::Warn);
        assert_eq!(evaluate(&limits, at(2900), Level::Normal), Level::Normal);
        assert_eq!(evaluate(&limits, at(2700), Level::Warn), Level::Normal);
        // Throttle is kept down to 90 % of the hard limit (4608 MB), then drops to Warn.
        assert_eq!(evaluate(&limits, at(4700), Level::Throttle), Level::Throttle);
        assert_eq!(evaluate(&limits, at(4700), Level::Warn), Level::Warn);
        assert_eq!(evaluate(&limits, at(4500), Level::Throttle), Level::Warn);
        assert_eq!(evaluate(&limits, at(100), Level::Throttle), Level::Normal);
    }

    #[test]
    fn low_system_memory_throttles_a_small_guest() {
        let limits = Limits::default();
        let starving = Sample { guest_mb: 800, available_mb: Some(300) };
        assert_eq!(evaluate(&limits, starving, Level::Normal), Level::Throttle);
        // Recovery needs MemAvailable 10 % above the floor.
        let barely = Sample { guest_mb: 800, available_mb: Some(540) };
        assert_eq!(evaluate(&limits, barely, Level::Throttle), Level::Throttle);
        assert_eq!(evaluate(&limits, barely, Level::Normal), Level::Normal);
        let recovered = Sample { guest_mb: 800, available_mb: Some(600) };
        assert_eq!(evaluate(&limits, recovered, Level::Throttle), Level::Normal);
        // An unreadable meminfo never throttles on its own.
        let unknown = Sample { guest_mb: 800, available_mb: None };
        assert_eq!(evaluate(&limits, unknown, Level::Normal), Level::Normal);
    }

    #[test]
    fn limits_are_validated() {
        assert!(Limits::default().validate().is_ok());
        assert!(Limits { soft_mb: 4000, hard_mb: 4000, ..Limits::default() }.validate().is_err());
        assert!(Limits { soft_mb: 0, ..Limits::default() }.validate().is_err());
        assert!(Limits { throttle_freeze_pct: 100, ..Limits::default() }.validate().is_err());
    }

    #[test]
    fn throttle_duty_cycle() {
        assert_eq!(throttle_freeze_ms(&Limits::default()), 700);
        assert_eq!(throttle_freeze_ms(&Limits { throttle_freeze_pct: 5, ..Limits::default() }), 100);
    }
}
