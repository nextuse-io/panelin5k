// SPDX-License-Identifier: GPL-3.0-only
//! The frame loop, following the macOS `Streamer.swift`:
//!   capture -> [newest wins, damage merged] -> tile diff -> plan -> pack parts -> stripes
//! At most `max_inflight` frames are sent but not yet applied (PROTOCOL.md §5.2). When nothing has
//! changed for 50 ms, lossy (NV12) tiles are refined to lossless BGRA.
use crate::capture::{CaptureHandle, CapturedFrame};
use crate::convert::{self, Image};
use crate::ctl::{Cmd, Ctl};
use crate::keepalive::{ControlWriter, Keepalive};
use crate::link::{self, now_ns, ClockSync, Session};
use crate::pacer::{Decision, VBlankPacer};
use crate::planner::{FramePlan, PlannedRect, PlannerConfig, RectPlanner};
use crate::Res;
use panelin5k_protocol::control::Control;
use panelin5k_protocol::frame::*;
use std::collections::HashMap;
use std::io::{BufWriter, Write};
use std::net::TcpStream;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::mpsc::{self, RecvTimeoutError, Sender};
use std::sync::Arc;
use std::thread;
use std::time::Duration;

pub struct StreamOpts {
    /// Run time in seconds; 0 = until stopped.
    pub secs: f64,
    pub quiet: bool,
    pub refine_quiet_ms: u64,
    pub planner: PlannerConfig,
    pub stop: Arc<AtomicBool>,
    /// Pace to the receiver's vblank (one frame per refresh, applied `lead_ms` early); None = off.
    pub pace_lead_ms: Option<f64>,
    /// The control socket's state: status updates go there, commands come from it.
    pub ctl: Option<Arc<Ctl>>,
    /// The virtual display's Hyprland scale (the receiver's pointer motion is a fraction of its logical size).
    pub scale: f64,
    /// Give up when the oldest unapplied frame is this many seconds old (normally 3). Longer only for slow
    /// development links such as Wi-Fi, where a raw 5K FULL frame (~59 MB) takes seconds.
    pub stall_timeout_s: f64,
}

#[derive(Default, Debug, Clone)]
pub struct Report {
    pub captured: u64,
    pub merged: u64,
    pub sent: u64,
    pub bgra: u64,
    pub nv12: u64,
    pub full: u64,
    pub refine: u64,
    pub applied: u64,
    pub presented: u64,
    pub bytes: u64,
    pub e2e_ms: Vec<f64>,
    pub encode_ms: Vec<f64>,
    /// Capture timestamp to the moment the frame is handed to the stripe threads.
    pub age_ms: Vec<f64>,
    /// Where a frame's time goes (ms): capture ts -> ready, ready -> taken up, taken up -> started, started -> packed,
    /// packed -> applied by the receiver, applied -> presented.
    pub seg: [Vec<f64>; 6],
    pub flow_stalls: u64,
    pub paced: u64,
    pub full_requests: u64,
    pub min_rtt_ns: Option<i64>,
    pub secs: f64,
    pub end: String,
}

pub fn pct(v: &[f64], p: f64) -> f64 {
    if v.is_empty() { return f64::NAN; }
    let mut v = v.to_vec();
    v.sort_by(|a, b| a.partial_cmp(b).unwrap());
    v[((v.len() as f64 - 1.0) * p).round() as usize]
}

/// Per frame in flight: when it passed each stage and (once the receiver says so) was applied, sender clock.
struct Tl { ready: u64, seen: u64, start: u64, packed: u64, applied: u64, full: bool }

type FrameLog = std::cell::RefCell<BufWriter<std::fs::File>>;

/// The stages in ms; they add up to `e2e_ms`. `capture_ms` is the capture timestamp on the sender's clock.
const FRAME_LOG_HEADER: &str = "seq,capture_ms,full,capture,queue,wait,encode,transfer,present,e2e_ms";

fn open_frame_log(path: &std::path::Path) -> std::io::Result<FrameLog> {
    let mut f = BufWriter::new(std::fs::File::create(path)?);
    writeln!(f, "{FRAME_LOG_HEADER}")?;
    Ok(f.into())
}

fn frame_line(seq: u64, ts: u64, t: &Tl, present: i64) -> String {
    let ms = |from: u64, to: i64| (to - from as i64) as f64 / 1e6;
    format!("{seq},{:.3},{},{:.3},{:.3},{:.3},{:.3},{:.3},{:.3},{:.3}", ts as f64 / 1e6, t.full as u8,
        ms(ts, t.ready as i64), ms(t.ready, t.seen as i64), ms(t.seen, t.start as i64), ms(t.start, t.packed as i64),
        ms(t.packed, t.applied as i64), ms(t.applied, present), ms(ts, present))
}

