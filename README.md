# Panelin5K — Panel Link 5K

**Give your old 27″ 5K iMac, the one that no longer gets new versions of macOS from Apple, a second life as an external 5120×2880 @ 60 Hz display for your Mac or Linux machine — over one Thunderbolt cable, with audio and brightness control, and without losing the computer inside it.**

The iMac stays a real computer: it can run Linux (at the moment Arch based e.g. Omarchy or CachyOS) or an older macOS and *still* act as your monitor. A small **sender** runs on the machine you work on, a **receiver** runs on the iMac, and they speak an open, documented protocol ([PROTOCOL.md](PROTOCOL.md)).

**Which iMacs.** Tested on the 2017 iMac (iMac18,3) with Omarchy and CachyOS and on the 2019 iMac (iMac19,1) with CachyOS and Omarchy; the macOS receiver is tested on both. Everything needed for other combinations of iMac and Linux distribution is in this repository (the 5K kernel patches, the per-model parts and the porting guides), so when you build from source, for example with a coding agent, you should be able to adapt it to your machine. The 2020 iMac (iMac20,1, iMac20,2) has Apple's T2 chip, which makes installing Linux more work (see [t2linux.org](https://t2linux.org)); once Linux runs, Panelin5K should be possible there too. Older 5K iMacs (2014, 2015) are untested but may also work after adapting the code. Details: [docs/other-hardware.md](docs/other-hardware.md).

> Landing page: [docs/index.html](docs/index.html) (GitHub Pages: *Settings → Pages → branch `main`, folder `/docs`*).

## What works

