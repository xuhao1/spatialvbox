//! The shared-memory channel between the UI process and `:core`.
//!
//! One anonymous shared-memory block, mapped by both processes, carries the two streams that
//! must never wait for a Binder transaction or a lock:
//!
//! * **Input, UI -> core.** A single-producer single-consumer ring of fixed-size events. The UI
//!   thread writes an event and returns; it never blocks, allocates or takes a lock. The consumer
//!   sleeps in `poll()` on an eventfd and is woken only when it has announced that it is asleep,
//!   so a burst of pointer motion costs one wake-up, not one per event.
//! * **Cursor, core -> UI.** The current pointer image and hot spot behind a sequence lock. The UI
//!   process draws the pointer itself, at the position of its own input events, so pointer motion
//!   needs no desktop redraw and no round trip through the guest.
//!
//! All state lives in the mapping; the layout is `repr(C)` with explicit offsets so it is the
//! same in both processes.

use std::sync::atomic::{fence, AtomicU32, Ordering};

pub const MAGIC: u32 = 0x5356_4243; // "SVBC"
pub const VERSION: u32 = 2;
/// Events in the ring (power of two). At 1 kHz pointer motion this is a full second of backlog.
pub const RING_CAPACITY: u32 = 1024;
pub const CURSOR_MAX: u32 = 128;
const HEADER_BYTES: usize = 256;
const EVENT_BYTES: usize = std::mem::size_of::<InputEvent>();
const RING_OFFSET: usize = HEADER_BYTES;
const CURSOR_OFFSET: usize = RING_OFFSET + RING_CAPACITY as usize * EVENT_BYTES;
/// Total size of the mapping.
pub const CHANNEL_BYTES: usize = CURSOR_OFFSET + (CURSOR_MAX * CURSOR_MAX) as usize * 4;

#[repr(u16)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum EventKind {
    /// `a` = evdev scan code (0 if unknown), `b` = Android key code, `c` = 1 down / 0 up.
    Key = 1,
    /// Absolute pointer position in desktop pixels: `a` = x, `b` = y.
    PointerAbs = 2,
    /// Relative pointer motion in desktop pixels: `a` = dx, `b` = dy.
    PointerRel = 3,
    /// `a` = Android button bit, `c` = 1 down / 0 up.
    Button = 4,
    /// High-resolution scroll, 120 units per detent: `a` = horizontal, `b` = vertical.
    Scroll = 5,
    /// A gamepad button: `a` = (pad << 16) | Linux button code (`BTN_*`), `c` = 1 down / 0 up.
    GamepadButton = 6,
    /// A gamepad axis: `a` = (pad << 16) | Linux axis code (`ABS_*`), `b` = the value in that
    /// axis' evdev range (sticks -32768..32767, triggers 0..255, hat -1..1).
    GamepadAxis = 7,
    /// A gamepad appeared (`c` = 1) or went away (`c` = 0): `a` = pad,
    /// `b` = (USB vendor << 16) | product as Android reports them.
    GamepadDevice = 8,
    /// The UI process holds (`c` = 1) or gave up (`c` = 0) Android pointer capture for the
    /// window in `flags`. While it holds it, motion arrives as [`EventKind::PointerRel`].
    PointerCapture = 9,
}

/// Packs a gamepad index and a Linux input code into the `a` field of a gamepad event.
pub const fn pad_code(pad: u32, code: u32) -> i32 {
    ((pad & 0xff) << 16 | (code & 0xffff)) as i32
}

/// Splits what [`pad_code`] packed.
pub const fn split_pad_code(a: i32) -> (u32, u32) {
    ((a as u32 >> 16) & 0xff, a as u32 & 0xffff)
}

impl EventKind {
    pub fn from_u16(value: u16) -> Option<EventKind> {
        Some(match value {
            1 => EventKind::Key,
            2 => EventKind::PointerAbs,
            3 => EventKind::PointerRel,
            4 => EventKind::Button,
            5 => EventKind::Scroll,
            6 => EventKind::GamepadButton,
            7 => EventKind::GamepadAxis,
            8 => EventKind::GamepadDevice,
            9 => EventKind::PointerCapture,
            _ => return None,
        })
    }
}

