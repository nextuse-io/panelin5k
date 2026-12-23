// SPDX-License-Identifier: GPL-3.0-only
//! Screen capture (first version): `ext-image-copy-capture-v1` of one wl_output into wl_shm buffers,
//! on its own thread. Damage is tracked per buffer: a buffer is handed to the compositor with the union
//! of all damage reported since that buffer was last filled, so only changed regions are copied, and every
//! delivered frame carries the compositor's damage (the diff candidates). The compositor may hold a
//! capture until the content changes, so a static screen costs nothing.
//! dma-buf capture straight into GPU memory comes with the GPU path.
use crate::link::now_ns;
use crate::Res;
use std::os::fd::{AsFd, FromRawFd, OwnedFd};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError, Sender};
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};
use wayland_client::globals::{registry_queue_init, GlobalListContents};
use wayland_client::protocol::{wl_buffer, wl_output, wl_registry, wl_shm, wl_shm_pool};
use wayland_client::{delegate_noop, Connection, Dispatch, EventQueue, Proxy, QueueHandle, WEnum};
use wayland_protocols::wp::linux_dmabuf::zv1::client::{zwp_linux_buffer_params_v1 as dparams, zwp_linux_dmabuf_v1 as dmabuf};
use wayland_protocols::ext::image_capture_source::v1::client::{
    ext_image_capture_source_v1 as source, ext_output_image_capture_source_manager_v1 as osm,
};
use wayland_protocols::ext::image_copy_capture::v1::client::{
    ext_image_copy_capture_frame_v1 as frame, ext_image_copy_capture_manager_v1 as ccm,
    ext_image_copy_capture_session_v1 as session,
};

pub type Rect = (i32, i32, i32, i32);

/// One mmap'ed shm buffer, readable from any thread.
pub struct Mapping { ptr: *mut u8, len: usize }
unsafe impl Send for Mapping {}
unsafe impl Sync for Mapping {}
impl Mapping {
    /// The pixels. Only read a buffer the capture thread handed over and that was not returned yet.
    pub fn bytes(&self) -> &[u8] { unsafe { std::slice::from_raw_parts(self.ptr, self.len) } }
}
impl Drop for Mapping {
    fn drop(&mut self) { unsafe { libc::munmap(self.ptr as *mut _, self.len) }; }
}

/// Where the capture thread spends its time (sums since the start; the stream loop reads per-second deltas).
#[derive(Default)]
pub struct CapStats {
    /// Frames delivered.
    pub n: AtomicU64,
    /// Sum of the time from `capture()` to `ready` (the compositor rendering and copying), ns.
    pub wait_ready_ns: AtomicU64,
    /// Sum of the time waiting for a free buffer, ns.
    pub wait_free_ns: AtomicU64,
    /// Sum of the time from one `ready` to the next `capture()` request (our own turnaround), ns.
    pub gap_ns: AtomicU64,
    /// Sum of the damaged area the compositor reported, in pixels.
    pub damage_px: AtomicU64,
}

pub struct CapturedFrame {
    pub buf: usize,
    /// Compositor damage since the previous frame of the session (buffer coordinates).
    pub damage: Vec<Rect>,
    /// Presentation time of the captured content (CLOCK_MONOTONIC), else the time it was ready.
    pub ts_ns: u64,
    /// When the capture thread saw `ready`, and when the stream loop took the frame up (sender clock).
    pub ready_ns: u64,
    pub seen_ns: u64,
    /// The capture also made a finished full-frame NV12 plane for this buffer (`CaptureHandle::plane`) and did not read the
    /// BGRA pixels of the changed tiles back: `damage` is then exact enough to skip the CPU tile diff. Always false here.
    pub nv12: bool,
}

/// Stops the capture thread and waits until its Wayland objects are destroyed. Drop it (or call `shutdown`)
/// **before** removing the captured output: Hyprland 0.56 crashes (SEGV in `CScreenshareFrame::transform`)
/// when a capture frame is requested for an output that is already gone.
pub struct Stopper { stop: Arc<AtomicBool>, thread: Mutex<Option<JoinHandle<()>>> }

impl Stopper {
    pub fn shutdown(&self) {
        self.stop.store(true, Ordering::SeqCst);
        if let Some(t) = self.thread.lock().unwrap().take() {
            // The thread polls with a short timeout, so this is quick; never hang the exit on it.
            let deadline = Instant::now() + Duration::from_secs(3);
            while !t.is_finished() && Instant::now() < deadline { std::thread::sleep(Duration::from_millis(10)); }
            if t.is_finished() { let _ = t.join(); }
        }
    }
}
impl Drop for Stopper { fn drop(&mut self) { self.shutdown(); } }

