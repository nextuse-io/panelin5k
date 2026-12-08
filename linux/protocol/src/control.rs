// SPDX-License-Identifier: GPL-3.0-only
//! Control channel framing (PROTOCOL.md §4.1) and message types.
use crate::{ProtoError, Result};
use base64::{engine::general_purpose::STANDARD as B64, Engine};
use serde::{Deserialize, Serialize};
use serde_json::Value;

pub const MAX_CONTROL_LEN: usize = 1 << 20;

/// Encode `[u32 LE length][JSON]` from a serializable message.
pub fn encode_frame<T: Serialize>(msg: &T) -> Result<Vec<u8>> {
    let json = serde_json::to_vec(msg)?;
    if json.len() > MAX_CONTROL_LEN {
        return Err(ProtoError::TooLarge(json.len()));
    }
    let mut out = Vec::with_capacity(4 + json.len());
    out.extend_from_slice(&(json.len() as u32).to_le_bytes());
    out.extend_from_slice(&json);
    Ok(out)
}

/// Try to take one frame from the front of `buf`. Returns the JSON bytes and
/// total bytes consumed, or `None` if more data is needed. A declared length
/// over 1 MiB is an error as soon as the 4-byte prefix is seen.
pub fn decode_frame(buf: &[u8]) -> Result<Option<(&[u8], usize)>> {
    if buf.len() < 4 {
        return Ok(None);
    }
    let len = u32::from_le_bytes(buf[0..4].try_into().unwrap()) as usize;
    if len > MAX_CONTROL_LEN {
        return Err(ProtoError::TooLarge(len));
    }
    if buf.len() < 4 + len {
        return Ok(None);
    }
    Ok(Some((&buf[4..4 + len], 4 + len)))
}

/// Base64 (standard, padded) helpers for binary JSON fields.
pub fn b64_encode(b: &[u8]) -> String {
    B64.encode(b)
}
pub fn b64_decode(s: &str) -> Result<Vec<u8>> {
    Ok(B64.decode(s)?)
}
pub fn b64_array<const N: usize>(s: &str) -> Result<[u8; N]> {
    b64_decode(s)?.try_into().map_err(|_| ProtoError::Invalid("base64 length"))
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct Display {
    pub w: u32,
    pub h: u32,
    pub hz: u32,
    pub bits: u32,
    pub colorspace: String,
    pub ppi: u32,
}

pub const HID_PAGE_KEYBOARD: u8 = 7;
fn page_keyboard() -> u8 { HID_PAGE_KEYBOARD }

/// Keeps `hello` byte-compatible with pre-§5.7 senders: the field is only on the wire when true.
fn is_false(b: &bool) -> bool { !*b }

/// Control messages. Unknown `t` values deserialize to `Unknown` so callers
/// can ignore them as the spec requires; unknown fields are ignored by serde.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(tag = "t", rename_all = "snake_case")]
pub enum Control {
    Hello { proto: u32, sender_id: String, name: String, os: String, caps: Vec<String>, max_stripes: u32,
            /// File-exchange-only session (PROTOCOL.md §5.7); omitted when false.
            #[serde(default, skip_serializing_if = "is_false")] files_only: bool },
    HelloAck {
        proto: u32, receiver_id: String, name: String, display: Display, caps: Vec<String>,
        stripes: u32, max_inflight: u32, paired: bool, receiver_nonce: String,
    },
    PairBegin { sender_pub: String, sender_nonce: String },
    PairOffer { receiver_pub: String, pair_nonce: String },
    PairConfirm { mac: String },
    PairDone { mac: String },
    PairCancel {},
    Auth { sender_nonce: String, mac: String },
    AuthOk { session_id: String, mac: String },
    Start { w: u32, h: u32, hz: u32 },
    Started {},
    Bye { #[serde(default)] reason: String },
    Error { code: String, #[serde(default)] msg: String },
    FrameApplied { seq: u64, rx_ns: u64, applied_ns: u64 },
    FramePresented { seq: u64, present_ns: u64 },
    Vblank { period_ns: u64, last_ns: u64 },
    RequestFull {},
    Ping { t1: u64 },
    Pong { t1: u64, t2: u64, t3: u64 },
    SetBrightness { value: f64 },
    Brightness { value: f64 },
    SetVolume { value: f64, muted: bool },
    Volume { value: f64, muted: bool },
    Stats(Value),
    /// R→S: the receiver starts or stops forwarding its keyboard and mouse (PROTOCOL.md §5.5).
    InputActive { on: bool },
    /// R→S: absolute pointer position, 0..=65535 across the sender's display.
    InputPtr { x: u16, y: u16 },
    /// R→S: relative pointer motion in 1/65535 of the sender display width (`dx`) and height (`dy`); only sent when `input_state` has `rel`.
    InputRel { dx: i32, dy: i32 },
    /// R→S: button 1 left, 2 right, 3 middle, 4 back, 5 forward.
    InputBtn { b: u8, d: bool },
    /// R→S: scroll in 1/120 of a wheel notch; positive dy scrolls down, positive dx scrolls right.
    InputScroll { dx: i32, dy: i32 },
    /// R→S: USB HID usage `u` on page `p` (7 keyboard, 12 consumer), pressed or released.
    InputKey { u: u16, #[serde(default = "page_keyboard")] p: u8, d: bool },
    /// R→S: release every key and button now.
    InputRelease {},
    /// S→R: the sender accepts (`on`) or refuses input; `why` says why not (e.g. "accessibility"); `rel` says it understands `input_rel`.
    InputState { on: bool, #[serde(default)] why: String, #[serde(default)] rel: bool },
    /// S→R: an app on the sender opened its virtual microphone (`kind` "mic") or camera ("camera"); the sender then opens the capture channel (PROTOCOL.md §5.6).
    CaptureRequest { kind: String, #[serde(default)] w: u32, #[serde(default)] h: u32, #[serde(default)] fps: u32, #[serde(default)] rate: u32, #[serde(default)] ch: u8 },
    /// S→R: the virtual device was closed; the receiver stops capturing.
    CaptureStop { kind: String },
    /// R→S: the receiver captures (`on`) or refuses; `why` says why not ("disabled", "no_device", "busy").
    CaptureState { kind: String, on: bool, #[serde(default)] why: String },
    #[serde(other)]
    Unknown,
}

impl Control {
    pub fn parse(json: &[u8]) -> Result<Self> {
        Ok(serde_json::from_slice(json)?)
    }
}
