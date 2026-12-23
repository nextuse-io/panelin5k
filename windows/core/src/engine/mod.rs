// SPDX-License-Identifier: GPL-3.0-only
//! The session engine : one long-running worker that finds receivers, connects (and reconnects
//! with backoff), pairs, runs the session through `crate::session`, and reports everything as JSON events.
//!
//! In: [`Engine::command`] with a [`command::Command`] (or a line / JSON through [`Engine::command_str`]); the answer is a JSON value
//! (`{"ok":true,...}` or `{"ok":false,"error":...}`).
//! Out: events, one JSON object each with an `"event"` key, handed to the [`Sink`] given to [`Engine::start`]:
//!
//! | event | fields |
//! |---|---|
//! | `state` | `state` (`off` `searching` `connecting` `pairing` `connected` `error`), `detail`, `sending`, `autoconnect`, `receiver` {id,name}, `display` {w,h,hz}, `pairing` (receiver name while a code is asked) |
//! | `receivers` | `receivers` [{id,name,w,h,busy,paired,seen,connected}], `adapters`, `scanning`, `error` |
//! | `peers` | `peers` [{id,name}] |
//! | `pairing` | `state` (`waiting` `ok` `failed` `cancelled`), `receiver` |
//! | `stats` | once a second while a session runs: `updates` (frames sent in the last second) `bytes` (sent in the last second) `fps` `captured_fps` `gbit_s` `e2e_ms_p50` `e2e_ms_p95` `encode_ms_p50` `rtt_ms` `stalls` `sent` `full` `refine` ... (the frame loop's report) |
//! | `display` | the pickers' data while a screen session runs: `panel` {w,h}, `resolutions` [{id,label,scale}], `resolution`, `scale`, `positions`, `position` (all read from Windows); empty lists otherwise |
//! | `settings` | the settings document |
//! | `error` | `code`, `message` |
//! | `quit` | the engine was told to quit (`quit` command): the app should end |
//!
//! Hooks for features that come later: [`Hooks::may_start_session`] (a gate checked before every new session,
//! auto-connect included; a running stream is never cut) and [`SessionHook`] (called when a session is up and when it ended).
pub mod command;
pub mod machine;
pub mod settings;

use crate::applog;
use crate::ctl::{Cmd, Ctl};
use crate::link::{Hello, Sas, Store, Target};
use crate::session::{self, Connected, SessionOpts};
use crate::{discover, Res};
use command::{Command, Level, Toggle};
use machine::{classify, Action, Candidate, Machine, Outcome, Phase};
use serde_json::{json, Value};
use settings::Settings;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError, Sender};
use std::sync::{Arc, Condvar, Mutex};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

pub type Sink = Arc<dyn Fn(Value) + Send + Sync>;

/// Why a new session may not start. `code` is for the UI, `message` for the user.
#[derive(Clone, Debug)]
pub struct Reason { pub code: String, pub message: String }

/// Per-session hooks for audio, input, files, microphone and camera. Both default to nothing.
pub trait SessionHook: Send + Sync {
    /// The session is up (receiver acknowledged `start`). `ctl` is the live control surface of the frame loop.
    fn on_session_start(&self, _s: &Connected, _ctl: &Arc<Ctl>) {}
    /// The session ended; `outcome` is a short word (`stopped`, `bye`, `error`).
    fn on_session_stop(&self, _s: &Connected, _outcome: &str) {}
}

/// An optional feature module (it brings its own commands, events and URLs). The engine knows nothing about what it does.
pub trait Extension: Send + Sync {
    /// Whether this module answers the command word `name`.
    fn handles(&self, name: &str) -> bool;
    /// Runs `<name> args...` on the caller's thread (it may wait for the network) and returns the answer.
    fn command(&self, args: &[String]) -> Value;
    /// Events that describe the present state, for a UI that just opened.
    fn snapshot(&self) -> Vec<Value> { Vec::new() }
    /// The engine started: events may be delivered to `sink` from now on.
    fn attach(&self, _sink: Sink) {}
    /// The engine is shutting down.
    fn detach(&self) {}
    /// A URL the UI may ask the app to open (by name).
    fn url(&self, _what: &str) -> Option<String> { None }
}

pub struct Hooks {
    /// Session gate: `Err` keeps a new session from starting (and shows the reason). Default: always allowed.
    pub may_start_session: Box<dyn Fn() -> Result<(), Reason> + Send + Sync>,
    pub session: Vec<Arc<dyn SessionHook>>,
}

impl Default for Hooks {
    fn default() -> Self { Self { may_start_session: Box::new(|| Ok(())), session: Vec::new() } }
}

/// A receiver found on the link.
#[derive(Clone, Debug)]
pub struct RecvEntry {
    pub id: String,
    pub name: String,
    pub host: String,
    pub iface: Option<String>,
    pub control_port: u16,
    pub video_port: u16,
    pub audio_port: u16,
    pub w: u32,
    pub h: u32,
    /// Refresh rate the receiver advertises (0: unknown).
    pub hz: u32,
    pub busy: bool,
}

#[derive(Clone, Debug, Default)]
pub struct ScanResult { pub adapters: Vec<String>, pub receivers: Vec<RecvEntry>, pub error: Option<String> }

