// SPDX-License-Identifier: GPL-3.0-only
//! The local control socket: `$XDG_RUNTIME_DIR/panelin5k.sock`, mode 0600, newline-delimited
//! JSON. Every receiver-side panel (`panelin5k-ctl`, the GTK app, the Omarchy shell plugin, Waybar, the
//! tray) talks to the daemon through it.
//!
//! **Requests**, one per line, either words (`overlay toggle`) or JSON (`{"cmd":"overlay","arg":"toggle"}`,
//! or `"args":[...]`). **Responses**: one JSON object per line, `{"ok":true,...}` or
//! `{"ok":false,"error":"..."}`. Commands:
//!
//! | Command | Effect / answer |
//! |---|---|
//! | `status` | state (`off`/`idle`/`pairing`/`connected`), sender, refresh, updates/s, latency, Gbit/s, audio, brightness, volume, overlay, workspace |
//! | `subscribe` | a `status` line at once, then whenever something changes and at least once a second, until the client closes |
//! | `overlay on\|off\|toggle` | stats overlay (off by default) |
//! | `receiving on\|off\|toggle` | off: ends the session, refuses new ones (`busy`), withdraws mDNS; the daemon keeps running |
//! | `input on\|off\|toggle` | take or give back control: the iMac's keyboard and mouse drive the sender (needs a sender that accepts input; same as Ctrl+Alt+Shift+Esc) |
//! | `mic on\|off\|toggle`, `camera on\|off\|toggle` | send this computer's microphone or camera to the connected sender's virtual device (off by default, remembered per sender; capture runs only while an app on the sender uses the device) |
//! | `files on\|off\|toggle` | file exchange with the connected sender (on by default, remembered per sender): files dropped in the drop folder are copied to the peer's folder and back |
//! | `disconnect` | ends the current session (the sender gets `bye`) |
//! | `workspace [WS]` | moves the window (`3`, `special`, `special:NAME`, `NAME`) and saves the choice; no argument: report |
//! | `brightness [V]`, `volume [V] [mute\|unmute]` | V: `0.4`, `40%`, `+5%`, `-0.05`; same backlight/sink paths as the sender's sliders |
//! | `peers` | paired senders (id, name, last seen, connected) |
//! | `forget ID\|all` | removes pairings (disconnects that sender if connected) |
//! | `quit` | stops the daemon |
//! | `ping`, `help` | |
use crate::server::Shared;
use serde_json::{json, Value};
use std::io::{self, BufRead, BufReader, Write};
use std::os::unix::fs::PermissionsExt;
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

pub const HELP: &str = "status | subscribe | overlay on|off|toggle | receiving on|off|toggle | input on|off|toggle | mic on|off|toggle | camera on|off|toggle | files on|off|toggle | disconnect | workspace [WS] | \
brightness [V] | volume [V] [mute|unmute] | peers | forget ID|all | quit | ping";

pub struct Server { stop: Arc<AtomicBool>, path: PathBuf, thread: Option<JoinHandle<()>> }

impl Server {
    /// Bind the socket (0600). A stale socket file is replaced; a live one (another receiver) is an error.
    pub fn start(path: &Path, shared: Arc<Shared>) -> io::Result<Self> {
        if path.exists() {
            if UnixStream::connect(path).is_ok() { return Err(io::Error::new(io::ErrorKind::AddrInUse, "another receiver owns this socket")); }
            std::fs::remove_file(path)?;
        }
        if let Some(d) = path.parent() { std::fs::create_dir_all(d)?; }
        let l = UnixListener::bind(path)?;
        std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o600))?;
        l.set_nonblocking(true)?;
        let stop = Arc::new(AtomicBool::new(false));
        let st = stop.clone();
        let thread = thread::Builder::new().name("ctlsock".into()).spawn(move || {
            while !st.load(Ordering::Relaxed) {
                match l.accept() {
                    Ok((s, _)) => { let (sh, st) = (shared.clone(), st.clone()); thread::spawn(move || client(s, sh, st)); }
                    Err(e) if e.kind() == io::ErrorKind::WouldBlock => thread::sleep(Duration::from_millis(50)),
                    Err(e) => { log::warn!("control socket accept: {e}"); thread::sleep(Duration::from_millis(200)); }
                }
            }
        })?;
        Ok(Self { stop, path: path.to_path_buf(), thread: Some(thread) })
    }

    pub fn stop(mut self) {
        self.stop.store(true, Ordering::SeqCst);
        if let Some(t) = self.thread.take() { let _ = t.join(); }
        let _ = std::fs::remove_file(&self.path);
    }
}

