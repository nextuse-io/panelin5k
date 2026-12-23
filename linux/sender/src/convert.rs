// SPDX-License-Identifier: GPL-3.0-only
//! CPU stage (a GPU path may replace it later): tile diff against the reference
//! capture, BGRA rect extraction, and NV12 conversion with exactly the macOS sender's maths
//! (`FrameEncoder.swift` `diff_nv12`): BT.709 full range, luma per pixel, chroma = 2x2 average of
//! (B-Y)/1.8556 and (R-Y)/1.5748, rounded with rint. Work is split over threads by rows.
use std::thread;

/// A captured frame in memory: 4 bytes per pixel, B,G,R,X order unless `swap_rb` (R,G,B,X).
#[derive(Clone, Copy)]
pub struct Image<'a> {
    pub px: &'a [u8],
    pub stride: usize,
    pub w: usize,
    pub h: usize,
    pub swap_rb: bool,
    /// Intel X-tiling: 4 KiB tiles of 512 bytes (128 pixels) x 8 rows, tiles in row-major order; `stride` is the pitch.
    /// Pixels are contiguous only within one tile row (128 pixels), see `run`.
    pub xtiled: bool,
}

impl Image<'_> {
    /// Byte offset of pixel (x, y).
    #[inline(always)]
    pub fn off(&self, y: usize, x: usize) -> usize {
        if !self.xtiled { y * self.stride + x * 4 }
        else { (y / 8) * self.stride * 8 + (x / 128) * 4096 + (y % 8) * 512 + (x % 128) * 4 }
    }
    /// How many pixels from x on are contiguous in memory.
    #[inline(always)]
    pub fn run(&self, x: usize) -> usize { if self.xtiled { 128 - x % 128 } else { usize::MAX } }
    /// The bytes of `n` pixels starting at (x, y); they must not cross a tile edge (`n <= run(x)`).
    #[inline(always)]
    pub fn span(&self, y: usize, x: usize, n: usize) -> &[u8] { let o = self.off(y, x); &self.px[o..o + n * 4] }
}

pub fn threads() -> usize { thread::available_parallelism().map(|n| n.get()).unwrap_or(4).clamp(1, 16) }

/// Splits `0..n` into at most `k` contiguous chunks whose starts are multiples of `align`.
fn chunks(n: usize, k: usize, align: usize) -> Vec<(usize, usize)> {
    let units = n.div_ceil(align);
    let per = units.div_ceil(k.max(1)).max(1);
    (0..units).step_by(per).map(|u| (u * align, ((u + per) * align).min(n))).collect()
}

/// Which candidate tiles differ between `cur` and `refr` (tile size `tile`).
pub fn diff_tiles(cur: &Image, refr: &Image, cand: &[bool], tiles_x: usize, tile: usize) -> Vec<bool> {
    let tiles_y = cur.h.div_ceil(tile);
    let mut out = vec![false; tiles_x * tiles_y];
    let rows = chunks(tiles_y, threads(), 1);
    thread::scope(|s| {
        let mut rest: &mut [bool] = &mut out;
        for &(t0, t1) in &rows {
            let (mine, r) = rest.split_at_mut((t1 - t0) * tiles_x);
            rest = r;
            s.spawn(move || {
                for ty in t0..t1 {
                    for tx in 0..tiles_x {
                        let i = ty * tiles_x + tx;
                        if !cand[i] { continue; }
                        let (x0, y0) = (tx * tile, ty * tile);
                        let (x1, y1) = ((x0 + tile).min(cur.w), (y0 + tile).min(cur.h));
                        mine[i - t0 * tiles_x] = (y0..y1).any(|y| {
                            cur.span(y, x0, x1 - x0) != refr.span(y, x0, x1 - x0)
                        });
                    }
                }
            });
        }
    });
    out
}

