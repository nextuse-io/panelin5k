// SPDX-License-Identifier: GPL-3.0-only
//! The display service: creates and removes the one Panelin5K virtual display for the unelevated app.
//!
//! * `Shared` is the state and the rules (one display at a time, owned by the connection that created it, removed when
//!   that connection ends or the service stops). It talks to the system only through the `Backend` trait, so the rules
//!   are tested with a fake.
//! * `serve_connection` runs the line protocol of `panelin5k_windows::vdproto` over any reader and writer.
//! * `pipe` (Windows) is the named pipe: its access list, the client checks and the accept loop.
//!
//! The service accepts no paths, no command lines and no device ids: see `vdproto` for what a request can contain.
use panelin5k_windows::applog;
use panelin5k_windows::vdisplay::{create_display, DisplaySpec};
use panelin5k_windows::vdproto::{self, DisplayInfo, Request, Response, MAX_LINE, PROTO_VERSION};
use std::io::{BufRead, Read, Write};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Mutex;
use std::time::{Duration, Instant};

#[cfg(windows)]
pub mod pipe;

/// Makes the display. The returned value removes it when dropped.
pub trait Backend: Send + Sync + 'static {
    /// `Err((code, message))`: `code` is `driver` or `failed`.
    fn create(&self, spec: &DisplaySpec, instance: &str) -> Result<Box<dyn Send>, (String, String)>;
}

/// The real thing: our IddCx driver or the Virtual Display Driver (`vdisplay::create_display`).
pub struct SystemBackend;

impl Backend for SystemBackend {
    fn create(&self, spec: &DisplaySpec, instance: &str) -> Result<Box<dyn Send>, (String, String)> {
        // A device with this name that is still going away makes the first attempt fail: try again for a few seconds.
        let end = Instant::now() + Duration::from_secs(5);
        loop {
            match create_display(spec, instance, Duration::from_secs(15)) {
                Ok(d) => return Ok(Box::new(d)),
                Err(e) if e.contains("0x800700b7") && Instant::now() < end => std::thread::sleep(Duration::from_millis(250)),
                Err(e) => return Err((if e.contains("could not be started") || e.contains("timed out") { "driver" } else { "failed" }.into(), e)),
            }
        }
    }
}

struct Held {
    conn: u64,
    info: DisplayInfo,
    since: Instant,
    _device: Box<dyn Send>,
}

/// The Virtual Display Driver device must be off while nothing streams: a crash may have left it on.
pub fn disable_leftover() {
    if let Some(id) = panelin5k_windows::vdd::owned_instance() {
        if let Err(e) = panelin5k_windows::vdd::disable(&id) { applog::warn(&format!("service: {e}")); }
    }
}

pub struct Shared {
    backend: Box<dyn Backend>,
    held: Mutex<Option<Held>>,
    next_conn: AtomicU64,
}

impl Shared {
    pub fn new(backend: impl Backend) -> Self { Shared { backend: Box::new(backend), held: Mutex::new(None), next_conn: AtomicU64::new(1) } }

    pub fn new_connection(&self) -> u64 { self.next_conn.fetch_add(1, Ordering::SeqCst) }

    /// The one display, if any: `(owner connection, instance)`.
    pub fn current(&self) -> Option<(u64, String)> { self.held.lock().unwrap().as_ref().map(|h| (h.conn, h.info.instance.clone())) }

