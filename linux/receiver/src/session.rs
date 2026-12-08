// SPDX-License-Identifier: GPL-3.0-only
//! One control connection: hello, pairing (§4.3), auth (§4.4), start, then the live control loop.
use crate::backend::{AppliedFrame, SessionCtx};
use crate::clock::now_ns;
use crate::ctl::{CtlReader, CtlTx, RecvErr};
use crate::server::{Active, SessionSummary, Shared};
use crate::stats::{spawn_reporter, Stats};
use crate::store::{random, uuid_string};
use panelin5k_protocol::control::*;
use panelin5k_protocol::crypto::*;
use std::net::TcpStream;
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread::JoinHandle;
use std::sync::mpsc::sync_channel;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

type R<T> = Result<T, String>;

fn want(r: &mut CtlReader, timeout: Duration, what: &str) -> R<Control> {
    let end = Instant::now() + timeout;
    loop {
        let left = end.saturating_duration_since(Instant::now());
        match r.next(left) {
            Ok(Some(Control::Unknown)) => continue,
            Ok(Some(m)) => return Ok(m),
            Ok(None) => return Err(format!("timed out waiting for {what}")),
            Err(RecvErr::Closed) => return Err(format!("connection closed while waiting for {what}")),
            Err(RecvErr::Proto(e)) => return Err(format!("protocol error: {e}")),
        }
    }
}

fn err_msg(tx: &CtlTx, code: &str, msg: &str) { let _ = tx.send(&Control::Error { code: code.into(), msg: msg.into() }); }

/// Releases the single-sender slot (and the mDNS busy flag) however the session ends.
struct BusyGuard(Arc<Shared>);
impl Drop for BusyGuard {
    fn drop(&mut self) {
        *self.0.active.lock().unwrap() = None;
        self.0.cfg.panel.set_sender(None);
        if self.0.cfg.panel.pairing().is_some() { self.0.cfg.panel.set_pairing(None); }
        self.0.files.set_session(None); // file exchange follows the session
        self.0.busy.store(false, Ordering::SeqCst);
        if let Some(a) = self.0.advertiser.lock().unwrap().as_mut() { a.set_busy(false); }
    }
}

pub fn handle_control(shared: Arc<Shared>, stream: TcpStream, iface: Option<String>) {
    let _ = stream.set_nodelay(true);
    // The sender's address drives the files channel's outbound pushes (§5.7).
    let peer = stream.peer_addr().ok();
    let tx = CtlTx::new(match stream.try_clone() { Ok(s) => s, Err(_) => return });
    let mut rd = CtlReader::new(stream);
    let mut guard: Option<BusyGuard> = None;
    let mut summary = SessionSummary::default();
    let res = run(&shared, &tx, &mut rd, iface, peer, &mut guard, &mut summary);
    if let Err(e) = &res { log::info!("control session ended: {e}"); }
    summary.ended = res.err().unwrap_or_else(|| "closed".into());
    tx.close();
    if guard.is_some() { shared.ui.session(None); shared.record(summary); }
    drop(guard);
}

/// Answer capture requests and follow the user's switches: grants, refusals and revocations go out once per change.
fn capture_tick(panel: &crate::panel::Panel, active: &Active, tx: &CtlTx) {
    let mut c = active.capture.lock().unwrap();
    let kinds: Vec<String> = c.wanted.keys().cloned().collect();
    for kind in kinds {
        let (on, why) = if !panel.capture_available(&kind) { (false, "no_device") } else if !panel.capture_enabled(&kind) { (false, "disabled") } else { (true, "") };
        if on { c.granted.insert(kind.clone()); } else {
            c.granted.remove(&kind);
            if let Some(s) = c.conns.remove(&kind) { let _ = s.shutdown(std::net::Shutdown::Both); }
        }
        if c.told.get(&kind) != Some(&(on, why.to_string())) {
            c.told.insert(kind.clone(), (on, why.to_string()));
            let _ = tx.send(&Control::CaptureState { kind, on, why: why.to_string() });
        }
    }
}

