// SPDX-License-Identifier: GPL-3.0-only
//! A file that arrived must never be sent back, also not by the next session of a host whose engine only lives
//! while a session is up (`Side`): the senders start each session with an empty ledger, so without a memory of what
//! was exchanged everything already in the folder, received files included, is offered to the peer again.
use panelin5k_files::side::{Side, SideOpts};
use panelin5k_files::{Creds, Link, Node};
use std::net::{SocketAddr, TcpListener};
use std::path::PathBuf;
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

/// The "iMac": a long-lived node with a listener that counts the connections the PC makes to it.
struct Peer {
    root: PathBuf,
    node: Arc<Node>,
    inbound: Arc<AtomicUsize>,
    port: u16,
}

fn peer(dir: &std::path::Path, to_pc: SocketAddr) -> Peer {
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

fn pc_side(dir: &std::path::Path, pc_port: u16, imac_port: u16, memory: Option<PathBuf>) -> Side {
    Side::start(SideOpts {
        root: dir.join("pc"), iface: None, local_port: pc_port,
        peer: SocketAddr::from(([127, 0, 0, 1], imac_port)), session_id: SID, key: KEY, peer_name: "iMac".into(), memory,
    }, None).unwrap()
}

/// Session 1 receives a file; a second session (a reconnect, or an app restart) must not offer it back.
fn run(with_memory: bool) -> usize {
    let dir = tempfile::tempdir().unwrap();
    let pc_port = free_port();
    let imac = peer(dir.path(), SocketAddr::from(([127, 0, 0, 1], pc_port)));
    let memory = with_memory.then(|| dir.path().join("state").join("files-exchanged"));

    let s1 = pc_side(dir.path(), pc_port, imac.port, memory.clone());
    std::fs::write(imac.root.join("test-from-imac.txt"), "from the iMac").unwrap();
    // NTFS keeps 100 ns: the PC's copy reads back with a coarser mtime than the iMac offered.
    let pc_file = dir.path().join("pc").join("test-from-imac.txt");
    wait("the file on the PC", || pc_file.exists());
    std::thread::sleep(Duration::from_millis(700)); // the watcher rounds: the arrival must not go back in session 1 either
    assert_eq!(imac.inbound.load(Ordering::SeqCst), 0, "sent back within the session");
    s1.stop();
    drop(s1);

    // The next session: a fresh Side on the same folder (an empty ledger unless it remembers).
    let s2 = pc_side(dir.path(), pc_port, imac.port, memory);
    std::thread::sleep(Duration::from_millis(1500));
    s2.stop();
    let n = imac.inbound.load(Ordering::SeqCst);
    let names: Vec<_> = std::fs::read_dir(&imac.root).unwrap().flatten().map(|e| e.file_name().to_string_lossy().to_string()).collect();
    assert_eq!(names, ["test-from-imac.txt"], "no copy of the file appeared on the iMac");
    imac.node.stop();
    n
}

#[test]
fn received_file_is_not_sent_back_by_the_next_session() {
    assert_eq!(run(true), 0, "the second session connected to offer files");
}

#[test]
fn without_memory_a_new_session_offers_everything_again() {
    // The old behaviour, still right for hosts that pass no memory: files already in the folder go across.
    assert!(run(false) >= 1);
}

#[test]
fn a_file_edited_after_it_arrived_is_offered_by_the_next_session() {
    let dir = tempfile::tempdir().unwrap();
    let pc_port = free_port();
    let imac = peer(dir.path(), SocketAddr::from(([127, 0, 0, 1], pc_port)));
    let memory = Some(dir.path().join("state").join("files-exchanged"));
    let s1 = pc_side(dir.path(), pc_port, imac.port, memory.clone());
    std::fs::write(imac.root.join("a.txt"), "v1").unwrap();
    let pc_file = dir.path().join("pc").join("a.txt");
    wait("the file on the PC", || pc_file.exists());
    std::thread::sleep(Duration::from_millis(400));
    s1.stop();
    drop(s1);
    std::fs::write(&pc_file, "version two").unwrap(); // edited while no session was up
    let s2 = pc_side(dir.path(), pc_port, imac.port, memory);
    // Nothing remembers which version the iMac held as its base after a restart, so the edit may land as a "(from PC)" copy.
    wait("the edit on the iMac", || std::fs::read_dir(&imac.root).unwrap().flatten().any(|e| std::fs::read_to_string(e.path()).is_ok_and(|t| t == "version two")));
    s2.stop();
    imac.node.stop();
}
