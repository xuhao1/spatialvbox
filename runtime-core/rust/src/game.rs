//! Game Profile ("Game Mode"): one switch that turns the desktop machine into a console.
//!
//! Entering it is a pure transformation of the persisted settings; the supervision loops then
//! do what the settings say, exactly as when a user flips each switch by hand:
//!
//! | Setting | Game Mode | Why |
//! | :-- | :-- | :-- |
//! | display server | embedded Wayland compositor | a game's swapchain reaches the Vulkan presenter with no copy |
//! | session | game session (launcher only) | XFCE4 and its helpers are not started: their RAM stays free |
//! | code-server | off | Node.js is the largest idle resident of the desktop profile |
//! | presenter | auto (vendor Vulkan) | client-allocated dma-bufs are sampled in place |
//! | audio | on, low latency | 5 ms PulseAudio fragments, two-burst AAudio buffer |
//! | gamepad | on | rootless virtual pad for SDL / Steam Input / Wine |
//! | RAM watchdog | game limits | the desktop zone (3-5 GiB) would throttle any large game |
//!
//! Everything it replaced is kept in [`GameConfig::saved`] and put back, field for field, on
//! exit. The **offline proof** is separate and may be flipped while a game runs: it switches the
//! network mode to `None` (no route out of the guest at all) and remembers the mode to return
//! to, so "this is not streamed from a PC" can be shown live.

use crate::config::CoreConfig;
use crate::desktop::{DesktopConfig, DisplayServer, Presenter, SessionKind};
use crate::net::NetMode;
use crate::ram;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

/// What the game session starts.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, Default)]
pub enum Launcher {
    /// The Steam client in Big Picture mode (the SteamOS-like full-screen interface).
    #[default]
    SteamBigPicture,
    /// [`GameConfig::command`], for a test client or a game started without Steam.
    Command,
}

impl Launcher {
    pub fn key(self) -> &'static str {
        match self {
            Launcher::SteamBigPicture => "steam",
            Launcher::Command => "command",
        }
    }
}

/// Guest RAM limits while a game runs. The desktop profile keeps the guest in a 3-5 GiB zone;
/// a game needs the headroom measured on the device (docs/validation/stage4-report.md): with
/// the XR runtime resident, about 9 GiB can be given to the guest before Android starts
/// reclaiming from it. While worn, Android's kswapd/zram routinely holds `MemAvailable` around
/// 200-380 MiB even with plenty of compressed swap headroom, so `min_available_mb` must stay at a
/// true OOM-emergency floor (96 MiB) rather than 384 MiB (which caused 500 ms/s SIGSTOP stalls
/// and dropped worn gameplay to ~6 FPS).
pub const GAME_RAM_LIMITS: ram::Limits = ram::Limits { soft_mb: 8192, hard_mb: 10240, min_available_mb: 96, throttle_freeze_pct: 25 };

/// The settings Game Mode replaced.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Saved {
    pub desktop: DesktopConfig,
    pub ram: ram::Limits,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct GameConfig {
    /// Game Mode is on.
    pub active: bool,
    pub launcher: Launcher,
    /// Shell command of [`Launcher::Command`].
    pub command: String,
    /// Show the MangoHud overlay in what the session starts.
    pub mangohud: bool,
    /// What to put back when Game Mode ends. `Some` exactly while it is active.
    pub saved: Option<Saved>,
    /// The offline proof is on: the network mode is `None` and this is the mode to return to.
    pub net_before_offline: Option<NetMode>,
}

impl Default for GameConfig {
    fn default() -> Self {
        GameConfig { active: false, launcher: Launcher::default(), command: String::new(), mangohud: true, saved: None, net_before_offline: None }
    }
}

impl GameConfig {
    pub fn offline_proof(&self) -> bool {
        self.net_before_offline.is_some()
    }
}

/// The desktop settings of Game Mode, derived from the current ones (resolution, output
/// backend and framebuffer kind are the user's and stay).
pub fn game_desktop(current: &DesktopConfig) -> DesktopConfig {
    let mut desktop = current.clone();
    desktop.enabled = true;
    desktop.server = DisplayServer::Wayland;
    desktop.session = SessionKind::Game;
    desktop.code_server.enabled = false;
    desktop.presenter = Presenter::Auto;
    desktop.audio = true;
    desktop.audio_low_latency = true;
    desktop.gamepad = true;
    desktop
}

