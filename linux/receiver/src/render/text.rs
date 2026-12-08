// SPDX-License-Identifier: GPL-3.0-only
//! The idle ("waiting") and pairing screens, drawn like the macOS receiver's: black, a thin display icon,
//! mixed-case proportional text in white at different opacities, and a large spaced pairing code.
//!
//! Text uses Noto Sans (SIL OFL 1.1, `assets/fonts/`), embedded and rasterised with `fontdue`; the icon is drawn
//! from distance fields, so everything is anti-aliased and scales with the window height like the SwiftUI layout
//! in `macos/receiver/.../DisplayWindow.swift` (`height * 0.035` and so on). The control strip and the stats overlay
//! keep the bitmap font in `font.rs`: they are tools, not screens a person looks at.
//!
//! The result is one premultiplied RGBA [`Image`] that the renderer uploads once per change.
use super::font::Image;
use fontdue::{Font, FontSettings};
use std::sync::OnceLock;

static REGULAR: &[u8] = include_bytes!("../../assets/fonts/NotoSans-Regular.ttf");
static BOLD: &[u8] = include_bytes!("../../assets/fonts/NotoSans-Bold.ttf");

struct Fonts { regular: Font, bold: Font }

fn fonts() -> &'static Fonts {
    static F: OnceLock<Fonts> = OnceLock::new();
    F.get_or_init(|| {
        let load = |b: &[u8]| Font::from_bytes(b, FontSettings::default()).expect("embedded font is valid");
        Fonts { regular: load(REGULAR), bold: load(BOLD) }
    })
}

/// One block of the screen, centred horizontally.
enum Block {
    /// A line of text. `alpha` is the white's opacity (0..1).
    Text { s: String, px: f32, bold: bool, alpha: f32 },
    /// A code shown in fixed-width cells (every digit the same advance), `spacing` em between cells.
    Code { s: String, px: f32, alpha: f32 },
    /// The thin display symbol, `size` px square.
    Icon { size: f32, alpha: f32 },
    Gap(f32),
}

fn line_metrics(font: &Font, px: f32) -> (f32, f32) {
    // (ascent, line height) in px.
    match font.horizontal_line_metrics(px) {
        Some(m) => (m.ascent, m.ascent - m.descent),
        None => (px * 0.95, px * 1.3),
    }
}

fn text_width(font: &Font, s: &str, px: f32) -> f32 { s.chars().map(|c| font.metrics(c, px).advance_width).sum() }

/// The widest digit advance, so every cell of a code is the same width.
fn digit_cell(font: &Font, px: f32) -> f32 {
    ('0'..='9').map(|c| font.metrics(c, px).advance_width).fold(0.0, f32::max)
}
const CODE_SPACING: f32 = 0.55; // em between code cells (the macOS screen sets it as "1 2 3 ...")

fn block_size(b: &Block) -> (f32, f32) {
    let f = fonts();
    match b {
        Block::Text { s, px, bold, .. } => {
            let font = if *bold { &f.bold } else { &f.regular };
            (text_width(font, s, *px), line_metrics(font, *px).1)
        }
        Block::Code { s, px, .. } => {
            let n = s.chars().count() as f32;
            (n * digit_cell(&f.bold, *px) + (n - 1.0).max(0.0) * CODE_SPACING * px, line_metrics(&f.bold, *px).1)
        }
        Block::Icon { size, .. } => (*size, *size),
        Block::Gap(h) => (0.0, *h),
    }
}

/// Add `cov` (0..1) of white at `alpha` to a premultiplied pixel (blocks never overlap, so adding is enough).
fn put(px: &mut [u8], w: usize, x: i64, y: i64, cov: f32, alpha: f32) {
    if x < 0 || y < 0 || x as usize >= w { return; }
    let o = (y as usize * w + x as usize) * 4;
    if o + 4 > px.len() { return; }
    let v = (cov.clamp(0.0, 1.0) * alpha * 255.0).round() as u8;
    for d in &mut px[o..o + 4] { *d = d.saturating_add(v); }
}

