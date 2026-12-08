// SPDX-License-Identifier: GPL-3.0-only
//! Panelin5K mock sender: speaks protocol v1 to a receiver with synthetic frames.
pub mod clock;
pub mod files;
pub mod gen;
pub mod net;
pub mod sender;
pub mod session;
pub mod store;

use std::path::PathBuf;

pub type Res<T> = Result<T, Box<dyn std::error::Error>>;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Mode {
    /// Every frame is a FULL NV12 canvas (worst case, 10.6 Gbit/s at 60 fps).
    Full,
    /// One FULL grey NV12 frame, then small BGRA delta rectangles for a bouncing box.
    Rects,
}

/// Programmatic stand-in for the user typing the code: receives the sender's own SAS, returns whether
/// the "typed" code matches (tests read the receiver's displayed code here).
#[derive(Clone)]
pub struct SasCheck(pub std::sync::Arc<dyn Fn(&str) -> bool + Send + Sync>);
impl std::fmt::Debug for SasCheck {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result { f.write_str("SasCheck") }
}

#[derive(Debug, Clone)]
pub struct Config {
    pub host: String,
    pub control_port: u16,
    pub video_port: u16,
    pub audio_port: u16,
    pub iface: Option<String>,
    pub mode: Mode,
    pub fps: u32,
    pub secs: f64,
    pub max_stripes: u32,
    pub parts: Option<usize>,
    pub pair: bool,
    pub sas: Option<String>,
    pub sas_check: Option<SasCheck>,
    pub audio: bool,
    pub quiet: bool,
    pub state_dir: PathBuf,
    pub name: String,
    /// Pace sends from the receiver's `vblank` messages: start each frame this many ms before the vblank it
    /// targets (PROTOCOL.md §5.2). `None`: free-running at `fps`.
    pub pace_lead_ms: Option<f64>,
    /// Audio: a sine of this frequency (Hz) at `tone_gain` (0..1, capped at 0.2) instead of silence.
    pub tone_hz: Option<f64>,
    pub tone_gain: f64,
    /// Send a 20/s ramp of `set_brightness` ending at this value (tests coalescing), and the same for volume.
    pub set_brightness: Option<f64>,
    pub set_volume: Option<(f64, bool)>,
    /// Ask for the receiver's `mic` or `camera` once streaming (PROTOCOL.md §5.6) and count what arrives.
    pub capture: Option<String>,
    /// Offer the `files` capability and run the drop folder (PROTOCOL.md §5.7).
    pub files: bool,
    /// A file-exchange-only session: no video, no audio, no `start` (implies `files`).
    pub files_only: bool,
    /// The mock's drop folder (watched and served, like the receiver's).
    pub files_root: PathBuf,
    /// Port of the mock's own files listener (the receiver's is fixed by the protocol,
    /// `files_peer_port`; a different local port keeps both on one machine).
    pub files_port: u16,
    /// The receiver's files port to push to (default `PORT_FILES`).
    pub files_peer_port: u16,
}

impl Default for Config {
    fn default() -> Self {
        let home = std::env::var("XDG_CONFIG_HOME").map(PathBuf::from)
            .unwrap_or_else(|_| PathBuf::from(std::env::var("HOME").unwrap_or_else(|_| ".".into())).join(".config"));
        Self {
            host: String::new(), control_port: 47800, video_port: 47801, audio_port: 47802, iface: None, mode: Mode::Full, fps: 60,
            secs: 10.0, max_stripes: 4, parts: None, pair: false, sas: None, sas_check: None, audio: true, quiet: false,
            state_dir: home.join("panelin5k"), name: "mock-sender".into(), pace_lead_ms: None,
            tone_hz: None, tone_gain: 0.1, set_brightness: None, set_volume: None, capture: None,
            files: false, files_only: false, files_root: home.join("Desktop").join("Panelin5K Drop"),
            files_port: panelin5k_protocol::PORT_FILES, files_peer_port: panelin5k_protocol::PORT_FILES,
        }
    }
}

/// Connect, handshake and stream for `cfg.secs`; returns the latency report.
/// With `files` on, a drop folder is wired to the engine for the session.
pub fn run(cfg: &Config) -> Res<sender::Report> {
    let mut store = store::Store::open(&cfg.state_dir)?;
    let sess = session::connect(cfg, &mut store)?;
    if !cfg.quiet { println!("connected to {} ({}), canvas {}x{}@{}", sess.receiver_name, sess.receiver_id, sess.display_w, sess.display_h, sess.display_hz); }
    let mut files = None;
    if cfg.files || cfg.files_only {
        let peer = net::with_port(sess.ctl_addr, cfg.files_peer_port);
        files = Some(crate::files::Side::start(crate::files::Opts {
            root: cfg.files_root.clone(), quiet: cfg.quiet, iface: cfg.iface.clone(),
            local_port: cfg.files_port, peer, session_id: sess.session_id, key: sess.key,
            peer_name: sess.receiver_name.clone(),
        })?);
    }
    let r = sender::run(cfg, sess, files.as_ref());
    if let Some(f) = files.as_ref() { f.stop(); }
    r
}
