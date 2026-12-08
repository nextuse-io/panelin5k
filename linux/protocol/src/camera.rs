// SPDX-License-Identifier: GPL-3.0-only
//! Camera frame header (PROTOCOL.md §7.1): 32 bytes, then `payload_len` bytes of the codec's frame.
use crate::{need, ProtoError, Result};

pub const CAMERA_HEADER_LEN: usize = 32;
pub const CAMERA_MAGIC: &[u8; 4] = b"PLCM";
pub const MAX_CAMERA_PAYLOAD: u32 = 16 << 20;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CameraHeader {
    pub codec: u8, // 1 = MJPEG (one complete JPEG per frame)
    pub width: u16,
    pub height: u16,
    pub seq: u32,
    pub capture_ts_ns: u64,
    pub payload_len: u32,
}

impl CameraHeader {
    pub fn encode(&self) -> [u8; CAMERA_HEADER_LEN] {
        let mut b = [0u8; CAMERA_HEADER_LEN];
        b[0..4].copy_from_slice(CAMERA_MAGIC);
        b[4] = 1;
        b[5] = self.codec;
        b[8..10].copy_from_slice(&self.width.to_le_bytes());
        b[10..12].copy_from_slice(&self.height.to_le_bytes());
        b[12..16].copy_from_slice(&self.seq.to_le_bytes());
        b[20..28].copy_from_slice(&self.capture_ts_ns.to_le_bytes());
        b[28..32].copy_from_slice(&self.payload_len.to_le_bytes());
        b
    }

    pub fn decode(b: &[u8]) -> Result<Self> {
        need(b, CAMERA_HEADER_LEN)?;
        if &b[0..4] != CAMERA_MAGIC {
            return Err(ProtoError::BadMagic);
        }
        if b[4] != 1 {
            return Err(ProtoError::BadVersion(b[4]));
        }
        let h = Self {
            codec: b[5],
            width: u16::from_le_bytes(b[8..10].try_into().unwrap()),
            height: u16::from_le_bytes(b[10..12].try_into().unwrap()),
            seq: u32::from_le_bytes(b[12..16].try_into().unwrap()),
            capture_ts_ns: u64::from_le_bytes(b[20..28].try_into().unwrap()),
            payload_len: u32::from_le_bytes(b[28..32].try_into().unwrap()),
        };
        if h.codec != 1 {
            return Err(ProtoError::Invalid("camera codec"));
        }
        if h.payload_len == 0 || h.payload_len > MAX_CAMERA_PAYLOAD {
            return Err(ProtoError::Invalid("camera payload_len"));
        }
        Ok(h)
    }
}