fn draw_glyph(font: &Font, c: char, px_size: f32, pen_x: f32, baseline: f32, out: &mut [u8], w: usize, alpha: f32, cell: Option<f32>) {
    let (m, cov) = font.rasterize(c, px_size);
    let x0 = match cell { Some(cw) => pen_x + (cw - m.advance_width) / 2.0, None => pen_x } + m.xmin as f32;
    let y0 = baseline - (m.height as f32 + m.ymin as f32);
    let (ix, iy) = (x0.round() as i64, y0.round() as i64);
    for gy in 0..m.height {
        for gx in 0..m.width {
            let a = cov[gy * m.width + gx] as f32 / 255.0;
            if a > 0.0 { put(out, w, ix + gx as i64, iy + gy as i64, a, alpha); }
        }
    }
}

/// Signed distance to a rounded rectangle (negative inside).
fn sd_round_rect(px: f32, py: f32, cx: f32, cy: f32, hw: f32, hh: f32, r: f32) -> f32 {
    let (qx, qy) = ((px - cx).abs() - hw + r, (py - cy).abs() - hh + r);
    (qx.max(0.0).powi(2) + qy.max(0.0).powi(2)).sqrt() + qx.max(qy).min(0.0) - r
}

/// Signed distance to a segment with round caps, radius `r`.
fn sd_capsule(px: f32, py: f32, (ax, ay): (f32, f32), (bx, by): (f32, f32), r: f32) -> f32 {
    let (pax, pay, bax, bay) = (px - ax, py - ay, bx - ax, by - ay);
    let h = ((pax * bax + pay * bay) / (bax * bax + bay * bay)).clamp(0.0, 1.0);
    ((pax - bax * h).powi(2) + (pay - bay * h).powi(2)).sqrt() - r
}

/// A thin "display" symbol: a rounded screen outline on a short neck and a base. `x0`,`y0` is its top-left.
fn draw_icon(out: &mut [u8], w: usize, x0: usize, y0: usize, size: f32, alpha: f32) {
    let s = size;
    let t = (s * 0.022).max(1.4); // stroke width
    let r = t / 2.0;
    let (cx, cy, hw, hh) = (0.5 * s, 0.37 * s, 0.42 * s, 0.27 * s);
    let neck = ((0.5 * s, cy + hh), (0.5 * s, 0.84 * s));
    let base = ((0.32 * s, 0.86 * s), (0.68 * s, 0.86 * s));
    for iy in 0..size.ceil() as usize {
        for ix in 0..size.ceil() as usize {
            let (px, py) = (ix as f32 + 0.5, iy as f32 + 0.5);
            let body = sd_round_rect(px, py, cx, cy, hw, hh, 0.07 * s).abs() - r; // outline only
            let d = body.min(sd_capsule(px, py, neck.0, neck.1, r)).min(sd_capsule(px, py, base.0, base.1, r));
            let cov = (0.5 - d).clamp(0.0, 1.0);
            if cov > 0.0 { put(out, w, (x0 + ix) as i64, (y0 + iy) as i64, cov, alpha); }
        }
    }
}

fn render(blocks: &[Block], pad: usize) -> Image {
    let sizes: Vec<(f32, f32)> = blocks.iter().map(block_size).collect();
    let w = sizes.iter().map(|s| s.0).fold(0.0, f32::max).ceil() as usize + 2 * pad;
    let h = sizes.iter().map(|s| s.1).sum::<f32>().ceil() as usize + 2 * pad;
    let (w, h) = (w.max(1), h.max(1));
    let mut px = vec![0u8; w * h * 4];
    let f = fonts();
    let mut y = pad as f32;
    for (b, &(bw, bh)) in blocks.iter().zip(&sizes) {
        let x = pad as f32 + ((w - 2 * pad) as f32 - bw) / 2.0;
        match b {
            Block::Text { s, px: size, bold, alpha } => {
                let font = if *bold { &f.bold } else { &f.regular };
                let baseline = y + line_metrics(font, *size).0;
                let mut pen = x;
                for c in s.chars() { draw_glyph(font, c, *size, pen, baseline, &mut px, w, *alpha, None); pen += font.metrics(c, *size).advance_width; }
            }
            Block::Code { s, px: size, alpha } => {
                let cell = digit_cell(&f.bold, *size);
                let baseline = y + line_metrics(&f.bold, *size).0;
                let mut pen = x;
                for c in s.chars() { draw_glyph(&f.bold, c, *size, pen, baseline, &mut px, w, *alpha, Some(cell)); pen += cell + CODE_SPACING * size; }
            }
            Block::Icon { size, alpha } => draw_icon(&mut px, w, x.round() as usize, y.round() as usize, *size, *alpha),
            Block::Gap(_) => {}
        }
        y += bh;
    }
    Image { w, h, px }
}

