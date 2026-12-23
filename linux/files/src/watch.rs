// SPDX-License-Identifier: GPL-3.0-only
//! The polling watcher: scans the drop folder, queues new and changed files,
//! and pushes them over one outbound files connection per round.
use super::conn::Conn;
use super::send::{push_one, PushError};
use super::{stat_key, Creds, Events, Ledger};
use panelin5k_protocol::channel::{ChannelHello, ChannelKind};
use panelin5k_protocol::crypto::files_token;
use std::collections::HashMap;
use std::net::TcpStream;
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::Duration;

/// Files under `root` (relative, `/`-separated), skipping our own partial
/// files and symlinks.
pub fn scan(root: &Path) -> Vec<String> {
    let mut out = Vec::new();
    let mut stack = vec![std::path::PathBuf::new()];
    while let Some(rel) = stack.pop() {
        let Ok(rd) = std::fs::read_dir(root.join(&rel)) else { continue };
        let mut children: Vec<_> = rd.flatten().collect();
        children.sort_by_key(|c| c.file_name());
        for c in children {
            let name = c.file_name().to_string_lossy().to_string();
            let child_rel = rel.join(&name);
            let name_str = child_rel.to_string_lossy().replace('\\', "/");
            if name.starts_with('.') && name.ends_with(".panelin5k-partial") { continue; }
            if super::is_junk(&name) { continue; }
            let Ok(ft) = c.file_type() else { continue };
            if ft.is_symlink() { continue; }
            if ft.is_dir() {
                stack.push(child_rel);
            } else if ft.is_file() {
                out.push(name_str);
            }
        }
    }
    out.sort();
    out
}

/// What is already in the folder when watching starts (no initial flood).
pub fn seed(root: &Path) -> HashMap<std::path::PathBuf, (u64, u64)> {
    let mut ledger = HashMap::new();
    for rel in scan(root) {
        if let Ok(k) = stat_key(&root.join(&rel)) { ledger.insert(std::path::PathBuf::from(rel), k); }
    }
    ledger
}

