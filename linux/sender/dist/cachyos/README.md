# Panelin5K sender on CachyOS (Noctalia)

This is the CachyOS integration for the Panelin5K Linux sender. CachyOS Hyprland uses the
[Noctalia](https://noctalia.dev) desktop shell, so the sender gets a native Noctalia plugin with the
same bar icon, panel content and menu actions as the Omarchy integration.

The plugin source is in [`noctalia/panelin5k.sender`](noctalia/panelin5k.sender); the installer
(`linux/sender/install.sh`) copies it to `~/.local/share/noctalia/plugins/panelin5k-sender`, enables
it, and adds a `[widget.panelin5k]` instance to `~/.config/noctalia/config.toml`.

## Install

From the repository root:

```sh
linux/sender/install.sh install
linux/sender/install.sh status
```

The installer builds the sender with cargo (it sets up rustup's stable toolchain if missing) and
installs:

- `~/.local/bin/panelin5k-send` and the `panelin5k-sender.service` user service (enabled, starts
  with the desktop);
- the "Panelin5K Sender" launcher entry and icon;
- the Noctalia plugin in `~/.local/share/noctalia/plugins/panelin5k-sender`, enabled;
- `[widget.panelin5k]` in `~/.config/noctalia/config.toml`, added to the right side of the bar
  (before the session/power widget).

No sudo is needed. The Noctalia component is skipped when Noctalia is not installed, and the
Omarchy components are skipped on CachyOS. A backup of the Noctalia config is kept at
`~/.config/noctalia/config.toml.panelin5k-sender-backup`.

**Needs:** CachyOS with Hyprland and Noctalia 5.4 or newer (plugin API 42 or newer), a Thunderbolt
cable (not a plain USB-C charging cable), and the receiver set up on the iMac. The Noctalia widget,
panel and `/p5k` menu are built and tested on CachyOS. A real Thunderbolt session (pairing, 5K60,
brightness/volume) still needs the cable and the iMac; the sender itself is the same binary and
protocol as the Omarchy sender.

## Use

The bar icon is a display-with-arrow (`device-desktop-share`). It is highlighted while connected or
pairing, muted when the sender is stopped or sending is off, and says `code?` while a pairing code
is waiting.

| Gesture | Action |
|---|---|
| Left or right click | Open the Panelin5K panel. |
| Middle click | Open the pairing prompt in a terminal. |
| Scroll | Change the iMac's brightness while connected. |

The panel has the same content as the Omarchy panel: state, receiver, display, frame rate, latency (in frames),
the iMac's brightness and volume sliders, Connect/Disconnect, Auto-connect, Mute, Enter code,
Start/Stop sender and Log.

The menu is a Noctalia launcher provider. Type `/p5k` in the launcher, or search for
"Panelin5K" in the global search, to get Connect/Disconnect, Enter code, Status, Start/Stop sender,
Start at login, Forget paired iMacs, Open the log and Support.

CLI, when you want it:

```sh
panelin5k-send ctl status
panelin5k-send ctl connect | disconnect
panelin5k-send ctl autoconnect on | off | toggle
panelin5k-send ctl brightness +5% | 40%
panelin5k-send ctl volume 40% | mute | unmute
panelin5k-send ctl pair          # type the 6-digit code shown on the iMac
panelin5k-send ctl peers | forget ID | forget all
```

## Uninstall

```sh
linux/sender/install.sh uninstall
```

This stops the service, disables the Noctalia plugin, removes the widget and bar entry from
`~/.config/noctalia/config.toml`, removes the plugin directory and the files the installer added.
Your pairing keys stay in `~/.config/panelin5k/sender.json`; delete that file to forget everything.

## If the widget does not appear

```sh
noctalia msg plugins list | grep panelin5k
noctalia msg config-reload
```

The plugin should show as `panelin5k/sender [local] 0.1.0 enabled`. If it is installed but not in
the bar, open Noctalia's settings → Bar and add the **Panelin5K Sender** widget; the installer puts
it in `bar.default` automatically on a standard CachyOS setup.

Noctalia logs plugin errors to `~/.cache/noctalia/noctalia.log`. The sender's own log is
`journalctl --user -u panelin5k-sender.service -f`, also available from the panel's **Log…** button
and the `/p5k` menu.
