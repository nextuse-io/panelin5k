// SPDX-License-Identifier: GPL-3.0-only
//! The engine's connection logic without any I/O: which receiver to connect to and when, how a finished session is
//! judged, and the reconnect backoff. The worker (`mod.rs`) feeds it facts and does what it answers.
use std::time::{Duration, Instant};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Phase { Off, Searching, Connecting, Pairing, Connected, Error }

impl Phase {
    pub fn as_str(self) -> &'static str {
        match self { Phase::Off => "off", Phase::Searching => "searching", Phase::Connecting => "connecting", Phase::Pairing => "pairing",
            Phase::Connected => "connected", Phase::Error => "error" }
    }
}

/// Reconnect delays after a failed or lost session (PROTOCOL.md §8 starts 0.25, 0.5, 1, 2 s; the app keeps going at 5 s).
#[derive(Default, Debug)]
pub struct Backoff { attempt: usize }

impl Backoff {
    const STEPS_MS: [u64; 5] = [250, 500, 1000, 2000, 5000];
    pub fn next(&mut self) -> Duration {
        let ms = Self::STEPS_MS[self.attempt.min(Self::STEPS_MS.len() - 1)];
        self.attempt += 1;
        Duration::from_millis(ms)
    }
    pub fn reset(&mut self) { self.attempt = 0 }
    pub fn attempts(&self) -> usize { self.attempt }
}

/// A receiver the engine knows about (from discovery, or only from the peer store).
#[derive(Clone, Debug, PartialEq)]
pub struct Candidate { pub id: String, pub busy: bool, pub paired: bool }

#[derive(Clone, Debug, PartialEq)]
pub enum Action { Connect { id: String, pair: bool } }

/// How a session ended, as the machine judges it.
#[derive(Clone, Debug, PartialEq)]
pub enum Outcome {
    /// Ended on purpose on this side (disconnect, quit, switch to another receiver, time limit).
    Stopped,
    /// The receiver said bye: its user ended it. No reconnect until asked.
    ReceiverBye,
    /// Needs the user (pairing refused, wrong code, blocked by the gate): no reconnect until asked.
    NeedsUser(String),
    /// Cannot work on this machine as it is (no administrator rights for the virtual display yet, driver missing): shown as an error, no retry.
    Fatal(String),
    /// Lost or failed (cable, receiver restart, timeout): retry with backoff.
    Failed(String),
}

/// Judges an error message from the session code. The matching strings are the ones the code produces.
pub fn classify(msg: &str) -> Outcome {
    let m = msg.to_lowercase();
    const USER: [&str; 6] = ["pairing cancelled", "does not match", "mac mismatch", "speaks protocol", "run with --pair", "no code typed"];
    const FATAL: [&str; 4] = ["administrator rights",  "not on the desktop as a screen", "virtual display", "no ext-image"];
    if USER.iter().any(|k| m.contains(k)) { return Outcome::NeedsUser(msg.to_string()); }
    if m.contains("display service is not running") {
        return Outcome::Fatal(msg.to_string());
    }
    if FATAL.iter().any(|k| m.contains(k)) { return Outcome::Fatal(msg.to_string()); }
    Outcome::Failed(msg.to_string())
}

pub struct Machine {
    pub phase: Phase,
    /// The user wants a session (connected, or to be reconnected). Off after Disconnect, a receiver bye or an error that needs the user.
    pub sending: bool,
    pub autoconnect: bool,
    pub detail: Option<String>,
    /// Receiver the user asked for (may be unpaired: pairing starts); cleared when it is connected or given up.
    want: Option<String>,
    want_pair: bool,
    /// Last receiver used (settings): auto-connect prefers it, but never one that is not paired.
    pub preferred: Option<String>,
    pub current: Option<String>,
    session_active: bool,
    was_connected: bool,
    retry_at: Option<Instant>,
    backoff: Backoff,
    /// The PC is asleep (or about to be): no session starts, the wish to send is kept.
    suspended: bool,
}

impl Machine {
    pub fn new(autoconnect: bool, preferred: Option<String>) -> Self {
        Self { phase: if autoconnect { Phase::Searching } else { Phase::Off }, sending: autoconnect, autoconnect, detail: None, want: None,
            want_pair: false, preferred, current: None, session_active: false, was_connected: false, retry_at: None, backoff: Backoff::default(), suspended: false }
    }

    pub fn session_active(&self) -> bool { self.session_active }

