// SPDX-License-Identifier: GPL-3.0-only
//! The audio loops against a fake device and a fake receiver (a TCP listener that parses the packets).
use crate::ctl::Cmd;
use super::pcm::{InFormat, Sample, FRAMES, RATE};
use super::*;
use panelin5k_protocol::audio::AudioHeader;
use std::io::Read;
use std::net::TcpListener;
use std::sync::atomic::AtomicUsize;

/// A parsed packet.
#[derive(Clone, Debug)]
struct Pkt { h: AudioHeader, samples: Vec<i16> }

/// The receiver side of the audio channel: reads packets until the connection closes.
fn fake_receiver() -> (TcpStream, Arc<Mutex<Vec<Pkt>>>, JoinHandle<()>) {
    let l = TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = l.local_addr().unwrap();
    let got = Arc::new(Mutex::new(Vec::new()));
    let g = got.clone();
    let j = std::thread::spawn(move || {
        let (mut s, _) = l.accept().unwrap();
        let mut hb = [0u8; 32];
        while s.read_exact(&mut hb).is_ok() {
            let h = AudioHeader::decode(&hb).expect("a valid header");
            let mut p = vec![0u8; h.payload_len as usize];
            if s.read_exact(&mut p).is_err() { break; }
            let samples = p.chunks_exact(2).map(|b| i16::from_le_bytes([b[0], b[1]])).collect();
            g.lock().unwrap().push(Pkt { h, samples });
        }
    });
    (TcpStream::connect(addr).unwrap(), got, j)
}

/// A device that plays a 1 kHz sine of amplitude 0.5 (or nothing) in 10 ms blocks of its own format.
struct FakeCapture { fmt: InFormat, id: String, active: Arc<AtomicBool>, next: Instant, n: u64, fail: Arc<AtomicBool> }

impl Capture for FakeCapture {
    fn format(&self) -> InFormat { self.fmt }
    fn id(&self) -> String { self.id.clone() }
    fn read(&mut self, f: &mut dyn FnMut(&[u8], bool, u64)) -> Result<(), String> {
        if self.fail.load(Ordering::SeqCst) { return Err("device invalidated".into()); }
        let block = self.fmt.rate as usize / 100;
        while Instant::now() >= self.next {
            self.next += Duration::from_millis(10);
            if !self.active.load(Ordering::SeqCst) { continue; } // an idle loopback delivers nothing
            let mut bytes = Vec::new();
            for _ in 0..block {
                let v = (2.0 * std::f64::consts::PI * 1000.0 * self.n as f64 / self.fmt.rate as f64).sin() as f32 * 0.5;
                self.n += 1;
                for c in 0..self.fmt.channels {
                    let s = if c < 2 { v } else { 0.0 };
                    match self.fmt.sample { Sample::F32 => bytes.extend(s.to_le_bytes()), Sample::I16 => bytes.extend(((s * 32767.0) as i16).to_le_bytes()), _ => unreachable!() }
                }
            }
            f(&bytes, false, now_ns());
        }
        Ok(())
    }
}

#[derive(Default)]
struct FakeVol { db: Mutex<Option<f32>>, level: Mutex<Option<Level>>, changed: AtomicBool, sets: Mutex<Vec<Level>> }

struct VolHandle(Arc<FakeVol>, String);

impl VolumeDevice for VolHandle {
    fn id(&self) -> String { self.1.clone() }
    fn get(&self) -> Option<Level> { *self.0.level.lock().unwrap() }
    fn gain_db(&self) -> Option<f32> { *self.0.db.lock().unwrap() }
    fn set(&self, l: Level) {
        self.0.sets.lock().unwrap().push(l);
        *self.0.level.lock().unwrap() = Some(l);
        self.0.changed.store(true, Ordering::SeqCst); // Windows calls back about our own write, too
    }
    fn take_changed(&self) -> bool { self.0.changed.swap(false, Ordering::SeqCst) }
}

struct FakeBackend {
    default: Mutex<(String, InFormat)>,
    active: Arc<AtomicBool>,
    fail: Arc<AtomicBool>,
    opened: AtomicUsize,
    vol: Arc<FakeVol>,
}

