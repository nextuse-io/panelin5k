// SPDX-License-Identifier: GPL-3.0-only
//! File exchange (`docs/file-exchange.md`): the drop folder on this PC, both directions, over the files channel.
//!
//! The transfer engine is the shared `panelin5k-files` crate (watcher, resume, conflict rules, flow control); this module is
//! the Windows glue:
//! - [`resolve_root`] / [`validate_folder`]: where the drop folder is (default `Desktop\Panelin5K Drop`, changeable) and which
//!   folders are refused (a drive root would send the whole disk).
//! - [`FilesHook`]: a [`SessionHook`] that starts the engine's [`Side`] when a session with the `files` capability is up and stops it
//!   when the session ends. Its transfer events leave as engine events (`{"event":"files", ...}`, below).
//! - [`run_files_only`]: a session without the screen (`connect ID files`): handshake, no virtual display, no capture, no `start`;
//!   the control connection stays open until the receiver says bye or the engine stops it.
//!
//! Events (`"event":"files"`, `"kind"`):
//!
//! | kind | fields |
//! |---|---|
//! | `session` | `active`, `folder`, `peer`, `listening` (can the receiver push files here?), `files_only` |
//! | `progress` | `name` (folder-relative), `done`, `total`, `incoming` |
//! | `received` | `name`, `path`, `peer` |
//! | `sent` | `name`, `path` |
//! | `failed` | `name`, `message` |
use crate::engine::settings::Settings;
use crate::engine::{Sink, SessionHook};
use crate::link::Authed;
use panelin5k_protocol::control::Control;
use crate::session::Connected;
use crate::{applog, link, Res};
use panelin5k_files::side::{Side, SideOpts};
use panelin5k_files::{Event, Events};
use serde_json::{json, Value};
use std::fmt;
use std::net::{IpAddr, SocketAddr};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

pub const DROP_NAME: &str = "Panelin5K Drop";

/// What a session needs to run the files channel (the secrets of one session; the key never appears in logs).
#[derive(Clone)]
pub struct FilesLink {
    pub session_id: [u8; 16],
    pub key: [u8; 32],
    /// The receiver's address (control connection); its files port is the protocol's fixed one.
    pub peer: IpAddr,
    /// The scope id of a link-local address (0 when none).
    pub scope: u32,
}

impl fmt::Debug for FilesLink {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result { write!(f, "FilesLink({}%{})", self.peer, self.scope) }
}

impl FilesLink {
    /// `Some` when the sender offered files and the receiver agreed (`files` in its capabilities).
    pub fn of(a: &Authed, offered: bool) -> Option<FilesLink> {
        if !offered || !a.receiver_caps.iter().any(|c| c == "files") { return None; }
        let scope = match a.ctl_addr { SocketAddr::V6(v6) => v6.scope_id(), _ => 0 };
        Some(FilesLink { session_id: a.session_id, key: a.key, peer: a.ctl_addr.ip(), scope })
    }

    fn peer_addr(&self, port: u16) -> SocketAddr {
        match self.peer {
            IpAddr::V6(v6) => SocketAddr::V6(std::net::SocketAddrV6::new(v6, port, 0, self.scope)),
            v4 => SocketAddr::new(v4, port),
        }
    }
}

// ---------- the drop folder ----------

/// The user's Desktop (a redirected one included), falling back to `%USERPROFILE%\Desktop`.
pub fn desktop_dir() -> Option<PathBuf> {
    known_desktop().or_else(|| std::env::var_os("USERPROFILE").map(|h| PathBuf::from(h).join("Desktop")))
}

#[cfg(windows)]
fn known_desktop() -> Option<PathBuf> {
    use std::os::windows::ffi::OsStringExt;
    use windows_sys::Win32::System::Com::CoTaskMemFree;
    use windows_sys::Win32::UI::Shell::{FOLDERID_Desktop, SHGetKnownFolderPath};
    unsafe {
        let mut p: *mut u16 = std::ptr::null_mut();
        if SHGetKnownFolderPath(&FOLDERID_Desktop, 0, std::ptr::null_mut(), &mut p) != 0 || p.is_null() { return None; }
        let mut n = 0;
        while *p.add(n) != 0 { n += 1; }
        let s = std::ffi::OsString::from_wide(std::slice::from_raw_parts(p, n));
        CoTaskMemFree(p as *const _);
        Some(PathBuf::from(s))
    }
}

#[cfg(not(windows))]
fn known_desktop() -> Option<PathBuf> { None }

