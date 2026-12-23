# Building the Windows sender from source

Plain Cargo for the app, plain scripts for the driver. A coding agent can follow these steps as written. (The author's
installable official build is the convenient alternative: see `../COMMERCIAL-LICENSE.md`.)

## What you need
- **Windows 11** (x64; the driver script also builds arm64).
- **Rust, MSVC toolchain:** `winget install Rustlang.Rustup`
- **Visual Studio 2022 Build Tools with the C++ workload** (the linker):
  `winget install Microsoft.VisualStudio.2022.BuildTools --override "--passive --wait --norestart --add Microsoft.VisualStudio.Workload.VCTools --includeRecommended"`
- **Git** to get the sources (the Linux crates `linux/protocol`, `linux/files` and `linux/sender/src/*` are used from
  the same checkout, so build inside a full clone).
- **WebView2 runtime** (part of Windows 11) for the app's window.
- **Windows Driver Kit (WDK)** and a matching Windows SDK, only for the virtual display driver: [Download the WDK](https://learn.microsoft.com/windows-hardware/drivers/download-the-wdk).

## 1. The app and the command-line sender
```powershell
cd windows
cargo test --locked                  # unit and integration tests (fake receivers; no iMac needed)
cargo build --release --locked
.\target\release\Panelin5K.exe       # the tray app
.\target\release\panelin5k-send.exe --help
```
`Panelin5K.exe` is a tray app without a console window; `Panelin5K.exe --version` returns at once and
`Panelin5K.exe --cmd status` prints the running app's state. Its log is `%LOCALAPPDATA%\Panelin5K\Logs\panelin5k.log`.
Some tests need the interactive desktop (`audio_live`, `input_live`) and are skipped unless you set the variable named
in the test file.

## 2. The driver
The virtual display is an indirect display driver (IddCx, UMDF 2). It derives from Microsoft's IddSampleDriver and
stays under the MS-PL (`driver/idd/NOTICE-MS-PL.txt`).
```powershell
cd windows\driver
.\build-driver.ps1 -Test             # builds driver\out\x64\Panelin5KIdd\ and runs the EDID unit test
```
**Installing a driver you built yourself needs test signing.** Windows loads only signed drivers; a self-built package
can be signed only with a certificate you made yourself, and Windows trusts that only in *test-signing mode*:
```powershell
# elevated PowerShell. This CHANGES SYSTEM SECURITY SETTINGS: it adds a self-made certificate to the trusted
# root and publisher stores. With -TestSigning it also runs `bcdedit /set testsigning on`: reboot afterwards,
# a "Test Mode" watermark shows on the desktop, and Secure Boot must be off.
.\install-driver.ps1 -TestSigning
.\install-driver.ps1 -Remove         # removes the package again (turn test signing off with: bcdedit /set testsigning off)
```
Read `install-driver.ps1` before you run it. Only do this on a PC you are willing to put in test mode. The official
build uses the signed Virtual Display Driver (below), which needs none of this.

## 3. The installer (`Panelin5K-Setup.exe`)
One program, written in Rust (`setup/`), that installs, upgrades and removes everything: the app, the display service, the
command-line sender, the driver package, the firewall rule, the Start menu entry and start at sign-in. No WiX, no MSI.
```powershell
.\driver\build-driver.ps1                    # once: the driver package (optional; without it the setup installs no driver)
.\tools\build-setup.ps1                      # release build + payload + setup  ->  target\release\Panelin5K-Setup.exe
.\tools\build-setup.ps1 -Version 0.2.0       # the product version (setup, app, update check)
.\tools\build-setup.ps1 -DriverDir D:\pkg    # a driver package from somewhere else (Panelin5KIdd.inf, .dll, .cat)
```
**How the files get inside:** `setup/build.rs` reads the folder named by `P5K_PAYLOAD_DIR` (the script collects
`target\setup-payload`: `Panelin5K.exe`, `Panelin5KService.exe`, `panelin5k-send.exe` and `driver\*`) and embeds every file
with `include_bytes!`. Without the variable the setup is built empty (so `cargo test` works) and refuses to install.
An edition adds files and steps through `panelin5k_setup::Setup::builder` (see `CLAUDE.md`).

**What it does** (every step is logged to `%ProgramData%\Panelin5K\Setup\install.log` and recorded in
`%ProgramFiles%\Panelin5K\install.json`, so uninstall removes exactly that; a failing step undoes the earlier ones):
stop Panelin5K and the service; copy to `%ProgramFiles%\Panelin5K`; add the driver with `pnputil` (see below); register and
start `Panelin5KService` (LocalSystem, automatic, restart on failure); add the firewall rule through the `INetFwPolicy2`
COM API (per program path, inbound TCP 47803, remote `fe80::/10` and `169.254.0.0/16`, all profiles, and remove Windows' own
Block rules for that exe); Start menu shortcut with `System.AppUserModel.ID = Panelin5K.Sender`; the sign-in entry
(`HKCU\...\Run\Panelin5K`, the value the app's own Settings switch changes); the Apps & features entry. An upgrade (a
newer setup over an older install) replaces the files, keeps settings and the firewall rule and restarts the service;
an older setup refuses to replace a newer install. Uninstall keeps `%LOCALAPPDATA%\Panelin5K` (settings, pairing keys)
and the Drop folder unless you tick "Also remove my settings" (`/PURGE`).

Run it by double-clicking (it asks for administrator rights), or silently: `Panelin5K-Setup.exe /S [/NOAUTOSTART]`,
`Panelin5K-Setup.exe /uninstall /S [/PURGE]`. `Panelin5K-Setup.exe /verify` prints what the app's setup guide will find.
Exit codes: 0 done, 1 failed and rolled back, 2 wrong arguments, 3 a newer version is installed, 4 no payload, 5 not elevated.

**The driver and test signing.** The setup looks at who signed the driver's catalog. Signed through Microsoft (attestation or
WHQL): installed with `pnputil /add-driver ... /install`. Signed by a certificate you made yourself, as `install-driver.ps1`
does: Windows loads that only in test-signing mode, a boot setting that shows a "Test Mode" watermark. The setup never turns
it on (and never touches the certificate stores): it skips the driver, installs everything else, and the last page says why.
Turn test signing on yourself if you want it (section 2), then run the setup again; with test signing on, it installs a
self-signed driver. Unsigned packages are skipped.

