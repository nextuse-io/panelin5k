// SPDX-License-Identifier: GPL-3.0-only
//! The control connection's keepalive, independent of the frame loop. The receiver ends a session after 3 s without
//! any traffic from the sender (PROTOCOL.md §8). The frame loop is the one writer of control messages, but it also
//! converts and packs frames (about 0.9 s for a full 5K frame on the Windows sender, measured) and can wait on the GPU
//! or the machine: whatever delays it for 3 s took the session down with it, on a screen that was not even changing.
//! The pings (which also feed the clock sync) therefore come from their own thread; every control write, the
//! loop's and the pings', goes through one [`ControlWriter`] so frames on the socket never interleave.
use crate::link::{self, now_ns};
use crate::Res;
use panelin5k_protocol::control::Control;
use std::net::TcpStream;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

/// Serialised writes to the control connection.
pub struct ControlWriter(Mutex<TcpStream>);

impl ControlWriter {
    pub fn new(s: TcpStream) -> Arc<Self> { Arc::new(Self(Mutex::new(s))) }

    pub fn send(&self, m: &Control) -> Res<()> {
        let mut s = self.0.lock().unwrap_or_else(|e| e.into_inner());
        link::send(&mut s, m)
    }
}

/// A thread that pings every `every` until dropped or until a write fails.
pub struct Keepalive {
    stop: Arc<AtomicBool>,
    thread: Option<std::thread::JoinHandle<()>>,
}

impl Keepalive {
    pub fn start(w: Arc<ControlWriter>, every: Duration) -> std::io::Result<Self> {
        let stop = Arc::new(AtomicBool::new(false));
        let st = stop.clone();
        let thread = std::thread::Builder::new().name("keepalive".into()).spawn(move || {
            let step = Duration::from_millis(20);
            let mut waited = every; // the first ping goes out at once
            while !st.load(Ordering::Relaxed) {
                if waited >= every {
                    if w.send(&Control::Ping { t1: now_ns() }).is_err() { return; } // the loop finds the closed connection itself
                    waited = Duration::ZERO;
                }
                std::thread::sleep(step);
                waited += step;
            }
        })?;
        Ok(Self { stop, thread: Some(thread) })
    }
}

impl Drop for Keepalive {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::SeqCst);
        if let Some(t) = self.thread.take() { let _ = t.join(); }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::net::TcpListener;
    use std::time::Instant;

    /// A receiver that enforces the 3 s silence rule (PROTOCOL.md §8): returns how long the longest silence was.
    fn silence_checker(l: TcpListener) -> std::thread::JoinHandle<Duration> {
        std::thread::spawn(move || {
            let (mut c, _) = l.accept().unwrap();
            c.set_read_timeout(Some(Duration::from_millis(50))).unwrap();
            let (mut last, mut longest) = (Instant::now(), Duration::ZERO);
            loop {
                match link::recv(&mut c) {
                    Ok(Control::Bye { .. }) => return longest,
                    Ok(_) => { longest = longest.max(last.elapsed()); last = Instant::now(); }
                    Err(e) => {
                        let timeout = e.downcast_ref::<std::io::Error>().is_some_and(|e| matches!(e.kind(), std::io::ErrorKind::WouldBlock | std::io::ErrorKind::TimedOut));
                        if timeout { if last.elapsed() > Duration::from_secs(3) { return last.elapsed(); } continue; }
                        return longest;
                    }
                }
            }
        })
    }

    /// The frame loop blocked for longer than the receiver's limit (a full frame on a busy machine, a GPU wait ...):
    /// the pings keep coming, so the receiver does not end the session.
    #[test]
    fn a_blocked_frame_loop_does_not_silence_the_control_connection() {
        let l = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = l.local_addr().unwrap().port();
        let rx = silence_checker(l);
        let w = ControlWriter::new(TcpStream::connect(("127.0.0.1", port)).unwrap());
        let ka = Keepalive::start(w.clone(), Duration::from_millis(500)).unwrap();
        // "The frame loop": writes now and then, then is stuck for 4 s.
        w.send(&Control::InputState { on: true, why: String::new(), rel: true }).unwrap();
        std::thread::sleep(Duration::from_secs(4));
        w.send(&Control::Bye { reason: "done".into() }).unwrap();
        drop(ka);
        let longest = rx.join().unwrap();
        assert!(longest < Duration::from_secs(1), "longest silence {longest:?}");
    }

    /// The same stall with the old arrangement (the loop pings, nothing else does): the receiver gives up.
    #[test]
    fn without_the_keepalive_the_same_stall_is_a_silence_of_over_3_s() {
        let l = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = l.local_addr().unwrap().port();
        let rx = silence_checker(l);
        let w = ControlWriter::new(TcpStream::connect(("127.0.0.1", port)).unwrap());
        w.send(&Control::Ping { t1: 1 }).unwrap();
        std::thread::sleep(Duration::from_secs(4));
        let _ = w.send(&Control::Bye { reason: "done".into() });
        assert!(rx.join().unwrap() > Duration::from_secs(3));
    }

    #[test]
    fn writes_from_two_threads_stay_whole_frames() {
        let l = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = l.local_addr().unwrap().port();
        let reader = std::thread::spawn(move || {
            let (mut c, _) = l.accept().unwrap();
            let mut n = 0;
            while let Ok(m) = link::recv(&mut c) { if matches!(m, Control::Bye { .. }) { break } n += 1; }
            n
        });
        let w = ControlWriter::new(TcpStream::connect(("127.0.0.1", port)).unwrap());
        let ka = Keepalive::start(w.clone(), Duration::from_millis(20)).unwrap();
        for i in 0..300 { w.send(&Control::SetVolume { value: i as f64 / 300.0, muted: false }).unwrap(); }
        drop(ka);
        w.send(&Control::Bye { reason: "done".into() }).unwrap();
        assert!(reader.join().unwrap() >= 300);
    }
}
