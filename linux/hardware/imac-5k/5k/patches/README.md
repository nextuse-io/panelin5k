# 5K and amdgpu patches: licence and provenance

**Licence: GPL-2.0-only** (SPDX `GPL-2.0-only`, text in `LICENSES/GPL-2.0-only.txt`).

Every patch here modifies Linux kernel source (`drivers/gpu/drm/amd/…`), so it is a derivative of GPL-2.0 code. That holds whatever licence label the repository it was copied from carries (omarchy-imac18-3 is MIT overall). The MIT notice for the *scripts* of that repo is in `../../LICENSE-omarchy-imac18-3`.

## How this repo ships them
- **Source only.** The patches are applied on the user's machine, to kernel source fetched from kernel.org, and `amdgpu.ko` is built there.
- **Never commit or publish a compiled `.ko` or a kernel binary.** That is a project rule (`CLAUDE.md`, Release rule).
- The installer prints these credits before it builds.

## Layout
- One directory per patch set: `7.2/` holds the set for kernel series 7.1 and 7.2 (any flavour); `7.3-cachyos/` holds the set for CachyOS's 7.3 kernels. Each has a `series` file (apply order) and `SHA256SUMS`. The build refuses to start if a patch doesn't match its sum.
- `stacks` maps (kernel series, flavour) to a directory. Flavour is the kernel's source family as the distro adapter names it (`omarchy`, `cachyos`, ...), or `any`. A series without a line is unsupported.
- To support a new series: add a directory with its `series` and `SHA256SUMS` (`sha256sum $(cat series) > SHA256SUMS`), add a line to `stacks`, run `linux/tools/check-kernel-support.sh` and `linux/tools/test-5k-omarchy-trace.sh`. Never edit the files of an existing set in place: Omarchy builds from them.

## Per patch (set `7.2/`)

