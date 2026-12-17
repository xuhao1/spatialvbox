//! Persisted settings of the core (`<root>/config.json`).

use crate::{desktop, game, gpu, net, power, ram, vm};
use serde::{Deserialize, Serialize};
use std::fs;
use std::io;
use std::path::Path;

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct GuestConfig {
    /// Start the guest when the core starts.
    pub autostart: bool,
}

impl Default for GuestConfig {
    fn default() -> Self {
        GuestConfig { autostart: true }
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct CoreConfig {
    pub power: power::Config,
    pub net: net::NetConfig,
    pub ram: ram::Limits,
    pub guest: GuestConfig,
    pub desktop: desktop::DesktopConfig,
    pub gpu: gpu::GpuConfig,
    pub vm: vm::VmConfig,
    pub game: game::GameConfig,
}

impl CoreConfig {
    /// Loads the configuration. A missing file gives the defaults; an unreadable one is kept
    /// aside as `config.json.bad` so a bad edit never blocks startup.
    pub fn load(path: &Path) -> CoreConfig {
        let Ok(text) = fs::read_to_string(path) else { return CoreConfig::default() };
        match serde_json::from_str(&text) {
            Ok(config) => config,
            Err(error) => {
                crate::log!("config: {} is invalid ({error}); using defaults", path.display());
                let _ = fs::rename(path, path.with_extension("json.bad"));
                CoreConfig::default()
            }
        }
    }

    pub fn save(&self, path: &Path) -> io::Result<()> {
        let tmp = path.with_extension("json.tmp");
        fs::write(&tmp, serde_json::to_string_pretty(self).map_err(io::Error::other)?)?;
        fs::rename(tmp, path)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn defaults_match_the_architecture() {
        let config = CoreConfig::default();
        assert_eq!(config.power.mode, power::Mode::LaptopSleep);
        assert_eq!(config.power.grace_ms, 15_000);
        assert_eq!(config.power.ssh_linger_ms, 300_000);
        assert_eq!(config.power.low_battery_pct, 20);
        assert_eq!(config.net.mode, net::NetMode::Mirrored);
        assert_eq!(config.net.ssh_port, 8022);
        assert!(config.net.dns_sync && config.net.usb_bridge && !config.net.proxy.enabled);
        assert_eq!((config.ram.soft_mb, config.ram.hard_mb), (3072, 5120));
        assert!(config.guest.autostart);
        // Stage 2: 1080p desktop on the entity path, GPU ladder starting at Turnip.
        assert_eq!(config.desktop, desktop::DesktopConfig::default());
        assert_eq!(config.desktop.resolution.size(), (1920, 1080));
        assert_eq!((config.gpu.tier, config.gpu.auto_fallback), (gpu::GpuTier::L1, true));
    }

    #[test]
    fn save_load_roundtrip_and_recovery_from_a_corrupt_file() {
        let dir = std::env::temp_dir().join(format!("svbox-config-{}", std::process::id()));
        fs::create_dir_all(&dir).unwrap();
        let path = dir.join("config.json");
        let _ = fs::remove_file(&path);
        assert_eq!(CoreConfig::load(&path), CoreConfig::default());

        let mut config = CoreConfig::default();
        config.power.mode = power::Mode::StayAwake;
        config.net.mode = net::NetMode::Nat;
        config.ram.soft_mb = 1000;
        config.save(&path).unwrap();
        assert_eq!(CoreConfig::load(&path), config);

        // Settings written by an older build lack newer fields.
        fs::write(&path, r#"{"power":{"mode":"StayAwake"}}"#).unwrap();
        let partial = CoreConfig::load(&path);
        assert_eq!(partial.power.mode, power::Mode::StayAwake);
        assert_eq!(partial.power.grace_ms, 15_000);
        assert_eq!(partial.net, net::NetConfig::default());
        // A Stage 1 settings file has no desktop or GPU section at all.
        assert_eq!(partial.desktop, desktop::DesktopConfig::default());
        assert_eq!(partial.gpu, gpu::GpuConfig::default());
        // Nor a VM section: no virtual machine starts by itself after an update.
        assert_eq!(partial.vm, vm::VmConfig::default());
        assert!(!partial.vm.enabled);

        fs::write(&path, "{ not json").unwrap();
        assert_eq!(CoreConfig::load(&path), CoreConfig::default());
        assert!(dir.join("config.json.bad").exists());
    }
}
