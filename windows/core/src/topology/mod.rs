// SPDX-License-Identifier: GPL-3.0-only
//! Where the virtual display goes on the desktop.
//!
//! When the Panelin5K monitor arrives, Windows may add it as a duplicate of the main screen (it reuses its last
//! choice for that set of monitors), and then there is no screen of its own to capture. The sender therefore waits for
//! the monitor and asks Windows for the layout it wants: extend (the default, a screen of its own) or mirror. This is
//! the same switch as Win+P, so the user can still change it while streaming.
//!
//! The monitor is recognised by its adapter: the Panelin5K indirect display adapter is the software device the app
//! created, so its device path contains `SWD#Panelin5K#`.

use std::time::{Duration, Instant};

use windows_sys::Win32::Devices::Display::{
    DisplayConfigGetDeviceInfo, GetDisplayConfigBufferSizes, QueryDisplayConfig, SetDisplayConfig,
    DISPLAYCONFIG_ADAPTER_NAME, DISPLAYCONFIG_DEVICE_INFO_GET_ADAPTER_NAME, DISPLAYCONFIG_DEVICE_INFO_GET_TARGET_NAME,
    DISPLAYCONFIG_DEVICE_INFO_GET_SOURCE_NAME, DISPLAYCONFIG_MODE_INFO, DISPLAYCONFIG_SOURCE_DEVICE_NAME,
    DISPLAYCONFIG_TARGET_DEVICE_NAME,
    DISPLAYCONFIG_MODE_INFO_TYPE_SOURCE, DISPLAYCONFIG_MODE_INFO_TYPE_TARGET, DISPLAYCONFIG_PATH_INFO,
    DISPLAYCONFIG_PIXELFORMAT_32BPP, DISPLAYCONFIG_SOURCE_MODE, QDC_ALL_PATHS, QDC_ONLY_ACTIVE_PATHS, SDC_ALLOW_CHANGES, SDC_APPLY, SDC_SAVE_TO_DATABASE,
    SDC_TOPOLOGY_CLONE, SDC_TOPOLOGY_EXTEND, SDC_USE_SUPPLIED_DISPLAY_CONFIG,
};
use windows_sys::Win32::Foundation::{LUID, POINTL};

const PATH_ACTIVE: u32 = 0x1; // DISPLAYCONFIG_PATH_ACTIVE
const ADAPTER_MARK: &str = "swd#panelin5k#";
const MONITOR_NAME: &str = "Panelin5K"; // EDID monitor name descriptor (driver/idd/Edid.h)

/// The desktop layout the sender asks for once the monitor is there.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Layout {
    /// A screen of its own next to the others (Win+P "Extend").
    Extend,
    /// The same picture as the main screen (Win+P "Duplicate").
    Mirror,
    /// Leave whatever Windows chose.
    Keep,
}

/// What Windows currently does with the Panelin5K monitor.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum State {
    /// No path to the monitor yet (the device is starting, or the driver is missing).
    Absent,
    /// Connected but not part of the desktop.
    Inactive,
    /// Part of the desktop with its own source: a screen of its own.
    Extended,
    /// Shares its source with another monitor.
    Mirrored,
}

fn query(flags: u32) -> Result<(Vec<DISPLAYCONFIG_PATH_INFO>, Vec<DISPLAYCONFIG_MODE_INFO>), String> {
    // The configuration can change between the size query and the query itself: retry a few times.
    for _ in 0..5 {
        let (mut np, mut nm) = (0u32, 0u32);
        let r = unsafe { GetDisplayConfigBufferSizes(flags, &mut np, &mut nm) };
        if r != 0 {
            return Err(format!("GetDisplayConfigBufferSizes failed: {r}"));
        }
        let mut paths: Vec<DISPLAYCONFIG_PATH_INFO> = vec![unsafe { std::mem::zeroed() }; np as usize];
        let mut modes: Vec<DISPLAYCONFIG_MODE_INFO> = vec![unsafe { std::mem::zeroed() }; nm as usize];
        let r = unsafe {
            QueryDisplayConfig(flags, &mut np, paths.as_mut_ptr(), &mut nm, modes.as_mut_ptr(), std::ptr::null_mut())
        };
        match r {
            0 => {
                paths.truncate(np as usize);
                modes.truncate(nm as usize);
                return Ok((paths, modes));
            }
            122 => continue, // ERROR_INSUFFICIENT_BUFFER: a monitor came or went
            r => return Err(format!("QueryDisplayConfig failed: {r}")),
        }
    }
    Err("QueryDisplayConfig: the display configuration kept changing".into())
}

