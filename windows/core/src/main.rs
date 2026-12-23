// SPDX-License-Identifier: GPL-3.0-only
//! `panelin5k-send.exe`: headless Windows sender CLI: discovery, pairing,
//! auth, the virtual display, capture and a streaming session (the shared frame loop).
use panelin5k_windows::link::{self, Hello, Sas, Store, Target};
use panelin5k_windows::ctl::Ctl;
use panelin5k_windows::session::{self, bring_up, our_output, SessionOpts};
use panelin5k_windows::stream;
use panelin5k_windows::topology::{self, Layout};
use panelin5k_windows::vdisplay::DisplaySpec;
use panelin5k_windows::{capture, discover, Res};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

const USAGE: &str = "usage: panelin5k-send [options]
Windows sender for a Panelin5K receiver (an iMac) over Thunderbolt/USB4.

  (no --addr)          find the receiver with mDNS on the Thunderbolt/USB4 adapter(s)
  --addr A             receiver address instead: fe80::1%\"Ethernet 3\" (write it as fe80::1%Ethernet 3), 10.0.0.2, ...
  --iface IF           adapter (friendly name or index) to browse / scope (default: Thunderbolt/USB4 adapters)
  --any-iface          development: browse every adapter (receiver on a LAN)
  --list               list receivers and exit
  --adapters           list network adapters and exit
  --list-outputs       list the screens that can be captured and exit
  --display-paths      diagnosis: list the display paths Windows reports (monitors, adapters, positions) and exit
  --virtual-display [WxH@HZ]
                       driver test: create the Panelin5K virtual display (default 5120x2880@60, 218 ppi), arrange
                       it (--extend), list the screens, hold it until Ctrl-C or --secs, then remove it
  --extend | --mirror | --keep-layout
                       where the virtual display goes: a screen of its own (default), a copy of the main screen,
                       or whatever Windows picks (it may duplicate). Same as Win+P, which still works afterwards
  --output N|NAME      send an existing screen instead: index from --list-outputs or part of its name
                       (default: a Panelin5K virtual display with the receiver's size, created for the session and
                       removed after it; creating it needs an elevated shell for now)
  --no-virtual-display send the existing screen that is exactly the receiver's size
  --no-gpu-diff        use only DXGI's dirty rectangles (default: exact GPU tile diff when the dirty area is large)
  --probe              no capture: connect, pair and ping only
  --pair               pair again; the receiver shows 6 digits, type them here
  --sas DIGITS         the digits, non-interactively
  --peers              list stored pairings and exit
  --forget ID|all      delete stored pairing keys and exit
  --receiver ID|NAME   connect only to the receiver with this id or (part of its) name
  --name NAME          this sender's name on the receiver (default: computer name)
  --stripes N          max video stripes offered (default 4)
  --stall-timeout S    give up after S s without a frame applied (default 3; development: longer for Wi-Fi)
  --control-port P  --video-port P  --audio-port P
  --secs N             stop after N seconds (default: run until Ctrl-C)
  --quiet";

static STOP: AtomicBool = AtomicBool::new(false);

#[cfg(windows)]
unsafe extern "system" fn on_ctrl(_: u32) -> i32 { STOP.store(true, Ordering::SeqCst); 1 }

struct Args {
    addr: Option<String>, iface: Option<String>, any_iface: bool, list: bool, adapters: bool, pair: bool, sas: Option<String>,
    forget: Option<String>, peers: bool, receiver: Option<String>, name: String, stripes: u32, ports: (u16, u16, u16), secs: f64, quiet: bool,
    output: Option<String>, list_outputs: bool, probe: bool, bgra_budget_mb: f64, stall_timeout_s: f64, gpu_diff: bool,
    vdisplay: Option<String>, layout: Layout, no_vd: bool,
}

