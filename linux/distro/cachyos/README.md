# linux/distro/cachyos: CachyOS integration (Phase K)

Tested on: iMac19,1 and iMac18,3, stock CachyOS, `linux-cachyos` 7.3 (clang + ThinLTO), Limine, Hyprland.

| File | What it is |
|---|---|
| `panelin5k-cachyos` | `install-hooks`, `remove-hooks`, `hook-post` (called by pacman), `rebuild <krel>`, `status`. Test: `linux/tools/test-cachyos-hook.sh` |
| `hooks/` | the pacman hook (`linux-cachyos*`, `NeedsTargets`) and `panelin5k-rebuild@.service` (background build as the normal user, install as root) |
| `lib/amdgpu-5k.sh` | Adapter for the 5K module build (`hardware/imac-5k/5k/patch-imac5k-amdgpu.sh` picks it when `/etc/os-release` says `ID=cachyos`, via `../detect.sh`) |

## What the adapter does
- **Source.** It reproduces the installed kernel's source:
  - it finds the `CachyOS/linux-cachyos` PKGBUILD commit that built the installed `linux-cachyos*` package (same version and pkgrel, not newer than the package's build date);
  - it downloads the pre-patched `cachyos-<ver>-<tagrel>` tarball and checks it against that commit's `.SRCINFO` b2sum;
  - it applies the PKGBUILD's own `.patch` sources (e.g. `dkms-clang.patch` on LTO kernels, the scheduler patch on `-bore`) the way its `prepare()` does.

  The PKGBUILD is evaluated in a clean shell as the normal user, only to read its `source` array. The core's header check then proves that the tree matches the installed headers.
- **Compiler.** clang is picked by the core from the kernel's config, not here.
- **Boot.**
  - **Before the module is replaced:** a `snapper` snapshot (when snapper has a `root` config), which `limine-snapper-sync` makes bootable from the Limine menu. `PANELIN5K_NO_SNAPSHOT=1` skips it.
  - **After:** `amdgpu.tiled_stitch=1` as a managed block in `/etc/default/limine` (the same helper as Omarchy: `../omarchy/lib/limine-cmdline.sh`), then `limine-mkinitcpio`.
  - **Only Limine is supported** so far. Without `/etc/default/limine`, the adapter refuses before anything changes; `--build-only` still works.
- **Patch sets.** Flavour `cachyos` in `hardware/imac-5k/5k/patches/stacks`: `7.3 cachyos 7.3-cachyos` (works on the iMac19, 1).
- **Kernel updates.** `sudo linux/distro/cachyos/panelin5k-cachyos install-hooks` installs a pacman hook for `linux-cachyos*`. After an update it does nothing unless `amdgpu.tiled_stitch=1` is in `/etc/default/limine`. For each updated *kernel* package (found through `/usr/lib/modules/*/pkgbase`, so `-headers` packages are ignored) it starts `panelin5k-rebuild@<krel>.service` in the background, or, for a series without a patch set (for example 6.18 LTS), writes a `kernel-unsupported` marker and a desktop notification: keep booting the previous kernel from Limine. The audio driver needs no hook: DKMS rebuilds it itself. Runbook: [`docs/KERNEL-UPDATE.md`](../../../docs/KERNEL-UPDATE.md).

## Not here yet
- A one-command receiver install on CachyOS (`install.sh` / `panelin5k-setup` are Omarchy-only so far). The manual steps: [`docs/install/receiver-cachyos.md`](../../../docs/install/receiver-cachyos.md).
- A Noctalia bar entry for the receiver, a NetworkManager profile for `thunderbolt0`, a check next to avahi.
- systemd-boot, GRUB, rEFInd.
- A check for 5K patches installed by someone else.