fn adapter_path(adapter: LUID) -> String {
    let mut n: DISPLAYCONFIG_ADAPTER_NAME = unsafe { std::mem::zeroed() };
    n.header.r#type = DISPLAYCONFIG_DEVICE_INFO_GET_ADAPTER_NAME;
    n.header.size = std::mem::size_of::<DISPLAYCONFIG_ADAPTER_NAME>() as u32;
    n.header.adapterId = adapter;
    if unsafe { DisplayConfigGetDeviceInfo(&mut n.header) } != 0 {
        return String::new();
    }
    let len = n.adapterDevicePath.iter().position(|&c| c == 0).unwrap_or(n.adapterDevicePath.len());
    String::from_utf16_lossy(&n.adapterDevicePath[..len])
}

/// Ours: the target sits on the Panelin5K adapter, or the monitor carries the name our driver writes into its EDID.
fn ours(p: &DISPLAYCONFIG_PATH_INFO) -> bool {
    adapter_path(p.targetInfo.adapterId).to_lowercase().contains(ADAPTER_MARK)
        || target_name(p.targetInfo.adapterId, p.targetInfo.id).0 == MONITOR_NAME
}

fn same_luid(a: LUID, b: LUID) -> bool {
    a.LowPart == b.LowPart && a.HighPart == b.HighPart
}

/// Desktop position of a path's source, from the mode table.
fn source_pos(p: &DISPLAYCONFIG_PATH_INFO, modes: &[DISPLAYCONFIG_MODE_INFO]) -> Option<(i32, i32)> {
    let i = unsafe { p.sourceInfo.Anonymous.modeInfoIdx } as usize;
    let m = modes.get(i)?;
    if m.infoType != DISPLAYCONFIG_MODE_INFO_TYPE_SOURCE {
        return None;
    }
    let pos = unsafe { m.Anonymous.sourceMode.position };
    Some((pos.x, pos.y))
}

fn target_name(adapter: LUID, id: u32) -> (String, String) {
    let mut n: DISPLAYCONFIG_TARGET_DEVICE_NAME = unsafe { std::mem::zeroed() };
    n.header.r#type = DISPLAYCONFIG_DEVICE_INFO_GET_TARGET_NAME;
    n.header.size = std::mem::size_of::<DISPLAYCONFIG_TARGET_DEVICE_NAME>() as u32;
    n.header.adapterId = adapter;
    n.header.id = id;
    if unsafe { DisplayConfigGetDeviceInfo(&mut n.header) } != 0 {
        return (String::new(), String::new());
    }
    let s = |w: &[u16]| String::from_utf16_lossy(&w[..w.iter().position(|&c| c == 0).unwrap_or(w.len())]);
    (s(&n.monitorFriendlyDeviceName), s(&n.monitorDevicePath))
}

/// Diagnosis: every display path Windows reports (active ones, then available inactive ones), one line each.
pub fn describe() -> Vec<String> {
    let mut v = Vec::new();
    for (flags, what) in [(QDC_ONLY_ACTIVE_PATHS, "active"), (QDC_ALL_PATHS, "all")] {
        let Ok((paths, modes)) = query(flags) else { v.push(format!("{what}: query failed")); continue };
        for p in paths.iter().filter(|p| what == "active" || (p.targetInfo.targetAvailable != 0 && p.flags & PATH_ACTIVE == 0)) {
            let (name, mon) = target_name(p.targetInfo.adapterId, p.targetInfo.id);
            v.push(format!(
                "{what}: src {:08x}:{:08x}/{} at {:?}  ->  tgt {:08x}:{:08x}/{} avail {} flags {:#x}  monitor '{}' {}  adapter {}",
                p.sourceInfo.adapterId.HighPart, p.sourceInfo.adapterId.LowPart, p.sourceInfo.id, source_pos(p, &modes),
                p.targetInfo.adapterId.HighPart, p.targetInfo.adapterId.LowPart, p.targetInfo.id, p.targetInfo.targetAvailable,
                p.flags, name, mon, adapter_path(p.targetInfo.adapterId)
            ));
        }
    }
    v
}

