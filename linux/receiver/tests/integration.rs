// SPDX-License-Identifier: GPL-3.0-only
//! The real receiver daemon against the real mock sender (loopback), plus protocol-violation cases.
use mock_sender::{Config as SenderCfg, Mode, SasCheck};
use panelin5k_protocol::control::*;
use panelin5k_protocol::frame::*;
use panelin5k_receiver::backend::SimBackend;
use panelin5k_receiver::server::{Receiver, SessionSummary};
use panelin5k_receiver::ui::Ui;
use panelin5k_receiver::{Config, Listen};
use std::io::{Read, Write};
use std::net::TcpStream;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

#[derive(Default)]
struct RecUi { sas: Mutex<Option<String>>, shown: Mutex<u32> }
impl Ui for RecUi {
    fn show_sas(&self, code: &str, _: &str) { *self.sas.lock().unwrap() = Some(code.to_string()); *self.shown.lock().unwrap() += 1; }
    fn hide_sas(&self) {}
}

fn tmp(name: &str) -> std::path::PathBuf {
    std::env::temp_dir().join(format!("panelin5k-rx-{name}-{}", std::process::id()))
}

fn start(name: &str, ui: Arc<RecUi>) -> Receiver {
    let _ = std::fs::remove_dir_all(tmp(&format!("{name}-tx"))); // fresh sender identity per test
    let _ = std::fs::remove_dir_all(tmp(&format!("{name}-rx")));
    let cfg = Config { listen: Listen::Addr("127.0.0.1".parse().unwrap()), ports: (0, 0, 0), mdns: false, state_dir: tmp(&format!("{name}-rx")),
                      audio: false, controls: false, files: false, ..Config::default() };
    Receiver::start(cfg, ui, Arc::new(SimBackend)).expect("receiver starts")
}

fn sender_cfg(rx: &Receiver, name: &str, mode: Mode, secs: f64) -> SenderCfg {
    SenderCfg { host: "127.0.0.1".into(), control_port: rx.ports.0, video_port: rx.ports.1, audio_port: rx.ports.2, mode, secs, quiet: true,
                state_dir: tmp(&format!("{name}-tx")), ..SenderCfg::default() }
}

fn wait_sessions(rx: &Receiver, n: usize) -> Vec<SessionSummary> {
    let t = Instant::now();
    while rx.sessions().len() < n { assert!(t.elapsed() < Duration::from_secs(8), "receiver never recorded session {n}"); std::thread::sleep(Duration::from_millis(20)); }
    rx.sessions()
}

#[test]
fn pairing_shows_matching_code_then_streams_then_reconnects_with_stored_key() {
    let ui = Arc::new(RecUi::default());
    let rx = start("pair", ui.clone());
    let mut c = sender_cfg(&rx, "pair", Mode::Rects, 1.0);
    let ui2 = ui.clone();
    // The "user" compares the code the sender computed with the one the receiver displays.
    c.sas_check = Some(SasCheck(Arc::new(move |mine| ui2.sas.lock().unwrap().as_deref() == Some(mine))));
    let r = mock_sender::run(&c).expect("session 1");
    assert!(ui.sas.lock().unwrap().as_ref().is_some_and(|s| s.len() == 6), "receiver displayed a 6-digit code");
    assert!(r.sent >= 50 && r.applied == r.sent && r.presented > 20, "{r:?}");
    let s = wait_sessions(&rx, 1);
    assert_eq!(s[0].applied, r.sent, "{:?}", s[0]);
    assert!(s[0].dropped <= s[0].applied / 2);
    assert_eq!(s[0].dropped, s[0].superseded + s[0].late);
    assert_eq!(s[0].late, 0, "the sim presenter never shows an older frame while a newer one is applied");
    assert!(s[0].active_secs > 0.3 && s[0].active_secs <= s[0].secs + 0.01, "{:?}", s[0]);
    assert!((s[0].refresh_hz - 60.0).abs() < 0.5, "{:?}", s[0]);
    assert!(s[0].audio_packets > 20);
    assert!(std::fs::metadata(rx.shared.cfg.state_dir.join("peers.json")).unwrap().len() > 10);
    assert_eq!(std::fs::metadata(rx.shared.cfg.state_dir.join("peers.json")).unwrap().permissions().mode_bits(), 0o600);

    // Second session: no pairing (code display count stays 1), stored psk authenticates.
    let mut c2 = sender_cfg(&rx, "pair", Mode::Rects, 0.5);
    c2.sas_check = Some(SasCheck(Arc::new(|_| panic!("pairing must not be attempted"))));
    let r2 = mock_sender::run(&c2).expect("session 2");
    assert_eq!(*ui.shown.lock().unwrap(), 1);
    assert!(r2.sent >= 20 && r2.applied == r2.sent);
    rx.shutdown();
}

