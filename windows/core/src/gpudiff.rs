// SPDX-License-Identifier: GPL-3.0-only
//! GPU tile diff: a D3D11 compute shader compares the current desktop with the previous one
//! per 64x64 tile and returns exactly which tiles changed. Desktop Duplication's dirty rectangles are conservative
//! (a video, a blinking caret in a big control, a repaint with identical pixels), so this cuts what is read back
//! from the GPU and what the CPU diff in the shared frame loop has to look at.
//!
//! Plain D3D11 `cs_5_0`, compiled at start-up with the Windows-supplied `d3dcompiler_47.dll`: runs on any GPU
//! vendor (and on WARP, the software rasteriser, which the tests use). If anything here fails to set up, the capture
//! falls back to DXGI's rectangles.
use crate::capture::Rect;
use crate::Res;
use windows::core::s;
use windows::Win32::Graphics::Direct3D::Fxc::{D3DCompile, D3DCOMPILE_OPTIMIZATION_LEVEL3};
use windows::Win32::Graphics::Direct3D11::*;
use windows::Win32::Graphics::Dxgi::Common::{DXGI_FORMAT_B8G8R8A8_UNORM, DXGI_SAMPLE_DESC};

pub const TILE: usize = 64;

const HLSL: &str = r#"
Texture2D<float4> cur : register(t0);
Texture2D<float4> prv : register(t1);
StructuredBuffer<uint> cand : register(t2);
RWStructuredBuffer<uint> changed : register(u0);
cbuffer C : register(b0) { uint tilesX; uint w; uint h; uint pad; };
groupshared uint flag;
[numthreads(16, 16, 1)]
void main(uint3 gid : SV_GroupID, uint3 tid : SV_GroupThreadID, uint gi : SV_GroupIndex)
{
    uint t = gid.y * tilesX + gid.x;
    if (cand[t] == 0) return;              // uniform per group: every thread leaves together
    if (gi == 0) flag = 0;
    GroupMemoryBarrierWithGroupSync();
    uint2 base = gid.xy * 64 + tid.xy * 4;  // each thread looks at a 4x4 block
    [unroll] for (uint j = 0; j < 4; j++) {
        [unroll] for (uint i = 0; i < 4; i++) {
            uint2 p = base + uint2(i, j);
            if (p.x < w && p.y < h) {
                if (any(cur.Load(int3(p, 0)) != prv.Load(int3(p, 0)))) flag = 1;
            }
        }
    }
    GroupMemoryBarrierWithGroupSync();
    if (gi == 0) changed[t] = flag;
}
"#;

pub struct GpuDiff {
    ctx: ID3D11DeviceContext,
    pub cur: ID3D11Texture2D,
    pub prev: ID3D11Texture2D,
    cs: ID3D11ComputeShader,
    srvs: [Option<ID3D11ShaderResourceView>; 3],
    uav: Option<ID3D11UnorderedAccessView>,
    cand_buf: ID3D11Buffer,
    changed_buf: ID3D11Buffer,
    changed_stage: ID3D11Buffer,
    cb: ID3D11Buffer,
    pub w: usize,
    pub h: usize,
    pub tx: usize,
    pub ty: usize,
}

fn buffer(dev: &ID3D11Device, tiles: usize, usage: D3D11_USAGE, bind: u32, cpu: u32, structured: bool) -> Res<ID3D11Buffer> {
    let d = D3D11_BUFFER_DESC { ByteWidth: (tiles * 4) as u32, Usage: usage, BindFlags: bind, CPUAccessFlags: cpu,
        MiscFlags: if structured { D3D11_RESOURCE_MISC_BUFFER_STRUCTURED.0 as u32 } else { 0 }, StructureByteStride: if structured { 4 } else { 0 } };
    let mut b = None;
    unsafe { dev.CreateBuffer(&d, None, Some(&mut b))? };
    Ok(b.ok_or("no buffer")?)
}

