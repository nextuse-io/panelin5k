// SPDX-License-Identifier: GPL-3.0-only
//! Pushing files: the side that opened a files connection sends its queued
//! files one at a time (offer → accept/skip → data → done → ok).
use super::conn::Conn;
use super::{Event, Events};
use panelin5k_protocol::files::{DataHeader, FileMsg, Record, FILE_STALL, FILE_WINDOW, MAX_FILE_DATA};
use std::fs::File;
use std::io;
use std::path::Path;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Mutex;
use std::time::{Duration, Instant};

/// The default outbound transfer cap: ~4 Gbit/s (`docs/file-exchange.md`).
/// The Thunderbolt link has ~9 Gbit/s headroom next to the ~11 Gbit/s video
/// path; the cap keeps a large transfer from eating the latency budget.
/// 0 disables the cap.
pub const DEFAULT_SEND_LIMIT: u64 = 500_000_000;

/// How often a running transfer reports progress.
pub const PROGRESS_EVERY: Duration = Duration::from_millis(150);

/// A one-second window byte budget, changeable at any time (`Node::set_send_limit`).
pub struct Limiter {
    bytes_per_s: AtomicU64,
    window: Mutex<(Instant, u64)>,
}

impl Default for Limiter {
    fn default() -> Self { Self { bytes_per_s: AtomicU64::new(DEFAULT_SEND_LIMIT), window: Mutex::new((Instant::now(), 0)) } }
}

impl Limiter {
    /// Wait until `n` bytes fit in the current window. A single chunk bigger
    /// than the cap still goes through once per window (no permanent stall).
    pub fn allow(&self, n: u64) {
        let cap = self.bytes_per_s.load(Ordering::Relaxed);
        if cap == 0 { return; }
        loop {
            let now = Instant::now();
            let mut w = self.window.lock().unwrap();
            let (start, used) = *w;
            if now.duration_since(start) >= Duration::from_secs(1) { *w = (now, 0); continue; }
            if used == 0 || used + n <= cap { w.1 += n; return; }
            let wait = Duration::from_secs(1) - (now - start);
            drop(w);
            std::thread::sleep(wait);
        }
    }

    /// Set the cap in bytes per second (0 = unlimited).
    pub fn set(&self, bytes_per_s: u64) { self.bytes_per_s.store(bytes_per_s, Ordering::Relaxed); }
}

/// Why a file did not go across.
#[derive(Debug)]
pub enum PushError {
    /// Only this file is affected: it cannot be read here, or the peer refused the offer. No data was sent, so the
    /// connection is still good for the next file. `retry` is false when the same offer would be refused again.
    File { err: io::Error, retry: bool },
    /// The transfer broke off: the connection cannot be used any further.
    Conn(io::Error),
}

impl From<io::Error> for PushError {
    fn from(e: io::Error) -> Self { Self::Conn(e) }
}

impl std::fmt::Display for PushError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self { Self::File { err, .. } | Self::Conn(err) => err.fmt(f) }
    }
}

