// SPDX-License-Identifier: GPL-3.0-only
use panelin5k_sender::audio::{self, AudioMode, AudioSetup, AudioStats};
use panelin5k_sender::files;
use panelin5k_sender::link::{self, Hello, Sas, Store, Target};
use panelin5k_sender::planner::PlannerConfig;
use panelin5k_sender::stream::{self, pct, StreamOpts};
use panelin5k_sender::ctl::{self, Ctl};
use panelin5k_sender::{capture, discover, vdisplay, Res};
use panelin5k_protocol::control::Control;
use serde_json::json;
use std::io::IsTerminal;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::Duration;

const USAGE: &str = "usage: panelin5k-send [options]     |     panelin5k-send ctl COMMAND (status, subscribe, connect, disconnect, pair, brightness, volume, peers, forget, quit, help)
Extends this Hyprland desktop onto an Panelin5K receiver (an iMac) over Thunderbolt.

  (no --addr)          find the receiver with mDNS on the Thunderbolt interface(s)
  --addr A             receiver address instead: fe80::1%thunderbolt0, 10.0.0.2, ...
  --iface IF           interface to browse / scope / bind (default: thunderbolt*)
  --any-iface          development: browse every interface (receiver on a LAN)
  --list               list receivers and exit
  --pair               pair again (prints nothing: type the digits the receiver shows)
  --sas DIGITS         the digits, non-interactively
  --forget ID|all      delete stored pairing keys and exit (--peers lists them)
  --receiver ID|NAME   connect only to the receiver with this id or (part of its) name; use one instance per iMac to drive several
  --instance NAME      name this sender instance: own control socket (`PANELIN5K_INSTANCE=NAME panelin5k-send ctl ...`), virtual
                       output PANELIN5K-NAME and audio sink panelin5k-NAME (systemd: panelin5k-sender@NAME.service)
  --name NAME          this sender's name on the receiver (default: hostname)
  --display NAME       name of the virtual output (default PANELIN5K)
  --scale S            its Hyprland scale (default 2)
  --position P         its position for the monitor rule (default auto-right)
  --keep-display       leave the virtual output in place at exit
  --no-blur            turn Hyprland's blur off while streaming (it costs the compositor frame time at 5K)
  --output NAME        capture an existing output instead of creating one (must match the receiver's size)
  --list-outputs       list the compositor's outputs and exit
  --no-cursor          do not draw the cursor into frames
  --audio sink|monitor|off   sink (default): an \"Panelin5K\" output becomes the default while streaming;
                       monitor: copy what the current output plays; off: no audio
  --secs N             stop after N seconds (default: run until Ctrl-C, reconnecting after a disconnect)
  --once               one session only: exit when it ends or fails
  --pair-prompt CMD    without a terminal: command that asks for the pairing code (default: a floating Omarchy
                       terminal running `panelin5k-send ctl pair`; '' = only a notification)
  --stripes N          max video stripes offered (default 4)
  --pace-lead MS       pace to the receiver's vblank: one frame per refresh, applied MS (7 is the usual) before it. Off by default:
                       at 60 fps it added about 8 ms of latency (README, latency breakdown)
  --no-pacing          send every capture as soon as possible (flow control only; the default)
  --bgra-budget MB     max BGRA MB per frame before NV12 (default 4)
  --stall-timeout S    give up after S s without a frame applied (default 3; development: longer for Wi-Fi)
  --control-port P  --video-port P  --audio-port P
  --files-only         no display: pair and exchange files only (the drop folder)
  --no-files           no file exchange (drop folder)
  --files-root DIR     the drop folder (default ~/Desktop/Panelin5K Drop, XDG_DESKTOP_DIR honoured)
  --debug              debug mode (or PANELIN5K_DEBUG=1): panels also show latency in ms, and the measurements go to
                       ~/.local/state/panelin5k/sender-debug.log (send that file when reporting a problem)
  --quiet";

static STOP: AtomicBool = AtomicBool::new(false);
extern "C" fn on_signal(_: libc::c_int) { STOP.store(true, Ordering::SeqCst); }

struct Args {
    addr: Option<String>, iface: Option<String>, any_iface: bool, list: bool, pair: bool, sas: Option<String>,
    forget: Option<String>, peers: bool, name: String, display: String, scale: f64, position: String, keep_display: bool, no_blur: bool,
    output: Option<String>, list_outputs: bool, cursor: bool, audio: AudioMode, secs: f64, stripes: u32, bgra_budget_mb: f64, stall_timeout_s: f64,
    ports: (u16, u16, u16), quiet: bool, once: bool, pace_lead_ms: Option<f64>, pair_prompt: Option<String>,
    receiver: Option<String>, instance: Option<String>, files: bool, files_root: Option<std::path::PathBuf>, files_only: bool,
}

fn parse() -> Args {
    let host = std::fs::read_to_string("/etc/hostname").map(|s| s.trim().to_string()).unwrap_or_else(|_| "Linux".into());
    let mut a = Args { addr: None, iface: None, any_iface: false, list: false, pair: false, sas: None, forget: None, peers: false,
        name: host, display: "PANELIN5K".into(), scale: 2.0, position: "auto-right".into(), keep_display: false, no_blur: false, output: None,
        list_outputs: false, cursor: true, audio: AudioMode::Sink, secs: 0.0, stripes: 4, bgra_budget_mb: 4.0, stall_timeout_s: 3.0, ports: (47800, 47801, 47802), quiet: false, once: false, pace_lead_ms: None, pair_prompt: None, receiver: None, instance: None,
        files: true, files_root: None, files_only: false };
    let mut it = std::env::args().skip(1);
    macro_rules! val { ($f:expr) => { it.next().unwrap_or_else(|| { eprintln!("{} needs a value\n{USAGE}", $f); std::process::exit(2) }) } }
    macro_rules! num { ($f:expr) => { val!($f).parse().unwrap_or_else(|_| { eprintln!("{}: not a number", $f); std::process::exit(2) }) } }
    while let Some(f) = it.next() {
        match f.as_str() {
            "--addr" => a.addr = Some(val!(f)),
            "--iface" => a.iface = Some(val!(f)),
            "--any-iface" => a.any_iface = true,
            "--list" => a.list = true,
            "--pair" => a.pair = true,
            "--sas" => a.sas = Some(val!(f)),
            "--forget" => a.forget = Some(val!(f)),
            "--peers" => a.peers = true,
            "--receiver" => a.receiver = Some(val!(f)),
            "--instance" => a.instance = Some(val!(f)),
            "--name" => a.name = val!(f),
            "--display" => a.display = val!(f),
            "--scale" => a.scale = num!(f),
            "--position" => a.position = val!(f),
            "--keep-display" => a.keep_display = true,
            "--no-blur" => a.no_blur = true,
            "--output" => a.output = Some(val!(f)),
            "--list-outputs" => a.list_outputs = true,
            "--no-cursor" => a.cursor = false,
            "--audio" => a.audio = match val!(f).as_str() { "sink" => AudioMode::Sink, "monitor" => AudioMode::Monitor, "off" => AudioMode::Off,
                o => { eprintln!("unknown audio mode {o}"); std::process::exit(2) } },
            "--secs" => a.secs = num!(f),
            "--stripes" => a.stripes = num!(f),
            "--bgra-budget" => a.bgra_budget_mb = num!(f),
            "--stall-timeout" => a.stall_timeout_s = num!(f),
            "--control-port" => a.ports.0 = num!(f),
            "--video-port" => a.ports.1 = num!(f),
            "--audio-port" => a.ports.2 = num!(f),
            "--quiet" => a.quiet = true,
            "--debug" => std::env::set_var("PANELIN5K_DEBUG", "1"),
            "--once" => a.once = true,
            "--pace-lead" => a.pace_lead_ms = Some(num!(f)),
            "--no-pacing" => a.pace_lead_ms = None,
            "--pair-prompt" => a.pair_prompt = Some(val!(f)),
            "--no-files" => a.files = false,
            "--files-root" => a.files_root = Some(val!(f).into()),
            "--files-only" => a.files_only = true,
            "-h" | "--help" => { println!("{USAGE}"); std::process::exit(0) }
            o => { eprintln!("unknown option {o}\n{USAGE}"); std::process::exit(2) }
        }
    }
    if let Some(i) = &a.instance {
        std::env::set_var("PANELIN5K_INSTANCE", i);
        if a.display == "PANELIN5K" { a.display = format!("PANELIN5K-{i}"); }
    } else if let Ok(i) = std::env::var("PANELIN5K_INSTANCE") {
        if !i.is_empty() && a.display == "PANELIN5K" { a.display = format!("PANELIN5K-{i}"); }
    }
    a
}

fn find(a: &Args) -> Res<(Target, Option<discover::Found>)> {
    if let Some(addr) = &a.addr {
        return Ok((Target { host: addr.clone(), iface: a.iface.clone(), control_port: a.ports.0, video_port: a.ports.1, audio_port: a.ports.2 }, None));
    }
    let ifaces: Vec<Option<String>> = if a.any_iface { vec![None] } else if let Some(i) = &a.iface { vec![Some(i.clone())] } else {
        let v = discover::thunderbolt_ifaces();
        if v.is_empty() { return Err("no Thunderbolt network interface is up: connect the cable (or pass --addr / --any-iface)".into()); }
        v.into_iter().map(Some).collect()
    };
    let mut all = Vec::new();
    for i in &ifaces { all.extend(discover::browse(i.as_deref(), Duration::from_secs(3))?.into_iter().map(|f| (i.clone(), f))); }
    if a.list {
        for (i, f) in &all { println!("{}  {}  {}x{}  {}{}  via {}", f.id, f.name, f.w, f.h, f.host, if f.busy { "  (busy)" } else { "" }, i.as_deref().unwrap_or("any")); }
        if all.is_empty() { println!("no receivers found"); }
        std::process::exit(0);
    }
    if let Some(w) = &a.receiver {
        let w = w.to_lowercase();
        all.retain(|(_, f)| f.id.to_lowercase() == w || f.name.to_lowercase().contains(&w));
    }
    let (iface, f) = all.into_iter().min_by_key(|(_, f)| f.busy).ok_or("no receiver found (is it running and the cable connected?)")?;
    Ok((Target { host: f.host.clone(), iface, control_port: f.control_port, video_port: f.video_port, audio_port: f.audio_port }, Some(f)))
}

fn run(a: Args) -> Res<()> {
    vdisplay::adopt_session_env();
    let mut store = Store::open(&Store::default_dir())?;
    if a.peers { for (id, n) in store.peers() { println!("{id}  {n}"); } return Ok(()); }
    if let Some(id) = &a.forget {
        let ids: Vec<String> = if id == "all" { store.peers().into_iter().map(|p| p.0).collect() } else { vec![id.clone()] };
        for i in ids { println!("{} {i}", if store.forget(&i)? { "forgot" } else { "not paired:" }); }
        return Ok(());
    }
    if a.list_outputs { for n in capture::output_names()? { println!("{n}"); } return Ok(()); }

    // The control socket (bar widget, menu, `panelin5k-send ctl`). Ctrl-C, SIGTERM and `ctl quit` all stop.
    let ctl = Ctl::new(Store::default_dir());
    // What the panels show for file exchange: the drop folder and whether it is on. `locked`: --no-files.
    ctl.update(json!({ "files": {
        "on": a.files && panelin5k_sender::ctl::files_setting(&ctl.store_dir),
        "drop_folder": files_root(&a, &ctl).map(|p| p.display().to_string()),
        "locked": !a.files, "folder_locked": a.files_root.is_some() } }));
    ctl.serve()?;
    ctl.update(json!({ "name": a.name, "audio": format!("{:?}", a.audio).to_lowercase(), "pid": std::process::id() }));
    let stop = Arc::new(AtomicBool::new(false));
    let (s2, c2) = (stop.clone(), ctl.clone());
    std::thread::spawn(move || loop {
        if STOP.load(Ordering::SeqCst) || c2.quit.load(Ordering::SeqCst) {
            s2.store(true, Ordering::SeqCst);
            c2.quit.store(true, Ordering::SeqCst);
            return;
        }
        std::thread::sleep(Duration::from_millis(50));
    });
    let interactive = std::io::stdin().is_terminal();

    // Run sessions until stopped. After a disconnect (receiver restarted, cable unplugged): clean up, wait,
    // find the receiver again, reconnect. A receiver `bye`, a pairing problem or `sending off` need the user:
    // interactively the run ends; as a service, sending turns off until `panelin5k-send ctl connect`.
    let mut first = true;
    let mut last_err = String::new();
    let mut attempt = 0usize;
    loop {
        if stop.load(Ordering::SeqCst) { return Ok(()); }
        if !ctl.enabled.load(Ordering::SeqCst) {
            ctl.update(json!({ "state": "off", "sending": false }));
            std::thread::sleep(Duration::from_millis(200));
            continue;
        }
        let r = session(&a, &mut store, first, &stop, &ctl, interactive);
        first = false;
        if stop.load(Ordering::SeqCst) { return Ok(()); }
        let off = |why: &str| { ctl.enabled.store(false, Ordering::SeqCst); ctl.update(json!({ "state": "off", "sending": false, "detail": why })); };
        match r {
            Ok(true) if interactive => { eprintln!("The receiver ended the session on purpose; not reconnecting. Run panelin5k-send again to reconnect."); return Ok(()); }
            Ok(true) => { eprintln!("the receiver ended the session; sending is off until `panelin5k-send ctl connect`"); off("the receiver ended the session"); }
            Ok(false) if a.once || a.secs > 0.0 => return Ok(()),
            Ok(false) => { if ctl.enabled.load(Ordering::SeqCst) { eprintln!("session ended; reconnecting"); } last_err.clear(); attempt = 0; }
            Err(e) => {
                let m = e.to_string();
                let env = ["no ext-image", "no Wayland", "hyprctl"].iter().any(|k| m.contains(k));
                let user = ["pairing cancelled", "does not match", "MAC mismatch", "speaks protocol", "run with --pair", "no code typed"].iter().any(|k| m.contains(k));
                if env || a.once || (user && interactive) { return Err(e); }
                if user { eprintln!("{m}; sending is off"); off(&m); continue; }
                if m != last_err { eprintln!("{m}; retrying (Ctrl-C to stop)"); last_err = m.clone(); }
                ctl.update(json!({ "state": "searching", "detail": m }));
            }
        }
        // Backoff per PROTOCOL.md §8: 0.25 s, 0.5 s, 1 s, then 2 s.
        let ms = [250u64, 500, 1000].get(attempt).copied().unwrap_or(2000);
        attempt += 1;
        for _ in 0..ms / 50 { if stop.load(Ordering::SeqCst) { return Ok(()); } std::thread::sleep(Duration::from_millis(50)); }
    }
}

/// The command the daemon runs to ask for the pairing code (`--pair-prompt`, default: a floating Omarchy terminal).
fn pair_prompt(a: &Args) -> Option<String> {
    if let Some(p) = &a.pair_prompt { return if p.is_empty() { None } else { Some(p.clone()) }; }
    let exe = std::env::current_exe().ok()?.display().to_string();
    let launcher = "omarchy-launch-floating-terminal-with-presentation";
    std::process::Command::new("sh").args(["-c", &format!("command -v {launcher}")]).output().ok()
        .filter(|o| o.status.success())
        .map(|_| format!("{launcher} '{exe} ctl pair'"))
}

/// Ok(true): the receiver ended the session on purpose.
fn session(a: &Args, store: &mut Store, first: bool, stop: &Arc<AtomicBool>, ctl: &Arc<Ctl>, interactive: bool) -> Res<bool> {
    ctl.update(json!({ "state": "searching", "receiver": null, "display": null, "output": null }));
    let (target, found) = find(a)?;
    if let Some(f) = &found { eprintln!("receiver {} at {}", f.name, f.host); }
    ctl.update(json!({ "state": "connecting", "detail": null, "iface": target.iface,
        "receiver": found.as_ref().map(|f| json!({ "id": f.id, "name": f.name })) }));
    let sas = match &a.sas {
        Some(s) => Sas::Fixed(s.clone()),
        None if interactive => Sas::Prompt,
        None => {
            let (c, prompt) = (ctl.clone(), pair_prompt(a));
            Sas::Check(Box::new(move |mine, receiver| {
                let typed = c.wait_pair_code(receiver, prompt.as_deref(), Duration::from_secs(120));
                c.update(json!({ "state": "connecting" }));
                typed.as_deref() == Some(mine)
            }))
        }
    };
    // File exchange: the flag allows it, the panel's switch (settings.json) turns it on or off per connection.
    let files_on = (a.files && panelin5k_sender::ctl::files_setting(&ctl.store_dir)) || a.files_only;
    let hello = Hello { name: a.name.clone(), max_stripes: a.stripes, pair: a.pair && first, sas, files: files_on };
    let authed = link::handshake(&target, &hello, store)?;
    if a.files_only { return files_only_session(a, authed, target.iface.clone(), ctl); }
    let d = &authed.display;
    eprintln!("connected to {} ({}x{}@{}), {} stripes, max_inflight {}", authed.receiver_name, d.w, d.h, d.hz, authed.stripes, authed.max_inflight);
    ctl.update(json!({ "receiver": { "id": authed.receiver_id, "name": authed.receiver_name }, "display": { "w": d.w, "h": d.h, "hz": d.hz } }));

    // The virtual display, then capture. Nothing may be sent on the control connection before `start`
    // (linux/receiver drops the session otherwise; it waits up to 10 s for it), so this must be quick.
    let (output, headless) = match &a.output {
        Some(o) => (o.clone(), None),
        None => {
            let hl = vdisplay::Headless::create(&a.display, d.w, d.h, d.hz.max(1), a.scale, &a.position)?;
            (a.display.clone(), Some(hl))
        }
    };
    let _blur = if a.no_blur {
        match vdisplay::BlurGuard::disable() {
            Ok(Some(g)) => { eprintln!("blur is off while streaming"); Some(g) }
            Ok(None) => { eprintln!("blur was already off"); None }
            Err(e) => { eprintln!("cannot turn blur off: {e}"); None }
        }
    } else { None };
    let cap = capture::spawn(&output, a.cursor, 4)?;
    eprintln!("capture: {} buffers, {}", 4, if cap.xtiled { "dma-buf, X-tiled (GPU blit)" } else if cap.dmabuf { "dma-buf, linear" } else { "shared memory (the compositor reads the frame back)" });
    // Declared after `headless`, so on every early return it is dropped first: capture stops before the
    // output is removed (Hyprland crashes on a capture request for a removed output).
    let capture_stop = cap.stopper.clone();
    eprintln!("capturing {} at {}x{}{}", output, cap.w, cap.h, if cap.swap_rb { " (RGBX)" } else { "" });
    ctl.update(json!({ "output": output }));

    let (audio_setup, audio_args) = if a.audio == AudioMode::Off { (None, vec![]) } else {
        match AudioSetup::new(a.audio) {
            Ok((s, args)) => (Some(s), args),
            Err(e) => { eprintln!("audio disabled: {e}"); (None, vec![]) }
        }
    };
    // Kept out of `authed` before `link::start` consumes it: the files side needs the session's credentials.
    let fcreds = (authed.ctl_addr, authed.session_id, authed.key, authed.receiver_name.clone());
    let mut sess = link::start(authed, &target, audio_setup.is_some())?;
    // File exchange runs while the session is up; start it right away.
    let files_side = if files_on {
        match files::start(files_root(a, ctl), target.iface.clone(), fcreds.0, fcreds.1, fcreds.2, &fcreds.3, a.quiet, Some(ctl.store_dir.join("files-exchanged"))) {
            Ok(s) => Some(s),
            Err(e) => { eprintln!("{e}"); None }
        }
    } else { None };
    panelin5k_sender::latency::log_environment(&sess.receiver_name, &format!("output {output}, scale {}, stripes {}, pace lead {:?} ms", a.scale, a.stripes, a.pace_lead_ms));
    let stop_audio = Arc::new(AtomicBool::new(false));
    let astats = Arc::new(AudioStats { packets: 0.into(), bytes: 0.into() });
    let mut child = match sess.audio.take() {
        Some(s) => match audio::start(s, audio_args, stop_audio.clone(), astats.clone()) {
            Ok(c) => Some(c),
            Err(e) => { eprintln!("audio disabled: {e}"); None }
        },
        None => None,
    };

    let opts = StreamOpts { secs: a.secs, quiet: a.quiet, refine_quiet_ms: 50,
        planner: PlannerConfig { bgra_budget_bytes: (a.bgra_budget_mb * 1048576.0) as usize, ..Default::default() }, stop: stop.clone(),
        pace_lead_ms: a.pace_lead_ms, ctl: Some(ctl.clone()), scale: a.scale, stall_timeout_s: a.stall_timeout_s };
    ctl.update(json!({ "state": "connected", "detail": null }));
    let _ = std::process::Command::new("notify-send").args(["-a", "Panelin5K", "-i", "video-display", "-t", "4000",
        "Panelin5K", &format!("Connected to {}. Move windows onto the {} display.", sess.receiver_name, output)]).spawn();
    let r = stream::run(sess, cap, &opts);
    if let Some(s) = &files_side { s.stop(); }

    stop_audio.store(true, Ordering::SeqCst);
    if let Some(c) = child.as_mut() { let _ = c.kill(); let _ = c.wait(); }
    drop(audio_setup);
    capture_stop.shutdown(); // before the output goes away
    if let Some(hl) = headless { if a.keep_display { hl.keep() } }
    if let Err(e) = &r { eprintln!("session ended: {e}"); }
    let r = r?;
    println!("--- {:.1}s, {}: captured {} (merged {}), sent {} (bgra {} nv12 {} full {} refine {}), applied {} presented {}, {:.2} Gbit/s, stalls {}, full requests {}",
        r.secs, r.end, r.captured, r.merged, r.sent, r.bgra, r.nv12, r.full, r.refine, r.applied, r.presented, r.bytes as f64 * 8.0 / r.secs.max(0.001) / 1e9, r.flow_stalls, r.full_requests);
    println!("    capture->present ms p50 {:.1} p95 {:.1} p99 {:.1} | encode ms p50 {:.1} p95 {:.1} | rtt {:.2} ms | audio packets {}",
        pct(&r.e2e_ms, 0.5), pct(&r.e2e_ms, 0.95), pct(&r.e2e_ms, 0.99), pct(&r.encode_ms, 0.5), pct(&r.encode_ms, 0.95),
        r.min_rtt_ns.unwrap_or(0) as f64 / 1e6, astats.packets.load(Ordering::Relaxed));
    Ok(r.end.starts_with("receiver said bye"))
}

/// A file-exchange-only session: no display, no capture — the
/// control connection stays alive (pings, §8) while the drop folders
/// exchange files, until the receiver says bye, --secs elapse or Ctrl-C.
/// Returns Ok(true) when the receiver ended the session on purpose.
/// The drop folder: `--files-root`, else the one chosen in a panel, else the desktop default.
fn files_root(a: &Args, ctl: &Ctl) -> Option<std::path::PathBuf> {
    a.files_root.clone().or_else(|| panelin5k_sender::ctl::files_root_setting(&ctl.store_dir)).or_else(files::default_root)
}

fn files_only_session(a: &Args, authed: link::Authed, iface: Option<String>, ctl: &Arc<Ctl>) -> Res<bool> {
    let link::Authed { mut control, ctl_addr, session_id, key, receiver_name, receiver_id, .. } = authed;
    ctl.update(json!({ "state": "connected", "detail": null, "receiver": { "id": receiver_id, "name": receiver_name }, "display": null, "output": null }));
    let side = files::start(files_root(a, ctl), iface, ctl_addr, session_id, key, &receiver_name, a.quiet, Some(ctl.store_dir.join("files-exchanged")))
        .map_err(|e| -> Box<dyn std::error::Error + Send + Sync> { e.into() })?;
    if !side.listener_up() { eprintln!("files: cannot receive here (the files port is taken); sending still works"); }
    eprintln!("file exchange with {} (drop folder {})", receiver_name, side.root().display());
    // The control connection is read on a thread; the main loop stays responsive to Ctrl-C.
    let (etx, erx) = std::sync::mpsc::channel::<Result<Control, String>>();
    let mut reader = control.try_clone()?;
    std::thread::spawn(move || loop {
        match link::recv(&mut reader) {
            Ok(m) => { if etx.send(Ok(m)).is_err() { return; } }
            Err(e) => { let _ = etx.send(Err(e.to_string())); return; }
        }
    });
    let start = std::time::Instant::now();
    let end = if a.secs > 0.0 { Some(start + Duration::from_secs_f64(a.secs)) } else { None };
    let mut receiver_bye = false;
    let mut last_ping = std::time::Instant::now() - Duration::from_secs(1);
    loop {
        if STOP.load(Ordering::SeqCst) || ctl.quit.load(Ordering::SeqCst) { break; }
        // The receiver drops a session after 3 s without traffic (§8): a ping every second keeps it alive.
        if last_ping.elapsed() >= Duration::from_secs(1) {
            if let Err(e) = link::send(&mut control, &Control::Ping { t1: link::now_ns() }) { side.stop(); return Err(format!("control connection closed: {e}").into()); }
            last_ping = std::time::Instant::now();
        }
        match erx.try_recv() {
            Ok(Ok(Control::Bye { reason })) => { eprintln!("receiver said bye: {reason}"); receiver_bye = true; break; }
            Ok(Ok(Control::Ping { .. })) => {} // the receiver keeps the connection alive
            Ok(Ok(_)) => {}
            Ok(Err(why)) => { side.stop(); return Err(format!("control connection closed: {why}").into()); }
            Err(std::sync::mpsc::TryRecvError::Disconnected) => { side.stop(); return Err("control connection closed".into()); }
            Err(std::sync::mpsc::TryRecvError::Empty) => {}
        }
        if end.is_some_and(|e| std::time::Instant::now() >= e) { break; }
        std::thread::sleep(Duration::from_millis(100));
    }
    let _ = link::send(&mut control, &Control::Bye { reason: "done".into() });
    side.stop();
    Ok(receiver_bye)
}

fn main() {
    unsafe {
        libc::signal(libc::SIGINT, on_signal as *const () as libc::sighandler_t);
        libc::signal(libc::SIGTERM, on_signal as *const () as libc::sighandler_t);
        libc::signal(libc::SIGHUP, on_signal as *const () as libc::sighandler_t);
    }
    let argv: Vec<String> = std::env::args().skip(1).collect();
    if argv.first().map(String::as_str) == Some("ctl") {
        vdisplay::adopt_session_env();
        std::process::exit(ctl::client_main(&argv[1..]));
    }
    if let Err(e) = run(parse()) { eprintln!("panelin5k-send: {e}"); std::process::exit(1); }
}
