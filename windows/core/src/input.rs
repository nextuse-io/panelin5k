// SPDX-License-Identifier: GPL-3.0-only
//! The iMac's keyboard and mouse drive this PC (PROTOCOL.md §5.5). The module the shared frame
//! loop expects: `Injector::start`, `handle`, `release_all`.
//!
//! * Keys: HID usage -> scan code (`keys.rs`), sent with `KEYEVENTF_SCANCODE`, so this PC's keyboard layout picks the
//!   character. The receiver sends only press and release, like a USB keyboard; Windows makes key repeat in the keyboard
//!   driver, which `SendInput` bypasses, so the last held key is repeated here with the user's own delay and rate.
//! * Pointer: `input_ptr` is an absolute move into the virtual display's rectangle; `input_rel` is applied as our own
//!   absolute move from `GetCursorPos`, so Windows' pointer acceleration does not change the speed and the pointer can
//!   cross to the PC's other screens.
//! * Buttons (left, right, middle, back, forward), wheel and horizontal wheel at 1/120 notch.
//! * `release_all` lets go of every key and button (input switched off, session over): nothing stays stuck.
//!
//! Out of reach for a plain user process: the secure desktop (UAC prompt, Ctrl+Alt+Del, lock screen) and, without
//! `uiAccess`, windows of elevated programs (UIPI). `reach()` reports which of the two is the case right now.
//!
//! The logic (`Core`) works on a small `Os` trait so the tests drive it without touching the real input queue.
use crate::Res;
use panelin5k_protocol::control::Control;
use std::time::{Duration, Instant};

pub mod keys;
use keys::{hid_to_key, is_lock, is_modifier, WinKey};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Btn { Left, Right, Middle, X1, X2 }

impl Btn {
    /// `input_btn` numbering: 1 left, 2 right, 3 middle, 4 back, 5 forward.
    pub fn from_wire(b: u8) -> Option<Btn> {
        Some(match b { 1 => Btn::Left, 2 => Btn::Right, 3 => Btn::Middle, 4 => Btn::X1, 5 => Btn::X2, _ => return None })
    }
}

/// A rectangle in desktop pixels; `right` and `bottom` are exclusive.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Rect { pub left: i32, pub top: i32, pub right: i32, pub bottom: i32 }

impl Rect {
    pub fn w(&self) -> i32 { self.right - self.left }
    pub fn h(&self) -> i32 { self.bottom - self.top }
    pub fn clamp(&self, x: i32, y: i32) -> (i32, i32) {
        (x.clamp(self.left, (self.right - 1).max(self.left)), y.clamp(self.top, (self.bottom - 1).max(self.top)))
    }
}

/// What the injector needs from the operating system.
pub trait Os {
    fn key(&mut self, k: WinKey, down: bool);
    fn button(&mut self, b: Btn, down: bool);
    /// `delta` in 1/120 notch, Windows' sign (positive: away from the user / to the right).
    fn wheel(&mut self, horizontal: bool, delta: i32);
    fn cursor(&mut self) -> (i32, i32);
    /// Move the pointer to a desktop pixel.
    fn move_to(&mut self, x: i32, y: i32);
    /// The virtual display's screen (the one the receiver shows); the primary screen when it is not on the desktop.
    fn target(&mut self) -> Rect;
    /// The whole virtual desktop (all screens).
    fn desktop(&mut self) -> Rect;
}

/// Key repeat settings (Windows' "Repeat delay" and "Repeat rate").
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct RepeatCfg { pub delay: Duration, pub interval: Duration }

impl RepeatCfg {
    /// From `SPI_GETKEYBOARDDELAY` (0..=3: 250, 500, 750, 1000 ms) and `SPI_GETKEYBOARDSPEED` (0..=31: 2.5 to 30 per second).
    pub fn from_system(delay: u32, speed: u32) -> RepeatCfg {
        let rate = 2.5 + (speed.min(31) as f64) * 27.5 / 31.0;
        RepeatCfg { delay: Duration::from_millis(250 * (delay.min(3) as u64 + 1)), interval: Duration::from_secs_f64(1.0 / rate) }
    }
}

