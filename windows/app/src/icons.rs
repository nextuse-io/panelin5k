// SPDX-License-Identifier: GPL-3.0-only
//! Tray icons, drawn here so no artwork is needed: a small monitor with a coloured status dot.
//! Idle grey, searching amber, connected green, pairing blue, error red.

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TrayState { Idle, Searching, Connected, Pairing, Error }

impl TrayState {
    /// From the engine's state word.
    pub fn from_engine(s: &str) -> Self {
        match s { "searching" | "connecting" => Self::Searching, "connected" => Self::Connected, "pairing" => Self::Pairing, "error" => Self::Error, _ => Self::Idle }
    }
    fn dot(self) -> [u8; 3] {
        match self { Self::Idle => [150, 154, 164], Self::Searching => [255, 185, 0], Self::Connected => [22, 190, 70], Self::Pairing => [0, 120, 212], Self::Error => [232, 17, 35] }
    }
}

pub const SIZE: u32 = 32;

fn rrect(x: f32, y: f32, (x0, y0, x1, y1, r): (f32, f32, f32, f32, f32)) -> bool {
    let (cx, cy) = ((x0 + x1) / 2.0, (y0 + y1) / 2.0);
    let (hx, hy) = ((x1 - x0) / 2.0 - r, (y1 - y0) / 2.0 - r);
    let (dx, dy) = ((x - cx).abs() - hx, (y - cy).abs() - hy);
    let (ox, oy) = (dx.max(0.0), dy.max(0.0));
    (ox * ox + oy * oy).sqrt() + dx.max(dy).min(0.0) <= r
}

fn circle(x: f32, y: f32, (cx, cy, r): (f32, f32, f32)) -> bool { (x - cx).powi(2) + (y - cy).powi(2) <= r * r }

/// RGBA pixels, `SIZE` x `SIZE`, 4x4 supersampled.
pub fn rgba(state: TrayState) -> Vec<u8> {
    const BODY: [u8; 3] = [208, 212, 220];
    const SCREEN: [u8; 3] = [46, 52, 66];
    let dot = state.dot();
    // painter's order: later shapes cover earlier ones; None = ring that is cut out (drawn dark so the dot stands out)
    let shade = |x: f32, y: f32| -> Option<[u8; 3]> {
        let mut c = None;
        if rrect(x, y, (2.0, 3.0, 30.0, 23.0, 3.0)) { c = Some(BODY); }
        if rrect(x, y, (4.0, 5.0, 28.0, 21.0, 1.5)) { c = Some(SCREEN); }
        if rrect(x, y, (13.0, 23.0, 19.0, 27.0, 0.5)) { c = Some(BODY); }
        if rrect(x, y, (8.0, 26.0, 24.0, 29.0, 1.5)) { c = Some(BODY); }
        if circle(x, y, (24.5, 22.5, 7.6)) { c = Some([20, 22, 28]); }
        if circle(x, y, (24.5, 22.5, 5.6)) { c = Some(dot); }
        c
    };
    let n = 4;
    let mut out = vec![0u8; (SIZE * SIZE * 4) as usize];
    for py in 0..SIZE {
        for px in 0..SIZE {
            let (mut r, mut g, mut b, mut a) = (0u32, 0u32, 0u32, 0u32);
            for sy in 0..n { for sx in 0..n {
                let (x, y) = (px as f32 + (sx as f32 + 0.5) / n as f32, py as f32 + (sy as f32 + 0.5) / n as f32);
                if let Some(c) = shade(x, y) { r += c[0] as u32; g += c[1] as u32; b += c[2] as u32; a += 1; }
            } }
            let i = ((py * SIZE + px) * 4) as usize;
            if a > 0 { out[i] = (r / a) as u8; out[i + 1] = (g / a) as u8; out[i + 2] = (b / a) as u8; out[i + 3] = (a * 255 / (n * n) as u32) as u8; }
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn icons_are_drawn_and_differ_by_state() {
        let a = rgba(TrayState::Idle);
        let b = rgba(TrayState::Connected);
        assert_eq!(a.len(), (SIZE * SIZE * 4) as usize);
        assert_ne!(a, b);
        let px = |v: &Vec<u8>, x: u32, y: u32| { let i = ((y * SIZE + x) * 4) as usize; [v[i], v[i + 1], v[i + 2], v[i + 3]] };
        assert_eq!(px(&b, 24, 22), [22, 190, 70, 255], "the dot has the state colour");
        assert_eq!(px(&b, 0, 0)[3], 0, "corners are transparent");
        assert_eq!(px(&b, 10, 12), [46, 52, 66, 255], "screen");
    }

    #[test]
    fn engine_words_map_to_tray_states() {
        assert_eq!(TrayState::from_engine("connecting"), TrayState::Searching);
        assert_eq!(TrayState::from_engine("off"), TrayState::Idle);
        assert_eq!(TrayState::from_engine("error"), TrayState::Error);
        assert_eq!(TrayState::from_engine("pairing"), TrayState::Pairing);
    }
}
