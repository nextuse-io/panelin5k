// SPDX-License-Identifier: GPL-3.0-only
//! Listeners (Thunderbolt-only), link watching, shared state and the public `Receiver` handle.
use crate::backend::{Backend, BufPool, Part};
use crate::link;
use crate::mdns::Advertiser;
use crate::store::Store;
use std::path::PathBuf;
use crate::ui::Ui;
use crate::{Config, Listen};
use socket2::{Domain, Protocol, SockAddr, Socket, Type};
use std::collections::HashMap;
use std::io;
use std::net::{IpAddr, Ipv6Addr, SocketAddr, TcpListener, TcpStream};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::SyncSender;
use std::sync::{Arc, Mutex};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

/// Per-session channel state shared between the control thread and the video/audio threads.
pub struct Active {
    pub session_id: [u8; 16],
    pub key: [u8; 32],
    pub stripes: usize,
    pub iface: Option<String>,
    pub stop: Arc<AtomicBool>,
    pub conns: Mutex<Vec<TcpStream>>,
    pub connected: Mutex<Vec<bool>>,
    pub video_tx: SyncSender<Part>,
    pub fatal: Mutex<Option<(String, String)>>,
    pub audio_connected: AtomicBool,
    pub audio: Arc<crate::audio::AudioStats>,
    /// Play audio (else only count it), and the jitter-buffer target/max (ms).
    pub audio_play: bool,
    pub audio_delay_ms: (u32, u32),
    /// Microphone and camera for the sender's virtual devices (PROTOCOL.md §5.6).
    pub capture: Mutex<CaptureSt>,
}

/// Per-session capture bookkeeping, kept by kind (`mic`, `camera`).
#[derive(Default)]
pub struct CaptureSt {
    /// The sender has a virtual device open and asked for this.
    pub wanted: HashMap<String, crate::capture::Req>,
    /// The receiver answered `on`: a capture channel may be served.
    pub granted: std::collections::HashSet<String>,
    /// The last `(on, why)` told to the sender, so changes are sent once.
    pub told: HashMap<String, (bool, String)>,
    pub conns: HashMap<String, TcpStream>,
}

/// `Active::fail` code for a session the receiver ends on purpose: the sender gets `bye`, not `error`.
pub const BYE: &str = "bye";

impl Active {
    /// A fatal channel error: remember the first one and stop the session (the control loop reports it).
    pub fn fail(&self, code: &str, msg: &str) {
        let mut f = self.fatal.lock().unwrap();
        if f.is_none() { *f = Some((code.to_string(), msg.to_string())); }
        self.stop.store(true, Ordering::SeqCst);
        // A receiver-side end: the control loop sends `bye` first and then closes the channels, so the
        // sender reads the bye before it sees its video connections drop.
        if code == BYE { return; }
        for c in self.conns.lock().unwrap().iter() { let _ = c.shutdown(std::net::Shutdown::Both); }
    }
}

#[derive(Debug, Clone, Default)]
pub struct SessionSummary {
    pub sender: String,
    pub applied: u64,
    pub presented: u64,
    /// Applied but never shown: `superseded + late` (see `stats`).
    pub dropped: u64,
    pub superseded: u64,
    pub late: u64,
    pub secs: f64,
    pub active_secs: f64,
    pub active_updates_per_s: f64,
    pub refresh_hz: f64,
    pub audio_packets: u64,
    pub audio_underruns: u64,
    pub audio_drops: u64,
    pub audio_gaps: u64,
    pub ended: String,
}

pub struct Shared {
    pub cfg: Config,
    pub store: Mutex<Store>,
    pub ui: Arc<dyn Ui>,
    pub backend: Arc<dyn Backend>,
    pub busy: AtomicBool,
    pub active: Mutex<Option<Arc<Active>>>,
    pub pair_block_until: Mutex<Option<Instant>>,
    pub advertiser: Mutex<Option<Advertiser>>,
    pub sessions: Mutex<Vec<SessionSummary>>,
    /// Recycled part buffers for the heap receive path.
    pub pool: Arc<BufPool>,
    /// Backlight and default sink.
    pub hw: Arc<dyn crate::controls::Hw>,
    /// File exchange: the drop folder's engine node and session state.
    pub files: Arc<crate::files::Host>,
}