fn texture(dev: &ID3D11Device, w: usize, h: usize) -> Res<ID3D11Texture2D> {
    let d = D3D11_TEXTURE2D_DESC { Width: w as u32, Height: h as u32, MipLevels: 1, ArraySize: 1, Format: DXGI_FORMAT_B8G8R8A8_UNORM,
        SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 }, Usage: D3D11_USAGE_DEFAULT, BindFlags: D3D11_BIND_SHADER_RESOURCE.0 as u32,
        CPUAccessFlags: 0, MiscFlags: 0 };
    let mut t = None;
    unsafe { dev.CreateTexture2D(&d, None, Some(&mut t))? };
    Ok(t.ok_or("no texture")?)
}

impl GpuDiff {
    pub fn new(dev: &ID3D11Device, ctx: &ID3D11DeviceContext, w: usize, h: usize) -> Res<GpuDiff> {
        let (tx, ty) = (w.div_ceil(TILE), h.div_ceil(TILE));
        let tiles = tx * ty;
        let mut blob = None;
        let mut err = None;
        let r = unsafe { D3DCompile(HLSL.as_ptr() as *const _, HLSL.len(), None, None, None, s!("main"), s!("cs_5_0"), D3DCOMPILE_OPTIMIZATION_LEVEL3, 0, &mut blob, Some(&mut err)) };
        if let Err(e) = r {
            let msg = err.map(|b| unsafe { String::from_utf8_lossy(std::slice::from_raw_parts(b.GetBufferPointer() as *const u8, b.GetBufferSize())).into_owned() }).unwrap_or_default();
            return Err(format!("compute shader compile failed: {e} {msg}").into());
        }
        let blob = blob.ok_or("no shader blob")?;
        let code = unsafe { std::slice::from_raw_parts(blob.GetBufferPointer() as *const u8, blob.GetBufferSize()) };
        let mut cs = None;
        unsafe { dev.CreateComputeShader(code, None, Some(&mut cs))? };
        let (cur, prev) = (texture(dev, w, h)?, texture(dev, w, h)?);
        let cand_buf = buffer(dev, tiles, D3D11_USAGE_DEFAULT, D3D11_BIND_SHADER_RESOURCE.0 as u32, 0, true)?;
        let changed_buf = buffer(dev, tiles, D3D11_USAGE_DEFAULT, D3D11_BIND_UNORDERED_ACCESS.0 as u32, 0, true)?;
        let changed_stage = buffer(dev, tiles, D3D11_USAGE_STAGING, 0, D3D11_CPU_ACCESS_READ.0 as u32, false)?;
        let cbd = D3D11_BUFFER_DESC { ByteWidth: 16, Usage: D3D11_USAGE_IMMUTABLE, BindFlags: D3D11_BIND_CONSTANT_BUFFER.0 as u32, CPUAccessFlags: 0, MiscFlags: 0, StructureByteStride: 0 };
        let cbv: [u32; 4] = [tx as u32, w as u32, h as u32, 0];
        let init = D3D11_SUBRESOURCE_DATA { pSysMem: cbv.as_ptr() as *const _, SysMemPitch: 0, SysMemSlicePitch: 0 };
        let mut cb = None;
        unsafe { dev.CreateBuffer(&cbd, Some(&init), Some(&mut cb))? };
        let (mut s0, mut s1, mut s2, mut uav) = (None, None, None, None);
        unsafe {
            dev.CreateShaderResourceView(&cur, None, Some(&mut s0))?;
            dev.CreateShaderResourceView(&prev, None, Some(&mut s1))?;
            dev.CreateShaderResourceView(&cand_buf, None, Some(&mut s2))?;
            dev.CreateUnorderedAccessView(&changed_buf, None, Some(&mut uav))?;
        }
        Ok(GpuDiff { ctx: ctx.clone(), cur, prev, cs: cs.ok_or("no compute shader")?, srvs: [s0, s1, s2], uav,
            cand_buf, changed_buf, changed_stage, cb: cb.ok_or("no constant buffer")?, w, h, tx, ty })
    }

