// SPDX-License-Identifier: GPL-3.0-only
//! The frame loop: pacing, flow control, striped sending, feedback handling and latency stats.
use crate::clock::{now_ns, ClockSync};
use crate::gen::{self, Nv12Canvas, H, W};
use crate::net;
use crate::session::{self, Session};
use crate::{Config, Mode, Res};
use panelin5k_protocol::audio::AudioHeader;
use panelin5k_protocol::channel::{ChannelHello, ChannelKind};
use panelin5k_protocol::control::Control;
use panelin5k_protocol::frame::*;
use std::collections::HashMap;
use std::io::{Read, Write};
use std::net::TcpStream;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError, Sender};
use std::sync::Arc;
use std::thread;
use std::time::Duration;

/// A control message and when the reader thread received it (pong t4 must not include queueing delay).
enum Event { Msg(Control, u64), Closed(String) }

#[derive(Default, Debug, Clone)]
pub struct Report {
    pub sent: u64,
    pub applied: u64,
    pub presented: u64,
    pub bytes: u64,
    pub e2e_ms: Vec<f64>,
    pub apply_ms: Vec<f64>,
    pub flow_stalls: u64,
    pub full_requests: u64,
    pub clock_offset_ns: Option<i64>,
    pub min_rtt_ns: Option<i64>,
    pub secs: f64,
}

pub fn pct(v: &mut [f64], p: f64) -> f64 {
    if v.is_empty() { return f64::NAN; }
    v.sort_by(|a, b| a.partial_cmp(b).unwrap());
    v[((v.len() as f64 - 1.0) * p).round() as usize]
}

fn stripe_worker(mut s: TcpStream, rx: Receiver<(FrameHeader, Vec<u8>)>, bytes: Arc<AtomicU64>, failed: Arc<AtomicBool>) {
    while let Ok((mut h, payload)) = rx.recv() {
        h.send_ts_ns = now_ns();
        if s.write_all(&h.encode()).and_then(|_| s.write_all(&payload)).is_err() {
            failed.store(true, Ordering::SeqCst);
            return;
        }
        bytes.fetch_add((FRAME_HEADER_LEN + payload.len()) as u64, Ordering::Relaxed);
    }
}

/// 240-frame (5 ms) s16 stereo packets paced on absolute time: silence, or a sine at `tone`.
/// Opens a capture channel (mic or camera) and counts packets; prints the totals when the connection ends.
fn capture_worker(cfg: Config, kind: String, session_id: [u8; 16], key: [u8; 32], addr: std::net::SocketAddr, stop: Arc<AtomicBool>) {
    use panelin5k_protocol::{camera::*, crypto::{camera_token, mic_token}};
    let cam = kind == "camera";
    let Ok(mut s) = net::connect(net::with_port(addr, cfg.audio_port), cfg.iface.as_deref(), false) else { eprintln!("capture: cannot connect"); return };
    let hello = ChannelHello { channel: if cam { ChannelKind::Camera } else { ChannelKind::Mic }, stripe_index: 0, stripe_count: 1, session_id,
        token: if cam { camera_token(&key) } else { mic_token(&key) } };
    if s.write_all(&hello.encode()).is_err() { return; }
    let _ = s.set_read_timeout(Some(Duration::from_millis(500)));
    let (mut pkts, mut bytes, mut last_seq, mut gaps, mut size) = (0u64, 0u64, None::<u32>, 0u64, (0u16, 0u16));
    let t0 = std::time::Instant::now();
    while !stop.load(Ordering::Relaxed) {
        let mut hb = [0u8; 32];
        match s.read_exact(&mut hb) {
            Ok(()) => {}
            Err(e) if matches!(e.kind(), std::io::ErrorKind::WouldBlock | std::io::ErrorKind::TimedOut) => continue,
            Err(_) => break,
        }
        let (seq, len) = if cam {
            match CameraHeader::decode(&hb) { Ok(h) => { size = (h.width, h.height); (h.seq, h.payload_len) } Err(e) => { eprintln!("capture: bad header {e}"); break } }
        } else {
            match AudioHeader::decode(&hb) { Ok(h) => (h.seq, h.payload_len), Err(e) => { eprintln!("capture: bad header {e}"); break } }
        };
        let mut body = vec![0u8; len as usize];
        if s.read_exact(&mut body).is_err() { break; }
        if cam && body.first() != Some(&0xFF) { eprintln!("capture: camera frame is not a JPEG"); break; }
        if last_seq.is_some_and(|l| seq != l.wrapping_add(1)) { gaps += 1; }
        last_seq = Some(seq);
        pkts += 1; bytes += len as u64;
    }
    let secs = t0.elapsed().as_secs_f64().max(0.001);
    println!("capture {kind}: {pkts} packets, {gaps} gaps, {:.1} packets/s, {:.2} Mbit/s{}", pkts as f64 / secs, bytes as f64 * 8.0 / secs / 1e6,
        if cam { format!(", {}x{}", size.0, size.1) } else { String::new() });
}

