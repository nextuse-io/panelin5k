// SPDX-License-Identifier: GPL-3.0-only
//! The seam between the protocol engine and the display: a `Backend` creates one `Canvas` per session
//! and may run its own presenter. The GL renderer implements this; `SimBackend` validates frames
//! and simulates vblank so the daemon can be exercised with the mock sender on any machine.
use crate::clock::now_ns;
use crate::ctl::CtlTx;
use panelin5k_protocol::control::Control;
use panelin5k_protocol::frame::*;
use std::any::Any;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::{self, JoinHandle};
use std::time::Duration;

/// One received frame part (header + payload) and when its last byte arrived.
pub struct Part {
    pub header: FrameHeader,
    pub payload: Payload,
    pub rx_ns: u64,
}

/// The bytes of one part's payload. The video reader fills it straight from the socket, so the
/// receive path neither allocates nor zeroes per part:
/// - `Lent`: memory the backend lends (the GL renderer's mapped PBO ring), so the pixels land where the
///   GPU uploads from and `Canvas::apply` does not copy them again. The owner token keeps the memory
///   reserved; whoever needs it longer (the renderer, until its upload fence signals) clones the token.
/// - `Heap`: a recycled buffer from a `BufPool` (returned to the pool on drop), or a plain `Vec`.
pub struct Payload { ptr: *mut u8, len: usize, owner: Owner }

enum Owner { Heap(Vec<u8>, Option<Arc<BufPool>>), Lent(Arc<dyn Any + Send + Sync>) }

// SAFETY: a Payload exclusively owns its bytes (heap) or a reservation of lent memory that nobody else
// writes while the reservation lives; it is moved between threads, never aliased mutably.
unsafe impl Send for Payload {}
unsafe impl Sync for Payload {}

impl Payload {
    /// Memory lent by a backend. `owner` keeps `[ptr, ptr+len)` reserved for this payload until dropped.
    /// # Safety
    /// `[ptr, ptr+len)` must stay valid and unaliased by writers while `owner` (or a clone) lives.
    pub unsafe fn lent(ptr: *mut u8, len: usize, owner: Arc<dyn Any + Send + Sync>) -> Self { Self { ptr, len, owner: Owner::Lent(owner) } }
    /// The lender's token, if this payload lives in lent memory.
    pub fn lender(&self) -> Option<&Arc<dyn Any + Send + Sync>> { match &self.owner { Owner::Lent(o) => Some(o), Owner::Heap(..) => None } }
    pub fn as_slice(&self) -> &[u8] { if self.len == 0 { &[] } else { unsafe { std::slice::from_raw_parts(self.ptr, self.len) } } }
    pub fn as_mut_slice(&mut self) -> &mut [u8] { if self.len == 0 { &mut [] } else { unsafe { std::slice::from_raw_parts_mut(self.ptr, self.len) } } }
    pub fn len(&self) -> usize { self.len }
    pub fn is_empty(&self) -> bool { self.len == 0 }

    /// Fill a payload of `len` bytes with `fill`, which must write all of `[ptr, ptr+len)` or fail. Uses
    /// lent memory when `lend` provides it, else a pooled heap buffer, never zeroed first.
    pub fn fill_with<E>(len: usize, lent: Option<Payload>, pool: Option<&Arc<BufPool>>, fill: impl FnOnce(*mut u8, usize) -> Result<(), E>) -> Result<Self, E> {
        if let Some(mut p) = lent {
            debug_assert_eq!(p.len, len);
            fill(p.as_mut_slice().as_mut_ptr(), len)?;
            return Ok(p);
        }
        let mut v = pool.map(|p| p.take(len)).unwrap_or_else(|| Vec::with_capacity(len));
        fill(v.as_mut_ptr(), len)?;
        // SAFETY: `fill` succeeded, so it initialised all `len` bytes of the capacity.
        unsafe { v.set_len(len) };
        Ok(Self { ptr: v.as_mut_ptr(), len, owner: Owner::Heap(v, pool.cloned()) })
    }
}

impl From<Vec<u8>> for Payload {
    fn from(mut v: Vec<u8>) -> Self { Self { ptr: v.as_mut_ptr(), len: v.len(), owner: Owner::Heap(v, None) } }
}

impl std::ops::Deref for Payload {
    type Target = [u8];
    fn deref(&self) -> &[u8] { self.as_slice() }
}

impl Drop for Payload {
    fn drop(&mut self) {
        if let Owner::Heap(v, Some(pool)) = &mut self.owner { pool.give(std::mem::take(v)); }
    }
}

/// Recycled payload buffers for the heap path, so a 5K stream does not mmap/fault/zero 11 MB per part.
#[derive(Default)]
pub struct BufPool(Mutex<Vec<Vec<u8>>>);

