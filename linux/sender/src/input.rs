// SPDX-License-Identifier: GPL-3.0-only
//! Injects the receiver's keyboard and mouse (PROTOCOL.md §5.5) into this Hyprland session with the
//! Wayland virtual-pointer and virtual-keyboard protocols: no root, no /dev/uinput. The pointer moves relatively
//! (`input_rel`), so it travels across all of this machine's screens. Keys arrive as USB HID usages and become evdev
//! codes; the virtual keyboard gets a keymap of this session's layout (Hyprland `input:kb_layout`).
use crate::Res;
use panelin5k_protocol::control::Control;
use std::collections::HashSet;
use std::os::fd::{AsFd, FromRawFd, OwnedFd};
use std::sync::mpsc;
use std::time::Instant;
use wayland_client::globals::{registry_queue_init, GlobalListContents};
use wayland_client::protocol::{wl_pointer, wl_registry, wl_seat};
use wayland_client::{delegate_noop, Connection, Dispatch, QueueHandle};
use wayland_protocols_misc::zwp_virtual_keyboard_v1::client::{zwp_virtual_keyboard_manager_v1, zwp_virtual_keyboard_v1};
use wayland_protocols_wlr::virtual_pointer::v1::client::{zwlr_virtual_pointer_manager_v1, zwlr_virtual_pointer_v1};

const BTN_LEFT: u32 = 0x110;
/// A wheel notch in Wayland axis units.
const NOTCH: f64 = 10.0;

enum Msg { Control(Control), ReleaseAll, Stop }

pub struct Injector {
    tx: mpsc::Sender<Msg>,
    th: Option<std::thread::JoinHandle<()>>,
}

struct St;
impl Dispatch<wl_registry::WlRegistry, GlobalListContents> for St {
    fn event(_: &mut Self, _: &wl_registry::WlRegistry, _: wl_registry::Event, _: &GlobalListContents, _: &Connection, _: &QueueHandle<Self>) {}
}
delegate_noop!(St: ignore wl_seat::WlSeat);
delegate_noop!(St: ignore zwlr_virtual_pointer_manager_v1::ZwlrVirtualPointerManagerV1);
delegate_noop!(St: ignore zwlr_virtual_pointer_v1::ZwlrVirtualPointerV1);
delegate_noop!(St: ignore zwp_virtual_keyboard_manager_v1::ZwpVirtualKeyboardManagerV1);
delegate_noop!(St: ignore zwp_virtual_keyboard_v1::ZwpVirtualKeyboardV1);

impl Injector {
    /// Connects to the compositor and creates the virtual devices; `logical` is the virtual display's size in
    /// logical px (the receiver's pointer deltas are fractions of it).
    pub fn start(logical: (f64, f64)) -> Res<Self> {
        let (tx, rx) = mpsc::channel::<Msg>();
        let (ready_tx, ready_rx) = mpsc::channel::<Result<(), String>>();
        let th = std::thread::Builder::new().name("input".into()).spawn(move || match Dev::new(logical) {
            Ok(mut d) => { let _ = ready_tx.send(Ok(())); d.run(rx); }
            Err(e) => { let _ = ready_tx.send(Err(e)); }
        })?;
        match ready_rx.recv() {
            Ok(Ok(())) => Ok(Self { tx, th: Some(th) }),
            Ok(Err(e)) => Err(e.into()),
            Err(_) => Err("input thread died".into()),
        }
    }

    pub fn handle(&self, c: &Control) { let _ = self.tx.send(Msg::Control(c.clone())); }
    pub fn release_all(&self) { let _ = self.tx.send(Msg::ReleaseAll); }
}

impl Drop for Injector {
    fn drop(&mut self) {
        let _ = self.tx.send(Msg::Stop);
        if let Some(t) = self.th.take() { let _ = t.join(); }
    }
}

struct Dev {
    conn: Connection,
    ptr: zwlr_virtual_pointer_v1::ZwlrVirtualPointerV1,
    kb: zwp_virtual_keyboard_v1::ZwpVirtualKeyboardV1,
    logical: (f64, f64),
    t0: Instant,
    keys: HashSet<u32>,
    buttons: HashSet<u32>,
    locked: u32,
    rem: (f64, f64),
    hid: std::collections::HashMap<(u8, u16), u32>,
    _q: wayland_client::EventQueue<St>,
}

