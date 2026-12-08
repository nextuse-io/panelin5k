// SPDX-License-Identifier: GPL-3.0-only
//! Keyboard and mouse of the receiver forwarded to the sender (PROTOCOL.md §5.5):
//! Linux key codes to USB HID usages, the take-control chord and the pointer coalescer. No Wayland here,
//! so it is testable anywhere.
use panelin5k_protocol::control::HID_PAGE_KEYBOARD;

pub const HID_PAGE_CONSUMER: u8 = 12;

pub const KEY_ESC: u32 = 1;
pub const KEY_LEFTCTRL: u32 = 29;
pub const KEY_LEFTSHIFT: u32 = 42;
pub const KEY_RIGHTSHIFT: u32 = 54;
pub const KEY_LEFTALT: u32 = 56;
pub const KEY_RIGHTCTRL: u32 = 97;
pub const KEY_RIGHTALT: u32 = 100;
pub const BTN_LEFT: u32 = 0x110;
pub const BTN_RIGHT: u32 = 0x111;
pub const BTN_MIDDLE: u32 = 0x112;
pub const BTN_SIDE: u32 = 0x113;
pub const BTN_EXTRA: u32 = 0x114;

/// Linux `input-event-codes.h` key to (HID usage, usage page). `None`: not forwarded.
pub fn key_to_hid(code: u32) -> Option<(u16, u8)> {
    let kb = |u: u16| Some((u, HID_PAGE_KEYBOARD));
    let cons = |u: u16| Some((u, HID_PAGE_CONSUMER));
    match code {
        1 => kb(0x29),
        2..=10 => kb(0x1E + (code - 2) as u16),   // 1..9
        11 => kb(0x27),                            // 0
        12 => kb(0x2D), 13 => kb(0x2E), 14 => kb(0x2A), 15 => kb(0x2B),
        // q w e r t y u i o p
        16 => kb(0x14), 17 => kb(0x1A), 18 => kb(0x08), 19 => kb(0x15), 20 => kb(0x17),
        21 => kb(0x1C), 22 => kb(0x18), 23 => kb(0x0C), 24 => kb(0x12), 25 => kb(0x13),
        26 => kb(0x2F), 27 => kb(0x30), 28 => kb(0x28), 29 => kb(0xE0),
        // a s d f g h j k l
        30 => kb(0x04), 31 => kb(0x16), 32 => kb(0x07), 33 => kb(0x09), 34 => kb(0x0A),
        35 => kb(0x0B), 36 => kb(0x0D), 37 => kb(0x0E), 38 => kb(0x0F),
        39 => kb(0x33), 40 => kb(0x34), 41 => kb(0x35), 42 => kb(0xE1), 43 => kb(0x31),
        // z x c v b n m
        44 => kb(0x1D), 45 => kb(0x1B), 46 => kb(0x06), 47 => kb(0x19), 48 => kb(0x05),
        49 => kb(0x11), 50 => kb(0x10),
        51 => kb(0x36), 52 => kb(0x37), 53 => kb(0x38), 54 => kb(0xE5), 55 => kb(0x55),
        56 => kb(0xE2), 57 => kb(0x2C), 58 => kb(0x39),
        59..=68 => kb(0x3A + (code - 59) as u16),  // F1..F10
        69 => kb(0x53), 70 => kb(0x47),
        71 => kb(0x5F), 72 => kb(0x60), 73 => kb(0x61), 74 => kb(0x56),
        75 => kb(0x5C), 76 => kb(0x5D), 77 => kb(0x5E), 78 => kb(0x57),
        79 => kb(0x59), 80 => kb(0x5A), 81 => kb(0x5B), 82 => kb(0x62), 83 => kb(0x63),
        86 => kb(0x64), 87 => kb(0x44), 88 => kb(0x45),
        96 => kb(0x58), 97 => kb(0xE4), 98 => kb(0x54), 99 => kb(0x46), 100 => kb(0xE6),
        102 => kb(0x4A), 103 => kb(0x52), 104 => kb(0x4B), 105 => kb(0x50), 106 => kb(0x4F),
        107 => kb(0x4D), 108 => kb(0x51), 109 => kb(0x4E), 110 => kb(0x49), 111 => kb(0x4C),
        113 => cons(0xE2), 114 => cons(0xEA), 115 => cons(0xE9),
        117 => kb(0x67), 119 => kb(0x48), 125 => kb(0xE3), 126 => kb(0xE7),
        163 => cons(0xB5), 164 => cons(0xCD), 165 => cons(0xB6),
        183..=194 => kb(0x68 + (code - 183) as u16), // F13..F24
        224 => cons(0x70), 225 => cons(0x6F),
        _ => None,
    }
}

/// Linux button code to the wire button number (1 left, 2 right, 3 middle, 4 back, 5 forward).
pub fn button_to_wire(code: u32) -> Option<u8> {
    match code { BTN_LEFT => Some(1), BTN_RIGHT => Some(2), BTN_MIDDLE => Some(3), BTN_SIDE => Some(4), BTN_EXTRA => Some(5), _ => None }
}

/// Pointer position on the surface to the wire's 0..=65535 range.
pub fn norm(pos: f64, extent: f64) -> u16 {
    if extent <= 0.0 { return 0; }
    ((pos / extent).clamp(0.0, 1.0) * 65535.0).round() as u16
}

