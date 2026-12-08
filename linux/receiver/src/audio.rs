// SPDX-License-Identifier: GPL-3.0-only
//! Audio playback (PROTOCOL.md §7).
//!
//! The audio reader pushes each packet into a `JitterBuffer`; a writer thread feeds a long-lived
//! `pw-cat --playback --raw` child (s16le, the stream's rate/channels) from it. The writer is clocked by
//! the sound card: it keeps only about `PIPE_TARGET_MS` of audio in pw-cat's stdin pipe (measured with
//! FIONREAD) and pulls one 5 ms chunk from the jitter buffer whenever the pipe runs below that.
//!
//! Jitter buffer (simple drift handling; a resampler can come later):
//! - playback starts (and restarts after an underrun) once `target_ms` is queued;
//! - an underrun (the queue ran dry while playing) pads with silence and rebuffers;
//! - if more than `max_ms` is queued the oldest audio is dropped back down to `target_ms`;
//! - if the queue never fell below `target_ms + TRIM_SLACK_MS` for a whole second (startup backlog, or the
//!   sender's clock running fast), the surplus is dropped once, so the delay returns to the target;
//! - `seq` gaps are filled with the same amount of silence (so timing holds), late/duplicate packets are dropped.
//!
//! pw-cat starts with the first packet and is stopped after `IDLE_STOP` without packets, and at session end.
use crate::server::Active;
use std::collections::VecDeque;
use std::io::Write;
use std::os::fd::AsRawFd;
use std::process::{Child, ChildStdin, Command, Stdio};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

/// Audio kept in pw-cat's stdin pipe, and the pw-cat node latency.
pub const PIPE_TARGET_MS: u32 = 10;
pub const PW_LATENCY_MS: u32 = 10;
const CHUNK_FRAMES: usize = 240;
const IDLE_STOP: Duration = Duration::from_secs(3);
/// Gaps larger than this many packets are not filled with silence (the stream restarted).
const MAX_GAP_PACKETS: u32 = 64;
/// See the module docs: steady surplus above the target that is trimmed after a second.
pub const TRIM_SLACK_MS: u32 = 8;

/// Session audio counters, shared by the reader, the writer, the `stats` reporter and the overlay.
#[derive(Default, Debug)]
pub struct AudioStats {
    pub packets: AtomicU64,
    /// Packets missing from the `seq` sequence.
    pub gaps: AtomicU64,
    /// Times the queue ran dry while playing, and the silence inserted for them (ms).
    pub underruns: AtomicU64,
    pub silence_ms: AtomicU64,
    /// Times audio was dropped because too much was queued (plus late/duplicate packets), and how much (ms).
    pub drops: AtomicU64,
    pub dropped_ms: AtomicU64,
    /// Queued in the jitter buffer right now, and in pw-cat's pipe (µs).
    pub queue_us: AtomicU64,
    pub pipe_us: AtomicU64,
    /// pw-cat is running.
    pub playing: AtomicBool,
    /// Packets with a format we cannot play.
    pub rejected: AtomicU64,
}

impl AudioStats {
    pub fn json(&self) -> serde_json::Value {
        let g = |a: &AtomicU64| a.load(Ordering::Relaxed);
        serde_json::json!({
            "audio_playing": self.playing.load(Ordering::Relaxed),
            "audio_packets": g(&self.packets), "audio_gaps": g(&self.gaps),
            "audio_underruns": g(&self.underruns), "audio_silence_ms": g(&self.silence_ms),
            "audio_drops": g(&self.drops), "audio_dropped_ms": g(&self.dropped_ms),
            "audio_queue_ms": g(&self.queue_us) as f64 / 1000.0, "audio_pipe_ms": g(&self.pipe_us) as f64 / 1000.0,
            "audio_delay_ms": self.delay_ms(),
        })
    }
    /// Estimated receive-to-speaker delay: jitter buffer + pipe + pw-cat quantum + device period.
    pub fn delay_ms(&self) -> f64 {
        if !self.playing.load(Ordering::Relaxed) { return 0.0; }
        (self.queue_us.load(Ordering::Relaxed) + self.pipe_us.load(Ordering::Relaxed)) as f64 / 1000.0 + 2.0 * PW_LATENCY_MS as f64
    }
}

