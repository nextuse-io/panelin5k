# windows/: the Windows sender

A Windows 11 sender for Panelin5K: a virtual 5K monitor (IddCx driver), DXGI capture, the shared frame loop, audio,
input and file exchange, in one tray app. What it is and its state: `README.md`; how to build: `BUILDING.md`. The wire
contract is `../PROTOCOL.md`.

## Layout
| Path | Contents |
|---|---|
| `core/` | crate `panelin5k-windows` (lib `panelin5k_windows`): link, discovery, capture, GPU diff and NV12, virtual display, audio, input, files, `session`, `engine`; bin `panelin5k-send` |
| `app/` | crate `panelin5k-app` (lib `panelin5k_app`, bin `Panelin5K`): tray, flyout (tao + wry/WebView2), command pipe, notifications, the builder API; UI in `ui/` |
| `service/` | crate `panelin5k-service` (lib `panelin5k_service`, bin `Panelin5KService`): the LocalSystem service that creates and removes the virtual display for the unelevated app, over a named pipe (`core/src/vdproto.rs` has the protocol) |
| `setup/` | crate `panelin5k-setup` (lib `panelin5k_setup`, bin `Panelin5K-Setup`): our own installer (no WiX/MSI): steps, install manifest, rollback, firewall (COM), shortcut, driver check; `ui/setup.html` is its window |
| `driver/` | IddCx indirect display driver (C++, MS-PL), `build-driver.ps1`, `install-driver.ps1`, `collect-crash.ps1` |
| `tools/` | `screenshot.ps1`, `build-setup.ps1` (payload + setup), `sign.ps1` (signtool, certificate from the store or a PFX by environment variables) |

`planner`, `convert`, `pacer`, `latency` and `stream` are compiled from `../linux/sender/src/` with `#[path]`: change
them there, for both senders, and run the Linux tests too. The core also uses the crates `../linux/protocol` and
`../linux/files`.

## Build and test (on Windows)
```powershell
cd windows
cargo test --release --locked
cargo build --release --locked      # target\release\Panelin5K.exe and panelin5k-send.exe
```
The code does not build on Linux. If the checkout is on Linux and you have a Windows PC, copy the tree there and run
the same commands; tests that need the real desktop are marked live and run only with their environment variable set.
Tests that need no hardware run against fake receivers (`core/tests/engine_flow.rs`, `files_flow.rs`, `loopback.rs`).
The protocol golden vectors are checked by the shared `linux/protocol` crate (`cargo test` in `linux/protocol`).