const STEREO_44K: InFormat = InFormat { rate: 44100, channels: 2, sample: Sample::F32, mask: 3 };
const SURROUND_48K: InFormat = InFormat { rate: 48000, channels: 6, sample: Sample::F32, mask: 0x3f };

impl FakeBackend {
    fn new(fmt: InFormat) -> Arc<Self> {
        Arc::new(Self { default: Mutex::new(("speakers".into(), fmt)), active: Arc::new(AtomicBool::new(true)), fail: Arc::new(AtomicBool::new(false)),
            opened: AtomicUsize::new(0), vol: Arc::new(FakeVol::default()) })
    }
}

impl Backend for FakeBackend {
    fn open_capture(&self) -> Result<Box<dyn Capture>, String> {
        self.opened.fetch_add(1, Ordering::SeqCst);
        let (id, fmt) = self.default.lock().unwrap().clone();
        self.fail.store(false, Ordering::SeqCst);
        Ok(Box::new(FakeCapture { fmt, id, active: self.active.clone(), next: Instant::now(), n: 0, fail: self.fail.clone() }))
    }
    fn open_volume(&self) -> Result<Box<dyn VolumeDevice>, String> { Ok(Box::new(VolHandle(self.vol.clone(), self.default.lock().unwrap().0.clone()))) }
    fn default_id(&self) -> Option<String> { Some(self.default.lock().unwrap().0.clone()) }
}

struct Rig { ctl: Arc<Ctl>, stop: Arc<AtomicBool>, sh: Arc<Shared>, th: JoinHandle<()>, got: Arc<Mutex<Vec<Pkt>>>, rx: JoinHandle<()>, be: Arc<FakeBackend> }

fn start_audio(be: Arc<FakeBackend>) -> Rig {
    let (sock, got, rx) = fake_receiver();
    let (ctl, stop, sh) = (Ctl::new(), Arc::new(AtomicBool::new(false)), Arc::new(Shared::default()));
    let th = { let (be, ctl, stop, sh) = (be.clone(), ctl.clone(), stop.clone(), sh.clone()); std::thread::spawn(move || capture_loop(&*be, &sock, &ctl, &stop, &sh)) };
    Rig { ctl, stop, sh, th, got, rx, be }
}

impl Rig {
    fn finish(self) -> Vec<Pkt> {
        self.stop.store(true, Ordering::SeqCst);
        self.th.join().unwrap();
        self.rx.join().unwrap(); // the socket closed with the loop: the receiver ends
        let v = self.got.lock().unwrap().clone();
        v
    }
}

fn rms(p: &[Pkt]) -> f64 {
    let n: usize = p.iter().map(|p| p.samples.len()).sum();
    (p.iter().flat_map(|p| p.samples.iter()).map(|s| (*s as f64 / 32768.0).powi(2)).sum::<f64>() / n as f64).sqrt()
}

fn check_wire(p: &[Pkt]) {
    for (i, k) in p.iter().enumerate() {
        let h = &k.h;
        assert_eq!((h.format, h.channels, h.sample_rate, h.frames, h.payload_len), (1, 2, RATE, FRAMES as u32, (FRAMES * 4) as u32), "packet {i}");
        assert_eq!(k.samples.len(), FRAMES * 2);
        if i > 0 {
            assert_eq!(h.seq, p[i - 1].h.seq.wrapping_add(1), "seq runs on");
            assert!(h.capture_ts_ns > p[i - 1].h.capture_ts_ns, "timestamps rise");
        }
    }
}

#[test]
fn a_44k_float_device_arrives_as_48k_s16_packets() {
    let rig = start_audio(FakeBackend::new(STEREO_44K));
    std::thread::sleep(Duration::from_millis(600));
    let got = rig.finish();
    assert!(got.len() >= 90 && got.len() <= 130, "600 ms are about 120 packets of 5 ms, got {}", got.len());
    check_wire(&got);
    assert_eq!(got[0].h.seq, 0);
    // The sine is there at the right level (0.5 / sqrt 2), left and right alike.
    let tail = &got[20..];
    assert!((rms(tail) - 0.5 / 2f64.sqrt()).abs() < 0.03, "rms {}", rms(tail));
    let l = tail[3].samples.iter().step_by(2).map(|s| *s as i32).collect::<Vec<_>>();
    let r = tail[3].samples.iter().skip(1).step_by(2).map(|s| *s as i32).collect::<Vec<_>>();
    assert!(l.iter().zip(&r).all(|(a, b)| (a - b).abs() <= 1), "left and right are the same");
    // One cycle of 1 kHz is 48 frames: five cycles per packet.
    let crossings = l.windows(2).filter(|w| w[0] < 0 && w[1] >= 0).count();
    assert!((4..=6).contains(&crossings), "{crossings} cycles in 5 ms");
}