/// Turns Game Mode on. Idempotent: entering twice keeps the first saved settings.
pub fn enter(config: &CoreConfig) -> CoreConfig {
    let mut next = config.clone();
    if !next.game.active || next.game.saved.is_none() {
        next.game.saved = Some(Saved { desktop: config.desktop.clone(), ram: config.ram });
    }
    next.game.active = true;
    next.desktop = game_desktop(&config.desktop);
    next.ram = GAME_RAM_LIMITS;
    next
}

/// Turns Game Mode off and restores what it replaced. The offline proof ends with it: leaving
/// the machine without a network after the game would be a trap.
pub fn exit(config: &CoreConfig) -> CoreConfig {
    let mut next = config.clone();
    if let Some(saved) = next.game.saved.take() {
        next.desktop = saved.desktop;
        next.ram = saved.ram;
    } else if next.game.active {
        // Active without a record (settings edited by hand): fall back to the desktop defaults
        // rather than leave the lean session running.
        next.desktop.session = SessionKind::Desktop;
        next.desktop.audio_low_latency = false;
        next.ram = ram::Limits::default();
    }
    next.game.active = false;
    set_offline_proof(&next, false)
}

/// Switches the offline proof. On: remember the network mode and go to `None`. Off: return to
/// the remembered mode. Turning it on twice keeps the first remembered mode; turning it on
/// while already in `None` is refused, because there would be nothing to prove and nothing to
/// return to.
pub fn set_offline_proof(config: &CoreConfig, on: bool) -> CoreConfig {
    let mut next = config.clone();
    match (on, next.game.net_before_offline) {
        (true, None) if next.net.mode != NetMode::None => {
            next.game.net_before_offline = Some(next.net.mode);
            next.net.mode = NetMode::None;
        }
        (false, Some(before)) => {
            next.game.net_before_offline = None;
            // The user may have chosen another mode by hand meanwhile; only undo our own change.
            if next.net.mode == NetMode::None {
                next.net.mode = before;
            }
        }
        _ => {}
    }
    next
}

/// Latency a game's PulseAudio stream is asked to use (`PULSE_LATENCY_MSEC`).
pub const PULSE_LATENCY_MS: u32 = crate::desktop::GAME_PULSE_LATENCY_MS;

/// Variables of the game session on top of the desktop ones. The launcher script in the guest
/// (`/opt/svbox/stage4/svbox-game-session`) reads the `SVBOX_GAME_*` ones; the others are for
/// the programs it starts.
pub fn session_env(game: &GameConfig) -> BTreeMap<String, String> {
    let mut env = BTreeMap::from([
        ("SVBOX_GAME_MODE".to_string(), "1".to_string()),
        ("SVBOX_GAME_LAUNCHER".to_string(), game.launcher.key().to_string()),
        ("SVBOX_GAME_OFFLINE".to_string(), if game.offline_proof() { "1" } else { "0" }.to_string()),
        ("PULSE_LATENCY_MSEC".to_string(), PULSE_LATENCY_MS.to_string()),
        // Wine's Wayland driver: the game's swapchain is a Wayland surface, not an X11 window
        // that Xwayland would have to copy.
        ("PROTON_ENABLE_WAYLAND".to_string(), "1".to_string()),
    ]);
    if game.launcher == Launcher::Command && !game.command.trim().is_empty() {
        env.insert("SVBOX_GAME_COMMAND".into(), game.command.clone());
    }
    if game.mangohud {
        env.insert("MANGOHUD".into(), "1".into());
        env.insert("MANGOHUD_CONFIGFILE".into(), MANGOHUD_CONFIG.into());
    }
    env
}

/// The overlay configuration installed by tools/stage4/provision-guest.sh.
pub const MANGOHUD_CONFIG: &str = "/opt/svbox/stage4/MangoHud.conf";

/// RAM figures around entering Game Mode, as the daemon measured them.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize)]
pub struct Reclaim {
    /// Guest PSS and system MemAvailable just before the switch.
    pub guest_before_mb: u64,
    pub available_before_mb: u64,
    /// The same once the desktop services are gone (`None` until measured).
    pub guest_after_mb: Option<u64>,
    pub available_after_mb: Option<u64>,
}

