// SPDX-License-Identifier: GPL-3.0-only
//! Per-session counters, reported once a second as a `stats` control message (and logged).
//!
//! Frames that were applied but never presented are split in two, see `SkipClassifier`:
//! - **superseded**: replaced by a newer frame before any refresh could have shown it. Harmless: the
//!   sender produced more frames than the panel refreshes (e.g. 61-63 fps capture on a 59.98 Hz panel,
//!   or a REFINE burst), and newest-wins at vblank (PROTOCOL.md §6.5) shows the newer one.
//! - **late**: the frame had arrived in time to be shown at a refresh, but that refresh repeated an older
//!   frame instead, and the next refresh already showed a newer one. That is a visible stutter.
//!
//! "Active" time is the seconds (reporter intervals of about 1 s) in which at least one frame was
//! applied; `active_updates_per_s` averages presented frames over active time only, so a static screen
//! (nothing sent, the iMac keeps showing the last frame at full refresh) does not look like low fps.
use crate::clock::now_ns;
use crate::audio::AudioStats;
use crate::ctl::CtlTx;
use panelin5k_protocol::control::Control;
use serde_json::json;
use std::collections::VecDeque;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::{self, JoinHandle};
use std::time::Duration;

#[derive(Default)]
struct Inner {
    // Current reporter interval.
    applied: u64,
    presented: u64,
    superseded: u64,
    late: u64,
    bytes: u64,
    lat_ms: Vec<f64>,
    // Session.
    total_applied: u64,
    total_presented: u64,
    total_superseded: u64,
    total_late: u64,
    started_ns: u64,
    interval_start_ns: u64,
    active_ns: u64,
    active_presented: u64,
    refresh_ns: u64,
}

pub struct Stats(Mutex<Inner>, pub Arc<AudioStats>);

impl Default for Stats {
    fn default() -> Self { Self::with_audio(Arc::default()) }
}

#[derive(Debug, Clone, Default)]
pub struct Totals {
    pub applied: u64,
    pub presented: u64,
    pub superseded: u64,
    pub late: u64,
    /// Session length so far, and the part of it in which frames were applied.
    pub secs: f64,
    pub active_secs: f64,
    /// Presented frames per second of active time.
    pub active_updates_per_s: f64,
    /// Display refresh from the presenter (wp_presentation), 0 until known.
    pub refresh_hz: f64,
}

impl Totals {
    /// Applied but never shown, for whatever reason (superseded + late).
    pub fn dropped(&self) -> u64 { self.superseded + self.late }
    pub fn idle_secs(&self) -> f64 { (self.secs - self.active_secs).max(0.0) }
}

impl Stats {
    /// Session stats that also report the session's audio counters.
    pub fn with_audio(audio: Arc<AudioStats>) -> Self { let n = now_ns(); Self(Mutex::new(Inner { started_ns: n, interval_start_ns: n, ..Default::default() }), audio) }
    pub fn audio(&self) -> &AudioStats { &self.1 }
    pub fn applied(&self, bytes: u64) { let mut s = self.0.lock().unwrap(); s.applied += 1; s.total_applied += 1; s.bytes += bytes; }
    /// A new frame reached the glass; `superseded` + `late` frames since the previous one were never shown.
    pub fn presented(&self, latency_ns: u64, superseded: u64, late: u64) {
        let mut s = self.0.lock().unwrap();
        s.presented += 1; s.total_presented += 1;
        s.superseded += superseded; s.total_superseded += superseded;
        s.late += late; s.total_late += late;
        s.lat_ms.push(latency_ns as f64 / 1e6);
    }
    /// The display's refresh period as the presenter measures it.
    pub fn set_refresh(&self, period_ns: u64) { if period_ns > 0 { self.0.lock().unwrap().refresh_ns = period_ns; } }

    pub fn totals(&self) -> Totals {
        let s = self.0.lock().unwrap();
        let n = now_ns();
        // Include the interval in progress.
        let (mut active, mut ap) = (s.active_ns, s.active_presented);
        if s.applied > 0 { active += n - s.interval_start_ns; ap += s.presented; }
        let active_secs = active as f64 / 1e9;
        Totals {
            applied: s.total_applied, presented: s.total_presented, superseded: s.total_superseded, late: s.total_late,
            secs: (n - s.started_ns) as f64 / 1e9, active_secs,
            active_updates_per_s: if active_secs > 0.0 { ap as f64 / active_secs } else { 0.0 },
            refresh_hz: if s.refresh_ns > 0 { 1e9 / s.refresh_ns as f64 } else { 0.0 },
        }
    }

