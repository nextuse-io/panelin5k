// SPDX-License-Identifier: GPL-3.0-only
//! GL renderer and stats overlay: a fullscreen Wayland/EGL client on the 5K output.
//!
//! Threads: the daemon's frame (assembler) thread calls `Canvas::apply` strictly in `seq` order. It
//! validates the frame and copies every rect's pixels straight into a persistently mapped PBO ring
//! (one allocation per frame, FIFO), then hands the render thread a small `Upload` (ring offset + rect
//! list) over a channel and pokes an eventfd. The render thread owns Wayland, EGL and GL: it drains
//! uploads in order as they arrive (texture upload from the PBO, NV12->RGB or BGRA swizzle drawn into
//! the persistent 5120x2880 canvas), fences each frame and returns its ring space once the GPU is done.
//! As soon as a new frame is applied it draws the newest canvas (plus overlay) and commits with a
//! `wp_presentation` feedback (idle screens refresh on frame callbacks); presented feedback becomes `frame_presented` / `vblank`. Several frames
//! applied between two vblanks are all applied; only presentation skips.
//!
//! Control strip: hidden; it appears when the pointer reaches the top edge or on F1 (Esc or Hide
//! closes it) with Overlay, Disconnect and Hide buttons. The overlay state lives in the shared `Panel`, so
//! the O key, the strip and the control socket all toggle the same switch (off by default).
mod font;
pub mod gles;
mod gpu;
mod png;
mod text;
mod wl;

use crate::backend::{Backend, Canvas, Frame, SessionCtx, ValidatingCanvas};
use crate::clock::now_ns;
use crate::ctl::CtlTx;
use crate::stats::{SkipClassifier, Stats};
use crate::ui::Ui;
use crate::panel::{Action, Panel};
use font::{raster, Line};
use gles::*;
use gpu::{Fmt, Gpu, RectUp};
use panelin5k_protocol::control::Control;
use panelin5k_protocol::frame::{parse_rects, PixelFormat};
use std::collections::VecDeque;
use std::os::fd::AsRawFd;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver, Sender};
use std::sync::{Arc, Condvar, Mutex};
use std::thread::JoinHandle;
use std::time::Duration;

/// PBO ring size: room for 5 full NV12 frames or 2 full BGRA frames.
pub const RING_BYTES: usize = 128 << 20;
const ALIGN: usize = 256;
const KEY_ESC: u32 = 1;
const KEY_O: u32 = 24;
const KEY_F1: u32 = 59;
/// The strip stays this long after the pointer left it (unless opened with F1).
const STRIP_LINGER_NS: u64 = 2_500_000_000;

/// Debug: write a crop of the canvas to a PNG after frame `seq` of each session is applied.
#[derive(Clone, Debug)]
pub struct Dump { pub seq: u64, pub path: PathBuf, pub crop: (i32, i32, i32, i32) }

#[derive(Clone, Debug)]
pub struct Options {
    pub name: String,
    pub canvas: (u32, u32),
    /// Overlay switch (off by default), strip actions (Disconnect) and the redraw hook.
    pub panel: Arc<Panel>,
    pub dump: Option<Dump>,
    /// Debug: write `<prefix>-idle.png`, `-sas.png`, `-session.png` (window, 1/4 scale) the first time each is shown.
    pub dump_screens: Option<PathBuf>,
}

// ---------------------------------------------------------------------------------------------
// PBO ring: FIFO allocator shared by the video readers and the frame thread (alloc) and whoever drops
// the last `Lease` (free). Allocation is strictly at the tail; space is reclaimed from the head once the
// oldest allocation is freed, so frees may come in any order (stripes of one frame are read by different
// threads, and leases of parts that never get applied are dropped at teardown).

struct Ring { base: usize, size: usize, live: Mutex<VecDeque<(usize, usize, bool)>>, cv: Condvar, closed: AtomicBool }

impl Ring {
    fn fit(q: &VecDeque<(usize, usize, bool)>, n: usize, size: usize) -> Option<usize> {
        let (Some(&(head, _, _)), Some(&(bo, bl, _))) = (q.front(), q.back()) else { return (n <= size).then_some(0) };
        let tail = bo + bl;
        if bo >= head {
            if tail + n <= size { Some(tail) } else if n <= head { Some(0) } else { None }
        } else if tail + n <= head { Some(tail) } else { None }
    }
    /// Teardown: no allocation succeeds after this returns (the check and the push share the lock), so once
    /// `is_empty()` is true nobody can be writing into the mapping, and it may go away with the GL context.
    fn close(&self) { let _q = self.live.lock().unwrap(); self.closed.store(true, Ordering::SeqCst); self.cv.notify_all(); }
    fn try_alloc(&self, n: usize) -> Option<usize> {
        if self.base == 0 { return None; }
        let mut q = self.live.lock().unwrap();
        if self.closed.load(Ordering::SeqCst) { return None; }
        let off = Self::fit(&q, n, self.size)?;
        q.push_back((off, n, false));
        Some(off)
    }
    /// Blocks until the GPU frees space, at most `wait` (then `None`: the caller falls back to client memory).
    fn alloc(&self, n: usize, wait: Duration, stop: &AtomicBool, dead: &AtomicBool) -> Option<usize> {
        if self.base == 0 { return None; }
        let end = std::time::Instant::now() + wait;
        let mut q = self.live.lock().unwrap();
        loop {
            if self.closed.load(Ordering::SeqCst) { return None; }
            if let Some(off) = Self::fit(&q, n, self.size) { q.push_back((off, n, false)); return Some(off); }
            let now = std::time::Instant::now();
            if now >= end || stop.load(Ordering::Relaxed) || dead.load(Ordering::Relaxed) { return None; }
            q = self.cv.wait_timeout(q, (end - now).min(Duration::from_millis(50))).unwrap().0;
        }
    }
    fn free(&self, off: usize) {
        let mut q = self.live.lock().unwrap();
        if let Some(e) = q.iter_mut().find(|e| e.0 == off && !e.2) { e.2 = true; }
        while q.front().is_some_and(|e| e.2) { q.pop_front(); }
        drop(q);
        self.cv.notify_all();
    }
    fn is_empty(&self) -> bool { self.live.lock().unwrap().is_empty() }
}

/// A reservation of `[off, off+len)` in the ring; dropping the last clone frees it.
struct Lease { ring: Arc<Ring>, off: usize }

impl Lease {
    fn new(ring: &Arc<Ring>, off: usize) -> Arc<Self> { Arc::new(Self { ring: ring.clone(), off }) }
    fn ptr(&self) -> *mut u8 { (self.ring.base + self.off) as *mut u8 }
}

impl Drop for Lease { fn drop(&mut self) { self.ring.free(self.off); } }

// ---------------------------------------------------------------------------------------------

