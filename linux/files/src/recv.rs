// SPDX-License-Identifier: GPL-3.0-only
//! Receiving files on a served files connection: offers are answered, data
//! records land in a partial file that is renamed on `file_ok`.
use super::conn::Conn;
use super::{stat_key, Event, Events};
use panelin5k_protocol::files::{partial_name, valid_path, FileMsg, Record, FILE_ACK_EVERY, FILE_STALL};
use std::collections::HashMap;
use std::fs::{File, OpenOptions};
use std::io::{self, Seek, SeekFrom, Write};
use std::net::TcpStream;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;

struct Incoming {
    /// Folder-relative path, the key the ledgers use.
    rel: PathBuf,
    target: PathBuf,
    f: File,
    written: u64,
    acked: u64,
    /// The offered mtime, restored on finish so both sides' skip checks agree.
    mtime_ns: u64,
}

/// Serve one files connection: the peer pushes its files; we answer on the
/// same connection. Blocks until the peer closes or the session ends.
pub fn serve(root: &PathBuf, s: TcpStream, peer_name: String, arrivals: &super::Ledger, sent: &super::Ledger, stop: &Arc<AtomicBool>, events: &Events) {
    let root: &std::path::Path = root;
    let mut conn = Conn::new(s);
    let mut open: HashMap<u32, Incoming> = HashMap::new();
    loop {
        if stop.load(Ordering::Relaxed) { break; }
        let (record, msg) = match conn.read(FILE_STALL) {
            Ok(Some(x)) => x,
            Ok(None) => {
                if !open.is_empty() { log::warn!("files: stalled transfer from {peer_name}"); }
                break;
            }
            Err(e) => { log::info!("files: connection with {peer_name} ended: {e}"); break; }
        };
        match (record, msg) {
            (Record::Json(_), FileMsg::FileOffer { id, path, size, mtime_ns, base_mtime_ns }) => {
                if open.contains_key(&id) {
                    let _ = conn.write_json(&FileMsg::FileError { id: Some(id), code: "aborted".into(), msg: "file already in flight".into() });
                    continue;
                }
                match accept(root, &path, size, mtime_ns, base_mtime_ns, &peer_name, arrivals, sent) {
                    Ok(Reply::At(rel, offset)) => {
                        let target = root.join(&rel);
                        match open_file(&target, offset) {
                        Ok(f) => {
                            log::debug!("files: accepting {path} from {peer_name} (offset {offset})");
                            open.insert(id, Incoming { rel, target, f, written: offset, acked: offset, mtime_ns });
                            let _ = conn.write_json(&FileMsg::FileAccept { id, offset });
                        }
                        Err(e) => { let _ = conn.write_json(&err_of(id, &e)); }
                        }
                    }
                    Ok(Reply::Skip) => { log::debug!("files: skipping {path} from {peer_name} (identical)"); let _ = conn.write_json(&FileMsg::FileSkip { id }); }
                    Ok(Reply::No(code, m)) => { let _ = conn.write_json(&FileMsg::FileError { id: Some(id), code, msg: m }); }
                    Err(()) => { let _ = conn.write_json(&FileMsg::FileError { id: Some(id), code: "bad_path".into(), msg: String::new() }); }
                }
            }
            (Record::Json(_), FileMsg::FileDone { id }) => {
                match open.remove(&id) {
                    Some(inc) => {
                        let rel = inc.rel.clone();
                        match finish(inc) {
                        Ok(path) => {
                            let _ = conn.write_json(&FileMsg::FileOk { id });
                            if let Ok(k) = stat_key(&path) { arrivals.lock().unwrap().insert(rel, k); }
                            log::info!("files: received {} from {peer_name}", path.display());
                            (events)(Event::Received { path });
                        }
                        Err(e) => { let _ = conn.write_json(&err_of(id, &e)); }
                        }
                    }
                    None => { let _ = conn.write_json(&FileMsg::FileError { id: Some(id), code: "aborted".into(), msg: "no such transfer".into() }); }
                }
            }
            (Record::Json(_), FileMsg::FileError { .. }) => break,
            (Record::Json(_), _) => {} // unknown t, acks and progress: ignored on this side (§4.1)
            (Record::Data { header, data }, _) => {
                let Some(inc) = open.get_mut(&header.file_id) else {
                    let _ = conn.write_json(&FileMsg::FileError { id: Some(header.file_id), code: "aborted".into(), msg: "no such transfer".into() });
                    continue;
                };
                if header.offset != inc.written {
                    let _ = conn.write_json(&FileMsg::FileError { id: Some(header.file_id), code: "aborted".into(), msg: "data out of order".into() });
                    let gone = open.remove(&header.file_id).unwrap();
                    let _ = std::fs::remove_file(partial_name(&gone.target));
                    continue;
                }
                if inc.f.write_all(&data).is_err() {
                    let _ = conn.write_json(&FileMsg::FileError { id: Some(header.file_id), code: "io".into(), msg: String::new() });
                    continue;
                }
                inc.written += data.len() as u64;
                if inc.written - inc.acked >= FILE_ACK_EVERY {
                    inc.acked = inc.written;
                    let _ = conn.write_json(&FileMsg::FileAck { id: header.file_id, offset: inc.acked });
                }
            }
        }
    }
    // Abort anything still open: its partial file goes away.
    for (_, inc) in open { let _ = std::fs::remove_file(partial_name(&inc.target)); }
}

