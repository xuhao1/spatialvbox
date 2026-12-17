//! Rootless gamepad bridge: Android game controllers become Linux `evdev` gamepads in the guest
//! without `/dev/uinput`, a kernel module or root.
//!
//! ```text
//!  Android InputDevice (Bluetooth / USB pad)        UI process
//!    KeyEvent, MotionEvent axes  ──Tracker──▶  lock-free input ring (channel.rs)
//!                                                   │  GamepadButton / GamepadAxis / GamepadDevice
//!                                              :core, input thread
//!                                                   ▼
//!                                                 Hub  ── one evdev event per packet ──▶  SOCK_SEQPACKET
//!                                                                                           │
//!  guest program (SDL, Steam Input, Wine)                                                    ▼
//!    open("/dev/input/event0") ─▶ libsvbox-gamepad.so (LD_PRELOAD) returns the socket as the fd,
//!    ioctl(EVIOCG*)            ─▶ answered by the shim from the description the Hub sent,
//!    read() / poll()           ─▶ plain socket reads: `struct input_event` records.
//! ```
//!
//! The pad presents itself as a Microsoft Xbox 360 controller (045e:028e), the identity every
//! SDL build, Steam Input and Wine's `winebus` have a built-in mapping for. Everything in this
//! file is host-testable; the tests drive the Hub over real sockets.

use crate::channel::{pad_code, split_pad_code, EventKind, InputEvent};
use serde::Serialize;
use std::os::unix::io::{AsRawFd, FromRawFd, OwnedFd, RawFd};
use std::path::Path;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};

pub const MAX_PADS: usize = 4;

// Linux input codes (`linux/input-event-codes.h`).
pub const EV_SYN: u16 = 0;
pub const EV_KEY: u16 = 1;
pub const EV_ABS: u16 = 3;
pub const SYN_REPORT: u16 = 0;
pub const BTN_A: u16 = 0x130;
pub const BTN_B: u16 = 0x131;
pub const BTN_X: u16 = 0x133;
pub const BTN_Y: u16 = 0x134;
pub const BTN_TL: u16 = 0x136;
pub const BTN_TR: u16 = 0x137;
pub const BTN_SELECT: u16 = 0x13a;
pub const BTN_START: u16 = 0x13b;
pub const BTN_MODE: u16 = 0x13c;
pub const BTN_THUMBL: u16 = 0x13d;
pub const BTN_THUMBR: u16 = 0x13e;
pub const ABS_X: u16 = 0;
pub const ABS_Y: u16 = 1;
pub const ABS_Z: u16 = 2;
pub const ABS_RX: u16 = 3;
pub const ABS_RY: u16 = 4;
pub const ABS_RZ: u16 = 5;
pub const ABS_HAT0X: u16 = 16;
pub const ABS_HAT0Y: u16 = 17;

/// The buttons of the pad, in the order of the Linux `xpad` driver.
pub const BUTTONS: [u16; 11] = [BTN_A, BTN_B, BTN_X, BTN_Y, BTN_TL, BTN_TR, BTN_SELECT, BTN_START, BTN_MODE, BTN_THUMBL, BTN_THUMBR];

/// One axis of the pad: its Linux code and evdev range.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Axis {
    pub code: u16,
    pub min: i32,
    pub max: i32,
    pub fuzz: i32,
    pub flat: i32,
}

/// The axes of the pad, as `xpad` reports an Xbox 360 controller: two sticks, two analogue
/// triggers, one hat.
pub const AXES: [Axis; 8] = [
    Axis { code: ABS_X, min: -32768, max: 32767, fuzz: 16, flat: 128 },
    Axis { code: ABS_Y, min: -32768, max: 32767, fuzz: 16, flat: 128 },
    Axis { code: ABS_Z, min: 0, max: 255, fuzz: 0, flat: 0 },
    Axis { code: ABS_RX, min: -32768, max: 32767, fuzz: 16, flat: 128 },
    Axis { code: ABS_RY, min: -32768, max: 32767, fuzz: 16, flat: 128 },
    Axis { code: ABS_RZ, min: 0, max: 255, fuzz: 0, flat: 0 },
    Axis { code: ABS_HAT0X, min: -1, max: 1, fuzz: 0, flat: 0 },
    Axis { code: ABS_HAT0Y, min: -1, max: 1, fuzz: 0, flat: 0 },
];

pub const PAD_NAME: &str = "Microsoft X-Box 360 pad";
pub const BUS_USB: u16 = 3;
pub const VENDOR_MICROSOFT: u16 = 0x045e;
pub const PRODUCT_XBOX360: u16 = 0x028e;
pub const PAD_VERSION: u16 = 0x0114;

fn axis_index(code: u16) -> Option<usize> {
    AXES.iter().position(|axis| axis.code == code)
}

fn button_index(code: u16) -> Option<usize> {
    BUTTONS.iter().position(|button| *button == code)
}

// ---- Android side: what the UI process turns key and motion events into ------------------------------

/// Linux button for an `android.view.KeyEvent` key code of a gamepad, if it is a button.
pub fn button_from_android(key_code: u32) -> Option<u16> {
    Some(match key_code {
        96 => BTN_A,        // KEYCODE_BUTTON_A
        97 => BTN_B,        // KEYCODE_BUTTON_B
        99 => BTN_X,        // KEYCODE_BUTTON_X
        100 => BTN_Y,       // KEYCODE_BUTTON_Y
        102 => BTN_TL,      // KEYCODE_BUTTON_L1
        103 => BTN_TR,      // KEYCODE_BUTTON_R1
        106 => BTN_THUMBL,  // KEYCODE_BUTTON_THUMBL
        107 => BTN_THUMBR,  // KEYCODE_BUTTON_THUMBR
        108 => BTN_START,   // KEYCODE_BUTTON_START
        109 => BTN_SELECT,  // KEYCODE_BUTTON_SELECT
        // An Xbox pad's View button arrives as the Linux key BACK, which Android's key layout
        // for these pads leaves as KEYCODE_BACK. Only controller events reach this function.
        4 => BTN_SELECT,    // KEYCODE_BACK
        110 => BTN_MODE,    // KEYCODE_BUTTON_MODE (Guide)
        _ => return None,
    })
}

