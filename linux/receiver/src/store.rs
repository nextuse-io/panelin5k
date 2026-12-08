// SPDX-License-Identifier: GPL-3.0-only
//! Receiver identity and paired-sender keys: `receiver.json` and `peers.json` (mode 0600) in the state dir.
use panelin5k_protocol::control::{b64_array, b64_encode};
use serde_json::{json, Value};
use std::io::Write;
use std::os::unix::fs::OpenOptionsExt;
use std::path::{Path, PathBuf};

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

pub fn uuid_string(b: &[u8; 16]) -> String {
    let h: String = b.iter().map(|x| format!("{x:02x}")).collect();
    format!("{}-{}-{}-{}-{}", &h[0..8], &h[8..12], &h[12..16], &h[16..20], &h[20..32])
}

pub struct Store {
    id_path: PathBuf,
    peers_path: PathBuf,
    info_path: PathBuf,
    id: Value,
    peers: Value,
    /// `peer-info.json`: {sender id: {"name", "last_seen" (unix s)}}, for the control panels. Kept apart
    /// from `peers.json` so that file's format (id -> PSK) is unchanged.
    info: Value,
    settings_path: PathBuf,
    /// `settings.json`: choices made in the control panels (e.g. the workspace).
    settings: Value,
}

/// A paired sender, as the control panels list it.
#[derive(Debug, Clone, PartialEq)]
pub struct Peer { pub id: String, pub name: Option<String>, pub last_seen: Option<u64> }

fn write_private(path: &Path, v: &Value) -> std::io::Result<()> {
    let tmp = path.with_extension("tmp");
    let mut f = std::fs::OpenOptions::new().write(true).create(true).truncate(true).mode(0o600).open(&tmp)?;
    f.write_all(serde_json::to_string_pretty(v).unwrap().as_bytes())?;
    f.sync_all()?;
    std::fs::rename(tmp, path)
}

impl Store {
    pub fn open(dir: &Path, default_name: &str) -> std::io::Result<Self> {
        std::fs::create_dir_all(dir)?;
        let (id_path, peers_path) = (dir.join("receiver.json"), dir.join("peers.json"));
        let load = |p: &Path| std::fs::read(p).ok().and_then(|b| serde_json::from_slice::<Value>(&b).ok());
        let mut id = load(&id_path).unwrap_or_else(|| json!({}));
        if id.get("id").is_none() {
            id["id"] = json!(uuid_v4());
            id["name"] = json!(default_name);
            write_private(&id_path, &id)?;
        }
        let peers = load(&peers_path).unwrap_or_else(|| json!({}));
        let info_path = dir.join("peer-info.json");
        let info = load(&info_path).unwrap_or_else(|| json!({}));
        let settings_path = dir.join("settings.json");
        let settings = load(&settings_path).unwrap_or_else(|| json!({}));
        Ok(Self { id_path, peers_path, info_path, id, peers, info, settings_path, settings })
    }
    pub fn receiver_id(&self) -> String { self.id["id"].as_str().unwrap().to_string() }
    pub fn name(&self) -> String { self.id["name"].as_str().unwrap_or("Panelin5K").to_string() }
    pub fn psk(&self, peer_id: &str) -> Option<[u8; 32]> { self.peers[peer_id].as_str().and_then(|s| b64_array::<32>(s).ok()) }
    pub fn set_psk(&mut self, peer_id: &str, psk: &[u8; 32]) -> std::io::Result<()> {
        self.peers[peer_id] = json!(b64_encode(psk));
        write_private(&self.peers_path, &self.peers)
    }
    pub fn setting(&self, key: &str) -> Option<String> { self.settings[key].as_str().map(str::to_string) }
    pub fn set_setting(&mut self, key: &str, v: Option<&str>) -> std::io::Result<()> {
        match v { Some(v) => self.settings[key] = json!(v), None => { if let Some(o) = self.settings.as_object_mut() { o.remove(key); } } }
        write_private(&self.settings_path, &self.settings)
    }
    /// Remember a sender's display name after it authenticated.
    pub fn seen(&mut self, peer_id: &str, name: &str) -> std::io::Result<()> {
        let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_secs());
        self.info[peer_id] = json!({ "name": name, "last_seen": now });
        write_private(&self.info_path, &self.info)
    }
    pub fn peers(&self) -> Vec<Peer> {
        let mut v: Vec<Peer> = self.peers.as_object().map(|o| o.keys().map(|id| Peer {
            id: id.clone(), name: self.info[id]["name"].as_str().map(str::to_string), last_seen: self.info[id]["last_seen"].as_u64(),
        }).collect()).unwrap_or_default();
        v.sort_by(|a, b| b.last_seen.cmp(&a.last_seen).then(a.id.cmp(&b.id)));
        v
    }
    /// Forget one sender (its key and name); returns whether it was paired.
    pub fn forget(&mut self, peer_id: &str) -> std::io::Result<bool> {
        let had = self.peers.as_object_mut().and_then(|o| o.remove(peer_id)).is_some();
        if let Some(o) = self.info.as_object_mut() { o.remove(peer_id); }
        write_private(&self.peers_path, &self.peers)?;
        write_private(&self.info_path, &self.info)?;
        Ok(had)
    }
    /// Forget every sender; returns how many were paired.
    pub fn forget_all(&mut self) -> std::io::Result<usize> {
        let n = self.peers.as_object().map_or(0, |o| o.len());
        self.peers = json!({});
        self.info = json!({});
        write_private(&self.peers_path, &self.peers)?;
        write_private(&self.info_path, &self.info)?;
        Ok(n)
    }
    #[allow(dead_code)]
    pub fn id_path(&self) -> &Path { &self.id_path }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn peers_names_and_forget() {
        let d = std::env::temp_dir().join(format!("panelin5k-store-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        let mut s = Store::open(&d, "iMac").unwrap();
        s.set_psk("a", &[1; 32]).unwrap();
        s.set_psk("b", &[2; 32]).unwrap();
        s.seen("a", "HAL3000").unwrap();
        let p = Store::open(&d, "iMac").unwrap().peers();
        assert_eq!(p.len(), 2);
        assert_eq!(p[0].id, "a");
        assert_eq!(p[0].name.as_deref(), Some("HAL3000"));
        assert_eq!(p[1].name, None);
        assert!(s.forget("a").unwrap());
        assert!(!s.forget("a").unwrap());
        assert!(s.psk("a").is_none() && s.psk("b").is_some());
        assert_eq!(s.forget_all().unwrap(), 1);
        s.set_setting("workspace", Some("special:panelin5k")).unwrap();
        assert_eq!(Store::open(&d, "iMac").unwrap().setting("workspace").as_deref(), Some("special:panelin5k"));
        assert!(Store::open(&d, "iMac").unwrap().peers().is_empty());
        let _ = std::fs::remove_dir_all(&d);
    }
}
