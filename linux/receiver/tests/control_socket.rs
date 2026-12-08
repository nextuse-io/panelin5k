// SPDX-License-Identifier: GPL-3.0-only
//! The control socket against a real receiver and the real mock sender (loopback, sim backend).
use mock_sender::{Config as SenderCfg, Mode, SasCheck};
use panelin5k_receiver::backend::SimBackend;
use panelin5k_receiver::ctlsock::client;
use panelin5k_receiver::server::Receiver;
use panelin5k_receiver::ui::Ui;
use panelin5k_receiver::{Config, Listen};
use serde_json::Value;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

#[derive(Default)]
struct RecUi { sas: Mutex<Option<String>> }
impl Ui for RecUi {
    fn show_sas(&self, code: &str, _: &str) { *self.sas.lock().unwrap() = Some(code.to_string()); }
    fn hide_sas(&self) {}
}

fn tmp(name: &str) -> PathBuf { std::env::temp_dir().join(format!("panelin5k-cs-{name}-{}", std::process::id())) }

fn start(name: &str, ui: Arc<RecUi>) -> (Receiver, PathBuf) {
    for d in ["tx", "rx"] { let _ = std::fs::remove_dir_all(tmp(&format!("{name}-{d}"))); }
    let sock = tmp(&format!("{name}.sock"));
    let cfg = Config { listen: Listen::Addr("127.0.0.1".parse().unwrap()), ports: (0, 0, 0), mdns: false, state_dir: tmp(&format!("{name}-rx")),
                      audio: false, controls: false, control_socket: Some(sock.clone()), ..Config::default() };
    (Receiver::start(cfg, ui, Arc::new(SimBackend)).expect("receiver starts"), sock)
}

fn sender(rx: &Receiver, name: &str, secs: f64, ui: &Arc<RecUi>) -> SenderCfg {
    let u = ui.clone();
    SenderCfg { host: "127.0.0.1".into(), control_port: rx.ports.0, video_port: rx.ports.1, audio_port: rx.ports.2, mode: Mode::Rects, secs, quiet: true,
                state_dir: tmp(&format!("{name}-tx")), name: "TestMac".into(),
                sas_check: Some(SasCheck(Arc::new(move |mine| u.sas.lock().unwrap().as_deref() == Some(mine)))), ..SenderCfg::default() }
}

fn req(sock: &PathBuf, line: &str) -> Value { client::request(Some(sock), line).unwrap_or_else(|e| panic!("{line}: {e}")) }

fn wait_state(sock: &PathBuf, want: &str) -> Value {
    let t = Instant::now();
    loop {
        let v = req(sock, "status");
        if v["state"] == want { return v; }
        assert!(t.elapsed() < Duration::from_secs(8), "state never became {want}: {v}");
        std::thread::sleep(Duration::from_millis(30));
    }
}