/// Keys of a gamepad that are axes on the Linux side: the digital form of the triggers
/// (`KEYCODE_BUTTON_L2` / `R2`, sent by pads without analogue triggers and alongside the axis
/// by others) and the D-pad keys (sent by pads that have no hat axis). Returns the axis and the
/// value a press stands for.
pub fn axis_from_android_key(key_code: u32) -> Option<(u16, i32)> {
    Some(match key_code {
        104 => (ABS_Z, 255),     // KEYCODE_BUTTON_L2
        105 => (ABS_RZ, 255),    // KEYCODE_BUTTON_R2
        19 => (ABS_HAT0Y, -1),   // KEYCODE_DPAD_UP
        20 => (ABS_HAT0Y, 1),    // KEYCODE_DPAD_DOWN
        21 => (ABS_HAT0X, -1),   // KEYCODE_DPAD_LEFT
        22 => (ABS_HAT0X, 1),    // KEYCODE_DPAD_RIGHT
        _ => return None,
    })
}

/// The eight axis values the UI process reads from one `MotionEvent`, in this order:
/// `AXIS_X`, `AXIS_Y`, `AXIS_Z`, `AXIS_RZ` (right stick), left trigger, right trigger
/// (`max(AXIS_LTRIGGER, AXIS_BRAKE)` / `max(AXIS_RTRIGGER, AXIS_GAS)`), `AXIS_HAT_X`,
/// `AXIS_HAT_Y`. Sticks and hats are -1..1, triggers 0..1.
pub const ANDROID_AXES: [u16; 8] = [ABS_X, ABS_Y, ABS_RX, ABS_RY, ABS_Z, ABS_RZ, ABS_HAT0X, ABS_HAT0Y];

/// An Android axis value in the evdev range of `code`.
pub fn quantize(code: u16, value: f32) -> i32 {
    let value = if value.is_finite() { value } else { 0.0 };
    match code {
        ABS_Z | ABS_RZ => (value.clamp(0.0, 1.0) * 255.0).round() as i32,
        ABS_HAT0X | ABS_HAT0Y => {
            if value > 0.5 {
                1
            } else if value < -0.5 {
                -1
            } else {
                0
            }
        }
        // -1.0 maps to -32768 and 1.0 to 32767, as the kernel driver reports a stick.
        _ => {
            let value = value.clamp(-1.0, 1.0);
            // The two halves have different lengths; the centre must stay exactly 0.
            if value >= 0.0 {
                (value * 32767.0).round() as i32
            } else {
                (value * 32768.0).round() as i32
            }
        }
    }
}

/// Turns the key and motion events of Android gamepads into channel events. It lives in the UI
/// process, remembers what it last sent and emits only changes, so a `MotionEvent` that moves
/// one stick costs two events, not eight.
#[derive(Default)]
pub struct Tracker {
    /// Android device id of each pad slot.
    slots: [Option<i32>; MAX_PADS],
    axes: [[i32; 8]; MAX_PADS],
    /// Axis values held by digital keys (D-pad, digital triggers), per axis.
    held: [[i32; 8]; MAX_PADS],
}

impl Tracker {
    pub fn new() -> Tracker {
        Tracker::default()
    }

    /// The slot of an Android device, assigning the first free one. `vendor_product` is
    /// reported once, with the event that announces the pad.
    fn slot(&mut self, device: i32, vendor_product: u32, out: &mut Vec<InputEvent>) -> Option<usize> {
        if let Some(slot) = self.slots.iter().position(|taken| *taken == Some(device)) {
            return Some(slot);
        }
        let slot = self.slots.iter().position(Option::is_none)?;
        self.slots[slot] = Some(device);
        self.axes[slot] = [0; 8];
        self.held[slot] = [0; 8];
        out.push(InputEvent::new(EventKind::GamepadDevice, slot as i32, vendor_product as i32, 1));
        Some(slot)
    }

    /// A key event of a gamepad. Returns false when the key is not a gamepad control (the
    /// caller then treats it as a keyboard key).
    pub fn key(&mut self, device: i32, vendor_product: u32, key_code: u32, down: bool, out: &mut Vec<InputEvent>) -> bool {
        let button = button_from_android(key_code);
        let digital = axis_from_android_key(key_code);
        if button.is_none() && digital.is_none() {
            return false;
        }
        let Some(slot) = self.slot(device, vendor_product, out) else { return true };
        if let Some(code) = button {
            out.push(InputEvent::new(EventKind::GamepadButton, pad_code(slot as u32, code as u32), 0, down as i32));
        }
        if let Some((code, value)) = digital {
            let index = axis_index(code).unwrap();
            // Releasing "left" while "right" is held must not centre the hat: only clear what
            // this key set.
            if down {
                self.held[slot][index] = value;
            } else if self.held[slot][index] == value {
                self.held[slot][index] = 0;
            }
            self.emit_axis(slot, index, self.held[slot][index], out);
        }
        true
    }

    /// The axis values of one `MotionEvent`, in the order of [`ANDROID_AXES`].
    pub fn axes(&mut self, device: i32, vendor_product: u32, values: &[f32; 8], out: &mut Vec<InputEvent>) {
        let Some(slot) = self.slot(device, vendor_product, out) else { return };
        for (position, code) in ANDROID_AXES.iter().enumerate() {
            let index = axis_index(*code).unwrap();
            let mut value = quantize(*code, values[position]);
            // A key holding the axis wins over a resting analogue value (pads that send both).
            if value == 0 && self.held[slot][index] != 0 {
                value = self.held[slot][index];
            }
            self.emit_axis(slot, index, value, out);
        }
    }

    fn emit_axis(&mut self, slot: usize, index: usize, value: i32, out: &mut Vec<InputEvent>) {
        if self.axes[slot][index] != value {
            self.axes[slot][index] = value;
            out.push(InputEvent::new(EventKind::GamepadAxis, pad_code(slot as u32, AXES[index].code as u32), value, 0));
        }
    }

    /// The Android device went away.
    pub fn removed(&mut self, device: i32, out: &mut Vec<InputEvent>) {
        if let Some(slot) = self.slots.iter().position(|taken| *taken == Some(device)) {
            self.slots[slot] = None;
            out.push(InputEvent::new(EventKind::GamepadDevice, slot as i32, 0, 0));
        }
    }
}

// ---- core side: pad state and the socket protocol ---------------------------------------------------

/// State of one virtual pad.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct PadState {
    /// An Android controller is assigned to this slot.
    pub connected: bool,
    /// What Android reports for it, for diagnostics (the guest always sees 045e:028e).
    pub android_vendor_product: u32,
    pub buttons: [bool; 11],
    pub axes: [i32; 8],
}