struct Upload {
    seq: u64,
    rx_ns: u64,
    bytes: u64,
    /// Ring space the rects read from (lent part payloads and/or one copy area); freed after the fence.
    leases: Vec<Arc<Lease>>,
    /// Client-memory fallback (no persistent PBO, or the ring stayed full): rects with `pbo == false` read from here.
    owned: Option<Vec<u8>>,
    rects: Vec<RectUp>,
    copy_ns: u64,
    /// Bytes that arrived straight in the ring (no copy on the frame thread).
    direct: u64,
}

struct SessLink { ctl: CtlTx, stats: Arc<Stats>, stop: Arc<AtomicBool>, hz: u32 }

enum Cmd { Begin(SessLink), Frame(Upload), Sas(Option<(String, String)>), Sender(Option<String>) }

pub struct Renderer {
    tx: Sender<Cmd>,
    efd: i32,
    ring: Arc<Ring>,
    quit: Arc<AtomicBool>,
    dead: Arc<AtomicBool>,
    thread: Mutex<Option<JoinHandle<()>>>,
}

impl Renderer {
    /// Open the fullscreen window and start the render thread. Fails if there is no usable Wayland/EGL.
    pub fn start(opts: Options) -> Result<Arc<Self>, String> {
        let efd = unsafe { libc::eventfd(0, libc::EFD_NONBLOCK | libc::EFD_CLOEXEC) };
        if efd < 0 { return Err("eventfd failed".into()); }
        let (tx, rx) = mpsc::channel();
        let (itx, irx) = mpsc::sync_channel(1);
        let quit = Arc::new(AtomicBool::new(false));
        let dead = Arc::new(AtomicBool::new(false));
        let (q, d) = (quit.clone(), dead.clone());
        // Panel changes (overlay toggled from a control panel) redraw soon instead of at the next refresh.
        opts.panel.set_wake(move || { let one = 1u64; unsafe { libc::write(efd, &one as *const u64 as *const _, 8) }; });
        let th = std::thread::Builder::new().name("render".into()).spawn(move || {
            match Rt::init(opts, efd) {
                Ok(mut rt) => { let _ = itx.send(Ok(rt.ring.clone())); rt.run(rx, &q); rt.destroy(); }
                Err(e) => { let _ = itx.send(Err(e)); }
            }
            d.store(true, Ordering::SeqCst);
        }).map_err(|e| e.to_string())?;
        let ring = irx.recv().map_err(|_| "render thread died during init".to_string())??;
        Ok(Arc::new(Self { tx, efd, ring, quit, dead, thread: Mutex::new(Some(th)) }))
    }

    fn send(&self, c: Cmd) -> bool {
        let ok = self.tx.send(c).is_ok();
        let one = 1u64;
        unsafe { libc::write(self.efd, &one as *const u64 as *const _, 8) };
        ok && !self.dead.load(Ordering::Relaxed)
    }

    pub fn shutdown(&self) {
        self.quit.store(true, Ordering::SeqCst);
        self.send(Cmd::Sender(None));
        if let Some(t) = self.thread.lock().unwrap().take() { let _ = t.join(); }
    }
}

/// `Backend` for the daemon: every session draws into the renderer's canvas.
pub struct GlBackend(pub Arc<Renderer>);

impl Backend for GlBackend {
    fn begin_session(&self, ctx: SessionCtx) -> (Box<dyn Canvas>, Option<JoinHandle<()>>) {
        self.0.send(Cmd::Begin(SessLink { ctl: ctx.ctl, stats: ctx.stats, stop: ctx.stop.clone(), hz: ctx.hz }));
        (Box::new(GlCanvas { r: self.0.clone(), v: ValidatingCanvas::default(), stop: ctx.stop }), None)
    }

    /// Lend ring space to a video reader so the socket reads straight into the PBO. Never blocks: when the
    /// ring is full (GPU behind, or parts of later frames waiting for an earlier one) the reader uses a
    /// heap buffer instead and `apply` copies it, so a slow stripe can never deadlock the ring.
    fn lend(&self, len: usize) -> Option<crate::backend::Payload> {
        let ring = &self.0.ring;
        if self.0.dead.load(Ordering::Relaxed) || len > ring.size / 4 { return None; }
        let n = len.next_multiple_of(ALIGN);
        let off = ring.try_alloc(n)?;
        let lease = Lease::new(ring, off);
        // SAFETY: the lease reserves [off, off+n) of the mapped ring until the last clone drops; only this
        // payload writes it (before it is applied), and the GPU reads it only after that.
        Some(unsafe { crate::backend::Payload::lent(lease.ptr(), len, lease) })
    }
}

/// `Ui` for the daemon: the SAS and idle screens are drawn by the renderer (and still printed).
pub struct GlUi(pub Arc<Renderer>);

impl Ui for GlUi {
    fn show_sas(&self, code: &str, sender_name: &str) {
        crate::ui::ConsoleUi.show_sas(code, sender_name);
        self.0.send(Cmd::Sas(Some((code.to_string(), sender_name.to_string()))));
    }
    fn hide_sas(&self) { self.0.send(Cmd::Sas(None)); }
    fn session(&self, sender: Option<&str>) {
        crate::ui::ConsoleUi.session(sender);
        self.0.send(Cmd::Sender(sender.map(str::to_string)));
    }
}

struct GlCanvas { r: Arc<Renderer>, v: ValidatingCanvas, stop: Arc<AtomicBool> }

impl Canvas for GlCanvas {
    fn apply(&mut self, f: &Frame) -> Result<(), String> {
        self.v.apply(f)?; // bounds, overlap, format geometry, FULL coverage, HEVC refused
        let t0 = now_ns();
        let ring = &self.r.ring;
        let (mut rects, mut leases, mut copy, mut direct) = (Vec::new(), Vec::new(), Vec::new(), 0u64);
        for p in &f.parts {
            let parsed = parse_rects(&p.header, &p.payload).map_err(|e| e.to_string())?;
            // A payload the reader received straight into our ring: point the rects at it, no copy.
            let lease = p.payload.lender().and_then(|o| o.clone().downcast::<Lease>().ok()).filter(|l| Arc::ptr_eq(&l.ring, ring));
            match lease {
                Some(l) => {
                    for (d, data) in parsed { rects.push(rect_up(&d, l.off + (data.as_ptr() as usize - p.payload.as_ptr() as usize), true)); }
                    direct += p.payload.len() as u64;
                    leases.push(l);
                }
                None => copy.extend(parsed),
            }
        }
        let mut owned = None;
        if !copy.is_empty() {
            let total: usize = copy.iter().map(|(_, d)| d.len().next_multiple_of(ALIGN)).sum();
            let off = if total <= ring.size { ring.alloc(total, Duration::from_millis(200), &self.stop, &self.r.dead) } else { None };
            if let Some(base) = off {
                let l = Lease::new(ring, base);
                let mut o = base;
                for (d, data) in &copy {
                    // SAFETY: [o, o+len) lies inside this frame's lease, which only this thread writes until
                    // the render thread has consumed and fenced it.
                    unsafe { std::ptr::copy_nonoverlapping(data.as_ptr(), (ring.base + o) as *mut u8, data.len()) };
                    rects.push(rect_up(d, o, true));
                    o += data.len().next_multiple_of(ALIGN);
                }
                leases.push(l);
            } else {
                if self.stop.load(Ordering::Relaxed) || self.r.dead.load(Ordering::Relaxed) { return Err("renderer stopped".into()); }
                let mut v = Vec::with_capacity(total);
                for (d, data) in &copy {
                    rects.push(rect_up(d, v.len(), false));
                    v.extend_from_slice(data);
                    v.resize(v.len().next_multiple_of(ALIGN), 0);
                }
                owned = Some(v);
            }
        }
        let bytes = f.parts.iter().map(|p| p.payload.len() as u64 + 64).sum();
        let up = Upload { seq: f.seq, rx_ns: f.rx_ns, bytes, leases, owned, rects, copy_ns: now_ns() - t0, direct };
        if !self.r.send(Cmd::Frame(up)) { return Err("renderer is gone".into()); }
        Ok(())
    }
}