impl Reclaim {
    /// Guest memory given back by stopping the desktop profile's services.
    pub fn guest_freed_mb(&self) -> Option<i64> {
        self.guest_after_mb.map(|after| self.guest_before_mb as i64 - after as i64)
    }

    pub fn available_gained_mb(&self) -> Option<i64> {
        self.available_after_mb.map(|after| after as i64 - self.available_before_mb as i64)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::desktop::Resolution;

    fn desktop_user() -> CoreConfig {
        // A user who works in the X11 desktop with code-server, at 2K, behind NAT.
        let mut config = CoreConfig::default();
        config.desktop.enabled = true;
        config.desktop.server = DisplayServer::X11;
        config.desktop.resolution = Resolution::Qhd;
        config.desktop.code_server.enabled = true;
        config.desktop.presenter = Presenter::Egl;
        config.net.mode = NetMode::Nat;
        config.ram.soft_mb = 2048;
        config.ram.hard_mb = 4096;
        config
    }

    #[test]
    fn entering_switches_to_the_lean_wayland_game_session() {
        let before = desktop_user();
        let game = enter(&before);
        assert!(game.game.active);
        assert_eq!(game.desktop.server, DisplayServer::Wayland);
        assert_eq!(game.desktop.session, SessionKind::Game);
        assert!(game.desktop.enabled);
        assert!(!game.desktop.code_server.enabled, "code-server is stopped");
        assert_eq!(game.desktop.presenter, Presenter::Auto, "Vulkan presenter where the driver has it");
        assert!(game.desktop.audio && game.desktop.audio_low_latency);
        assert!(game.desktop.gamepad);
        // The user's own display choices are not touched.
        assert_eq!(game.desktop.resolution, Resolution::Qhd);
        assert_eq!(game.desktop.backend, before.desktop.backend);
        assert!(game.desktop.validate().is_ok());
        // The RAM watchdog moves from the desktop zone to the game zone.
        assert_eq!(game.ram, GAME_RAM_LIMITS);
        assert!(GAME_RAM_LIMITS.validate().is_ok());
        assert!(GAME_RAM_LIMITS.hard_mb > before.ram.hard_mb * 2);
        // The network is left alone: the offline proof is a separate switch.
        assert_eq!(game.net.mode, NetMode::Nat);
        assert!(!game.game.offline_proof());
    }

    #[test]
    fn leaving_restores_every_replaced_setting() {
        let before = desktop_user();
        let after = exit(&enter(&before));
        assert_eq!(after.desktop, before.desktop);
        assert_eq!(after.ram, before.ram);
        assert_eq!(after.net, before.net);
        assert_eq!(after.game, GameConfig::default());
        assert_eq!(after, before, "nothing else changed either");
    }

    #[test]
    fn entering_twice_keeps_the_original_settings() {
        let before = desktop_user();
        let once = enter(&before);
        let twice = enter(&once);
        assert_eq!(twice.game.saved.as_ref().unwrap().desktop, before.desktop);
        assert_eq!(exit(&twice), before);
        // Leaving when not in Game Mode changes nothing.
        assert_eq!(exit(&before), before);
    }

    #[test]
    fn changes_made_inside_game_mode_to_unrelated_settings_survive() {
        let before = desktop_user();
        let mut game = enter(&before);
        game.power.mode = crate::power::Mode::StayAwake;
        game.gpu.tu_sysmem = true;
        let after = exit(&game);
        assert_eq!(after.power.mode, crate::power::Mode::StayAwake);
        assert!(after.gpu.tu_sysmem);
        assert_eq!(after.desktop, before.desktop);
    }

    #[test]
    fn the_offline_proof_goes_to_none_and_back_to_the_mode_it_found() {
        let game = enter(&desktop_user());
        let offline = set_offline_proof(&game, true);
        assert_eq!(offline.net.mode, NetMode::None);
        assert_eq!(offline.game.net_before_offline, Some(NetMode::Nat));
        assert!(offline.game.offline_proof());
        // Everything else about Game Mode is unchanged: the game keeps running.
        assert_eq!(offline.desktop, game.desktop);
        assert!(offline.game.active);
        // Twice on: the remembered mode is still the first one.
        assert_eq!(set_offline_proof(&offline, true), offline);
        let online = set_offline_proof(&offline, false);
        assert_eq!(online.net.mode, NetMode::Nat);
        assert_eq!(online, game);
        // Off when it was not on: nothing happens.
        assert_eq!(set_offline_proof(&game, false), game);
    }

    #[test]
    fn the_offline_proof_never_overrides_a_manual_choice() {
        let game = enter(&desktop_user());
        let mut offline = set_offline_proof(&game, true);
        // The user picks Mesh by hand while "offline" is on.
        offline.net.mode = NetMode::Mesh;
        let after = set_offline_proof(&offline, false);
        assert_eq!(after.net.mode, NetMode::Mesh);
        assert!(!after.game.offline_proof());

        // Already in None: there is nothing to prove and nothing to return to.
        let mut isolated = desktop_user();
        isolated.net.mode = NetMode::None;
        assert_eq!(set_offline_proof(&isolated, true), isolated);
    }

    #[test]
    fn leaving_game_mode_ends_the_offline_proof() {
        let before = desktop_user();
        let offline = set_offline_proof(&enter(&before), true);
        let after = exit(&offline);
        assert_eq!(after.net.mode, NetMode::Nat, "the machine is not left without a network");
        assert_eq!(after, before);
    }

    #[test]
    fn an_active_profile_without_a_record_still_leaves_the_game_session() {
        let mut broken = enter(&desktop_user());
        broken.game.saved = None;
        let after = exit(&broken);
        assert!(!after.game.active);
        assert_eq!(after.desktop.session, SessionKind::Desktop);
        assert_eq!(after.ram, ram::Limits::default());
    }

    #[test]
    fn the_session_environment_names_the_launcher_and_the_overlay() {
        let mut game = GameConfig::default();
        let env = session_env(&game);
        assert_eq!(env["SVBOX_GAME_LAUNCHER"], "steam");
        assert_eq!(env["MANGOHUD"], "1");
        assert_eq!(env["MANGOHUD_CONFIGFILE"], MANGOHUD_CONFIG);
        assert_eq!(env["PULSE_LATENCY_MSEC"], "20");
        assert_eq!(env["PROTON_ENABLE_WAYLAND"], "1");
        assert_eq!(env["SVBOX_GAME_OFFLINE"], "0");
        assert!(!env.contains_key("SVBOX_GAME_COMMAND"));

        game.launcher = Launcher::Command;
        game.command = "vkcube-wayland".into();
        game.mangohud = false;
        game.net_before_offline = Some(NetMode::Mirrored);
        let env = session_env(&game);
        assert_eq!(env["SVBOX_GAME_LAUNCHER"], "command");
        assert_eq!(env["SVBOX_GAME_COMMAND"], "vkcube-wayland");
        assert_eq!(env["SVBOX_GAME_OFFLINE"], "1");
        assert!(!env.contains_key("MANGOHUD"));
    }

    #[test]
    fn a_settings_file_without_a_game_section_is_not_in_game_mode() {
        let config: CoreConfig = serde_json::from_str(r#"{"desktop":{"enabled":true}}"#).unwrap();
        assert_eq!(config.game, GameConfig::default());
        assert!(!config.game.active && config.game.mangohud);
        // And the Stage 4 desktop fields default to what Stage 3 did.
        assert_eq!(config.desktop.session, SessionKind::Desktop);
        assert!(!config.desktop.gamepad && !config.desktop.audio_low_latency);
        assert_eq!(config.desktop.presenter, Presenter::Auto);
    }

    #[test]
    fn reclaim_reports_what_stopping_the_desktop_gave_back() {
        let mut reclaim = Reclaim { guest_before_mb: 1450, available_before_mb: 3300, ..Reclaim::default() };
        assert_eq!(reclaim.guest_freed_mb(), None);
        reclaim.guest_after_mb = Some(310);
        reclaim.available_after_mb = Some(4350);
        assert_eq!(reclaim.guest_freed_mb(), Some(1140));
        assert_eq!(reclaim.available_gained_mb(), Some(1050));
    }
}
