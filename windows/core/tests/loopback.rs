// SPDX-License-Identifier: GPL-3.0-only
//! End-to-end handshake against an in-process fake receiver (the protocol is plain TCP, so this is
//! the same wire as the real iMac): pairing with the 6-digit code, then a second session with the
//! stored key (auth only), channels, start, ping/pong.
use panelin5k_windows::link::{self, Hello, Sas, Store, Target};
use panelin5k_protocol::channel::{ChannelHello, CHANNEL_HELLO_LEN};
use panelin5k_protocol::control::*;
use panelin5k_protocol::crypto::*;
use std::io::Read;
use std::net::{TcpListener, TcpStream};
use std::sync::{Arc, Mutex};
use std::thread;

const RID: &str = "11111111-2222-4333-8444-555555555555";

fn rx(s: &mut TcpStream) -> Control { link::recv(s).expect("receiver read") }

/// One session as the receiver sees it. Returns the SAS it computed when it had to pair.
fn serve(ctl: &TcpListener, video: &TcpListener, psk_store: &Mutex<Option<[u8; 32]>>) -> Option<String> {
    let (mut c, _) = ctl.accept().unwrap();
    let Control::Hello { sender_id, os, .. } = rx(&mut c) else { panic!("hello") };
    assert_eq!(os, "windows");
    let sid = uuid_bytes(&sender_id).unwrap();
    let rid = uuid_bytes(RID).unwrap();
    let rnonce: [u8; 16] = link::random();
    let paired = psk_store.lock().unwrap().is_some();
    link::send(&mut c, &Control::HelloAck {
        proto: 1, receiver_id: RID.into(), name: "Test iMac".into(),
        display: Display { w: 5120, h: 2880, hz: 60, bits: 8, colorspace: "srgb".into(), ppi: 218 },
        caps: vec![], stripes: 1, max_inflight: 2, paired, receiver_nonce: b64_encode(&rnonce) }).unwrap();
    let mut sas = None;
    if !paired {
        let Control::PairBegin { sender_pub, sender_nonce } = rx(&mut c) else { panic!("pair_begin") };
        let (spub, sn): ([u8; 32], [u8; 16]) = (b64_array(&sender_pub).unwrap(), b64_array(&sender_nonce).unwrap());
        let (sk, pn): ([u8; 32], [u8; 16]) = (link::random(), link::random());
        let rpub = public_key(&sk);
        link::send(&mut c, &Control::PairOffer { receiver_pub: b64_encode(&rpub), pair_nonce: b64_encode(&pn) }).unwrap();
        let keys = PairKeys::derive(&x25519(&sk, &spub), &PairInputs {
            sender_id: &sid, receiver_id: &rid, sender_pub: &spub, receiver_pub: &rpub, sender_nonce: &sn, pair_nonce: &pn });
        let Control::PairConfirm { mac } = rx(&mut c) else { panic!("pair_confirm") };
        assert!(ct_eq(&b64_array::<32>(&mac).unwrap(), &keys.sender_confirm()));
        link::send(&mut c, &Control::PairDone { mac: b64_encode(&keys.receiver_confirm()) }).unwrap();
        *psk_store.lock().unwrap() = Some(keys.psk);
        sas = Some(keys.sas);
    }
    let psk = psk_store.lock().unwrap().unwrap();
    let Control::Auth { sender_nonce, mac } = rx(&mut c) else { panic!("auth") };
    let sn: [u8; 16] = b64_array(&sender_nonce).unwrap();
    assert!(ct_eq(&b64_array::<32>(&mac).unwrap(), &auth_sender_mac(&psk, &rnonce, &sn)));
    let session_id = [7u8; 16];
    let sid_str = "07070707-0707-0707-0707-070707070707";
    assert_eq!(uuid_bytes(sid_str).unwrap(), session_id);
    link::send(&mut c, &Control::AuthOk { session_id: sid_str.into(), mac: b64_encode(&auth_receiver_mac(&psk, &rnonce, &sn)) }).unwrap();
    // channels, then start
    let key = session_key(&psk, &rnonce, &sn);
    let (mut v, _) = video.accept().unwrap();
    let mut b = [0u8; CHANNEL_HELLO_LEN];
    v.read_exact(&mut b).unwrap();
    let h = ChannelHello::decode(&b).unwrap();
    assert_eq!(h.session_id, session_id);
    assert_eq!(h.token, video_token(&key, 0));
    let Control::Start { w, h, hz } = rx(&mut c) else { panic!("start") };
    assert_eq!((w, h, hz), (5120, 2880, 60));
    link::send(&mut c, &Control::Started {}).unwrap();
    let Control::Ping { t1 } = rx(&mut c) else { panic!("ping") };
    link::send(&mut c, &Control::Pong { t1, t2: 5, t3: 6 }).unwrap();
    sas
}