impl Shared {
    /// End the current session from the receiver side (control panel). Returns whether there was one.
    /// Switch the microphone or camera on or off for the connected sender and remember it for that sender.
    pub fn set_capture(&self, kind: &str, on: bool) -> bool {
        let p = &self.cfg.panel;
        let on = on && p.sender().is_some() && p.capture_available(kind);
        p.set_capture_enabled(kind, on);
        if let Some((id, _)) = p.sender() {
            if let Err(e) = self.store.lock().unwrap().set_setting(&format!("{kind}:{id}"), on.then_some("on")) { log::warn!("settings: {e}"); }
        }
        on
    }
    pub fn disconnect(&self, reason: &str) -> bool {
        match self.active.lock().unwrap().as_ref() { Some(a) => { a.fail(BYE, reason); true } None => false }
    }
    /// Receiving off: end the session, refuse new ones (`busy`) and withdraw the mDNS advertisement. On: undo.
    pub fn set_receiving(&self, on: bool) {
        self.cfg.panel.set_receiving_flag(on);
        if !on { self.disconnect("receiving turned off on the receiver"); }
        log::info!("receiving {}", if on { "on" } else { "off" });
    }
    /// Forget a paired sender (or all with None); a connected one is disconnected. Returns how many.
    pub fn forget(&self, id: Option<&str>) -> io::Result<usize> {
        let n = { let mut s = self.store.lock().unwrap(); match id { Some(i) => s.forget(i)? as usize, None => s.forget_all()? } };
        let cur = self.cfg.panel.sender().map(|s| s.0);
        if cur.is_some() && (id.is_none() || cur.as_deref() == id) { self.disconnect("pairing removed on the receiver"); }
        log::info!("forgot {n} paired sender(s) ({})", id.unwrap_or("all"));
        Ok(n)
    }
    pub fn record(&self, s: SessionSummary) { self.sessions.lock().unwrap().push(s); }
    /// The Thunderbolt link went away: end the session that came in over it, at once (§8).
    pub fn link_down(&self, iface: &str) {
        if let Some(a) = self.active.lock().unwrap().as_ref() {
            if a.iface.as_deref() == Some(iface) { a.fail("link_down", "Thunderbolt link lost"); }
        }
    }
}

struct Listeners {
    stop: Arc<AtomicBool>,
    threads: Vec<JoinHandle<()>>,
    ports: (u16, u16, u16),
    /// The bound files port, or None when it could not be bound.
    files_port: Option<u16>,
}

impl Listeners {
    fn stop(self) { self.stop.store(true, Ordering::SeqCst); for t in self.threads { let _ = t.join(); } }
}

fn bind(iface: Option<&str>, ip: IpAddr, port: u16, video: bool) -> io::Result<TcpListener> {
    let addr = SocketAddr::new(ip, port);
    let s = Socket::new(Domain::for_address(addr), Type::STREAM, Some(Protocol::TCP))?;
    s.set_reuse_address(true)?;
    if ip.is_ipv6() { s.set_only_v6(false)?; }
    if let Some(i) = iface { s.bind_device(Some(i.as_bytes()))?; } // SO_BINDTODEVICE: only this interface (PROTOCOL.md §1)
    if video { s.set_recv_buffer_size(8 << 20)?; }
    s.bind(&SockAddr::from(addr))?;
    s.listen(16)?;
    let l: TcpListener = s.into();
    l.set_nonblocking(true)?;
    Ok(l)
}

fn accept_loop(l: TcpListener, stop: Arc<AtomicBool>, mut on: impl FnMut(TcpStream) + Send + 'static) {
    while !stop.load(Ordering::Relaxed) {
        match l.accept() {
            Ok((s, _)) => { let _ = s.set_nonblocking(false); on(s) }
            Err(e) if e.kind() == io::ErrorKind::WouldBlock => thread::sleep(Duration::from_millis(20)),
            Err(e) => { log::warn!("accept: {e}"); thread::sleep(Duration::from_millis(200)); }
        }
    }
}