pub const HELLO_MAGIC: u32 = 0x5047_5653; // "SVGP"
pub const REPLY_MAGIC: u32 = 0x4447_5653; // "SVGD"
pub const PROTOCOL_VERSION: u32 = 1;
/// The connection becomes the event stream of the pad.
pub const KIND_EVENTS: u32 = 1;
/// The connection gets the description with the current state and is closed.
pub const KIND_SNAPSHOT: u32 = 2;
pub const HELLO_BYTES: usize = 20;
pub const KEY_BYTES: usize = 96; // KEY_CNT (0x300) bits
pub const REPLY_BYTES: usize = 4 + 4 + 4 + 8 + 80 + KEY_BYTES + 8 + 8 * 28 + KEY_BYTES;

/// What a guest shim sends first.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Hello {
    pub kind: u32,
    /// `sizeof(struct input_event)` in the client's ABI: 24 (64-bit) or 16 (i386).
    pub event_bytes: u32,
    pub pad: u32,
}

impl Hello {
    pub fn encode(&self) -> [u8; HELLO_BYTES] {
        let mut out = [0u8; HELLO_BYTES];
        for (index, value) in [HELLO_MAGIC, PROTOCOL_VERSION, self.kind, self.event_bytes, self.pad].iter().enumerate() {
            out[index * 4..index * 4 + 4].copy_from_slice(&value.to_le_bytes());
        }
        out
    }

    pub fn decode(bytes: &[u8]) -> Result<Hello, String> {
        if bytes.len() != HELLO_BYTES {
            return Err(format!("hello of {} bytes", bytes.len()));
        }
        let word = |index: usize| u32::from_le_bytes(bytes[index * 4..index * 4 + 4].try_into().unwrap());
        if word(0) != HELLO_MAGIC || word(1) != PROTOCOL_VERSION {
            return Err("not a gamepad client of this version".into());
        }
        let hello = Hello { kind: word(2), event_bytes: word(3), pad: word(4) };
        if !matches!(hello.kind, KIND_EVENTS | KIND_SNAPSHOT) || !matches!(hello.event_bytes, 16 | 24) || hello.pad as usize >= MAX_PADS {
            return Err(format!("unsupported request {hello:?}"));
        }
        Ok(hello)
    }
}

fn set_bit(bits: &mut [u8], bit: u16) {
    bits[bit as usize / 8] |= 1 << (bit % 8);
}

/// The description of a pad with its current state: everything the shim needs to answer the
/// `EVIOCG*` ioctls of an evdev device.
pub fn encode_reply(state: &PadState) -> [u8; REPLY_BYTES] {
    let mut out = [0u8; REPLY_BYTES];
    let mut at = 0;
    let mut put = |bytes: &[u8], at: &mut usize| {
        out[*at..*at + bytes.len()].copy_from_slice(bytes);
        *at += bytes.len();
    };
    put(&REPLY_MAGIC.to_le_bytes(), &mut at);
    put(&PROTOCOL_VERSION.to_le_bytes(), &mut at);
    put(&(state.connected as u32).to_le_bytes(), &mut at);
    for id in [BUS_USB, VENDOR_MICROSOFT, PRODUCT_XBOX360, PAD_VERSION] {
        put(&id.to_le_bytes(), &mut at);
    }
    let mut name = [0u8; 80];
    name[..PAD_NAME.len()].copy_from_slice(PAD_NAME.as_bytes());
    put(&name, &mut at);
    let mut keys = [0u8; KEY_BYTES];
    for button in BUTTONS {
        set_bit(&mut keys, button);
    }
    put(&keys, &mut at);
    let mut abs = [0u8; 8];
    for axis in AXES {
        set_bit(&mut abs, axis.code);
    }
    put(&abs, &mut at);
    for (index, axis) in AXES.iter().enumerate() {
        for value in [axis.code as i32, state.axes[index], axis.min, axis.max, axis.fuzz, axis.flat, 0] {
            put(&value.to_le_bytes(), &mut at);
        }
    }
    let mut pressed = [0u8; KEY_BYTES];
    for (index, button) in BUTTONS.iter().enumerate() {
        if state.buttons[index] {
            set_bit(&mut pressed, *button);
        }
    }
    put(&pressed, &mut at);
    debug_assert_eq!(at, REPLY_BYTES);
    out
}

/// One `struct input_event` in the client's ABI. The 64-bit layout has two 8-byte time fields,
/// the i386 one two 4-byte fields; type, code and value are the same.
pub fn encode_event(event_bytes: u32, micros: u64, kind: u16, code: u16, value: i32) -> Vec<u8> {
    let (seconds, remainder) = (micros / 1_000_000, micros % 1_000_000);
    let mut out = Vec::with_capacity(event_bytes as usize);
    if event_bytes == 16 {
        out.extend_from_slice(&(seconds as u32).to_le_bytes());
        out.extend_from_slice(&(remainder as u32).to_le_bytes());
    } else {
        out.extend_from_slice(&seconds.to_le_bytes());
        out.extend_from_slice(&remainder.to_le_bytes());
    }
    out.extend_from_slice(&kind.to_le_bytes());
    out.extend_from_slice(&code.to_le_bytes());
    out.extend_from_slice(&value.to_le_bytes());
    out
}

#[derive(Clone, Debug, Default, Serialize)]
pub struct Stats {
    pub state: &'static str,
    pub socket: String,
    /// Pads an Android controller is assigned to.
    pub pads: u32,
    /// Guest programs that hold a pad open right now.
    pub clients: u32,
    pub clients_total: u64,
    pub snapshots: u64,
    /// Channel events applied, and evdev events delivered to clients.
    pub events_in: u64,
    pub events_out: u64,
    /// Events not delivered because a client did not read.
    pub dropped: u64,
    pub last_error: String,
}

struct Client {
    fd: OwnedFd,
    pad: usize,
    event_bytes: u32,
}

/// The pads and the guest programs attached to them.
pub struct Hub {
    pads: Mutex<[PadState; MAX_PADS]>,
    clients: Mutex<Vec<Client>>,
    stats: Mutex<Stats>,
    events_in: AtomicU64,
    events_out: AtomicU64,
    dropped: AtomicU64,
    started: std::time::Instant,
}

impl Default for Hub {
    fn default() -> Self {
        Hub::new()
    }
}