/// Send one file. `base` is the edit-round-trip marker for the offer
/// (`base_mtime_ns`): the mtime of the version we last received for this
/// path, `None` when we never received it. `on_mark` remembers success in
/// the watcher's ledger. Returns `true` when the peer took the file,
/// `false` when it already had it.
pub fn push_one(conn: &mut Conn, root: &Path, rel: &str, base: Option<u64>, id: u32, events: &Events, limit: &Limiter, on_mark: &mut dyn FnMut()) -> Result<bool, PushError> {
    let abs = root.join(rel);
    let local = |e: io::Error| PushError::File { err: io::Error::other(format!("{rel}: {e}")), retry: true };
    // Opened before the offer: a file that cannot be read must not leave a half-started transfer behind.
    let f = File::open(&abs).map_err(local)?;
    let meta = f.metadata().map_err(local)?;
    if !meta.is_file() { return Err(local(io::Error::other("not a regular file"))); }
    let (size, mtime_ns) = (meta.len(), super::mtime_ns(&meta).map_err(local)?);

    conn.write_json(&FileMsg::FileOffer { id, path: rel.to_string(), size, mtime_ns, base_mtime_ns: base })?;
    let offset = {
        let deadline = Instant::now() + Duration::from_secs(60);
        loop {
            let left = deadline.saturating_duration_since(Instant::now());
            match conn.read_msg(left)? {
                None => return Err(io::Error::new(io::ErrorKind::TimedOut, "no accept for the offer").into()),
                Some(FileMsg::FileAccept { id: i, offset: o }) if i == id => break o,
                Some(FileMsg::FileSkip { id: i }) if i == id => { on_mark(); return Ok(false); }
                Some(FileMsg::FileError { id: i, code, .. }) if i == Some(id) =>
                    return Err(PushError::File { err: io::Error::other(format!("peer refused {rel}: {code}")), retry: code != "bad_path" }),
                Some(FileMsg::FileError { code, .. }) => return Err(io::Error::other(format!("peer refused {rel}: {code}")).into()),
                Some(_) => {} // stale ack or progress for another id: ignore
            }
        }
    };
    if offset > size { return Err(io::Error::other(format!("{rel}: peer resumes past the end")).into()); }

    let mut sent = offset;
    let mut unacked = 0u64;
    let chunk = MAX_FILE_DATA.min(1 << 20) as u64;
    let mut buf = vec![0u8; chunk as usize];
    let mut last_progress = Instant::now();
    loop {
        // Flow control: at most FILE_WINDOW unacked (PROTOCOL.md §5.7).
        while unacked >= FILE_WINDOW {
            unacked = sent.saturating_sub(expect_ack(conn, id)?);
        }
        let here = sent;
        let n = super::sys::read_at(&f, &mut buf, here)?;
        if n == 0 { break; }
        limit.allow(n as u64);
        conn.write_data(&Record::Data { header: DataHeader { file_id: id, offset: here, data_len: n as u32 }, data: buf[..n].to_vec() })?;
        sent = here + n as u64;
        unacked += n as u64;
        if last_progress.elapsed() >= PROGRESS_EVERY {
            last_progress = Instant::now();
            (events)(Event::Progress { path: abs.clone(), done: sent, total: size, incoming: false });
        }
        // Harvest the peer's replies so the window advances; aborts and skips stop us.
        while let Some(m) = conn.read_msg(Duration::ZERO)? {
            if let Some(a) = ack_of(&m, id) { unacked = sent.saturating_sub(a); }
            match &m {
                FileMsg::FileError { code, .. } => return Err(io::Error::other(format!("peer aborted {rel}: {code}")).into()),
                FileMsg::FileSkip { id: i } if *i == id => { on_mark(); return Ok(false); }
                _ => {}
            }
        }
    }
    conn.write_json(&FileMsg::FileDone { id })?;
    loop {
        match conn.read_msg(FILE_STALL)? {
            None => return Err(io::Error::new(io::ErrorKind::TimedOut, "no file_ok").into()),
            Some(FileMsg::FileOk { id: i }) if i == id => { on_mark(); (events)(Event::Sent { path: abs }); return Ok(true); }
            Some(FileMsg::FileError { code, .. }) => return Err(io::Error::other(format!("peer could not finish {rel}: {code}")).into()),
            Some(_) => {}
        }
    }
}

fn ack_of(m: &FileMsg, id: u32) -> Option<u64> {
    match m { FileMsg::FileAck { id: i, offset } if *i == id => Some(*offset), _ => None }
}

/// Read until an ack for `id` arrives (or a stall / abort).
fn expect_ack(conn: &mut Conn, id: u32) -> io::Result<u64> {
    loop {
        match conn.read_msg(FILE_STALL)? {
            None => return Err(io::Error::new(io::ErrorKind::TimedOut, "no file_ack")),
            Some(m) => {
                if let Some(a) = ack_of(&m, id) { return Ok(a); }
                if let FileMsg::FileError { code, .. } = &m { return Err(io::Error::other(format!("peer aborted: {code}"))); }
            }
        }
    }
}


#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn limiter_paces_within_the_window_and_lets_one_big_chunk_through() {
        let l = Limiter { bytes_per_s: AtomicU64::new(2_000_000), window: Mutex::new((Instant::now(), 0)) };
        let t0 = Instant::now();
        // A chunk bigger than the cap goes through once per window…
        l.allow(4_000_000);
        assert!(t0.elapsed() < Duration::from_millis(100));
        // …and the next one waits for the next window.
        let t1 = Instant::now();
        l.allow(4_000_000);
        assert!(t1.elapsed() >= Duration::from_millis(500), "second chunk must wait ({:?})", t1.elapsed());
        // Unlimiting takes effect immediately.
        l.set(0);
        let t2 = Instant::now();
        l.allow(1_000_000);
        assert!(t2.elapsed() < Duration::from_millis(100));
    }
}
