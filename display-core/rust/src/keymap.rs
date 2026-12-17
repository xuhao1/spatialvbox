//! Keyboard translation: Android key events to X11 keycodes.
//!
//! A hardware keyboard reports the Linux evdev scan code (`KeyEvent.getScanCode()`), and an X
//! server using the `evdev` XKB rules numbers its keys `evdev code + 8`. Forwarding scan codes
//! therefore preserves the physical key regardless of the Android keyboard layout, and the guest
//! applies its own layout. Events without a scan code (injected by `adb shell input`, by the
//! accessibility layer or by a virtual keyboard) fall back to a table from Android key codes to
//! the evdev code of the key that produces them on a US layout.

/// Offset between evdev codes and X11 keycodes under the `evdev` XKB rules.
pub const X11_EVDEV_OFFSET: u32 = 8;
/// Largest core-protocol keycode.
const X11_MAX_KEYCODE: u32 = 255;

/// X11 keycode for a key event, or `None` when the key has no place on a PC keyboard.
pub fn x11_keycode(scan_code: u32, android_key_code: u32) -> Option<u8> {
    let evdev = if scan_code != 0 { scan_code } else { evdev_from_android(android_key_code)? };
    let keycode = evdev + X11_EVDEV_OFFSET;
    (keycode <= X11_MAX_KEYCODE).then_some(keycode as u8)
}

/// evdev code (`linux/input-event-codes.h`) of the key that yields `android.view.KeyEvent`
/// key code `key_code` on a US keyboard.
pub fn evdev_from_android(key_code: u32) -> Option<u32> {
    // KEYCODE_0..KEYCODE_9 = 7..16, KEYCODE_A..KEYCODE_Z = 29..54, KEYCODE_F1..F12 = 131..142,
    // KEYCODE_NUMPAD_0..9 = 144..153.
    const LETTERS: [u32; 26] = [30, 48, 46, 32, 18, 33, 34, 35, 23, 36, 37, 38, 50, 49, 24, 25, 16, 19, 31, 20, 22, 47, 17, 45, 21, 44];
    const NUMPAD: [u32; 10] = [82, 79, 80, 81, 75, 76, 77, 71, 72, 73];
    const FUNCTION: [u32; 12] = [59, 60, 61, 62, 63, 64, 65, 66, 67, 68, 87, 88];
    let code = match key_code {
        7 => 11,                               // 0
        8..=16 => key_code - 8 + 2,            // 1..9
        29..=54 => LETTERS[(key_code - 29) as usize],
        131..=142 => FUNCTION[(key_code - 131) as usize],
        144..=153 => NUMPAD[(key_code - 144) as usize],
        19 => 103,  // DPAD_UP
        20 => 108,  // DPAD_DOWN
        21 => 105,  // DPAD_LEFT
        22 => 106,  // DPAD_RIGHT
        55 => 51,   // COMMA
        56 => 52,   // PERIOD
        57 => 56,   // ALT_LEFT
        58 => 100,  // ALT_RIGHT
        59 => 42,   // SHIFT_LEFT
        60 => 54,   // SHIFT_RIGHT
        61 => 15,   // TAB
        62 => 57,   // SPACE
        66 => 28,   // ENTER
        67 => 14,   // DEL (backspace)
        68 => 41,   // GRAVE
        69 => 12,   // MINUS
        70 => 13,   // EQUALS
        71 => 26,   // LEFT_BRACKET
        72 => 27,   // RIGHT_BRACKET
        73 => 43,   // BACKSLASH
        74 => 39,   // SEMICOLON
        75 => 40,   // APOSTROPHE
        76 => 53,   // SLASH
        92 => 104,  // PAGE_UP
        93 => 109,  // PAGE_DOWN
        111 => 1,   // ESCAPE
        112 => 111, // FORWARD_DEL
        113 => 29,  // CTRL_LEFT
        114 => 97,  // CTRL_RIGHT
        115 => 58,  // CAPS_LOCK
        116 => 70,  // SCROLL_LOCK
        117 => 125, // META_LEFT
        118 => 126, // META_RIGHT
        120 => 99,  // SYSRQ
        121 => 119, // BREAK
        122 => 102, // MOVE_HOME
        123 => 107, // MOVE_END
        124 => 110, // INSERT
        143 => 69,  // NUM_LOCK
        154 => 98,  // NUMPAD_DIVIDE
        155 => 55,  // NUMPAD_MULTIPLY
        156 => 74,  // NUMPAD_SUBTRACT
        157 => 78,  // NUMPAD_ADD
        158 => 83,  // NUMPAD_DOT
        160 => 96,  // NUMPAD_ENTER
        82 => 127,  // MENU (compose / context menu key)
        _ => return None,
    };
    Some(code)
}

