// SPDX-License-Identifier: GPL-3.0-only
//! File exchange engine (concept `docs/file-exchange.md`).
//!
//! One **drop folder** per side; files dropped in are copied to the peer's
//! folder over the files channel (PROTOCOL.md §5.7). Exchange, not sync:
//! files are copied once, deletes are never propagated, and a file that
//! arrived is not sent back unless it is edited afterwards.
//!
//! The engine owns the transfer logic and a polling watcher. The host crates
//! (receiver, Linux sender) own the sockets: they bind the files listener to
//! their Thunderbolt interfaces, accept connections and call
//! [`Node::handle_inbound`]; outbound connections are made here from
//! [`Creds::peer`].

pub mod conn;
pub mod memory;
pub mod recv;
pub mod send;
pub mod side;
pub mod sys;
pub mod watch;

use panelin5k_protocol::channel::{ChannelHello, ChannelKind, CHANNEL_HELLO_LEN};
use panelin5k_protocol::crypto::files_token;
use std::collections::HashMap;
use std::io::{self, Read};
use std::net::{SocketAddr, TcpStream};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;
use std::time::Duration;

/// What the engine needs to reach the peer while a session is up.
#[derive(Debug, Clone)]
pub struct Creds {
    pub session_id: [u8; 16],
    pub key: [u8; 32],
    /// The peer's files-port address (link-local v6 SHOULD carry its scope id).
    pub peer: SocketAddr,
    /// Interface to scope/bind outbound connections (e.g. `thunderbolt0`).
    pub iface: Option<String>,
}

/// Session state as the engine sees it: `None` when there is no session (or
/// file exchange is off), credentials while one is up.
pub trait Link: Send + Sync {
    fn session(&self) -> Option<Creds>;
}

#[derive(Debug, Clone)]
pub enum Event {
    /// A file arrived in the drop folder.
    Received { path: PathBuf },
    /// A file was copied to the peer.
    Sent { path: PathBuf },
    /// A transfer failed; the file stays queued for the next round.
    Failed { path: PathBuf, msg: String },
    /// A transfer is under way (a few times a second): `done` of `total` bytes of `path`;
    /// `incoming` is true for a file from the peer. The end is `Sent` / `Received` / `Failed`.
    Progress { path: PathBuf, done: u64, total: u64, incoming: bool },
}

pub type Events = Arc<dyn Fn(Event) + Send + Sync>;

/// Watched state of one file: last modification we acted on.
pub(crate) type Ledger = Arc<Mutex<HashMap<PathBuf, (u64, u64)>>>;

pub struct Node {
    root: PathBuf,
    stop: Arc<AtomicBool>,
    /// Queried to verify inbound channel hellos while a session is up.
    link: Arc<dyn Link>,
    watcher: Mutex<Option<JoinHandle<()>>>,
    /// Files that arrived from the peer, so the watcher does not send them back.
    arrivals: Ledger,
    /// Files we pushed to the peer, with what we sent: a peer offer naming
    /// that version as its base is an edit of our copy, not a clash (§5.7).
    sent: Ledger,
    events: Events,
    /// Outbound transfer cap (the inbound pace is the peer's send limit).
    limit: Arc<send::Limiter>,
}

impl Node {
    /// Start watching `root` (created if missing) and pushing new and changed
    /// files to the peer whenever a session is up. Files already in the folder
    /// when watching starts are treated as already exchanged (no initial
    /// flood); use [`start_with`] to override that.
    pub fn start(root: PathBuf, link: Arc<dyn Link>, events: Events, poll: Duration) -> io::Result<Self> {
        // Seed before the thread starts: files dropped right after `start`
        // must not be mistaken for pre-existing ones.
        let initial = watch::seed(&root);
        Self::start_with(root, initial, link, events, poll)
    }