/// mDNS on every Thunderbolt/USB4 (or other plausible wired) adapter.
pub fn default_scan() -> ScanResult {
    let ifaces = discover::link_ifaces();
    let mut out = ScanResult { adapters: ifaces.clone(), ..Default::default() };
    for i in &ifaces {
        match discover::browse(Some(i), Duration::from_secs(3)) {
            Ok(v) => for f in v {
                if out.receivers.iter().any(|r| r.id == f.id) { continue; }
                out.receivers.push(RecvEntry { id: f.id, name: f.name, host: f.host, iface: Some(i.clone()), control_port: f.control_port,
                    video_port: f.video_port, audio_port: f.audio_port, w: f.w, h: f.h, hz: f.hz, busy: f.busy });
            },
            Err(e) => out.error = Some(format!("browsing {i}: {e}")),
        }
    }
    out
}

pub struct EngineConfig {
    /// Settings, keys and logs live here (`%LOCALAPPDATA%\Panelin5K`).
    pub dir: PathBuf,
    /// This PC's name on the receiver.
    pub name: String,
    pub hooks: Hooks,
    /// Optional feature modules that bring their own commands, events and URLs (see [`Extension`]).
    pub extensions: Vec<Arc<dyn Extension>>,
    pub session: SessionOpts,
    /// How receivers are found; tests replace it.
    pub scanner: Arc<dyn Fn() -> ScanResult + Send + Sync>,
    pub scan_idle: Duration,
}

impl EngineConfig {
    pub fn new(dir: PathBuf, name: String) -> Self {
        Self { dir, name, hooks: Hooks::default(), extensions: Vec::new(), session: SessionOpts { quiet: true, ..Default::default() },
            scanner: Arc::new(default_scan), scan_idle: Duration::from_secs(2) }
    }
}

enum Msg {
    Cmd(Command, Sender<Value>),
    Snapshot(Sender<Vec<Value>>),
    Scan(ScanResult),
    Pairing(Option<String>),
    PairingDone(bool),
    Connected(Connected),
    Ended(Result<crate::stream::Report, String>),
    Shutdown(Sender<()>),
}

#[derive(Default)]
struct PairWait { st: Mutex<(Option<String>, bool)>, cv: Condvar }

impl PairWait {
    fn set(&self, code: String) { self.st.lock().unwrap().0 = Some(code); self.cv.notify_all(); }
    fn cancel(&self) { self.st.lock().unwrap().1 = true; self.cv.notify_all(); }
    /// The typed code, or None when cancelled or after `timeout`.
    fn wait(&self, timeout: Duration) -> Option<String> {
        let end = Instant::now() + timeout;
        let mut g = self.st.lock().unwrap();
        loop {
            if g.1 { return None; }
            if let Some(c) = g.0.take() { return Some(c); }
            let left = end.saturating_duration_since(Instant::now());
            if left.is_zero() { return None; }
            g = self.cv.wait_timeout(g, left).unwrap().0;
        }
    }
}

#[derive(Default)]
struct ScanCtl { paused: AtomicBool, now: AtomicBool, quit: AtomicBool }

struct Running { stop: Arc<AtomicBool>, pair: Arc<PairWait>, stopped_by_us: bool }

pub struct Engine { tx: Sender<Msg>, join: Mutex<Vec<JoinHandle<()>>>, extensions: Vec<Arc<dyn Extension>> }

impl Engine {
    pub fn start(cfg: EngineConfig, sink: Sink) -> Res<Engine> {
        let (settings, warn) = Settings::load(&cfg.dir);
        if let Some(w) = &warn { applog::warn(w); }
        let store = Store::open(&cfg.dir)?;
        let (tx, rx) = mpsc::channel();
        let scan = Arc::new(ScanCtl::default());
        scan.now.store(true, Ordering::SeqCst);
        let ctl = Ctl::new();
        ctl.set_input(Some(settings.input), None);
        ctl.update(json!({ "sound": settings.sound }));
        let machine = Machine::new(settings.auto_connect, settings.last_receiver.clone());
        {
            let (tx, scan, f, idle) = (tx.clone(), scan.clone(), cfg.scanner.clone(), cfg.scan_idle);
            std::thread::Builder::new().name("scan".into()).spawn(move || {
                let mut last: Option<Instant> = None;
                let mut found = false;
                while !scan.quit.load(Ordering::SeqCst) {
                    let due = last.is_none_or(|t| t.elapsed() >= if found { idle * 4 } else { idle });
                    if scan.paused.load(Ordering::SeqCst) || !(due || scan.now.load(Ordering::SeqCst)) { std::thread::sleep(Duration::from_millis(100)); continue; }
                    scan.now.store(false, Ordering::SeqCst);
                    let r = f();
                    found = !r.receivers.is_empty();
                    last = Some(Instant::now());
                    if scan.paused.load(Ordering::SeqCst) { continue; } // a session started while scanning: the list is stale
                    if tx.send(Msg::Scan(r)).is_err() { return; }
                }
            })?;
        }
        let extensions = cfg.extensions.clone();
        for x in &extensions { x.attach(sink.clone()); }
        let mut w = Worker { dir: cfg.dir.clone(), name: cfg.name.clone(), hooks: Arc::new(cfg.hooks), session_opts: cfg.session.clone(), sink, tx: tx.clone(), machine, settings, store,
            peers: Vec::new(), receivers: Vec::new(), adapters: Vec::new(), scan_err: None, scanned: false, fresh: false, ctl, scan: scan.clone(), running: None, info: None,
            pairing: None, stats_version: 0, last_state: Value::Null, last_receivers: Value::Null, shutting_down: None, join_session: None, files_only: false };
        w.peers = w.store.reload_peers();
        let worker = std::thread::Builder::new().name("engine".into()).spawn(move || w.run(rx))?;
        Ok(Engine { tx, join: Mutex::new(vec![worker]), extensions })
    }