#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct InputEvent {
    pub kind: u16,
    pub flags: u16,
    pub a: i32,
    pub b: i32,
    pub c: i32,
}

impl InputEvent {
    pub fn new(kind: EventKind, a: i32, b: i32, c: i32) -> InputEvent {
        InputEvent { kind: kind as u16, flags: 0, a, b, c }
    }

    /// An event captured in the PICO window of one guest window. `flags` carries the window id;
    /// 0 is the main desktop window, which is what [`InputEvent::new`] produces.
    pub fn for_window(window: u16, kind: EventKind, a: i32, b: i32, c: i32) -> InputEvent {
        InputEvent { kind: kind as u16, flags: window, a, b, c }
    }
}

/// Header at the start of the mapping. Producer and consumer indices sit on separate cache lines.
#[repr(C)]
struct Header {
    magic: AtomicU32,
    version: AtomicU32,
    capacity: AtomicU32,
    event_bytes: AtomicU32,
    _pad0: [u32; 12],
    /// Next slot the producer writes (free running, masked on use). Written by the UI process.
    head: AtomicU32,
    /// Events dropped because the ring was full.
    dropped: AtomicU32,
    _pad1: [u32; 14],
    /// Next slot the consumer reads. Written by `:core`.
    tail: AtomicU32,
    /// 1 while the consumer is about to sleep or sleeping; the producer then signals the eventfd.
    waiting: AtomicU32,
    _pad2: [u32; 14],
    /// Cursor sequence lock: odd while `:core` is writing the cursor plane.
    cursor_seq: AtomicU32,
    cursor_width: AtomicU32,
    cursor_height: AtomicU32,
    cursor_xhot: AtomicU32,
    cursor_yhot: AtomicU32,
    /// X server cursor serial; changes when the pointer shape changes.
    cursor_serial: AtomicU32,
    /// Desktop size in pixels, for mapping window coordinates to desktop coordinates.
    desktop_width: AtomicU32,
    desktop_height: AtomicU32,
    /// Pointer lock wanted by the guest: 0 = none, otherwise the window id + 1 of the window
    /// whose client locked the pointer (a first-person game). Written by `:core`; the UI
    /// process answers by taking Android pointer capture for that window.
    pointer_lock: AtomicU32,
    /// Counts changes of `pointer_lock`, so the UI process can detect one without comparing.
    pointer_lock_serial: AtomicU32,
    _pad3: [u32; 6],
}

const _: () = assert!(std::mem::size_of::<Header>() == HEADER_BYTES);
const _: () = assert!(EVENT_BYTES == 16);
const _: () = assert!(RING_CAPACITY.is_power_of_two());

/// A view of the channel over a mapping owned by someone else (an `mmap` of the shared fd, or a
/// heap block in tests). Cloning the view does not copy the memory.
#[derive(Clone, Copy)]
pub struct Channel {
    base: *mut u8,
}

// SAFETY: every access goes through atomics or through the SPSC / seqlock protocols below.
unsafe impl Send for Channel {}
unsafe impl Sync for Channel {}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CursorImage {
    pub serial: u32,
    pub width: u32,
    pub height: u32,
    pub xhot: u32,
    pub yhot: u32,
    /// Premultiplied ARGB, one `u32` per pixel, row major (the XFixes wire format).
    pub argb: Vec<u32>,
}

impl Channel {
    /// # Safety
    /// `base` must point to at least [`CHANNEL_BYTES`] of writable, page-aligned (or otherwise
    /// 64-byte aligned) memory that stays mapped for as long as any copy of the view is used.
    pub unsafe fn from_raw(base: *mut u8) -> Channel {
        Channel { base }
    }

    fn header(&self) -> &Header {
        // SAFETY: guaranteed by `from_raw`; `Header` is all atomics and padding.
        unsafe { &*(self.base as *const Header) }
    }

    /// Initialises a fresh (zeroed) mapping. Called once by the creator, before sharing the fd.
    pub fn init(&self) {
        let header = self.header();
        header.capacity.store(RING_CAPACITY, Ordering::Relaxed);
        header.event_bytes.store(EVENT_BYTES as u32, Ordering::Relaxed);
        header.version.store(VERSION, Ordering::Relaxed);
        header.magic.store(MAGIC, Ordering::Release);
    }