fn parse() -> Args {
    let host = std::env::var("COMPUTERNAME").unwrap_or_else(|_| "Windows".into());
    let mut a = Args { addr: None, iface: None, any_iface: false, list: false, adapters: false, pair: false, sas: None, forget: None, peers: false,
        receiver: None, name: host, stripes: 4, ports: (47800, 47801, 47802), secs: 0.0, quiet: false,
        output: None, list_outputs: false, probe: false, bgra_budget_mb: 4.0, stall_timeout_s: 3.0, gpu_diff: true, vdisplay: None, layout: Layout::Extend, no_vd: false };
    let mut it = std::env::args().skip(1).peekable();
    macro_rules! val { ($f:expr) => { it.next().unwrap_or_else(|| { eprintln!("{} needs a value\n{USAGE}", $f); std::process::exit(2) }) } }
    macro_rules! num { ($f:expr) => { val!($f).parse().unwrap_or_else(|_| { eprintln!("{}: not a number", $f); std::process::exit(2) }) } }
    while let Some(f) = it.next() {
        match f.as_str() {
            "--addr" => a.addr = Some(val!(f)),
            "--iface" => a.iface = Some(val!(f)),
            "--any-iface" => a.any_iface = true,
            "--list" => a.list = true,
            "--adapters" => a.adapters = true,
            "--pair" => a.pair = true,
            "--sas" => a.sas = Some(val!(f)),
            "--forget" => a.forget = Some(val!(f)),
            "--peers" => a.peers = true,
            "--receiver" => a.receiver = Some(val!(f)),
            "--name" => a.name = val!(f),
            "--stripes" => a.stripes = num!(f),
            "--control-port" => a.ports.0 = num!(f),
            "--video-port" => a.ports.1 = num!(f),
            "--audio-port" => a.ports.2 = num!(f),
            "--secs" => a.secs = num!(f),
            "--quiet" => a.quiet = true,
            "--output" => a.output = Some(val!(f)),
            "--list-outputs" => a.list_outputs = true,
            "--display-paths" => { for l in topology::describe() { println!("{l}"); } std::process::exit(0) }
            "--virtual-display" => a.vdisplay = Some(if it.peek().is_some_and(|n| !n.starts_with('-')) { val!(f) } else { String::new() }),
            "--extend" => a.layout = Layout::Extend,
            "--mirror" => a.layout = Layout::Mirror,
            "--keep-layout" => a.layout = Layout::Keep,
            "--no-virtual-display" => a.no_vd = true,
            "--probe" => a.probe = true,
            "--no-gpu-diff" => a.gpu_diff = false,
            "--bgra-budget" => a.bgra_budget_mb = num!(f),
            "--stall-timeout" => a.stall_timeout_s = num!(f),
            "-h" | "--help" => { println!("{USAGE}"); std::process::exit(0) }
            o => { eprintln!("unknown option {o}\n{USAGE}"); std::process::exit(2) }
        }
    }
    a
}