#[test]
fn pairs_then_reconnects_with_the_stored_key() {
    let ctl = TcpListener::bind("127.0.0.1:0").unwrap();
    let video = TcpListener::bind("127.0.0.1:0").unwrap();
    let target = Target { host: "127.0.0.1".into(), iface: None,
        control_port: ctl.local_addr().unwrap().port(), video_port: video.local_addr().unwrap().port(), audio_port: 0 };
    let dir = std::env::temp_dir().join(format!("panelin5k-windows-test-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    let mut store = Store::open(&dir).unwrap();
    let psk = Arc::new(Mutex::new(None));

    // Session 1: pairing. The "user" types back the sender's own code.
    let p = psk.clone();
    let srv = thread::spawn(move || { let s = serve(&ctl, &video, &p); (s, ctl, video) });
    let typed = Arc::new(Mutex::new(String::new()));
    let t = typed.clone();
    let hello = Hello { name: "Test PC".into(), max_stripes: 1, pair: false, files: false, files_only: false,
        sas: Sas::Check(Box::new(move |mine, _| { *t.lock().unwrap() = mine.to_string(); true })) };
    let a = link::handshake(&target, &hello, &mut store).expect("handshake with pairing");
    assert_eq!((a.display.w, a.display.h, a.display.hz), (5120, 2880, 60));
    let mut s = link::start(a, &target, false).expect("start");
    link::send(&mut s.control, &Control::Ping { t1: 1 }).unwrap();
    assert!(matches!(link::recv(&mut s.control).unwrap(), Control::Pong { t1: 1, .. }));
    let (sas, ctl, video) = srv.join().unwrap();
    assert_eq!(sas.as_deref(), Some(typed.lock().unwrap().as_str()), "both sides derive the same 6 digits");
    assert_eq!(store.peers().len(), 1);

    // Session 2: no pairing, the key from the DPAPI store (re-opened from disk) authenticates.
    let mut store = Store::open(&dir).unwrap();
    assert_eq!(store.peers().len(), 1, "pairing key survived a reopen");
    let p = psk.clone();
    let srv = thread::spawn(move || serve(&ctl, &video, &p));
    let hello = Hello { name: "Test PC".into(), max_stripes: 1, pair: false, files: false, files_only: false, sas: Sas::Fixed("unused".into()) };
    let a = link::handshake(&target, &hello, &mut store).expect("handshake with stored key");
    let mut s = link::start(a, &target, false).expect("start");
    link::send(&mut s.control, &Control::Ping { t1: 2 }).unwrap();
    assert!(matches!(link::recv(&mut s.control).unwrap(), Control::Pong { t1: 2, .. }));
    assert_eq!(srv.join().unwrap(), None);
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn wrong_code_cancels_pairing() {
    let ctl = TcpListener::bind("127.0.0.1:0").unwrap();
    let target = Target { host: "127.0.0.1".into(), iface: None, control_port: ctl.local_addr().unwrap().port(), video_port: 1, audio_port: 1 };
    let dir = std::env::temp_dir().join(format!("panelin5k-windows-test-wrong-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    let mut store = Store::open(&dir).unwrap();
    let srv = thread::spawn(move || {
        let (mut c, _) = ctl.accept().unwrap();
        let Control::Hello { .. } = rx(&mut c) else { panic!() };
        link::send(&mut c, &Control::HelloAck { proto: 1, receiver_id: RID.into(), name: "Test iMac".into(),
            display: Display { w: 5120, h: 2880, hz: 60, bits: 8, colorspace: "srgb".into(), ppi: 218 },
            caps: vec![], stripes: 1, max_inflight: 2, paired: false, receiver_nonce: b64_encode(&[0u8; 16]) }).unwrap();
        let Control::PairBegin { .. } = rx(&mut c) else { panic!() };
        let sk: [u8; 32] = link::random();
        link::send(&mut c, &Control::PairOffer { receiver_pub: b64_encode(&public_key(&sk)), pair_nonce: b64_encode(&[1u8; 16]) }).unwrap();
        assert!(matches!(rx(&mut c), Control::PairCancel {}));
    });
    let hello = Hello { name: "Test PC".into(), max_stripes: 1, pair: false, files: false, files_only: false, sas: Sas::Fixed("000000x".into()) };
    let e = link::handshake(&target, &hello, &mut store).err().expect("must fail").to_string();
    assert!(e.contains("does not match"), "{e}");
    srv.join().unwrap();
    assert!(store.peers().is_empty());
    let _ = std::fs::remove_dir_all(&dir);
}