/// `%NAME%` references and a leading `~` expanded; surrounding quotes and spaces removed.
pub fn expand(path: &str) -> String {
    let t = path.trim().trim_matches('"').trim();
    let mut out = String::new();
    let mut rest = t;
    if let Some(r) = t.strip_prefix('~') {
        if r.is_empty() || r.starts_with(['\\', '/']) {
            if let Some(h) = std::env::var_os("USERPROFILE") { out.push_str(&h.to_string_lossy()); rest = r; }
        }
    }
    while let Some(i) = rest.find('%') {
        out.push_str(&rest[..i]);
        match rest[i + 1..].find('%') {
            Some(j) => {
                let name = &rest[i + 1..i + 1 + j];
                match std::env::var(name) { Ok(v) if !name.is_empty() => out.push_str(&v), _ => out.push_str(&rest[i..i + j + 2]) }
                rest = &rest[i + j + 2..];
            }
            None => { out.push_str(&rest[i..]); rest = ""; }
        }
    }
    out.push_str(rest);
    out
}

/// The drop folder for a settings value (`None` or empty = the default under `desktop`).
pub fn resolve_root_in(setting: Option<&str>, desktop: Option<&Path>) -> Option<PathBuf> {
    match setting.map(str::trim).filter(|s| !s.is_empty()) {
        Some(s) => Some(PathBuf::from(expand(s))),
        None => desktop.map(|d| d.join(DROP_NAME)),
    }
}

pub fn resolve_root(setting: Option<&str>) -> Option<PathBuf> { resolve_root_in(setting, desktop_dir().as_deref()) }

/// Checks a folder typed or picked by the user; returns the cleaned path text to store.
/// Refused: not absolute, a drive root (the whole disk would be offered to the iMac), the profile folder or the Desktop itself,
/// and an existing file.
pub fn validate_folder_in(input: &str, profile: Option<&Path>, desktop: Option<&Path>) -> Result<String, String> {
    let p = PathBuf::from(expand(input));
    if p.as_os_str().is_empty() { return Err("Choose a folder.".into()); }
    if !p.is_absolute() { return Err("Use a full folder path such as C:\\Users\\you\\Documents\\Drop.".into()); }
    let norm = |q: &Path| q.to_string_lossy().trim_end_matches(['\\', '/']).to_ascii_lowercase();
    if p.components().filter(|c| matches!(c, std::path::Component::Normal(_))).count() == 0 {
        return Err("A whole drive cannot be the drop folder. Pick or create a folder for it.".into());
    }
    for protected in [profile, desktop].into_iter().flatten() {
        if norm(&p) == norm(protected) { return Err("Pick a folder inside it, not that folder itself: everything in it would be sent.".into()); }
    }
    if p.is_file() { return Err("That is a file, not a folder.".into()); }
    Ok(p.to_string_lossy().trim_end_matches(['\\', '/']).to_string())
}

pub fn validate_folder(input: &str) -> Result<String, String> {
    let profile = std::env::var_os("USERPROFILE").map(PathBuf::from);
    validate_folder_in(input, profile.as_deref(), desktop_dir().as_deref())
}

// ---------- events ----------

fn rel_name(root: &Path, p: &Path) -> String {
    p.strip_prefix(root).unwrap_or(p).to_string_lossy().replace('\\', "/")
}

/// An engine event for one transfer event of the files crate.
pub fn event_json(root: &Path, peer: &str, e: &Event) -> Value {
    match e {
        Event::Progress { path, done, total, incoming } => json!({ "event": "files", "kind": "progress", "name": rel_name(root, path), "done": done, "total": total, "incoming": incoming }),
        Event::Received { path } => json!({ "event": "files", "kind": "received", "name": rel_name(root, path), "path": path.display().to_string(), "peer": peer }),
        Event::Sent { path } => json!({ "event": "files", "kind": "sent", "name": rel_name(root, path), "path": path.display().to_string() }),
        Event::Failed { path, msg } => json!({ "event": "files", "kind": "failed", "name": rel_name(root, path), "message": msg }),
    }
}

// ---------- the hook ----------

/// Ports of the files channel; tests move them off the protocol's fixed ones.
#[derive(Clone, Copy)]
pub struct Ports { pub local: u16, pub peer: u16 }

impl Default for Ports { fn default() -> Self { Self { local: panelin5k_protocol::PORT_FILES, peer: panelin5k_protocol::PORT_FILES } } }

pub struct FilesHook {
    dir: PathBuf,
    sink: Sink,
    ports: Ports,
    side: Mutex<Option<(Side, PathBuf)>>,
}

impl FilesHook {
    /// `dir`: where `settings.json` is (the hook reads the drop folder from it whenever a session starts).
    pub fn new(dir: PathBuf, sink: Sink) -> Arc<Self> { Self::with_ports(dir, sink, Ports::default()) }