fn rect_up(d: &panelin5k_protocol::frame::RectDesc, off: usize, pbo: bool) -> RectUp {
    let fmt = if d.format == PixelFormat::Nv12 { Fmt::Nv12 } else { Fmt::Bgra };
    RectUp { fmt, x: d.x as u32, y: d.y as u32, w: d.w as u32, h: d.h as u32, off, pbo }
}

// ---------------------------------------------------------------------------------------------
// Render thread.

#[derive(Default)]
struct Meter { applied: u64, presented: u64, superseded: u64, late: u64, bytes: u64, direct: u64, lat: Vec<f64>, copy: Vec<f64>, submit: Vec<f64>, gpu: Vec<f64>, wait: Vec<f64>, pres: Vec<f64> }

fn pct(v: &mut [f64], p: f64) -> f64 {
    if v.is_empty() { return 0.0; }
    v.sort_by(|a, b| a.partial_cmp(b).unwrap());
    v[((v.len() - 1) as f64 * p).round() as usize]
}
fn audio_line(a: &crate::audio::AudioStats) -> String {
    use std::sync::atomic::Ordering::Relaxed;
    if !a.playing.load(Relaxed) { return format!("AUDIO OFF   PACKETS {}", a.packets.load(Relaxed)); }
    format!("AUDIO DELAY ~{:.0} MS (QUEUE {:.0})   UNDERRUNS {}  DROPS {}  GAPS {}", a.delay_ms(), a.queue_us.load(Relaxed) as f64 / 1000.0,
        a.underruns.load(Relaxed), a.drops.load(Relaxed), a.gaps.load(Relaxed))
}
fn mean(v: &[f64]) -> f64 { if v.is_empty() { 0.0 } else { v.iter().sum::<f64>() / v.len() as f64 } }

struct Sess { link: SessLink, last_presented: u64, started_ns: u64, skips: SkipClassifier }

struct Pending { fence: GLsync, _leases: Vec<Arc<Lease>>, _owned: Option<Vec<u8>>, t_recv: u64 }

/// The in-window control strip.
#[derive(Default)]
struct Strip {
    shown: bool,
    /// Opened with F1: stays until F1, Esc or Hide (else it hides once the pointer has left it).
    pinned: bool,
    until: u64,
    key: String,
    /// Button x ranges in buffer px (Overlay, Disconnect, Control sender, Mic, Camera, Hide) and the strip height.
    buttons: Vec<(usize, usize)>,
    h: i32,
    /// Mic and camera capturing at the last look: a change pops the strip up so the user sees it.
    live: (bool, bool),
}

/// The iMac's keyboard and mouse driving the sender.
#[derive(Default)]
struct Fwd {
    active: bool,
    chord: crate::input::Chord,
    ptr: crate::input::Pointer,
    keys: std::collections::HashSet<u32>,
    buttons: std::collections::HashSet<u32>,
    /// Pointer locked, motion sent as `input_rel`.
    rel: bool,
    rel_rem: (f64, f64),
}

struct Rt {
    opts: Options,
    win: wl::Window,
    egl: (EGLDisplay, EGLSurface, EGLContext),
    ewin: *mut wl_egl_window,
    buf: (i32, i32),
    gpu: Gpu,
    ring: Arc<Ring>,
    efd: i32,
    sess: Option<Sess>,
    gen: u64,
    newest: Option<(u64, u64)>,
    pending: VecDeque<Pending>,
    sas: Option<(String, String)>,
    sender: Option<String>,
    strip: Strip,
    image_key: String,
    sec: Meter,
    tot: Meter,
    sec_start: u64,
    overlay_text: Vec<String>,
    period_ns: u64,
    last_vblank_ns: u64,
    last_vblank_msg: u64,
    discarded: u64,
    zero_copy: u64,
    feedbacks: u64,
    dumped: Vec<&'static str>,
    canvas_dumped: bool,
    drawn_seq: Option<u64>,
    last_commit: u64,
    fwd: Fwd,
}

