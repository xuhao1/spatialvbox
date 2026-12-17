//! Damage tracking: which parts of the guest framebuffer changed since the last presented frame.
//!
//! The presenter is damage driven. A static screen accumulates no damage, so nothing is uploaded
//! and nothing is submitted to the `Surface`; the GPU and the spatial compositor see no work from
//! the desktop at all.

use serde::Serialize;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize)]
pub struct Rect {
    pub x: u32,
    pub y: u32,
    pub w: u32,
    pub h: u32,
}

impl Rect {
    pub const fn new(x: u32, y: u32, w: u32, h: u32) -> Rect {
        Rect { x, y, w, h }
    }

    pub const fn is_empty(&self) -> bool {
        self.w == 0 || self.h == 0
    }

    pub const fn right(&self) -> u32 {
        self.x + self.w
    }

    pub const fn bottom(&self) -> u32 {
        self.y + self.h
    }

    pub const fn area(&self) -> u64 {
        self.w as u64 * self.h as u64
    }

    /// Clips a rectangle given in signed coordinates (X11 reports `i16` origins that may be
    /// negative or reach past the screen) to `bounds`.
    pub fn clipped(x: i64, y: i64, w: i64, h: i64, bounds_w: u32, bounds_h: u32) -> Option<Rect> {
        let x0 = x.max(0);
        let y0 = y.max(0);
        let x1 = (x + w).min(bounds_w as i64);
        let y1 = (y + h).min(bounds_h as i64);
        if x1 <= x0 || y1 <= y0 {
            return None;
        }
        Some(Rect::new(x0 as u32, y0 as u32, (x1 - x0) as u32, (y1 - y0) as u32))
    }

    pub fn union(&self, other: &Rect) -> Rect {
        if self.is_empty() {
            return *other;
        }
        if other.is_empty() {
            return *self;
        }
        let x = self.x.min(other.x);
        let y = self.y.min(other.y);
        Rect::new(x, y, self.right().max(other.right()) - x, self.bottom().max(other.bottom()) - y)
    }

    /// True when the rectangles overlap or share an edge, so merging them wastes no pixels in
    /// the overlapping case and very few in the touching case.
    pub fn touches(&self, other: &Rect) -> bool {
        self.x <= other.right() && other.x <= self.right() && self.y <= other.bottom() && other.y <= self.bottom()
    }

    pub fn contains(&self, other: &Rect) -> bool {
        other.x >= self.x && other.y >= self.y && other.right() <= self.right() && other.bottom() <= self.bottom()
    }
}

/// A small set of rectangles. Uploading a handful of rectangles is cheaper than uploading their
/// bounding box (a blinking caret and a clock should not cost a full-screen upload), but an
/// unbounded list is not worth tracking, so the set collapses once it grows past [`Region::MAX`].
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Region {
    rects: Vec<Rect>,
}

impl Region {
    pub const MAX: usize = 16;

    pub fn new() -> Region {
        Region { rects: Vec::with_capacity(Region::MAX) }
    }

    pub fn full(width: u32, height: u32) -> Region {
        let mut region = Region::new();
        region.add(Rect::new(0, 0, width, height));
        region
    }

    pub fn is_empty(&self) -> bool {
        self.rects.is_empty()
    }

    pub fn rects(&self) -> &[Rect] {
        &self.rects
    }

    pub fn clear(&mut self) {
        self.rects.clear();
    }

    /// Pixels covered, counting overlaps once per rectangle (rectangles never overlap after
    /// `add`, because touching rectangles are merged).
    pub fn area(&self) -> u64 {
        self.rects.iter().map(Rect::area).sum()
    }

    pub fn bounds(&self) -> Option<Rect> {
        self.rects.iter().copied().reduce(|a, b| a.union(&b))
    }

    pub fn add(&mut self, rect: Rect) {
        if rect.is_empty() {
            return;
        }
        let mut merged = rect;
        // Absorb every rectangle the new one touches; the union may touch further ones.
        loop {
            let before = self.rects.len();
            self.rects.retain(|existing| {
                if existing.touches(&merged) {
                    merged = merged.union(existing);
                    false
                } else {
                    true
                }
            });
            if self.rects.len() == before {
                break;
            }
        }
        self.rects.push(merged);
        if self.rects.len() > Region::MAX {
            let bounds = self.bounds().expect("non-empty");
            self.rects.clear();
            self.rects.push(bounds);
        }
    }

    pub fn add_region(&mut self, other: &Region) {
        for rect in &other.rects {
            self.add(*rect);
        }
    }

