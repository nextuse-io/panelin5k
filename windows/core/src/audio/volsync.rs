// SPDX-License-Identifier: GPL-3.0-only
//! Two-way volume sync between the Windows master volume and the receiver's, as pure logic (no OS, no sockets).
//!
//! Each side has its own baseline, the last level known on that side. A report is a *change* only when it differs from
//! that side's baseline. When we write a level to a side, that side's baseline moves to it, and the level is remembered
//! as "in flight": the echo (Windows calls back for a volume we set; the receiver reports a volume we asked for) matches
//! an in-flight level and is dropped, even when it arrives after newer levels were sent (a fast slider drag). Nothing is
//! written at the start of a session: the first real change on either side is the first thing that travels.
use std::time::{Duration, Instant};

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Level { pub value: f32, pub muted: bool }

/// Volumes closer than this are the same (Windows steps by 1/100 or finer, the receiver reports its own rounding).
pub const EPS: f32 = 0.006;
/// How long an echo is expected at the latest.
const ECHO: Duration = Duration::from_millis(1500);

impl Level {
    pub fn new(value: f32, muted: bool) -> Self { Self { value: value.clamp(0.0, 1.0), muted } }
    pub fn same(&self, o: &Level) -> bool { self.muted == o.muted && (self.value - o.value).abs() <= EPS }
}

#[derive(Default)]
struct Side { baseline: Option<Level>, in_flight: Vec<(Level, Instant)> }

impl Side {
    /// A level reported by this side. `true` = a real change (to forward).
    fn report(&mut self, l: Level, now: Instant) -> bool {
        self.in_flight.retain(|(_, t)| now.duration_since(*t) < ECHO);
        if let Some(i) = self.in_flight.iter().position(|(f, _)| f.same(&l)) {
            // Our own write coming back; whatever was sent before it is settled too.
            self.in_flight.drain(..=i);
            self.baseline = Some(l);
            return false;
        }
        let changed = self.baseline.is_none_or(|b| !b.same(&l));
        self.baseline = Some(l);
        changed
    }

    /// We write `l` to this side.
    fn wrote(&mut self, l: Level, now: Instant) {
        self.baseline = Some(l);
        self.in_flight.push((l, now));
    }
}

#[derive(Default)]
pub struct VolumeSync { windows: Side, receiver: Side }

impl VolumeSync {
    pub fn new() -> Self { Self::default() }

    /// The Windows volume or mute changed (or was read). `Some(level)`: send it to the receiver.
    pub fn from_windows(&mut self, l: Level, now: Instant) -> Option<Level> {
        let first = self.windows.baseline.is_none();
        if !self.windows.report(l, now) || first { return None; } // the first reading is only a baseline
        self.receiver.wrote(l, now);
        Some(l)
    }

    /// The receiver reported its volume. `Some(level)`: set it on Windows.
    pub fn from_receiver(&mut self, l: Level, now: Instant) -> Option<Level> {
        let first = self.receiver.baseline.is_none();
        if !self.receiver.report(l, now) || first { return None; }
        self.windows.wrote(l, now);
        Some(l)
    }

    /// Forgets everything (a new session or the default output device changed).
    pub fn reset(&mut self) { *self = Self::default(); }

    /// The default output device changed: Windows' baseline is read again, the receiver's stays.
    pub fn windows_device_changed(&mut self) { self.windows = Side::default(); }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn l(v: f32) -> Level { Level::new(v, false) }
    fn t0() -> Instant { Instant::now() }

    #[test]
    fn first_readings_are_baselines_and_nothing_travels() {
        let (mut s, t) = (VolumeSync::new(), t0());
        assert_eq!(s.from_windows(l(0.3), t), None);
        assert_eq!(s.from_receiver(l(0.8), t), None, "the two may differ at the start; nobody is overwritten");
    }

