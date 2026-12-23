// SPDX-License-Identifier: GPL-3.0-only
//! File exchange through the engine against an in-process fake receiver that runs the files crate's own `Node` (the receiver
//! side of the exchange): a file dropped on the PC arrives in the receiver's folder and the other way round, in a normal
//! session and in a files-only session (no start, no video). Ports are free ones, not the protocol's.
use panelin5k_windows::engine::settings::Settings;
use panelin5k_windows::engine::{Engine, EngineConfig, RecvEntry, ScanResult};
use panelin5k_windows::files::{FilesHook, Ports};
use panelin5k_windows::link::{self, Store};
use panelin5k_windows::session::SessionOpts;
use panelin5k_files::{Creds, Link, Node};
use panelin5k_protocol::control::*;
use panelin5k_protocol::crypto::*;
use serde_json::Value;
use std::net::{SocketAddr, TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};

const RID: &str = "11111111-2222-4333-8444-555555555555";
const SID: &str = "07070707-0707-0707-0707-070707070707";
const PSK: [u8; 32] = [7u8; 32];

struct Fake {
    creds: Mutex<Option<Creds>>,
}
impl Link for Fake {
    fn session(&self) -> Option<Creds> { self.creds.lock().unwrap().clone() }
}

#[derive(Default)]
struct Seen {
    /// (caps, files_only) of every hello.
    hellos: Mutex<Vec<(Vec<String>, bool)>>,
    started: AtomicUsize,
    byes: AtomicUsize,
    silent_drops: AtomicUsize,
}

fn rx(s: &mut TcpStream) -> Option<Control> { link::recv(s).ok() }

fn serve(ctl: &TcpListener, video: &TcpListener, fake: &Fake, sender_files_port: u16, seen: &Seen) -> Option<()> {
    let (mut c, _) = ctl.accept().ok()?;
    let Control::Hello { caps, files_only, .. } = rx(&mut c)? else { return None };
    seen.hellos.lock().unwrap().push((caps.clone(), files_only));
    let rnonce: [u8; 16] = link::random();
    link::send(&mut c, &Control::HelloAck { proto: 1, receiver_id: RID.into(), name: "Test iMac".into(),
        display: Display { w: 5120, h: 2880, hz: 60, bits: 8, colorspace: "srgb".into(), ppi: 218 },
        caps: vec!["files".into()], stripes: 1, max_inflight: 2, paired: true, receiver_nonce: b64_encode(&rnonce) }).ok()?;
    let Control::Auth { sender_nonce, mac } = rx(&mut c)? else { return None };
    let sn: [u8; 16] = b64_array(&sender_nonce).ok()?;
    assert!(ct_eq(&b64_array::<32>(&mac).ok()?, &auth_sender_mac(&PSK, &rnonce, &sn)));
    link::send(&mut c, &Control::AuthOk { session_id: SID.into(), mac: b64_encode(&auth_receiver_mac(&PSK, &rnonce, &sn)) }).ok()?;
    // The receiver's files node can push to the sender from now on.
    *fake.creds.lock().unwrap() = Some(Creds { session_id: uuid_bytes(SID)?, key: session_key(&PSK, &rnonce, &sn),
        peer: SocketAddr::from(([127, 0, 0, 1], sender_files_port)), iface: None });
    let mut _video = None;
    if !files_only {
        let (v, _) = video.accept().ok()?;
        _video = Some(v);
        let Control::Start { .. } = rx(&mut c)? else { return None };
        link::send(&mut c, &Control::Started {}).ok()?;
        seen.started.fetch_add(1, Ordering::SeqCst);
    }
    c.set_read_timeout(Some(Duration::from_millis(50))).ok()?;
    let mut last_rx = Instant::now();
    let end = loop {
        // like the real receiver: a session without traffic for 3 s is dead
        if last_rx.elapsed() > Duration::from_secs(3) { seen.silent_drops.fetch_add(1, Ordering::SeqCst); break Some(()) }
        let r = link::recv(&mut c);
        if r.is_ok() { last_rx = Instant::now(); }
        match r {
            Ok(Control::Ping { t1 }) => { link::send(&mut c, &Control::Pong { t1, t2: 5, t3: 6 }).ok()?; }
            Ok(Control::Bye { .. }) => { seen.byes.fetch_add(1, Ordering::SeqCst); break Some(()) }
            Ok(_) => {}
            Err(e) => { let s = e.to_string(); if s.contains("timed out") || s.contains("would block") || s.contains("os error 10060") { continue; } break Some(()) }
        }
    };
    *fake.creds.lock().unwrap() = None;
    end
}

