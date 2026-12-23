// SPDX-License-Identifier: GPL-3.0-only
//! System audio, volume and brightness for a running session.
//!
//! - **Audio**: WASAPI loopback (shared mode) of the default render endpoint, converted to the wire format (48 kHz s16le
//!   stereo, 240-frame packets, PROTOCOL.md §7) by [`pcm`] and written to the audio channel of the session. It follows
//!   the default device (a new device, a changed mix format) and keeps the stream going with silence while nothing plays,
//!   so the receiver's buffer does not run dry and refill at every pause. The switch "Sound on the iMac" is the `sound`
//!   key of the control state (the engine sets it from the settings); off = the loopback is closed and nothing is sent.
//! - **Volume**: the iMac's volume and this PC's are independent, as with the other senders; this module never writes
//!   the Windows volume. It only reads it, to undo it in a loopback that Windows takes after the volume (devices that do
//!   their volume in software; with a hardware volume control the loopback is already at full level).
//! - **Brightness**: the iMac's own; this module only reports the receiver's value to the UI (the engine's `brightness`
//!   command sets it).
//!
//! It plugs into the engine as a [`SessionHook`] ([`hook`]) and needs `SessionOpts::audio` to get the channel. The OS
//! is behind [`Backend`], so the loops are tested with a fake device and a fake receiver (see the tests below).
pub mod pcm;
#[cfg(windows)]
pub mod wasapi;

use crate::ctl::Ctl;
use crate::engine::{SessionHook, Sink};
use crate::link::now_ns;
use crate::session::Connected;
use crate::applog;
use pcm::{InFormat, Packetizer, Pipeline};
use serde_json::{json, Value};
use std::io::Write;
use std::net::TcpStream;
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Level { pub value: f32, pub muted: bool }

impl Level {
    pub fn new(value: f32, muted: bool) -> Self { Self { value: value.clamp(0.0, 1.0), muted } }
}

/// An open loopback capture of one render endpoint.
pub trait Capture: Send {
    fn format(&self) -> InFormat;
    fn id(&self) -> String;
    /// Hands every packet that is ready to `f`: the bytes in `format()`, whether the endpoint flagged it as silence,
    /// and the capture time of its first frame (`link::now_ns` clock). `Err` = the device is gone: open again.
    fn read(&mut self, f: &mut dyn FnMut(&[u8], bool, u64)) -> Result<(), String>;
}

/// The master volume of the default render endpoint.
pub trait VolumeDevice: Send {
    fn id(&self) -> String;
    fn get(&self) -> Option<Level>;
    /// What the loopback is attenuated by, in dB: the master level of a software volume control. None for a hardware one
    /// (the loopback is taken before it) and when it cannot be read.
    fn gain_db(&self) -> Option<f32>;
    fn set(&self, l: Level);
    /// The endpoint told us (callback) that its volume or mute changed since the last call.
    fn take_changed(&self) -> bool;
}

/// What the loops need from the operating system.
pub trait Backend: Send + Sync + 'static {
    fn open_capture(&self) -> Result<Box<dyn Capture>, String>;
    fn open_volume(&self) -> Result<Box<dyn VolumeDevice>, String>;
    /// Id of the current default render endpoint.
    fn default_id(&self) -> Option<String>;
}

/// Counters and the gain, shared between the loops and the report.
pub struct Shared {
    /// Gain (f32 bits) that undoes the Windows master volume in the loopback; 1.0 when unknown.
    pub gain: AtomicU32,
    /// The Windows master volume last read (f32 bits; above 1 = unknown), to tell the user when it is 0.
    pub pc_volume: AtomicU32,
    pub packets: AtomicU64,
    pub reopened: AtomicU64,
    /// Which device and format is being captured now (for the UI and the log).
    pub device: Mutex<String>,
}

impl Default for Shared {
    fn default() -> Self {
        Self { gain: AtomicU32::new(1.0f32.to_bits()), pc_volume: AtomicU32::new(2.0f32.to_bits()), packets: AtomicU64::new(0), reopened: AtomicU64::new(0), device: Mutex::new(String::new()) }
    }
}

fn sound_on(ctl: &Ctl) -> bool { ctl.status().get("sound").and_then(Value::as_bool).unwrap_or(true) }

/// How long without data before the capture is filled with silence (shared-mode periods are 10 ms or less).
const IDLE_FILL: Duration = Duration::from_millis(20);
const POLL: Duration = Duration::from_millis(2);

/// Writes packets to the audio channel; the first error is kept (the caller ends the audio then).
struct Writer<'a> { sock: &'a TcpStream, err: Option<std::io::Error>, sh: &'a Shared }

impl Writer<'_> {
    fn emit(&mut self, b: &[u8]) {
        if self.err.is_some() { return; }
        match (&*self.sock).write_all(b) {
            Ok(()) => { self.sh.packets.fetch_add(1, Ordering::Relaxed); }
            Err(e) => self.err = Some(e),
        }
    }
}