/// Tightly packed BGRA rows of a rectangle.
pub fn bgra_rect(img: &Image, x: usize, y: usize, w: usize, h: usize, out: &mut Vec<u8>) {
    out.reserve(w * h * 4);
    for r in y..y + h {
        let mut px = x;
        while px < x + w {
            let n = (x + w - px).min(img.run(px));
            let seg = img.span(r, px, n);
            if img.swap_rb {
                for p in seg.chunks_exact(4) { out.extend_from_slice(&[p[2], p[1], p[0], p[3]]); }
            } else {
                out.extend_from_slice(seg);
            }
            px += n;
        }
    }
}

/// NV12 of one rectangle (x, y, w, h even) taken from a finished full-frame NV12 plane instead of converted: `plane` is the
/// Y plane (`pw` x `ph` bytes) followed by the interleaved CbCr plane (`pw` x `ph / 2` bytes), both with rows `pw` bytes long.
/// The output has the layout of `nv12_rect` (PROTOCOL.md §6.3). For a capture that converts on the GPU.
pub fn nv12_rect_from_plane(plane: &[u8], pw: usize, ph: usize, x: usize, y: usize, w: usize, h: usize, out: &mut Vec<u8>) {
    debug_assert!(x % 2 == 0 && y % 2 == 0 && w % 2 == 0 && h % 2 == 0 && x + w <= pw && y + h <= ph && plane.len() >= pw * ph * 3 / 2);
    out.reserve(w * h * 3 / 2);
    if x == 0 && w == pw {
        out.extend_from_slice(&plane[y * pw..(y + h) * pw]);
        out.extend_from_slice(&plane[pw * ph + y / 2 * pw..pw * ph + (y + h) / 2 * pw]);
        return;
    }
    for r in y..y + h { out.extend_from_slice(&plane[r * pw + x..r * pw + x + w]); }
    for r in y / 2..(y + h) / 2 { let o = pw * ph + r * pw + x; out.extend_from_slice(&plane[o..o + w]); }
}

/// Round to nearest and clamp to a byte (half up; `round_ties_even` is a libm call without SSE4.1).
#[inline(always)]
fn q(v: f32) -> u8 { (v.clamp(0.0, 255.0) + 0.5) as u8 }

/// NV12 of one rectangle (x, y, w, h even): Y rows then interleaved CbCr rows (PROTOCOL.md §6.3).
pub fn nv12_rect(img: &Image, x: usize, y: usize, w: usize, h: usize, out: &mut Vec<u8>) {
    debug_assert!(x % 2 == 0 && y % 2 == 0 && w % 2 == 0 && h % 2 == 0);
    let n = w * h * 3 / 2;
    let base = out.len();
    out.reserve(n);
    // Every byte of the new range is written below before it is read: no zero-fill of 22 MB per 5K frame.
    let dst = unsafe { std::slice::from_raw_parts_mut(out.as_mut_ptr().add(base), n) };
    let (ybuf, uvbuf) = dst.split_at_mut(w * h);
    // Parallel by pairs of rows; small rects stay on one thread. Threads pull small chunks from a shared queue instead of
    // getting one equal slice each: on a hybrid CPU (performance + efficiency cores) the slowest slice decided the time.
    let pairs = h / 2;
    let k = if w * h >= 256 * 1024 { threads() } else { 1 };
    let chunk = if k == 1 { pairs.max(1) } else { 8 };
    let mut work: Vec<(usize, usize, &mut [u8], &mut [u8])> = Vec::new();
    let (mut yr, mut uvr): (&mut [u8], &mut [u8]) = (ybuf, uvbuf);
    let mut p0 = 0;
    while p0 < pairs {
        let p1 = (p0 + chunk).min(pairs);
        let (ym, yrest) = yr.split_at_mut((p1 - p0) * 2 * w);
        let (uvm, uvrest) = uvr.split_at_mut((p1 - p0) * w);
        yr = yrest; uvr = uvrest;
        work.push((p0, p1, ym, uvm));
        p0 = p1;
    }
    let queue = std::sync::Mutex::new(work.into_iter());
    let drain = |img: Image| loop {
        let item = queue.lock().unwrap().next();
        match item { Some((p0, p1, ym, uvm)) => convert_rows(&img, x, y + p0 * 2, w, p1 - p0, ym, uvm), None => break }
    };
    if k == 1 { drain(*img); } else {
        thread::scope(|s| { for _ in 0..k { let img = *img; let drain = &drain; s.spawn(move || drain(img)); } });
    }
    unsafe { out.set_len(base + n) };
}

