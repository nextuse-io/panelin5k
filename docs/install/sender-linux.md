# Sender on Linux (Omarchy or CachyOS)

Extends a Linux desktop onto the iMac: a new monitor appears on your laptop or PC, and the iMac shows it at
5120×2880. The iMac must already run a Panelin5K receiver: Linux (`receiver-omarchy.md`, `receiver-cachyos.md`)
or macOS (`../macos-receiver.md`). Install the receiver first, so the sender finds it when you plug in the cable.

## Before you start
- **Desktop:** Hyprland, either Omarchy or CachyOS Hyprland (Noctalia shell). The sender creates a headless Hyprland
  output and captures it with `ext-image-copy-capture-v1`. Tested with Hyprland 0.56; other compositors are not
  supported.
- **Port:** Thunderbolt 3, 4 or 5, or USB4, and a Thunderbolt cable to the iMac. USB-C without Thunderbolt does
  not work.
- **Tools:** `git`, `cargo` (the installer sets up rustup's stable toolchain if it is missing), PipeWire for audio
  (`pw-record`, `pactl`).
- **Omarchy 4.6 / PipeWire 1.6:** supported from this version on (tested with Omarchy 4.6.0, PipeWire 1.6.12). PipeWire
  1.6 changed what `pw-record` writes to a pipe, and older sender builds send white noise to the iMac. If you
  installed the sender before updating to Omarchy 4.6, run `git pull` and `linux/sender/install.sh install` again.
  The installer reports the PipeWire version and warns while an old build is still running.
- About 1 GB free for the build.

## Install
```sh
git clone https://github.com/nextuse-io/panelin5k.git && cd panelin5k
linux/sender/install.sh install --dry-run    # optional: shows every change, changes nothing
linux/sender/install.sh install
```
What it installs, all in your own directories except the firewall rule:

| Part | Where |
|---|---|
| `panelin5k-send` | `~/.local/bin` |
| User service (starts with the desktop) | `~/.config/systemd/user/panelin5k-sender.service` |
| "Panelin5K Sender" launcher entry and icon | `~/.local/share/applications`, `~/.local/share/icons` |
| Omarchy: bar widget and menu entry | `~/.config/omarchy/plugins/panelin5k.sender`, a block in `omarchy-menu.jsonc` |
| CachyOS: Noctalia plugin (bar widget, panel, `/p5k` in the launcher) | `~/.local/share/noctalia/plugins/panelin5k-sender`, `[widget.panelin5k]` in `~/.config/noctalia/config.toml` (backed up) |
| Firewall (only if `ufw` is installed; asks for `sudo`) | TCP 47803 in, on `thunderbolt0`/`thunderbolt1` only, so the iMac can copy files back |

`linux/sender/install.sh status` shows what is installed; `linux/sender/install.sh uninstall` removes all of it (your
pairing keys in `~/.config/panelin5k/` stay).

## First connection
1. Plug in the Thunderbolt cable. The kernel loads `thunderbolt_net`; `ip link | grep thunderbolt` shows the link.
2. The sender finds the iMac over mDNS and connects. The first time, the iMac shows a 6-digit code and a small
   terminal opens on your desktop: type the code.
3. A monitor `PANELIN5K` appears. Move windows or workspaces onto it as with any monitor. Sound goes to the iMac
   while streaming (`--audio sink`); your old output comes back when the sender stops.

## Daily use
| Where | What |
|---|---|
| Bar icon | Click: panel with Connect/Disconnect, sliders, numbers. Middle-click: pairing code. Scroll: iMac brightness |
| Omarchy menu, or `/p5k` in the Noctalia launcher | The same actions, plus "Start at login", "Forget paired iMacs…", the log |
| Terminal | `panelin5k-send ctl status`, `connect`, `disconnect`, `autoconnect on|off`, `input on|off`, `brightness V`, `peers`, `forget ID` |

**Drop folder:** `~/Desktop/Panelin5K Drop` on both sides; a file dropped in one is copied to the other
(`../file-exchange.md`).

**Several iMacs:** one sender per iMac, `systemctl --user enable --now panelin5k-sender@NAME` with options in
`~/.config/panelin5k/sender-NAME.env` (`linux/sender/README.md`).

## Problems
See `../troubleshooting.md`. Start the sender by hand with `panelin5k-send --debug` to see what it does, and
`panelin5k-send --list` to see which receivers are on the cable. Technical details: `linux/sender/README.md`.

## Other Linux desktops
Only Hyprland is supported. A sender for another compositor needs its own virtual-output and capture code; the wire
protocol stays the same. Start with `../other-hardware.md` and `../AGENT-PROMPT.md`.