impl Hub {
    pub fn new() -> Hub {
        Hub {
            pads: Mutex::new([PadState::default(); MAX_PADS]),
            clients: Mutex::new(Vec::new()),
            stats: Mutex::new(Stats { state: "Off", ..Stats::default() }),
            events_in: AtomicU64::new(0),
            events_out: AtomicU64::new(0),
            dropped: AtomicU64::new(0),
            started: std::time::Instant::now(),
        }
    }

    pub fn pad(&self, index: usize) -> PadState {
        self.pads.lock().unwrap()[index.min(MAX_PADS - 1)]
    }

    pub fn stats(&self) -> Stats {
        let mut stats = self.stats.lock().unwrap().clone();
        stats.pads = self.pads.lock().unwrap().iter().filter(|pad| pad.connected).count() as u32;
        stats.clients = self.clients.lock().unwrap().len() as u32;
        stats.events_in = self.events_in.load(Ordering::Relaxed);
        stats.events_out = self.events_out.load(Ordering::Relaxed);
        stats.dropped = self.dropped.load(Ordering::Relaxed);
        stats
    }

    /// Applies gamepad events from the input channel. Returns the indices of the pads whose
    /// connection state changed (the caller keeps the `/dev/input` placeholders in step).
    pub fn apply(&self, events: &[InputEvent]) -> Vec<usize> {
        let mut changed_pads = Vec::new();
        // (pad, type, code, value) to deliver, with a SYN_REPORT after each pad's changes.
        let mut out: Vec<(usize, u16, u16, i32)> = Vec::new();
        {
            let mut pads = self.pads.lock().unwrap();
            for event in events {
                match EventKind::from_u16(event.kind) {
                    Some(EventKind::GamepadDevice) => {
                        let index = event.a as usize;
                        if index >= MAX_PADS {
                            continue;
                        }
                        let connected = event.c != 0;
                        if pads[index].connected != connected {
                            changed_pads.push(index);
                        }
                        // A pad that goes away lets go of everything it held.
                        let previous = pads[index];
                        pads[index] = PadState { connected, android_vendor_product: if connected { event.b as u32 } else { 0 }, ..PadState::default() };
                        if !connected {
                            for (button, held) in previous.buttons.iter().enumerate() {
                                if *held {
                                    out.push((index, EV_KEY, BUTTONS[button], 0));
                                }
                            }
                            for (axis, value) in previous.axes.iter().enumerate() {
                                if *value != 0 {
                                    out.push((index, EV_ABS, AXES[axis].code, 0));
                                }
                            }
                        }
                    }
                    Some(EventKind::GamepadButton) => {
                        let (pad, code) = split_pad_code(event.a);
                        let (Some(button), true) = (button_index(code as u16), (pad as usize) < MAX_PADS) else { continue };
                        let down = event.c != 0;
                        if pads[pad as usize].buttons[button] != down {
                            pads[pad as usize].buttons[button] = down;
                            out.push((pad as usize, EV_KEY, code as u16, down as i32));
                        }
                    }
                    Some(EventKind::GamepadAxis) => {
                        let (pad, code) = split_pad_code(event.a);
                        let (Some(axis), true) = (axis_index(code as u16), (pad as usize) < MAX_PADS) else { continue };
                        let value = event.b.clamp(AXES[axis].min, AXES[axis].max);
                        if pads[pad as usize].axes[axis] != value {
                            pads[pad as usize].axes[axis] = value;
                            out.push((pad as usize, EV_ABS, code as u16, value));
                        }
                    }
                    _ => continue,
                }
                self.events_in.fetch_add(1, Ordering::Relaxed);
            }
        }
        if !out.is_empty() {
            self.deliver(&out);
        }
        changed_pads
    }

    fn deliver(&self, out: &[(usize, u16, u16, i32)]) {
        let micros = self.started.elapsed().as_micros() as u64;
        let mut clients = self.clients.lock().unwrap();
        let mut dead: Vec<usize> = Vec::new();
        for (index, client) in clients.iter().enumerate() {
            let mine: Vec<&(usize, u16, u16, i32)> = out.iter().filter(|(pad, ..)| *pad == client.pad).collect();
            if mine.is_empty() {
                continue;
            }
            let mut records: Vec<Vec<u8>> = mine.iter().map(|(_, kind, code, value)| encode_event(client.event_bytes, micros, *kind, *code, *value)).collect();
            records.push(encode_event(client.event_bytes, micros, EV_SYN, SYN_REPORT, 0));
            for record in records {
                // One event per packet: a reader that asks for a single event gets exactly one
                // and loses nothing. Never block the input thread on a client that does not read.
                // SAFETY: sending from a valid buffer on a descriptor this client owns.
                let sent = unsafe { libc::send(client.fd.as_raw_fd(), record.as_ptr() as *const libc::c_void, record.len(), libc::MSG_DONTWAIT | NO_SIGNAL) };
                if sent == record.len() as isize {
                    self.events_out.fetch_add(1, Ordering::Relaxed);
                } else {
                    let error = std::io::Error::last_os_error();
                    if sent < 0 && error.kind() != std::io::ErrorKind::WouldBlock {
                        dead.push(index);
                        break;
                    }
                    self.dropped.fetch_add(1, Ordering::Relaxed);
                }
            }
        }
        for index in dead.into_iter().rev() {
            clients.remove(index);
        }
    }

    /// Handles one accepted connection: reads the hello, answers with the description and,
    /// for an event stream, keeps the connection as a client of the pad.
    pub fn accept(&self, fd: OwnedFd) -> Result<Hello, String> {
        let mut bytes = [0u8; HELLO_BYTES];
        let mut wait = libc::pollfd { fd: fd.as_raw_fd(), events: libc::POLLIN, revents: 0 };
        // SAFETY: one valid pollfd; then a bounded read into a local buffer.
        let read = unsafe {
            libc::poll(&mut wait, 1, 2_000);
            libc::recv(fd.as_raw_fd(), bytes.as_mut_ptr() as *mut libc::c_void, bytes.len(), libc::MSG_DONTWAIT)
        };
        if read != HELLO_BYTES as isize {
            return Err("the client sent no hello".into());
        }
        let hello = Hello::decode(&bytes)?;
        let mut state = self.pad(hello.pad as usize);
        // Pad 0 exists for as long as the bridge is on, so a game that starts before the
        // controller is switched on still finds a pad; the others exist while connected.
        state.connected = state.connected || hello.pad == 0;
        let reply = encode_reply(&state);
        // SAFETY: sending from a local buffer.
        let sent = unsafe { libc::send(fd.as_raw_fd(), reply.as_ptr() as *const libc::c_void, reply.len(), NO_SIGNAL) };
        if sent != reply.len() as isize {
            return Err(format!("cannot send the description: {}", std::io::Error::last_os_error()));
        }
        let mut stats = self.stats.lock().unwrap();
        match hello.kind {
            KIND_EVENTS if state.connected => {
                stats.clients_total += 1;
                drop(stats);
                self.clients.lock().unwrap().push(Client { fd, pad: hello.pad as usize, event_bytes: hello.event_bytes });
            }
            _ => stats.snapshots += 1,
        }
        Ok(hello)
    }