// BT.709 full range in byte units: Y = R*KR + G*KG + B*KB; Cb = (B - Y) / 1.8556, Cr = (R - Y) / 1.5748,
// chroma averaged over the 2x2 block (the macOS FrameEncoder's maths, computed without per-pixel divisions).
const KR: f32 = 0.2126;
const KG: f32 = 0.7152;
const KB: f32 = 0.0722;
const CB: f32 = 0.25 / 1.8556;
const CR: f32 = 0.25 / 1.5748;

fn convert_rows(img: &Image, x: usize, y: usize, w: usize, pairs: usize, ym: &mut [u8], uvm: &mut [u8]) {
    #[cfg(target_arch = "x86_64")]
    if w % 16 == 0 && (!img.xtiled || x % 16 == 0) && is_x86_feature_detected!("avx2") {
        // Same maths, same operation order as the scalar loop below, so the bytes are identical (see the test).
        return unsafe { simd::convert_rows_avx2(img, x, y, w, pairs, ym, uvm) };
    }
    convert_rows_scalar(img, x, y, w, pairs, ym, uvm)
}

fn convert_rows_scalar(img: &Image, x: usize, y: usize, w: usize, pairs: usize, ym: &mut [u8], uvm: &mut [u8]) {
    let (ri, bi) = if img.swap_rb { (0, 2) } else { (2, 0) };
    for p in 0..pairs {
        let (ra, rb) = (y + p * 2, y + p * 2 + 1);
        let (y0, y1) = ym[p * 2 * w..(p * 2 + 2) * w].split_at_mut(w);
        let uv = &mut uvm[p * w..(p + 1) * w];
        for j in 0..w / 2 {
            // x is even, so both pixels of a block sit in the same tile row.
            let (oa, ob) = (img.off(ra, x + j * 2), img.off(rb, x + j * 2));
            let (a, b) = (&img.px[oa..oa + 8], &img.px[ob..ob + 8]);
            let px = |s: &[u8], o: usize| (s[o + ri] as f32, s[o + 1] as f32, s[o + bi] as f32);
            let (p0, p1, p2, p3) = (px(a, 0), px(a, 4), px(b, 0), px(b, 4));
            let l = |p: (f32, f32, f32)| p.0 * KR + p.1 * KG + p.2 * KB;
            let (l0, l1, l2, l3) = (l(p0), l(p1), l(p2), l(p3));
            y0[j * 2] = q(l0); y0[j * 2 + 1] = q(l1); y1[j * 2] = q(l2); y1[j * 2 + 1] = q(l3);
            let sl = l0 + l1 + l2 + l3;
            uv[j * 2] = q((p0.2 + p1.2 + p2.2 + p3.2 - sl) * CB + 128.0);
            uv[j * 2 + 1] = q((p0.0 + p1.0 + p2.0 + p3.0 - sl) * CR + 128.0);
        }
    }
}

#[cfg(target_arch = "x86_64")]
mod simd {
    use super::{Image, CB, CR, KB, KG, KR};
    use std::arch::x86_64::*;

    /// (R, G, B) of 8 pixels as f32. Memory order B,G,R,X, or R,G,B,X when `swap`.
    #[target_feature(enable = "avx2")]
    #[inline]
    unsafe fn chan(v: __m256i, swap: bool) -> (__m256, __m256, __m256) {
        let m = _mm256_set1_epi32(0xFF);
        let (b, g, r) = (_mm256_and_si256(v, m), _mm256_and_si256(_mm256_srli_epi32(v, 8), m), _mm256_and_si256(_mm256_srli_epi32(v, 16), m));
        let (r, b) = if swap { (b, r) } else { (r, b) };
        (_mm256_cvtepi32_ps(r), _mm256_cvtepi32_ps(g), _mm256_cvtepi32_ps(b))
    }

