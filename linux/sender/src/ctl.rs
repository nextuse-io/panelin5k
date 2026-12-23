// SPDX-License-Identifier: GPL-3.0-only
//! The sender's local control socket: `$XDG_RUNTIME_DIR/panelin5k-sender.sock`, mode 0600, one request per
//! line (words or `{"cmd":..,"args":[..]}`), one JSON answer per line, like the receiver's `panelin5k-ctl`
//! (`linux/receiver/src/ctlsock.rs`). The Omarchy bar widget, the menu entries and `panelin5k-send ctl`
//! all use it.
//!
//! | Command | Effect / answer |
//! |---|---|
//! | `status` | state (`off`/`searching`/`connecting`/`pairing`/`connected`), receiver, display, numbers, levels |
//! | `subscribe` | a status line at once, then on every change and at least once a second |
//! | `sending on\|off\|toggle` | off: ends the session and does not reconnect (alias `disconnect`; `connect` = on) |
//! | `autoconnect [on\|off\|toggle]` | connect by itself at start (default on, kept in `settings.json` next to the keys); off: the sender starts in `off` until `connect` |
//! | `input [on\|off\|toggle]` | allow the receiver's keyboard and mouse to control this desktop (default on, kept in `settings.json`, takes effect at once) |
//! | `files [on\|off\|toggle]` | file exchange (the drop folder): state and folder; on/off is kept in `settings.json` and applies from the next connection |
//! | `files folder [PATH\|default]` | the drop folder: where it is, or change it (kept in `settings.json`, applies from the next connection; `--files-root` fixes it) |
//! | `pair CODE` | the 6 digits shown on the receiver, while the state is `pairing` |
//! | `brightness [V]`, `volume [V] [mute\|unmute]` | the receiver's levels; V: `0.4`, `40%`, `+5%`, `-0.05` |
//! | `peers`, `forget ID\|all` | paired receivers |
//! | `quit`, `ping`, `help` | |
use crate::link::Store;
use crate::Res;
use serde_json::{json, Value};
use std::io::{BufRead, BufReader, Write};
use std::os::unix::fs::PermissionsExt;
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::mpsc::Sender;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

pub const HELP: &str = "status | subscribe | sending on|off|toggle | connect | disconnect | autoconnect [on|off|toggle] | input [on|off|toggle] | files [on|off|toggle] | files folder [PATH|default] | pair CODE | brightness [V] | volume [V] [mute|unmute] | tune pace_lead MS|pacing 0|1|inflight N | peers | forget ID|all | quit | ping";

/// Commands for the running session.
#[derive(Debug, Clone)]
pub enum Cmd {
    Disconnect, Brightness(f64), Volume(f64, bool), Tune(String, f64),
    /// Send a control message to the receiver as it is (a feature module of another sender uses this; this sender never does).
    Send(panelin5k_protocol::control::Control),
}

pub struct Ctl {
    status: Mutex<Value>,
    version: AtomicU64,
    /// Sending on/off (off: no session, no reconnect).
    pub enabled: AtomicBool,
    pub quit: AtomicBool,
    /// Whether the receiver's keyboard and mouse may drive this desktop (setting `input`, default on); read live by the session.
    pub input_allowed: AtomicBool,
    session: Mutex<Option<Box<dyn Fn(Cmd) + Send>>>,
    pair_code: Mutex<Option<Sender<String>>>,
    pub store_dir: PathBuf,
}

pub fn socket_path() -> PathBuf {
    let rt = std::env::var("XDG_RUNTIME_DIR").unwrap_or_else(|_| format!("/run/user/{}", unsafe { libc::getuid() }));
    match std::env::var("PANELIN5K_INSTANCE") {
        Ok(i) if !i.is_empty() => PathBuf::from(rt).join(format!("panelin5k-sender-{i}.sock")),
        _ => PathBuf::from(rt).join("panelin5k-sender.sock"),
    }
}

impl Ctl {
    pub fn new(store_dir: PathBuf) -> Arc<Self> {
        let auto = autoconnect_setting(&store_dir);
        let input = input_setting(&store_dir);
        Arc::new(Self {
            status: Mutex::new(json!({ "state": if auto { "searching" } else { "off" }, "sending": auto, "autoconnect": auto,
                                       "input": { "allowed": input, "active": false } })),
            version: AtomicU64::new(1), enabled: AtomicBool::new(auto), quit: AtomicBool::new(false), input_allowed: AtomicBool::new(input),
            session: Mutex::new(None), pair_code: Mutex::new(None), store_dir,
        })
    }

