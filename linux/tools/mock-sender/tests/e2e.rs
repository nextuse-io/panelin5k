// SPDX-License-Identifier: GPL-3.0-only
//! End-to-end: the mock sender against an in-test receiver stub that implements the receiver side of
//! PROTOCOL.md (handshake, pairing, auth, channel hellos, stripe reassembly, strict in-order apply, feedback).
use mock_sender::session::{recv, send};
use mock_sender::{run, Config, Mode};
use panelin5k_files::{Creds, Link, Node};
use panelin5k_protocol::channel::*;
use panelin5k_protocol::control::*;
use panelin5k_protocol::crypto::*;
use panelin5k_protocol::frame::*;
use std::collections::BTreeMap;
use std::io::Read;
use std::net::{SocketAddr, TcpListener};
use std::sync::mpsc;
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};

const RID: &str = "aaaaaaaa-bbbb-cccc-dddd-eeeeeeeeeeee";
const STRIPES: usize = 2;

#[derive(Default)]
struct Seen { applied: Vec<u64>, first_full: bool, parts: u64, rect_bytes: u64, bgra_rects: u64, nv12_rects: u64, audio_packets: u64, errors: Vec<String> }

struct Stub { ctl: u16, vid: u16, aud: u16, seen: Arc<Mutex<Seen>>, psk: Arc<Mutex<Option<[u8; 32]>>>, files: Arc<Mutex<Option<([u8; 16], [u8; 32])>>> }

fn now() -> u64 { mock_sender::clock::now_ns() }