/// Wayland scroll value (10 per wheel notch, finger scrolling in surface px) to 1/120 notch units.
pub fn scroll_units(value: f64, wheel: bool) -> i32 {
    (value * if wheel { 12.0 } else { 3.0 }).round() as i32
}

/// Tracks held keys and spots Ctrl+Alt+Shift+Esc (either side), the chord that takes or gives back control.
#[derive(Default)]
pub struct Chord { held: std::collections::HashSet<u32> }

impl Chord {
    fn any(&self, a: u32, b: u32) -> bool { self.held.contains(&a) || self.held.contains(&b) }
    /// Feed every key event; true when this press is the chord (the caller swallows it and its release).
    pub fn key(&mut self, code: u32, down: bool) -> bool {
        if !down { self.held.remove(&code); return false; }
        let hit = code == KEY_ESC && self.any(KEY_LEFTCTRL, KEY_RIGHTCTRL) && self.any(KEY_LEFTALT, KEY_RIGHTALT) && self.any(KEY_LEFTSHIFT, KEY_RIGHTSHIFT);
        self.held.insert(code);
        hit
    }
    pub fn clear(&mut self) { self.held.clear(); }
}

/// Moves are sent at most once per `MIN_GAP_NS`; the last one is never lost (`pending`).
pub const MIN_GAP_NS: u64 = 4_000_000;

#[derive(Default)]
pub struct Pointer { last: Option<(u16, u16)>, last_ns: u64, pending: Option<(u16, u16)> }

impl Pointer {
    /// Offer a position; returns it if it should be sent now.
    pub fn offer(&mut self, p: (u16, u16), now_ns: u64) -> Option<(u16, u16)> {
        if Some(p) == self.last { self.pending = None; return None; }
        if now_ns.saturating_sub(self.last_ns) < MIN_GAP_NS { self.pending = Some(p); return None; }
        self.take(p, now_ns)
    }
    /// A held-back position whose gap has elapsed.
    pub fn flush(&mut self, now_ns: u64) -> Option<(u16, u16)> {
        let p = self.pending?;
        if now_ns.saturating_sub(self.last_ns) < MIN_GAP_NS { return None; }
        self.take(p, now_ns)
    }
    fn take(&mut self, p: (u16, u16), now_ns: u64) -> Option<(u16, u16)> { self.pending = None; self.last = Some(p); self.last_ns = now_ns; Some(p) }
    pub fn has_pending(&self) -> bool { self.pending.is_some() }
    pub fn reset(&mut self) { *self = Self::default(); }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn letters_digits_and_modifiers_map_to_hid() {
        assert_eq!(key_to_hid(30), Some((0x04, 7)));   // a
        assert_eq!(key_to_hid(44), Some((0x1D, 7)));   // z
        assert_eq!(key_to_hid(2), Some((0x1E, 7)));    // 1
        assert_eq!(key_to_hid(11), Some((0x27, 7)));   // 0
        assert_eq!(key_to_hid(125), Some((0xE3, 7)));  // left meta
        assert_eq!(key_to_hid(115), Some((0xE9, 12))); // volume up
        assert_eq!(key_to_hid(59), Some((0x3A, 7)));   // F1
        assert_eq!(key_to_hid(68), Some((0x43, 7)));   // F10
        assert_eq!(key_to_hid(0x300), None);
    }

    #[test]
    fn every_letter_row_key_is_distinct() {
        let mut seen = std::collections::HashSet::new();
        for c in (16..=25).chain(30..=38).chain(44..=50) { assert!(seen.insert(key_to_hid(c).unwrap().0), "dup at {c}"); }
        assert_eq!(seen.len(), 26);
    }

    #[test]
    fn chord_needs_all_three_modifiers() {
        let mut c = Chord::default();
        assert!(!c.key(KEY_LEFTCTRL, true));
        assert!(!c.key(KEY_ESC, true), "ctrl+esc is not the chord");
        c.key(KEY_ESC, false);
        c.key(KEY_RIGHTALT, true);
        c.key(KEY_RIGHTSHIFT, true);
        assert!(c.key(KEY_ESC, true));
        c.key(KEY_ESC, false);
        c.key(KEY_LEFTCTRL, false);
        assert!(!c.key(KEY_ESC, true));
    }

    #[test]
    fn pointer_is_coalesced_but_the_last_position_survives() {
        let mut p = Pointer::default();
        assert_eq!(p.offer((1, 1), 10_000_000), Some((1, 1)));
        assert_eq!(p.offer((2, 2), 11_000_000), None);
        assert_eq!(p.offer((3, 3), 12_000_000), None);
        assert!(p.has_pending());
        assert_eq!(p.flush(12_000_000), None);
        assert_eq!(p.flush(15_000_000), Some((3, 3)));
        assert!(!p.has_pending());
        assert_eq!(p.offer((3, 3), 40_000_000), None, "unchanged position is not re-sent");
    }

    #[test]
    fn normalisation_and_scroll_units() {
        assert_eq!(norm(0.0, 100.0), 0);
        assert_eq!(norm(100.0, 100.0), 65535);
        assert_eq!(norm(150.0, 100.0), 65535);
        assert_eq!(scroll_units(10.0, true), 120);
        assert_eq!(scroll_units(-10.0, true), -120);
    }
}