pub struct CaptureHandle {
    pub w: usize,
    pub h: usize,
    pub stride: usize,
    pub swap_rb: bool,
    pub maps: Arc<Vec<Mapping>>,
    pub frames: Receiver<Result<CapturedFrame, String>>,
    /// Give a buffer back to the capture thread once it is no longer read.
    pub free: Sender<usize>,
    pub stopper: Arc<Stopper>,
    pub stats: Arc<CapStats>,
    /// Captured into GPU dma-bufs (the compositor does not read the frame back itself).
    pub dmabuf: bool,
    /// The dma-bufs are Intel X-tiled: read them through `convert::Image { xtiled: true }`.
    pub xtiled: bool,
}

impl CaptureHandle {
    /// The NV12 plane of buffer `buf` (Y, then interleaved CbCr, rows `w` bytes long), if the capture converted it itself.
    pub fn plane(&self, _buf: usize) -> Option<&[u8]> { None }
    /// A capture that skips reading BGRA pixels back (frames flagged `nv12`) makes them up on request: called before the
    /// frame loop reads the BGRA pixels of `rects` from buffer `buf`. Here every pixel is always there.
    pub fn prepare_bgra(&self, _buf: usize, _rects: &[Rect]) {}
    /// True when `prepare_bgra` can leave pixels out until asked: the frame loop then re-sends lossy tiles whose pixels it cannot compare.
    pub fn lazy_bgra(&self) -> bool { false }
}

#[derive(Default)]
struct State {
    /// (proxy, name from wl_output v4, registry global id)
    outputs: Vec<(wl_output::WlOutput, Option<String>, u32)>,
    size: Option<(u32, u32)>,
    shm_formats: Vec<wl_shm::Format>,
    /// dma-buf constraints: the device (dev_t) and (fourcc, modifiers) the compositor can fill.
    dmabuf_dev: Option<u64>,
    dmabuf_formats: Vec<(u32, Vec<u64>)>,
    constraints_done: bool,
    stopped: bool,
    damage: Vec<Rect>,
    present_ns: Option<u64>,
    ready: bool,
    failed: Option<u32>,
}

impl Dispatch<wl_registry::WlRegistry, GlobalListContents> for State {
    fn event(_: &mut Self, _: &wl_registry::WlRegistry, _: wl_registry::Event, _: &GlobalListContents, _: &Connection, _: &QueueHandle<Self>) {}
}
impl Dispatch<wl_output::WlOutput, usize> for State {
    fn event(s: &mut Self, _: &wl_output::WlOutput, ev: wl_output::Event, i: &usize, _: &Connection, _: &QueueHandle<Self>) {
        if let wl_output::Event::Name { name } = ev { s.outputs[*i].1 = Some(name); }
    }
}
impl Dispatch<session::ExtImageCopyCaptureSessionV1, ()> for State {
    fn event(s: &mut Self, _: &session::ExtImageCopyCaptureSessionV1, ev: session::Event, _: &(), _: &Connection, _: &QueueHandle<Self>) {
        match ev {
            session::Event::BufferSize { width, height } => s.size = Some((width, height)),
            session::Event::ShmFormat { format: WEnum::Value(f) } => s.shm_formats.push(f),
            session::Event::DmabufDevice { device } => {
                if device.len() >= 8 { s.dmabuf_dev = Some(u64::from_ne_bytes(device[..8].try_into().unwrap())); }
            }
            session::Event::DmabufFormat { format, modifiers } => {
                let m = modifiers.chunks_exact(8).map(|c| u64::from_ne_bytes(c.try_into().unwrap())).collect();
                s.dmabuf_formats.push((format, m));
            }
            session::Event::Done => s.constraints_done = true,
            session::Event::Stopped => s.stopped = true,
            _ => {}
        }
    }
}
impl Dispatch<frame::ExtImageCopyCaptureFrameV1, ()> for State {
    fn event(s: &mut Self, _: &frame::ExtImageCopyCaptureFrameV1, ev: frame::Event, _: &(), _: &Connection, _: &QueueHandle<Self>) {
        match ev {
            frame::Event::Damage { x, y, width, height } => s.damage.push((x, y, width, height)),
            frame::Event::PresentationTime { tv_sec_hi, tv_sec_lo, tv_nsec } => {
                s.present_ns = Some((((tv_sec_hi as u64) << 32) | tv_sec_lo as u64) * 1_000_000_000 + tv_nsec as u64);
            }
            frame::Event::Ready => s.ready = true,
            frame::Event::Failed { reason } => s.failed = Some(match reason { WEnum::Value(r) => r as u32, WEnum::Unknown(u) => u }),
            _ => {}
        }
    }
}
delegate_noop!(State: ignore wl_shm::WlShm);
delegate_noop!(State: wl_shm_pool::WlShmPool);
delegate_noop!(State: ignore wl_buffer::WlBuffer);
delegate_noop!(State: ignore dmabuf::ZwpLinuxDmabufV1);
delegate_noop!(State: ignore dparams::ZwpLinuxBufferParamsV1);
delegate_noop!(State: osm::ExtOutputImageCaptureSourceManagerV1);
delegate_noop!(State: source::ExtImageCaptureSourceV1);
delegate_noop!(State: ccm::ExtImageCopyCaptureManagerV1);