/// A write that fails only loses the line: the log must not end a session.
fn frame_row(log: &FrameLog, seq: u64, ts: u64, t: &Tl, present: i64) {
    let _ = writeln!(log.borrow_mut(), "{}", frame_line(seq, ts, t, present));
}

enum Event { Msg(Control, u64), Closed(String), Frame(Result<CapturedFrame, String>), Cmd(Cmd) }

type Part = (FrameHeader, Vec<(RectDesc, Vec<u8>)>);

/// Payload buffers go back here after they were written to the socket, so a 5K frame does not allocate
/// (and page-fault in) 22 MB every time.
#[derive(Clone, Default)]
pub struct BufPool(Arc<std::sync::Mutex<Vec<Vec<u8>>>>);

impl BufPool {
    pub fn get(&self, cap: usize) -> Vec<u8> {
        let mut free = self.0.lock().unwrap();
        // The smallest buffer that fits, else a new one.
        let pick = free.iter().enumerate().filter(|(_, v)| v.capacity() >= cap).min_by_key(|(_, v)| v.capacity()).map(|(i, _)| i);
        match pick { Some(i) => { let mut v = free.swap_remove(i); v.clear(); v } None => Vec::with_capacity(cap) }
    }
    pub fn put(&self, v: Vec<u8>) {
        let mut free = self.0.lock().unwrap();
        if free.len() < 24 && v.capacity() >= 64 * 1024 { free.push(v); }
    }
}

fn stripe_worker(s: TcpStream, rx: mpsc::Receiver<Part>, bytes: Arc<AtomicU64>, failed: Arc<AtomicBool>, pool: BufPool) {
    let mut w = BufWriter::with_capacity(1 << 20, s);
    while let Ok((mut h, rects)) = rx.recv() {
        h.send_ts_ns = now_ns();
        let mut n = FRAME_HEADER_LEN;
        let r: std::io::Result<()> = (|| {
            w.write_all(&h.encode())?;
            for (d, data) in &rects { w.write_all(&d.encode())?; w.write_all(data)?; n += RECT_DESC_LEN + data.len(); }
            w.flush()
        })();
        if r.is_err() { failed.store(true, Ordering::SeqCst); return; }
        bytes.fetch_add(n as u64, Ordering::Relaxed);
        for (_, data) in rects { pool.put(data); }
    }
}

/// Builds the rect payloads for a plan from `img` and splits them into parts (macOS `Streamer.send`):
/// a FULL frame becomes one band per stripe; otherwise rects go largest-first onto the least-loaded part,
/// one part when the frame is under 512 KiB.
fn pack(plan: &FramePlan, img: &Image, plane: Option<&[u8]>, stripes: usize, pool: &BufPool) -> Vec<Vec<(RectDesc, Vec<u8>)>> {
    let (w, h) = (img.w, img.h);
    let mut rects = plan.rects.clone();
    if plan.flags & FLAG_FULL != 0 && stripes > 1 && rects.len() == 1 {
        let band = (h / stripes) & !1;
        rects = (0..stripes).map(|i| PlannedRect { x: 0, y: i * band, w, h: if i == stripes - 1 { h - i * band } else { band }, format: rects[0].format }).collect();
    }
    let mut entries: Vec<(RectDesc, Vec<u8>)> = rects.iter().map(|r| entry(r, img, plane, pool)).collect();
    let total: usize = entries.iter().map(|e| e.1.len() + RECT_DESC_LEN).sum();
    let n = if total < 512 * 1024 { 1 } else { stripes.min(entries.len()).max(1) };
    entries.sort_by_key(|e| std::cmp::Reverse(e.1.len()));
    let mut parts: Vec<Vec<(RectDesc, Vec<u8>)>> = (0..n).map(|_| Vec::new()).collect();
    let mut load = vec![0usize; n];
    for e in entries {
        let i = (0..n).min_by_key(|&i| load[i]).unwrap();
        load[i] += e.1.len() + RECT_DESC_LEN;
        parts[i].push(e);
    }
    parts
}

/// `plane`: a finished NV12 plane of the whole frame (a capture that converts on the GPU); NV12 rects are cut out of it.
fn entry(r: &PlannedRect, img: &Image, plane: Option<&[u8]>, pool: &BufPool) -> (RectDesc, Vec<u8>) {
    let mut data = pool.get(r.byte_count());
    match r.format {
        PixelFormat::Nv12 => match plane {
            Some(p) => convert::nv12_rect_from_plane(p, img.w, img.h, r.x, r.y, r.w, r.h, &mut data),
            None => convert::nv12_rect(img, r.x, r.y, r.w, r.h, &mut data),
        },
        _ => convert::bgra_rect(img, r.x, r.y, r.w, r.h, &mut data),
    }
    (RectDesc { x: r.x as u16, y: r.y as u16, w: r.w as u16, h: r.h as u16, format: r.format, data_len: data.len() as u32 }, data)
}