impl Dev {
    fn new(logical: (f64, f64)) -> Result<Self, String> {
        let conn = Connection::connect_to_env().map_err(|e| format!("wayland: {e}"))?;
        let (globals, q) = registry_queue_init::<St>(&conn).map_err(|e| format!("wayland registry: {e}"))?;
        let qh = q.handle();
        let seat: wl_seat::WlSeat = globals.bind(&qh, 1..=1, ()).map_err(|e| format!("no wl_seat: {e}"))?;
        let pm: zwlr_virtual_pointer_manager_v1::ZwlrVirtualPointerManagerV1 =
            globals.bind(&qh, 1..=1, ()).map_err(|_| "the compositor has no zwlr_virtual_pointer_manager_v1".to_string())?;
        let km: zwp_virtual_keyboard_manager_v1::ZwpVirtualKeyboardManagerV1 =
            globals.bind(&qh, 1..=1, ()).map_err(|_| "the compositor has no zwp_virtual_keyboard_manager_v1".to_string())?;
        let ptr = pm.create_virtual_pointer(Some(&seat), &qh, ());
        let kb = km.create_virtual_keyboard(&seat, &qh, ());
        let map = keymap_text();
        let fd = memfd(map.as_bytes())?;
        kb.keymap(1, fd.as_fd(), map.len() as u32 + 1);
        conn.flush().map_err(|e| format!("wayland flush: {e}"))?;
        let mut hid = std::collections::HashMap::new();
        for code in 1..=255u32 { if let Some(k) = key_to_hid(code) { hid.insert(k, code); } }
        Ok(Self { conn, ptr, kb, logical, t0: Instant::now(), keys: HashSet::new(), buttons: HashSet::new(), locked: 0, rem: (0.0, 0.0), hid, _q: q })
    }

    fn now(&self) -> u32 { self.t0.elapsed().as_millis() as u32 }

    fn run(&mut self, rx: mpsc::Receiver<Msg>) {
        while let Ok(m) = rx.recv() {
            match m {
                Msg::Stop => break,
                Msg::ReleaseAll => self.release_all(),
                Msg::Control(c) => self.control(c),
            }
            let _ = self.conn.flush();
        }
        self.release_all();
        let _ = self.conn.flush();
    }

    fn control(&mut self, c: Control) {
        match c {
            Control::InputActive { on: false } | Control::InputRelease {} => self.release_all(),
            Control::InputRel { dx, dy } => {
                self.rem.0 += dx as f64 / 65535.0 * self.logical.0;
                self.rem.1 += dy as f64 / 65535.0 * self.logical.1;
                let (mx, my) = (self.rem.0.trunc(), self.rem.1.trunc());
                if mx != 0.0 || my != 0.0 {
                    self.rem.0 -= mx; self.rem.1 -= my;
                    let t = self.now();
                    self.ptr.motion(t, mx, my);
                    self.ptr.frame();
                }
            }
            Control::InputBtn { b, d } => {
                let code = match b { 1 => BTN_LEFT, 2 => BTN_LEFT + 1, 3 => BTN_LEFT + 2, 4 => BTN_LEFT + 3, 5 => BTN_LEFT + 4, _ => return };
                if self.buttons.contains(&code) == d { return; }
                if d { self.buttons.insert(code); } else { self.buttons.remove(&code); }
                let t = self.now();
                self.ptr.button(t, code, if d { wl_pointer::ButtonState::Pressed } else { wl_pointer::ButtonState::Released });
                self.ptr.frame();
            }
            Control::InputScroll { dx, dy } => {
                let t = self.now();
                self.ptr.axis_source(wl_pointer::AxisSource::Wheel);
                for (axis, v) in [(wl_pointer::Axis::VerticalScroll, dy), (wl_pointer::Axis::HorizontalScroll, dx)] {
                    if v == 0 { continue; }
                    self.ptr.axis(t, axis, v as f64 / 120.0 * NOTCH);
                    let notches = (v as f64 / 120.0).round() as i32;
                    if notches != 0 { self.ptr.axis_discrete(t, axis, v as f64 / 120.0 * NOTCH, notches); }
                }
                self.ptr.frame();
            }
            Control::InputKey { u, p, d } => {
                let Some(&code) = self.hid.get(&(p, u)) else { return };
                self.key(code, d);
            }
            _ => {}
        }
    }

    fn key(&mut self, code: u32, down: bool) {
        if self.keys.contains(&code) == down && code != CAPS { return; }
        if down { self.keys.insert(code); } else { self.keys.remove(&code); }
        if code == CAPS && down { self.locked ^= 2; }
        let t = self.now();
        self.kb.key(t, code, if down { 1 } else { 0 });
        self.kb.modifiers(self.depressed(), 0, self.locked, 0);
    }

    fn depressed(&self) -> u32 {
        let mut m = 0;
        for &k in &self.keys {
            m |= match k { 42 | 54 => 1, 29 | 97 => 4, 56 => 8, 125 | 126 => 64, 100 => 128, _ => 0 };
        }
        m
    }

    fn release_all(&mut self) {
        let t = self.now();
        for k in std::mem::take(&mut self.keys) { self.kb.key(t, k, 0); }
        self.kb.modifiers(0, 0, self.locked, 0);
        let had = !self.buttons.is_empty();
        for b in std::mem::take(&mut self.buttons) { self.ptr.button(t, b, wl_pointer::ButtonState::Released); }
        if had { self.ptr.frame(); }
        self.rem = (0.0, 0.0);
    }
}

