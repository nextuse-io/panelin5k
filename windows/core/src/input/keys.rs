// SPDX-License-Identifier: GPL-3.0-only
//! USB HID usage -> what `SendInput` needs. Letters, digits and punctuation go as scan codes (set 1 make codes, with the
//! extended flag where the key has an E0 prefix) so the layout that is active on this PC decides the character: a German
//! keyboard on the iMac types "z" where the PC's German layout puts it. Keys that have no usable scan code (Pause, media
//! keys) go as virtual-key codes.

/// How one key is injected.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum WinKey {
    /// `KEYEVENTF_SCANCODE`; `ext` adds `KEYEVENTF_EXTENDEDKEY` (the E0 prefix).
    Scan { code: u16, ext: bool },
    /// A virtual-key code (`wVk`), sent with `KEYEVENTF_EXTENDEDKEY` where the physical key is an extended one.
    Vk { vk: u16, ext: bool },
}

pub const PAGE_KEYBOARD: u8 = 7;
pub const PAGE_CONSUMER: u8 = 12;

const fn s(code: u16) -> Option<WinKey> { Some(WinKey::Scan { code, ext: false }) }
const fn e(code: u16) -> Option<WinKey> { Some(WinKey::Scan { code, ext: true }) }
const fn v(vk: u16, ext: bool) -> Option<WinKey> { Some(WinKey::Vk { vk, ext }) }

/// Scan codes of the letters a..z (HID 0x04..=0x1D).
const LETTERS: [u16; 26] = [
    0x1E, 0x30, 0x2E, 0x20, 0x12, 0x21, 0x22, 0x23, 0x17, 0x24, 0x25, 0x26, 0x32, // a..m
    0x31, 0x18, 0x19, 0x10, 0x13, 0x1F, 0x14, 0x16, 0x2F, 0x11, 0x2D, 0x15, 0x2C, // n..z
];
/// Keypad 1..9 (HID 0x59..=0x61).
const KEYPAD: [u16; 9] = [0x4F, 0x50, 0x51, 0x4B, 0x4C, 0x4D, 0x47, 0x48, 0x49];

/// The key for a HID usage on a usage page (7 keyboard, 12 consumer), or None for keys Windows has no equivalent for.
pub fn hid_to_key(page: u8, usage: u16) -> Option<WinKey> {
    match page {
        PAGE_KEYBOARD => keyboard(usage),
        PAGE_CONSUMER => consumer(usage),
        _ => None,
    }
}

fn keyboard(u: u16) -> Option<WinKey> {
    match u {
        0x04..=0x1D => s(LETTERS[(u - 0x04) as usize]),
        0x1E..=0x26 => s(0x02 + (u - 0x1E)), // 1..9
        0x27 => s(0x0B),                      // 0
        0x28 => s(0x1C), 0x29 => s(0x01), 0x2A => s(0x0E), 0x2B => s(0x0F), 0x2C => s(0x39),
        0x2D => s(0x0C), 0x2E => s(0x0D), 0x2F => s(0x1A), 0x30 => s(0x1B),
        0x31 => s(0x2B), // backslash
        0x32 => s(0x2B), // non-US # (ISO key left of Enter): Windows gives it the backslash scan code
        0x33 => s(0x27), 0x34 => s(0x28), 0x35 => s(0x29), 0x36 => s(0x33), 0x37 => s(0x34), 0x38 => s(0x35),
        0x39 => s(0x3A), // caps lock
        0x3A..=0x43 => s(0x3B + (u - 0x3A)), // F1..F10
        0x44 => s(0x57), 0x45 => s(0x58),    // F11, F12
        0x46 => e(0x37),                      // print screen
        0x47 => s(0x46),                      // scroll lock
        0x48 => v(0x13, false),               // pause (E1 sequence: no scan code form)
        0x49 => e(0x52), 0x4A => e(0x47), 0x4B => e(0x49), 0x4C => e(0x53), 0x4D => e(0x4F), 0x4E => e(0x51),
        0x4F => e(0x4D), 0x50 => e(0x4B), 0x51 => e(0x50), 0x52 => e(0x48), // right, left, down, up
        0x53 => e(0x45),                      // num lock
        0x54 => e(0x35), 0x55 => s(0x37), 0x56 => s(0x4A), 0x57 => s(0x4E), 0x58 => e(0x1C),
        0x59..=0x61 => s(KEYPAD[(u - 0x59) as usize]),
        0x62 => s(0x52), 0x63 => s(0x53),
        0x64 => s(0x56),                      // non-US \ and | (ISO key between left shift and Y/Z)
        0x65 => e(0x5D),                      // application (menu)
        0x67 => s(0x59),                      // keypad =
        0x68..=0x72 => s(0x64 + (u - 0x68)),  // F13..F23
        0x73 => s(0x76),                      // F24
        0x87 => s(0x73), 0x88 => s(0x70), 0x89 => s(0x7D), 0x8A => s(0x79), 0x8B => s(0x7B), // JIS keys
        0xE0 => s(0x1D), 0xE1 => s(0x2A), 0xE2 => s(0x38), 0xE3 => e(0x5B),
        0xE4 => e(0x1D), 0xE5 => s(0x36), 0xE6 => e(0x38), 0xE7 => e(0x5C),
        _ => None,
    }
}