    /// The PC goes to sleep: nothing starts until `resume`. Returns true when a session is running and has to end now
    /// (the virtual display goes with it); the wish to send stays, so waking up connects again.
    pub fn suspend(&mut self) -> bool {
        self.suspended = true;
        self.session_active
    }

    /// The PC woke up. The link and the receiver need a moment, so the first attempt waits `settle`.
    pub fn resume(&mut self, now: Instant, settle: Duration) {
        if !self.suspended { return; }
        self.suspended = false;
        self.backoff.reset();
        self.retry_at = Some(now + settle);
    }

    pub fn suspended(&self) -> bool { self.suspended }

    /// The user asked to connect (to `id`, or to whatever is best). Returns true when a running session has to end first
    /// (it is for another receiver); the new one then starts by itself.
    pub fn request_connect(&mut self, id: Option<String>, pair: bool) -> bool {
        self.sending = true;
        self.detail = None;
        self.retry_at = None;
        self.backoff.reset();
        let switch = self.session_active && id.is_some() && id != self.current;
        let repair = self.session_active && pair && (id.is_none() || id == self.current);
        self.want = id;
        self.want_pair = pair;
        if !self.session_active { self.phase = Phase::Searching; }
        switch || repair
    }

    /// The user asked to disconnect. Returns true when a session is running and has to be ended.
    pub fn request_disconnect(&mut self) -> bool {
        self.sending = false;
        self.want = None;
        self.want_pair = false;
        self.detail = None;
        self.retry_at = None;
        if !self.session_active { self.phase = Phase::Off; }
        self.session_active
    }

    /// Switch for "connect by itself". Turning it on while nothing is wanted starts looking right away.
    pub fn set_autoconnect(&mut self, on: bool) {
        self.autoconnect = on;
        if on && !self.sending && !self.session_active && self.phase != Phase::Error {
            self.sending = true;
            self.phase = Phase::Searching;
            self.detail = None;
        }
    }

    /// The decision, taken on every tick: should a session start now? `cands` are the receivers seen on the link.
    pub fn tick(&mut self, now: Instant, cands: &[Candidate]) -> Option<Action> {
        if self.session_active || !self.sending || self.suspended { return None; }
        if self.retry_at.is_some_and(|t| now < t) { return None; }
        let usable = |c: &&Candidate| !c.busy;
        let pick = if let Some(w) = &self.want {
            cands.iter().filter(usable).find(|c| &c.id == w)
        } else {
            let pref = self.preferred.as_ref().and_then(|p| cands.iter().filter(usable).find(|c| &c.id == p && c.paired));
            pref.or_else(|| cands.iter().filter(usable).find(|c| c.paired))
        };
        let Some(c) = pick else {
            if self.phase != Phase::Searching { self.phase = Phase::Searching; }
            return None;
        };
        let pair = std::mem::take(&mut self.want_pair);
        self.session_active = true;
        self.was_connected = false;
        self.current = Some(c.id.clone());
        self.phase = Phase::Connecting;
        Some(Action::Connect { id: c.id.clone(), pair })
    }

    /// The pairing code is being asked for.
    pub fn on_pairing(&mut self) { if self.session_active { self.phase = Phase::Pairing; } }
    /// Pairing is over (accepted or not): back to connecting; a refusal ends the session with an error.
    pub fn on_pairing_done(&mut self) { if self.session_active && self.phase == Phase::Pairing { self.phase = Phase::Connecting; } }

    pub fn on_connected(&mut self) {
        self.phase = Phase::Connected;
        self.was_connected = true;
        self.detail = None;
        self.want = None;
        self.backoff.reset();
        if let Some(c) = &self.current { self.preferred = Some(c.clone()); }
    }

    pub fn on_session_end(&mut self, now: Instant, o: Outcome) {
        self.session_active = false;
        let was_connected = std::mem::take(&mut self.was_connected);
        self.current = None;
        match o {
            Outcome::Stopped => {
                self.detail = None;
                self.retry_at = None;
                self.phase = if self.sending { Phase::Searching } else { Phase::Off };
            }
            Outcome::ReceiverBye => {
                self.sending = false;
                self.want = None;
                self.phase = Phase::Off;
                self.detail = Some("The receiver ended the session.".into());
            }
            Outcome::NeedsUser(m) => {
                self.sending = false;
                self.want = None;
                self.phase = Phase::Error;
                self.detail = Some(m);
            }
            Outcome::Fatal(m) => {
                self.sending = false;
                self.want = None;
                self.phase = Phase::Error;
                self.detail = Some(m);
            }
            Outcome::Failed(m) => {
                if was_connected { self.backoff.reset(); }
                self.retry_at = Some(now + self.backoff.next());
                self.phase = Phase::Searching;
                self.detail = Some(m);
            }
        }
    }

