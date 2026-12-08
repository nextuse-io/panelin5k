// SPDX-License-Identifier: GPL-3.0-only
//! A 5x7 bitmap font, smoothed to rounded stencil-style letters, and a tiny rasterizer for the SAS, idle and stats screens and the control strip.
//! Text is drawn on the CPU into a compact premultiplied-RGBA image that the renderer uploads once
//! per change and draws as one quad.

/// One glyph: 7 rows, bit 4 = leftmost column.
fn glyph(c: char) -> [u8; 7] {
    match c.to_ascii_uppercase() {
        '0' => [0x0E, 0x11, 0x13, 0x15, 0x19, 0x11, 0x0E],
        '1' => [0x04, 0x0C, 0x04, 0x04, 0x04, 0x04, 0x0E],
        '2' => [0x0E, 0x11, 0x01, 0x02, 0x04, 0x08, 0x1F],
        '3' => [0x1F, 0x02, 0x04, 0x02, 0x01, 0x11, 0x0E],
        '4' => [0x02, 0x06, 0x0A, 0x12, 0x1F, 0x02, 0x02],
        '5' => [0x1F, 0x10, 0x1E, 0x01, 0x01, 0x11, 0x0E],
        '6' => [0x06, 0x08, 0x10, 0x1E, 0x11, 0x11, 0x0E],
        '7' => [0x1F, 0x01, 0x02, 0x04, 0x08, 0x08, 0x08],
        '8' => [0x0E, 0x11, 0x11, 0x0E, 0x11, 0x11, 0x0E],
        '9' => [0x0E, 0x11, 0x11, 0x0F, 0x01, 0x02, 0x0C],
        'A' => [0x0E, 0x11, 0x11, 0x1F, 0x11, 0x11, 0x11],
        'B' => [0x1E, 0x11, 0x11, 0x1E, 0x11, 0x11, 0x1E],
        'C' => [0x0E, 0x11, 0x10, 0x10, 0x10, 0x11, 0x0E],
        'D' => [0x1E, 0x11, 0x11, 0x11, 0x11, 0x11, 0x1E],
        'E' => [0x1F, 0x10, 0x10, 0x1E, 0x10, 0x10, 0x1F],
        'F' => [0x1F, 0x10, 0x10, 0x1E, 0x10, 0x10, 0x10],
        'G' => [0x0E, 0x11, 0x10, 0x17, 0x11, 0x11, 0x0F],
        'H' => [0x11, 0x11, 0x11, 0x1F, 0x11, 0x11, 0x11],
        'I' => [0x0E, 0x04, 0x04, 0x04, 0x04, 0x04, 0x0E],
        'J' => [0x07, 0x02, 0x02, 0x02, 0x02, 0x12, 0x0C],
        'K' => [0x11, 0x12, 0x14, 0x18, 0x14, 0x12, 0x11],
        'L' => [0x10, 0x10, 0x10, 0x10, 0x10, 0x10, 0x1F],
        'M' => [0x11, 0x1B, 0x15, 0x15, 0x11, 0x11, 0x11],
        'N' => [0x11, 0x11, 0x19, 0x15, 0x13, 0x11, 0x11],
        'O' => [0x0E, 0x11, 0x11, 0x11, 0x11, 0x11, 0x0E],
        'P' => [0x1E, 0x11, 0x11, 0x1E, 0x10, 0x10, 0x10],
        'Q' => [0x0E, 0x11, 0x11, 0x11, 0x15, 0x12, 0x0D],
        'R' => [0x1E, 0x11, 0x11, 0x1E, 0x14, 0x12, 0x11],
        'S' => [0x0F, 0x10, 0x10, 0x0E, 0x01, 0x01, 0x1E],
        'T' => [0x1F, 0x04, 0x04, 0x04, 0x04, 0x04, 0x04],
        'U' => [0x11, 0x11, 0x11, 0x11, 0x11, 0x11, 0x0E],
        'V' => [0x11, 0x11, 0x11, 0x11, 0x11, 0x0A, 0x04],
        'W' => [0x11, 0x11, 0x11, 0x15, 0x15, 0x15, 0x0A],
        'X' => [0x11, 0x11, 0x0A, 0x04, 0x0A, 0x11, 0x11],
        'Y' => [0x11, 0x11, 0x11, 0x0A, 0x04, 0x04, 0x04],
        'Z' => [0x1F, 0x01, 0x02, 0x04, 0x08, 0x10, 0x1F],
        ' ' => [0; 7],
        ':' => [0x00, 0x0C, 0x0C, 0x00, 0x0C, 0x0C, 0x00],
        '.' => [0x00, 0x00, 0x00, 0x00, 0x00, 0x0C, 0x0C],
        ',' => [0x00, 0x00, 0x00, 0x00, 0x0C, 0x04, 0x08],
        '/' => [0x01, 0x01, 0x02, 0x04, 0x08, 0x10, 0x10],
        '-' => [0x00, 0x00, 0x00, 0x1F, 0x00, 0x00, 0x00],
        '+' => [0x00, 0x04, 0x04, 0x1F, 0x04, 0x04, 0x00],
        '=' => [0x00, 0x00, 0x1F, 0x00, 0x1F, 0x00, 0x00],
        '%' => [0x18, 0x19, 0x02, 0x04, 0x08, 0x13, 0x03],
        '(' => [0x02, 0x04, 0x08, 0x08, 0x08, 0x04, 0x02],
        ')' => [0x08, 0x04, 0x02, 0x02, 0x02, 0x04, 0x08],
        '\'' => [0x04, 0x04, 0x08, 0x00, 0x00, 0x00, 0x00],
        _ => [0x0E, 0x11, 0x01, 0x02, 0x04, 0x00, 0x04], // '?'
    }
}

