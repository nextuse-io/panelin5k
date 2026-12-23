// SPDX-License-Identifier: GPL-3.0-only
//! Capture cost on this PC: DXGI rectangles only vs the exact GPU tile diff, with the mouse pointer moving over
//! a mostly static desktop. `cargo run --release --example capbench [seconds]`. Moves the real pointer.
use panelin5k_windows::capture;
use std::sync::atomic::Ordering::Relaxed;
use std::time::{Duration, Instant};
use windows_sys::Win32::UI::WindowsAndMessaging::SetCursorPos;

fn main() {
    let secs: f64 = std::env::args().nth(1).and_then(|s| s.parse().ok()).unwrap_or(5.0);
    let outs = capture::list_outputs().expect("outputs");
    let out = outs.iter().find(|o| o.primary()).unwrap_or(&outs[0]).clone();
    println!("{} {}x{} on {}", out.name, out.w, out.h, out.adapter_name);
    for gpu in [false, true] {
        let cap = capture::start_with(&out, gpu).expect("capture");
        let (w, h) = (cap.w as i32, cap.h as i32);
        let t0 = Instant::now();
        let (mut frames, mut full) = (0u64, 0u64);
        let (mut i, mut next) = (0f64, Instant::now());
        while t0.elapsed().as_secs_f64() < secs {
            if Instant::now() >= next { // the pointer moves 60 times a second
                i += 0.15;
                next += Duration::from_micros(16_667);
                unsafe { SetCursorPos(w / 2 + (i.cos() * w as f64 / 4.0) as i32, h / 2 + (i.sin() * h as f64 / 4.0) as i32); }
            }
            if let Ok(Ok(f)) = cap.frames.recv_timeout(Duration::from_millis(2)) {
                frames += 1;
                if f.damage.len() == 1 && f.damage[0] == (0, 0, w, h) { full += 1; }
                let _ = cap.free.send(f.buf);
            }
        }
        let s = &cap.stats;
        let n = s.n.load(Relaxed).max(1) as f64;
        println!("gpu_diff={:<5} frames {:>4} ({} full) | per delivered frame: capture+copy {:.2} ms, gpu diff {:.2} ms, damage {:.3} Mpx (DXGI said {:.3} Mpx), exact diff ran on {} frames",
            cap.gpu_diff, frames, full, s.gap_ns.load(Relaxed) as f64 / n / 1e6, s.gpu_ns.load(Relaxed) as f64 / n / 1e6,
            s.damage_px.load(Relaxed) as f64 / n / 1e6, s.dxgi_px.load(Relaxed) as f64 / n / 1e6, s.gpu_runs.load(Relaxed));
    }
}