/// Break `s` at spaces into lines no wider than `max_w` px (a single longer word stays on its own line).
fn wrap(font: &Font, s: &str, px: f32, max_w: f32) -> Vec<String> {
    let mut lines: Vec<String> = Vec::new();
    for word in s.split_whitespace() {
        match lines.last_mut() {
            Some(l) if text_width(font, &format!("{l} {word}"), px) <= max_w => { l.push(' '); l.push_str(word); }
            _ => lines.push(word.to_string()),
        }
    }
    lines
}

/// Shrink `s` with an ellipsis until it fits `max_w` (sender and receiver names can be long).
fn fit(font: &Font, s: &str, px: f32, max_w: f32) -> String {
    if text_width(font, s, px) <= max_w { return s.to_string(); }
    let mut t: Vec<char> = s.chars().collect();
    while t.len() > 1 {
        t.pop();
        let c: String = t.iter().collect::<String>() + "…";
        if text_width(font, &c, px) <= max_w { return c; }
    }
    "…".into()
}

/// The "waiting for a sender" screen for a buffer of `buf` px (the same proportions as the macOS receiver:
/// every size is a fraction of the height).
pub fn idle_screen(buf: (i32, i32), name: &str, status: &str, hint: &str) -> Image {
    let (bw, bh) = (buf.0.max(1) as f32, buf.1.max(1) as f32);
    let f = fonts();
    let max_w = bw * 0.9;
    let hint_px = bh * 0.016;
    let mut blocks = vec![
        Block::Icon { size: bh * 0.08, alpha: 0.5 },
        Block::Gap(bh * 0.02),
        Block::Text { s: fit(&f.bold, name, bh * 0.035, max_w), px: bh * 0.035, bold: true, alpha: 0.85 },
        Block::Gap(bh * 0.02),
        Block::Text { s: fit(&f.regular, status, bh * 0.022, max_w), px: bh * 0.022, bold: false, alpha: 0.6 },
        Block::Gap(bh * 0.02),
    ];
    for l in wrap(&f.regular, hint, hint_px, (bh * 1.2).min(max_w)) {
        blocks.push(Block::Text { s: l, px: hint_px, bold: false, alpha: 0.4 });
    }
    render(&blocks, 0)
}