    /// Runs a command and returns its answer.
    pub fn command(&self, c: Command) -> Value {
        // Extension commands may wait for the network: they run on the caller's thread, not on the engine's.
        // Settings of later phases are answered by an extension that handles the word, if there is one.
        if let Command::Later(name, args) = &c {
            if let Some(x) = self.extensions.iter().find(|x| x.handles(name)) { return x.command(args); }
        }
        if let Command::Other { name, args } = &c {
            return match self.extensions.iter().find(|x| x.handles(name)) { Some(x) => x.command(args), None => json!({ "ok": false, "error": format!("unknown command {name}") }) };
        }
        let (rtx, rrx) = mpsc::channel();
        if self.tx.send(Msg::Cmd(c, rtx)).is_err() { return json!({ "ok": false, "error": "the engine has stopped" }); }
        rrx.recv_timeout(Duration::from_secs(5)).unwrap_or_else(|_| json!({ "ok": false, "error": "the engine did not answer" }))
    }

    /// A URL an extension offers under `what` (the app opens it for the UI).
    pub fn extension_url(&self, what: &str) -> Option<String> { self.extensions.iter().find_map(|x| x.url(what)) }

    /// A command as a line of words or JSON (see `command::parse`).
    pub fn command_str(&self, line: &str) -> Value {
        match command::parse(line) { Ok(c) => self.command(c), Err(e) => json!({ "ok": false, "error": e }) }
    }

    /// The events that describe the present state (state, receivers, peers, settings): what a UI that just opened needs.
    pub fn snapshot(&self) -> Vec<Value> {
        let (rtx, rrx) = mpsc::channel();
        if self.tx.send(Msg::Snapshot(rtx)).is_err() { return vec![]; }
        let mut v = rrx.recv_timeout(Duration::from_secs(5)).unwrap_or_default();
        for x in &self.extensions { v.extend(x.snapshot()); }
        v
    }

    /// Ends a running session (the receiver gets `bye`), stops the worker and waits for it (at most 8 s).
    pub fn shutdown(&self) {
        for x in &self.extensions { x.detach(); }
        let (rtx, rrx) = mpsc::channel();
        if self.tx.send(Msg::Shutdown(rtx)).is_ok() { let _ = rrx.recv_timeout(Duration::from_secs(8)); }
        for j in self.join.lock().unwrap().drain(..) { let _ = j.join(); }
    }
}

struct Worker {
    dir: PathBuf,
    name: String,
    hooks: Arc<Hooks>,
    session_opts: SessionOpts,
    sink: Sink,
    tx: Sender<Msg>,
    machine: Machine,
    settings: Settings,
    store: Store,
    peers: Vec<(String, String)>,
    receivers: Vec<RecvEntry>,
    adapters: Vec<String>,
    scan_err: Option<String>,
    scanned: bool,
    /// A scan finished since the last session ended: the list can be trusted for auto-connect.
    fresh: bool,
    ctl: Arc<Ctl>,
    scan: Arc<ScanCtl>,
    running: Option<Running>,
    info: Option<Connected>,
    pairing: Option<String>,
    stats_version: u64,
    last_state: Value,
    last_receivers: Value,
    shutting_down: Option<Sender<()>>,
    join_session: Option<JoinHandle<()>>,
    /// The wanted session is for file exchange only (kept for reconnects until a plain connect or a disconnect).
    files_only: bool,
}

fn ok() -> Value { json!({ "ok": true }) }
fn err(m: impl Into<String>) -> Value { json!({ "ok": false, "error": m.into() }) }

impl Worker {
    fn run(mut self, rx: Receiver<Msg>) {
        applog::info(&format!("engine: started (auto-connect {}, last receiver {:?})", self.machine.autoconnect, self.machine.preferred));
        self.publish_all();
        loop {
            match rx.recv_timeout(Duration::from_millis(100)) {
                Ok(m) => self.handle(m),
                Err(RecvTimeoutError::Timeout) => {}
                Err(RecvTimeoutError::Disconnected) => break,
            }
            if self.shutting_down.is_some() && self.running.is_none() { break; }
            self.periodic();
            self.publish();
        }
        self.scan.quit.store(true, Ordering::SeqCst);
        if let Some(j) = self.join_session.take() { let _ = j.join(); }
        if let Some(s) = self.shutting_down.take() { let _ = s.send(()); }
        applog::info("engine: stopped");
    }

    fn emit(&self, v: Value) { (self.sink)(v) }

    fn candidates(&self) -> Vec<Candidate> {
        self.receivers.iter().map(|r| Candidate { id: r.id.clone(), busy: r.busy, paired: self.is_paired(&r.id) }).collect()
    }
    fn is_paired(&self, id: &str) -> bool { self.peers.iter().any(|p| p.0 == id) }

