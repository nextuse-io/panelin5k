// SPDX-License-Identifier: GPL-3.0-only
//! Virtual display: a Hyprland headless output sized like the receiver
//! (`hyprctl output create headless NAME` + a monitor rule), removed again when the sender stops.
use crate::Res;
use std::process::Command;

/// Fills in WAYLAND_DISPLAY / HYPRLAND_INSTANCE_SIGNATURE when started outside the session (ssh, systemd).
pub fn adopt_session_env() {
    let rt = std::env::var("XDG_RUNTIME_DIR").unwrap_or_else(|_| format!("/run/user/{}", unsafe { libc::getuid() }));
    if std::env::var_os("XDG_RUNTIME_DIR").is_none() { std::env::set_var("XDG_RUNTIME_DIR", &rt); }
    if std::env::var_os("HYPRLAND_INSTANCE_SIGNATURE").is_none() {
        // The newest instance directory that still has a socket.
        let mut v: Vec<(std::time::SystemTime, String)> = std::fs::read_dir(format!("{rt}/hypr")).map(|d| d.flatten()
            // Crashed instances leave their directory behind: only take one whose socket answers.
            .filter(|e| std::os::unix::net::UnixStream::connect(e.path().join(".socket.sock")).is_ok())
            .filter_map(|e| Some((e.metadata().ok()?.modified().ok()?, e.file_name().into_string().ok()?))).collect()).unwrap_or_default();
        v.sort();
        if let Some((_, sig)) = v.pop() { std::env::set_var("HYPRLAND_INSTANCE_SIGNATURE", sig); }
    }
    if std::env::var_os("WAYLAND_DISPLAY").is_none() {
        let mut v: Vec<String> = std::fs::read_dir(&rt).map(|d| d.flatten().filter_map(|e| e.file_name().into_string().ok())
            .filter(|n| n.starts_with("wayland-") && !n.ends_with(".lock")).collect()).unwrap_or_default();
        v.sort();
        if let Some(n) = v.first() { std::env::set_var("WAYLAND_DISPLAY", n); }
    }
}

/// For commands that answer `ok` on success: anything else is an error, even with exit code 0
/// (e.g. `eval is only supported with the lua config manager` under a classic hyprland.conf).
fn hyprctl_ok(args: &[&str]) -> Res<()> {
    let s = hyprctl(args)?;
    if s.trim() == "ok" { Ok(()) } else { Err(format!("hyprctl {}: {s}", args.join(" ")).into()) }
}

fn hyprctl(args: &[&str]) -> Res<String> {
    let o = Command::new("hyprctl").args(args).output().map_err(|e| format!("hyprctl: {e} (is Hyprland running?)"))?;
    let s = String::from_utf8_lossy(&o.stdout).trim().to_string();
    let l = s.to_lowercase();
    if !o.status.success() || l.starts_with("error") || l.contains("unknown request") || l.contains("can't") || l.contains("invalid") {
        return Err(format!("hyprctl {}: {s}", args.join(" ")).into());
    }
    Ok(s)
}

fn monitor(name: &str) -> Option<serde_json::Value> {
    hyprctl(&["-j", "monitors", "all"]).ok()
        .and_then(|s| serde_json::from_str::<serde_json::Value>(&s).ok())
        .and_then(|v| v.as_array().and_then(|a| a.iter().find(|m| m["name"] == name).cloned()))
}

pub fn monitor_exists(name: &str) -> bool { monitor(name).is_some() }

/// Applies a monitor rule: the Lua config API (`hl.monitor`, Hyprland >= 0.55 with a .lua config) first,
/// else the legacy `keyword monitor`.
fn set_mode(name: &str, w: u32, h: u32, hz: u32, scale: f64, position: &str) -> Res<()> {
    let lua = format!("hl.monitor({{ output = \"{name}\", mode = \"{w}x{h}@{hz}\", position = \"{position}\", scale = {scale} }})");
    match hyprctl_ok(&["eval", &lua]) {
        Ok(()) => Ok(()),
        Err(e1) => hyprctl_ok(&["keyword", "monitor", &format!("{name},{w}x{h}@{hz},{position},{scale}")])
            .map_err(|e2| format!("cannot set the mode of {name}: {e1}; {e2}").into()),
    }
}

