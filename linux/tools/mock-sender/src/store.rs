// SPDX-License-Identifier: GPL-3.0-only
//! Persistent sender identity and pairing keys (a 0600 JSON file, like the spec's non-macOS sender store).
use panelin5k_protocol::control::{b64_array, b64_encode};
use serde_json::{json, Value};
use std::path::{Path, PathBuf};

pub struct Store {
    path: PathBuf,
    v: Value,
}

pub fn random<const N: usize>() -> [u8; N] {
    let mut b = [0u8; N];
    getrandom::getrandom(&mut b).expect("os randomness");
    b
}

pub fn uuid_v4() -> String {
    let mut b: [u8; 16] = random();
    b[6] = (b[6] & 0x0f) | 0x40;
    b[8] = (b[8] & 0x3f) | 0x80;
    let h: String = b.iter().map(|x| format!("{x:02x}")).collect();
    format!("{}-{}-{}-{}-{}", &h[0..8], &h[8..12], &h[12..16], &h[16..20], &h[20..32])
}

impl Store {
    pub fn open(dir: &Path) -> std::io::Result<Self> {
        std::fs::create_dir_all(dir)?;
        let path = dir.join("mock-sender.json");
        let mut v: Value = std::fs::read(&path).ok().and_then(|b| serde_json::from_slice(&b).ok()).unwrap_or_else(|| json!({}));
        if v.get("sender_id").is_none() {
            v["sender_id"] = json!(uuid_v4());
            v["peers"] = json!({});
        }
        let s = Self { path, v };
        s.save()?;
        Ok(s)
    }
    pub fn sender_id(&self) -> String { self.v["sender_id"].as_str().unwrap().to_string() }
    pub fn psk(&self, receiver_id: &str) -> Option<[u8; 32]> {
        self.v["peers"][receiver_id].as_str().and_then(|s| b64_array::<32>(s).ok())
    }
    pub fn set_psk(&mut self, receiver_id: &str, psk: &[u8; 32]) -> std::io::Result<()> {
        self.v["peers"][receiver_id] = json!(b64_encode(psk));
        self.save()
    }
    fn save(&self) -> std::io::Result<()> {
        use std::io::Write;
        use std::os::unix::fs::OpenOptionsExt;
        let mut f = std::fs::OpenOptions::new().write(true).create(true).truncate(true).mode(0o600).open(&self.path)?;
        f.write_all(serde_json::to_string_pretty(&self.v).unwrap().as_bytes())
    }
}