enum Reply {
    /// Write to this folder-relative path, starting at `offset` (a partial file may exist).
    At(PathBuf, u64),
    /// The peer already holds an identical file.
    Skip,
    /// Refuse with a code.
    No(String, String),
}

fn accept(root: &std::path::Path, path: &str, size: u64, mtime_ns: u64, base: Option<u64>, peer_name: &str, arrivals: &super::Ledger, sent: &super::Ledger) -> Result<Reply, ()> {
    if !valid_path(path) { return Err(()); }
    let rel = PathBuf::from(path);
    let target = root.join(&rel);
    if target.exists() {
        if let Ok(m) = std::fs::metadata(&target) {
            if m.is_file() && m.len() == size && super::mtime_ns(&m).is_ok_and(|t| t == mtime_ns) {
                return Ok(Reply::Skip);
            }
        }
        // An incoming version replaces our copy when it is an edit, not an
        // independent clash (docs/file-exchange.md). Two edits are recognisable:
        //  - the offer names the version we sent it as its base (an edit of a
        //    file that round-tripped through the peer, §5.7 `base_mtime_ns`);
        //  - we received this path before (the peer re-edits a file it gave us;
        //    its offers carry no base, its arrivals ledger is ours to remember).
        // Ledger keys are folder-relative.
        let lineage = base.is_some_and(|b| sent.lock().unwrap().get(&rel).is_some_and(|(h_mtime, _)| *h_mtime == b));
        if lineage || arrivals.lock().unwrap().contains_key(&rel) {
            return Ok(Reply::At(rel, 0));
        }
        // Different content: keep both as `<stem> (from <peer>)<ext>` (PROTOCOL.md §5.7).
        let name = rel.file_name().ok_or(())?.to_string_lossy().to_string();
        let (base, ext) = match name.rsplit_once('.') {
            Some((b, e)) if !b.is_empty() => (b.to_string(), format!(".{e}")),
            _ => (name.clone(), String::new()),
        };
        return Ok(Reply::At(rel.with_file_name(format!("{base} (from {peer_name}){ext}")), 0));
    }
    // Free space plus a little headroom (PROTOCOL.md §5.7).
    if let Some(avail) = free_bytes(root) {
        if avail < size + (1 << 20) { return Ok(Reply::No("no_space".into(), "not enough free space".into())); }
    }
    // Resume a previous partial transfer of the same target.
    let partial = partial_name(&target);
    let offset = match std::fs::metadata(&partial) {
        Ok(m) if m.is_file() && m.len() <= size => m.len(),
        Ok(_) => { let _ = std::fs::remove_file(&partial); 0 }
        Err(_) => 0,
    };
    Ok(Reply::At(rel, offset))
}

fn open_file(target: &std::path::Path, offset: u64) -> io::Result<File> {
    if let Some(p) = target.parent() { std::fs::create_dir_all(p)?; }
    let mut f = OpenOptions::new().create(true).write(true).open(partial_name(target))?;
    f.set_len(offset)?;
    f.seek(SeekFrom::Start(offset))?;
    Ok(f)
}

fn finish(mut inc: Incoming) -> io::Result<PathBuf> {
    inc.f.flush()?;
    inc.f.sync_all()?;
    // Keep the source mtime: it is what the peer's skip check compares.
    inc.f.set_times(std::fs::FileTimes::new().set_modified(std::time::SystemTime::UNIX_EPOCH + std::time::Duration::from_nanos(inc.mtime_ns)))?;
    inc.f.sync_all()?;
    let partial = partial_name(&inc.target);
    std::fs::rename(&partial, &inc.target)?;
    Ok(inc.target)
}

fn err_of(id: u32, e: &io::Error) -> FileMsg {
    let code = if e.kind() == io::ErrorKind::StorageFull { "no_space" } else { "io" };
    FileMsg::FileError { id: Some(id), code: code.into(), msg: e.to_string() }
}

/// Available bytes on the filesystem holding `root` (unix).
fn free_bytes(root: &std::path::Path) -> Option<u64> {
    use std::ffi::CString;
    let c = CString::new(root.as_os_str().as_encoded_bytes()).ok()?;
    let mut st: libc::statvfs = unsafe { std::mem::zeroed() };
    if unsafe { libc::statvfs(c.as_ptr(), &mut st) } != 0 { return None; }
    Some(st.f_bavail as u64 * st.f_frsize as u64)
}