impl Rt {
    fn init(opts: Options, efd: i32) -> Result<Self, String> {
        let win = wl::Window::open(&format!("Panelin5K: {}", opts.name))?;
        let (cw, ch) = (opts.canvas.0 as i32, opts.canvas.1 as i32);
        unsafe {
            let dpy = eglGetPlatformDisplay(EGL_PLATFORM_WAYLAND_KHR, win.display_ptr(), std::ptr::null());
            let (mut maj, mut min) = (0, 0);
            if dpy.is_null() || eglInitialize(dpy, &mut maj, &mut min) == 0 { return Err("eglInitialize failed".into()); }
            eglBindAPI(EGL_OPENGL_ES_API);
            // PANELIN5K_EGL_BITS=10 (experiment): a 10-bit XRGB2101010 window buffer, matching an output
            // that Hyprland runs at `bitdepth = 10`, so direct scanout does not have to switch formats.
            let bits: EGLint = if std::env::var("PANELIN5K_EGL_BITS").or_else(|_| std::env::var("OMARCLINK_EGL_BITS")).is_ok_and(|v| v == "10") { 10 } else { 8 };
            let mut cfg = std::ptr::null_mut();
            for b in [bits, 8] {
                let attrs = [EGL_SURFACE_TYPE, EGL_WINDOW_BIT, EGL_RENDERABLE_TYPE, EGL_OPENGL_ES3_BIT, EGL_RED_SIZE, b, EGL_GREEN_SIZE, b, EGL_BLUE_SIZE, b, EGL_ALPHA_SIZE, 0, EGL_NONE];
                let mut cfgs = [std::ptr::null_mut(); 64];
                let mut n = 0;
                if eglChooseConfig(dpy, attrs.as_ptr(), cfgs.as_mut_ptr(), 64, &mut n) == 0 { continue; }
                // eglChooseConfig sorts deeper configs first; take an exact match.
                let exact = cfgs[..n.max(0) as usize].iter().copied().find(|&c| {
                    let (mut r, mut a) = (0, 0);
                    eglGetConfigAttrib(dpy, c, EGL_RED_SIZE, &mut r); eglGetConfigAttrib(dpy, c, EGL_ALPHA_SIZE, &mut a);
                    r == b && a == 0
                });
                if let Some(c) = exact { cfg = c; if b != bits { log::warn!("no {bits}-bit EGL config; using {b}-bit"); } log::info!("EGL window config: {b}-bit RGB, no alpha"); break; }
            }
            if cfg.is_null() { return Err("no EGL config".into()); }
            let cattrs = [EGL_CONTEXT_MAJOR_VERSION, 3, EGL_NONE];
            let ctx = eglCreateContext(dpy, cfg, std::ptr::null_mut(), cattrs.as_ptr());
            if ctx.is_null() { return Err(format!("eglCreateContext failed ({:#x})", eglGetError())); }
            let buf = win.buffer_size((cw, ch));
            let ewin = wl_egl_window_create(win.surface_ptr(), buf.0, buf.1);
            let surf = eglCreateWindowSurface(dpy, cfg, ewin as *mut _, std::ptr::null());
            if surf.is_null() || eglMakeCurrent(dpy, surf, surf, ctx) == 0 { return Err(format!("EGL surface/make current failed ({:#x})", eglGetError())); }
            eglSwapInterval(dpy, 0); // pacing comes from frame callbacks; never block in eglSwapBuffers
            log::info!("renderer: {} ({}), window {}x{} px (scale {}, fullscreen {})", gl_str(GL_RENDERER), gl_str(GL_VERSION), buf.0, buf.1, win.st.scale, win.st.fullscreen);
            if buf != (cw, ch) { log::warn!("window buffer {}x{} is not the canvas size {cw}x{ch}: presentation is scaled", buf.0, buf.1); }
            let gpu = Gpu::new(cw, ch, RING_BYTES)?;
            let ring = Arc::new(Ring { base: gpu.ring_ptr as usize, size: if gpu.ring_ptr.is_null() { 0 } else { RING_BYTES }, live: Mutex::new(VecDeque::new()), cv: Condvar::new(), closed: AtomicBool::new(false) });
            Ok(Self {
                opts, win, egl: (dpy, surf, ctx), ewin, buf, gpu, ring, efd, sess: None, gen: 0, newest: None, pending: VecDeque::new(),
                sas: None, sender: None, strip: Strip::default(), image_key: String::new(), sec: Meter::default(), tot: Meter::default(), sec_start: now_ns(),
                overlay_text: Vec::new(), period_ns: 16_666_667, last_vblank_ns: 0, last_vblank_msg: 0, discarded: 0, zero_copy: 0, feedbacks: 0,
                dumped: Vec::new(), canvas_dumped: false, drawn_seq: None, last_commit: 0, fwd: Fwd::default(),
            })
        }
    }

    fn run(&mut self, rx: Receiver<Cmd>, quit: &AtomicBool) {
        while !quit.load(Ordering::Relaxed) {
            if self.win.st.closed { log::warn!("renderer: the compositor closed the window"); break; }
            if let Err(e) = self.win.queue.dispatch_pending(&mut self.win.st) { log::error!("wayland: {e}"); break; }
            let _ = self.win.conn.flush();
            let timeout = if !self.pending.is_empty() || self.fwd.ptr.has_pending() { 1 } else { 20 };
            if let Some(g) = self.win.queue.prepare_read() {
                let mut fds = [
                    libc::pollfd { fd: g.connection_fd().as_raw_fd(), events: libc::POLLIN, revents: 0 },
                    libc::pollfd { fd: self.efd, events: libc::POLLIN, revents: 0 },
                ];
                unsafe { libc::poll(fds.as_mut_ptr(), 2, timeout) };
                if fds[0].revents & libc::POLLIN != 0 {
                    if let Err(e) = g.read() {
                        if !matches!(&e, wayland_client::backend::WaylandError::Io(io) if io.kind() == std::io::ErrorKind::WouldBlock) { log::error!("wayland read: {e}"); break; }
                    }
                } else { drop(g); }
                if fds[1].revents & libc::POLLIN != 0 { let mut v = 0u64; unsafe { libc::read(self.efd, &mut v as *mut u64 as *mut _, 8) }; }
            }
            if let Err(e) = self.win.queue.dispatch_pending(&mut self.win.st) { log::error!("wayland: {e}"); break; }
            while let Ok(c) = rx.try_recv() { self.handle(c); }
            self.reap(false);
            self.feedback();
            self.panel_input();
            if self.sess.as_ref().is_some_and(|s| s.link.stop.load(Ordering::Relaxed)) { self.end_session(); }
            self.roll_meter();
            // With a live canvas, commit as soon as a new frame is applied, without waiting for the frame
            // callback: Hyprland sends the callback right after it composites, so a commit made then is only
            // picked up by the next composite and flipped one refresh later (measured: commit->present a
            // constant 33.1 ms). Committing on arrival lets the compositor take the newest buffer at its next
            // composite (an older, never-composited commit is reported as discarded). Without new content,
            // refresh at frame callbacks but at most every 100 ms, to keep `vblank` feedback flowing.
            let live = self.sas.is_none() && self.sess.is_some() && self.newest.is_some();
            let fresh = self.newest.map(|n| n.0) != self.drawn_seq;
            let stale = now_ns() - self.last_commit > 100_000_000;
            let cb = self.win.st.frame_done && self.win.st.configured;
            if (live && fresh) || (cb && (!live || stale)) { self.present(); }
        }
        if self.sess.is_some() { self.end_session(); }
    }

