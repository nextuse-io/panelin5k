# Supported kernels for the 5K patch

The 5K patches change `amdgpu`, so they are tied to kernel series. `patches/stacks` is the list; `panelin5k-system.sh` and `patch-imac5k-amdgpu.sh` refuse series outside it, and the pacman hook (`panelin5k-setup hook-post`) warns instead of silently losing 5K.

| Series | Status | Last checked |
|---|---|---|
| 7.1.x | verified (`patch-imac5k-amdgpu.sh`) | 2026-11 |
| 7.2.x | verified on the iMac (7.2.15-1-omarchy); `tools/check-kernel-support.sh 7.2.15`: all six patches apply (the VCE3 ring fix is already in) | 2026-11-23 |
| 7.3.x | **CachyOS** (`7.3-cachyos/`): builds on CachyOS 7.3.7-2 (clang + ThinLTO), all five patches apply with fuzz 0, headers and vermagic match the installed kernel; **works on the panel** of an iMac19,1: stitched 5120×2880@60, slave hidden, warm reboot ok. | 2026-12-03 |
| 7.3.x | **Omarchy** (`7.3-omarchy/`), **iMac19,1 only**: builds on `linux-omarchy` 7.3.6-15 (gcc), all five patches apply with fuzz 0, headers and vermagic match; **works on the panel**: stitched 5120×2880@60, session with a sender. Patches also apply to 7.3.6-17 (not built). Needs Omarchy's own patches underneath (plain kernel.org 7.3.6 fails). iMac18,3: see its own row below | 2026-12-10 |
| 7.3.x | **Omarchy** (`7.3-omarchy/`), iMac18,3: builds on `linux-omarchy` 7.3.10-5 (gcc); **works on the panel**: stitched 5120×2880 at 59.98 Hz after a reboot, speakers work (with the audio module) | 2026-12-23 |
| 7.3.x | **CachyOS** (`7.3-cachyos/`), iMac18,3: builds on `linux-cachyos` 7.3.8-1 (clang), all five patches apply with fuzz 0 (line offsets only), headers match; **works on the panel**: stitched 5120×2880 at 59.98 Hz, session with a Linux sender | 2026-12-11 |

**After a kernel update** (rebuild, or port to a new series): see [`KERNEL-UPDATE.md`](KERNEL-UPDATE.md).

**Omarchy on a series the installer does not list for the model** (`linux/distro/omarchy/lib/models.sh`; today any model on 7.4): nothing breaks, but 5K goes off. The pacman hook (`panelin5k-setup hook-post`) marks the kernel unsupported, sends a critical desktop notification and builds nothing; the new kernel boots with the stock `amdgpu` (one tile, i.e. a scaled or 4K picture). The previous kernel or a snapshot in the Limine menu still has 5K. **Audio** on 7.3 needs `linux/hardware/imac-5k/audio/cs8409-jacktbl-7.3.patch`, which the audio module applies by itself.

## How to check a new kernel
```
linux/tools/check-kernel-support.sh 7.3.1        # downloads kernel.org source, applies the stack with fuzz 0, nothing installed
```
A pass is necessary, not sufficient: `linux-omarchy` adds its own patches, and `panelin5k-setup repair` (which builds against the real source) is the final test. When it passes, add a line for the series to `linux/hardware/imac-5k/5k/patches/stacks`. The build script, `panelin5k-setup` and `check-kernel-support.sh` all read it; a new patch set goes in its own directory with `series` and `SHA256SUMS` (see `patches/README.md`). `check-kernel-support.sh --flavour <name>` checks the set chosen for that flavour.

## Tracking upstream
- The 5K core is moving to mainline in [drm/amd#4455](https://gitlab.freedesktop.org/drm/amd/-/issues/4455). When a kernel ships it, the `5k` module shrinks to the stitch layer, which Hyprland still needs (it does not stitch tiles itself).
- With a tile-aware compositor (Mutter, KWin) the module is not needed at all.
- A CI job that runs `check-kernel-support.sh` against each new `linux-omarchy` version is a follow-up (needs a runner with network); until then run it by hand before an Omarchy kernel bump.