trait ModeBits { fn mode_bits(&self) -> u32; }
impl ModeBits for std::fs::Permissions { fn mode_bits(&self) -> u32 { use std::os::unix::fs::PermissionsExt; self.mode() & 0o777 } }

#[test]
fn wrong_code_cancels_pairing_and_stores_nothing() {
    let rx = start("wrongcode", Arc::new(RecUi::default()));
    let mut c = sender_cfg(&rx, "wrongcode", Mode::Rects, 1.0);
    c.sas_check = Some(SasCheck(Arc::new(|_| false)));
    let e = mock_sender::run(&c).expect_err("must cancel");
    assert!(e.to_string().contains("does not match"), "{e}");
    wait_sessions(&rx, 1);
    assert!(!rx.shared.cfg.state_dir.join("peers.json").exists());
    rx.shutdown();
}

#[test]
fn full_5k_frames_striped_apply_in_order() {
    let rx = start("full", Arc::new(RecUi::default()));
    let mut c = sender_cfg(&rx, "full", Mode::Full, 2.0);
    c.sas = Some("any".into());
    let r = mock_sender::run(&c).expect("full-frame session");
    let s = wait_sessions(&rx, 1);
    eprintln!("sender: {} sent in {:.1}s ({:.2} Gbit/s); receiver applied {} presented {} dropped {}",
        r.sent, r.secs, r.bytes as f64 * 8.0 / r.secs / 1e9, s[0].applied, s[0].presented, s[0].dropped);
    assert!(r.sent >= 20, "sent {}", r.sent);
    assert_eq!(s[0].applied, r.sent, "every sent frame applied, in order");
    assert!(s[0].presented > 0);
    rx.shutdown();
}

#[test]
fn second_sender_gets_busy_while_first_streams() {
    let rx = start("busy", Arc::new(RecUi::default()));
    let mut c1 = sender_cfg(&rx, "busy1", Mode::Rects, 2.0);
    c1.sas = Some("any".into());
    let h = std::thread::spawn(move || mock_sender::run(&c1).map_err(|e| e.to_string()));
    std::thread::sleep(Duration::from_millis(800));
    let mut c2 = sender_cfg(&rx, "busy2", Mode::Rects, 0.5);
    c2.sas = Some("any".into());
    let e = mock_sender::run(&c2).expect_err("second sender refused");
    assert!(e.to_string().contains("busy"), "{e}");
    assert!(h.join().unwrap().is_ok(), "first session unaffected");
    rx.shutdown();
}

#[test]
fn wrong_psk_fails_auth() {
    let rx = start("auth", Arc::new(RecUi::default()));
    let mut c = sender_cfg(&rx, "auth", Mode::Rects, 0.5);
    c.sas = Some("any".into());
    mock_sender::run(&c).expect("pairs once");
    wait_sessions(&rx, 1); // let the receiver finish tearing the first session down
    // Corrupt the sender's key: auth must fail, and the receiver stays usable.
    let mut st = mock_sender::store::Store::open(&c.state_dir).unwrap();
    let rid = rx.shared.store.lock().unwrap().receiver_id();
    st.set_psk(&rid, &[9u8; 32]).unwrap();
    let e = mock_sender::run(&c).expect_err("auth fails");
    assert!(e.to_string().contains("auth_failed") || e.to_string().contains("bad MAC"), "{e}");
    rx.shutdown();
}

