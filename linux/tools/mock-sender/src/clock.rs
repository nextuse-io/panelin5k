// SPDX-License-Identifier: GPL-3.0-only
//! CLOCK_MONOTONIC in nanoseconds (the Linux protocol clock, PROTOCOL.md conventions).
pub fn now_ns() -> u64 {
    let mut ts = libc::timespec { tv_sec: 0, tv_nsec: 0 };
    unsafe { libc::clock_gettime(libc::CLOCK_MONOTONIC, &mut ts) };
    ts.tv_sec as u64 * 1_000_000_000 + ts.tv_nsec as u64
}

/// Clock offset (receiver - sender) from ping/pong samples, using the minimum-RTT sample of a
/// sliding window of 16 (PROTOCOL.md §5.3).
#[derive(Default)]
pub struct ClockSync {
    samples: std::collections::VecDeque<(i64, i64)>, // (rtt, offset)
}

impl ClockSync {
    pub fn add(&mut self, t1: u64, t2: u64, t3: u64, t4: u64) {
        let (t1, t2, t3, t4) = (t1 as i64, t2 as i64, t3 as i64, t4 as i64);
        let offset = ((t2 - t1) + (t3 - t4)) / 2;
        let rtt = (t4 - t1) - (t3 - t2);
        self.samples.push_back((rtt, offset));
        if self.samples.len() > 16 {
            self.samples.pop_front();
        }
    }
    pub fn offset(&self) -> Option<i64> {
        self.samples.iter().min_by_key(|s| s.0).map(|s| s.1)
    }
    pub fn min_rtt_ns(&self) -> Option<i64> {
        self.samples.iter().map(|s| s.0).min()
    }
}
