# Receiver on Omarchy (iMac18,3, iMac19,1)

Turns an iMac18,3 (27" 5K, 2017) or iMac19,1 (2019) running Omarchy into a 5K60 display for a Mac over a Thunderbolt 3 cable.

## Before you start
- iMac18,3 or iMac19,1 with a current **Omarchy** install (Limine boot, UKI). Kernel series (see `docs/KERNEL-SUPPORT.md`): iMac18,3 **7.1, 7.2 or 7.3**, iMac19,1 **7.3**.
- **iMac19,1:** the default modules are `5k,audio,thunderbolt`. `igpu` is built for the iMac18,3 only, and `boot` has not been run on a 19,1. The steps were tested by hand on a 19,1; the one command has not been run on one end to end.
- About 10 GB free in `$HOME` (the 5K build downloads the kernel source), network access, `sudo`.
- **Make a Limine snapshot first** (or boot-entry test copy). The boot-related modules change `/boot` and the kernel command line; a snapshot is your way back.
- A Thunderbolt 3 cable, and the Mac with Panelin5K installed.

## One command
```
git clone https://github.com/nextuse-io/panelin5k.git && cd panelin5k
./install.sh                 # same as: ./install.sh install
```
`install.sh` runs `panelin5k-setup`. It first runs the **preflight** for the stages you asked for and stops if anything is red; nothing is changed before that passes. An unsupported kernel series or a full disk only blocks the `system` stage (with the `5k` module). Useful options: `--dry-run` (print everything, change nothing), `--yes` (no questions), `--modules boot,5k,...` (pick system modules).

You can also run one stage at a time: `./install.sh install system`, `install receiver`, `install integration`, `install firewall`, `install hooks`.

### Or with one `curl` (once the repo is public and the first release is out)
```
curl -fsSL https://raw.githubusercontent.com/nextuse-io/panelin5k/main/install.sh | bash
# options go after -s --:   ... | bash -s -- install --dry-run
```
This only downloads `install.sh`, which clones the repo to `~/.local/share/panelin5k/src` (needs `git`) and runs the same `panelin5k-setup`. Questions and `sudo` still use your terminal. If you want to read what you run first, download `install.sh`, read it, and run it yourself. Until the first release, `install.sh` stops with "no Panelin5K release yet" (it installs only a pinned release), so use `git clone`.

## What each stage does
| Stage | What | Reboot after |
|---|---|---|
| preflight | iMac18,3 or iMac19,1, Arch/Omarchy, build tools, network; for `system` also Limine, and for the `5k` module the kernel series and disk space. The receiver needs a `cargo` that runs: the system's, or a Rust already installed with `mise` | – |
| system | modules, in order: **boot** (clean up Limine/ESP, keep it clean), **5k** (patched `amdgpu`, one 5120×2880 output; builds against your exact kernel, 20 to 40 min the first time), **igpu** ("macOS mode": Intel HD 630 visible, full-range brightness), **audio** (CS8409 speaker/mic driver via DKMS), **thunderbolt** (`thunderbolt_net` at boot, and a udev rule that sets MTU 60000 on every `thunderbolt*` interface) | **yes, once** |
| receiver | builds `panelin5k-receiver`, `panelin5k-ctl` and the control app from source (locked dependencies), installs to `~/.local/bin` | – |
| integration | systemd user service (autostart), Omarchy menu entry, bar plugin, window rule (workspace 9, silent, immediate present: see `linux/receiver/README.md`), control app launcher | – |
| firewall | if `ufw` is active: TCP 47800–47803 (47803 is the file-exchange port) and UDP 5353, **only on `thunderbolt0`/`thunderbolt1`** | – |
| hooks | pacman hook for kernel updates, background rebuild unit, login check (see `docs/updates.md`) | – |

Every system module shows what it will change and asks first (unless `--yes`). Before the first system change the installer takes a snapper snapshot of `/`, where a `root` config exists (`--no-snapshot` skips it; a failed snapshot stops the run). The state is recorded in `/var/lib/panelin5k/state.json`.

## Update an existing install
```
git pull && ./install.sh update          # add --dry-run to see it first
```
Rebuilds the receiver (and the tray icon, if installed), rewrites the service, menu, plugin and window rule, checks the firewall rules, applies the `thunderbolt` module if something of it is missing, and refreshes the update hooks if you have them. Kernel modules and the boot setup are not touched, so it also works on a kernel series the 5K patch is not verified for. Replaced binaries and the old window rule are kept in `~/.local/share/panelin5k/backup/` (one generation; `remove` deletes them). Hyprland is reloaded when the window rule changed, and a running receiver is restarted (after asking) when its binaries or service changed.

## After the reboot
```
panelin5k-setup verify        # green/red summary; exit code 1 if anything is red
```
Then plug in the cable, open Panelin5K on the Mac, pick the iMac and compare the pairing code. See `docs/install/sender-macos.md` for the Mac side.

## Status, repair, remove
- `panelin5k-setup status`: what was applied, plus the live state of every module.
- `panelin5k-setup update`: see above.
- `panelin5k-setup repair`: re-applies the recorded modules for the newest installed kernel (idempotent).
- `panelin5k-setup remove receiver|integration|firewall|hooks|boot|5k|igpu|audio|thunderbolt|all`: undoes a stage or module. Removing `5k` or `igpu` rebuilds the boot image; reboot afterwards.

## File exchange
While a session with the Mac is up, a drop folder on each side is mirrored
one way at a time: a file dropped in it is copied to the peer's folder —
like handing over a USB stick (see `docs/file-exchange.md`). The folder is
`~/Desktop/Panelin5K Drop` (auto-created) on both sides; deleting on one
side never deletes on the other.

- On by default. `panelin5k-ctl files off` disables it for the connected
  sender and is remembered per sender. The same switch, and **Open the drop
  folder**, are in the Omarchy bar panel and menu, in Panelin5K Control and in
  the tray icon menu. `panelin5k-ctl files open` opens the folder from a terminal.
  **Folder…** (panel, menu, control app, tray) or `panelin5k-ctl files folder PATH`
  moves the drop folder; it applies at once and is remembered.
- Clicking the receiver's bar icon opens its panel; **Receiving: on/off** is a
  button in it (a click no longer switches receiving).
- Options: `--no-files` (off entirely), `--files-root DIR` (another folder),
  `--files-port P` (the fixed protocol port is 47803; only touch this for
  tests or a second receiver on the same machine).
- Files arrive whole (written as `.panelin5k-partial-…` and renamed at the
  end). Two files with the same name that are not related keep **both**
  copies: one is renamed `name (from <computer>).ext`. An edit of a file
  that came over the link replaces the copy instead of duplicating.
- File exchange runs while a session is up. Dropping files without a
  picture session works too: the sender can open a files-only session.

## Install as a package instead
`linux/packaging/arch/PKGBUILD` builds `panelin5k-receiver` (daemon, control app, ctl, integration files, update hook). Install it with `makepkg -si`, then run `panelin5k-setup install system integration firewall` for the parts that depend on your machine.

## Install a release binary instead of building
```
panelin5k-setup install receiver --binary https://<release url>/panelin5k-receiver-<version>-x86_64.tar.gz
```
Panelin5K releases are source releases: a git tag whose commit hash is pinned in `install.sh`, built on your machine. No prebuilt binaries are published. This path is for a tarball you got from someone you trust: the installer downloads it, its `.sha256` and its `.sha256.asc`, checks the SHA-256, then checks the GPG signature against the signer's public key (`--pubkey FILE`). A missing or wrong signature or checksum is a refusal; `--allow-unsigned` exists for testing only. Release tarballs contain binaries and distro-neutral files only, never kernel modules (the 5K module is always built on your machine). Maintainers build them with `linux/tools/release.sh VERSION` (set `PANELIN5K_SIGN_KEY` to sign).