fn client(s: UnixStream, sh: Arc<Shared>, stop: Arc<AtomicBool>) {
    let _ = s.set_nonblocking(false);
    let _ = s.set_read_timeout(Some(Duration::from_millis(500)));
    let _ = s.set_write_timeout(Some(Duration::from_secs(2)));
    let Ok(mut w) = s.try_clone() else { return };
    let mut r = BufReader::new(s);
    let mut line = String::new();
    while !stop.load(Ordering::Relaxed) {
        match r.read_line(&mut line) {
            Ok(0) => return,
            Ok(_) if !line.ends_with('\n') => continue, // partial line (timeout mid-line): keep reading
            Ok(_) => {}
            Err(e) if matches!(e.kind(), io::ErrorKind::WouldBlock | io::ErrorKind::TimedOut | io::ErrorKind::Interrupted) => continue,
            Err(_) => return,
        }
        let req = std::mem::take(&mut line);
        if req.trim().is_empty() { continue; }
        let reply = match parse_request(&req) {
            Ok((cmd, _)) if cmd == "subscribe" => { subscribe(&mut w, &sh, &stop); return; }
            Ok((cmd, args)) => handle(&sh, &cmd, &args),
            Err(e) => err(e),
        };
        if send(&mut w, &reply).is_err() { return; }
    }
}

fn send(w: &mut UnixStream, v: &Value) -> io::Result<()> {
    let mut b = serde_json::to_vec(v).unwrap();
    b.push(b'\n');
    w.write_all(&b)
}

/// Push `status` at once, on every change (polled every 100 ms) and at least once a second.
fn subscribe(w: &mut UnixStream, sh: &Arc<Shared>, stop: &AtomicBool) {
    let p = &sh.cfg.panel;
    let (mut last_gen, mut last_sent) = (0u64, Instant::now() - Duration::from_secs(10));
    while !stop.load(Ordering::Relaxed) && !p.quit_requested() {
        let g = p.generation();
        if g != last_gen || last_sent.elapsed() >= Duration::from_secs(1) {
            last_gen = g;
            last_sent = Instant::now();
            if send(w, &status(sh)).is_err() { return; }
        }
        thread::sleep(Duration::from_millis(100));
    }
}

/// A request line: JSON `{"cmd":..,"arg"|"args":..}` or whitespace-separated words.
pub fn parse_request(line: &str) -> Result<(String, Vec<String>), String> {
    let t = line.trim();
    if t.starts_with('{') {
        let v: Value = serde_json::from_str(t).map_err(|e| format!("bad JSON: {e}"))?;
        let cmd = v["cmd"].as_str().ok_or("JSON request needs \"cmd\"")?.to_string();
        let as_s = |x: &Value| x.as_str().map(str::to_string).unwrap_or_else(|| x.to_string());
        let args = match (&v["args"], &v["arg"]) {
            (Value::Array(a), _) => a.iter().map(as_s).collect(),
            (_, Value::Null) => vec![],
            (_, a) => vec![as_s(a)],
        };
        Ok((cmd, args))
    } else {
        let mut w = t.split_whitespace().map(str::to_string);
        let cmd = w.next().ok_or("empty request")?;
        Ok((cmd, w.collect()))
    }
}

fn err(e: impl std::fmt::Display) -> Value { json!({ "ok": false, "error": e.to_string() }) }

/// `~/x` and `$HOME/x` for a path typed in a panel.
fn expand_home(s: &str) -> PathBuf {
    let home = std::env::var_os("HOME").map(PathBuf::from);
    match (s.strip_prefix("~/"), home) {
        (Some(rest), Some(h)) => h.join(rest),
        (None, Some(h)) if s == "~" => h,
        _ => PathBuf::from(s),
    }
}

