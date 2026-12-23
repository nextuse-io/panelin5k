// SPDX-License-Identifier: GPL-3.0-only
//! The resolution picker on Windows: "looks like W×H" is the panel's pixels at a display scale.
//!
//! The virtual display always runs at the receiver's full size (5120×2880), so capture and the stream stay sharp and
//! pixel-exact; what the user picks is the scale Windows draws the desktop with (Settings > Display > Scale), which
//! changes the logical size: 200 % looks like 2560×1440, as the Mac's default "looks like 2560×1440" (a 2× Retina
//! mode). The Mac's "more space" steps map to the Windows steps 175 %, 150 % and 125 %; 100 % is the Mac's "native 1×".
//!
//! Windows has no documented call for a monitor's scale; this uses `DisplayConfigSetDeviceInfo` with the two
//! device-info types the Settings app itself uses (-3 read, -4 write; the scale is stored as a step relative to the
//! one Windows recommends for the monitor).
use windows_sys::Win32::Devices::Display::{DisplayConfigGetDeviceInfo, DisplayConfigSetDeviceInfo, DISPLAYCONFIG_DEVICE_INFO_HEADER};
use windows_sys::Win32::Foundation::LUID;

/// The scale steps Windows offers, in percent.
pub const STEPS: [u32; 12] = [100, 125, 150, 175, 200, 225, 250, 300, 350, 400, 450, 500];
/// The steps this app offers: the Mac's default, its "more space" steps and native.
pub const OFFERED: [u32; 5] = [200, 175, 150, 125, 100];

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ResOption {
    /// The logical size ("looks like").
    pub w: u32,
    pub h: u32,
    pub scale: u32,
    pub label: String,
}

impl ResOption {
    pub fn id(&self) -> String { format!("{}x{}", self.w, self.h) }
}

/// The logical sizes for a panel of `w`×`h` pixels (the labels follow the Mac's).
pub fn options(w: u32, h: u32) -> Vec<ResOption> {
    OFFERED.iter().map(|&s| {
        let (lw, lh) = (((w * 100 + s / 2) / s) & !1, ((h * 100 + s / 2) / s) & !1);
        let label = match s {
            200 => format!("Default (sharpest): looks like {lw}\u{d7}{lh}"),
            100 => format!("Native 1\u{d7}: {lw}\u{d7}{lh} (tiny text)"),
            _ => format!("More space: looks like {lw}\u{d7}{lh}"),
        };
        ResOption { w: lw, h: lh, scale: s, label }
    }).collect()
}

/// `"2560x1440"` (also `2560×1440`) to the option with that logical size.
pub fn find(opts: &[ResOption], text: &str) -> Result<ResOption, String> {
    let t = text.trim().replace(['\u{d7}', 'X'], "x");
    let (w, h) = t.split_once('x').and_then(|(a, b)| Some((a.trim().parse::<u32>().ok()?, b.trim().parse::<u32>().ok()?))).ok_or_else(|| format!("expected WxH, got {text}"))?;
    opts.iter().find(|o| o.w == w && o.h == h).cloned()
        .ok_or_else(|| format!("{w}x{h} is not offered; choose one of {}", opts.iter().map(|o| o.id()).collect::<Vec<_>>().join(", ")))
}

/// The option closest to a scale in percent (what Windows reports as current).
pub fn nearest(opts: &[ResOption], percent: u32) -> Option<&ResOption> {
    opts.iter().min_by_key(|o| o.scale.abs_diff(percent))
}

/// The step index for a percent value, and back, for the relative numbers the API uses.
pub fn step_index(percent: u32) -> Option<usize> { STEPS.iter().position(|&s| s == percent) }

/// What the API wants: the step relative to the recommended one.
pub fn relative(target_percent: u32, recommended_index: i32) -> Option<i32> {
    step_index(target_percent).map(|i| i as i32 - recommended_index)
}