    /// Forgets clients whose program closed the pad.
    pub fn reap(&self) {
        self.clients.lock().unwrap().retain(|client| {
            let mut poll = libc::pollfd { fd: client.fd.as_raw_fd(), events: 0, revents: 0 };
            // SAFETY: one valid pollfd, no waiting.
            unsafe { libc::poll(&mut poll, 1, 0) };
            poll.revents & (libc::POLLHUP | libc::POLLERR | libc::POLLNVAL) == 0
        });
    }

    fn set_state(&self, state: &'static str, socket: &Path, error: &str) {
        let mut stats = self.stats.lock().unwrap();
        stats.state = state;
        stats.socket = socket.to_string_lossy().into_owned();
        stats.last_error = error.to_string();
    }

    /// Listens on `socket` until `stop` is set: accepts guest programs of this uid only.
    pub fn serve(self: &Arc<Self>, socket: &Path, stop: &AtomicBool) {
        let listener = match listen(socket) {
            Ok(listener) => listener,
            Err(error) => {
                self.set_state("Error", socket, &error);
                return;
            }
        };
        self.set_state("Listening", socket, "");
        // SAFETY: getuid cannot fail.
        let own_uid = unsafe { libc::getuid() };
        while !stop.load(Ordering::SeqCst) {
            let mut poll = libc::pollfd { fd: listener.as_raw_fd(), events: libc::POLLIN, revents: 0 };
            // SAFETY: one valid pollfd; accept on a listening socket this function owns.
            let fd = unsafe {
                libc::poll(&mut poll, 1, 500);
                let fd = libc::accept(listener.as_raw_fd(), std::ptr::null_mut(), std::ptr::null_mut());
                if fd >= 0 {
                    libc::fcntl(fd, libc::F_SETFD, libc::FD_CLOEXEC);
                    // The listener is non-blocking; a pad's stream must not inherit that.
                    libc::fcntl(fd, libc::F_SETFL, libc::fcntl(fd, libc::F_GETFL) & !libc::O_NONBLOCK);
                }
                fd
            };
            self.reap();
            if fd < 0 {
                continue;
            }
            // SAFETY: `fd` was just returned by accept4 and is owned from here on.
            let fd = unsafe { OwnedFd::from_raw_fd(fd) };
            if peer_uid(fd.as_raw_fd()) != Some(own_uid) {
                continue;
            }
            if let Err(error) = self.accept(fd) {
                self.stats.lock().unwrap().last_error = error;
            }
        }
        self.clients.lock().unwrap().clear();
        let _ = std::fs::remove_file(socket);
        self.set_state("Off", socket, "");
    }
}

fn peer_uid(fd: RawFd) -> Option<u32> {
    #[cfg(any(target_os = "linux", target_os = "android"))]
    // SAFETY: getsockopt fills a ucred of the size passed.
    unsafe {
        let mut cred: libc::ucred = std::mem::zeroed();
        let mut len = std::mem::size_of::<libc::ucred>() as libc::socklen_t;
        (libc::getsockopt(fd, libc::SOL_SOCKET, libc::SO_PEERCRED, &mut cred as *mut _ as *mut libc::c_void, &mut len) == 0).then_some(cred.uid)
    }
    #[cfg(not(any(target_os = "linux", target_os = "android")))]
    {
        let _ = fd;
        // SAFETY: getuid cannot fail.
        Some(unsafe { libc::getuid() })
    }
}

/// Writing to a client that went away must return an error, not raise SIGPIPE.
#[cfg(any(target_os = "linux", target_os = "android"))]
const NO_SIGNAL: libc::c_int = libc::MSG_NOSIGNAL;
#[cfg(not(any(target_os = "linux", target_os = "android")))]
const NO_SIGNAL: libc::c_int = 0;

/// The socket type of the bridge. Linux has `SOCK_SEQPACKET` for Unix sockets (one event per
/// packet, connection oriented); the development host's tests use what that system offers.
#[cfg(any(target_os = "linux", target_os = "android"))]
pub const SOCKET_TYPE: libc::c_int = libc::SOCK_SEQPACKET;
#[cfg(not(any(target_os = "linux", target_os = "android")))]
pub const SOCKET_TYPE: libc::c_int = libc::SOCK_STREAM;

fn sockaddr(path: &Path) -> Result<(libc::sockaddr_un, libc::socklen_t), String> {
    use std::os::unix::ffi::OsStrExt;
    let bytes = path.as_os_str().as_bytes();
    // SAFETY: an all-zero sockaddr_un is valid.
    let mut addr: libc::sockaddr_un = unsafe { std::mem::zeroed() };
    if bytes.len() >= addr.sun_path.len() {
        return Err(format!("socket path of {} bytes is too long", bytes.len()));
    }
    addr.sun_family = libc::AF_UNIX as libc::sa_family_t;
    for (index, byte) in bytes.iter().enumerate() {
        addr.sun_path[index] = *byte as libc::c_char;
    }
    Ok((addr, std::mem::size_of::<libc::sockaddr_un>() as libc::socklen_t))
}

/// A listening socket at `path`, readable and writable by the owner only.
pub fn listen(path: &Path) -> Result<OwnedFd, String> {
    let _ = std::fs::remove_file(path);
    let (addr, len) = sockaddr(path)?;
    // SAFETY: plain socket calls; every result is checked and the descriptor is owned.
    unsafe {
        let fd = libc::socket(libc::AF_UNIX, SOCKET_TYPE, 0);
        if fd < 0 {
            return Err(format!("socket: {}", std::io::Error::last_os_error()));
        }
        let fd = OwnedFd::from_raw_fd(fd);
        libc::fcntl(fd.as_raw_fd(), libc::F_SETFD, libc::FD_CLOEXEC);
        if libc::bind(fd.as_raw_fd(), &addr as *const _ as *const libc::sockaddr, len) != 0 {
            return Err(format!("bind {}: {}", path.display(), std::io::Error::last_os_error()));
        }
        use std::os::unix::fs::PermissionsExt;
        let _ = std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o600));
        if libc::listen(fd.as_raw_fd(), 8) != 0 {
            return Err(format!("listen: {}", std::io::Error::last_os_error()));
        }
        libc::fcntl(fd.as_raw_fd(), libc::F_SETFL, libc::fcntl(fd.as_raw_fd(), libc::F_GETFL) | libc::O_NONBLOCK);
        Ok(fd)
    }
}