fn find(a: &Args) -> Res<Target> {
    if let Some(addr) = &a.addr {
        return Ok(Target { host: addr.clone(), iface: a.iface.clone(), control_port: a.ports.0, video_port: a.ports.1, audio_port: a.ports.2 });
    }
    let ifaces: Vec<Option<String>> = if a.any_iface { vec![None] } else if let Some(i) = &a.iface { vec![Some(i.clone())] } else {
        let v = discover::link_ifaces();
        if v.is_empty() { return Err("no Thunderbolt/USB4 (or other wired) network adapter is up: connect the cable (or pass --addr / --any-iface; --adapters lists what Windows sees)".into()); }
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
    Ok(Target { host: f.host, iface, control_port: f.control_port, video_port: f.video_port, audio_port: f.audio_port })
}

fn run(a: &Args) -> Res<()> {
    let mut store = Store::open(&Store::default_dir())?;
    if a.peers {
        for (id, name) in store.peers() { println!("{id}  {name}"); }
        return Ok(());
    }
    if let Some(w) = &a.forget {
        let ids: Vec<String> = if w == "all" { store.peers().into_iter().map(|p| p.0).collect() } else { vec![w.clone()] };
        let n = ids.iter().filter(|i| store.forget(i).unwrap_or(false)).count();
        println!("forgot {n} pairing(s)");
        return Ok(());
    }
    let target = find(a)?;
    let hello = Hello { name: a.name.clone(), max_stripes: a.stripes, pair: a.pair, files: false, files_only: false,
        sas: a.sas.clone().map(Sas::Fixed).unwrap_or(Sas::Prompt) };
    let stop = Arc::new(AtomicBool::new(false));
    let s2 = stop.clone();
    std::thread::spawn(move || { while !STOP.load(Ordering::SeqCst) { std::thread::sleep(Duration::from_millis(50)); } s2.store(true, Ordering::SeqCst); });
    let o = SessionOpts { output: a.output.clone(), probe: a.probe, no_vd: a.no_vd, layout: a.layout, gpu_diff: a.gpu_diff,
        bgra_budget_mb: a.bgra_budget_mb, stall_timeout_s: a.stall_timeout_s, secs: a.secs, quiet: a.quiet, audio: false, files_only: false, prefs: Default::default() };
    let r = session::run(&target, &hello, &mut store, &o, &stop, Some(Ctl::new()), &mut |_| {})?;
    if !a.probe && !a.quiet {
        eprintln!("done ({}): {} frames sent in {:.1} s, {:.2} MB, e2e p50 {:.1} ms", r.end, r.sent, r.secs, r.bytes as f64 / 1e6, stream::pct(&r.e2e_ms, 0.5));
    }
    Ok(())
}

fn main() {
    let a = parse();
    #[cfg(windows)]
    unsafe { windows_sys::Win32::System::Console::SetConsoleCtrlHandler(Some(on_ctrl), 1); }
    if a.adapters {
        for ad in discover::adapters() {
            println!("{:<28} {}{}{}", ad.name, ad.description, if ad.up { "  [up]" } else { "" }, if ad.is_thunderbolt() { "  [thunderbolt/usb4]" } else if ad.is_plausible_link() { "  [possible link]" } else { "" });
        }
        return;
    }
    if a.list_outputs {
        match capture::list_outputs() {
            Ok(v) => for o in v { println!("{}: {} {}x{} at {},{}{}  ({})", o.index, o.name, o.w, o.h, o.x, o.y, if o.primary() { " primary" } else { "" }, o.adapter_name); },
            Err(e) => { eprintln!("panelin5k-send: {e}"); std::process::exit(1); }
        }
        return;
    }
    if let Some(mode) = &a.vdisplay {
        if let Err(e) = virtual_display(mode, a.layout, a.secs) { eprintln!("panelin5k-send: {e}"); std::process::exit(1); }
        return;
    }
    // The shared code keeps its debug log under $XDG_STATE_HOME/panelin5k.
    if std::env::var_os("XDG_STATE_HOME").is_none() { std::env::set_var("XDG_STATE_HOME", link::Store::default_dir().join("state")); }
    if let Err(e) = run(&a) { eprintln!("panelin5k-send: {e}"); std::process::exit(1); }
}




/// Driver test: bring up the virtual display without a receiver.
fn virtual_display(mode: &str, layout: Layout, secs: f64) -> Res<()> {
    let (w, h, hz) = if mode.is_empty() { (5120, 2880, 60) } else {
        let bad = || format!("--virtual-display: expected WxH@HZ, got {mode}");
        let (wh, hz) = mode.split_once('@').ok_or_else(bad)?;
        let (w, h) = wh.split_once('x').ok_or_else(bad)?;
        (w.parse().map_err(|_| bad())?, h.parse().map_err(|_| bad())?, hz.parse().map_err(|_| bad())?)
    };
    let spec = DisplaySpec { width: w, height: h, hz, ppi: 218, extra_modes: vec![(w / 2, h / 2, hz)] };
    let vd = bring_up(&spec, "Panelin5K-test", layout, false, Duration::from_secs(10))?;
    let ours = our_output()?.map(|o| o.name);
    for o in capture::list_outputs()? {
        println!("{}: {} {}x{} at {},{}{}{}  ({})", o.index, o.name, o.w, o.h, o.x, o.y, if o.primary() { " primary" } else { "" },
            if ours.as_deref() == Some(o.name.as_str()) { "  <- Panelin5K" } else { "" }, o.adapter_name);
    }
    eprintln!("holding it {}; check Settings > System > Display", if secs > 0.0 { format!("for {secs} s") } else { "until Ctrl-C".into() });
    let end = Instant::now() + Duration::from_secs_f64(if secs > 0.0 { secs } else { 1e9 });
    while !STOP.load(Ordering::SeqCst) && Instant::now() < end { std::thread::sleep(Duration::from_millis(200)); }
    drop(vd);
    eprintln!("virtual display removed");
    Ok(())
}