#[test]
fn an_idle_device_is_filled_with_silence_and_resumes_in_sequence() {
    let be = FakeBackend::new(STEREO_44K);
    be.active.store(false, Ordering::SeqCst);
    let rig = start_audio(be);
    std::thread::sleep(Duration::from_millis(400));
    let idle = rig.got.lock().unwrap().len();
    assert!(idle >= 50, "silence keeps the stream going: {idle} packets in 400 ms");
    assert!(rig.got.lock().unwrap().iter().all(|p| p.samples.iter().all(|s| *s == 0)));
    rig.be.active.store(true, Ordering::SeqCst);
    std::thread::sleep(Duration::from_millis(300));
    let got = rig.finish();
    check_wire(&got);
    assert!(got[idle + 10..].iter().any(|p| p.samples.iter().any(|s| s.abs() > 1000)), "the sound comes through after the pause");
}

#[test]
fn the_sound_switch_stops_and_resumes_the_stream() {
    let rig = start_audio(FakeBackend::new(STEREO_44K));
    std::thread::sleep(Duration::from_millis(300));
    rig.ctl.update(json!({ "sound": false }));
    std::thread::sleep(Duration::from_millis(500)); // the loop notices within 250 ms
    let n1 = rig.got.lock().unwrap().len();
    std::thread::sleep(Duration::from_millis(300));
    let n2 = rig.got.lock().unwrap().len();
    assert_eq!(n1, n2, "nothing is sent while sound is off");
    rig.ctl.update(json!({ "sound": true }));
    std::thread::sleep(Duration::from_millis(400));
    let got = rig.finish();
    assert!(got.len() > n2 + 30, "sending again: {} after {n2}", got.len());
    check_wire(&got); // the sequence has no hole across the pause
}

#[test]
fn a_new_default_device_with_another_format_is_followed() {
    let be = FakeBackend::new(STEREO_44K);
    let rig = start_audio(be.clone());
    std::thread::sleep(Duration::from_millis(300));
    *be.default.lock().unwrap() = ("hdmi".into(), SURROUND_48K); // headphones plugged in, say
    std::thread::sleep(Duration::from_millis(900));
    assert!(be.opened.load(Ordering::SeqCst) >= 2, "reopened on the new default device");
    assert!(rig.sh.device.lock().unwrap().contains("hdmi"), "now capturing {}", rig.sh.device.lock().unwrap());
    let got = rig.finish();
    check_wire(&got);
    assert!(rms(&got[got.len() - 40..]) > 0.1, "sound after the switch (5.1 front channels down to stereo, scaled for headroom)");
}

#[test]
fn a_device_that_goes_away_is_reopened() {
    let be = FakeBackend::new(STEREO_44K);
    let rig = start_audio(be.clone());
    std::thread::sleep(Duration::from_millis(200));
    be.fail.store(true, Ordering::SeqCst);
    std::thread::sleep(Duration::from_millis(800));
    assert!(be.opened.load(Ordering::SeqCst) >= 2);
    let got = rig.finish();
    check_wire(&got);
    assert!(rms(&got[got.len() - 40..]) > 0.2);
}

#[test]
fn a_closed_audio_channel_ends_the_audio_thread() {
    let be = FakeBackend::new(STEREO_44K);
    let l = TcpListener::bind("127.0.0.1:0").unwrap();
    let sock = TcpStream::connect(l.local_addr().unwrap()).unwrap();
    drop(l.accept().unwrap()); // the receiver hangs up
    let (ctl, stop, sh) = (Ctl::new(), AtomicBool::new(false), Shared::default());
    let (tx, rx) = std::sync::mpsc::channel();
    std::thread::spawn(move || { capture_loop(&*be, &sock, &ctl, &stop, &sh); let _ = tx.send(()); });
    rx.recv_timeout(Duration::from_secs(5)).expect("the loop ends by itself when the channel breaks");
}

