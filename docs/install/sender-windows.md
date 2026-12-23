# Sender on Windows (build it yourself)

Makes a Windows 11 PC send its desktop to the iMac: a new 5120×2880 monitor appears on the PC, and the iMac shows
it. The iMac must already run a Panelin5K receiver: Linux (`receiver-omarchy.md`, `receiver-cachyos.md`) or macOS
(`../macos-receiver.md`).

**Needs:** Windows 11, a Thunderbolt 3, 4 or USB4 port and a Thunderbolt cable to the iMac (USB-C without Thunderbolt
does not work), and Windows must give the PC an IP network over that cable (depends on the controller and its driver).
State and limits: [`windows/README.md`](../../windows/README.md).

## Get the app
- **Ready-made:** the installable official build from the author's website (see `COMMERCIAL-LICENSE.md`): 8-day trial,
  then a licence key. It brings the signed [Virtual Display Driver](https://github.com/VirtualDrivers/Virtual-Display-Driver)
  and needs no test mode. The setup program itself is not code-signed: Windows SmartScreen shows "Windows protected your
  PC" (choose "More info", then "Run anyway"). While it installs, Windows asks whether to trust the driver's publisher,
  SignPath Foundation; without that the virtual display is not installed.
- **Build it yourself:** [`windows/BUILDING.md`](../../windows/BUILDING.md): Rust, Visual Studio Build Tools, and for the
  driver the Windows Driver Kit. A coding agent can do it from that file.
- **Nothing else.** Do not install a ready-built free version from someone else or another site: the app sees your
  whole screen and can control keyboard and mouse, and a changed copy could record everything. Please do not pass on
  builds you made yourself.

**Sound** plays on the iMac and also on the PC's own output. The two volumes are independent: set the iMac's in the
Panelin5K panel, and turn the PC down or mute it if you only want the iMac.

## Install, upgrade, uninstall
Build the installer once ([`windows/BUILDING.md`](../../windows/BUILDING.md), "The installer": `windows\tools\build-setup.ps1`),
then run `Panelin5K-Setup.exe` and allow the administrator prompt. The window shows the licence, a tick box "Start Panelin5K
when I sign in", and Install. It installs the app and the display service into `C:\Program Files\Panelin5K`, adds the
Windows Firewall rule for the file exchange, the Start menu entry and the entry in Settings, Apps, Installed apps. If a step
fails, everything already done is undone and the window says which step.

- **Upgrade:** run a newer `Panelin5K-Setup.exe` over the old install. It stops the app, replaces the files, keeps your
  settings and the firewall rule, restarts the display service. (Panelin5K only tells you "Update available" in its panel
  and in Settings, with a link; it never downloads anything. Switch that check off in Settings.)
- **Uninstall:** Settings, Apps, Installed apps, Panelin5K, Uninstall (or `Panelin5K-Setup.exe /uninstall`). It removes
  exactly what the setup added, including the display driver and the firewall rule. **It keeps** your settings and pairing
  keys (`%LOCALAPPDATA%\Panelin5K`) and the `Panelin5K Drop` folder, and says so on the last page; tick "Also remove my
  settings" to delete the settings too.
- **Remove completely** (for example after a trial, or before a fresh start): in the setup window choose "Remove Panelin5K
  completely, including older versions", or run `Panelin5K-Setup.exe /cleanup`. It works with or without an installed
  version and first lists what it found: programs, the display service, drivers and left-over device entries, firewall
  rules, shortcuts, registry entries, your settings and pairing keys (tick "Keep my settings" to leave them), and the test
  certificate of a self-built driver. It leaves files in the `Panelin5K Drop` folder, a Virtual Display Driver you
  installed yourself, and in the official build the licence and trial data; deactivate a licence key first if you want to
  use it on another computer.
- **When you install** on a PC that has left-overs of an earlier version, the setup offers to remove them first.
- **Silent:** `Panelin5K-Setup.exe /S`, `Panelin5K-Setup.exe /uninstall /S` and `Panelin5K-Setup.exe /cleanup /S` (add
  `/NOAUTOSTART`; `/PURGE` for uninstall; `/KEEPSETTINGS` for cleanup). `/verify` lists what a cleanup would remove.

**The display driver.** A driver you built yourself is signed with your own certificate, and Windows loads that only in
test-signing mode (reboot, a "Test Mode" watermark, Secure Boot off). The setup never switches that on: it installs
everything else and tells you at the end that the driver was skipped. To use it, read `windows/BUILDING.md` ("The
driver"), switch test signing on yourself (`windows\driver\install-driver.ps1 -TestSigning`), and run the setup again.
The ready-made official build needs none of this.

## Without the installer
1. The app: `cargo build --release --locked` in `windows/`, then `windows\target\release\Panelin5K.exe`.
2. The virtual display driver, built with `windows\driver\build-driver.ps1` and installed with
   `windows\driver\install-driver.ps1 -TestSigning` (same warnings as above; read the script first).
3. A firewall rule for the file exchange: inbound TCP 47803 for `Panelin5K.exe`, all profiles, remote `fe80::/10`
   (the setup guide in the app shows the command).
4. Start `Panelin5K.exe` as administrator (without the display service).

## First run
The setup guide opens by itself the first time (and from Settings, "Open Setup Guide"). It checks the driver, the link,
the iMac, pairing and the firewall rule (the installer adds it), and shows what to do where something is missing. It only
reads your system; it never changes the firewall or installs a driver.

Start Panelin5K from the Start menu (an installed copy needs no administrator rights; a copy run from the build folder, without the display service, must be started as administrator). Open it from the tray icon, choose the iMac, type the 6-digit code the iMac
shows (first time only). The iMac appears as a 5K monitor right of your main screen. The flyout has switches for
sound, the iMac's keyboard and mouse, and file exchange (the `Panelin5K Drop` folder on your Desktop). Quit from the
flyout. The open-source app has no licence and no trial; its footer links to the project's Ko-fi page.

## When something does not work
The log is `%LOCALAPPDATA%\Panelin5K\Logs\panelin5k.log`. `windows\target\release\panelin5k-send.exe --adapters` shows
which network adapters it considers the link. If no receiver is found, check that the iMac's receiver is running and
that the cable gives both ends an IP address.
