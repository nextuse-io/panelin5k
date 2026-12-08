// SPDX-License-Identifier: GPL-3.0-only
//! Video and audio channels: channel-hello authentication, per-stripe readers, stripe reassembly and
//! strict in-order apply (PROTOCOL.md §3, §6.5).
use crate::audio::Player;
use crate::backend::{AppliedFrame, Canvas, Frame, Part, Payload};
use crate::clock::now_ns;
use crate::ctl::CtlTx;
use crate::server::{Active, Shared};
use crate::stats::Stats;
use panelin5k_protocol::audio::{AudioHeader, AUDIO_HEADER_LEN};
use panelin5k_protocol::channel::*;
use panelin5k_protocol::control::Control;
use panelin5k_protocol::crypto::{audio_token, camera_token, ct_eq, mic_token, video_token};
use panelin5k_protocol::frame::*;
use std::collections::BTreeMap;
use std::io::{self, Read};
use std::os::fd::AsRawFd;
use std::net::{Shutdown, TcpStream};
use std::sync::atomic::Ordering;
use std::sync::mpsc::{Receiver, RecvTimeoutError};
use std::sync::Arc;
use std::time::Duration;

/// Read and verify a channel hello; returns the active session if the token checks out.
fn auth_channel(shared: &Shared, s: &mut TcpStream, want: &[ChannelKind]) -> Option<(Arc<Active>, ChannelHello)> {
    let _ = s.set_nodelay(true);
    let _ = s.set_read_timeout(Some(Duration::from_secs(2)));
    let mut b = [0u8; CHANNEL_HELLO_LEN];
    s.read_exact(&mut b).ok()?;
    let h = ChannelHello::decode(&b).ok()?;
    let active = shared.active.lock().unwrap().clone()?;
    if !want.contains(&h.channel) || h.session_id != active.session_id { return None; }
    let tok = match h.channel {
        ChannelKind::Video => video_token(&active.key, h.stripe_index),
        ChannelKind::Audio => audio_token(&active.key),
        ChannelKind::Mic => mic_token(&active.key),
        ChannelKind::Camera => camera_token(&active.key),
        // Files connections are authenticated by the files engine (§5.7).
        ChannelKind::Files => return None,
    };
    if !ct_eq(&tok, &h.token) { return None; }
    let _ = s.set_read_timeout(None);
    Some((active, h))
}

pub fn handle_video(shared: Arc<Shared>, mut s: TcpStream) {
    let Some((active, hello)) = auth_channel(&shared, &mut s, &[ChannelKind::Video]) else {
        log::warn!("video connection rejected (bad hello/token)");
        let _ = s.shutdown(Shutdown::Both);
        return;
    };
    let idx = hello.stripe_index as usize;
    if hello.stripe_count as usize != active.stripes || idx >= active.stripes {
        let _ = s.shutdown(Shutdown::Both);
        return;
    }
    {
        let mut c = active.connected.lock().unwrap();
        if c[idx] { let _ = s.shutdown(Shutdown::Both); return; }
        c[idx] = true;
    }
    if let Ok(c) = s.try_clone() { active.conns.lock().unwrap().push(c); }
    let (cw, ch) = shared.cfg.canvas;
    loop {
        let mut hb = [0u8; FRAME_HEADER_LEN];
        if s.read_exact(&mut hb).is_err() { break; }
        let h = match FrameHeader::decode(&hb) { Ok(h) => h, Err(e) => { active.fail("bad_frame", &e.to_string()); break; } };
        if h.canvas_w as u32 != cw || h.canvas_h as u32 != ch { active.fail("bad_frame", "canvas size mismatch"); break; }
        if h.part_index as usize % active.stripes != idx { active.fail("bad_frame", "part arrived on the wrong stripe"); break; }
        // Straight from the socket into lent backend memory (the GL PBO ring) or a recycled buffer:
        // no per-part allocation, no zeroing.
        let len = h.payload_len as usize;
        let lent = if len > 0 { shared.backend.lend(len) } else { None };
        let Ok(payload) = Payload::fill_with(len, lent, Some(&shared.pool), |p, n| recv_all(&s, p, n)) else { break };
        let part = Part { header: h, payload, rx_ns: now_ns() };
        if active.video_tx.send(part).is_err() { break; }
    }
    // A read error while the session is alive means the sender dropped the connection: tear the session down.
    if !active.stop.load(Ordering::Relaxed) { active.fail("video_closed", "a video connection closed"); }
}

/// Read exactly `n` bytes into `[p, p+n)`, which may be uninitialised.
fn recv_all(s: &TcpStream, p: *mut u8, n: usize) -> io::Result<()> {
    let mut got = 0;
    while got < n {
        // SAFETY: the kernel writes at most `n - got` bytes at `p + got`, inside the caller's buffer.
        let r = unsafe { libc::recv(s.as_raw_fd(), p.add(got) as *mut libc::c_void, n - got, libc::MSG_WAITALL) };
        if r > 0 { got += r as usize; continue; }
        if r == 0 { return Err(io::ErrorKind::UnexpectedEof.into()); }
        let e = io::Error::last_os_error();
        if e.kind() != io::ErrorKind::Interrupted { return Err(e); }
    }
    Ok(())
}

