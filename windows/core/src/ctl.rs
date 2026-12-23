// SPDX-License-Identifier: GPL-3.0-only
//! Control-surface state shared with the shared frame loop (`stream.rs`). The Linux sender backs this
//! with a unix control socket; on Windows the tray app reads it through the C ABI instead.
//! For now: an in-memory status document, the consent switch for remote input, and a hook for
//! commands from the UI.
use serde_json::Value;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};

pub enum Cmd {
    Disconnect, Brightness(f64), Volume(f64, bool), Tune(String, f64),
    /// Send a control message to the receiver as it is (for feature modules that speak their own part of the protocol).
    Send(panelin5k_protocol::control::Control),
}

/// Called with (`kind`, `on`, `why`) when the receiver sends `capture_state` (PROTOCOL.md §5.6).
pub type CaptureListener = Box<dyn Fn(&str, bool, &str) + Send + Sync>;

pub struct Ctl {
    /// The panel's switch for the receiver's keyboard and mouse (consent).
    pub input_allowed: AtomicBool,
    status: Mutex<Value>,
    /// Bumped whenever the frame loop publishes new `stats` (once a second), so the engine can forward each set once.
    pub stats_version: AtomicU64,
    session: Mutex<Option<Box<dyn Fn(Cmd) + Send>>>,
    capture: Mutex<Option<CaptureListener>>,
}

impl Ctl {
    pub fn new() -> Arc<Self> {
        Arc::new(Self { input_allowed: AtomicBool::new(true), stats_version: AtomicU64::new(0), status: Mutex::new(serde_json::json!({})), session: Mutex::new(None), capture: Mutex::new(None) })
    }
    pub fn status(&self) -> Value { self.status.lock().unwrap().clone() }
    /// Merge `fields` into the status document.
    pub fn update(&self, fields: Value) {
        if fields.get("stats").is_some_and(|v| !v.is_null()) { self.stats_version.fetch_add(1, Ordering::SeqCst); }
        let mut s = self.status.lock().unwrap();
        if let (Some(m), Some(f)) = (s.as_object_mut(), fields.as_object()) { for (k, v) in f { m.insert(k.clone(), v.clone()); } }
    }
    pub fn set_input(&self, allowed: Option<bool>, active: Option<bool>) {
        if let Some(a) = allowed { self.input_allowed.store(a, std::sync::atomic::Ordering::Relaxed); }
        if let Some(a) = active { self.update(serde_json::json!({ "input_active": a })); }
    }
    /// Registers the one listener for `capture_state` (replaces an earlier one; `None` removes it).
    pub fn set_capture_listener(&self, f: Option<CaptureListener>) { *self.capture.lock().unwrap() = f; }
    /// The receiver reported `capture_state` (called by the frame loop).
    pub fn on_capture_state(&self, kind: &str, on: bool, why: &str) {
        if let Some(f) = &*self.capture.lock().unwrap() { f(kind, on, why); }
    }
    pub fn attach_session(&self, f: Box<dyn Fn(Cmd) + Send>) { *self.session.lock().unwrap() = Some(f); }
    pub fn detach_session(&self) { *self.session.lock().unwrap() = None; }
    /// Send a command to the running session (used by the UI later).
    pub fn command(&self, c: Cmd) -> bool {
        match &*self.session.lock().unwrap() { Some(f) => { f(c); true } None => false }
    }
}
