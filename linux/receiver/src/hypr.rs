// SPDX-License-Identifier: GPL-3.0-only
//! Hyprland glue for the receiver window: move it to a workspace, find where it is, and reveal a
//! special workspace when a pairing code or a new session needs to be seen. Everything goes through
//! `hyprctl` (Hyprland 0.56 takes Lua dispatchers: `hyprctl dispatch 'hl.dsp.window.move({...})'`) and
//! is a quiet no-op without Hyprland (other desktops, the sim backend, tests).
use std::process::Command;

/// The receiver window's Wayland app id (and Hyprland class). Window rules match on it.
pub const APP_ID: &str = "panelin5k";
const MATCH: &str = "class:^(panelin5k)$";

fn available() -> bool { std::env::var_os("HYPRLAND_INSTANCE_SIGNATURE").is_some() }

fn hyprctl(args: &[&str]) -> Result<String, String> {
    if !available() { return Err("not running under Hyprland (HYPRLAND_INSTANCE_SIGNATURE unset)".into()); }
    let o = Command::new("hyprctl").args(args).output().map_err(|e| format!("hyprctl: {e}"))?;
    let out = String::from_utf8_lossy(&o.stdout).trim().to_string();
    // hyprctl prints "ok" on success and an error text (exit status 0 or not) otherwise.
    if !o.status.success() || (args.first() == Some(&"dispatch") && out != "ok") {
        return Err(format!("hyprctl {}: {}{}", args[0], out, String::from_utf8_lossy(&o.stderr).trim()));
    }
    Ok(out)
}

/// User input to a Hyprland workspace: `3` -> `3`; `special` / `special:x` -> special workspaces;
/// `name:x` stays; any other word `x` -> `name:x`. Only `[A-Za-z0-9_-]` names (they go into a Lua string).
pub fn normalize_workspace(s: &str) -> Result<String, String> {
    let s = s.trim();
    let ok = |n: &str| !n.is_empty() && n.len() <= 64 && n.chars().all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-');
    let ws = if let Ok(n) = s.parse::<u32>() {
        if n == 0 { return Err("workspace numbers start at 1".into()); }
        n.to_string()
    } else if s == "special" {
        "special:panelin5k".to_string()
    } else if let Some(n) = s.strip_prefix("special:") {
        if !ok(n) { return Err(format!("bad workspace name {n:?}")); }
        s.to_string()
    } else {
        let n = s.strip_prefix("name:").unwrap_or(s);
        if !ok(n) { return Err(format!("bad workspace {s:?} (a number, special[:NAME] or a name)")); }
        format!("name:{n}")
    };
    Ok(ws)
}

/// Move the receiver window to `ws` (already normalized) without following it.
pub fn move_window(ws: &str) -> Result<(), String> {
    hyprctl(&["dispatch", &format!("hl.dsp.window.move({{ workspace = \"{ws}\", follow = false, window = \"{MATCH}\" }})")]).map(|_| ())
}

/// The workspace the receiver window is on now (Hyprland's name, e.g. `1` or `special:panelin5k`).
pub fn current_workspace() -> Option<String> {
    let out = hyprctl(&["clients", "-j"]).ok()?;
    let v: serde_json::Value = serde_json::from_str(&out).ok()?;
    v.as_array()?.iter().find(|c| c["class"] == APP_ID).and_then(|c| c["workspace"]["name"].as_str().map(str::to_string))
}

/// Bring the receiver's workspace on screen (pairing code, new session): toggle a hidden special
/// workspace, or focus a numbered/named one that no monitor shows.
pub fn reveal() {
    let Some(ws) = current_workspace() else { return };
    let Some(name) = ws.strip_prefix("special:") else {
        let active = hyprctl(&["monitors", "-j"]).ok().and_then(|o| serde_json::from_str::<serde_json::Value>(&o).ok())
            .and_then(|v| v.as_array().map(|m| m.iter().any(|m| m["activeWorkspace"]["name"] == ws.as_str())));
        if active == Some(false) {
            if let Err(e) = hyprctl(&["dispatch", &format!("hl.dsp.focus({{ workspace = \"{ws}\" }})")]) { log::warn!("reveal {ws}: {e}"); }
        }
        return;
    };
    let shown = hyprctl(&["monitors", "-j"]).ok().and_then(|o| serde_json::from_str::<serde_json::Value>(&o).ok())
        .and_then(|v| v.as_array().map(|m| m.iter().any(|m| m["specialWorkspace"]["name"] == ws.as_str())));
    if shown == Some(false) {
        if let Err(e) = hyprctl(&["dispatch", &format!("hl.dsp.workspace.toggle_special(\"{name}\")")]) { log::warn!("reveal {ws}: {e}"); }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn workspaces_normalize() {
        assert_eq!(normalize_workspace("3").unwrap(), "3");
        assert_eq!(normalize_workspace(" special ").unwrap(), "special:panelin5k");
        assert_eq!(normalize_workspace("special:mac").unwrap(), "special:mac");
        assert_eq!(normalize_workspace("mac").unwrap(), "name:mac");
        assert_eq!(normalize_workspace("name:mac").unwrap(), "name:mac");
        for bad in ["0", "", "special:", "a\"b", "x y", "special:a)b"] { assert!(normalize_workspace(bad).is_err(), "{bad:?}"); }
    }
}