    pub fn status(&self) -> Value { self.status.lock().unwrap().clone() }

    /// Merges fields into the status (null removes a field).
    pub fn update(&self, fields: Value) {
        let mut s = self.status.lock().unwrap();
        if let (Some(o), Some(f)) = (s.as_object_mut(), fields.as_object()) {
            for (k, v) in f { if v.is_null() { o.remove(k); } else { o.insert(k.clone(), v.clone()); } }
        }
        self.version.fetch_add(1, Ordering::Relaxed);
    }

    /// Updates the `input` status: whether it is allowed, and whether the receiver is driving this desktop right now.
    pub fn set_input(&self, allowed: Option<bool>, active: Option<bool>) {
        let cur = self.status.lock().unwrap()["input"].clone();
        self.update(json!({ "input": {
            "allowed": allowed.unwrap_or(cur["allowed"].as_bool().unwrap_or(true)),
            "active": active.unwrap_or(cur["active"].as_bool().unwrap_or(false)) } }));
    }

    /// The receiver reported `capture_state` for `kind` (`mic`, `camera`). Kept in the status; nothing on this sender uses it.
    pub fn on_capture_state(&self, kind: &str, on: bool, why: &str) {
        self.update(json!({ format!("capture_{kind}"): { "on": on, "why": why } }));
    }

    pub fn set_state(&self, state: &str, detail: Option<&str>) {
        self.update(json!({ "state": state, "detail": detail }));
    }

    pub fn attach_session(&self, f: Box<dyn Fn(Cmd) + Send>) { *self.session.lock().unwrap() = Some(f); }
    pub fn detach_session(&self) {
        *self.session.lock().unwrap() = None;
        self.update(json!({ "stats": null, "brightness": null, "volume": null }));
    }
    fn to_session(&self, c: Cmd) -> bool {
        match &*self.session.lock().unwrap() { Some(f) => { f(c); true } None => false }
    }

    /// Waits for `pair CODE` (or `timeout`); `prompt` is run once to ask the user.
    pub fn wait_pair_code(&self, receiver: &str, prompt: Option<&str>, timeout: Duration) -> Option<String> {
        let (tx, rx) = std::sync::mpsc::channel();
        *self.pair_code.lock().unwrap() = Some(tx);
        self.update(json!({ "state": "pairing", "pairing": { "receiver": receiver }, "detail": "type the code shown on the receiver" }));
        let _ = std::process::Command::new("notify-send")
            .args(["-a", "Panelin5K", "-i", "video-display", "Panelin5K: pairing",
                   &format!("Type the 6-digit code shown on {receiver}.")]).spawn();
        if let Some(p) = prompt { let _ = std::process::Command::new("sh").args(["-c", p]).spawn(); }
        let deadline = Instant::now() + timeout;
        let code = loop {
            if self.quit.load(Ordering::Relaxed) || !self.enabled.load(Ordering::Relaxed) { break None; }
            match rx.recv_timeout(Duration::from_millis(200)) {
                Ok(c) => break Some(c),
                Err(_) if Instant::now() > deadline => break None,
                Err(_) => {}
            }
        };
        *self.pair_code.lock().unwrap() = None;
        self.update(json!({ "pairing": null }));
        code
    }

    // ---------- server ----------

