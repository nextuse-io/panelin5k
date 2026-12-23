// SPDX-License-Identifier: GPL-3.0-only
//! By hand, on the Windows PC with a paired receiver (needs the desktop session and administrator rights):
//! `cargo test --release --test audio_live -- --ignored --nocapture`
//! Connects the real engine with the audio hook, plays a tone, changes the Windows volume and the receiver's volume
//! (each must leave the other alone),
//! and prints what happened. It restores the PC's master volume and the receiver's volume and brightness at the end.
#![cfg(windows)]
use panelin5k_windows::audio::{self, Backend, Level};
use panelin5k_windows::engine::{Engine, EngineConfig};
use panelin5k_windows::link::Store;
use serde_json::Value;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

fn copy_dir(from: &std::path::Path, to: &std::path::Path) {
    let _ = std::fs::remove_dir_all(to);
    std::fs::create_dir_all(to).unwrap();
    for e in std::fs::read_dir(from).unwrap().flatten() {
        if e.file_type().unwrap().is_file() { let _ = std::fs::copy(e.path(), to.join(e.file_name())); }
    }
}

fn last(ev: &Mutex<Vec<Value>>, name: &str) -> Value {
    ev.lock().unwrap().iter().rev().find(|e| e["event"] == name).cloned().unwrap_or(Value::Null)
}

fn wait<F: Fn() -> bool>(what: &str, secs: u64, f: F) {
    let end = Instant::now() + Duration::from_secs(secs);
    while !f() { assert!(Instant::now() < end, "timed out: {what}"); std::thread::sleep(Duration::from_millis(50)); }
    println!("ok: {what}");
}

#[test]
#[ignore]
fn live_audio_volume_brightness_against_the_receiver() {
    let dir = std::env::temp_dir().join("p5k-audio-live");
    copy_dir(&Store::default_dir(), &dir);
    let events = Arc::new(Mutex::new(Vec::<Value>::new()));
    let ev = events.clone();
    let sink: panelin5k_windows::engine::Sink = Arc::new(move |v| ev.lock().unwrap().push(v));
    let mut cfg = EngineConfig::new(dir, "audio-live-test".into());
    cfg.session.audio = true;
    cfg.hooks.session.push(audio::hook(sink.clone()));
    let eng = Engine::start(cfg, sink).unwrap();
    let be = audio::wasapi::Wasapi;
    let pc = be.open_volume().unwrap();
    let pc_orig = pc.get().unwrap();
    println!("PC master volume at the start: {pc_orig:?}");
    println!("{}", eng.command_str("connect"));
    wait("connected", 40, || last(&events, "state")["state"] == "connected");
    wait("levels from the receiver", 10, || !last(&events, "levels")["volume"].is_null());
    let (rv0, rm0, rb0) = { let l = last(&events, "levels"); (l["volume"].as_f64().unwrap(), l["muted"].as_bool().unwrap(), l["brightness"].as_f64()) };
    println!("receiver at the start: volume {rv0} muted {rm0} brightness {rb0:?}");
    // a tone on the PC for the loopback
    let wav = std::env::temp_dir().join("p5k-probe.wav");
    let mut player = std::process::Command::new("powershell")
        .args(["-NoProfile", "-Command", &format!("$p = New-Object Media.SoundPlayer '{}'; $p.PlayLooping(); Start-Sleep 40", wav.display())]).spawn().unwrap();
    std::thread::sleep(Duration::from_secs(3));
    let p0 = last(&events, "levels")["audio"]["packets"].as_u64().unwrap();
    std::thread::sleep(Duration::from_secs(2));
    let p1 = last(&events, "levels")["audio"]["packets"].as_u64().unwrap();
    println!("audio packets in 2 s: {} (200/s expected), device {}", p1 - p0, last(&events, "levels")["audio"]["device"]);
    assert!(p1 - p0 > 300);
    assert_eq!(last(&events, "levels")["volume"].as_f64().unwrap(), rv0, "nothing was written to the receiver at the start");
    assert_eq!(pc.get().unwrap(), pc_orig, "nor to the PC");

    // the two volumes are independent
    pc.set(Level::new(0.33, false));
    std::thread::sleep(Duration::from_secs(1));
    assert_eq!(last(&events, "levels")["volume"].as_f64().unwrap(), rv0, "the receiver does not follow the PC");
    println!("{}", eng.command_str("volume 0.44"));
    wait("receiver volume 0.44", 5, || (last(&events, "levels")["volume"].as_f64().unwrap() - 0.44).abs() < 0.01);
    assert!((pc.get().unwrap().value - 0.33).abs() < 0.01, "the PC does not follow the receiver");
    // brightness
    let b = rb0.unwrap_or(0.5);
    println!("{}", eng.command_str(&format!("brightness {}", if b > 0.5 { b - 0.1 } else { b + 0.1 })));
    wait("brightness reported back", 5, || (last(&events, "levels")["brightness"].as_f64().unwrap() - b).abs() > 0.05);
    // sound off stops the packets
    println!("{}", eng.command_str("sound off"));
    std::thread::sleep(Duration::from_secs(1));
    let q0 = last(&events, "levels")["audio"]["packets"].as_u64().unwrap();
    std::thread::sleep(Duration::from_secs(2));
    let q1 = last(&events, "levels")["audio"]["packets"].as_u64().unwrap();
    println!("packets while sound is off: {}", q1 - q0);
    assert_eq!(q0, q1);
    // restore
    let _ = player.kill();
    pc.set(pc_orig);
    println!("{}", eng.command_str(&format!("volume {rv0} {}", if rm0 { "mute" } else { "unmute" })));
    if let Some(b) = rb0 { println!("{}", eng.command_str(&format!("brightness {b}"))); }
    std::thread::sleep(Duration::from_secs(2));
    let l = last(&events, "levels");
    println!("receiver restored: volume {} muted {} brightness {}; PC {:?}", l["volume"], l["muted"], l["brightness"], pc.get());
    println!("{}", eng.command_str("sound on"));
    eng.command_str("disconnect");
    std::thread::sleep(Duration::from_secs(2));
    eng.shutdown();
}
