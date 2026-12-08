// SPDX-License-Identifier: GPL-3.0-only
//! Drive the GL renderer in-process, without the network, to measure what the renderer alone can do:
//!   cargo run --release --example render_bench -- [full|rects] [secs] [fps] [paced]
//! `paced`: time each apply from the `vblank` messages so it starts 9 ms before a vblank (cf.
//! PROTOCOL.md §5.2 sender pacing; otherwise frames are applied on a free-running `fps` clock).
//! `full`: prebuilt full-frame NV12 canvases (the mock-sender pattern) applied every frame;
//! `rects`: one FULL grey frame, then the mock-sender's moving BGRA box deltas.
//! Env `RX=heap`: hand `apply` heap payloads (the older path: apply copies them into the PBO ring);
//! default: payloads lent from the backend's ring and filled with one memcpy, standing in for the socket
//! read straight into the PBO; the memcpy happens before the frame's rx timestamp, as the read does.
//! Frames go through `Canvas::apply` on this thread exactly as the daemon's frame thread does; the
//! `frame_presented` / `vblank` messages are read back over a loopback socket and counted.
use mock_sender::gen;
use panelin5k_protocol::control::Control;
use panelin5k_protocol::frame::*;
use panelin5k_receiver::backend::{AppliedFrame, Backend, Frame, Part, Payload, SessionCtx};
use panelin5k_receiver::clock::now_ns;
use panelin5k_receiver::ctl::{CtlReader, CtlTx};
use panelin5k_receiver::render::{GlBackend, Options, Renderer};
use panelin5k_receiver::stats::Stats;
use std::net::{TcpListener, TcpStream};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

const W: usize = gen::W;
const H: usize = gen::H;

fn part(seq: u64, flags: u16, idx: u16, count: u16, rects: &[(RectDesc, Vec<u8>)]) -> Part {
    let mut payload = Vec::new();
    for (d, data) in rects { payload.extend_from_slice(&d.encode()); payload.extend_from_slice(data); }
    let header = FrameHeader { kind: FrameKind::Rects, flags, seq, capture_ts_ns: 0, send_ts_ns: 0, canvas_w: W as u16, canvas_h: H as u16,
        part_index: idx, part_count: count, rect_count: rects.len() as u16, payload_len: payload.len() as u32 };
    Part { header, payload: payload.into(), rx_ns: 0 }
}

fn full_parts(seq: u64, c: &gen::Nv12Canvas, grey: bool) -> Vec<Part> {
    let bands = [(0usize, H / 2), (H / 2, H)];
    bands.iter().enumerate().map(|(i, &(y0, y1))| {
        let mut data = Vec::new();
        if grey { gen::grey_band(y0, y1, &mut data) } else { c.band(y0, y1, &mut data) }
        let d = RectDesc { x: 0, y: y0 as u16, w: W as u16, h: (y1 - y0) as u16, format: PixelFormat::Nv12, data_len: data.len() as u32 };
        part(seq, FLAG_FULL, i as u16, 2, &[(d, data)])
    }).collect()
}

fn pct(v: &mut [f64], p: f64) -> f64 {
    if v.is_empty() { return 0.0; }
    v.sort_by(|a, b| a.partial_cmp(b).unwrap());
    v[((v.len() - 1) as f64 * p).round() as usize]
}