/// Like `pack`, but hands each part to `on_part(index, count, rects)` as soon as it exists. A FULL frame is one band
/// per stripe: band 0 is on the wire while band 1 is still being converted (the wire time overlaps the conversion).
fn pack_send(plan: &FramePlan, img: &Image, plane: Option<&[u8]>, stripes: usize, pool: &BufPool,
             on_part: &mut dyn FnMut(usize, usize, Vec<(RectDesc, Vec<u8>)>) -> Res<()>) -> Res<()> {
    if plan.flags & FLAG_FULL != 0 && stripes > 1 && plan.rects.len() == 1 {
        let (w, h, f) = (img.w, img.h, plan.rects[0].format);
        // Two bands per stripe (part i goes on stripe i % stripes, PROTOCOL.md 6.5): the first one is on the wire sooner.
        let n = stripes * 2;
        let band = (h / n) & !1;
        for i in 0..n {
            let r = PlannedRect { x: 0, y: i * band, w, h: if i == n - 1 { h - i * band } else { band }, format: f };
            on_part(i, n, vec![entry(&r, img, plane, pool)])?;
        }
        return Ok(());
    }
    let parts = pack(plan, img, plane, stripes, pool);
    let n = parts.len();
    for (i, p) in parts.into_iter().enumerate() { on_part(i, n, p)?; }
    Ok(())
}

pub fn run(mut sess: Session, cap: CaptureHandle, opts: &StreamOpts) -> Res<Report> {
    let (w, h) = (cap.w, cap.h);
    if w != sess.display.w as usize || h != sess.display.h as usize {
        return Err(format!("captured output is {w}x{h}, the receiver wants {}x{}", sess.display.w, sess.display.h).into());
    }
    let stripes = sess.stripes;
    let bytes = Arc::new(AtomicU64::new(0));
    let failed = Arc::new(AtomicBool::new(false));
    let pool = BufPool::default();
    let mut txs: Vec<Sender<Part>> = Vec::new();
    for (i, s) in sess.video.drain(..).enumerate() {
        let (tx, rx) = mpsc::channel();
        txs.push(tx);
        let (b, f, p) = (bytes.clone(), failed.clone(), pool.clone());
        thread::Builder::new().name(format!("stripe{i}")).spawn(move || stripe_worker(s, rx, b, f, p))?;
    }

    // One event channel: control messages (reader thread) and captured frames (forwarder thread).
    let (etx, erx) = mpsc::channel::<Event>();
    let mut reader = sess.control.try_clone()?;
    let tx = etx.clone();
    thread::spawn(move || loop {
        match link::recv(&mut reader) {
            Ok(m) => { if tx.send(Event::Msg(m, now_ns())).is_err() { return; } }
            Err(e) => { let _ = tx.send(Event::Closed(e.to_string())); return; }
        }
    });
    let frames = cap.frames;
    let tx = etx.clone();
    thread::spawn(move || { while let Ok(f) = frames.recv() { if tx.send(Event::Frame(f)).is_err() { return; } } });
    if let Some(c) = &opts.ctl {
        let tx = std::sync::Mutex::new(etx.clone());
        c.attach_session(Box::new(move |cmd| { let _ = tx.lock().unwrap().send(Event::Cmd(cmd)); }));
    }
    drop(etx);
    let ctl = opts.ctl.clone();
    let cap = CaptureHandle { frames: mpsc::channel().1, ..cap }; // frames now arrive through `erx`
    let r = run_loop(&mut sess, cap, opts, erx, txs, bytes, failed, pool, w, h, stripes, ctl.as_deref());
    if let Some(c) = &ctl { c.detach_session(); }
    r
}

