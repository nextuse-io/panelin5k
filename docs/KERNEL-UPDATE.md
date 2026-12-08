# After a kernel update: what to do about the 5K patch (runbook for agents)

The 5K patches replace the `amdgpu` module of **one exact kernel build**. Every kernel package update installs a stock `amdgpu` again, so the patched module has to be rebuilt for the new kernel. This page says what happens on its own, what an agent has to do by hand, and how to port the patches when a new kernel series breaks them.

Related: [`KERNEL-SUPPORT.md`](KERNEL-SUPPORT.md) (which series work), [`linux/hardware/imac-5k/5k/patches/README.md`](../linux/hardware/imac-5k/5k/patches/README.md) (patch sets, `stacks`), [`linux/distro/cachyos/README.md`](../linux/distro/cachyos/README.md) (CachyOS). The 7.3 CachyOS patch set (`patches/7.3-cachyos/`) was ported exactly as this page describes.

## 1. Find out what changed
On the iMac:
```
uname -r                                   # running kernel, e.g. 7.3.7-2-cachyos / 7.2.15-1-omarchy
ls /usr/lib/modules                        # installed kernels
pacman -Q linux-omarchy linux-cachyos 2>/dev/null
cat /sys/module/amdgpu/parameters/tiled_stitch 2>/dev/null   # file missing = stock module loaded
find /usr/lib/modules/$(uname -r) -name 'amdgpu.ko*.stock-backup'  # present = our module is installed for this kernel
```
Then look up the series (`7.3` in `7.3.8-1-cachyos`) and the flavour (`omarchy` for Omarchy and plain Arch, `cachyos` for `ID=cachyos`, see `linux/distro/detect.sh`) in `linux/hardware/imac-5k/5k/patches/stacks`:

| Case | Example | What to do |
|---|---|---|
| **A. Same series, the stacks file has a line** | 7.3.7-2 → 7.3.8-1 on CachyOS; 7.2.15 → 7.2.16 on Omarchy | Rebuild (section 2). No porting. |
| **B. New series, or the line's patches no longer apply** | Omarchy 7.2 → 7.3; CachyOS 7.3 → 7.4; the rebuild in A stops with "did not apply" | Port (section 3). Until then 5K is off on the new kernel. |

## 2. Case A: rebuild for the new kernel
**Omarchy (with `panelin5k-setup install hooks` done): automatic.** The pacman hook `panelin5k-kernel.hook` (targets `linux-omarchy`, `linux`) runs `panelin5k-setup hook-post`. That starts `panelin5k-rebuild@<krel>.service` in the background (`panelin5k-setup repair --yes --modules 5k`) and notifies the desktop. Check it with:
```
journalctl -u 'panelin5k-rebuild@*' -b
panelin5k-setup status
```
Do not reboot before it finishes. If it failed: `sudo panelin5k-setup repair --modules 5k`.

**CachyOS: by hand, unless `panelin5k-cachyos install-hooks` is done** (see `linux/distro/cachyos/README.md`). Run in a terminal on the iMac (sudo asks for a password, so an agent over SSH cannot do this step; ask the user to run it):
```
cd ~/Build/panelin5k          # or wherever the repo copy is
sudo bash linux/hardware/imac-5k/5k/patch-imac5k-amdgpu.sh --kernel latest
```
The script reproduces the exact source of the installed kernel package, applies the patch set from `stacks` with fuzz 0, checks the headers against the installed kernel, builds with the kernel's own compiler (clang on CachyOS), takes a snapper snapshot (CachyOS), backs up the stock module and installs ours. Then reboot. An agent can do everything before that as a normal user:
```
ssh <imac> bash -s <<'EOF'          # fish login shell: always go through bash
cd ~/Build/panelin5k && bash linux/hardware/imac-5k/5k/patch-imac5k-amdgpu.sh --kernel latest --build-only
EOF
```
`--build-only` installs nothing and proves the patches apply and compile for that kernel.

**After the reboot, check:**
```
cat /proc/cmdline                                  # contains amdgpu.tiled_stitch=1
cat /sys/module/amdgpu/parameters/tiled_stitch     # 1
for c in /sys/class/drm/card*-*; do echo "${c##*/} $(cat $c/status) $(head -1 $c/modes 2>/dev/null)"; done
                                                   # eDP-1 connected 5120x2880, DP-* disconnected
journalctl -k -b | grep TILED_STITCH               # "added peer slave-tile stream"
```
**Going back:** `sudo bash linux/hardware/imac-5k/5k/patch-imac5k-amdgpu.sh --restore` puts the stock module back. If the screen stays dark, boot the snapshot "panelin5k: before the 5K amdgpu module for …" (CachyOS) or the previous entry from the Limine menu.

## 3. Case B: port the patches to a new series
Never use fuzz, and never edit the files of an existing set in place: other installs build from them. A new series gets a new directory.

1. **Check how far the existing set gets:**
   ```
   linux/tools/check-kernel-support.sh 7.4.1                     # flavour omarchy (kernel.org source)
   linux/tools/check-kernel-support.sh --flavour cachyos 7.4.1    # the set chosen for cachyos
   ```
   It downloads kernel.org source, applies with fuzz 0 and says per patch: applies / already in / DOES NOT APPLY. For CachyOS, the real source is CachyOS's tarball (`github.com/CachyOS/linux` releases, tag `cachyos-<ver>-<rel>`), which differs from kernel.org in the amdgpu display code (CachyOS's own iMac20,x commit `ce52724a73`); use `--build-only` (section 2) as the real test.
