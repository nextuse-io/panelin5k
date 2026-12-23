// SPDX-License-Identifier: GPL-3.0-only
//! One sender session, shared by the CLI (`panelin5k-send.exe`) and the engine (`Panelin5K.exe`):
//! handshake (and pairing), the virtual display from `hello_ack`, capture, `start`, then the frame loop.
use crate::ctl::Ctl;
use crate::link::{self, now_ns, ClockSync, Hello, Store, Target};
use crate::planner::PlannerConfig;
use crate::stream::{self, StreamOpts};
use crate::topology::{self, Layout, State};
use crate::vdisplay::{acquire, DisplayLease, DisplaySpec};
use crate::{capture, Res};
use panelin5k_protocol::control::Control;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{mpsc, Arc};
use std::time::{Duration, Instant};

#[derive(Clone, Debug)]
pub struct SessionOpts {
    /// Send an existing screen (index or name part) instead of a virtual display.
    pub output: Option<String>,
    /// No capture: connect, pair and ping only.
    pub probe: bool,
    pub no_vd: bool,
    pub layout: Layout,
    pub gpu_diff: bool,
    pub bgra_budget_mb: f64,
    pub stall_timeout_s: f64,
    /// Stop after this many seconds; 0 = until stopped.
    pub secs: f64,
    pub quiet: bool,
    /// Connect for file exchange only: no virtual display, no capture, no `start`.
    pub files_only: bool,
    /// Open the audio channel (PROTOCOL.md §7) and hand it to the session hooks in `Connected::audio`.
    pub audio: bool,
    /// What the user chose for this receiver's screen (resolution = scale, position); applied once the display is up.
    pub prefs: crate::display::Prefs,
}

impl Default for SessionOpts {
    fn default() -> Self {
        Self { output: None, probe: false, no_vd: false, layout: Layout::Extend, gpu_diff: true, bgra_budget_mb: 4.0, stall_timeout_s: 3.0, secs: 0.0, quiet: false, audio: false, files_only: false, prefs: Default::default() }
    }
}

/// What a session knows about its receiver once `start` went through (handed to `on_connected`).
#[derive(Clone, Debug)]
pub struct Connected {
    pub receiver_id: String,
    pub receiver_name: String,
    pub display: (u32, u32, u32),
    pub stripes: usize,
    pub caps: Vec<String>,
    /// The files channel of this session, when it was offered and the receiver agreed.
    pub files: Option<crate::files::FilesLink>,
    pub files_only: bool,
    /// The audio channel, when `SessionOpts::audio` asked for it (shared with the hooks; writes go through `&TcpStream`).
    pub audio: Option<Arc<std::net::TcpStream>>,
    /// How to open the receiver's microphone and camera channels, when it has either.
    pub capture: Option<link::CaptureLink>,
}

/// Runs one session to its end. `stop` ends it (cleanly: `bye` goes to the receiver). `on_connected` is called once,
/// after the receiver acknowledged `start` and before the first frame.
pub fn run(target: &Target, hello: &Hello, store: &mut Store, o: &SessionOpts, stop: &Arc<AtomicBool>, ctl: Option<Arc<Ctl>>,
           on_connected: &mut dyn FnMut(&Connected)) -> Res<stream::Report> {
    let authed = link::handshake(target, hello, store)?;
    if o.files_only { return crate::files::run_files_only(authed, stop, on_connected); }
    let files = crate::files::FilesLink::of(&authed, hello.files);
    let capture = link::CaptureLink::of(&authed, target);
    // The virtual display: a screen with exactly the receiver's panel, alive for this session (dropped at the end of run).
    let _vd = if o.probe || o.output.is_some() || o.no_vd { None } else {
        if o.layout == Layout::Mirror {
            return Err("--mirror is not supported while streaming yet (the receiver needs its own screen); use --extend".into());
        }
        let d = &authed.display;
        let spec = DisplaySpec { width: d.w, height: d.h, hz: d.hz, ppi: if d.ppi > 0 { d.ppi } else { 218 }, extra_modes: vec![(d.w / 2, d.h / 2, d.hz)] };
        let vd = bring_up(&spec, &instance_id(&authed.receiver_id), o.layout, o.quiet, Duration::from_secs(3))?;
        crate::display::apply_prefs((d.w, d.h), &o.prefs, |m| if !o.quiet { eprintln!("{m}") });
        Some(vd)
    };
    // Pick and start the capture before `start`, so a wrong screen is reported before the receiver switches to video.
    let cap = if o.probe { None } else {
        let out = if _vd.is_some() {
            our_output()?.ok_or("the Panelin5K virtual display is not on the desktop as a screen of its own (Win+P: Extend)")?
        } else {
            capture::pick_output(o.output.as_deref(), (authed.display.w as usize, authed.display.h as usize))?
        };
        if !o.quiet { eprintln!("capturing {} {}x{} on {}", out.name, out.w, out.h, out.adapter_name); }
        Some(capture::start_with(&out, o.gpu_diff)?)
    };
    let mut sess = link::start(authed, target, o.audio)?;
    if !o.quiet {
        eprintln!("connected to {} ({}): display {}x{}@{}, {} stripe(s), max {} in flight",
            sess.receiver_name, sess.receiver_id, sess.display.w, sess.display.h, sess.display.hz, sess.stripes, sess.max_inflight);
    }
    on_connected(&Connected { receiver_id: sess.receiver_id.clone(), receiver_name: sess.receiver_name.clone(),
        display: (sess.display.w, sess.display.h, sess.display.hz), stripes: sess.stripes, caps: sess.receiver_caps.clone(),
        audio: sess.audio.take().map(Arc::new), files, files_only: false, capture });
    let Some(cap) = cap else { return probe(sess, o, stop) };
    let opts = StreamOpts { secs: o.secs, quiet: o.quiet, refine_quiet_ms: 50,
        planner: PlannerConfig { bgra_budget_bytes: (o.bgra_budget_mb * 1048576.0) as usize, ..Default::default() },
        stop: stop.clone(), pace_lead_ms: None, ctl, scale: 1.0, stall_timeout_s: o.stall_timeout_s };
    stream::run(sess, cap, &opts)
}