pub struct Headless { pub name: String, created: bool }

impl Headless {
    /// Creates (or reuses, after a crash) the headless output and gives it the receiver's mode.
    pub fn create(name: &str, w: u32, h: u32, hz: u32, scale: f64, position: &str) -> Res<Self> {
        let existed = monitor_exists(name);
        if !existed { hyprctl_ok(&["output", "create", "headless", name])?; }
        let hl = Self { name: name.to_string(), created: true };
        set_mode(name, w, h, hz, scale, position)?;
        // The rule applies asynchronously, and a monitor daemon (hyprmoncfgd) may reload the config when the output
        // appears and reset an output it has no rule for (a second iMac's PANELIN5K-NAME) to 1920x1080. Capture must
        // not start before the output has had the receiver's size for a settle period; a reset restarts the wait.
        let started = std::time::Instant::now();
        let mut stable_since: Option<std::time::Instant> = None;
        loop {
            let m = monitor(name);
            let (mw, mh) = m.as_ref().map(|m| (m["width"].as_u64().unwrap_or(0), m["height"].as_u64().unwrap_or(0))).unwrap_or((0, 0));
            if (mw, mh) == (w as u64, h as u64) {
                let since = *stable_since.get_or_insert_with(std::time::Instant::now);
                if since.elapsed() >= std::time::Duration::from_millis(1500) { break; }
            } else {
                if stable_since.take().is_some() || started.elapsed() > std::time::Duration::from_millis(500) { let _ = set_mode(name, w, h, hz, scale, position); }
                if started.elapsed() > std::time::Duration::from_secs(10) { return Err(format!("{name} stayed at {mw}x{mh}, wanted {w}x{h}").into()); }
            }
            std::thread::sleep(std::time::Duration::from_millis(50));
        }
        Ok(hl)
    }
    /// Keeps the output on exit (for `--keep-display`).
    pub fn keep(mut self) { self.created = false; }
}

impl Drop for Headless {
    fn drop(&mut self) {
        if self.created {
            let _ = hyprctl(&["output", "remove", &self.name]);
        }
    }
}

/// Turns Hyprland's blur off while streaming and puts it back at exit. On the Dell (Intel Arc, 5K output) blur
/// cost the compositor enough per frame to hold capture at 38 fps; with blur off the same video captured at 55-60.
/// Something there reloads the config when the output appears (the monitor-profile tool), which turns blur back
/// on, so a thread checks once a second and switches it off again until the guard is dropped.
pub struct BlurGuard { stop: std::sync::Arc<std::sync::atomic::AtomicBool>, thread: Option<std::thread::JoinHandle<()>> }

const BLUR_OFF: &str = "hl.config({ decoration = { blur = { enabled = false } } })";
const BLUR_ON: &str = "hl.config({ decoration = { blur = { enabled = true } } })";

fn blur_is_on() -> Res<bool> { Ok(hyprctl(&["getoption", "decoration:blur:enabled"])?.lines().any(|l| l.contains("true"))) }

impl BlurGuard {
    /// Ok(None) when blur is already off; Err when the option cannot be read or set (a classic hyprland.conf, say).
    pub fn disable() -> Res<Option<Self>> {
        if !blur_is_on()? { return Ok(None); }
        hyprctl_ok(&["eval", BLUR_OFF])?;
        let stop = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
        let st = stop.clone();
        let thread = std::thread::Builder::new().name("blur".into()).spawn(move || {
            while !st.load(std::sync::atomic::Ordering::SeqCst) {
                std::thread::sleep(std::time::Duration::from_millis(500));
                if st.load(std::sync::atomic::Ordering::SeqCst) { break; }
                if blur_is_on().unwrap_or(false) { let _ = hyprctl(&["eval", BLUR_OFF]); }
            }
        })?;
        Ok(Some(BlurGuard { stop, thread: Some(thread) }))
    }
}

impl Drop for BlurGuard {
    fn drop(&mut self) {
        self.stop.store(true, std::sync::atomic::Ordering::SeqCst);
        if let Some(t) = self.thread.take() { let _ = t.join(); }
        let _ = hyprctl(&["eval", BLUR_ON]);
    }
}
