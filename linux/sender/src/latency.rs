// SPDX-License-Identifier: GPL-3.0-only
//! Latency as the user sees it: in frames of a 60 Hz display, one frame = 16.667 ms,
//! rounded to 0.1, held as the lowest per-second median of the last 10 s (the same figure as the macOS sender).
//! Milliseconds are measured as before but shown only in debug mode (`--debug` or `PANELIN5K_DEBUG=1`), which also
//! writes `sender-debug.log` (`$XDG_STATE_HOME/panelin5k/`, default `~/.local/state/panelin5k/`).
use std::io::Write;
use std::sync::{Mutex, OnceLock};
use std::time::{SystemTime, UNIX_EPOCH};

pub const FRAME_MS: f64 = 1000.0 / 60.0;
pub const WINDOW_S: f64 = 10.0;

pub fn frames(ms: f64) -> f64 { (ms / FRAME_MS * 10.0).round() / 10.0 }

/// "2 frames", "2.4 frames", "1 frame".
pub fn frames_text(ms: f64) -> String {
    let f = frames(ms);
    format!("{} {}", if f.fract() == 0.0 { format!("{f:.0}") } else { format!("{f:.1}") }, if f == 1.0 { "frame" } else { "frames" })
}

/// Debug mode, decided once at start. `--debug` sets `PANELIN5K_DEBUG` (which also makes capture verbose).
pub fn debug() -> bool {
    static D: OnceLock<bool> = OnceLock::new();
    *D.get_or_init(|| std::env::var("PANELIN5K_DEBUG").map(|v| !v.is_empty() && v != "0").unwrap_or(false))
}

/// Rolling minimum: one per-second median in, the lowest value of the last 10 s out, refreshed every second.
#[derive(Default)]
pub struct HeldMin { win: std::collections::VecDeque<(f64, f64)> }

impl HeldMin {
    /// `t` is the time in seconds. Returns the lowest value of the last `WINDOW_S` seconds.
    pub fn add(&mut self, ms: f64, t: f64) -> f64 {
        if ms.is_finite() { self.win.push_back((t, ms)); }
        while self.win.front().map(|(t0, _)| t - t0 > WINDOW_S).unwrap_or(false) { self.win.pop_front(); }
        self.win.iter().map(|(_, v)| *v).reduce(f64::min).unwrap_or(f64::NAN)
    }
}

fn log_path() -> std::path::PathBuf {
    let base = std::env::var("XDG_STATE_HOME").map(std::path::PathBuf::from).unwrap_or_else(|_| {
        std::path::PathBuf::from(std::env::var("HOME").unwrap_or_else(|_| ".".into())).join(".local/state") });
    base.join("panelin5k/sender-debug.log")
}
pub fn log_file() -> std::path::PathBuf { log_path() }

fn timestamp() -> String {
    let d = SystemTime::now().duration_since(UNIX_EPOCH).unwrap_or_default();
    let (days, rem) = ((d.as_secs() / 86400) as i64, d.as_secs() % 86400);
    // civil from days (Howard Hinnant)
    let z = days + 719468; let era = z.div_euclid(146097); let doe = z.rem_euclid(146097);
    let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146096) / 365; let y = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100); let mp = (5 * doy + 2) / 153;
    let day = doy - (153 * mp + 2) / 5 + 1; let m = if mp < 10 { mp + 3 } else { mp - 9 };
    format!("{:04}-{:02}-{:02}T{:02}:{:02}:{:02}.{:03}Z", y + (m <= 2) as i64, m, day, rem / 3600, rem % 3600 / 60, rem % 60, d.subsec_millis())
}

/// Appends a timestamped line to the debug log; does nothing outside debug mode. Rotated at 5 MB.
pub fn log(line: &str) {
    if !debug() { return; }
    static F: Mutex<()> = Mutex::new(());
    let _g = F.lock().unwrap();
    let p = log_path();
    let _ = std::fs::create_dir_all(p.parent().unwrap());
    if std::fs::metadata(&p).map(|m| m.len() > 5_000_000).unwrap_or(false) { let _ = std::fs::rename(&p, p.with_extension("log.1")); }
    if let Ok(mut f) = std::fs::OpenOptions::new().create(true).append(true).open(&p) { let _ = writeln!(f, "[{}] {line}", timestamp()); }
}

/// Written once per session start: what somebody (or an AI agent) needs to read the numbers that follow.
pub fn log_environment(receiver: &str, detail: &str) {
    if !debug() { return; }
    let os = std::fs::read_to_string("/etc/os-release").ok().and_then(|s| s.lines().find_map(|l| l.strip_prefix("PRETTY_NAME=").map(|v| v.trim_matches('"').to_string()))).unwrap_or_default();
    let kernel = std::fs::read_to_string("/proc/sys/kernel/osrelease").unwrap_or_default();
    log(&format!("=== debug session: receiver {receiver} | {detail}"));
    log(&format!("sender {} | {os} | kernel {} | hyprland {}", env!("CARGO_PKG_VERSION"), kernel.trim(), std::env::var("HYPRLAND_INSTANCE_SIGNATURE").is_ok()));
    log("legend: e2e = capture->presented on the receiver (ms, via the clock offset); fr = e2e / 16.667 ms; enc = encode; rtt = best clock-sync round trip; inflight = frames sent but not yet applied; paced = frames held for the vblank; stalls = flow-control stalls; rolling-min = lowest per-second median of the last 10 s, updated every second, the figure the panel shows");
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn frames_round_to_a_tenth() {
        assert_eq!(frames(33.333), 2.0);
        assert_eq!(frames(40.0), 2.4);
        assert_eq!(frames_text(33.3), "2 frames");
        assert_eq!(frames_text(40.0), "2.4 frames");
        assert_eq!(frames_text(16.7), "1 frame");
    }
    #[test]
    fn held_min_is_a_rolling_minimum() {
        let mut h = HeldMin::default();
        assert_eq!(h.add(40.0, 0.0), 40.0); // first value shows at once
        assert_eq!(h.add(30.0, 1.0), 30.0);
        assert_eq!(h.add(50.0, 2.0), 30.0);
        assert_eq!(h.add(50.0, 11.5), 50.0); // the 30 left the 10 s window
    }
}