#[test]
fn video_connection_with_bad_token_is_closed() {
    let rx = start("badtoken", Arc::new(RecUi::default()));
    let mut s = TcpStream::connect(("127.0.0.1", rx.ports.1)).unwrap();
    s.set_read_timeout(Some(Duration::from_secs(3))).unwrap();
    let mut hello = [0u8; 64];
    hello[0..8].copy_from_slice(b"PLCHAN01"); hello[8] = 1; hello[10] = 2;
    s.write_all(&hello).unwrap();
    let mut b = [0u8; 1];
    assert_eq!(s.read(&mut b).unwrap_or(0), 0, "closed without data");
    rx.shutdown();
}

/// Connect as a real sender, then violate the protocol on the video channel.
fn violate(name: &str, frames: impl FnOnce(&mut mock_sender::session::Session)) -> (String, Vec<SessionSummary>) {
    let rx = start(name, Arc::new(RecUi::default()));
    let mut c = sender_cfg(&rx, name, Mode::Rects, 1.0);
    c.sas = Some("any".into());
    let mut store = mock_sender::store::Store::open(&c.state_dir).unwrap();
    let mut sess = mock_sender::session::connect(&c, &mut store).expect("handshake");
    frames(&mut sess);
    // The receiver must report an error on the control channel and end the session.
    let mut err = String::new();
    let t = Instant::now();
    while t.elapsed() < Duration::from_secs(5) {
        match mock_sender::session::recv(&mut sess.control) {
            Ok(Control::Error { code, msg }) => { err = format!("{code}: {msg}"); break; }
            Ok(_) => continue,
            Err(_) => break,
        }
    }
    let s = wait_sessions(&rx, 1);
    rx.shutdown();
    (err, s)
}

fn full_part(seq: u64) -> (Vec<u8>, Vec<u8>) {
    let data = vec![128u8; 5120 * 2880 * 3 / 2];
    let d = RectDesc { x: 0, y: 0, w: 5120, h: 2880, format: PixelFormat::Nv12, data_len: data.len() as u32 };
    let mut payload = d.encode().to_vec(); payload.extend_from_slice(&data);
    let h = FrameHeader { kind: FrameKind::Rects, flags: FLAG_FULL, seq, capture_ts_ns: 1, send_ts_ns: 2, canvas_w: 5120, canvas_h: 2880,
                          part_index: 0, part_count: 1, rect_count: 1, payload_len: payload.len() as u32 };
    (h.encode().to_vec(), payload)
}

#[test]
fn skipped_sequence_number_is_fatal() {
    let (err, s) = violate("skip", |sess| {
        for seq in [1u64, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12, 13, 14, 15, 16, 17, 18, 19, 20, 21, 22, 23, 24, 25, 26, 27, 28, 29, 30, 31, 32, 33, 34, 35, 36] {
            let (h, p) = full_part(seq);
            if sess.video[0].write_all(&h).and_then(|_| sess.video[0].write_all(&p)).is_err() { break; }
        }
    });
    assert!(err.starts_with("bad_frame"), "{err}");
    assert!(s[0].ended.contains("bad_frame"), "{:?}", s[0]);
}

#[test]
fn first_frame_not_full_is_fatal() {
    let (err, _) = violate("notfull", |sess| {
        let (mut h, p) = full_part(1);
        h[6] = 0; h[7] = 0; // clear flags
        let _ = sess.video[0].write_all(&h).and_then(|_| sess.video[0].write_all(&p));
    });
    assert!(err.starts_with("bad_frame"), "{err}");
}

