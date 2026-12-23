# Receiver on CachyOS (iMac19,1 or iMac18,3)

Turns a 27" 5K iMac running stock CachyOS (Hyprland, Limine) into a 5K60 display for a Mac or a Linux laptop over a
Thunderbolt cable.

**There is no one-command install for CachyOS yet**: `install.sh` and `panelin5k-setup` are for Omarchy. The pieces
below are the same ones that installer uses, run by hand, in order. Each step says how to undo it.

Tested on an iMac19,1 with `linux-cachyos` 7.3 (clang + ThinLTO), Limine and Hyprland: 5K (one stitched
5120×2880 output), speakers, receiver, Hyprland window rule. Not tested yet: headset and microphone, a full session
with a Mac on this machine, a real kernel update through the hook.

Tested on an iMac18,3 with `linux-cachyos` 7.3.8-1: 5K, speakers, receiver, Hyprland window rule, sessions with a
Linux sender (picture, sound, Drop folder) and with a Mac sender (picture, sound). Not tested yet: headset and
microphone, a real kernel update through the hook, running `linux-cachyos-lts` with the speaker driver.

## Before you start
- Stock **CachyOS** with **Limine** (the 5K step refuses without `/etc/default/limine`) and a `linux-cachyos*` kernel of
  a supported series (`../KERNEL-SUPPORT.md`; check yours with `linux/tools/check-kernel-support.sh --flavour cachyos
  $(uname -r | cut -d- -f1)`).
- The matching headers package (for example `linux-cachyos-headers`), `base-devel`, `clang`, `git`, `cargo`, `dkms`.
- About 10 GB free in `$HOME` (the 5K build downloads the kernel source), network access, `sudo`.
- **A snapshot.** If snapper has a `root` config, the 5K step takes one itself and `limine-snapper-sync` makes it
  bootable from the Limine menu.

```sh
git clone https://github.com/nextuse-io/panelin5k.git && cd panelin5k
```

## 1. 5K: the patched `amdgpu` module
```sh
linux/hardware/imac-5k/5k/patch-imac5k-amdgpu.sh --build-only        # optional: build as your user, install nothing
sudo linux/hardware/imac-5k/5k/patch-imac5k-amdgpu.sh
```
It recreates your kernel's exact source (the CachyOS PKGBUILD commit that built it, checked against its b2sum),
applies the patch set from `patches/stacks`, builds only `amdgpu` (20 to 40 minutes), backs up the stock module,
installs the patched one, adds `amdgpu.tiled_stitch=1` to `/etc/default/limine` and runs `limine-mkinitcpio`. Details:
`linux/distro/cachyos/README.md`. Reboot afterwards.

Undo: `sudo linux/hardware/imac-5k/5k/patch-imac5k-amdgpu.sh --restore`, then remove the `amdgpu.tiled_stitch=1`
block from `/etc/default/limine` and run `sudo limine-mkinitcpio`.

## 2. Keep 5K across kernel updates
```sh
sudo linux/distro/cachyos/panelin5k-cachyos install-hooks
linux/distro/cachyos/panelin5k-cachyos status
```
A pacman hook rebuilds the module in the background after every `linux-cachyos*` update. A kernel series without a
patch set gets a desktop notification instead: keep booting the previous kernel from Limine until there is one
(`../KERNEL-UPDATE.md`). Undo: `sudo linux/distro/cachyos/panelin5k-cachyos remove-hooks`.

