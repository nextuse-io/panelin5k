// SPDX-License-Identifier: GPL-3.0-only
//! `%LOCALAPPDATA%\Panelin5K\settings.json`: what the user chose in the panel. Unknown keys are kept (later
//! features add their own), a missing or damaged file gives the defaults (the damaged one is kept as `.bad`).
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

/// Per receiver (by receiver id): the display choices. Stored already so they survive upgrades.
#[derive(Serialize, Deserialize, Clone, Debug, Default, PartialEq)]
#[serde(default)]
pub struct ReceiverSettings {
    /// `"WxH"` or None for the receiver's native size.
    pub resolution: Option<String>,
    /// `"left"`, `"right"`, `"above"`, `"below"` of the main screen, or None for Windows' choice.
    pub position: Option<String>,
}

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
#[serde(default)]
pub struct Settings {
    /// Connect to a paired receiver as soon as one is found (and again after a session ended unexpectedly).
    pub auto_connect: bool,
    /// The receiver's keyboard and mouse may drive this PC.
    pub input: bool,
    pub files: bool,
    /// The system audio goes to the receiver ("Sound on the iMac").
    pub sound: bool,
    pub files_folder: Option<String>,
    pub launch_at_login: bool,
    /// Receiver id of the last session; auto-connect prefers it.
    pub last_receiver: Option<String>,
    pub receivers: BTreeMap<String, ReceiverSettings>,
    #[serde(flatten)]
    pub extra: Map<String, Value>,
}

impl Default for Settings {
    fn default() -> Self {
        Self { auto_connect: true, input: true, files: true, sound: true, files_folder: None, launch_at_login: false, last_receiver: None,
            receivers: BTreeMap::new(), extra: Map::new() }
    }
}

impl Settings {
    pub fn path(dir: &Path) -> PathBuf { dir.join("settings.json") }

    /// Loads the settings from `dir`. The second value says what was wrong with the file, if anything.
    pub fn load(dir: &Path) -> (Settings, Option<String>) {
        let path = Self::path(dir);
        let raw = match std::fs::read(&path) {
            Ok(r) => r,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return (Settings::default(), None),
            Err(e) => return (Settings::default(), Some(format!("cannot read {}: {e}", path.display()))),
        };
        let text = String::from_utf8_lossy(&raw);
        match serde_json::from_str::<Settings>(text.trim_start_matches('\u{feff}')) {
            Ok(s) => (s, None),
            Err(e) => {
                let _ = std::fs::rename(&path, path.with_extension("json.bad"));
                (Settings::default(), Some(format!("settings.json was damaged ({e}); starting with the defaults")))
            }
        }
    }

    /// Writes the file atomically (temp file, then rename).
    pub fn save(&self, dir: &Path) -> std::io::Result<()> {
        std::fs::create_dir_all(dir)?;
        let path = Self::path(dir);
        let tmp = path.with_extension("json.tmp");
        std::fs::write(&tmp, serde_json::to_string_pretty(self).map_err(std::io::Error::other)?)?;
        std::fs::rename(tmp, path)
    }

    pub fn to_json(&self) -> Value { serde_json::to_value(self).unwrap_or(Value::Null) }
}

#[cfg(test)]
mod tests {
    use super::*;

    pub fn temp_dir(name: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("p5k-test-{name}-{}-{:?}", std::process::id(), std::thread::current().id()).replace(['(', ')'], ""));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        d
    }

    #[test]
    fn defaults_when_missing() {
        let d = temp_dir("settings-missing");
        let (s, warn) = Settings::load(&d);
        assert_eq!(s, Settings::default());
        assert!(warn.is_none());
        assert!(s.auto_connect && s.input && s.files, "file exchange is on by default (docs/file-exchange.md)");
    }

    #[test]
    fn save_and_load_round_trip_and_keep_unknown_keys() {
        let d = temp_dir("settings-roundtrip");
        std::fs::write(Settings::path(&d), r#"{"auto_connect":false,"future_feature":{"x":1},"receivers":{"abc":{"resolution":"2560x1440"}}}"#).unwrap();
        let (mut s, warn) = Settings::load(&d);
        assert!(warn.is_none());
        assert!(!s.auto_connect);
        assert_eq!(s.receivers["abc"].resolution.as_deref(), Some("2560x1440"));
        s.last_receiver = Some("abc".into());
        s.save(&d).unwrap();
        let (t, _) = Settings::load(&d);
        assert_eq!(s, t);
        assert_eq!(t.extra["future_feature"]["x"], 1);
    }

    #[test]
    fn damaged_file_gives_defaults_and_is_kept() {
        let d = temp_dir("settings-bad");
        std::fs::write(Settings::path(&d), "{ not json").unwrap();
        let (s, warn) = Settings::load(&d);
        assert_eq!(s, Settings::default());
        assert!(warn.unwrap().contains("damaged"));
        assert!(d.join("settings.json.bad").exists());
        assert!(!Settings::path(&d).exists());
    }

    #[test]
    fn bom_is_tolerated() {
        let d = temp_dir("settings-bom");
        std::fs::write(Settings::path(&d), "\u{feff}{\"input\":false}").unwrap();
        let (s, warn) = Settings::load(&d);
        assert!(warn.is_none() && !s.input);
    }
}