/// The pairing screen: "Pairing with NAME", the code in large spaced digits, a hint.
pub fn pairing_screen(buf: (i32, i32), sender: &str, code: &str, hint: &str) -> Image {
    let (bw, bh) = (buf.0.max(1) as f32, buf.1.max(1) as f32);
    let f = fonts();
    let max_w = bw * 0.9;
    // The code is 0.22 of the height; on a narrow window it shrinks to fit (macOS: minimumScaleFactor 0.3).
    let mut code_px = bh * 0.22;
    let probe = Block::Code { s: code.to_string(), px: code_px, alpha: 1.0 };
    let w = block_size(&probe).0;
    if w > max_w { code_px *= (max_w / w).max(0.3); }
    let title = format!("Pairing with {sender}");
    let blocks = [
        Block::Text { s: fit(&f.regular, &title, bh * 0.035, max_w), px: bh * 0.035, bold: false, alpha: 0.8 },
        Block::Gap(bh * 0.03),
        Block::Code { s: code.to_string(), px: code_px, alpha: 1.0 },
        Block::Gap(bh * 0.03),
        Block::Text { s: fit(&f.regular, hint, bh * 0.022, max_w), px: bh * 0.022, bold: false, alpha: 0.6 },
    ];
    render(&blocks, 0)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn lit(im: &Image) -> usize { im.px.chunks_exact(4).filter(|p| p[3] > 0).count() }
    /// First and last column that has any ink.
    fn ink_cols(im: &Image) -> (usize, usize) {
        let col = |x: usize| (0..im.h).any(|y| im.px[(y * im.w + x) * 4 + 3] > 0);
        ((0..im.w).find(|&x| col(x)).unwrap(), (0..im.w).rev().find(|&x| col(x)).unwrap())
    }

    #[test]
    fn fonts_load_and_digits_share_a_cell() {
        let f = fonts();
        assert!(f.bold.metrics('1', 100.0).advance_width > 0.0);
        let cell = digit_cell(&f.bold, 100.0);
        assert!(('0'..='9').all(|c| f.bold.metrics(c, 100.0).advance_width <= cell + 0.01));
    }

    #[test]
    fn idle_screen_has_icon_text_and_wrapped_hint() {
        let im = idle_screen((5120, 2880), "iMac 5K", "Waiting for a sender", "Connect a Thunderbolt cable and choose this iMac in Panelin5K on the other computer.");
        assert!(im.w > 100 && im.h > 100 && im.w < 5120 && im.h < 2880, "{}x{}", im.w, im.h);
        assert_eq!(im.px.len(), im.w * im.h * 4);
        assert!(lit(&im) > 5000);
        // Premultiplied white: colour never exceeds alpha.
        assert!(im.px.chunks_exact(4).all(|p| p[0] <= p[3] && p[1] <= p[3] && p[2] <= p[3]));
        // The hint is wrapped to about 1.2 x the height.
        assert!(im.w as f32 <= 2880.0 * 1.2 + 4.0, "{}", im.w);
    }

    #[test]
    fn pairing_screen_is_centred_and_scales_down() {
        let big = pairing_screen((5120, 2880), "Mac mini", "123456", "Type this code on the sender to connect it.");
        let (a, b) = ink_cols(&big);
        // Ink is centred: equal margins to within a glyph's side bearing.
        let (left, right) = (a, big.w - 1 - b);
        assert!((left as i64 - right as i64).abs() < 60, "{left} vs {right}");
        // A narrow window shrinks the code instead of overflowing it.
        let small = pairing_screen((600, 400), "Mac mini", "123456", "Type this code on the sender to connect it.");
        assert!(small.w <= 600, "{}", small.w);
        assert!(lit(&small) > 100);
    }

    /// Look at the screens: `PANELIN5K_DUMP_SCREENS=/dir cargo test --release dump_screens_png` writes idle.png / pairing.png
    /// (1920x1080, on black like the window). Does nothing without the variable.
    #[test]
    fn dump_screens_png() {
        let Some(dir) = std::env::var_os("PANELIN5K_DUMP_SCREENS") else { return };
        let buf = (1920, 1080);
        let shots = [
            ("idle", idle_screen(buf, "iMac 5K", "Waiting for a sender", "Connect a Thunderbolt cable and choose this iMac in Panelin5K on the other computer.")),
            ("pairing", pairing_screen(buf, "HAL3000", "845092", "Type this code on the sender to connect it.")),
        ];
        for (name, im) in shots {
            let mut rgb = vec![0u8; buf.0 as usize * buf.1 as usize * 3];
            let (ox, oy) = ((buf.0 as usize - im.w) / 2, (buf.1 as usize - im.h) / 2);
            for y in 0..im.h { for x in 0..im.w {
                let a = im.px[(y * im.w + x) * 4 + 3];
                let o = ((oy + y) * buf.0 as usize + ox + x) * 3;
                rgb[o..o + 3].fill(a);
            } }
            let p = std::path::Path::new(&dir).join(format!("{name}.png"));
            super::super::png::write_rgb(&p, buf.0 as usize, buf.1 as usize, &rgb).unwrap();
        }
    }

    #[test]
    fn long_names_are_cut_with_an_ellipsis() {
        let f = fonts();
        let s = fit(&f.regular, &"x".repeat(200), 40.0, 400.0);
        assert!(s.ends_with('…') && text_width(&f.regular, &s, 40.0) <= 400.0);
        assert_eq!(fit(&f.regular, "short", 40.0, 400.0), "short");
        assert_eq!(wrap(&f.regular, "aaa bbb ccc", 40.0, 10_000.0), vec!["aaa bbb ccc"]);
        assert!(wrap(&f.regular, "aaa bbb ccc", 40.0, 130.0).len() > 1);
    }
}
