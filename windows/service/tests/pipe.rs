// SPDX-License-Identifier: GPL-3.0-only
//! The real named pipe, the real client of the app, and a fake display backend: no driver, no elevation needed.
#![cfg(windows)]
use panelin5k_service::pipe::{Config, Listener};
use panelin5k_service::{Backend, Shared};
use panelin5k_windows::vdisplay::DisplaySpec;
use panelin5k_windows::vdproto::{ServiceClient, Unreachable, PROTO_VERSION};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

#[derive(Clone, Default)]
struct Fake { live: Arc<AtomicUsize>, created: Arc<AtomicUsize> }
struct Dev(Arc<AtomicUsize>);
impl Drop for Dev { fn drop(&mut self) { self.0.fetch_sub(1, Ordering::SeqCst); } }
impl Backend for Fake {
    fn create(&self, _s: &DisplaySpec, _i: &str) -> Result<Box<dyn Send>, (String, String)> {
        self.live.fetch_add(1, Ordering::SeqCst);
        self.created.fetch_add(1, Ordering::SeqCst);
        Ok(Box::new(Dev(self.live.clone())))
    }
}

fn spec() -> DisplaySpec { DisplaySpec { width: 5120, height: 2880, hz: 60, ppi: 218, extra_modes: vec![(2560, 1440, 60)] } }

fn serve(name: &str, session_ok: bool) -> (Fake, Listener) {
    let fake = Fake::default();
    let shared = Arc::new(Shared::new(fake.clone()));
    // Everyone may connect in this test: it is a private pipe name of this process.
    let cfg = Config { name: name.into(), sddl: "D:(A;;GA;;;WD)".into(), client_ok: Arc::new(move |_| session_ok) };
    (fake, Listener::start(cfg, shared).unwrap())
}

fn wait_for(what: &str, f: impl Fn() -> bool) {
    let end = Instant::now() + Duration::from_secs(5);
    while !f() { assert!(Instant::now() < end, "timed out waiting for {what}"); std::thread::sleep(Duration::from_millis(20)); }
}

fn pipe(tag: &str) -> String { format!(r"\\.\pipe\Panelin5KService-test-{tag}-{}", std::process::id()) }

#[test]
fn create_status_remove_over_the_pipe() {
    let name = pipe("basic");
    let (fake, _l) = serve(&name, true);
    let mut c = ServiceClient::connect_to(&name).unwrap();
    let h = c.hello().unwrap();
    assert!(h.ok && h.proto == Some(PROTO_VERSION));
    let r = c.create(&spec(), "Panelin5K-test-1", Duration::from_secs(5)).unwrap();
    assert!(r.ok, "{r:?}");
    assert_eq!(r.display.unwrap().width, 5120);
    assert_eq!(fake.live.load(Ordering::SeqCst), 1);
    assert_eq!(c.status().unwrap().display.unwrap().instance, "Panelin5K-test-1");
    assert!(c.remove().unwrap().ok);
    assert_eq!(fake.live.load(Ordering::SeqCst), 0, "removed before the answer");
    assert!(c.status().unwrap().display.is_none());
}

#[test]
fn a_client_that_dies_leaves_no_display() {
    let name = pipe("dies");
    let (fake, _l) = serve(&name, true);
    {
        let mut c = ServiceClient::connect_to(&name).unwrap();
        assert!(c.create(&spec(), "Panelin5K-test-2", Duration::from_secs(5)).unwrap().ok);
        assert_eq!(fake.live.load(Ordering::SeqCst), 1);
    } // dropped without `remove`, as when the app is killed
    wait_for("the display to be removed", || fake.live.load(Ordering::SeqCst) == 0);
    // and a new client can have one again
    let mut c = ServiceClient::connect_to(&name).unwrap();
    assert!(c.create(&spec(), "Panelin5K-test-2", Duration::from_secs(5)).unwrap().ok);
}

#[test]
fn a_second_client_gets_busy_and_reconnect_works() {
    let name = pipe("busy");
    let (fake, _l) = serve(&name, true);
    let mut a = ServiceClient::connect_to(&name).unwrap();
    assert!(a.create(&spec(), "Panelin5K-a", Duration::from_secs(5)).unwrap().ok);
    let mut b = ServiceClient::connect_to(&name).unwrap();
    let r = b.create(&spec(), "Panelin5K-b", Duration::from_secs(5)).unwrap();
    assert_eq!((r.ok, r.code.as_deref()), (false, Some("busy")));
    assert_eq!(fake.created.load(Ordering::SeqCst), 1);
    drop(a);
    wait_for("a's display to go", || fake.live.load(Ordering::SeqCst) == 0);
    assert!(b.create(&spec(), "Panelin5K-b", Duration::from_secs(5)).unwrap().ok);
}

#[test]
fn a_client_in_another_session_is_refused() {
    let name = pipe("denied");
    let (fake, _l) = serve(&name, false);
    let mut c = ServiceClient::connect_to(&name).unwrap();
    // The refusal is the first line the service writes; the request itself is not served.
    let r = c.create(&spec(), "Panelin5K-x", Duration::from_secs(5));
    assert!(r.is_err() || !r.unwrap().ok);
    assert_eq!(fake.created.load(Ordering::SeqCst), 0);
}

#[test]
fn no_service_means_not_running() {
    match ServiceClient::connect_to(&pipe("nobody")) {
        Err(Unreachable::NotRunning) => {}
        other => panic!("expected NotRunning, got {:?}", other.map(|_| ())),
    }
}

#[test]
fn bad_requests_over_the_pipe() {
    use std::io::{BufRead, BufReader, Write};
    let name = pipe("bad");
    let (fake, _l) = serve(&name, true);
    let mut f = std::fs::OpenOptions::new().read(true).write(true).open(&name).unwrap();
    f.write_all(b"{\"cmd\":\"run\",\"path\":\"C:\\\\Windows\\\\System32\\\\cmd.exe\"}\n").unwrap();
    let mut line = String::new();
    BufReader::new(&f).read_line(&mut line).unwrap();
    assert!(line.contains("bad_request"), "{line}");
    assert_eq!(fake.created.load(Ordering::SeqCst), 0);
}