    pub fn retry_in(&self, now: Instant) -> Option<Duration> { self.retry_at.map(|t| t.saturating_duration_since(now)) }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn c(id: &str, busy: bool, paired: bool) -> Candidate { Candidate { id: id.into(), busy, paired } }

    #[test]
    fn backoff_steps_and_reset() {
        let mut b = Backoff::default();
        let v: Vec<u64> = (0..7).map(|_| b.next().as_millis() as u64).collect();
        assert_eq!(v, [250, 500, 1000, 2000, 5000, 5000, 5000]);
        b.reset();
        assert_eq!(b.next().as_millis(), 250);
    }

    #[test]
    fn sleep_ends_the_session_and_wake_reconnects_after_a_pause() {
        let mut m = Machine::new(true, Some("b".into()));
        let t = Instant::now();
        let cands = [c("b", false, true)];
        assert!(m.tick(t, &cands).is_some());
        m.on_connected();
        // sleep: the running session has to end, the wish to send stays
        assert!(m.suspend());
        m.on_session_end(t, Outcome::Stopped);
        assert!(m.sending && m.suspended());
        assert_eq!(m.tick(t + Duration::from_secs(60), &cands), None, "nothing starts while asleep");
        // wake: not at once (the link needs a moment), then the same receiver again
        m.resume(t + Duration::from_secs(100), Duration::from_secs(3));
        assert_eq!(m.tick(t + Duration::from_secs(101), &cands), None);
        assert_eq!(m.tick(t + Duration::from_secs(104), &cands), Some(Action::Connect { id: "b".into(), pair: false }));
    }

    #[test]
    fn sleep_without_a_session_and_without_a_wish() {
        let mut m = Machine::new(false, None);
        assert!(!m.suspend());
        m.resume(Instant::now(), Duration::from_secs(1));
        assert!(!m.sending, "waking up does not start sending by itself");
        assert_eq!(m.tick(Instant::now() + Duration::from_secs(5), &[c("a", false, true)]), None);
    }

    #[test]
    fn auto_connect_picks_a_paired_idle_receiver() {
        let mut m = Machine::new(true, None);
        let t = Instant::now();
        assert_eq!(m.phase, Phase::Searching);
        assert_eq!(m.tick(t, &[]), None);
        assert_eq!(m.tick(t, &[c("a", false, false), c("b", true, true)]), None, "unpaired and busy ones are not picked on their own");
        assert_eq!(m.phase, Phase::Searching);
        assert_eq!(m.tick(t, &[c("a", false, false), c("b", false, true)]), Some(Action::Connect { id: "b".into(), pair: false }));
        assert_eq!(m.phase, Phase::Connecting);
        assert_eq!(m.tick(t, &[c("b", false, true)]), None, "one session at a time");
    }

    #[test]
    fn autoconnect_off_waits_for_the_user() {
        let mut m = Machine::new(false, None);
        assert_eq!(m.phase, Phase::Off);
        assert_eq!(m.tick(Instant::now(), &[c("a", false, true)]), None);
        assert!(!m.request_connect(None, false));
        assert_eq!(m.tick(Instant::now(), &[c("a", false, true)]), Some(Action::Connect { id: "a".into(), pair: false }));
    }

    #[test]
    fn preferred_receiver_wins_but_only_when_paired() {
        let mut m = Machine::new(true, Some("b".into()));
        let t = Instant::now();
        assert_eq!(m.tick(t, &[c("a", false, true), c("b", false, true)]), Some(Action::Connect { id: "b".into(), pair: false }));
        let mut m = Machine::new(true, Some("b".into()));
        assert_eq!(m.tick(t, &[c("a", false, true), c("b", false, false)]), Some(Action::Connect { id: "a".into(), pair: false }));
    }

    #[test]
    fn explicit_connect_may_pair_an_unpaired_receiver() {
        let mut m = Machine::new(false, None);
        m.request_connect(Some("n".into()), false);
        assert_eq!(m.tick(Instant::now(), &[c("a", false, true), c("n", false, false)]), Some(Action::Connect { id: "n".into(), pair: false }));
        m.on_pairing();
        assert_eq!(m.phase, Phase::Pairing);
        m.on_pairing_done();
        assert_eq!(m.phase, Phase::Connecting);
        m.on_connected();
        assert_eq!((m.phase, m.preferred.as_deref()), (Phase::Connected, Some("n")));
    }

