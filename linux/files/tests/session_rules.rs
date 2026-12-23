// SPDX-License-Identifier: GPL-3.0-only
//! Rules of the exchange across sessions: the memory of exchanged files is merged (never replaced), a conflict copy
//! that is byte-identical to the file next to it is dropped, and OS metadata files never cross.
use panelin5k_files::side::{Side, SideOpts};
use panelin5k_files::{Creds, Link, Node};
use std::net::{SocketAddr, TcpListener};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

struct TestLink(Mutex<Option<Creds>>);
impl Link for TestLink {
    fn session(&self) -> Option<Creds> { self.0.lock().unwrap().clone() }
}

const SID: [u8; 16] = [3; 16];
const KEY: [u8; 32] = [4; 32];

fn free_port() -> u16 { TcpListener::bind("127.0.0.1:0").unwrap().local_addr().unwrap().port() }

fn wait(what: &str, mut pred: impl FnMut() -> bool) {
    let end = std::time::Instant::now() + Duration::from_secs(8);
    while !pred() {
        assert!(std::time::Instant::now() < end, "timed out waiting for {what}");
        std::thread::sleep(Duration::from_millis(20));
    }
}

struct Peer { root: PathBuf, node: Arc<Node>, inbound: Arc<AtomicUsize>, port: u16 }

fn peer(dir: &Path, to_pc: SocketAddr) -> Peer {
    let root = dir.join("imac");
    let link = Arc::new(TestLink(Mutex::new(Some(Creds { session_id: SID, key: KEY, peer: to_pc, iface: None }))));
    let node = Arc::new(Node::start(root.clone(), link, Arc::new(|_| {}), Duration::from_millis(20)).unwrap());
    let l = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = l.local_addr().unwrap().port();
    let inbound = Arc::new(AtomicUsize::new(0));
    let (n, c) = (node.clone(), inbound.clone());
    std::thread::spawn(move || {
        while let Ok((s, _)) = l.accept() {
            c.fetch_add(1, Ordering::SeqCst);
            let n = n.clone();
            std::thread::spawn(move || n.handle_inbound(s, "PC".into()));
        }
    });
    Peer { root, node, inbound, port }
}

fn pc_side(dir: &Path, pc_port: u16, imac_port: u16, memory: Option<PathBuf>) -> Side {
    Side::start(SideOpts {
        root: dir.join("pc"), iface: None, local_port: pc_port,
        peer: SocketAddr::from(([127, 0, 0, 1], imac_port)), session_id: SID, key: KEY, peer_name: "iMac".into(), memory,
    }, None).unwrap()
}

fn names(d: &Path) -> Vec<String> {
    let mut v: Vec<_> = std::fs::read_dir(d).unwrap().flatten().map(|e| e.file_name().to_string_lossy().to_string()).collect();
    v.sort();
    v
}

/// Received in session 1, an unrelated file sent in session 2: session 3 must still not offer the received file
/// (the memory is merged with what it held, not replaced by what the last session did).
#[test]
fn memory_survives_a_session_that_only_sent_something_else() {
    let dir = tempfile::tempdir().unwrap();
    let pc_port = free_port();
    let imac = peer(dir.path(), SocketAddr::from(([127, 0, 0, 1], pc_port)));
    let memory = Some(dir.path().join("state").join("files-exchanged"));
    let pc = dir.path().join("pc");

    let s1 = pc_side(dir.path(), pc_port, imac.port, memory.clone());
    std::fs::write(imac.root.join("one.txt"), "one").unwrap();
    wait("one.txt on the PC", || pc.join("one.txt").exists());
    std::thread::sleep(Duration::from_millis(500));
    s1.stop();
    drop(s1);

    let s2 = pc_side(dir.path(), pc_port, imac.port, memory.clone());
    std::fs::write(pc.join("two.txt"), "two").unwrap(); // an unrelated send
    wait("two.txt on the iMac", || imac.root.join("two.txt").exists());
    std::thread::sleep(Duration::from_millis(500));
    s2.stop();
    drop(s2);
    let before = imac.inbound.load(Ordering::SeqCst);

    let s3 = pc_side(dir.path(), pc_port, imac.port, memory);
    std::thread::sleep(Duration::from_millis(1500));
    s3.stop();
    assert_eq!(imac.inbound.load(Ordering::SeqCst), before, "the third session offered files again");
    assert_eq!(names(&imac.root), ["one.txt", "two.txt"]);
    imac.node.stop();
}

