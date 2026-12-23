// SPDX-License-Identifier: GPL-3.0-only
//! Panelin5K for Windows: the sender app. Tray icon, flyout (WebView2) and the session engine in one per-user process.
//! `Panelin5K.exe --cmd <command> [--out FILE]` talks to the running app (see `ipc.rs`).
//!
//! This is a library with a small builder API, so that another edition of the app can be built from the same code
//! without changing it: [`App::builder`] returns an [`AppBuilder`] whose methods are the neutral hooks.
//!
//! ```no_run
//! panelin5k_app::App::builder().run(); // the open-source edition: support link, no extras
//! ```
pub mod app;
mod files_ui;
mod icons;
mod ipc;
mod notify;
mod settings_win;
mod setup;
mod update;
pub mod ui;
pub mod win;

pub use app::{Companion, CompanionSpec, Edition, UserEvent};
pub use panelin5k_windows::engine::{Engine, EngineConfig};
pub use ui::Section;

use panelin5k_windows::engine::Sink;
use panelin5k_windows::{applog, link::Store};
use std::sync::Arc;

/// Pages (content type, body) of a second window or extra UI, served next to the flyout's own.
pub type AssetFn = fn(&str) -> Option<(&'static str, Vec<u8>)>;

/// Entry point of the library: `App::builder()...run()`.
pub struct App;

impl App {
    /// A builder for the open-source edition (support link in the footer, no gate, no extra windows).
    pub fn builder() -> AppBuilder {
        AppBuilder { edition: Edition::default(), configure: Vec::new(), companion: None, assets: None, banner: None, slots: Vec::new() }
    }
}

/// The neutral hooks of the app. Everything an edition can add or change goes through one of these methods.
pub struct AppBuilder {
    edition: Edition,
    configure: Vec<Box<dyn FnOnce(&mut EngineConfig) + Send>>,
    companion: Option<CompanionSpec>,
    assets: Option<AssetFn>,
    banner: Option<Section>,
    slots: Vec<Section>,
}

impl AppBuilder {
    /// Whether the footer shows the support link (default true).
    pub fn asks_for_donation(mut self, yes: bool) -> Self { self.edition.asks_for_donation = yes; self }

    /// Where the support link goes (default: the project's Ko-fi page).
    pub fn support_url(mut self, url: impl Into<String>) -> Self { self.edition.support_url = url.into(); self }
    /// Where the daily update check asks for the newest release (empty: no check). Default: the project's GitHub releases.
    pub fn update_url(mut self, url: impl Into<String>) -> Self { self.edition.update_url = url.into(); self }

    /// What the About page calls this build (default "Open source edition").
    pub fn edition_name(mut self, name: impl Into<String>) -> Self { self.edition.name = name.into(); self }

    /// More third-party notices, shown in About below the open edition's own (an edition with extra components adds them here).
    pub fn extra_notices(mut self, text: &'static str) -> Self { self.edition.extra_notices = Some(text); self }

    /// Changes the engine's configuration before it starts: a session gate (`cfg.hooks.may_start_session`), extra
    /// commands and events (`cfg.extensions`), per-session hooks (`cfg.hooks.session`). Called in the order added.
    pub fn configure_engine(mut self, f: impl FnOnce(&mut EngineConfig) + Send + 'static) -> Self { self.configure.push(Box::new(f)); self }

    /// A second window next to the flyout (opened by the `window` UI message and the `window` pipe command). It gets
    /// every engine event and shows itself when `wants_show` says so.
    pub fn companion(mut self, spec: CompanionSpec) -> Self { self.companion = Some(spec); self }

    /// Extra pages served to the WebView (for the companion window), checked before the flyout's own.
    pub fn assets(mut self, f: AssetFn) -> Self { self.assets = Some(f); self }

    /// A section shown at the top of the flyout (a banner). The open edition has none.
    pub fn banner(mut self, s: Section) -> Self { self.banner = Some(s); self }
    /// Fills a reserved, empty section of the flyout (`s.id` is the built-in section's id, for example `mic_camera`) with this edition's html and js.
    pub fn slot(mut self, s: Section) -> Self { self.slots.push(s); self }

    /// Runs the app until the user quits (or does what the command line asks for) and returns.
    pub fn run(self) {
        let args: Vec<String> = std::env::args().skip(1).collect();
        if let Some(i) = args.iter().position(|a| a == "--cmd") {
            std::process::exit(client(&args, i));
        }
        if args.iter().any(|a| a == "--version") { return; }
        // A second start only shows the first one's flyout.
        let Some(_instance) = win::single_instance() else {
            let _ = ipc::request("open");
            return;
        };
        app::set_edition(self.edition);
        let dir = Store::default_dir();
        match applog::init(&applog::default_dir(), true) {
            Ok(p) => applog::info(&format!("app: Panelin5K {} starting (pid {}, elevated {}), log {}", env!("CARGO_PKG_VERSION"), win::own_pid(), win::is_elevated(), p.display())),
            Err(e) => eprintln!("cannot open the log: {e}"),
        }
        notify::init(); // AppUserModelID for toasts
        std::panic::set_hook(Box::new(|info| applog::error(&format!("panic: {info}"))));
        let show = args.iter().any(|a| a == "--show");
        if args.iter().any(|a| a == "--debug") { std::env::set_var("P5K_DEBUG", "1"); } // enables the `eval` pipe command
        let name = std::env::var("COMPUTERNAME").unwrap_or_else(|_| "Windows".into());
        let configure = self.configure;
        let make = move |proxy: tao::event_loop::EventLoopProxy<app::UserEvent>| -> Arc<Engine> {
            let sink: Sink = Arc::new(move |v| { let _ = proxy.send_event(app::UserEvent::Engine(v)); });
            let mut cfg = EngineConfig::new(dir.clone(), name);
            for f in configure { f(&mut cfg); }
            cfg.session.audio = true; // the audio channel is opened; the hook below sends the system audio and syncs volume
            cfg.hooks.session.push(panelin5k_windows::audio::hook(sink.clone()));
            cfg.hooks.session.push(panelin5k_windows::files::FilesHook::new(dir, sink.clone()));
            let engine = match Engine::start(cfg, sink) {
                Ok(e) => Arc::new(e),
                Err(e) => { applog::error(&format!("engine could not start: {e}")); std::process::exit(1) }
            };
            // Sleep and wake: end the session (and with it the virtual display) before sleep, connect again after wake.
            let e2 = engine.clone();
            match panelin5k_windows::power::watch(move |ev| {
                applog::info(&format!("app: power event {ev:?}"));
                e2.command(panelin5k_windows::engine::command::Command::Power(ev));
            }) {
                Ok(w) => std::mem::forget(w), // lives as long as the process
                Err(e) => applog::warn(&format!("app: cannot watch sleep and wake: {e}")),
            }
            engine
        };
        // The engine is built once the event loop exists (its events go to the loop).
        if let Some(f) = self.assets { ui::register_assets(f); }
        if let Some(b) = self.banner { ui::register_banner(b); }
        for s in self.slots { ui::register_slot(s); }
        if let Err(e) = app::run(make, show, self.companion) {
            applog::error(&format!("app: {e}"));
            std::process::exit(1);
        }
        applog::info("app: exited");
    }
}

/// `--cmd <words...> [--out FILE]`: sends the command to the running app, prints (and optionally saves) the answer.
fn client(args: &[String], at: usize) -> i32 {
    let mut out = None;
    let mut words = Vec::new();
    let mut it = args[at + 1..].iter();
    while let Some(a) = it.next() {
        if a == "--out" { out = it.next().cloned(); } else { words.push(a.clone()); }
    }
    #[cfg(windows)]
    unsafe { windows_sys::Win32::System::Console::AttachConsole(windows_sys::Win32::System::Console::ATTACH_PARENT_PROCESS); }
    let (text, code) = match ipc::request(&words.join(" ")) {
        Ok(r) => (r, 0),
        Err(e) => (format!("{{\"ok\":false,\"error\":\"Panelin5K is not running ({e})\"}}"), 1),
    };
    if let Some(p) = out { let _ = std::fs::write(p, &text); }
    println!("{text}");
    code
}