    /// Binds the socket (0600) and serves it on a thread. A live socket means another sender: error.
    pub fn serve(self: &Arc<Self>) -> Res<()> {
        let path = socket_path();
        if UnixStream::connect(&path).is_ok() {
            return Err(format!("another panelin5k-send is running ({})", path.display()).into());
        }
        let _ = std::fs::remove_file(&path);
        let l = UnixListener::bind(&path)?;
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o600))?;
        let me = self.clone();
        std::thread::Builder::new().name("ctl".into()).spawn(move || {
            for c in l.incoming().flatten() {
                let me = me.clone();
                std::thread::spawn(move || { let _ = me.client(c); });
            }
        })?;
        Ok(())
    }

    fn client(&self, s: UnixStream) -> std::io::Result<()> {
        let mut w = s.try_clone()?;
        for line in BufReader::new(s).lines() {
            let line = line?;
            let args = parse_request(&line);
            if args.first().map(String::as_str) == Some("subscribe") { return self.subscribe(&mut w); }
            let v = self.command(&args);
            writeln!(w, "{v}")?;
            if args.first().map(String::as_str) == Some("quit") { break; }
        }
        Ok(())
    }

    fn subscribe(&self, w: &mut UnixStream) -> std::io::Result<()> {
        let (mut seen, mut last) = (0u64, Instant::now() - Duration::from_secs(5));
        loop {
            let v = self.version.load(Ordering::Relaxed);
            if v != seen || last.elapsed() >= Duration::from_secs(1) {
                writeln!(w, "{}", self.status())?;
                seen = v; last = Instant::now();
            }
            if self.quit.load(Ordering::Relaxed) { return Ok(()); }
            std::thread::sleep(Duration::from_millis(100));
        }
    }

    pub fn command(&self, a: &[String]) -> Value {
        let arg = |i: usize| a.get(i).map(String::as_str).unwrap_or("");
        let ok = |v: Value| { let mut v = v; v["ok"] = json!(true); v };
        let err = |m: &str| json!({ "ok": false, "error": m });
        match arg(0) {
            "status" | "" => ok(self.status()),
            "ping" => ok(json!({ "pong": true })),
            "help" => ok(json!({ "help": HELP })),
            "sending" | "connect" | "disconnect" => {
                let on = match (arg(0), arg(1)) {
                    ("connect", _) => true,
                    ("disconnect", _) => false,
                    (_, "on") => true,
                    (_, "off") => false,
                    (_, "toggle") => !self.enabled.load(Ordering::Relaxed),
                    (_, "") => return ok(json!({ "sending": self.enabled.load(Ordering::Relaxed) })),
                    _ => return err("sending on|off|toggle"),
                };
                self.enabled.store(on, Ordering::Relaxed);
                if !on { self.to_session(Cmd::Disconnect); }
                self.update(json!({ "sending": on, "detail": if on { Value::Null } else { json!("turned off") } }));
                ok(json!({ "sending": on }))
            }
            "autoconnect" => {
                let cur = autoconnect_setting(&self.store_dir);
                let on = match arg(1) {
                    "on" => true,
                    "off" => false,
                    "toggle" => !cur,
                    "" => return ok(json!({ "autoconnect": cur })),
                    _ => return err("autoconnect on|off|toggle"),
                };
                if let Err(e) = set_autoconnect(&self.store_dir, on) { return err(&format!("cannot save the setting: {e}")); }
                self.update(json!({ "autoconnect": on }));
                ok(json!({ "autoconnect": on }))
            }
            "input" => {
                let cur = self.input_allowed.load(Ordering::Relaxed);
                let on = match arg(1) {
                    "on" => true,
                    "off" => false,
                    "toggle" => !cur,
                    "" => return ok(json!({ "input": cur })),
                    _ => return err("input on|off|toggle"),
                };
                if let Err(e) = set_setting(&self.store_dir, "input", json!(on)) { return err(&format!("cannot save the setting: {e}")); }
                self.input_allowed.store(on, Ordering::Relaxed);
                self.set_input(Some(on), None);
                ok(json!({ "input": on }))
            }
            "files" => {
                let st = self.status();
                let mut folder = st["files"]["drop_folder"].clone();
                if arg(1) == "folder" {
                    let locked = st["files"]["folder_locked"] == true;
                    if arg(2).is_empty() { return ok(json!({ "drop_folder": folder, "folder_locked": locked })); }
                    if locked { return err("the drop folder is fixed by --files-root"); }
                    let new = if arg(2) == "default" { crate::files::default_root() } else { Some(expand_home(&a[2..].join(" "))) };
                    let Some(new) = new.filter(|p| p.is_absolute()) else { return err("the drop folder must be an absolute path (or default)") };
                    if let Err(e) = std::fs::create_dir_all(&new) { return err(&format!("cannot use {}: {e}", new.display())); }
                    let saved = if arg(2) == "default" { Value::Null } else { json!(new.display().to_string()) };
                    if let Err(e) = set_setting(&self.store_dir, "files_root", saved) { return err(&format!("cannot save the setting: {e}")); }
                    folder = json!(new.display().to_string());
                    let on = st["files"]["on"].clone();
                    self.update(json!({ "files": { "on": on, "drop_folder": folder, "locked": st["files"]["locked"], "folder_locked": false } }));
                    return ok(json!({ "drop_folder": folder, "applies": "from the next connection" }));
                }
                if st["files"]["locked"] == true && matches!(arg(1), "on" | "toggle") {
                    return err("file exchange is switched off for this sender (started with --no-files)");
                }
                let cur = files_setting(&self.store_dir);
                let on = match arg(1) {
                    "on" => true,
                    "off" => false,
                    "toggle" => !cur,
                    "" => return ok(json!({ "files": cur && st["files"]["locked"] != true, "drop_folder": folder, "locked": st["files"]["locked"] == true })),
                    _ => return err("files on|off|toggle"),
                };
                if let Err(e) = set_setting(&self.store_dir, "files", json!(on)) { return err(&format!("cannot save the setting: {e}")); }
                self.update(json!({ "files": { "on": on, "drop_folder": folder, "locked": false } }));
                ok(json!({ "files": on, "drop_folder": folder, "applies": "from the next connection" }))
            }
            "pair" => {
                let code: String = a[1..].concat().chars().filter(|c| c.is_ascii_digit()).collect();
                if code.len() != 6 { return err("pair needs the 6 digits shown on the receiver"); }
                match &*self.pair_code.lock().unwrap() {
                    Some(tx) => { let _ = tx.send(code); ok(json!({})) }
                    None => err("not pairing right now"),
                }
            }
            "brightness" | "volume" => {
                let st = self.status();
                let is_b = arg(0) == "brightness";
                let cur = if is_b { st["brightness"].as_f64() } else { st["volume"]["value"].as_f64() };
                if arg(1).is_empty() && !matches!(arg(1), "mute" | "unmute") {
                    return ok(json!({ arg(0): if is_b { st["brightness"].clone() } else { st["volume"].clone() } }));
                }
                let mut muted = st["volume"]["muted"].as_bool().unwrap_or(false);
                let mut value = cur;
                for x in &a[1..] {
                    match x.as_str() {
                        "mute" => muted = true,
                        "unmute" => muted = false,
                        "toggle-mute" => muted = !muted,
                        v => match parse_level(v, cur) { Some(n) => value = Some(n), None => return err("value: 0.4, 40%, +5%, -0.05") },
                    }
                }
                let Some(value) = value else { return err("the receiver has not reported this level yet") };
                let c = if is_b { Cmd::Brightness(value) } else { Cmd::Volume(value, muted) };
                if self.to_session(c) { ok(json!({ arg(0): value })) } else { err("not connected") }
            }
            "tune" => {
                let (k, v) = (arg(1), arg(2).parse::<f64>());
                match (k, v) {
                    ("pace_lead" | "pacing" | "inflight", Ok(v)) => if self.to_session(Cmd::Tune(k.to_string(), v)) { ok(json!({ k: v })) } else { err("not connected") },
                    _ => err("tune pace_lead MS | pacing 0|1 | inflight N"),
                }
            }
            "peers" => match Store::open(&self.store_dir) {
                Ok(s) => ok(json!({ "peers": s.peers().into_iter().map(|(id, n)| json!({ "id": id, "name": n })).collect::<Vec<_>>() })),
                Err(e) => err(&e.to_string()),
            },
            "forget" => {
                let Ok(mut s) = Store::open(&self.store_dir) else { return err("cannot open the key store") };
                let ids: Vec<String> = if arg(1) == "all" { s.peers().into_iter().map(|p| p.0).collect() } else if arg(1).is_empty() { return err("forget ID|all") } else { vec![arg(1).to_string()] };
                let mut n = 0;
                for i in &ids { if s.forget(i).unwrap_or(false) { n += 1; } }
                ok(json!({ "forgotten": n }))
            }
            "quit" => {
                self.quit.store(true, Ordering::Relaxed);
                self.to_session(Cmd::Disconnect);
                ok(json!({}))
            }
            o => err(&format!("unknown command {o}; {HELP}")),
        }
    }
}