| Patch | What it does | Origin and authors | Upstream state |
|---|---|---|---|
| `imac5k-lean-core-7.2.x.patch` | Second-tile wake (DPCD `0x4F1` latch), tile peering, slave AUX pre-detect, genlock, clean reboot handoff | Community series in [drm/amd#4455](https://gitlab.freedesktop.org/drm/amd/-/issues/4455): [mcirsta/linux-imac-5k](https://github.com/mcirsta/linux-imac-5k) (tile wake; mforce2 on the issue), ported to 7.2.x by taprobane99. Genlock and the reboot handoff by ahmadtv (omarchy-imac18-3). Guidance: Alex Deucher (AMD). | Mainline candidate, posted on #4455 |
| `imac5k-stitch-layer-7.x.patch` | `amdgpu.tiled_stitch`: both tiles as one 5120×2880 output, early modeset, settle-and-resync; tile-group id buffer fix | erik2 (stitch), hand-ported and extended in omarchy-imac18-3 | Upstream will not take it |
| `imac5k-stitch-hide-slave.patch` | Reports the slave tile's connector disconnected under stitch | omarchy-imac18-3 | Not upstream |
| `amdgpu-vce3-ring-align-mask.patch` | Fixes the VCE 3 ring align mask (VCE encoder hang on Polaris, [drm/amd#5595](https://gitlab.freedesktop.org/drm/amd/-/issues/5595)) | Backport of upstream commit `2ee9836545e6`: David Rosca (AMD), `Signed-off-by` David Rosca and Alex Deucher | In 7.3-rc1, Cc: stable. Drop when the distro kernel has it |
| `amdgpu-vce-suspend-in-reset.patch` | Lets VCE suspend during a GPU reset with open sessions | omarchy-imac18-3 | Not upstream |
| `amdgpu-hpd-skip-during-reset.patch` | Skips `dc_lock` in the HPD handler during a reset (reset deadlock) | omarchy-imac18-3 (reported as drm/amd#5810) | Not upstream |

The authors above are credited as the upstream README and the patch headers give them. The patches carry `Not-Yet-Signed-off-by` lines from the omarchy-imac18-3 maintainer. If an author asks for a different credit, correct this table.

## Audio (not yet vendored)
The CS8409 audio driver (jackdanyell/imac18-3-cs8409-linux-audio, based on davidjo/snd_hda_macbookpro and the kernel's CS8409 driver) is GPL-2.0. It is fetched from upstream at a pinned commit, not copied into this repo. Any `cs8409-headset-capture.patch` we ship is GPL-2.0 as well. `audio/cs8409-jacktbl-7.3.patch` is GPL-2.0-only too: written for this project by Joachim Seidl (2026-12-03), it ports the driver's copies of three `hda_jack.c` routines to the Linux 7.3 jack-table layout, following `sound/hda/common/jack.c` (GPL-2.0, the Linux kernel authors). `audio/cs8409-jacktbl-detect.patch`, GPL-2.0-only, written for this project (2026-12-11), applies on top and chooses that code by the kernel headers instead of the version.

## Set `7.3-cachyos/`
The `7.2/` set ported by hand to the CachyOS 7.3.7-2 source (exact `git apply`, rejected hunks placed in their 7.3 homes, never fuzz). Each ported patch keeps its original header and adds a "Port to 7.3" note. Licences and origin as for the `7.2/` patch of the same name.

| Patch | From `7.2/` | What the port changed |
|---|---|---|
| `imac5k-lean-core-7.3.patch` | `imac5k-lean-core-7.2.x.patch` | 7.3 moved the connector code to `amdgpu_dm_connector.c`: tile helpers, `mode_valid`/`get_modes` hooks and the root re-probe live there now |
| `imac5k-stitch-layer-7.3.patch` | `imac5k-stitch-layer-7.x.patch` | Helper block and stitched-mode builder in `amdgpu_dm_connector.c`; helpers used by `amdgpu_dm.c` exported via `amdgpu_dm_connector.h`; 7.3 renames followed |
| `imac5k-stitch-hide-slave-7.3.patch` | `imac5k-stitch-hide-slave.patch` | Same hunk, now in `amdgpu_dm_connector.c` |
| `amdgpu-hpd-skip-during-reset-7.3.patch` | `amdgpu-hpd-skip-during-reset.patch` | Same hunk, now in `amdgpu_dm_irq.c` |
| `amdgpu-vce-suspend-in-reset.patch` | same file | Unchanged, applies exactly |
| (dropped) | `amdgpu-vce3-ring-align-mask.patch` | Upstream since 7.3-rc1 |

CachyOS's own iMac 5K commit (`ce52724a73`, `imac5K_support`) is DMI-gated to iMac20,1/20,2 and stays inert on the iMac18,3 and 19,1. On an iMac20,x both would be active; that combination is untested.

## Set `7.3-omarchy/`
The `7.3-cachyos/` set re-based on `linux-omarchy` 7.3.6 (kernel.org plus Omarchy's patches). Licences and origin are the same.

| Patch | What differs from `7.3-cachyos/` |
|---|---|
| `imac5k-lean-core-7.3.patch` | The genlock hunk in `dm_enable_per_frame_crtc_master_sync()` is placed without CachyOS's iMac20,x context |
| `imac5k-stitch-layer-7.3.patch` | Two hunks in `amdgpu_dm_commit_planes()` (peer cursor disable, peer plane flip) re-placed around Omarchy's display patches |
| the other three | Identical files |

It needs Omarchy's patches underneath: on plain kernel.org 7.3.6 the stitch layer does not apply, so the build of a plain Arch 7.3 kernel stops without installing anything, and `check-kernel-support.sh` (kernel.org source) reports a failure for this set. Checked on an iMac19,1, `linux-omarchy` 7.3.6-15: builds, headers and vermagic match, stitched 5120×2880@60. All five patches also apply to the 7.3.6-17 source (not built). Also checked on an iMac18,3 with 7.3.10-5 (builds, works on the panel).

