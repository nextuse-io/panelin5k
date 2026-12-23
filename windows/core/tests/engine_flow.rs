// SPDX-License-Identifier: GPL-3.0-only
//! The engine against an in-process fake receiver (same wire as the iMac), probe sessions (no capture, no display driver):
//! explicit connect with pairing (the code typed through the `pair` command), connected state, a lost connection that
//! the engine reconnects by itself with the stored key, and disconnect.
use panelin5k_windows::engine::{Engine, EngineConfig, RecvEntry, ScanResult};
use panelin5k_windows::link;
use panelin5k_windows::session::SessionOpts;
use panelin5k_protocol::channel::CHANNEL_HELLO_LEN;
use panelin5k_protocol::control::*;
use panelin5k_protocol::crypto::*;
use serde_json::Value;
use std::io::Read;
use std::net::{TcpListener, TcpStream};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::mpsc;
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};

const RID: &str = "11111111-2222-4333-8444-555555555555";

fn rx(s: &mut TcpStream) -> Option<Control> { link::recv(s).ok() }

/// One session as the receiver sees it; `sas_tx` gets the pairing code when pairing happens. Returns how it ended.
fn serve(ctl: &TcpListener, video: &TcpListener, psk_store: &Mutex<Option<[u8; 32]>>, sas_tx: &mpsc::Sender<String>, kill: &AtomicBool, sessions: &AtomicUsize) -> Option<()> {
    let (mut c, _) = ctl.accept().ok()?;
    let Control::Hello { sender_id, .. } = rx(&mut c)? else { return None };
    let sid = uuid_bytes(&sender_id)?;
    let rid = uuid_bytes(RID)?;
    let rnonce: [u8; 16] = link::random();
    let paired = psk_store.lock().unwrap().is_some();
    link::send(&mut c, &Control::HelloAck { proto: 1, receiver_id: RID.into(), name: "Test iMac".into(),
        display: Display { w: 5120, h: 2880, hz: 60, bits: 8, colorspace: "srgb".into(), ppi: 218 },
        caps: vec![], stripes: 1, max_inflight: 2, paired, receiver_nonce: b64_encode(&rnonce) }).ok()?;
    if !paired {
        let Control::PairBegin { sender_pub, sender_nonce } = rx(&mut c)? else { return None };
        let (spub, sn): ([u8; 32], [u8; 16]) = (b64_array(&sender_pub).ok()?, b64_array(&sender_nonce).ok()?);
        let (sk, pn): ([u8; 32], [u8; 16]) = (link::random(), link::random());
        let rpub = public_key(&sk);
        link::send(&mut c, &Control::PairOffer { receiver_pub: b64_encode(&rpub), pair_nonce: b64_encode(&pn) }).ok()?;
        let keys = PairKeys::derive(&x25519(&sk, &spub), &PairInputs { sender_id: &sid, receiver_id: &rid, sender_pub: &spub, receiver_pub: &rpub, sender_nonce: &sn, pair_nonce: &pn });
        sas_tx.send(keys.sas.clone()).ok()?;
        let Control::PairConfirm { mac } = rx(&mut c)? else { return None };
        assert!(ct_eq(&b64_array::<32>(&mac).ok()?, &keys.sender_confirm()));
        link::send(&mut c, &Control::PairDone { mac: b64_encode(&keys.receiver_confirm()) }).ok()?;
        *psk_store.lock().unwrap() = Some(keys.psk);
    }
    let psk = psk_store.lock().unwrap().unwrap();
    let Control::Auth { sender_nonce, mac } = rx(&mut c)? else { return None };
    let sn: [u8; 16] = b64_array(&sender_nonce).ok()?;
    assert!(ct_eq(&b64_array::<32>(&mac).ok()?, &auth_sender_mac(&psk, &rnonce, &sn)));
    link::send(&mut c, &Control::AuthOk { session_id: "07070707-0707-0707-0707-070707070707".into(), mac: b64_encode(&auth_receiver_mac(&psk, &rnonce, &sn)) }).ok()?;
    let (mut v, _) = video.accept().ok()?;
    let mut b = [0u8; CHANNEL_HELLO_LEN];
    v.read_exact(&mut b).ok()?;
    let Control::Start { .. } = rx(&mut c)? else { return None };
    link::send(&mut c, &Control::Started {}).ok()?;
    sessions.fetch_add(1, Ordering::SeqCst);
    c.set_read_timeout(Some(Duration::from_millis(50))).ok()?;
    loop {
        if kill.swap(false, Ordering::SeqCst) { return Some(()); } // the cable was pulled: drop everything without a word
        match link::recv(&mut c) {
            Ok(Control::Ping { t1 }) => { link::send(&mut c, &Control::Pong { t1, t2: 5, t3: 6 }).ok()?; }
            Ok(Control::Bye { .. }) => return Some(()),
            Ok(_) => {}
            Err(e) => { if e.to_string().contains("timed out") || e.to_string().contains("would block") || e.to_string().contains("os error 10060") { continue; } return Some(()); }
        }
    }
}

