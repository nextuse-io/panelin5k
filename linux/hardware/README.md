# Hardware support for the iMac receiver (Linux)

| Directory | For | Contents |
|---|---|---|
| `imac-5k/` | every 27" 5K iMac (tested: iMac18,3, iMac19,1; which kernel series per model: `../distro/omarchy/lib/models.sh`) | `5k/`: the 5K `amdgpu` patches (GPL-2.0-only, built on the user's machine) and their build script; `audio/`: patches and speaker names for the CS8409 driver (DKMS) |
| `imac18-3/` | the 2017 iMac (iMac18,3) only | `igpu/`: Intel GPU as a render node and full-range brightness |
| `LICENSE-omarchy-imac18-3` | – | MIT licence of omarchy-imac18-3, the project these parts are vendored from (`../../THIRD_PARTY_NOTICES.md`) |

A part that only one model needs goes into a directory named after that model (`imac19-1/`, …). It moves into
`imac-5k/` once it is tested on two models. How to port to another model: `../../docs/other-hardware.md`.
Distribution-specific steps (bootloader, initramfs, package manager) belong in `../distro/`, not here.
