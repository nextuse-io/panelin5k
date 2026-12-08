// SPDX-License-Identifier: GPL-3.0-only
//! At most one frame per receiver vblank (PROTOCOL.md §5.2), a port of the macOS `VBlankPacer.swift`.
//!
//! The receiver presents the newest applied frame at each vblank; a frame must be applied `lead_ns`
//! before a vblank to make it (about 6–9 ms on the iMac/Hyprland receiver). Sending two frames
//! into the same slot only wastes link bandwidth and queues the second behind the first, so a newer
//! capture is held (newest wins, damage merged) until it would land in the next slot.
//! Times: sender clock and receiver clock, related by the §5.3 offset (receiver - sender).

pub struct VBlankPacer {
    pub lead_ns: i64,
    period_ns: i64,
    last_vblank_ns: i64,
    /// EMA of pipeline start (sender) -> applied (receiver), offset-corrected.
    pipeline_ns: f64,
    samples: u32,
    last_slot: i64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Decision { Go(Option<i64>), Wait(u64) }

impl Default for VBlankPacer {
    fn default() -> Self { Self { lead_ns: 7_000_000, period_ns: 0, last_vblank_ns: 0, pipeline_ns: 0.0, samples: 0, last_slot: i64::MIN } }
}

impl VBlankPacer {
    pub fn refresh_hz(&self) -> f64 { if self.period_ns > 0 { 1e9 / self.period_ns as f64 } else { f64::NAN } }
    pub fn is_ready(&self) -> bool { self.period_ns > 0 && self.samples >= 3 }
    pub fn pipeline_ms(&self) -> f64 { self.pipeline_ns / 1e6 }

    /// Period and phase; the slot grid only moves by whole periods, so committed slots keep their meaning.
    pub fn vblank(&mut self, period_ns: u64, last_ns: u64) {
        let (p, last) = (period_ns as i64, last_ns as i64);
        if p <= 0 { return; }
        if self.period_ns == 0 {
            self.last_vblank_ns = last;
        } else {
            let n = ((last - self.last_vblank_ns) as f64 / p as f64).round();
            self.last_vblank_ns = last - (n * p as f64) as i64;
        }
        self.period_ns = p;
    }

    /// One measurement: the frame's pipeline start (sender clock) and its `applied_ns` (receiver clock).
    pub fn observe(&mut self, start_ns: u64, applied_ns: u64, offset: i64) {
        let d = (applied_ns as i64 - offset - start_ns as i64) as f64;
        if !(d > 0.0 && d < 200e6) { return; }
        self.pipeline_ns = if self.samples == 0 { d } else { self.pipeline_ns * 0.85 + d * 0.15 };
        self.samples += 1;
    }

    fn slot(&self, start_ns: u64, offset: i64) -> i64 {
        let applied = (start_ns as i64 + offset) as f64 + self.pipeline_ns;
        ((applied + self.lead_ns as f64 - self.last_vblank_ns as f64) / self.period_ns as f64).ceil() as i64
    }

    /// Should a frame start now? `Wait(t)`: the sender time at which the next slot opens.
    pub fn admit(&self, now_ns: u64, offset: Option<i64>) -> Decision {
        let Some(offset) = offset else { return Decision::Go(None) };
        if !self.is_ready() { return Decision::Go(None); }
        let k = self.slot(now_ns, offset);
        if k > self.last_slot { return Decision::Go(Some(k)); }
        let edge = self.last_vblank_ns as f64 + self.last_slot as f64 * self.period_ns as f64 - self.lead_ns as f64 - offset as f64 - self.pipeline_ns;
        Decision::Wait(((now_ns as f64 + 500_000.0).max(edge + 250_000.0)) as u64)
    }

    pub fn commit(&mut self, slot: Option<i64>) { if let Some(s) = slot { self.last_slot = self.last_slot.max(s); } }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn one_frame_per_vblank() {
        let mut p = VBlankPacer::default();
        let period = 16_666_667u64;
        p.vblank(period, 1_000_000_000);
        for i in 0..3 { p.observe(900_000_000 + i, 903_000_000 + i, 0); } // 3 ms pipeline, offset 0
        assert!(p.is_ready());
        let now = 1_000_000_000 + 2_000_000;
        let Decision::Go(Some(k)) = p.admit(now, Some(0)) else { panic!("first frame must go") };
        p.commit(Some(k));
        // A second frame right after lands in the same slot: it has to wait until the slot edge.
        let Decision::Wait(t) = p.admit(now + 1_000_000, Some(0)) else { panic!("second frame must wait") };
        assert!(t > now + 1_000_000);
        // At that time it maps to the next slot.
        assert_eq!(p.admit(t, Some(0)), Decision::Go(Some(k + 1)));
    }

    #[test]
    fn not_ready_goes() {
        let p = VBlankPacer::default();
        assert_eq!(p.admit(5, Some(0)), Decision::Go(None));
        assert_eq!(p.admit(5, None), Decision::Go(None));
    }
}