fn audio_worker(mut s: TcpStream, stop: Arc<AtomicBool>, tone: Option<(f64, f64)>) {
    let (frames, ch, rate) = (240u32, 2u8, 48000u32);
    let mut payload = vec![0u8; frames as usize * ch as usize * 2];
    let (mut seq, mut n) = (0u32, 0u64);
    let start = now_ns();
    while !stop.load(Ordering::Relaxed) {
        if let Some((hz, gain)) = tone {
            for i in 0..frames as usize {
                let t = (n + i as u64) as f64 / rate as f64;
                let v = ((t * hz * std::f64::consts::TAU).sin() * gain.clamp(0.0, 0.2) * 32767.0) as i16;
                for c in 0..ch as usize { payload[(i * ch as usize + c) * 2..][..2].copy_from_slice(&v.to_le_bytes()); }
            }
        }
        let h = AudioHeader { format: 1, channels: ch, sample_rate: rate, seq, frames, capture_ts_ns: now_ns(), payload_len: payload.len() as u32 };
        if s.write_all(&h.encode()).and_then(|_| s.write_all(&payload)).is_err() { return; }
        seq = seq.wrapping_add(1);
        n += frames as u64;
        let due = start + n * 1_000_000_000 / rate as u64;
        let now = now_ns();
        if due > now { thread::sleep(Duration::from_nanos(due - now)); }
    }
}

/// A file-exchange-only session: no video, no display takeover — keep the
/// control connection alive (1 s pings, §8) while the engine pushes and
/// receives files; the transfer progress shows via the engine's own prints.
fn files_only_session(cfg: &Config, mut sess: Session, files: bool) -> Res<Report> {
    let (etx, erx) = mpsc::channel::<Event>();
    let mut reader = sess.control.try_clone()?;
    thread::spawn(move || loop {
        match session::recv(&mut reader) {
            Ok(m) => { if etx.send(Event::Msg(m, now_ns())).is_err() { return; } }
            Err(e) => { let _ = etx.send(Event::Closed(e.to_string())); return; }
        }
    });
    let start = now_ns();
    let end = start + (cfg.secs.max(0.0) * 1e9) as u64;
    let mut rep = Report::default();
    let mut last_ping = start;
    let mut alive = true;
    while alive && now_ns() < end {
        if now_ns() - last_ping > 1_000_000_000 { session::send(&mut sess.control, &Control::Ping { t1: now_ns() })?; last_ping = now_ns(); }
        while let Ok(ev) = erx.try_recv() {
            match ev {
                Event::Msg(Control::Bye { reason }, _) => { eprintln!("receiver said bye: {reason}"); alive = false; }
                Event::Msg(Control::Error { code, msg }, _) => return Err(format!("receiver error: {code} {msg}").into()),
                Event::Msg(_, _) => {}
                Event::Closed(why) => return Err(format!("control connection closed: {why}").into()),
            }
        }
        thread::sleep(Duration::from_millis(100));
    }
    let _ = session::send(&mut sess.control, &Control::Bye { reason: "done".into() });
    if !files { eprintln!("warning: --files-only without a drop folder"); }
    rep.secs = (now_ns() - start) as f64 / 1e9;
    Ok(rep)
}