/// Connected without capture: keep pinging for clock sync.
fn probe(sess: link::Session, o: &SessionOpts, stop: &Arc<AtomicBool>) -> Res<stream::Report> {
    if !o.quiet { eprintln!("probe mode: no capture, pinging for clock sync"); }
    // Reader thread: control frames to a channel, so the main loop can time out safely.
    let (tx, rx) = mpsc::channel();
    let mut reader = sess.control.try_clone()?;
    std::thread::spawn(move || loop {
        match link::recv(&mut reader) { Ok(m) => { if tx.send(Ok(m)).is_err() { break } } Err(e) => { let _ = tx.send(Err(e.to_string())); break } }
    });
    let mut control = sess.control.try_clone()?;
    let mut clock = ClockSync::default();
    let (t0, mut last_ping) = (Instant::now(), Instant::now() - Duration::from_secs(1));
    let mut result: Res<()> = Ok(());
    let mut end = String::from("stopped");
    while !stop.load(Ordering::SeqCst) && (o.secs <= 0.0 || t0.elapsed().as_secs_f64() < o.secs) {
        if last_ping.elapsed() >= Duration::from_secs(1) {
            link::send(&mut control, &Control::Ping { t1: now_ns() })?;
            last_ping = Instant::now();
        }
        match rx.recv_timeout(Duration::from_millis(100)) {
            Ok(Ok(Control::Pong { t1, t2, t3 })) => {
                clock.add(t1, t2, t3, now_ns());
                if !o.quiet { eprintln!("rtt {:.2} ms", clock.min_rtt_ns().unwrap_or(0) as f64 / 1e6); }
            }
            Ok(Ok(Control::Bye { reason })) => { eprintln!("receiver ended the session: {reason}"); end = format!("receiver said bye: {reason}"); break }
            Ok(Ok(Control::Error { code, msg })) => { result = Err(format!("receiver error: {code} {msg}").into()); break }
            Ok(Ok(_)) => {}
            Ok(Err(e)) => { result = Err(format!("control channel closed: {e}").into()); break }
            Err(mpsc::RecvTimeoutError::Timeout) => {}
            Err(mpsc::RecvTimeoutError::Disconnected) => break,
        }
    }
    let _ = link::send(&mut control, &Control::Bye { reason: "sender stopped".into() });
    result?;
    Ok(stream::Report { end, secs: t0.elapsed().as_secs_f64(), ..Default::default() })
}

/// A virtual display instance id per receiver, so Windows remembers its layout (position, scaling) per iMac.
pub fn instance_id(receiver_id: &str) -> String {
    let id: String = receiver_id.chars().filter(|c| c.is_ascii_alphanumeric() || *c == '-').take(40).collect();
    format!("Panelin5K-{}", if id.is_empty() { "receiver" } else { &id })
}

/// Creates the virtual display, arranges it (`layout`) and waits until Desktop Duplication sees it as its own screen.
/// `budget`: the layout steps take at most about 2 x budget, Desktop Duplication up to one more (the receiver waits
/// 10 s for `start` after auth, so a session passes 3 s).
pub fn bring_up(spec: &DisplaySpec, instance: &str, layout: Layout, quiet: bool, budget: Duration) -> Res<DisplayLease> {
    let t = Instant::now();
    // A Panelin5K monitor that is still there (the last session's, going away) would confuse the arrangement: give it a moment.
    let gone = Instant::now() + Duration::from_secs(3);
    while topology::state().unwrap_or(State::Absent) != State::Absent && Instant::now() < gone { std::thread::sleep(Duration::from_millis(100)); }
    if topology::state().unwrap_or(State::Absent) != State::Absent && !quiet { eprintln!("a Panelin5K monitor is still present; trying anyway"); }
    let vd = acquire(spec, instance, Duration::from_secs(15))?;
    if !quiet { eprintln!("virtual display ({}) {}x{}@{} ({} ppi) up after {} ms", if vd.via_service() { "display service" } else { "this process" }, spec.width, spec.height, spec.hz, spec.ppi, t.elapsed().as_millis()); }
    // Windows adds the monitor a moment after the device starts, possibly as a duplicate of the main screen.
    let state = topology::arrange(layout, budget, |l| if !quiet { eprintln!("{l}") })?;
    if !quiet {
        eprintln!("monitor {} after {} ms", match state {
            State::Extended => "extended (a screen of its own)",
            State::Mirrored => "mirrored (copy of the main screen)",
            State::Inactive => "connected but not on the desktop",
            State::Absent => "absent",
        }, t.elapsed().as_millis());
    }
    if state == State::Extended {
        // Desktop Duplication sees the new screen a little after the display configuration does.
        let end = Instant::now() + budget;
        while Instant::now() < end && our_output()?.is_none() { std::thread::sleep(Duration::from_millis(100)); }
    }
    Ok(vd)
}

/// The capture output that shows the Panelin5K monitor (matched by its GDI name, \.\DISPLAYn), if it has its own.
pub fn our_output() -> Res<Option<capture::OutputInfo>> {
    let Some(name) = topology::gdi_name() else { return Ok(None) };
    Ok(capture::list_outputs()?.into_iter().find(|o| o.name.eq_ignore_ascii_case(&name)))
}