**Signing the programs and the setup** (`tools/sign.ps1`, signtool with a timestamp; no certificate is in the repository):
```powershell
$env:P5K_SIGN_THUMBPRINT = '<thumbprint of a code-signing certificate in Cert:\CurrentUser\My>'   # or
$env:P5K_SIGN_PFX = 'C:\keys\code.pfx'; $env:P5K_SIGN_PFX_PASSWORD = '...'
$env:P5K_SIGN_TIMESTAMP = 'http://timestamp.digicert.com'                                          # default
.\tools\build-setup.ps1 -Version 0.2.0 -Sign   # signs the three programs, builds the setup with them, signs the setup
.\tools\sign.ps1 -Path some.exe, other.dll     # any files
```
Signing is needed for the uiAccess manifest (input into elevated windows, `app/panelin5k.uiaccess.manifest`) and for
SmartScreen to trust the setup; a self-built, unsigned setup works but Windows warns.

The app checks once a day whether a newer release exists (the GitHub releases API of the project; set `P5K_UPDATE_URL` when
building to ask somewhere else, or `AppBuilder::update_url`). It only shows "Update available" with a link; it can be
switched off in Settings. `P5K_VERSION` sets the version the app compares with.

## 4. Run
1. On the iMac, run the receiver (`../docs/install/receiver-omarchy.md` or `../docs/macos-receiver.md`), and connect it
   to the PC with a Thunderbolt 3/4 or USB4 cable. Check that Windows shows an IP network on that link.
2. Allow inbound TCP 47803 for the app in the Windows Firewall. The installer (section 3) does this; if you run the app from
   the build folder instead, run this in an elevated PowerShell once (the app only reads the firewall and shows this
   command in its setup guide, it never changes it):
   ```powershell
   New-NetFirewallRule -DisplayName 'Panelin5K files' -Direction Inbound -Action Allow -Protocol TCP -LocalPort 47803 -Program '<path>\Panelin5K.exe' -Profile Any -RemoteAddress 'fe80::/10','169.254.0.0/16'
   ```
3. Start `Panelin5K.exe` (installed by the setup, the display service creates the virtual display for it; when you run the
   build folder's copy without the service, start it **as administrator** instead). Click the tray icon, pick the iMac,
   enter the 6-digit pairing code the iMac shows the first time. The iMac appears as a 5K monitor to the right of
   your main screen.

## Agents
`CLAUDE.md` in this directory has the map of the code and the rules for changing it.

## The second display driver (no test mode)

Where the Panelin5K driver cannot load (it needs test signing), the setup can carry the signed
[Virtual Display Driver](https://github.com/VirtualDrivers/Virtual-Display-Driver) instead: unpack its x64 "Driver Only"
release, put its `LICENSE` next to the files and run `tools\build-setup.ps1 -VddDir <folder>` (tried with release 26.12.3).
The setup installs it only when our driver is not installed, never adds a certificate (Windows asks to trust the publisher,
so a silent setup leaves it out on a new PC) and never touches a copy that was already there.
Testing: the registry value `HKLM\SOFTWARE\Panelin5K`, `DisplayBackend` = `own` or `vdd` forces one driver.

This driver renders on one GPU, named in its settings. Panelin5K picks it at every session start (`core/src/gpu.rs`): the
integrated GPU of a hybrid laptop, else the GPU Windows started on, else the only one. The string value `VddGpu` in
`HKLM\SOFTWARE\Panelin5K` overrides it: the GPU's name as Windows shows it, or a part of it, or `default` for the driver's own
choice (the GPU with the most memory). The choice and the GPUs present are written to the display service's log.
Uninstalling removes only the device the setup made; if another device of this driver exists or its `VDDPATH` was changed,
the driver package and its registry key stay.
A session writes only to the setup's own folder (`%ProgramData%\Panelin5K\vdd`): when `VDDPATH` names another one, it ends
with an error instead of changing the settings there.

Note that this driver's control pipe (`MTTVirtualDisplayPipe`) is open to every user while its device is enabled, which
Panelin5K keeps to the time of a session.
