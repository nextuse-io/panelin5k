// SPDX-License-Identifier: GPL-3.0-only
//! Control-channel I/O: a timeout-safe framed reader and a shared writer.
use panelin5k_protocol::control::{decode_frame, encode_frame, Control};
use std::io::{self, Read, Write};
use std::net::{Shutdown, TcpStream};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

pub struct CtlReader {
    s: TcpStream,
    buf: Vec<u8>,
}

#[derive(Debug)]
pub enum RecvErr { Closed, Proto(String) }

impl CtlReader {
    pub fn new(s: TcpStream) -> Self { Self { s, buf: Vec::new() } }

    /// Next control message, or `Ok(None)` if nothing complete arrived within `timeout`.
    /// Never loses partial data on a timeout.
    pub fn next(&mut self, timeout: Duration) -> Result<Option<Control>, RecvErr> {
        let deadline = Instant::now() + timeout;
        loop {
            match decode_frame(&self.buf) {
                Err(e) => return Err(RecvErr::Proto(e.to_string())),
                Ok(Some((json, used))) => {
                    let msg = Control::parse(json).map_err(|e| RecvErr::Proto(e.to_string()));
                    self.buf.drain(..used);
                    return msg.map(Some);
                }
                Ok(None) => {}
            }
            let left = deadline.saturating_duration_since(Instant::now());
            if left.is_zero() { return Ok(None); }
            self.s.set_read_timeout(Some(left.max(Duration::from_millis(1)))).map_err(|_| RecvErr::Closed)?;
            let mut tmp = [0u8; 4096];
            match self.s.read(&mut tmp) {
                Ok(0) => return Err(RecvErr::Closed),
                Ok(n) => self.buf.extend_from_slice(&tmp[..n]),
                Err(e) if matches!(e.kind(), io::ErrorKind::WouldBlock | io::ErrorKind::TimedOut) => {}
                Err(e) if e.kind() == io::ErrorKind::Interrupted => {}
                Err(_) => return Err(RecvErr::Closed),
            }
        }
    }
}

/// Shared control writer (several threads send feedback).
#[derive(Clone)]
pub struct CtlTx(Arc<Mutex<TcpStream>>);

impl CtlTx {
    pub fn new(s: TcpStream) -> Self { let _ = s.set_write_timeout(Some(Duration::from_secs(2))); Self(Arc::new(Mutex::new(s))) }
    pub fn send(&self, m: &Control) -> io::Result<()> {
        let bytes = encode_frame(m).map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e.to_string()))?;
        self.0.lock().unwrap().write_all(&bytes)
    }
    pub fn close(&self) { let _ = self.0.lock().unwrap().shutdown(Shutdown::Both); }
}