    #[test]
    fn explicit_pair_flag_is_passed_once() {
        let mut m = Machine::new(false, None);
        m.request_connect(Some("a".into()), true);
        assert_eq!(m.tick(Instant::now(), &[c("a", false, true)]), Some(Action::Connect { id: "a".into(), pair: true }));
        m.on_session_end(Instant::now(), Outcome::Failed("x".into()));
        let later = Instant::now() + Duration::from_secs(10);
        assert_eq!(m.tick(later, &[c("a", false, true)]), Some(Action::Connect { id: "a".into(), pair: false }));
    }

    #[test]
    fn lost_session_retries_with_backoff_and_reconnects() {
        let mut m = Machine::new(true, None);
        let t0 = Instant::now();
        let cands = [c("a", false, true)];
        m.tick(t0, &cands);
        m.on_connected();
        m.on_session_end(t0, Outcome::Failed("control connection closed".into()));
        assert_eq!(m.phase, Phase::Searching);
        assert_eq!(m.detail.as_deref(), Some("control connection closed"));
        assert_eq!(m.tick(t0 + Duration::from_millis(100), &cands), None, "waits 250 ms after a session that was up");
        assert!(m.tick(t0 + Duration::from_millis(260), &cands).is_some());
        // it never got connected: the delays grow
        m.on_session_end(t0, Outcome::Failed("cannot connect".into()));
        assert_eq!(m.retry_in(t0), Some(Duration::from_millis(500)));
        assert!(m.tick(t0 + Duration::from_millis(600), &cands).is_some());
        m.on_session_end(t0, Outcome::Failed("cannot connect".into()));
        assert_eq!(m.retry_in(t0), Some(Duration::from_millis(1000)));
    }

    #[test]
    fn receiver_bye_and_user_errors_stop_reconnecting() {
        let cands = [c("a", false, true)];
        let mut m = Machine::new(true, None);
        m.tick(Instant::now(), &cands);
        m.on_connected();
        m.on_session_end(Instant::now(), Outcome::ReceiverBye);
        assert_eq!((m.phase, m.sending), (Phase::Off, false));
        assert_eq!(m.tick(Instant::now() + Duration::from_secs(60), &cands), None);
        m.request_connect(None, false);
        assert!(m.tick(Instant::now(), &cands).is_some());
        m.on_session_end(Instant::now(), Outcome::NeedsUser("the typed code does not match".into()));
        assert_eq!((m.phase, m.sending), (Phase::Error, false));
        assert_eq!(m.tick(Instant::now() + Duration::from_secs(60), &cands), None);
    }

    #[test]
    fn disconnect_ends_the_session_and_stays_off() {
        let cands = [c("a", false, true)];
        let mut m = Machine::new(true, None);
        m.tick(Instant::now(), &cands);
        m.on_connected();
        assert!(m.request_disconnect(), "a running session has to be stopped");
        m.on_session_end(Instant::now(), Outcome::Stopped);
        assert_eq!(m.phase, Phase::Off);
        assert_eq!(m.tick(Instant::now(), &cands), None);
        m.set_autoconnect(false);
        m.set_autoconnect(true);
        assert_eq!(m.phase, Phase::Searching, "switching auto-connect on starts looking again");
        assert!(m.tick(Instant::now(), &cands).is_some());
    }

    #[test]
    fn switching_receivers_ends_the_running_session_first() {
        let cands = [c("a", false, true), c("b", false, true)];
        let mut m = Machine::new(true, Some("a".into()));
        m.tick(Instant::now(), &cands);
        m.on_connected();
        assert!(!m.request_connect(Some("a".into()), false), "same receiver: nothing to do");
        assert!(m.request_connect(Some("b".into()), false));
        m.on_session_end(Instant::now(), Outcome::Stopped);
        assert_eq!(m.tick(Instant::now(), &cands), Some(Action::Connect { id: "b".into(), pair: false }));
    }

    #[test]
    fn classification() {
        assert!(matches!(classify("the typed code does not match: pairing cancelled"), Outcome::NeedsUser(_)));
        assert!(matches!(classify("pair_done MAC mismatch"), Outcome::NeedsUser(_)));
        assert!(matches!(classify("creating the virtual display needs administrator rights for now"), Outcome::Fatal(_)));
        assert!(matches!(classify("control connection closed: eof"), Outcome::Failed(_)));
        assert!(matches!(classify("cannot connect to [fe80::1%5]:47800: timed out"), Outcome::Failed(_)));
    }
}