// ---- dma-buf capture: the compositor blits on the GPU into buffers we allocate (linear, via gbm), so it
// never reads the 59 MB frame back into shared memory itself. We map the buffers for reading.
#[link(name = "gbm")]
extern "C" {
    fn gbm_create_device(fd: libc::c_int) -> *mut libc::c_void;
    fn gbm_device_destroy(dev: *mut libc::c_void);
    fn gbm_bo_create(dev: *mut libc::c_void, w: u32, h: u32, format: u32, flags: u32) -> *mut libc::c_void;
    fn gbm_bo_get_fd(bo: *mut libc::c_void) -> libc::c_int;
    fn gbm_bo_get_stride(bo: *mut libc::c_void) -> u32;
    fn gbm_bo_create_with_modifiers(dev: *mut libc::c_void, w: u32, h: u32, format: u32, modifiers: *const u64, count: u32) -> *mut libc::c_void;
    fn gbm_bo_get_modifier(bo: *mut libc::c_void) -> u64;
    fn gbm_bo_destroy(bo: *mut libc::c_void);
}
const GBM_BO_USE_RENDERING: u32 = 4;
const GBM_BO_USE_LINEAR: u32 = 16;
const DRM_FORMAT_XRGB8888: u32 = 0x3432_5258;
const DRM_FORMAT_ARGB8888: u32 = 0x3432_5241;
const DRM_FORMAT_XBGR8888: u32 = 0x3432_4258;
const DRM_FORMAT_ABGR8888: u32 = 0x3432_4241;
const DRM_MOD_LINEAR: u64 = 0;
const DRM_MOD_INVALID: u64 = 0x00ff_ffff_ffff_ffff;
/// I915_FORMAT_MOD_X_TILED: the layout the CPU can read with a plain address calculation (convert::Image::off).
const DRM_MOD_X_TILED: u64 = 0x0100_0000_0000_0001;
const DMA_BUF_IOCTL_SYNC: libc::c_ulong = 0x4008_6200;
const DMA_BUF_SYNC_READ_START: u64 = 1;
const DMA_BUF_SYNC_READ_END: u64 = 1 | 4;

/// The gbm device and buffers of a dma-buf capture; released with the capture thread.
struct DmaSet { drm_fd: libc::c_int, dev: *mut libc::c_void, bos: Vec<*mut libc::c_void>, fds: Vec<libc::c_int> }
impl DmaSet {
    fn sync(&self, i: usize, flags: u64) { unsafe { libc::ioctl(self.fds[i], DMA_BUF_IOCTL_SYNC, &flags as *const u64) }; }
}
impl Drop for DmaSet {
    fn drop(&mut self) {
        unsafe {
            for &fd in &self.fds { libc::close(fd); }
            for &bo in &self.bos { gbm_bo_destroy(bo); }
            if !self.dev.is_null() { gbm_device_destroy(self.dev); }
            if self.drm_fd >= 0 { libc::close(self.drm_fd); }
        }
    }
}