fn wait_for(eng: &Engine, what: &str, f: impl Fn(&Value) -> bool) -> Value {
    let end = Instant::now() + Duration::from_secs(20);
    loop {
        let st = eng.command_str("status");
        if f(&st) { return st; }
        assert!(Instant::now() < end, "timed out waiting for {what}; last status {st}");
        thread::sleep(Duration::from_millis(50));
    }
}

#[test]
fn pairing_connect_reconnect_and_disconnect() {
    let ctl = TcpListener::bind("127.0.0.1:0").unwrap();
    let video = TcpListener::bind("127.0.0.1:0").unwrap();
    let (cp, vp) = (ctl.local_addr().unwrap().port(), video.local_addr().unwrap().port());
    let (sas_tx, sas_rx) = mpsc::channel();
    let (kill, sessions) = (Arc::new(AtomicBool::new(false)), Arc::new(AtomicUsize::new(0)));
    let psk = Arc::new(Mutex::new(None));
    let (k2, s2, p2) = (kill.clone(), sessions.clone(), psk.clone());
    thread::spawn(move || loop { let _ = serve(&ctl, &video, &p2, &sas_tx, &k2, &s2); });

    let dir = std::env::temp_dir().join(format!("p5k-engine-flow-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    let events: Arc<Mutex<Vec<Value>>> = Arc::default();
    let e2 = events.clone();
    let mut cfg = EngineConfig::new(dir.clone(), "TEST-PC".into());
    cfg.session = SessionOpts { probe: true, quiet: true, ..Default::default() };
    cfg.scan_idle = Duration::from_millis(100);
    cfg.scanner = Arc::new(move || ScanResult { adapters: vec!["Test".into()], error: None, receivers: vec![RecvEntry {
        id: RID.into(), name: "Test iMac".into(), host: "127.0.0.1".into(), iface: None, control_port: cp, video_port: vp, audio_port: 0, w: 5120, h: 2880, hz: 60, busy: false }] });
    let eng = Engine::start(cfg, Arc::new(move |v| e2.lock().unwrap().push(v))).unwrap();

    // Not paired: auto-connect leaves it alone.
    wait_for(&eng, "receivers found", |_| !eng.snapshot()[1]["receivers"].as_array().unwrap().is_empty());
    thread::sleep(Duration::from_millis(400));
    assert_eq!(eng.command_str("status")["state"], "searching");

    // Explicit connect: pairing, the wrong code first, then the right one.
    assert_eq!(eng.command_str(&format!("connect {RID}"))["ok"], true);
    let st = wait_for(&eng, "pairing", |s| s["state"] == "pairing");
    assert_eq!(st["pairing"], "Test iMac");
    let sas = sas_rx.recv_timeout(Duration::from_secs(5)).unwrap();
    assert_eq!(eng.command_str(&format!("pair {sas}"))["ok"], true);
    let st = wait_for(&eng, "connected", |s| s["state"] == "connected");
    assert_eq!(st["receiver"]["name"], "Test iMac");
    assert_eq!(st["display"]["w"], 5120);
    assert_eq!(eng.command_str("peers")["peers"][0]["id"], RID);
    assert_eq!(sessions.load(Ordering::SeqCst), 1);

    // The connection is lost (cable pulled): the engine reconnects by itself, with the stored key (no new code).
    kill.store(true, Ordering::SeqCst);
    wait_for(&eng, "reconnect", |_| sessions.load(Ordering::SeqCst) == 2);
    wait_for(&eng, "connected again", |s| s["state"] == "connected");
    assert!(sas_rx.try_recv().is_err(), "no second pairing");

    // Disconnect: stays off (no reconnect).
    assert_eq!(eng.command_str("disconnect")["ok"], true);
    wait_for(&eng, "off", |s| s["state"] == "off");
    thread::sleep(Duration::from_millis(800));
    assert_eq!(eng.command_str("status")["state"], "off");
    assert_eq!(sessions.load(Ordering::SeqCst), 2);

    // Connect again by command: paired now, so no code.
    eng.command_str("connect");
    wait_for(&eng, "connected 3", |s| s["state"] == "connected");
    eng.shutdown();

    let ev = events.lock().unwrap();
    assert!(ev.iter().any(|e| e["event"] == "pairing" && e["state"] == "waiting"));
    assert!(ev.iter().any(|e| e["event"] == "pairing" && e["state"] == "ok"));
    let states: Vec<&str> = ev.iter().filter(|e| e["event"] == "state").filter_map(|e| e["state"].as_str()).collect();
    assert!(states.contains(&"pairing") && states.contains(&"connected") && states.contains(&"off"), "{states:?}");
    let _ = std::fs::remove_dir_all(&dir);
}
