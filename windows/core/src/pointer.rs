// SPDX-License-Identifier: GPL-3.0-only
//! Mouse pointer compositing . Desktop Duplication delivers the desktop *without* the pointer
//! and hands over the pointer shape and position separately, so the sender draws it into each frame.
//! Pure pixel code, unit-tested; the capture thread feeds it the shapes DXGI reports.
//! Formats (DXGI_OUTDUPL_POINTER_SHAPE_TYPE): 1 monochrome (AND mask on top, XOR mask below, 1 bit per pixel),
//! 2 colour (32 bpp BGRA, straight alpha), 4 masked colour (32 bpp, the alpha byte selects replace or XOR).

pub type Rect = (i32, i32, i32, i32); // x, y, w, h

pub const MONOCHROME: u32 = 1;
pub const COLOR: u32 = 2;
pub const MASKED_COLOR: u32 = 4;

#[derive(Clone, Debug, PartialEq)]
pub struct Shape {
    pub kind: u32,
    pub w: usize,
    /// Visible height (a monochrome bitmap is stored twice as high: AND mask, then XOR mask).
    pub h: usize,
    pub pitch: usize,
    pub data: Vec<u8>,
}

impl Shape {
    /// `stored_h` is the height DXGI reports (doubled for monochrome). None for an unknown type or a short buffer.
    pub fn new(kind: u32, w: usize, stored_h: usize, pitch: usize, data: Vec<u8>) -> Option<Shape> {
        let h = if kind == MONOCHROME { stored_h / 2 } else { stored_h };
        let rows = if kind == MONOCHROME { h * 2 } else { h };
        if !matches!(kind, MONOCHROME | COLOR | MASKED_COLOR) || w == 0 || h == 0 || data.len() < pitch * rows { return None; }
        let min_pitch = if kind == MONOCHROME { w.div_ceil(8) } else { w * 4 };
        if pitch < min_pitch { return None; }
        Some(Shape { kind, w, h, pitch, data })
    }

    /// The area the pointer covers when its top-left is at (x, y), clipped to a `dw` x `dh` frame.
    pub fn rect(&self, x: i32, y: i32, dw: usize, dh: usize) -> Option<Rect> {
        let (x0, y0) = (x.max(0), y.max(0));
        let (x1, y1) = ((x + self.w as i32).min(dw as i32), (y + self.h as i32).min(dh as i32));
        (x1 > x0 && y1 > y0).then_some((x0, y0, x1 - x0, y1 - y0))
    }