/// X11 pointer button for an Android `MotionEvent` button bit (`BUTTON_PRIMARY` = 1, ...).
pub fn x11_button(android_button: u32) -> Option<u8> {
    match android_button {
        1 => Some(1),  // primary -> left
        2 => Some(3),  // secondary -> right
        4 => Some(2),  // tertiary -> middle
        8 => Some(8),  // back
        16 => Some(9), // forward
        _ => None,
    }
}

/// Scroll wheels are buttons in the core protocol: 4 / 5 vertical, 6 / 7 horizontal.
pub const BUTTON_SCROLL_UP: u8 = 4;
pub const BUTTON_SCROLL_DOWN: u8 = 5;
pub const BUTTON_SCROLL_LEFT: u8 = 6;
pub const BUTTON_SCROLL_RIGHT: u8 = 7;

/// Turns accumulated high-resolution scroll (120 units per detent, positive = away from the
/// user / to the right) into whole clicks. The remainder stays in `accumulator` so slow
/// touchpad scrolling still produces clicks.
pub fn scroll_clicks(accumulator: &mut i32, delta: i32) -> i32 {
    *accumulator += delta;
    let clicks = *accumulator / 120;
    *accumulator -= clicks * 120;
    clicks
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hardware_scan_codes_are_offset_by_eight() {
        assert_eq!(x11_keycode(30, 0), Some(38)); // KEY_A -> keycode 38 ("AC01")
        assert_eq!(x11_keycode(1, 0), Some(9)); // KEY_ESC
        assert_eq!(x11_keycode(125, 0), Some(133)); // KEY_LEFTMETA -> Super_L
        // A scan code wins over a (layout dependent) Android key code.
        assert_eq!(x11_keycode(16, 29), Some(24)); // physical Q, reported as KEYCODE_A on AZERTY
        assert_eq!(x11_keycode(300, 0), None, "beyond the core keycode range");
    }

    #[test]
    fn injected_events_fall_back_to_the_android_key_code() {
        assert_eq!(x11_keycode(0, 29), Some(38)); // KEYCODE_A
        assert_eq!(x11_keycode(0, 54), Some(52)); // KEYCODE_Z
        assert_eq!(x11_keycode(0, 7), Some(19)); // KEYCODE_0
        assert_eq!(x11_keycode(0, 8), Some(10)); // KEYCODE_1
        assert_eq!(x11_keycode(0, 16), Some(18)); // KEYCODE_9
        assert_eq!(x11_keycode(0, 66), Some(36)); // ENTER
        assert_eq!(x11_keycode(0, 62), Some(65)); // SPACE
        assert_eq!(x11_keycode(0, 135), Some(71)); // F5
        assert_eq!(x11_keycode(0, 142), Some(96)); // F12
        assert_eq!(x11_keycode(0, 111), Some(9)); // ESCAPE
        assert_eq!(x11_keycode(0, 3), None); // HOME (system key)
    }

    #[test]
    fn the_whole_alphabet_maps_to_distinct_keys() {
        let mut seen = std::collections::BTreeSet::new();
        for key_code in 29..=54 {
            assert!(seen.insert(evdev_from_android(key_code).unwrap()));
        }
        assert_eq!(seen.len(), 26);
        // QWERTY top row is evdev 16..25.
        let top_row: Vec<u32> = "QWERTYUIOP".bytes().map(|c| evdev_from_android(29 + (c - b'A') as u32).unwrap()).collect();
        assert_eq!(top_row, (16..=25).collect::<Vec<u32>>());
    }

    #[test]
    fn pointer_buttons_follow_x11_numbering() {
        assert_eq!(x11_button(1), Some(1));
        assert_eq!(x11_button(2), Some(3));
        assert_eq!(x11_button(4), Some(2));
        assert_eq!(x11_button(3), None, "one button per event");
    }

    #[test]
    fn scroll_accumulates_partial_detents() {
        let mut acc = 0;
        assert_eq!(scroll_clicks(&mut acc, 60), 0);
        assert_eq!(scroll_clicks(&mut acc, 60), 1);
        assert_eq!(acc, 0);
        assert_eq!(scroll_clicks(&mut acc, -300), -2);
        assert_eq!(acc, -60);
        assert_eq!(scroll_clicks(&mut acc, -60), -1);
        assert_eq!(scroll_clicks(&mut acc, 360), 3);
    }
}
