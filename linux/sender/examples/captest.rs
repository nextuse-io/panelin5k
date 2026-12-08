// SPDX-License-Identifier: GPL-3.0-only
//! Capture-only probe: captures one output for N seconds in the given mode and reports the frame rate and the
//! spacing of the content timestamps. No network, no conversion. `captest OUTPUT shm|dmabuf [secs]`.
use panelin5k_sender::capture;
use panelin5k_sender::convert::Image;
use std::sync::atomic::Ordering;
use std::time::{Duration, Instant};

fn main() {
    let a: Vec<String> = std::env::args().collect();
    let out = a.get(1).map(String::as_str).unwrap_or("PANELIN5K");
    let mode = a.get(2).map(String::as_str).unwrap_or("dmabuf");
    let secs: f64 = a.get(3).and_then(|s| s.parse().ok()).unwrap_or(10.0);
    std::env::set_var("PANELIN5K_CAPTURE", mode);
    let cursors = a.get(4).map(String::as_str) != Some("nocursor");
    let cap = capture::spawn(out, cursors, 4).expect("capture");
    println!("{out}: {}x{} mode {} cursor {} ({})", cap.w, cap.h, mode, cursors, if cap.dmabuf { "dma-buf" } else { "shm" });
    let (mut n, mut last_ts, start) = (0u64, 0u64, Instant::now());
    let mut deltas: Vec<f64> = Vec::new();
    while start.elapsed() < Duration::from_secs_f64(secs) {
        match cap.frames.recv_timeout(Duration::from_millis(200)) {
            Ok(Ok(f)) => {
                n += 1;
                if last_ts != 0 { deltas.push((f.ts_ns as f64 - last_ts as f64) / 1e6); }
                last_ts = f.ts_ns;
                if n == 20 {
                    if let Some(path) = std::env::var_os("PANELIN5K_DUMP") {
                        // Every 8th pixel of the frame as a PPM, read through the same Image the sender uses.
                        let img = Image { px: cap.maps[f.buf].bytes(), stride: cap.stride, w: cap.w, h: cap.h, swap_rb: cap.swap_rb, xtiled: cap.xtiled };
                        let (dw, dh) = (cap.w / 8, cap.h / 8);
                        let mut out = format!("P6\n{dw} {dh}\n255\n").into_bytes();
                        for y in 0..dh { for x in 0..dw {
                            let o = img.off(y * 8, x * 8); let p = &img.px[o..o + 4];
                            if cap.swap_rb { out.extend_from_slice(&[p[0], p[1], p[2]]) } else { out.extend_from_slice(&[p[2], p[1], p[0]]) }
                        } }
                        std::fs::write(path, out).expect("dump");
                        println!("dumped one frame ({} tiled)", if cap.xtiled { "X" } else { "not" });
                    }
                }
                let _ = cap.free.send(f.buf);
            }
            Ok(Err(e)) => { println!("capture error: {e}"); break; }
            Err(_) => {}
        }
    }
    let dt = start.elapsed().as_secs_f64();
    let b = |lo: f64, hi: f64| deltas.iter().filter(|d| **d >= lo && **d < hi).count();
    println!("{n} frames in {dt:.1}s = {:.1} fps", n as f64 / dt);
    println!("content-timestamp spacing: <12 ms {}, 12-20 {}, 20-30 {}, 30-37 {}, 37-60 {}, >=60 {}", b(0.0, 12.0), b(12.0, 20.0), b(20.0, 30.0), b(30.0, 37.0), b(37.0, 60.0), b(60.0, 1e9));
    let s = &cap.stats; let k = n.max(1) as f64;
    println!("per frame: ready {:.1} ms, free {:.2} ms, gap {:.2} ms, damage {:.1} Mpx",
        s.wait_ready_ns.load(Ordering::Relaxed) as f64 / k / 1e6, s.wait_free_ns.load(Ordering::Relaxed) as f64 / k / 1e6,
        s.gap_ns.load(Ordering::Relaxed) as f64 / k / 1e6, s.damage_px.load(Ordering::Relaxed) as f64 / k / 1e6);
    cap.stopper.shutdown();
}