## Display drivers
The service creates the display with our own driver (`driver/`) when Windows loads it, otherwise with the signed
[Virtual Display Driver](https://github.com/VirtualDrivers/Virtual-Display-Driver) (MIT) if it is installed
(`core/src/vdd.rs`; the setup carries it when built with `build-setup.ps1 -VddDir`). A user's own VDD settings are never
overwritten or removed. VDD has a control pipe open to every account on the PC while its device is enabled; do not rely
on the display's settings staying as set.

## Measuring latency
`P5K_CAP_TIMING=1` prints where capture time goes, once a second. `P5K_FRAME_LOG=<file>` writes one CSV line per shown
frame with every stage (`linux/sender/src/stream.rs`). Runs of the same build differ by about 2 ms at p95: compare
several alternating runs, not one of each.

## Rules
- **Hardware agnostic:** no vendor SDK. Capture is DXGI Desktop Duplication on the adapter that owns the output.
- **Sender rules** (`../CLAUDE.md`): the receiver sets the display size; apply nothing out of `seq` order; 60 fps under
  full motion, pixel-exact when static. Measure, don't guess; say which PC, GPU, commit and method.
- **Engine:** one worker thread; commands in (`Engine::command`, `command_str`), JSON events out through the `Sink`.
  Features plug in through `Hooks` (`may_start_session` gate, per-session `SessionHook`s) and `Extension`s (extra
  commands, events and URLs). The engine does not know what an extension does.
- **UI:** one html and one js file per section under `app/ui/sections/`, ordered in `app/src/ui.rs`. Engine events are
  the only data source (`P5K.onEvent`). Windows 11 look, light and dark.
- **Elevation:** creating the virtual display (`SwDeviceCreate`) needs administrator rights. The app does not have them: it asks `Panelin5KService.exe` (installed with `Panelin5KService.exe install` from an administrator shell, or by the installer) over the pipe `\\.\pipe\Panelin5KService`, and only without the service creates the display in its own process (which then needs an elevated start). The service accepts no paths or commands, only the validated numbers of `vdproto::CreateArgs`; the display belongs to the connection and goes when the connection ends. Keep it that way.
- **Display choices:** position and resolution (scale) belong to Windows (Settings > Display), which remembers them per iMac through the display's instance id; the flyout only opens that page. The `resolution WxH` and `position` commands (pipe, scripts) apply once and save nothing (`core/src/dpi.rs`, `display.rs`, `topology/position.rs`). Capture survives a move (`ACCESS_LOST`): it lets go of the lost duplication before making the next one; a new one made while the old one is alive is lost again at once, endlessly (frozen picture, no pointer).
- **Driver:** every file under `driver/idd` is MS-PL (it derives from Microsoft's sample); keep the notice. The rest is
  GPL-3.0-only; every source file has an `SPDX-License-Identifier` header.
- **Never commit** binaries (`.exe`, `.dll`, `.sys`, `.cat`, `.msi`), certificates or keys. Third-party crates need
  a permissive licence (no GPL, no LGPL) and an entry in `NOTICES.md`.

## The installer
`Panelin5K-Setup.exe` carries its files (`build.rs`: `P5K_PAYLOAD_DIR`) and runs a list of `plan::Step`s in order: stop, files,
driver, service, firewall, shortcut, autostart, [an edition's steps], Apps & features. Each returns the `Change`s it made;
they are saved in `%ProgramFiles%\Panelin5K\install.json` after every step, a failure undoes the finished steps in reverse
(only what an older install did not already have), and uninstall replays the manifest in reverse. Rules: never turn on test
signing or touch boot settings (the driver step skips a driver Windows would not load and says why); every change must be
recorded and removable; keep the firewall check in `core/src/checks.rs` and `firewall.rs` in step (a unit test ties them).
Another edition builds its own setup from the library: `panelin5k_setup::Setup::builder(payload)` with `.payload(..)`,
`.extra_step(..)`, `.stop_service(..)`, `.licence(..)`, `.edition(..)`, `.publisher(..)`, `.version(..)`, `.kept(..)`, then `.run()`.

**Complete removal** (`setup/src/cleanup.rs`, `/cleanup`) finds things by the names Panelin5K uses, not by the manifest.
Whenever a version adds something new to a PC (a file outside the install folder, a registry key, a device, a task), add it
to `cleanup::scan` too; an edition's registry keys go in through `SetupBuilder::leftover_key`. It must never delete the
user's files, a driver the user installed, or an edition's licence data.

## Editions and hooks
`panelin5k_app::App::builder()` returns an `AppBuilder`; `Panelin5K.exe` of this repository is just
`App::builder().run()` (the open-source edition: the footer shows the support link, there is no gate and no extra
window). Another edition is built from the same crates through these neutral hooks:

| Method | What it does |
|---|---|
| `asks_for_donation(bool)`, `support_url(..)` | the footer's support link (default: shown, the project's Ko-fi page) |
| `configure_engine(\|cfg\| ..)` | changes `EngineConfig` before the engine starts: `cfg.hooks.may_start_session` (gate before every new session), `cfg.extensions`, `cfg.hooks.session` |
| `companion(CompanionSpec)` | a second window next to the flyout, fed with every engine event |
| `edition_name(..)`, `extra_notices(&'static str)` | what About calls this build, and more third-party notices shown below the open edition's |
| `assets(fn)` | extra pages for that window, served before the flyout's own |
| `banner(Section)` | an extra section at the top of the flyout (empty here) |
| `update_url(..)` | where the daily update check asks (empty: off; the open build asks the project's GitHub releases) |
| `slot(Section)` | fills a reserved, empty built-in section of the flyout (such as `mic_camera`) with an edition's own html and js |

Code that is not in this repository must be reached through these hooks, never named here: do not add references to it,
and do not add a feature flag for it. Add a neutral hook instead.
