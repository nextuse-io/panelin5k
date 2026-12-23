# windows/: the Windows sender

Makes a Windows 11 PC the **sender** for a Panelin5K iMac: the iMac becomes a 5120×2880 @ 60 Hz external display for
the PC, over a Thunderbolt 3/4 or USB4 cable. One tray app, `Panelin5K.exe`, plus a headless command-line sender,
`panelin5k-send.exe`. Both are written in Rust and speak the wire protocol in `../PROTOCOL.md`; the iMac runs the
Linux or macOS receiver.

This is the open-source edition (GPL-3.0-only): you build it yourself ([BUILDING.md](BUILDING.md)). It has no licence
key, no trial and no limits. The author also sells an installable official build with the same features:
see [COMMERCIAL-LICENSE.md](../COMMERCIAL-LICENSE.md). Install guide for self-builders:
[docs/install/sender-windows.md](../docs/install/sender-windows.md).

## What it does
- **Finds and pairs** the iMac on the Thunderbolt/USB4 network (mDNS, pairing code once, then a stored key; the key is
  kept with DPAPI). Connects automatically and reconnects after a lost link.
- **Virtual display:** an IddCx indirect display driver (`driver/`) gives the PC a 5120×2880 @ 60 Hz monitor for the
  length of a session. The desktop is extended onto it (or mirrored, `--mirror`).
- **Capture and encoding:** DXGI Desktop Duplication on the GPU that owns the screen (any vendor, no vendor SDK), an
  exact GPU tile diff, GPU BGRA to NV12 conversion, the mouse pointer drawn into the picture. Only changed tiles are
  sent, raw (no video codec). The frame loop is the one of the Linux sender (`linux/sender/src`), compiled from the
  same files.
- **Sound, volume, brightness:** system audio goes to the iMac and also keeps playing on the PC's own output. The two
  volumes are independent: the panel has sliders for the iMac's volume and brightness.
- **Input:** the iMac's keyboard and mouse can drive the PC (a switch in the app; off by default).
- **File exchange:** a drop folder (`Panelin5K Drop` on the Desktop) shared with the iMac, with notifications
  (`../docs/file-exchange.md`).
- **Setup guide and Settings:** the guide opens at the first start and from Settings; it checks Windows 11, the display
  driver, the display service, the Thunderbolt/USB4 link, the iMac, pairing, notifications, the file-exchange firewall
  rule and start with Windows, with a Fix button or the exact command where something is missing (it never changes
  the firewall or installs drivers itself). Settings holds start with Windows, auto-connect, sound, input, file
  exchange, paired receivers, and About (version, edition, licence, source, third-party notices).
- **The app:** tray icon with states, a flyout (WebView2, Windows 11 look) for receivers, pairing, display, input,
  sound, files and statistics, start with Windows, single instance, a log in `%LOCALAPPDATA%\Panelin5K\Logs`.

## State
Works on Windows 11 over Thunderbolt: pairing, the virtual 5K monitor, capture, the frame loop, audio, input and
files. Measured 2026-12-21/22 on a Dell Precision 5690 (Intel Arc iGPU) sending to an iMac19,1 with the Linux
receiver over a Thunderbolt cable: 5120×2880 at a steady 60 fps under full-screen video, end-to-end latency 23–24 ms
(receiver with immediate present, `../linux/receiver/README.md`), method: the sender's clock-synchronised e2e statistics.
Also tested against fake receivers. Installer: `Panelin5K-Setup.exe` (`setup/`, Rust) installs, upgrades and
removes everything (BUILDING.md, section 3); installed and removed on the Dell PC, 2026-12-22. Not implemented: microphone
and camera for the iMac in this open edition.

Things to know:
- Creating the virtual display needs administrator rights: the installed display service does it for the normal app; a copy
  without the service must be started as administrator.
- The driver you build yourself needs Windows **test signing** (BUILDING.md, "The driver"). The setup never turns it on:
  it installs a self-signed driver only when test signing is already on, and otherwise skips the driver and says why.
- The PC listens on TCP 47803 for file transfers; the installer adds the Windows Firewall rule (a self-builder adds it by hand): inbound, for the
  Thunderbolt/USB4 link, all profiles (that link shows up as an unidentified network in the Public profile), remote
  addresses link-local `fe80::/10`. Without the rule, files only flow from the PC to the iMac.
- `uiAccess`: without it (development builds) the iMac's input cannot reach windows of programs running as
  administrator, the lock screen and UAC prompts. `app/panelin5k.uiaccess.manifest` is for a signed build installed
  under Program Files.

## Layout
```
Cargo.toml, Cargo.lock    Rust workspace
core/                     crate panelin5k-windows (lib panelin5k_windows) and panelin5k-send.exe
  src/link.rs             handshake, pairing, DPAPI key store (port of linux/sender/src/link.rs)
  src/discover.rs         mDNS and the link adapter lookup (IP Helper)
  src/capture.rs, gpudiff.rs, gpunv12.rs, pointer.rs   capture, GPU tile diff and NV12, pointer
  src/vdisplay.rs, topology.rs                         the virtual display device, where it goes on the desktop
  src/vdd.rs, gpu.rs                                   the signed Virtual Display Driver as second backend, its GPU
  src/audio/, input.rs, files.rs                       sound, input injection, file exchange
  src/session.rs          one session, shared by the CLI and the engine
  src/engine/             the session engine: commands in, JSON events out, hooks and extensions
  tests/, examples/       integration tests against fake receivers, benchmarks
app/                      crate panelin5k-app (lib panelin5k_app) and Panelin5K.exe
  src/                    tray, flyout, command pipe, notifications; the builder API (see CLAUDE.md)
  ui/                     the flyout: one html and js file per section
driver/                   IddCx virtual display driver (MS-PL), build and install scripts
service/                  crate panelin5k-service and Panelin5KService.exe (the LocalSystem display service)
setup/                    crate panelin5k-setup: Panelin5K-Setup.exe, the installer (library with builder hooks + open setup)
tools/screenshot.ps1      takes a PNG of the screen (development)
tools/build-setup.ps1     builds the installer; tools/sign.ps1 signs programs and the setup
NOTICES.md                third-party crates
```
`planner`, `convert`, `pacer`, `latency` and `stream` are the Linux sender's files, included with `#[path]`, so
there is one copy of the planner rules and the YUV maths.

## Hardware agnostic
Any Windows 11 PC with Thunderbolt 3, 4 or USB4 and any CPU/GPU vendor. Link discovery does not depend on a vendor's
adapter name: Thunderbolt/USB4/host-to-host adapters first, then every other up, wired, non-virtual adapter; the
receiver's mDNS answer is the confirmation. Whether Windows gives your PC an IP network over the Thunderbolt cable
depends on the controller and its driver.

## Command-line sender
```powershell
panelin5k-send.exe --adapters                       # which adapters it would look at
panelin5k-send.exe --pair                           # find the iMac, pair, stream (elevated: it creates the virtual display)
panelin5k-send.exe --addr 192.168.1.20 --pair       # a receiver on a LAN (development)
panelin5k-send.exe --help
```
`Panelin5K.exe --cmd <command>` talks to the running app (for scripts), for example `Panelin5K.exe --cmd status`.
