// SPDX-License-Identifier: GPL-3.0-only
//! Screen capture on any Windows 11 PC (first version): DXGI Desktop Duplication of one output,
//! on its own thread. Hardware agnostic: the D3D11 device is created on the adapter that owns the
//! output (Intel, AMD or NVIDIA, laptop iGPU or dGPU), so no vendor API is involved.
//!
//! Same contract as the Linux capture (`linux/sender/src/capture.rs`), so the shared frame loop in
//! `stream.rs` runs unchanged: a few CPU buffers, each handed over with the damage that changed
//! since it was last filled. One persistent staging texture always holds the latest desktop; only
//! the dirty rectangles are copied GPU -> staging (`CopySubresourceRegion`) and staging -> buffer
//! (`memcpy` per row), so a mostly static screen costs almost nothing.
//! Not yet: pointer compositing (Desktop Duplication delivers the pointer separately), and the
//! D3D11 compute tile diff / NV12 conversion that replaces the CPU path.
use crate::link::now_ns;
use crate::Res;
use std::cell::UnsafeCell;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::mpsc::{self, Receiver, Sender, SyncSender};
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};
use windows::core::Interface;
use windows::Win32::Foundation::{HMODULE, RECT, WAIT_OBJECT_0};
use windows::Win32::System::Threading::{CreateEventW, WaitForSingleObject};
use windows::Win32::Graphics::Direct3D::D3D_DRIVER_TYPE_UNKNOWN;
use windows::Win32::Graphics::Direct3D11::*;
use windows::Win32::Graphics::Dxgi::Common::{DXGI_FORMAT_B8G8R8A8_UNORM, DXGI_SAMPLE_DESC};
use windows::Win32::Graphics::Dxgi::*;
use crate::convert::{self, Image};
use crate::gpudiff::{candidates, tiles_to_rects, GpuDiff, TILE};
use crate::gpunv12::{GpuNv12, PATCH_MAX};
use crate::pointer::Shape;

pub type Rect = (i32, i32, i32, i32); // x, y, w, h

const BUFFERS: usize = 4;
/// Run the exact GPU diff when DXGI's dirty area is at least 1/N of the frame.
const GPU_DIFF_MIN_FRACTION: u64 = 8;
/// When the exact diff confirms at least this many quarters of DXGI's dirty area as changed (full-screen video),
/// it costs more than it saves: leave it out for the next `GPU_DIFF_BACKOFF` large updates, then try again.
const GPU_DIFF_USELESS_QUARTERS: u64 = 3;
const GPU_DIFF_BACKOFF: u32 = 30;
/// Threads for the copy out of the staging texture, and the size from which they are worth starting.
const COPY_THREADS: usize = 4;
const COPY_PARALLEL_PX: u64 = 1 << 20;
/// Staging textures in the read-back ring (GPU path): the capture thread issues the GPU copy of frame N into one and goes back to
/// Desktop Duplication, while the read-back thread waits for the copy of an earlier frame and copies it into a frame buffer.
const SLOTS_MAX: usize = 8;
fn ring_slots() -> usize { std::env::var("P5K_CAP_SLOTS").ok().and_then(|s| s.parse().ok()).filter(|n| (1..=SLOTS_MAX).contains(n)).unwrap_or(3) }

/// A CPU frame buffer: written by the capture thread while the stream loop does not hold it, read by the stream loop afterwards.
pub struct Mapping { data: UnsafeCell<Box<[u8]>> }
unsafe impl Send for Mapping {}
unsafe impl Sync for Mapping {}
impl Mapping {
    fn new(len: usize) -> Self { Self { data: UnsafeCell::new(vec![0u8; len].into_boxed_slice()) } }
    /// The pixels (BGRA). Only read a buffer the capture thread handed over and that was not returned yet.
    pub fn bytes(&self) -> &[u8] { unsafe { &*self.data.get() } }
    #[allow(clippy::mut_from_ref)]
    unsafe fn bytes_mut(&self) -> &mut [u8] { &mut *self.data.get() }
}

/// Where the capture thread spends its time (sums since the start; the stream loop reads per-second deltas).
#[derive(Default)]
pub struct CapStats {
    pub n: AtomicU64,
    /// Sum of the time `AcquireNextFrame` waited for a new frame, ns.
    pub wait_ready_ns: AtomicU64,
    /// Sum of the time frames were skipped for lack of a free buffer (counted per skipped frame as 0), ns.
    pub wait_free_ns: AtomicU64,
    /// Sum of the GPU copy + readback time per delivered frame, ns.
    pub gap_ns: AtomicU64,
    /// Sum of the damaged area, in pixels.
    pub damage_px: AtomicU64,
    /// Sum of the GPU diff time (copy into the GPU frame, compute, read-back of the tile mask, commit), ns.
    pub gpu_ns: AtomicU64,
    /// Sum of the area DXGI reported as dirty (before the exact GPU diff), in pixels.
    pub dxgi_px: AtomicU64,
    /// How many frames ran the exact GPU diff.
    pub gpu_runs: AtomicU64,
}

pub struct CapturedFrame {
    pub buf: usize,
    /// Damage since the previous delivered frame (buffer coordinates).
    pub damage: Vec<Rect>,
    pub ts_ns: u64,
    pub ready_ns: u64,
    pub seen_ns: u64,
    /// The GPU converted the whole frame to NV12 (`CaptureHandle::plane`) and the BGRA pixels were not read back; `damage` is
    /// what changed, so the stream loop skips its CPU tile diff.
    pub nv12: bool,
}