pub fn handle_audio(shared: Arc<Shared>, mut s: TcpStream) {
    let Some((active, hello)) = auth_channel(&shared, &mut s, &[ChannelKind::Audio, ChannelKind::Mic, ChannelKind::Camera]) else {
        log::warn!("audio connection rejected (bad hello/token)");
        let _ = s.shutdown(Shutdown::Both);
        return;
    };
    if hello.channel != ChannelKind::Audio { return serve_capture(&shared, &active, s, hello.channel); }
    if active.audio_connected.swap(true, Ordering::SeqCst) { let _ = s.shutdown(Shutdown::Both); return; }
    if let Ok(c) = s.try_clone() { active.conns.lock().unwrap().push(c); }
    let mut player: Option<Player> = None;
    let mut p = Vec::new();
    loop {
        let mut hb = [0u8; AUDIO_HEADER_LEN];
        if s.read_exact(&mut hb).is_err() { break; }
        let h = match AudioHeader::decode(&hb) { Ok(h) => h, Err(e) => { active.fail("bad_audio", &e.to_string()); break; } };
        p.resize(h.payload_len as usize, 0);
        if s.read_exact(&mut p).is_err() { break; }
        active.audio.packets.fetch_add(1, Ordering::Relaxed);
        if !active.audio_play { continue; }
        if player.as_ref().is_some_and(|pl| !pl.matches(h.sample_rate, h.channels)) {
            log::info!("audio: stream format changed to {} Hz {} ch", h.sample_rate, h.channels);
            player = None;
        }
        player.get_or_insert_with(|| Player::new(&active, h.sample_rate, h.channels)).push(h.seq, h.format, &p);
    }
    drop(player); // stops pw-cat
}

/// A capture channel (mic or camera, PROTOCOL.md §5.6): the receiver writes, the sender reads.
fn serve_capture(shared: &Arc<Shared>, active: &Arc<Active>, mut s: TcpStream, kind: ChannelKind) {
    use crate::capture::{self, CAMERA, MIC};
    let (name, panel) = (if kind == ChannelKind::Mic { MIC } else { CAMERA }, shared.cfg.panel.clone());
    let req = {
        let mut c = active.capture.lock().unwrap();
        let Some(req) = c.wanted.get(name).copied().filter(|_| c.granted.contains(name)) else { drop(c); log::warn!("{name} channel without a granted request"); let _ = s.shutdown(Shutdown::Both); return };
        if c.conns.contains_key(name) { drop(c); let _ = s.shutdown(Shutdown::Both); return; }
        if let Ok(cl) = s.try_clone() { c.conns.insert(name.to_string(), cl); }
        req
    };
    log::info!("{name} capture started");
    panel.set_capture_live(name, true);
    let ok = || panel.capture_enabled(name);
    if kind == ChannelKind::Mic { capture::serve_mic(active, &mut s, req, ok); }
    else if let Some(dev) = capture::camera_device() { capture::serve_camera(active, &mut s, &dev, req, ok); }
    panel.set_capture_live(name, false);
    active.capture.lock().unwrap().conns.remove(name);
    let _ = s.shutdown(Shutdown::Both);
    log::info!("{name} capture stopped");
}

const MAX_PENDING_FRAMES: u64 = 32;

/// Reassemble stripes into frames and apply them to the canvas strictly in `seq` order.
pub fn assembler(active: Arc<Active>, ctl: CtlTx, rx: Receiver<Part>, mut canvas: Box<dyn Canvas>, applied: Arc<AppliedFrame>, stats: Arc<Stats>) {
    let mut pending: BTreeMap<u64, Vec<Part>> = BTreeMap::new();
    let mut next = 1u64;
    loop {
        match rx.recv_timeout(Duration::from_millis(20)) {
            Ok(p) => {
                let seq = p.header.seq;
                if seq < next { active.fail("bad_frame", &format!("seq {seq} already applied (next is {next})")); return; }
                if seq >= next + MAX_PENDING_FRAMES { active.fail("bad_frame", &format!("seq {seq} is too far ahead of {next}: a frame was skipped")); return; }
                pending.entry(seq).or_default().push(p);
            }
            Err(RecvTimeoutError::Timeout) => { if active.stop.load(Ordering::Relaxed) { return; } }
            Err(RecvTimeoutError::Disconnected) => return,
        }
        while let Some(parts) = pending.get(&next) {
            let count = parts[0].header.part_count as usize;
            if parts.len() < count { break; }
            let mut parts = pending.remove(&next).unwrap();
            parts.sort_by_key(|p| p.header.part_index);
            let ok = parts.len() == count
                && parts.iter().enumerate().all(|(i, p)| p.header.part_index as usize == i && p.header.part_count as usize == count && p.header.flags == parts[0].header.flags);
            if !ok { active.fail("bad_frame", &format!("seq {next}: inconsistent or duplicate parts")); return; }
            let flags = parts[0].header.flags;
            if next == 1 && flags & FLAG_FULL == 0 { active.fail("bad_frame", "the first frame must be FULL"); return; }
            let bytes: u64 = parts.iter().map(|p| (FRAME_HEADER_LEN + p.payload.len()) as u64).sum();
            let rx_ns = parts.iter().map(|p| p.rx_ns).max().unwrap();
            let frame = Frame { seq: next, flags, capture_ts_ns: parts[0].header.capture_ts_ns, rx_ns, parts };
            if let Err(e) = canvas.apply(&frame) { active.fail("bad_frame", &format!("seq {next}: {e}")); return; }
            let t = now_ns();
            applied.rx_ns.store(rx_ns, Ordering::Release);
            applied.seq.store(next, Ordering::Release);
            stats.applied(bytes);
            if ctl.send(&Control::FrameApplied { seq: next, rx_ns, applied_ns: t }).is_err() { return; }
            next += 1;
        }
    }
}