struct Repeating { id: (u8, u16), key: WinKey, next: Instant }

/// The injector's state machine. One per session.
pub struct Core<O: Os> {
    os: O,
    held: Vec<((u8, u16), WinKey)>,
    buttons: Vec<Btn>,
    rem: (f64, f64),
    repeat: Option<Repeating>,
    pub repeat_cfg: RepeatCfg,
}

impl<O: Os> Core<O> {
    pub fn new(os: O, repeat_cfg: RepeatCfg) -> Self {
        Core { os, held: Vec::new(), buttons: Vec::new(), rem: (0.0, 0.0), repeat: None, repeat_cfg }
    }

    pub fn os(&mut self) -> &mut O { &mut self.os }
    pub fn held_keys(&self) -> usize { self.held.len() }
    pub fn held_buttons(&self) -> usize { self.buttons.len() }

    pub fn handle(&mut self, c: &Control, now: Instant) {
        match *c {
            Control::InputActive { on: false } | Control::InputRelease {} => self.release_all(),
            Control::InputPtr { x, y } => self.pointer_abs(x, y),
            Control::InputRel { dx, dy } => self.pointer_rel(dx, dy),
            Control::InputBtn { b, d } => { if let Some(b) = Btn::from_wire(b) { self.button(b, d) } }
            Control::InputScroll { dx, dy } => {
                // The wire: positive dy scrolls down, positive dx right. Windows: positive wheel scrolls up, positive hwheel right.
                if dy != 0 { self.os.wheel(false, dy.saturating_neg()); }
                if dx != 0 { self.os.wheel(true, dx); }
            }
            Control::InputKey { u, p, d } => self.key(p, u, d, now),
            _ => {}
        }
    }

    fn key(&mut self, page: u8, usage: u16, down: bool, now: Instant) {
        let Some(k) = hid_to_key(page, usage) else { return };
        let id = (page, usage);
        let held = self.held.iter().any(|(i, _)| *i == id);
        if held == down { return; } // a repeated press or a release of a key we do not hold
        if down {
            self.held.push((id, k));
            self.os.key(k, true);
            if !is_modifier(page, usage) && !is_lock(page, usage) {
                self.repeat = Some(Repeating { id, key: k, next: now + self.repeat_cfg.delay });
            }
        } else {
            self.held.retain(|(i, _)| *i != id);
            self.os.key(k, false);
            if self.repeat.as_ref().is_some_and(|r| r.id == id) { self.repeat = None; }
        }
    }

    fn button(&mut self, b: Btn, down: bool) {
        let held = self.buttons.contains(&b);
        if held == down { return; }
        if down { self.buttons.push(b) } else { self.buttons.retain(|x| *x != b) }
        self.os.button(b, down);
    }

    fn pointer_abs(&mut self, x: u16, y: u16) {
        let t = self.os.target();
        let (px, py) = abs_to_pixel(x, y, t);
        self.rem = (0.0, 0.0);
        self.os.move_to(px, py);
    }

    fn pointer_rel(&mut self, dx: i32, dy: i32) {
        let t = self.os.target();
        self.rem.0 += dx as f64 / 65535.0 * t.w() as f64;
        self.rem.1 += dy as f64 / 65535.0 * t.h() as f64;
        let (mx, my) = (self.rem.0.trunc(), self.rem.1.trunc());
        if mx == 0.0 && my == 0.0 { return; }
        self.rem.0 -= mx;
        self.rem.1 -= my;
        let (cx, cy) = self.os.cursor();
        let d = self.os.desktop();
        let (nx, ny) = d.clamp(cx.saturating_add(mx as i32), cy.saturating_add(my as i32));
        if (nx, ny) != (cx, cy) { self.os.move_to(nx, ny); }
    }

    /// When the held key is next due for a repeat.
    pub fn deadline(&self) -> Option<Instant> { self.repeat.as_ref().map(|r| r.next) }

    /// Send the repeats that are due.
    pub fn tick(&mut self, now: Instant) {
        let Some(r) = &mut self.repeat else { return };
        if now < r.next { return; }
        let k = r.key;
        r.next = now + self.repeat_cfg.interval;
        self.os.key(k, true);
    }