// ---- volume ----

struct VolRig { sh: Arc<Shared>, ctl: Arc<Ctl>, stop: Arc<AtomicBool>, th: JoinHandle<()>, be: Arc<FakeBackend>, sent: Arc<Mutex<Vec<(f64, bool)>>>, events: Arc<Mutex<Vec<Value>>> }

fn start_levels() -> VolRig {
    let be = FakeBackend::new(STEREO_44K);
    let (ctl, stop) = (Ctl::new(), Arc::new(AtomicBool::new(false)));
    let sent = Arc::new(Mutex::new(Vec::new()));
    let s2 = sent.clone();
    ctl.attach_session(Box::new(move |c| if let Cmd::Volume(v, m) = c { s2.lock().unwrap().push((v, m)); }));
    let events = Arc::new(Mutex::new(Vec::new()));
    let e2 = events.clone();
    let sink: Sink = Arc::new(move |v| e2.lock().unwrap().push(v));
    *be.vol.level.lock().unwrap() = Some(Level::new(0.30, false));
    ctl.update(json!({ "volume": { "value": 0.8, "muted": false }, "brightness": 0.6 }));
    let sh = Arc::new(Shared::default());
    let th = { let (be, ctl, stop, sh) = (be.clone(), ctl.clone(), stop.clone(), sh.clone()); std::thread::spawn(move || levels_loop(&*be, &ctl, &stop, &sink, &sh)) };
    std::thread::sleep(Duration::from_millis(150)); // baselines
    VolRig { sh, ctl, stop, th, be, sent, events }
}

impl VolRig {
    fn finish(self) { self.stop.store(true, Ordering::SeqCst); self.th.join().unwrap(); }
    fn windows_sets(&self) -> Vec<Level> { self.be.vol.sets.lock().unwrap().clone() }
}

#[test]
fn the_two_volumes_are_independent() {
    let r = start_levels();
    // a change on the PC, then one on the iMac: neither is copied to the other side
    *r.be.vol.level.lock().unwrap() = Some(Level::new(0.55, true));
    r.be.vol.changed.store(true, Ordering::SeqCst);
    r.ctl.update(json!({ "volume": { "value": 0.45, "muted": false } }));
    std::thread::sleep(Duration::from_millis(400));
    assert!(r.sent.lock().unwrap().is_empty(), "the iMac's volume is not touched");
    assert!(r.windows_sets().is_empty(), "the PC's volume is not touched");
    r.finish();
}

#[test]
fn the_capture_gain_follows_the_endpoint_level() {
    let r = start_levels();
    assert_eq!(f32::from_bits(r.sh.gain.load(Ordering::Relaxed)), 1.0, "unknown level: unchanged");
    *r.be.vol.db.lock().unwrap() = Some(-20.0);
    std::thread::sleep(Duration::from_millis(400));
    assert!((f32::from_bits(r.sh.gain.load(Ordering::Relaxed)) - 10.0).abs() < 0.01);
    r.ctl.update(json!({ "sound": false }));
    std::thread::sleep(Duration::from_millis(100));
    assert_eq!(f32::from_bits(r.sh.gain.load(Ordering::Relaxed)), 1.0, "back to 1 when sound is off");
    r.finish();
}

#[test]
fn levels_events_report_the_receivers_values() {
    let r = start_levels();
    r.ctl.update(json!({ "brightness": 0.35 }));
    std::thread::sleep(Duration::from_millis(200));
    let ev = r.events.lock().unwrap().clone();
    let last = ev.iter().rev().find(|e| e["event"] == "levels").unwrap();
    assert_eq!(last["brightness"], 0.35);
    assert_eq!(last["volume"].as_f64().unwrap() as f32, 0.8);
    assert_eq!(last["muted"], false);
    r.finish();
}

// ---- the hook ----

