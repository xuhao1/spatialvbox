//! Three-mode laptop power state machine.
//!
//! The machine is a pure, deterministic reducer: [`Machine::handle`] takes one [`Event`] and
//! returns the [`Effect`]s the caller must carry out (timers, wake locks, guest freeze / thaw).
//! It never reads a clock and never touches the OS, so every transition is unit-tested on the
//! host with `cargo test`.
//!
//! States (see docs/site/reference/architecture.md):
//! * `ActiveDesktop`   – display on and a desktop / control window is attached.
//! * `HeadlessRunning` – guest keeps running without a desktop. The reason says why.
//! * `GraceTimer`      – display went off in Laptop Sleep mode; debounce before sleeping.
//! * `LaptopSleep`     – guest synced and frozen, wake locks released.

use serde::{Deserialize, Serialize};

/// User-selected power mode.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Mode {
    /// Follow the display: freeze the guest shortly after the display turns off.
    LaptopSleep,
    /// Remote development: keep the guest and SSH running while the display is off.
    StayAwake,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Config {
    pub mode: Mode,
    /// Behave like `StayAwake` whenever external power is connected.
    pub auto_stay_awake_on_power: bool,
    /// On battery below this level, `StayAwake` falls back to Laptop Sleep behaviour.
    pub low_battery_pct: u8,
    /// Debounce between display-off and sleeping.
    pub grace_ms: u64,
    /// Keep running while SSH connections are active when the display turns off.
    pub ssh_deferral: bool,
    /// How long to stay up after the last SSH connection closed.
    pub ssh_linger_ms: u64,
}

impl Default for Config {
    fn default() -> Self {
        Config {
            mode: Mode::LaptopSleep,
            auto_stay_awake_on_power: true,
            low_battery_pct: 20,
            grace_ms: 15_000,
            ssh_deferral: true,
            ssh_linger_ms: 300_000,
        }
    }
}

/// Facts the machine decides on. Everything here is reported by the platform glue.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
pub struct Inputs {
    pub screen_on: bool,
    /// A desktop (or, in Stage 1, the control panel) is attached to the core.
    pub desktop_attached: bool,
    pub plugged: bool,
    pub battery_pct: u8,
    /// Authenticated SSH connections.
    pub ssh_sessions: u32,
}