    /// Snapshot and reset the per-interval counters (field names: see the README, "stats message").
    fn take(&self) -> serde_json::Value {
        let n = now_ns();
        let mut s = self.0.lock().unwrap();
        let dt = (n - s.interval_start_ns) as f64 / 1e9;
        let active = s.applied > 0;
        if active { s.active_ns += n - s.interval_start_ns; s.active_presented += s.presented; }
        s.interval_start_ns = n;
        let mut l = std::mem::take(&mut s.lat_ms);
        l.sort_by(|a, b| a.partial_cmp(b).unwrap());
        let pct = |p: f64| if l.is_empty() { 0.0 } else { l[((l.len() - 1) as f64 * p).round() as usize] };
        let secs = (n - s.started_ns) as f64 / 1e9;
        let active_s = s.active_ns as f64 / 1e9;
        let ups = s.presented as f64 / dt;
        let mut v = json!({
            "refresh_hz": if s.refresh_ns > 0 { 1e9 / s.refresh_ns as f64 } else { 0.0 },
            "updates_per_s": ups, "presented_fps": ups, "applied_fps": s.applied as f64 / dt,
            "superseded": s.superseded, "late": s.late, "dropped": s.superseded + s.late,
            "active": active,
            "gbit_s": s.bytes as f64 * 8.0 / dt / 1e9, "recv_to_present_ms_p50": pct(0.5), "recv_to_present_ms_p95": pct(0.95),
            "session_s": secs, "active_s": active_s, "idle_s": (secs - active_s).max(0.0),
            "active_updates_per_s": if active_s > 0.0 { s.active_presented as f64 / active_s } else { 0.0 },
            "total_applied": s.total_applied, "total_presented": s.total_presented,
            "total_superseded": s.total_superseded, "total_late": s.total_late,
        });
        s.applied = 0; s.presented = 0; s.superseded = 0; s.late = 0; s.bytes = 0;
        if let (Some(o), serde_json::Value::Object(a)) = (v.as_object_mut(), self.1.json()) { o.extend(a); }
        v
    }
}

/// Sends `stats` once a second; `panel` (if any) keeps the newest snapshot for the control panels.
pub fn spawn_reporter(stats: Arc<Stats>, ctl: CtlTx, stop: Arc<AtomicBool>, panel: Option<Arc<crate::panel::Panel>>) -> JoinHandle<()> {
    thread::spawn(move || {
        let mut last = now_ns();
        while !stop.load(Ordering::Relaxed) {
            thread::sleep(Duration::from_millis(20));
            let n = now_ns();
            if n - last < 1_000_000_000 { continue; }
            last = n;
            let v = stats.take();
            log::debug!("stats {v}");
            if let Some(p) = &panel { p.set_live(v.clone()); }
            if ctl.send(&Control::Stats(v)).is_err() { return; }
        }
    })
}

/// Splits the frames skipped between two presented frames into superseded and late.
///
/// Definition (exact, from presentation timestamps only): let frame P be presented at `t_P` and the next
/// presented frame S at `t_S`, `n = round((t_S - t_P) / refresh)` refreshes later. Frames P < k < S were
/// applied but never shown. If `n == 1` every refresh showed a new frame, so all of them were superseded.
/// If `n > 1`, the `n - 1` refreshes in between repeated P. A skipped frame k is **late** if it was
/// applied early enough to have been shown at the refresh just before S, i.e.
/// `applied_k + min_latency <= t_S - refresh`, where `min_latency` is the fastest apply->present this
/// session has achieved (the pipeline floor: commit, compositor latch, flip). At most `n - 1` frames
/// count as late (one per repeated refresh); the rest are superseded.
#[derive(Default)]
pub struct SkipClassifier {
    applied: VecDeque<(u64, u64)>,
    last: Option<(u64, u64)>,
    min_lat: u64,
}