    fn periodic(&mut self) {
        let now = Instant::now();
        if self.shutting_down.is_none() {
            let cands = if self.fresh || self.machine_wants_explicit() { self.candidates() } else { Vec::new() };
            if let Some(Action::Connect { id, pair }) = self.machine.tick(now, &cands) { self.start_session(&id, pair); }
        }
        let v = self.ctl.stats_version.load(Ordering::SeqCst);
        if v != self.stats_version && self.info.is_some() {
            self.stats_version = v;
            if let Some(mut s) = self.ctl.status().get("stats").cloned().filter(Value::is_object) {
                s["event"] = json!("stats");
                self.emit(s);
            }
        }
    }

    /// An explicit connect does not need a fresh scan (the cached entry is used).
    fn machine_wants_explicit(&self) -> bool { self.machine.phase == Phase::Searching && self.machine.sending && !self.machine.autoconnect }

    fn start_session(&mut self, id: &str, pair: bool) {
        let now = Instant::now();
        let Some(e) = self.receivers.iter().find(|r| r.id == id).cloned() else {
            self.machine.on_session_end(now, Outcome::Failed("receiver not found".into()));
            return;
        };
        if let Err(r) = (self.hooks.may_start_session)() {
            applog::warn(&format!("engine: session not allowed: {} ({})", r.message, r.code));
            self.emit(json!({ "event": "error", "code": r.code, "message": r.message }));
            self.machine.on_session_end(now, Outcome::NeedsUser(r.message));
            return;
        }
        applog::info(&format!("engine: connecting to {} ({}) at {}{}", e.name, e.id, e.host, if pair { ", pairing again" } else { "" }));
        self.scan.paused.store(true, Ordering::SeqCst);
        let (stop, pw) = (Arc::new(AtomicBool::new(false)), Arc::new(PairWait::default()));
        self.running = Some(Running { stop: stop.clone(), pair: pw.clone(), stopped_by_us: false });
        self.ctl.update(json!({ "stats": null, "input_active": false }));
        let (tx, hooks, ctl, dir, name, mut opts) = (self.tx.clone(), self.hooks.clone(), self.ctl.clone(), self.dir.clone(), self.name.clone(), self.session_opts.clone());
        let (files_only, files_on) = (self.files_only, self.settings.files || self.files_only);
        opts.files_only = files_only;
        if let Some(r) = self.settings.receivers.get(id) {
            opts.prefs = crate::display::Prefs { resolution: r.resolution.clone(), position: r.position.clone() };
        }
        let spawned = std::thread::Builder::new().name("session".into()).spawn(move || {
            let mut conn: Option<Connected> = None;
            let r = (|| -> Res<crate::stream::Report> {
                let mut store = Store::open(&dir)?;
                let target = Target { host: e.host.clone(), iface: e.iface.clone(), control_port: e.control_port, video_port: e.video_port, audio_port: e.audio_port };
                let (tx2, pw2) = (tx.clone(), pw.clone());
                let sas = Sas::Check(Box::new(move |mine, receiver| {
                    let _ = tx2.send(Msg::Pairing(Some(receiver.to_string())));
                    let ok = pw2.wait(Duration::from_secs(120)).is_some_and(|c| c.trim() == mine);
                    let _ = tx2.send(Msg::PairingDone(ok));
                    ok
                }));
                let hello = Hello { name, max_stripes: 4, pair, sas, files: files_on, files_only };
                let tx3 = tx.clone();
                session::run(&target, &hello, &mut store, &opts, &stop, Some(ctl.clone()), &mut |c| {
                    conn = Some(c.clone());
                    for h in &hooks.session { h.on_session_start(c, &ctl); }
                    let _ = tx3.send(Msg::Connected(c.clone()));
                })
            })();
            if let Some(c) = &conn {
                let o = match &r { Ok(rep) if rep.end.starts_with("receiver said bye") => "bye", Ok(_) => "stopped", Err(_) => "error" };
                for h in &hooks.session { h.on_session_stop(c, o); }
            }
            let _ = tx.send(Msg::Ended(r.map_err(|e| e.to_string())));
        });
        match spawned {
            Ok(j) => self.join_session = Some(j),
            Err(e) => {
                self.running = None;
                self.scan.paused.store(false, Ordering::SeqCst);
                self.machine.on_session_end(now, Outcome::Failed(format!("cannot start the session thread: {e}")));
            }
        }
    }

    fn stop_session(&mut self) {
        if let Some(r) = &mut self.running {
            r.stopped_by_us = true;
            r.stop.store(true, Ordering::SeqCst);
            r.pair.cancel();
        }
    }