fn start_stub(psk: Arc<Mutex<Option<[u8; 32]>>>, bad_auth_mac: bool) -> Stub {
    let (cl, vl, al) = (TcpListener::bind("127.0.0.1:0").unwrap(), TcpListener::bind("127.0.0.1:0").unwrap(), TcpListener::bind("127.0.0.1:0").unwrap());
    let (ctl, vid, aud) = (cl.local_addr().unwrap().port(), vl.local_addr().unwrap().port(), al.local_addr().unwrap().port());
    let seen = Arc::new(Mutex::new(Seen::default()));
    let files = Arc::new(Mutex::new(None));
    let (s2, psk2, f2) = (seen.clone(), psk.clone(), files.clone());
    thread::spawn(move || {
        let (mut c, _) = cl.accept().unwrap();
        let Control::Hello { sender_id, max_stripes, files_only, .. } = recv(&mut c).unwrap() else { panic!("hello") };
        assert!(max_stripes as usize >= STRIPES);
        let receiver_nonce: [u8; 16] = [7; 16];
        let paired = psk2.lock().unwrap().is_some();
        send(&mut c, &Control::HelloAck { proto: 1, receiver_id: RID.into(), name: "stub".into(),
            display: Display { w: 5120, h: 2880, hz: 60, bits: 8, colorspace: "display-p3".into(), ppi: 218 },
            caps: vec!["nv12".into(), "bgra".into()], stripes: STRIPES as u32, max_inflight: 2, paired, receiver_nonce: b64_encode(&receiver_nonce) }).unwrap();
        let mut m = recv(&mut c).unwrap();
        if let Control::PairBegin { sender_pub, sender_nonce } = m {
            let (rpriv, pn): ([u8; 32], [u8; 16]) = ([9; 32], [5; 16]);
            let rpub = public_key(&rpriv);
            send(&mut c, &Control::PairOffer { receiver_pub: b64_encode(&rpub), pair_nonce: b64_encode(&pn) }).unwrap();
            let (spub, sn): ([u8; 32], [u8; 16]) = (b64_array(&sender_pub).unwrap(), b64_array(&sender_nonce).unwrap());
            let keys = PairKeys::derive(&x25519(&rpriv, &spub), &PairInputs {
                sender_id: &uuid_bytes(&sender_id).unwrap(), receiver_id: &uuid_bytes(RID).unwrap(),
                sender_pub: &spub, receiver_pub: &rpub, sender_nonce: &sn, pair_nonce: &pn });
            let Control::PairConfirm { mac } = recv(&mut c).unwrap() else { panic!("pair_confirm") };
            assert!(ct_eq(&b64_array::<32>(&mac).unwrap(), &keys.sender_confirm()), "sender confirm MAC");
            send(&mut c, &Control::PairDone { mac: b64_encode(&keys.receiver_confirm()) }).unwrap();
            *psk2.lock().unwrap() = Some(keys.psk);
            m = recv(&mut c).unwrap();
        }
        let psk = psk2.lock().unwrap().unwrap();
        let Control::Auth { sender_nonce, mac } = m else { panic!("auth") };
        let sn: [u8; 16] = b64_array(&sender_nonce).unwrap();
        assert!(ct_eq(&b64_array::<32>(&mac).unwrap(), &auth_sender_mac(&psk, &receiver_nonce, &sn)), "auth MAC");
        let session: [u8; 16] = [3; 16];
        let mut okmac = auth_receiver_mac(&psk, &receiver_nonce, &sn);
        if bad_auth_mac { okmac[0] ^= 1; }
        send(&mut c, &Control::AuthOk { session_id: "03030303-0303-0303-0303-030303030303".into(), mac: b64_encode(&okmac) }).unwrap();
        if bad_auth_mac { return; }
        let key = session_key(&psk, &receiver_nonce, &sn);
        *f2.lock().unwrap() = Some((session, key)); // for the file-exchange engine on the "receiver" side

        // channels; a files-only session never opens them and never sees `start`
        let ctl_w = Arc::new(Mutex::new(c.try_clone().unwrap()));
        if !files_only {
        let (ptx, prx) = mpsc::channel::<(FrameHeader, Vec<u8>)>();
        for _ in 0..STRIPES {
            let (mut v, _) = vl.accept().unwrap();
            let mut h = [0u8; CHANNEL_HELLO_LEN];
            v.read_exact(&mut h).unwrap();
            let ch = ChannelHello::decode(&h).unwrap();
            assert_eq!(ch.channel, ChannelKind::Video);
            assert_eq!(ch.session_id, session);
            assert_eq!(ch.stripe_count as usize, STRIPES);
            assert!(ct_eq(&ch.token, &video_token(&key, ch.stripe_index)), "video token");
            let (tx, s3) = (ptx.clone(), s2.clone());
            thread::spawn(move || loop {
                let mut hb = [0u8; FRAME_HEADER_LEN];
                if v.read_exact(&mut hb).is_err() { return; }
                let h = match FrameHeader::decode(&hb) { Ok(h) => h, Err(e) => { s3.lock().unwrap().errors.push(e.to_string()); return; } };
                let mut p = vec![0u8; h.payload_len as usize];
                if v.read_exact(&mut p).is_err() { return; }
                if tx.send((h, p)).is_err() { return; }
            });
        }
        if let Ok((mut a, _)) = { al.set_nonblocking(false).unwrap(); al.accept() } {
            let mut h = [0u8; CHANNEL_HELLO_LEN];
            a.read_exact(&mut h).unwrap();
            let ch = ChannelHello::decode(&h).unwrap();
            assert_eq!(ch.channel, ChannelKind::Audio);
            assert!(ct_eq(&ch.token, &audio_token(&key)), "audio token");
            let s3 = s2.clone();
            thread::spawn(move || loop {
                let mut hb = [0u8; panelin5k_protocol::audio::AUDIO_HEADER_LEN];
                if a.read_exact(&mut hb).is_err() { return; }
                let h = match panelin5k_protocol::audio::AudioHeader::decode(&hb) { Ok(h) => h, Err(e) => { s3.lock().unwrap().errors.push(e.to_string()); return; } };
                let mut p = vec![0u8; h.payload_len as usize];
                if a.read_exact(&mut p).is_err() { return; }
                s3.lock().unwrap().audio_packets += 1;
            });
        }
        let Control::Start { w, h, hz } = recv(&mut c).unwrap() else { panic!("start") };
        assert_eq!((w, h, hz), (5120, 2880, 60));
        send(&mut c, &Control::Started {}).unwrap();

        // assembler: strict in-order apply; frames complete when all parts arrived
        let (cw, s4) = (ctl_w.clone(), s2.clone());
        thread::spawn(move || {
            let mut pending: BTreeMap<u64, Vec<(FrameHeader, Vec<u8>)>> = BTreeMap::new();
            let mut next = 1u64;
            while let Ok((h, p)) = prx.recv() {
                let seq = h.seq;
                pending.entry(seq).or_default().push((h, p));
                loop {
                    let Some(parts) = pending.get(&next) else { break };
                    if parts.len() < parts[0].0.part_count as usize { break; }
                    let parts = pending.remove(&next).unwrap();
                    let rx_ns = now();
                    let mut s = s4.lock().unwrap();
                    let mut idx: Vec<u16> = parts.iter().map(|(h, _)| h.part_index).collect();
                    idx.sort();
                    if idx != (0..parts[0].0.part_count).collect::<Vec<_>>() { s.errors.push(format!("seq {next}: missing/duplicate parts {idx:?}")); }
                    if next == 1 && parts[0].0.flags & FLAG_FULL != 0 { s.first_full = true; }
                    let mut full_area = 0u64;
                    for (h, p) in &parts {
                        s.parts += 1;
                        match parse_rects(h, p) {
                            Ok(rs) => for (d, data) in rs {
                                s.rect_bytes += data.len() as u64;
                                match d.format { PixelFormat::Nv12 => { s.nv12_rects += 1; full_area += d.w as u64 * d.h as u64 } PixelFormat::Bgra8 => s.bgra_rects += 1, _ => {} }
                            },
                            Err(e) => s.errors.push(format!("seq {next}: {e}")),
                        }
                    }
                    if parts[0].0.flags & FLAG_FULL != 0 && full_area != 5120 * 2880 { s.errors.push(format!("seq {next}: FULL frame covers {full_area} px")); }
                    s.applied.push(next);
                    drop(s);
                    let applied_ns = now();
                    let mut w = cw.lock().unwrap();
                    let _ = send(&mut w, &Control::FrameApplied { seq: next, rx_ns, applied_ns });
                    let _ = send(&mut w, &Control::FramePresented { seq: next, present_ns: now() + 8_000_000 });
                    next += 1;
                }
            }
        });
        }
        // control loop
        loop {
            match recv(&mut c) {
                Ok(Control::Ping { t1 }) => { let t2 = now(); let mut w = ctl_w.lock().unwrap(); let _ = send(&mut w, &Control::Pong { t1, t2, t3: now() }); }
                Ok(Control::Bye { .. }) | Err(_) => return,
                _ => {}
            }
        }
    });
    Stub { ctl, vid, aud, seen, psk, files }
}

