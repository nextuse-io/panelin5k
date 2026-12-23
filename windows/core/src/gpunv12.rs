// SPDX-License-Identifier: GPL-3.0-only
//! GPU BGRA -> NV12 : a D3D11 compute shader converts the whole desktop copy into an NV12 plane in a GPU buffer, and
//! only that plane (22 MB at 5K, not the 59 MB BGRA frame) is read back. This replaces the read-back of BGRA plus the CPU conversion
//! (about 13 ms + 6 to 8 ms per full frame on the Arc iGPU) for frames the planner would send as one FULL NV12 frame anyway.
//!
//! Same maths as `convert::nv12_rect` (BT.709 full range; chroma from the 2x2 average of (B-Y)/1.8556 and (R-Y)/1.5748), written in
//! the same operation order and with `precise` so the compiler cannot fuse multiply-adds. The GPU's float units are not guaranteed to
//! round exactly like the CPU's, so the test accepts a difference of 1 per byte; the receiver refines static pictures to lossless BGRA.
//! Plain `cs_5_0`, compiled at start-up with the Windows-supplied `d3dcompiler_47.dll`: any GPU vendor, and WARP for the tests.
use crate::Res;
use windows::core::s;
use windows::Win32::Graphics::Direct3D::Fxc::{D3DCompile, D3DCOMPILE_OPTIMIZATION_LEVEL3};
use windows::Win32::Graphics::Direct3D11::*;
use windows::Win32::Graphics::Dxgi::Common::{DXGI_FORMAT_B8G8R8A8_UNORM, DXGI_FORMAT_R32_TYPELESS, DXGI_SAMPLE_DESC};

/// Largest pointer patch (aligned to even pixels) that is read back next to the plane.
pub const PATCH_MAX: usize = 256;

const HLSL: &str = r#"
Texture2D<float4> src : register(t0);
RWByteAddressBuffer dst : register(u0);
cbuffer C : register(b0) { uint w; uint h; uint pad0; uint pad1; };

static const float KR = 0.2126f;
static const float KG = 0.7152f;
static const float KB = 0.0722f;
static const float CB = 0.25f / 1.8556f;
static const float CR = 0.25f / 1.5748f;

uint q(float v) { return (uint)(clamp(v, 0.0f, 255.0f) + 0.5f); }

// One thread: a block of 4 pixels by 2 rows = two 2x2 chroma blocks.
[numthreads(16, 8, 1)]
void main(uint3 id : SV_DispatchThreadID)
{
    uint x = id.x * 4;
    uint y = id.y * 2;
    if (x >= w || y >= h) return;
    precise float3 p[8];   // R, G, B in byte units; index = row * 4 + column
    [unroll] for (uint j = 0; j < 2; j++) {
        [unroll] for (uint i = 0; i < 4; i++) {
            p[j * 4 + i] = round(src.Load(int3(x + i, y + j, 0)).rgb * 255.0f);
        }
    }
    precise float l[8];
    [unroll] for (uint k = 0; k < 8; k++) {
        precise float a = p[k].r * KR;
        precise float b = p[k].g * KG;
        precise float c = p[k].b * KB;
        precise float ab = a + b;
        l[k] = ab + c;
    }
    uint y0 = q(l[0]) | (q(l[1]) << 8) | (q(l[2]) << 16) | (q(l[3]) << 24);
    uint y1 = q(l[4]) | (q(l[5]) << 8) | (q(l[6]) << 16) | (q(l[7]) << 24);
    dst.Store(y * w + x, y0);
    dst.Store((y + 1) * w + x, y1);

    uint uv = 0;
    [unroll] for (uint blk = 0; blk < 2; blk++) {
        uint a0 = blk * 2;      // top-left pixel of the block in the 2x4 array
        uint a1 = a0 + 1;
        uint a2 = a0 + 4;
        uint a3 = a0 + 5;
        precise float sl = ((l[a0] + l[a1]) + l[a2]) + l[a3];
        precise float sb = ((p[a0].b + p[a1].b) + p[a2].b) + p[a3].b;
        precise float sr = ((p[a0].r + p[a1].r) + p[a2].r) + p[a3].r;
        precise float db = sb - sl;
        precise float dr = sr - sl;
        precise float cb = db * CB + 128.0f;
        precise float cr = dr * CR + 128.0f;
        uv |= (q(cb) | (q(cr) << 8)) << (blk * 16);
    }
    dst.Store(w * h + (y / 2) * w + x, uv);
}
"#;