fn on_off(arg: Option<&String>, cur: bool) -> Result<bool, String> {
    match arg.map(String::as_str) {
        Some("on" | "1" | "true" | "show") => Ok(true),
        Some("off" | "0" | "false" | "hide") => Ok(false),
        Some("toggle") | None => Ok(!cur),
        Some(o) => Err(format!("expected on, off or toggle, not {o:?}")),
    }
}

/// A level for brightness/volume: `0.4`, `40%`, `40` (above 1: percent), relative `+5%` / `-0.05` / `+5`.
pub fn parse_level(s: &str, cur: Option<f64>) -> Result<f64, String> {
    let s = s.trim();
    let (sign, body) = match s.as_bytes().first() { Some(b'+') => (Some(1.0), &s[1..]), Some(b'-') => (Some(-1.0), &s[1..]), _ => (None, s) };
    let (num, pct) = match body.strip_suffix('%') { Some(n) => (n, true), None => (body, false) };
    let n: f64 = num.trim().parse().map_err(|_| format!("bad level {s:?} (0.4, 40%, +5%, -0.05)"))?;
    if !n.is_finite() || n < 0.0 { return Err(format!("bad level {s:?}")); }
    let v = if pct || n > 1.0 { n / 100.0 } else { n };
    Ok(match sign {
        Some(sg) => (cur.ok_or("current level unknown")? + sg * v).clamp(0.0, 1.0),
        None => v.clamp(0.0, 1.0),
    })
}

/// wpctl and hyprctl are processes; a subscriber asks every second, so keep their answers for 1 s.
struct Cache { at: Option<Instant>, volume: Option<(f64, bool)>, ws: Option<String> }
static CACHE: Mutex<Cache> = Mutex::new(Cache { at: None, volume: None, ws: None });

fn cached(sh: &Shared) -> (Option<(f64, bool)>, Option<String>) {
    let mut c = CACHE.lock().unwrap();
    if c.at.is_none_or(|t| t.elapsed() > Duration::from_millis(900)) {
        c.volume = if sh.cfg.controls { sh.hw.volume() } else { None };
        c.ws = if sh.cfg.display_backend == "gl" { crate::hypr::current_workspace() } else { None };
        c.at = Some(Instant::now());
    }
    (c.volume, c.ws.clone())
}
fn invalidate() { CACHE.lock().unwrap().at = None; }

pub fn status(sh: &Shared) -> Value {
    let p = &sh.cfg.panel;
    let (name, peers, ws) = { let s = sh.store.lock().unwrap(); (s.name(), s.peers().len(), s.setting("workspace")) };
    let (volume, ws_now) = cached(sh);
    let live = p.live().unwrap_or(Value::Null);
    let num = |k: &str| live.get(k).cloned().unwrap_or(Value::Null);
    let connected = p.sender().is_some();
    json!({
        "ok": true,
        "state": p.state(),
        "receiving": p.receiving(),
        "overlay": p.overlay(),
        "input": { "available": p.input_available(), "on": p.input_on(), "why": p.input_why() },
        "mic": { "available": p.capture_available("mic"), "on": p.capture_enabled("mic"), "live": p.capture_live("mic") },
        "camera": { "available": p.capture_available("camera"), "on": p.capture_enabled("camera"), "live": p.capture_live("camera") },
        "files": { "on": sh.files.session().is_some_and(|s| s.enabled), "drop_folder": sh.files.root().display().to_string(), "folder_locked": sh.cfg.files_root.is_some() },
        "name": name,
        "version": env!("CARGO_PKG_VERSION"),
        "pid": std::process::id(),
        "backend": sh.cfg.display_backend,
        "listen": match &sh.cfg.listen { crate::Listen::Thunderbolt => "thunderbolt".to_string(), crate::Listen::Addr(a) => a.to_string() },
        "link_hint": if matches!(sh.cfg.listen, crate::Listen::Thunderbolt) { crate::link::link_hint().map_or(Value::Null, |h| json!(h)) } else { Value::Null },
        "system_hint": crate::link::system_hint(),
        "log_file": sh.cfg.log_file.as_ref().map(|p| p.display().to_string()),
        "sender": p.sender().map(|(id, n)| json!({ "id": id, "name": n })),
        "pairing": p.pairing().map(|(n, c)| json!({ "sender": n, "code": c })),
        "refresh_hz": num("refresh_hz"),
        "updates_per_s": num("updates_per_s"),
        "recv_to_present_ms_p50": num("recv_to_present_ms_p50"),
        "recv_to_present_ms_p95": num("recv_to_present_ms_p95"),
        "gbit_s": num("gbit_s"),
        "late": num("total_late"),
        "session_s": num("session_s"),
        "audio": if connected && live.is_object() { json!({
            "playing": num("audio_playing"), "delay_ms": num("audio_delay_ms"), "packets": num("audio_packets"),
            "underruns": num("audio_underruns"), "drops": num("audio_drops"), "gaps": num("audio_gaps"),
        }) } else { Value::Null },
        "brightness": if sh.cfg.controls { sh.hw.brightness().map_or(Value::Null, |b| json!(b)) } else { Value::Null },
        "volume": volume.map(|(v, m)| json!({ "value": v, "muted": m })),
        "workspace": ws,
        "workspace_now": ws_now,
        "peers": peers,
    })
}