    /// Draw into a BGRA frame of `dw` x `dh` pixels with row length `stride` bytes.
    pub fn draw(&self, dst: &mut [u8], stride: usize, dw: usize, dh: usize, x: i32, y: i32) {
        let Some((rx, ry, rw, rh)) = self.rect(x, y, dw, dh) else { return };
        for py in ry..ry + rh {
            let sy = (py - y) as usize;
            for px in rx..rx + rw {
                let sx = (px - x) as usize;
                let d = py as usize * stride + px as usize * 4;
                let px_bgr = &mut dst[d..d + 4];
                match self.kind {
                    MONOCHROME => {
                        let bit = |row: usize| (self.data[row * self.pitch + sx / 8] >> (7 - sx % 8)) & 1 != 0;
                        let (and, xor) = (bit(sy), bit(sy + self.h));
                        for c in &mut px_bgr[..3] { *c = (if and { *c } else { 0 }) ^ (if xor { 0xFF } else { 0 }); }
                    }
                    COLOR => {
                        let s = &self.data[sy * self.pitch + sx * 4..][..4];
                        let a = s[3] as u32;
                        if a == 0 { continue; }
                        for i in 0..3 { px_bgr[i] = ((s[i] as u32 * a + px_bgr[i] as u32 * (255 - a) + 127) / 255) as u8; }
                    }
                    _ => {
                        let s = &self.data[sy * self.pitch + sx * 4..][..4];
                        if s[3] == 0 { px_bgr[..3].copy_from_slice(&s[..3]); } else { for i in 0..3 { px_bgr[i] ^= s[i]; } }
                    }
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn frame(w: usize, h: usize, v: u8) -> Vec<u8> { vec![v; w * h * 4] }
    fn px(f: &[u8], w: usize, x: usize, y: usize) -> [u8; 4] { f[(y * w + x) * 4..][..4].try_into().unwrap() }

    #[test]
    fn colour_pointer_blends_with_straight_alpha() {
        // 2x1: opaque red (BGRA 0,0,255,255), half transparent white.
        let s = Shape::new(COLOR, 2, 1, 8, vec![0, 0, 255, 255, 255, 255, 255, 128]).unwrap();
        let mut f = frame(4, 2, 100);
        s.draw(&mut f, 16, 4, 2, 1, 0);
        assert_eq!(px(&f, 4, 1, 0), [0, 0, 255, 100]);
        assert_eq!(px(&f, 4, 2, 0), [178, 178, 178, 100]); // (255*128 + 100*127 + 127) / 255
        assert_eq!(px(&f, 4, 0, 0), [100; 4]);
        assert_eq!(px(&f, 4, 1, 1), [100; 4]);
    }

    #[test]
    fn monochrome_pointer_ands_then_xors() {
        // 8x1 shape, stored 8x2: AND row 0b1100_0000, XOR row 0b0101_0000.
        let s = Shape::new(MONOCHROME, 8, 2, 1, vec![0b1100_0000, 0b0101_0000]).unwrap();
        let mut f = frame(8, 1, 0x40);
        s.draw(&mut f, 32, 8, 1, 0, 0);
        assert_eq!(px(&f, 8, 0, 0)[0], 0x40); // and=1 xor=0: keep
        assert_eq!(px(&f, 8, 1, 0)[0], 0x40 ^ 0xFF); // and=1 xor=1: invert
        assert_eq!(px(&f, 8, 2, 0)[0], 0x00); // and=0 xor=0: black
        assert_eq!(px(&f, 8, 3, 0)[0], 0xFF); // and=0 xor=1: white
    }

    #[test]
    fn masked_colour_replaces_or_xors() {
        let s = Shape::new(MASKED_COLOR, 2, 1, 8, vec![10, 20, 30, 0, 0xFF, 0xFF, 0xFF, 0xFF]).unwrap();
        let mut f = frame(2, 1, 0x0F);
        s.draw(&mut f, 8, 2, 1, 0, 0);
        assert_eq!(px(&f, 2, 0, 0), [10, 20, 30, 0x0F]);
        assert_eq!(px(&f, 2, 1, 0), [0xF0, 0xF0, 0xF0, 0x0F]);
    }

    #[test]
    fn clipping_and_rect() {
        let s = Shape::new(COLOR, 4, 4, 16, vec![255; 64]).unwrap();
        assert_eq!(s.rect(-2, -2, 10, 10), Some((0, 0, 2, 2)));
        assert_eq!(s.rect(8, 8, 10, 10), Some((8, 8, 2, 2)));
        assert_eq!(s.rect(10, 0, 10, 10), None);
        let mut f = frame(10, 10, 0);
        s.draw(&mut f, 40, 10, 10, 8, 8); // partly outside: must not panic
        s.draw(&mut f, 40, 10, 10, -3, -3);
        assert_eq!(px(&f, 10, 9, 9)[0], 255);
        assert_eq!(px(&f, 10, 0, 0)[0], 255);
        assert_eq!(px(&f, 10, 5, 5)[0], 0);
    }

    #[test]
    fn bad_shapes_are_rejected() {
        assert!(Shape::new(3, 4, 4, 16, vec![0; 64]).is_none());
        assert!(Shape::new(COLOR, 4, 4, 16, vec![0; 10]).is_none());
        assert!(Shape::new(COLOR, 4, 4, 8, vec![0; 64]).is_none());
    }
}