#[test]
fn malformed_header_is_fatal() {
    let (err, _) = violate("badhdr", |sess| {
        let (mut h, _) = full_part(1);
        h[0] = b'X';
        let _ = sess.video[0].write_all(&h);
    });
    assert!(err.starts_with("bad_frame"), "{err}");
}

#[test]
fn silent_sender_is_dropped_after_three_seconds() {
    let (err, s) = violate("silent", |_| std::thread::sleep(Duration::from_millis(3600)));
    let _ = err;
    assert!(s[0].ended.contains("no traffic"), "{:?}", s[0]);
}

#[test]
fn control_close_tears_down_everything() {
    let rx = start("teardown", Arc::new(RecUi::default()));
    let mut c = sender_cfg(&rx, "teardown", Mode::Rects, 1.0);
    c.sas = Some("any".into());
    let mut store = mock_sender::store::Store::open(&c.state_dir).unwrap();
    let sess = mock_sender::session::connect(&c, &mut store).unwrap();
    drop(sess.control); // control closes; video/audio stay open until the receiver closes them
    let s = wait_sessions(&rx, 1);
    assert!(s[0].ended.contains("closed"), "{:?}", s[0]);
    // The sender slot is free again immediately.
    let mut c2 = sender_cfg(&rx, "teardown", Mode::Rects, 0.5);
    c2.sas = Some("any".into());
    let r = mock_sender::run(&c2).expect("a new session starts right after teardown");
    assert!(r.sent >= 20);
    rx.shutdown();
}

#[test]
fn files_only_session_drops_files_in_the_receivers_folder() {
    let ui = Arc::new(RecUi::default());
    let rx_root = tmp("files-rx-drop");
    let tx_root = tmp("files-tx-drop");
    let _ = std::fs::remove_dir_all(&rx_root);
    let _ = std::fs::remove_dir_all(&tx_root);
    std::fs::create_dir_all(&rx_root).unwrap();
    std::fs::create_dir_all(&tx_root).unwrap();
    // The receiver gets a fresh drop folder and an ephemeral files port, so
    // tests never touch the real Desktop or fight over the fixed 47803.
    let cfg = Config { listen: Listen::Addr("127.0.0.1".parse().unwrap()), ports: (0, 0, 0), mdns: false,
                       state_dir: tmp("files-rx"), audio: false, controls: false,
                       files_root: Some(rx_root.clone()), files_port: 0, ..Config::default() };
    let rx = Receiver::start(cfg, ui.clone(), Arc::new(SimBackend)).expect("receiver starts");
    assert_ne!(rx.files_port, panelin5k_protocol::PORT_FILES, "files_port 0 must pick a free port");

    // The mock's files side only runs while the session is up, so a file
    // already in its folder is "dropped earlier" and must go across.
    std::fs::write(tx_root.join("from-sender.txt"), b"hello receiver").unwrap();

    let mut c = sender_cfg(&rx, "files", Mode::Rects, 2.0);
    c.sas = Some("any".into());
    c.files_only = true;
    c.files_root = tx_root.clone(); // never the real Desktop (the default)
    c.files_port = 0; // its own listener, on a free port
    c.files_peer_port = rx.files_port; // push files at the receiver's listener
    let r = mock_sender::run(&c).expect("files-only session");
    assert!(r.secs >= 1.5, "the session ran its course: {r:?}");

    // The file lands in the receiver's drop folder.
    let end = Instant::now() + Duration::from_secs(5);
    while std::fs::read(rx_root.join("from-sender.txt")).map(|d| d != b"hello receiver".to_vec()).unwrap_or(true) {
        assert!(Instant::now() < end, "the file never arrived");
        std::thread::sleep(Duration::from_millis(20));
    }

    let s = wait_sessions(&rx, 1);
    assert_eq!(s[0].applied, 0, "a files-only session never applies frames");
    assert_eq!(s[0].sender, "mock-sender", "{:?}", s[0]);
    rx.shutdown();
    let _ = std::fs::remove_dir_all(&rx_root);
    let _ = std::fs::remove_dir_all(&tx_root);
}