    pub fn with_ports(dir: PathBuf, sink: Sink, ports: Ports) -> Arc<Self> {
        init_log();
        Arc::new(Self { dir, sink, ports, side: Mutex::new(None) })
    }
}

impl SessionHook for FilesHook {
    fn on_session_start(&self, s: &Connected, _ctl: &Arc<crate::ctl::Ctl>) {
        let Some(link) = &s.files else { return };
        let (settings, _) = Settings::load(&self.dir);
        let Some(root) = resolve_root(settings.files_folder.as_deref()) else {
            (self.sink)(json!({ "event": "error", "code": "files", "message": "File exchange: the Desktop folder could not be found." }));
            return;
        };
        let peer = s.receiver_name.clone();
        let events: Events = {
            let (sink, root, peer) = (self.sink.clone(), root.clone(), peer.clone());
            Arc::new(move |e: Event| sink(event_json(&root, &peer, &e)))
        };
        let opts = SideOpts { root: root.clone(), iface: None, local_port: self.ports.local, peer: link.peer_addr(self.ports.peer),
            session_id: link.session_id, key: link.key, peer_name: peer.clone(), memory: Some(self.dir.join("files-exchanged")) };
        match Side::start(opts, Some(events)) {
            Ok(side) => {
                applog::info(&format!("files: drop folder {} with {peer} ({})", root.display(), if side.listener_up() { "both directions" } else { "sending only: the files port is taken" }));
                (self.sink)(json!({ "event": "files", "kind": "session", "active": true, "folder": root.display().to_string(), "peer": peer,
                    "listening": side.listener_up(), "files_only": s.files_only }));
                *self.side.lock().unwrap() = Some((side, root));
            }
            Err(e) => {
                applog::error(&format!("files: cannot start in {}: {e}", root.display()));
                (self.sink)(json!({ "event": "error", "code": "files", "message": format!("File exchange could not start in {}: {e}", root.display()) }));
            }
        }
    }

    fn on_session_stop(&self, s: &Connected, _outcome: &str) {
        if let Some((side, root)) = self.side.lock().unwrap().take() {
            side.stop();
            (self.sink)(json!({ "event": "files", "kind": "session", "active": false, "folder": root.display().to_string(), "peer": s.receiver_name }));
        }
    }
}

/// The engine crate logs through `log`; send its lines to the app log.
fn init_log() {
    struct L;
    impl log::Log for L {
        fn enabled(&self, m: &log::Metadata) -> bool { m.level() <= log::Level::Info }
        fn log(&self, r: &log::Record) {
            if !self.enabled(r.metadata()) { return; }
            let line = format!("{}", r.args());
            match r.level() { log::Level::Error => applog::error(&line), log::Level::Warn => applog::warn(&line), _ => applog::info(&line) }
        }
        fn flush(&self) {}
    }
    if log::set_logger(&L).is_ok() { log::set_max_level(log::LevelFilter::Info); }
}

// ---------- a session without the screen ----------