pub struct GpuNv12 {
    ctx: ID3D11DeviceContext,
    cs: ID3D11ComputeShader,
    cb: ID3D11Buffer,
    srv: Option<ID3D11ShaderResourceView>,
    uav: Option<ID3D11UnorderedAccessView>,
    plane: ID3D11Buffer,
    stage: ID3D11Buffer,
    patch: ID3D11Texture2D,
    pub w: usize,
    pub h: usize,
    /// Wait for the GPU (Map) and the memory copy of the last `read_plane`, in ns.
    pub last_wait_ns: std::sync::atomic::AtomicU64,
    pub last_copy_ns: std::sync::atomic::AtomicU64,
    /// GPU time of the conversion and of the copy to the read-back buffer (timestamp queries; 0 unless P5K_CAP_TIMING is set), ns.
    pub gpu_conv_ns: std::sync::atomic::AtomicU64,
    pub gpu_copy_ns: std::sync::atomic::AtomicU64,
    q: Option<[ID3D11Query; 4]>,
    ev: Option<ID3D11Query>,
    /// Time the GPU still needed for earlier queued work when `convert` was called (P5K_CAP_TIMING only), ns.
    pub drain_ns: std::sync::atomic::AtomicU64,
}

impl GpuNv12 {
    pub fn plane_len(w: usize, h: usize) -> usize { w * h * 3 / 2 }