/// A "receiver-side" file-exchange engine for the stub: a drop folder wired to
/// a [`Node`], plus a listener for the mock's pushes. Creds are filled in by
/// the test once the stub's auth is done.
struct RxLink(Arc<Mutex<Option<Creds>>>);
impl Link for RxLink {
    fn session(&self) -> Option<Creds> { self.0.lock().unwrap().clone() }
}

/// Bind the stub-side files listener and engine; returns the creds slot and the port to push to.
fn start_files_side(root: std::path::PathBuf) -> (Arc<Mutex<Option<Creds>>>, u16) {
    let creds: Arc<Mutex<Option<Creds>>> = Arc::default();
    let node = Arc::new(Node::start(root, Arc::new(RxLink(creds.clone())), Arc::new(|_| {}), Duration::from_millis(100)).unwrap());
    let l = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = l.local_addr().unwrap().port();
    thread::spawn(move || while let Ok((c, _)) = l.accept() {
        let n = node.clone();
        thread::spawn(move || n.handle_inbound(c, "mock-sender".into()));
    });
    (creds, port)
}

fn free_port() -> u16 { TcpListener::bind("127.0.0.1:0").unwrap().local_addr().unwrap().port() }

/// Wait until `p` exists with `content`; the engine transfers asynchronously.
fn wait_file(p: &std::path::Path, content: &[u8]) {
    let t = Instant::now();
    loop {
        if std::fs::read(p).is_ok_and(|c| c == content) { return; }
        assert!(t.elapsed() < Duration::from_secs(5), "file never arrived: {}", p.display());
        thread::sleep(Duration::from_millis(20));
    }
}