    /// True when the mapping was initialised by a compatible build.
    pub fn is_valid(&self) -> bool {
        let header = self.header();
        header.magic.load(Ordering::Acquire) == MAGIC
            && header.version.load(Ordering::Relaxed) == VERSION
            && header.capacity.load(Ordering::Relaxed) == RING_CAPACITY
            && header.event_bytes.load(Ordering::Relaxed) == EVENT_BYTES as u32
    }

    fn slot(&self, index: u32) -> *mut InputEvent {
        let offset = RING_OFFSET + (index & (RING_CAPACITY - 1)) as usize * EVENT_BYTES;
        // SAFETY: the offset is inside the mapping by construction.
        unsafe { self.base.add(offset) as *mut InputEvent }
    }

    // ---- producer side (UI process, one thread) ---------------------------------------------

    /// Appends one event. Never blocks. Returns `PushResult::Wake` when the consumer is asleep
    /// and must be signalled, `Full` when the event was dropped.
    pub fn push(&self, event: InputEvent) -> PushResult {
        let header = self.header();
        let head = header.head.load(Ordering::Relaxed);
        let tail = header.tail.load(Ordering::Acquire);
        if head.wrapping_sub(tail) >= RING_CAPACITY {
            header.dropped.fetch_add(1, Ordering::Relaxed);
            return PushResult::Full;
        }
        // SAFETY: the slot at `head` is owned by the producer until `head` is published.
        unsafe { self.slot(head).write_volatile(event) };
        header.head.store(head.wrapping_add(1), Ordering::Release);
        // The consumer sets `waiting` and then re-checks the ring before it sleeps, so reading
        // the flag after publishing `head` cannot miss a sleeper (store-load on both sides).
        fence(Ordering::SeqCst);
        if header.waiting.load(Ordering::SeqCst) != 0 {
            PushResult::Wake
        } else {
            PushResult::Queued
        }
    }

    // ---- consumer side (`:core`, one thread) --------------------------------------------------

    /// Removes the oldest event, if any.
    pub fn pop(&self) -> Option<InputEvent> {
        let header = self.header();
        let tail = header.tail.load(Ordering::Relaxed);
        if tail == header.head.load(Ordering::Acquire) {
            return None;
        }
        // SAFETY: slots in [tail, head) were published by the producer and are not rewritten
        // until `tail` moves past them.
        let event = unsafe { self.slot(tail).read_volatile() };
        header.tail.store(tail.wrapping_add(1), Ordering::Release);
        Some(event)
    }

    /// Announces that the consumer is about to sleep. Returns `false` when events arrived in the
    /// meantime, in which case the consumer must not sleep (the flag is already cleared).
    pub fn prepare_wait(&self) -> bool {
        let header = self.header();
        header.waiting.store(1, Ordering::SeqCst);
        fence(Ordering::SeqCst);
        if header.tail.load(Ordering::Relaxed) != header.head.load(Ordering::SeqCst) {
            header.waiting.store(0, Ordering::SeqCst);
            return false;
        }
        true
    }

    pub fn finish_wait(&self) {
        self.header().waiting.store(0, Ordering::SeqCst);
    }

    pub fn pending(&self) -> u32 {
        let header = self.header();
        header.head.load(Ordering::Acquire).wrapping_sub(header.tail.load(Ordering::Acquire))
    }

    pub fn dropped(&self) -> u32 {
        self.header().dropped.load(Ordering::Relaxed)
    }

    // ---- desktop size --------------------------------------------------------------------------

    pub fn set_desktop_size(&self, width: u32, height: u32) {
        self.header().desktop_width.store(width, Ordering::Relaxed);
        self.header().desktop_height.store(height, Ordering::Release);
    }

    pub fn desktop_size(&self) -> (u32, u32) {
        let height = self.header().desktop_height.load(Ordering::Acquire);
        (self.header().desktop_width.load(Ordering::Relaxed), height)
    }

    // ---- pointer lock (writer: `:core`, reader: UI process) ------------------------------------

    /// Publishes which window's client wants the pointer locked (`None`: nobody).
    pub fn set_pointer_lock(&self, window: Option<u32>) {
        let header = self.header();
        let value = window.map(|window| window + 1).unwrap_or(0);
        if header.pointer_lock.swap(value, Ordering::SeqCst) != value {
            header.pointer_lock_serial.fetch_add(1, Ordering::SeqCst);
        }
    }