/// Connects as a guest shim would (used by the tests and by diagnostics).
pub fn connect(path: &Path) -> Result<OwnedFd, String> {
    let (addr, len) = sockaddr(path)?;
    // SAFETY: plain socket calls; the descriptor is owned by the returned value.
    unsafe {
        let fd = libc::socket(libc::AF_UNIX, SOCKET_TYPE, 0);
        if fd < 0 {
            return Err(format!("socket: {}", std::io::Error::last_os_error()));
        }
        let fd = OwnedFd::from_raw_fd(fd);
        if libc::connect(fd.as_raw_fd(), &addr as *const _ as *const libc::sockaddr, len) != 0 {
            return Err(format!("connect {}: {}", path.display(), std::io::Error::last_os_error()));
        }
        Ok(fd)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const XBOX: u32 = (0x045e << 16) | 0x02fd; // an Xbox One S pad over Bluetooth, as Android reports it

    fn recv(fd: &OwnedFd, len: usize, timeout_ms: i32) -> Option<Vec<u8>> {
        let mut poll = libc::pollfd { fd: fd.as_raw_fd(), events: libc::POLLIN, revents: 0 };
        let mut bytes = vec![0u8; len];
        // SAFETY: one valid pollfd; a bounded read into a local buffer.
        let read = unsafe {
            if libc::poll(&mut poll, 1, timeout_ms) <= 0 {
                return None;
            }
            libc::recv(fd.as_raw_fd(), bytes.as_mut_ptr() as *mut libc::c_void, len, 0)
        };
        (read == len as isize).then_some(bytes)
    }

    fn send(fd: &OwnedFd, bytes: &[u8]) {
        // SAFETY: sending from a valid slice.
        unsafe { libc::send(fd.as_raw_fd(), bytes.as_ptr() as *const libc::c_void, bytes.len(), 0) };
    }

    /// (type, code, value) of a 24-byte `struct input_event`.
    fn decode64(bytes: &[u8]) -> (u16, u16, i32) {
        (u16::from_le_bytes([bytes[16], bytes[17]]), u16::from_le_bytes([bytes[18], bytes[19]]), i32::from_le_bytes(bytes[20..24].try_into().unwrap()))
    }

    #[test]
    fn android_keys_map_to_the_xpad_layout() {
        assert_eq!(button_from_android(96), Some(BTN_A));
        assert_eq!(button_from_android(97), Some(BTN_B));
        assert_eq!(button_from_android(99), Some(BTN_X));
        assert_eq!(button_from_android(100), Some(BTN_Y));
        assert_eq!(button_from_android(102), Some(BTN_TL));
        assert_eq!(button_from_android(103), Some(BTN_TR));
        assert_eq!(button_from_android(106), Some(BTN_THUMBL));
        assert_eq!(button_from_android(107), Some(BTN_THUMBR));
        assert_eq!(button_from_android(108), Some(BTN_START));
        assert_eq!(button_from_android(109), Some(BTN_SELECT));
        assert_eq!(button_from_android(4), Some(BTN_SELECT), "the View button of an Xbox pad");
        assert_eq!(button_from_android(110), Some(BTN_MODE));
        // L2 / R2 and the D-pad are axes on an Xbox pad.
        assert_eq!(button_from_android(104), None);
        assert_eq!(axis_from_android_key(104), Some((ABS_Z, 255)));
        assert_eq!(axis_from_android_key(105), Some((ABS_RZ, 255)));
        assert_eq!(axis_from_android_key(19), Some((ABS_HAT0Y, -1)));
        assert_eq!(axis_from_android_key(22), Some((ABS_HAT0X, 1)));
        // A keyboard key is neither.
        assert_eq!((button_from_android(29), axis_from_android_key(29)), (None, None));
        // Every button and axis the pad announces is distinct.
        let mut codes: Vec<u16> = BUTTONS.to_vec();
        codes.dedup();
        assert_eq!(codes.len(), 11);
        assert_eq!(AXES.iter().map(|axis| axis.code).collect::<std::collections::BTreeSet<_>>().len(), 8);
    }

    #[test]
    fn axis_values_cover_the_evdev_range_exactly() {
        assert_eq!(quantize(ABS_X, -1.0), -32768);
        assert_eq!(quantize(ABS_X, 1.0), 32767);
        assert_eq!(quantize(ABS_X, 0.0), 0);
        assert_eq!(quantize(ABS_RY, 0.5), 16384);
        assert_eq!(quantize(ABS_RY, -0.5), -16384);
        assert_eq!(quantize(ABS_X, 7.0), 32767, "out of range input saturates");
        assert_eq!(quantize(ABS_X, f32::NAN), 0);
        assert_eq!(quantize(ABS_Z, 0.0), 0);
        assert_eq!(quantize(ABS_Z, 1.0), 255);
        assert_eq!(quantize(ABS_RZ, 0.5), 128);
        assert_eq!(quantize(ABS_Z, -0.3), 0);
        assert_eq!((quantize(ABS_HAT0X, -1.0), quantize(ABS_HAT0X, 0.0), quantize(ABS_HAT0Y, 1.0)), (-1, 0, 1));
    }

    #[test]
    fn the_tracker_announces_a_pad_once_and_sends_only_changes() {
        let mut tracker = Tracker::new();
        let mut out = Vec::new();
        assert!(tracker.key(7, XBOX, 96, true, &mut out));
        assert_eq!(out.len(), 2);
        assert_eq!((EventKind::from_u16(out[0].kind), out[0].a, out[0].b as u32, out[0].c), (Some(EventKind::GamepadDevice), 0, XBOX, 1));
        assert_eq!((EventKind::from_u16(out[1].kind), split_pad_code(out[1].a), out[1].c), (Some(EventKind::GamepadButton), (0, BTN_A as u32), 1));

        // One MotionEvent that only moves the left stick: two events, not eight.
        out.clear();
        tracker.axes(7, XBOX, &[0.5, -1.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0], &mut out);
        assert_eq!(out.iter().map(|event| (split_pad_code(event.a).1 as u16, event.b)).collect::<Vec<_>>(), [(ABS_X, 16384), (ABS_Y, -32768)]);
        // The same values again: nothing.
        out.clear();
        tracker.axes(7, XBOX, &[0.5, -1.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0], &mut out);
        assert!(out.is_empty());
        // Right stick, both triggers and the hat.
        tracker.axes(7, XBOX, &[0.5, -1.0, 1.0, -0.25, 1.0, 0.5, -1.0, 1.0], &mut out);
        assert_eq!(
            out.iter().map(|event| (split_pad_code(event.a).1 as u16, event.b)).collect::<Vec<_>>(),
            [(ABS_RX, 32767), (ABS_RY, -8192), (ABS_Z, 255), (ABS_RZ, 128), (ABS_HAT0X, -1), (ABS_HAT0Y, 1)]
        );
        // A keyboard key is not consumed.
        out.clear();
        assert!(!tracker.key(7, XBOX, 29, true, &mut out));
        assert!(out.is_empty());
    }

    #[test]
    fn digital_triggers_and_dpad_keys_become_axes() {
        let mut tracker = Tracker::new();
        let mut out = Vec::new();
        tracker.key(3, XBOX, 104, true, &mut out); // L2 as a key
        tracker.key(3, XBOX, 21, true, &mut out); // D-pad left
        let axes: Vec<(u16, i32)> = out.iter().filter(|event| event.kind == EventKind::GamepadAxis as u16).map(|event| (split_pad_code(event.a).1 as u16, event.b)).collect();
        assert_eq!(axes, [(ABS_Z, 255), (ABS_HAT0X, -1)]);
        // Right pressed while left is held, then left released: the hat stays right.
        out.clear();
        tracker.key(3, XBOX, 22, true, &mut out);
        tracker.key(3, XBOX, 21, false, &mut out);
        assert_eq!(out.iter().map(|event| event.b).collect::<Vec<_>>(), [1]);
        // A motion event with a resting hat does not cancel the held key.
        out.clear();
        tracker.axes(3, XBOX, &[0.0; 8], &mut out);
        assert!(out.iter().all(|event| split_pad_code(event.a).1 as u16 != ABS_HAT0X), "{out:?}");
        out.clear();
        tracker.key(3, XBOX, 22, false, &mut out);
        tracker.key(3, XBOX, 104, false, &mut out);
        assert_eq!(out.iter().map(|event| (split_pad_code(event.a).1 as u16, event.b)).collect::<Vec<_>>(), [(ABS_HAT0X, 0), (ABS_Z, 0)]);
    }

    #[test]
    fn pads_get_their_own_slots_and_free_them_when_removed() {
        let mut tracker = Tracker::new();
        let mut out = Vec::new();
        for device in [10, 11, 12, 13, 14] {
            tracker.key(device, XBOX, 96, true, &mut out);
        }
        let announced: Vec<i32> = out.iter().filter(|event| event.kind == EventKind::GamepadDevice as u16).map(|event| event.a).collect();
        assert_eq!(announced, [0, 1, 2, 3], "a fifth pad has no slot and is ignored");
        out.clear();
        tracker.removed(11, &mut out);
        assert_eq!((out[0].a, out[0].c), (1, 0));
        out.clear();
        tracker.key(14, XBOX, 96, true, &mut out);
        assert_eq!(out[0].a, 1, "the freed slot is reused");
    }

    #[test]
    fn the_hello_and_the_description_round_trip() {
        let hello = Hello { kind: KIND_EVENTS, event_bytes: 24, pad: 2 };
        assert_eq!(Hello::decode(&hello.encode()), Ok(hello));
        assert!(Hello::decode(&[0u8; HELLO_BYTES]).is_err());
        assert!(Hello::decode(&Hello { event_bytes: 20, ..hello }.encode()).is_err(), "no ABI has 20-byte events");
        assert!(Hello::decode(&Hello { pad: 4, ..hello }.encode()).is_err());
        assert!(Hello::decode(&hello.encode()[..12]).is_err());

        let mut state = PadState { connected: true, ..PadState::default() };
        state.buttons[0] = true; // A
        state.axes[2] = 200; // left trigger
        let reply = encode_reply(&state);
        assert_eq!(reply.len(), REPLY_BYTES);
        assert_eq!(REPLY_BYTES, 524);
        let word = |at: usize| u32::from_le_bytes(reply[at..at + 4].try_into().unwrap());
        assert_eq!((word(0), word(4), word(8)), (REPLY_MAGIC, PROTOCOL_VERSION, 1));
        let id: Vec<u16> = (0..4).map(|index| u16::from_le_bytes([reply[12 + index * 2], reply[13 + index * 2]])).collect();
        assert_eq!(id, [3, 0x045e, 0x028e, 0x0114]);
        assert!(reply[20..100].starts_with(PAD_NAME.as_bytes()) && reply[20 + PAD_NAME.len()] == 0);
        let keys = &reply[100..196];
        let has = |bits: &[u8], bit: u16| bits[bit as usize / 8] & (1 << (bit % 8)) != 0;
        assert!(BUTTONS.iter().all(|button| has(keys, *button)));
        assert_eq!(keys.iter().map(|byte| byte.count_ones()).sum::<u32>(), 11);
        let abs = &reply[196..204];
        assert!(AXES.iter().all(|axis| has(abs, axis.code)));
        // ABS_Z: code, value, min, max.
        let info = &reply[204 + 2 * 28..204 + 3 * 28];
        let field = |index: usize| i32::from_le_bytes(info[index * 4..index * 4 + 4].try_into().unwrap());
        assert_eq!((field(0), field(1), field(2), field(3)), (ABS_Z as i32, 200, 0, 255));
        let pressed = &reply[204 + 224..];
        assert!(has(pressed, BTN_A) && !has(pressed, BTN_B));
    }

    #[test]
    fn events_are_encoded_for_64_bit_and_i386_clients() {
        let wide = encode_event(24, 3_250_000, EV_ABS, ABS_RX, -12345);
        assert_eq!(wide.len(), 24);
        assert_eq!(u64::from_le_bytes(wide[0..8].try_into().unwrap()), 3);
        assert_eq!(u64::from_le_bytes(wide[8..16].try_into().unwrap()), 250_000);
        assert_eq!(decode64(&wide), (EV_ABS, ABS_RX, -12345));
        let narrow = encode_event(16, 3_250_000, EV_KEY, BTN_START, 1);
        assert_eq!(narrow.len(), 16);
        assert_eq!(u32::from_le_bytes(narrow[0..4].try_into().unwrap()), 3);
        assert_eq!(u32::from_le_bytes(narrow[4..8].try_into().unwrap()), 250_000);
        assert_eq!((u16::from_le_bytes([narrow[8], narrow[9]]), u16::from_le_bytes([narrow[10], narrow[11]]), i32::from_le_bytes(narrow[12..16].try_into().unwrap())), (EV_KEY, BTN_START, 1));
    }

    #[test]
    fn a_guest_program_receives_what_the_pad_does_over_the_socket() {
        let dir = std::env::temp_dir().join(format!("svbox-pad-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let socket = dir.join("gamepad.sock");
        let hub = Arc::new(Hub::new());
        let stop = Arc::new(AtomicBool::new(false));
        let server = {
            let (hub, stop, socket) = (hub.clone(), stop.clone(), socket.clone());
            std::thread::spawn(move || hub.serve(&socket, &stop))
        };
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
        while hub.stats().state != "Listening" {
            assert!(std::time::Instant::now() < deadline, "the bridge did not start: {:?}", hub.stats());
            std::thread::sleep(std::time::Duration::from_millis(5));
        }

        // The controller is switched on and a trigger is already held when the game starts.
        let mut tracker = Tracker::new();
        let mut events = Vec::new();
        tracker.axes(42, XBOX, &[0.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0], &mut events);
        assert_eq!(hub.apply(&events), [0], "pad 0 appeared");
        assert!(hub.pad(0).connected);
        assert_eq!(hub.pad(0).android_vendor_product, XBOX);

        // The game opens the pad: it gets the description with the current state.
        let game = connect(&socket).unwrap();
        send(&game, &Hello { kind: KIND_EVENTS, event_bytes: 24, pad: 0 }.encode());
        let reply = recv(&game, REPLY_BYTES, 2_000).expect("description");
        assert_eq!(u32::from_le_bytes(reply[0..4].try_into().unwrap()), REPLY_MAGIC);
        let z = &reply[204 + 2 * 28..204 + 3 * 28];
        assert_eq!(i32::from_le_bytes(z[4..8].try_into().unwrap()), 255, "the held trigger is in the snapshot");
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
        while hub.stats().clients != 1 {
            assert!(std::time::Instant::now() < deadline);
            std::thread::sleep(std::time::Duration::from_millis(5));
        }

        // Press A and push the left stick: one evdev event per packet, then SYN_REPORT.
        events.clear();
        tracker.key(42, XBOX, 96, true, &mut events);
        tracker.axes(42, XBOX, &[1.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0], &mut events);
        hub.apply(&events);
        let mut seen = Vec::new();
        for _ in 0..3 {
            seen.push(decode64(&recv(&game, 24, 2_000).expect("an event")));
        }
        assert_eq!(seen, [(EV_KEY, BTN_A, 1), (EV_ABS, ABS_X, 32767), (EV_SYN, SYN_REPORT, 0)]);
        // No change, no event.
        hub.apply(&events);
        assert!(recv(&game, 24, 50).is_none());

        // A 32-bit program (the Steam client) on the same pad gets 16-byte records.
        let steam = connect(&socket).unwrap();
        send(&steam, &Hello { kind: KIND_EVENTS, event_bytes: 16, pad: 0 }.encode());
        recv(&steam, REPLY_BYTES, 2_000).expect("description");
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
        while hub.stats().clients != 2 {
            assert!(std::time::Instant::now() < deadline);
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
        events.clear();
        tracker.key(42, XBOX, 96, false, &mut events);
        hub.apply(&events);
        let narrow = recv(&steam, 16, 2_000).expect("a 16-byte event");
        assert_eq!((u16::from_le_bytes([narrow[8], narrow[9]]), u16::from_le_bytes([narrow[10], narrow[11]]), i32::from_le_bytes(narrow[12..16].try_into().unwrap())), (EV_KEY, BTN_A, 0));
        assert_eq!(recv(&steam, 16, 2_000).map(|bytes| u16::from_le_bytes([bytes[8], bytes[9]])), Some(EV_SYN));
        assert_eq!(decode64(&recv(&game, 24, 2_000).unwrap()), (EV_KEY, BTN_A, 0));

        // A state query (the shim answering EVIOCGABS) is answered and not kept.
        let query = connect(&socket).unwrap();
        send(&query, &Hello { kind: KIND_SNAPSHOT, event_bytes: 24, pad: 0 }.encode());
        let snapshot = recv(&query, REPLY_BYTES, 2_000).expect("snapshot");
        let x = &snapshot[204..204 + 28];
        assert_eq!(i32::from_le_bytes(x[4..8].try_into().unwrap()), 32767);
        assert_eq!(hub.stats().clients, 2);

        // Pad 1 does not exist: its description says so and no stream is kept.
        let absent = connect(&socket).unwrap();
        send(&absent, &Hello { kind: KIND_EVENTS, event_bytes: 24, pad: 1 }.encode());
        let reply = recv(&absent, REPLY_BYTES, 2_000).unwrap();
        assert_eq!(u32::from_le_bytes(reply[8..12].try_into().unwrap()), 0);

        // The game exits: its client is forgotten; the controller goes away: held inputs are released.
        drop(game);
        events.clear();
        tracker.removed(42, &mut events);
        assert_eq!(hub.apply(&events), [0]);
        let released: Vec<(u16, u16, i32)> = (0..3).map(|_| {
            let bytes = recv(&steam, 16, 2_000).expect("release event");
            (u16::from_le_bytes([bytes[8], bytes[9]]), u16::from_le_bytes([bytes[10], bytes[11]]), i32::from_le_bytes(bytes[12..16].try_into().unwrap()))
        }).collect();
        assert_eq!(released, [(EV_ABS, ABS_X, 0), (EV_ABS, ABS_Z, 0), (EV_SYN, SYN_REPORT, 0)]);
        let stats = hub.stats();
        assert_eq!(stats.pads, 0);
        assert!(stats.events_out >= 8 && stats.clients_total == 2 && stats.snapshots >= 1, "{stats:?}");

        stop.store(true, Ordering::SeqCst);
        server.join().unwrap();
        assert_eq!(hub.stats().state, "Off");
        assert!(!socket.exists());
        let _ = std::fs::remove_dir_all(&dir);
    }
}
