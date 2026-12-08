// SPDX-License-Identifier: GPL-3.0-only
//! Panelin5K receiver daemon: everything in PROTOCOL.md that is not pixels-to-glass.
//! The display side plugs in through `backend::Backend` (the GL renderer is `render`).
pub mod audio;
pub mod backend;
pub mod capture;
pub mod clock;
pub mod controls;
pub mod ctl;
pub mod ctlsock;
pub mod files;
pub mod hypr;
pub mod input;
pub mod link;
pub mod mdns;
pub mod panel;
#[cfg(feature = "gl")]
pub mod render;
pub mod server;
pub mod session;
pub mod stats;
pub mod store;
pub mod ui;
pub mod video;

use std::net::IpAddr;
use std::path::PathBuf;
use std::sync::Arc;

#[derive(Debug, Clone)]
pub enum Listen {
    /// Production: one listener set per `thunderbolt*` interface, bound with SO_BINDTODEVICE.
    Thunderbolt,
    /// Development and tests: a single explicit address (e.g. 127.0.0.1). Never use `::`/`0.0.0.0` in production.
    Addr(IpAddr),
}

#[derive(Debug, Clone)]
pub struct Config {
    pub name: String,
    pub canvas: (u32, u32),
    pub hz: u32,
    /// Stripes the receiver chooses (clamped to the sender's `max_stripes`).
    pub stripes: u32,
    pub max_inflight: u32,
    /// control, video, audio ports; 0 = pick free ports (Listen::Addr only).
    pub ports: (u16, u16, u16),
    pub listen: Listen,
    pub state_dir: PathBuf,
    pub mdns: bool,
    /// Play the audio channel through pw-cat. Off: audio is still received and counted.
    pub audio: bool,
    /// Jitter buffer: queued before playback starts, and the most kept before the oldest is dropped (ms).
    pub audio_target_ms: u32,
    pub audio_max_ms: u32,
    /// Apply `set_brightness` / `set_volume` and report the levels. Off: they are ignored.
    pub controls: bool,
    /// Backlight device (`/sys/class/backlight/<name>`); None: acpi_video0, else the first one.
    pub backlight: Option<String>,
    /// Shared with the renderer and the control panels: overlay (off by default), receiving on/off, live status.
    pub panel: Arc<panel::Panel>,
    /// The control socket (`ctlsock`); None: no socket. `panelin5k-receiver` defaults to
    /// `$XDG_RUNTIME_DIR/panelin5k.sock`; the library default is None so tests never touch it.
    pub control_socket: Option<PathBuf>,
    /// Shown in `status` so panels can open it (`--log-file`).
    pub log_file: Option<PathBuf>,
    /// `gl` or `sim`, for `status`.
    pub display_backend: String,
    /// File exchange: a drop folder per side, copied over the
    /// files channel while a session is up.
    pub files: bool,
    /// The drop folder; None: the desktop default (`~/Desktop/Panelin5K Drop`).
    pub files_root: Option<PathBuf>,
    /// The files channel's listener port. The protocol fixes it at 47803 for
    /// senders; 0 picks a free one (tests, or a second receiver on this machine).
    pub files_port: u16,
}

/// `$XDG_RUNTIME_DIR/panelin5k.sock` (the default control socket), or `PANELIN5K_SOCK` if set.
pub fn default_control_socket() -> Option<PathBuf> {
    if let Some(p) = std::env::var_os("PANELIN5K_SOCK") { return Some(p.into()); }
    std::env::var_os("XDG_RUNTIME_DIR").map(|d| PathBuf::from(d).join("panelin5k.sock"))
}

/// Moves `~/.config/omarclink` or `~/.config/panellink` (pre-rename) to `dir` if `dir` does not exist yet, keeping the
/// receiver identity so paired senders stay paired.
pub fn migrate_legacy_state(dir: &std::path::Path) {
    if dir.exists() { return; }
    let Some(parent) = dir.parent() else { return };
    for old in ["omarclink", "panellink"] {
        let legacy = parent.join(old);
        if legacy.is_dir() {
            match std::fs::rename(&legacy, dir) {
                Ok(()) => log::info!("migrated {} -> {}", legacy.display(), dir.display()),
                Err(e) => log::warn!("could not migrate {}: {e}", legacy.display()),
            }
            return;
        }
    }
}

impl Default for Config {
    fn default() -> Self {
        let base = std::env::var("XDG_CONFIG_HOME").map(PathBuf::from)
            .unwrap_or_else(|_| PathBuf::from(std::env::var("HOME").unwrap_or_else(|_| ".".into())).join(".config"));
        Self {
            name: "iMac 5K".into(), canvas: (5120, 2880), hz: 60, stripes: 2, max_inflight: 2,
            ports: (panelin5k_protocol::PORT_CONTROL, panelin5k_protocol::PORT_VIDEO, panelin5k_protocol::PORT_AUDIO),
            listen: Listen::Thunderbolt, state_dir: base.join("panelin5k"), mdns: true,
            audio: true, audio_target_ms: 12, audio_max_ms: 80, controls: true, backlight: None,
            panel: Arc::default(), control_socket: None, log_file: None, display_backend: "sim".into(),
            files: true, files_root: None, files_port: panelin5k_protocol::PORT_FILES,
        }
    }
}