    /// `(serial, window)`: the serial changes whenever the answer does.
    pub fn pointer_lock(&self) -> (u32, Option<u32>) {
        let header = self.header();
        let serial = header.pointer_lock_serial.load(Ordering::SeqCst);
        (serial, header.pointer_lock.load(Ordering::SeqCst).checked_sub(1))
    }

    // ---- cursor plane (writer: `:core`, reader: UI process) ------------------------------------

    fn cursor_pixels(&self) -> *mut u32 {
        // SAFETY: inside the mapping; the offset is a multiple of four.
        unsafe { self.base.add(CURSOR_OFFSET) as *mut u32 }
    }

    /// Publishes a new pointer image. Images larger than [`CURSOR_MAX`] are cropped.
    pub fn write_cursor(&self, image: &CursorImage) {
        let header = self.header();
        let width = image.width.min(CURSOR_MAX);
        let height = image.height.min(CURSOR_MAX);
        let seq = header.cursor_seq.load(Ordering::Relaxed);
        header.cursor_seq.store(seq.wrapping_add(1), Ordering::SeqCst); // odd: write in progress
        header.cursor_width.store(width, Ordering::Relaxed);
        header.cursor_height.store(height, Ordering::Relaxed);
        header.cursor_xhot.store(image.xhot.min(width.saturating_sub(1)), Ordering::Relaxed);
        header.cursor_yhot.store(image.yhot.min(height.saturating_sub(1)), Ordering::Relaxed);
        header.cursor_serial.store(image.serial, Ordering::Relaxed);
        let pixels = self.cursor_pixels();
        for y in 0..height {
            for x in 0..width {
                let value = image.argb.get((y * image.width + x) as usize).copied().unwrap_or(0);
                // SAFETY: (y, x) < CURSOR_MAX in both dimensions.
                unsafe { pixels.add((y * CURSOR_MAX + x) as usize).write_volatile(value) };
            }
        }
        header.cursor_seq.store(seq.wrapping_add(2), Ordering::SeqCst);
    }

    /// Sequence number of the last completed cursor write (even), for cheap change detection.
    pub fn cursor_generation(&self) -> u32 {
        self.header().cursor_seq.load(Ordering::Acquire)
    }

