# linux/: receiver, sender, control app, protocol crate, hardware and distro layers

The receiver runs on the iMac (iMac18,3 or iMac19,1) under Omarchy or CachyOS (Arch, Hyprland); the sender on any Hyprland desktop with a Thunderbolt or USB4 port. Rules shared with the rest of the repo: `../CLAUDE.md`.

## Prerequisites
The receiver needs these system modules (applied by `../install.sh`, i.e. `distro/omarchy/panelin5k-setup install system`; code in `hardware/imac-5k/` (`5k`, `audio`, shared by the 27" 5K iMacs) and `hardware/imac18-3/` (`igpu`, iMac18,3 only)):
- `boot`: kernel options as a managed block in the Limine defaults.
- `5k`: the patched `amdgpu` with the stitched single 5120×2880 connector (`amdgpu.tiled_stitch=1`).
- `igpu`: the Intel HD 630 visible as a render node, and full-range brightness on `acpi_video0`.
- `audio`: the CS8409 speaker driver (DKMS).
- `thunderbolt`: Thunderbolt networking up after boot, MTU 60000 on every `thunderbolt*` interface (udev rule).

Check with `panelin5k-setup status` (or `distro/omarchy/panelin5k-system.sh status`). They derive from the MIT-licensed omarchy-imac18-3 project (`../THIRD_PARTY_NOTICES.md`).

## Stack
- **Rust** for the daemon and protocol crate: tokio, `mdns-sd`, rtnetlink link watch, `x25519-dalek`, `hkdf`, `hmac`, `sha2`, serde.
- **Renderer**: Rust with `wayland-client` + EGL/GLES, or a small C module using `protocol/c/panelin5k_proto.h`. Fullscreen on the 5K output; `wp_presentation` for vblank timestamps; immediate (tearing) present through the Hyprland window rule (`linux/receiver/README.md`); direct scanout does not engage on the stitched 5K output.
- **HEVC decode (not built; the protocol reserves it)**: would use VAAPI on the Intel render node (`/dev/dri/by-path/pci-0000:00:02.0-render`) while the display stays on the Radeon; see `hardware/imac18-3/igpu/` for the iGPU setup.

## Hard rules
- Bind listeners **only** to Thunderbolt interfaces (`SO_BINDTODEVICE`); see PROTOCOL.md §1.
- Run as the user, not root. Brightness is written through a udev rule or a polkit helper.
- Apply frames strictly in `seq` order; present the newest at vblank (PROTOCOL.md §6.5).

## Useful reference code
- monitorOS `apps/monitoros-imac/video/imac5k-stream.c` covers KMS, GL upload and the receive FIFO; `src/link.rs` and `discovery.rs` cover the link watch and mDNS.
- TargetBridge `TargetBridge-Receiver/TBReceiverC/src/decoder.c` has an FFmpeg VAAPI branch.