    /// Which tiles of `cur` differ from `prev`. Only tiles with `cand[t] != 0` are looked at (others read as unchanged).
    /// Blocks until the GPU is done (one small read-back, 4 bytes per tile).
    pub fn changed_tiles(&mut self, cand: &[u32]) -> Res<Vec<bool>> {
        let tiles = self.tx * self.ty;
        assert_eq!(cand.len(), tiles);
        unsafe {
            self.ctx.UpdateSubresource(&self.cand_buf, 0, None, cand.as_ptr() as *const _, 0, 0);
            self.ctx.ClearUnorderedAccessViewUint(self.uav.as_ref().unwrap(), &[0; 4]);
            self.ctx.CSSetShader(&self.cs, None);
            self.ctx.CSSetConstantBuffers(0, Some(&[Some(self.cb.clone())]));
            self.ctx.CSSetShaderResources(0, Some(&self.srvs));
            self.ctx.CSSetUnorderedAccessViews(0, 1, Some(&self.uav as *const _ as *const Option<ID3D11UnorderedAccessView>), None);
            self.ctx.Dispatch(self.tx as u32, self.ty as u32, 1);
            // Unbind so the textures can be copied to again.
            self.ctx.CSSetShaderResources(0, Some(&[None, None, None]));
            let none: Option<ID3D11UnorderedAccessView> = None;
            self.ctx.CSSetUnorderedAccessViews(0, 1, Some(&none as *const _), None);
            self.ctx.CopyResource(&self.changed_stage, &self.changed_buf);
            let mut m = D3D11_MAPPED_SUBRESOURCE::default();
            self.ctx.Map(&self.changed_stage, 0, D3D11_MAP_READ, 0, Some(&mut m))?;
            let v = std::slice::from_raw_parts(m.pData as *const u32, tiles).iter().map(|&x| x != 0).collect();
            self.ctx.Unmap(&self.changed_stage, 0);
            Ok(v)
        }
    }

    /// `prev` := `cur` for these rectangles (GPU to GPU).
    pub fn commit(&self, rects: &[Rect]) {
        for &(x, y, w, h) in rects {
            let b = D3D11_BOX { left: x as u32, top: y as u32, front: 0, right: (x + w) as u32, bottom: (y + h) as u32, back: 1 };
            unsafe { self.ctx.CopySubresourceRegion(&self.prev, 0, x as u32, y as u32, 0, &self.cur, 0, Some(&b)) };
        }
    }

    pub fn commit_all(&self) { unsafe { self.ctx.CopyResource(&self.prev, &self.cur) }; }
}

/// Candidate mask (1 per tile) for a list of pixel rectangles.
pub fn candidates(rects: &[Rect], w: usize, h: usize) -> Vec<u32> {
    let (tx, ty) = (w.div_ceil(TILE), h.div_ceil(TILE));
    let mut m = vec![0u32; tx * ty];
    for &(x, y, rw, rh) in rects {
        let (x0, y0, x1, y1) = (x.max(0) as usize, y.max(0) as usize, ((x + rw).max(0) as usize).min(w), ((y + rh).max(0) as usize).min(h));
        if x1 <= x0 || y1 <= y0 { continue; }
        for t in y0 / TILE..=(y1 - 1) / TILE { for s in x0 / TILE..=(x1 - 1) / TILE { m[t * tx + s] = 1; } }
    }
    m
}

/// Changed tiles to pixel rectangles: runs along a tile row, then equal runs in consecutive rows merged into one rectangle.
pub fn tiles_to_rects(changed: &[bool], tx: usize, ty: usize, w: usize, h: usize) -> Vec<Rect> {
    let mut out: Vec<Rect> = Vec::new();
    let mut open: Vec<(usize, usize, usize)> = Vec::new(); // (x tile start, x tile end, y tile start) of rows still growing
    for r in 0..=ty {
        let mut runs = Vec::new();
        if r < ty {
            let mut s = 0;
            while s < tx {
                if changed[r * tx + s] { let mut e = s; while e < tx && changed[r * tx + e] { e += 1; } runs.push((s, e)); s = e; } else { s += 1; }
            }
        }
        let mut next_open = Vec::new();
        for &(s, e, y0) in &open {
            if runs.contains(&(s, e)) { next_open.push((s, e, y0)); }
            else { out.push(rect(s, e, y0, r, w, h)); }
        }
        for &(s, e) in &runs { if !open.iter().any(|&(os, oe, _)| (os, oe) == (s, e)) { next_open.push((s, e, r)); } }
        open = next_open;
    }
    out
}

