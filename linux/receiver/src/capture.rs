// SPDX-License-Identifier: GPL-3.0-only
//! The receiver's microphone and camera for the sender's virtual devices (PROTOCOL.md §5.6, §7.1).
//! Capture runs only while an app on the sender has the virtual device open, the user has switched that device
//! on for this sender, and the sender's capture channel is connected: the writer stops as soon as any of the three ends.
//! The microphone is `pw-record` (PipeWire's default source); the camera is `ffmpeg` copying the camera's MJPEG.
use crate::clock::now_ns;
use crate::server::Active;
use panelin5k_protocol::audio::{AudioHeader, AUDIO_HEADER_LEN};
use panelin5k_protocol::camera::{CameraHeader, CAMERA_HEADER_LEN};
use std::io::{Read, Write};
use std::net::{Shutdown, TcpStream};
use std::process::{Child, Command, Stdio};
use std::sync::atomic::Ordering;
use std::sync::mpsc;
use std::time::Duration;

pub const MIC: &str = "mic";
pub const CAMERA: &str = "camera";

/// What the sender asked for (zero = default).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Req { pub w: u32, pub h: u32, pub fps: u32, pub rate: u32, pub ch: u8 }

fn on_path(prog: &str) -> bool {
    std::env::var_os("PATH").is_some_and(|p| std::env::split_paths(&p).any(|d| d.join(prog).is_file()))
}

pub fn mic_available() -> bool { on_path("pw-record") }

/// The built-in camera: `PANELIN5K_CAMERA=/dev/videoN` wins, else a capture node named FaceTime, else the first capture node.
pub fn camera_device() -> Option<String> {
    if !on_path("ffmpeg") { return None; }
    if let Ok(d) = std::env::var("PANELIN5K_CAMERA") { return std::path::Path::new(&d).exists().then_some(d); }
    let mut nodes: Vec<(String, String)> = Vec::new();
    for e in std::fs::read_dir("/sys/class/video4linux").ok()?.flatten() {
        let dir = e.path();
        // index 0 of a UVC device is the capture node; index 1 is its metadata node.
        if std::fs::read_to_string(dir.join("index")).map(|s| s.trim() != "0").unwrap_or(true) { continue; }
        let name = std::fs::read_to_string(dir.join("name")).unwrap_or_default();
        nodes.push((name, format!("/dev/{}", e.file_name().to_string_lossy())));
    }
    nodes.sort_by(|a, b| a.1.cmp(&b.1));
    nodes.iter().find(|(n, _)| n.to_lowercase().contains("facetime")).or(nodes.first()).map(|(_, p)| p.clone())
}

/// Width and height from a JPEG's start-of-frame segment.
pub fn jpeg_size(j: &[u8]) -> Option<(u16, u16)> {
    let mut i = 2;
    while i + 9 < j.len() {
        if j[i] != 0xFF { return None; }
        let m = j[i + 1];
        if m == 0xFF { i += 1; continue; }
        if (0xC0..=0xCF).contains(&m) && !matches!(m, 0xC4 | 0xC8 | 0xCC) {
            return Some((u16::from_be_bytes([j[i + 7], j[i + 8]]), u16::from_be_bytes([j[i + 5], j[i + 6]])));
        }
        i += 2 + u16::from_be_bytes([j[i + 2], j[i + 3]]) as usize;
    }
    None
}

/// Splits a byte stream of back-to-back JPEGs into frames (entropy-coded data never contains a bare FF D9).
#[derive(Default)]
pub struct JpegSplitter { buf: Vec<u8> }

impl JpegSplitter {
    pub fn push(&mut self, data: &[u8], mut out: impl FnMut(Vec<u8>)) {
        self.buf.extend_from_slice(data);
        loop {
            let Some(s) = self.buf.windows(2).position(|w| w == [0xFF, 0xD8]) else {
                let keep = self.buf.last() == Some(&0xFF);
                self.buf.clear();
                if keep { self.buf.push(0xFF); }
                return;
            };
            if s > 0 { self.buf.drain(..s); }
            let Some(e) = self.buf.windows(2).skip(2).position(|w| w == [0xFF, 0xD9]) else {
                if self.buf.len() > 16 << 20 { self.buf.clear(); }
                return;
            };
            let end = e + 2 + 2;
            out(self.buf.drain(..end).collect());
        }
    }
}

struct Kill(Child);
impl Drop for Kill {
    fn drop(&mut self) { let _ = self.0.kill(); let _ = self.0.wait(); }
}

fn live(active: &Active, kind: &str, ok: impl Fn() -> bool) -> bool {
    !active.stop.load(Ordering::Relaxed) && ok() && active.capture.lock().unwrap().granted.contains(kind)
}

