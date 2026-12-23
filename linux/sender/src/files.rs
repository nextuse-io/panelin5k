// SPDX-License-Identifier: GPL-3.0-only
//! File exchange for the Linux sender (PROTOCOL.md §5.7): the
//! engine crate's side wired to the receiver's files port while a session
//! is up. Progress shows as log lines and a desktop notification on arrival.
pub use panelin5k_files::side::default_root;
pub use panelin5k_files::side::Side;

use panelin5k_files::side::SideOpts;
use panelin5k_files::{Event, Events};
use std::net::SocketAddr;
use std::path::PathBuf;
use std::sync::Arc;

/// Start the drop folder for a session. `root`: None uses the desktop
/// default. The inbound listener is at the protocol's fixed sender files
/// port, bound to the session's interface if there is one.
pub fn start(root: Option<PathBuf>, iface: Option<String>, ctl_addr: SocketAddr, session_id: [u8; 16], key: [u8; 32], peer_name: &str, quiet: bool, memory: Option<PathBuf>) -> Result<Side, String> {
    let root = match root.or_else(default_root) {
        Some(r) => r,
        None => return Err("file exchange: no HOME, cannot place the drop folder".into()),
    };
    let peer = SocketAddr::new(ctl_addr.ip(), panelin5k_protocol::PORT_FILES);
    let peer_name = peer_name.to_string();
    let notif = peer_name.clone();
    let events: Events = Arc::new(move |e: Event| match e {
        Event::Received { path } => {
            if !quiet { eprintln!("files: received {}", path.display()); }
            // The user may be looking at the other screen: notify even when --quiet.
            let _ = std::process::Command::new("notify-send").args(["-a", "Panelin5K", "-i", "document-save", "-t", "4000",
                "Panelin5K", &format!("{}: {}", notif, path.display())]).spawn();
        }
        Event::Sent { path } => { if !quiet { eprintln!("files: sent {}", path.display()); } }
        Event::Failed { path, msg } => eprintln!("files: could not send {}: {msg}", path.display()),
        Event::Progress { .. } => {}
    });
    Side::start(SideOpts { root: root.clone(), iface, local_port: panelin5k_protocol::PORT_FILES, peer, session_id, key, peer_name, memory }, Some(events))
        .map_err(|e| format!("file exchange: {e}"))
}
