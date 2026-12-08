// SPDX-License-Identifier: GPL-3.0-only
//! End to end: two drop folders exchanging files over loopback, exactly as a
//! sender and a receiver would (files channel hello, offers, data, ok).
use panelin5k_files::{Creds, Event, Link, Node};
use std::net::{SocketAddr, TcpListener, TcpStream};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

fn init_log() {
    let _ = env_logger::Builder::new()
        .filter_level(log::LevelFilter::Debug)
        .format_timestamp_millis()
        .is_test(true)
        .try_init();
}

struct TestLink(Mutex<Option<Creds>>);
impl Link for TestLink {
    fn session(&self) -> Option<Creds> { self.0.lock().unwrap().clone() }
}

struct Harness {
    _dir: PathBuf,
    root: PathBuf,
    node: Arc<Node>,
    link: Arc<TestLink>,
    seen: Arc<Mutex<Vec<Event>>>,
    _addr: SocketAddr,
    _keep: Arc<AtomicBool>,
    /// What to call whoever connects to our listener (only the other
    /// harness does); conflict copies are named after them.
    inbound: Arc<Mutex<String>>,
}

impl Harness {
    /// A node plus a loopback listener that feeds accepted connections into it.
    fn new(tag: &str) -> Self {
        let _dir = tempfile::tempdir().unwrap().keep();
        let root = _dir.join("drop");
        let link = Arc::new(TestLink(Mutex::new(None)));
        let seen: Arc<Mutex<Vec<Event>>> = Arc::default();
        let node = Arc::new(
            Node::start(
                root.clone(),
                link.clone(),
                { let s = seen.clone(); Arc::new(move |e| s.lock().unwrap().push(e)) },
                Duration::from_millis(20),
            )
            .unwrap(),
        );
        let l = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = l.local_addr().unwrap();
        let keep = Arc::new(AtomicBool::new(false));
        let inbound: Arc<Mutex<String>> = Arc::new(Mutex::new("peer".into()));
        let (n2, k2, inb) = (node.clone(), keep.clone(), inbound.clone());
        std::thread::spawn(move || {
            while !k2.load(Ordering::Relaxed) {
                match l.accept() {
                    Ok((s, _)) => {
                        let (n, p) = (n2.clone(), inb.lock().unwrap().clone());
                        std::thread::spawn(move || n.handle_inbound(s, p));
                    }
                    Err(_) => std::thread::sleep(Duration::from_millis(50)),
                }
            }
        });
        Self { _dir, root, node, link, seen, _addr: addr, _keep: keep, inbound }
    }

    /// Name the peer that connects to our listener (for conflict copies).
    fn inbound_from(&self, name: &str) { *self.inbound.lock().unwrap() = name.to_string(); }

    /// Point this side's outbound pushes at the peer's listener.
    fn connect_to(&self, peer: SocketAddr) {
        *self.link.0.lock().unwrap() = Some(Creds { session_id: [0; 16], key: [0; 32], peer, iface: None });
    }

    fn write(&self, rel: &str, content: &[u8]) { self.write_t(rel, content, 0); }

    /// Write a file, with `mtime_off` seconds before now when nonzero.
    fn write_t(&self, rel: &str, content: &[u8], mtime_off: u64) {
        let p = self.root.join(rel);
        if let Some(d) = p.parent() { std::fs::create_dir_all(d).unwrap(); }
        std::fs::write(&p, content).unwrap();
        if mtime_off > 0 {
            let f = std::fs::File::options().write(true).open(&p).unwrap();
            let stamp = std::time::SystemTime::now() - Duration::from_secs(mtime_off);
            f.set_modified(stamp).unwrap();
        }
    }
}

impl Drop for Harness {
    fn drop(&mut self) { self.node.stop(); }
}

/// Wait until `pred` holds (polling), for up to 5 s.
fn wait(mut pred: impl FnMut() -> bool) {
    let end = std::time::Instant::now() + Duration::from_secs(5);
    while !pred() {
        assert!(std::time::Instant::now() < end, "condition never held");
        std::thread::sleep(Duration::from_millis(20));
    }
}