/// The render node for the compositor's dev_t (which may name the card node of the same GPU).
fn render_node(dev: u64) -> Option<String> {
    let (maj, min) = (libc::major(dev), libc::minor(dev));
    let dir = std::fs::read_dir("/dev/dri").ok()?;
    let mut nodes: Vec<String> = dir.filter_map(|e| e.ok()).map(|e| e.file_name().to_string_lossy().to_string()).collect();
    nodes.sort();
    for n in &nodes {
        use std::os::unix::fs::MetadataExt;
        let path = format!("/dev/dri/{n}");
        if std::fs::metadata(&path).map(|m| m.rdev() == dev).unwrap_or(false) {
            if n.starts_with("renderD") { return Some(path); }
            // a card node: the render node of the same device sits next to it in sysfs
            if let Ok(rd) = std::fs::read_dir(format!("/sys/dev/char/{maj}:{min}/device/drm")) {
                for e in rd.filter_map(|e| e.ok()) {
                    let name = e.file_name().to_string_lossy().to_string();
                    if name.starts_with("renderD") { return Some(format!("/dev/dri/{name}")); }
                }
            }
        }
    }
    None
}

/// Allocates `n` linear dma-bufs of `w`x`h` in the first format the compositor offers (with a linear or
/// implicit modifier) and wraps them as wl_buffers. Returns the set, buffers, mappings, stride, format and R/B swap.
#[allow(clippy::type_complexity)]
fn make_dmabufs(st: &State, dmabuf: &dmabuf::ZwpLinuxDmabufV1, qh: &QueueHandle<State>, w: usize, h: usize, n: usize, xtiled: bool)
    -> Res<(DmaSet, Vec<wl_buffer::WlBuffer>, Vec<Mapping>, usize, bool, bool)> {
    let dev = st.dmabuf_dev.ok_or("the compositor offered no dma-buf device")?;
    let node = render_node(dev).ok_or("no render node for the compositor's dma-buf device")?;
    let (fourcc, swap_rb) = [(DRM_FORMAT_XRGB8888, false), (DRM_FORMAT_ARGB8888, false), (DRM_FORMAT_XBGR8888, true), (DRM_FORMAT_ABGR8888, true)]
        .into_iter().find(|(f, _)| st.dmabuf_formats.iter().any(|(g, m)| g == f && if xtiled { m.contains(&DRM_MOD_X_TILED) } else { m.contains(&DRM_MOD_LINEAR) || m.contains(&DRM_MOD_INVALID) }))
        .ok_or_else(|| format!("no {} 8-bit RGB dma-buf format offered (got {:?})", if xtiled { "X-tiled" } else { "linear" }, st.dmabuf_formats))?;
    let cpath = std::ffi::CString::new(node.clone())?;
    let drm_fd = unsafe { libc::open(cpath.as_ptr(), libc::O_RDWR | libc::O_CLOEXEC) };
    if drm_fd < 0 { return Err(format!("cannot open {node}: {}", std::io::Error::last_os_error()).into()); }
    let mut set = DmaSet { drm_fd, dev: std::ptr::null_mut(), bos: Vec::new(), fds: Vec::new() };
    set.dev = unsafe { gbm_create_device(drm_fd) };
    if set.dev.is_null() { return Err(format!("gbm cannot use {node}").into()); }
    let (mut bufs, mut maps, mut stride, mut is_x) = (Vec::new(), Vec::new(), 0usize, false);
    for _ in 0..n {
        // Experiment only (the CPU cannot read a tiled buffer): PANELIN5K_DMABUF_MODIFIER=<hex> allocates that layout.
        let want_mod = std::env::var("PANELIN5K_DMABUF_MODIFIER").ok().and_then(|v| u64::from_str_radix(v.trim_start_matches("0x"), 16).ok()).filter(|m| *m != 0)
            .or(if xtiled { Some(DRM_MOD_X_TILED) } else { None });
        let bo = unsafe {
            match want_mod {
                Some(m) => gbm_bo_create_with_modifiers(set.dev, w as u32, h as u32, fourcc, &m as *const u64, 1),
                None => gbm_bo_create(set.dev, w as u32, h as u32, fourcc, GBM_BO_USE_RENDERING | GBM_BO_USE_LINEAR),
            }
        };
        if bo.is_null() { return Err("gbm cannot allocate a linear buffer".into()); }
        set.bos.push(bo);
        let fd = unsafe { gbm_bo_get_fd(bo) };
        if fd < 0 { return Err("gbm_bo_get_fd failed".into()); }
        set.fds.push(fd);
        stride = unsafe { gbm_bo_get_stride(bo) } as usize;
        let len = stride * h;
        let ptr = unsafe { libc::mmap(std::ptr::null_mut(), len, libc::PROT_READ, libc::MAP_SHARED, fd, 0) };
        if ptr == libc::MAP_FAILED { return Err(format!("cannot map the dma-buf: {}", std::io::Error::last_os_error()).into()); }
        maps.push(Mapping { ptr: ptr as *mut u8, len });
        let params = dmabuf.create_params(qh, ());
        use std::os::fd::BorrowedFd;
        let modifier = if want_mod.is_some() { unsafe { gbm_bo_get_modifier(bo) } } else { 0 };
        if xtiled && modifier != DRM_MOD_X_TILED { return Err(format!("gbm gave modifier {modifier:x}, not X-tiled").into()); }
        is_x = modifier == DRM_MOD_X_TILED;
        params.add(unsafe { BorrowedFd::borrow_raw(fd) }, 0, 0, stride as u32, (modifier >> 32) as u32, modifier as u32);
        bufs.push(params.create_immed(w as i32, h as i32, fourcc, dparams::Flags::empty(), qh, ()));
        params.destroy();
    }
    Ok((set, bufs, maps, stride, swap_rb, is_x))
}

