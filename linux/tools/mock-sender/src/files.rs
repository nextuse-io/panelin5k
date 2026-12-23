// SPDX-License-Identifier: GPL-3.0-only
//! The mock's file-exchange side (PROTOCOL.md §5.7): the engine
//! crate's [`panelin5k_files::side::Side`] with the mock's console output.
use panelin5k_files::side::{Side as EngineSide, SideOpts};
use panelin5k_files::{Event, Events};
use std::net::SocketAddr;
use std::path::PathBuf;
use std::sync::Arc;

pub struct Opts {
    pub root: PathBuf,
    pub quiet: bool,
    pub iface: Option<String>,
    /// Port for this side's inbound listener (0 = pick a free one).
    pub local_port: u16,
    /// The peer's files-port address.
    pub peer: SocketAddr,
    pub session_id: [u8; 16],
    pub key: [u8; 32],
    /// The peer's name, for conflict suffixes and log lines.
    pub peer_name: String,
}

pub struct Side(EngineSide);

impl Side {
    pub fn start(o: Opts) -> std::io::Result<Self> {
        let events: Option<Events> = if o.quiet { None } else {
            Some(Arc::new(move |e: Event| match e {
                Event::Received { path } => println!("files: received {}", path.display()),
                Event::Sent { path } => println!("files: sent {}", path.display()),
                Event::Failed { path, msg } => eprintln!("files: could not send {}: {msg}", path.display()),
                Event::Progress { .. } => {}
            }))
        };
        Ok(Self(EngineSide::start(SideOpts { root: o.root, iface: o.iface, local_port: o.local_port, peer: o.peer, session_id: o.session_id, key: o.key, peer_name: o.peer_name, memory: None }, events)?))
    }

    /// Stop the watcher and the inbound listener (the session is over).
    pub fn stop(&self) { self.0.stop(); }
}