#[test]
fn file_goes_both_ways_without_bouncing_back() {
    init_log();
    let a = Harness::new("a");
    let b = Harness::new("b");

    // a → b: a file dropped in a's folder arrives in b's folder. A session is
    // up: both sides know the peer.
    let stamp = std::time::SystemTime::now() - Duration::from_secs(60);
    {
        let p = a.root.join("hello.txt");
        std::fs::write(&p, "hello a").unwrap();
        let f = std::fs::File::options().write(true).open(&p).unwrap();
        f.set_modified(stamp).unwrap();
    }
    a.connect_to(b._addr);
    b.connect_to(a._addr);
    wait(|| b.root.join("hello.txt").exists());
    wait(|| std::fs::read(b.root.join("hello.txt")).is_ok_and(|d| d == b"hello a"));
    // The mtime is preserved, so the peer's skip check can match later.
    let bm = std::fs::metadata(b.root.join("hello.txt")).unwrap().modified().unwrap();
    assert_eq!(bm, stamp, "mtime must be preserved");
    wait(|| a.seen.lock().unwrap().iter().any(|e| matches!(e, Event::Sent { .. })));
    wait(|| b.seen.lock().unwrap().iter().any(|e| matches!(e, Event::Received { .. })));

    // No bounce: b must not send it back; no "(from …)" copies appear.
    std::thread::sleep(Duration::from_millis(300));
    let names: Vec<String> = std::fs::read_dir(b.root.join(".")).unwrap()
        .flatten().map(|c| c.file_name().to_string_lossy().to_string()).collect();
    assert_eq!(names, vec!["hello.txt".to_string()], "no bounce copies");

    // b → a: a file dropped in b's folder arrives in a's folder.
    b.write("from-b.txt", b"hello b");
    wait(|| a.root.join("from-b.txt").exists());
    wait(|| std::fs::read(a.root.join("from-b.txt")).is_ok_and(|d| d == b"hello b"));
}

#[test]
fn same_name_different_content_becomes_a_from_copy() {
    init_log();
    let a = Harness::new("a");
    let b = Harness::new("b");
    // Distinct mtimes: tmpfs timestamps are coarse enough that two writes in
    // one tick would look "identical" to the skip check.
    a.write_t("clash.txt", b"from a", 100);
    b.write_t("clash.txt", b"from b", 200);
    a.inbound_from("b-peer");
    b.inbound_from("a-peer");
    a.connect_to(b._addr);
    b.connect_to(a._addr);
    wait(|| b.root.join("clash (from a-peer).txt").exists());
    assert_eq!(std::fs::read(b.root.join("clash.txt")).unwrap(), b"from b");
}

#[test]
fn edited_received_file_overwrites_instead_of_duplicating() {
    init_log();
    let a = Harness::new("a");
    let b = Harness::new("b");
    a.write("doc.txt", b"v1");
    a.connect_to(b._addr);
    b.connect_to(a._addr);
    wait(|| std::fs::read(b.root.join("doc.txt")).is_ok_and(|d| d == b"v1"));

    // b edits the file it received; the new version replaces a's copy.
    b.write("doc.txt", b"v2 from b");
    wait(|| std::fs::read(a.root.join("doc.txt")).is_ok_and(|d| d == b"v2 from b"));
    let names: Vec<String> = std::fs::read_dir(a.root.join(".")).unwrap()
        .flatten().map(|c| c.file_name().to_string_lossy().to_string()).collect();
    assert_eq!(names, vec!["doc.txt".to_string()], "an edit of a received file replaces it");
}

#[test]
fn nested_folders_arrive() {
    init_log();
    let a = Harness::new("a");
    let b = Harness::new("b");
    a.write("sub/deep/leaf.bin", &[1, 2, 3, 4]);
    a.connect_to(b._addr);
    b.connect_to(a._addr);
    wait(|| std::fs::read(b.root.join("sub/deep/leaf.bin")).is_ok_and(|d| d == vec![1, 2, 3, 4]));
}

#[test]
fn connection_lost_then_restored_recovers() {
    init_log();
    let a = Harness::new("a");
    let b = Harness::new("b");
    // No session yet: the file stays queued (b listens, but a has no peer).
    a.write("later.txt", b"still here");
    b.connect_to(a._addr);
    std::thread::sleep(Duration::from_millis(150));
    assert!(!b.root.join("later.txt").exists());
    // Session comes up: it goes through.
    a.connect_to(b._addr);
    wait(|| b.root.join("later.txt").exists());
    wait(|| std::fs::read(b.root.join("later.txt")).is_ok_and(|d| d == b"still here"));
}

#[test]
fn inbound_connection_must_speak_the_channel_hello() {
    init_log();
    let a = Harness::new("a");
    // A connection that sends garbage instead of the 64-byte channel hello is closed.
    let mut s = TcpStream::connect(a._addr).unwrap();
    use std::io::Write;
    s.write_all(b"not a channel hello at all...............").unwrap();
    s.shutdown(std::net::Shutdown::Both).unwrap();
    // The node must still accept a proper exchange afterwards.
    let b = Harness::new("b");
    b.write("ok.txt", b"fine");
    a.connect_to(b._addr);
    b.connect_to(a._addr);
    wait(|| std::fs::read(a.root.join("ok.txt")).is_ok_and(|d| d == b"fine"));
}