    /// Converts `src` (BGRA, `w` x `h`) on `ctx`'s device. Needs a width divisible by 4 and an even height.
    pub fn new(dev: &ID3D11Device, ctx: &ID3D11DeviceContext, src: &ID3D11Texture2D, w: usize, h: usize) -> Res<GpuNv12> {
        if w % 4 != 0 || h % 2 != 0 { return Err(format!("{w}x{h}: the GPU NV12 conversion needs a width divisible by 4 and an even height").into()); }
        let mut blob = None;
        let mut err = None;
        let r = unsafe { D3DCompile(HLSL.as_ptr() as *const _, HLSL.len(), None, None, None, s!("main"), s!("cs_5_0"), D3DCOMPILE_OPTIMIZATION_LEVEL3, 0, &mut blob, Some(&mut err)) };
        if let Err(e) = r {
            let msg = err.map(|b| unsafe { String::from_utf8_lossy(std::slice::from_raw_parts(b.GetBufferPointer() as *const u8, b.GetBufferSize())).into_owned() }).unwrap_or_default();
            return Err(format!("NV12 compute shader compile failed: {e} {msg}").into());
        }
        let blob = blob.ok_or("no shader blob")?;
        let code = unsafe { std::slice::from_raw_parts(blob.GetBufferPointer() as *const u8, blob.GetBufferSize()) };
        let mut cs = None;
        unsafe { dev.CreateComputeShader(code, None, Some(&mut cs))? };
        let len = Self::plane_len(w, h);
        let mut plane = None;
        unsafe {
            dev.CreateBuffer(&D3D11_BUFFER_DESC { ByteWidth: len as u32, Usage: D3D11_USAGE_DEFAULT, BindFlags: D3D11_BIND_UNORDERED_ACCESS.0 as u32,
                CPUAccessFlags: 0, MiscFlags: D3D11_RESOURCE_MISC_BUFFER_ALLOW_RAW_VIEWS.0 as u32, StructureByteStride: 0 }, None, Some(&mut plane))?;
        }
        let plane = plane.ok_or("no plane buffer")?;
        let mut stage = None;
        unsafe {
            dev.CreateBuffer(&D3D11_BUFFER_DESC { ByteWidth: len as u32, Usage: D3D11_USAGE_STAGING, BindFlags: 0,
                CPUAccessFlags: D3D11_CPU_ACCESS_READ.0 as u32, MiscFlags: 0, StructureByteStride: 0 }, None, Some(&mut stage))?;
        }
        let uav_desc = D3D11_UNORDERED_ACCESS_VIEW_DESC {
            Format: DXGI_FORMAT_R32_TYPELESS, ViewDimension: D3D11_UAV_DIMENSION_BUFFER,
            Anonymous: D3D11_UNORDERED_ACCESS_VIEW_DESC_0 { Buffer: D3D11_BUFFER_UAV { FirstElement: 0, NumElements: (len / 4) as u32, Flags: D3D11_BUFFER_UAV_FLAG_RAW.0 as u32 } },
        };
        let mut uav = None;
        unsafe { dev.CreateUnorderedAccessView(&plane, Some(&uav_desc), Some(&mut uav))? };
        let mut srv = None;
        unsafe { dev.CreateShaderResourceView(src, None, Some(&mut srv))? };
        let cbv: [u32; 4] = [w as u32, h as u32, 0, 0];
        let init = D3D11_SUBRESOURCE_DATA { pSysMem: cbv.as_ptr() as *const _, SysMemPitch: 0, SysMemSlicePitch: 0 };
        let mut cb = None;
        unsafe {
            dev.CreateBuffer(&D3D11_BUFFER_DESC { ByteWidth: 16, Usage: D3D11_USAGE_IMMUTABLE, BindFlags: D3D11_BIND_CONSTANT_BUFFER.0 as u32, CPUAccessFlags: 0, MiscFlags: 0, StructureByteStride: 0 },
                Some(&init), Some(&mut cb))?;
        }
        let pd = D3D11_TEXTURE2D_DESC { Width: PATCH_MAX as u32, Height: PATCH_MAX as u32, MipLevels: 1, ArraySize: 1, Format: DXGI_FORMAT_B8G8R8A8_UNORM,
            SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 }, Usage: D3D11_USAGE_STAGING, BindFlags: 0, CPUAccessFlags: D3D11_CPU_ACCESS_READ.0 as u32, MiscFlags: 0 };
        let mut patch = None;
        unsafe { dev.CreateTexture2D(&pd, None, Some(&mut patch))? };
        let q = if std::env::var_os("P5K_CAP_TIMING").is_some() {
            let mk = |ty: D3D11_QUERY| -> Option<ID3D11Query> { let mut q = None; unsafe { dev.CreateQuery(&D3D11_QUERY_DESC { Query: ty, MiscFlags: 0 }, Some(&mut q)).ok()?; } q };
            match (mk(D3D11_QUERY_TIMESTAMP_DISJOINT), mk(D3D11_QUERY_TIMESTAMP), mk(D3D11_QUERY_TIMESTAMP), mk(D3D11_QUERY_TIMESTAMP)) { (Some(a), Some(b), Some(c), Some(d)) => Some([a, b, c, d]), _ => None }
        } else { None };
        let ev = if q.is_some() { let mut e = None; unsafe { dev.CreateQuery(&D3D11_QUERY_DESC { Query: D3D11_QUERY_EVENT, MiscFlags: 0 }, Some(&mut e)).ok(); } e } else { None };
        Ok(GpuNv12 { ev, drain_ns: Default::default(), q, gpu_conv_ns: Default::default(), gpu_copy_ns: Default::default(), last_wait_ns: Default::default(), last_copy_ns: Default::default(), ctx: ctx.clone(), cs: cs.ok_or("no compute shader")?, cb: cb.ok_or("no constant buffer")?, srv, uav, plane, stage: stage.ok_or("no staging buffer")?,
            patch: patch.ok_or("no patch texture")?, w, h })
    }

    /// Queues the conversion of the whole source and its copy into the read-back buffer. Does not wait.
    pub fn convert(&self) {
        unsafe {
            if let Some(e) = &self.ev {
                let t = std::time::Instant::now();
                self.ctx.End(e); self.ctx.Flush();
                let mut b = 0u32;
                while self.ctx.GetData(e, Some(&mut b as *mut _ as *mut _), 4, 0).is_err() || b == 0 { std::hint::spin_loop(); if t.elapsed().as_millis() > 100 { break; } }
                self.drain_ns.store(t.elapsed().as_nanos() as u64, std::sync::atomic::Ordering::Relaxed);
            }
            if let Some(q) = &self.q { self.ctx.Begin(&q[0]); self.ctx.End(&q[1]); }
            self.ctx.CSSetShader(&self.cs, None);
            self.ctx.CSSetConstantBuffers(0, Some(&[Some(self.cb.clone())]));
            self.ctx.CSSetShaderResources(0, Some(&[self.srv.clone()]));
            self.ctx.CSSetUnorderedAccessViews(0, 1, Some(&self.uav as *const _ as *const Option<ID3D11UnorderedAccessView>), None);
            self.ctx.Dispatch(self.w.div_ceil(4).div_ceil(16) as u32, self.h.div_ceil(2).div_ceil(8) as u32, 1);
            // Unbind so the source can be copied to again.
            self.ctx.CSSetShaderResources(0, Some(&[None]));
            let none: Option<ID3D11UnorderedAccessView> = None;
            self.ctx.CSSetUnorderedAccessViews(0, 1, Some(&none as *const _), None);
            if let Some(q) = &self.q { self.ctx.End(&q[2]); }
            self.ctx.CopyResource(&self.stage, &self.plane);
            if let Some(q) = &self.q { self.ctx.End(&q[3]); self.ctx.End(&q[0]); }
        }
    }

    /// Queues a copy of a small area of `src` (at most `PATCH_MAX` square) for `read_patch`.
    pub fn queue_patch(&self, src: &ID3D11Texture2D, x: usize, y: usize, w: usize, h: usize) {
        let b = D3D11_BOX { left: x as u32, top: y as u32, front: 0, right: (x + w) as u32, bottom: (y + h) as u32, back: 1 };
        unsafe { self.ctx.CopySubresourceRegion(&self.patch, 0, 0, 0, 0, src, 0, Some(&b)) };
    }

    /// Waits for the queued work and copies the NV12 plane into `dst` (Y, then CbCr; rows `w` bytes). Large copies run on several threads.
    pub fn read_plane(&self, dst: &mut [u8], threads: usize) -> Res<()> {
        let len = Self::plane_len(self.w, self.h);
        assert!(dst.len() >= len);
        let mut m = D3D11_MAPPED_SUBRESOURCE::default();
        let t0 = std::time::Instant::now();
        unsafe { self.ctx.Map(&self.stage, 0, D3D11_MAP_READ, 0, Some(&mut m))? };
        let t1 = std::time::Instant::now();
        let (src, d) = (m.pData as usize, dst.as_mut_ptr() as usize);
        let threads = threads.max(1);
        let chunk = len.div_ceil(threads);
        std::thread::scope(|s| {
            for i in 1..threads {
                let (a, n) = (i * chunk, chunk.min(len.saturating_sub(i * chunk)));
                if n == 0 { continue; }
                s.spawn(move || unsafe { std::ptr::copy_nonoverlapping((src + a) as *const u8, (d + a) as *mut u8, n) });
            }
            unsafe { std::ptr::copy_nonoverlapping(src as *const u8, d as *mut u8, chunk.min(len)) };
        });
        if let Some(q) = &self.q {
            let mut dj = D3D11_QUERY_DATA_TIMESTAMP_DISJOINT::default();
            let mut t = [0u64; 3];
            let ok = unsafe { self.ctx.GetData(&q[0], Some(&mut dj as *mut _ as *mut _), std::mem::size_of_val(&dj) as u32, 0).is_ok() }
                && (1..4).all(|i| unsafe { self.ctx.GetData(&q[i], Some(&mut t[i - 1] as *mut _ as *mut _), 8, 0).is_ok() });
            if ok && dj.Disjoint.0 == 0 && dj.Frequency > 0 {
                let ns = |a: u64, b: u64| (b.saturating_sub(a) as f64 * 1e9 / dj.Frequency as f64) as u64;
                self.gpu_conv_ns.store(ns(t[0], t[1]), std::sync::atomic::Ordering::Relaxed);
                self.gpu_copy_ns.store(ns(t[1], t[2]), std::sync::atomic::Ordering::Relaxed);
            }
        }
        self.last_wait_ns.store((t1 - t0).as_nanos() as u64, std::sync::atomic::Ordering::Relaxed);
        self.last_copy_ns.store(t1.elapsed().as_nanos() as u64, std::sync::atomic::Ordering::Relaxed);
        unsafe { self.ctx.Unmap(&self.stage, 0) };
        Ok(())
    }

    /// The BGRA pixels of the area queued with `queue_patch`, tightly packed.
    pub fn read_patch(&self, w: usize, h: usize) -> Res<Vec<u8>> {
        let mut m = D3D11_MAPPED_SUBRESOURCE::default();
        unsafe { self.ctx.Map(&self.patch, 0, D3D11_MAP_READ, 0, Some(&mut m))? };
        let mut out = Vec::with_capacity(w * h * 4);
        for r in 0..h { out.extend_from_slice(unsafe { std::slice::from_raw_parts((m.pData as *const u8).add(r * m.RowPitch as usize), w * 4) }); }
        unsafe { self.ctx.Unmap(&self.patch, 0) };
        Ok(out)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::convert::{self, Image};
    use windows::Win32::Foundation::HMODULE;
    use windows::Win32::Graphics::Direct3D::{D3D_DRIVER_TYPE_HARDWARE, D3D_DRIVER_TYPE_WARP};

    fn devices() -> Vec<(ID3D11Device, ID3D11DeviceContext, &'static str)> {
        let mut v = Vec::new();
        for (ty, name) in [(D3D_DRIVER_TYPE_HARDWARE, "hardware"), (D3D_DRIVER_TYPE_WARP, "WARP")] {
            let (mut d, mut c) = (None, None);
            if unsafe { D3D11CreateDevice(None, ty, HMODULE::default(), D3D11_CREATE_DEVICE_BGRA_SUPPORT, None, D3D11_SDK_VERSION, Some(&mut d), None, Some(&mut c)) }.is_ok() {
                v.push((d.unwrap(), c.unwrap(), name));
            }
        }
        assert!(!v.is_empty(), "no D3D11 device, not even WARP");
        v
    }

    /// A picture with flat areas, gradients, hard edges and noise, so every kind of rounding shows up.
    fn picture(w: usize, h: usize) -> Vec<u8> {
        let mut s = 0x1234_5678u32;
        let mut px = vec![0u8; w * h * 4];
        for y in 0..h {
            for x in 0..w {
                s = s.wrapping_mul(1664525).wrapping_add(1013904223);
                let n = (s >> 24) as u8;
                let o = (y * w + x) * 4;
                let (b, g, r) = match (x / 16 + y / 16) % 4 {
                    0 => (x as u8, y as u8, (x + y) as u8),
                    1 => (n, n, n),
                    2 => (255, if x % 2 == 0 { 0 } else { 255 }, 0),
                    _ => (30, 200, 90),
                };
                px[o] = b; px[o + 1] = g; px[o + 2] = r; px[o + 3] = 255;
            }
        }
        px
    }

    #[test]
    fn gpu_nv12_matches_the_cpu_conversion() { for (dev, ctx, which) in devices() { check(&dev, &ctx, which); } }

    fn check(dev: &ID3D11Device, ctx: &ID3D11DeviceContext, which: &str) {
        let (w, h) = (200usize, 130usize); // not a multiple of the 64 tile or the 16 x 4 thread block
        let px = picture(w, h);
        let d = D3D11_TEXTURE2D_DESC { Width: w as u32, Height: h as u32, MipLevels: 1, ArraySize: 1, Format: DXGI_FORMAT_B8G8R8A8_UNORM,
            SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 }, Usage: D3D11_USAGE_DEFAULT, BindFlags: D3D11_BIND_SHADER_RESOURCE.0 as u32, CPUAccessFlags: 0, MiscFlags: 0 };
        let mut tex = None;
        unsafe { dev.CreateTexture2D(&d, None, Some(&mut tex)).unwrap() };
        let tex = tex.unwrap();
        unsafe { ctx.UpdateSubresource(&tex, 0, None, px.as_ptr() as *const _, (w * 4) as u32, 0) };
        let g = GpuNv12::new(dev, ctx, &tex, w, h).expect("NV12 pipeline");
        g.convert();
        let mut got = vec![0u8; GpuNv12::plane_len(w, h)];
        g.read_plane(&mut got, 3).unwrap();
        let mut want = Vec::new();
        convert::nv12_rect(&Image { px: &px, stride: w * 4, w, h, swap_rb: false, xtiled: false }, 0, 0, w, h, &mut want);
        assert_eq!(got.len(), want.len());
        let (mut exact, mut worst) = (0usize, 0i32);
        for (a, b) in got.iter().zip(&want) { let d = (*a as i32 - *b as i32).abs(); if d == 0 { exact += 1; } worst = worst.max(d); }
        eprintln!("gpu nv12 on {which}: {:.4} % of the bytes identical to the CPU, worst difference {worst}", exact as f64 * 100.0 / got.len() as f64);
        assert!(worst <= 1, "GPU and CPU NV12 differ by {worst} on {which}");

        // The pointer patch: a copy of an area of the source.
        g.queue_patch(&tex, 10, 20, 8, 6);
        let patch = g.read_patch(8, 6).unwrap();
        for r in 0..6 { assert_eq!(&patch[r * 32..(r + 1) * 32], &px[((20 + r) * w + 10) * 4..((20 + r) * w + 18) * 4], "patch row {r} on {which}"); }
    }
}