    /// Lets go of everything that is held, newest first.
    pub fn release_all(&mut self) {
        self.repeat = None;
        for (_, k) in std::mem::take(&mut self.held).into_iter().rev() { self.os.key(k, false); }
        for b in std::mem::take(&mut self.buttons).into_iter().rev() { self.os.button(b, false); }
        self.rem = (0.0, 0.0);
    }
}

/// `input_ptr` (0..=65535 across the canvas) to a pixel of the target screen: 0 is the first pixel, 65535 the last.
pub fn abs_to_pixel(x: u16, y: u16, t: Rect) -> (i32, i32) {
    let m = |v: u16, size: i32, origin: i32| origin + ((v as i64 * (size.max(1) - 1) as i64 + 32767) / 65535) as i32;
    (m(x, t.w(), t.left), m(y, t.h(), t.top))
}

/// The normalised coordinate `SendInput` needs for `MOUSEEVENTF_ABSOLUTE | MOUSEEVENTF_VIRTUALDESK`, so that Windows maps it
/// back to exactly pixel `px` of a virtual desktop starting at `origin` and `size` pixels wide (Windows computes
/// `floor(norm * size / 65536)`).
pub fn norm_abs(px: i32, origin: i32, size: i32) -> i32 {
    let size = size.max(1) as i64;
    let rel = (px as i64 - origin as i64).clamp(0, size - 1);
    (((rel * 65536) + size - 1) / size).min(65535) as i32
}

// ---- the real thing: SendInput ---------------------------------------------------------------------------------------

use std::sync::atomic::{AtomicU8, Ordering};
use std::sync::mpsc;

static REACH: AtomicU8 = AtomicU8::new(0);

/// Whether injected input can reach what is on screen right now: `"ok"`, `"elevated"` (the focused window belongs to an
/// elevated program and this app has no uiAccess) or `"secure"` (UAC prompt, Ctrl+Alt+Del or the lock screen is showing).
pub fn reach() -> &'static str { match REACH.load(Ordering::Relaxed) { 1 => "elevated", 2 => "secure", _ => "ok" } }

/// `ui_access` is set in the app's token (installed, signed, manifest `uiAccess="true"`).
pub fn has_ui_access() -> bool {
    static V: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *V.get_or_init(|| win::token_flag(win::TokenKind::UiAccess))
}

enum Msg { Control(Control), ReleaseAll, Stop }

pub struct Injector {
    tx: mpsc::Sender<Msg>,
    th: Option<std::thread::JoinHandle<()>>,
}