2. **Get the exact target source** in a scratch git repo, e.g. a sparse clone of `CachyOS/linux` at the release tag, or a kernel.org tarball plus the distro's PKGBUILD patches. Commit it, so `git diff` gives you the new patch later.
3. **Apply each patch of the old set in series order, exactly:** `git apply --reject --whitespace=nowarn -p1 <patch>`. Exact hunks land; the rest go to `*.rej`. Do **not** use `patch --fuzz` to "help": in the 7.3 port, fuzz 3 put the `mode_valid` and `get_modes` hunks into the wrong functions without an error.
4. **Place each rejected hunk by hand:**
   - Find the function the hunk belonged to (its `@@` line and context) in the new tree. Upstream moves code between files: in 7.3 the connector code moved from `amdgpu_dm.c` to `amdgpu_dm_connector.c` and the HPD handler to `amdgpu_dm_irq.c`.
   - Check for renames (7.3: `update_stream_scaling_settings` → `amdgpu_dm_update_stream_scaling_settings`, `reset_freesync_config_for_crtc` → `amdgpu_dm_reset_freesync_config_for_crtc`, `hdmi_cec_set_edid` → `amdgpu_dm_hdmi_cec_set_edid`, `update_flags.bits` → `update_bits`).
   - A `static` helper used from a file it no longer lives in becomes non-static, gets an `amdgpu_dm_` prefix if it has none, and is declared in that file's header (7.3: `amdgpu_dm_connector.h`).
   - Script the placement (unique-match replace, assert exactly one match) instead of editing by eye, and delete the `.rej` files afterwards (don't commit them).
   - Check that labels and gotos still pair up (7.3: `link_training_failed:` in `link_dp_training.c`).
   - Upstream may already carry a fix: `git apply --check -R <patch>` succeeding means it is in, so drop it (7.3: the VCE3 ring fix).
5. **Compile each changed file against the real kernel** on the iMac (seconds per file; the display files need the module's include paths, so build them through `M=`):
   ```
   make LLVM=1 LLVM_IAS=1 -s M=drivers/gpu/drm/amd/amdgpu ../display/amdgpu_dm/amdgpu_dm.o   # clang kernels; drop LLVM=1 on gcc kernels
   ```
   Use a configured tree (a copy of the script's work tree after a `--build-only` run is the quickest: `~/Build/<task>/work/linux-<ver>`). Aim for zero warnings.
6. **Write the new set** in `linux/hardware/imac-5k/5k/patches/<series>[-<flavour>]/`: one file per patch, each with the original header plus a short "Port to <series>" note, a `series` file and `SHA256SUMS` (`sha256sum $(cat series) > SHA256SUMS`). Add one line to `patches/stacks` (`<series> <flavour|any> <dir>`). An exact flavour wins over `any`. Document the set in `patches/README.md`.
7. **Check:**
   - The whole set applies with fuzz 0 to clean target source (extract fresh; careful, `tar` with a member name that doesn't match extracts nothing and every patch then "fails").
   - `--build-only` through the real script (section 2): all patches apply, "headers match … exactly", vermagic equals the stock module's (`modinfo -F vermagic`), `tiled_stitch` in `modinfo -F parm`.
   - `linux/tools/test-5k-omarchy-trace.sh` (on Linux, needs `bwrap`): ALL OK, so the Omarchy paths didn't change.
8. **Install and boot only with the user's go:** it replaces the display driver. Then do the checks of section 2, and ask the user about the picture (both halves lit, no seam), the boot splash and a warm reboot.
9. **Record:** the series row in `KERNEL-SUPPORT.md` and the new set in `patches/README.md`; in the pull request, state the hardware, kernel, method and results.

## 3a. The audio module after a kernel update
The `audio` module (CS8409 speaker driver, `linux/distro/omarchy/panelin5k-system.sh`) is a DKMS module: DKMS rebuilds it on its own for every new kernel of the same series. Check with `dkms status` and `cat /proc/asound/card0/codec#0 | head -3`; the module must come from `/kernel/extra` (`modinfo -n snd_hda_codec_cs8409`), not `kernel/sound/hda/`. On a **new series** the driver can stop compiling: on 7.3 it does (jack table API change; the fix is `linux/hardware/imac-5k/audio/cs8409-jacktbl-7.3.patch`). Then the stock driver loads and the speakers are silent; the fix is a port patch in `linux/hardware/imac-5k/audio/`, done like section 3 (exact apply, compile, test on hardware).

## 4. Pitfalls seen so far
- The CachyOS iMac's login shell is fish: send scripts as `ssh <imac> bash -s <<'EOF' … EOF`.
- sudo on the iMacs needs a password; `!`-commands in Claude Code have no terminal for it. Have the user run root steps in a terminal on the iMac.
- On the Mac, `grep` is ugrep and `patch` is BSD patch (no per-hunk fuzz report): run patch work with GNU tools on the iMac, or use `git apply` / Python.
- The CachyOS kernel is built with clang + ThinLTO: building its module with gcc fails or produces a module that doesn't load. The build script picks the compiler from `CONFIG_CC_IS_CLANG`.
- 7.3 deprecates `system_wq`: queue work on `system_dfl_wq` (or the kernel prints a warning at runtime).
