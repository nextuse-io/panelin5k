# Panelin5K Sender — Noctalia plugin (CachyOS)

The CachyOS desktop shell is Noctalia, so the sender integration is a Noctalia plugin rather than
the Omarchy Quickshell plugin. It has the same bar icon, the same panel content and the same menu
actions as the Omarchy integration.

## Entries

| Entry | What it does |
|---|---|
| `panelin5k/sender:widget` | Bar icon. Left or right click opens the panel; middle click opens the pairing prompt; scroll changes the iMac's brightness while connected. |
| `panelin5k/sender:panel` | Status and numbers, then groups like the Omarchy panel: Connection (Connect automatically, Connect/Disconnect, Enter code), iMac screen and sound (brightness, volume, Mute), Keyboard and mouse (Use the iMac's keyboard and mouse), Files (File exchange, Open folder, Change folder…) and Panelin5K (Start/Stop sender, Show log…). Switches are full-width buttons: filled with a tick when on. |
| `panelin5k/sender:menu` | Launcher provider. Type `/p5k` (or search for "Panelin5K") for Connect/Disconnect, Enter code, Status, Start/Stop, Start at login, Forget paired iMacs, Log and Support. |
| `panelin5k/sender:state` | One `panelin5k-send ctl subscribe` stream, shared with the other entries through `noctalia.state`. |

The installer substitutes `@BIN@` with the absolute path to `panelin5k-send` (the Noctalia process
does not necessarily have `~/.local/bin` in its `PATH`).

## Install

`linux/sender/install.sh install` installs the plugin to
`~/.local/share/noctalia/plugins/panelin5k-sender`, enables it, adds a `[widget.panelin5k]` instance
to `~/.config/noctalia/config.toml`, and reloads Noctalia. It skips this component when Noctalia is
not installed.

The installer keeps a backup at `~/.config/noctalia/config.toml.panelin5k-sender-backup` and adds
`"panelin5k"` to the end of `bar.default` (before the session/power widget). `install.sh uninstall`
removes the widget, the bar entry and the plugin again.

## Requirements

- Noctalia 5.4 or newer (plugin API 42 or newer) on CachyOS/Hyprland.
- The Panelin5K sender binary and user service, installed by the same `install.sh`.
- A terminal for the pairing prompt, status, log and "forget" actions. Noctalia finds one on `PATH`
  (`kitty`, `alacritty` and `konsole` are present on CachyOS Hyprland).