    /// Keys (O: overlay, F1: strip, Esc: close strip), the top-edge reveal and strip clicks.
    fn panel_input(&mut self) {
        let n = now_ns();
        if self.forward_input(n) { return; }
        for k in std::mem::take(&mut self.win.st.keys) {
            match k {
                KEY_O => { self.opts.panel.toggle_overlay(); }
                KEY_F1 => { let on = !self.strip.shown; self.strip.shown = on; self.strip.pinned = on; }
                KEY_ESC => { self.strip.shown = false; self.strip.pinned = false; }
                _ => {}
            }
        }
        let scale = self.win.st.scale.max(1) as f64;
        if let Some((_, y)) = self.win.st.pointer_at {
            let y = y * scale;
            if y <= 2.0 * scale || (self.strip.shown && y < self.strip.h as f64) {
                self.strip.shown = true;
                self.strip.until = n + STRIP_LINGER_NS;
            }
        }
        let live = (self.opts.panel.capture_live("mic"), self.opts.panel.capture_live("camera"));
        if live != self.strip.live {
            self.strip.live = live;
            self.strip.shown = true;
            self.strip.until = n + 3 * STRIP_LINGER_NS;
        }
        if self.strip.shown && !self.strip.pinned && n > self.strip.until { self.strip.shown = false; }
        for (x, y) in std::mem::take(&mut self.win.st.clicks) {
            let (x, y) = (x * scale, y * scale);
            if !self.strip.shown || y >= self.strip.h as f64 { continue; }
            match self.strip.buttons.iter().position(|&(a, b)| x >= a as f64 && x < b as f64) {
                Some(0) => { self.opts.panel.toggle_overlay(); }
                Some(1) => if self.sender.is_some() { self.opts.panel.request(Action::Disconnect); },
                Some(2) => { if self.opts.panel.input_available() { self.opts.panel.set_input_on(!self.opts.panel.input_on()); } }
                Some(3) => if self.sender.is_some() { self.opts.panel.request(Action::ToggleMic); },
                Some(4) => if self.sender.is_some() { self.opts.panel.request(Action::ToggleCamera); },
                Some(5) => { self.strip.shown = false; self.strip.pinned = false; }
                _ => {}
            }
        }
        self.win.st.set_cursor_visible(self.strip.shown);
    }

    /// Send the keyboard and mouse to the sender while control is on. Returns true while forwarding, so the
    /// local shortcuts and the strip stay out of the way.
    fn forward_input(&mut self, n: u64) -> bool {
        let want = self.opts.panel.input_on() && self.sess.is_some();
        let st = &mut self.win.st;
        let keys = std::mem::take(&mut st.raw_keys);
        let buttons = std::mem::take(&mut st.raw_buttons);
        let axes = std::mem::take(&mut st.axes);
        let moved = std::mem::take(&mut st.moved);
        let lost = std::mem::take(&mut st.focus_lost);
        let at = st.pointer_at;
        let size = if st.size.0 > 0 { (st.size.0 as f64, st.size.1 as f64) } else { (self.buf.0 as f64 / st.scale.max(1) as f64, self.buf.1 as f64 / st.scale.max(1) as f64) };
        let send = |c: Control| { if let Some(s) = &self.sess { let _ = s.link.ctl.send(&c); } };
        // the chord works in both modes
        let mut toggled = false;
        let mut forwarded = Vec::new();
        for (code, down) in keys {
            if self.fwd.chord.key(code, down) { toggled = true; self.fwd.keys.remove(&code); continue; }
            // swallow the release of the chord's Esc, and anything pressed before control began
            if self.fwd.active { forwarded.push((code, down)); }
        }
        if toggled && (want || self.opts.panel.input_available()) { let _ = self.opts.panel.set_input_on(!self.opts.panel.input_on()); }
        let want = self.opts.panel.input_on() && self.sess.is_some();
        if want && !self.fwd.active {
            self.fwd.active = true;
            self.fwd.chord.clear();
            self.fwd.ptr.reset();
            self.win.set_shortcuts_inhibit(true);
            self.strip.shown = false;
            self.strip.pinned = false;
            self.win.st.set_cursor_visible(false);
            send(Control::InputActive { on: true });
            if let Some((x, y)) = at { send(Control::InputPtr { x: crate::input::norm(x, size.0), y: crate::input::norm(y, size.1) }); }
            self.fwd.rel = self.opts.panel.input_rel() && self.win.set_pointer_lock(true);
            self.fwd.rel_rem = (0.0, 0.0);
            return true;
        }
        if !want && self.fwd.active {
            self.fwd.keys.clear();
            self.fwd.buttons.clear();
            self.fwd.active = false;
            self.fwd.rel = false;
            self.win.set_pointer_lock(false);
            self.win.set_shortcuts_inhibit(false);
            send(Control::InputRelease {});
            send(Control::InputActive { on: false });
            self.fwd.ptr.reset();
            self.win.st.keys.clear();
            return false;
        }
        if !self.fwd.active { return false; }
        self.win.st.keys.clear();
        self.win.st.clicks.clear();
        if lost {
            self.fwd.keys.clear();
            self.fwd.buttons.clear();
            send(Control::InputRelease {});
            return true;
        }
        for (code, down) in forwarded {
            if let Some((u, p)) = crate::input::key_to_hid(code) {
                if down { self.fwd.keys.insert(code); } else { self.fwd.keys.remove(&code); }
                send(Control::InputKey { u, p, d: down });
            }
        }
        if self.fwd.rel {
            let mut d = (0.0, 0.0);
            for (x, y) in std::mem::take(&mut self.win.st.rel) { d.0 += x; d.1 += y; }
            let rem = &mut self.fwd.rel_rem;
            rem.0 += d.0 / size.0 * 65535.0;
            rem.1 += d.1 / size.1 * 65535.0;
            let (ix, iy) = (rem.0.trunc() as i32, rem.1.trunc() as i32);
            rem.0 -= ix as f64; rem.1 -= iy as f64;
            if ix != 0 || iy != 0 { send(Control::InputRel { dx: ix, dy: iy }); }
        } else if moved || self.fwd.ptr.has_pending() {
            if let Some((x, y)) = at {
                let p = (crate::input::norm(x, size.0), crate::input::norm(y, size.1));
                if let Some((x, y)) = self.fwd.ptr.offer(p, n) { send(Control::InputPtr { x, y }); }
            }
        }
        if !self.fwd.rel { if let Some((x, y)) = self.fwd.ptr.flush(n) { send(Control::InputPtr { x, y }); } }
        for (code, down) in buttons {
            if let Some(b) = crate::input::button_to_wire(code) {
                if down { self.fwd.buttons.insert(code); } else { self.fwd.buttons.remove(&code); }
                send(Control::InputBtn { b, d: down });
            }
        }
        let (mut dx, mut dy) = (0, 0);
        for (ax, ay, wheel) in axes { dx += crate::input::scroll_units(ax, wheel); dy += crate::input::scroll_units(ay, wheel); }
        if dx != 0 || dy != 0 { send(Control::InputScroll { dx, dy }); }
        true
    }