/// Counts from one jitter-buffer operation (applied to `AudioStats` by the caller).
#[derive(Default, Debug, PartialEq, Eq, Clone, Copy)]
pub struct Events { pub gaps: u64, pub underruns: u64, pub silence_frames: u64, pub drops: u64, pub dropped_frames: u64 }

/// Interleaved s16 frames waiting to be played (pure logic, unit-tested).
pub struct JitterBuffer {
    q: VecDeque<i16>,
    channels: usize,
    target: usize,
    max: usize,
    next_seq: Option<u32>,
    playing: bool,
    /// Trim window: output frames per evaluation, allowed surplus, and the lowest queue level seen.
    window: usize,
    slack: usize,
    win_pulled: usize,
    win_min: usize,
}

impl JitterBuffer {
    /// `target_frames`: queued before playback (re)starts; `max_frames`: above this the oldest is dropped.
    /// `window_frames`/`slack_frames`: see `TRIM_SLACK_MS` (window 0 disables trimming).
    pub fn new(channels: usize, target_frames: usize, max_frames: usize, window_frames: usize, slack_frames: usize) -> Self {
        Self { q: VecDeque::new(), channels: channels.max(1), target: target_frames, max: max_frames.max(target_frames + 1), next_seq: None, playing: false,
               window: window_frames, slack: slack_frames, win_pulled: 0, win_min: usize::MAX }
    }
    pub fn queued_frames(&self) -> usize { self.q.len() / self.channels }
    pub fn playing(&self) -> bool { self.playing }

    /// Add a packet (`samples` interleaved, whole frames).
    pub fn push(&mut self, seq: u32, samples: &[i16]) -> Events {
        let mut ev = Events::default();
        let frames = (samples.len() / self.channels) as u64;
        if let Some(n) = self.next_seq {
            let d = seq.wrapping_sub(n) as i32;
            if d < 0 { ev.drops = 1; ev.dropped_frames = frames; return ev; } // late or duplicate
            if d > 0 {
                ev.gaps = d as u64;
                if (d as u32) <= MAX_GAP_PACKETS && self.playing {
                    let fill = (d as u64 * frames) as usize * self.channels;
                    self.q.extend(std::iter::repeat_n(0i16, fill));
                }
            }
        }
        self.next_seq = Some(seq.wrapping_add(1));
        self.q.extend(samples.iter().copied());
        if self.queued_frames() > self.max {
            let excess = self.queued_frames() - self.target;
            self.q.drain(..excess * self.channels);
            ev.drops += 1; ev.dropped_frames += excess as u64;
        }
        ev
    }

    /// Exactly `frames` frames for the device: queued audio, or silence while buffering or on underrun.
    pub fn pull(&mut self, frames: usize, out: &mut Vec<i16>) -> Events {
        let mut ev = Events::default();
        let n = frames * self.channels;
        out.clear();
        if !self.playing && self.queued_frames() >= self.target.max(frames) { self.playing = true; }
        if !self.playing { out.resize(n, 0); return ev; }
        let have = self.q.len().min(n);
        out.extend(self.q.drain(..have));
        if have < n {
            ev.underruns = 1;
            ev.silence_frames = ((n - have) / self.channels) as u64;
            out.resize(n, 0);
            self.playing = false; // rebuffer to the target before playing again
            self.win_pulled = 0; self.win_min = usize::MAX;
            return ev;
        }
        self.win_min = self.win_min.min(self.queued_frames());
        self.win_pulled += frames;
        if self.window > 0 && self.win_pulled >= self.window {
            if self.win_min > self.target + self.slack {
                let excess = self.win_min - self.target;
                self.q.drain(..excess * self.channels);
                ev.drops = 1; ev.dropped_frames = excess as u64;
            }
            self.win_pulled = 0; self.win_min = usize::MAX;
        }
        ev
    }

    /// Drop everything above the target (while the player is starting, so its startup does not become delay).
    pub fn trim_to_target(&mut self) -> usize {
        let excess = self.queued_frames().saturating_sub(self.target);
        self.q.drain(..excess * self.channels);
        excess
    }

    pub fn reset(&mut self) { self.q.clear(); self.next_seq = None; self.playing = false; self.win_pulled = 0; self.win_min = usize::MAX; }
}