    pub fn handle(&self, conn: u64, req: Request) -> Response {
        match req {
            Request::Hello => Response { ok: true, proto: Some(PROTO_VERSION), version: Some(env!("CARGO_PKG_VERSION").into()), ..Default::default() },
            Request::Status => {
                let g = self.held.lock().unwrap();
                let mut r = Response::ok();
                r.display = g.as_ref().filter(|h| h.conn == conn).map(|h| DisplayInfo { age_ms: h.since.elapsed().as_millis() as u64, ..h.info.clone() });
                r
            }
            Request::Remove => {
                let mut g = self.held.lock().unwrap();
                if g.as_ref().is_some_and(|h| h.conn == conn) {
                    let h = g.take().unwrap();
                    applog::info(&format!("service: removing the display {} on request", h.info.instance));
                    drop(h); // the device is removed here, before the answer
                }
                Response::ok()
            }
            Request::Create(a) => {
                let spec = match a.validate() { Ok(s) => s, Err(e) => return Response::fail("bad_request", e) };
                let mut g = self.held.lock().unwrap();
                if let Some(h) = g.as_ref() {
                    if h.conn != conn {
                        return Response::fail("busy", format!("{} is already streaming", h.info.instance));
                    }
                    applog::info(&format!("service: replacing the display {}", h.info.instance));
                    g.take(); // this connection asks again: the old display goes first
                }
                applog::info(&format!("service: creating {} ({}x{}@{}, {} ppi)", a.instance, spec.width, spec.height, spec.hz, spec.ppi));
                match self.backend.create(&spec, &a.instance) {
                    Ok(device) => {
                        let info = DisplayInfo { instance: a.instance, width: spec.width, height: spec.height, hz: spec.hz, age_ms: 0 };
                        *g = Some(Held { conn, info: info.clone(), since: Instant::now(), _device: device });
                        Response { ok: true, display: Some(info), ..Default::default() }
                    }
                    Err((code, msg)) => {
                        applog::warn(&format!("service: create failed: {msg}"));
                        Response::fail(&code, msg)
                    }
                }
            }
        }
    }

    /// The connection ended (the app closed it, crashed or was killed): its display goes.
    pub fn release(&self, conn: u64) {
        let mut g = self.held.lock().unwrap();
        if g.as_ref().is_some_and(|h| h.conn == conn) {
            let h = g.take().unwrap();
            applog::info(&format!("service: the client of {} is gone: display removed", h.info.instance));
        }
    }

    /// The service stops: whatever display exists goes.
    pub fn shutdown(&self) {
        if let Some(h) = self.held.lock().unwrap().take() { applog::info(&format!("service: stopping: display {} removed", h.info.instance)); }
    }
}