fn run(shared: &Arc<Shared>, tx: &CtlTx, rd: &mut CtlReader, iface: Option<String>, peer: Option<std::net::SocketAddr>, guard: &mut Option<BusyGuard>, summary: &mut SessionSummary) -> R<()> {
    let cfg = &shared.cfg;
    let Control::Hello { proto, sender_id, name, max_stripes, files_only, caps, .. } = want(rd, Duration::from_secs(5), "hello")? else { return Err("expected hello".into()) };
    if proto != 1 { err_msg(tx, "proto", "unsupported protocol version"); return Err(format!("sender speaks protocol {proto}")); }
    if !cfg.panel.receiving() { err_msg(tx, "busy", "receiving is turned off on the receiver"); return Err("receiving is off".into()); }
    if shared.busy.compare_exchange(false, true, Ordering::SeqCst, Ordering::SeqCst).is_err() { err_msg(tx, "busy", "another sender is connected"); return Err("busy".into()); }
    *guard = Some(BusyGuard(shared.clone()));
    if let Some(a) = shared.advertiser.lock().unwrap().as_mut() { a.set_busy(true); }
    summary.sender = name.clone();
    let sid = uuid_bytes(&sender_id).ok_or("bad sender_id")?;
    let (receiver_id, rname, psk0) = { let s = shared.store.lock().unwrap(); (s.receiver_id(), s.name(), s.psk(&sender_id)) };
    let rid = uuid_bytes(&receiver_id).ok_or("bad receiver_id")?;
    let stripes = cfg.stripes.min(max_stripes).max(1);
    let receiver_nonce: [u8; 16] = random();
    tx.send(&Control::HelloAck {
        proto: 1, receiver_id: receiver_id.clone(), name: rname,
        display: Display { w: cfg.canvas.0, h: cfg.canvas.1, hz: cfg.hz, bits: 8, colorspace: "display-p3".into(), ppi: 218 },
        caps: { let mut c = vec!["nv12".into(), "bgra".into(), "input".into()]; if cfg.panel.capture_available("mic") { c.push("mic".into()); } if cfg.panel.capture_available("camera") { c.push("camera".into()); } if cfg.files { c.push("files".into()); } c }, stripes, max_inflight: cfg.max_inflight, paired: psk0.is_some(),
        receiver_nonce: b64_encode(&receiver_nonce),
    }).map_err(|e| e.to_string())?;

    let mut psk = psk0;
    let mut m = want(rd, Duration::from_secs(10), "pair_begin or auth")?;
    if let Control::PairBegin { sender_pub, sender_nonce } = m {
        if let Some(until) = *shared.pair_block_until.lock().unwrap() {
            if Instant::now() < until { err_msg(tx, "pair_failed", "pairing is locked after a failed attempt"); return Err("pairing locked".into()); }
        }
        let (spub, sn): ([u8; 32], [u8; 16]) = (b64_array(&sender_pub).map_err(|e| e.to_string())?, b64_array(&sender_nonce).map_err(|e| e.to_string())?);
        let (rpriv, pn): ([u8; 32], [u8; 16]) = (random(), random());
        let rpub = public_key(&rpriv);
        let keys = PairKeys::derive(&x25519(&rpriv, &spub), &PairInputs {
            sender_id: &sid, receiver_id: &rid, sender_pub: &spub, receiver_pub: &rpub, sender_nonce: &sn, pair_nonce: &pn });
        // Show the code before the offer goes out, so it is on screen by the time the sender can ask for it.
        shared.ui.show_sas(&keys.sas, &name);
        cfg.panel.set_pairing(Some((name.clone(), keys.sas.clone())));
        std::thread::spawn(crate::hypr::reveal);
        tx.send(&Control::PairOffer { receiver_pub: b64_encode(&rpub), pair_nonce: b64_encode(&pn) }).map_err(|e| e.to_string())?;
        let confirm = want(rd, Duration::from_secs(120), "pair_confirm");
        shared.ui.hide_sas();
        cfg.panel.set_pairing(None);
        match confirm? {
            Control::PairConfirm { mac } => {
                let ok = b64_array::<32>(&mac).map(|m| ct_eq(&m, &keys.sender_confirm())).unwrap_or(false);
                if !ok {
                    *shared.pair_block_until.lock().unwrap() = Some(Instant::now() + Duration::from_secs(10));
                    err_msg(tx, "pair_failed", "confirmation did not match");
                    return Err("pairing failed: bad confirm MAC".into());
                }
                tx.send(&Control::PairDone { mac: b64_encode(&keys.receiver_confirm()) }).map_err(|e| e.to_string())?;
                shared.store.lock().unwrap().set_psk(&sender_id, &keys.psk).map_err(|e| e.to_string())?;
                psk = Some(keys.psk);
            }
            Control::PairCancel {} => return Err("sender cancelled pairing (codes did not match)".into()),
            _ => return Err("unexpected message during pairing".into()),
        }
        m = want(rd, Duration::from_secs(10), "auth")?;
    }
    let Control::Auth { sender_nonce, mac } = m else { return Err("expected auth".into()) };
    let psk = psk.ok_or_else(|| { err_msg(tx, "auth_failed", "not paired"); "auth before pairing".to_string() })?;
    let sn: [u8; 16] = b64_array(&sender_nonce).map_err(|e| e.to_string())?;
    let good = b64_array::<32>(&mac).map(|m| ct_eq(&m, &auth_sender_mac(&psk, &receiver_nonce, &sn))).unwrap_or(false);
    if !good { err_msg(tx, "auth_failed", "bad MAC"); return Err("auth failed".into()); }
    let session_id: [u8; 16] = random();
    tx.send(&Control::AuthOk { session_id: uuid_string(&session_id), mac: b64_encode(&auth_receiver_mac(&psk, &receiver_nonce, &sn)) }).map_err(|e| e.to_string())?;
    let key = session_key(&psk, &receiver_nonce, &sn);

    // Open the channels: video connections are validated against this session.
    let (vtx, vrx) = sync_channel(stripes as usize * 16);
    let active = Arc::new(Active {
        session_id, key, stripes: stripes as usize, iface: iface.clone(), stop: Arc::new(AtomicBool::new(false)), conns: Mutex::new(Vec::new()),
        connected: Mutex::new(vec![false; stripes as usize]), video_tx: vtx, fatal: Mutex::new(None),
        audio_connected: AtomicBool::new(false), audio: Arc::default(),
        audio_play: cfg.audio, audio_delay_ms: (cfg.audio_target_ms, cfg.audio_max_ms), capture: Mutex::default(),
    });
    *shared.active.lock().unwrap() = Some(active.clone());
    if !files_only { shared.ui.session(Some(&name)); }
    cfg.panel.set_sender(Some((sender_id.clone(), name.clone())));
    { // The user's choice for this sender, remembered (both are off until switched on).
        let s = shared.store.lock().unwrap();
        for kind in ["mic", "camera"] { cfg.panel.set_capture_enabled(kind, cfg.panel.capture_available(kind) && s.setting(&format!("{kind}:{sender_id}")).is_some()); }
    }
    { // Off the channel-setup path (it syncs a file): the sender is already opening its channels.
        let (sh, id, n) = (shared.clone(), sender_id.clone(), name.clone());
        std::thread::spawn(move || { if let Err(e) = sh.store.lock().unwrap().seen(&id, &n) { log::warn!("peer-info.json: {e}"); } if !files_only { crate::hypr::reveal(); } });
    }
    // File exchange for this session: on when the sender offers the
    // `files` capability and the user has not switched it off for this sender.
    let files_on = cfg.files && caps.iter().any(|c| c == "files")
        && shared.store.lock().unwrap().setting(&format!("files:{sender_id}")).as_deref() != Some("off");
    if let Some(p) = peer {
        shared.files.set_session(Some(crate::files::Session {
            session_id, key, peer: p.ip(), iface, enabled: files_on, name: name.clone(),
        }));
    }
    if files_only {
        log::info!("file-exchange session with {name} (exchange {})", if files_on { "on" } else { "off" });
    }

    let applied = Arc::new(AppliedFrame::default());
    let stats = Arc::new(Stats::with_audio(active.audio.clone()));
    let (mut asm, mut rep, mut controls) = (None, None, None);
    let mut presenter: Option<JoinHandle<()>> = None;
    if files_only {
        // A file-exchange-only session: the sender never sends `start`; the
        // display is not taken over. The control loop below keeps it alive.
    } else {
        let Control::Start { w, h, hz } = want(rd, Duration::from_secs(10), "start")? else { return Err("expected start".into()) };
        if (w, h) != cfg.canvas { err_msg(tx, "bad_start", "canvas size must equal the display size"); return Err(format!("start with {w}x{h}")); }
        let t0 = Instant::now();
        while !active.connected.lock().unwrap().iter().all(|c| *c) {
            if t0.elapsed() > Duration::from_secs(5) { err_msg(tx, "channels", "video connections did not arrive"); return Err("video channels timed out".into()); }
            std::thread::sleep(Duration::from_millis(10));
        }

        let (canvas, pres) = shared.backend.begin_session(SessionCtx {
            w, h, hz: if hz == 0 { cfg.hz } else { cfg.hz.min(hz).max(1) }, ctl: tx.clone(), applied: applied.clone(), stop: active.stop.clone(), stats: stats.clone(),
        });
        presenter = pres;
        asm = { let (a, t, s, ap) = (active.clone(), tx.clone(), stats.clone(), applied.clone()); Some(std::thread::spawn(move || crate::video::assembler(a, t, vrx, canvas, ap, s))) };
        rep = Some(spawn_reporter(stats.clone(), tx.clone(), active.stop.clone(), Some(cfg.panel.clone())));
        tx.send(&Control::Started {}).map_err(|e| e.to_string())?;
        // Display controls: reports the current levels now, then applies coalesced requests.
        controls = cfg.controls.then(|| crate::controls::Controls::start(shared.hw.clone(), tx.clone(), active.stop.clone()));
    }

    // Live control loop. Dead after 3 s of silence (PROTOCOL.md §8); also ends on link-down or a fatal channel error.
    let mut last_rx = Instant::now();
    let result: R<()> = loop {
        if active.stop.load(Ordering::Relaxed) {
            break Err(active.fatal.lock().unwrap().as_ref().map(|(c, m)| format!("{c}: {m}")).unwrap_or_else(|| "stopped".into()));
        }
        capture_tick(&cfg.panel, &active, tx);
        match rd.next(Duration::from_millis(100)) {
            Ok(Some(msg)) => {
                last_rx = Instant::now();
                match msg {
                    Control::Ping { t1 } => { let t2 = now_ns(); let _ = tx.send(&Control::Pong { t1, t2, t3: now_ns() }); }
                    Control::Bye { .. } => break Ok(()),
                    Control::SetBrightness { value } => { if let Some(c) = &controls { c.set_brightness(value); } }
                    Control::SetVolume { value, muted } => { if let Some(c) = &controls { c.set_volume(value, muted); } }
                    Control::InputState { on, why, rel } => { cfg.panel.set_input_available(on, &why, rel); }
                    Control::CaptureRequest { kind, w, h, fps, rate, ch } if kind == "mic" || kind == "camera" => {
                        let mut c = active.capture.lock().unwrap();
                        c.wanted.insert(kind.clone(), crate::capture::Req { w, h, fps, rate, ch });
                        c.told.remove(&kind);
                    }
                    Control::CaptureStop { kind } => {
                        let mut c = active.capture.lock().unwrap();
                        c.wanted.remove(&kind); c.granted.remove(&kind); c.told.remove(&kind);
                        if let Some(s) = c.conns.remove(&kind) { let _ = s.shutdown(std::net::Shutdown::Both); }
                    }
                    _ => {}
                }
            }
            Ok(None) => { if last_rx.elapsed() > Duration::from_secs(3) { break Err("no traffic for 3 s".into()); } }
            Err(RecvErr::Closed) => break Err("control connection closed".into()),
            Err(RecvErr::Proto(e)) => break Err(format!("protocol error: {e}")),
        }
    };
    if let Err(e) = &result {
        match active.fatal.lock().unwrap().clone() {
            // Ended from a control panel (disconnect, receiving off, forget): a clean bye, not an error.
            Some((c, m)) if c == crate::server::BYE => { let _ = tx.send(&Control::Bye { reason: m }); }
            Some((c, m)) => err_msg(tx, &c, &m),
            None => { let _ = e; }
        }
    }
    // Teardown: stop threads, close every channel (§3.5).
    active.stop.store(true, Ordering::SeqCst);
    for c in active.conns.lock().unwrap().iter() { let _ = c.shutdown(std::net::Shutdown::Both); }
    for c in active.capture.lock().unwrap().conns.values() { let _ = c.shutdown(std::net::Shutdown::Both); }
    tx.close();
    drop(controls);
    if let Some(a) = asm.take() { let _ = a.join(); }
    if let Some(r) = rep.take() { let _ = r.join(); }
    if let Some(p) = presenter.take() { let _ = p.join(); }
    let t = stats.totals();
    summary.applied = t.applied; summary.presented = t.presented; summary.dropped = t.dropped();
    summary.superseded = t.superseded; summary.late = t.late;
    summary.secs = t.secs; summary.active_secs = t.active_secs; summary.active_updates_per_s = t.active_updates_per_s; summary.refresh_hz = t.refresh_hz;
    log::info!(
        "session summary: {}: {:.1}s total, {:.1}s active, {:.1}s idle; {:.2} updates/s over active time, display refresh {:.2} Hz; \
         applied {} presented {} superseded {} late {}",
        summary.sender, t.secs, t.active_secs, t.idle_secs(), t.active_updates_per_s, t.refresh_hz, t.applied, t.presented, t.superseded, t.late);
    let a = &active.audio;
    summary.audio_packets = a.packets.load(Ordering::Relaxed);
    summary.audio_underruns = a.underruns.load(Ordering::Relaxed);
    summary.audio_drops = a.drops.load(Ordering::Relaxed);
    summary.audio_gaps = a.gaps.load(Ordering::Relaxed);
    log::info!("audio summary: {} packets, {} gaps, {} underruns ({} ms silence), {} drops ({} ms), {} rejected",
        summary.audio_packets, summary.audio_gaps, summary.audio_underruns, a.silence_ms.load(Ordering::Relaxed),
        summary.audio_drops, a.dropped_ms.load(Ordering::Relaxed), a.rejected.load(Ordering::Relaxed));
    result
}