/// Stops the capture thread and waits for it.
pub struct Stopper { stop: Arc<AtomicBool>, thread: Mutex<Option<JoinHandle<()>>> }
impl Stopper {
    pub fn shutdown(&self) {
        self.stop.store(true, Ordering::SeqCst);
        if let Some(t) = self.thread.lock().unwrap().take() {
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
    /// Desktop Duplication delivers B8G8R8A8: no swap.
    pub swap_rb: bool,
    pub maps: Arc<Vec<Mapping>>,
    pub frames: Receiver<Result<CapturedFrame, String>>,
    /// Give a buffer back to the capture thread once it is no longer read.
    pub free: Sender<usize>,
    pub stopper: Arc<Stopper>,
    pub stats: Arc<CapStats>,
    pub dmabuf: bool,
    pub xtiled: bool,
    /// The exact GPU tile diff is running (else DXGI's rectangles are used).
    pub gpu_diff: bool,
    /// Present when the GPU converts full frames to NV12 itself (each buffer then carries a plane after its BGRA pixels).
    pub fetch: Option<Arc<Fetch>>,
}

impl CaptureHandle {
    /// The NV12 plane of buffer `buf` (Y, then interleaved CbCr; rows `w` bytes long), valid for a frame flagged `nv12`.
    pub fn plane(&self, buf: usize) -> Option<&[u8]> {
        self.fetch.as_ref().map(|_| &self.maps[buf].bytes()[self.stride * self.h..])
    }
    /// Fills in the BGRA pixels of `rects` in buffer `buf` that a GPU-converted frame left out, from the latest desktop copy.
    /// Call it before reading BGRA pixels of a buffer.
    pub fn prepare_bgra(&self, buf: usize, rects: &[Rect]) {
        if let Some(f) = &self.fetch { f.prepare(buf, rects, &self.maps, self.stride); }
    }
    /// True when BGRA pixels can be missing until `prepare_bgra` asks for them.
    pub fn lazy_bgra(&self) -> bool { self.fetch.is_some() }
}

/// Lazy BGRA for GPU-converted frames. A buffer's `pending` tiles hold desktop damage its BGRA pixels have not caught up with.
/// The capture thread catches a buffer up when it fills it with a BGRA frame; `prepare` does it for the tiles a reader asks for.
pub struct Fetch {
    ctx: ID3D11DeviceContext,
    cur: ID3D11Texture2D,
    stage: ID3D11Texture2D,
    pending: Arc<Mutex<Vec<Vec<bool>>>>,
    /// Per buffer: where it shows the pointer.
    drawn: Arc<Mutex<Vec<Option<Rect>>>>,
    ptr: Arc<Mutex<Option<(Arc<Shape>, i32, i32)>>>,
    /// One fetch at a time: they share `stage`.
    io: Mutex<()>,
    w: usize,
    h: usize,
}

fn tiles_touching(r: Rect, w: usize, h: usize, bits: &mut [bool]) {
    let m = candidates(&[r], w, h);
    for (b, t) in bits.iter_mut().zip(m) { if t != 0 { *b = true; } }
}

impl Fetch {
    fn prepare(&self, buf: usize, rects: &[Rect], maps: &Arc<Vec<Mapping>>, stride: usize) {
        let _io = self.io.lock().unwrap();
        let (tx, ty) = (self.w.div_ceil(TILE), self.h.div_ceil(TILE));
        let n = tx * ty;
        let want = candidates(rects, self.w, self.h);
        let mut take = vec![false; n];
        {
            // Clear the flags before reading the desktop copy: damage that arrives meanwhile sets them again.
            let mut p = self.pending.lock().unwrap();
            for i in 0..n { if want[i] != 0 && p[buf][i] { take[i] = true; p[buf][i] = false; } }
        }
        if !take.iter().any(|&t| t) { return; }
        // The pointer is not in the desktop copy. Where this buffer shows it, and where it should, tiles are fetched whole and the pointer drawn once.
        let want_ptr = self.ptr.lock().unwrap().clone().and_then(|(s, x, y)| s.rect(x, y, self.w, self.h).map(|r| (s, x, y, r)));
        let old = self.drawn.lock().unwrap()[buf];
        let touches = |r: Rect, bits: &[bool]| { let mut t = vec![false; n]; tiles_touching(r, self.w, self.h, &mut t); t.iter().zip(bits).any(|(a, b)| *a && *b) };
        let involved = want_ptr.as_ref().map_or(false, |p| touches(p.3, &take)) || old.map_or(false, |r| touches(r, &take));
        if involved {
            if let Some(p) = &want_ptr { tiles_touching(p.3, self.w, self.h, &mut take); }
            if let Some(r) = old { tiles_touching(r, self.w, self.h, &mut take); }
        }
        let rects = tiles_to_rects(&take, tx, ty, self.w, self.h);
        copy_rects(&self.ctx, &self.stage, &self.cur, &rects);
        let mut m = D3D11_MAPPED_SUBRESOURCE::default();
        if unsafe { self.ctx.Map(&self.stage, 0, D3D11_MAP_READ, 0, Some(&mut m)) }.is_err() { return; }
        let dst = unsafe { maps[buf].bytes_mut() };
        unsafe { copy_out(&mut dst[..stride * self.h], stride, m.pData as *const u8, m.RowPitch as usize, &rects) };
        unsafe { self.ctx.Unmap(&self.stage, 0) };
        if involved {
            let mut dr = self.drawn.lock().unwrap();
            dr[buf] = None;
            if let Some((s, x, y, r)) = want_ptr { s.draw(&mut dst[..stride * self.h], stride, self.w, self.h, x, y); dr[buf] = Some(r); }
        }
    }
}

// ---------- outputs ----------

#[derive(Debug, Clone)]
pub struct OutputInfo {
    pub index: usize,
    pub adapter: u32,
    pub output: u32,
    pub adapter_name: String,
    pub name: String,
    pub w: i32,
    pub h: i32,
    pub x: i32,
    pub y: i32,
}

impl OutputInfo { pub fn primary(&self) -> bool { self.x == 0 && self.y == 0 } }

fn wstr(w: &[u16]) -> String { String::from_utf16_lossy(&w[..w.iter().position(|&c| c == 0).unwrap_or(w.len())]) }

/// Desktop coordinates are DPI-virtualised for a process that is not DPI aware (a 2560x1600 panel at 200 % reads as
/// 1280x800) while Desktop Duplication always delivers physical pixels. Declare the process per-monitor aware (once)
/// before any size is read. Harmless if the host app already did it.
fn dpi_aware() {
    static ONCE: std::sync::Once = std::sync::Once::new();
    ONCE.call_once(|| unsafe { windows_sys::Win32::UI::HiDpi::SetProcessDpiAwarenessContext(-4isize as _); }); // PER_MONITOR_AWARE_V2
}

/// Every output of every adapter that is attached to the desktop.
pub fn list_outputs() -> Res<Vec<OutputInfo>> {
    dpi_aware();
    let factory: IDXGIFactory1 = unsafe { CreateDXGIFactory1()? };
    let mut v = Vec::new();
    let mut a = 0;
    while let Ok(adapter) = unsafe { factory.EnumAdapters1(a) } {
        let adesc = unsafe { adapter.GetDesc1()? };
        let mut o = 0;
        while let Ok(out) = unsafe { adapter.EnumOutputs(o) } {
            let d = unsafe { out.GetDesc()? };
            if d.AttachedToDesktop.as_bool() {
                let r = d.DesktopCoordinates;
                v.push(OutputInfo { index: v.len(), adapter: a, output: o, adapter_name: wstr(&adesc.Description), name: wstr(&d.DeviceName),
                    w: r.right - r.left, h: r.bottom - r.top, x: r.left, y: r.top });
            }
            o += 1;
        }
        a += 1;
    }
    Ok(v)
}

/// `sel`: an index from the list, or part of the device name (`\\.\DISPLAY2`) or adapter name. None: the output that
/// already has the receiver's size (the virtual display), else an error that lists what exists.
pub fn pick_output(sel: Option<&str>, want: (usize, usize)) -> Res<OutputInfo> {
    let outs = list_outputs()?;
    let listing = || outs.iter().map(|o| format!("  {}: {} {}x{} at {},{} ({})", o.index, o.name, o.w, o.h, o.x, o.y, o.adapter_name)).collect::<Vec<_>>().join("\n");
    match sel {
        Some(s) => {
            if let Ok(i) = s.parse::<usize>() { if let Some(o) = outs.get(i) { return Ok(o.clone()); } }
            let l = s.to_lowercase();
            outs.iter().find(|o| o.name.to_lowercase().contains(&l) || o.adapter_name.to_lowercase().contains(&l)).cloned()
                .ok_or_else(|| format!("no output matches {s}; outputs:\n{}", listing()).into())
        }
        None => outs.iter().find(|o| (o.w as usize, o.h as usize) == want).cloned()
            .ok_or_else(|| format!("no output is {}x{} (the receiver's size); pass --output N to capture another one. Outputs:\n{}", want.0, want.1, listing()).into()),
    }
}


// ---------- the capture thread ----------

type Keep = (ID3D11Device, ID3D11DeviceContext, IDXGIOutput1);

struct Dup {
    dev: ID3D11Device,
    ctx: ID3D11DeviceContext,
    /// None only while it is being replaced: a lost duplication is let go before the next one is made.
    dup: Option<IDXGIOutputDuplication>,
    staging: ID3D11Texture2D,
    w: usize,
    h: usize,
}

impl Dup {
    fn dup(&self) -> &IDXGIOutputDuplication { self.dup.as_ref().expect("a duplication outside a reopen") }
}

fn open(info: &OutputInfo, keep: &mut Option<Keep>) -> Res<Dup> {
    if keep.is_none() {
        let factory: IDXGIFactory1 = unsafe { CreateDXGIFactory1()? };
        let adapter = unsafe { factory.EnumAdapters1(info.adapter)? };
        let out: IDXGIOutput = unsafe { adapter.EnumOutputs(info.output)? };
        let out1: IDXGIOutput1 = out.cast()?;
        let (mut dev, mut ctx) = (None, None);
        let ia: IDXGIAdapter = adapter.cast()?;
        unsafe { D3D11CreateDevice(&ia, D3D_DRIVER_TYPE_UNKNOWN, HMODULE::default(), D3D11_CREATE_DEVICE_BGRA_SUPPORT, None, D3D11_SDK_VERSION, Some(&mut dev), None, Some(&mut ctx))? };
        // The read-back thread uses the immediate context too (Map / Unmap), so serialise the calls.
        if let Some(mt) = dev.as_ref().and_then(|d| d.cast::<ID3D11Multithread>().ok()) { unsafe { let _ = mt.SetMultithreadProtected(true); } }
        *keep = Some((dev.ok_or("no D3D11 device")?, ctx.ok_or("no D3D11 context")?, out1));
    }
    let (dev, ctx, out1) = keep.as_ref().unwrap();
    // Ask for B8G8R8A8: with HDR / advanced colour on, DXGI then tone-maps to SDR for us instead of handing over fp16.
    let dup = match out1.cast::<IDXGIOutput5>() {
        Ok(o5) => unsafe { o5.DuplicateOutput1(dev, 0, &[DXGI_FORMAT_B8G8R8A8_UNORM]) }.or_else(|_| unsafe { out1.DuplicateOutput(dev) }),
        Err(_) => unsafe { out1.DuplicateOutput(dev) },
    }.map_err(|e| format!("DuplicateOutput failed ({e}): another app may be duplicating this output, or the session is locked"))?;
    let dd = unsafe { dup.GetDesc() };
    let (w, h) = (dd.ModeDesc.Width, dd.ModeDesc.Height);
    let desc = D3D11_TEXTURE2D_DESC {
        Width: w, Height: h, MipLevels: 1, ArraySize: 1, Format: DXGI_FORMAT_B8G8R8A8_UNORM,
        SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
        Usage: D3D11_USAGE_STAGING, BindFlags: 0, CPUAccessFlags: D3D11_CPU_ACCESS_READ.0 as u32, MiscFlags: 0,
    };
    let mut staging = None;
    unsafe { dev.CreateTexture2D(&desc, None, Some(&mut staging))? };
    Ok(Dup { dev: dev.clone(), ctx: ctx.clone(), dup: Some(dup), staging: staging.ok_or("no staging texture")?, w: w as usize, h: h as usize })
}

fn clip(r: &RECT, w: usize, h: usize) -> Option<Rect> {
    let (x0, y0, x1, y1) = (r.left.max(0), r.top.max(0), r.right.min(w as i32), r.bottom.min(h as i32));
    (x1 > x0 && y1 > y0).then_some((x0, y0, x1 - x0, y1 - y0))
}

fn push_capped(v: &mut Vec<Rect>, add: &[Rect], full: Rect) {
    if v.len() == 1 && v[0] == full { return; }
    v.extend_from_slice(add);
    if v.len() > 48 { *v = vec![full]; }
}

/// Takes buffer `b`'s pending tiles (they are caught up by whoever takes them) as rectangles.
fn take_pending(pending: &Mutex<Vec<Vec<bool>>>, b: usize, w: usize, h: usize) -> Vec<Rect> {
    let mut p = pending.lock().unwrap();
    let rects = tiles_to_rects(&p[b], w.div_ceil(TILE), h.div_ceil(TILE), w, h);
    p[b].fill(false);
    rects
}

/// Writes an NV12 patch (`nv`: Y then CbCr rows of `pw` bytes, from `nv12_rect`) of the area (x, y, pw, ph; all even) into a full-frame plane.
fn put_patch(plane: &mut [u8], w: usize, h: usize, x: usize, y: usize, pw: usize, ph: usize, nv: &[u8]) {
    for r in 0..ph { plane[(y + r) * w + x..][..pw].copy_from_slice(&nv[r * pw..][..pw]); }
    for r in 0..ph / 2 { plane[w * h + (y / 2 + r) * w + x..][..pw].copy_from_slice(&nv[pw * ph + r * pw..][..pw]); }
}

fn area(rects: &[Rect]) -> u64 { rects.iter().map(|r| r.2 as u64 * r.3 as u64).sum() }

/// The same damage without overlaps (rounded out to whole tiles). A buffer collects the damage of every frame since
/// it was last filled, mostly the same region again and again: without this it is copied once per frame.
fn coalesce(rects: Vec<Rect>, w: usize, h: usize) -> Vec<Rect> {
    if rects.len() < 2 { return rects; }
    let mask: Vec<bool> = candidates(&rects, w, h).into_iter().map(|t| t != 0).collect();
    tiles_to_rects(&mask, w.div_ceil(TILE), h.div_ceil(TILE), w, h)
}

/// Copies `rects` (BGRA) from the mapped staging texture into a frame buffer, large updates on several threads.
///
/// # Safety
/// `src` must be readable for `pitch` bytes per row of the frame, and every rectangle must lie inside both.
unsafe fn copy_out(dst: &mut [u8], stride: usize, src: *const u8, pitch: usize, rects: &[Rect]) {
    let (dst_len, dst, src) = (dst.len(), dst.as_mut_ptr() as usize, src as usize);
    // The rows `from..to` of every rectangle.
    let rows = move |from: i32, to: i32| {
        for &(x, y, w, h) in rects {
            for row in y.max(from)..(y + h).min(to) {
                let (so, dof, n) = (row as usize * pitch + x as usize * 4, row as usize * stride + x as usize * 4, w as usize * 4);
                debug_assert!(dof + n <= dst_len);
                unsafe { std::ptr::copy_nonoverlapping((src + so) as *const u8, (dst + dof) as *mut u8, n) };
            }
        }
    };
    let top = rects.iter().map(|r| r.1).min().unwrap_or(0);
    let bottom = rects.iter().map(|r| r.1 + r.3).max().unwrap_or(0);
    if area(rects) < COPY_PARALLEL_PX { return rows(top, bottom); }
    let band = (bottom - top + COPY_THREADS as i32 - 1) / COPY_THREADS as i32;
    std::thread::scope(|s| {
        for i in 1..COPY_THREADS as i32 { s.spawn(move || rows(top + i * band, top + (i + 1) * band)); }
        rows(top, top + band);
    });
}

fn copy_rects(ctx: &ID3D11DeviceContext, dst: &ID3D11Texture2D, src: &ID3D11Texture2D, rects: &[Rect]) {
    for &(x, y, w, h) in rects {
        let b = D3D11_BOX { left: x as u32, top: y as u32, front: 0, right: (x + w) as u32, bottom: (y + h) as u32, back: 1 };
        unsafe { ctx.CopySubresourceRegion(dst, 0, x as u32, y as u32, 0, src, 0, Some(&b)) };
    }
}

/// The pointer as last reported by Desktop Duplication.
#[derive(Default)]
struct Ptr { shape: Option<Arc<Shape>>, x: i32, y: i32, visible: bool }
impl Ptr {
    fn rect(&self, w: usize, h: usize) -> Option<Rect> {
        if !self.visible { return None; }
        self.shape.as_ref()?.rect(self.x, self.y, w, h)
    }
}

fn read_shape(dup: &IDXGIOutputDuplication, size: u32, buf: &mut Vec<u8>) -> Option<Shape> {
    buf.resize(size as usize, 0);
    let (mut need, mut info) = (0u32, DXGI_OUTDUPL_POINTER_SHAPE_INFO::default());
    unsafe { dup.GetFramePointerShape(size, buf.as_mut_ptr() as *mut _, &mut need, &mut info) }.ok()?;
    Shape::new(info.Type, info.Width as usize, info.Height as usize, info.Pitch as usize, buf[..(need as usize).min(buf.len())].to_vec())
}

// ---------- read-back thread (GPU path) ----------

/// One frame whose GPU copy into `tex` is queued; the read-back thread finishes it.
struct Job {
    slot: usize,
    buf: usize,
    tex: ID3D11Texture2D,
    /// What to copy out of `tex` into buffer `buf`: the damage since the buffer was last filled, plus where it showed the pointer.
    todo: Vec<Rect>,
    /// Damage since the previous delivered frame.
    damage: Vec<Rect>,
    ptr: Option<(Arc<Shape>, i32, i32)>,
    ts_ns: u64,
    gpu_ms: f64,
    started: Instant,
    /// The value the fence reaches when the GPU has finished this job's copy.
    fence_value: u64,
}

struct Readback {
    /// Signalled after each queued copy; the read-back thread waits on a Windows event instead of polling the shared context.
    fence: ID3D11Fence,
    ctx4: ID3D11DeviceContext4,
    next: u64,
    jobs: SyncSender<Job>,
    slots: Receiver<usize>,
    slot_tx: Sender<usize>,
    ring: Vec<ID3D11Texture2D>,
    /// Per buffer: where it currently has the pointer drawn (written by the read-back thread).
    drawn: Arc<Mutex<Vec<Option<Rect>>>>,
}

fn make_ring(dev: &ID3D11Device, w: usize, h: usize) -> Res<Vec<ID3D11Texture2D>> {
    let desc = D3D11_TEXTURE2D_DESC {
        Width: w as u32, Height: h as u32, MipLevels: 1, ArraySize: 1, Format: DXGI_FORMAT_B8G8R8A8_UNORM,
        SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
        Usage: D3D11_USAGE_STAGING, BindFlags: 0, CPUAccessFlags: D3D11_CPU_ACCESS_READ.0 as u32, MiscFlags: 0,
    };
    (0..ring_slots()).map(|_| {
        let mut t = None;
        unsafe { dev.CreateTexture2D(&desc, None, Some(&mut t))? };
        t.ok_or_else(|| "no staging texture".into())
    }).collect()
}

#[allow(clippy::too_many_arguments)]
fn start_readback(d: &Dup, maps: &Arc<Vec<Mapping>>, stride: usize, tx: &Sender<Result<CapturedFrame, String>>,
                  stats: &Arc<CapStats>, stop: &Arc<AtomicBool>, timing: bool, drawn: &Arc<Mutex<Vec<Option<Rect>>>>) -> Res<Readback> {
    let ring = make_ring(&d.dev, d.w, d.h)?;
    let dev5: ID3D11Device5 = d.dev.cast()?;
    let ctx4: ID3D11DeviceContext4 = d.ctx.cast()?;
    let mut fence: Option<ID3D11Fence> = None;
    unsafe { dev5.CreateFence(0, D3D11_FENCE_FLAG_NONE, &mut fence)? };
    let fence = fence.ok_or("no fence")?;
    let (jobs, jobs_rx) = mpsc::sync_channel::<Job>(ring_slots());
    let (slot_tx, slots) = mpsc::channel::<usize>();
    for s in 0..ring_slots() { let _ = slot_tx.send(s); }
    let drawn = drawn.clone();
    let (ctx, maps, tx, stats, stop, slot_tx2, drawn2, w, h, fence2) =
        (d.ctx.clone(), maps.clone(), tx.clone(), stats.clone(), stop.clone(), slot_tx.clone(), drawn.clone(), d.w, d.h, fence.clone());
    std::thread::Builder::new().name("capture-readback".into())
        .spawn(move || readback_loop(jobs_rx, ctx, fence2, maps, stride, w, h, tx, slot_tx2, drawn2, stats, stop, timing))?;
    Ok(Readback { fence, ctx4, next: 0, jobs, slots, slot_tx, ring, drawn })
}

/// Waits for each queued GPU copy (polling, so the shared context is not held while the GPU works), copies the rectangles into the
/// frame buffer, draws the pointer and hands the frame over. Ends when the capture thread drops its end of the job channel.
#[allow(clippy::too_many_arguments)]
fn readback_loop(jobs: Receiver<Job>, ctx: ID3D11DeviceContext, fence: ID3D11Fence, maps: Arc<Vec<Mapping>>, stride: usize, w: usize, h: usize,
                 tx: Sender<Result<CapturedFrame, String>>, slot_tx: Sender<usize>, drawn: Arc<Mutex<Vec<Option<Rect>>>>,
                 stats: Arc<CapStats>, stop: Arc<AtomicBool>, timing: bool) {
    let (mut tm_at, mut tm_n, mut tm_gpu, mut tm_map, mut tm_copy, mut tm_px, mut tm_runs) = (Instant::now(), 0u32, 0.0f64, 0.0f64, 0.0f64, 0u64, 0u64);
    let event = match unsafe { CreateEventW(None, false, false, None) } {
        Ok(e) => e,
        Err(e) => { let _ = tx.send(Err(format!("CreateEvent: {e}"))); stop.store(true, Ordering::Relaxed); return; }
    };
    while let Ok(j) = jobs.recv() {
        let tm = Instant::now();
        // Wait for the GPU without touching the shared context; Map then returns at once.
        if unsafe { fence.GetCompletedValue() } < j.fence_value {
            let ok = unsafe { fence.SetEventOnCompletion(j.fence_value, event) }.is_ok();
            if !ok || unsafe { WaitForSingleObject(event, 2000) } != WAIT_OBJECT_0 {
                let _ = tx.send(Err("the GPU copy did not finish within 2 s".into()));
                stop.store(true, Ordering::Relaxed);
                return;
            }
        }
        let mut m = D3D11_MAPPED_SUBRESOURCE::default();
        if let Err(e) = unsafe { ctx.Map(&j.tex, 0, D3D11_MAP_READ, 0, Some(&mut m)) } {
            let _ = tx.send(Err(format!("Map: {e}")));
            stop.store(true, Ordering::Relaxed);
            return;
        }
        let map_ms = tm.elapsed().as_secs_f64() * 1e3;
        let tc = Instant::now();
        let dst = unsafe { &mut maps[j.buf].bytes_mut()[..stride * h] };
        // The rectangles are clipped to the frame, and the staging texture and the buffer both have its size.
        unsafe { copy_out(dst, stride, m.pData as *const u8, m.RowPitch as usize, &j.todo) };
        let copy_ms = tc.elapsed().as_secs_f64() * 1e3;
        unsafe { ctx.Unmap(&j.tex, 0) };
        let _ = slot_tx.send(j.slot);
        if let Some((s, x, y)) = &j.ptr {
            s.draw(dst, stride, w, h, *x, *y);
            drawn.lock().unwrap()[j.buf] = s.rect(*x, *y, w, h);
        }
        if timing {
            tm_n += 1; tm_gpu += j.gpu_ms; tm_map += map_ms; tm_copy += copy_ms; tm_px += area(&j.todo);
            if tm_at.elapsed() >= Duration::from_secs(1) {
                let n = tm_n as f64;
                let runs = stats.gpu_runs.load(Ordering::Relaxed);
                eprintln!("capture: {} frames | gpu copy+diff {:.1} ms | map wait {:.1} ms | memory copy {:.1} ms ({:.1} Mpx) | diff ran {} [overlapped]", tm_n, tm_gpu / n, tm_map / n, tm_copy / n, tm_px as f64 / n / 1e6, runs - tm_runs);
                (tm_at, tm_n, tm_gpu, tm_map, tm_copy, tm_px, tm_runs) = (Instant::now(), 0, 0.0, 0.0, 0.0, 0, runs);
            }
        }
        stats.gap_ns.fetch_add(j.started.elapsed().as_nanos() as u64, Ordering::Relaxed);
        if tx.send(Ok(CapturedFrame { buf: j.buf, damage: j.damage, ts_ns: j.ts_ns, ready_ns: now_ns(), seen_ns: 0, nv12: false })).is_err() {
            stop.store(true, Ordering::Relaxed);
            return;
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn run(info: OutputInfo, maps: Arc<Vec<Mapping>>, stride: usize, tx: Sender<Result<CapturedFrame, String>>, free: Receiver<usize>,
       stats: Arc<CapStats>, stop: Arc<AtomicBool>, ready: Sender<Result<(usize, usize, bool, Option<Arc<Fetch>>), String>>, use_gpu: bool) {
    let mut keep = None;
    let mut d = match open(&info, &mut keep) {
        Ok(d) => d,
        Err(e) => { let _ = ready.send(Err(e.to_string())); return; }
    };
    let mut gpu = if use_gpu { GpuDiff::new(&d.dev, &d.ctx, d.w, d.h).ok() } else { None };
    let (ntx, nty) = (d.w.div_ceil(TILE), d.h.div_ceil(TILE));
    let tiles_n = ntx * nty;
    // Per buffer: the desktop damage its BGRA pixels have not caught up with (all of it at first); where it shows the pointer; the pointer now.
    let pending: Arc<Mutex<Vec<Vec<bool>>>> = Arc::new(Mutex::new(vec![vec![true; tiles_n]; BUFFERS]));
    let drawn: Arc<Mutex<Vec<Option<Rect>>>> = Arc::new(Mutex::new(vec![None; BUFFERS]));
    let ptr_sh: Arc<Mutex<Option<(Arc<Shape>, i32, i32)>>> = Arc::new(Mutex::new(None));
    // GPU NV12: needs the GPU desktop copy, and buffers that were allocated with a plane (`start_with`).
    let want_plane = maps[0].bytes().len() >= stride * d.h + GpuNv12::plane_len(d.w, d.h);
    let nv12 = match gpu.as_ref() {
        Some(g) if want_plane && std::env::var("P5K_CAP_GPU_NV12").map_or(true, |v| v != "0") => GpuNv12::new(&d.dev, &d.ctx, &g.cur, d.w, d.h).ok(),
        _ => None,
    };
    let fetch = match (&nv12, gpu.as_ref()) {
        (Some(_), Some(g)) => {
            let desc = D3D11_TEXTURE2D_DESC { Width: d.w as u32, Height: d.h as u32, MipLevels: 1, ArraySize: 1, Format: DXGI_FORMAT_B8G8R8A8_UNORM,
                SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 }, Usage: D3D11_USAGE_STAGING, BindFlags: 0, CPUAccessFlags: D3D11_CPU_ACCESS_READ.0 as u32, MiscFlags: 0 };
            let mut st = None;
            match unsafe { d.dev.CreateTexture2D(&desc, None, Some(&mut st)) } {
                Ok(()) if st.is_some() => Some(Arc::new(Fetch { ctx: d.ctx.clone(), cur: g.cur.clone(), stage: st.unwrap(), pending: pending.clone(), drawn: drawn.clone(),
                    ptr: ptr_sh.clone(), io: Mutex::new(()), w: d.w, h: d.h })),
                _ => None,
            }
        }
        _ => None,
    };
    let nv12 = if fetch.is_some() { nv12 } else { None };
    let _ = ready.send(Ok((d.w, d.h, gpu.is_some(), fetch)));
    let timing = std::env::var_os("P5K_CAP_TIMING").is_some();
    // Experimental, off by default (P5K_CAP_OVERLAP=1): with the GPU copy of the desktop, the wait for the copy into the CPU
    // buffer overlaps with the next frame. On the Intel Arc iGPU it was 3 to 4 times slower than the serial path in capbench
    //; not yet tried on a real stream.
    let mut rb = if gpu.is_some() && std::env::var_os("P5K_CAP_OVERLAP").is_some() {
        match start_readback(&d, &maps, stride, &tx, &stats, &stop, timing, &drawn) {
            Ok(r) => Some(r),
            Err(e) => { let _ = tx.send(Err(format!("read-back thread: {e}"))); return; }
        }
    } else { None };
    let full: Rect = (0, 0, d.w as i32, d.h as i32);
    let mut undelivered: Vec<Rect> = vec![full];                 // damage since the last frame sent to the stream loop
    let mut ptr = Ptr::default();
    let (mut meta, mut shape_buf) = (Vec::<u8>::new(), Vec::<u8>::new());
    let mut first = true;
    let mut skip_diff = 0u32; // large updates left before the exact diff is tried again
    // P5K_CAP_TIMING=1: once a second, where a delivered frame's time went.
    let (mut tm_at, mut tm_n, mut tm_gpu, mut tm_map, mut tm_copy, mut tm_px, mut tm_runs) = (Instant::now(), 0u32, 0.0f64, 0.0f64, 0.0f64, 0u64, 0u64);
    let (mut tm_wait, mut tm_cp, mut tm_gc, mut tm_gy, mut tm_dr) = (0.0f64, 0.0f64, 0.0f64, 0.0f64, 0.0f64);
    while !stop.load(Ordering::Relaxed) {
        let mut fi = DXGI_OUTDUPL_FRAME_INFO::default();
        let mut res: Option<IDXGIResource> = None;
        let t0 = Instant::now();
        match unsafe { d.dup().AcquireNextFrame(100, &mut fi, &mut res) } {
            Ok(()) => {}
            Err(e) if e.code() == DXGI_ERROR_WAIT_TIMEOUT => { stats.wait_ready_ns.fetch_add(t0.elapsed().as_nanos() as u64, Ordering::Relaxed); continue; }
            Err(e) if e.code() == DXGI_ERROR_ACCESS_LOST => {
                // Mode change, secure desktop (UAC, lock screen), another full-screen app: reopen with retries. Let go of the
                // lost duplication first: a new one made while it is still alive loses access again at once, endlessly.
                drop(res);
                d.dup = None;
                let mut reopened = None;
                for _ in 0..100 {
                    if stop.load(Ordering::Relaxed) { return; }
                    std::thread::sleep(Duration::from_millis(100));
                    if let Ok(n) = open(&info, &mut keep) { reopened = Some(n); break; }
                }
                match reopened {
                    Some(n) if (n.w, n.h) == (d.w, d.h) => {
                        d = n; first = true; undelivered = vec![full]; ptr = Ptr::default();
                        crate::applog::info(&format!("capture: {} reopened after ACCESS_LOST (mode change or the screen moved)", info.name));
                        for p in pending.lock().unwrap().iter_mut() { p.fill(true); }
                        drawn.lock().unwrap().iter_mut().for_each(|x| *x = None);
                        if let Some(r) = rb.as_mut() {
                            // Frames still in the ring keep their own texture; slots come back as they finish.
                            match make_ring(&d.dev, d.w, d.h) { Ok(ring) => r.ring = ring, Err(e) => { let _ = tx.send(Err(format!("read-back ring: {e}"))); return; } }
                        }
                        continue;
                    }
                    Some(n) => { let _ = tx.send(Err(format!("the output changed size to {}x{}", n.w, n.h))); return; }
                    None => { let _ = tx.send(Err("lost the output (Desktop Duplication cannot be reopened)".into())); return; }
                }
            }
            Err(e) => { let _ = tx.send(Err(format!("AcquireNextFrame: {e}"))); return; }
        }
        stats.wait_ready_ns.fetch_add(t0.elapsed().as_nanos() as u64, Ordering::Relaxed);
        let ts = now_ns();
        let t1 = Instant::now();

        // Pointer: position and visibility only come with a mouse update, the shape only when it changed.
        let old_rect = ptr.rect(d.w, d.h);
        let mouse = fi.LastMouseUpdateTime != 0;
        if mouse {
            ptr.visible = fi.PointerPosition.Visible.as_bool();
            ptr.x = fi.PointerPosition.Position.x;
            ptr.y = fi.PointerPosition.Position.y;
        }
        let mut shape_new = false;
        if fi.PointerShapeBufferSize > 0 {
            if let Some(s) = read_shape(d.dup(), fi.PointerShapeBufferSize, &mut shape_buf) { ptr.shape = Some(Arc::new(s)); shape_new = true; }
        }
        let new_rect = ptr.rect(d.w, d.h);
        let mut ptr_rects: Vec<Rect> = Vec::new();
        if (mouse || shape_new) && (shape_new || old_rect != new_rect) { ptr_rects.extend(old_rect); ptr_rects.extend(new_rect); }

        // Desktop damage.
        let has_image = fi.LastPresentTime != 0;
        let mut desktop_damage: Vec<Rect> = Vec::new();
        if has_image {
            let mut dd: Vec<Rect> = Vec::new();
            if fi.TotalMetadataBufferSize > 0 {
                meta.resize(fi.TotalMetadataBufferSize as usize + 16, 0);
                let mut need = 0u32;
                let mr = meta.as_mut_ptr() as *mut DXGI_OUTDUPL_MOVE_RECT;
                if unsafe { d.dup().GetFrameMoveRects(meta.len() as u32 / 2, mr, &mut need) }.is_ok() {
                    let n = need as usize / std::mem::size_of::<DXGI_OUTDUPL_MOVE_RECT>();
                    for i in 0..n { if let Some(r) = clip(&unsafe { *mr.add(i) }.DestinationRect, d.w, d.h) { dd.push(r); } }
                }
                let off = (meta.len() / 2 + 7) & !7;
                let dr = unsafe { meta.as_mut_ptr().add(off) } as *mut RECT;
                if unsafe { d.dup().GetFrameDirtyRects((meta.len() - off) as u32, dr, &mut need) }.is_ok() {
                    let n = need as usize / std::mem::size_of::<RECT>();
                    for i in 0..n { if let Some(r) = clip(&unsafe { *dr.add(i) }, d.w, d.h) { dd.push(r); } }
                }
            }
            if dd.is_empty() || first { dd = vec![full]; }
            // Latest desktop into the GPU copy `cur` (diff path) or straight into the staging texture.
            if let Some(tex) = res.as_ref().and_then(|r| r.cast::<ID3D11Texture2D>().ok()) {
                let dst = gpu.as_ref().map(|g| &g.cur).unwrap_or(&d.staging);
                copy_rects(&d.ctx, dst, &tex, &dd);
            }
            drop(res);
            unsafe { let _ = d.dup().ReleaseFrame(); }
            match gpu.as_mut() {
                Some(g) => {
                    let tg = Instant::now();
                    // The exact diff costs a GPU round trip (one read-back of the tile mask). It pays off when DXGI reports a
                    // large dirty area, which is often conservative; small updates keep DXGI's rectangles and only commit them.
                    let area: u64 = self::area(&dd);
                    let big = area * GPU_DIFF_MIN_FRACTION >= (d.w * d.h) as u64;
                    let skip = big && !first && skip_diff > 0;
                    if skip { skip_diff -= 1; }
                    let exact = big && !first && !skip;
                    let rects = if first { vec![full] } else if !exact { dd.clone() } else {
                        stats.gpu_runs.fetch_add(1, Ordering::Relaxed);
                        match g.changed_tiles(&candidates(&dd, d.w, d.h)) {
                            Ok(ch) => { let r = tiles_to_rects(&ch, g.tx, g.ty, d.w, d.h); if r.len() > 48 { vec![full] } else { r } }
                            Err(e) => { let _ = tx.send(Err(format!("GPU diff: {e}"))); return; }
                        }
                    };
                    if exact && self::area(&rects) * 4 >= area.min((d.w * d.h) as u64) * GPU_DIFF_USELESS_QUARTERS { skip_diff = GPU_DIFF_BACKOFF; }
                    // `prev` follows `cur`: for the exact path only where it differs, else where DXGI said it changed.
                    if first { g.commit_all(); } else if exact { g.commit(&rects); } else { g.commit(&dd); }
                    stats.gpu_ns.fetch_add(tg.elapsed().as_nanos() as u64, Ordering::Relaxed);
                    stats.dxgi_px.fetch_add(area.min((d.w * d.h) as u64), Ordering::Relaxed);
                    desktop_damage = rects;
                }
                None => desktop_damage = dd,
            }
            first = false;
        } else {
            drop(res);
            unsafe { let _ = d.dup().ReleaseFrame(); }
        }
        if desktop_damage.is_empty() && ptr_rects.is_empty() { continue; } // nothing that shows changed
        if !desktop_damage.is_empty() {
            let m = candidates(&desktop_damage, d.w, d.h);
            for p in pending.lock().unwrap().iter_mut() { for (b, t) in p.iter_mut().zip(&m) { if *t != 0 { *b = true; } } }
        }
        push_capped(&mut undelivered, &desktop_damage, full);
        push_capped(&mut undelivered, &ptr_rects, full);
        *ptr_sh.lock().unwrap() = ptr.shape.as_ref().filter(|_| ptr.visible).map(|s| (s.clone(), ptr.x, ptr.y));

        // GPU path: queue the GPU copy into a ring slot and let the read-back thread finish the frame, so the next
        // Desktop Duplication frame is acquired while this one is still being copied. No slot or buffer free: the damage stays queued.
        if let (Some(r), Some(g)) = (rb.as_mut(), gpu.as_ref()) {
            let Ok(slot) = r.slots.try_recv() else { continue };
            let Ok(b) = free.try_recv() else { let _ = r.slot_tx.send(slot); continue };
            let gpu_ms = t1.elapsed().as_secs_f64() * 1e3;
            let mut todo = take_pending(&pending, b, d.w, d.h);
            todo.extend(drawn.lock().unwrap()[b].take());
            let todo = coalesce(todo, d.w, d.h);
            copy_rects(&d.ctx, &r.ring[slot], &g.cur, &todo);
            r.next += 1;
            unsafe { let _ = r.ctx4.Signal(&r.fence, r.next); d.ctx.Flush(); }
            let damage = std::mem::take(&mut undelivered);
            stats.damage_px.fetch_add(damage.iter().map(|r| (r.2 as u64) * (r.3 as u64)).sum::<u64>().min((d.w * d.h) as u64), Ordering::Relaxed);
            stats.n.fetch_add(1, Ordering::Relaxed);
            let pointer = ptr.shape.as_ref().filter(|_| ptr.visible).map(|s| (s.clone(), ptr.x, ptr.y));
            let job = Job { slot, buf: b, tex: r.ring[slot].clone(), todo, damage, ptr: pointer, ts_ns: ts, gpu_ms, started: t1, fence_value: r.next };
            if r.jobs.send(job).is_err() { return; }
            continue;
        }

        // A free buffer? If not, the damage stays queued for the next frame.
        let Ok(b) = free.try_recv() else { continue };
        let gpu_ms = t1.elapsed().as_secs_f64() * 1e3;
        let tm = Instant::now();

        // The planner sends a FULL NV12 frame when half of the tiles changed: the GPU converts it, and neither the BGRA read-back nor
        // the CPU conversion happens. The BGRA pixels of this buffer are then left out; `Fetch` fills them in on request.
        if let (Some(n), Some(g), true) = (nv12.as_ref(), gpu.as_ref(), rb.is_none()) {
            let frame_tiles = candidates(&undelivered, d.w, d.h).iter().filter(|&&t| t != 0).count();
            let patch = ptr.shape.as_ref().filter(|_| ptr.visible).and_then(|s| s.rect(ptr.x, ptr.y, d.w, d.h));
            let patch = patch.map(|(x, y, w, h)| { let (x0, y0) = (x & !1, y & !1); let (x1, y1) = ((x + w + 1) & !1, (y + h + 1) & !1); (x0 as usize, y0 as usize, (x1 - x0) as usize, (y1 - y0) as usize) });
            if frame_tiles * 2 >= tiles_n && patch.map_or(true, |p| p.2 <= PATCH_MAX && p.3 <= PATCH_MAX) {
                n.convert();
                if let Some((x, y, w, h)) = patch { n.queue_patch(&g.cur, x, y, w, h); }
                let all = unsafe { maps[b].bytes_mut() };
                let plane = &mut all[stride * d.h..];
                if let Err(e) = n.read_plane(plane, COPY_THREADS) { let _ = tx.send(Err(format!("NV12 read-back: {e}"))); return; }
                if let (Some((x, y, w, h)), Some(s)) = (patch, ptr.shape.as_ref()) {
                    let mut px = match n.read_patch(w, h) { Ok(p) => p, Err(e) => { let _ = tx.send(Err(format!("pointer patch: {e}"))); return; } };
                    s.draw(&mut px, w * 4, w, h, ptr.x - x as i32, ptr.y - y as i32);
                    let mut nv = Vec::new();
                    convert::nv12_rect(&Image { px: &px, stride: w * 4, w, h, swap_rb: false, xtiled: false }, 0, 0, w, h, &mut nv);
                    put_patch(plane, d.w, d.h, x, y, w, h, &nv);
                }
                // This buffer's BGRA pixels are now behind everywhere; it shows no pointer.
                pending.lock().unwrap()[b].fill(true);
                drawn.lock().unwrap()[b] = None;
                let ms = tm.elapsed().as_secs_f64() * 1e3;
                if timing {
                    tm_n += 1; tm_gpu += gpu_ms; tm_map += ms; tm_px += (d.w * d.h) as u64;
                    tm_wait += n.last_wait_ns.load(Ordering::Relaxed) as f64 / 1e6; tm_cp += n.last_copy_ns.load(Ordering::Relaxed) as f64 / 1e6;
                    tm_dr += n.drain_ns.load(Ordering::Relaxed) as f64 / 1e6; tm_gc += n.gpu_conv_ns.load(Ordering::Relaxed) as f64 / 1e6; tm_gy += n.gpu_copy_ns.load(Ordering::Relaxed) as f64 / 1e6;
                    if tm_at.elapsed() >= Duration::from_secs(1) {
                        let nn = tm_n as f64;
                        eprintln!("capture: {} frames | gpu copy+diff {:.1} ms | NV12 on the GPU + read-back {:.1} ms (earlier GPU work still running at convert {:.1}; GPU wait {:.1} + memory copy {:.1}; GPU busy: convert {:.1} + copy {:.1}) ({:.1} Mpx)", tm_n, tm_gpu / nn, tm_map / nn, tm_dr / nn, tm_wait / nn, tm_cp / nn, tm_gc / nn, tm_gy / nn, tm_px as f64 / nn / 1e6);
                        tm_wait = 0.0; tm_cp = 0.0; tm_gc = 0.0; tm_gy = 0.0; tm_dr = 0.0;
                        (tm_at, tm_n, tm_gpu, tm_map, tm_copy, tm_px, tm_runs) = (Instant::now(), 0, 0.0, 0.0, 0.0, 0, stats.gpu_runs.load(Ordering::Relaxed));
                    }
                }
                let damage = std::mem::take(&mut undelivered);
                stats.damage_px.fetch_add(damage.iter().map(|r| (r.2 as u64) * (r.3 as u64)).sum::<u64>().min((d.w * d.h) as u64), Ordering::Relaxed);
                stats.gap_ns.fetch_add(t1.elapsed().as_nanos() as u64, Ordering::Relaxed);
                stats.n.fetch_add(1, Ordering::Relaxed);
                if tx.send(Ok(CapturedFrame { buf: b, damage, ts_ns: ts, ready_ns: now_ns(), seen_ns: 0, nv12: true })).is_err() { return; }
                continue;
            }
        }

        // Catch the buffer up, including where it still shows the pointer, then draw the pointer. With the GPU copy of the desktop
        // that is a GPU copy of just those rectangles into the staging texture (without it the staging texture already is the latest desktop).
        let mut todo = take_pending(&pending, b, d.w, d.h);
        todo.extend(drawn.lock().unwrap()[b].take());
        let todo = coalesce(todo, d.w, d.h);
        if let Some(g) = gpu.as_ref() { copy_rects(&d.ctx, &d.staging, &g.cur, &todo); }
        let mut m = D3D11_MAPPED_SUBRESOURCE::default();
        if let Err(e) = unsafe { d.ctx.Map(&d.staging, 0, D3D11_MAP_READ, 0, Some(&mut m)) } {
            let _ = tx.send(Err(format!("Map: {e}")));
            return;
        }
        let dst = unsafe { &mut maps[b].bytes_mut()[..stride * d.h] };
        let src = m.pData as *const u8;
        let map_ms = tm.elapsed().as_secs_f64() * 1e3;
        let tc = Instant::now();
        // The rectangles are clipped to the frame, and the staging texture and the buffer both have its size.
        unsafe { copy_out(dst, stride, src, m.RowPitch as usize, &todo) };
        let copy_ms = tc.elapsed().as_secs_f64() * 1e3;
        if timing {
            tm_n += 1; tm_gpu += gpu_ms; tm_map += map_ms; tm_copy += copy_ms; tm_px += area(&todo);
            if tm_at.elapsed() >= Duration::from_secs(1) {
                let n = tm_n as f64;
                let runs = stats.gpu_runs.load(Ordering::Relaxed);
                eprintln!("capture: {} frames | gpu copy+diff {:.1} ms | map wait {:.1} ms | memory copy {:.1} ms ({:.1} Mpx) | diff ran {}", tm_n, tm_gpu / n, tm_map / n, tm_copy / n, tm_px as f64 / n / 1e6, runs - tm_runs);
                (tm_at, tm_n, tm_gpu, tm_map, tm_copy, tm_px, tm_runs) = (Instant::now(), 0, 0.0, 0.0, 0.0, 0, runs);
            }
        }
        unsafe { d.ctx.Unmap(&d.staging, 0) };
        if ptr.visible {
            if let Some(s) = &ptr.shape { s.draw(dst, stride, d.w, d.h, ptr.x, ptr.y); drawn.lock().unwrap()[b] = s.rect(ptr.x, ptr.y, d.w, d.h); }
        }
        let damage = std::mem::take(&mut undelivered);
        stats.damage_px.fetch_add(damage.iter().map(|r| (r.2 as u64) * (r.3 as u64)).sum::<u64>().min((d.w * d.h) as u64), Ordering::Relaxed);
        stats.gap_ns.fetch_add(t1.elapsed().as_nanos() as u64, Ordering::Relaxed);
        stats.n.fetch_add(1, Ordering::Relaxed);
        if tx.send(Ok(CapturedFrame { buf: b, damage, ts_ns: ts, ready_ns: now_ns(), seen_ns: 0, nv12: false })).is_err() { return; }
    }
}

/// Starts capturing `info` with the GPU tile diff when the GPU can run it. The desktop size is checked by the caller.
pub fn start(info: &OutputInfo) -> Res<CaptureHandle> { start_with(info, true) }

/// `gpu_diff` false: use only the rectangles DXGI reports (the fallback, also useful to compare).
pub fn start_with(info: &OutputInfo, gpu_diff: bool) -> Res<CaptureHandle> {
    dpi_aware();
    let (w, h) = (info.w as usize, info.h as usize);
    let stride = w * 4;
    // With the GPU path every buffer also holds an NV12 plane after its BGRA pixels (the GPU converts full frames).
    let plane = if gpu_diff && w % 4 == 0 && h % 2 == 0 { GpuNv12::plane_len(w, h) } else { 0 };
    let maps: Arc<Vec<Mapping>> = Arc::new((0..BUFFERS).map(|_| Mapping::new(stride * h + plane)).collect());
    let (tx, frames) = mpsc::channel();
    let (free_tx, free_rx) = mpsc::channel();
    for i in 0..BUFFERS { free_tx.send(i).unwrap(); }
    let (rtx, rrx) = mpsc::channel();
    let stats = Arc::new(CapStats::default());
    let stop = Arc::new(AtomicBool::new(false));
    let (i2, m2, s2, st2) = (info.clone(), maps.clone(), stats.clone(), stop.clone());
    let thread = std::thread::Builder::new().name("capture".into()).spawn(move || run(i2, m2, stride, tx, free_rx, s2, st2, rtx, gpu_diff))?;
    let stopper = Arc::new(Stopper { stop, thread: Mutex::new(Some(thread)) });
    let (gpu, fetch) = match rrx.recv_timeout(Duration::from_secs(10)) {
        Ok(Ok((dw, dh, gpu, fetch))) if (dw, dh) == (w, h) => (gpu, fetch),
        Ok(Ok((dw, dh, _, _))) => return Err(format!("{} is {dw}x{dh} now, expected {w}x{h}", info.name).into()),
        Ok(Err(e)) => return Err(e.into()),
        Err(_) => return Err("capture thread did not start".into()),
    };
    Ok(CaptureHandle { w, h, stride, swap_rb: false, maps, frames, free: free_tx, stopper, stats, dmabuf: false, xtiled: false, gpu_diff: gpu, fetch })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn repeated_damage_is_copied_once() {
        let video: Rect = (64, 64, 1280, 704);
        let c = coalesce(vec![video, video, (70, 70, 10, 10), video], 1920, 1080);
        assert_eq!(c, vec![video]);
    }

    #[test]
    fn copy_out_copies_exactly_the_rectangles() {
        let (w, h) = (1600usize, 1200usize); // large enough for the threaded path
        let (stride, pitch) = (w * 4, w * 4 + 256);
        let src: Vec<u8> = (0..pitch * h).map(|i| (i % 251) as u8 + 1).collect();
        for rects in [vec![(0, 0, w as i32, h as i32)], vec![(3, 5, 1500, 1101), (1550, 1180, 50, 20)], vec![(10, 10, 4, 4)]] {
            let mut dst = vec![0u8; stride * h];
            unsafe { copy_out(&mut dst, stride, src.as_ptr(), pitch, &rects) };
            for y in 0..h {
                for x in 0..w {
                    let inside = rects.iter().any(|&(rx, ry, rw, rh)| (rx..rx + rw).contains(&(x as i32)) && (ry..ry + rh).contains(&(y as i32)));
                    let want = if inside { src[y * pitch + x * 4] } else { 0 };
                    assert_eq!(dst[y * stride + x * 4], want, "pixel {x},{y}");
                }
            }
        }
    }
}