#[allow(clippy::too_many_arguments)]
fn run_loop(sess: &mut Session, cap: CaptureHandle, opts: &StreamOpts, erx: mpsc::Receiver<Event>, txs: Vec<Sender<Part>>,
            bytes: Arc<AtomicU64>, failed: Arc<AtomicBool>, pool: BufPool, w: usize, h: usize, stripes: usize, ctl: Option<&Ctl>) -> Res<Report> {
    let cap = CaptureHandle { frames: mpsc::channel().1, ..cap };

    let mut planner = RectPlanner::new(w, h, 64, opts.planner);
    let tiles = planner.tile_count();
    let mut clock = ClockSync::default();
    let mut rep = Report::default();
    let mut capture_ts: HashMap<u64, u64> = HashMap::new();
    let (mut seq, mut applied_seq) = (0u64, 0u64);
    let mut need_full = true;
    let mut reference: Option<usize> = None;
    let mut ref_plane = false; // the reference buffer has a finished NV12 plane
    let mut pending: Option<(CapturedFrame, Vec<bool>)> = None;
    let mut last_change = now_ns();
    let maps = cap.maps.clone();
    let cstats = cap.stats.clone();
    let mut wcs = [0u64; 5]; // capture counters at the start of the per-second window
    let img = |i: usize| Image { px: maps[i].bytes(), stride: cap.stride, w, h, swap_rb: cap.swap_rb, xtiled: cap.xtiled };

    // Pings (the receiver drops a session after 3 s without traffic) come from their own thread, not from this loop:
    // converting a full 5K frame alone keeps the loop busy for about a second, and a stall of 3 s ended sessions.
    let wr = ControlWriter::new(sess.control.try_clone()?);
    for _ in 0..8 { wr.send(&Control::Ping { t1: now_ns() })?; }
    let _keepalive = Keepalive::start(wr.clone(), Duration::from_secs(1))?;
    let start = now_ns();
    let end = if opts.secs > 0.0 { start + (opts.secs * 1e9) as u64 } else { u64::MAX };
    let mut last_stat = start;
    let mut held = crate::latency::HeldMin::default();
    let mut win = Report::default(); // counters at the start of the per-second window
    let (mut win_e2e, mut win_enc, mut win_age) = (0usize, 0usize, 0usize);
    let mut stalled = false;
    let mut tl: HashMap<u64, Tl> = HashMap::new();
    let mut win_seg = [0usize; 6];
    let mut pace_on = opts.pace_lead_ms.is_some();
    let mut max_inflight = sess.max_inflight as u64;
    let mut pacer = VBlankPacer::default();
    pacer.lead_ns = (opts.pace_lead_ms.unwrap_or(7.0) * 1e6) as i64;
    let mut starts: HashMap<u64, u64> = HashMap::new(); // seq -> pipeline start (pacer measurement)
    let mut pace_until = 0u64;
    let mut evs: Vec<Event> = Vec::new();

    // P5K_FRAME_LOG=<file>: one CSV line per shown frame, to find what makes the slow ones slow.
    let frame_log = std::env::var_os("P5K_FRAME_LOG").and_then(|p| match open_frame_log(p.as_ref()) {
        Ok(f) => Some(f),
        Err(e) => { eprintln!("frame log off: {e}"); None }
    });
    let quiet = opts.quiet;
    let injector = if sess.receiver_caps.iter().any(|c| c == "input") {
        match crate::input::Injector::start((w as f64 / opts.scale.max(0.1), h as f64 / opts.scale.max(0.1))) {
            Ok(i) => {
                let allowed = ctl.map_or(true, |c| c.input_allowed.load(Ordering::Relaxed));
                wr.send(&Control::InputState { on: allowed, why: if allowed { String::new() } else { "disabled".into() }, rel: true })?;
                Some(i)
            }
            Err(e) => {
                if !quiet { println!("input from the receiver is off: {e}"); }
                wr.send(&Control::InputState { on: false, why: "unsupported".into(), rel: true })?;
                None
            }
        }
    } else { None };
    let mut input_told = ctl.map_or(true, |c| c.input_allowed.load(Ordering::Relaxed));
    let handle = |ev: Event, rep: &mut Report, clock: &mut ClockSync, pending: &mut Option<(CapturedFrame, Vec<bool>)>,
                      applied_seq: &mut u64, need_full: &mut bool, capture_ts: &mut HashMap<u64, u64>,
                      pacer: &mut VBlankPacer, starts: &mut HashMap<u64, u64>, tl: &mut HashMap<u64, Tl>| -> Res<bool> {
        match ev {
            Event::Closed(why) => return Err(format!("control connection closed: {why}").into()),
            Event::Frame(Err(e)) => return Err(e.into()),
            Event::Cmd(_) => {}
            Event::Frame(Ok(mut f)) => {
                f.seen_ns = now_ns();
                rep.captured += 1;
                let mut cand = planner_candidates(w, h, &f.damage);
                if let Some((old, oc)) = pending.take() {
                    // newest wins: the skipped frame's damage stays a candidate
                    for i in 0..cand.len() { cand[i] |= oc[i]; }
                    let _ = cap.free.send(old.buf);
                    rep.merged += 1;
                }
                *pending = Some((f, cand));
            }
            Event::Msg(m, t4) => match m {
                Control::Pong { t1, t2, t3 } => clock.add(t1, t2, t3, t4),
                Control::FrameApplied { seq, applied_ns, .. } => {
                    *applied_seq = (*applied_seq).max(seq);
                    rep.applied += 1;
                    if let (Some(st), Some(o)) = (starts.remove(&seq), clock.offset()) { pacer.observe(st, applied_ns, o); }
                    if let (Some(t), Some(o)) = (tl.get_mut(&seq), clock.offset()) {
                        t.applied = (applied_ns as i64 - o).max(0) as u64;
                        rep.seg[4].push((t.applied as i64 - t.packed as i64) as f64 / 1e6);
                    }
                    starts.retain(|k, _| *k > seq);
                }
                Control::Vblank { period_ns, last_ns } => pacer.vblank(period_ns, last_ns),
                Control::FramePresented { seq, present_ns } => {
                    rep.presented += 1;
                    if let (Some(c), Some(o)) = (capture_ts.get(&seq), clock.offset()) {
                        rep.e2e_ms.push((present_ns as i64 - (*c as i64 + o)) as f64 / 1e6);
                    }
                    if let (Some(t), Some(o)) = (tl.get(&seq), clock.offset()) {
                        if t.applied != 0 {
                            let present = present_ns as i64 - o;
                            rep.seg[5].push((present - t.applied as i64) as f64 / 1e6);
                            if let (Some(log), Some(&ts)) = (&frame_log, capture_ts.get(&seq)) { frame_row(log, seq, ts, t, present); }
                        }
                    }
                    tl.retain(|k, _| *k + 600 > seq);
                    capture_ts.retain(|k, _| *k + 600 > seq);
                }
                Control::RequestFull {} => { *need_full = true; rep.full_requests += 1; }
                Control::Brightness { value } => {
                    if let Some(c) = ctl { c.update(serde_json::json!({ "brightness": value })); }
                    if !quiet { println!("receiver brightness {value:.3}"); }
                }
                Control::Volume { value, muted } => {
                    if let Some(c) = ctl { c.update(serde_json::json!({ "volume": { "value": value, "muted": muted } })); }
                    if !quiet { println!("receiver volume {value:.3}{}", if muted { " (muted)" } else { "" }); }
                }
                Control::InputActive { .. } | Control::InputPtr { .. } | Control::InputRel { .. } | Control::InputBtn { .. } | Control::InputScroll { .. }
                | Control::InputKey { .. } | Control::InputRelease {} => {
                    if let Control::InputActive { on } = &m { if let Some(c) = ctl { c.set_input(None, Some(*on)); } }
                    if ctl.map_or(true, |c| c.input_allowed.load(Ordering::Relaxed)) { if let Some(i) = &injector { i.handle(&m); } }
                }
                Control::CaptureState { kind, on, why } => { if let Some(c) = ctl { c.on_capture_state(&kind, on, &why); } }
                Control::Error { code, msg } => return Err(format!("receiver error: {code} {msg}").into()),
                Control::Bye { reason } => { rep.end = format!("receiver said bye: {reason}"); return Ok(false); }
                _ => {}
            },
        }
        Ok(true)
    };

    let mut alive = true;
    while alive {
        let now = now_ns();
        if opts.stop.load(Ordering::Relaxed) { rep.end = "stopped".into(); break; }
        if now >= end { rep.end = "time limit".into(); break; }
        if failed.load(Ordering::SeqCst) { return Err("a video connection failed".into()); }
        // Wait for the next event, or until refinement is due.
        let refine_due = last_change + opts.refine_quiet_ms * 1_000_000;
        let wait_ns = if planner.has_lossy_tiles() && pending.is_none() { refine_due.saturating_sub(now).max(1_000_000) } else { 100_000_000 };
        let can_send = seq - applied_seq < max_inflight;
        let paced = pace_until > now;
        let wait_ns = if paced && can_send { wait_ns.min(pace_until - now) } else { wait_ns };
        if pending.is_none() || !can_send || paced {
            match erx.recv_timeout(Duration::from_nanos(wait_ns.clamp(100_000, 100_000_000))) {
                Ok(ev) => evs.push(ev),
                Err(RecvTimeoutError::Timeout) => {}
                Err(RecvTimeoutError::Disconnected) => return Err("event sources ended".into()),
            }
        }
        while let Ok(ev) = erx.try_recv() { evs.push(ev); }
        for ev in evs.drain(..) {
            if !alive { break; }
            match ev {
                Event::Cmd(Cmd::Disconnect) => { rep.end = "disconnected on the sender".into(); alive = false; }
                Event::Cmd(Cmd::Brightness(v)) => wr.send(&Control::SetBrightness { value: v })?,
                Event::Cmd(Cmd::Volume(v, m)) => wr.send(&Control::SetVolume { value: v, muted: m })?,
                Event::Cmd(Cmd::Send(m)) => wr.send(&m)?,
                Event::Cmd(Cmd::Tune(k, v)) => match k.as_str() {
                    "pace_lead" => pacer.lead_ns = (v * 1e6) as i64,
                    "pacing" => pace_on = v != 0.0,
                    "inflight" => max_inflight = (v as u64).clamp(1, sess.max_inflight as u64),
                    _ => {}
                },
                ev => alive &= handle(ev, &mut rep, &mut clock, &mut pending, &mut applied_seq, &mut need_full, &mut capture_ts, &mut pacer, &mut starts, &mut tl)?,
            }
        }
        if !alive { break; }

        let now = now_ns();
        if seq - applied_seq >= max_inflight {
            if !stalled && pending.is_some() { rep.flow_stalls += 1; stalled = true; }
            if now - capture_ts.get(&(applied_seq + 1)).copied().unwrap_or(now) > (opts.stall_timeout_s * 1e9) as u64 && seq > applied_seq {
                return Err(format!("receiver stopped applying frames ({} s without frame_applied; a slow link needs --stall-timeout S)", opts.stall_timeout_s).into());
            }
        } else {
            stalled = false;
            // Something to send? Then ask the pacer whether this vblank slot is still free.
            let refine_now = planner.has_lossy_tiles() && now >= refine_due && reference.is_some();
            let want = pending.is_some() || (need_full && reference.is_some()) || refine_now;
            let mut slot = None;
            let mut go = want && now >= pace_until;
            if go && pace_on {
                match pacer.admit(now, clock.offset()) {
                    Decision::Go(s) => slot = s,
                    Decision::Wait(t) => { pace_until = t; go = false; rep.paced += 1; }
                }
            }
            let pump_start = now;
            // Choose what to send: a new capture, a full frame on request, or a refinement.
            let mut job: Option<(FramePlan, usize, u64, u64, u64)> = None;
            if !go {
            } else if let Some((f, cand)) = pending.take() {
                let t0 = now_ns();
                let force = need_full || reference.is_none();
                // When the compositor damaged (almost) every tile, as under full-screen video, the diff only confirms it.
                let damaged = cand.iter().filter(|c| **c).count();
                // A capture that already converted on its GPU (`f.nv12`) did not read the BGRA pixels back: its damage is what changed.
                let changed = if force { vec![true; tiles] } else if damaged * 10 >= tiles * 9 || f.nv12 { cand } else {
                    let mut c = convert::diff_tiles(&img(f.buf), &img(reference.unwrap()), &cand, planner.tiles_x, 64);
                    // Pixels of lossy tiles in the reference may be missing (`prepare_bgra`): such a tile cannot be compared, so it is sent again.
                    if cap.lazy_bgra() { for i in 0..tiles { if cand[i] && planner.is_lossy(i) { c[i] = true; } } }
                    c
                };
                let plan = planner.plan(&changed, force);
                rep.encode_ms.push((now_ns() - t0) as f64 / 1e6);
                if let Some(old) = reference.replace(f.buf) { let _ = cap.free.send(old); }
                ref_plane = f.nv12;
                if force { need_full = false; }
                if let Some(p) = plan { last_change = now_ns(); job = Some((p, f.buf, f.ts_ns, f.ready_ns, f.seen_ns)); }
            } else if let (true, Some(r)) = (need_full, reference) {
                need_full = false;
                last_change = now_ns();
                job = planner.plan(&vec![true; tiles], true).map(|p| (p, r, now_ns(), 0, 0));
            } else if let (true, Some(r)) = (refine_now, reference) {
                job = planner.refine_plan().map(|p| (p, r, now_ns(), 0, 0));
            }
            if let Some((plan, buf, ts, ready, seen)) = job {
                let t0 = now_ns();
                seq += 1;
                rep.age_ms.push(now_ns().saturating_sub(ts) as f64 / 1e6);
                let image = img(buf);
                // NV12 rects come from the capture's finished plane when it has one for this buffer; every other rect is read from the
                // BGRA pixels, which a capture that skipped them has to fill in first.
                let plane = if Some(buf) == reference && ref_plane { cap.plane(buf) } else { None };
                let need: Vec<crate::capture::Rect> = plan.rects.iter().filter(|r| r.format != PixelFormat::Nv12 || plane.is_none())
                    .map(|r| (r.x as i32, r.y as i32, r.w as i32, r.h as i32)).collect();
                if !need.is_empty() { cap.prepare_bgra(buf, &need); }
                let mut send_part = |i: usize, n: usize, rects: Vec<(RectDesc, Vec<u8>)>| -> Res<()> {
                    let hd = FrameHeader { kind: FrameKind::Rects, flags: plan.flags, seq, capture_ts_ns: ts, send_ts_ns: 0, canvas_w: w as u16, canvas_h: h as u16,
                        part_index: i as u16, part_count: n as u16, rect_count: rects.len() as u16, payload_len: rects.iter().map(|r| RECT_DESC_LEN + r.1.len()).sum::<usize>() as u32 };
                    txs[i % stripes].send((hd, rects)).map_err(|_| "stripe worker ended")?;
                    Ok(())
                };
                pack_send(&plan, &image, plane, stripes, &pool, &mut send_part)?;
                if let Some(e) = rep.encode_ms.last_mut() { if plan.flags & FLAG_REFINE == 0 { *e += (now_ns() - t0) as f64 / 1e6; } }
                let packed = now_ns();
                capture_ts.insert(seq, ts);
                starts.insert(seq, pump_start);
                if ready != 0 {
                    tl.insert(seq, Tl { packed, applied: 0, ready, seen, start: pump_start, full: plan.flags & FLAG_FULL != 0 });
                    rep.seg[0].push(ready.saturating_sub(ts) as f64 / 1e6);
                    rep.seg[1].push(seen.saturating_sub(ready) as f64 / 1e6);
                    rep.seg[2].push(pump_start.saturating_sub(seen) as f64 / 1e6);
                    rep.seg[3].push(packed.saturating_sub(pump_start) as f64 / 1e6);
                }
                pacer.commit(slot);
                rep.sent += 1;
                if plan.flags & FLAG_FULL != 0 { rep.full += 1 } else if plan.flags & FLAG_REFINE != 0 { rep.refine += 1 }
                else if plan.needs_nv12() { rep.nv12 += 1 } else { rep.bgra += 1 }
            }
        }

        // The panel's switch for the receiver's keyboard and mouse takes effect at once: tell the receiver, drop held keys.
        if let (Some(c), Some(i)) = (ctl, &injector) {
            let allowed = c.input_allowed.load(Ordering::Relaxed);
            if allowed != input_told {
                input_told = allowed;
                if !allowed { i.release_all(); c.set_input(None, Some(false)); }
                wr.send(&Control::InputState { on: allowed, why: if allowed { String::new() } else { "disabled".into() }, rel: true })?;
            }
        }
        let now = now_ns();
        if now - last_stat >= 1_000_000_000 {
            let dt = (now - last_stat) as f64 / 1e9;
            let b = bytes.load(Ordering::Relaxed);
            let cs = [cstats.n.load(Ordering::Relaxed), cstats.wait_ready_ns.load(Ordering::Relaxed), cstats.wait_free_ns.load(Ordering::Relaxed),
                      cstats.gap_ns.load(Ordering::Relaxed), cstats.damage_px.load(Ordering::Relaxed)];
            let cn = (cs[0] - wcs[0]).max(1) as f64;
            let (c_ready, c_free, c_gap) = ((cs[1] - wcs[1]) as f64 / cn / 1e6, (cs[2] - wcs[2]) as f64 / cn / 1e6, (cs[3] - wcs[3]) as f64 / cn / 1e6);
            let c_dmg = (cs[4] - wcs[4]) as f64 / cn / 1e6;
            wcs = cs;
            if !opts.quiet {
                let e = &rep.e2e_ms[win_e2e..];
                let enc = &rep.encode_ms[win_enc..];
                println!("t={:>4.0}s cap {:>3} sent {:>3} (bgra {} nv12 {} full {} refine {}) merged {} paced {} | {:>5.2} Gbit/s | encode p50 {:>5.1} ms | e2e p50 {:>5.1} p95 {:>5.1} ms | rtt {:.2} ms pipe {:.1} ms {:.1} Hz inflight {} stalls {} | cap ready {:.1} free {:.1} gap {:.1} ms dmg {:.1} Mpx age p50 {:.1} ms",
                    (now - start) as f64 / 1e9, rep.captured - win.captured, rep.sent - win.sent, rep.bgra - win.bgra, rep.nv12 - win.nv12, rep.full - win.full,
                    rep.refine - win.refine, rep.merged - win.merged, rep.paced - win.paced, (b - win.bytes) as f64 * 8.0 / dt / 1e9, pct(enc, 0.5), pct(e, 0.5), pct(e, 0.95),
                    clock.min_rtt_ns().unwrap_or(0) as f64 / 1e6, pacer.pipeline_ms(), pacer.refresh_hz(), seq - applied_seq, rep.flow_stalls - win.flow_stalls,
                    c_ready, c_free, c_gap, c_dmg, pct(&rep.age_ms[win_age..], 0.5));
            }
            if let Some(c) = ctl {
                let e = &rep.e2e_ms[win_e2e..];
                let enc = &rep.encode_ms[win_enc..];
                let f = |x: f64| if x.is_finite() { serde_json::json!((x * 100.0).round() / 100.0) } else { serde_json::Value::Null };
                let held_ms = held.add(pct(e, 0.5), (now - start) as f64 / 1e9);
                let lat_fr = if held_ms.is_finite() { serde_json::json!(crate::latency::frames(held_ms)) } else { serde_json::Value::Null };
                if crate::latency::debug() {
                    crate::latency::log(&format!("sec t={:.0}: e2e p50 {:.1} p95 {:.1} ms ({} fr) | encode p50 {:.1} ms | rtt {:.2} ms pipe {:.1} ms {:.1} Hz | sent {} cap {} merged {} paced {} inflight {} stalls {} | cap ready {:.1} free {:.1} gap {:.1} ms | {:.2} Gbit/s",
                        (now - start) as f64 / 1e9, pct(e, 0.5), pct(e, 0.95), crate::latency::frames(pct(e, 0.5)), pct(enc, 0.5),
                        clock.min_rtt_ns().unwrap_or(0) as f64 / 1e6, pacer.pipeline_ms(), pacer.refresh_hz(),
                        rep.sent - win.sent, rep.captured - win.captured, rep.merged - win.merged, rep.paced - win.paced, seq - applied_seq, rep.flow_stalls - win.flow_stalls,
                        c_ready, c_free, c_gap, (b - win.bytes) as f64 * 8.0 / dt / 1e9));
                    crate::latency::log(&format!("rolling-min 10 s: {:.1} ms = {}", held_ms, crate::latency::frames_text(held_ms)));
                }
                c.update(serde_json::json!({ "stats": {
                    "updates": rep.sent - win.sent, "bytes": b - win.bytes, "fps": f((rep.sent - win.sent) as f64 / dt), "captured_fps": f((rep.captured - win.captured) as f64 / dt),
                    "gbit_s": f((b - win.bytes) as f64 * 8.0 / dt / 1e9), "e2e_ms_p50": f(pct(e, 0.5)), "e2e_ms_p95": f(pct(e, 0.95)),
                    "encode_ms_p50": f(pct(enc, 0.5)), "refresh_hz": f(pacer.refresh_hz()), "pipeline_ms": f(pacer.pipeline_ms()),
                    "rtt_ms": f(clock.min_rtt_ns().unwrap_or(0) as f64 / 1e6), "inflight": seq - applied_seq,
                    "cap_ready_ms": f(c_ready), "cap_free_ms": f(c_free), "cap_gap_ms": f(c_gap), "cap_damage_mpx": f(c_dmg),
                    "age_ms_p50": f(pct(&rep.age_ms[win_age..], 0.5)),
                    "seg_ms": { "ts_ready": f(pct(&rep.seg[0][win_seg[0]..], 0.5)), "ready_seen": f(pct(&rep.seg[1][win_seg[1]..], 0.5)),
                        "seen_start": f(pct(&rep.seg[2][win_seg[2]..], 0.5)), "start_packed": f(pct(&rep.seg[3][win_seg[3]..], 0.5)),
                        "packed_applied": f(pct(&rep.seg[4][win_seg[4]..], 0.5)), "applied_present": f(pct(&rep.seg[5][win_seg[5]..], 0.5)) },
                    "latency_frames": lat_fr, "debug": crate::latency::debug(),
                    "sent": rep.sent, "full": rep.full, "refine": rep.refine, "paced": rep.paced, "stalls": rep.flow_stalls,
                } }));
            }
            win = Report { bytes: b, ..rep.clone_counts() };
            (win_e2e, win_enc, win_age) = (rep.e2e_ms.len(), rep.encode_ms.len(), rep.age_ms.len());
            for i in 0..6 { win_seg[i] = rep.seg[i].len(); }
            last_stat = now;
        }
    }
    let _ = wr.send(&Control::Bye { reason: if rep.end.is_empty() { "done".into() } else { rep.end.clone() } });
    drop(txs);
    rep.bytes = bytes.load(Ordering::Relaxed);
    rep.min_rtt_ns = clock.min_rtt_ns();
    rep.secs = (now_ns() - start) as f64 / 1e9;
    Ok(rep)
}