fn settings_path(dir: &std::path::Path) -> PathBuf { dir.join("settings.json") }

/// Connect by itself when the sender starts (default on).
pub fn autoconnect_setting(dir: &std::path::Path) -> bool {
    std::fs::read_to_string(settings_path(dir)).ok()
        .and_then(|t| serde_json::from_str::<Value>(&t).ok())
        .and_then(|v| v["autoconnect"].as_bool())
        .unwrap_or(true)
}

fn set_autoconnect(dir: &std::path::Path, on: bool) -> std::io::Result<()> { set_setting(dir, "autoconnect", json!(on)) }

/// File exchange on or off for the next connection (default on).
pub fn files_setting(dir: &std::path::Path) -> bool {
    std::fs::read_to_string(settings_path(dir)).ok()
        .and_then(|t| serde_json::from_str::<Value>(&t).ok())
        .and_then(|v| v["files"].as_bool())
        .unwrap_or(true)
}

/// The receiver's keyboard and mouse may control this desktop (default on).
pub fn input_setting(dir: &std::path::Path) -> bool {
    std::fs::read_to_string(settings_path(dir)).ok()
        .and_then(|t| serde_json::from_str::<Value>(&t).ok())
        .and_then(|v| v["input"].as_bool())
        .unwrap_or(true)
}

