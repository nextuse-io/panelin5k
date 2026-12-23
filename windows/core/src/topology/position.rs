// SPDX-License-Identifier: GPL-3.0-only
//! Where the virtual display sits relative to the main screen, and moving it there.
use super::*;

/// The names of the macOS sender's `DisplayArrangement`; `mirror` is not offered on Windows, see `Position::parse`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Position { Right, Left, Above, Below }

impl Position {
    pub const ALL: [Position; 4] = [Position::Right, Position::Left, Position::Above, Position::Below];

    pub fn name(self) -> &'static str {
        match self { Position::Right => "right", Position::Left => "left", Position::Above => "above", Position::Below => "below" }
    }

    pub fn parse(s: &str) -> Result<Position, String> {
        match s.trim().to_ascii_lowercase().as_str() {
            "right" => Ok(Position::Right),
            "left" => Ok(Position::Left),
            "above" => Ok(Position::Above),
            "below" => Ok(Position::Below),
            "mirror" => Err("mirror is not available on Windows: the iMac needs a screen of its own at its full size".into()),
            o => Err(format!("unknown position {o}; use right, left, above or below")),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Rect { pub x: i32, pub y: i32, pub w: i32, pub h: i32 }

/// Top left corner for a screen of `size` next to `primary`: beside it, or centred above or below (as the Mac does).
pub fn place(primary: Rect, size: (i32, i32), p: Position) -> (i32, i32) {
    match p {
        Position::Right => (primary.x + primary.w, primary.y),
        Position::Left => (primary.x - size.0, primary.y),
        Position::Above => (primary.x + (primary.w - size.0) / 2, primary.y - size.1),
        Position::Below => (primary.x + (primary.w - size.0) / 2, primary.y + primary.h),
    }
}

/// Which side of `primary` the screen `ours` is on (None when it overlaps, i.e. is mirrored or in no clear place).
pub fn infer_position(primary: Rect, ours: Rect) -> Option<Position> {
    if ours.x >= primary.x + primary.w { Some(Position::Right) }
    else if ours.x + ours.w <= primary.x { Some(Position::Left) }
    else if ours.y + ours.h <= primary.y { Some(Position::Above) }
    else if ours.y >= primary.y + primary.h { Some(Position::Below) }
    else { None }
}

fn source_rect(p: &DISPLAYCONFIG_PATH_INFO, modes: &[DISPLAYCONFIG_MODE_INFO]) -> Option<Rect> {
    let m = modes.get(unsafe { p.sourceInfo.Anonymous.modeInfoIdx } as usize)?;
    if m.infoType != DISPLAYCONFIG_MODE_INFO_TYPE_SOURCE { return None; }
    let s = unsafe { m.Anonymous.sourceMode };
    Some(Rect { x: s.position.x, y: s.position.y, w: s.width as i32, h: s.height as i32 })
}

/// The main screen (the one at 0,0 that is not ours) and our screen, from the active paths.
fn rects() -> Result<(Rect, Rect), String> {
    let (paths, modes) = query(QDC_ONLY_ACTIVE_PATHS)?;
    let ours_r = paths.iter().find(|p| ours(p)).and_then(|p| source_rect(p, &modes)).ok_or("the Panelin5K monitor is not on the desktop")?;
    let others: Vec<Rect> = paths.iter().filter(|p| !ours(p)).filter_map(|p| source_rect(p, &modes)).collect();
    let primary = others.iter().copied().find(|r| r.x == 0 && r.y == 0).or_else(|| others.first().copied())
        .ok_or("there is no other screen to place the Panelin5K monitor next to")?;
    Ok((primary, ours_r))
}

/// Where the virtual display is now, relative to the main screen.
pub fn current_position() -> Option<Position> {
    let (primary, o) = rects().ok()?;
    infer_position(primary, o)
}

/// Moves the virtual display next to the main screen and saves the arrangement (as Settings > Display does).
pub fn set_position(pos: Position) -> Result<(), String> {
    let (primary, o) = rects()?;
    let (x, y) = place(primary, (o.w, o.h), pos);
    if (x, y) == (o.x, o.y) { return Ok(()); }
    let (paths, mut modes) = query(QDC_ONLY_ACTIVE_PATHS)?;
    let p = paths.iter().find(|p| ours(p)).ok_or("the Panelin5K monitor is not on the desktop")?;
    let idx = unsafe { p.sourceInfo.Anonymous.modeInfoIdx } as usize;
    let m = modes.get_mut(idx).ok_or("no source mode for the Panelin5K monitor")?;
    m.Anonymous.sourceMode.position = POINTL { x, y };
    let r = unsafe {
        SetDisplayConfig(paths.len() as u32, paths.as_ptr(), modes.len() as u32, modes.as_ptr(),
            SDC_APPLY | SDC_USE_SUPPLIED_DISPLAY_CONFIG | SDC_ALLOW_CHANGES | SDC_SAVE_TO_DATABASE)
    };
    if r != 0 { return Err(format!("SetDisplayConfig (position {}) failed: {r}", pos.name())); }
    Ok(())
}

/// The adapter and source id of our active screen (what the per-monitor scaling calls need).
pub fn our_source() -> Option<(LUID, u32)> {
    let (paths, _) = query(QDC_ONLY_ACTIVE_PATHS).ok()?;
    paths.iter().find(|p| ours(p)).map(|p| (p.sourceInfo.adapterId, p.sourceInfo.id))
}

#[cfg(test)]
mod tests {
    use super::*;
    const MAIN: Rect = Rect { x: 0, y: 0, w: 3840, h: 2400 };

    #[test]
    fn placement_matches_the_mac() {
        let s = (5120, 2880);
        assert_eq!(place(MAIN, s, Position::Right), (3840, 0));
        assert_eq!(place(MAIN, s, Position::Left), (-5120, 0));
        assert_eq!(place(MAIN, s, Position::Above), (-640, -2880));
        assert_eq!(place(MAIN, s, Position::Below), (-640, 2400));
    }

    #[test]
    fn placement_and_inference_agree() {
        for p in Position::ALL {
            let (x, y) = place(MAIN, (5120, 2880), p);
            assert_eq!(infer_position(MAIN, Rect { x, y, w: 5120, h: 2880 }), Some(p));
        }
        assert_eq!(infer_position(MAIN, Rect { x: 0, y: 0, w: 5120, h: 2880 }), None);
    }

    #[test]
    fn names() {
        for p in Position::ALL { assert_eq!(Position::parse(p.name()).unwrap(), p); }
        assert_eq!(Position::parse(" Right ").unwrap(), Position::Right);
        assert!(Position::parse("mirror").unwrap_err().contains("not available on Windows"));
        assert!(Position::parse("diagonal").is_err());
    }
}