pub struct Line {
    pub text: String,
    /// Pixels per font dot; a glyph cell is 6x9 dots (5x7 plus spacing).
    pub scale: usize,
    pub rgba: [u8; 4],
}

impl Line {
    pub fn new(text: impl Into<String>, scale: usize, rgba: [u8; 4]) -> Self { Self { text: text.into(), scale, rgba } }
    fn width(&self) -> usize { self.text.chars().count() * 6 * self.scale }
    fn height(&self) -> usize { 9 * self.scale }
}

/// An image to draw over the screen: premultiplied RGBA, rows top to bottom.
pub struct Image { pub w: usize, pub h: usize, pub px: Vec<u8> }

/// Stack `lines` (each centred when `center`, else left-aligned) on a background box with `pad` pixels of margin.
pub fn raster(lines: &[Line], pad: usize, bg: [u8; 4], center: bool) -> Image {
    let w = lines.iter().map(Line::width).max().unwrap_or(0) + 2 * pad;
    let h = lines.iter().map(Line::height).sum::<usize>() + 2 * pad;
    let (w, h) = (w.max(1), h.max(1));
    let mut px = Vec::with_capacity(w * h * 4);
    for _ in 0..w * h { px.extend_from_slice(&bg); }
    let mut y0 = pad;
    for l in lines {
        let x0 = if center { (w - l.width()) / 2 } else { pad };
        text(&mut px, w, x0, y0, &l.text, l.scale, l.rgba);
        y0 += l.height();
    }
    Image { w, h, px }
}

/// Draw `t` with its 6x9-dot cell's top-left at (x0, y0); glyphs that would leave the image are skipped.
fn text(px: &mut [u8], w: usize, x0: usize, y0: usize, t: &str, s: usize, rgba: [u8; 4]) {
    let h = px.len() / 4 / w;
    for (i, c) in t.chars().enumerate() {
        if x0 + (i * 6 + 5) * s > w || y0 + 8 * s > h { break; }
        let g = glyph(c);
        if g == [0; 7] { continue; }
        let dot = |r: isize, c: isize| -> f32 { (g[r.clamp(0, 6) as usize] >> (4 - c.clamp(0, 4)) & 1) as f32 };
        let sf = s as f32;
        // Stencil bridges need room to read; tiny text stays solid.
        let stencil = s >= 6;
        for dy in 0..7 * s {
            let y = y0 + s + dy; // one dot of top spacing
            let v = (dy as f32 + 0.5) / sf - 0.5; // vertical position in dot-centre coordinates
            let (r, fy) = (v.floor(), v - v.floor());
            for dx in 0..5 * s {
                let u = (dx as f32 + 0.5) / sf - 0.5;
                let (c0, fx) = (u.floor(), u - u.floor());
                let (r0, c0) = (r as isize, c0 as isize);
                // Bilinear blend of neighbouring dots, thresholded: rounds corners and diagonals instead of square blocks.
                let top = dot(r0, c0) * (1.0 - fx) + dot(r0, c0 + 1) * fx;
                let bot = dot(r0 + 1, c0) * (1.0 - fx) + dot(r0 + 1, c0 + 1) * fx;
                let f = top * (1.0 - fy) + bot * fy;
                let mut a = ((f - 0.42) * sf + 0.5).clamp(0.0, 1.0);
                if stencil {
                    // Military-stencil gap across the outer strokes at mid height.
                    let (gu, gv) = ((dx as f32 + 0.5) / sf, (dy as f32 + 0.5) / sf);
                    if (gv - 3.5).abs() < 0.17 && (gu < 1.0 || gu > 4.0) { a = 0.0; }
                }
                if a <= 0.0 { continue; }
                let x = x0 + i * 6 * s + dx;
                let o = (y * w + x) * 4;
                for (d, sv) in px[o..o + 4].iter_mut().zip(rgba) { *d = (sv as f32 * a + *d as f32 * (1.0 - a)).round() as u8; }
            }
        }
    }
}