/// Names of the compositor's outputs (for `--list-outputs` and error messages).
pub fn output_names() -> Res<Vec<String>> {
    let conn = Connection::connect_to_env()?;
    let (globals, mut q) = registry_queue_init::<State>(&conn)?;
    let qh = q.handle();
    let mut st = State::default();
    bind_outputs(&globals, &qh, &mut st);
    q.roundtrip(&mut st)?;
    Ok(st.outputs.into_iter().filter_map(|o| o.1).collect())
}

fn bind_outputs(globals: &wayland_client::globals::GlobalList, qh: &QueueHandle<State>, st: &mut State) {
    let list: Vec<(u32, u32)> = globals.contents().with_list(|l| l.iter().filter(|g| g.interface == "wl_output").map(|g| (g.name, g.version)).collect());
    for (name, version) in list {
        let i = st.outputs.len();
        let o = globals.registry().bind::<wl_output::WlOutput, _, _>(name, version.min(4), qh, i);
        st.outputs.push((o, None, name));
    }
}

/// Starts capturing `output` (waits up to 5 s for it to appear) with `nbufs` buffers.
pub fn spawn(output: &str, cursors: bool, nbufs: usize) -> Res<CaptureHandle> {
    let (init_tx, init_rx) = mpsc::channel::<Result<(usize, usize, usize, bool, Arc<Vec<Mapping>>, bool, bool), String>>();
    let (ftx, frx) = mpsc::channel();
    let (free_tx, free_rx) = mpsc::channel::<usize>();
    let output = output.to_string();
    let stop = Arc::new(AtomicBool::new(false));
    let st2 = stop.clone();
    let stats = Arc::new(CapStats::default());
    let stats2 = stats.clone();
    let t = std::thread::Builder::new().name("capture".into()).spawn(move || {
        if let Err(e) = run(&output, cursors, nbufs, &init_tx, &ftx, free_rx, &st2, &stats2) {
            let msg = e.to_string();
            if init_tx.send(Err(msg.clone())).is_err() && !st2.load(Ordering::SeqCst) { let _ = ftx.send(Err(msg)); }
        }
    })?;
    let stopper = Arc::new(Stopper { stop, thread: Mutex::new(Some(t)) });
    let (w, h, stride, swap_rb, maps, dmabuf, xtiled) = init_rx.recv_timeout(Duration::from_secs(10)).map_err(|_| "capture did not start")??;
    for i in 0..nbufs { free_tx.send(i)?; }
    Ok(CaptureHandle { w, h, stride, swap_rb, maps, frames: frx, free: free_tx, stopper, stats, dmabuf, xtiled })
}

/// Reads and dispatches Wayland events for up to `timeout_ms` (never blocks longer, unlike blocking_dispatch).
fn pump(q: &mut EventQueue<State>, st: &mut State, timeout_ms: i32) -> Res<()> {
    use std::os::fd::AsRawFd;
    q.dispatch_pending(st)?;
    q.flush()?;
    if let Some(g) = q.prepare_read() {
        let mut p = libc::pollfd { fd: g.connection_fd().as_raw_fd(), events: libc::POLLIN, revents: 0 };
        if unsafe { libc::poll(&mut p, 1, timeout_ms) } > 0 {
            match g.read() {
                Ok(_) => {}
                Err(wayland_client::backend::WaylandError::Io(e)) if e.kind() == std::io::ErrorKind::WouldBlock => {}
                Err(e) => return Err(e.into()),
            }
        }
    }
    q.dispatch_pending(st)?;
    Ok(())
}