fn describe(fmt: &InFormat) -> String { format!("{} Hz, {} ch, {:?}", fmt.rate, fmt.channels, fmt.sample) }

/// The audio thread: capture, convert, write. Runs until `stop`, or until the channel breaks.
pub fn capture_loop(be: &dyn Backend, sock: &TcpStream, ctl: &Ctl, stop: &AtomicBool, sh: &Shared) {
    let mut pk = Packetizer::new();
    let mut out: Vec<i16> = Vec::new();
    let mut last_err = String::new();
    let mut wr = Writer { sock, err: None, sh };
    'outer: while !stop.load(Ordering::Relaxed) {
        if !sound_on(ctl) { std::thread::sleep(Duration::from_millis(50)); continue; }
        let mut cap = match be.open_capture() {
            Ok(c) => c,
            Err(e) => {
                if e != last_err { applog::warn(&format!("audio: cannot capture the default output: {e}")); last_err = e; }
                *sh.device.lock().unwrap() = String::new();
                std::thread::sleep(Duration::from_millis(500));
                continue;
            }
        };
        last_err.clear();
        let fmt = cap.format();
        let id = cap.id();
        applog::info(&format!("audio: capturing {id} ({})", describe(&fmt)));
        *sh.device.lock().unwrap() = format!("{id} ({})", describe(&fmt));
        let mut pipe = Pipeline::new(fmt);
        let (mut last_activity, mut last_check) = (Instant::now(), Instant::now());
        let mut zeros: Vec<u8> = Vec::new();
        loop {
            if stop.load(Ordering::Relaxed) { break 'outer; }
            let mut got = false;
            let r = cap.read(&mut |bytes, silent, ts| {
                got = true;
                let gain = f32::from_bits(sh.gain.load(Ordering::Relaxed));
                if silent {
                    zeros.clear();
                    zeros.resize(bytes.len(), 0);
                    pipe.run(&zeros, gain, &mut out);
                } else {
                    pipe.run(bytes, gain, &mut out);
                }
                pk.push(&out, ts, &mut |b| wr.emit(b));
                out.clear();
            });
            let now = Instant::now();
            if got { last_activity = now; }
            else if now.duration_since(last_activity) >= IDLE_FILL {
                // Nothing is playing: keep the stream (and the receiver's buffer) going with silence.
                let dt = now.duration_since(last_activity);
                let frames = (dt.as_micros() as u64 * pcm::RATE as u64 / 1_000_000) as usize;
                out.resize(frames * 2, 0);
                pk.push(&out, now_ns().saturating_sub(dt.as_nanos() as u64), &mut |b| wr.emit(b));
                out.clear();
                last_activity = now;
            }
            if let Some(e) = wr.err.take() {
                applog::warn(&format!("audio: the audio channel ended ({e}); no more sound for this session"));
                return;
            }
            if let Err(e) = r {
                applog::info(&format!("audio: {id} went away ({e}); looking for the default output again"));
                sh.reopened.fetch_add(1, Ordering::Relaxed);
                std::thread::sleep(Duration::from_millis(300));
                break;
            }
            if now.duration_since(last_check) >= Duration::from_millis(250) {
                last_check = now;
                if !sound_on(ctl) { applog::info("audio: sound switched off"); pk.reset_pending(); break; }
                if let Some(cur) = be.default_id() {
                    if cur != id {
                        applog::info(&format!("audio: the default output changed to {cur}"));
                        sh.reopened.fetch_add(1, Ordering::Relaxed);
                        break;
                    }
                }
            }
            std::thread::sleep(POLL);
        }
    }
}

