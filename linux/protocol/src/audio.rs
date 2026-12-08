// SPDX-License-Identifier: GPL-3.0-only
//! Audio packet header (PROTOCOL.md §7): 32 bytes.
use crate::{need, ProtoError, Result};

pub const AUDIO_HEADER_LEN: usize = 32;
pub const AUDIO_MAGIC: &[u8; 4] = b"PLAU";
pub const MAX_AUDIO_PAYLOAD: u32 = 1 << 20;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AudioHeader {
    pub format: u8, // 1 = s16le, 2 = f32le
    pub channels: u8,
    pub sample_rate: u32,
    pub seq: u32,
    pub frames: u32,
    pub capture_ts_ns: u64,
    pub payload_len: u32,
}

impl AudioHeader {
    pub fn encode(&self) -> [u8; AUDIO_HEADER_LEN] {
        let mut b = [0u8; AUDIO_HEADER_LEN];
        b[0..4].copy_from_slice(AUDIO_MAGIC);
        b[4] = 1;
        b[5] = self.format;
        b[6] = self.channels;
        b[8..12].copy_from_slice(&self.sample_rate.to_le_bytes());
        b[12..16].copy_from_slice(&self.seq.to_le_bytes());
        b[16..20].copy_from_slice(&self.frames.to_le_bytes());
        b[20..28].copy_from_slice(&self.capture_ts_ns.to_le_bytes());
        b[28..32].copy_from_slice(&self.payload_len.to_le_bytes());
        b
    }

    pub fn decode(b: &[u8]) -> Result<Self> {
        need(b, AUDIO_HEADER_LEN)?;
        if &b[0..4] != AUDIO_MAGIC {
            return Err(ProtoError::BadMagic);
        }
        if b[4] != 1 {
            return Err(ProtoError::BadVersion(b[4]));
        }
        let h = Self {
            format: b[5],
            channels: b[6],
            sample_rate: u32::from_le_bytes(b[8..12].try_into().unwrap()),
            seq: u32::from_le_bytes(b[12..16].try_into().unwrap()),
            frames: u32::from_le_bytes(b[16..20].try_into().unwrap()),
            capture_ts_ns: u64::from_le_bytes(b[20..28].try_into().unwrap()),
            payload_len: u32::from_le_bytes(b[28..32].try_into().unwrap()),
        };
        let bps = match h.format {
            1 => 2,
            2 => 4,
            _ => return Err(ProtoError::Invalid("audio format")),
        };
        if h.channels == 0 || h.payload_len > MAX_AUDIO_PAYLOAD {
            return Err(ProtoError::Invalid("audio channels/payload_len"));
        }
        if h.payload_len as u64 != h.frames as u64 * h.channels as u64 * bps {
            return Err(ProtoError::Invalid("audio payload_len mismatch"));
        }
        Ok(h)
    }
}