    fn handle(&mut self, m: Msg) {
        match m {
            Msg::Cmd(c, reply) => { let v = self.command(c); let _ = reply.send(v); }
            Msg::Snapshot(reply) => { let _ = reply.send(self.snapshot()); }
            Msg::Scan(r) => {
                self.adapters = r.adapters;
                self.scan_err = r.error;
                self.receivers = r.receivers;
                self.scanned = true;
                self.fresh = true;
                self.peers = self.store.reload_peers();
            }
            Msg::Pairing(Some(name)) => {
                applog::info(&format!("engine: {name} asks for the pairing code"));
                self.machine.on_pairing();
                self.pairing = Some(name.clone());
                self.emit(json!({ "event": "pairing", "state": "waiting", "receiver": name }));
            }
            Msg::Pairing(None) => {}
            Msg::PairingDone(ok) => {
                let name = self.pairing.take().unwrap_or_default();
                applog::info(&format!("engine: pairing with {name}: {}", if ok { "code accepted" } else { "code wrong or cancelled" }));
                self.machine.on_pairing_done();
                self.emit(json!({ "event": "pairing", "state": if ok { "ok" } else { "failed" }, "receiver": name }));
            }
            Msg::Connected(c) => {
                applog::info(&format!("engine: connected to {} ({}), display {}x{}@{}", c.receiver_name, c.receiver_id, c.display.0, c.display.1, c.display.2));
                self.machine.on_connected();
                self.info = Some(c.clone());
                if self.settings.last_receiver.as_deref() != Some(&c.receiver_id) {
                    self.settings.last_receiver = Some(c.receiver_id.clone());
                    self.save_settings();
                }
                self.ctl.set_input(Some(self.settings.input), None);
                self.peers = self.store.reload_peers();
                self.emit_peers();
                self.emit(self.display_doc());
            }
            Msg::Ended(res) => self.ended(res),
            Msg::Shutdown(reply) => {
                applog::info("engine: shutting down");
                self.machine.request_disconnect();
                self.stop_session();
                self.shutting_down = Some(reply);
            }
        }
    }

    fn ended(&mut self, res: Result<crate::stream::Report, String>) {
        let now = Instant::now();
        let by_us = self.running.take().is_some_and(|r| r.stopped_by_us);
        if let Some(j) = self.join_session.take() { let _ = j.join(); }
        if self.pairing.take().is_some() {
            let r = self.info.as_ref().map(|c| c.receiver_name.clone()).unwrap_or_default();
            self.emit(json!({ "event": "pairing", "state": "cancelled", "receiver": r }));
        }
        let outcome = match res {
            Ok(rep) if rep.end.starts_with("receiver said bye") => Outcome::ReceiverBye,
            Ok(rep) => { applog::info(&format!("engine: session ended: {}", rep.end)); Outcome::Stopped }
            Err(m) if by_us => { applog::info(&format!("engine: session ended while stopping: {m}")); Outcome::Stopped }
            Err(m) => classify(&m),
        };
        match &outcome {
            Outcome::Failed(m) => applog::warn(&format!("engine: session failed: {m}; trying again")),
            Outcome::NeedsUser(m) | Outcome::Fatal(m) => {
                applog::error(&format!("engine: session failed: {m}"));
                self.emit(json!({ "event": "error", "code": if matches!(outcome, Outcome::Fatal(_)) { "fatal" } else { "needs_user" }, "message": m }));
            }
            Outcome::ReceiverBye => applog::info("engine: the receiver ended the session"),
            Outcome::Stopped => {}
        }
        self.info = None;
        self.emit(self.display_doc());
        self.ctl.update(json!({ "stats": null, "input_active": false }));
        self.fresh = false;
        self.scan.paused.store(false, Ordering::SeqCst);
        self.scan.now.store(true, Ordering::SeqCst);
        self.machine.on_session_end(now, outcome);
        self.peers = self.store.reload_peers();
        self.emit_peers();
    }

    fn save_settings(&mut self) {
        if let Err(e) = self.settings.save(&self.dir) { applog::error(&format!("engine: cannot save settings: {e}")); }
        self.emit(self.settings_event());
    }

    fn settings_event(&self) -> Value {
        let mut s = self.settings.to_json();
        s["event"] = json!("settings");
        s["files_root"] = json!(self.files_root());
        s
    }

    fn state_doc(&self) -> Value {
        let m = &self.machine;
        let mut detail = m.detail.clone();
        if detail.is_none() && m.phase == Phase::Searching && self.scanned && self.running.is_none() {
            detail = if let Some(e) = &self.scan_err { Some(e.clone()) }
                else if self.adapters.is_empty() { Some("No Thunderbolt or USB4 network connection found. Connect the cable.".into()) }
                else if self.receivers.is_empty() { Some("No receiver found. Start the receiver on the iMac.".into()) }
                else { None };
        }
        let rec = self.info.as_ref().map(|c| json!({ "id": c.receiver_id, "name": c.receiver_name }))
            .or_else(|| m.current.as_ref().map(|id| json!({ "id": id, "name": self.receivers.iter().find(|r| &r.id == id).map(|r| r.name.clone()).unwrap_or_default() })));
        json!({ "event": "state", "state": m.phase.as_str(), "detail": detail, "sending": m.sending, "autoconnect": m.autoconnect,
            "receiver": rec, "display": self.info.as_ref().filter(|c| !c.files_only).map(|c| json!({ "w": c.display.0, "h": c.display.1, "hz": c.display.2 })),
            "pairing": self.pairing, "input": self.settings.input, "input_info": self.input_info(), "files_only": self.files_only })
    }

