// SPDX-License-Identifier: GPL-3.0-only
//! The setup guide's data: the probes of `panelin5k_windows::checks` joined with what the engine knows, as one `checks`
//! event for the page; the "guide was finished" marker; the texts of About.
use crate::{app, notify, win};
use panelin5k_windows::checks::{self, Snapshot};
use panelin5k_windows::engine::Engine;
use panelin5k_windows::link::Store;
use serde_json::{json, Value};

pub const SOURCE_URL: &str = "https://github.com/nextuse-io/panelin5k";
pub const LICENSE: &str = "GPL-3.0-only";

/// The guide opens by itself until it was finished once (or closed with Done).
fn marker() -> std::path::PathBuf { Store::default_dir().join("setup-done") }
pub fn guide_finished() -> bool { marker().exists() }
pub fn mark_guide_finished() { let _ = std::fs::create_dir_all(Store::default_dir()); let _ = std::fs::write(marker(), b"1"); }

fn list(ev: &Value, key: &str, only_seen: bool) -> Vec<(String, String)> {
    ev[key].as_array().map(|a| a.iter().filter(|r| !only_seen || r["seen"] == true)
        .filter_map(|r| Some((r["id"].as_str()?.to_string(), r["name"].as_str().unwrap_or("").to_string()))).collect()).unwrap_or_default()
}

/// Reads the PC and the engine and returns the `checks` event. Takes a few milliseconds: call it off the UI thread.
pub fn checks_event(engine: &Engine) -> Value {
    let exe = std::env::current_exe().unwrap_or_default();
    let (mut receivers, mut peers, mut files) = (Vec::new(), Vec::new(), true);
    for ev in engine.snapshot() {
        match ev["event"].as_str() {
            Some("receivers") => receivers = list(&ev, "receivers", true),
            Some("peers") => peers = list(&ev, "peers", false),
            Some("settings") => files = ev["files"].as_bool().unwrap_or(true),
            _ => {}
        }
    }
    let snap = Snapshot { sys: checks::probe_system(&exe, notify::AUMID), notifications: notify::enabled(), elevated: win::is_elevated(), login: win::login_enabled(),
        files_enabled: files, receivers, peers };
    let steps = checks::evaluate(&snap);
    json!({ "event": "checks", "needs_attention": checks::needs_attention(&steps), "steps": steps.iter().map(|s| s.to_json()).collect::<Vec<_>>() })
}

/// The version line: the Cargo version, and `git describe` of the build when there was one.
pub fn version_string() -> String {
    let id = env!("P5K_BUILD_ID");
    if id.is_empty() { crate::update::CURRENT.to_string() } else { format!("{} ({id})", crate::update::CURRENT) }
}

/// What About shows (also part of the `app` event).
pub fn about_json() -> Value {
    let e = app::edition();
    json!({ "version": version_string(), "edition": e.name, "license": LICENSE, "source_url": SOURCE_URL,
        "log_dir": panelin5k_windows::applog::default_dir().display().to_string() })
}

/// The third-party notices page (served as `/notices.txt`): the open edition's, the driver's MS-PL notice (it reproduces the licence), then the edition's own.
pub fn notices_text() -> String {
    let mut t = String::new();
    t.push_str(include_str!("../../NOTICES.md"));
    t.push_str("\n\n---\n\n# Virtual display driver (Microsoft IddCx sample, MS-PL)\n\n");
    t.push_str(include_str!("../../driver/idd/NOTICE-MS-PL.txt"));
    if let Some(x) = app::edition().extra_notices { t.push_str("\n\n---\n\n"); t.push_str(x); }
    t
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn notices_hold_the_crates_and_the_driver_licence() {
        let t = notices_text();
        assert!(t.contains("curve25519-dalek") && t.contains("Microsoft Public License"));
        assert!(t.contains("IddSampleDriver") || t.contains("Microsoft"));
    }

    #[test]
    fn version_names_the_cargo_version() {
        assert!(version_string().starts_with(crate::update::CURRENT));
        assert_eq!(about_json()["license"], "GPL-3.0-only");
    }

    #[test]
    fn lists_from_events() {
        let ev = json!({ "receivers": [{ "id": "a", "name": "iMac", "seen": true }, { "id": "b", "name": "Old", "seen": false }] });
        assert_eq!(list(&ev, "receivers", true), vec![("a".to_string(), "iMac".to_string())]);
        assert_eq!(list(&ev, "receivers", false).len(), 2);
    }
}