/// The GDI name (`\\.\DISPLAYn`) of the source that shows the Panelin5K monitor, when it is active: the name Desktop
/// Duplication reports for its output.
pub fn gdi_name() -> Option<String> {
    let (paths, _) = query(QDC_ONLY_ACTIVE_PATHS).ok()?;
    let p = paths.iter().find(|p| ours(p))?;
    let mut n: DISPLAYCONFIG_SOURCE_DEVICE_NAME = unsafe { std::mem::zeroed() };
    n.header.r#type = DISPLAYCONFIG_DEVICE_INFO_GET_SOURCE_NAME;
    n.header.size = std::mem::size_of::<DISPLAYCONFIG_SOURCE_DEVICE_NAME>() as u32;
    n.header.adapterId = p.sourceInfo.adapterId;
    n.header.id = p.sourceInfo.id;
    if unsafe { DisplayConfigGetDeviceInfo(&mut n.header) } != 0 {
        return None;
    }
    let w = &n.viewGdiDeviceName;
    Some(String::from_utf16_lossy(&w[..w.iter().position(|&c| c == 0).unwrap_or(w.len())]))
}

/// What Windows does with the Panelin5K monitor right now.
pub fn state() -> Result<State, String> {
    let (active, modes) = query(QDC_ONLY_ACTIVE_PATHS)?;
    if let Some(p) = active.iter().find(|p| ours(p)) {
        // Mirrored: another active monitor shows the same source. The virtual display sits on its own adapter, so a
        // duplicate of the laptop screen is usually a second source at the same desktop position, not the same source.
        let pos = source_pos(p, &modes);
        let mirrored = active.iter().any(|q| {
            !std::ptr::eq(q, p)
                && q.flags & PATH_ACTIVE != 0
                && ((same_luid(q.sourceInfo.adapterId, p.sourceInfo.adapterId) && q.sourceInfo.id == p.sourceInfo.id)
                    || (pos.is_some() && source_pos(q, &modes) == pos))
        });
        return Ok(if mirrored { State::Mirrored } else { State::Extended });
    }
    let (all, _) = query(QDC_ALL_PATHS)?;
    Ok(if all.iter().any(|p| p.targetInfo.targetAvailable != 0 && ours(p)) { State::Inactive } else { State::Absent })
}

fn wait_until(timeout: Duration, mut done: impl FnMut(State) -> bool) -> Result<State, String> {
    let end = Instant::now() + timeout;
    loop {
        let s = state()?;
        if done(s) || Instant::now() >= end {
            return Ok(s);
        }
        std::thread::sleep(Duration::from_millis(100));
    }
}

