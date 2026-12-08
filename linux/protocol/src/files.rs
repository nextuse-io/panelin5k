// SPDX-License-Identifier: GPL-3.0-only
//! File exchange records (PROTOCOL.md §5.7): after the files channel hello, the
//! connection carries `[u32 LE length][payload]` records whose first payload byte
//! selects the kind: 0 = JSON message, 1 = file data (16-byte header + bytes).
use crate::{need, ProtoError, Result};
use serde::{Deserialize, Serialize};

pub const MAX_FILE_DATA: usize = 4 << 20;
/// Unacked data per files connection (flow control, PROTOCOL.md §5.7).
pub const FILE_WINDOW: u64 = 8 << 20;
/// The receiver acks at least this often.
pub const FILE_ACK_EVERY: u64 = 4 << 20;
/// A stalled transfer closes the files connection.
pub const FILE_STALL: std::time::Duration = std::time::Duration::from_secs(30);

pub const KIND_JSON: u8 = 0;
pub const KIND_DATA: u8 = 1;

pub const DATA_HEADER_LEN: usize = 16;

/// `[u32 file_id][u64 offset][u32 data_len]`, little-endian.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DataHeader {
    pub file_id: u32,
    pub offset: u64,
    pub data_len: u32,
}

impl DataHeader {
    pub fn encode(&self) -> [u8; DATA_HEADER_LEN] {
        let mut b = [0u8; DATA_HEADER_LEN];
        b[0..4].copy_from_slice(&self.file_id.to_le_bytes());
        b[4..12].copy_from_slice(&self.offset.to_le_bytes());
        b[12..16].copy_from_slice(&self.data_len.to_le_bytes());
        b
    }
    pub fn decode(b: &[u8]) -> Result<Self> {
        need(b, DATA_HEADER_LEN)?;
        Ok(Self {
            file_id: u32::from_le_bytes(b[0..4].try_into().unwrap()),
            offset: u64::from_le_bytes(b[4..12].try_into().unwrap()),
            data_len: u32::from_le_bytes(b[12..16].try_into().unwrap()),
        })
    }
}

/// One complete record, as it goes on the wire.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Record {
    Json(Vec<u8>),
    Data { header: DataHeader, data: Vec<u8> },
}

/// Maximum record length on the wire: kind byte + data header + 4 MiB.
pub const MAX_RECORD_LEN: usize = 1 + DATA_HEADER_LEN + MAX_FILE_DATA;

/// Encode one record into `out` (cleared first).
pub fn encode_record(r: &Record, out: &mut Vec<u8>) -> Result<()> {
    out.clear();
    match r {
        Record::Json(json) => {
            if json.len() > crate::control::MAX_CONTROL_LEN {
                return Err(ProtoError::TooLarge(json.len()));
            }
            out.extend_from_slice(&((json.len() + 1) as u32).to_le_bytes());
            out.push(KIND_JSON);
            out.extend_from_slice(json);
        }
        Record::Data { header, data } => {
            if data.len() > MAX_FILE_DATA || data.is_empty() {
                return Err(ProtoError::Invalid("file data_len"));
            }
            if data.len() != header.data_len as usize {
                return Err(ProtoError::Invalid("file data_len mismatch"));
            }
            if header.data_len == 0 {
                return Err(ProtoError::Invalid("file data_len"));
            }
            out.extend_from_slice(&((1 + DATA_HEADER_LEN + data.len()) as u32).to_le_bytes());
            out.push(KIND_DATA);
            out.extend_from_slice(&header.encode());
            out.extend_from_slice(data);
        }
    }
    Ok(())
}

/// Try to take one record from the front of `buf`. Returns the record and the
/// bytes consumed, or `None` if more data is needed. An over-long declared
/// length is an error as soon as the prefix is visible.
pub fn decode_record(buf: &[u8]) -> Result<Option<(Record, usize)>> {
    if buf.len() < 4 {
        return Ok(None);
    }
    let len = u32::from_le_bytes(buf[0..4].try_into().unwrap()) as usize;
    if len == 0 || len > MAX_RECORD_LEN {
        return Err(ProtoError::TooLarge(len));
    }
    if buf.len() < 4 + len {
        return Ok(None);
    }
    let payload = &buf[4..4 + len];
    match payload[0] {
        KIND_JSON => {
            if payload.len() - 1 > crate::control::MAX_CONTROL_LEN {
                return Err(ProtoError::TooLarge(payload.len() - 1));
            }
            Ok(Some((Record::Json(payload[1..].to_vec()), 4 + len)))
        }
        KIND_DATA => {
            if payload.len() < 1 + DATA_HEADER_LEN {
                return Err(ProtoError::Invalid("file data header"));
            }
            let header = DataHeader::decode(&payload[1..1 + DATA_HEADER_LEN])?;
            let data = &payload[1 + DATA_HEADER_LEN..];
            if data.len() != header.data_len as usize || header.data_len as usize > MAX_FILE_DATA || header.data_len == 0 {
                return Err(ProtoError::Invalid("file data_len"));
            }
            Ok(Some((Record::Data { header, data: data.to_vec() }, 4 + len)))
        }
        _ => Err(ProtoError::Invalid("file record kind")),
    }
}