pub fn handle(sh: &Arc<Shared>, cmd: &str, args: &[String]) -> Value {
    let p = &sh.cfg.panel;
    let a0 = args.first();
    match cmd {
        "status" => status(sh),
        "ping" => json!({ "ok": true, "pong": true, "version": env!("CARGO_PKG_VERSION") }),
        "help" => json!({ "ok": true, "commands": HELP }),
        "overlay" => match on_off(a0, p.overlay()) {
            Ok(on) => { p.set_overlay(on); json!({ "ok": true, "overlay": on }) }
            Err(e) => err(e),
        },
        "receiving" => match on_off(a0, p.receiving()) {
            Ok(on) => { sh.set_receiving(on); json!({ "ok": true, "receiving": on }) }
            Err(e) => err(e),
        },
        "input" => match on_off(a0, p.input_on()) {
            Ok(true) if !p.input_available() => {
                let why = p.input_why();
                err(if p.sender().is_none() { "no sender is connected".to_string() }
                    else { format!("the sender does not accept input ({})", if why.is_empty() { "not offered" } else { &why }) })
            }
            Ok(on) => json!({ "ok": true, "input": p.set_input_on(on) }),
            Err(e) => err(e),
        },
        "mic" | "camera" => match on_off(a0, p.capture_enabled(cmd)) {
            Ok(true) if !p.capture_available(cmd) => err(format!("this receiver has no {cmd}")),
            Ok(true) if p.sender().is_none() => err("no sender is connected".to_string()),
            Ok(on) => json!({ "ok": true, (cmd): sh.set_capture(cmd, on) }),
            Err(e) => err(e),
        },
        "files" => {
            // No argument: the state and the drop folder (no sender needed), for the panels and `files open`.
            if a0.is_none() { return json!({ "ok": true, "files": sh.files.session().is_some_and(|s| s.enabled), "drop_folder": sh.files.root().display().to_string(), "folder_locked": sh.cfg.files_root.is_some() }); }
            // `files folder [PATH|default]`: the drop folder; no path: where it is. Takes effect at once and is remembered.
            if a0.map(String::as_str) == Some("folder") {
                let cur = sh.files.root().display().to_string();
                let Some(arg) = args.get(1) else { return json!({ "ok": true, "drop_folder": cur, "folder_locked": sh.cfg.files_root.is_some() }) };
                if sh.cfg.files_root.is_some() { return err("the drop folder is fixed by --files-root".to_string()); }
                let (root, saved) = if arg == "default" {
                    match crate::files::default_root() { Some(r) => (r, None), None => return err("no default drop folder (no HOME)".to_string()) }
                } else {
                    let p = expand_home(arg);
                    if !p.is_absolute() { return err(format!("{arg:?} is not an absolute path")); }
                    (p.clone(), Some(p.display().to_string()))
                };
                if let Err(e) = sh.files.set_root(root.clone()) { return err(format!("cannot use {}: {e}", root.display())); }
                if let Err(e) = sh.store.lock().unwrap().set_setting("files_root", saved.as_deref()) { return err(e); }
                return json!({ "ok": true, "drop_folder": root.display().to_string() });
            }
            let Some((id, _)) = p.sender() else { return err("no sender is connected".to_string()) };
            let cur = sh.files.session().is_some_and(|s| s.enabled);
            match on_off(a0, cur) {
                Ok(on) => {
                    if let Err(e) = sh.store.lock().unwrap().set_setting(&format!("files:{id}"), (!on).then_some("off")) { return err(e); }
                    // Live change: the watcher sees it on its next round.
                    if let Some(mut s) = sh.files.session() { s.enabled = on; sh.files.set_session(Some(s)); }
                    json!({ "ok": true, "files": on, "drop_folder": sh.files.root().display().to_string() })
                }
                Err(e) => err(e),
            }
        }
        "disconnect" => json!({ "ok": true, "disconnected": sh.disconnect("disconnected on the receiver") }),
        "workspace" => {
            let Some(a) = a0 else {
                let ws = sh.store.lock().unwrap().setting("workspace");
                return json!({ "ok": true, "workspace": ws, "workspace_now": crate::hypr::current_workspace() });
            };
            let ws = match crate::hypr::normalize_workspace(a) { Ok(w) => w, Err(e) => return err(e) };
            if let Err(e) = sh.store.lock().unwrap().set_setting("workspace", Some(&ws)) { return err(e); }
            invalidate();
            // Saved either way: it is applied when the window next opens.
            match crate::hypr::move_window(&ws) {
                Ok(()) => json!({ "ok": true, "workspace": ws, "moved": true }),
                Err(e) => json!({ "ok": true, "workspace": ws, "moved": false, "note": e }),
            }
        }
        "brightness" => {
            if !sh.cfg.controls { return err("display controls are off (--no-controls)"); }
            let cur = sh.hw.brightness();
            let Some(a) = a0 else { return json!({ "ok": true, "brightness": cur }) };
            match parse_level(a, cur).and_then(|v| sh.hw.set_brightness(v).map(|_| v)) {
                Ok(v) => json!({ "ok": true, "brightness": v }),
                Err(e) => err(e),
            }
        }
        "volume" => {
            if !sh.cfg.controls { return err("display controls are off (--no-controls)"); }
            let cur = sh.hw.volume();
            let Some(a) = a0 else { return json!({ "ok": true, "volume": cur.map(|(v, m)| json!({ "value": v, "muted": m })) }) };
            let (mut level, mut muted) = (cur.map(|c| c.0), cur.is_some_and(|c| c.1));
            for x in args {
                match x.as_str() {
                    "mute" => muted = true,
                    "unmute" => muted = false,
                    "toggle-mute" => muted = !muted,
                    l => match parse_level(l, cur.map(|c| c.0)) { Ok(v) => level = Some(v), Err(e) => return err(e) },
                }
            }
            let _ = a;
            let Some(v) = level else { return err("current volume unknown") };
            invalidate();
            match sh.hw.set_volume(v, muted) {
                Ok(()) => json!({ "ok": true, "volume": { "value": v, "muted": muted } }),
                Err(e) => err(e),
            }
        }
        "peers" => {
            let cur = p.sender().map(|s| s.0);
            let list: Vec<Value> = sh.store.lock().unwrap().peers().into_iter().map(|x| json!({
                "id": x.id, "name": x.name, "last_seen": x.last_seen, "connected": cur.as_deref() == Some(x.id.as_str()),
            })).collect();
            json!({ "ok": true, "peers": list })
        }
        "forget" => {
            let Some(a) = a0 else { return err("forget needs a sender id or \"all\" (see peers)") };
            match sh.forget(if a == "all" { None } else { Some(a.as_str()) }) {
                Ok(0) if a != "all" => err(format!("no paired sender {a}")),
                Ok(n) => json!({ "ok": true, "forgotten": n }),
                Err(e) => err(e),
            }
        }
        "quit" => { p.request_quit(); json!({ "ok": true, "quitting": true }) }
        o => err(format!("unknown command {o:?}; commands: {HELP}")),
    }
}