## 3. Audio: the CS8409 speaker driver
The kernel's own CS8409 driver finds the codec but plays nothing on the iMac speakers. The working driver is built
with DKMS from upstream at a pinned commit, plus two patches from this repo (the second one only for kernels 7.3 and
newer; an iMac18,3 with `linux-cachyos-lts` installed needs a third, see below):
```sh
git clone https://github.com/jackdanyell/imac18-3-cs8409-linux-audio ~/.cache/panelin5k/imac18-3-cs8409-linux-audio
cd ~/.cache/panelin5k/imac18-3-cs8409-linux-audio
git checkout be90113
patch -p1 < ~/panelin5k/linux/hardware/imac-5k/audio/cs8409-headset-capture.patch
patch -p1 < ~/panelin5k/linux/hardware/imac-5k/audio/cs8409-jacktbl-7.3.patch   # kernel 7.3 and newer
patch -p1 < ~/panelin5k/linux/hardware/imac-5k/audio/cs8409-jacktbl-detect.patch  # iMac18,3 with linux-cachyos-lts
sudo ./install-imac18-3.sh
install -Dm644 ~/panelin5k/linux/hardware/imac-5k/audio/51-imac-audio-names.conf \
  ~/.config/wireplumber/wireplumber.conf.d/51-imac-audio-names.conf
```
DKMS builds one source for every installed kernel, and `linux-cachyos-lts` 6.18.67 already has the newer jack table
that `cs8409-jacktbl-7.3.patch` selects only from 7.3, so on the LTS kernel the build stops with
`'codec->jacktbl' is a pointer`. `cs8409-jacktbl-detect.patch` picks the code by what the headers contain instead.

(Adjust `~/panelin5k` to where you cloned the repo.) DKMS rebuilds it after kernel updates by itself. Reboot
afterwards. Remove any other DKMS package that builds `snd-hda-codec-cs8409` first; two of them fight on every
update. Undo: `sudo dkms remove snd_hda_macbookpro/0.2 --all` and delete the WirePlumber file.

## 4. Thunderbolt networking
```sh
echo thunderbolt_net | sudo tee /etc/modules-load.d/panelin5k-thunderbolt.conf
sudo modprobe thunderbolt_net
echo 'ACTION=="add", SUBSYSTEM=="net", KERNEL=="thunderbolt*", RUN+="/usr/bin/ip link set dev %k mtu 60000"' \
  | sudo tee /etc/udev/rules.d/70-panelin5k-thunderbolt-mtu.rules
sudo ip link set dev thunderbolt0 mtu 60000   # now, if the cable is already in
```
Mac-to-iMac links are host-to-host: `boltctl` needs no authorisation for them. The MTU rule matters for full-screen
motion: at the default 1500 a 60 fps full 5K stream stalls. The interface is created again on every reconnect, so
the rule is what keeps the MTU. Undo: delete both files.

## 5. The receiver
```sh
cargo build --release --locked --manifest-path linux/receiver/Cargo.toml
cargo build --release --locked --manifest-path linux/control/Cargo.toml
install -Dm755 -t ~/.local/bin linux/receiver/target/release/panelin5k-receiver \
  linux/receiver/target/release/panelin5k-ctl linux/control/target/release/panelin5k-control
linux/distro/omarchy/desktop-integration.sh install --enable
```
The integration script adds what fits this desktop: the user service (enabled and started), the "Panelin5K Control"
launcher entry, and a Hyprland window rule (fullscreen on workspace 9 from the first frame, immediate present; `SUPER + ALT + M` goes there,
`panelin5k-ctl workspace N` or `special` changes it). On a desktop
without the Omarchy shell it writes a plain Hyprland snippet. `--dry-run` shows the changes first. Undo:
`linux/distro/omarchy/desktop-integration.sh uninstall` and delete the three binaries.

## 6. Firewall
```sh
sudo linux/distro/cachyos/panelin5k-cachyos firewall install   # only if ufw is active
```
Allows TCP 47800–47803 and UDP 5353 (mDNS) on `thunderbolt*` only. Undo: `… firewall remove`.

## Check it
After the reboot: `panelin5k-ctl status` shows the receiver listening on `thunderbolt0` once the cable is in. Then
connect a sender: `sender-macos.md` or `sender-linux.md`.

## Known gaps on CachyOS
- No Noctalia bar widget or menu entry for the receiver yet (use the Panelin5K Control app, or `panelin5k-ctl`).
- NetworkManager may try DHCP on `thunderbolt0`. The receiver uses IPv6 link-local addresses, which work regardless,
  but a dedicated link-local profile has not been tested.
- avahi runs on stock CachyOS; the receiver announces itself with its own mDNS responder on `thunderbolt*` only. Running
  both together has not been checked in a full session.
- The `igpu` module (Intel GPU visible, full-range brightness) is written for the iMac18,3 only; leave it off on the
  iMac19,1. Brightness works there through `acpi_video0`.
- Only Limine is supported as the bootloader.
