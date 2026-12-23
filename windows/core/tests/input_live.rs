// SPDX-License-Identifier: GPL-3.0-only
//! The injector against the real input queue. Moves the real pointer and injects keys, so it only runs with
//! P5K_TEST_INJECT=1, in the interactive desktop session (`pc.sh run`). Keys, buttons and wheel are swallowed by a
//! low-level hook as soon as Windows has translated them, so no other program sees them; the pointer is put back.
use panelin5k_windows::input::{abs_to_pixel, Injector, Rect};
use panelin5k_protocol::control::Control;
use std::sync::Mutex;
use std::time::{Duration, Instant};
use windows_sys::Win32::Foundation::{LPARAM, LRESULT, POINT, WPARAM};
use windows_sys::Win32::UI::HiDpi::{SetThreadDpiAwarenessContext, DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2};
use windows_sys::Win32::UI::WindowsAndMessaging::*;

static LOG: Mutex<Vec<String>> = Mutex::new(Vec::new());
const TAG: usize = 0x0035_4B35;

unsafe extern "system" fn kb_hook(code: i32, w: WPARAM, l: LPARAM) -> LRESULT {
    if code >= 0 {
        let k = &*(l as *const KBDLLHOOKSTRUCT);
        if k.dwExtraInfo == TAG {
            let ext = k.flags & 1 != 0;
            LOG.lock().unwrap().push(format!("key {} vk={:#x} scan={:#x} ext={}", if w as u32 == WM_KEYDOWN || w as u32 == WM_SYSKEYDOWN { "down" } else { "up" }, k.vkCode, k.scanCode, ext));
            return 1;
        }
    }
    CallNextHookEx(std::ptr::null_mut(), code, w, l)
}

unsafe extern "system" fn ms_hook(code: i32, w: WPARAM, l: LPARAM) -> LRESULT {
    if code >= 0 {
        let m = &*(l as *const MSLLHOOKSTRUCT);
        if m.dwExtraInfo == TAG && w as u32 != WM_MOUSEMOVE {
            let hi = (m.mouseData >> 16) as u16;
            let name = match w as u32 {
                WM_LBUTTONDOWN => "left down".to_string(), WM_LBUTTONUP => "left up".into(),
                WM_RBUTTONDOWN => "right down".into(), WM_RBUTTONUP => "right up".into(),
                WM_MBUTTONDOWN => "middle down".into(), WM_MBUTTONUP => "middle up".into(),
                WM_XBUTTONDOWN => format!("x{} down", hi), WM_XBUTTONUP => format!("x{} up", hi),
                WM_MOUSEWHEEL => format!("wheel {}", hi as i16), WM_MOUSEHWHEEL => format!("hwheel {}", hi as i16),
                o => format!("msg {o:#x}"),
            };
            LOG.lock().unwrap().push(name);
            return 1;
        }
    }
    CallNextHookEx(std::ptr::null_mut(), code, w, l)
}

fn pump(ms: u64) {
    let end = Instant::now() + Duration::from_millis(ms);
    while Instant::now() < end {
        unsafe {
            let mut msg: MSG = std::mem::zeroed();
            while PeekMessageW(&mut msg, std::ptr::null_mut(), 0, 0, PM_REMOVE) != 0 { DispatchMessageW(&msg); }
        }
        std::thread::sleep(Duration::from_millis(5));
    }
}

fn cursor() -> (i32, i32) { let mut p = POINT { x: 0, y: 0 }; unsafe { GetCursorPos(&mut p); } (p.x, p.y) }
fn take() -> Vec<String> { std::mem::take(&mut *LOG.lock().unwrap()) }