impl Injector {
    /// `logical` is the virtual display's size in logical pixels (unused: the target screen's own size is read from Windows).
    pub fn start(_logical: (f64, f64)) -> Res<Injector> {
        let (tx, rx) = mpsc::channel::<Msg>();
        let th = std::thread::Builder::new().name("input".into()).spawn(move || {
            win::per_monitor_dpi();
            let (d, sp) = win::repeat_settings();
            let mut core = Core::new(win::WinOs::new(), RepeatCfg::from_system(d, sp));
            let mut next_probe = Instant::now();
            loop {
                let now = Instant::now();
                if now >= next_probe { REACH.store(win::probe_reach(), Ordering::Relaxed); next_probe = now + Duration::from_millis(500); }
                let wake = core.deadline().map_or(next_probe, |d| d.min(next_probe));
                match rx.recv_timeout(wake.saturating_duration_since(Instant::now())) {
                    Ok(Msg::Control(c)) => core.handle(&c, Instant::now()),
                    Ok(Msg::ReleaseAll) => core.release_all(),
                    Ok(Msg::Stop) | Err(mpsc::RecvTimeoutError::Disconnected) => break,
                    Err(mpsc::RecvTimeoutError::Timeout) => {}
                }
                core.tick(Instant::now());
            }
            core.release_all();
            REACH.store(0, Ordering::Relaxed);
        })?;
        Ok(Injector { tx, th: Some(th) })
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

mod win {
    use super::*;
    use crate::topology;
    use std::mem::{size_of, zeroed};
    use windows_sys::Win32::Foundation::{CloseHandle, LPARAM, RECT};
    use windows_sys::Win32::Graphics::Gdi::{EnumDisplayMonitors, GetMonitorInfoW, MONITORINFOEXW};
    use windows_sys::Win32::Security::{GetTokenInformation, TOKEN_ELEVATION, TOKEN_QUERY};
    use windows_sys::Win32::System::StationsAndDesktops::{CloseDesktop, OpenInputDesktop};
    use windows_sys::Win32::System::Threading::{GetCurrentProcess, OpenProcess, OpenProcessToken, PROCESS_QUERY_LIMITED_INFORMATION};
    use windows_sys::Win32::UI::HiDpi::{SetThreadDpiAwarenessContext, DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2};
    use windows_sys::Win32::UI::Input::KeyboardAndMouse::*;
    use windows_sys::Win32::UI::WindowsAndMessaging::*;

    /// Marks our own events (`dwExtraInfo`), "P5K".
    const TAG: usize = 0x0035_4B35;
    const TOKEN_ELEVATION_CLASS: i32 = 20;
    const TOKEN_UIACCESS_CLASS: i32 = 26;

    pub fn per_monitor_dpi() { unsafe { SetThreadDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2); } }

    pub fn repeat_settings() -> (u32, u32) {
        let (mut d, mut s) = (1u32, 31u32);
        unsafe {
            SystemParametersInfoW(SPI_GETKEYBOARDDELAY, 0, &mut d as *mut u32 as *mut _, 0);
            SystemParametersInfoW(SPI_GETKEYBOARDSPEED, 0, &mut s as *mut u32 as *mut _, 0);
        }
        (d, s)
    }

    pub struct WinOs { target: Option<(Instant, Rect)> }

    impl WinOs {
        pub fn new() -> Self { WinOs { target: None } }
    }

    fn send(inputs: &[INPUT]) -> bool {
        unsafe { SendInput(inputs.len() as u32, inputs.as_ptr(), size_of::<INPUT>() as i32) == inputs.len() as u32 }
    }

    fn kb(vk: u16, scan: u16, flags: u32) -> INPUT {
        let mut i: INPUT = unsafe { zeroed() };
        i.r#type = INPUT_KEYBOARD;
        i.Anonymous.ki = KEYBDINPUT { wVk: vk, wScan: scan, dwFlags: flags, time: 0, dwExtraInfo: TAG };
        i
    }

    fn mouse(dx: i32, dy: i32, data: u32, flags: u32) -> INPUT {
        let mut i: INPUT = unsafe { zeroed() };
        i.r#type = INPUT_MOUSE;
        i.Anonymous.mi = MOUSEINPUT { dx, dy, mouseData: data, dwFlags: flags, time: 0, dwExtraInfo: TAG };
        i
    }

    fn monitor_rect(gdi_name: &str) -> Option<Rect> {
        struct Q { name: Vec<u16>, found: Option<Rect> }
        unsafe extern "system" fn cb(m: windows_sys::Win32::Graphics::Gdi::HMONITOR, _: windows_sys::Win32::Graphics::Gdi::HDC, _: *mut RECT, lp: LPARAM) -> i32 {
            let q = &mut *(lp as *mut Q);
            let mut mi: MONITORINFOEXW = zeroed();
            mi.monitorInfo.cbSize = size_of::<MONITORINFOEXW>() as u32;
            if GetMonitorInfoW(m, &mut mi as *mut MONITORINFOEXW as *mut _) != 0 {
                let n = &mi.szDevice[..mi.szDevice.iter().position(|&c| c == 0).unwrap_or(mi.szDevice.len())];
                if n == q.name.as_slice() {
                    let r = mi.monitorInfo.rcMonitor;
                    q.found = Some(Rect { left: r.left, top: r.top, right: r.right, bottom: r.bottom });
                    return 0;
                }
            }
            1
        }
        let mut q = Q { name: gdi_name.encode_utf16().collect(), found: None };
        unsafe { EnumDisplayMonitors(zeroed(), std::ptr::null(), Some(cb), &mut q as *mut Q as LPARAM); }
        q.found
    }

    fn primary_rect() -> Rect {
        unsafe { Rect { left: 0, top: 0, right: GetSystemMetrics(SM_CXSCREEN).max(1), bottom: GetSystemMetrics(SM_CYSCREEN).max(1) } }
    }

    impl Os for WinOs {
        fn key(&mut self, k: WinKey, down: bool) {
            let up = if down { 0 } else { KEYEVENTF_KEYUP };
            let i = match k {
                WinKey::Scan { code, ext } => kb(0, code, KEYEVENTF_SCANCODE | up | if ext { KEYEVENTF_EXTENDEDKEY } else { 0 }),
                WinKey::Vk { vk, ext } => kb(vk, 0, up | if ext { KEYEVENTF_EXTENDEDKEY } else { 0 }),
            };
            send(&[i]);
        }

        fn button(&mut self, b: Btn, down: bool) {
            let (flag, data) = match (b, down) {
                (Btn::Left, true) => (MOUSEEVENTF_LEFTDOWN, 0), (Btn::Left, false) => (MOUSEEVENTF_LEFTUP, 0),
                (Btn::Right, true) => (MOUSEEVENTF_RIGHTDOWN, 0), (Btn::Right, false) => (MOUSEEVENTF_RIGHTUP, 0),
                (Btn::Middle, true) => (MOUSEEVENTF_MIDDLEDOWN, 0), (Btn::Middle, false) => (MOUSEEVENTF_MIDDLEUP, 0),
                (Btn::X1, d) => (if d { MOUSEEVENTF_XDOWN } else { MOUSEEVENTF_XUP }, XBUTTON1 as u32),
                (Btn::X2, d) => (if d { MOUSEEVENTF_XDOWN } else { MOUSEEVENTF_XUP }, XBUTTON2 as u32),
            };
            send(&[mouse(0, 0, data, flag)]);
        }

        fn wheel(&mut self, horizontal: bool, delta: i32) {
            send(&[mouse(0, 0, delta as u32, if horizontal { MOUSEEVENTF_HWHEEL } else { MOUSEEVENTF_WHEEL })]);
        }

        fn cursor(&mut self) -> (i32, i32) {
            let mut p = windows_sys::Win32::Foundation::POINT { x: 0, y: 0 };
            unsafe { GetCursorPos(&mut p); }
            (p.x, p.y)
        }

        fn move_to(&mut self, x: i32, y: i32) {
            let d = self.desktop();
            send(&[mouse(norm_abs(x, d.left, d.w()), norm_abs(y, d.top, d.h()), 0,
                MOUSEEVENTF_MOVE | MOUSEEVENTF_ABSOLUTE | MOUSEEVENTF_VIRTUALDESK)]);
        }

        fn target(&mut self) -> Rect {
            if let Some((t, r)) = self.target {
                if t.elapsed() < Duration::from_secs(2) { return r; }
            }
            let r = topology::gdi_name().and_then(|n| monitor_rect(&n)).unwrap_or_else(primary_rect);
            self.target = Some((Instant::now(), r));
            r
        }

        fn desktop(&mut self) -> Rect {
            unsafe {
                let (l, t) = (GetSystemMetrics(SM_XVIRTUALSCREEN), GetSystemMetrics(SM_YVIRTUALSCREEN));
                Rect { left: l, top: t, right: l + GetSystemMetrics(SM_CXVIRTUALSCREEN).max(1), bottom: t + GetSystemMetrics(SM_CYVIRTUALSCREEN).max(1) }
            }
        }
    }

    pub enum TokenKind { Elevated, UiAccess }

    fn token_value(token: windows_sys::Win32::Foundation::HANDLE, kind: &TokenKind) -> Option<bool> {
        let mut buf = [0u32; 2];
        let mut n = 0u32;
        let class = match kind { TokenKind::Elevated => TOKEN_ELEVATION_CLASS, TokenKind::UiAccess => TOKEN_UIACCESS_CLASS };
        let ok = unsafe { GetTokenInformation(token, class, buf.as_mut_ptr() as *mut _, size_of::<TOKEN_ELEVATION>() as u32, &mut n) };
        (ok != 0).then_some(buf[0] != 0)
    }

    /// A flag of this process's own token.
    pub fn token_flag(kind: TokenKind) -> bool {
        unsafe {
            let mut t = zeroed();
            if OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut t) == 0 { return false; }
            let v = token_value(t, &kind).unwrap_or(false);
            CloseHandle(t);
            v
        }
    }

