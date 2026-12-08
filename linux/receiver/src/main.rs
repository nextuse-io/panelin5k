// SPDX-License-Identifier: GPL-3.0-only
use panelin5k_receiver::backend::{Backend, SimBackend};
use panelin5k_receiver::ui::{ConsoleUi, Ui};
use panelin5k_receiver::{server::Receiver, Config, Listen};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;

const USAGE: &str = "usage: panelin5k-receiver [options]
  --name N            display name for mDNS and pairing (default \"iMac 5K\")
  --state-dir DIR     identity and paired senders (default ~/.config/panelin5k)
  --listen ADDR       development only: listen on this one address instead of the Thunderbolt interfaces
  --ports C,V,A       control,video,audio ports (default 47800,47801,47802; 0 = pick free, with --listen)
  --stripes N         video stripes to request (default 2)
  --no-mdns           do not advertise
  --backend B         gl | sim | auto (default auto: gl when WAYLAND_DISPLAY is set, else sim)
                      gl: fullscreen Wayland/EGL renderer on the 5K output
                      sim: validate frames and simulate a 60 Hz vblank, no display
  --no-audio          do not play the audio channel (it is still received and counted)
  --audio-buffer T,M  audio jitter buffer: start at T ms queued, drop the oldest above M ms (default 12,80)
  --no-controls       ignore set_brightness/set_volume and do not report brightness/volume
  --no-files          no file exchange (drop folder)
  --files-root DIR    the drop folder (default ~/Desktop/Panelin5K Drop, XDG_DESKTOP_DIR honoured)
  --files-port P      files channel listener port (default 47803; 0 picks a free one)
  --backlight DEV     /sys/class/backlight device (default acpi_video0, else the first)
  --overlay           gl: start with the stats overlay shown (debugging; it is off by default and toggled from
                      the control panels, `panelin5k-ctl overlay toggle`, the O key or the F1 control strip)
  --control-socket P  control socket for panelin5k-ctl and the panels (default $PANELIN5K_SOCK, else
                      $XDG_RUNTIME_DIR/panelin5k.sock)
  --no-control-socket do not open the control socket
  --dump-canvas SEQ:PATH[:X,Y,W,H]
                      gl debug: write the canvas (or a crop) as PNG after frame SEQ of each session is applied
  --log-file PATH     also append the log to PATH (parent directories are created), e.g.
                      ~/.local/state/panelin5k/receiver.log; stderr keeps logging too
  --dump-screens PREFIX
                      gl debug: write PREFIX-idle/-sas/-session.png (window, 1/4 scale) the first time each shows
RUST_LOG=info (or debug) shows session logs; the gl backend logs a render summary per session.";

static STOP: AtomicBool = AtomicBool::new(false);
extern "C" fn on_sig(_: libc::c_int) { STOP.store(true, Ordering::SeqCst); }

/// Log sink for `--log-file`: every record goes to stderr and is appended to the file.
struct Tee(std::fs::File);
impl std::io::Write for Tee {
    fn write(&mut self, b: &[u8]) -> std::io::Result<usize> { let _ = std::io::stderr().write_all(b); self.0.write_all(b)?; Ok(b.len()) }
    fn flush(&mut self) -> std::io::Result<()> { let _ = std::io::stderr().flush(); self.0.flush() }
}

fn expand_home(p: &str) -> std::path::PathBuf {
    match p.strip_prefix("~/") { Some(rest) => std::path::PathBuf::from(std::env::var("HOME").unwrap_or_default()).join(rest), None => p.into() }
}

fn init_log(file: Option<&str>) {
    let mut b = env_logger::Builder::from_env(env_logger::Env::default().default_filter_or("info"));
    if let Some(p) = file {
        let p = expand_home(p);
        if let Some(d) = p.parent() { let _ = std::fs::create_dir_all(d); }
        match std::fs::OpenOptions::new().create(true).append(true).open(&p) {
            Ok(f) => { b.target(env_logger::Target::Pipe(Box::new(Tee(f)))); }
            Err(e) => eprintln!("panelin5k-receiver: cannot open log file {}: {e} (logging to stderr only)", p.display()),
        }
    }
    b.init();
}

fn main() {
    // The logger must exist before anything logs, so pick --log-file out first.
    let args: Vec<String> = std::env::args().collect();
    init_log(args.iter().position(|a| a == "--log-file").and_then(|i| args.get(i + 1)).map(String::as_str));
    log::info!("panelin5k-receiver {} starting (pid {})", env!("CARGO_PKG_VERSION"), std::process::id());
    let mut cfg = Config::default();
    cfg.control_socket = panelin5k_receiver::default_control_socket();
    let mut backend = String::from("auto");
    let (mut overlay, mut dump, mut dump_screens): (bool, Option<String>, Option<String>) = (false, None, None);
    let mut a = std::env::args().skip(1);
    while let Some(f) = a.next() {
        let mut v = || a.next().unwrap_or_else(|| { eprintln!("{f} needs a value\n{USAGE}"); std::process::exit(2) });
        match f.as_str() {
            "--name" => cfg.name = v(),
            "--state-dir" => cfg.state_dir = v().into(),
            "--listen" => cfg.listen = Listen::Addr(v().parse().expect("--listen needs an IP address")),
            "--ports" => { let p: Vec<u16> = v().split(',').map(|x| x.parse().expect("port")).collect(); cfg.ports = (p[0], p[1], p[2]); }
            "--stripes" => cfg.stripes = v().parse().expect("stripes"),
            "--no-mdns" => cfg.mdns = false,
            "--backend" => backend = v(),
            "--overlay" => overlay = true,
            "--no-audio" => cfg.audio = false,
            "--audio-buffer" => { let p: Vec<u32> = v().split(',').map(|x| x.parse().expect("--audio-buffer T,M")).collect(); cfg.audio_target_ms = p[0]; cfg.audio_max_ms = *p.get(1).unwrap_or(&80); }
            "--no-controls" => cfg.controls = false,
            "--no-files" => cfg.files = false,
            "--files-root" => cfg.files_root = Some(expand_home(&v())),
            "--files-port" => cfg.files_port = v().parse().unwrap_or_else(|_| { eprintln!("bad --files-port\n{USAGE}"); std::process::exit(2) }),
            "--backlight" => cfg.backlight = Some(v()),
            "--dump-canvas" => dump = Some(v()),
            "--dump-screens" => dump_screens = Some(v()),
            "--log-file" => cfg.log_file = Some(expand_home(&v())), // opened by init_log
            "--control-socket" => cfg.control_socket = Some(v().into()),
            "--no-control-socket" => cfg.control_socket = None,
            "-h" | "--help" => { println!("{USAGE}"); return; }
            o => { eprintln!("unknown option {o}\n{USAGE}"); std::process::exit(2) }
        }
    }
    unsafe { libc::signal(libc::SIGINT, on_sig as *const () as usize); libc::signal(libc::SIGTERM, on_sig as *const () as usize); }
    panelin5k_receiver::migrate_legacy_state(&cfg.state_dir);
    cfg.panel.set_overlay(overlay);
    let (ui, be, renderer) = make_backend(&mut cfg, &backend, dump, dump_screens);
    let panel = cfg.panel.clone();
    let rx = match Receiver::start(cfg, ui, be) {
        Ok(r) => r,
        Err(e) => { eprintln!("panelin5k-receiver: {e}"); std::process::exit(1); }
    };
    log::info!("receiver up (control port {})", rx.ports.0);
    while !STOP.load(Ordering::SeqCst) && !panel.quit_requested() { std::thread::sleep(std::time::Duration::from_millis(200)); }
    log::info!("shutting down");
    rx.shutdown();
    if let Some(r) = renderer { r() }
}

type Shutdown = Box<dyn FnOnce()>;

fn sim(why: &str) -> (Arc<dyn Ui>, Arc<dyn Backend>, Option<Shutdown>) {
    log::info!("backend: sim ({why})");
    (Arc::new(ConsoleUi), Arc::new(SimBackend), None)
}

#[cfg(feature = "gl")]
fn make_backend(cfg: &mut Config, which: &str, dump: Option<String>, dump_screens: Option<String>) -> (Arc<dyn Ui>, Arc<dyn Backend>, Option<Shutdown>) {
    use panelin5k_receiver::render::{Dump, GlBackend, GlUi, Options, Renderer};
    let want_gl = match which {
        "gl" => true,
        "sim" => return sim("--backend sim"),
        "auto" => std::env::var_os("WAYLAND_DISPLAY").is_some(),
        o => { eprintln!("unknown backend {o}\n{USAGE}"); std::process::exit(2) }
    };
    if !want_gl { return sim("no WAYLAND_DISPLAY"); }
    let dump = dump.map(|s| {
        let p: Vec<&str> = s.splitn(3, ':').collect();
        let bad = || -> ! { eprintln!("--dump-canvas wants SEQ:PATH[:X,Y,W,H]"); std::process::exit(2) };
        if p.len() < 2 { bad() }
        let crop = match p.get(2) {
            Some(c) => { let v: Vec<i32> = c.split(',').map(|x| x.parse().unwrap_or_else(|_| bad())).collect(); if v.len() != 4 { bad() } (v[0], v[1], v[2], v[3]) }
            None => (0, 0, cfg.canvas.0 as i32, cfg.canvas.1 as i32),
        };
        Dump { seq: p[0].parse().unwrap_or_else(|_| bad()), path: p[1].into(), crop }
    });
    let opts = Options { name: cfg.name.clone(), canvas: cfg.canvas, panel: cfg.panel.clone(), dump, dump_screens: dump_screens.map(Into::into) };
    match Renderer::start(opts) {
        Ok(r) => {
            log::info!("backend: gl");
            cfg.display_backend = "gl".into();
            let r2 = r.clone();
            (Arc::new(GlUi(r.clone())), Arc::new(GlBackend(r)), Some(Box::new(move || r2.shutdown())))
        }
        Err(e) if which == "auto" => { log::warn!("GL renderer unavailable: {e}"); sim("GL renderer failed") }
        Err(e) => { eprintln!("panelin5k-receiver: GL renderer: {e}"); std::process::exit(1) }
    }
}

#[cfg(not(feature = "gl"))]
fn make_backend(_: &mut Config, which: &str, _: Option<String>, _: Option<String>) -> (Arc<dyn Ui>, Arc<dyn Backend>, Option<Shutdown>) {
    if which == "gl" { eprintln!("built without the `gl` feature"); std::process::exit(2); }
    sim("built without the `gl` feature")
}