    /// Rebuild the strip image if its content changed.
    fn update_strip(&mut self) {
        let (bw, bh) = self.buf;
        let s = (bh as usize / 360).max(1); // 8 px per dot at 2880 px: a 104 px (52 pt) bar
        let hz = 1e9 / self.period_ns.max(1) as f64;
        let left = match (&self.sas, &self.sender) {
            (Some((_, n)), _) => format!("PANELIN5K   PAIRING WITH {n}"),
            (None, Some(n)) if self.opts.panel.input_available() => format!("PANELIN5K   {n}   {hz:.2} HZ   CTRL+ALT+SHIFT+ESC: {}", if self.opts.panel.input_on() { "GIVE KEYBOARD AND MOUSE BACK" } else { "CONTROL SENDER" }),
            (None, Some(n)) => format!("PANELIN5K   {n}   {hz:.2} HZ"),
            (None, None) => format!("PANELIN5K   {}   WAITING FOR SENDER", self.opts.name),
        };
        let pn = &self.opts.panel;
        let (mic, cam) = ((pn.capture_available("mic"), pn.capture_enabled("mic"), pn.capture_live("mic")), (pn.capture_available("camera"), pn.capture_enabled("camera"), pn.capture_live("camera")));
        let left = match (mic.2, cam.2) {
            (true, true) => format!("{left}   MIC AND CAMERA LIVE"),
            (true, false) => format!("{left}   MIC LIVE"),
            (false, true) => format!("{left}   CAMERA LIVE"),
            _ => left,
        };
        let overlay = self.opts.panel.overlay();
        let connected = self.sender.is_some();
        let (can_input, input) = (self.opts.panel.input_available(), self.opts.panel.input_on());
        let key = format!("{left}|{overlay}|{connected}|{can_input}|{input}|{mic:?}|{cam:?}|{bw}x{bh}");
        if key == self.strip.key { return; }
        let buttons = [
            font::Button { label: if overlay { "OVERLAY ON".into() } else { "OVERLAY OFF".into() }, on: overlay, enabled: true },
            font::Button { label: "DISCONNECT".into(), on: false, enabled: connected },
            font::Button { label: if input { "CONTROLLING SENDER".into() } else { "CONTROL SENDER".into() }, on: input, enabled: can_input },
            font::Button { label: if mic.1 { "MIC ON".into() } else { "MIC OFF".into() }, on: mic.1, enabled: connected && mic.0 },
            font::Button { label: if cam.1 { "CAMERA ON".into() } else { "CAMERA OFF".into() }, on: cam.1, enabled: connected && cam.0 },
            font::Button { label: "HIDE".into(), on: false, enabled: true },
        ];
        let (im, ranges) = font::strip(bw as usize, s, &left, &buttons);
        self.strip.h = im.h as i32;
        self.strip.buttons = ranges;
        self.gpu.set_strip(&im);
        self.strip.key = key;
    }

    fn handle(&mut self, c: Cmd) {
        match c {
            Cmd::Begin(link) => {
                if self.sess.is_some() { self.end_session(); }
                self.gen += 1;
                self.gpu.clear_canvas();
                self.newest = None;
                self.tot = Meter::default();
                self.sec = Meter::default();
                self.canvas_dumped = false;
                self.period_ns = 1_000_000_000 / link.hz.max(1) as u64;
                self.sess = Some(Sess { link, last_presented: 0, started_ns: now_ns(), skips: SkipClassifier::default() });
            }
            Cmd::Frame(up) => self.upload(up),
            Cmd::Sas(s) => self.sas = s,
            Cmd::Sender(s) => { self.win.set_idle_inhibit(s.is_some()); self.sender = s; }
        }
    }

    fn upload(&mut self, up: Upload) {
        let t0 = now_ns();
        self.gpu.apply(&up.rects, up.owned.as_ref().map_or(std::ptr::null(), |v| v.as_ptr()));
        let fence = unsafe { glFenceSync(GL_SYNC_GPU_COMMANDS_COMPLETE, 0) };
        unsafe { glFlush() };
        let submit = (now_ns() - t0) as f64 / 1e6;
        self.pending.push_back(Pending { fence, _leases: up.leases, _owned: up.owned, t_recv: t0 });
        let copy = up.copy_ns as f64 / 1e6;
        for m in [&mut self.sec, &mut self.tot] { m.applied += 1; m.bytes += up.bytes; m.direct += up.direct; m.copy.push(copy); m.submit.push(submit); }
        if let Some(s) = self.sess.as_mut() { self.newest = Some((up.seq, up.rx_ns)); s.skips.applied(up.seq, now_ns()); }
        if let Some(d) = self.opts.dump.clone() {
            if d.seq == up.seq && self.sess.is_some() && !self.canvas_dumped {
                self.canvas_dumped = true;
                self.reap(true);
                let (x, y, w, h) = d.crop;
                let (w, h) = (w.min(self.gpu.w - x), h.min(self.gpu.h - y));
                let rgb = self.gpu.read_canvas(x, y, w, h);
                match png::write_rgb(&d.path, w as usize, h as usize, &rgb) {
                    Ok(()) => log::info!("dumped canvas crop {x},{y} {w}x{h} after seq {} to {}", up.seq, d.path.display()),
                    Err(e) => log::warn!("canvas dump: {e}"),
                }
            }
        }
    }

    /// Return ring space of frames the GPU has finished reading (all of them with `wait`).
    fn reap(&mut self, wait: bool) {
        while let Some(p) = self.pending.front() {
            let r = unsafe { glClientWaitSync(p.fence, GL_SYNC_FLUSH_COMMANDS_BIT, if wait { 1_000_000_000 } else { 0 }) };
            if r != GL_ALREADY_SIGNALED && r != GL_CONDITION_SATISFIED { break; }
            let gpu = (now_ns() - p.t_recv) as f64 / 1e6;
            for m in [&mut self.sec, &mut self.tot] { m.gpu.push(gpu); }
            unsafe { glDeleteSync(p.fence) };
            self.pending.pop_front(); // drops the leases: ring space is free again
        }
    }

    fn to_mono(&self, t: u64) -> u64 {
        let clk = self.win.st.pclock as libc::clockid_t;
        if clk == libc::CLOCK_MONOTONIC { return t; }
        let mut ts = libc::timespec { tv_sec: 0, tv_nsec: 0 };
        unsafe { libc::clock_gettime(clk, &mut ts) };
        let other = ts.tv_sec as u64 * 1_000_000_000 + ts.tv_nsec as u64;
        (t as i128 + now_ns() as i128 - other as i128).max(0) as u64
    }

    fn feedback(&mut self) {
        for ev in std::mem::take(&mut self.win.st.events) {
            match ev {
                wl::PresentEv::Presented { d, t_ns, refresh_ns, flags } => {
                    let t = self.to_mono(t_ns);
                    self.feedbacks += 1;
                    if flags & 0x8 != 0 { self.zero_copy += 1; }
                    if refresh_ns > 0 { self.period_ns = refresh_ns as u64; }
                    self.last_vblank_ns = t;
                    let gen = self.gen;
                    if let Some(s) = self.sess.as_mut() {
                        if d.gen == gen && d.seq > s.last_presented {
                            let lat = t.saturating_sub(d.rx_ns);
                            let (sup, late) = s.skips.presented(d.seq, t, self.period_ns);
                            s.link.stats.set_refresh(self.period_ns);
                            s.link.stats.presented(lat, sup, late);
                            for m in [&mut self.sec, &mut self.tot] { m.presented += 1; m.superseded += sup; m.late += late; m.lat.push(lat as f64 / 1e6); m.wait.push(d.commit_ns.saturating_sub(d.rx_ns) as f64 / 1e6); m.pres.push(t.saturating_sub(d.commit_ns) as f64 / 1e6); }
                            let _ = s.link.ctl.send(&Control::FramePresented { seq: d.seq, present_ns: t });
                            s.last_presented = d.seq;
                        }
                    }
                }
                wl::PresentEv::Discarded => self.discarded += 1,
            }
        }
        if let Some(s) = &self.sess {
            let n = now_ns();
            if self.last_vblank_ns > 0 && n - self.last_vblank_msg >= 1_000_000_000 {
                self.last_vblank_msg = n;
                let _ = s.link.ctl.send(&Control::Vblank { period_ns: self.period_ns, last_ns: self.last_vblank_ns });
            }
        }
    }