    /// What the UI says about the iMac's keyboard and mouse: whether the receiver supports it, whether the iMac is
    /// controlling right now, and what the injected input cannot reach (`reach`: ok, elevated, secure).
    fn input_info(&self) -> Value {
        let up = self.info.is_some();
        json!({ "supported": self.info.as_ref().is_some_and(|c| c.caps.iter().any(|x| x == "input")),
            "active": up && self.ctl.status()["input_active"].as_bool().unwrap_or(false),
            "reach": if up { crate::input::reach() } else { "ok" }, "ui_access": crate::input::has_ui_access() })
    }

    fn receivers_doc(&self) -> Value {
        let cur = self.info.as_ref().map(|c| c.receiver_id.clone());
        let mut list: Vec<Value> = self.receivers.iter().map(|r| json!({ "id": r.id, "name": r.name, "w": r.w, "h": r.h, "hz": r.hz, "busy": r.busy,
            "paired": self.is_paired(&r.id), "seen": true, "connected": cur.as_deref() == Some(&r.id) })).collect();
        for (id, name) in &self.peers {
            if !self.receivers.iter().any(|r| &r.id == id) {
                let connected = cur.as_deref() == Some(id.as_str());
                list.push(json!({ "id": id, "name": name, "w": 0, "h": 0, "hz": 0, "busy": false, "paired": true, "seen": connected, "connected": connected }));
            }
        }
        json!({ "event": "receivers", "receivers": list, "adapters": self.adapters, "scanning": self.running.is_none() && !self.scanned, "error": self.scan_err })
    }

    fn peers_doc(&self) -> Value {
        json!({ "event": "peers", "peers": self.peers.iter().map(|(id, name)| json!({ "id": id, "name": name })).collect::<Vec<_>>() })
    }
    fn emit_peers(&self) { self.emit(self.peers_doc()); }

    /// Sends `state` and `receivers` when they changed.
    fn publish(&mut self) {
        let s = self.state_doc();
        if s != self.last_state { self.last_state = s.clone(); self.emit(s); }
        let r = self.receivers_doc();
        if r != self.last_receivers { self.last_receivers = r.clone(); self.emit(r); }
    }

    fn publish_all(&mut self) {
        self.last_state = self.state_doc();
        self.last_receivers = self.receivers_doc();
        self.emit(self.last_state.clone());
        self.emit(self.last_receivers.clone());
        self.emit_peers();
        self.emit(self.settings_event());
    }

    fn snapshot(&self) -> Vec<Value> { vec![self.state_doc(), self.receivers_doc(), self.peers_doc(), self.settings_event(), self.display_doc()] }

    /// The pickers' data: only while a screen session runs.
    fn display_doc(&self) -> Value {
        match self.info.as_ref().filter(|c| !c.files_only) {
            Some(c) => crate::display::doc((c.display.0, c.display.1)),
            None => crate::display::empty_doc(),
        }
    }

    /// `resolution` / `position`: validates, applies to the running display, and saves it for this receiver.
    fn set_display(&mut self, resolution: Option<String>, position: Option<String>) -> Value {
        let Some(c) = self.info.clone().filter(|c| !c.files_only) else { return err("not streaming a screen: connect first, then choose") };
        let id = c.receiver_id.clone();
        let mut out = json!({ "ok": true });
        if let Some(r) = resolution {
            match crate::display::apply_resolution((c.display.0, c.display.1), &r) {
                Ok(o) => { self.settings.receivers.entry(id.clone()).or_default().resolution = Some(o.id()); out["resolution"] = json!(o.id()); out["scale"] = json!(o.scale); }
                Err(e) => return err(e),
            }
        }
        if let Some(p) = position {
            match crate::display::apply_position(&p) {
                Ok(p) => { self.settings.receivers.entry(id).or_default().position = Some(p.name().to_string()); out["position"] = json!(p.name()); }
                Err(e) => return err(e),
            }
        }
        self.save_settings();
        self.emit(self.display_doc());
        out
    }

    fn toggled(&self, t: Toggle, cur: bool) -> Option<bool> {
        match t { Toggle::On => Some(true), Toggle::Off => Some(false), Toggle::Toggle => Some(!cur), Toggle::Query => None }
    }

    fn files_root(&self) -> Option<String> { crate::files::resolve_root(self.settings.files_folder.as_deref()).map(|p| p.display().to_string()) }

    fn level(&self, l: Level, key: &str) -> f64 {
        match l {
            Level::Abs(v) => v,
            Level::Rel(d) => {
                let cur = self.ctl.status().get(key).and_then(|v| if key == "volume" { v.get("value") } else { Some(v) }).and_then(Value::as_f64).unwrap_or(0.5);
                (cur + d).clamp(0.0, 1.0)
            }
        }
    }