const CAPS: u32 = 58;

/// The keymap the virtual keyboard announces: this session's Hyprland layout, so typed characters follow it.
fn keymap_text() -> String {
    let opt = |name: &str| -> String {
        std::process::Command::new("hyprctl").args(["getoption", name, "-j"]).output().ok()
            .and_then(|o| serde_json::from_slice::<serde_json::Value>(&o.stdout).ok())
            .and_then(|v| v["str"].as_str().map(str::to_string)).unwrap_or_default()
    };
    // Hyprland may list several layouts ("us,de"); the first is the one active at login.
    let first = |s: String| s.split(',').next().unwrap_or("").trim().to_string();
    let layout = { let l = first(opt("input:kb_layout")); if l.is_empty() { "us".into() } else { l } };
    let variant = first(opt("input:kb_variant"));
    let sym = if variant.is_empty() { format!("pc+{layout}+inet(evdev)") } else { format!("pc+{layout}({variant})+inet(evdev)") };
    format!("xkb_keymap {{\n xkb_keycodes {{ include \"evdev+aliases(qwerty)\" }};\n xkb_types {{ include \"complete\" }};\n xkb_compat {{ include \"complete\" }};\n xkb_symbols {{ include \"{sym}\" }};\n}};\n")
}

fn memfd(data: &[u8]) -> Result<OwnedFd, String> {
    unsafe {
        let fd = libc::memfd_create(c"panelin5k-keymap".as_ptr(), libc::MFD_CLOEXEC);
        if fd < 0 { return Err("memfd_create failed".into()); }
        let fd = OwnedFd::from_raw_fd(fd);
        use std::os::fd::AsRawFd;
        let mut buf = data.to_vec();
        buf.push(0);
        if libc::write(fd.as_raw_fd(), buf.as_ptr() as *const _, buf.len()) != buf.len() as isize { return Err("keymap write failed".into()); }
        Ok(fd)
    }
}

pub const HID_PAGE_KEYBOARD: u8 = 7;
pub const HID_PAGE_CONSUMER: u8 = 12;

/// Linux `input-event-codes.h` key to (usage page, HID usage); the same table as the receiver's `input.rs`.
pub fn key_to_hid(code: u32) -> Option<(u8, u16)> {
    let kb = |u: u16| Some((HID_PAGE_KEYBOARD, u));
    let cons = |u: u16| Some((HID_PAGE_CONSUMER, u));
    match code {
        1 => kb(0x29),
        2..=10 => kb(0x1E + (code - 2) as u16),
        11 => kb(0x27),
        12 => kb(0x2D), 13 => kb(0x2E), 14 => kb(0x2A), 15 => kb(0x2B),
        16 => kb(0x14), 17 => kb(0x1A), 18 => kb(0x08), 19 => kb(0x15), 20 => kb(0x17),
        21 => kb(0x1C), 22 => kb(0x18), 23 => kb(0x0C), 24 => kb(0x12), 25 => kb(0x13),
        26 => kb(0x2F), 27 => kb(0x30), 28 => kb(0x28), 29 => kb(0xE0),
        30 => kb(0x04), 31 => kb(0x16), 32 => kb(0x07), 33 => kb(0x09), 34 => kb(0x0A),
        35 => kb(0x0B), 36 => kb(0x0D), 37 => kb(0x0E), 38 => kb(0x0F),
        39 => kb(0x33), 40 => kb(0x34), 41 => kb(0x35), 42 => kb(0xE1), 43 => kb(0x31),
        44 => kb(0x1D), 45 => kb(0x1B), 46 => kb(0x06), 47 => kb(0x19), 48 => kb(0x05),
        49 => kb(0x11), 50 => kb(0x10),
        51 => kb(0x36), 52 => kb(0x37), 53 => kb(0x38), 54 => kb(0xE5), 55 => kb(0x55),
        56 => kb(0xE2), 57 => kb(0x2C), 58 => kb(0x39),
        59..=68 => kb(0x3A + (code - 59) as u16),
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
        183..=194 => kb(0x68 + (code - 183) as u16),
        224 => cons(0x70), 225 => cons(0x6F),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hid_table_round_trips_letters_and_modifiers() {
        let m: std::collections::HashMap<_, _> = (1..=255u32).filter_map(|c| key_to_hid(c).map(|k| (k, c))).collect();
        assert_eq!(m[&(HID_PAGE_KEYBOARD, 0x04)], 30); // A
        assert_eq!(m[&(HID_PAGE_KEYBOARD, 0xE1)], 42); // left shift
        assert_eq!(m[&(HID_PAGE_CONSUMER, 0xE9)], 115); // volume up
    }

    #[test]
    fn keymap_names_a_layout() {
        assert!(keymap_text().contains("xkb_symbols"));
    }
}
