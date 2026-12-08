// SPDX-License-Identifier: GPL-3.0-only
//! CPU stage cost at 5K (no desktop needed): `cargo run --release --example bench`.
use panelin5k_sender::convert::{self, Image};
use std::time::Instant;

fn main() {
    let (w, h) = (5120usize, 2880usize);
    let mut a = vec![0u8; w * h * 4];
    for (i, p) in a.iter_mut().enumerate() { *p = (i.wrapping_mul(2654435761) >> 13) as u8; }
    let mut b = a.clone();
    for y in (0..h).step_by(7) { b[(y * w + (y * 13) % w) * 4] ^= 1; } // every tile row touched
    let ia = Image { px: &a, stride: w * 4, w, h, swap_rb: false, xtiled: false };
    let ib = Image { px: &b, stride: w * 4, w, h, swap_rb: false, xtiled: false };
    let (tx, ty) = (w / 64, h / 64);
    let cand = vec![true; tx * ty];
    let t = |name: &str, n: usize, f: &mut dyn FnMut()| {
        f();
        let s = Instant::now();
        for _ in 0..n { f(); }
        println!("{name:<28} {:>7.2} ms", s.elapsed().as_secs_f64() * 1e3 / n as f64);
    };
    println!("threads {}", convert::threads());
    t("diff all tiles (5K)", 20, &mut || { std::hint::black_box(convert::diff_tiles(&ib, &ia, &cand, tx, 64)); });
    t("nv12 full frame (5K)", 10, &mut || { let mut o = Vec::new(); convert::nv12_rect(&ia, 0, 0, w, h, &mut o); std::hint::black_box(o); });
    t("nv12 half band (5K/2)", 10, &mut || { let mut o = Vec::new(); convert::nv12_rect(&ia, 0, 0, w, h / 2, &mut o); std::hint::black_box(o); });
    t("bgra 1024x1024 (4 MiB)", 20, &mut || { let mut o = Vec::new(); convert::bgra_rect(&ia, 64, 64, 1024, 1024, &mut o); std::hint::black_box(o); });
    let _ = ty;
}
