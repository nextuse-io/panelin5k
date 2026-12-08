// SPDX-License-Identifier: GPL-3.0-only
//! Panelin5K wire protocol v1 (see `PROTOCOL.md`). All integers little-endian.
pub mod audio;
pub mod camera;
pub mod channel;
pub mod control;
pub mod crypto;
pub mod files;
pub mod frame;

pub const PROTO_VERSION: u32 = 1;
pub const PORT_CONTROL: u16 = 47800;
pub const PORT_VIDEO: u16 = 47801;
pub const PORT_AUDIO: u16 = 47802;
pub const PORT_FILES: u16 = 47803;

#[derive(Debug, thiserror::Error)]
pub enum ProtoError {
    #[error("buffer too short: need {need}, have {have}")]
    Short { need: usize, have: usize },
    #[error("bad magic")]
    BadMagic,
    #[error("unsupported version {0}")]
    BadVersion(u8),
    #[error("invalid field: {0}")]
    Invalid(&'static str),
    #[error("control frame too large: {0}")]
    TooLarge(usize),
    #[error("json: {0}")]
    Json(#[from] serde_json::Error),
    #[error("base64: {0}")]
    B64(#[from] base64::DecodeError),
}

pub type Result<T> = std::result::Result<T, ProtoError>;

pub(crate) fn need(b: &[u8], n: usize) -> Result<()> {
    if b.len() < n {
        Err(ProtoError::Short { need: n, have: b.len() })
    } else {
        Ok(())
    }
}