    fn command(&mut self, c: Command) -> Value {
        match c {
            Command::Status => { let mut s = self.state_doc(); s["ok"] = json!(true); s }
            Command::Peers => { let mut s = self.peers_doc(); s["ok"] = json!(true); s }
            Command::Settings => { let mut s = self.settings_event(); s["ok"] = json!(true); s }
            Command::Rescan => { self.scan.now.store(true, Ordering::SeqCst); ok() }
            Command::Connect { id, pair, files_only } => {
                if let Some(i) = &id {
                    if !self.receivers.iter().any(|r| &r.id == i) && !self.is_paired(i) { return err(format!("unknown receiver {i}; try rescan")); }
                }
                applog::info(&format!("engine: connect {:?}{}{}", id, if pair { " pair" } else { "" }, if files_only { " files only" } else { "" }));
                // A running session in the other mode (screen / files only) ends and the wanted one starts.
                let mode_change = self.running.is_some() && self.files_only != files_only;
                self.files_only = files_only;
                if self.machine.request_connect(id, pair) || mode_change { self.stop_session(); }
                ok()
            }
            Command::Disconnect => {
                applog::info("engine: disconnect");
                self.files_only = false;
                if self.machine.request_disconnect() { self.stop_session(); }
                ok()
            }
            Command::Sending(t) => match self.toggled(t, self.machine.sending) {
                None => json!({ "ok": true, "sending": self.machine.sending }),
                Some(true) => self.command(Command::Connect { id: None, pair: false, files_only: false }),
                Some(false) => self.command(Command::Disconnect),
            },
            Command::AutoConnect(t) => match self.toggled(t, self.settings.auto_connect) {
                None => json!({ "ok": true, "autoconnect": self.settings.auto_connect }),
                Some(v) => {
                    self.settings.auto_connect = v;
                    self.machine.set_autoconnect(v);
                    self.save_settings();
                    json!({ "ok": true, "autoconnect": v })
                }
            },
            Command::Pair(code) => match (&self.running, self.machine.phase) {
                (Some(r), Phase::Pairing) => { r.pair.set(code); ok() }
                _ => err("the receiver is not asking for a pairing code"),
            },
            Command::PairCancel => match &self.running {
                Some(r) if self.machine.phase == Phase::Pairing => { r.pair.cancel(); ok() }
                _ => err("no pairing in progress"),
            },
            Command::Forget(w) => {
                let ids: Vec<String> = if w == "all" { self.store.reload_peers().into_iter().map(|p| p.0).collect() } else { vec![w] };
                let n = ids.iter().filter(|i| self.store.forget(i).unwrap_or(false)).count();
                applog::info(&format!("engine: forgot {n} pairing(s)"));
                self.peers = self.store.reload_peers();
                self.emit_peers();
                json!({ "ok": true, "forgot": n })
            }
            Command::Input(t) => match self.toggled(t, self.settings.input) {
                None => json!({ "ok": true, "input": self.settings.input }),
                Some(v) => { self.settings.input = v; self.ctl.set_input(Some(v), None); self.save_settings(); json!({ "ok": true, "input": v }) }
            },
            Command::Sound(t) => match self.toggled(t, self.settings.sound) {
                None => json!({ "ok": true, "sound": self.settings.sound }),
                Some(v) => { self.settings.sound = v; self.ctl.update(json!({ "sound": v })); self.save_settings(); json!({ "ok": true, "sound": v }) }
            },
            Command::Files(t) => match self.toggled(t, self.settings.files) {
                None => json!({ "ok": true, "files": self.settings.files, "folder": self.settings.files_folder, "root": self.files_root() }),
                Some(v) => { self.settings.files = v; self.save_settings(); json!({ "ok": true, "files": v, "applies": "from the next connection" }) }
            },
            Command::FilesFolder(p) => match p {
                None => json!({ "ok": true, "folder": self.settings.files_folder, "root": self.files_root() }),
                Some(p) => {
                    let folder = if p.is_empty() { None } else { match crate::files::validate_folder(&p) { Ok(f) => Some(f), Err(e) => return err(e) } };
                    self.settings.files_folder = folder;
                    self.save_settings();
                    json!({ "ok": true, "folder": self.settings.files_folder, "root": self.files_root(), "applies": "from the next connection" })
                }
            },
            Command::Brightness(l) => {
                let v = self.level(l, "brightness");
                if self.ctl.command(Cmd::Brightness(v)) { json!({ "ok": true, "brightness": v }) } else { err("not connected") }
            }
            Command::Volume { level, mute } => {
                let v = level.map(|l| self.level(l, "volume")).unwrap_or_else(|| self.level(Level::Rel(0.0), "volume"));
                let muted = mute.unwrap_or_else(|| self.ctl.status()["volume"]["muted"].as_bool().unwrap_or(false));
                if self.ctl.command(Cmd::Volume(v, muted)) { json!({ "ok": true, "volume": v, "muted": muted }) } else { err("not connected") }
            }
            Command::Resolution(None) | Command::Position(None) => { let mut d = self.display_doc(); d["ok"] = json!(true); d }
            Command::Resolution(Some(r)) => self.set_display(Some(r), None),
            Command::Position(Some(p)) => self.set_display(None, Some(p)),
            Command::Power(crate::power::PowerEvent::Suspend) => {
                applog::info("engine: the PC is going to sleep: ending the session and removing the display");
                if self.machine.suspend() { self.stop_session(); }
                ok()
            }
            Command::Power(crate::power::PowerEvent::Resume) => {
                applog::info("engine: the PC woke up: connecting again in a moment");
                self.machine.resume(Instant::now(), Duration::from_secs(3));
                self.scan.now.store(true, Ordering::SeqCst);
                ok()
            }
            Command::Other { name, .. } => err(format!("unknown command {name}")),
            Command::Later(n, _) => json!({ "ok": false, "error": format!("{n}: not implemented yet") }),
            Command::Quit => { self.emit(json!({ "event": "quit" })); ok() }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Mutex as M;

    fn dir(name: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("p5k-engine-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        d
    }

    /// The whole engine with no receivers: events flow, commands answer, settings persist, the session gate is honoured.
    #[test]
    fn engine_without_hardware() {
        let d = dir("nohw");
        let events: Arc<M<Vec<Value>>> = Arc::default();
        let e2 = events.clone();
        let mut cfg = EngineConfig::new(d.clone(), "TEST-PC".into());
        cfg.scanner = Arc::new(|| ScanResult { adapters: vec!["Ethernet 9".into()], receivers: vec![], error: None });
        cfg.scan_idle = Duration::from_millis(50);
        let eng = Engine::start(cfg, Arc::new(move |v| e2.lock().unwrap().push(v))).unwrap();
        let st = eng.command_str("status");
        assert_eq!(st["ok"], true);
        assert_eq!(st["autoconnect"], true);
        assert_eq!(eng.command_str("autoconnect off")["autoconnect"], false);
        assert_eq!(Settings::load(&d).0.auto_connect, false, "saved at once");
        assert_eq!(eng.command_str("pair 123456")["ok"], false);
        assert_eq!(eng.command_str("connect nosuch")["ok"], false);
        assert_eq!(eng.command_str("brightness 50%")["error"], "not connected");
        assert_eq!(eng.command_str("bogus")["ok"], false);
        assert_eq!(eng.command_str("input off")["input"], false);
        assert_eq!(eng.command_str("resolution 1x1")["ok"], false, "no screen session: nothing to change");
        assert_eq!(eng.command_str("position mirror")["ok"], false);
        assert_eq!(eng.command_str("position")["resolutions"].as_array().unwrap().len(), 0, "pickers are empty while idle");
        std::thread::sleep(Duration::from_millis(400));
        let snap = eng.snapshot();
        assert_eq!(snap.len(), 5);
        assert_eq!(snap[0]["state"], "searching", "turning auto-connect off does not end a wish to connect");
        assert_eq!(snap[1]["adapters"][0], "Ethernet 9");
        eng.command_str("quit");
        eng.shutdown();
        let ev = events.lock().unwrap();
        assert!(ev.iter().any(|e| e["event"] == "quit"));
        assert!(ev.iter().any(|e| e["event"] == "settings" && e["auto_connect"] == false));
    }

    struct Word(&'static str);
    impl Extension for Word {
        fn handles(&self, name: &str) -> bool { name == self.0 }
        fn command(&self, args: &[String]) -> Value { json!({ "ok": true, "args": args }) }
    }

    #[test]
    fn an_extension_answers_the_words_that_are_otherwise_later() {
        let mut cfg = EngineConfig::new(dir("later"), "TEST-PC".into());
        cfg.scanner = Arc::new(|| ScanResult::default());
        cfg.extensions.push(Arc::new(Word("camera")));
        let eng = Engine::start(cfg, Arc::new(|_| {})).unwrap();
        assert_eq!(eng.command_str("camera on")["args"][0], "on");
        assert_eq!(eng.command_str("mic on")["ok"], false, "no extension: still not implemented");
        eng.shutdown();
    }

    #[test]
    fn session_gate_blocks_a_session_and_reports_why() {
        let d = dir("gate");
        // a paired-looking receiver that would be picked: the gate must stop it before any connection is tried
        {
            let mut s = Store::open(&d).unwrap();
            s.set_psk("rid-1", "iMac", &[7u8; 32]).unwrap();
        }
        let events: Arc<M<Vec<Value>>> = Arc::default();
        let e2 = events.clone();
        let mut cfg = EngineConfig::new(d, "TEST-PC".into());
        cfg.hooks.may_start_session = Box::new(|| Err(Reason { code: "blocked".into(), message: "Not now.".into() }));
        cfg.scanner = Arc::new(|| ScanResult { adapters: vec!["Ethernet 9".into()], receivers: vec![RecvEntry { id: "rid-1".into(), name: "iMac".into(),
            host: "127.0.0.1".into(), iface: None, control_port: 1, video_port: 2, audio_port: 3, w: 5120, h: 2880, hz: 60, busy: false }], error: None });
        cfg.scan_idle = Duration::from_millis(50);
        let eng = Engine::start(cfg, Arc::new(move |v| e2.lock().unwrap().push(v))).unwrap();
        for _ in 0..50 {
            if eng.command_str("status")["state"] == "error" { break; }
            std::thread::sleep(Duration::from_millis(100));
        }
        let st = eng.command_str("status");
        assert_eq!(st["state"], "error");
        assert_eq!(st["detail"], "Not now.");
        assert!(events.lock().unwrap().iter().any(|e| e["event"] == "error" && e["code"] == "blocked"));
        eng.shutdown();
    }

    #[test]
    fn pair_wait_gives_the_code_or_none() {
        let p = Arc::new(PairWait::default());
        let p2 = p.clone();
        let t = std::thread::spawn(move || p2.wait(Duration::from_secs(5)));
        std::thread::sleep(Duration::from_millis(50));
        p.set("654321".into());
        assert_eq!(t.join().unwrap().as_deref(), Some("654321"));
        let p = PairWait::default();
        p.cancel();
        assert_eq!(p.wait(Duration::from_secs(5)), None);
        assert_eq!(PairWait::default().wait(Duration::from_millis(30)), None);
    }
}