    fn roll_meter(&mut self) {
        let n = now_ns();
        let dt = (n - self.sec_start) as f64 / 1e9;
        if dt < 1.0 { return; }
        self.sec_start = n;
        let m = &mut self.sec;
        let (l50, l95) = (pct(&mut m.lat, 0.5), pct(&mut m.lat, 0.95));
        let (c50, s50, g50, g95) = (pct(&mut m.copy, 0.5), pct(&mut m.submit, 0.5), pct(&mut m.gpu, 0.5), pct(&mut m.gpu, 0.95));
        let (tp, ta, ts, tl) = (self.tot.presented, self.tot.applied, self.tot.superseded, self.tot.late);
        let share = |n: u64| if ta > 0 { n as f64 * 100.0 / ta as f64 } else { 0.0 };
        let hz = 1e9 / self.period_ns.max(1) as f64;
        let direct = if m.bytes > 0 { m.direct as f64 * 100.0 / m.bytes as f64 } else { 0.0 };
        self.overlay_text = vec![
            format!("PANELIN5K  {}", self.sender.as_deref().unwrap_or("-")),
            format!("DISPLAY {hz:.2} HZ   UPDATES {:.1}/S   APPLIED {:.1}/S", m.presented as f64 / dt, m.applied as f64 / dt),
            format!("APPLIED {ta}  PRESENTED {tp}  SUPERSEDED {ts} ({:.2}%)  LATE {tl} ({:.2}%)", share(ts), share(tl)),
            format!("LATENCY RX-PRESENT P50 {l50:.1} P95 {l95:.1} MS"),
            format!("{:.2} GBIT/S   RX INTO PBO {direct:.0}%", m.bytes as f64 * 8.0 / dt / 1e9),
            format!("COPY {c50:.2}  SUBMIT {s50:.2}  GPU DONE {g50:.2}/{g95:.2} MS"),
            self.sess.as_ref().map_or_else(|| "AUDIO -".to_string(), |s| audio_line(s.link.stats.audio())),
            "O: HIDE   F1: CONTROLS".to_string(),
        ];
        if self.sess.is_some() {
            log::debug!("render: refresh {hz:.2} Hz, {:.1} updates/s, {:.1} applied/s, superseded {} late {}, lat p50 {l50:.2} p95 {l95:.2} ms, copy {c50:.2} submit {s50:.2} gpu {g50:.2}/{g95:.2} ms, {:.2} Gbit/s",
                m.presented as f64 / dt, m.applied as f64 / dt, m.superseded, m.late, m.bytes as f64 * 8.0 / dt / 1e9);
        }
        *m = Meter::default();
    }

    fn end_session(&mut self) {
        let Some(s) = self.sess.take() else { return };
        self.reap(true);
        let secs = (now_ns() - s.started_ns) as f64 / 1e9;
        let st = s.link.stats.totals(); // active/idle time is kept by the session's Stats
        let hz = 1e9 / self.period_ns.max(1) as f64;
        let t = &mut self.tot;
        let share = |n: u64| if t.applied > 0 { n as f64 * 100.0 / t.applied as f64 } else { 0.0 };
        let (sh_s, sh_l) = (share(t.superseded), share(t.late));
        log::info!(
            "render summary: {secs:.1}s total, {:.1}s active, {:.1}s idle; display refresh {hz:.2} Hz; {:.2} updates/s over active time; \
             applied {} presented {} superseded {} ({sh_s:.2}%) late {} ({sh_l:.2}%); recv->present ms p50 {:.2} p95 {:.2} p99 {:.2}, \
             frame-thread copy ms mean {:.2} p50 {:.2} p95 {:.2}, rx into PBO {:.1}%, render submit ms mean {:.2} p95 {:.2}, gpu done ms p50 {:.2} p95 {:.2} p99 {:.2}, \
             rx->commit ms p50 {:.2} p95 {:.2}, commit->present ms p50 {:.2} p95 {:.2}, {:.2} Gbit/s, feedbacks {} discarded {} zero_copy {}",
            st.active_secs, st.idle_secs(), st.active_updates_per_s, t.applied, t.presented, t.superseded, t.late,
            pct(&mut t.lat, 0.5), pct(&mut t.lat, 0.95), pct(&mut t.lat, 0.99),
            mean(&t.copy), pct(&mut t.copy, 0.5), pct(&mut t.copy, 0.95), if t.bytes > 0 { t.direct as f64 * 100.0 / t.bytes as f64 } else { 0.0 },
            mean(&t.submit), pct(&mut t.submit, 0.95),
            pct(&mut t.gpu, 0.5), pct(&mut t.gpu, 0.95), pct(&mut t.gpu, 0.99),
            pct(&mut t.wait, 0.5), pct(&mut t.wait, 0.95), pct(&mut t.pres, 0.5), pct(&mut t.pres, 0.95),
            t.bytes as f64 * 8.0 / secs / 1e9, self.feedbacks, self.discarded, self.zero_copy);
        self.gen += 1;
        self.newest = None;
    }

    /// Rebuild the screen/overlay image if what it shows changed; returns where to draw it.
    fn update_image(&mut self, canvas: bool) -> Option<(i32, i32)> {
        let (bw, bh) = self.buf;
        let k = (bh as usize / 180).max(1); // 16 at 2880 px
        // What to draw: the bitmap-font overlay, or one of the two screens (proportional text like the macOS receiver).
        enum Scr { Overlay(Vec<Line>), Sas(String, String), Idle(String, String) }
        let (key, scr, center): (String, Scr, bool) = if let Some((code, name)) = &self.sas {
            (format!("sas {code} {name} {bw}x{bh}"), Scr::Sas(code.clone(), name.clone()), true)
        } else if canvas {
            if !self.opts.panel.overlay() { return None; }
            let s = (k * 3 / 8).max(1);
            (format!("ov {:?} {bw}", self.overlay_text), Scr::Overlay(self.overlay_text.iter().map(|t| Line::new(t.clone(), s, [255, 255, 255, 255])).collect()), false)
        } else {
            let status = match &self.sender { Some(n) => format!("Connected: {n}, starting"), None => "Waiting for a sender".into() };
            (format!("idle {} {status} {bw}x{bh}", self.opts.name), Scr::Idle(self.opts.name.clone(), status), true)
        };
        if key != self.image_key {
            let im = match scr {
                Scr::Sas(code, name) => text::pairing_screen(self.buf, &name, &code, "Type this code on the sender to connect it."),
                Scr::Idle(name, status) => text::idle_screen(self.buf, &name, &status, "Connect a Thunderbolt cable and choose this iMac in Panelin5K on the other computer."),
                Scr::Overlay(lines) => raster(&lines, (k / 2).max(2) * 4, [0, 0, 0, 180], false),
            };
            self.gpu.set_image(&im);
            self.image_key = key;
        }
        let (w, h) = self.gpu.image_size()?;
        Some(if center { ((bw - w as i32) / 2, (bh - h as i32) / 2) } else { (k as i32 * 2, k as i32 * 2) })
    }