/// Client side, shared by `panelin5k-ctl` and the GTK app.
pub mod client {
    use super::*;

    pub struct Conn { r: BufReader<UnixStream>, w: UnixStream }

    /// Connect to `path`, or the default socket (`PANELIN5K_SOCK`, else `$XDG_RUNTIME_DIR/panelin5k.sock`).
    pub fn connect(path: Option<&Path>) -> io::Result<Conn> {
        let p = path.map(Path::to_path_buf).or_else(crate::default_control_socket)
            .ok_or_else(|| io::Error::new(io::ErrorKind::NotFound, "XDG_RUNTIME_DIR is not set"))?;
        let s = UnixStream::connect(&p)?;
        s.set_write_timeout(Some(Duration::from_secs(2)))?;
        Ok(Conn { r: BufReader::new(s.try_clone()?), w: s })
    }

    impl Conn {
        /// Timeout for each answer (None: wait forever, e.g. for `subscribe`).
        pub fn set_timeout(&self, t: Option<Duration>) -> io::Result<()> { self.w.set_read_timeout(t) }
        /// Send one request line and read its answer.
        pub fn request(&mut self, line: &str) -> io::Result<Value> {
            let mut b = line.trim().as_bytes().to_vec();
            b.push(b'\n');
            self.w.write_all(&b)?;
            self.next()
        }
        /// The next JSON line (an answer, or the next `subscribe` push).
        pub fn next(&mut self) -> io::Result<Value> {
            let mut l = String::new();
            if self.r.read_line(&mut l)? == 0 { return Err(io::Error::new(io::ErrorKind::UnexpectedEof, "receiver closed the connection")); }
            serde_json::from_str(&l).map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e))
        }
    }

    /// One request on a fresh connection, answer within 5 s.
    pub fn request(path: Option<&Path>, line: &str) -> io::Result<Value> {
        let mut c = connect(path)?;
        c.set_timeout(Some(Duration::from_secs(5)))?;
        c.request(line)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn requests_parse_as_words_or_json() {
        assert_eq!(parse_request("overlay toggle\n").unwrap(), ("overlay".into(), vec!["toggle".into()]));
        assert_eq!(parse_request(r#"{"cmd":"overlay","arg":"on"}"#).unwrap(), ("overlay".into(), vec!["on".into()]));
        assert_eq!(parse_request(r#"{"cmd":"volume","args":["0.3","mute"]}"#).unwrap(), ("volume".into(), vec!["0.3".into(), "mute".into()]));
        assert_eq!(parse_request(r#"{"cmd":"workspace","arg":3}"#).unwrap(), ("workspace".into(), vec!["3".into()]));
        assert!(parse_request("{nope").is_err());
        assert!(parse_request(r#"{"arg":1}"#).is_err());
    }

    #[test]
    fn levels() {
        assert_eq!(parse_level("0.4", None).unwrap(), 0.4);
        assert_eq!(parse_level("40%", None).unwrap(), 0.4);
        assert_eq!(parse_level("40", None).unwrap(), 0.4);
        assert!((parse_level("+5%", Some(0.5)).unwrap() - 0.55).abs() < 1e-9);
        assert!((parse_level("-0.05", Some(0.5)).unwrap() - 0.45).abs() < 1e-9);
        assert!((parse_level("+5", Some(0.5)).unwrap() - 0.55).abs() < 1e-9);
        assert_eq!(parse_level("-50%", Some(0.2)).unwrap(), 0.0);
        assert_eq!(parse_level("150%", None).unwrap(), 1.0);
        assert!(parse_level("+5%", None).is_err());
        assert!(parse_level("x", None).is_err());
    }

    #[test]
    fn on_off_words() {
        assert_eq!(on_off(Some(&"on".into()), false), Ok(true));
        assert_eq!(on_off(Some(&"off".into()), true), Ok(false));
        assert_eq!(on_off(Some(&"toggle".into()), true), Ok(false));
        assert_eq!(on_off(None, false), Ok(true));
        assert!(on_off(Some(&"maybe".into()), false).is_err());
    }
}