fn main() {
    env_logger::Builder::from_env(env_logger::Env::default().default_filter_or("info")).init();
    let a: Vec<String> = std::env::args().skip(1).collect();
    let mode = a.first().cloned().unwrap_or_else(|| "full".into());
    let secs: f64 = a.get(1).and_then(|s| s.parse().ok()).unwrap_or(10.0);
    let fps: f64 = a.get(2).and_then(|s| s.parse().ok()).unwrap_or(60.0);
    let paced = a.get(3).is_some_and(|s| s == "paced");

    let r = Renderer::start(Options { name: "render-bench".into(), canvas: (W as u32, H as u32), panel: { let p = std::sync::Arc::new(panelin5k_receiver::panel::Panel::default()); p.set_overlay(true); p }, dump: None, dump_screens: None })
        .expect("renderer");
    let l = TcpListener::bind("127.0.0.1:0").unwrap();
    let c = TcpStream::connect(l.local_addr().unwrap()).unwrap();
    let (srv, _) = l.accept().unwrap();
    let presented = Arc::new(Mutex::new((0u64, 0u64))); // (frame_presented count, vblank count)
    let vblank = Arc::new(Mutex::new((0u64, 0u64))); // (period_ns, last_ns)
    let vb2 = vblank.clone();
    let p2 = presented.clone();
    let reader = std::thread::spawn(move || {
        let mut rd = CtlReader::new(c);
        while let Ok(m) = rd.next(Duration::from_secs(5)) {
            match m {
                Some(Control::FramePresented { .. }) => p2.lock().unwrap().0 += 1,
                Some(Control::Vblank { period_ns, last_ns }) => { p2.lock().unwrap().1 += 1; *vb2.lock().unwrap() = (period_ns, last_ns); }
                Some(_) => {}
                None => break,
            }
        }
    });
    let stop = Arc::new(AtomicBool::new(false));
    let stats = Arc::new(Stats::default());
    let ctx = SessionCtx { w: W as u32, h: H as u32, hz: 60, ctl: CtlTx::new(srv), applied: Arc::new(AppliedFrame::default()), stop: stop.clone(), stats: stats.clone() };
    let be = GlBackend(r.clone());
    let (mut canvas, _) = be.begin_session(ctx);
    let heap = std::env::var("RX").is_ok_and(|v| v == "heap");
    let mut lent = 0u64;
    let mut recv = |p: &Payload| -> Payload {
        if !heap { if let Some(mut l) = be.lend(p.len()) { l.as_mut_slice().copy_from_slice(p); lent += 1; return l; } }
        Payload::from(p.to_vec())
    };

    // Prebuilt content: 8 distinct full frames, cycled (rendering 22 MB per frame here would measure the generator).
    let mut src = gen::Nv12Canvas::new();
    let frames: Vec<Vec<Part>> = if mode == "full" { (0..8).map(|i| { src.render(i * 8); full_parts(0, &src, false) }).collect() } else { vec![full_parts(0, &src, true)] };
    let period = Duration::from_secs_f64(1.0 / fps);
    let t0 = std::time::Instant::now();
    let mut apply_ms = Vec::new();
    let mut seq = 0u64;
    let mut last_v = 0u64;
    while t0.elapsed().as_secs_f64() < secs {
        seq += 1;
        let (vp, vl) = *vblank.lock().unwrap();
        if paced && vp > 0 {
            // Start the apply LEAD_MS (default 9) before the next unclaimed vblank: on Hyprland the commit plus
            // GPU work must be done about 4.5 ms before the vblank to make that refresh (measured on the iMac).
            let lead: u64 = std::env::var("LEAD_MS").ok().and_then(|s| s.parse::<f64>().ok()).map_or(9_000_000, |m| (m * 1e6) as u64);
            let now = now_ns();
            let mut v = vl + ((now + lead).saturating_sub(vl)).div_ceil(vp) * vp;
            if v <= last_v + vp / 2 { v = last_v + vp; }
            last_v = v;
            let start = v - lead;
            if start > now { std::thread::sleep(Duration::from_nanos(start - now)); }
        } else {
            let next = t0 + period * seq as u32;
            if let Some(d) = next.checked_duration_since(std::time::Instant::now()) { std::thread::sleep(d); }
        }
        let rx = now_ns();
        let parts = if mode == "full" || seq == 1 {
            frames[(seq as usize - 1) % frames.len()].iter().map(|p| { let mut h = p.header.clone(); h.seq = seq; Part { header: h, payload: recv(&p.payload), rx_ns: rx } }).collect()
        } else {
            let (ox, oy) = gen::box_pos(seq - 1);
            let (nx, ny) = gen::box_pos(seq);
            let (x0, y0, x1, y1) = (ox.min(nx), oy.min(ny), ox.max(nx) + gen::BOX, oy.max(ny) + gen::BOX);
            let mut data = Vec::new();
            gen::bgra_region(seq, x0, y0, x1 - x0, y1 - y0, &mut data);
            let d = RectDesc { x: x0 as u16, y: y0 as u16, w: (x1 - x0) as u16, h: (y1 - y0) as u16, format: PixelFormat::Bgra8, data_len: data.len() as u32 };
            let mut p = part(seq, 0, 0, 1, &[(d, data)]);
            p.payload = recv(&p.payload);
            vec![p]
        };
        let rx = now_ns(); // payload clone above stands in for the network receive; time apply from here
        let f = Frame { seq, flags: parts[0].header.flags, capture_ts_ns: 0, rx_ns: rx, parts };
        let a0 = now_ns();
        canvas.apply(&f).expect("apply");
        stats.applied(f.parts.iter().map(|p| p.payload.len() as u64 + 64).sum()); // as the daemon's assembler does
        apply_ms.push((now_ns() - a0) as f64 / 1e6);
    }
    std::thread::sleep(Duration::from_millis(300));
    stop.store(true, Ordering::SeqCst);
    std::thread::sleep(Duration::from_millis(200));
    let (np, nv) = *presented.lock().unwrap();
    let el = t0.elapsed().as_secs_f64();
    println!("render_bench {mode}{} rx={}: {lent} parts lent from the ring", if paced { " paced" } else { "" }, if heap { "heap" } else { "ring" });
    println!("   {seq} frames applied in {el:.1}s ({:.2} fps); frame_presented {np} ({:.2} fps), vblank msgs {nv}; \
              Canvas::apply ms p50 {:.2} p95 {:.2} p99 {:.2} max {:.2}",
        seq as f64 / el, np as f64 / el, pct(&mut apply_ms, 0.5), pct(&mut apply_ms, 0.95), pct(&mut apply_ms, 0.99), pct(&mut apply_ms, 1.0));
    r.shutdown();
    drop(reader);
}