/// Gives the Panelin5K monitor a source of its own, placed right of the other screens, with an explicit
/// configuration. Used when the topology switch (Win+P) did not take, e.g. when Windows has no stored extend layout.
fn extend_explicit() -> Result<(), String> {
    const MODE_IDX_INVALID: u32 = 0xffff_ffff;
    let (mut paths, mut modes) = query(QDC_ONLY_ACTIVE_PATHS)?;
    let i = paths.iter().position(ours).ok_or("the Panelin5K monitor is not active")?;
    let p = paths[i];
    // Sources the other active screens use, and where the desktop ends on the right.
    let used: Vec<(LUID, u32)> =
        paths.iter().enumerate().filter(|(j, _)| *j != i).map(|(_, q)| (q.sourceInfo.adapterId, q.sourceInfo.id)).collect();
    let right = paths
        .iter()
        .enumerate()
        .filter(|(j, _)| *j != i)
        .filter_map(|(_, q)| {
            let m = modes.get(unsafe { q.sourceInfo.Anonymous.modeInfoIdx } as usize)?;
            (m.infoType == DISPLAYCONFIG_MODE_INFO_TYPE_SOURCE)
                .then(|| unsafe { m.Anonymous.sourceMode.position.x + m.Anonymous.sourceMode.width as i32 })
        })
        .max()
        .unwrap_or(0);
    // A free source that can drive this target: QDC_ALL_PATHS lists every source/target pair Windows supports.
    let (all, _) = query(QDC_ALL_PATHS)?;
    let free = all
        .iter()
        .find(|q| {
            same_luid(q.targetInfo.adapterId, p.targetInfo.adapterId)
                && q.targetInfo.id == p.targetInfo.id
                && !used.iter().any(|(a, id)| same_luid(*a, q.sourceInfo.adapterId) && *id == q.sourceInfo.id)
        })
        .ok_or("no free display source for the Panelin5K monitor")?;
    // The monitor's preferred size comes from the current target mode when there is one; Windows fills in the rest.
    let (w, h) = modes
        .get(unsafe { p.targetInfo.Anonymous.modeInfoIdx } as usize)
        .filter(|m| m.infoType == DISPLAYCONFIG_MODE_INFO_TYPE_TARGET)
        .map(|m| unsafe {
            let s = m.Anonymous.targetMode.targetVideoSignalInfo.activeSize;
            (s.cx, s.cy)
        })
        .unwrap_or((0, 0));
    let mut src: DISPLAYCONFIG_MODE_INFO = unsafe { std::mem::zeroed() };
    src.infoType = DISPLAYCONFIG_MODE_INFO_TYPE_SOURCE;
    src.id = free.sourceInfo.id;
    src.adapterId = free.sourceInfo.adapterId;
    src.Anonymous.sourceMode = DISPLAYCONFIG_SOURCE_MODE {
        width: w,
        height: h,
        pixelFormat: DISPLAYCONFIG_PIXELFORMAT_32BPP,
        position: POINTL { x: right, y: 0 },
    };
    let src_idx = if w > 0 && h > 0 {
        modes.push(src);
        (modes.len() - 1) as u32
    } else {
        MODE_IDX_INVALID // let Windows pick size and place
    };
    let q = &mut paths[i];
    q.sourceInfo.adapterId = free.sourceInfo.adapterId;
    q.sourceInfo.id = free.sourceInfo.id;
    q.sourceInfo.Anonymous.modeInfoIdx = src_idx;
    q.targetInfo.Anonymous.modeInfoIdx = MODE_IDX_INVALID;
    q.flags = PATH_ACTIVE;
    let r = unsafe {
        SetDisplayConfig(
            paths.len() as u32,
            paths.as_ptr(),
            modes.len() as u32,
            modes.as_ptr(),
            SDC_APPLY | SDC_USE_SUPPLIED_DISPLAY_CONFIG | SDC_ALLOW_CHANGES | SDC_SAVE_TO_DATABASE,
        )
    };
    if r != 0 {
        return Err(format!("SetDisplayConfig (explicit extend) failed: {r}"));
    }
    Ok(())
}

/// Waits for the Panelin5K monitor to show up and settle, then applies `layout` and waits until Windows has done it.
/// `log` gets one line per step. Worst case about 2 x `timeout`. Returns the state it ended in.
pub fn arrange(layout: Layout, timeout: Duration, log: impl Fn(&str)) -> Result<State, String> {
    let t = Instant::now();
    // Windows first lists the monitor as connected, then activates it (often as a duplicate): wait for that.
    let s = wait_until(timeout, |s| s == State::Extended || s == State::Mirrored)?;
    log(&format!("layout: monitor {s:?} after {} ms", t.elapsed().as_millis()));
    if s == State::Absent {
        for l in describe() {
            log(&format!("  {l}"));
        }
        return Err("the Panelin5K monitor did not appear (see driver\\collect-crash.ps1)".into());
    }
    let (want, flag) = match layout {
        Layout::Keep => return Ok(s),
        Layout::Extend => (State::Extended, SDC_TOPOLOGY_EXTEND),
        Layout::Mirror => (State::Mirrored, SDC_TOPOLOGY_CLONE),
    };
    if s == want {
        return Ok(s);
    }
    let r = unsafe { SetDisplayConfig(0, std::ptr::null(), 0, std::ptr::null(), SDC_APPLY | flag) };
    let s = wait_until(timeout / 2, |s| s == want)?;
    log(&format!("layout: topology switch ({layout:?}) returned {r}, now {s:?} after {} ms", t.elapsed().as_millis()));
    if s == want || layout != Layout::Extend {
        return Ok(s);
    }
    extend_explicit()?;
    let s = wait_until(timeout / 2, |s| s == want)?;
    log(&format!("layout: explicit extend, now {s:?} after {} ms", t.elapsed().as_millis()));
    Ok(s)
}

mod position;
pub use position::*;
