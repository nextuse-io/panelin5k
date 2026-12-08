// SPDX-License-Identifier: GPL-3.0-only
//! Display controls (PROTOCOL.md §5.4): `set_brightness` / `set_volume` from the sender are
//! coalesced (the slider sends up to ~20/s; only the newest value is applied, at most every
//! `MIN_INTERVAL`) and applied without root:
//! - **Brightness**: logind `Session.SetBrightness("backlight", DEV, raw)` on the user's graphical
//!   session (via `busctl`), read back from sysfs. 0..1 maps linearly onto 0..`max_brightness`
//!   (at least 1 while the value is above 0, so the panel never goes fully dark by rounding).
//! - **Volume**: `wpctl set-volume` / `set-mute` on `@DEFAULT_AUDIO_SINK@`, clamped to 0..1.
//!
//! The current levels go back as `brightness` / `volume` after `started`, after each change, and when
//! they change on the iMac itself: Omarchy's brightness/volume keys or autobright (wluma). Those are
//! polled every 400 ms (sysfs `actual_brightness`, `wpctl get-volume`); a control is not polled for
//! 1 s after the sender changed it, and changes inside a small dead-band are not reported, so the
//! sender's own slider moves are never echoed back.
use crate::ctl::CtlTx;
use panelin5k_protocol::control::Control;
use std::path::PathBuf;
use std::process::Command;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

/// Shortest time between two applications of the same control.
pub const MIN_INTERVAL: Duration = Duration::from_millis(50);
/// How often the iMac's own levels are re-read (brightness keys, volume keys, autobright/wluma), and
/// how long after a sender change of the same control that is held off (no echo of our own ramp).
const POLL: Duration = Duration::from_millis(400);
const QUIET_AFTER_SET: Duration = Duration::from_millis(1000);
/// Dead-bands: smaller differences from the last value sent are not reported.
const DEAD_BRIGHTNESS: f64 = 0.015;
const DEAD_VOLUME: f64 = 0.006;

/// Keeps only the newest value and releases it at most once per `min_interval` (pure, unit-tested).
#[derive(Debug)]
pub struct Coalescer<T> {
    pending: Option<T>,
    last_apply: Option<Instant>,
    min_interval: Duration,
}

impl<T> Coalescer<T> {
    pub fn new(min_interval: Duration) -> Self { Self { pending: None, last_apply: None, min_interval } }
    /// A new value replaces any value not applied yet.
    pub fn push(&mut self, v: T) { self.pending = Some(v); }
    /// The value to apply now, if one is pending and the interval has passed.
    pub fn take_due(&mut self, now: Instant) -> Option<T> {
        if self.pending.is_none() { return None; }
        if self.last_apply.is_some_and(|t| now.duration_since(t) < self.min_interval) { return None; }
        self.last_apply = Some(now);
        self.pending.take()
    }
    /// How long until a pending value becomes due (None: nothing pending).
    pub fn wait(&self, now: Instant) -> Option<Duration> {
        self.pending.as_ref()?;
        Some(self.last_apply.map_or(Duration::ZERO, |t| self.min_interval.saturating_sub(now.duration_since(t))))
    }
    pub fn last_apply(&self) -> Option<Instant> { self.last_apply }
}

/// The machine side, so the logic can be tested without hardware.
pub trait Hw: Send + Sync {
    /// Brightness 0..1, None if there is no backlight.
    fn brightness(&self) -> Option<f64>;
    fn set_brightness(&self, v: f64) -> Result<(), String>;
    /// (volume 0..1, muted), None if there is no default sink / wpctl.
    fn volume(&self) -> Option<(f64, bool)>;
    fn set_volume(&self, v: f64, muted: bool) -> Result<(), String>;
}

/// The real iMac: sysfs + logind for the backlight, wpctl for the default sink.
pub struct SystemHw {
    pub backlight: Option<String>,
    session: Mutex<Option<String>>,
    last_mute: Mutex<Option<bool>>,
}

impl SystemHw {
    /// `dev`: a `/sys/class/backlight` entry; None picks `acpi_video0`, else the first one.
    pub fn new(dev: Option<String>) -> Self {
        let backlight = dev.or_else(|| {
            let names: Vec<String> = std::fs::read_dir("/sys/class/backlight").ok()?
                .filter_map(|e| e.ok()?.file_name().into_string().ok()).collect();
            names.iter().find(|n| *n == "acpi_video0").or(names.first()).cloned()
        });
        Self { backlight, session: Mutex::new(None), last_mute: Mutex::new(None) }
    }
    fn dir(&self) -> Option<PathBuf> { self.backlight.as_ref().map(|d| PathBuf::from("/sys/class/backlight").join(d)) }
    fn max(&self) -> Option<u64> { read_u64(&self.dir()?.join("max_brightness")).filter(|m| *m > 0) }