fn free_port() -> u16 { TcpListener::bind("127.0.0.1:0").unwrap().local_addr().unwrap().port() }

fn until(what: &str, f: impl Fn() -> bool) {
    let end = Instant::now() + Duration::from_secs(20);
    while !f() {
        assert!(Instant::now() < end, "timed out waiting for {what}");
        thread::sleep(Duration::from_millis(30));
    }
}

fn event_kinds(events: &Mutex<Vec<Value>>, kind: &str) -> Vec<Value> {
    events.lock().unwrap().iter().filter(|e| e["event"] == "files" && e["kind"] == kind).cloned().collect()
}

struct Rig {
    eng: Engine,
    events: Arc<Mutex<Vec<Value>>>,
    pc_drop: PathBuf,
    rx_drop: PathBuf,
    seen: Arc<Seen>,
    /// Connections the PC made to the receiver's files listener.
    rx_conns: Arc<AtomicUsize>,
    _dir: PathBuf,
}

fn rig(name: &str) -> Rig {
    let base = std::env::temp_dir().join(format!("p5k-files-flow-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&base);
    let (dir, pc_drop, rx_drop) = (base.join("app"), base.join("pc-drop"), base.join("rx-drop"));
    std::fs::create_dir_all(&dir).unwrap();
    Store::open(&dir).unwrap().set_psk(RID, "iMac", &PSK).unwrap();
    let mut st = Settings::default();
    st.files_folder = Some(pc_drop.display().to_string());
    st.auto_connect = false; // the tests connect explicitly, in the mode they want
    st.save(&dir).unwrap();

    let ctl = TcpListener::bind("127.0.0.1:0").unwrap();
    let video = TcpListener::bind("127.0.0.1:0").unwrap();
    let (cp, vp) = (ctl.local_addr().unwrap().port(), video.local_addr().unwrap().port());
    let (sender_port, rx_files_listener) = (free_port(), TcpListener::bind("127.0.0.1:0").unwrap());
    let rx_port = rx_files_listener.local_addr().unwrap().port();

    // The receiver's file side: the files crate's node on its drop folder, listening for the sender's pushes.
    let fake = Arc::new(Fake { creds: Mutex::new(None) });
    let rx_conns = Arc::new(AtomicUsize::new(0));
    let node = Arc::new(Node::start(rx_drop.clone(), fake.clone(), Arc::new(|_| {}), Duration::from_millis(30)).unwrap());
    node.set_send_limit(3_000_000); // slow enough that the 6 MB file reports progress
    {
        let node = node.clone();
        let c = rx_conns.clone();
        thread::spawn(move || loop {
            if let Ok((s, _)) = rx_files_listener.accept() { c.fetch_add(1, Ordering::SeqCst); let n = node.clone(); thread::spawn(move || n.handle_inbound(s, "TEST-PC".into())); }
        });
    }
    let seen = Arc::new(Seen::default());
    { let (f, s) = (fake.clone(), seen.clone()); thread::spawn(move || loop { let _ = serve(&ctl, &video, &f, sender_port, &s); }); }

    let events: Arc<Mutex<Vec<Value>>> = Arc::default();
    let sink: panelin5k_windows::engine::Sink = { let e = events.clone(); Arc::new(move |v| e.lock().unwrap().push(v)) };
    let mut cfg = EngineConfig::new(dir.clone(), "TEST-PC".into());
    cfg.session = SessionOpts { probe: true, quiet: true, ..Default::default() };
    cfg.scan_idle = Duration::from_millis(100);
    cfg.hooks.session.push(FilesHook::with_ports(dir.clone(), sink.clone(), Ports { local: sender_port, peer: rx_port }));
    cfg.scanner = Arc::new(move || ScanResult { adapters: vec!["Test".into()], error: None, receivers: vec![RecvEntry {
        id: RID.into(), name: "Test iMac".into(), host: "127.0.0.1".into(), iface: None, control_port: cp, video_port: vp, audio_port: 0, w: 5120, h: 2880, hz: 60, busy: false }] });
    let eng = Engine::start(cfg, sink).unwrap();
    until("the receiver in the list", || !eng.snapshot()[1]["receivers"].as_array().unwrap().is_empty());
    Rig { eng, events, pc_drop, rx_drop, seen, rx_conns, _dir: base }
}

fn write(p: &Path, bytes: usize, fill: u8) -> Vec<u8> {
    std::fs::create_dir_all(p.parent().unwrap()).unwrap();
    let data: Vec<u8> = (0..bytes).map(|i| (i % 251) as u8 ^ fill).collect();
    std::fs::write(p, &data).unwrap();
    data
}

fn exchange_both_ways(r: &Rig) {
    // PC -> receiver
    let a = write(&r.pc_drop.join("notes").join("a.bin"), 700_000, 1);
    until("the file at the receiver", || std::fs::read(r.rx_drop.join("notes").join("a.bin")).is_ok_and(|d| d == a));
    until("the sent event", || !event_kinds(&r.events, "sent").is_empty());
    assert_eq!(event_kinds(&r.events, "sent")[0]["name"], "notes/a.bin");
    // receiver -> PC (big enough, and rate limited, to report progress)
    let b = write(&r.rx_drop.join("b.bin"), 6_000_000, 2);
    until("the file on the PC", || std::fs::read(r.pc_drop.join("b.bin")).is_ok_and(|d| d == b));
    until("the received event", || !event_kinds(&r.events, "received").is_empty());
    let got = &event_kinds(&r.events, "received")[0];
    assert_eq!((got["name"].as_str(), got["peer"].as_str()), (Some("b.bin"), Some("Test iMac")));
    let prog = event_kinds(&r.events, "progress");
    assert!(prog.iter().any(|p| p["incoming"] == true && p["total"] == 6_000_000 && p["done"].as_u64().unwrap() < 6_000_000), "progress while receiving: {prog:?}");
    assert!(!r.pc_drop.join("b.bin").with_file_name(".b.bin.panelin5k-partial").exists(), "no partial file left");
    // not bounced back
    thread::sleep(Duration::from_millis(600));
    assert!(!r.rx_drop.join("notes").join("b.bin").exists());
    assert_eq!(event_kinds(&r.events, "sent").len(), 1, "the received file is not sent back");
}

#[test]
fn files_go_both_ways_in_a_session() {
    let r = rig("session");
    assert_eq!(r.eng.command_str(&format!("connect {RID}"))["ok"], true);
    until("connected", || r.eng.command_str("status")["state"] == "connected");
    let st = r.eng.command_str("status");
    assert_eq!(st["files_only"], false);
    until("the files session", || event_kinds(&r.events, "session").iter().any(|e| e["active"] == true));
    let s = &event_kinds(&r.events, "session")[0];
    assert_eq!(s["folder"], r.pc_drop.display().to_string());
    assert_eq!(s["listening"], true);
    {
        let h = r.seen.hellos.lock().unwrap();
        assert!(h[0].0.contains(&"files".to_string()) && !h[0].1, "files offered, not files-only: {h:?}");
    }
    exchange_both_ways(&r);
    r.eng.command_str("disconnect");
    until("session end", || event_kinds(&r.events, "session").iter().any(|e| e["active"] == false));
    r.eng.shutdown();
}

#[test]
fn files_only_session_has_no_screen() {
    let r = rig("only");
    // A full session is running; asking for files only ends it and starts the other kind.
    r.eng.command_str(&format!("connect {RID}"));
    until("a full session", || { let s = r.eng.command_str("status"); s["state"] == "connected" && !s["display"].is_null() });
    assert_eq!(r.eng.command_str(&format!("connect {RID} files"))["ok"], true);
    until("the files-only session", || { let s = r.eng.command_str("status"); s["state"] == "connected" && s["display"].is_null() });
    let st = r.eng.command_str("status");
    assert_eq!(st["files_only"], true);
    assert!(st["display"].is_null(), "no display in a files-only session: {st}");
    until("the files session", || event_kinds(&r.events, "session").iter().any(|e| e["active"] == true && e["files_only"] == true));
    exchange_both_ways(&r);
    assert_eq!(r.seen.started.load(Ordering::SeqCst), 1, "only the first (full) session sent start");
    thread::sleep(Duration::from_millis(3500)); // longer than the receiver's silence limit: the session must still be there
    assert_eq!(r.seen.silent_drops.load(Ordering::SeqCst), 0, "the sender keeps the control connection alive");
    assert_eq!(r.eng.command_str("status")["state"], "connected");
    assert!(r.seen.hellos.lock().unwrap().last().unwrap().1, "hello says files_only");
    assert_eq!(r.eng.command_str("disconnect")["ok"], true);
    until("off", || r.eng.command_str("status")["state"] == "off");
    until("bye at the receiver for both sessions", || r.seen.byes.load(Ordering::SeqCst) == 2);
    assert_eq!(r.eng.command_str("status")["files_only"], false, "the next connect is a full session again");
    r.eng.shutdown();
}

#[test]
fn files_off_does_not_offer_the_capability() {
    let r = rig("off");
    assert_eq!(r.eng.command_str("files off")["files"], false);
    r.eng.command_str(&format!("connect {RID}"));
    until("connected", || r.eng.command_str("status")["state"] == "connected");
    assert!(!r.seen.hellos.lock().unwrap()[0].0.contains(&"files".to_string()));
    write(&r.pc_drop.join("x.txt"), 100, 3);
    thread::sleep(Duration::from_millis(500));
    assert!(!r.rx_drop.join("x.txt").exists());
    assert!(event_kinds(&r.events, "session").is_empty());
    r.eng.shutdown();
}

#[test]
fn folder_command_validates_and_persists() {
    let r = rig("folder");
    let bad = r.eng.command_str("files folder C:\\");
    assert_eq!(bad["ok"], false, "{bad}");
    assert_eq!(r.eng.command_str("files folder relative\\dir")["ok"], false);
    let target = r.pc_drop.parent().unwrap().join("Other Drop");
    let ok = r.eng.command_str(&format!("files folder {}", target.display()));
    assert_eq!(ok["ok"], true, "{ok}");
    assert_eq!(ok["root"], target.display().to_string());
    let (st, _) = Settings::load(&r._dir.join("app"));
    assert_eq!(st.files_folder, Some(target.display().to_string()));
    let back = r.eng.command_str("files folder default");
    assert!(back["folder"].is_null(), "{back}");
    assert!(back["root"].as_str().unwrap_or("").ends_with("Panelin5K Drop"), "{back}");
    r.eng.shutdown();
}

/// A file that arrived must not go back, also not after a reconnect (a new session starts a new files side) or an app
/// restart: the live test of 2026-12-22 saw the PC send `test-from-imac.txt` back, and the iMac stored a copy.
#[test]
fn received_file_is_not_offered_back_by_the_next_session() {
    let r = rig("bounce");
    r.eng.command_str(&format!("connect {RID}"));
    until("connected", || r.eng.command_str("status")["state"] == "connected");
    until("the files session", || event_kinds(&r.events, "session").iter().any(|e| e["active"] == true));
    let b = write(&r.rx_drop.join("from-imac.txt"), 2_000, 5);
    until("the file on the PC", || std::fs::read(r.pc_drop.join("from-imac.txt")).is_ok_and(|d| d == b));
    until("the received event", || !event_kinds(&r.events, "received").is_empty());
    thread::sleep(Duration::from_millis(800));
    assert_eq!(r.rx_conns.load(Ordering::SeqCst), 0, "sent back within the session");
    // The session ends and a new one starts (the automatic reconnect of the live test).
    r.eng.command_str("disconnect");
    until("session end", || event_kinds(&r.events, "session").iter().any(|e| e["active"] == false));
    r.eng.command_str(&format!("connect {RID}"));
    until("the second files session", || event_kinds(&r.events, "session").iter().filter(|e| e["active"] == true).count() == 2);
    thread::sleep(Duration::from_millis(2000));
    assert_eq!(r.rx_conns.load(Ordering::SeqCst), 0, "the new session offered the received file back");
    let copies: Vec<_> = std::fs::read_dir(&r.rx_drop).unwrap().flatten().map(|e| e.file_name().to_string_lossy().to_string()).collect();
    assert_eq!(copies, ["from-imac.txt"], "no copy of it appeared on the receiver");
    assert!(event_kinds(&r.events, "sent").is_empty());
    r.eng.shutdown();
}
