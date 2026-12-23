// SPDX-License-Identifier: GPL-3.0-only
//! The user's display choices for a receiver (resolution = scale, position) applied to the virtual display, and the
//! `display` event the flyout's pickers are built from.
use crate::dpi::{self, ResOption};
use crate::topology::{self, Position};
use serde_json::{json, Value};

/// Saved per receiver (`settings.json` `receivers.{id}`): `resolution` is `"WxH"` (the "looks like" size), `position` a
/// word of `Position`. `None` leaves what Windows remembers for this monitor.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Prefs {
    pub resolution: Option<String>,
    pub position: Option<String>,
}

/// Applies the saved choices to the display that is on the desktop now. Problems are reported through `log`, never fatal:
/// a session without the preferred scale is better than none.
pub fn apply_prefs(panel: (u32, u32), prefs: &Prefs, log: impl Fn(&str)) {
    if let Some(r) = &prefs.resolution {
        if let Err(e) = apply_resolution(panel, r) { log(&format!("display: resolution {r}: {e}")); }
    }
    if let Some(p) = &prefs.position {
        if let Err(e) = apply_position(p) { log(&format!("display: position {p}: {e}")); }
    }
}

/// `resolution WxH`: the scale for that "looks like" size.
pub fn apply_resolution(panel: (u32, u32), text: &str) -> Result<ResOption, String> {
    let opts = dpi::options(panel.0, panel.1);
    let o = dpi::find(&opts, text)?;
    let (adapter, src) = topology::our_source().ok_or("the Panelin5K monitor is not on the desktop")?;
    dpi::set_scale(adapter, src, o.scale)?;
    Ok(o)
}

/// `position right|left|above|below`.
pub fn apply_position(text: &str) -> Result<Position, String> {
    let p = Position::parse(text)?;
    topology::set_position(p)?;
    Ok(p)
}

/// The `display` event: what the pickers offer and what is set now (read from Windows, so a change made in Settings shows).
pub fn doc(panel: (u32, u32)) -> Value {
    let opts = dpi::options(panel.0, panel.1);
    let cur = topology::our_source().and_then(|(a, s)| dpi::get_scale(a, s));
    let res = cur.and_then(|(c, _)| dpi::nearest(&opts, c)).map(ResOption::id);
    let pos = topology::current_position().map(|p| p.name());
    json!({
        "event": "display",
        "panel": { "w": panel.0, "h": panel.1 },
        "resolutions": opts.iter().map(|o| json!({ "id": o.id(), "label": o.label, "scale": o.scale })).collect::<Vec<_>>(),
        "resolution": res,
        "scale": cur.map(|c| c.0),
        "positions": Position::ALL.iter().map(|p| p.name()).collect::<Vec<_>>(),
        "position": pos,
    })
}

/// The `display` event while nothing is streaming (the pickers are hidden then).
pub fn empty_doc() -> Value { json!({ "event": "display", "panel": null, "resolutions": [], "resolution": null, "positions": [], "position": null }) }