#[test]
fn the_hook_runs_with_the_session_and_ends_with_it() {
    let be = FakeBackend::new(STEREO_44K);
    let (sock, got, rx) = fake_receiver();
    let events = Arc::new(Mutex::new(Vec::<Value>::new()));
    let e2 = events.clone();
    let hook = AudioHook::new(be.clone(), Arc::new(move |v| e2.lock().unwrap().push(v)));
    let ctl = Ctl::new();
    let c = Connected { receiver_id: "r".into(), receiver_name: "iMac".into(), display: (5120, 2880, 60), stripes: 1, caps: vec![], audio: Some(Arc::new(sock)), files: None, files_only: false, capture: None };
    hook.on_session_start(&c, &ctl);
    std::thread::sleep(Duration::from_millis(300));
    hook.on_session_stop(&c, "stopped");
    let n = got.lock().unwrap().len();
    assert!(n > 30, "{n} packets during 300 ms");
    std::thread::sleep(Duration::from_millis(100));
    assert_eq!(got.lock().unwrap().len(), n, "no more packets after the session ended");
    drop(c);
    rx.join().unwrap();
    let ev = events.lock().unwrap();
    assert!(ev.iter().any(|e| e["event"] == "levels" && e["audio"]["on"] == true));
    assert!(ev.last().unwrap()["audio"].is_null(), "the levels are cleared at the end");
}

// ---- the real machine (run by hand: `cargo test --release --lib live_ -- --ignored --nocapture` in the desktop session) ----

/// Plays a 1 kHz tone through the default output and records what the loopback sees at several master volumes:
/// does the loopback follow the endpoint volume?
#[test]
#[ignore]
fn live_loopback_level_vs_volume() {
    let wav = std::env::temp_dir().join("p5k-probe.wav");
    let mut d = Vec::new();
    let n = 48000 * 20;
    d.extend(b"RIFF"); d.extend((36 + n as u32 * 4).to_le_bytes()); d.extend(b"WAVEfmt "); d.extend(16u32.to_le_bytes());
    d.extend(1u16.to_le_bytes()); d.extend(2u16.to_le_bytes()); d.extend(48000u32.to_le_bytes()); d.extend(192000u32.to_le_bytes());
    d.extend(4u16.to_le_bytes()); d.extend(16u16.to_le_bytes()); d.extend(b"data"); d.extend((n as u32 * 4).to_le_bytes());
    for i in 0..n { let v = ((2.0 * std::f64::consts::PI * 1000.0 * i as f64 / 48000.0).sin() * 0.5 * 32767.0) as i16; d.extend(v.to_le_bytes()); d.extend(v.to_le_bytes()); }
    std::fs::write(&wav, d).unwrap();
    let mut player = std::process::Command::new("powershell")
        .args(["-NoProfile", "-Command", &format!("$p = New-Object Media.SoundPlayer '{}'; $p.PlayLooping(); Start-Sleep 15", wav.display())])
        .spawn().unwrap();
    std::thread::sleep(Duration::from_millis(2500));
    let be = wasapi::Wasapi;
    let mut cap = be.open_capture().unwrap();
    let vol = be.open_volume().unwrap();
    let orig = vol.get();
    println!("device {} format {:?}, master volume {orig:?}", cap.id(), cap.format());
    let to = pcm::ToStereo::new(cap.format());
    for (v, m) in [(1.0f32, false), (0.5, false), (0.25, false), (0.5, true), (1.0, false)] {
        vol.set(Level::new(v, m));
        std::thread::sleep(Duration::from_millis(600));
        let _ = cap.read(&mut |_, _, _| {}); // discard
        let mut frames = Vec::new();
        for _ in 0..100 { cap.read(&mut |b, _, _| to.convert(b, &mut frames)).unwrap(); std::thread::sleep(Duration::from_millis(5)); }
        let rms = if frames.is_empty() { 0.0 } else { (frames.iter().map(|f| (f[0] as f64).powi(2)).sum::<f64>() / frames.len() as f64).sqrt() };
        println!("  endpoint says {:?}, {:?} dB", vol.get(), vol.gain_db());
        println!("volume {v} muted {m}: {} frames, rms {rms:.4} (tone amplitude 0.5 -> rms 0.3536 at full volume)", frames.len());
    }
    if let Some(o) = orig { vol.set(o); }
    let _ = player.kill();
}