impl Default for Inputs {
    fn default() -> Self {
        Inputs { screen_on: true, desktop_attached: false, plugged: false, battery_pct: 100, ssh_sessions: 0 }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
pub enum HeadlessReason {
    /// Display on, no desktop window attached.
    NoDesktop,
    /// Display off, stay-awake is in effect (selected, or auto-enabled by external power).
    StayAwake,
    /// Display off in Laptop Sleep mode, but SSH connections are active.
    SshActive,
    /// Display off, last SSH connection closed; waiting `ssh_linger_ms` before sleeping.
    SshLinger,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
pub enum State {
    ActiveDesktop,
    HeadlessRunning(HeadlessReason),
    GraceTimer,
    LaptopSleep,
}

impl State {
    pub fn name(&self) -> &'static str {
        match self {
            State::ActiveDesktop => "ActiveDesktop",
            State::HeadlessRunning(_) => "HeadlessRunning",
            State::GraceTimer => "GraceTimer",
            State::LaptopSleep => "LaptopSleep",
        }
    }

    pub fn reason(&self) -> &'static str {
        match self {
            State::HeadlessRunning(HeadlessReason::NoDesktop) => "NoDesktop",
            State::HeadlessRunning(HeadlessReason::StayAwake) => "StayAwake",
            State::HeadlessRunning(HeadlessReason::SshActive) => "SshActive",
            State::HeadlessRunning(HeadlessReason::SshLinger) => "SshLinger",
            _ => "",
        }
    }

    /// Wake locks are held exactly in the display-off states that must keep running.
    pub fn holds_locks(&self) -> bool {
        matches!(
            self,
            State::GraceTimer
                | State::HeadlessRunning(HeadlessReason::StayAwake)
                | State::HeadlessRunning(HeadlessReason::SshActive)
                | State::HeadlessRunning(HeadlessReason::SshLinger)
        )
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize)]
pub enum TimerKind {
    Grace,
    SshLinger,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Event {
    Screen(bool),
    Desktop(bool),
    Power { plugged: bool, battery_pct: u8 },
    SshSessions(u32),
    Config(Config),
    /// A timer started by [`Effect::StartTimer`] expired.
    Timer(TimerKind),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Effect {
    StartTimer(TimerKind, u64),
    CancelTimer(TimerKind),
    /// Hold (true) or release (false) PARTIAL_WAKE_LOCK and the Wi-Fi lock.
    HoldLocks(bool),
    /// Flush dirty pages before freezing.
    SyncGuest,
    FreezeGuest,
    ThawGuest,
}

#[derive(Clone, Debug)]
pub struct Machine {
    state: State,
    inputs: Inputs,
    config: Config,
}

impl Machine {
    pub fn new(config: Config, inputs: Inputs) -> Self {
        let state = if inputs.screen_on {
            awake_state(&inputs)
        } else if stay_awake(&config, &inputs) {
            State::HeadlessRunning(HeadlessReason::StayAwake)
        } else {
            // Started with the display already off: debounce like any other display-off.
            State::GraceTimer
        };
        Machine { state, inputs, config }
    }

    /// Effects needed to make the outside world match the initial state.
    pub fn initial_effects(&self) -> Vec<Effect> {
        let mut effects = vec![Effect::HoldLocks(self.state.holds_locks())];
        if self.state == State::GraceTimer {
            effects.push(Effect::StartTimer(TimerKind::Grace, self.config.grace_ms));
        }
        effects
    }

    pub fn state(&self) -> State {
        self.state
    }

    pub fn inputs(&self) -> Inputs {
        self.inputs
    }

    pub fn config(&self) -> &Config {
        &self.config
    }

    /// True when stay-awake currently applies (selected mode, external power, battery level).
    pub fn effective_stay_awake(&self) -> bool {
        stay_awake(&self.config, &self.inputs)
    }

    pub fn handle(&mut self, event: Event) -> Vec<Effect> {
        let timer = match &event {
            Event::Timer(kind) => Some(*kind),
            _ => None,
        };
        match event {
            Event::Screen(on) => self.inputs.screen_on = on,
            Event::Desktop(attached) => self.inputs.desktop_attached = attached,
            Event::Power { plugged, battery_pct } => {
                self.inputs.plugged = plugged;
                self.inputs.battery_pct = battery_pct.min(100);
            }
            Event::SshSessions(count) => self.inputs.ssh_sessions = count,
            Event::Config(config) => self.config = config,
            Event::Timer(_) => {}
        }
        let prev = self.state;
        let next = self.next_state(prev, timer);
        self.state = next;
        transition_effects(prev, next, &self.config)
    }

    fn next_state(&self, prev: State, timer: Option<TimerKind>) -> State {
        let inputs = &self.inputs;
        if inputs.screen_on {
            return awake_state(inputs);
        }
        let stay = stay_awake(&self.config, inputs);
        let ssh = self.config.ssh_deferral && inputs.ssh_sessions > 0;
        let headless = |reason| State::HeadlessRunning(reason);
        match prev {
            // The display just turned off.
            State::ActiveDesktop | State::HeadlessRunning(HeadlessReason::NoDesktop) => {
                if stay {
                    headless(HeadlessReason::StayAwake)
                } else {
                    State::GraceTimer
                }
            }
            State::GraceTimer => {
                if stay {
                    headless(HeadlessReason::StayAwake)
                } else if timer == Some(TimerKind::Grace) {
                    if ssh {
                        headless(HeadlessReason::SshActive)
                    } else {
                        State::LaptopSleep
                    }
                } else {
                    State::GraceTimer
                }
            }
            State::HeadlessRunning(HeadlessReason::StayAwake) => {
                if stay {
                    prev
                } else if ssh {
                    headless(HeadlessReason::SshActive)
                } else {
                    State::LaptopSleep
                }
            }
            State::HeadlessRunning(HeadlessReason::SshActive) => {
                if stay {
                    headless(HeadlessReason::StayAwake)
                } else if ssh {
                    prev
                } else if self.config.ssh_deferral {
                    headless(HeadlessReason::SshLinger)
                } else {
                    State::LaptopSleep
                }
            }
            State::HeadlessRunning(HeadlessReason::SshLinger) => {
                if stay {
                    headless(HeadlessReason::StayAwake)
                } else if ssh {
                    headless(HeadlessReason::SshActive)
                } else if timer == Some(TimerKind::SshLinger) || !self.config.ssh_deferral {
                    State::LaptopSleep
                } else {
                    prev
                }
            }
            // Only reachable while the kernel is not suspended (for example on external power).
            State::LaptopSleep => {
                if stay {
                    headless(HeadlessReason::StayAwake)
                } else if ssh {
                    headless(HeadlessReason::SshActive)
                } else {
                    prev
                }
            }
        }
    }
}

fn awake_state(inputs: &Inputs) -> State {
    if inputs.desktop_attached {
        State::ActiveDesktop
    } else {
        State::HeadlessRunning(HeadlessReason::NoDesktop)
    }
}

fn stay_awake(config: &Config, inputs: &Inputs) -> bool {
    if inputs.plugged {
        config.mode == Mode::StayAwake || config.auto_stay_awake_on_power
    } else {
        config.mode == Mode::StayAwake && inputs.battery_pct >= config.low_battery_pct
    }
}

fn transition_effects(prev: State, next: State, config: &Config) -> Vec<Effect> {
    let mut effects = Vec::new();
    if prev == next {
        return effects;
    }
    // Resume first so the guest is running before anything else happens.
    if prev == State::LaptopSleep {
        effects.push(Effect::ThawGuest);
    }
    if prev == State::GraceTimer {
        effects.push(Effect::CancelTimer(TimerKind::Grace));
    }
    if prev == State::HeadlessRunning(HeadlessReason::SshLinger) {
        effects.push(Effect::CancelTimer(TimerKind::SshLinger));
    }
    if next == State::GraceTimer {
        effects.push(Effect::StartTimer(TimerKind::Grace, config.grace_ms));
    }
    if next == State::HeadlessRunning(HeadlessReason::SshLinger) {
        effects.push(Effect::StartTimer(TimerKind::SshLinger, config.ssh_linger_ms));
    }
    if next == State::LaptopSleep {
        effects.push(Effect::SyncGuest);
        effects.push(Effect::FreezeGuest);
    }
    // Locks are taken before sleeping states are left and dropped only after the freeze.
    if prev.holds_locks() != next.holds_locks() {
        effects.push(Effect::HoldLocks(next.holds_locks()));
    }
    effects
}

#[cfg(test)]
mod tests {
    use super::Effect::*;
    use super::HeadlessReason::*;
    use super::State::*;
    use super::*;

    fn machine(config: Config, inputs: Inputs) -> Machine {
        Machine::new(config, inputs)
    }

    fn awake_with_desktop() -> Inputs {
        Inputs { screen_on: true, desktop_attached: true, plugged: false, battery_pct: 80, ssh_sessions: 0 }
    }

    fn laptop() -> Config {
        Config::default()
    }

    fn stay_awake_mode() -> Config {
        Config { mode: Mode::StayAwake, ..Config::default() }
    }

    /// Drives a Laptop Sleep machine on battery into `LaptopSleep`.
    fn asleep() -> Machine {
        let mut m = machine(laptop(), awake_with_desktop());
        m.handle(Event::Screen(false));
        m.handle(Event::Timer(TimerKind::Grace));
        assert_eq!(m.state(), LaptopSleep);
        m
    }

    /// Drives a Laptop Sleep machine into `HeadlessRunning(SshActive)` with one connection.
    fn ssh_deferred() -> Machine {
        let mut m = machine(laptop(), Inputs { ssh_sessions: 1, ..awake_with_desktop() });
        m.handle(Event::Screen(false));
        m.handle(Event::Timer(TimerKind::Grace));
        assert_eq!(m.state(), HeadlessRunning(SshActive));
        m
    }

    #[test]
    fn initial_state_follows_inputs() {
        assert_eq!(machine(laptop(), awake_with_desktop()).state(), ActiveDesktop);
        let no_desktop = Inputs { desktop_attached: false, ..awake_with_desktop() };
        assert_eq!(machine(laptop(), no_desktop).state(), HeadlessRunning(NoDesktop));
        let off = Inputs { screen_on: false, ..awake_with_desktop() };
        let m = machine(laptop(), off);
        assert_eq!(m.state(), GraceTimer);
        assert_eq!(m.initial_effects(), vec![HoldLocks(true), StartTimer(TimerKind::Grace, 15_000)]);
        let m = machine(stay_awake_mode(), off);
        assert_eq!(m.state(), HeadlessRunning(StayAwake));
        assert_eq!(m.initial_effects(), vec![HoldLocks(true)]);
        assert_eq!(machine(laptop(), awake_with_desktop()).initial_effects(), vec![HoldLocks(false)]);
    }

    #[test]
    fn active_to_headless_when_desktop_closes_with_screen_on() {
        let mut m = machine(laptop(), awake_with_desktop());
        assert_eq!(m.handle(Event::Desktop(false)), vec![]);
        assert_eq!(m.state(), HeadlessRunning(NoDesktop));
        assert_eq!(m.handle(Event::Desktop(true)), vec![]);
        assert_eq!(m.state(), ActiveDesktop);
    }

    #[test]
    fn screen_off_in_laptop_mode_starts_grace_timer_and_holds_locks() {
        let mut m = machine(laptop(), awake_with_desktop());
        assert_eq!(m.handle(Event::Screen(false)), vec![StartTimer(TimerKind::Grace, 15_000), HoldLocks(true)]);
        assert_eq!(m.state(), GraceTimer);
    }

    #[test]
    fn screen_off_from_headless_no_desktop_also_starts_grace() {
        let mut m = machine(laptop(), Inputs { desktop_attached: false, ..awake_with_desktop() });
        assert_eq!(m.handle(Event::Screen(false)), vec![StartTimer(TimerKind::Grace, 15_000), HoldLocks(true)]);
        assert_eq!(m.state(), GraceTimer);
    }

    #[test]
    fn screen_on_during_grace_returns_to_active_and_releases_locks() {
        let mut m = machine(laptop(), awake_with_desktop());
        m.handle(Event::Screen(false));
        assert_eq!(m.handle(Event::Screen(true)), vec![CancelTimer(TimerKind::Grace), HoldLocks(false)]);
        assert_eq!(m.state(), ActiveDesktop);
    }

    #[test]
    fn grace_expiry_without_ssh_syncs_freezes_then_releases_locks() {
        let mut m = machine(laptop(), awake_with_desktop());
        m.handle(Event::Screen(false));
        assert_eq!(
            m.handle(Event::Timer(TimerKind::Grace)),
            vec![CancelTimer(TimerKind::Grace), SyncGuest, FreezeGuest, HoldLocks(false)]
        );
        assert_eq!(m.state(), LaptopSleep);
    }

    #[test]
    fn screen_on_from_sleep_thaws_first() {
        let mut m = asleep();
        assert_eq!(m.handle(Event::Screen(true)), vec![ThawGuest]);
        assert_eq!(m.state(), ActiveDesktop);

        let mut m = asleep();
        m.handle(Event::Desktop(false));
        assert_eq!(m.state(), LaptopSleep);
        assert_eq!(m.handle(Event::Screen(true)), vec![ThawGuest]);
        assert_eq!(m.state(), HeadlessRunning(NoDesktop));
    }

    #[test]
    fn stale_or_foreign_timers_are_ignored() {
        let mut m = machine(laptop(), awake_with_desktop());
        assert_eq!(m.handle(Event::Timer(TimerKind::Grace)), vec![]);
        assert_eq!(m.state(), ActiveDesktop);
        m.handle(Event::Screen(false));
        assert_eq!(m.handle(Event::Timer(TimerKind::SshLinger)), vec![]);
        assert_eq!(m.state(), GraceTimer);
        let mut m = asleep();
        assert_eq!(m.handle(Event::Timer(TimerKind::Grace)), vec![]);
        assert_eq!(m.handle(Event::Timer(TimerKind::SshLinger)), vec![]);
        assert_eq!(m.state(), LaptopSleep);
    }

    #[test]
    fn stay_awake_mode_goes_headless_immediately_on_screen_off() {
        let mut m = machine(stay_awake_mode(), awake_with_desktop());
        assert_eq!(m.handle(Event::Screen(false)), vec![HoldLocks(true)]);
        assert_eq!(m.state(), HeadlessRunning(StayAwake));
        assert_eq!(m.handle(Event::Screen(true)), vec![HoldLocks(false)]);
        assert_eq!(m.state(), ActiveDesktop);
    }

    #[test]
    fn plugging_in_auto_enables_stay_awake() {
        let mut m = machine(laptop(), Inputs { plugged: true, ..awake_with_desktop() });
        assert!(m.effective_stay_awake());
        assert_eq!(m.handle(Event::Screen(false)), vec![HoldLocks(true)]);
        assert_eq!(m.state(), HeadlessRunning(StayAwake));
    }

    #[test]
    fn auto_stay_awake_can_be_disabled() {
        let config = Config { auto_stay_awake_on_power: false, ..laptop() };
        let mut m = machine(config, Inputs { plugged: true, ..awake_with_desktop() });
        assert!(!m.effective_stay_awake());
        m.handle(Event::Screen(false));
        assert_eq!(m.state(), GraceTimer);
    }

    #[test]
    fn plugging_in_during_grace_cancels_the_timer() {
        let mut m = machine(laptop(), awake_with_desktop());
        m.handle(Event::Screen(false));
        assert_eq!(
            m.handle(Event::Power { plugged: true, battery_pct: 80 }),
            vec![CancelTimer(TimerKind::Grace)]
        );
        assert_eq!(m.state(), HeadlessRunning(StayAwake));
    }

    #[test]
    fn plugging_in_while_asleep_thaws_into_stay_awake() {
        let mut m = asleep();
        assert_eq!(m.handle(Event::Power { plugged: true, battery_pct: 80 }), vec![ThawGuest, HoldLocks(true)]);
        assert_eq!(m.state(), HeadlessRunning(StayAwake));
    }

    #[test]
    fn unplugging_in_auto_stay_awake_sleeps_when_no_ssh() {
        let mut m = machine(laptop(), Inputs { plugged: true, ..awake_with_desktop() });
        m.handle(Event::Screen(false));
        assert_eq!(
            m.handle(Event::Power { plugged: false, battery_pct: 80 }),
            vec![SyncGuest, FreezeGuest, HoldLocks(false)]
        );
        assert_eq!(m.state(), LaptopSleep);
    }

    #[test]
    fn unplugging_in_auto_stay_awake_defers_while_ssh_is_active() {
        let mut m = machine(laptop(), Inputs { plugged: true, ssh_sessions: 2, ..awake_with_desktop() });
        m.handle(Event::Screen(false));
        assert_eq!(m.handle(Event::Power { plugged: false, battery_pct: 80 }), vec![]);
        assert_eq!(m.state(), HeadlessRunning(SshActive));
    }

    #[test]
    fn low_battery_on_battery_power_falls_back_to_laptop_sleep() {
        let mut m = machine(stay_awake_mode(), awake_with_desktop());
        m.handle(Event::Screen(false));
        assert_eq!(m.state(), HeadlessRunning(StayAwake));
        // 20 % is still allowed, 19 % is not.
        assert_eq!(m.handle(Event::Power { plugged: false, battery_pct: 20 }), vec![]);
        assert_eq!(
            m.handle(Event::Power { plugged: false, battery_pct: 19 }),
            vec![SyncGuest, FreezeGuest, HoldLocks(false)]
        );
        assert_eq!(m.state(), LaptopSleep);
        assert!(!m.effective_stay_awake());
    }

    #[test]
    fn low_battery_does_not_apply_while_plugged() {
        let mut m = machine(stay_awake_mode(), Inputs { plugged: true, battery_pct: 5, ..awake_with_desktop() });
        m.handle(Event::Screen(false));
        assert_eq!(m.state(), HeadlessRunning(StayAwake));
        assert_eq!(m.handle(Event::Power { plugged: true, battery_pct: 3 }), vec![]);
        assert_eq!(m.state(), HeadlessRunning(StayAwake));
    }

    #[test]
    fn low_battery_screen_off_uses_grace_like_laptop_mode() {
        let mut m = machine(stay_awake_mode(), Inputs { battery_pct: 10, ..awake_with_desktop() });
        m.handle(Event::Screen(false));
        assert_eq!(m.state(), GraceTimer);
    }

    #[test]
    fn battery_recovering_while_asleep_resumes_stay_awake() {
        let mut m = machine(stay_awake_mode(), Inputs { battery_pct: 10, ..awake_with_desktop() });
        m.handle(Event::Screen(false));
        m.handle(Event::Timer(TimerKind::Grace));
        assert_eq!(m.state(), LaptopSleep);
        assert_eq!(m.handle(Event::Power { plugged: true, battery_pct: 10 }), vec![ThawGuest, HoldLocks(true)]);
        assert_eq!(m.state(), HeadlessRunning(StayAwake));
    }

    #[test]
    fn active_ssh_defers_sleep_at_grace_expiry() {
        let mut m = machine(laptop(), Inputs { ssh_sessions: 1, ..awake_with_desktop() });
        m.handle(Event::Screen(false));
        assert_eq!(m.state(), GraceTimer);
        assert_eq!(m.handle(Event::Timer(TimerKind::Grace)), vec![CancelTimer(TimerKind::Grace)]);
        assert_eq!(m.state(), HeadlessRunning(SshActive));
    }

    #[test]
    fn ssh_connecting_during_grace_defers_sleep() {
        let mut m = machine(laptop(), awake_with_desktop());
        m.handle(Event::Screen(false));
        assert_eq!(m.handle(Event::SshSessions(1)), vec![]);
        assert_eq!(m.state(), GraceTimer);
        m.handle(Event::Timer(TimerKind::Grace));
        assert_eq!(m.state(), HeadlessRunning(SshActive));
    }

    #[test]
    fn last_ssh_disconnect_starts_linger_and_expiry_sleeps() {
        let mut m = ssh_deferred();
        assert_eq!(m.handle(Event::SshSessions(0)), vec![StartTimer(TimerKind::SshLinger, 300_000)]);
        assert_eq!(m.state(), HeadlessRunning(SshLinger));
        assert_eq!(
            m.handle(Event::Timer(TimerKind::SshLinger)),
            vec![CancelTimer(TimerKind::SshLinger), SyncGuest, FreezeGuest, HoldLocks(false)]
        );
        assert_eq!(m.state(), LaptopSleep);
    }

    #[test]
    fn ssh_count_changes_above_zero_keep_running() {
        let mut m = ssh_deferred();
        assert_eq!(m.handle(Event::SshSessions(3)), vec![]);
        assert_eq!(m.handle(Event::SshSessions(1)), vec![]);
        assert_eq!(m.state(), HeadlessRunning(SshActive));
    }

    #[test]
    fn reconnect_during_linger_cancels_the_timer() {
        let mut m = ssh_deferred();
        m.handle(Event::SshSessions(0));
        assert_eq!(m.handle(Event::SshSessions(1)), vec![CancelTimer(TimerKind::SshLinger)]);
        assert_eq!(m.state(), HeadlessRunning(SshActive));
        // The grace timer is long gone; a stale expiry must not sleep the machine.
        assert_eq!(m.handle(Event::Timer(TimerKind::Grace)), vec![]);
        assert_eq!(m.state(), HeadlessRunning(SshActive));
    }

    #[test]
    fn screen_on_during_ssh_deferral_or_linger_returns_to_active() {
        let mut m = ssh_deferred();
        assert_eq!(m.handle(Event::Screen(true)), vec![HoldLocks(false)]);
        assert_eq!(m.state(), ActiveDesktop);

        let mut m = ssh_deferred();
        m.handle(Event::SshSessions(0));
        assert_eq!(m.handle(Event::Screen(true)), vec![CancelTimer(TimerKind::SshLinger), HoldLocks(false)]);
        assert_eq!(m.state(), ActiveDesktop);
    }

    #[test]
    fn plugging_in_during_ssh_states_switches_to_stay_awake() {
        let mut m = ssh_deferred();
        assert_eq!(m.handle(Event::Power { plugged: true, battery_pct: 80 }), vec![]);
        assert_eq!(m.state(), HeadlessRunning(StayAwake));

        let mut m = ssh_deferred();
        m.handle(Event::SshSessions(0));
        assert_eq!(
            m.handle(Event::Power { plugged: true, battery_pct: 80 }),
            vec![CancelTimer(TimerKind::SshLinger)]
        );
        assert_eq!(m.state(), HeadlessRunning(StayAwake));
    }

    #[test]
    fn ssh_connection_while_asleep_wakes_into_deferral() {
        let mut m = asleep();
        assert_eq!(m.handle(Event::SshSessions(1)), vec![ThawGuest, HoldLocks(true)]);
        assert_eq!(m.state(), HeadlessRunning(SshActive));
    }

    #[test]
    fn disabling_ssh_deferral_sleeps_despite_connections() {
        let config = Config { ssh_deferral: false, ..laptop() };
        let mut m = machine(config.clone(), Inputs { ssh_sessions: 1, ..awake_with_desktop() });
        m.handle(Event::Screen(false));
        m.handle(Event::Timer(TimerKind::Grace));
        assert_eq!(m.state(), LaptopSleep);

        // Turning the option off while deferring, or while lingering, sleeps immediately.
        let mut m = ssh_deferred();
        assert_eq!(m.handle(Event::Config(config.clone())), vec![SyncGuest, FreezeGuest, HoldLocks(false)]);
        assert_eq!(m.state(), LaptopSleep);
        let mut m = ssh_deferred();
        m.handle(Event::SshSessions(0));
        m.handle(Event::Config(config));
        assert_eq!(m.state(), LaptopSleep);
    }

    #[test]
    fn switching_mode_while_display_is_off() {
        // Laptop Sleep -> Stay Awake while asleep wakes the guest.
        let mut m = asleep();
        assert_eq!(m.handle(Event::Config(stay_awake_mode())), vec![ThawGuest, HoldLocks(true)]);
        assert_eq!(m.state(), HeadlessRunning(StayAwake));
        // Stay Awake -> Laptop Sleep while headless sleeps (no SSH, grace already over).
        assert_eq!(m.handle(Event::Config(laptop())), vec![SyncGuest, FreezeGuest, HoldLocks(false)]);
        assert_eq!(m.state(), LaptopSleep);
        // During grace, selecting Stay Awake cancels the countdown.
        let mut m = machine(laptop(), awake_with_desktop());
        m.handle(Event::Screen(false));
        assert_eq!(m.handle(Event::Config(stay_awake_mode())), vec![CancelTimer(TimerKind::Grace)]);
        assert_eq!(m.state(), HeadlessRunning(StayAwake));
    }

    #[test]
    fn configured_durations_are_used_for_timers() {
        let config = Config { grace_ms: 2_000, ssh_linger_ms: 9_000, ..laptop() };
        let mut m = machine(config, Inputs { ssh_sessions: 1, ..awake_with_desktop() });
        assert_eq!(m.handle(Event::Screen(false)), vec![StartTimer(TimerKind::Grace, 2_000), HoldLocks(true)]);
        m.handle(Event::Timer(TimerKind::Grace));
        assert_eq!(m.handle(Event::SshSessions(0)), vec![StartTimer(TimerKind::SshLinger, 9_000)]);
    }

    #[test]
    fn redundant_events_produce_no_effects() {
        let mut m = machine(laptop(), awake_with_desktop());
        assert_eq!(m.handle(Event::Screen(true)), vec![]);
        assert_eq!(m.handle(Event::Power { plugged: false, battery_pct: 79 }), vec![]);
        assert_eq!(m.handle(Event::SshSessions(1)), vec![]);
        assert_eq!(m.state(), ActiveDesktop);
        let mut m = asleep();
        assert_eq!(m.handle(Event::Screen(false)), vec![]);
        assert_eq!(m.handle(Event::Desktop(true)), vec![]);
        assert_eq!(m.state(), LaptopSleep);
    }

    #[test]
    fn locks_are_held_exactly_in_display_off_running_states() {
        assert!(!ActiveDesktop.holds_locks());
        assert!(!HeadlessRunning(NoDesktop).holds_locks());
        assert!(GraceTimer.holds_locks());
        assert!(HeadlessRunning(StayAwake).holds_locks());
        assert!(HeadlessRunning(SshActive).holds_locks());
        assert!(HeadlessRunning(SshLinger).holds_locks());
        assert!(!LaptopSleep.holds_locks());
    }

    #[test]
    fn full_laptop_cycle_never_leaves_the_guest_frozen_while_awake() {
        let mut m = machine(laptop(), awake_with_desktop());
        let mut frozen = false;
        let mut locks = false;
        let script = [
            Event::Screen(false),
            Event::Timer(TimerKind::Grace),
            Event::Screen(true),
            Event::SshSessions(1),
            Event::Screen(false),
            Event::Timer(TimerKind::Grace),
            Event::SshSessions(0),
            Event::Timer(TimerKind::SshLinger),
            Event::Power { plugged: true, battery_pct: 50 },
            Event::Power { plugged: false, battery_pct: 50 },
            Event::Screen(true),
        ];
        for event in script {
            for effect in m.handle(event) {
                match effect {
                    FreezeGuest => frozen = true,
                    ThawGuest => frozen = false,
                    HoldLocks(hold) => locks = hold,
                    _ => {}
                }
            }
            assert_eq!(frozen, m.state() == LaptopSleep, "frozen flag out of sync in {:?}", m.state());
            assert_eq!(locks, m.state().holds_locks(), "lock flag out of sync in {:?}", m.state());
        }
        assert_eq!(m.state(), ActiveDesktop);
    }
}