    #[test]
    fn windows_change_goes_to_the_receiver_and_the_echo_is_dropped() {
        let (mut s, t) = (VolumeSync::new(), t0());
        s.from_windows(l(0.3), t);
        s.from_receiver(l(0.8), t);
        assert_eq!(s.from_windows(l(0.5), t), Some(l(0.5)));
        assert_eq!(s.from_windows(l(0.5), t), None, "a repeated callback is not a change");
        assert_eq!(s.from_receiver(l(0.5), t), None, "the receiver confirms what we asked for");
        assert_eq!(s.from_receiver(l(0.5), t), None);
    }

    #[test]
    fn receiver_change_goes_to_windows_and_the_callback_is_dropped() {
        let (mut s, t) = (VolumeSync::new(), t0());
        s.from_windows(l(0.3), t);
        s.from_receiver(l(0.8), t);
        assert_eq!(s.from_receiver(l(0.6), t), Some(l(0.6)));
        assert_eq!(s.from_windows(l(0.6), t), None, "Windows calls back about the volume we just set");
        // And the loop is closed: a further change on Windows still travels.
        assert_eq!(s.from_windows(l(0.7), t), Some(l(0.7)));
    }

    #[test]
    fn a_fast_drag_does_not_fight_with_late_echoes() {
        let (mut s, t) = (VolumeSync::new(), t0());
        s.from_windows(l(0.1), t);
        s.from_receiver(l(0.1), t);
        // Dragging on Windows: 0.2, 0.3, 0.4 are sent; the receiver confirms them one by one, late.
        for v in [0.2, 0.3, 0.4] { assert_eq!(s.from_windows(l(v), t), Some(l(v))); }
        for v in [0.2, 0.3, 0.4] { assert_eq!(s.from_receiver(l(v), t), None, "echo of {v}"); }
        // The same from the other side.
        for v in [0.5, 0.6, 0.7] { assert_eq!(s.from_receiver(l(v), t), Some(l(v))); }
        for v in [0.5, 0.6, 0.7] { assert_eq!(s.from_windows(l(v), t), None, "callback for {v}"); }
        assert_eq!(s.from_windows(l(0.9), t), Some(l(0.9)));
    }

    #[test]
    fn small_differences_are_rounding() {
        let (mut s, t) = (VolumeSync::new(), t0());
        s.from_windows(l(0.50), t);
        assert_eq!(s.from_windows(l(0.504), t), None);
        assert!(s.from_windows(l(0.52), t).is_some());
    }

    #[test]
    fn mute_travels_both_ways() {
        let (mut s, t) = (VolumeSync::new(), t0());
        s.from_windows(l(0.4), t);
        s.from_receiver(l(0.4), t);
        assert_eq!(s.from_windows(Level::new(0.4, true), t), Some(Level::new(0.4, true)));
        assert_eq!(s.from_receiver(Level::new(0.4, true), t), None);
        assert_eq!(s.from_receiver(Level::new(0.4, false), t), Some(Level::new(0.4, false)));
        assert_eq!(s.from_windows(Level::new(0.4, false), t), None);
    }

    #[test]
    fn an_old_in_flight_level_is_not_an_echo_any_more() {
        let (mut s, t) = (VolumeSync::new(), t0());
        s.from_windows(l(0.2), t);
        s.from_receiver(l(0.2), t);
        assert_eq!(s.from_windows(l(0.5), t), Some(l(0.5)));
        // 2 s later the receiver is at 0.5 and someone there sets 0.2 again: that is a real change.
        let later = t + Duration::from_secs(2);
        assert_eq!(s.from_receiver(l(0.2), later), Some(l(0.2)));
    }

    #[test]
    fn a_new_output_device_rereads_the_windows_baseline_without_sending() {
        let (mut s, t) = (VolumeSync::new(), t0());
        s.from_windows(l(0.2), t);
        s.from_receiver(l(0.2), t);
        s.windows_device_changed();
        assert_eq!(s.from_windows(l(0.9), t), None, "the other device has its own volume: only a baseline");
        assert_eq!(s.from_windows(l(0.8), t), Some(l(0.8)));
    }

    #[test]
    fn reset_forgets() {
        let (mut s, t) = (VolumeSync::new(), t0());
        s.from_windows(l(0.2), t);
        s.reset();
        assert_eq!(s.from_windows(l(0.9), t), None);
    }
}