/// Split rows `[0, H)` into `n` even-height bands.
fn bands(n: usize) -> Vec<(usize, usize)> {
    let base = (H / n) & !1;
    (0..n).map(|i| (i * base, if i == n - 1 { H } else { (i + 1) * base })).collect()
}

fn rect_part(h: &FrameHeader, rects: &[(RectDesc, Vec<u8>)]) -> (FrameHeader, Vec<u8>) {
    let mut payload = Vec::new();
    for (d, data) in rects { payload.extend_from_slice(&d.encode()); payload.extend_from_slice(data); }
    let mut h = h.clone();
    h.rect_count = rects.len() as u16;
    h.payload_len = payload.len() as u32;
    (h, payload)
}

pub fn run(cfg: &Config, mut sess: Session, files: Option<&crate::files::Side>) -> Res<Report> {
    if cfg.files_only {
        return files_only_session(cfg, sess, files.is_some());
    }
    let stripes = sess.stripes;
    let bytes = Arc::new(AtomicU64::new(0));
    let failed = Arc::new(AtomicBool::new(false));
    let stop = Arc::new(AtomicBool::new(false));
    let mut txs: Vec<Sender<(FrameHeader, Vec<u8>)>> = Vec::new();
    let mut handles = Vec::new();
    for s in sess.video.drain(..) {
        let (tx, rx) = mpsc::channel();
        txs.push(tx);
        let (b, f) = (bytes.clone(), failed.clone());
        handles.push(thread::spawn(move || stripe_worker(s, rx, b, f)));
    }
    if let Some(a) = sess.audio.take() {
        let st = stop.clone();
        let tone = cfg.tone_hz.map(|h| (h, cfg.tone_gain));
        handles.push(thread::spawn(move || audio_worker(a, st, tone)));
    }

    // Control reader thread.
    let (etx, erx) = mpsc::channel::<Event>();
    let mut reader = sess.control.try_clone()?;
    thread::spawn(move || loop {
        match session::recv(&mut reader) {
            Ok(m) => { if etx.send(Event::Msg(m, now_ns())).is_err() { return; } }
            Err(e) => { let _ = etx.send(Event::Closed(e.to_string())); return; }
        }
    });

    let mut clock = ClockSync::default();
    let mut rep = Report::default();
    let mut sent_at: HashMap<u64, u64> = HashMap::new(); // seq -> capture_ts_ns
    let mut applied_seq = 0u64;
    let mut seq = 0u64;
    let mut need_full = true;
    let mut pongs = 0;

    // 8 pings at session start, then every second.
    for _ in 0..8 { session::send(&mut sess.control, &Control::Ping { t1: now_ns() })?; }
    let t_wait = now_ns() + 300_000_000;
    while pongs < 8 && now_ns() < t_wait {
        if let Ok(Event::Msg(Control::Pong { t1, t2, t3 }, t4)) = erx.recv_timeout(Duration::from_millis(20)) {
            clock.add(t1, t2, t3, t4); pongs += 1;
        }
    }

    let (session_id, key, ctl_addr) = (sess.session_id, sess.key, sess.ctl_addr);
    let capture_started = AtomicBool::new(false);
    if let Some(k) = &cfg.capture {
        let (w, h, fps, rate, ch) = if k == "camera" { (1280, 720, 30, 0, 0) } else { (0, 0, 0, 48000, 1) };
        session::send(&mut sess.control, &Control::CaptureRequest { kind: k.clone(), w, h, fps, rate, ch })?;
    }
    let mut vblank: Option<(u64, u64)> = None; // (period_ns, last_ns), receiver clock
    let mut last_v = 0u64;
    let quiet = cfg.quiet;
    // set_brightness / set_volume ramps: 20 steps 10 ms apart (100/s, faster than a slider) from 0.5 s in,
    // ending at the target; the receiver should coalesce them.
    let mut script: Vec<(u64, Control)> = Vec::new();
    for i in 0..20u64 {
        let f = (i + 1) as f64 / 20.0;
        let at = 500_000_000 + i * 10_000_000;
        if let Some(b) = cfg.set_brightness { script.push((at, Control::SetBrightness { value: b * (0.5 + 0.5 * f) })); }
        if let Some((v, m)) = cfg.set_volume { script.push((at, Control::SetVolume { value: v * f, muted: m && i == 19 })); }
    }
    script.reverse();
    let mut handle = |ev: Event, rep: &mut Report, clock: &mut ClockSync, sent_at: &mut HashMap<u64, u64>,
                      applied_seq: &mut u64, need_full: &mut bool, vblank: &mut Option<(u64, u64)>| -> Res<bool> {
        match ev {
            Event::Closed(why) => return Err(format!("control connection closed: {why}").into()),
            Event::Msg(m, t4) => match m {
                Control::Pong { t1, t2, t3 } => clock.add(t1, t2, t3, t4),
                Control::CaptureState { kind, on, why } => {
                    println!("receiver capture_state {kind}: on={on} {why}");
                    if on && cfg.capture.as_deref() == Some(kind.as_str()) && !capture_started.swap(true, Ordering::SeqCst) {
                        handles.push(thread::spawn({ let (c, st) = (cfg.clone(), stop.clone()); move || capture_worker(c, kind, session_id, key, ctl_addr, st) }));
                    }
                }
                Control::FrameApplied { seq, rx_ns: _, applied_ns } => {
                    *applied_seq = (*applied_seq).max(seq);
                    rep.applied += 1;
                    if let (Some(c), Some(o)) = (sent_at.get(&seq), clock.offset()) {
                        rep.apply_ms.push((applied_ns as i64 - (*c as i64 + o)) as f64 / 1e6);
                    }
                }
                Control::FramePresented { seq, present_ns } => {
                    rep.presented += 1;
                    if let (Some(c), Some(o)) = (sent_at.get(&seq), clock.offset()) {
                        rep.e2e_ms.push((present_ns as i64 - (*c as i64 + o)) as f64 / 1e6);
                    }
                    sent_at.retain(|k, _| *k + 600 > seq);
                }
                Control::Vblank { period_ns, last_ns } => { if period_ns > 0 { *vblank = Some((period_ns, last_ns)); } }
                Control::Brightness { value } => { if !quiet { println!("receiver brightness {value:.3}"); } }
                Control::Volume { value, muted } => { if !quiet { println!("receiver volume {value:.3}{}", if muted { " (muted)" } else { "" }); } }
                Control::Stats(v) => {
                    if !quiet && v.get("audio_packets").is_some() {
                        let g = |k: &str| v.get(k).cloned().unwrap_or_default();
                        println!("receiver audio: playing {} packets {} queue {} ms pipe {} ms delay ~{} ms underruns {} drops {} gaps {}",
                            g("audio_playing"), g("audio_packets"), g("audio_queue_ms"), g("audio_pipe_ms"), g("audio_delay_ms"), g("audio_underruns"), g("audio_drops"), g("audio_gaps"));
                    }
                }
                Control::RequestFull {} => { *need_full = true; rep.full_requests += 1; }
                Control::Error { code, msg } => return Err(format!("receiver error: {code} {msg}").into()),
                Control::Bye { reason } => { eprintln!("receiver said bye: {reason}"); return Ok(false); }
                _ => {}
            },
        }
        Ok(true)
    };

    let period = 1_000_000_000u64 / cfg.fps.max(1) as u64;
    let start = now_ns();
    let end = start + (cfg.secs * 1e9) as u64;
    let mut next = start;
    let mut canvas = Nv12Canvas::new();
    let nparts = cfg.parts.unwrap_or(stripes.max(2)).max(1);
    let mut last_ping = start;
    let mut last_stat = start;
    let (mut s_sent, mut s_app, mut s_pres, mut s_bytes) = (0u64, 0u64, 0u64, 0u64);
    let (mut s_e2e_from, mut s_apply_from) = (0usize, 0usize);
    let mut alive = true;
    if !cfg.quiet { println!("streaming {}x{}@{} mode={:?} stripes={} parts/frame={} max_inflight={}", W, H, cfg.fps, cfg.mode, stripes, nparts, sess.max_inflight); }

    'frames: while alive && now_ns() < end {
        // pace: free-running at `fps`, or aimed at the receiver's next vblank (`pace_lead_ms`)
        if let (Some(lead), Some((vp, vl)), Some(o)) = (cfg.pace_lead_ms, vblank, clock.offset()) {
            let lead = (lead * 1e6) as u64;
            let now_r = (now_ns() as i64 + o) as u64;
            let mut v = vl + (now_r + lead).saturating_sub(vl).div_ceil(vp) * vp;
            if v <= last_v + vp / 2 { v = last_v + vp; }
            last_v = v;
            next = ((v - lead) as i64 - o) as u64;
        }
        loop {
            let n = now_ns();
            if n >= next { break; }
            let left = next - n;
            if left > 300_000 { thread::sleep(Duration::from_nanos(left - 200_000)); } else { std::hint::spin_loop(); }
        }
        // Stop at a bye: the close that follows it is not an error.
        while alive { let Ok(ev) = erx.try_recv() else { break }; alive &= handle(ev, &mut rep, &mut clock, &mut sent_at, &mut applied_seq, &mut need_full, &mut vblank)?; }
        if !alive { break 'frames; }
        if failed.load(Ordering::SeqCst) { return Err("a video connection failed".into()); }
        // flow control: at most max_inflight frames sent but not yet applied
        let mut waited = 0;
        while seq - applied_seq >= sess.max_inflight as u64 {
            if waited == 0 { rep.flow_stalls += 1; }
            match erx.recv_timeout(Duration::from_millis(5)) {
                Ok(ev) => alive &= handle(ev, &mut rep, &mut clock, &mut sent_at, &mut applied_seq, &mut need_full, &mut vblank)?,
                Err(RecvTimeoutError::Timeout) => { waited += 5; if waited > 3000 { return Err("receiver stopped applying frames (3 s without frame_applied)".into()); } }
                Err(RecvTimeoutError::Disconnected) => return Err("control reader ended".into()),
            }
            if !alive { break 'frames; }
        }
        while script.last().is_some_and(|(at, _)| now_ns() - start >= *at) {
            let (_, m) = script.pop().unwrap();
            session::send(&mut sess.control, &m)?;
        }
        if now_ns() - last_ping > 1_000_000_000 { session::send(&mut sess.control, &Control::Ping { t1: now_ns() })?; last_ping = now_ns(); }

        // build and dispatch frame
        seq += 1;
        let capture = now_ns();
        sent_at.insert(seq, capture);
        let full = need_full || cfg.mode == Mode::Full;
        let mut parts: Vec<(FrameHeader, Vec<u8>)> = Vec::new();
        let tmpl = FrameHeader { kind: FrameKind::Rects, flags: 0, seq, capture_ts_ns: capture, send_ts_ns: 0, canvas_w: W as u16, canvas_h: H as u16,
                                 part_index: 0, part_count: 1, rect_count: 0, payload_len: 0 };
        if full {
            if cfg.mode == Mode::Full { canvas.render(seq); }
            let bs = bands(nparts);
            for (i, (y0, y1)) in bs.iter().enumerate() {
                let mut data = Vec::with_capacity(W * (y1 - y0) * 3 / 2);
                if cfg.mode == Mode::Full { canvas.band(*y0, *y1, &mut data); } else { gen::grey_band(*y0, *y1, &mut data); }
                let d = RectDesc { x: 0, y: *y0 as u16, w: W as u16, h: (y1 - y0) as u16, format: PixelFormat::Nv12, data_len: data.len() as u32 };
                let mut h = tmpl.clone();
                h.flags = FLAG_FULL; h.part_index = i as u16; h.part_count = nparts as u16;
                parts.push(rect_part(&h, &[(d, data)]));
            }
            need_full = false;
        } else {
            let (ox, oy) = gen::box_pos(seq - 1);
            let (nx, ny) = gen::box_pos(seq);
            let (x0, y0) = (ox.min(nx), oy.min(ny));
            let (x1, y1) = (ox.max(nx) + gen::BOX, oy.max(ny) + gen::BOX);
            let mut data = Vec::with_capacity((x1 - x0) * (y1 - y0) * 4);
            gen::bgra_region(seq, x0, y0, x1 - x0, y1 - y0, &mut data);
            let d = RectDesc { x: x0 as u16, y: y0 as u16, w: (x1 - x0) as u16, h: (y1 - y0) as u16, format: PixelFormat::Bgra8, data_len: data.len() as u32 };
            parts.push(rect_part(&tmpl, &[(d, data)]));
        }
        for (i, (h, payload)) in parts.into_iter().enumerate() {
            txs[i % stripes].send((h, payload)).map_err(|_| "stripe worker died")?;
        }
        rep.sent += 1; s_sent += 1;
        next += period;
        let n = now_ns();
        if n > next + period { next = n; } // fell behind: do not burst to catch up

        // stats line once a second
        if n - last_stat >= 1_000_000_000 && !cfg.quiet {
            let dt = (n - last_stat) as f64 / 1e9;
            let b = bytes.load(Ordering::Relaxed);
            s_app = rep.applied - s_app; s_pres = rep.presented - s_pres;
            let mut e = rep.e2e_ms[s_e2e_from..].to_vec(); s_e2e_from = rep.e2e_ms.len();
            let mut a = rep.apply_ms[s_apply_from..].to_vec(); s_apply_from = rep.apply_ms.len();
            println!("t={:>3.0}s sent {:>5.1}/s applied {:>5.1}/s presented {:>5.1}/s {:>6.2} Gbit/s | e2e p50 {:>6.2} p95 {:>6.2} ms | apply p50 {:>6.2} ms | rtt {:>5.2} ms inflight {}",
                (n - start) as f64 / 1e9, s_sent as f64 / dt, s_app as f64 / dt, s_pres as f64 / dt, (b - s_bytes) as f64 * 8.0 / dt / 1e9,
                pct(&mut e, 0.5), pct(&mut e, 0.95), pct(&mut a, 0.5), clock.min_rtt_ns().unwrap_or(0) as f64 / 1e6, seq - applied_seq);
            s_sent = 0; s_bytes = b; last_stat = n;
            s_app = rep.applied; s_pres = rep.presented;
        }
    }
    // Drain feedback for a moment so the last frames are counted.
    let drain_until = now_ns() + 300_000_000;
    while now_ns() < drain_until {
        if let Ok(ev) = erx.recv_timeout(Duration::from_millis(20)) { if handle(ev, &mut rep, &mut clock, &mut sent_at, &mut applied_seq, &mut need_full, &mut vblank).is_err() { break; } }
    }
    let _ = session::send(&mut sess.control, &Control::Bye { reason: "done".into() });
    drop(txs);
    stop.store(true, Ordering::SeqCst);
    for h in handles { let _ = h.join(); }
    rep.bytes = bytes.load(Ordering::Relaxed);
    rep.clock_offset_ns = clock.offset();
    rep.min_rtt_ns = clock.min_rtt_ns();
    rep.secs = (now_ns() - start) as f64 / 1e9;
    Ok(rep)
}