/// Packet samples as interleaved s16 (format 1 = s16le, 2 = f32le).
pub fn to_s16(format: u8, payload: &[u8], out: &mut Vec<i16>) -> bool {
    out.clear();
    match format {
        1 => out.extend(payload.chunks_exact(2).map(|b| i16::from_le_bytes([b[0], b[1]]))),
        2 => out.extend(payload.chunks_exact(4).map(|b| (f32::from_le_bytes([b[0], b[1], b[2], b[3]]).clamp(-1.0, 1.0) * 32767.0).round() as i16)),
        _ => return false,
    }
    true
}

struct Shared { jb: Mutex<JitterBuffer>, last_rx: Mutex<Option<Instant>>, stats: Arc<AudioStats>, rate: u32, channels: usize }

fn apply(stats: &AudioStats, ev: Events, rate: u32) {
    let ms = |f: u64| f * 1000 / rate.max(1) as u64;
    if ev.gaps > 0 { stats.gaps.fetch_add(ev.gaps, Ordering::Relaxed); }
    if ev.underruns > 0 { stats.underruns.fetch_add(ev.underruns, Ordering::Relaxed); stats.silence_ms.fetch_add(ms(ev.silence_frames), Ordering::Relaxed); }
    if ev.drops > 0 { stats.drops.fetch_add(ev.drops, Ordering::Relaxed); stats.dropped_ms.fetch_add(ms(ev.dropped_frames), Ordering::Relaxed); }
}

/// Plays one session's audio stream. Dropping it stops pw-cat.
pub struct Player {
    sh: Arc<Shared>,
    stop: Arc<AtomicBool>,
    writer: Option<JoinHandle<()>>,
    buf: Vec<i16>,
}

impl Player {
    pub fn new(active: &Active, rate: u32, channels: u8) -> Self {
        let (target_ms, max_ms) = active.audio_delay_ms;
        let f = |ms: u32| (rate as u64 * ms as u64 / 1000) as usize;
        let sh = Arc::new(Shared {
            jb: Mutex::new(JitterBuffer::new(channels as usize, f(target_ms), f(max_ms), rate as usize, f(TRIM_SLACK_MS))), last_rx: Mutex::new(None),
            stats: active.audio.clone(), rate, channels: channels as usize,
        });
        let stop = Arc::new(AtomicBool::new(false));
        let (s, st, sess_stop) = (sh.clone(), stop.clone(), active.stop.clone());
        let writer = thread::spawn(move || writer(s, st, sess_stop));
        Self { sh, stop, writer: Some(writer), buf: Vec::new() }
    }
    pub fn matches(&self, rate: u32, channels: u8) -> bool { self.sh.rate == rate && self.sh.channels == channels as usize }

    pub fn push(&mut self, seq: u32, format: u8, payload: &[u8]) {
        if !to_s16(format, payload, &mut self.buf) { self.sh.stats.rejected.fetch_add(1, Ordering::Relaxed); return; }
        let ev = { let mut jb = self.sh.jb.lock().unwrap(); let ev = jb.push(seq, &self.buf); self.sh.stats.queue_us.store(jb.queued_frames() as u64 * 1_000_000 / self.sh.rate as u64, Ordering::Relaxed); ev };
        apply(&self.sh.stats, ev, self.sh.rate);
        *self.sh.last_rx.lock().unwrap() = Some(Instant::now());
    }
}

impl Drop for Player {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::SeqCst);
        if let Some(w) = self.writer.take() { let _ = w.join(); }
    }
}

struct Child2 { child: Child, stdin: ChildStdin }

impl Child2 {
    fn spawn(rate: u32, channels: usize) -> std::io::Result<Self> {
        let mut child = Command::new("pw-cat")
            .args(["--playback", "--raw", "--format", "s16", "--rate", &rate.to_string(), "--channels", &channels.to_string(),
                   "--latency", &format!("{PW_LATENCY_MS}ms"), "--media-role", "Music",
                   "-P", "{ node.name = panelin5k-audio node.description = \"Panelin5K\" application.name = Panelin5K }", "-"])
            .stdin(Stdio::piped()).stdout(Stdio::null()).stderr(Stdio::inherit()).spawn()?;
        let stdin = child.stdin.take().ok_or_else(|| std::io::Error::other("no stdin"))?;
        // A small pipe bounds the worst-case latency; FIONREAD keeps it at PIPE_TARGET_MS normally.
        unsafe { libc::fcntl(stdin.as_raw_fd(), libc::F_SETPIPE_SZ, 16384) };
        Ok(Self { child, stdin })
    }
    fn queued_bytes(&self) -> usize {
        let mut n: libc::c_int = 0;
        if unsafe { libc::ioctl(self.stdin.as_raw_fd(), libc::FIONREAD, &mut n) } < 0 { return 0; }
        n.max(0) as usize
    }
}

