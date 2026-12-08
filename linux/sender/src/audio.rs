// SPDX-License-Identifier: GPL-3.0-only
//! Audio (first version): PipeWire capture with `pw-record` as s16le stereo 48 kHz, sent as
//! 240-frame (5 ms) packets on the audio channel (PROTOCOL.md §7).
//! - `Sink` (default): a null sink "Panelin5K" becomes the default output while streaming, so desktop audio
//!   plays on the receiver only; its monitor is recorded. The previous default and the module are restored at exit.
//! - `Monitor`: records what the current default output plays (audio plays on both machines).
use crate::link::now_ns;
use crate::Res;
use panelin5k_protocol::audio::AudioHeader;
use std::io::{Read, Write};
use std::net::TcpStream;
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::Arc;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AudioMode { Sink, Monitor, Off }

fn sink_name() -> String {
    match std::env::var("PANELIN5K_INSTANCE") { Ok(i) if !i.is_empty() => format!("panelin5k-{i}"), _ => "panelin5k".into() }
}
const FRAMES: usize = 240;

fn pactl(args: &[&str]) -> Res<String> {
    let o = Command::new("pactl").args(args).output().map_err(|e| format!("pactl: {e}"))?;
    if !o.status.success() { return Err(format!("pactl {}: {}", args.join(" "), String::from_utf8_lossy(&o.stderr).trim()).into()); }
    Ok(String::from_utf8_lossy(&o.stdout).trim().to_string())
}

/// Restores the audio setup on drop.
pub struct AudioSetup { module: Option<String>, previous_default: Option<String> }

impl AudioSetup {
    pub fn new(mode: AudioMode) -> Res<(Self, Vec<String>)> {
        let mut s = Self { module: None, previous_default: None };
        let args = match mode {
            AudioMode::Off => vec![],
            AudioMode::Monitor => vec![],
            AudioMode::Sink => {
                let sink = sink_name();
                let prev = pactl(&["get-default-sink"]).ok();
                // Reuse a sink left by a crashed run; else create it.
                let exists = pactl(&["list", "short", "sinks"]).map(|l| l.lines().any(|x| x.split('\t').nth(1) == Some(sink.as_str()))).unwrap_or(false);
                if !exists {
                    let m = pactl(&["load-module", "module-null-sink", &format!("sink_name={sink}"),
                        "sink_properties=device.description=Panelin5K", "rate=48000", "channels=2"])?;
                    s.module = Some(m);
                }
                pactl(&["set-default-sink", &sink])?;
                s.previous_default = prev.filter(|p| *p != sink);
                // Target the sink itself (not "<sink>.monitor": that name is no node, so pw-record fell back to the microphone).
                vec!["--target".into(), sink.clone()]
            }
        };
        Ok((s, args))
    }
}

impl Drop for AudioSetup {
    fn drop(&mut self) {
        if let Some(p) = &self.previous_default { let _ = pactl(&["set-default-sink", p]); }
        if let Some(m) = &self.module { let _ = pactl(&["unload-module", m]); }
    }
}

pub struct AudioStats { pub packets: AtomicU64, pub bytes: AtomicU64 }

/// `pw-record` options for the wire format (PROTOCOL.md §7: s16le, stereo, 48 kHz).
/// `--raw` is required: without it PipeWire 1.6 (Omarchy 4.6) writes "-" (stdout) as a Sun AU file, a `.snd`
/// header followed by big-endian samples, which the receiver plays as loud white noise. Older pw-cat versions
/// wrote raw PCM to stdout, so this broke silently on the update.
pub const PW_RECORD_ARGS: [&str; 11] =
    ["--raw", "--format", "s16", "--rate", "48000", "--channels", "2", "--latency", "5ms", "--media-category", "Capture"];

/// Spawns `pw-record` and forwards its output; returns the child (killed by the caller at stop).
pub fn start(mut sock: TcpStream, extra: Vec<String>, stop: Arc<AtomicBool>, stats: Arc<AudioStats>) -> Res<Child> {
    let mut child = Command::new("pw-record")
        .args(PW_RECORD_ARGS)
        // stream.capture.sink: record what the sink plays (its monitor) instead of a source.
        .args(["-P", "{ node.name = panelin5k-sender node.description = \"Panelin5K sender\" stream.capture.sink = true }"])
        .args(&extra)
        .arg("-")
        .stdout(Stdio::piped()).stderr(Stdio::null()).stdin(Stdio::null())
        .spawn().map_err(|e| format!("pw-record: {e}"))?;
    let mut out = child.stdout.take().ok_or("pw-record stdout")?;
    std::thread::Builder::new().name("audio".into()).spawn(move || {
        let mut buf = vec![0u8; FRAMES * 4];
        let mut seq = 0u32;
        while !stop.load(Ordering::Relaxed) {
            if out.read_exact(&mut buf).is_err() { return; }
            let h = AudioHeader { format: 1, channels: 2, sample_rate: 48000, seq, frames: FRAMES as u32, capture_ts_ns: now_ns(), payload_len: buf.len() as u32 };
            if sock.write_all(&h.encode()).and_then(|_| sock.write_all(&buf)).is_err() { return; }
            seq = seq.wrapping_add(1);
            stats.packets.fetch_add(1, Ordering::Relaxed);
            stats.bytes.fetch_add(buf.len() as u64, Ordering::Relaxed);
        }
    })?;
    Ok(child)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pw_record_writes_raw_s16le_stereo_48k() {
        let a = PW_RECORD_ARGS;
        let val = |k: &str| a.iter().position(|x| *x == k).map(|i| a[i + 1]);
        assert!(a.contains(&"--raw"), "without --raw pw-record 1.6 writes a big-endian AU file");
        assert_eq!(val("--format"), Some("s16"));
        assert_eq!(val("--rate"), Some("48000"));
        assert_eq!(val("--channels"), Some("2"));
        // The packet header announces exactly this format.
        assert_eq!(FRAMES * 4, 960);
    }
}