    fn present(&mut self) {
        let want = self.win.buffer_size(self.buf);
        if want != self.buf {
            unsafe { wl_egl_window_resize(self.ewin, want.0, want.1, 0, 0) };
            self.win.surface.set_buffer_scale(self.win.st.scale.max(1));
            log::info!("window resized to {}x{} px (fullscreen {})", want.0, want.1, self.win.st.fullscreen);
            self.buf = want;
            self.image_key.clear();
        }
        let canvas = self.sas.is_none() && self.sess.is_some() && self.newest.is_some();
        let mut at = self.update_image(canvas);
        if self.strip.shown {
            self.update_strip();
            // Keep the stats overlay clear of the strip.
            if canvas { if let Some(a) = at.as_mut() { a.1 += self.strip.h; } }
        }
        let bg = [0.0, 0.0, 0.0]; // black like the macOS receiver
        self.gpu.draw_window(self.buf, canvas, bg, at, self.strip.shown);
        let kind = if self.sas.is_some() { "sas" } else if canvas { "session" } else { "idle" };
        let full = self.buf == (self.gpu.w, self.gpu.h);
        let ready = full && (kind != "session" || (self.newest.map_or(0, |n| n.0) >= 120 && self.opts.panel.overlay()));
        if let Some(prefix) = self.opts.dump_screens.clone() {
            if ready && !self.dumped.contains(&kind) {
                self.dumped.push(kind);
                let (w, h, rgb) = self.gpu.read_window(self.buf, 4);
                let p = PathBuf::from(format!("{}-{kind}.png", prefix.display()));
                match png::write_rgb(&p, w, h, &rgb) { Ok(()) => log::info!("dumped {kind} screen to {}", p.display()), Err(e) => log::warn!("screen dump: {e}") }
            }
        }
        let (seq, rx_ns) = if canvas { self.newest.unwrap() } else { (0, 0) };
        self.win.request_frame(wl::FbData { gen: if canvas { self.gen } else { 0 }, seq, rx_ns, commit_ns: now_ns() });
        self.drawn_seq = self.newest.map(|n| n.0);
        self.last_commit = now_ns();
        unsafe { eglSwapBuffers(self.egl.0, self.egl.1) };
    }

    fn destroy(&mut self) {
        // Close the ring first: an allocation that races with the teardown must not hand out space in a mapping
        // that is about to go away (SIGSEGV in GlCanvas::apply at shutdown, 2026-11-23).
        self.ring.close();
        self.reap(true);
        // Video readers may still hold leases (a read in progress into the mapped ring): give the session
        // teardown up to 1 s to drop them before the mapping goes away with the EGL context.
        let t = std::time::Instant::now();
        while !self.ring.is_empty() && t.elapsed() < Duration::from_secs(1) { std::thread::sleep(Duration::from_millis(5)); }
        if !self.ring.is_empty() { log::warn!("renderer: ring still leased at shutdown; leaving the GL context alive"); return; }
        unsafe {
            eglMakeCurrent(self.egl.0, std::ptr::null_mut(), std::ptr::null_mut(), std::ptr::null_mut());
            eglDestroySurface(self.egl.0, self.egl.1);
            eglDestroyContext(self.egl.0, self.egl.2);
            wl_egl_window_destroy(self.ewin);
            eglTerminate(self.egl.0);
        }
        self.win.top.destroy();
        let _ = self.win.conn.flush();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn closed_ring_hands_out_nothing() {
        let mut mem = vec![0u8; 1000];
        let ring = Ring { base: mem.as_mut_ptr() as usize, size: 1000, live: Mutex::new(VecDeque::new()), cv: Condvar::new(), closed: AtomicBool::new(false) };
        let (stop, dead) = (AtomicBool::new(false), AtomicBool::new(false));
        let a = ring.alloc(100, Duration::from_millis(10), &stop, &dead).expect("open ring allocates");
        ring.close();
        assert!(ring.try_alloc(100).is_none());
        assert!(ring.alloc(100, Duration::from_millis(10), &stop, &dead).is_none());
        assert!(!ring.is_empty(), "the allocation made before close is still tracked");
        ring.free(a);
        assert!(ring.is_empty());
    }
    #[test]
    fn ring_is_fifo_and_wraps() {
        let mut q = VecDeque::new();
        let s = 100;
        assert_eq!(Ring::fit(&q, 40, s), Some(0)); q.push_back((0, 40, false));
        assert_eq!(Ring::fit(&q, 40, s), Some(40)); q.push_back((40, 40, false));
        assert_eq!(Ring::fit(&q, 40, s), None); // 80+40 > 100 and head is 0
        q.pop_front();
        assert_eq!(Ring::fit(&q, 40, s), Some(0)); q.push_back((0, 40, false)); // wrap
        assert_eq!(Ring::fit(&q, 1, s), None); // tail 40 meets head 40
        q.pop_front();
        assert_eq!(Ring::fit(&q, 60, s), Some(40)); // only [0,40) is live
        assert_eq!(Ring::fit(&q, 101, s), None);
    }

    #[test]
    fn ring_frees_out_of_order_and_leases_release() {
        let mut mem = vec![0u8; 1000];
        let ring = Arc::new(Ring { base: mem.as_mut_ptr() as usize, size: 1000, live: Mutex::new(VecDeque::new()), cv: Condvar::new(), closed: AtomicBool::new(false) });
        let a = Lease::new(&ring, ring.try_alloc(400).unwrap());
        let b = Lease::new(&ring, ring.try_alloc(400).unwrap());
        assert!(ring.try_alloc(400).is_none());
        drop(b); // freed out of order: space only comes back once the head goes too
        assert!(ring.try_alloc(400).is_none());
        let b2 = a.clone();
        drop(a);
        assert!(ring.try_alloc(400).is_none(), "a clone still holds the head");
        drop(b2);
        assert!(ring.is_empty());
        assert_eq!(ring.try_alloc(1000), Some(0));
    }
}
