// SPDX-License-Identifier: GPL-3.0-only
//! State that the receiver-side control panels share with the daemon and the renderer:
//! the control socket (`ctlsock`), the in-window control strip, and through them `panelin5k-ctl`, the
//! GTK app, the Omarchy shell plugin and the Waybar module.
//!
//! The overlay is **off by default** and toggled here (socket, O key, strip button); `--overlay` only
//! sets the start value. Every change bumps a generation counter so subscribers push at once.
use serde_json::Value;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::Mutex;

/// What a panel inside the renderer can ask the daemon to do.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Action { Disconnect, ToggleMic, ToggleCamera }

type Hook<T> = Mutex<Option<Box<dyn Fn(T) + Send + Sync>>>;

pub struct Panel {
    overlay: AtomicBool,
    receiving: AtomicBool,
    quit: AtomicBool,
    gen: AtomicU64,
    /// The sender accepts keyboard and mouse input (`input_state`), and why not when it does not.
    input_ok: AtomicBool,
    input_rel: AtomicBool,
    input_why: Mutex<String>,
    /// The user has taken control: the receiver's keyboard and mouse go to the sender.
    input_on: AtomicBool,
    /// Microphone and camera for the sender's virtual devices (PROTOCOL.md §5.6): hardware present, switched on for this
    /// sender, and capturing right now. Index 0 mic, 1 camera.
    cap_available: [AtomicBool; 2],
    cap_enabled: [AtomicBool; 2],
    cap_live: [AtomicBool; 2],
    /// (sender name, 6-digit code) while a pairing code is on screen.
    pairing: Mutex<Option<(String, String)>>,
    /// (sender id, sender name) of the authenticated session.
    sender: Mutex<Option<(String, String)>>,
    /// The newest per-second `stats` of the session (same fields as the wire message).
    live: Mutex<Option<Value>>,
    /// Renderer: redraw soon (set by the GL backend).
    wake: Hook<()>,
    /// Daemon: handle a strip action (set by `Receiver::start`).
    action: Hook<Action>,
}

impl std::fmt::Debug for Panel {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Panel").field("overlay", &self.overlay()).field("receiving", &self.receiving()).finish_non_exhaustive()
    }
}

impl Default for Panel {
    fn default() -> Self {
        Self {
            overlay: AtomicBool::new(false), receiving: AtomicBool::new(true), quit: AtomicBool::new(false), gen: AtomicU64::new(1),
            input_ok: AtomicBool::new(false), input_rel: AtomicBool::new(false), input_why: Mutex::new(String::new()), input_on: AtomicBool::new(false),
            cap_available: Default::default(), cap_enabled: Default::default(), cap_live: Default::default(),
            pairing: Mutex::new(None), sender: Mutex::new(None), live: Mutex::new(None), wake: Mutex::new(None), action: Mutex::new(None),
        }
    }
}

impl Panel {
    /// Bumped on every change; subscribers compare it to push changes without waiting a second.
    pub fn generation(&self) -> u64 { self.gen.load(Ordering::Acquire) }
    fn changed(&self) {
        self.gen.fetch_add(1, Ordering::AcqRel);
        if let Some(w) = self.wake.lock().unwrap().as_ref() { w(()) }
    }

    pub fn overlay(&self) -> bool { self.overlay.load(Ordering::Relaxed) }
    pub fn set_overlay(&self, on: bool) { if self.overlay.swap(on, Ordering::AcqRel) != on { self.changed(); } }
    pub fn toggle_overlay(&self) -> bool { let on = !self.overlay(); self.set_overlay(on); on }

    pub fn receiving(&self) -> bool { self.receiving.load(Ordering::Relaxed) }
    /// Only the flag; `Shared::set_receiving` also disconnects and withdraws mDNS.
    pub fn set_receiving_flag(&self, on: bool) { if self.receiving.swap(on, Ordering::AcqRel) != on { self.changed(); } }

    pub fn quit_requested(&self) -> bool { self.quit.load(Ordering::Relaxed) }
    pub fn request_quit(&self) { self.quit.store(true, Ordering::SeqCst); self.changed(); }

    pub fn pairing(&self) -> Option<(String, String)> { self.pairing.lock().unwrap().clone() }
    pub fn set_pairing(&self, p: Option<(String, String)>) { *self.pairing.lock().unwrap() = p; self.changed(); }

    pub fn sender(&self) -> Option<(String, String)> { self.sender.lock().unwrap().clone() }
    pub fn set_sender(&self, s: Option<(String, String)>) {
        if s.is_none() {
            *self.live.lock().unwrap() = None;
            self.input_ok.store(false, Ordering::SeqCst);
            self.input_rel.store(false, Ordering::SeqCst);
            self.input_on.store(false, Ordering::SeqCst);
            self.input_why.lock().unwrap().clear();
            for i in 0..2 { self.cap_enabled[i].store(false, Ordering::SeqCst); self.cap_live[i].store(false, Ordering::SeqCst); }
        }
        *self.sender.lock().unwrap() = s;
        self.changed();
    }