| Role | System | Status | Install guide |
|---|---|---|---|
| Sender | macOS 14+ (menu-bar app) | working; tested on a MacBook Pro (M4 Pro) and a Mac mini (M6) | [docs/install/sender-macos.md](docs/install/sender-macos.md) |
| Sender | Windows 11 (tray app and CLI; ready-made or build it yourself) | new: works over Thunderbolt to a Linux iMac receiver (5K60, end to end typically 25–28 ms); tested on one PC | [docs/install/sender-windows.md](docs/install/sender-windows.md) |
| Sender | Linux, Omarchy or CachyOS (Hyprland; bar widget, CLI) | working; tested on a Dell Prestige laptop (Omarchy) | [docs/install/sender-linux.md](docs/install/sender-linux.md) |
| Receiver | Linux on iMac18,3 (Omarchy, 5K kernel patches) | working; tested on a 2017 iMac | [docs/install/receiver-omarchy.md](docs/install/receiver-omarchy.md) |
| Receiver | Linux on iMac18,3 (CachyOS, 5K patches for kernel 7.3) | working; tested on a 2017 iMac | [docs/install/receiver-cachyos.md](docs/install/receiver-cachyos.md) (step by step; no one-command install yet) |
| Receiver | Linux on iMac19,1 (CachyOS, 5K patches for kernel 7.3) | working; tested on a 2019 iMac | [docs/install/receiver-cachyos.md](docs/install/receiver-cachyos.md) (step by step; no one-command install yet) |
| Receiver | Linux on iMac19,1 (Omarchy, 5K patches for kernel 7.3) | working; tested on a 2019 iMac (installer's steps run by hand) | [docs/install/receiver-omarchy.md](docs/install/receiver-omarchy.md) |
| Receiver | macOS 13 Ventura or later (Intel/Apple silicon) | working; tested on a 2017 iMac (iMac18,3) and a 2019 iMac (iMac19,1) | [docs/macos-receiver.md](docs/macos-receiver.md) |
| Receivers for other distros, other iMac models; senders for other systems | — | **wanted** — see [Extendability](#extendability) | [docs/AGENT-PROMPT.md](docs/AGENT-PROMPT.md), [docs/other-hardware.md](docs/other-hardware.md) |

**Keyboard and mouse:** with a Linux receiver, press Ctrl+Alt+Shift+Esc on the iMac (or use the bar-strip button) to control the sender with the iMac's keyboard and mouse; press it again to give them back. The mouse moves across all of the sender's screens. With the macOS receiver the same chord (Ctrl+Option+Shift+Esc) works; once it has the Accessibility permission, every shortcut (Cmd+Space, Cmd+Tab, …) goes to the sender while it has control, except Ctrl+Left and Ctrl+Right, which still switch the iMac's Spaces. macOS senders need the Accessibility permission (System Settings > Privacy & Security > Accessibility). The Windows sender needs the app to run elevated for the virtual display, and cannot reach elevated windows or the lock screen without uiAccess (`windows/README.md`). Linux senders (Hyprland) need no permission, but take the keymap from the first `kb_layout` and need the receiver's relative mouse mode.

**Several iMacs on one computer** (not yet tested with two real iMacs): the macOS sender lists every iMac it finds, and you can connect to more than one; each gets its own virtual display, its own arrangement and its own brightness and volume. On Linux, run one sender per iMac: `systemctl --user enable --now panelin5k-sender@NAME` (NAME matches the iMac's name, see `panelin5k-send --list`), or by hand `panelin5k-send --instance a --receiver NAME`. The iMacs share one cursor. Each stream needs up to about 10.6 Gbit/s when the whole picture changes (5120×2880 raw NV12 at 60 fps; a still desktop needs far less), so use one Thunderbolt port per iMac. The Linux bar widget shows only the default (non-instance) sender; use `PANELIN5K_INSTANCE=NAME panelin5k-send ctl status` for the others.

**Microphone and camera:** Panelin5K-free for Mac does not include them, because a virtual camera on macOS needs a paid Apple Developer account. The Linux version is not affected. The Windows sender does not have them yet.

**Known limitation: copy-protected video.** On a macOS sender, video that is protected by DRM (FairPlay/HDCP), such as the Apple TV app or Netflix, Disney+ and Prime Video in Safari, turns black once the iMac is connected. macOS hides protected video from screen capture and does not give a virtual display HDCP. Every capture-based display tool has the same limit, and Panelin5K will not try to get around it. Workarounds: play the video in a browser on the iMac itself (tv.apple.com works in Chrome or Firefox on Linux), disconnect the iMac while watching on the Mac, or use AirPlay. See [docs/troubleshooting.md](docs/troubleshooting.md).

Quality bar: 5120×2880 at 60 fps, end-to-end latency under 30 ms, pixel-exact text when the picture is static.

## How it works (short)
1. The receiver advertises `_panelin5k._tcp` over mDNS on the Thunderbolt network interface only.
2. Sender and receiver pair once (a pairing code, then a stored key). Each session is authenticated and encrypted.
3. The sender captures the screen and sends **raw NV12 tiles, only the ones that changed** (no video codec, so no encoder latency and crisp text), plus audio; brightness and volume travel both ways (on Windows the iMac's volume is set on its own, in the app).
4. The receiver assembles the tiles and presents them at the display's refresh rate.

Details: [PROTOCOL.md](PROTOCOL.md) (the wire contract), [CLAUDE.md](CLAUDE.md) (map of the code and the rules for changing it).

## Install

### Which path fits your machine
Find your machine with `cat /sys/class/dmi/id/product_name` (the iMac model) and `/etc/os-release` (the distro). A coding agent can follow the linked guide on its own; where a row says untested, build from source and check the result.

| Role | Machine and system | What to do | Tested |
|---|---|---|---|
| Sender | Mac, macOS 14 or newer | The signed app from the author, or build it: [macos/BUILDING.md](macos/BUILDING.md) | yes: MacBook Pro (M4 Pro), Mac mini |
| Sender | Linux with Hyprland: Omarchy or CachyOS (Noctalia) | `linux/sender/install.sh install`: [docs/install/sender-linux.md](docs/install/sender-linux.md) | yes: Omarchy laptop, CachyOS |
| Sender | Linux with Hyprland, other distro | The same installer; it skips the Omarchy and Noctalia parts | untested |
| Sender | Windows 11 with Thunderbolt 3/4 or USB4 | The ready-made app from the author, or build the app and the driver yourself: [docs/install/sender-windows.md](docs/install/sender-windows.md), [windows/BUILDING.md](windows/BUILDING.md) | yes: one USB4 laptop, over a cable to a Linux iMac |
| Sender | Linux without Hyprland | Not supported yet: [docs/other-hardware.md](docs/other-hardware.md) | – |
| Receiver | Any 27" 5K iMac on macOS 13 or newer | The app, role "Receiver": [docs/macos-receiver.md](docs/macos-receiver.md) | yes: iMac18,3, iMac19,1 |
| Receiver | iMac18,3 (2017) on Omarchy | `./install.sh`, one command: [docs/install/receiver-omarchy.md](docs/install/receiver-omarchy.md) | yes |
| Receiver | iMac19,1 (2019) on CachyOS | Step by step: [docs/install/receiver-cachyos.md](docs/install/receiver-cachyos.md) | yes |
| Receiver | iMac18,3 (2017) on CachyOS | The same step-by-step guide | yes: 5K, speakers, Linux and Mac sender (kernel 7.3.8) |
| Receiver | iMac19,1 on Omarchy (kernel 7.3) | `./install.sh`: [docs/install/receiver-omarchy.md](docs/install/receiver-omarchy.md) | the same steps by hand; the one command not yet |
| Receiver | Another model on Omarchy | Not supported yet: `./install.sh` stops. What differs per model: [docs/other-hardware.md](docs/other-hardware.md) | – |
| Receiver | Other iMac models (2014, 2015, 2020, iMac Pro) | Adapt from source: [docs/other-hardware.md](docs/other-hardware.md). The 2020 iMac has a T2 chip, so installing Linux takes more effort | untested |
| Receiver | Other Linux distributions | [docs/other-distros.md](docs/other-distros.md) | untested |

Install the receiver first, so the sender finds it when you plug in the cable.

### macOS sender
Get the signed app from the author's website, or build it yourself from this repository with Xcode: [macos/BUILDING.md](macos/BUILDING.md) (a coding agent can follow it). Grant **Screen Recording** when macOS asks. The panel has *Connect/Disconnect* and an *Auto-connect* tick box (on by default). Guide: [docs/install/sender-macos.md](docs/install/sender-macos.md).

### Windows sender
Get the ready-made app from the author's website, or build it yourself: [windows/BUILDING.md](windows/BUILDING.md) and [docs/install/sender-windows.md](docs/install/sender-windows.md) (Rust and the Visual Studio Build Tools; the virtual display driver needs the Windows Driver Kit and, for a self-built driver, Windows test-signing mode). The open-source app has no licence and no trial. One paid licence key covers up to 3 computers, Macs and Windows PCs mixed. Tested on one USB4 laptop with a Linux iMac receiver; not yet with the macOS receiver.

### Linux sender (Omarchy or CachyOS)
```sh
git clone https://github.com/nextuse-io/panelin5k.git && cd panelin5k
linux/sender/install.sh install     # builds with cargo (sets up rustup's stable toolchain if missing); installs binary, user service, bar widget, menu entry
linux/sender/install.sh status
linux/sender/install.sh uninstall
```
Clicking the bar widget opens the panel (connect/disconnect, auto-connect, brightness, volume). CLI: `panelin5k-send ctl status|connect|disconnect|autoconnect on|off|toggle`. Everything is removable; `sudo` is asked only for the one firewall rule. Full guide: [docs/install/sender-linux.md](docs/install/sender-linux.md).

### Linux receiver (the iMac, Omarchy)
```sh
git clone https://github.com/nextuse-io/panelin5k.git && cd panelin5k
./install.sh                        # preflight, 5K kernel/iGPU modules, receiver, desktop integration, firewall
```
The 5K panel needs patched `amdgpu` modules built **on your machine** (GPL-2.0 patches ship as source; compiled kernel modules are never distributed). Read [docs/install/receiver-omarchy.md](docs/install/receiver-omarchy.md) and [docs/KERNEL-SUPPORT.md](docs/KERNEL-SUPPORT.md) first. CachyOS: [docs/install/receiver-cachyos.md](docs/install/receiver-cachyos.md). Other distros: [docs/other-distros.md](docs/other-distros.md). Other iMac models: [docs/other-hardware.md](docs/other-hardware.md).

### macOS receiver
The same app as the sender (build it universal for an Intel iMac); choose "Receiver" in the setup guide. See [docs/macos-receiver.md](docs/macos-receiver.md).

## Troubleshooting
See [docs/troubleshooting.md](docs/troubleshooting.md). Quick checks: use a Thunderbolt cable (not plain USB-C); the Thunderbolt Bridge / `thunderbolt0` network interface must be up on both sides; both sides should run the same Panelin5K version.

## Extendability
Panelin5K is built so that **new senders and receivers can be added without touching the others**: everything meets at the wire protocol, which comes with golden test vectors and mock peers.

To have an AI coding agent build, say, a receiver for another distro or a sender for another system, point it at this repository and give it the prompt in **[docs/AGENT-PROMPT.md](docs/AGENT-PROMPT.md)**. It tells the agent which documents to read, what to implement, and how to prove it works (`python3 protocol/gen_vectors.py --check`, the mock sender and mock receiver). Humans can follow the same path; see [CONTRIBUTING.md](CONTRIBUTING.md).

Starting points: [PROTOCOL.md](PROTOCOL.md), `protocol/c/panelin5k_proto.h`, `protocol/vectors/`, `linux/tools/mock-sender`, `macos/tools/mock-receiver`, [docs/other-distros.md](docs/other-distros.md), [docs/other-hardware.md](docs/other-hardware.md) (other iMac models, sender hardware), [docs/KERNEL-UPDATE.md](docs/KERNEL-UPDATE.md) (new kernels).

## Repository layout
```
macos/{sender,receiver,app}       macOS sender, macOS receiver, the app (both roles); macos/tools/mock-receiver
linux/{protocol,receiver,control,tray,files,sender}   Rust crates (receiver, control app, tray icon, file exchange, sender)
linux/tools                       mock sender, kernel-support check, installer tests, release script
linux/hardware/imac-5k            shared by the 27" 5K iMacs: 5K amdgpu patches (GPL-2.0, source only), CS8409 audio
linux/hardware/imac18-3           iMac18,3 only: Intel iGPU and full-range brightness
linux/distro/{omarchy,cachyos}    installer glue, bootloader, desktop integration, update hooks
linux/packaging/arch              PKGBUILD
windows/{core,app,service,setup,driver}   Windows sender (Rust; virtual display driver in C++)
protocol/                         C header, golden-vector generator and vectors
docs/                             user guides, porting and kernel guides, specs, landing page
```
For developers and coding agents: [CLAUDE.md](CLAUDE.md), [linux/CLAUDE.md](linux/CLAUDE.md), [macos/CLAUDE.md](macos/CLAUDE.md), [windows/CLAUDE.md](windows/CLAUDE.md), [CONTRIBUTING.md](CONTRIBUTING.md).

## Support the project
Panelin5K is free and open source. If it saved you a monitor and you want to say thanks: [Ko-fi](https://ko-fi.com/nextuse) (also linked in the apps and menus). Thank you!

## Licence and trademarks
Panelin5K is **free and open source** under the [GNU General Public License v3.0](LICENSE) (`GPL-3.0-only`):

- **Use it freely**, privately, at work, in a company or a school. You may study, change, fork and share it.
- **Keep it open**: if you distribute it or a changed version, you must pass on the source under the same GPL-3.0 and keep the copyright notices. Nobody may take this code, close it and sell it as a closed product.
- **The official apps** (the paid edition with licence key; on the Mac with microphone and camera too) are built from this code plus proprietary parts and is distributed by the author under a separate end user licence agreement. One licence key covers up to 3 computers, Macs and Windows PCs mixed. That agreement forbids redistributing the official binary and licence keys; it does not limit your rights to the source code here. See [COMMERCIAL-LICENSE.md](COMMERCIAL-LICENSE.md).
- **Name and logo**: the licence does not give you the right to use the name Panelin5K or its logo for a fork. Call your fork something else.
- **Build it yourself; do not share builds** (a request, not a licence term): Panelin5K sees your whole screen and can control keyboard and mouse. Only run a build you made yourself from this repository, or the author's own app. Never install a ready-built free version from someone else or another site: a changed copy could record everything you see and type. Please do not pass on apps you built; let others build their own.

Some parts are other people's work and keep their own licences: the 5K kernel patches in `linux/hardware/imac-5k/5k/patches/` are GPL-2.0-only like the kernel they modify (they ship as source only and are built on the user's machine), and files marked `SPDX-License-Identifier: MIT` come from, or build on, MIT-licensed projects. All third-party code is listed in [THIRD_PARTY_NOTICES.md](THIRD_PARTY_NOTICES.md).

Apple, Mac, iMac, macOS and Retina are trademarks of Apple Inc., and Thunderbolt is a trademark of Intel Corporation. Panelin5K is an independent project, not affiliated with or endorsed by Apple, Intel, the Omarchy project or any display-sharing product.