/// JSON messages on the files connection. Unknown `t` is ignored, as everywhere.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(tag = "t", rename_all = "snake_case")]
pub enum FileMsg {
    /// Announce one file (relative path, size, mtime in ns). `base_mtime_ns`,
    /// when present, is the mtime of the version of `path` this sender last
    /// received from us (its arrivals ledger): the offer is an edit of a file
    /// that round-tripped through the peer, and the peer replaces its copy.
    /// Absent: the sender never received this path — a new file or the
    /// sender's own re-edit (the peer's arrivals ledger still catches that).
    FileOffer { id: u32, path: String, size: u64, mtime_ns: u64,
        #[serde(default, skip_serializing_if = "Option::is_none")] base_mtime_ns: Option<u64> },
    /// Begin (or continue at `offset`).
    FileAccept { id: u32, offset: u64 },
    /// The peer already holds an identical file.
    FileSkip { id: u32 },
    /// Last byte of `id` sent.
    FileDone { id: u32 },
    /// The file is complete in the drop folder.
    FileOk { id: u32 },
    /// Everything below `offset` is written to disk (flow control).
    FileAck { id: u32, offset: u64 },
    /// `code`: `bad_path`, `no_space`, `io`, `aborted`; `id` when it names a file.
    FileError { #[serde(default, skip_serializing_if = "Option::is_none")] id: Option<u32>, code: String, #[serde(default)] msg: String },
    #[serde(other)]
    Unknown,
}

impl FileMsg {
    pub fn parse(json: &[u8]) -> Result<Self> {
        Ok(serde_json::from_slice(json)?)
    }
    pub fn to_json(&self) -> Result<Vec<u8>> {
        Ok(serde_json::to_vec(self)?)
    }
}

/// Validate an offered `path` (PROTOCOL.md §5.7): relative, `/`-separated, no
/// empty, leading-`/`, `..` or `.` components, no control characters.
pub fn valid_path(path: &str) -> bool {
    if path.is_empty() || path.len() > 1024 || path.starts_with('/') || path.contains('\\') {
        return false;
    }
    if path.chars().any(|c| c.is_control()) {
        return false;
    }
    path.split('/').all(|c| !c.is_empty() && c != "." && c != "..")
}

/// `.<name>.panelin5k-partial` beside the target.
pub fn partial_name(target: &std::path::Path) -> std::path::PathBuf {
    let mut name = std::ffi::OsString::from(".");
    name.push(target.file_name().unwrap_or_default());
    name.push(".panelin5k-partial");
    target.with_file_name(name)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn data_header_round_trip() {
        let h = DataHeader { file_id: 7, offset: 1 << 40, data_len: 12 };
        let b = h.encode();
        assert_eq!(DataHeader::decode(&b).unwrap(), h);
        assert_eq!(b.len(), DATA_HEADER_LEN);
    }

    #[test]
    fn record_round_trip_both_kinds() {
        let mut out = Vec::new();
        let msg = FileMsg::FileOffer { id: 1, path: "a/b.txt".into(), size: 5, mtime_ns: 9, base_mtime_ns: None };
        encode_record(&Record::Json(msg.to_json().unwrap()), &mut out).unwrap();
        let (r, used) = decode_record(&out).unwrap().unwrap();
        assert_eq!(used, out.len());
        assert_eq!(FileMsg::parse(match &r { Record::Json(j) => j, _ => panic!() }).unwrap(), msg);

        let data = Record::Data { header: DataHeader { file_id: 2, offset: 8, data_len: 3 }, data: vec![1, 2, 3] };
        encode_record(&data, &mut out).unwrap();
        let (r, used) = decode_record(&out).unwrap().unwrap();
        assert_eq!(used, out.len());
        assert_eq!(r, data);
    }

    #[test]
    fn record_limits() {
        assert!(decode_record(&[0, 0, 0, 0]).is_err()); // length 0
        let big = ((MAX_RECORD_LEN + 1) as u32).to_le_bytes();
        assert!(decode_record(&big).is_err()); // too long
        assert!(decode_record(&3u32.to_le_bytes()).unwrap().is_none()); // incomplete
        assert!(decode_record(&[5, 0, 0, 0, 9]).unwrap().is_none()); // bad kind, incomplete
        // data record whose data_len disagrees with the bytes the record carries
        let mut b = 25u32.to_le_bytes().to_vec(); // declares 1 + 16 + 8, header says 7
        b.push(KIND_DATA);
        b.extend_from_slice(&DataHeader { file_id: 1, offset: 0, data_len: 7 }.encode());
        b.extend_from_slice(&[0u8; 8]);
        assert!(decode_record(&b).is_err());
        // header says 4 MiB + 1: the record length goes over the maximum, rejected at the prefix
        let mut b = Vec::new();
        b.extend_from_slice(&((1 + DATA_HEADER_LEN + MAX_FILE_DATA + 1) as u32).to_le_bytes());
        b.push(KIND_DATA);
        b.extend_from_slice(&DataHeader { file_id: 1, offset: 0, data_len: (MAX_FILE_DATA + 1) as u32 }.encode());
        assert!(decode_record(&b).is_err());
    }

    #[test]
    fn paths() {
        assert!(valid_path("a.txt"));
        assert!(valid_path("sub/dir/a.txt"));
        assert!(!valid_path(""));
        assert!(!valid_path("/abs"));
        assert!(!valid_path("../up"));
        assert!(!valid_path("a/../b"));
        assert!(!valid_path("a//b"));
        assert!(!valid_path("a\nb"));
        assert!(!valid_path("a\\b"));
    }

    #[test]
    fn unknown_t_and_partial_names() {
        assert_eq!(FileMsg::parse(br#"{"t":"from_the_future","a":1}"#).unwrap(), FileMsg::Unknown);
        let e = FileMsg::FileError { id: None, code: "no_space".into(), msg: "".into() };
        assert!(serde_json::to_vec(&e).unwrap().iter().all(|&b| b != 0)); // no NULs, id omitted
        let p = partial_name(std::path::Path::new("/tmp/drop/a.txt"));
        assert_eq!(p, std::path::PathBuf::from("/tmp/drop/.a.txt.panelin5k-partial"));
    }
}