    /// 0 reachable, 1 focused window is elevated and we cannot reach it, 2 secure desktop.
    pub fn probe_reach() -> u8 {
        unsafe {
            let d = OpenInputDesktop(0, 0, 1 /* DESKTOP_READOBJECTS */);
            if d as usize == 0 { return 2; }
            CloseDesktop(d);
            if token_flag(TokenKind::Elevated) || token_flag(TokenKind::UiAccess) { return 0; }
            let w = GetForegroundWindow();
            if w as usize == 0 { return 0; }
            let mut pid = 0u32;
            GetWindowThreadProcessId(w, &mut pid);
            if pid == 0 || pid == std::process::id() { return 0; }
            let p = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid);
            if p as usize == 0 { return 1; }
            let mut t = zeroed();
            let r = if OpenProcessToken(p, TOKEN_QUERY, &mut t) == 0 { 1 } else {
                let e = token_value(t, &TokenKind::Elevated).unwrap_or(false);
                CloseHandle(t);
                e as u8
            };
            CloseHandle(p);
            r
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[derive(Debug, PartialEq, Clone)]
    enum Ev { Key(WinKey, bool), Btn(Btn, bool), Wheel(bool, i32), Move(i32, i32) }

    struct Fake { log: Vec<Ev>, cur: (i32, i32), target: Rect, desktop: Rect }
    impl Fake {
        fn new() -> Self {
            // a 1920x1080 PC screen with the 5K virtual display to its right
            Fake { log: vec![], cur: (100, 100), target: Rect { left: 1920, top: 0, right: 7040, bottom: 2880 }, desktop: Rect { left: 0, top: 0, right: 7040, bottom: 2880 } }
        }
    }
    impl Os for Fake {
        fn key(&mut self, k: WinKey, d: bool) { self.log.push(Ev::Key(k, d)) }
        fn button(&mut self, b: Btn, d: bool) { self.log.push(Ev::Btn(b, d)) }
        fn wheel(&mut self, h: bool, d: i32) { self.log.push(Ev::Wheel(h, d)) }
        fn cursor(&mut self) -> (i32, i32) { self.cur }
        fn move_to(&mut self, x: i32, y: i32) { self.cur = (x, y); self.log.push(Ev::Move(x, y)) }
        fn target(&mut self) -> Rect { self.target }
        fn desktop(&mut self) -> Rect { self.desktop }
    }

    fn core() -> Core<Fake> { Core::new(Fake::new(), RepeatCfg { delay: Duration::from_millis(500), interval: Duration::from_millis(40) }) }
    fn key(c: &mut Core<Fake>, u: u16, d: bool) { c.handle(&Control::InputKey { u, p: 7, d }, Instant::now()); }

    #[test]
    fn absolute_pointer_maps_into_the_virtual_display() {
        let t = Rect { left: 1920, top: 0, right: 7040, bottom: 2880 };
        assert_eq!(abs_to_pixel(0, 0, t), (1920, 0));
        assert_eq!(abs_to_pixel(65535, 65535, t), (7039, 2879));
        assert_eq!(abs_to_pixel(32768, 32768, t), (1920 + 2560, 1440));
        let neg = Rect { left: -5120, top: -300, right: 0, bottom: 2580 }; // a screen left of and above the primary one
        assert_eq!(abs_to_pixel(0, 0, neg), (-5120, -300));
        assert_eq!(abs_to_pixel(65535, 65535, neg), (-1, 2579));
    }

    #[test]
    fn normalised_coordinates_land_on_the_exact_pixel() {
        for (origin, size) in [(0, 1920), (-1920, 9000), (0, 7040), (-5120, 8960)] {
            for px in [origin, origin + 1, origin + size / 3, origin + size - 2, origin + size - 1] {
                let n = norm_abs(px, origin, size) as i64;
                assert!((0..=65535).contains(&n));
                assert_eq!(origin + (n * size as i64 / 65536) as i32, px, "origin {origin} size {size} px {px}");
            }
        }
        // every pixel of a wide desktop
        for px in 0..7040 { assert_eq!((norm_abs(px, 0, 7040) as i64 * 7040 / 65536) as i32, px); }
    }

    #[test]
    fn input_ptr_moves_the_pointer_onto_the_virtual_display() {
        let mut c = core();
        c.handle(&Control::InputPtr { x: 65535, y: 0 }, Instant::now());
        assert_eq!(c.os().log, vec![Ev::Move(7039, 0)]);
    }

    #[test]
    fn relative_moves_use_the_target_size_and_keep_the_remainder() {
        let mut c = core();
        // 1/65535 of 5120 is 0.078 px: nothing moves until the fractions add up
        for _ in 0..12 { c.handle(&Control::InputRel { dx: 1, dy: 0 }, Instant::now()); }
        assert!(c.os().log.is_empty());
        c.handle(&Control::InputRel { dx: 1, dy: 0 }, Instant::now());
        assert_eq!(c.os().log, vec![Ev::Move(101, 100)]); // 13 * 0.0781 = 1.02 px
        // a whole-pixel step: 1280/65535 * 5120 = 100 px right, 720/65535 * 2880 = 31.6 px down
        c.os().log.clear();
        c.os().cur = (200, 200);
        c.handle(&Control::InputRel { dx: 1280, dy: 720 }, Instant::now());
        assert_eq!(c.os().log, vec![Ev::Move(200 + 100, 200 + 31)]);
        // negative motion truncates toward zero too
        c.os().log.clear();
        c.os().cur = (500, 500);
        c.rem = (0.0, 0.0);
        c.handle(&Control::InputRel { dx: -1280, dy: -720 }, Instant::now());
        assert_eq!(c.os().log, vec![Ev::Move(400, 469)]);
    }

    #[test]
    fn relative_moves_cross_screens_and_stop_at_the_desktop_edge() {
        let mut c = core();
        c.os().cur = (1910, 1000); // right edge of the PC's own screen
        c.handle(&Control::InputRel { dx: 1280, dy: 0 }, Instant::now()); // +100 px: onto the virtual display
        assert_eq!(c.os().cur, (2010, 1000));
        c.os().cur = (7030, 10);
        c.handle(&Control::InputRel { dx: 6554, dy: -6554 }, Instant::now()); // far past the right and top edges
        assert_eq!(c.os().cur, (7039, 0));
    }

    #[test]
    fn buttons_and_release_all() {
        let mut c = core();
        for b in [1u8, 2, 3, 4, 5] { c.handle(&Control::InputBtn { b, d: true }, Instant::now()); }
        c.handle(&Control::InputBtn { b: 1, d: true }, Instant::now()); // repeated press: ignored
        c.handle(&Control::InputBtn { b: 9, d: true }, Instant::now()); // unknown button: ignored
        c.handle(&Control::InputBtn { b: 2, d: false }, Instant::now());
        assert_eq!(c.held_buttons(), 4);
        key(&mut c, 0xE1, true); // shift
        key(&mut c, 0x04, true); // a
        key(&mut c, 0x04, true); // a again: no second press
        assert_eq!(c.held_keys(), 2);
        c.os().log.clear();
        c.release_all();
        let s = |code, ext| WinKey::Scan { code, ext };
        assert_eq!(c.os().log, vec![
            Ev::Key(s(0x1E, false), false), Ev::Key(s(0x2A, false), false), // newest first: a, then shift
            Ev::Btn(Btn::X2, false), Ev::Btn(Btn::X1, false), Ev::Btn(Btn::Middle, false), Ev::Btn(Btn::Left, false),
        ]);
        assert_eq!((c.held_keys(), c.held_buttons()), (0, 0));
        assert!(c.deadline().is_none(), "repeat stops with the release");
        c.os().log.clear();
        c.release_all();
        assert!(c.os().log.is_empty(), "nothing held, nothing sent");
    }

    #[test]
    fn input_release_and_input_active_off_release_everything() {
        for m in [Control::InputRelease {}, Control::InputActive { on: false }] {
            let mut c = core();
            key(&mut c, 0xE0, true);
            c.handle(&Control::InputBtn { b: 1, d: true }, Instant::now());
            c.handle(&m, Instant::now());
            assert_eq!((c.held_keys(), c.held_buttons()), (0, 0));
        }
        let mut c = core();
        key(&mut c, 0xE0, true);
        c.handle(&Control::InputActive { on: true }, Instant::now());
        assert_eq!(c.held_keys(), 1, "switching on releases nothing");
    }

    #[test]
    fn a_release_for_a_key_never_pressed_sends_nothing() {
        let mut c = core();
        key(&mut c, 0x04, false);
        key(&mut c, 0x00, true); // no such usage
        assert!(c.os().log.is_empty());
    }

    #[test]
    fn wheel_signs_and_units() {
        let mut c = core();
        c.handle(&Control::InputScroll { dx: 0, dy: 120 }, Instant::now()); // one notch down
        c.handle(&Control::InputScroll { dx: -60, dy: -30 }, Instant::now()); // half a notch left, a quarter up
        assert_eq!(c.os().log, vec![Ev::Wheel(false, -120), Ev::Wheel(false, 30), Ev::Wheel(true, -60)]);
    }

    #[test]
    fn key_repeat_follows_the_last_key_and_stops_on_release() {
        let mut c = core();
        let t0 = Instant::now();
        c.handle(&Control::InputKey { u: 0x04, p: 7, d: true }, t0);
        assert_eq!(c.deadline(), Some(t0 + Duration::from_millis(500)));
        c.tick(t0 + Duration::from_millis(499));
        assert_eq!(c.os().log.len(), 1);
        c.tick(t0 + Duration::from_millis(500));
        c.tick(t0 + Duration::from_millis(540));
        assert_eq!(c.os().log.len(), 3); // press + two repeats (down only)
        assert!(c.os().log.iter().all(|e| matches!(e, Ev::Key(_, true))));
        // a modifier neither repeats nor takes the repeat over
        c.handle(&Control::InputKey { u: 0xE1, p: 7, d: true }, t0 + Duration::from_millis(600));
        assert!(c.deadline().is_some());
        // a second letter takes the repeat over; releasing the first leaves it alone
        c.handle(&Control::InputKey { u: 0x05, p: 7, d: true }, t0 + Duration::from_millis(700));
        c.handle(&Control::InputKey { u: 0x04, p: 7, d: false }, t0 + Duration::from_millis(710));
        assert!(c.deadline().is_some());
        c.handle(&Control::InputKey { u: 0x05, p: 7, d: false }, t0 + Duration::from_millis(720));
        assert!(c.deadline().is_none());
        // caps lock does not repeat
        c.handle(&Control::InputKey { u: 0x39, p: 7, d: true }, t0 + Duration::from_millis(800));
        assert!(c.deadline().is_none());
    }

    #[test]
    fn repeat_settings_from_windows_values() {
        let r = RepeatCfg::from_system(1, 31);
        assert_eq!(r.delay, Duration::from_millis(500));
        assert_eq!(r.interval, Duration::from_secs_f64(1.0 / 30.0));
        assert_eq!(RepeatCfg::from_system(3, 0).delay, Duration::from_millis(1000));
        assert!((RepeatCfg::from_system(0, 0).interval.as_secs_f64() - 0.4).abs() < 1e-9);
    }

    #[test]
    fn media_and_extended_keys_pass_through() {
        let mut c = core();
        c.handle(&Control::InputKey { u: 0xE9, p: 12, d: true }, Instant::now());
        c.handle(&Control::InputKey { u: 0x52, p: 7, d: true }, Instant::now());
        assert_eq!(c.os().log, vec![Ev::Key(WinKey::Vk { vk: 0xAF, ext: true }, true), Ev::Key(WinKey::Scan { code: 0x48, ext: true }, true)]);
    }
}