    /// Like [`start`], with an explicit initial ledger. An empty one sends
    /// everything already in the folder: right for a host whose engine only
    /// runs while a session is up (the mock sender), where "pre-existing"
    /// means "dropped before this session" and should still go across.
    pub fn start_with(root: PathBuf, initial: HashMap<PathBuf, (u64, u64)>, link: Arc<dyn Link>, events: Events, poll: Duration) -> io::Result<Self> {
        std::fs::create_dir_all(&root)?;
        let stop = Arc::new(AtomicBool::new(false));
        let (arrivals, sent): (Ledger, Ledger) = (Arc::default(), Arc::default());
        let limit = Arc::new(send::Limiter::default());
        let watcher = {
            let (root, link2, stop, arrivals, sent, events, limit) = (root.clone(), link.clone(), stop.clone(), arrivals.clone(), sent.clone(), events.clone(), limit.clone());
            Some(std::thread::Builder::new().name("files-watch".into()).spawn(move || {
                watch::run(&root, initial, link2, events, &stop, arrivals, sent, &limit, poll);
            })?)
        };
        Ok(Self { root, stop, link, watcher: Mutex::new(watcher), arrivals, sent, events, limit })
    }

    /// Cap the outbound transfer rate (bytes per second, 0 = unlimited).
    /// The default is `DEFAULT_SEND_LIMIT` (~4 Gbit/s), which keeps a large
    /// transfer from eating the video path's latency budget.
    pub fn set_send_limit(&self, bytes_per_s: u64) { self.limit.set(bytes_per_s) }

    /// Serve one inbound files connection (the peer pushes its files). Blocks;
    /// call from a thread. `peer_name` is used for conflict suffixes.
    ///
    /// Reads and verifies the 64-byte files channel hello here, so hosts can
    /// hand over the raw accepted stream.
    pub fn handle_inbound(&self, s: TcpStream, peer_name: String) {
        let mut s = s;
        let mut b = [0u8; CHANNEL_HELLO_LEN];
        if s.read_exact(&mut b).is_err() { return; }
        let Ok(h) = ChannelHello::decode(&b) else {
            log::info!("files: {peer_name} did not send a channel hello");
            return;
        };
        let ok = match self.link.session() {
            Some(c) => {
                h.channel == ChannelKind::Files
                    && h.session_id == c.session_id
                    && h.token == files_token(&c.key)
            }
            None => false,
        };
        if !ok {
            log::info!("files: rejecting inbound connection from {peer_name}");
            return;
        }
        recv::serve(&self.root, s, peer_name, &self.arrivals, &self.sent, &self.stop, &self.events);
    }

    pub fn stop(&self) {
        self.stop.store(true, Ordering::SeqCst);
        if let Some(w) = self.watcher.lock().unwrap().take() { let _ = w.join(); }
    }

    /// Files exchanged so far in this node's life (received and sent), with the version exchanged: what a host
    /// saves with [`memory::save`] so the next session does not offer them again.
    pub fn exchanged(&self) -> HashMap<PathBuf, (u64, u64)> {
        let mut m = self.sent.lock().unwrap().clone();
        m.extend(self.arrivals.lock().unwrap().iter().map(|(p, k)| (p.clone(), *k)));
        m
    }

    /// Folder shown in status and opened by the panels.
    pub fn root(&self) -> &Path { &self.root }
}

/// OS and editor bookkeeping files that never belong in an exchange (either direction): Windows folder settings and
/// thumbnail caches, macOS Finder and resource-fork files, Office lock files, temporary files.
pub fn is_junk(rel: &str) -> bool {
    let name = rel.rsplit(['/', '\\']).next().unwrap_or(rel).to_ascii_lowercase();
    matches!(name.as_str(), "desktop.ini" | "thumbs.db" | ".ds_store" | ".localized")
        || name.starts_with("._") || name.starts_with("~$") || name.ends_with(".tmp")
}

/// Namespace of a received/sent file for the ledger.
pub(crate) fn stat_key(p: &Path) -> io::Result<(u64, u64)> {
    let m = std::fs::metadata(p)?;
    Ok((mtime_ns(&m)?, m.len()))
}

/// mtime in ns since the epoch (the same number both sides compare).
pub(crate) fn mtime_ns(m: &std::fs::Metadata) -> io::Result<u64> {
    m.modified()?
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_nanos() as u64)
        .map_err(|_| io::Error::new(io::ErrorKind::InvalidData, "mtime before the epoch"))
}