/// Finished files in a drop folder (partial sidecars excluded), sorted.
fn files_in(d: &std::path::Path) -> Vec<String> {
    let mut v: Vec<String> = std::fs::read_dir(d).unwrap().filter_map(|e| e.ok())
        .map(|e| e.file_name().to_string_lossy().to_string()).filter(|n| !n.starts_with('.')).collect();
    v.sort();
    v
}

fn cfg(stub: &Stub, mode: Mode, secs: f64, dir: &std::path::Path) -> Config {
    Config { host: "127.0.0.1".into(), control_port: stub.ctl, video_port: stub.vid, audio_port: stub.aud, mode, secs, fps: 60,
             sas: Some("any".into()), pair: false, state_dir: dir.to_path_buf(), quiet: true, ..Config::default() }
}

fn tmpdir(name: &str) -> std::path::PathBuf {
    let d = std::env::temp_dir().join(format!("panelin5k-mock-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&d);
    d
}

#[test]
fn pair_then_reconnect_rects_mode() {
    let dir = tmpdir("rects");
    let psk = Arc::new(Mutex::new(None));
    // 1st session: unpaired -> pairing + auth
    let stub = start_stub(psk.clone(), false);
    let t = Instant::now();
    let r = run(&cfg(&stub, Mode::Rects, 1.0, &dir)).expect("first session");
    assert!(t.elapsed() < Duration::from_secs(5));
    assert!(psk.lock().unwrap().is_some(), "receiver stored the psk");
    assert!(r.sent >= 50, "sent {}", r.sent);
    assert_eq!(r.applied, r.sent, "every sent frame applied");
    assert_eq!(r.presented, r.sent);
    let mut e = r.e2e_ms.clone();
    let p50 = mock_sender::sender::pct(&mut e, 0.5);
    assert!(p50 > 5.0 && p50 < 60.0, "e2e p50 {p50} ms (stub adds 8 ms)");
    {
        let s = stub.seen.lock().unwrap();
        assert!(s.errors.is_empty(), "{:?}", s.errors);
        assert!(s.first_full);
        assert_eq!(s.applied, (1..=r.sent).collect::<Vec<_>>(), "strictly in order, no gaps");
        assert!(s.bgra_rects > 0 && s.nv12_rects as usize >= 2);
        assert!(s.audio_packets > 20, "audio packets {}", s.audio_packets);
    }
    // 2nd session with the stored key: no pairing, same sender store, new stub sharing the psk
    let stub2 = start_stub(psk.clone(), false);
    let mut c2 = cfg(&stub2, Mode::Rects, 0.5, &dir);
    c2.sas = None; // would block on stdin if pairing were attempted
    let r2 = run(&c2).expect("second session uses the stored key");
    assert!(r2.sent >= 20 && r2.applied == r2.sent);
}

#[test]
fn full_mode_stripes_and_flow_control() {
    let dir = tmpdir("full");
    let stub = start_stub(Arc::new(Mutex::new(None)), false);
    let r = run(&cfg(&stub, Mode::Full, 1.0, &dir)).expect("full session");
    assert!(r.sent >= 10, "full 5K frames sent: {}", r.sent);
    assert_eq!(r.applied, r.sent);
    let s = stub.seen.lock().unwrap();
    assert!(s.errors.is_empty(), "{:?}", s.errors);
    assert_eq!(s.applied, (1..=r.sent).collect::<Vec<_>>());
    assert!(s.rect_bytes >= r.sent * 5120 * 2880 * 3 / 2, "full NV12 payload per frame");
    assert_eq!(s.bgra_rects, 0);
}

#[test]
fn sender_rejects_bad_receiver_auth_mac() {
    let dir = tmpdir("badmac");
    let psk = Arc::new(Mutex::new(Some([1u8; 32])));
    // pre-seed the sender's store so it goes straight to auth with a key the stub also holds
    let mut st = mock_sender::store::Store::open(&dir).unwrap();
    st.set_psk(RID, &[1u8; 32]).unwrap();
    let stub = start_stub(psk, true);
    let e = run(&cfg(&stub, Mode::Rects, 0.5, &dir)).expect_err("must refuse");
    assert!(e.to_string().contains("MAC mismatch"), "{e}");
}

/// A files-only session (no video, no start): files dropped in before or during
/// the session cross in both directions, once, with no conflict copies.
#[test]
fn files_only_session_exchanges_files_both_ways() {
    let _ = env_logger::try_init();
    let dir = tmpdir("files");
    let stub = start_stub(Arc::new(Mutex::new(None)), false);
    let (rx_root, s_root) = (tmpdir("files-rx"), tmpdir("files-tx"));
    let (creds, peer_port) = start_files_side(rx_root.clone());
    std::fs::create_dir_all(&s_root).unwrap();
    std::fs::write(s_root.join("out.txt"), b"from mock").unwrap();

    let mut c = cfg(&stub, Mode::Rects, 3.0, &dir);
    c.files_only = true;
    c.files_root = s_root.clone();
    c.files_port = free_port(); // the mock's own listener
    c.files_peer_port = peer_port;
    let mock_files_port = c.files_port;
    let hand = thread::spawn(move || run(&c).expect("files-only session"));

    // Once the stub's auth is done, the receiver-side engine can push and receive.
    let t = Instant::now();
    let (sid, key) = loop {
        if let Some(x) = stub.files.lock().unwrap().clone() { break x; }
        assert!(t.elapsed() < Duration::from_secs(5), "auth never completed");
        thread::sleep(Duration::from_millis(10));
    };
    *creds.lock().unwrap() = Some(Creds { session_id: sid, key, peer: SocketAddr::from(([127, 0, 0, 1], mock_files_port)), iface: None });
    std::fs::write(rx_root.join("reply.txt"), b"from receiver").unwrap();

    wait_file(&rx_root.join("out.txt"), b"from mock");
    wait_file(&s_root.join("reply.txt"), b"from receiver");
    hand.join().unwrap();
    // Exchange, not sync: both files ended up in both folders — and nothing
    // else: no bounce copies, no conflict copies.
    assert_eq!(files_in(&rx_root), vec!["out.txt".to_string(), "reply.txt".to_string()]);
    assert_eq!(files_in(&s_root), vec!["out.txt".to_string(), "reply.txt".to_string()]);
}

/// File exchange runs alongside a normal streaming session (cap offered, not files_only).
#[test]
fn files_flow_during_a_video_session() {
    let _ = env_logger::try_init();
    let dir = tmpdir("filesvid");
    let stub = start_stub(Arc::new(Mutex::new(None)), false);
    let (rx_root, s_root) = (tmpdir("filesvid-rx"), tmpdir("filesvid-tx"));
    let (creds, peer_port) = start_files_side(rx_root.clone());
    std::fs::create_dir_all(&s_root).unwrap();
    std::fs::write(s_root.join("shot.txt"), b"mid-session file").unwrap();

    let mut c = cfg(&stub, Mode::Rects, 1.0, &dir);
    c.files = true;
    c.files_root = s_root.clone();
    c.files_port = free_port();
    c.files_peer_port = peer_port;
    let mock_files_port = c.files_port;
    let hand = thread::spawn(move || run(&c).expect("streaming + files session"));

    let t = Instant::now();
    let (sid, key) = loop {
        if let Some(x) = stub.files.lock().unwrap().clone() { break x; }
        assert!(t.elapsed() < Duration::from_secs(5), "auth never completed");
        thread::sleep(Duration::from_millis(10));
    };
    *creds.lock().unwrap() = Some(Creds { session_id: sid, key, peer: SocketAddr::from(([127, 0, 0, 1], mock_files_port)), iface: None });

    wait_file(&rx_root.join("shot.txt"), b"mid-session file");
    // Drop a file on the receiver side mid-stream; it lands in the mock's folder.
    std::fs::write(rx_root.join("note.txt"), b"receiver to mock").unwrap();
    wait_file(&s_root.join("note.txt"), b"receiver to mock");
    let r = hand.join().unwrap();
    assert!(r.sent >= 30 && r.applied == r.sent, "streaming unaffected: {r:?}");
    assert_eq!(files_in(&rx_root), vec!["note.txt".to_string(), "shot.txt".to_string()]);
    assert_eq!(files_in(&s_root), vec!["note.txt".to_string(), "shot.txt".to_string()]);
}