fn planner_candidates(w: usize, h: usize, damage: &[crate::capture::Rect]) -> Vec<bool> {
    let (tx, ty) = (w.div_ceil(64), h.div_ceil(64));
    let mut m = vec![false; tx * ty];
    for &(x, y, rw, rh) in damage {
        let (x0, y0) = (x.max(0) as usize, y.max(0) as usize);
        let (x1, y1) = (((x + rw).max(0) as usize).min(w), ((y + rh).max(0) as usize).min(h));
        if x1 <= x0 || y1 <= y0 { continue; }
        for t in y0 / 64..=(y1 - 1) / 64 { for s in x0 / 64..=(x1 - 1) / 64 { m[t * tx + s] = true; } }
    }
    m
}

impl Report {
    fn clone_counts(&self) -> Report {
        Report { captured: self.captured, merged: self.merged, sent: self.sent, bgra: self.bgra, nv12: self.nv12, full: self.full, refine: self.refine,
            applied: self.applied, presented: self.presented, flow_stalls: self.flow_stalls, paced: self.paced, full_requests: self.full_requests, ..Default::default() }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn frame_log_stages_add_up_to_the_latency() {
        let ms = 1_000_000u64;
        let t = Tl { ready: 112 * ms, seen: 113 * ms, start: 115 * ms, packed: 117 * ms, applied: 126 * ms, full: true };
        let line = frame_line(7, 100 * ms, &t, 130 * ms as i64);
        assert_eq!(line.split(',').count(), FRAME_LOG_HEADER.split(',').count());
        assert_eq!(line, "7,100.000,1,12.000,1.000,2.000,2.000,9.000,4.000,30.000");
    }
}