    /// Whether the connected sender accepts input, and its reason when not (`accessibility`, `disabled`, ...).
    pub fn input_available(&self) -> bool { self.input_ok.load(Ordering::Relaxed) }
    pub fn input_why(&self) -> String { self.input_why.lock().unwrap().clone() }
    /// Whether the sender understands relative motion (`input_rel`), so the pointer can roam over all its screens.
    pub fn input_rel(&self) -> bool { self.input_rel.load(Ordering::Relaxed) }
    pub fn set_input_available(&self, ok: bool, why: &str, rel: bool) {
        self.input_rel.store(rel, Ordering::SeqCst);
        let changed = self.input_ok.swap(ok, Ordering::AcqRel) != ok || *self.input_why.lock().unwrap() != why;
        *self.input_why.lock().unwrap() = why.to_string();
        if !ok { self.input_on.store(false, Ordering::SeqCst); }
        if changed { self.changed(); }
    }
    pub fn input_on(&self) -> bool { self.input_on.load(Ordering::Relaxed) }
    /// Take or give back control. Taking it needs a connected sender that accepts input; returns the new state.
    pub fn set_input_on(&self, on: bool) -> bool {
        let on = on && self.input_available();
        if self.input_on.swap(on, Ordering::AcqRel) != on { self.changed(); }
        on
    }

    fn cap(kind: &str) -> Option<usize> { match kind { "mic" => Some(0), "camera" => Some(1), _ => None } }
    pub fn capture_available(&self, kind: &str) -> bool { Self::cap(kind).is_some_and(|i| self.cap_available[i].load(Ordering::Relaxed)) }
    pub fn set_capture_available(&self, kind: &str, on: bool) { if let Some(i) = Self::cap(kind) { self.cap_available[i].store(on, Ordering::SeqCst); } }
    /// Switched on for the connected sender (always off without one).
    pub fn capture_enabled(&self, kind: &str) -> bool { Self::cap(kind).is_some_and(|i| self.cap_enabled[i].load(Ordering::Relaxed)) }
    pub fn set_capture_enabled(&self, kind: &str, on: bool) {
        if let Some(i) = Self::cap(kind) { if self.cap_enabled[i].swap(on, Ordering::AcqRel) != on { self.changed(); } }
    }
    pub fn capture_live(&self, kind: &str) -> bool { Self::cap(kind).is_some_and(|i| self.cap_live[i].load(Ordering::Relaxed)) }
    pub fn set_capture_live(&self, kind: &str, on: bool) {
        if let Some(i) = Self::cap(kind) { if self.cap_live[i].swap(on, Ordering::AcqRel) != on { self.changed(); } }
    }

    pub fn live(&self) -> Option<Value> { self.live.lock().unwrap().clone() }
    /// A new per-second stats snapshot (does not bump the generation: subscribers send once a second anyway).
    pub fn set_live(&self, v: Value) { *self.live.lock().unwrap() = Some(v); }

    /// `idle` | `pairing` | `connected`, or `off` while receiving is turned off.
    pub fn state(&self) -> &'static str {
        if !self.receiving() { "off" } else if self.pairing().is_some() { "pairing" } else if self.sender().is_some() { "connected" } else { "idle" }
    }

    pub fn set_wake(&self, f: impl Fn() + Send + Sync + 'static) { *self.wake.lock().unwrap() = Some(Box::new(move |()| f())); }
    pub fn set_action_handler(&self, f: impl Fn(Action) + Send + Sync + 'static) { *self.action.lock().unwrap() = Some(Box::new(f)); }
    /// From the in-window strip; ignored if no daemon is attached (e.g. the render bench).
    pub fn request(&self, a: Action) {
        if let Some(h) = self.action.lock().unwrap().as_ref() { h(a) } else { log::info!("panel: {a:?} ignored (no daemon attached)") }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Arc;

    #[test]
    fn overlay_off_by_default_and_changes_bump_the_generation() {
        let p = Panel::default();
        assert!(!p.overlay());
        assert_eq!(p.state(), "idle");
        let g = p.generation();
        let woken = Arc::new(AtomicU64::new(0));
        let w = woken.clone();
        p.set_wake(move || { w.fetch_add(1, Ordering::Relaxed); });
        assert!(p.toggle_overlay());
        assert!(p.overlay() && p.generation() > g);
        p.set_overlay(true); // no change: no wake
        assert_eq!(woken.load(Ordering::Relaxed), 1);
        p.set_pairing(Some(("Mac".into(), "123456".into())));
        assert_eq!(p.state(), "pairing");
        p.set_pairing(None);
        p.set_sender(Some(("id".into(), "Mac".into())));
        assert_eq!(p.state(), "connected");
        p.set_receiving_flag(false);
        assert_eq!(p.state(), "off");
    }

    #[test]
    fn actions_reach_the_handler() {
        let p = Panel::default();
        p.request(Action::Disconnect); // no handler: ignored
        let got = Arc::new(Mutex::new(Vec::new()));
        let g = got.clone();
        p.set_action_handler(move |a| g.lock().unwrap().push(a));
        p.request(Action::Disconnect);
        assert_eq!(*got.lock().unwrap(), vec![Action::Disconnect]);
    }
}