impl SkipClassifier {
    /// Frame `seq` was applied (handed to the GPU / committable) at `t_ns`.
    pub fn applied(&mut self, seq: u64, t_ns: u64) {
        if self.applied.len() >= 4096 { self.applied.pop_front(); }
        self.applied.push_back((seq, t_ns));
    }

    /// Frame `seq` was presented at `t_ns` with refresh period `period_ns`: returns (superseded, late)
    /// for the frames skipped since the previously presented one.
    pub fn presented(&mut self, seq: u64, t_ns: u64, period_ns: u64) -> (u64, u64) {
        let prev = self.last.map_or(0, |l| l.0);
        if let Some(&(_, a)) = self.applied.iter().find(|e| e.0 == seq) {
            let lat = t_ns.saturating_sub(a);
            self.min_lat = if self.min_lat == 0 { lat } else { self.min_lat.min(lat) };
        }
        let skipped = seq.saturating_sub(prev + 1);
        let n = match self.last {
            Some((_, tp)) if period_ns > 0 => ((t_ns.saturating_sub(tp) as f64 / period_ns as f64).round() as u64).max(1),
            _ => 1,
        };
        let mut late = 0;
        if n > 1 && skipped > 0 {
            let deadline = t_ns.saturating_sub(period_ns);
            let could = self.applied.iter().filter(|e| e.0 > prev && e.0 < seq && e.1 + self.min_lat <= deadline).count() as u64;
            late = could.min(n - 1).min(skipped);
        }
        while self.applied.front().is_some_and(|e| e.0 <= seq) { self.applied.pop_front(); }
        self.last = Some((seq, t_ns));
        (skipped - late, late)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    const P: u64 = 16_666_667;
    const MS: u64 = 1_000_000;

    #[test]
    fn two_frames_in_one_refresh_are_superseded() {
        let mut c = SkipClassifier::default();
        c.applied(1, 0);
        assert_eq!(c.presented(1, 20 * MS, P), (0, 0));
        c.applied(2, 10 * MS);
        c.applied(3, 15 * MS); // replaces 2 within the same refresh
        assert_eq!(c.presented(3, 20 * MS + P, P), (1, 0));
    }

    #[test]
    fn frame_that_missed_its_refresh_is_late() {
        let mut c = SkipClassifier::default();
        c.applied(1, 0);
        assert_eq!(c.presented(1, 20 * MS, P), (0, 0)); // min latency 20 ms
        c.applied(2, 5 * MS); // could have made 20+P (needs 25 ms) ... but that refresh repeated 1
        c.applied(3, 5 * MS + P);
        assert_eq!(c.presented(3, 20 * MS + 2 * P, P), (0, 1));
    }

    #[test]
    fn burst_after_idle_is_superseded_not_late() {
        let mut c = SkipClassifier::default();
        c.applied(1, 0);
        assert_eq!(c.presented(1, 20 * MS, P), (0, 0));
        // 1 s of nothing, then two frames 2 ms apart: the long gap is idle, not stutter.
        c.applied(2, 1000 * MS);
        c.applied(3, 1002 * MS);
        assert_eq!(c.presented(3, 1022 * MS, P), (1, 0));
    }

    #[test]
    fn stats_active_time_and_totals() {
        let s = Stats::default();
        s.applied(100);
        s.presented(5 * MS, 1, 2);
        s.set_refresh(16_672_000);
        let t = s.totals();
        assert_eq!((t.applied, t.presented, t.superseded, t.late, t.dropped()), (1, 1, 1, 2, 3));
        assert!((t.refresh_hz - 59.98).abs() < 0.01);
        assert!(t.active_secs > 0.0 && t.active_secs <= t.secs);
        let v = s.take();
        for k in ["audio_underruns", "audio_drops", "audio_gaps", "audio_queue_ms", "refresh_hz", "updates_per_s", "superseded", "late", "active", "active_s", "idle_s", "active_updates_per_s", "session_s"] {
            assert!(v.get(k).is_some(), "stats message lacks {k}: {v}");
        }
        assert_eq!(v["late"], 2);
        let v2 = s.take(); // nothing applied in this interval: idle
        assert_eq!(v2["active"], false);
    }
}
