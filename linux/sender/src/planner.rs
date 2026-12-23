// SPDX-License-Identifier: GPL-3.0-only
//! Per-frame payload decision, a 1:1 port of the macOS sender's `RectPlanner.swift`.
//! Input: which 64x64 tiles changed. Output: rectangles and a format for each:
//!   - small change            -> BGRA rects (lossless; text stays pixel-exact)
//!   - large change            -> NV12 rects (4:2:0, lossy)
//!   - most of the frame       -> one NV12 FULL frame
//!   - nothing changed         -> REFINE: re-send previously lossy tiles as BGRA, within a byte budget
use panelin5k_protocol::frame::{PixelFormat, FLAG_FULL, FLAG_REFINE};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PlannedRect {
    pub x: usize,
    pub y: usize,
    pub w: usize,
    pub h: usize,
    pub format: PixelFormat,
}

impl PlannedRect {
    pub fn byte_count(&self) -> usize {
        match self.format {
            PixelFormat::Nv12 => self.w * self.h * 3 / 2,
            _ => self.w * self.h * 4,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FramePlan {
    pub rects: Vec<PlannedRect>,
    pub flags: u16,
}

impl FramePlan {
    pub fn needs_nv12(&self) -> bool { self.rects.iter().any(|r| r.format == PixelFormat::Nv12) }
    pub fn byte_count(&self) -> usize { self.rects.iter().map(|r| r.byte_count()).sum() }
}

#[derive(Debug, Clone, Copy)]
pub struct PlannerConfig {
    /// Max BGRA bytes per frame before switching changed tiles to NV12.
    pub bgra_budget_bytes: usize,
    /// Fraction of changed tiles at which a single FULL NV12 frame is sent.
    pub full_threshold: f64,
    /// Max BGRA bytes per refinement frame.
    pub refine_budget_bytes: usize,
}

impl Default for PlannerConfig {
    fn default() -> Self { Self { bgra_budget_bytes: 4 << 20, full_threshold: 0.5, refine_budget_bytes: 8 << 20 } }
}

pub struct RectPlanner {
    pub width: usize,
    pub height: usize,
    pub tile: usize,
    pub tiles_x: usize,
    pub tiles_y: usize,
    pub config: PlannerConfig,
    /// Tiles whose receiver content is currently lossy (NV12) and not yet refined.
    lossy: Vec<bool>,
}

impl RectPlanner {
    pub fn new(width: usize, height: usize, tile: usize, config: PlannerConfig) -> Self {
        assert!(width % 2 == 0 && height % 2 == 0 && tile % 2 == 0);
        let (tiles_x, tiles_y) = (width.div_ceil(tile), height.div_ceil(tile));
        Self { width, height, tile, tiles_x, tiles_y, config, lossy: vec![false; tiles_x * tiles_y] }
    }

    pub fn tile_count(&self) -> usize { self.tiles_x * self.tiles_y }
    pub fn has_lossy_tiles(&self) -> bool { self.lossy.iter().any(|&b| b) }
    /// The receiver still shows tile `i` lossy (NV12) and it has not been refined.
    pub fn is_lossy(&self, i: usize) -> bool { self.lossy[i] }

    /// Marks tiles intersecting pixel rectangles (compositor damage).
    pub fn candidates(&self, rects: &[(i32, i32, i32, i32)]) -> Vec<bool> {
        let mut m = vec![false; self.tile_count()];
        self.mark(&mut m, rects);
        m
    }

    pub fn mark(&self, m: &mut [bool], rects: &[(i32, i32, i32, i32)]) {
        let (w, h) = (self.width as i64, self.height as i64);
        for &(x, y, rw, rh) in rects {
            let (x, y, rw, rh) = (x as i64, y as i64, rw as i64, rh as i64);
            let (x0, y0) = (x.max(0), y.max(0));
            let (x1, y1) = ((x + rw).min(w), (y + rh).min(h));
            if x1 <= x0 || y1 <= y0 { continue; }
            let t = self.tile as i64;
            for ty in (y0 / t)..=((y1 - 1) / t) {
                for tx in (x0 / t)..=((x1 - 1) / t) { m[ty as usize * self.tiles_x + tx as usize] = true; }
            }
        }
    }

    fn full(&mut self) -> FramePlan {
        self.lossy.iter_mut().for_each(|l| *l = true);
        FramePlan { rects: vec![PlannedRect { x: 0, y: 0, w: self.width, h: self.height, format: PixelFormat::Nv12 }], flags: FLAG_FULL }
    }

    /// Plans the frame for `changed` tiles. Returns None if there is nothing to send.
    pub fn plan(&mut self, changed: &[bool], force_full: bool) -> Option<FramePlan> {
        assert_eq!(changed.len(), self.tile_count());
        if force_full { return Some(self.full()); }
        let n = changed.iter().filter(|&&c| c).count();
        if n == 0 { return self.refine_plan(); }
        if self.changed_bytes(changed, 4) <= self.config.bgra_budget_bytes {
            for (l, _) in self.lossy.iter_mut().zip(changed).filter(|(_, &c)| c) { *l = false; }
            return Some(FramePlan { rects: self.merge_tiles(changed, PixelFormat::Bgra8), flags: 0 });
        }
        if n as f64 / self.tile_count() as f64 >= self.config.full_threshold { return Some(self.full()); }
        for (l, _) in self.lossy.iter_mut().zip(changed).filter(|(_, &c)| c) { *l = true; }
        Some(FramePlan { rects: self.merge_tiles(changed, PixelFormat::Nv12), flags: 0 })
    }

    /// Lossless refinement of lossy tiles, top to bottom, within the budget.
    pub fn refine_plan(&mut self) -> Option<FramePlan> {
        if !self.has_lossy_tiles() { return None; }
        let mut pick = vec![false; self.tile_count()];
        let mut budget = self.config.refine_budget_bytes;
        for i in 0..self.tile_count() {
            if !self.lossy[i] { continue; }
            let r = self.tile_rect(i);
            let b = r.2 * r.3 * 4;
            if b > budget { break; }
            budget -= b;
            pick[i] = true;
            self.lossy[i] = false;
        }
        Some(FramePlan { rects: self.merge_tiles(&pick, PixelFormat::Bgra8), flags: FLAG_REFINE })
    }

    pub fn tile_rect(&self, i: usize) -> (usize, usize, usize, usize) {
        let (tx, ty) = (i % self.tiles_x, i / self.tiles_x);
        let (x, y) = (tx * self.tile, ty * self.tile);
        (x, y, self.tile.min(self.width - x), self.tile.min(self.height - y))
    }

    fn changed_bytes(&self, m: &[bool], bpp: usize) -> usize {
        (0..self.tile_count()).filter(|&i| m[i]).map(|i| { let r = self.tile_rect(i); r.2 * r.3 * bpp }).sum()
    }

    /// Merges a tile mask into non-overlapping rectangles: horizontal runs per tile row,
    /// extended downward while the run repeats exactly.
    pub fn merge_tiles(&self, m: &[bool], format: PixelFormat) -> Vec<PlannedRect> {
        #[derive(Clone, Copy)]
        struct Open { tx0: usize, tx1: usize, ty0: usize, ty1: usize }
        let mut open: std::collections::HashMap<(usize, usize), Open> = Default::default();
        let mut done: Vec<Open> = Vec::new();
        for ty in 0..self.tiles_y {
            let mut runs = Vec::new();
            let mut tx = 0;
            while tx < self.tiles_x {
                if m[ty * self.tiles_x + tx] {
                    let s = tx;
                    while tx < self.tiles_x && m[ty * self.tiles_x + tx] { tx += 1; }
                    runs.push((s, tx));
                } else { tx += 1; }
            }
            let mut next = std::collections::HashMap::new();
            for (a, b) in runs {
                let o = match open.remove(&(a, b)) {
                    Some(mut o) => { o.ty1 = ty + 1; o }
                    None => Open { tx0: a, tx1: b, ty0: ty, ty1: ty + 1 },
                };
                next.insert((a, b), o);
            }
            done.extend(open.into_values());
            open = next;
        }
        done.extend(open.into_values());
        let mut out: Vec<PlannedRect> = done.into_iter().map(|o| {
            let (x, y) = (o.tx0 * self.tile, o.ty0 * self.tile);
            PlannedRect { x, y, w: (o.tx1 * self.tile).min(self.width) - x, h: (o.ty1 * self.tile).min(self.height) - y, format }
        }).collect();
        out.sort_by_key(|r| (r.y, r.x));
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn planner() -> RectPlanner { RectPlanner::new(5120, 2880, 64, PlannerConfig::default()) }

    #[test]
    fn small_change_is_bgra_and_merged() {
        let mut p = planner();
        let mut m = vec![false; p.tile_count()];
        m[0] = true; m[1] = true; m[80] = true; m[81] = true;
        let plan = p.plan(&m, false).unwrap();
        assert_eq!(plan.flags, 0);
        assert_eq!(plan.rects, vec![PlannedRect { x: 0, y: 0, w: 128, h: 128, format: PixelFormat::Bgra8 }]);
    }

    #[test]
    fn large_change_is_nv12_then_refined() {
        let mut p = planner();
        let mut m = vec![false; p.tile_count()];
        for i in 0..(80 * 20) { m[i] = true; } // 20 tile rows: 26 MB BGRA > budget, 44 % < full threshold
        let plan = p.plan(&m, false).unwrap();
        assert_eq!(plan.flags, 0);
        assert!(plan.rects.iter().all(|r| r.format == PixelFormat::Nv12));
        assert_eq!(plan.rects, vec![PlannedRect { x: 0, y: 0, w: 5120, h: 1280, format: PixelFormat::Nv12 }]);
        assert!(p.has_lossy_tiles());
        // Refinement in budget-sized steps (8 MiB = 512 tiles), lossless, until nothing is lossy.
        let mut n = 0;
        while let Some(r) = p.plan(&vec![false; p.tile_count()], false) {
            assert_eq!(r.flags, FLAG_REFINE);
            assert!(r.byte_count() <= 8 << 20);
            n += 1;
        }
        assert_eq!(n, 4);
        assert!(!p.has_lossy_tiles());
    }

    #[test]
    fn most_of_the_frame_is_full() {
        let mut p = planner();
        let m = vec![true; p.tile_count()];
        let plan = p.plan(&m, false).unwrap();
        assert_eq!(plan.flags, FLAG_FULL);
        assert_eq!(plan.byte_count(), 5120 * 2880 * 3 / 2);
    }

    #[test]
    fn nothing_changed_nothing_sent() {
        let mut p = planner();
        assert!(p.plan(&vec![false; p.tile_count()], false).is_none());
    }

    #[test]
    fn merged_rects_cover_mask_without_overlap() {
        let p = RectPlanner::new(3456, 2234, 64, PlannerConfig::default());
        let mut m = vec![false; p.tile_count()];
        let mut s = 12345u32;
        for v in m.iter_mut() { s = s.wrapping_mul(1103515245).wrapping_add(12345); *v = (s >> 16) % 3 == 0; }
        let rects = p.merge_tiles(&m, PixelFormat::Bgra8);
        let mut cover = vec![0u8; p.tile_count()];
        for r in &rects {
            assert!(r.x + r.w <= 3456 && r.y + r.h <= 2234 && r.w > 0 && r.h > 0);
            for ty in r.y / 64..(r.y + r.h).div_ceil(64) { for tx in r.x / 64..(r.x + r.w).div_ceil(64) { cover[ty * p.tiles_x + tx] += 1; } }
        }
        for i in 0..p.tile_count() { assert_eq!(cover[i], m[i] as u8, "tile {i}"); }
    }

    #[test]
    fn damage_marks_tiles() {
        let p = planner();
        let m = p.candidates(&[(63, 63, 2, 2), (-10, 5000, 100, 100), (5100, 2870, 100, 100)]);
        let set: Vec<usize> = (0..m.len()).filter(|&i| m[i]).collect();
        assert_eq!(set, vec![0, 1, 80, 81, 44 * 80 + 79]);
    }
}