#[repr(C)]
struct GetDpi { header: DISPLAYCONFIG_DEVICE_INFO_HEADER, min_rel: i32, cur_rel: i32, max_rel: i32 }
#[repr(C)]
struct SetDpi { header: DISPLAYCONFIG_DEVICE_INFO_HEADER, scale_rel: i32 }

fn header(kind: i32, size: usize, adapter: LUID, id: u32) -> DISPLAYCONFIG_DEVICE_INFO_HEADER {
    DISPLAYCONFIG_DEVICE_INFO_HEADER { r#type: kind, size: size as u32, adapterId: adapter, id }
}

/// `(current percent, recommended percent)` of the monitor on this source.
pub fn get_scale(adapter: LUID, source_id: u32) -> Option<(u32, u32)> {
    let mut g = GetDpi { header: header(-3, std::mem::size_of::<GetDpi>(), adapter, source_id), min_rel: 0, cur_rel: 0, max_rel: 0 };
    if unsafe { DisplayConfigGetDeviceInfo(&mut g.header) } != 0 { return None; }
    let rec = -g.min_rel;
    let at = |i: i32| STEPS.get(usize::try_from(i).ok()?).copied();
    Some((at(rec + g.cur_rel)?, at(rec)?))
}

/// Sets the monitor on this source to `percent` (one of `STEPS`).
pub fn set_scale(adapter: LUID, source_id: u32, percent: u32) -> Result<(), String> {
    let mut g = GetDpi { header: header(-3, std::mem::size_of::<GetDpi>(), adapter, source_id), min_rel: 0, cur_rel: 0, max_rel: 0 };
    let r = unsafe { DisplayConfigGetDeviceInfo(&mut g.header) };
    if r != 0 { return Err(format!("cannot read the display scale: {r}")); }
    let rec = -g.min_rel;
    let rel = relative(percent, rec).ok_or_else(|| format!("{percent} % is not a Windows scale"))?;
    if rel < g.min_rel || rel > g.max_rel { return Err(format!("this monitor does not support {percent} % (limits {} to {} steps)", g.min_rel, g.max_rel)); }
    let mut s = SetDpi { header: header(-4, std::mem::size_of::<SetDpi>(), adapter, source_id), scale_rel: rel };
    let r = unsafe { DisplayConfigSetDeviceInfo(&mut s.header) };
    if r != 0 { return Err(format!("cannot set the display scale: {r}")); }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_5k_panel_gets_the_macs_looks_like_list() {
        let o = options(5120, 2880);
        let ids: Vec<String> = o.iter().map(|o| o.id()).collect();
        assert_eq!(ids, ["2560x1440", "2926x1646", "3412x1920", "4096x2304", "5120x2880"]);
        assert_eq!(o[0].label, "Default (sharpest): looks like 2560\u{d7}1440");
        assert!(o[1].label.starts_with("More space: looks like"));
        assert!(o[4].label.starts_with("Native 1\u{d7}: 5120\u{d7}2880"));
        assert_eq!(o.iter().map(|o| o.scale).collect::<Vec<_>>(), [200, 175, 150, 125, 100]);
    }

    #[test]
    fn find_accepts_both_spellings() {
        let o = options(5120, 2880);
        assert_eq!(find(&o, "2560x1440").unwrap().scale, 200);
        assert_eq!(find(&o, "2560\u{d7}1440").unwrap().scale, 200);
        assert_eq!(find(&o, " 5120 X 2880 ").unwrap().scale, 100);
        assert!(find(&o, "1920x1080").unwrap_err().contains("not offered"));
        assert!(find(&o, "huge").is_err());
    }

    #[test]
    fn relative_steps() {
        assert_eq!(relative(200, 4), Some(0)); // recommended 200 %
        assert_eq!(relative(150, 4), Some(-2));
        assert_eq!(relative(250, 4), Some(2));
        assert_eq!(relative(333, 4), None);
        assert_eq!(nearest(&options(5120, 2880), 225).unwrap().scale, 200);
    }
}