#[test]
fn injected_input_arrives() {
    if std::env::var("P5K_TEST_INJECT").is_err() { eprintln!("skipped (P5K_TEST_INJECT=1 to run)"); return; }
    unsafe { SetThreadDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2); }
    let saved = cursor();
    let inj = Injector::start((0.0, 0.0)).expect("injector");
    let (kh, mh) = unsafe { (SetWindowsHookExW(WH_KEYBOARD_LL, Some(kb_hook), std::ptr::null_mut(), 0), SetWindowsHookExW(WH_MOUSE_LL, Some(ms_hook), std::ptr::null_mut(), 0)) };
    assert!(!kh.is_null() && !mh.is_null(), "hooks");
    // (the virtual display is not on this desktop in the test: the injector targets the primary screen, as documented)
    let prim = Rect { left: 0, top: 0, right: unsafe { GetSystemMetrics(SM_CXSCREEN) }, bottom: unsafe { GetSystemMetrics(SM_CYSCREEN) } };
    let r = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        // --- absolute pointer: exact pixels, corners included
        for (x, y) in [(0u16, 0u16), (65535, 65535), (32768, 16384), (1000, 60000)] {
            inj.handle(&Control::InputPtr { x, y });
            pump(120);
            let want = abs_to_pixel(x, y, prim);
            assert_eq!(cursor(), want, "input_ptr {x},{y}");
        }
        // --- relative: no acceleration, speed is linear; two small steps equal one big step
        inj.handle(&Control::InputPtr { x: 32768, y: 32768 });
        pump(100);
        let start = cursor();
        let step = (65535.0 / prim.w() as f64 * 10.0).round() as i32; // about 10 px
        for _ in 0..5 { inj.handle(&Control::InputRel { dx: step, dy: 0 }); }
        pump(150);
        let moved = cursor().0 - start.0;
        let one = (step as f64 / 65535.0 * prim.w() as f64).trunc() as i32;
        assert!((moved - 5 * one).abs() <= 1, "5 steps moved {moved}, expected {}", 5 * one);
        inj.handle(&Control::InputRel { dx: 0, dy: -step * 3 });
        pump(100);
        assert!(cursor().1 < start.1, "up moves up");
        // fast and slow give the same distance (Windows' acceleration would not)
        let a0 = cursor();
        inj.handle(&Control::InputRel { dx: step * 20, dy: 0 });
        pump(100);
        let big = cursor().0 - a0.0;
        let a1 = cursor();
        for _ in 0..20 { inj.handle(&Control::InputRel { dx: step, dy: 0 }); }
        pump(200);
        let small = cursor().0 - a1.0;
        assert!((big - small).abs() <= 2, "one fast step {big} vs 20 slow steps {small}");

        // --- keys: scan code, extended flag and what this PC's layout makes of them
        take();
        let key = |u: u16, p: u8, d: bool| inj.handle(&Control::InputKey { u, p, d });
        for u in [0x04u16, 0x1C, 0x1D, 0x64, 0x35, 0x52, 0x4B, 0x58, 0x73, 0xE3, 0xE6, 0x68] { key(u, 7, true); key(u, 7, false); }
        key(0xE9, 12, true); key(0xE9, 12, false);
        pump(400);
        let keys = take();
        for l in &keys { eprintln!("  {l}"); }
        let has = |s: &str| keys.iter().any(|l| l.contains(s));
        assert!(has("key down vk=0x41 scan=0x1e ext=false"), "A");
        assert!(has("scan=0x15 ext=false") && has("scan=0x2c ext=false"), "Y and Z positions");
        assert!(has("scan=0x56 ext=false"), "ISO key");
        assert!(has("vk=0x26 scan=0x48 ext=true"), "arrow up is extended");
        assert!(has("vk=0x21 scan=0x49 ext=true"), "page up is extended");
        assert!(has("scan=0x1c ext=true"), "keypad enter is extended");
        assert!(has("vk=0x87"), "F24");
        assert!(has("vk=0x5b scan=0x5b ext=true"), "left windows");
        assert!(has("vk=0xaf") && keys.iter().filter(|l| l.contains("vk=0xaf")).count() == 2, "volume up down and up");

        // --- buttons and wheel
        for b in 1..=5u8 { inj.handle(&Control::InputBtn { b, d: true }); inj.handle(&Control::InputBtn { b, d: false }); }
        inj.handle(&Control::InputScroll { dx: 0, dy: 120 });
        inj.handle(&Control::InputScroll { dx: 60, dy: -240 });
        pump(300);
        let m = take();
        for l in &m { eprintln!("  {l}"); }
        for want in ["left down", "left up", "right down", "right up", "middle down", "middle up", "x1 down", "x1 up", "x2 down", "x2 up", "wheel -120", "hwheel 60", "wheel 240"] {
            assert!(m.iter().any(|l| l == want), "missing {want}");
        }

        // --- release_all: nothing stays held
        key(0xE1, 7, true); key(0x04, 7, true);
        inj.handle(&Control::InputBtn { b: 3, d: true });
        pump(100);
        take();
        inj.release_all();
        pump(300);
        let rel = take();
        for l in &rel { eprintln!("  after release_all: {l}"); }
        assert_eq!(rel.iter().filter(|l| l.starts_with("key up")).count(), 2);
        assert!(rel.iter().any(|l| l == "middle up"));

        // --- key repeat: a held key repeats with Windows' own delay and rate
        take();
        key(0x3A, 7, true); // F1... swallowed by the hook
        pump(1500);
        let rep = take();
        key(0x3A, 7, false);
        pump(200);
        let n = rep.iter().filter(|l| l.starts_with("key down")).count();
        eprintln!("  held F1 for 1.5 s: {n} key downs");
        assert!(n >= 4, "key repeat produced {n} downs");
        take();
        pump(300);
        assert!(take().iter().all(|l| l.starts_with("key up")), "no repeat after release");
    }));
    drop(inj);
    unsafe { UnhookWindowsHookEx(kh); UnhookWindowsHookEx(mh); SetCursorPos(saved.0, saved.1); }
    if let Err(e) = r { std::panic::resume_unwind(e); }
}