type InitTx = Sender<Result<(usize, usize, usize, bool, Arc<Vec<Mapping>>, bool, bool), String>>;

#[allow(clippy::too_many_arguments)]
fn run(output: &str, cursors: bool, nbufs: usize, init: &InitTx, frames: &Sender<Result<CapturedFrame, String>>, free: Receiver<usize>, stop: &AtomicBool, stats: &CapStats) -> Res<()> {
    let conn = Connection::connect_to_env().map_err(|e| format!("no Wayland session ({e}); is WAYLAND_DISPLAY set?"))?;
    let (globals, mut q) = registry_queue_init::<State>(&conn)?;
    let qh = q.handle();
    let mut st = State::default();
    let shm: wl_shm::WlShm = globals.bind(&qh, 1..=1, ())?;
    let osm: osm::ExtOutputImageCaptureSourceManagerV1 = globals.bind(&qh, 1..=1, ())
        .map_err(|_| "the compositor has no ext-image-capture-source-v1 (Hyprland >= 0.50 needed)")?;
    let ccm: ccm::ExtImageCopyCaptureManagerV1 = globals.bind(&qh, 1..=1, ())
        .map_err(|_| "the compositor has no ext-image-copy-capture-v1 (Hyprland >= 0.50 needed)")?;

    let dmabuf_global: Option<dmabuf::ZwpLinuxDmabufV1> = globals.bind(&qh, 3..=4, ()).ok();

    // Find the output by name; a headless output created a moment ago may need a few registry events.
    let deadline = Instant::now() + Duration::from_secs(5);
    // A removed output with the same name (the previous session's PANELIN5K) can linger in the registry list
    // until its global_remove is processed: take the newest global with that name that is still listed after
    // another round trip. Capturing a removed output crashes Hyprland 0.56.
    let out = loop {
        for o in st.outputs.drain(..) { if o.0.version() >= 3 { o.0.release(); } }
        bind_outputs(&globals, &qh, &mut st);
        q.roundtrip(&mut st)?;
        q.roundtrip(&mut st)?;
        let live: Vec<u32> = globals.contents().with_list(|l| l.iter().filter(|g| g.interface == "wl_output").map(|g| g.name).collect());
        if let Some(o) = st.outputs.iter().filter(|o| o.1.as_deref() == Some(output) && live.contains(&o.2)).max_by_key(|o| o.2) { break o.0.clone(); }
        if Instant::now() > deadline {
            let names: Vec<String> = st.outputs.iter().filter_map(|o| o.1.clone()).collect();
            return Err(format!("no output named {output} (have: {})", names.join(", ")).into());
        }
        std::thread::sleep(Duration::from_millis(100));
        q.roundtrip(&mut st)?;
    };

    let src = osm.create_source(&out, &qh, ());
    let opts = if cursors { ccm::Options::PaintCursors } else { ccm::Options::empty() };
    let sess = ccm.create_session(&src, opts, &qh, ());
    let deadline = Instant::now() + Duration::from_secs(5);
    while !st.constraints_done && !st.stopped {
        if Instant::now() > deadline { return Err("no buffer constraints from the compositor".into()); }
        pump(&mut q, &mut st, 50)?;
    }
    if st.stopped { return Err("capture session stopped before it started".into()); }
    if std::env::var_os("PANELIN5K_DEBUG").is_some() {
        eprintln!("capture: constraints: size {:?}, shm {:?}, dma-buf device {:?}", st.size, st.shm_formats, st.dmabuf_dev);
        for (f, m) in &st.dmabuf_formats { eprintln!("capture:   dma-buf format {:?} modifiers {:x?}", String::from_utf8_lossy(&f.to_le_bytes()), m); }
    }
    let (w, h) = st.size.ok_or("no buffer size from the compositor")?;
    let (w, h) = (w as usize, h as usize);
    // PANELIN5K_CAPTURE: auto (default: X-tiled dma-buf, else shared memory), xtiled, linear (alias dmabuf), shm.
    // A LINEAR dma-buf was slower than shared memory (21 against 35 fps in `examples/captest`), but an X-tiled one lets
    // the compositor blit on the GPU instead of reading 59 MB back: 60 fps and half the time to ready (8.3 against
    // 16.7 ms). The CPU reads the tiled buffer directly (convert::Image { xtiled }).
    let mode = std::env::var("PANELIN5K_CAPTURE").unwrap_or_default();
    let mut dma: Option<DmaSet> = None;
    let (mut maps, mut bufs, mut pools) = (Vec::new(), Vec::new(), Vec::new());
    let (mut stride, mut swap_rb, mut xtiled) = (w * 4, false, false);
    if mode != "shm" {
        let want_x = !matches!(mode.as_str(), "linear" | "dmabuf");
        let r = match &dmabuf_global {
            Some(g) => make_dmabufs(&st, g, &qh, w, h, nbufs, want_x),
            None => Err("the compositor has no zwp_linux_dmabuf_v1".into()),
        };
        match r {
            Ok((set, b, m, sd, sw, x)) => { dma = Some(set); bufs = b; maps = m; stride = sd; swap_rb = sw; xtiled = x; }
            Err(e) => {
                if mode != "auto" && !mode.is_empty() { return Err(format!("dma-buf capture: {e}").into()); }
                eprintln!("capture: dma-buf not usable ({e}); using shared memory");
            }
        }
    }
    if dma.is_none() {
        // Memory order B,G,R,X (xrgb/argb little-endian) preferred; R,G,B,X (xbgr/abgr) is swizzled later.
        let (fmt, sw) = [(wl_shm::Format::Xrgb8888, false), (wl_shm::Format::Argb8888, false), (wl_shm::Format::Xbgr8888, true), (wl_shm::Format::Abgr8888, true)]
            .into_iter().find(|(f, _)| st.shm_formats.contains(f))
            .ok_or_else(|| format!("no 8-bit RGB shm format offered (got {:?})", st.shm_formats))?;
        swap_rb = sw;
        stride = w * 4;
        let size = stride * h;
        for _ in 0..nbufs {
            let fd = unsafe {
                let fd = libc::memfd_create(c"panelin5k-capture".as_ptr(), libc::MFD_CLOEXEC);
                if fd < 0 { return Err(std::io::Error::last_os_error().into()); }
                OwnedFd::from_raw_fd(fd)
            };
            use std::os::fd::AsRawFd;
            if unsafe { libc::ftruncate(fd.as_raw_fd(), size as libc::off_t) } != 0 { return Err(std::io::Error::last_os_error().into()); }
            let ptr = unsafe { libc::mmap(std::ptr::null_mut(), size, libc::PROT_READ | libc::PROT_WRITE, libc::MAP_SHARED, fd.as_raw_fd(), 0) };
            if ptr == libc::MAP_FAILED { return Err(std::io::Error::last_os_error().into()); }
            maps.push(Mapping { ptr: ptr as *mut u8, len: size });
            let pool = shm.create_pool(fd.as_fd(), size as i32, &qh, ());
            bufs.push(pool.create_buffer(0, w as i32, h as i32, stride as i32, fmt, &qh, ()));
            pools.push(pool);
        }
    }
    let maps = Arc::new(maps);
    init.send(Ok((w, h, stride, swap_rb, maps.clone(), dma.is_some(), xtiled)))?;

    // The loop never sends a request on a stopped session (Hyprland crashes on that), and every exit path
    // destroys the frame, session, source and buffers and waits for the compositor before returning.
    let r = capture_loop(&mut q, &mut st, &qh, &sess, &bufs, w, h, nbufs, frames, &free, stop, stats, dma.as_ref());
    sess.destroy();
    src.destroy();
    for b in &bufs { b.destroy(); }
    for p in &pools { p.destroy(); }
    let _ = q.roundtrip(&mut st);
    r
}