/// The drop folder chosen in a panel (`files folder PATH`), if any.
pub fn files_root_setting(dir: &std::path::Path) -> Option<PathBuf> {
    std::fs::read_to_string(settings_path(dir)).ok()
        .and_then(|t| serde_json::from_str::<Value>(&t).ok())
        .and_then(|v| v["files_root"].as_str().map(PathBuf::from))
}

/// `~/x` for a path typed in a panel.
fn expand_home(s: &str) -> PathBuf {
    let home = std::env::var_os("HOME").map(PathBuf::from);
    match (s.strip_prefix("~/"), home) {
        (Some(rest), Some(h)) => h.join(rest),
        (None, Some(h)) if s == "~" => h,
        _ => PathBuf::from(s),
    }
}

/// Writes one key of `settings.json` (null removes it), keeping the others.
fn set_setting(dir: &std::path::Path, key: &str, val: Value) -> std::io::Result<()> {
    let mut all = std::fs::read_to_string(settings_path(dir)).ok()
        .and_then(|t| serde_json::from_str::<Value>(&t).ok())
        .filter(Value::is_object).unwrap_or_else(|| json!({}));
    if val.is_null() { if let Some(o) = all.as_object_mut() { o.remove(key); } } else { all[key] = val; }
    std::fs::write(settings_path(dir), all.to_string())
}

fn parse_level(v: &str, cur: Option<f64>) -> Option<f64> {
    let (rel, s) = match v.chars().next()? { '+' => (1.0, &v[1..]), '-' => (-1.0, &v[1..]), _ => (0.0, v) };
    let n = if let Some(p) = s.strip_suffix('%') { p.parse::<f64>().ok()? / 100.0 } else { s.parse::<f64>().ok()? };
    let r = if rel != 0.0 { cur? + rel * n } else { n };
    Some(r.clamp(0.0, 1.0))
}

fn parse_request(line: &str) -> Vec<String> {
    let line = line.trim();
    if line.starts_with('{') {
        if let Ok(v) = serde_json::from_str::<Value>(line) {
            let mut a = vec![v["cmd"].as_str().unwrap_or("").to_string()];
            if let Some(x) = v["arg"].as_str() { a.push(x.to_string()); }
            if let Some(xs) = v["args"].as_array() { a.extend(xs.iter().map(|x| x.as_str().map(str::to_string).unwrap_or_else(|| x.to_string()))); }
            return a;
        }
    }
    line.split_whitespace().map(str::to_string).collect()
}

// ---------- client (`panelin5k-send ctl ...`) ----------

fn request(line: &str) -> Res<Value> {
    let s = UnixStream::connect(socket_path()).map_err(|_| "panelin5k-send is not running")?;
    s.set_read_timeout(Some(Duration::from_secs(5)))?;
    let mut w = s.try_clone()?;
    writeln!(w, "{line}")?;
    let mut l = String::new();
    BufReader::new(s).read_line(&mut l)?;
    Ok(serde_json::from_str(&l)?)
}