/// Watch `root` until `stop`, starting from `seed()`. Each round: if a
/// session is up, scan and push everything not yet transferred; arrivals
/// from the peer are remembered so received files are not sent back.
/// Successful pushes are recorded in `sent` with what we sent, so a peer's
/// offer that names that version as its base is an edit round-trip, not a
/// clash (PROTOCOL.md §5.7, `base_mtime_ns`).
pub fn run(root: &Path, seed: HashMap<std::path::PathBuf, (u64, u64)>, link: Arc<dyn super::Link>, events: Events, stop: &Arc<AtomicBool>, arrivals: Ledger, sent: Ledger, limit: &super::send::Limiter, poll: Duration) {
    let mut ledger = seed;
    // Arrivals already folded into `ledger`: each is applied once. Re-applying an old arrival every round would reset
    // the ledger to the received version, so a later local edit would be queued again (and re-sent) every round.
    let mut folded: HashMap<std::path::PathBuf, (u64, u64)> = HashMap::new();
    while !stop.load(Ordering::Relaxed) {
        std::thread::sleep(poll);
        if stop.load(Ordering::Relaxed) { break; }
        let Some(creds) = link.session() else { continue };
        { // Fold arrivals in so received files are not sent back. They stay in
          // the arrivals ledger too: `recv::accept` consults it to tell an
          // incoming edit of a file we received from a genuine clash.
            let a = arrivals.lock().unwrap();
            for (p, k) in a.iter() {
                if folded.get(p) != Some(k) { ledger.insert(p.clone(), *k); folded.insert(p.clone(), *k); }
            }
        }
        let mut queued: Vec<(String, Option<u64>)> = Vec::new(); // (rel, base: mtime we received it with)
        for rel in scan(root) {
            let path = std::path::PathBuf::from(&rel);
            match stat_key(&root.join(&rel)) {
                Ok(k) if ledger.get(&path) != Some(&k) => {
                    // An edit round-trip marker (§5.7): when we received this
                    // path before, the offer says which version it came from.
                    let base = arrivals.lock().unwrap().get(&path).map(|(m, _)| *m);
                    queued.push((rel, base));
                    ledger.insert(path, k);
                }
                Ok(_) => {}
                Err(_) => { ledger.remove(&path); } // deleted: exchange, not sync
            }
        }
        if queued.is_empty() { continue; }
        match outbound(&creds) {
            Ok(s) => {
                let mut conn = Conn::new(s);
                let mut took_count = 0;
                for (i, (rel, base)) in queued.iter().enumerate() {
                    let mut took = false;
                    match push_one(&mut conn, root, rel, *base, (i + 1) as u32, &events, limit, &mut || took = true) {
                        Ok(_) => {
                            // The peer holds this exact version now; a later
                            // incoming offer for the path is an edit, not a clash.
                            // Ledger keys are folder-relative, like arrivals.
                            if let Ok(k) = stat_key(&root.join(rel)) {
                                sent.lock().unwrap().insert(std::path::PathBuf::from(rel), k);
                            }
                            if took { took_count += 1; }
                        }
                        Err(e) => {
                            log::warn!("files: sending {rel}: {e}");
                            (events)(super::Event::Failed { path: root.join(rel), msg: e.to_string() });
                            match e {
                                // Only this file: the others still go across. It is tried again next round, or when
                                // it changes if the peer would refuse the same offer again.
                                PushError::File { retry, .. } => { if retry { ledger.remove(Path::new(rel)); } }
                                // The connection is gone: this file and everything still queued goes next round.
                                PushError::Conn(_) => {
                                    for (rest, _) in &queued[i..] { ledger.remove(Path::new(rest)); }
                                    break;
                                }
                            }
                        }
                    }
                }
                if took_count > 0 { log::info!("files: sent {took_count} file(s) to the peer"); }
            }
            Err(e) => {
                log::info!("files: cannot connect to the peer: {e}");
                for (rel, _) in &queued {
                    (events)(super::Event::Failed { path: root.join(rel), msg: format!("no connection: {e}") });
                    ledger.remove(&std::path::PathBuf::from(rel));
                }
            }
        }
    }
}

/// Outbound connection with the files channel hello; bound to the named
/// interface when there is one (PROTOCOL.md §1).
fn outbound(creds: &Creds) -> std::io::Result<TcpStream> {
    let peer = with_scope(creds).ok_or_else(|| std::io::Error::other("interface has no index"))?;
    let mut s = match &creds.iface {
        Some(iface) => {
            let sock = socket2::Socket::new(
                socket2::Domain::for_address(peer),
                socket2::Type::STREAM,
                Some(socket2::Protocol::TCP),
            )?;
            super::sys::bind_iface(&sock, iface)?;
            sock.set_nonblocking(false)?;
            sock.connect(&peer.into())?;
            let s: TcpStream = sock.into();
            s
        }
        None => TcpStream::connect(peer)?,
    };
    s.set_nodelay(true)?;
    s.write_all(&ChannelHello {
        channel: ChannelKind::Files, stripe_index: 0, stripe_count: 1,
        session_id: creds.session_id, token: files_token(&creds.key),
    }.encode())?;
    Ok(s)
}

use std::io::Write;

/// Link-local v6 peer addresses need the scope id of the interface; fill it
/// in from the interface name when the host did not.
fn with_scope(creds: &Creds) -> Option<std::net::SocketAddr> {
    let mut peer = creds.peer;
    if let (std::net::SocketAddr::V6(a), Some(iface)) = (&peer, &creds.iface) {
        if a.scope_id() == 0 {
            let idx = super::sys::if_index(iface)?;
            peer = std::net::SocketAddr::V6(std::net::SocketAddrV6::new(*a.ip(), a.port(), a.flowinfo(), idx));
        }
    }
    Some(peer)
}