    /// Y = (R*KR + G*KG) + B*KB, like the scalar code (no fused multiply-add).
    #[target_feature(enable = "avx2")]
    #[inline]
    unsafe fn lum(r: __m256, g: __m256, b: __m256) -> __m256 {
        _mm256_add_ps(_mm256_add_ps(_mm256_mul_ps(r, _mm256_set1_ps(KR)), _mm256_mul_ps(g, _mm256_set1_ps(KG))), _mm256_mul_ps(b, _mm256_set1_ps(KB)))
    }

    /// Clamp to 0..255, add 0.5, truncate: the scalar `q`.
    #[target_feature(enable = "avx2")]
    #[inline]
    unsafe fn q8(v: __m256) -> __m256i {
        let v = _mm256_min_ps(_mm256_max_ps(v, _mm256_setzero_ps()), _mm256_set1_ps(255.0));
        _mm256_cvttps_epi32(_mm256_add_ps(v, _mm256_set1_ps(0.5)))
    }

    /// 16 values in pixel order as bytes.
    #[target_feature(enable = "avx2")]
    #[inline]
    unsafe fn pack16(a: __m256i, b: __m256i) -> __m128i {
        let t = _mm256_packus_epi32(a, b);
        let t = _mm256_permute4x64_epi64(t, 0b11_01_10_00);
        let t = _mm256_packus_epi16(t, t);
        _mm_unpacklo_epi64(_mm256_castsi256_si128(t), _mm256_extracti128_si256(t, 1))
    }

    /// ((a[2j] + a[2j+1]) + b[2j]) + b[2j+1] for the 2x2 blocks of 8 pixels, laid out [j0 j1 j0 j1 | j2 j3 j2 j3].
    #[target_feature(enable = "avx2")]
    #[inline]
    unsafe fn block_sum(a: __m256, b: __m256) -> __m256 {
        let h = _mm256_hadd_ps(a, a);
        let (be, bo) = (_mm256_shuffle_ps(b, b, 0b10_00_10_00), _mm256_shuffle_ps(b, b, 0b11_01_11_01));
        _mm256_add_ps(_mm256_add_ps(h, be), bo)
    }

    /// Interleaved Cb,Cr bytes of the 4 blocks in 8 pixel pairs (low 8 bytes).
    #[target_feature(enable = "avx2")]
    #[inline]
    unsafe fn chroma(la: __m256, ra: __m256, ba: __m256, lb: __m256, rb: __m256, bb: __m256) -> __m128i {
        let sl = block_sum(la, lb);
        let (bs, rs) = (block_sum(ba, bb), block_sum(ra, rb));
        let cb = _mm256_add_ps(_mm256_mul_ps(_mm256_sub_ps(bs, sl), _mm256_set1_ps(CB)), _mm256_set1_ps(128.0));
        let cr = _mm256_add_ps(_mm256_mul_ps(_mm256_sub_ps(rs, sl), _mm256_set1_ps(CR)), _mm256_set1_ps(128.0));
        let idx = _mm256_setr_epi32(0, 1, 4, 5, 0, 1, 4, 5);
        let to8 = |v: __m256| {
            let x = _mm256_castsi256_si128(_mm256_permutevar8x32_epi32(q8(v), idx));
            let w = _mm_packus_epi32(x, x);
            _mm_packus_epi16(w, w)
        };
        _mm_unpacklo_epi8(to8(cb), to8(cr))
    }