pub fn status_text(v: &Value) -> String {
    let st = v["state"].as_str().unwrap_or("?");
    let rname = v["receiver"]["name"].as_str().unwrap_or("?");
    let mut s = match st {
        "connected" => format!("connected to {rname}"),
        "pairing" => format!("pairing with {}: type the code shown there (panelin5k-send ctl pair CODE)", v["pairing"]["receiver"].as_str().unwrap_or(rname)),
        "connecting" => format!("connecting to {rname}"),
        "off" => "sending is off".to_string(),
        _ => "searching for a receiver".to_string(),
    };
    if let Some(d) = v["detail"].as_str() { if st != "connected" { s += &format!(" ({d})"); } }
    if st == "connected" {
        let n = |k: &str| v["stats"][k].as_f64().map(|x| format!("{x:.1}")).unwrap_or_else(|| "-".into());
        // Latency in frames; milliseconds only in debug mode (`panelin5k-send --debug`).
        let lat = v["stats"]["latency_frames"].as_f64().map(|f| crate::latency::frames_text(f * crate::latency::FRAME_MS)).unwrap_or_else(|| "-".into());
        s += &format!("\n  display {} at {}x{}, {} Hz\n  {} frames/s, {} Gbit/s, latency {}",
            v["output"].as_str().unwrap_or("?"), v["display"]["w"], v["display"]["h"], n("refresh_hz"), n("fps"), n("gbit_s"), lat);
        if v["stats"]["debug"] == true {
            s += &format!(" (debug: {} ms typical, {} ms worst, encode {} ms; log {})", n("e2e_ms_p50"), n("e2e_ms_p95"), n("encode_ms_p50"), crate::latency::log_file().display());
        }
        let lvl = |x: &Value| x.as_f64().map(|f| format!("{:.0}%", f * 100.0)).unwrap_or_else(|| "-".into());
        s += &format!("\n  receiver brightness {}, volume {}{}", lvl(&v["brightness"]), lvl(&v["volume"]["value"]),
            if v["volume"]["muted"] == true { " (muted)" } else { "" });
    }
    s
}

