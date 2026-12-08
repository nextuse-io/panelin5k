// SPDX-License-Identifier: GPL-3.0-only
//! Channel hello (PROTOCOL.md §3.1): 64 bytes.
use crate::{need, ProtoError, Result};

pub const CHANNEL_HELLO_LEN: usize = 64;
pub const CHANNEL_MAGIC: &[u8; 8] = b"PLCHAN01";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ChannelKind {
    Video = 1,
    Audio = 2,
    /// Receiver to sender: the receiver's microphone (PROTOCOL.md §5.6).
    Mic = 3,
    /// Receiver to sender: the receiver's camera.
    Camera = 4,
    /// Either direction: file exchange over the files port (PROTOCOL.md §5.7).
    Files = 5,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ChannelHello {
    pub channel: ChannelKind,
    pub stripe_index: u8,
    pub stripe_count: u8,
    pub session_id: [u8; 16],
    pub token: [u8; 32],
}

impl ChannelHello {
    pub fn encode(&self) -> [u8; CHANNEL_HELLO_LEN] {
        let mut b = [0u8; CHANNEL_HELLO_LEN];
        b[0..8].copy_from_slice(CHANNEL_MAGIC);
        b[8] = self.channel as u8;
        b[9] = self.stripe_index;
        b[10] = self.stripe_count;
        b[16..32].copy_from_slice(&self.session_id);
        b[32..64].copy_from_slice(&self.token);
        b
    }

    pub fn decode(b: &[u8]) -> Result<Self> {
        need(b, CHANNEL_HELLO_LEN)?;
        if &b[0..8] != CHANNEL_MAGIC {
            return Err(ProtoError::BadMagic);
        }
        let channel = match b[8] {
            1 => ChannelKind::Video,
            2 => ChannelKind::Audio,
            3 => ChannelKind::Mic,
            4 => ChannelKind::Camera,
            5 => ChannelKind::Files,
            _ => return Err(ProtoError::Invalid("channel")),
        };
        if b[10] == 0 || b[9] >= b[10] {
            return Err(ProtoError::Invalid("stripe index/count"));
        }
        Ok(Self {
            channel,
            stripe_index: b[9],
            stripe_count: b[10],
            session_id: b[16..32].try_into().unwrap(),
            token: b[32..64].try_into().unwrap(),
        })
    }
}