fn start_listeners(shared: &Arc<Shared>, iface: Option<String>, ip: IpAddr, ports: (u16, u16, u16)) -> io::Result<Listeners> {
    let (cl, vl, al) = (bind(iface.as_deref(), ip, ports.0, false)?, bind(iface.as_deref(), ip, ports.1, true)?, bind(iface.as_deref(), ip, ports.2, false)?);
    let actual = (cl.local_addr()?.port(), vl.local_addr()?.port(), al.local_addr()?.port());
    let stop = Arc::new(AtomicBool::new(false));
    let mut threads = Vec::new();
    let (s, st, i) = (shared.clone(), stop.clone(), iface.clone());
    threads.push(thread::spawn(move || accept_loop(cl, st, move |c| { let (s, i) = (s.clone(), i.clone()); thread::spawn(move || crate::session::handle_control(s, c, i)); })));
    let (s, st) = (shared.clone(), stop.clone());
    threads.push(thread::spawn(move || accept_loop(vl, st, move |c| { let s = s.clone(); thread::spawn(move || crate::video::handle_video(s, c)); })));
    let (s, st) = (shared.clone(), stop.clone());
    threads.push(thread::spawn(move || accept_loop(al, st, move |c| { let s = s.clone(); thread::spawn(move || crate::video::handle_audio(s, c)); })));
    // The files channel has its own port (§5.7, cfg.files_port); failing to
    // bind it (e.g. a second receiver on this machine) turns file exchange off here.
    let files_port = match bind(iface.as_deref(), ip, shared.cfg.files_port, false) {
        Ok(fl) => {
            let bound = fl.local_addr().map(|a| a.port()).unwrap_or(shared.cfg.files_port);
            let (s, st) = (shared.clone(), stop.clone());
            threads.push(thread::spawn(move || accept_loop(fl, st, move |c| {
                let (s, name) = (s.clone(), s.files.session().map(|x| x.name).unwrap_or_else(|| "peer".into()));
                thread::spawn(move || s.files.handle_inbound(c, name));
            })));
            Some(bound)
        }
        Err(e) => {
            log::warn!("files port {}: could not bind (file exchange off here): {e}", shared.cfg.files_port);
            None
        }
    };
    Ok(Listeners { stop, threads, ports: actual, files_port })
}

pub struct Receiver {
    pub shared: Arc<Shared>,
    pub ports: (u16, u16, u16),
    /// The files port that was bound (cfg.files_port, or the free one picked when it is 0).
    pub files_port: u16,
    stop: Arc<AtomicBool>,
    manager: Option<JoinHandle<()>>,
    fixed: Option<Listeners>,
    ctl_sock: Option<crate::ctlsock::Server>,
}

impl Receiver {
    pub fn start(cfg: Config, ui: Arc<dyn Ui>, backend: Arc<dyn Backend>) -> io::Result<Self> {
        let store = Store::open(&cfg.state_dir, &cfg.name)?;
        let files_host = if cfg.files {
            // --files-root wins; else the folder chosen in a panel (`files folder PATH`); else the desktop default.
            let chosen = store.setting("files_root").map(PathBuf::from);
            let root = cfg.files_root.clone().or(chosen).or_else(crate::files::default_root).unwrap_or_else(|| std::env::temp_dir().join("panelin5k-drop"));
            match crate::files::Host::start(root.clone()) {
                Ok(h) => { log::info!("file exchange on (drop folder {})", root.display()); Some(h) }
                Err(e) => { log::warn!("file exchange off: cannot watch {}: {e}", root.display()); None }
            }
        } else { None };
        let files = files_host.unwrap_or_else(|| crate::files::Host::disabled());
        let shared = Arc::new(Shared {
            cfg: cfg.clone(), store: Mutex::new(store), ui, backend, busy: AtomicBool::new(false), active: Mutex::new(None),
            pair_block_until: Mutex::new(None), advertiser: Mutex::new(None), sessions: Mutex::new(Vec::new()), pool: Arc::default(),
            hw: Arc::new(crate::controls::SystemHw::new(cfg.backlight.clone())),
            files,
        });
        cfg.panel.set_capture_available("mic", crate::capture::mic_available());
        cfg.panel.set_capture_available("camera", crate::capture::camera_device().is_some());
        let stop = Arc::new(AtomicBool::new(false));
        let weak = Arc::downgrade(&shared);
        cfg.panel.set_action_handler(move |a| if let Some(s) = weak.upgrade() {
            match a {
                crate::panel::Action::Disconnect => { s.disconnect("disconnected on the receiver"); }
                crate::panel::Action::ToggleMic => { let on = s.cfg.panel.capture_enabled("mic"); s.set_capture("mic", !on); }
                crate::panel::Action::ToggleCamera => { let on = s.cfg.panel.capture_enabled("camera"); s.set_capture("camera", !on); }
            }
        });
        let ctl_sock = cfg.control_socket.as_ref().and_then(|p| match crate::ctlsock::Server::start(p, shared.clone()) {
            Ok(s) => { log::info!("control socket {}", p.display()); Some(s) }
            Err(e) => { log::warn!("control socket {}: {e}", p.display()); None }
        });
        // Put the window on the workspace chosen in a control panel last time.
        if cfg.display_backend == "gl" {
            if let Some(ws) = shared.store.lock().unwrap().setting("workspace") {
                thread::spawn(move || { thread::sleep(Duration::from_millis(700)); if let Err(e) = crate::hypr::move_window(&ws) { log::info!("workspace {ws}: {e}"); } });
            }
        }
        let (manager, fixed, ports, files_port) = match cfg.listen.clone() {
            Listen::Addr(ip) => {
                let l = start_listeners(&shared, None, ip, cfg.ports)?;
                let (ports, fport) = (l.ports, l.files_port.unwrap_or(shared.cfg.files_port));
                (None, Some(l), ports, fport)
            }
            Listen::Thunderbolt => {
                let (s, st) = (shared.clone(), stop.clone());
                (Some(thread::spawn(move || link_manager(s, st))), None, cfg.ports, shared.cfg.files_port)
            }
        };
        Ok(Self { shared, ports, files_port, stop, manager, fixed, ctl_sock })
    }