impl Drop for Child2 {
    fn drop(&mut self) { let _ = self.child.kill(); let _ = self.child.wait(); }
}

fn writer(sh: Arc<Shared>, stop: Arc<AtomicBool>, sess_stop: Arc<AtomicBool>) {
    let bpf = sh.channels * 2;
    let pipe_target = sh.rate as usize * PIPE_TARGET_MS as usize / 1000 * bpf;
    let mut child: Option<Child2> = None;
    let (mut started, mut written) = (false, 0usize); // pw-cat has begun to read; bytes written to it
    let mut failed_at: Option<Instant> = None;
    let (mut chunk, mut bytes) = (Vec::new(), Vec::new());
    while !stop.load(Ordering::Relaxed) && !sess_stop.load(Ordering::Relaxed) {
        let last = *sh.last_rx.lock().unwrap();
        let fresh = last.is_some_and(|t| t.elapsed() < IDLE_STOP);
        if child.is_none() && fresh && failed_at.is_none_or(|t| t.elapsed() > Duration::from_secs(5)) {
            match Child2::spawn(sh.rate, sh.channels) {
                Ok(c) => { log::info!("audio: pw-cat started ({} Hz, {} ch)", sh.rate, sh.channels); child = Some(c); started = false; written = 0; sh.stats.playing.store(true, Ordering::Relaxed); }
                Err(e) => { log::warn!("audio: cannot start pw-cat: {e}"); failed_at = Some(Instant::now()); }
            }
        }
        if child.is_some() && !fresh {
            log::info!("audio: no packets for {}s, pw-cat stopped", IDLE_STOP.as_secs());
            child = None; sh.stats.playing.store(false, Ordering::Relaxed);
            sh.jb.lock().unwrap().reset();
        }
        if let Some(c) = child.as_mut() {
            let mut q = c.queued_bytes();
            let mut ok = true;
            if !started {
                // Until pw-cat drains its first quantum, keep only the target queued (startup is not delay).
                if written > q { started = true; log::debug!("audio: pw-cat reading"); }
                else { sh.jb.lock().unwrap().trim_to_target(); }
            }
            while q < pipe_target {
                let ev = { let mut jb = sh.jb.lock().unwrap(); let ev = jb.pull(CHUNK_FRAMES, &mut chunk); sh.stats.queue_us.store(jb.queued_frames() as u64 * 1_000_000 / sh.rate as u64, Ordering::Relaxed); ev };
                apply(&sh.stats, ev, sh.rate);
                bytes.clear();
                bytes.extend(chunk.iter().flat_map(|s| s.to_le_bytes()));
                if c.stdin.write_all(&bytes).is_err() { ok = false; break; }
                q += bytes.len();
                written += bytes.len();
            }
            sh.stats.pipe_us.store((q / bpf) as u64 * 1_000_000 / sh.rate as u64, Ordering::Relaxed);
            if !ok || c.child.try_wait().ok().flatten().is_some() {
                log::warn!("audio: pw-cat exited");
                child = None; sh.stats.playing.store(false, Ordering::Relaxed); failed_at = Some(Instant::now());
            }
        }
        thread::sleep(Duration::from_millis(1));
    }
    sh.stats.playing.store(false, Ordering::Relaxed);
    drop(child);
}

#[cfg(test)]
mod tests {
    use super::*;

    fn pkt(v: i16) -> Vec<i16> { vec![v; 240 * 2] } // 240 stereo frames, every sample = v

