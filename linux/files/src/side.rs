// SPDX-License-Identifier: GPL-3.0-only
//! A "files side" for hosts that only run the engine while a session is up
//! (the Linux sender, the mock sender): a drop folder wired to a [`Node`]
//! with an empty initial ledger (files already in the folder are "dropped
//! earlier" and must go across), an inbound listener on the files port (the
//! peer pushes its files here) and outbound pushes at `Creds::peer`.
//!
//! Hosts with a long-lived engine (the receiver) instead use their own
//! session-driven host around the node. If the local listener port cannot be
//! bound (another files side on this machine), files can still be sent but
//! not received.
use crate::{Creds, Event, Events, Link, Node};
use socket2::{Domain, Protocol, SockAddr, Socket, Type};
use std::collections::HashMap;
use std::io;
use std::net::{IpAddr, Ipv6Addr, SocketAddr, TcpListener};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::Duration;

pub struct SideOpts {
    pub root: PathBuf,
    /// Interface to bind the listener and outbound sockets to (e.g. `thunderbolt0`); best-effort.
    pub iface: Option<String>,
    /// Port for this side's inbound listener (0 = pick a free one).
    pub local_port: u16,
    /// The peer's files-port address.
    pub peer: SocketAddr,
    pub session_id: [u8; 16],
    pub key: [u8; 32],
    /// The peer's name, for conflict suffixes.
    pub peer_name: String,
    /// Where to remember the exchanged files between sessions (`memory.rs`). With it, a file that arrived or was sent
    /// is not offered again by the next session or after a restart; without it, a session starts with an empty ledger
    /// and everything already in the folder goes across.
    pub memory: Option<PathBuf>,
}

struct StaticLink(Option<Creds>);
impl Link for StaticLink {
    fn session(&self) -> Option<Creds> { self.0.clone() }
}

pub struct Side {
    node: Arc<Node>,
    stop: Arc<AtomicBool>,
    /// The inbound listener bound? Else files can be sent but not received.
    listening: bool,
    memory: Option<(PathBuf, PathBuf)>,
    /// What the memory held when this session started (still matching): kept in what is saved.
    seed: Arc<HashMap<PathBuf, (u64, u64)>>,
}

impl Side {
    /// Start the drop folder and listener. `events` gets the transfers; pass
    /// [`default_events`] for the plain "files: sent/received" log lines.
    pub fn start(o: SideOpts, events: Option<Events>) -> io::Result<Self> {
        let events = events.unwrap_or_else(|| Arc::new(default_events));
        let creds = Creds { session_id: o.session_id, key: o.key, peer: o.peer, iface: o.iface.clone() };
        let initial = o.memory.as_deref().map(|m| super::memory::load(m, &o.root)).unwrap_or_default();
        let memory = o.memory.map(|m| (m, o.root.clone()));
        let seed = Arc::new(initial.clone());
        let node: Arc<Node> = Arc::new(Node::start_with(o.root, initial, Arc::new(StaticLink(Some(creds))), events, Duration::from_millis(500))?);
        let stop = Arc::new(AtomicBool::new(false));
        if let Some((m, root)) = memory.clone() {
            // Keep the memory current while the session runs (an app that dies must not forget what arrived).
            let (n, st, seed) = (node.clone(), stop.clone(), seed.clone());
            std::thread::Builder::new().name("files-memory".into()).spawn(move || {
                let mut last = HashMap::new();
                while !st.load(Ordering::Relaxed) {
                    let mut now = (*seed).clone();
                    now.extend(n.exchanged());
                    if now != last { let _ = super::memory::save(&m, &root, &now); last = now; }
                    std::thread::sleep(Duration::from_millis(200));
                }
            })?;
        }
        let listening;
        match bind_local(o.local_port, o.iface.as_deref()) {
            Ok(l) => {
                listening = true;
                let _ = l.set_nonblocking(true);
                let (n, st, peer_name) = (node.clone(), stop.clone(), o.peer_name);
                std::thread::Builder::new().name("files-listen".into()).spawn(move || {
                    while !st.load(Ordering::Relaxed) {
                        match l.accept() {
                            Ok((c, _)) => {
                                let _ = c.set_nonblocking(false);
                                let (n, pn) = (n.clone(), peer_name.clone());
                                std::thread::spawn(move || n.handle_inbound(c, pn));
                            }
                            Err(e) if e.kind() == io::ErrorKind::WouldBlock => std::thread::sleep(Duration::from_millis(20)),
                            Err(e) => { log::warn!("files: accept: {e}"); std::thread::sleep(Duration::from_secs(1)); }
                        }
                    }
                })?;
            }
            Err(e) => {
                log::warn!("files: cannot listen on port {} ({e}); files can be sent but not received", o.local_port);
                listening = false;
            }
        }
        Ok(Self { node, stop, listening, memory, seed })
    }

    /// The inbound listener bound? Files can be sent but not received when it is not.
    pub fn listener_up(&self) -> bool { self.listening }

    /// Stop the watcher and the inbound listener (the session is over).
    pub fn stop(&self) {
        self.stop.store(true, Ordering::SeqCst);
        self.node.stop();
        if let Some((m, root)) = &self.memory {
            let mut all = (*self.seed).clone();
            all.extend(self.node.exchanged());
            let _ = super::memory::save(m, root, &all);
        }
    }

    /// The drop folder, for status lines.
    pub fn root(&self) -> &std::path::Path { self.node.root() }
}

/// The plain log lines a host can reuse for its [`Event`]s.
pub fn default_events(e: Event) {
    match e {
        Event::Received { path } => log::info!("files: received {}", path.display()),
        Event::Sent { path } => log::info!("files: sent {}", path.display()),
        Event::Failed { path, msg } => log::warn!("files: could not send {}: {msg}", path.display()),
        Event::Progress { .. } => {}
    }
}

/// Dual-stack listener; `iface` is bound best-effort like the outbound sockets.
fn bind_local(port: u16, iface: Option<&str>) -> io::Result<TcpListener> {
    let addr = SocketAddr::new(IpAddr::V6(Ipv6Addr::UNSPECIFIED), port);
    let s = Socket::new(Domain::for_address(addr), Type::STREAM, Some(Protocol::TCP))?;
    #[cfg(unix)] // on Windows SO_REUSEADDR would let another process share the port
    s.set_reuse_address(true)?;
    s.set_only_v6(false)?;
    if let Some(i) = iface { let _ = super::sys::bind_iface(&s, i); }
    s.bind(&SockAddr::from(addr))?;
    s.listen(8)?;
    Ok(s.into())
}

/// The default drop folder: `$XDG_DESKTOP_DIR/Panelin5K Drop` (user-dirs
/// sets it with a `$HOME` prefix), else `~/Desktop/Panelin5K Drop`.
/// `docs/file-exchange.md` picked Desktop over Documents: most findable.
pub fn default_root() -> Option<PathBuf> {
    if let Some(d) = std::env::var_os("XDG_DESKTOP_DIR") {
        return Some(expand_tilde(&PathBuf::from(d)).join("Panelin5K Drop"));
    }
    std::env::var_os("HOME").map(|h| PathBuf::from(h).join("Desktop").join("Panelin5K Drop"))
}

fn expand_tilde(p: &PathBuf) -> PathBuf {
    match p.to_string_lossy().strip_prefix("~/") {
        Some(rest) => std::env::var_os("HOME").map(|h| PathBuf::from(h).join(rest)).unwrap_or_else(|| p.clone()),
        None => p.clone(),
    }
}
