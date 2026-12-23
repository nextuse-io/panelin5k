# Other distros: what the receiver needs

`panelin5k-setup` supports Omarchy (Arch, Limine, Hyprland). CachyOS has its own 5K adapter and kernel-update hook, and a step-by-step receiver guide (`install/receiver-cachyos.md`). The pieces below are distro-neutral; this is the checklist for porting. Other iMac models: `other-hardware.md`.

1. **A kernel with the 5K `amdgpu` patches** for the exact running version. The patches (`linux/hardware/imac-5k/5k/patches/`, GPL-2.0-only) are distro-neutral. `patch-imac5k-amdgpu.sh` rebuilds only `amdgpu` against the kernel's source, headers and `Module.symvers`; module signing must be handled by the distro (Secure Boot off, or sign the module).
   - **Tile-aware compositors** (GNOME/Mutter, KDE/KWin) need only `imac5k-lean-core-7.2.x.patch`. **Hyprland and Sway** also need the **stitch** layer (`amdgpu.tiled_stitch=1`).
   - Check a kernel with `linux/tools/check-kernel-support.sh <version>`.
2. **Kernel command line:** `amdgpu.tiled_stitch=1` (stitch) and, for the iGPU module, `snd_hda_core.gpu_bind=0 i915.disable_display=1 i915.vbt_firmware=imac18-3/headless-vbt.bin module_blacklist=i2c_i801` plus the `set_os` hook that makes the firmware show the Intel GPU. Where this goes depends on the bootloader (Limine/UKI is implemented; systemd-boot and GRUB are not).
3. **Thunderbolt networking:** `thunderbolt_net` loaded, interface named `thunderbolt0`. Host-to-host links need no `boltctl` authorisation. Set its MTU to 60000 with a udev rule (the interface is recreated on every reconnect; see `docs/install/receiver-cachyos.md` §4).
4. **Firewall:** allow TCP 47800–47803 and UDP 5353 **only on the Thunderbolt interface** (a Linux **sender** needs TCP 47803 in, so the iMac can copy files back to it) (ufw example in `panelin5k-setup`; the same rules work in firewalld or nftables).
5. **Receiver build:** Rust toolchain, libwayland, EGL/GLES (Mesa), GTK4 for the control app, libudev/libdrm/gbm. The compositor needs xdg-shell fullscreen and `wp_presentation`. Build: `cargo build --release --locked` in `linux/receiver` and `linux/control`; `linux/receiver/dist/` has the `.desktop` file, icon and user unit (replace `@BINDIR@`).
6. **Audio:** the CS8409 DKMS driver (GPL-2.0; `panelin5k-system.sh apply audio` fetches it at a pinned commit).
7. **Control panel:** the GTK app and the in-window strip work on any desktop; the Omarchy bar plugin and menu entry are Omarchy-only.

| Distro | Status |
|---|---|
| Omarchy | supported (one-command install) |
| CachyOS (Hyprland, Limine) | 5K, audio, receiver and sender work; receiver installed by hand (`install/receiver-cachyos.md`) |
| Arch + Hyprland | expected to work (same scripts; Limine assumed) |
| Fedora + GNOME | core patch only, untested |
| Ubuntu | untested |
| NixOS | untested |

Reference for Fedora: Mark Pronkin's universal patcher (imac5k-universal-linux-patcher).
