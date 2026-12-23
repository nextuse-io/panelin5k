// SPDX-License-Identifier: GPL-3.0-only
//! The install manifest, `%ProgramFiles%\Panelin5K\install.json`: every change the setup made, grouped by the step that
//! made it. Uninstall reads it and removes exactly that (the repository's rule for installers), and an upgrade uses it
//! to find files the new version no longer has. It is written after every step, so even a setup that was killed
//! half-way leaves something uninstallable.
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};

pub const FILE_NAME: &str = "install.json";
pub const SCHEMA: u32 = 1;

/// One thing the setup added: a kind (`file`, `dir`, `service`, `firewall-rule`, `shortcut`, `reg-key`, `reg-value`,
/// `driver`, ...) and its value (a path, a name, a registry path).
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Eq, Hash)]
pub struct Change {
    pub kind: String,
    pub value: String,
}

impl Change {
    pub fn new(kind: &str, value: impl Into<String>) -> Change { Change { kind: kind.into(), value: value.into() } }
}

/// What one step added, and what it wants the user to know.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Eq, Default)]
pub struct StepRecord {
    pub step: String,
    #[serde(default)]
    pub changes: Vec<Change>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub note: Option<String>,
}

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Eq)]
pub struct Manifest {
    pub schema: u32,
    pub product: String,
    pub edition: String,
    pub version: String,
    pub install_dir: String,
    /// Seconds since the Unix epoch (and the same as ISO text for people).
    pub installed_at: String,
    pub steps: Vec<StepRecord>,
}

impl Manifest {
    pub fn new(product: &str, edition: &str, version: &str, install_dir: &Path, installed_at: &str) -> Manifest {
        Manifest { schema: SCHEMA, product: product.into(), edition: edition.into(), version: version.into(),
            install_dir: install_dir.display().to_string(), installed_at: installed_at.into(), steps: Vec::new() }
    }

    pub fn path(install_dir: &Path) -> PathBuf { install_dir.join(FILE_NAME) }

    pub fn load(install_dir: &Path) -> Result<Option<Manifest>, String> {
        let p = Self::path(install_dir);
        let text = match std::fs::read_to_string(&p) {
            Ok(t) => t,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
            Err(e) => return Err(format!("cannot read {}: {e}", p.display())),
        };
        serde_json::from_str(text.trim_start_matches('\u{feff}')).map(Some).map_err(|e| format!("{} is damaged: {e}", p.display()))
    }

    /// Writes the file atomically (temp file, then rename).
    pub fn save(&self, install_dir: &Path) -> Result<(), String> {
        std::fs::create_dir_all(install_dir).map_err(|e| format!("cannot create {}: {e}", install_dir.display()))?;
        let p = Self::path(install_dir);
        let tmp = p.with_extension("json.tmp");
        let text = serde_json::to_string_pretty(self).map_err(|e| e.to_string())?;
        std::fs::write(&tmp, text).map_err(|e| format!("cannot write {}: {e}", tmp.display()))?;
        std::fs::rename(&tmp, &p).map_err(|e| format!("cannot replace {}: {e}", p.display()))
    }

    /// Every recorded change of one kind, in the order made.
    pub fn changes_of<'a>(&'a self, kind: &'a str) -> impl Iterator<Item = &'a Change> + 'a {
        self.steps.iter().flat_map(|s| s.changes.iter()).filter(move |c| c.kind == kind)
    }

    pub fn record(&self, step: &str) -> Option<&StepRecord> { self.steps.iter().find(|s| s.step == step) }

    /// Whether any step recorded this change.
    pub fn has(&self, c: &Change) -> bool { self.steps.iter().any(|s| s.changes.contains(c)) }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tmp(name: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("p5k-setup-test-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        d
    }

    fn sample() -> Manifest {
        let mut m = Manifest::new("Panelin5K", "Open source edition", "0.1.0", Path::new("C:\\Program Files\\Panelin5K"), "2026-12-22T10:00:00Z");
        m.steps.push(StepRecord { step: "files".into(), changes: vec![Change::new("dir", "C:\\Program Files\\Panelin5K"), Change::new("file", "C:\\Program Files\\Panelin5K\\Panelin5K.exe")], note: None });
        m.steps.push(StepRecord { step: "driver".into(), changes: vec![], note: Some("skipped: not signed".into()) });
        m.steps.push(StepRecord { step: "firewall".into(), changes: vec![Change::new("firewall-rule", "Panelin5K file exchange")], note: None });
        m
    }

    #[test]
    fn round_trip() {
        let d = tmp("roundtrip");
        let m = sample();
        m.save(&d).unwrap();
        assert!(!d.join("install.json.tmp").exists());
        assert_eq!(Manifest::load(&d).unwrap(), Some(m));
    }

    #[test]
    fn missing_is_none_and_damaged_is_an_error() {
        let d = tmp("missing");
        assert_eq!(Manifest::load(&d).unwrap(), None);
        std::fs::write(d.join("install.json"), "{ nope").unwrap();
        assert!(Manifest::load(&d).unwrap_err().contains("damaged"));
    }

    #[test]
    fn queries() {
        let m = sample();
        assert_eq!(m.changes_of("file").count(), 1);
        assert_eq!(m.changes_of("firewall-rule").next().unwrap().value, "Panelin5K file exchange");
        assert!(m.has(&Change::new("dir", "C:\\Program Files\\Panelin5K")));
        assert!(!m.has(&Change::new("service", "x")));
        assert_eq!(m.record("driver").unwrap().note.as_deref(), Some("skipped: not signed"));
        assert!(m.record("service").is_none());
    }

    #[test]
    fn older_files_without_optional_fields_load() {
        let d = tmp("old");
        std::fs::write(d.join("install.json"), r#"{"schema":1,"product":"P","edition":"E","version":"1","install_dir":"x","installed_at":"t","steps":[{"step":"files"}]}"#).unwrap();
        let m = Manifest::load(&d).unwrap().unwrap();
        assert!(m.steps[0].changes.is_empty());
    }
}