/// Serves one client until it closes the connection or the stream breaks, then removes its display.
pub fn serve_connection(shared: &Shared, conn: u64, reader: impl Read, mut writer: impl Write) {
    let mut r = std::io::BufReader::new(reader);
    loop {
        let mut line = String::new();
        // One request is one line of bounded length; a longer one ends the connection.
        match (&mut r).take(MAX_LINE as u64 + 1).read_line(&mut line) {
            Ok(0) | Err(_) => break,
            Ok(_) => {}
        }
        let reply = if line.len() > MAX_LINE || !line.ends_with('\n') {
            let _ = writer.write_all(vdproto::to_line(&Response::fail("bad_request", "request too long or incomplete")).as_bytes());
            break;
        } else {
            match vdproto::parse_request(&line) { Ok(q) => shared.handle(conn, q), Err(e) => Response::fail("bad_request", e) }
        };
        if writer.write_all(vdproto::to_line(&reply).as_bytes()).and_then(|_| writer.flush()).is_err() { break; }
    }
    shared.release(conn);
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::AtomicUsize;
    use std::sync::Arc;

    /// Counts live devices: created minus dropped.
    #[derive(Clone, Default)]
    pub struct Fake { pub live: Arc<AtomicUsize>, pub fail: Arc<Mutex<Option<(String, String)>>> }
    struct Dev(Arc<AtomicUsize>);
    impl Drop for Dev { fn drop(&mut self) { self.0.fetch_sub(1, Ordering::SeqCst); } }
    impl Backend for Fake {
        fn create(&self, _s: &DisplaySpec, _i: &str) -> Result<Box<dyn Send>, (String, String)> {
            if let Some(e) = self.fail.lock().unwrap().clone() { return Err(e); }
            self.live.fetch_add(1, Ordering::SeqCst);
            Ok(Box::new(Dev(self.live.clone())))
        }
    }

    fn create(instance: &str) -> Request {
        parse(&format!(r#"{{"cmd":"create","instance":"{instance}","width":5120,"height":2880,"hz":60,"ppi":218,"modes":[[2560,1440,60]]}}"#))
    }
    fn parse(s: &str) -> Request { vdproto::parse_request(s).unwrap() }

    #[test]
    fn one_display_owned_by_its_connection() {
        let f = Fake::default();
        let s = Shared::new(f.clone());
        let (a, b) = (s.new_connection(), s.new_connection());
        assert!(s.handle(a, create("Panelin5K-one")).ok);
        assert_eq!(f.live.load(Ordering::SeqCst), 1);
        let r = s.handle(b, create("Panelin5K-two"));
        assert!(!r.ok);
        assert_eq!(r.code.as_deref(), Some("busy"));
        assert_eq!(f.live.load(Ordering::SeqCst), 1);
        assert!(s.handle(b, parse(r#"{"cmd":"status"}"#)).display.is_none(), "b holds nothing");
        assert_eq!(s.handle(a, parse(r#"{"cmd":"status"}"#)).display.unwrap().instance, "Panelin5K-one");
        // b cannot remove a's display
        assert!(s.handle(b, Request::Remove).ok);
        assert_eq!(f.live.load(Ordering::SeqCst), 1);
        assert!(s.handle(a, Request::Remove).ok);
        assert_eq!(f.live.load(Ordering::SeqCst), 0);
        assert!(s.handle(a, Request::Remove).ok, "removing twice is fine");
        assert!(s.handle(b, create("Panelin5K-two")).ok);
    }

    #[test]
    fn the_same_connection_may_recreate() {
        let f = Fake::default();
        let s = Shared::new(f.clone());
        let a = s.new_connection();
        assert!(s.handle(a, create("Panelin5K-x")).ok);
        assert!(s.handle(a, create("Panelin5K-y")).ok);
        assert_eq!(f.live.load(Ordering::SeqCst), 1, "the old one went first");
        assert_eq!(s.current().unwrap().1, "Panelin5K-y");
    }

    #[test]
    fn a_dead_client_takes_its_display_with_it() {
        let f = Fake::default();
        let s = Shared::new(f.clone());
        let a = s.new_connection();
        let input = format!("{}", vdproto::to_line(&create("Panelin5K-x")));
        let mut out = Vec::new();
        serve_connection(&s, a, input.as_bytes(), &mut out); // the stream ends without `remove`: the app died
        assert!(String::from_utf8(out).unwrap().contains("\"ok\":true"));
        assert_eq!(f.live.load(Ordering::SeqCst), 0);
        assert!(s.current().is_none());
    }

    #[test]
    fn shutdown_removes_the_display() {
        let f = Fake::default();
        let s = Shared::new(f.clone());
        let a = s.new_connection();
        s.handle(a, create("Panelin5K-x"));
        s.shutdown();
        assert_eq!(f.live.load(Ordering::SeqCst), 0);
    }

    #[test]
    fn bad_requests_are_answered_not_executed() {
        let f = Fake::default();
        let s = Shared::new(f.clone());
        let a = s.new_connection();
        let input = "{\"cmd\":\"run\",\"path\":\"C:\\\\Windows\\\\notepad.exe\"}\nnot json\n{\"cmd\":\"create\",\"instance\":\"..\\\\evil\",\"width\":5120,\"height\":2880,\"hz\":60,\"ppi\":218}\n{\"cmd\":\"hello\"}\n";
        let mut out = Vec::new();
        serve_connection(&s, a, input.as_bytes(), &mut out);
        let lines: Vec<Response> = String::from_utf8(out).unwrap().lines().map(|l| serde_json::from_str(l).unwrap()).collect();
        assert_eq!(lines.len(), 4);
        assert!(lines[..3].iter().all(|r| !r.ok && r.code.as_deref() == Some("bad_request")));
        assert!(lines[3].ok && lines[3].proto == Some(PROTO_VERSION));
        assert_eq!(f.live.load(Ordering::SeqCst), 0);
    }

    #[test]
    fn an_oversized_line_ends_the_connection() {
        let s = Shared::new(Fake::default());
        let a = s.new_connection();
        let input = format!("{}\n{{\"cmd\":\"hello\"}}\n", "x".repeat(MAX_LINE + 10));
        let mut out = Vec::new();
        serve_connection(&s, a, input.as_bytes(), &mut out);
        assert_eq!(String::from_utf8(out).unwrap().lines().count(), 1, "one refusal, then the connection is closed");
    }

    #[test]
    fn backend_errors_reach_the_client() {
        let f = Fake::default();
        *f.fail.lock().unwrap() = Some(("driver".into(), "the device could not be started".into()));
        let s = Shared::new(f.clone());
        let a = s.new_connection();
        let r = s.handle(a, create("Panelin5K-x"));
        assert_eq!((r.ok, r.code.as_deref()), (false, Some("driver")));
        assert!(s.current().is_none());
    }
}