    /// The logind session to call: the user's graphical session (`User.Display`), so this also works
    /// when the daemon was started from SSH; `session/auto` if that cannot be found.
    fn session_path(&self) -> String {
        let mut s = self.session.lock().unwrap();
        if let Some(p) = s.as_ref() { return p.clone(); }
        let out = run("busctl", &["get-property", "org.freedesktop.login1", "/org/freedesktop/login1/user/self", "org.freedesktop.login1.User", "Display"]);
        // (so) "1" "/org/freedesktop/login1/session/_31"
        let p = out.ok().and_then(|o| o.split('"').nth(3).map(str::to_string)).filter(|p| p.starts_with("/org/freedesktop/login1/session/"))
            .unwrap_or_else(|| "/org/freedesktop/login1/session/auto".into());
        log::info!("brightness: logind session {p}");
        *s = Some(p.clone());
        p
    }
}

fn read_u64(p: &std::path::Path) -> Option<u64> { std::fs::read_to_string(p).ok()?.trim().parse().ok() }

fn run(cmd: &str, args: &[&str]) -> Result<String, String> {
    let o = Command::new(cmd).args(args).output().map_err(|e| format!("{cmd}: {e}"))?;
    if !o.status.success() { return Err(format!("{cmd} {}: {}", args.join(" "), String::from_utf8_lossy(&o.stderr).trim())); }
    Ok(String::from_utf8_lossy(&o.stdout).into_owned())
}

/// 0..1 to a raw backlight level.
pub fn brightness_raw(v: f64, max: u64) -> u64 {
    let v = v.clamp(0.0, 1.0);
    let raw = (v * max as f64).round() as u64;
    if v > 0.0 { raw.max(1) } else { 0 }
}

/// `wpctl get-volume` output: "Volume: 0.26" or "Volume: 0.26 [MUTED]".
pub fn parse_wpctl_volume(s: &str) -> Option<(f64, bool)> {
    let rest = s.trim().strip_prefix("Volume:")?.trim();
    let v: f64 = rest.split_whitespace().next()?.parse().ok()?;
    Some((v, rest.contains("[MUTED]")))
}

impl Hw for SystemHw {
    fn brightness(&self) -> Option<f64> {
        let d = self.dir()?;
        let cur = read_u64(&d.join("actual_brightness")).or_else(|| read_u64(&d.join("brightness")))?;
        Some((cur as f64 / self.max()? as f64).clamp(0.0, 1.0))
    }
    fn set_brightness(&self, v: f64) -> Result<(), String> {
        let dev = self.backlight.clone().ok_or("no backlight device")?;
        let raw = brightness_raw(v, self.max().ok_or("cannot read max_brightness")?);
        let path = self.session_path();
        run("busctl", &["call", "org.freedesktop.login1", &path, "org.freedesktop.login1.Session", "SetBrightness", "ssu", "backlight", &dev, &raw.to_string()])
            .or_else(|e| run("brightnessctl", &["-q", "-d", &dev, "set", &raw.to_string()]).map_err(|e2| format!("{e}; {e2}")))
            .map(|_| ())
    }
    fn volume(&self) -> Option<(f64, bool)> {
        parse_wpctl_volume(&run("wpctl", &["get-volume", "@DEFAULT_AUDIO_SINK@"]).ok()?)
    }
    fn set_volume(&self, v: f64, muted: bool) -> Result<(), String> {
        run("wpctl", &["set-volume", "@DEFAULT_AUDIO_SINK@", &format!("{:.4}", v.clamp(0.0, 1.0))])?;
        let mut lm = self.last_mute.lock().unwrap();
        if *lm != Some(muted) {
            run("wpctl", &["set-mute", "@DEFAULT_AUDIO_SINK@", if muted { "1" } else { "0" }])?;
            *lm = Some(muted);
        }
        Ok(())
    }
}

struct Pending { brightness: Coalescer<f64>, volume: Coalescer<(f64, bool)> }

/// One session's control worker. `set_*` never block the control loop.
pub struct Controls {
    st: Arc<(Mutex<Pending>, Condvar)>,
    stop: Arc<AtomicBool>,
    thread: Option<JoinHandle<()>>,
}