#[allow(clippy::too_many_arguments)]
fn capture_loop(q: &mut EventQueue<State>, st: &mut State, qh: &QueueHandle<State>, sess: &session::ExtImageCopyCaptureSessionV1,
                bufs: &[wl_buffer::WlBuffer], w: usize, h: usize, nbufs: usize, frames: &Sender<Result<CapturedFrame, String>>,
                free: &Receiver<usize>, stop: &AtomicBool, stats: &CapStats, dma: Option<&DmaSet>) -> Res<()> {
    // Damage each buffer still lacks; None = whole buffer (never filled).
    let mut owed: Vec<Option<Vec<Rect>>> = vec![None; nbufs];
    let mut retry: Option<usize> = None;
    let mut failures = 0u32;
    let mut last_ready = Instant::now();
    // Debug knob for experiments: wait this long after each frame before asking for the next one.
    let delay = Duration::from_micros(std::env::var("PANELIN5K_CAP_DELAY_US").ok().and_then(|v| v.parse().ok()).unwrap_or(0));
    let mut reading = vec![false; nbufs]; // dma-buf: CPU read access started and not ended
    loop {
        if !delay.is_zero() { std::thread::sleep(delay); }
        let t_free = Instant::now();
        let i = match retry.take() {
            Some(i) => i,
            None => loop {
                if stop.load(Ordering::SeqCst) { return Ok(()); }
                match free.recv_timeout(Duration::from_millis(50)) {
                    Ok(i) => break i,
                    Err(RecvTimeoutError::Timeout) => pump(q, st, 0)?,
                    Err(RecvTimeoutError::Disconnected) => return Ok(()),
                }
            },
        };
        stats.wait_free_ns.fetch_add(t_free.elapsed().as_nanos() as u64, Ordering::Relaxed);
        if let (Some(d), true) = (dma, reading[i]) { d.sync(i, DMA_BUF_SYNC_READ_END); reading[i] = false; }
        // Catch a `stopped` that arrived meanwhile: never create a frame on a stopped session. A round trip
        // makes sure every event the compositor sent before now is processed, but it blocks until a busy
        // compositor answers (several ms while it renders and copies a big frame), and the request would then
        // miss the next vblank. In a running stream (the last frame was ready a moment ago) only dispatch
        // what has already arrived; after an idle spell take the round trip.
        if last_ready.elapsed() > Duration::from_millis(100) { q.roundtrip(st)?; } else { pump(q, st, 0)?; }
        if st.stopped { return Err("capture session stopped (output removed?)".into()); }
        if stop.load(Ordering::SeqCst) { return Ok(()); }
        let f = sess.create_frame(qh, ());
        f.attach_buffer(&bufs[i]);
        match &owed[i] {
            None => f.damage_buffer(0, 0, w as i32, h as i32),
            Some(rs) => for &(x, y, rw, rh) in rs { if rw > 0 && rh > 0 { f.damage_buffer(x.max(0), y.max(0), rw, rh) } },
        }
        st.damage.clear(); st.present_ns = None; st.ready = false; st.failed = None;
        f.capture();
        let t_req = Instant::now();
        stats.gap_ns.fetch_add(t_req.duration_since(last_ready.min(t_req)).as_nanos() as u64, Ordering::Relaxed);
        // The compositor may hold the capture until the content changes: wait in short steps.
        while !st.ready && st.failed.is_none() && !st.stopped && !stop.load(Ordering::SeqCst) { pump(q, st, 50)?; }
        last_ready = Instant::now();
        stats.wait_ready_ns.fetch_add(last_ready.duration_since(t_req).as_nanos() as u64, Ordering::Relaxed);
        f.destroy();
        if stop.load(Ordering::SeqCst) { return Ok(()); }
        // Failure reason 2 means the session stopped; it can arrive before the session's `stopped` event.
        if st.stopped || st.failed == Some(2) { st.stopped = true; return Err("capture session stopped (output removed?)".into()); }
        if let Some(r) = st.failed {
            if r == 1 { return Err("capture failed: buffer constraints changed (output resized?)".into()); }
            failures += 1;
            if failures > 200 { return Err(format!("capture keeps failing (reason {r})").into()); }
            std::thread::sleep(Duration::from_millis(5));
            retry = Some(i);
            continue;
        }
        failures = 0;
        if let Some(d) = dma { d.sync(i, DMA_BUF_SYNC_READ_START); reading[i] = true; }
        let damage = std::mem::take(&mut st.damage);
        stats.n.fetch_add(1, Ordering::Relaxed);
        stats.damage_px.fetch_add(damage.iter().map(|r| (r.2.max(0) as u64) * (r.3.max(0) as u64)).sum::<u64>(), Ordering::Relaxed);
        for (j, o) in owed.iter_mut().enumerate() {
            if j == i { *o = Some(Vec::new()); continue; }
            if let Some(v) = o {
                v.extend_from_slice(&damage);
                if v.len() > 64 { *o = None; } // too fragmented: copy it all next time
            }
        }
        frames.send(Ok(CapturedFrame { buf: i, damage, ts_ns: st.present_ns.unwrap_or_else(now_ns), ready_ns: now_ns(), seen_ns: 0, nv12: false }))?;
    }
}
