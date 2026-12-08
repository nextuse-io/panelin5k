// SPDX-License-Identifier: GPL-3.0-only
//! Video frame part header (PROTOCOL.md §6.1) and RECTS payload (§6.2).
use crate::{need, ProtoError, Result};

pub const FRAME_HEADER_LEN: usize = 64;
pub const RECT_DESC_LEN: usize = 16;
pub const FRAME_MAGIC: &[u8; 4] = b"PLFR";
pub const MAX_PAYLOAD_LEN: u32 = 64 << 20;

pub const FLAG_FULL: u16 = 1 << 0;
pub const FLAG_REFINE: u16 = 1 << 1;
pub const FLAG_IDR: u16 = 1 << 2;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FrameKind {
    Rects = 1,
    HevcParams = 2,
    HevcAu = 3,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FrameHeader {
    pub kind: FrameKind,
    pub flags: u16,
    pub seq: u64,
    pub capture_ts_ns: u64,
    pub send_ts_ns: u64,
    pub canvas_w: u16,
    pub canvas_h: u16,
    pub part_index: u16,
    pub part_count: u16,
    pub rect_count: u16,
    pub payload_len: u32,
}

impl FrameHeader {
    pub fn encode(&self) -> [u8; FRAME_HEADER_LEN] {
        let mut b = [0u8; FRAME_HEADER_LEN];
        b[0..4].copy_from_slice(FRAME_MAGIC);
        b[4] = 1;
        b[5] = self.kind as u8;
        b[6..8].copy_from_slice(&self.flags.to_le_bytes());
        b[8..16].copy_from_slice(&self.seq.to_le_bytes());
        b[16..24].copy_from_slice(&self.capture_ts_ns.to_le_bytes());
        b[24..32].copy_from_slice(&self.send_ts_ns.to_le_bytes());
        b[32..34].copy_from_slice(&self.canvas_w.to_le_bytes());
        b[34..36].copy_from_slice(&self.canvas_h.to_le_bytes());
        b[36..38].copy_from_slice(&self.part_index.to_le_bytes());
        b[38..40].copy_from_slice(&self.part_count.to_le_bytes());
        b[40..42].copy_from_slice(&self.rect_count.to_le_bytes());
        b[44..48].copy_from_slice(&self.payload_len.to_le_bytes());
        b
    }

    /// Decode and validate. Any error here is fatal for the session (§6.5.7).
    pub fn decode(b: &[u8]) -> Result<Self> {
        need(b, FRAME_HEADER_LEN)?;
        if &b[0..4] != FRAME_MAGIC {
            return Err(ProtoError::BadMagic);
        }
        if b[4] != 1 {
            return Err(ProtoError::BadVersion(b[4]));
        }
        let kind = match b[5] {
            1 => FrameKind::Rects,
            2 => FrameKind::HevcParams,
            3 => FrameKind::HevcAu,
            _ => return Err(ProtoError::Invalid("frame kind")),
        };
        let u16at = |o: usize| u16::from_le_bytes(b[o..o + 2].try_into().unwrap());
        let u64at = |o: usize| u64::from_le_bytes(b[o..o + 8].try_into().unwrap());
        let h = Self {
            kind,
            flags: u16at(6),
            seq: u64at(8),
            capture_ts_ns: u64at(16),
            send_ts_ns: u64at(24),
            canvas_w: u16at(32),
            canvas_h: u16at(34),
            part_index: u16at(36),
            part_count: u16at(38),
            rect_count: u16at(40),
            payload_len: u32::from_le_bytes(b[44..48].try_into().unwrap()),
        };
        if h.payload_len > MAX_PAYLOAD_LEN {
            return Err(ProtoError::Invalid("payload_len > 64 MiB"));
        }
        if h.part_count == 0 || h.part_index >= h.part_count {
            return Err(ProtoError::Invalid("part index/count"));
        }
        Ok(h)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PixelFormat {
    Nv12 = 1,
    Bgra8 = 2,
    P010 = 3,
}

impl PixelFormat {
    /// Exact data length for a rectangle of this format, or an error if the
    /// geometry is illegal for it.
    pub fn data_len(self, w: u16, h: u16) -> Result<u32> {
        let (w, h) = (w as u32, h as u32);
        match self {
            PixelFormat::Nv12 => {
                if w % 2 != 0 || h % 2 != 0 {
                    return Err(ProtoError::Invalid("NV12 rect must have even w/h"));
                }
                Ok(w * h * 3 / 2)
            }
            PixelFormat::Bgra8 => Ok(w * h * 4),
            PixelFormat::P010 => Err(ProtoError::Invalid("P010 reserved")),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RectDesc {
    pub x: u16,
    pub y: u16,
    pub w: u16,
    pub h: u16,
    pub format: PixelFormat,
    pub data_len: u32,
}

impl RectDesc {
    pub fn encode(&self) -> [u8; RECT_DESC_LEN] {
        let mut b = [0u8; RECT_DESC_LEN];
        b[0..2].copy_from_slice(&self.x.to_le_bytes());
        b[2..4].copy_from_slice(&self.y.to_le_bytes());
        b[4..6].copy_from_slice(&self.w.to_le_bytes());
        b[6..8].copy_from_slice(&self.h.to_le_bytes());
        b[8] = self.format as u8;
        b[12..16].copy_from_slice(&self.data_len.to_le_bytes());
        b
    }

    /// Decode a descriptor and validate bounds against the canvas and the
    /// format-implied `data_len`.
    pub fn decode(b: &[u8], canvas_w: u16, canvas_h: u16) -> Result<Self> {
        need(b, RECT_DESC_LEN)?;
        let u16at = |o: usize| u16::from_le_bytes(b[o..o + 2].try_into().unwrap());
        let format = match b[8] {
            1 => PixelFormat::Nv12,
            2 => PixelFormat::Bgra8,
            3 => PixelFormat::P010,
            _ => return Err(ProtoError::Invalid("rect format")),
        };
        let r = Self {
            x: u16at(0),
            y: u16at(2),
            w: u16at(4),
            h: u16at(6),
            format,
            data_len: u32::from_le_bytes(b[12..16].try_into().unwrap()),
        };
        if r.w == 0 || r.h == 0 {
            return Err(ProtoError::Invalid("empty rect"));
        }
        if r.x as u32 + r.w as u32 > canvas_w as u32 || r.y as u32 + r.h as u32 > canvas_h as u32 {
            return Err(ProtoError::Invalid("rect out of bounds"));
        }
        if format == PixelFormat::Nv12 && (r.x % 2 != 0 || r.y % 2 != 0) {
            return Err(ProtoError::Invalid("NV12 rect must have even x/y"));
        }
        if format.data_len(r.w, r.h)? != r.data_len {
            return Err(ProtoError::Invalid("rect data_len mismatch"));
        }
        Ok(r)
    }
}

/// Walk a RECTS payload, yielding validated `(descriptor, data)` pairs.
/// Checks that `rect_count` entries consume exactly the payload and that no
/// two rectangles overlap.
pub fn parse_rects<'a>(h: &FrameHeader, payload: &'a [u8]) -> Result<Vec<(RectDesc, &'a [u8])>> {
    if h.kind != FrameKind::Rects {
        return Err(ProtoError::Invalid("not a RECTS part"));
    }
    if payload.len() != h.payload_len as usize {
        return Err(ProtoError::Invalid("payload length != header"));
    }
    let mut out: Vec<(RectDesc, &[u8])> = Vec::with_capacity(h.rect_count as usize);
    let mut off = 0usize;
    for _ in 0..h.rect_count {
        let d = RectDesc::decode(payload.get(off..).unwrap_or(&[]), h.canvas_w, h.canvas_h)?;
        off += RECT_DESC_LEN;
        let end = off + d.data_len as usize;
        let data = payload.get(off..end).ok_or(ProtoError::Short { need: end, have: payload.len() })?;
        off = end;
        for (p, _) in &out {
            let sep = d.x >= p.x + p.w || p.x >= d.x + d.w || d.y >= p.y + p.h || p.y >= d.y + d.h;
            if !sep {
                return Err(ProtoError::Invalid("overlapping rects"));
            }
        }
        out.push((d, data));
    }
    if off != payload.len() {
        return Err(ProtoError::Invalid("trailing bytes in RECTS payload"));
    }
    Ok(out)
}