/// The levels thread: the receiver's volume and brightness for the UI, and the gain that undoes this PC's volume in
/// the loopback. It changes neither volume.
pub fn levels_loop(be: &dyn Backend, ctl: &Ctl, stop: &AtomicBool, sink: &Sink, sh: &Shared) {
    let mut dev: Option<Box<dyn VolumeDevice>> = None;
    let mut dev_id = String::new();
    let mut last_open_try: Option<Instant> = None;
    let mut polled = Instant::now();
    let mut last_default_check = Instant::now();
    let mut last_emit: (Value, Instant) = (Value::Null, Instant::now() - Duration::from_secs(10));
    let mut warned = false;
    while !stop.load(Ordering::Relaxed) {
        let now = Instant::now();
        let status = ctl.status();
        let sound = sound_on(ctl);
        if !sound {
            dev = None;
            sh.gain.store(1.0f32.to_bits(), Ordering::Relaxed);
            sh.pc_volume.store(2.0f32.to_bits(), Ordering::Relaxed);
        } else {
            if dev.is_none() && last_open_try.is_none_or(|t| now.duration_since(t) >= Duration::from_secs(1)) {
                last_open_try = Some(now);
                match be.open_volume() {
                    Ok(d) => { dev_id = d.id(); dev = Some(d); polled = now - Duration::from_secs(1); warned = false; }
                    Err(e) => { if !warned { applog::warn(&format!("audio: cannot read the PC's volume: {e}")); warned = true; } }
                }
            }
            if now.duration_since(last_default_check) >= Duration::from_millis(500) {
                last_default_check = now;
                if dev.is_some() && be.default_id().is_some_and(|c| c != dev_id) { dev = None; last_open_try = None; }
            }
            if let Some(d) = &dev {
                let changed = d.take_changed();
                if changed || now.duration_since(polled) >= Duration::from_millis(250) {
                    polled = now;
                    sh.gain.store(d.gain_db().map_or(1.0, pcm::compensation).to_bits(), Ordering::Relaxed);
                    if let Some(l) = d.get() { sh.pc_volume.store(l.value.to_bits(), Ordering::Relaxed); }
                }
            }
        }
        // For the UI.
        let doc = levels_doc(&status, sound, sh);
        let due = now.duration_since(last_emit.1);
        if (doc != last_emit.0 && due >= Duration::from_millis(40)) || due >= Duration::from_secs(1) {
            sink(doc.clone());
            last_emit = (doc, now);
        }
        std::thread::sleep(Duration::from_millis(15));
    }
    sink(json!({ "event": "levels", "brightness": null, "volume": null, "muted": false, "audio": null }));
}

fn receiver_volume(status: &Value) -> Option<Level> {
    let v = status.get("volume")?;
    Some(Level::new(v.get("value")?.as_f64()? as f32, v.get("muted").and_then(Value::as_bool).unwrap_or(false)))
}

/// The `levels` event: what the receiver reports (brightness, volume, mute) and what the audio path is doing.
pub fn levels_doc(status: &Value, sound: bool, sh: &Shared) -> Value {
    let rv = receiver_volume(status);
    json!({ "event": "levels",
        "brightness": status.get("brightness").and_then(Value::as_f64),
        "volume": rv.map(|l| l.value), "muted": rv.map(|l| l.muted).unwrap_or(false),
        "audio": { "on": sound, "pc_volume": Some(f32::from_bits(sh.pc_volume.load(Ordering::Relaxed))).filter(|v| *v <= 1.0), "packets": sh.packets.load(Ordering::Relaxed), "device": sh.device.lock().unwrap().clone() } })
}

struct Running { stop: Arc<AtomicBool>, threads: Vec<JoinHandle<()>> }

/// The engine hook: starts the audio and levels threads with each session and ends them with it.
pub struct AudioHook { be: Arc<dyn Backend>, sink: Sink, running: Mutex<Option<Running>> }

impl AudioHook {
    pub fn new(be: Arc<dyn Backend>, sink: Sink) -> Self { Self { be, sink, running: Mutex::new(None) } }
}

impl SessionHook for AudioHook {
    fn on_session_start(&self, s: &Connected, ctl: &Arc<Ctl>) {
        self.stop();
        let (stop, sh) = (Arc::new(AtomicBool::new(false)), Arc::new(Shared::default()));
        let mut threads = Vec::new();
        {
            let (be, ctl, stop, sink, sh) = (self.be.clone(), ctl.clone(), stop.clone(), self.sink.clone(), sh.clone());
            if let Ok(j) = std::thread::Builder::new().name("levels".into()).spawn(move || levels_loop(&*be, &ctl, &stop, &sink, &sh)) { threads.push(j); }
        }
        match &s.audio {
            Some(sock) => {
                let (be, sock, ctl, stop, sh) = (self.be.clone(), sock.clone(), ctl.clone(), stop.clone(), sh.clone());
                let _ = sock.set_write_timeout(Some(Duration::from_secs(2)));
                match std::thread::Builder::new().name("audio".into()).spawn(move || capture_loop(&*be, &sock, &ctl, &stop, &sh)) {
                    Ok(j) => threads.push(j),
                    Err(e) => applog::error(&format!("audio: cannot start the audio thread: {e}")),
                }
            }
            None => applog::warn("audio: this session has no audio channel (the receiver does not offer one)"),
        }
        *self.running.lock().unwrap() = Some(Running { stop, threads });
    }

    fn on_session_stop(&self, _s: &Connected, _outcome: &str) { self.stop(); }
}

impl AudioHook {
    fn stop(&self) {
        if let Some(r) = self.running.lock().unwrap().take() {
            r.stop.store(true, Ordering::SeqCst);
            for j in r.threads { let _ = j.join(); }
        }
    }
}

/// The hook for the real machine (WASAPI). `sink` carries the `levels` events to the UI.
#[cfg(windows)]
pub fn hook(sink: Sink) -> Arc<dyn SessionHook> { Arc::new(AudioHook::new(Arc::new(wasapi::Wasapi), sink)) }

#[cfg(test)]
mod tests;