    /// Reads the pointer image. Returns `None` when no image was published yet or when the
    /// writer kept changing it during every attempt (the caller simply tries again next frame).
    pub fn read_cursor(&self) -> Option<(u32, CursorImage)> {
        let header = self.header();
        for _ in 0..4 {
            let before = header.cursor_seq.load(Ordering::SeqCst);
            if before == 0 {
                return None;
            }
            if before & 1 == 1 {
                std::hint::spin_loop();
                continue;
            }
            let width = header.cursor_width.load(Ordering::Relaxed).min(CURSOR_MAX);
            let height = header.cursor_height.load(Ordering::Relaxed).min(CURSOR_MAX);
            let xhot = header.cursor_xhot.load(Ordering::Relaxed);
            let yhot = header.cursor_yhot.load(Ordering::Relaxed);
            let serial = header.cursor_serial.load(Ordering::Relaxed);
            let pixels = self.cursor_pixels();
            let mut argb = Vec::with_capacity((width * height) as usize);
            for y in 0..height {
                for x in 0..width {
                    // SAFETY: bounded by CURSOR_MAX above.
                    argb.push(unsafe { pixels.add((y * CURSOR_MAX + x) as usize).read_volatile() });
                }
            }
            fence(Ordering::SeqCst);
            if header.cursor_seq.load(Ordering::SeqCst) == before {
                return Some((before, CursorImage { serial, width, height, xhot, yhot, argb }));
            }
        }
        None
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PushResult {
    Queued,
    /// Queued, and the consumer is asleep: write to the eventfd.
    Wake,
    /// The ring is full; the event was dropped and counted.
    Full,
}

/// Converts a premultiplied ARGB pixel (XFixes) to straight alpha (`Bitmap.Config.ARGB_8888`
/// colour ints), so the UI toolkit does not darken translucent edges a second time.
pub fn unpremultiply(pixel: u32) -> u32 {
    let alpha = pixel >> 24;
    if alpha == 0 {
        return 0;
    }
    if alpha == 255 {
        return pixel;
    }
    let channel = |shift: u32| (((pixel >> shift) & 0xFF) * 255 + alpha / 2) / alpha;
    alpha << 24 | channel(16).min(255) << 16 | channel(8).min(255) << 8 | channel(0).min(255)
}

/// A heap-backed channel for tests and for running without a UI process.
pub struct OwnedChannel {
    block: Vec<u64>,
}

impl OwnedChannel {
    pub fn new() -> OwnedChannel {
        let owned = OwnedChannel { block: vec![0u64; CHANNEL_BYTES.div_ceil(8)] };
        owned.view().init();
        owned
    }

    pub fn view(&self) -> Channel {
        // SAFETY: the block is CHANNEL_BYTES long, 8-byte aligned and lives as long as `self`.
        unsafe { Channel::from_raw(self.block.as_ptr() as *mut u8) }
    }
}

impl Default for OwnedChannel {
    fn default() -> Self {
        OwnedChannel::new()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn layout_is_stable() {
        assert_eq!(std::mem::size_of::<Header>(), 256);
        assert_eq!(std::mem::size_of::<InputEvent>(), 16);
        assert_eq!(CHANNEL_BYTES, 256 + 1024 * 16 + 128 * 128 * 4);
        // Producer and consumer indices are on different cache lines.
        let owned = OwnedChannel::new();
        let header = owned.view().header() as *const Header as usize;
        let head = &owned.view().header().head as *const AtomicU32 as usize;
        let tail = &owned.view().header().tail as *const AtomicU32 as usize;
        assert_eq!(head - header, 64);
        assert_eq!(tail - header, 128);
    }

    #[test]
    fn a_fresh_mapping_is_invalid_until_initialised() {
        let block = vec![0u64; CHANNEL_BYTES.div_ceil(8)];
        let channel = unsafe { Channel::from_raw(block.as_ptr() as *mut u8) };
        assert!(!channel.is_valid());
        channel.init();
        assert!(channel.is_valid());
    }

    #[test]
    fn events_come_out_in_order() {
        let owned = OwnedChannel::new();
        let channel = owned.view();
        assert_eq!(channel.pop(), None);
        for i in 0..10 {
            assert_eq!(channel.push(InputEvent::new(EventKind::PointerAbs, i, i * 2, 0)), PushResult::Queued);
        }
        assert_eq!(channel.pending(), 10);
        for i in 0..10 {
            assert_eq!(channel.pop(), Some(InputEvent::new(EventKind::PointerAbs, i, i * 2, 0)));
        }
        assert_eq!(channel.pop(), None);
    }

    #[test]
    fn a_full_ring_drops_and_counts_instead_of_blocking() {
        let owned = OwnedChannel::new();
        let channel = owned.view();
        for i in 0..RING_CAPACITY as i32 {
            assert_ne!(channel.push(InputEvent::new(EventKind::Key, i, 0, 1)), PushResult::Full);
        }
        assert_eq!(channel.push(InputEvent::new(EventKind::Key, -1, 0, 1)), PushResult::Full);
        assert_eq!(channel.dropped(), 1);
        assert_eq!(channel.pop().unwrap().a, 0);
        assert_eq!(channel.push(InputEvent::new(EventKind::Key, 7, 0, 1)), PushResult::Queued);
    }

    #[test]
    fn indices_wrap_around_the_u32_range() {
        let owned = OwnedChannel::new();
        let channel = owned.view();
        channel.header().head.store(u32::MAX - 2, Ordering::Relaxed);
        channel.header().tail.store(u32::MAX - 2, Ordering::Relaxed);
        for i in 0..8 {
            channel.push(InputEvent::new(EventKind::Scroll, 0, i, 0));
        }
        for i in 0..8 {
            assert_eq!(channel.pop().unwrap().b, i);
        }
        assert_eq!(channel.pending(), 0);
    }

    #[test]
    fn the_producer_is_told_to_wake_a_sleeping_consumer() {
        let owned = OwnedChannel::new();
        let channel = owned.view();
        assert!(channel.prepare_wait(), "empty ring: the consumer may sleep");
        assert_eq!(channel.push(InputEvent::new(EventKind::Key, 30, 29, 1)), PushResult::Wake);
        channel.finish_wait();
        assert_eq!(channel.push(InputEvent::new(EventKind::Key, 30, 29, 0)), PushResult::Queued);
        // Events are pending, so the consumer must not go to sleep.
        assert!(!channel.prepare_wait());
        assert_eq!(channel.push(InputEvent::new(EventKind::Key, 31, 47, 1)), PushResult::Queued);
    }

    #[test]
    fn concurrent_producer_and_consumer_lose_nothing() {
        let owned = OwnedChannel::new();
        let channel = owned.view();
        const COUNT: i32 = 200_000;
        let consumer = std::thread::spawn(move || {
            let mut expected = 0;
            while expected < COUNT {
                match channel.pop() {
                    Some(event) => {
                        assert_eq!(event.a, expected, "events arrive in order");
                        assert_eq!(event.b, expected.wrapping_mul(31));
                        expected += 1;
                    }
                    None => std::hint::spin_loop(),
                }
            }
        });
        let mut sent = 0;
        while sent < COUNT {
            if channel.push(InputEvent::new(EventKind::PointerRel, sent, sent.wrapping_mul(31), 0)) != PushResult::Full {
                sent += 1;
            } else {
                std::thread::yield_now();
            }
        }
        consumer.join().unwrap();
        assert_eq!(channel.pending(), 0);
    }

    #[test]
    fn no_wakeup_is_lost_between_prepare_wait_and_push() {
        // The consumer "sleeps" by spinning on a flag the producer sets when told to wake it.
        use std::sync::atomic::AtomicBool;
        use std::sync::Arc;
        let owned = OwnedChannel::new();
        let channel = owned.view();
        let wake = Arc::new(AtomicBool::new(false));
        const COUNT: i32 = 20_000;
        let consumer_wake = wake.clone();
        let consumer = std::thread::spawn(move || {
            let mut received = 0;
            while received < COUNT {
                while channel.pop().is_some() {
                    received += 1;
                }
                if received >= COUNT {
                    break;
                }
                if channel.prepare_wait() {
                    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
                    while !consumer_wake.swap(false, Ordering::SeqCst) {
                        assert!(std::time::Instant::now() < deadline, "lost wake-up after {received} events");
                        std::hint::spin_loop();
                    }
                    channel.finish_wait();
                }
            }
        });
        for i in 0..COUNT {
            loop {
                match channel.push(InputEvent::new(EventKind::Button, i, 0, 1)) {
                    PushResult::Wake => {
                        wake.store(true, Ordering::SeqCst);
                        break;
                    }
                    PushResult::Queued => break,
                    PushResult::Full => std::thread::yield_now(),
                }
            }
        }
        // A final wake in case the consumer went to sleep after the last push was observed.
        wake.store(true, Ordering::SeqCst);
        consumer.join().unwrap();
    }

    #[test]
    fn cursor_round_trips_and_reports_changes() {
        let owned = OwnedChannel::new();
        let channel = owned.view();
        assert_eq!(channel.read_cursor(), None, "nothing published yet");
        let image = CursorImage { serial: 42, width: 3, height: 2, xhot: 1, yhot: 1, argb: vec![1, 2, 3, 4, 5, 6] };
        channel.write_cursor(&image);
        let (generation, read) = channel.read_cursor().unwrap();
        assert_eq!(read, image);
        assert_eq!(generation, channel.cursor_generation());
        channel.write_cursor(&CursorImage { serial: 43, ..image.clone() });
        assert_ne!(channel.cursor_generation(), generation);
        assert_eq!(channel.read_cursor().unwrap().1.serial, 43);
    }

    #[test]
    fn oversized_cursors_are_cropped_not_overflowed() {
        let owned = OwnedChannel::new();
        let channel = owned.view();
        let big = CursorImage { serial: 1, width: 200, height: 150, xhot: 199, yhot: 149, argb: vec![0xFFFF_FFFF; 200 * 150] };
        channel.write_cursor(&big);
        let (_, read) = channel.read_cursor().unwrap();
        assert_eq!((read.width, read.height), (CURSOR_MAX, CURSOR_MAX));
        assert_eq!((read.xhot, read.yhot), (CURSOR_MAX - 1, CURSOR_MAX - 1));
        assert_eq!(read.argb.len(), (CURSOR_MAX * CURSOR_MAX) as usize);
        assert!(read.argb.iter().all(|pixel| *pixel == 0xFFFF_FFFF));
    }

    #[test]
    fn a_reader_never_sees_a_torn_cursor() {
        let owned = OwnedChannel::new();
        let channel = owned.view();
        let writer = std::thread::spawn(move || {
            for serial in 1..=3000u32 {
                let argb = vec![serial; 32 * 32];
                channel.write_cursor(&CursorImage { serial, width: 32, height: 32, xhot: 0, yhot: 0, argb });
            }
        });
        let mut seen = 0;
        while !writer.is_finished() {
            if let Some((_, image)) = channel.read_cursor() {
                assert!(image.argb.iter().all(|pixel| *pixel == image.serial), "torn read at serial {}", image.serial);
                seen += 1;
            }
        }
        writer.join().unwrap();
        assert_eq!(channel.read_cursor().unwrap().1.serial, 3000);
        let _ = seen;
    }

    #[test]
    fn gamepad_events_pack_the_pad_and_the_linux_code() {
        // BTN_SOUTH (0x130) of pad 2, ABS_RZ (5) of pad 0.
        assert_eq!(split_pad_code(pad_code(2, 0x130)), (2, 0x130));
        assert_eq!(split_pad_code(pad_code(0, 5)), (0, 5));
        let owned = OwnedChannel::new();
        let channel = owned.view();
        channel.push(InputEvent::new(EventKind::GamepadAxis, pad_code(1, 0), -32768, 0));
        channel.push(InputEvent::new(EventKind::GamepadButton, pad_code(1, 0x130), 0, 1));
        channel.push(InputEvent::for_window(3, EventKind::PointerCapture, 0, 0, 1));
        let axis = channel.pop().unwrap();
        assert_eq!(EventKind::from_u16(axis.kind), Some(EventKind::GamepadAxis));
        assert_eq!((split_pad_code(axis.a), axis.b), ((1, 0), -32768));
        assert_eq!(EventKind::from_u16(channel.pop().unwrap().kind), Some(EventKind::GamepadButton));
        let capture = channel.pop().unwrap();
        assert_eq!((EventKind::from_u16(capture.kind), capture.flags, capture.c), (Some(EventKind::PointerCapture), 3, 1));
        assert_eq!(EventKind::from_u16(10), None);
    }

    #[test]
    fn a_pointer_lock_request_reaches_the_ui_with_a_serial() {
        let owned = OwnedChannel::new();
        let channel = owned.view();
        assert_eq!(channel.pointer_lock(), (0, None));
        channel.set_pointer_lock(Some(0));
        assert_eq!(channel.pointer_lock(), (1, Some(0)), "window 0 is distinguishable from no lock");
        channel.set_pointer_lock(Some(0));
        assert_eq!(channel.pointer_lock().0, 1, "an unchanged answer does not bump the serial");
        channel.set_pointer_lock(Some(4));
        assert_eq!(channel.pointer_lock(), (2, Some(4)));
        channel.set_pointer_lock(None);
        assert_eq!(channel.pointer_lock(), (3, None));
    }

    #[test]
    fn desktop_size_is_shared() {
        let owned = OwnedChannel::new();
        owned.view().set_desktop_size(2560, 1440);
        assert_eq!(owned.view().desktop_size(), (2560, 1440));
    }

    #[test]
    fn unpremultiply_restores_straight_alpha() {
        assert_eq!(unpremultiply(0), 0);
        assert_eq!(unpremultiply(0xFF12_3456), 0xFF12_3456);
        // 50 % alpha white, premultiplied: channels are 0x80.
        assert_eq!(unpremultiply(0x8080_8080), 0x80FF_FFFF);
        // 25 % alpha pure red.
        assert_eq!(unpremultiply(0x4040_0000), 0x40FF_0000);
        // Channels larger than alpha (invalid premultiplied input) saturate.
        assert_eq!(unpremultiply(0x10FF_0000), 0x10FF_0000);
    }
}