/// `panelin5k-send ctl ARGS...`; returns the exit code.
pub fn client_main(args: &[String]) -> i32 {
    let json_out = args.iter().any(|a| a == "--json");
    let args: Vec<String> = args.iter().filter(|a| *a != "--json").cloned().collect();
    let a0 = args.first().map(String::as_str).unwrap_or("status");
    // Exit-code queries for menus and scripts: `is running|connected|sending|pairing|files`.
    if a0 == "is" {
        let v = request("status").ok();
        let yes = match (args.get(1).map(String::as_str), &v) {
            (Some("running"), Some(_)) => true,
            (Some("connected"), Some(v)) => v["state"] == "connected",
            (Some("pairing"), Some(v)) => v["state"] == "pairing",
            (Some("sending"), Some(v)) => v["sending"] == true,
            (Some("files"), Some(v)) => v["files"]["on"] == true,
            _ => false,
        };
        return if yes { 0 } else { 1 };
    }
    // Interactive code entry (the pairing prompt the daemon opens in a floating terminal).
    if a0 == "pair" && args.len() == 1 {
        let who = request("status").ok().and_then(|v| v["pairing"]["receiver"].as_str().map(str::to_string)).unwrap_or_else(|| "the receiver".into());
        let code = if std::process::Command::new("gum").arg("--version").output().is_ok() {
            std::process::Command::new("gum").args(["input", "--placeholder", "123456", "--char-limit", "7",
                "--header", &format!("Panelin5K: type the 6-digit code shown on {who}")])
                // gum reads the keys from stdin and draws on stderr; output() would cut off both. Only stdout is the code.
                .stdin(std::process::Stdio::inherit()).stderr(std::process::Stdio::inherit()).output()
                .map(|o| String::from_utf8_lossy(&o.stdout).trim().to_string()).unwrap_or_default()
        } else {
            eprint!("Panelin5K: type the 6-digit code shown on {who}: ");
            let mut l = String::new();
            let _ = std::io::stdin().read_line(&mut l);
            l.trim().to_string()
        };
        if code.is_empty() { return 130; }
        return match request(&format!("pair {code}")) {
            Ok(v) if v["ok"] == true => { println!("Code sent."); 0 }
            Ok(v) => { eprintln!("{}", v["error"].as_str().unwrap_or("failed")); 1 }
            Err(e) => { eprintln!("{e}"); 1 }
        };
    }
    // `files open`: the drop folder in the file manager; `files path`: print it.
    if a0 == "files" && matches!(args.get(1).map(String::as_str), Some("open" | "path")) {
        let folder = request("files").ok().and_then(|v| v["drop_folder"].as_str().map(str::to_string));
        let Some(folder) = folder else { eprintln!("panelin5k-send is not running"); return 1 };
        if args[1] == "path" { println!("{folder}"); return 0; }
        let _ = std::fs::create_dir_all(&folder);
        return match std::process::Command::new("xdg-open").arg(&folder).stdin(std::process::Stdio::null()).stdout(std::process::Stdio::null()).stderr(std::process::Stdio::null()).spawn() {
            Ok(_) => 0,
            Err(e) => { eprintln!("cannot open {folder}: {e}"); 1 }
        };
    }
    // `files folder --ask`: asks for the folder on the terminal (gum when there is one), then sets it; for the panels'
    // floating terminal. An empty answer leaves it alone.
    if a0 == "files" && args.get(1).map(String::as_str) == Some("folder") && args.get(2).map(String::as_str) == Some("--ask") {
        let v = match request("files folder") { Ok(v) => v, Err(e) => { eprintln!("{e}"); return 1 } };
        let cur = v["drop_folder"].as_str().unwrap_or("").to_string();
        if v["folder_locked"] == true { eprintln!("The drop folder is fixed by --files-root: {cur}"); return 1; }
        let typed = if std::process::Command::new("gum").arg("--version").output().is_ok() {
            std::process::Command::new("gum").args(["input", "--value", &cur, "--width", "80", "--header", "Panelin5K: drop folder (a full path, or 'default')"])
                .stdin(std::process::Stdio::inherit()).stderr(std::process::Stdio::inherit()).output()
                .map(|o| String::from_utf8_lossy(&o.stdout).trim().to_string()).unwrap_or_default()
        } else {
            eprint!("Panelin5K drop folder [{cur}] (a full path, or 'default'): ");
            let mut l = String::new();
            let _ = std::io::stdin().read_line(&mut l);
            l.trim().to_string()
        };
        if typed.is_empty() || typed == cur { println!("Unchanged: {cur}"); return 0; }
        return match request(&json!({ "cmd": "files", "args": ["folder", typed] }).to_string()) {
            Ok(v) if v["ok"] == true => { println!("Drop folder: {} (used from the next connection)", v["drop_folder"].as_str().unwrap_or("?")); 0 }
            Ok(v) => { eprintln!("{}", v["error"].as_str().unwrap_or("failed")); 1 }
            Err(e) => { eprintln!("{e}"); 1 }
        };
    }
    if a0 == "subscribe" {
        let Ok(s) = UnixStream::connect(socket_path()) else { eprintln!("panelin5k-send is not running"); return 1 };
        let mut w = s.try_clone().unwrap();
        if writeln!(w, "subscribe").is_err() { return 1; }
        let mut out = std::io::stdout().lock();
        for l in BufReader::new(s).lines().map_while(Result::ok) {
            if writeln!(out, "{l}").and_then(|_| out.flush()).is_err() { return 0; } // reader went away (bar reload, `| head`)
        }
        return 0;
    }
    // A path with spaces needs JSON arguments.
    let line = if a0 == "files" && args.len() > 2 { json!({ "cmd": a0, "args": &args[1..] }).to_string() } else { args.join(" ") };
    match request(&line) {
        Ok(v) => {
            if json_out || !matches!(a0, "status" | "peers") {
                if v["ok"] == true && !json_out && a0 != "help" { println!("{}", v); } else if a0 == "help" { println!("{}", v["help"].as_str().unwrap_or(HELP)); } else { println!("{v}"); }
            } else if a0 == "peers" {
                for p in v["peers"].as_array().cloned().unwrap_or_default() { println!("{}  {}", p["id"].as_str().unwrap_or(""), p["name"].as_str().unwrap_or("")); }
            } else {
                println!("{}", status_text(&v));
            }
            if v["ok"] == true { 0 } else { 1 }
        }
        Err(e) => { eprintln!("{e}"); 1 }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tmp(name: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("p5k-ctl-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        d
    }
    fn cmd(c: &Ctl, line: &str) -> Value { c.command(&parse_request(line)) }

    #[test]
    fn files_switch_is_kept_and_leaves_the_other_settings_alone() {
        let d = tmp("files");
        let c = Ctl::new(d.clone());
        c.update(json!({ "files": { "on": true, "drop_folder": "/x/Drop", "locked": false } }));
        assert_eq!(cmd(&c, "files")["files"], true);
        assert_eq!(cmd(&c, "files")["drop_folder"], "/x/Drop");
        assert_eq!(cmd(&c, "autoconnect off")["autoconnect"], false);
        let v = cmd(&c, "files off");
        assert_eq!((v["ok"].clone(), v["files"].clone()), (json!(true), json!(false)));
        assert!(!files_setting(&d));
        assert!(!autoconnect_setting(&d), "writing files must not reset autoconnect");
        assert_eq!(cmd(&c, "files toggle")["files"], true);
        assert_eq!(c.status()["files"]["on"], true);
        assert_eq!(cmd(&c, "files maybe")["ok"], false);
        let _ = std::fs::remove_dir_all(d);
    }

    #[test]
    fn keyboard_and_mouse_switch_is_kept_and_live() {
        let d = tmp("input");
        let c = Ctl::new(d.clone());
        assert!(c.input_allowed.load(Ordering::Relaxed) && input_setting(&d), "on by default");
        assert_eq!(c.status()["input"]["allowed"], true);
        c.set_input(None, Some(true));
        assert_eq!(cmd(&c, "input off")["input"], false);
        assert!(!c.input_allowed.load(Ordering::Relaxed) && !input_setting(&d));
        assert_eq!((c.status()["input"]["allowed"].clone(), c.status()["input"]["active"].clone()), (json!(false), json!(true)));
        assert_eq!(cmd(&c, "input toggle")["input"], true);
        assert_eq!(cmd(&c, "input maybe")["ok"], false);
        let _ = std::fs::remove_dir_all(d);
    }

    #[test]
    fn drop_folder_is_chosen_kept_and_cleared() {
        let d = tmp("folder");
        let c = Ctl::new(d.clone());
        let target = d.join("my drop");
        c.update(json!({ "files": { "on": true, "drop_folder": "/x/Drop", "locked": false, "folder_locked": false } }));
        assert_eq!(cmd(&c, "files folder")["drop_folder"], "/x/Drop");
        let v = c.command(&["files".into(), "folder".into(), target.display().to_string()]);
        assert_eq!(v["ok"], true, "{v}");
        assert!(target.is_dir(), "created");
        assert_eq!(files_root_setting(&d), Some(target.clone()));
        assert_eq!(c.status()["files"]["drop_folder"], target.display().to_string());
        assert!(files_setting(&d) && autoconnect_setting(&d), "other settings are kept");
        assert_eq!(cmd(&c, "files folder relative/x")["ok"], false);
        assert_eq!(files_root_setting(&d), Some(target.clone()), "a refused change keeps the folder");
        assert_eq!(cmd(&c, "files folder default")["ok"], true);
        assert_eq!(files_root_setting(&d), None);
        let _ = std::fs::remove_dir_all(d);
    }

    #[test]
    fn a_files_root_flag_fixes_the_folder() {
        let d = tmp("folderlock");
        let c = Ctl::new(d.clone());
        c.update(json!({ "files": { "on": true, "drop_folder": "/x/Drop", "locked": false, "folder_locked": true } }));
        assert_eq!(cmd(&c, "files folder /tmp/other")["ok"], false);
        assert_eq!(files_root_setting(&d), None);
        let _ = std::fs::remove_dir_all(d);
    }

    #[test]
    fn no_files_flag_cannot_be_switched_on_from_the_panel() {
        let d = tmp("locked");
        let c = Ctl::new(d.clone());
        c.update(json!({ "files": { "on": false, "drop_folder": "/x/Drop", "locked": true } }));
        assert_eq!(cmd(&c, "files on")["ok"], false);
        assert_eq!(cmd(&c, "files toggle")["ok"], false);
        assert_eq!(cmd(&c, "files")["files"], false, "--no-files wins over the stored switch");
        let _ = std::fs::remove_dir_all(d);
    }
}
