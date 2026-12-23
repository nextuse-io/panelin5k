// SPDX-License-Identifier: GPL-3.0-only
//! Pointer tracking on the real screen. Moves the real mouse pointer, so it only runs with P5K_TEST_MOVE_CURSOR=1.
//! Checks: a pointer-only move produces frames whose damage covers the old and the new position, and the
//! pointer is drawn at the new place and gone from the old one.
use panelin5k_windows::capture;
use std::time::{Duration, Instant};
use windows_sys::Win32::UI::WindowsAndMessaging::SetCursorPos;

fn overlaps(r: &(i32, i32, i32, i32), x: i32, y: i32) -> bool { x >= r.0 && x < r.0 + r.2 && y >= r.1 && y < r.1 + r.3 }

fn run(gpu: bool) {
    let outs = capture::list_outputs().unwrap();
    let out = outs.iter().find(|o| o.primary()).unwrap().clone();
    let cap = capture::start_with(&out, gpu).expect("capture");
    assert_eq!(cap.gpu_diff, gpu || cap.gpu_diff);
    let (w, h) = (cap.w as i32, cap.h as i32);
    let (a, b) = ((w / 4, h / 4), (w * 3 / 4, h * 3 / 4));
    let drain = |until: Instant| -> Vec<(usize, Vec<(i32, i32, i32, i32)>)> {
        let mut v = Vec::new();
        while Instant::now() < until {
            if let Ok(Ok(f)) = cap.frames.recv_timeout(Duration::from_millis(50)) { v.push((f.buf, f.damage.clone())); let _ = cap.free.send(f.buf); }
        }
        v
    };
    let snap = |i: usize| cap.maps[i].bytes().to_vec();
    unsafe { SetCursorPos(a.0, a.1); }
    let _ = drain(Instant::now() + Duration::from_millis(600)); // settle, first frames
    // Frame with the pointer at A: keep the last delivered buffer.
    let hold = |until: Instant| -> Option<(usize, Vec<u8>)> {
        let mut last = None;
        while Instant::now() < until {
            if let Ok(Ok(f)) = cap.frames.recv_timeout(Duration::from_millis(50)) { last = Some((f.buf, snap(f.buf))); let _ = cap.free.send(f.buf); }
        }
        last
    };
    unsafe { SetCursorPos(a.0 + 1, a.1 + 1); }
    let at_a = hold(Instant::now() + Duration::from_millis(400)).expect("a frame with the pointer at A");
    unsafe { SetCursorPos(b.0, b.1); }
    let mut dmg = Vec::new();
    let end = Instant::now() + Duration::from_millis(600);
    let mut at_b = None;
    while Instant::now() < end {
        if let Ok(Ok(f)) = cap.frames.recv_timeout(Duration::from_millis(50)) { dmg.extend(f.damage.clone()); at_b = Some(snap(f.buf)); let _ = cap.free.send(f.buf); }
    }
    let at_b = at_b.expect("frames after the move");
    assert!(dmg.iter().any(|r| overlaps(r, a.0 + 1, a.1 + 1)), "damage covers the old pointer position (gpu={gpu})");
    assert!(dmg.iter().any(|r| overlaps(r, b.0, b.1)), "damage covers the new pointer position (gpu={gpu})");
    let region = |buf: &[u8], x: i32, y: i32| -> Vec<u8> {
        let mut v = Vec::new();
        for row in y..y + 24 { let o = (row * w + x) as usize * 4; v.extend_from_slice(&buf[o..o + 24 * 4]); }
        v
    };
    assert_ne!(region(&at_a.1, a.0, a.1), region(&at_b, a.0, a.1), "the pointer is gone from A (gpu={gpu})");
    assert_ne!(region(&at_a.1, b.0, b.1), region(&at_b, b.0, b.1), "the pointer appeared at B (gpu={gpu})");
    let _ = at_a.0;
}

#[test]
fn pointer_is_tracked_and_drawn() {
    if std::env::var("P5K_TEST_MOVE_CURSOR").as_deref() != Ok("1") { eprintln!("SKIPPED: set P5K_TEST_MOVE_CURSOR=1 (this test moves the real mouse pointer)"); return; }
    if capture::list_outputs().map(|o| o.is_empty()).unwrap_or(true) { eprintln!("SKIPPED: no output"); return; }
    run(true);
    run(false);
}
