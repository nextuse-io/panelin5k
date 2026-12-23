// SPDX-License-Identifier: GPL-3.0-only
//! File exchange host (`docs/file-exchange.md`): owns the drop
//! folder, the engine [`Node`] and the current session's exchange credentials.
//! Listeners live in `server.rs`; this module answers "is a session up and is
//! exchange on for it?" and turns engine events into notifications.
use panelin5k_files::{Creds, Event, Node};
use panelin5k_protocol::PORT_FILES;
use std::io;
use std::net::{IpAddr, SocketAddr};
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::Duration;

/// The current session's file-exchange state (cleared when the session ends).
#[derive(Clone)]
pub struct Session {
    pub session_id: [u8; 16],
    pub key: [u8; 32],
    /// The sender's address, learned from its control connection.
    pub peer: IpAddr,
    pub iface: Option<String>,
    /// Exchange is on for this sender (its hello offers `files` and the user has not switched it off).
    pub enabled: bool,
    /// The sender's name, for conflict suffixes and log lines.
    pub name: String,
}

pub struct Host {
    /// Replaced when the drop folder is changed at run time (`set_root`).
    node: Mutex<Arc<Node>>,
    session: Arc<Mutex<Option<Session>>>,
}

impl Host {
    /// Watch `root` (the drop folder). Poll interval: the folder is scanned
    /// this often; sub-second keeps the felt latency low without burning CPU.
    pub fn start(root: PathBuf) -> io::Result<Arc<Self>> {
        let session: Arc<Mutex<Option<Session>>> = Arc::default();
        let node = Self::node(root, &session)?;
        Ok(Arc::new(Self { node: Mutex::new(Arc::new(node)), session }))
    }

    fn node(root: PathBuf, session: &Arc<Mutex<Option<Session>>>) -> io::Result<Node> {
        let link = Arc::new(HostLink { session: session.clone() });
        Node::start(root, link as Arc<dyn panelin5k_files::Link>, Arc::new(|e| notify(e)), Duration::from_millis(500))
    }

    /// Watch another folder from now on. The new folder is opened first, so a folder that cannot be used leaves
    /// the old one running; transfers in progress on the old folder end.
    pub fn set_root(&self, root: PathBuf) -> io::Result<()> {
        if self.root() == root { return Ok(()); }
        let new = Arc::new(Self::node(root, &self.session)?);
        let old = std::mem::replace(&mut *self.node.lock().unwrap(), new);
        old.stop();
        Ok(())
    }

    /// A session started (or its exchange setting changed): the watcher picks
    /// this up on its next round.
    pub fn set_session(&self, s: Option<Session>) { *self.session.lock().unwrap() = s; }

    /// File exchange off entirely (cfg.files = false or the watcher failed):
    /// a host that answers every Link query with `None`. Its root is never read.
    pub fn disabled() -> Arc<Self> {
        // Unwrap is fine: the fallback root is an empty temp path the watcher
        // can always create; if that fails there is nothing to fall back to.
        Self::start(std::env::temp_dir().join("panelin5k-drop-disabled")).expect("files host fallback")
    }

    pub fn session(&self) -> Option<Session> { self.session.lock().unwrap().clone() }

    /// The drop folder, for `status` and the panels.
    pub fn root(&self) -> PathBuf { self.node.lock().unwrap().root().to_path_buf() }

    /// Serve one inbound files connection; blocks, so call from a thread.
    /// The channel hello is read and verified here.
    pub fn handle_inbound(&self, s: std::net::TcpStream, peer_name: String) {
        let node = self.node.lock().unwrap().clone();
        node.handle_inbound(s, peer_name);
    }
}

impl panelin5k_files::Link for HostLink {
    fn session(&self) -> Option<Creds> {
        let s = self.session.lock().unwrap().clone()?;
        if !s.enabled { return None; }
        Some(Creds {
            session_id: s.session_id,
            key: s.key,
            // The sender's files port is fixed by the protocol (§5.7).
            peer: SocketAddr::new(s.peer, PORT_FILES),
            iface: s.iface,
        })
    }
}

struct HostLink {
    session: Arc<Mutex<Option<Session>>>,
}

/// A file arrived or a transfer failed: a desktop notification.
fn notify(e: Event) {
    if matches!(e, Event::Progress { .. }) { return; }
    let (title, body) = match &e {
        Event::Received { path } => ("Panelin5K", format!("File received: {}", file_name(path))),
        Event::Sent { path } => ("Panelin5K", format!("File sent: {}", file_name(path))),
        Event::Failed { path, msg } => ("Panelin5K", format!("Could not send {}: {msg}", file_name(path))),
        Event::Progress { .. } => return,
    };
    // Off the engine threads: notify-send is a process.
    std::thread::Builder::new().name("files-notify".into()).spawn(move || {
        let _ = std::process::Command::new("notify-send")
            .args(["-a", "Panelin5K", "-i", "folder-remote", "-t", "4000", title, &body])
            .spawn();
    }).ok();
}

fn file_name(p: &std::path::Path) -> String {
    p.file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or_else(|| p.display().to_string())
}

/// The default drop folder: the desktop (`docs/file-exchange.md`).
pub fn default_root() -> Option<PathBuf> {
    panelin5k_files::side::default_root()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn default_drop_folder_is_on_the_desktop() {
        std::env::remove_var("XDG_DESKTOP_DIR");
        let root = default_root().unwrap();
        assert!(root.ends_with("Desktop/Panelin5K Drop"), "{root:?}");
    }
}