    #[test]
    fn buffers_to_target_then_plays_in_order() {
        let mut jb = JitterBuffer::new(2, 480, 3840, 0, 0);
        let mut out = Vec::new();
        assert_eq!(jb.push(7, &pkt(1)), Events::default());
        assert_eq!(jb.pull(240, &mut out), Events::default());
        assert!(out.iter().all(|s| *s == 0) && out.len() == 480, "silence while buffering");
        jb.push(8, &pkt(2));
        assert_eq!(jb.pull(240, &mut out), Events::default());
        assert!(jb.playing() && out.iter().all(|s| *s == 1));
        jb.pull(240, &mut out);
        assert!(out.iter().all(|s| *s == 2));
        assert_eq!(jb.queued_frames(), 0);
    }

    #[test]
    fn underrun_pads_with_silence_and_rebuffers() {
        let mut jb = JitterBuffer::new(2, 240, 3840, 0, 0);
        let mut out = Vec::new();
        jb.push(0, &pkt(5));
        jb.pull(120, &mut out);
        let ev = jb.pull(240, &mut out);
        assert_eq!((ev.underruns, ev.silence_frames), (1, 120));
        assert!(out[..240].iter().all(|s| *s == 5) && out[240..].iter().all(|s| *s == 0));
        assert!(!jb.playing());
        // Not counted again while rebuffering.
        assert_eq!(jb.pull(240, &mut out), Events::default());
    }

    #[test]
    fn overflow_drops_oldest_down_to_target() {
        let mut jb = JitterBuffer::new(2, 480, 960, 0, 0);
        for s in 0..4 { assert_eq!(jb.push(s, &pkt(s as i16)).drops, 0); } // 960 frames: at max, fine
        let ev = jb.push(4, &pkt(4)); // 1200 > 960: keep the newest 480
        assert_eq!((ev.drops, ev.dropped_frames), (1, 720));
        assert_eq!(jb.queued_frames(), 480);
        let mut out = Vec::new();
        jb.pull(240, &mut out);
        assert!(out.iter().all(|s| *s == 3), "packets 3 and 4 are kept");
    }

    #[test]
    fn seq_gap_is_counted_and_filled_late_packets_dropped() {
        let mut jb = JitterBuffer::new(2, 240, 9600, 0, 0);
        let mut out = Vec::new();
        jb.push(u32::MAX, &pkt(1));
        jb.pull(240, &mut out); // playing
        let ev = jb.push(2, &pkt(9)); // wraps: 0 and 1 missing
        assert_eq!(ev.gaps, 2);
        assert_eq!(jb.queued_frames(), 3 * 240);
        jb.pull(480, &mut out);
        assert!(out.iter().all(|s| *s == 0), "the gap is silence");
        let ev = jb.push(1, &pkt(7));
        assert_eq!((ev.drops, ev.dropped_frames), (1, 240));
        jb.pull(240, &mut out);
        assert!(out.iter().all(|s| *s == 9));
    }

    #[test]
    fn steady_surplus_is_trimmed_after_a_window() {
        // target 240, slack 120, window 960 frames of output: a backlog of 1200 frames that never drains.
        let mut jb = JitterBuffer::new(2, 240, 4800, 960, 120);
        let mut out = Vec::new();
        for s in 0..5 { jb.push(s, &pkt(1)); }
        let mut seq = 5;
        let mut drops = Vec::new();
        for _ in 0..8 { // pull 240, push 240: the level stays at 1200 - 240 = 960
            let ev = jb.pull(240, &mut out);
            if ev.drops > 0 { drops.push(ev.dropped_frames); }
            jb.push(seq, &pkt(1)); seq += 1;
        }
        assert_eq!(drops, vec![960 - 240], "trimmed once, to the target");
        // Jitter that dips below target + slack within the window is left alone.
        let mut jb = JitterBuffer::new(2, 240, 4800, 960, 120);
        for s in 0..2 { jb.push(s, &pkt(1)); }
        for i in 0..8 { assert_eq!(jb.pull(240, &mut out).drops, 0); jb.push(2 + i, &pkt(1)); }
    }

    #[test]
    fn converts_f32_and_s16() {
        let mut out = Vec::new();
        assert!(to_s16(1, &[0x01, 0x00, 0xff, 0xff], &mut out));
        assert_eq!(out, vec![1, -1]);
        let b: Vec<u8> = [0.5f32, -1.0, 2.0].iter().flat_map(|f| f.to_le_bytes()).collect();
        assert!(to_s16(2, &b, &mut out));
        assert_eq!(out, vec![16384, -32767, 32767]);
        assert!(!to_s16(3, &[], &mut out));
    }
}