fn consumer(u: u16) -> Option<WinKey> {
    match u {
        0xE2 => v(0xAD, true), // mute
        0xE9 => v(0xAF, true), // volume up
        0xEA => v(0xAE, true), // volume down
        0xB5 => v(0xB0, true), // next track
        0xB6 => v(0xB1, true), // previous track
        0xB7 => v(0xB2, true), // stop
        0xCD => v(0xB3, true), // play / pause
        _ => None,             // brightness has no Windows key; the iMac's own brightness is the flyout's slider
    }
}

/// Modifier usages 0xE0..=0xE7 (they do not repeat).
pub fn is_modifier(page: u8, usage: u16) -> bool { page == PAGE_KEYBOARD && (0xE0..=0xE7).contains(&usage) }

/// Lock keys (caps, scroll, num): a press toggles, so holding them must not repeat.
pub fn is_lock(page: u8, usage: u16) -> bool { page == PAGE_KEYBOARD && matches!(usage, 0x39 | 0x47 | 0x53) }

#[cfg(test)]
mod tests {
    use super::*;

    fn sc(code: u16, ext: bool) -> Option<WinKey> { Some(WinKey::Scan { code, ext }) }

    #[test]
    fn letters_follow_the_physical_position() {
        assert_eq!(hid_to_key(7, 0x04), sc(0x1E, false)); // A
        assert_eq!(hid_to_key(7, 0x14), sc(0x10, false)); // Q
        assert_eq!(hid_to_key(7, 0x1C), sc(0x15, false)); // Y: the key the German layout calls Z
        assert_eq!(hid_to_key(7, 0x1D), sc(0x2C, false)); // Z: the key the German layout calls Y
        assert_eq!(hid_to_key(7, 0x10), sc(0x32, false)); // M
    }

    #[test]
    fn german_iso_keys() {
        assert_eq!(hid_to_key(7, 0x64), sc(0x56, false)); // < > |
        assert_eq!(hid_to_key(7, 0x32), sc(0x2B, false)); // # '
        assert_eq!(hid_to_key(7, 0x2D), sc(0x0C, false)); // ss
        assert_eq!(hid_to_key(7, 0x2E), sc(0x0D, false)); // acute
        assert_eq!(hid_to_key(7, 0x2F), sc(0x1A, false)); // u umlaut
        assert_eq!(hid_to_key(7, 0x33), sc(0x27, false)); // o umlaut
        assert_eq!(hid_to_key(7, 0x34), sc(0x28, false)); // a umlaut
        assert_eq!(hid_to_key(7, 0x35), sc(0x29, false)); // ^
        assert_eq!(hid_to_key(7, 0xE6), sc(0x38, true)); // AltGr is the right Alt: E0 38
    }