impl Controls {
    /// Sends the current levels at once, then applies requests and reports changes until `stop`.
    pub fn start(hw: Arc<dyn Hw>, ctl: CtlTx, stop: Arc<AtomicBool>) -> Self {
        let st = Arc::new((Mutex::new(Pending { brightness: Coalescer::new(MIN_INTERVAL), volume: Coalescer::new(MIN_INTERVAL) }), Condvar::new()));
        let (s, st2) = (stop.clone(), st.clone());
        let thread = thread::spawn(move || worker(hw, ctl, st2, s));
        Self { st, stop, thread: Some(thread) }
    }
    pub fn set_brightness(&self, v: f64) { if v.is_finite() { self.st.0.lock().unwrap().brightness.push(v.clamp(0.0, 1.0)); self.st.1.notify_one(); } }
    pub fn set_volume(&self, v: f64, muted: bool) { if v.is_finite() { self.st.0.lock().unwrap().volume.push((v.clamp(0.0, 1.0), muted)); self.st.1.notify_one(); } }
}

impl Drop for Controls {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::SeqCst);
        self.st.1.notify_all();
        if let Some(t) = self.thread.take() { let _ = t.join(); }
    }
}

fn worker(hw: Arc<dyn Hw>, ctl: CtlTx, st: Arc<(Mutex<Pending>, Condvar)>, stop: Arc<AtomicBool>) {
    let mut sent_b = hw.brightness();
    let mut sent_v = hw.volume();
    if let Some(v) = sent_b { let _ = ctl.send(&Control::Brightness { value: v }); }
    if let Some((v, m)) = sent_v { let _ = ctl.send(&Control::Volume { value: v, muted: m }); }
    log::info!("controls: backlight {:?}, volume {:?}", sent_b, sent_v);
    let mut last_poll = Instant::now();
    let mut guard = st.0.lock().unwrap();
    while !stop.load(Ordering::Relaxed) {
        let now = Instant::now();
        let wait = [guard.brightness.wait(now), guard.volume.wait(now), Some(POLL.saturating_sub(now.duration_since(last_poll)))]
            .into_iter().flatten().min().unwrap_or(POLL).min(Duration::from_millis(200));
        if !wait.is_zero() { guard = st.1.wait_timeout(guard, wait).unwrap().0; }
        let now = Instant::now();
        let (b, v) = (guard.brightness.take_due(now), guard.volume.take_due(now));
        let quiet = |c: Option<Instant>| c.is_some_and(|t| now.duration_since(t) < QUIET_AFTER_SET);
        let (quiet_b, quiet_v) = (quiet(guard.brightness.last_apply()), quiet(guard.volume.last_apply()));
        drop(guard);
        if let Some(b) = b {
            match hw.set_brightness(b) {
                Ok(()) => { sent_b = Some(b); let _ = ctl.send(&Control::Brightness { value: b }); }
                Err(e) => log::warn!("set_brightness {b:.3}: {e}"),
            }
        }
        if let Some((vv, m)) = v {
            match hw.set_volume(vv, m) {
                Ok(()) => { sent_v = Some((vv, m)); let _ = ctl.send(&Control::Volume { value: vv, muted: m }); }
                Err(e) => log::warn!("set_volume {vv:.3}: {e}"),
            }
        }
        // Changes made on the iMac itself (keys, other apps): report them, but not while the sender is sliding.
        if now.duration_since(last_poll) >= POLL {
            last_poll = now;
            if !quiet_b {
                if let Some(cur) = hw.brightness() {
                    if sent_b.is_none_or(|s| (s - cur).abs() > DEAD_BRIGHTNESS) { sent_b = Some(cur); let _ = ctl.send(&Control::Brightness { value: cur }); }
                }
            }
            if !quiet_v {
                if let Some((cv, cm)) = hw.volume() {
                    if sent_v.is_none_or(|(s, sm)| (s - cv).abs() > DEAD_VOLUME || sm != cm) { sent_v = Some((cv, cm)); let _ = ctl.send(&Control::Volume { value: cv, muted: cm }); }
                }
            }
        }
        guard = st.0.lock().unwrap();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn coalescer_applies_first_at_once_then_only_the_newest_per_interval() {
        let t0 = Instant::now();
        let ms = |n| t0 + Duration::from_millis(n);
        let mut c = Coalescer::new(Duration::from_millis(50));
        assert_eq!(c.take_due(t0), None);
        c.push(0.1);
        assert_eq!(c.wait(t0), Some(Duration::ZERO));
        assert_eq!(c.take_due(t0), Some(0.1));
        // A 20/s slider burst: 0.2, 0.3, 0.4 within the interval collapse to 0.4.
        c.push(0.2); c.push(0.3);
        assert_eq!(c.take_due(ms(10)), None);
        assert_eq!(c.wait(ms(10)), Some(Duration::from_millis(40)));
        c.push(0.4);
        assert_eq!(c.take_due(ms(49)), None);
        assert_eq!(c.take_due(ms(50)), Some(0.4));
        assert_eq!(c.take_due(ms(200)), None);
        assert_eq!(c.wait(ms(200)), None);
        c.push(0.5); // idle long enough: applied at once
        assert_eq!(c.take_due(ms(201)), Some(0.5));
    }

    #[test]
    fn brightness_mapping_is_linear_and_never_rounds_to_off() {
        assert_eq!(brightness_raw(0.0, 100), 0);
        assert_eq!(brightness_raw(1.0, 100), 100);
        assert_eq!(brightness_raw(0.34, 100), 34);
        assert_eq!(brightness_raw(0.001, 100), 1);
        assert_eq!(brightness_raw(1.7, 100), 100);
        assert_eq!(brightness_raw(-1.0, 100), 0);
        assert_eq!(brightness_raw(0.5, 1023), 512);
    }

    #[test]
    fn wpctl_volume_parses() {
        assert_eq!(parse_wpctl_volume("Volume: 0.26\n"), Some((0.26, false)));
        assert_eq!(parse_wpctl_volume("Volume: 0.40 [MUTED]\n"), Some((0.4, true)));
        assert_eq!(parse_wpctl_volume("nope"), None);
    }

    #[derive(Default)]
    struct Fake { b: Mutex<Vec<f64>>, v: Mutex<Vec<(f64, bool)>> }
    impl Hw for Fake {
        fn brightness(&self) -> Option<f64> { Some(self.b.lock().unwrap().last().copied().unwrap_or(0.5)) }
        fn set_brightness(&self, v: f64) -> Result<(), String> { self.b.lock().unwrap().push(v); Ok(()) }
        fn volume(&self) -> Option<(f64, bool)> { Some(self.v.lock().unwrap().last().copied().unwrap_or((0.3, false))) }
        fn set_volume(&self, v: f64, m: bool) -> Result<(), String> { self.v.lock().unwrap().push((v, m)); Ok(()) }
    }

    #[test]
    fn worker_coalesces_a_burst_and_reports() {
        use panelin5k_protocol::control::decode_frame;
        use std::io::Read;
        let l = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let mut peer = std::net::TcpStream::connect(l.local_addr().unwrap()).unwrap();
        let (s, _) = l.accept().unwrap();
        let hw = Arc::new(Fake::default());
        let stop = Arc::new(AtomicBool::new(false));
        let c = Controls::start(hw.clone(), CtlTx::new(s), stop.clone());
        // 20 updates in about 200 ms, then the final value 1.0 (clamped from 1.5).
        for i in 0..20 { c.set_brightness(i as f64 / 20.0); c.set_volume(i as f64 / 40.0, false); thread::sleep(Duration::from_millis(10)); }
        c.set_brightness(1.5); c.set_volume(0.25, true);
        thread::sleep(Duration::from_millis(150));
        drop(c);
        let (b, v) = (hw.b.lock().unwrap().clone(), hw.v.lock().unwrap().clone());
        assert_eq!(b.last(), Some(&1.0));
        assert_eq!(v.last(), Some(&(0.25, true)));
        assert!(b.len() >= 2 && b.len() <= 7, "applied {} brightness values: {b:?}", b.len());
        assert!(v.len() <= 7, "applied {} volume values", v.len());
        // The first two messages are the levels at start.
        peer.set_read_timeout(Some(Duration::from_millis(200))).unwrap();
        let mut buf = Vec::new();
        let mut tmp = [0u8; 4096];
        while let Ok(n) = peer.read(&mut tmp) { if n == 0 { break; } buf.extend_from_slice(&tmp[..n]); }
        let mut msgs = Vec::new();
        let mut off = 0;
        while let Ok(Some((j, used))) = decode_frame(&buf[off..]) { msgs.push(Control::parse(j).unwrap()); off += used; }
        assert!(matches!(msgs[0], Control::Brightness { value } if value == 0.5));
        assert!(matches!(msgs[1], Control::Volume { value, muted: false } if value == 0.3));
        assert!(msgs.iter().any(|m| matches!(m, Control::Brightness { value } if *value == 1.0)));
    }
}