    pub fn sessions(&self) -> Vec<SessionSummary> { self.shared.sessions.lock().unwrap().clone() }

    pub fn shutdown(mut self) {
        self.stop.store(true, Ordering::SeqCst);
        if let Some(a) = self.shared.active.lock().unwrap().as_ref() { a.fail("shutdown", "receiver stopping"); }
        if let Some(m) = self.manager.take() { let _ = m.join(); }
        if let Some(l) = self.fixed.take() { l.stop(); }
        if let Some(a) = self.shared.advertiser.lock().unwrap().take() { a.shutdown(); }
        if let Some(c) = self.ctl_sock.take() { c.stop(); }
    }
}

/// Follow `thunderbolt*` interfaces: a listener set per interface, mDNS on those only, teardown on carrier loss.
fn link_manager(shared: Arc<Shared>, stop: Arc<AtomicBool>) {
    let cfg = &shared.cfg;
    let mut sets: HashMap<String, Listeners> = HashMap::new();
    let mut had_carrier: HashMap<String, bool> = HashMap::new();
    if cfg.mdns {
        let id = shared.store.lock().unwrap().receiver_id();
        match Advertiser::new(&cfg.name, &id, cfg.canvas.0, cfg.canvas.1, cfg.hz, cfg.ports) {
            Ok(a) => *shared.advertiser.lock().unwrap() = Some(a),
            Err(e) => log::warn!("mDNS unavailable: {e}"),
        }
    }
    let mut last_adv: Vec<String> = Vec::new();
    let mut hint_tick = 0u32;
    let mut hinted = false;
    while !stop.load(Ordering::Relaxed) {
        let present = link::tb_interfaces();
        for i in &present {
            if !sets.contains_key(i) {
                match start_listeners(&shared, Some(i.clone()), IpAddr::V6(Ipv6Addr::UNSPECIFIED), cfg.ports) {
                    Ok(l) => { log::info!("listening on {i} ({:?})", l.ports); sets.insert(i.clone(), l); }
                    Err(e) => log::warn!("cannot listen on {i}: {e}"),
                }
            }
            let up = link::carrier(i);
            if had_carrier.insert(i.clone(), up) == Some(true) && !up { log::warn!("{i}: carrier lost"); shared.link_down(i); }
        }
        let gone: Vec<String> = sets.keys().filter(|k| !present.contains(k)).cloned().collect();
        for g in gone { shared.link_down(&g); if let Some(l) = sets.remove(&g) { l.stop(); } had_carrier.remove(&g); log::info!("{g}: interface gone"); }
        // Receiving off: not advertised (and new sessions are refused as busy).
        let on = cfg.panel.receiving();
        let adv: Vec<String> = present.iter().filter(|i| on && link::carrier(i)).cloned().collect();
        if adv != last_adv {
            if let Some(a) = shared.advertiser.lock().unwrap().as_mut() { a.set_interfaces(&adv); }
            last_adv = adv;
        }
        // warn (once) when the Mac came up as USB instead of Thunderbolt; checked about once a second.
        hint_tick += 1;
        if hint_tick % 10 == 0 {
            let h = link::link_hint();
            if h.is_some() != hinted { hinted = h.is_some(); if let Some(m) = h { log::warn!("{m}"); } else { log::info!("thunderbolt link is up"); } }
        }
        thread::sleep(Duration::from_millis(100));
    }
    for (_, l) in sets { l.stop(); }
}