/// `connect ID files`: handshake (pairing included), then only the control connection stays open while the drop folders
/// exchange files. Ends when the receiver says bye (the report says so), `stop` is set, or the connection is lost.
pub fn run_files_only(authed: Authed, stop: &Arc<AtomicBool>, on_connected: &mut dyn FnMut(&Connected)) -> Res<crate::stream::Report> {
    let files = FilesLink::of(&authed, true);
    if files.is_none() { return Err("The receiver does not offer file exchange (it is switched off there).".into()); }
    on_connected(&Connected { receiver_id: authed.receiver_id.clone(), receiver_name: authed.receiver_name.clone(),
        display: (authed.display.w, authed.display.h, authed.display.hz), stripes: authed.stripes, caps: authed.receiver_caps.clone(), audio: None, files, files_only: true, capture: None });
    let mut control = authed.control;
    let (tx, rx) = std::sync::mpsc::channel();
    let mut reader = control.try_clone()?;
    std::thread::spawn(move || loop {
        match link::recv(&mut reader) { Ok(m) => { if tx.send(Ok(m)).is_err() { break } } Err(e) => { let _ = tx.send(Err(e.to_string())); break } }
    });
    let t0 = std::time::Instant::now();
    let mut end = String::from("stopped");
    let mut result: Res<()> = Ok(());
    // The receiver ends a session after 3 s without traffic (§8): a ping every second keeps it alive.
    let mut last_ping = std::time::Instant::now() - Duration::from_secs(1);
    while !stop.load(Ordering::SeqCst) {
        if last_ping.elapsed() >= Duration::from_secs(1) {
            if let Err(e) = link::send(&mut control, &Control::Ping { t1: link::now_ns() }) { result = Err(format!("control channel closed: {e}").into()); break; }
            last_ping = std::time::Instant::now();
        }
        match rx.recv_timeout(Duration::from_millis(100)) {
            Ok(Ok(Control::Bye { reason })) => { end = format!("receiver said bye: {reason}"); break }
            Ok(Ok(Control::Error { code, msg })) => { result = Err(format!("receiver error: {code} {msg}").into()); break }
            Ok(Ok(_)) => {} // pongs and the receiver's own messages
            Ok(Err(e)) => { result = Err(format!("control channel closed: {e}").into()); break }
            Err(std::sync::mpsc::RecvTimeoutError::Timeout) => {}
            Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => break,
        }
    }
    let _ = link::send(&mut control, &Control::Bye { reason: "done".into() });
    result?;
    Ok(crate::stream::Report { end, secs: t0.elapsed().as_secs_f64(), ..Default::default() })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn d(s: &str) -> Option<PathBuf> { Some(PathBuf::from(s)) }

    #[test]
    fn default_folder_is_on_the_desktop() {
        assert_eq!(resolve_root_in(None, d("C:\\Users\\a\\Desktop").as_deref()), d("C:\\Users\\a\\Desktop\\Panelin5K Drop"));
        assert_eq!(resolve_root_in(Some("  "), d("C:\\Users\\a\\Desktop").as_deref()), d("C:\\Users\\a\\Desktop\\Panelin5K Drop"));
        assert_eq!(resolve_root_in(None, None), None);
        assert_eq!(resolve_root_in(Some("D:\\Share"), d("C:\\x").as_deref()), d("D:\\Share"));
        assert_eq!(resolve_root_in(Some("\"D:\\My Share\""), None), d("D:\\My Share"));
    }

    #[test]
    fn variables_are_expanded() {
        std::env::set_var("P5K_TEST_VAR", "C:\\Data");
        assert_eq!(expand("%P5K_TEST_VAR%\\Drop"), "C:\\Data\\Drop");
        assert_eq!(expand("%P5K_NO_SUCH_VAR_X%\\Drop"), "%P5K_NO_SUCH_VAR_X%\\Drop");
        assert_eq!(expand("100%"), "100%");
        assert_eq!(expand("a%%b"), "a%%b");
        assert_eq!(expand("D:\\x"), "D:\\x");
    }

    #[test]
    fn folder_validation() {
        let (prof, desk) = (d("C:\\Users\\a"), d("C:\\Users\\a\\Desktop"));
        let v = |s: &str| validate_folder_in(s, prof.as_deref(), desk.as_deref());
        assert_eq!(v("D:\\Drop\\").unwrap(), "D:\\Drop");
        assert_eq!(v("C:\\Users\\a\\Documents\\Drop").unwrap(), "C:\\Users\\a\\Documents\\Drop");
        assert!(v("").is_err());
        assert!(v("Drop").is_err(), "relative");
        assert!(v("C:\\").is_err(), "drive root");
        assert!(v("D:").is_err());
        assert!(v("c:\\users\\A\\").is_err(), "the profile itself, any case");
        assert!(v("C:\\Users\\a\\Desktop").is_err());
    }

    #[test]
    fn events_carry_folder_relative_names() {
        let root = PathBuf::from("C:\\Drop");
        let e = event_json(&root, "iMac", &Event::Received { path: root.join("sub").join("a.txt") });
        assert_eq!((e["kind"].as_str(), e["name"].as_str(), e["peer"].as_str()), (Some("received"), Some("sub/a.txt"), Some("iMac")));
        let e = event_json(&root, "iMac", &Event::Progress { path: root.join("b.bin"), done: 5, total: 10, incoming: true });
        assert_eq!((e["done"].as_u64(), e["total"].as_u64(), e["incoming"].as_bool()), (Some(5), Some(10), Some(true)));
        let e = event_json(&root, "iMac", &Event::Failed { path: root.join("c"), msg: "boom".into() });
        assert_eq!(e["message"], "boom");
    }

    #[test]
    fn link_keeps_the_scope_and_never_prints_the_key() {
        let l = FilesLink { session_id: [1; 16], key: [9; 32], peer: "fe80::1".parse().unwrap(), scope: 7 };
        let a = l.peer_addr(47803);
        assert_eq!(a.port(), 47803);
        match a { SocketAddr::V6(v) => assert_eq!(v.scope_id(), 7), _ => panic!() }
        assert!(!format!("{l:?}").contains('9'));
    }
}
