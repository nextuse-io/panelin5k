// SPDX-License-Identifier: GPL-3.0-only
//! Synthetic frame content: NV12 canvas with moving colour bars, a gradient and a big frame counter;
//! plus a BGRA moving box for the delta mode.
pub const W: usize = 5120;
pub const H: usize = 2880;
const BAR_PERIOD: usize = 1024;

// 5x7 digit glyphs, one row per byte (bit 4 = leftmost).
const DIGITS: [[u8; 7]; 10] = [
    [0x0E, 0x11, 0x13, 0x15, 0x19, 0x11, 0x0E], [0x04, 0x0C, 0x04, 0x04, 0x04, 0x04, 0x0E],
    [0x0E, 0x11, 0x01, 0x02, 0x04, 0x08, 0x1F], [0x1F, 0x02, 0x04, 0x02, 0x01, 0x11, 0x0E],
    [0x02, 0x06, 0x0A, 0x12, 0x1F, 0x02, 0x02], [0x1F, 0x10, 0x1E, 0x01, 0x01, 0x11, 0x0E],
    [0x06, 0x08, 0x10, 0x1E, 0x11, 0x11, 0x0E], [0x1F, 0x01, 0x02, 0x04, 0x08, 0x08, 0x08],
    [0x0E, 0x11, 0x11, 0x0E, 0x11, 0x11, 0x0E], [0x0E, 0x11, 0x11, 0x0F, 0x01, 0x02, 0x0C],
];

/// Persistent NV12 canvas (Y plane then interleaved CbCr), plus the wide base pattern it scrolls over.
pub struct Nv12Canvas {
    pub data: Vec<u8>,
    base_y: Vec<u8>,  // (W + BAR_PERIOD) x H
    base_uv: Vec<u8>, // (W + BAR_PERIOD) x H/2
}

impl Nv12Canvas {
    pub fn new() -> Self {
        let bw = W + BAR_PERIOD;
        let mut base_y = vec![0u8; bw * H];
        let mut base_uv = vec![128u8; bw * (H / 2)];
        // Bars: 8 colours across BAR_PERIOD (full-range BT.709 YCbCr), vertical gradient on Y.
        const BARS: [(u8, u8, u8); 8] = [(235, 128, 128), (210, 16, 146), (170, 166, 16), (145, 54, 34), (106, 202, 222), (81, 90, 240), (41, 240, 110), (16, 128, 128)];
        for y in 0..H {
            for x in 0..bw {
                let b = BARS[(x % BAR_PERIOD) * 8 / BAR_PERIOD];
                let grad = ((y * 40 / H) as i32 - 20) as i32;
                base_y[y * bw + x] = (b.0 as i32 + grad).clamp(0, 255) as u8;
            }
        }
        for y in 0..H / 2 {
            for x in (0..bw).step_by(2) {
                let b = BARS[(x % BAR_PERIOD) * 8 / BAR_PERIOD];
                base_uv[y * bw + x] = b.1;
                base_uv[y * bw + x + 1] = b.2;
            }
        }
        Self { data: vec![0u8; W * H * 3 / 2], base_y, base_uv }
    }

    /// Render frame `seq`: bars scroll 16 px/frame, a counter is stamped at the top left.
    pub fn render(&mut self, seq: u64) {
        let bw = W + BAR_PERIOD;
        let shift = (seq as usize * 16) % BAR_PERIOD;
        let (ys, uvs) = self.data.split_at_mut(W * H);
        for y in 0..H {
            ys[y * W..(y + 1) * W].copy_from_slice(&self.base_y[y * bw + shift..y * bw + shift + W]);
        }
        for y in 0..H / 2 {
            uvs[y * W..(y + 1) * W].copy_from_slice(&self.base_uv[y * bw + shift..y * bw + shift + W]);
        }
        // Counter: black box, white digits, scale 12 (so 60 px tall); even coordinates keep chroma clean.
        let digits = format!("{:08}", seq % 100_000_000);
        let (ox, oy, sc) = (96usize, 96usize, 12usize);
        let (bwid, bhei) = (digits.len() * 6 * sc + 2 * sc, 9 * sc);
        for y in oy - sc..oy - sc + bhei {
            for x in ox - sc..ox - sc + bwid {
                ys[y * W + x] = 16;
            }
        }
        for y in (oy - sc) / 2..(oy - sc + bhei) / 2 {
            for x in ((ox - sc) / 2)..((ox - sc + bwid) / 2) {
                uvs[y * W + 2 * x] = 128;
                uvs[y * W + 2 * x + 1] = 128;
            }
        }
        for (i, ch) in digits.bytes().enumerate() {
            let g = &DIGITS[(ch - b'0') as usize];
            for (row, bits) in g.iter().enumerate() {
                for col in 0..5 {
                    if bits >> (4 - col) & 1 == 1 {
                        for dy in 0..sc {
                            let y = oy + row * sc + dy;
                            let x0 = ox + (i * 6 + col) * sc;
                            ys[y * W + x0..y * W + x0 + sc].fill(235);
                        }
                    }
                }
            }
        }
    }

    /// Copy rows `[y0, y1)` (both even) as an NV12 rect payload: Y rows then CbCr rows.
    pub fn band(&self, y0: usize, y1: usize, out: &mut Vec<u8>) {
        debug_assert!(y0 % 2 == 0 && y1 % 2 == 0);
        out.extend_from_slice(&self.data[y0 * W..y1 * W]);
        out.extend_from_slice(&self.data[W * H + y0 / 2 * W..W * H + y1 / 2 * W]);
    }
}

/// Solid mid-grey NV12 canvas used as the background of the delta mode (Y=128, CbCr=128).
pub fn grey_band(y0: usize, y1: usize, out: &mut Vec<u8>) {
    out.resize(out.len() + W * (y1 - y0), 128);
    out.resize(out.len() + W * (y1 - y0) / 2, 128);
}

pub const BOX: usize = 512;
pub const BOX_STEP: usize = 16;

/// Position of the bouncing box at frame `seq` (top-left, even coordinates).
pub fn box_pos(seq: u64) -> (usize, usize) {
    let tri = |t: usize, max: usize| { let p = t % (2 * max); if p < max { p } else { 2 * max - p } };
    let s = seq as usize;
    (tri(s * BOX_STEP, W - BOX) & !1, tri(s * BOX_STEP * 3 / 5, H - BOX) & !1)
}

/// BGRA pixels of the region `[x, x+w) x [y, y+h)`: grey background with the box (gradient + border) on top.
pub fn bgra_region(seq: u64, x: usize, y: usize, w: usize, h: usize, out: &mut Vec<u8>) {
    let (bx, by) = box_pos(seq);
    for yy in y..y + h {
        for xx in x..x + w {
            let inside = xx >= bx && xx < bx + BOX && yy >= by && yy < by + BOX;
            let px = if inside {
                let border = xx < bx + 4 || xx >= bx + BOX - 4 || yy < by + 4 || yy >= by + BOX - 4;
                if border { [255, 255, 255, 255] } else { [((xx - bx) * 255 / BOX) as u8, ((yy - by) * 255 / BOX) as u8, 200, 255] }
            } else { [128, 128, 128, 255] };
            out.extend_from_slice(&px);
        }
    }
}