    /// `w` must be a multiple of 16.
    #[target_feature(enable = "avx2")]
    pub unsafe fn convert_rows_avx2(img: &Image, x: usize, y: usize, w: usize, pairs: usize, ym: &mut [u8], uvm: &mut [u8]) {
        let swap = img.swap_rb;
        for p in 0..pairs {
            let (ra, rb) = (y + p * 2, y + p * 2 + 1);
            assert!(img.off(rb, x + w - 1) + 4 <= img.px.len());
            let base = img.px.as_ptr();
            let y0 = ym[p * 2 * w..(p * 2 + 2) * w].as_mut_ptr();
            let y1 = y0.add(w);
            let uv = uvm[p * w..(p + 1) * w].as_mut_ptr();
            let mut i = 0;
            while i < w {
                let ld = |r: usize, k: usize| _mm256_loadu_si256(base.add(img.off(r, x + i + k)) as *const __m256i);
                let ((ra0, ga0, ba0), (ra1, ga1, ba1)) = (chan(ld(ra, 0), swap), chan(ld(ra, 8), swap));
                let ((rb0, gb0, bb0), (rb1, gb1, bb1)) = (chan(ld(rb, 0), swap), chan(ld(rb, 8), swap));
                let (la0, la1, lb0, lb1) = (lum(ra0, ga0, ba0), lum(ra1, ga1, ba1), lum(rb0, gb0, bb0), lum(rb1, gb1, bb1));
                _mm_storeu_si128(y0.add(i) as *mut __m128i, pack16(q8(la0), q8(la1)));
                _mm_storeu_si128(y1.add(i) as *mut __m128i, pack16(q8(lb0), q8(lb1)));
                let (c0, c1) = (chroma(la0, ra0, ba0, lb0, rb0, bb0), chroma(la1, ra1, ba1, lb1, rb1, bb1));
                _mm_storeu_si128(uv.add(i) as *mut __m128i, _mm_unpacklo_epi64(c0, c1));
                i += 16;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn rect_from_plane_matches_converting_the_rect() {
        let (w, h) = (64usize, 32usize);
        let px: Vec<u8> = (0..w * h * 4).map(|i| (i * 31 % 253) as u8).collect();
        let im = Image { px: &px, stride: w * 4, w, h, swap_rb: false, xtiled: false };
        let mut plane = Vec::new();
        nv12_rect(&im, 0, 0, w, h, &mut plane);
        for &(x, y, rw, rh) in &[(0, 0, w, h), (0, 8, w, 16), (16, 4, 32, 12), (2, 0, 6, 2)] {
            let (mut a, mut b) = (Vec::new(), Vec::new());
            nv12_rect(&im, x, y, rw, rh, &mut a);
            nv12_rect_from_plane(&plane, w, h, x, y, rw, rh, &mut b);
            assert_eq!(a.len(), b.len());
            // The chroma of a rect is the 2x2 average of its own pixels, so the plane and the rect agree exactly.
            assert_eq!(a, b, "rect {x},{y} {rw}x{rh}");
        }
    }

    use super::*;

    fn img(w: usize, h: usize, f: impl Fn(usize, usize) -> [u8; 4]) -> Vec<u8> {
        let mut v = Vec::with_capacity(w * h * 4);
        for y in 0..h { for x in 0..w { v.extend_from_slice(&f(x, y)); } }
        v
    }

    #[test]
    fn nv12_known_colours() {
        // BGRA white, black, pure red, pure blue blocks (2x2 each)
        let px = img(8, 2, |x, _| match x / 2 { 0 => [255, 255, 255, 255], 1 => [0, 0, 0, 255], 2 => [0, 0, 255, 255], _ => [255, 0, 0, 255] });
        let im = Image { px: &px, stride: 32, w: 8, h: 2, swap_rb: false, xtiled: false };
        let mut out = Vec::new();
        nv12_rect(&im, 0, 0, 8, 2, &mut out);
        assert_eq!(&out[0..8], &[255, 255, 0, 0, 54, 54, 18, 18]);
        // chroma: white/black neutral; red: Cb = (0-.2126)/1.8556 -> 99, Cr = (1-.2126)/1.5748 -> 255; blue: Cb 255, Cr 116
        assert_eq!(&out[16..24], &[128, 128, 128, 128, 99, 255, 255, 116]);
    }

    #[test]
    fn swapped_input_gives_same_output() {
        let px = img(64, 32, |x, y| [(x * 3) as u8, (y * 7) as u8, (x ^ y) as u8, 255]);
        let sw: Vec<u8> = px.chunks(4).flat_map(|p| [p[2], p[1], p[0], p[3]]).collect();
        let (a, b) = (Image { px: &px, stride: 256, w: 64, h: 32, swap_rb: false, xtiled: false }, Image { px: &sw, stride: 256, w: 64, h: 32, swap_rb: true, xtiled: false });
        let (mut na, mut nb, mut ba, mut bb) = (Vec::new(), Vec::new(), Vec::new(), Vec::new());
        nv12_rect(&a, 2, 4, 40, 20, &mut na); nv12_rect(&b, 2, 4, 40, 20, &mut nb);
        bgra_rect(&a, 3, 5, 17, 9, &mut ba); bgra_rect(&b, 3, 5, 17, 9, &mut bb);
        assert_eq!(na, nb);
        assert_eq!(ba, bb);
    }

    #[test]
    fn parallel_equals_single_rect_conversion() {
        let (w, h) = (1024, 512);
        let px = img(w, h, |x, y| [(x * 31 + y) as u8, (y * 13) as u8, (x * y) as u8, 0]);
        let im = Image { px: &px, stride: w * 4, w, h, swap_rb: false, xtiled: false };
        let mut full = Vec::new();
        nv12_rect(&im, 0, 0, w, h, &mut full); // parallel path
        // A sub-rect converted on its own must equal the same region of the full conversion.
        let mut part = Vec::new();
        nv12_rect(&im, 64, 128, 128, 64, &mut part);
        for r in 0..64 { assert_eq!(&part[r * 128..(r + 1) * 128], &full[(128 + r) * w + 64..(128 + r) * w + 192]); }
        let (uvp, uvf) = (&part[128 * 64..], &full[w * h..]);
        for r in 0..32 { assert_eq!(&uvp[r * 128..(r + 1) * 128], &uvf[(64 + r) * w + 64..(64 + r) * w + 192]); }
    }

    #[test]
    fn diff_finds_changed_tiles_only_among_candidates() {
        let (w, h) = (200, 130);
        let a = img(w, h, |_, _| [1, 2, 3, 4]);
        let mut b = a.clone();
        b[(70 * w + 130) * 4] = 9; // tile (2, 1)
        b[(129 * w + 199) * 4 + 2] = 9; // tile (3, 2), clipped edge tile
        b[(0 * w + 0) * 4] = 9; // tile (0, 0), but not a candidate
        let (ia, ib) = (Image { px: &a, stride: w * 4, w, h, swap_rb: false, xtiled: false }, Image { px: &b, stride: w * 4, w, h, swap_rb: false, xtiled: false });
        let tx = w.div_ceil(64);
        let mut cand = vec![true; tx * h.div_ceil(64)];
        cand[0] = false;
        let d = diff_tiles(&ib, &ia, &cand, tx, 64);
        let set: Vec<usize> = (0..d.len()).filter(|&i| d[i]).collect();
        assert_eq!(set, vec![tx + 2, 2 * tx + 3]);
    }

    #[cfg(target_arch = "x86_64")]
    #[test]
    fn avx2_matches_scalar() {
        if !is_x86_feature_detected!("avx2") { return; }
        // pseudo-random pixels incl. extremes, an offset rectangle, both channel orders
        let (w, h) = (96usize, 12usize);
        let mut seed = 0x1234_5678u32;
        let px: Vec<u8> = (0..w * h * 4).map(|i| { seed = seed.wrapping_mul(1664525).wrapping_add(1013904223); if i % 61 == 0 { 255 } else if i % 67 == 0 { 0 } else { (seed >> 24) as u8 } }).collect();
        for swap_rb in [false, true] {
            let im = Image { px: &px, stride: w * 4, w, h, swap_rb, xtiled: false };
            for (x, y, rw, rh) in [(0usize, 0usize, 96usize, 12usize), (16, 2, 64, 8), (2, 4, 80, 6)] {
                let (mut ya, mut uva) = (vec![0u8; rw * rh], vec![0u8; rw * rh / 2]);
                let (mut yb, mut uvb) = (vec![1u8; rw * rh], vec![1u8; rw * rh / 2]);
                convert_rows_scalar(&im, x, y, rw, rh / 2, &mut ya, &mut uva);
                unsafe { simd::convert_rows_avx2(&im, x, y, rw, rh / 2, &mut yb, &mut uvb) };
                assert!(ya == yb, "luma differs (swap {swap_rb}, rect {x},{y} {rw}x{rh})");
                assert!(uva == uvb, "chroma differs (swap {swap_rb}, rect {x},{y} {rw}x{rh})");
            }
        }
    }

    /// A linear BGRA image rewritten into the X-tiled layout.
    fn to_xtiled(px: &[u8], w: usize, h: usize) -> Vec<u8> {
        let mut t = vec![0u8; w * h * 4];
        let lin = Image { px, stride: w * 4, w, h, swap_rb: false, xtiled: false };
        let til = Image { px: &[], stride: w * 4, w, h, swap_rb: false, xtiled: true };
        for y in 0..h { for x in 0..w { let (a, b) = (lin.off(y, x), til.off(y, x)); t[b..b + 4].copy_from_slice(&px[a..a + 4]); } }
        t
    }

    #[test]
    fn xtiled_reads_like_linear() {
        let (w, h) = (384usize, 48usize); // 3 tiles wide, 6 tile rows
        let mut seed = 99u32;
        let px: Vec<u8> = (0..w * h * 4).map(|_| { seed = seed.wrapping_mul(1664525).wrapping_add(1013904223); (seed >> 24) as u8 }).collect();
        let t = to_xtiled(&px, w, h);
        for swap_rb in [false, true] {
            let lin = Image { px: &px, stride: w * 4, w, h, swap_rb, xtiled: false };
            let til = Image { px: &t, stride: w * 4, w, h, swap_rb, xtiled: true };
            for (x, y, rw, rh) in [(0usize, 0usize, 384usize, 48usize), (64, 8, 256, 16), (128, 16, 128, 32), (2, 4, 96, 6)] {
                let (mut a, mut b) = (Vec::new(), Vec::new());
                nv12_rect(&lin, x, y, rw, rh, &mut a);
                nv12_rect(&til, x, y, rw, rh, &mut b);
                assert!(a == b, "nv12 differs (swap {swap_rb}, rect {x},{y} {rw}x{rh})");
                let (mut a, mut b) = (Vec::new(), Vec::new());
                bgra_rect(&lin, x, y, rw, rh, &mut a);
                bgra_rect(&til, x, y, rw, rh, &mut b);
                assert!(a == b, "bgra differs (swap {swap_rb}, rect {x},{y} {rw}x{rh})");
            }
        }
        // tile diff: flip one pixel in each
        let mut px2 = px.clone();
        px2[(20 * w + 200) * 4] ^= 0xFF;
        let t2 = to_xtiled(&px2, w, h);
        let cand = vec![true; (w / 64) * (h / 64 + 1)];
        let (la, lb) = (Image { px: &px, stride: w * 4, w, h, swap_rb: false, xtiled: false }, Image { px: &px2, stride: w * 4, w, h, swap_rb: false, xtiled: false });
        let (ta, tb) = (Image { px: &t, stride: w * 4, w, h, swap_rb: false, xtiled: true }, Image { px: &t2, stride: w * 4, w, h, swap_rb: false, xtiled: true });
        assert_eq!(diff_tiles(&la, &lb, &cand, w / 64, 64), diff_tiles(&ta, &tb, &cand, w / 64, 64));
    }
}