    #[test]
    fn digits_and_function_keys() {
        assert_eq!(hid_to_key(7, 0x1E), sc(0x02, false)); // 1
        assert_eq!(hid_to_key(7, 0x26), sc(0x0A, false)); // 9
        assert_eq!(hid_to_key(7, 0x27), sc(0x0B, false)); // 0
        assert_eq!(hid_to_key(7, 0x3A), sc(0x3B, false)); // F1
        assert_eq!(hid_to_key(7, 0x43), sc(0x44, false)); // F10
        assert_eq!(hid_to_key(7, 0x44), sc(0x57, false)); // F11
        assert_eq!(hid_to_key(7, 0x45), sc(0x58, false)); // F12
        assert_eq!(hid_to_key(7, 0x68), sc(0x64, false)); // F13
        assert_eq!(hid_to_key(7, 0x73), sc(0x76, false)); // F24
    }

    #[test]
    fn extended_keys_carry_the_e0_flag() {
        for (u, c) in [(0x49u16, 0x52u16), (0x4A, 0x47), (0x4B, 0x49), (0x4C, 0x53), (0x4D, 0x4F), (0x4E, 0x51), (0x4F, 0x4D), (0x50, 0x4B), (0x51, 0x50), (0x52, 0x48)] {
            assert_eq!(hid_to_key(7, u), sc(c, true), "usage {u:#x}");
        }
        assert_eq!(hid_to_key(7, 0x58), sc(0x1C, true)); // keypad enter
        assert_eq!(hid_to_key(7, 0x54), sc(0x35, true)); // keypad /
        assert_eq!(hid_to_key(7, 0xE3), sc(0x5B, true)); // left Windows
        assert_eq!(hid_to_key(7, 0xE4), sc(0x1D, true)); // right ctrl
        assert_eq!(hid_to_key(7, 0x46), sc(0x37, true)); // print screen
        // the same scan code without the flag is a different key
        assert_eq!(hid_to_key(7, 0x55), sc(0x37, false)); // keypad *
        assert_eq!(hid_to_key(7, 0x5F), sc(0x47, false)); // keypad 7 (not Home)
    }

    #[test]
    fn keypad_and_modifiers() {
        assert_eq!(hid_to_key(7, 0x59), sc(0x4F, false)); // keypad 1
        assert_eq!(hid_to_key(7, 0x61), sc(0x49, false)); // keypad 9
        assert_eq!(hid_to_key(7, 0x62), sc(0x52, false)); // keypad 0
        assert_eq!(hid_to_key(7, 0xE0), sc(0x1D, false));
        assert_eq!(hid_to_key(7, 0xE1), sc(0x2A, false));
        assert_eq!(hid_to_key(7, 0xE5), sc(0x36, false));
        assert!(is_modifier(7, 0xE3) && !is_modifier(7, 0x04) && !is_modifier(12, 0xE2));
        assert!(is_lock(7, 0x39) && !is_lock(7, 0x04));
    }

    #[test]
    fn media_keys_and_unknowns() {
        assert_eq!(hid_to_key(12, 0xE9), Some(WinKey::Vk { vk: 0xAF, ext: true }));
        assert_eq!(hid_to_key(12, 0xCD), Some(WinKey::Vk { vk: 0xB3, ext: true }));
        assert_eq!(hid_to_key(7, 0x48), Some(WinKey::Vk { vk: 0x13, ext: false })); // pause
        assert_eq!(hid_to_key(12, 0x6F), None);
        assert_eq!(hid_to_key(7, 0x00), None);
        assert_eq!(hid_to_key(9, 0x04), None);
    }

    #[test]
    fn no_two_keys_share_a_scan_code_except_the_known_pair() {
        let mut seen = std::collections::HashMap::new();
        for u in 0..=0xFFu16 {
            if let Some(WinKey::Scan { code, ext }) = hid_to_key(7, u) {
                if let Some(prev) = seen.insert((code, ext), u) {
                    assert!(matches!((prev, u), (0x31, 0x32)), "usages {prev:#x} and {u:#x} share {code:#x}/{ext}");
                }
            }
        }
        assert!(seen.len() > 100);
    }
}
