-- SPDX-License-Identifier: GPL-3.0-only
-- Panelin5K receiver window (app id / class "panelin5k"), installed by desktop-integration.sh.
-- Fullscreen from the first frame (no tiled first map) on its own workspace (9 by default); the receiver goes to it,
-- or reveals a hidden special workspace, by itself when a pairing code or a new Mac session needs to be seen.
-- Change the workspace live with `panelin5k-ctl workspace N` (or Panelin5K Control); that choice is saved.
-- While a Mac is connected the receiver inhibits idle itself (no screensaver/lock over the Mac's screen).
o.window("^(panelin5k)$", { fullscreen = true, workspace = "@WORKSPACE_RULE@" })
@BIND_LINE@
