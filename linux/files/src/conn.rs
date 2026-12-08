// SPDX-License-Identifier: GPL-3.0-only
//! Record I/O over a files connection: writes are serialized, reads pull one
//! record at a time (PROTOCOL.md §5.7).
use panelin5k_protocol::files::{decode_record, encode_record, FileMsg, Record};
use panelin5k_protocol::ProtoError;
use std::io::{self, Read, Write};
use std::net::{Shutdown, TcpStream};
use std::sync::{Arc, Mutex};
use std::time::Duration;

pub struct Conn {
    s: Arc<Mutex<TcpStream>>,
    buf: Vec<u8>,
}

impl Conn {
    pub fn new(s: TcpStream) -> Self {
        let _ = s.set_nodelay(true);
        let _ = s.set_write_timeout(Some(Duration::from_secs(10)));
        Self { s: Arc::new(Mutex::new(s)), buf: Vec::new() }
    }

    pub fn stream(&self) -> &std::sync::Arc<Mutex<TcpStream>> { &self.s }

    pub fn shutdown(&self) { let _ = self.s.lock().unwrap().shutdown(Shutdown::Both); }

    pub fn write_json(&self, m: &FileMsg) -> io::Result<()> {
        let json = m.to_json().map_err(io::Error::other)?;
        let mut s = self.s.lock().unwrap();
        let mut out = Vec::new();
        encode_record(&Record::Json(json), &mut out).map_err(io::Error::other)?;
        s.write_all(&out)
    }

    pub fn write_data(&self, record: &Record) -> io::Result<()> {
        let mut out = Vec::new();
        encode_record(record, &mut out).map_err(io::Error::other)?;
        self.s.lock().unwrap().write_all(&out)
    }

    /// One record, or `Ok(None)` if nothing arrived within `timeout` (a
    /// `Duration::ZERO` does one non-blocking attempt). A protocol error is fatal.
    pub fn read(&mut self, timeout: Duration) -> io::Result<Option<(Record, FileMsg)>> {
        let deadline = std::time::Instant::now() + timeout;
        loop {
            match decode_record(&self.buf) {
                Err(e) => return Err(io::Error::new(io::ErrorKind::InvalidData, e.to_string())),
                Ok(Some((r, used))) => {
                    self.buf.drain(..used);
                    let msg = match &r {
                        Record::Json(j) => FileMsg::parse(j).map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e.to_string()))?,
                        Record::Data { .. } => FileMsg::Unknown,
                    };
                    return Ok(Some((r, msg)));
                }
                Ok(None) => {}
            }
            let left = deadline.saturating_duration_since(std::time::Instant::now());
            let mut s = self.s.lock().unwrap();
            s.set_read_timeout(Some(left.max(Duration::from_millis(1))))?;
            let mut tmp = [0u8; 16384];
            match s.read(&mut tmp) {
                Ok(0) => return Err(io::ErrorKind::UnexpectedEof.into()),
                Ok(n) => {
                    if self.buf.len() + n > panelin5k_protocol::files::MAX_RECORD_LEN * 2 {
                        return Err(io::Error::new(io::ErrorKind::InvalidData, ProtoError::TooLarge(self.buf.len() + n).to_string()));
                    }
                    self.buf.extend_from_slice(&tmp[..n]);
                }
                Err(e) if matches!(e.kind(), io::ErrorKind::WouldBlock | io::ErrorKind::TimedOut) => {
                    if left.is_zero() { return Ok(None); }
                }
                Err(e) if e.kind() == io::ErrorKind::Interrupted => {}
                Err(e) => return Err(e),
            }
            drop(s);
        }
    }

    /// Read until a JSON message arrives; data records must not appear when
    /// the caller expects a reply.
    pub fn read_msg(&mut self, timeout: Duration) -> io::Result<Option<FileMsg>> {
        loop {
            match self.read(timeout)? {
                None => return Ok(None),
                Some((Record::Json(_), m)) => return Ok(Some(m)),
                Some((Record::Data { .. }, _)) => return Err(io::Error::new(io::ErrorKind::InvalidData, "unexpected data record")),
            }
        }
    }
}