#[test]
fn socket_is_private_and_answers_words_and_json() {
    let (rx, sock) = start("basic", Arc::new(RecUi::default()));
    use std::os::unix::fs::PermissionsExt;
    assert_eq!(std::fs::metadata(&sock).unwrap().permissions().mode() & 0o777, 0o600);
    let v = req(&sock, "status");
    assert_eq!(v["ok"], true);
    assert_eq!(v["state"], "idle");
    assert_eq!(v["overlay"], false, "the overlay is off by default");
    assert_eq!(v["receiving"], true);
    assert_eq!(req(&sock, "overlay toggle")["overlay"], true);
    assert_eq!(req(&sock, r#"{"cmd":"overlay","arg":"off"}"#)["overlay"], false);
    assert_eq!(req(&sock, "overlay maybe")["ok"], false);
    assert_eq!(req(&sock, "frobnicate")["ok"], false);
    assert_eq!(req(&sock, "disconnect")["disconnected"], false);
    assert_eq!(req(&sock, "workspace 4")["workspace"], "4"); // saved; no Hyprland window here
    assert_eq!(req(&sock, "workspace")["workspace"], "4");
    assert_eq!(req(&sock, "workspace a\"b")["ok"], false);
    assert_eq!(req(&sock, "brightness 0.5")["ok"], false, "controls are off in this test");
    // Several requests on one connection.
    let mut c = client::connect(Some(&sock)).unwrap();
    c.set_timeout(Some(Duration::from_secs(5))).unwrap();
    assert_eq!(c.request("ping").unwrap()["pong"], true);
    assert_eq!(c.request("status").unwrap()["state"], "idle");
    // A second receiver must not steal a live socket.
    let cfg2 = Config { listen: Listen::Addr("127.0.0.1".parse().unwrap()), ports: (0, 0, 0), mdns: false, state_dir: tmp("basic-rx2"),
                       audio: false, controls: false, control_socket: Some(sock.clone()), ..Config::default() };
    let rx2 = Receiver::start(cfg2, Arc::new(RecUi::default()), Arc::new(SimBackend)).unwrap();
    assert_eq!(req(&sock, "status")["pid"], std::process::id());
    rx2.shutdown();
    assert!(sock.exists(), "the second receiver did not remove the first one's socket");
    rx.shutdown();
    assert!(!sock.exists(), "socket removed at shutdown");
}

#[test]
fn files_without_a_sender_names_the_drop_folder_and_a_change_needs_one() {
    let (rx, sock) = start("files", Arc::new(RecUi::default()));
    let v = req(&sock, "files");
    assert_eq!(v["ok"], true, "{v}");
    assert_eq!(v["files"], false, "no session, so exchange is not running");
    assert!(v["drop_folder"].as_str().is_some_and(|d| d.ends_with("Panelin5K Drop")), "{v}");
    assert_eq!(req(&sock, "status")["files"]["drop_folder"], v["drop_folder"]);
    assert_eq!(req(&sock, "files off")["ok"], false, "switching needs a connected sender");
    rx.shutdown();
}

#[test]
fn the_drop_folder_can_be_changed_at_run_time() {
    let (rx, sock) = start("folder", Arc::new(RecUi::default()));
    let first = req(&sock, "files folder")["drop_folder"].as_str().unwrap().to_string();
    assert!(first.ends_with("Panelin5K Drop"), "{first}");
    let dir = tmp("folder-drop dir");                       // a space in the path: sent as a JSON request
    let _ = std::fs::remove_dir_all(&dir);
    let v = req(&sock, &serde_json::json!({ "cmd": "files", "args": ["folder", dir.to_str().unwrap()] }).to_string());
    assert_eq!(v["ok"], true, "{v}");
    assert_eq!(v["drop_folder"], dir.to_str().unwrap());
    assert!(dir.is_dir(), "the folder is created");
    assert_eq!(req(&sock, "files")["drop_folder"], dir.to_str().unwrap());
    assert_eq!(req(&sock, "status")["files"]["drop_folder"], dir.to_str().unwrap());
    assert_eq!(req(&sock, "files folder relative/dir")["ok"], false, "only absolute paths");
    assert_eq!(req(&sock, "files")["drop_folder"], dir.to_str().unwrap(), "a refused change keeps the folder");
    assert_eq!(req(&sock, "files folder default")["drop_folder"], first.as_str());
    rx.shutdown();
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn session_status_peers_disconnect_receiving_and_forget() {
    let ui = Arc::new(RecUi::default());
    let (rx, sock) = start("session", ui.clone());
    // Pair and stream for a while; status shows the sender and live numbers.
    let c = sender(&rx, "session", 3.0, &ui);
    let h = std::thread::spawn(move || mock_sender::run(&c).map_err(|e| e.to_string()));
    let v = wait_state(&sock, "connected");
    assert_eq!(v["sender"]["name"], "TestMac");
    std::thread::sleep(Duration::from_millis(1300));
    let v = req(&sock, "status");
    assert!(v["refresh_hz"].as_f64().unwrap() > 50.0, "{v}");
    assert!(v["updates_per_s"].as_f64().is_some() && v["audio"].is_object(), "{v}");
    let p = req(&sock, "peers");
    let peers = p["peers"].as_array().unwrap();
    assert_eq!(peers.len(), 1);
    assert_eq!(peers[0]["name"], "TestMac");
    assert_eq!(peers[0]["connected"], true);
    let id = peers[0]["id"].as_str().unwrap().to_string();
    // Disconnect from the receiver side: the sender gets bye (mock-sender returns Ok on bye).
    assert_eq!(req(&sock, "disconnect")["disconnected"], true);
    let r = h.join().unwrap();
    assert!(r.is_ok(), "the sender saw a clean bye: {r:?}");
    wait_state(&sock, "idle");

    // Receiving off: refused as busy; the daemon stays up.
    assert_eq!(req(&sock, "receiving off")["receiving"], false);
    assert_eq!(req(&sock, "status")["state"], "off");
    let e = mock_sender::run(&sender(&rx, "session", 0.5, &ui)).expect_err("refused while off");
    assert!(e.to_string().contains("busy"), "{e}");
    assert_eq!(req(&sock, "receiving toggle")["receiving"], true);
    let mut c2 = sender(&rx, "session", 0.5, &ui);
    c2.sas_check = Some(SasCheck(Arc::new(|_| panic!("still paired: no pairing"))));
    mock_sender::run(&c2).expect("streams again after receiving on");

    // Forget: the next session has to pair again.
    assert_eq!(req(&sock, &format!("forget {id}"))["forgotten"], 1);
    assert_eq!(req(&sock, &format!("forget {id}"))["ok"], false);
    assert!(req(&sock, "peers")["peers"].as_array().unwrap().is_empty());
    let asked = Arc::new(std::sync::atomic::AtomicBool::new(false));
    let (a2, u2) = (asked.clone(), ui.clone());
    let mut c3 = sender(&rx, "session", 0.5, &ui);
    c3.sas_check = Some(SasCheck(Arc::new(move |mine| { a2.store(true, std::sync::atomic::Ordering::SeqCst); u2.sas.lock().unwrap().as_deref() == Some(mine) })));
    mock_sender::run(&c3).expect("pairs again");
    assert!(asked.load(std::sync::atomic::Ordering::SeqCst), "a forgotten sender has to pair again");
    rx.shutdown();
}

#[test]
fn subscribe_pushes_changes_at_once_and_quit_stops() {
    let (rx, sock) = start("sub", Arc::new(RecUi::default()));
    let mut c = client::connect(Some(&sock)).unwrap();
    c.set_timeout(Some(Duration::from_secs(3))).unwrap();
    assert_eq!(c.request("subscribe").unwrap()["state"], "idle");
    let t = Instant::now();
    req(&sock, "overlay on");
    let mut saw = false;
    while t.elapsed() < Duration::from_millis(600) {
        if c.next().unwrap()["overlay"] == true { saw = true; break; }
    }
    assert!(saw, "overlay change pushed well within the 1 s period");
    assert!(t.elapsed() < Duration::from_millis(600));
    // Periodic pushes keep coming.
    let t = Instant::now();
    c.next().unwrap();
    assert!(t.elapsed() < Duration::from_millis(1500));
    assert_eq!(req(&sock, "quit")["quitting"], true);
    assert!(rx.shared.cfg.panel.quit_requested());
    rx.shutdown();
}