fn rect(s: usize, e: usize, y0: usize, y1: usize, w: usize, h: usize) -> Rect {
    let (x0, x1, py0, py1) = (s * TILE, (e * TILE).min(w), y0 * TILE, (y1 * TILE).min(h));
    (x0 as i32, py0 as i32, (x1 - x0) as i32, (py1 - py0) as i32)
}

#[cfg(test)]
mod tests {
    use super::*;
    use windows::Win32::Foundation::HMODULE;
    use windows::Win32::Graphics::Direct3D::{D3D_DRIVER_TYPE_HARDWARE, D3D_DRIVER_TYPE_WARP};

    #[test]
    fn tiles_merge_into_few_rectangles() {
        // 4x3 tiles: a 2x2 block at (1,0) plus a lone tile at (3,2); frame 250x150 (partial last tile column/row).
        let mut c = vec![false; 12];
        for &i in &[1, 2, 5, 6, 11] { c[i] = true; }
        let r = tiles_to_rects(&c, 4, 3, 250, 150);
        assert_eq!(r, vec![(64, 0, 128, 128), (192, 128, 58, 22)]);
        assert!(tiles_to_rects(&vec![false; 12], 4, 3, 250, 150).is_empty());
    }

    #[test]
    fn candidates_cover_the_rectangles() {
        let m = candidates(&[(60, 60, 10, 10)], 200, 130); // straddles four tiles
        assert_eq!(m.iter().sum::<u32>(), 4);
        assert_eq!((m[0], m[1], m[4], m[5]), (1, 1, 1, 1));
        assert_eq!(candidates(&[(0, 0, 200, 130)], 200, 130).iter().sum::<u32>(), 12);
        assert_eq!(candidates(&[(500, 500, 10, 10)], 200, 130).iter().sum::<u32>(), 0);
    }

    /// The GPU of this PC (whatever vendor) and WARP, the software rasteriser every Windows 11 has.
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

    fn upload(ctx: &ID3D11DeviceContext, tex: &ID3D11Texture2D, w: usize, px: &[u8]) {
        unsafe { ctx.UpdateSubresource(tex, 0, None, px.as_ptr() as *const _, (w * 4) as u32, 0) };
    }

    #[test]
    fn gpu_diff_finds_exactly_the_changed_tiles() { for (dev, ctx, which) in devices() { check(dev, ctx, which); } }

    fn check(dev: ID3D11Device, ctx: ID3D11DeviceContext, which: &str) {
        let (w, h) = (200usize, 130usize); // 4x3 tiles, partial edge tiles
        let mut g = GpuDiff::new(&dev, &ctx, w, h).expect("compute pipeline");
        let a: Vec<u8> = (0..w * h * 4).map(|i| (i * 7 % 251) as u8).collect();
        upload(&ctx, &g.cur, w, &a);
        upload(&ctx, &g.prev, w, &a);
        let all = vec![1u32; 12];
        assert!(g.changed_tiles(&all).unwrap().iter().all(|c| !c), "identical frames: nothing changed ({which})");

        let mut b = a.clone();
        let mut flip = |x: usize, y: usize| b[(y * w + x) * 4 + 1] ^= 1; // one bit of one pixel
        flip(0, 0);        // tile (0,0)
        flip(199, 129);    // tile (3,2), the partial corner
        flip(70, 64);      // tile (1,1)
        upload(&ctx, &g.cur, w, &b);
        let ch = g.changed_tiles(&all).unwrap();
        let want: Vec<usize> = vec![0, 5, 11];
        assert_eq!(ch.iter().enumerate().filter(|(_, &c)| c).map(|(i, _)| i).collect::<Vec<_>>(), want, "({which})");

        // Candidates restrict the search: tile 5 is not a candidate, so it is not reported.
        let mut cand = vec![1u32; 12];
        cand[5] = 0;
        let ch = g.changed_tiles(&cand).unwrap();
        assert_eq!(ch.iter().enumerate().filter(|(_, &c)| c).map(|(i, _)| i).collect::<Vec<_>>(), vec![0, 11]);

        // After committing, the frames match again.
        g.commit_all();
        assert!(g.changed_tiles(&all).unwrap().iter().all(|c| !c));
        eprintln!("gpu diff verified on {which}");
    }
}