fn fill(px: &mut [u8], w: usize, (x0, y0, x1, y1): (usize, usize, usize, usize), rgba: [u8; 4]) {
    for y in y0..y1 { for p in px[(y * w + x0) * 4..(y * w + x1) * 4].chunks_exact_mut(4) { p.copy_from_slice(&rgba); } }
}

/// One control strip button.
pub struct Button { pub label: String, pub on: bool, pub enabled: bool }

/// The in-window control strip: a full-width bar with `left` (status) and right-aligned buttons.
/// `s` is pixels per font dot. Returns the image and each button's x range (px), for hit testing.
pub fn strip(width: usize, s: usize, left: &str, buttons: &[Button]) -> (Image, Vec<(usize, usize)>) {
    let s = s.max(1);
    let (w, h) = (width.max(1), 13 * s);
    let mut px = Vec::with_capacity(w * h * 4);
    for _ in 0..w * h { px.extend_from_slice(&[14, 14, 18, 236]); } // premultiplied
    fill(&mut px, w, (0, h - (s / 3).max(1), w, h), [60, 62, 72, 255]);
    let (text_y, pad_h, gap, bw) = (2 * s, 3 * s, 3 * s, (s / 3).max(1));
    text(&mut px, w, 4 * s, text_y, left, s, [200, 204, 214, 255]);
    let mut x1 = w.saturating_sub(4 * s);
    let mut ranges = vec![(0, 0); buttons.len()];
    for (i, b) in buttons.iter().enumerate().rev() {
        let tw = b.label.chars().count() * 6 * s - s;
        let x0 = x1.saturating_sub(tw + 2 * pad_h);
        let (y0, y1) = (s, h - s);
        let (frame, face, ink) = match (b.enabled, b.on) {
            (false, _) => ([44, 46, 54, 255], [14, 14, 18, 236], [90, 94, 104, 255]),
            (true, true) => ([110, 150, 205, 255], [44, 78, 124, 255], [245, 245, 245, 255]),
            (true, false) => ([96, 100, 114, 255], [24, 25, 31, 245], [230, 230, 230, 255]),
        };
        fill(&mut px, w, (x0, y0, x1, y1), frame);
        fill(&mut px, w, (x0 + bw, y0 + bw, x1 - bw, y1 - bw), face);
        text(&mut px, w, x0 + pad_h, text_y, &b.label, s, ink);
        ranges[i] = (x0, x1);
        x1 = x0.saturating_sub(gap);
    }
    (Image { w, h, px }, ranges)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn raster_sizes_and_draws() {
        let im = raster(&[Line::new("123 456", 2, [255; 4])], 3, [0, 0, 0, 255], true);
        assert_eq!((im.w, im.h), (7 * 12 + 6, 18 + 6));
        assert!(im.px.chunks_exact(4).any(|p| p == [255; 4]));
    }

    #[test]
    fn strip_lays_out_buttons_right_to_left() {
        let b = |l: &str| Button { label: l.into(), on: false, enabled: true };
        let (im, r) = strip(2000, 4, "PANELIN5K", &[b("OVERLAY"), b("DISCONNECT"), b("HIDE")]);
        assert_eq!((im.w, im.h), (2000, 52));
        assert_eq!(r.len(), 3);
        assert!(r[0].1 < r[1].0 && r[1].1 < r[2].0, "{r:?}");
        assert_eq!(r[2].1, 2000 - 16);
        assert_eq!(r[2].1 - r[2].0, 4 * 4 * 6 - 4 + 2 * 12);
    }
}