    /// Takes the accumulated damage, leaving the region empty.
    pub fn take(&mut self) -> Region {
        Region { rects: std::mem::take(&mut self.rects) }
    }

    /// Clips to a (smaller) screen after a mode switch.
    pub fn clip(&mut self, width: u32, height: u32) {
        let clipped: Vec<Rect> = self
            .rects
            .iter()
            .filter_map(|r| Rect::clipped(r.x as i64, r.y as i64, r.w as i64, r.h as i64, width, height))
            .collect();
        self.rects = clipped;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn clipping_handles_negative_origins_and_overhang() {
        assert_eq!(Rect::clipped(-10, -5, 30, 20, 1920, 1080), Some(Rect::new(0, 0, 20, 15)));
        assert_eq!(Rect::clipped(1900, 1070, 100, 100, 1920, 1080), Some(Rect::new(1900, 1070, 20, 10)));
        assert_eq!(Rect::clipped(2000, 0, 10, 10, 1920, 1080), None);
        assert_eq!(Rect::clipped(0, 0, 0, 10, 1920, 1080), None);
        assert_eq!(Rect::clipped(-50, 0, 50, 10, 1920, 1080), None);
    }

    #[test]
    fn an_empty_region_means_nothing_to_present() {
        let mut region = Region::new();
        assert!(region.is_empty());
        region.add(Rect::new(5, 5, 0, 10));
        assert!(region.is_empty(), "empty rectangles are ignored");
        assert_eq!(region.take().rects().len(), 0);
        assert_eq!(region.bounds(), None);
    }

    #[test]
    fn disjoint_rectangles_stay_separate() {
        let mut region = Region::new();
        region.add(Rect::new(0, 0, 10, 20)); // caret
        region.add(Rect::new(1800, 0, 100, 24)); // clock
        assert_eq!(region.rects().len(), 2);
        assert_eq!(region.area(), 200 + 2400);
        assert_eq!(region.bounds(), Some(Rect::new(0, 0, 1900, 24)));
    }

    #[test]
    fn overlapping_and_touching_rectangles_merge() {
        let mut region = Region::new();
        region.add(Rect::new(0, 0, 100, 100));
        region.add(Rect::new(50, 50, 100, 100));
        assert_eq!(region.rects(), &[Rect::new(0, 0, 150, 150)]);
        region.add(Rect::new(150, 0, 10, 10)); // shares an edge
        assert_eq!(region.rects(), &[Rect::new(0, 0, 160, 150)]);
    }

    #[test]
    fn a_bridging_rectangle_merges_transitively() {
        let mut region = Region::new();
        region.add(Rect::new(0, 0, 10, 10));
        region.add(Rect::new(100, 0, 10, 10));
        region.add(Rect::new(200, 0, 10, 10));
        assert_eq!(region.rects().len(), 3);
        region.add(Rect::new(5, 0, 200, 10));
        assert_eq!(region.rects(), &[Rect::new(0, 0, 210, 10)]);
    }

    #[test]
    fn many_rectangles_collapse_to_their_bounds() {
        let mut region = Region::new();
        for i in 0..(Region::MAX as u32 + 1) {
            region.add(Rect::new(i * 100, i * 50, 10, 10));
        }
        assert_eq!(region.rects().len(), 1);
        assert_eq!(region.rects()[0], Rect::new(0, 0, Region::MAX as u32 * 100 + 10, Region::MAX as u32 * 50 + 10));
    }

    #[test]
    fn take_empties_the_accumulator() {
        let mut region = Region::full(1920, 1080);
        let taken = region.take();
        assert!(region.is_empty());
        assert_eq!(taken.area(), 1920 * 1080);
    }

    #[test]
    fn clip_drops_damage_outside_a_smaller_mode() {
        let mut region = Region::new();
        region.add(Rect::new(0, 0, 100, 100));
        region.add(Rect::new(3000, 2000, 100, 100));
        region.add(Rect::new(1900, 1000, 100, 200));
        region.clip(1920, 1080);
        assert_eq!(region.rects().len(), 2);
        assert!(region.rects().contains(&Rect::new(1900, 1000, 20, 80)));
    }

    #[test]
    fn contains_and_union() {
        let outer = Rect::new(0, 0, 100, 100);
        assert!(outer.contains(&Rect::new(10, 10, 20, 20)));
        assert!(!outer.contains(&Rect::new(90, 90, 20, 20)));
        assert_eq!(Rect::new(0, 0, 0, 0).union(&outer), outer);
    }
}