impl BufPool {
    const KEEP: usize = 8;
    fn take(&self, len: usize) -> Vec<u8> {
        let mut f = self.0.lock().unwrap();
        match f.iter().position(|v| v.capacity() >= len) {
            Some(i) => { let mut v = f.swap_remove(i); v.clear(); v }
            None => { f.pop(); Vec::with_capacity(len) } // drop one too-small buffer so the pool adapts
        }
    }
    fn give(&self, v: Vec<u8>) {
        if v.capacity() == 0 { return; }
        let mut f = self.0.lock().unwrap();
        if f.len() < Self::KEEP { f.push(v); }
    }
    pub fn pooled(&self) -> usize { self.0.lock().unwrap().len() }
}

/// A complete frame: all parts, ordered by `part_index`.
pub struct Frame {
    pub seq: u64,
    pub flags: u16,
    pub capture_ts_ns: u64,
    pub rx_ns: u64,
    pub parts: Vec<Part>,
}

pub trait Canvas: Send {
    /// Apply the frame to the persistent canvas. Called strictly in `seq` order, every frame.
    fn apply(&mut self, frame: &Frame) -> Result<(), String>;
}

/// What the backend gets for a session.
pub struct SessionCtx {
    pub w: u32,
    pub h: u32,
    pub hz: u32,
    /// Send `frame_presented` / `vblank` through here.
    pub ctl: CtlTx,
    /// Newest applied frame (seq, rx_ns); the presenter presents the newest at each vblank.
    pub applied: Arc<AppliedFrame>,
    pub stop: Arc<AtomicBool>,
    pub stats: Arc<crate::stats::Stats>,
}

#[derive(Default)]
pub struct AppliedFrame {
    pub seq: AtomicU64,
    pub rx_ns: AtomicU64,
}

pub trait Backend: Send + Sync {
    /// Called when a session reaches `started`. Returns the canvas and optionally a presenter thread.
    fn begin_session(&self, ctx: SessionCtx) -> (Box<dyn Canvas>, Option<JoinHandle<()>>);
    /// Lend `len` bytes for a part payload, so the socket reads straight into the backend's upload memory
    /// (the GL PBO ring). Must not block; `None` (the default) means "use a heap buffer". Lent payloads
    /// are only ever passed back to this backend's `Canvas::apply`, still strictly in `seq` order.
    fn lend(&self, _len: usize) -> Option<Payload> { None }
}

// ---------------------------------------------------------------------------------------------

/// Validates every rectangle (bounds, overlap, format geometry), FULL coverage, and counts pixels.
#[derive(Default)]
pub struct ValidatingCanvas {
    pub frames: u64,
    pub nv12_px: u64,
    pub bgra_px: u64,
}

impl Canvas for ValidatingCanvas {
    fn apply(&mut self, f: &Frame) -> Result<(), String> {
        let mut covered = 0u64;
        for p in &f.parts {
            if p.header.kind != FrameKind::Rects { return Err("HEVC frames are not supported by this backend".into()); }
            for (d, _data) in parse_rects(&p.header, &p.payload).map_err(|e| e.to_string())? {
                let px = d.w as u64 * d.h as u64;
                covered += px;
                match d.format { PixelFormat::Nv12 => self.nv12_px += px, PixelFormat::Bgra8 => self.bgra_px += px, _ => return Err("unsupported pixel format".into()) }
            }
        }
        if f.flags & FLAG_FULL != 0 {
            let want = f.parts[0].header.canvas_w as u64 * f.parts[0].header.canvas_h as u64;
            if covered != want { return Err(format!("FULL frame covers {covered} of {want} pixels")); }
        }
        self.frames += 1;
        Ok(())
    }
}

/// Validating canvas + a thread that "presents" the newest applied frame every refresh period.
pub struct SimBackend;

impl Backend for SimBackend {
    fn begin_session(&self, ctx: SessionCtx) -> (Box<dyn Canvas>, Option<JoinHandle<()>>) {
        let h = thread::spawn(move || {
            let period = Duration::from_nanos(1_000_000_000 / ctx.hz.max(1) as u64);
            let mut next = std::time::Instant::now() + period;
            ctx.stats.set_refresh(period.as_nanos() as u64);
            let (mut last_presented, mut last_vblank_msg) = (0u64, 0u64);
            while !ctx.stop.load(Ordering::Relaxed) {
                let now = std::time::Instant::now();
                if next > now { thread::sleep((next - now).min(Duration::from_millis(5))); if std::time::Instant::now() < next { continue; } }
                next += period;
                let seq = ctx.applied.seq.load(Ordering::Acquire);
                let t = now_ns();
                if seq > last_presented {
                    let rx = ctx.applied.rx_ns.load(Ordering::Acquire);
                    // The sim presents whatever is newest at every tick, so a skipped frame was always
                    // replaced within one refresh: superseded, never late.
                    ctx.stats.presented(t.saturating_sub(rx), seq - last_presented - 1, 0);
                    last_presented = seq;
                    if ctx.ctl.send(&Control::FramePresented { seq, present_ns: t }).is_err() { return; }
                }
                if t - last_vblank_msg >= 1_000_000_000 {
                    last_vblank_msg = t;
                    if ctx.ctl.send(&Control::Vblank { period_ns: period.as_nanos() as u64, last_ns: t }).is_err() { return; }
                }
            }
        });
        (Box::new(ValidatingCanvas::default()), Some(h))
    }
}