/// The same file with another mtime (outside the tolerance) must not leave a "(from ...)" copy next to an identical one.
#[test]
fn identical_content_with_another_mtime_leaves_no_copy() {
    let dir = tempfile::tempdir().unwrap();
    let pc_port = free_port();
    std::fs::create_dir_all(dir.path().join("imac")).unwrap();
    std::fs::write(dir.path().join("imac").join("same.txt"), "identical bytes").unwrap();
    let imac = peer(dir.path(), SocketAddr::from(([127, 0, 0, 1], pc_port)));
    let pc = dir.path().join("pc");
    std::fs::create_dir_all(&pc).unwrap();
    std::fs::write(pc.join("same.txt"), "identical bytes").unwrap();
    let f = std::fs::File::options().write(true).open(pc.join("same.txt")).unwrap();
    f.set_modified(std::time::SystemTime::now() - Duration::from_secs(3600)).unwrap();
    drop(f);
    let s = pc_side(dir.path(), pc_port, imac.port, None);
    wait("the offer", || imac.inbound.load(Ordering::SeqCst) >= 1);
    std::thread::sleep(Duration::from_millis(1000));
    s.stop();
    assert_eq!(names(&imac.root), ["same.txt"]);
    imac.node.stop();
}

/// A different file of the same name still becomes a conflict copy.
#[test]
fn different_content_still_becomes_a_copy() {
    let dir = tempfile::tempdir().unwrap();
    let pc_port = free_port();
    std::fs::create_dir_all(dir.path().join("imac")).unwrap();
    std::fs::write(dir.path().join("imac").join("c.txt"), "iMac version").unwrap(); // there before the node starts
    let imac = peer(dir.path(), SocketAddr::from(([127, 0, 0, 1], pc_port)));
    let pc = dir.path().join("pc");
    std::fs::create_dir_all(&pc).unwrap();
    std::fs::write(pc.join("c.txt"), "PC version, longer").unwrap();
    let s = pc_side(dir.path(), pc_port, imac.port, None);
    wait("the copy", || names(&imac.root).len() == 2);
    s.stop();
    assert_eq!(names(&imac.root), ["c (from PC).txt", "c.txt"]);
    imac.node.stop();
}

/// OS metadata files never cross, in either direction.
#[test]
fn os_metadata_files_are_not_exchanged() {
    let dir = tempfile::tempdir().unwrap();
    let pc_port = free_port();
    let imac = peer(dir.path(), SocketAddr::from(([127, 0, 0, 1], pc_port)));
    let pc = dir.path().join("pc");
    std::fs::create_dir_all(&pc).unwrap();
    let junk = ["desktop.ini", "Thumbs.db", ".DS_Store", "._real.txt", "~$report.docx", "x.tmp"];
    for n in junk { std::fs::write(pc.join(n), "junk").unwrap(); }
    std::fs::write(pc.join("real.txt"), "real").unwrap();
    let s = pc_side(dir.path(), pc_port, imac.port, None);
    std::fs::create_dir_all(imac.root.join("sub")).unwrap();
    for n in junk { std::fs::write(imac.root.join("sub").join(n), "junk").unwrap(); }
    std::fs::write(imac.root.join("from-imac.txt"), "ok").unwrap();
    wait("real.txt on the iMac", || imac.root.join("real.txt").exists());
    wait("from-imac.txt on the PC", || pc.join("from-imac.txt").exists());
    std::thread::sleep(Duration::from_millis(1200));
    s.stop();
    let on_imac = names(&imac.root);
    assert!(!on_imac.iter().any(|n| junk.contains(&n.as_str())), "junk reached the iMac: {on_imac:?}");
    let on_pc = names(&pc);
    assert!(!on_pc.iter().any(|n| n == "sub"), "junk reached the PC: {on_pc:?}");
    imac.node.stop();
}
