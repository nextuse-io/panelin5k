-- SPDX-License-Identifier: GPL-3.0-only
-- Panelin5K receiver window (app id / class "panelin5k"), installed by desktop-integration.sh on a Hyprland
-- Lua config without Omarchy's helpers (plain `hl` API, e.g. CachyOS).
-- Fullscreen from the first frame (no tiled first map) on its own workspace (9 by default); the receiver goes to it,
-- or reveals a hidden special workspace, by itself when a pairing code or a new Mac session needs to be seen.
-- Change the workspace live with `panelin5k-ctl workspace N` (or Panelin5K Control); that choice is saved.
-- Immediate (tearing) present: Hyprland flips each new frame as soon as the receiver commits it, instead of
-- compositing it at the start of the next refresh and showing it one refresh later. Measured on an iMac19,1
-- (Hyprland 0.57.2, 60 fps full-screen video): received -> presented 22.6 -> 2.3 ms, end to end 42 -> 23 ms,
-- and no visible tear line. `allow_tearing` is Hyprland's master switch: only windows that ask for tearing
-- (this rule, or a game's tearing hint) tear. Drop `immediate = true` to go back to composited presentation.
hl.config({ general = { allow_tearing = true } })
hl.window_rule({ match = { class = "^(panelin5k)$" }, fullscreen = true, workspace = "@WORKSPACE_RULE@", immediate = true })
@BIND_PLAIN@