/// Writes the microphone to the capture channel until it ends. `ok` is false once the user switches the mic off.
pub fn serve_mic(active: &Active, s: &mut TcpStream, req: Req, ok: impl Fn() -> bool) {
    let (rate, ch) = (if req.rate == 0 { 48000 } else { req.rate }, if req.ch == 2 { 2 } else { 1 });
    let child = Command::new("pw-record")
        .args(["--raw", "--rate", &rate.to_string(), "--channels", &ch.to_string(), "--format", "s16", "--latency", "5ms", "-"])
        .stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::null()).spawn();
    let Ok(mut child) = child else { log::warn!("mic: cannot start pw-record"); return };
    let Some(mut out) = child.stdout.take() else { return };
    let _k = Kill(child);
    let frames = rate / 200; // 5 ms
    let mut pcm = vec![0u8; frames as usize * ch as usize * 2];
    let mut seq = 0u32;
    while live(active, MIC, &ok) {
        if out.read_exact(&mut pcm).is_err() { break; }
        let h = AudioHeader { format: 1, channels: ch, sample_rate: rate, seq, frames, capture_ts_ns: now_ns(), payload_len: pcm.len() as u32 };
        seq = seq.wrapping_add(1);
        let mut pkt = Vec::with_capacity(AUDIO_HEADER_LEN + pcm.len());
        pkt.extend_from_slice(&h.encode());
        pkt.extend_from_slice(&pcm);
        if s.write_all(&pkt).is_err() { break; }
    }
}

/// Writes the camera's MJPEG frames to the capture channel until it ends; a frame that finds the writer busy is dropped.
pub fn serve_camera(active: &Active, s: &mut TcpStream, dev: &str, req: Req, ok: impl Fn() -> bool) {
    let (w, h, fps) = (if req.w == 0 { 1280 } else { req.w.min(1920) }, if req.h == 0 { 720 } else { req.h.min(1080) }, if req.fps == 0 { 30 } else { req.fps.min(60) });
    let child = Command::new("ffmpeg")
        .args(["-hide_banner", "-loglevel", "error", "-fflags", "nobuffer", "-f", "v4l2", "-input_format", "mjpeg",
               "-video_size", &format!("{w}x{h}"), "-framerate", &fps.to_string(), "-i", dev,
               "-c:v", "copy", "-bsf:v", "mjpeg2jpeg", "-f", "mjpeg", "-"])
        .stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::null()).spawn();
    let Ok(mut child) = child else { log::warn!("camera: cannot start ffmpeg"); return };
    let Some(mut out) = child.stdout.take() else { return };
    let _k = Kill(child);
    let (tx, rx) = mpsc::sync_channel::<(Vec<u8>, u64)>(2);
    let reader = std::thread::spawn(move || {
        let (mut sp, mut buf) = (JpegSplitter::default(), vec![0u8; 256 << 10]);
        loop {
            let Ok(n) = out.read(&mut buf) else { break };
            if n == 0 { break; }
            let mut stop = false;
            sp.push(&buf[..n], |f| { if let Err(mpsc::TrySendError::Disconnected(_)) = tx.try_send((f, now_ns())) { stop = true; } });
            if stop { break; }
        }
    });
    let mut seq = 0u32;
    while live(active, CAMERA, &ok) {
        let Ok((jpg, ts)) = rx.recv_timeout(Duration::from_millis(200)) else {
            if reader.is_finished() { break; }
            continue;
        };
        let (fw, fh) = jpeg_size(&jpg).unwrap_or((w as u16, h as u16));
        let hd = CameraHeader { codec: 1, width: fw, height: fh, seq, capture_ts_ns: ts, payload_len: jpg.len() as u32 };
        seq = seq.wrapping_add(1);
        let mut pkt = Vec::with_capacity(CAMERA_HEADER_LEN + jpg.len());
        pkt.extend_from_slice(&hd.encode());
        pkt.extend_from_slice(&jpg);
        if s.write_all(&pkt).is_err() { break; }
    }
    drop(rx);
    let _ = s.shutdown(Shutdown::Both);
}

#[cfg(test)]
mod tests {
    use super::*;

    fn jpeg(w: u16, h: u16, filler: &[u8]) -> Vec<u8> {
        let mut j = vec![0xFF, 0xD8, 0xFF, 0xC0, 0, 11, 8];
        j.extend_from_slice(&h.to_be_bytes());
        j.extend_from_slice(&w.to_be_bytes());
        j.extend_from_slice(&[1, 1, 0x11, 0]);
        j.extend_from_slice(filler);
        j.extend_from_slice(&[0xFF, 0xD9]);
        j
    }

    #[test]
    fn splits_frames_across_arbitrary_chunks() {
        let (a, b) = (jpeg(1280, 720, &[1, 2, 3, 0xFF, 0x00, 4]), jpeg(640, 480, &[9, 9]));
        let all: Vec<u8> = [a.clone(), b.clone()].concat();
        for chunk in [1usize, 3, 7, all.len()] {
            let (mut sp, mut got) = (JpegSplitter::default(), Vec::new());
            for c in all.chunks(chunk) { sp.push(c, |f| got.push(f)); }
            assert_eq!(got, vec![a.clone(), b.clone()], "chunk {chunk}");
        }
    }

    #[test]
    fn reads_the_frame_size() {
        assert_eq!(jpeg_size(&jpeg(1280, 720, &[0])), Some((1280, 720)));
        assert_eq!(jpeg_size(&[0xFF, 0xD8, 0xFF, 0xD9]), None);
    }
}
