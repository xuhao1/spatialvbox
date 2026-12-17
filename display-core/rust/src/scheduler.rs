//! Decides when the presenter draws. Pure: time is passed in, nothing is touched.
//!
//! Rules the rest of the display core relies on:
//!
//! * No damage, no frame. A static screen is never re-uploaded or re-submitted.
//! * At most one frame per display interval; damage arriving in between is merged into the next
//!   frame instead of producing extra submissions.
//! * A detached output draws nothing, however much the guest draws. When the output is attached
//!   again the first frame is a full one, because the new `Surface` has never seen the desktop.
//! * A scanout guest that flips takes the output over from the windowed desktop, and gives it
//!   back (with a full frame) when it goes away.

use crate::compositor::{ActiveSource, Mode};
use crate::damage::{Rect, Region};

/// Presentation cap. The headset composites at 90 Hz; presenting faster only burns GPU time.
pub const MIN_FRAME_INTERVAL_US: u64 = 11_111;

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Plan {
    /// Nothing to do until an event arrives.
    Idle,
    /// A frame is due, but not before `micros` have passed.
    Wait { micros: u64 },
    /// Draw now.
    Draw(Frame),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Frame {
    pub source: ActiveSource,
    /// Scanout buffer to sample (scanout source only).
    pub buffer: u32,
    /// Rectangles to upload (windowed source) and to report to the consumer as damage.
    pub damage: Region,
    /// True when the whole output must be considered new.
    pub full: bool,
}

#[derive(Debug)]
pub struct Scheduler {
    mode: Mode,
    attached: bool,
    windowed: bool,
    scanout: Option<u32>,
    pending: Region,
    need_full: bool,
    scanout_flip: bool,
    last_present_us: Option<u64>,
    min_interval_us: u64,
}

impl Scheduler {
    pub fn new(mode: Mode) -> Scheduler {
        Scheduler {
            mode,
            attached: false,
            windowed: false,
            scanout: None,
            pending: Region::new(),
            need_full: false,
            scanout_flip: false,
            last_present_us: None,
            min_interval_us: MIN_FRAME_INTERVAL_US,
        }
    }

    pub fn mode(&self) -> Mode {
        self.mode
    }

    pub fn attached(&self) -> bool {
        self.attached
    }

    /// The scanout buffer on screen, while a scanout guest owns the output.
    pub fn scanout_buffer(&self) -> Option<u32> {
        self.scanout
    }

    pub fn active_source(&self) -> ActiveSource {
        if self.scanout.is_some() {
            ActiveSource::Scanout
        } else if self.windowed {
            ActiveSource::Windowed
        } else {
            ActiveSource::None
        }
    }

    /// The output `Surface` was attached (hot-plug).
    pub fn attach(&mut self) {
        self.attached = true;
        self.need_full = true;
        self.pending.clear();
    }

    /// The output `Surface` was detached (hot-unplug). Pending damage is forgotten: the next
    /// attach starts with a full frame anyway.
    pub fn detach(&mut self) {
        self.attached = false;
        self.need_full = false;
        self.scanout_flip = false;
        self.pending.clear();
    }

    /// The windowed desktop became available or went away (display server start / stop).
    pub fn set_windowed(&mut self, available: bool) {
        if self.windowed != available {
            self.windowed = available;
            self.pending.clear();
            self.need_full = available && self.attached && self.scanout.is_none();
        }
    }

    pub fn set_mode(&mut self, mode: Mode) {
        if self.mode != mode {
            self.mode = mode;
            self.pending.clear();
            self.need_full = self.attached;
        }
    }

    /// Damage from the windowed desktop. Ignored while detached or while a scanout guest owns
    /// the output.
    pub fn damage(&mut self, rect: Rect) {
        if !self.attached || self.scanout.is_some() || !self.windowed {
            return;
        }
        if let Some(clipped) = Rect::clipped(rect.x as i64, rect.y as i64, rect.w as i64, rect.h as i64, self.mode.width, self.mode.height) {
            self.pending.add(clipped);
        }
    }

    /// A scanout guest presented `buffer`.
    pub fn flip(&mut self, buffer: u32, damage: Rect) {
        let first = self.scanout.is_none();
        self.scanout = Some(buffer);
        if !self.attached {
            return;
        }
        self.scanout_flip = true;
        if first {
            self.pending.clear();
            self.need_full = true;
        } else if let Some(clipped) = Rect::clipped(damage.x as i64, damage.y as i64, damage.w as i64, damage.h as i64, self.mode.width, self.mode.height) {
            self.pending.add(clipped);
        }
    }

    /// The scanout guest disconnected.
    pub fn scanout_gone(&mut self) {
        if self.scanout.take().is_some() {
            self.scanout_flip = false;
            self.pending.clear();
            self.need_full = self.attached && self.windowed;
        }
    }

    fn frame_due(&self) -> bool {
        if !self.attached {
            return false;
        }
        match self.active_source() {
            ActiveSource::None => false,
            ActiveSource::Windowed => self.need_full || !self.pending.is_empty(),
            ActiveSource::Scanout => self.need_full || self.scanout_flip,
        }
    }

    /// What to do at `now_us` (any monotonic clock).
    pub fn next(&mut self, now_us: u64) -> Plan {
        if !self.frame_due() {
            return Plan::Idle;
        }
        if let Some(last) = self.last_present_us {
            let elapsed = now_us.saturating_sub(last);
            if elapsed < self.min_interval_us {
                return Plan::Wait { micros: self.min_interval_us - elapsed };
            }
        }
        let source = self.active_source();
        let full = std::mem::take(&mut self.need_full);
        let damage = if full { Region::full(self.mode.width, self.mode.height) } else { self.pending.take() };
        self.pending.clear();
        self.scanout_flip = false;
        self.last_present_us = Some(now_us);
        Plan::Draw(Frame { source, buffer: self.scanout.unwrap_or(0), damage, full })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const MODE: Mode = Mode::new(1920, 1080);

    fn attached_desktop() -> Scheduler {
        let mut scheduler = Scheduler::new(MODE);
        scheduler.set_windowed(true);
        scheduler.attach();
        scheduler
    }

    fn draw(plan: Plan) -> Frame {
        match plan {
            Plan::Draw(frame) => frame,
            other => panic!("expected a frame, got {other:?}"),
        }
    }

    #[test]
    fn a_static_screen_is_never_presented() {
        let mut scheduler = attached_desktop();
        let first = draw(scheduler.next(0));
        assert!(first.full, "the first frame after attach is a full one");
        // An hour of nothing: not a single frame.
        for second in 1..3600u64 {
            assert_eq!(scheduler.next(second * 1_000_000), Plan::Idle);
        }
    }

    #[test]
    fn damage_produces_exactly_one_frame_with_exactly_that_damage() {
        let mut scheduler = attached_desktop();
        draw(scheduler.next(0));
        scheduler.damage(Rect::new(10, 20, 8, 16)); // a caret
        let frame = draw(scheduler.next(1_000_000));
        assert!(!frame.full);
        assert_eq!(frame.source, ActiveSource::Windowed);
        assert_eq!(frame.damage.rects(), &[Rect::new(10, 20, 8, 16)]);
        assert_eq!(scheduler.next(1_100_000), Plan::Idle, "damage is consumed by the frame");
    }

    #[test]
    fn frames_are_capped_at_the_display_rate_and_damage_is_merged() {
        let mut scheduler = attached_desktop();
        draw(scheduler.next(0));
        // A client drawing 1000 times per second for one second.
        let mut frames = 0;
        let mut uploaded = 0u64;
        for ms in 1..=1000u64 {
            scheduler.damage(Rect::new(100, 100, 50, 50));
            match scheduler.next(ms * 1000) {
                Plan::Draw(frame) => {
                    frames += 1;
                    uploaded += frame.damage.area();
                }
                Plan::Wait { micros } => assert!(micros <= MIN_FRAME_INTERVAL_US),
                Plan::Idle => panic!("damage is pending"),
            }
        }
        assert!((80..=90).contains(&frames), "{frames} frames in one second");
        assert_eq!(uploaded, frames * 2500, "merged damage is uploaded once per frame");
    }

    #[test]
    fn wait_tells_how_long_until_the_next_slot() {
        let mut scheduler = attached_desktop();
        draw(scheduler.next(5_000));
        scheduler.damage(Rect::new(0, 0, 1, 1));
        assert_eq!(scheduler.next(9_000), Plan::Wait { micros: MIN_FRAME_INTERVAL_US - 4_000 });
        draw(scheduler.next(5_000 + MIN_FRAME_INTERVAL_US));
    }

    #[test]
    fn a_detached_output_draws_nothing_and_reattach_is_a_full_frame() {
        let mut scheduler = attached_desktop();
        draw(scheduler.next(0));
        scheduler.detach(); // "Close Desktop (Keep Headless)"
        for ms in 0..5000u64 {
            scheduler.damage(Rect::new(0, 0, 1920, 1080)); // the guest keeps drawing
            assert_eq!(scheduler.next(1_000_000 + ms * 1000), Plan::Idle);
        }
        scheduler.attach(); // window reopened
        let frame = draw(scheduler.next(10_000_000));
        assert!(frame.full);
        assert_eq!(frame.damage.area(), 1920 * 1080);
        assert_eq!(scheduler.next(11_000_000), Plan::Idle);
    }

    #[test]
    fn nothing_is_drawn_without_a_source() {
        let mut scheduler = Scheduler::new(MODE);
        scheduler.attach();
        assert_eq!(scheduler.active_source(), ActiveSource::None);
        assert_eq!(scheduler.next(0), Plan::Idle);
        scheduler.set_windowed(true); // the X server came up
        assert!(draw(scheduler.next(1_000_000)).full);
        scheduler.set_windowed(false); // and went away
        scheduler.damage(Rect::new(0, 0, 10, 10));
        assert_eq!(scheduler.next(2_000_000), Plan::Idle);
    }

    #[test]
    fn a_mode_switch_forces_a_full_frame_and_clips_later_damage() {
        let mut scheduler = attached_desktop();
        draw(scheduler.next(0));
        scheduler.damage(Rect::new(1800, 1000, 100, 50));
        scheduler.set_mode(Mode::new(2560, 1440));
        let frame = draw(scheduler.next(1_000_000));
        assert!(frame.full);
        assert_eq!(frame.damage.area(), 2560 * 1440);
        scheduler.set_mode(MODE);
        draw(scheduler.next(2_000_000));
        scheduler.damage(Rect::new(1900, 1070, 500, 500));
        assert_eq!(draw(scheduler.next(3_000_000)).damage.rects(), &[Rect::new(1900, 1070, 20, 10)]);
        scheduler.damage(Rect::new(2000, 1200, 10, 10)); // entirely outside the 1080p mode
        assert_eq!(scheduler.next(4_000_000), Plan::Idle);
    }

    #[test]
    fn a_scanout_guest_takes_the_output_and_gives_it_back() {
        let mut scheduler = attached_desktop();
        draw(scheduler.next(0));
        scheduler.flip(1, Rect::new(0, 0, 1920, 1080));
        assert_eq!(scheduler.active_source(), ActiveSource::Scanout);
        let frame = draw(scheduler.next(1_000_000));
        assert_eq!((frame.source, frame.buffer, frame.full), (ActiveSource::Scanout, 1, true));
        // Desktop damage is ignored while the guest owns the screen.
        scheduler.damage(Rect::new(0, 0, 100, 100));
        assert_eq!(scheduler.next(2_000_000), Plan::Idle);
        // The next flip carries its own damage and buffer index.
        scheduler.flip(2, Rect::new(5, 5, 10, 10));
        let frame = draw(scheduler.next(3_000_000));
        assert_eq!((frame.buffer, frame.full), (2, false));
        assert_eq!(frame.damage.rects(), &[Rect::new(5, 5, 10, 10)]);
        // A flip with empty damage still presents (the guest swapped buffers).
        scheduler.flip(0, Rect::new(0, 0, 0, 0));
        assert_eq!(draw(scheduler.next(4_000_000)).buffer, 0);
        assert_eq!(scheduler.next(5_000_000), Plan::Idle, "no flip, no frame");
        scheduler.scanout_gone();
        let frame = draw(scheduler.next(6_000_000));
        assert_eq!((frame.source, frame.full), (ActiveSource::Windowed, true));
    }

    #[test]
    fn scanout_flips_while_detached_are_remembered_but_not_drawn() {
        let mut scheduler = Scheduler::new(MODE);
        scheduler.flip(0, Rect::new(0, 0, 1920, 1080));
        assert_eq!(scheduler.next(0), Plan::Idle);
        scheduler.attach();
        let frame = draw(scheduler.next(1_000_000));
        assert_eq!((frame.source, frame.buffer, frame.full), (ActiveSource::Scanout, 0, true));
        scheduler.scanout_gone();
        assert_eq!(scheduler.next(2_000_000), Plan::Idle, "no windowed desktop to fall back to");
    }
}
