// SPDX-License-Identifier: GPL-3.0-only
//! Pairing and auth crypto (PROTOCOL.md §4.3, §4.4).
use hkdf::Hkdf;
use hmac::{Hmac, Mac};
use sha2::{Digest, Sha256};
use subtle::ConstantTimeEq;
use x25519_dalek::{PublicKey, StaticSecret};

type HmacSha256 = Hmac<Sha256>;

pub fn hmac(key: &[u8], parts: &[&[u8]]) -> [u8; 32] {
    let mut m = HmacSha256::new_from_slice(key).expect("hmac accepts any key length");
    for p in parts {
        m.update(p);
    }
    m.finalize().into_bytes().into()
}

pub fn ct_eq(a: &[u8], b: &[u8]) -> bool {
    a.ct_eq(b).into()
}

pub fn public_key(private: &[u8; 32]) -> [u8; 32] {
    PublicKey::from(&StaticSecret::from(*private)).to_bytes()
}

pub fn x25519(own_priv: &[u8; 32], peer_pub: &[u8; 32]) -> [u8; 32] {
    StaticSecret::from(*own_priv).diffie_hellman(&PublicKey::from(*peer_pub)).to_bytes()
}

pub struct PairInputs<'a> {
    pub sender_id: &'a [u8; 16],
    pub receiver_id: &'a [u8; 16],
    pub sender_pub: &'a [u8; 32],
    pub receiver_pub: &'a [u8; 32],
    pub sender_nonce: &'a [u8; 16],
    pub pair_nonce: &'a [u8; 16],
}

pub struct PairKeys {
    pub transcript: [u8; 32],
    pub sas: String,
    pub psk: [u8; 32],
}

impl PairKeys {
    pub fn derive(shared: &[u8; 32], i: &PairInputs) -> Self {
        let mut h = Sha256::new();
        h.update(b"PanelLink pair v1");
        h.update(i.sender_id);
        h.update(i.receiver_id);
        h.update(i.sender_pub);
        h.update(i.receiver_pub);
        h.update(i.sender_nonce);
        h.update(i.pair_nonce);
        let transcript: [u8; 32] = h.finalize().into();

        let sas_mac = hmac(shared, &[b"sas", &transcript]);
        let n = u32::from_be_bytes(sas_mac[0..4].try_into().unwrap()) % 1_000_000;
        let sas = format!("{n:06}");

        let mut psk = [0u8; 32];
        Hkdf::<Sha256>::new(Some(&transcript), shared)
            .expand(b"PanelLink psk v1", &mut psk)
            .expect("32 bytes is a valid HKDF-SHA256 length");
        Self { transcript, sas, psk }
    }

    pub fn sender_confirm(&self) -> [u8; 32] {
        hmac(&self.psk, &[b"sender-confirm", &self.transcript])
    }
    pub fn receiver_confirm(&self) -> [u8; 32] {
        hmac(&self.psk, &[b"receiver-confirm", &self.transcript])
    }
}

pub fn auth_sender_mac(psk: &[u8; 32], receiver_nonce: &[u8; 16], sender_nonce: &[u8; 16]) -> [u8; 32] {
    hmac(psk, &[b"auth-sender", receiver_nonce, sender_nonce])
}
pub fn auth_receiver_mac(psk: &[u8; 32], receiver_nonce: &[u8; 16], sender_nonce: &[u8; 16]) -> [u8; 32] {
    hmac(psk, &[b"auth-receiver", sender_nonce, receiver_nonce])
}

pub fn session_key(psk: &[u8; 32], receiver_nonce: &[u8; 16], sender_nonce: &[u8; 16]) -> [u8; 32] {
    let mut salt = [0u8; 32];
    salt[..16].copy_from_slice(receiver_nonce);
    salt[16..].copy_from_slice(sender_nonce);
    let mut k = [0u8; 32];
    Hkdf::<Sha256>::new(Some(&salt), psk)
        .expand(b"PanelLink session v1", &mut k)
        .expect("32 bytes is a valid HKDF-SHA256 length");
    k
}

pub fn video_token(session_key: &[u8; 32], stripe: u8) -> [u8; 32] {
    hmac(session_key, &[b"video", &[stripe]])
}
pub fn audio_token(session_key: &[u8; 32]) -> [u8; 32] {
    hmac(session_key, &[b"audio"])
}

pub fn mic_token(session_key: &[u8; 32]) -> [u8; 32] {
    hmac(session_key, &[b"mic"])
}
pub fn camera_token(session_key: &[u8; 32]) -> [u8; 32] {
    hmac(session_key, &[b"camera"])
}

/// File exchange channel (PROTOCOL.md §5.7).
pub fn files_token(session_key: &[u8; 32]) -> [u8; 32] {
    hmac(session_key, &[b"files"])
}

/// Parse a lowercase hyphenated UUID string to its 16 raw bytes.
pub fn uuid_bytes(s: &str) -> Option<[u8; 16]> {
    let hex: String = s.chars().filter(|c| *c != '-').collect();
    if hex.len() != 32 || s.len() != 36 {
        return None;
    }
    let mut out = [0u8; 16];
    for (i, o) in out.iter_mut().enumerate() {
        *o = u8::from_str_radix(&hex[2 * i..2 * i + 2], 16).ok()?;
    }
    Some(out)
}
