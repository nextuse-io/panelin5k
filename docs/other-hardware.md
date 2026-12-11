# Other iMac models and other sender hardware

What works on which machine, what is tied to one model, and where to change things to support another one. For
another Linux distribution see `other-distros.md`; for a new kernel series see `KERNEL-UPDATE.md`.

## iMac models (receiver)
All 27" 5K iMacs drive their panel the same way: one 5120×2880 panel as two 2560×2880 tiles over two DisplayPort
links (an eDP root tile and a DP second tile). The 5K patches handle that panel, not one model. The rest of the
receiver system (Intel GPU, audio, brightness) differs per model.

| Model | GPU | Status |
|---|---|---|
| iMac18,3 (2017) | Radeon Pro 570/575/580 (Polaris) | **Supported** on Omarchy: every module, one-command install. 5K and speakers also work on CachyOS, step by step (`install/receiver-cachyos.md`) |
| iMac19,1 (2019) | Radeon Pro 570X–580X, Vega 48 | **5K and speakers work** on CachyOS (`install/receiver-cachyos.md`) and on Omarchy with kernel 7.3 (`install/receiver-omarchy.md`; tested with a Radeon 570X-class Polaris, not Vega); `igpu` is 18,3-only |
| iMac20,1 / 20,2 (2020) | Radeon Pro 5300–5700 XT (Navi) | Untested. Has Apple's T2 chip: installing Linux takes more effort (T2 kernel support, see https://t2linux.org); after that Panelin5K should be possible. CachyOS's kernel has its own 5K patch for these, gated by DMI; both active together is untested |
| iMac15,1, iMac17,1 (2014–2015), iMacPro1,1 | older Radeon / Vega | Untested, but may work after adapting the code. Named by the 5K patch as the same panel type |
| 21.5" iMacs | – | Not a 5K panel; nothing to do |

The macOS receiver (`macos-receiver.md`) runs on any of these Macs on macOS 13 or newer and is tested on the iMac18,3
and the iMac19,1; it needs none of the Linux patches.

Everything a port needs is in this repository, so a coding agent building from source should be able to adapt
Panelin5K to another iMac and Linux combination with the steps below.

### What is tied to one model
| Part | Where | Model-specific because |
|---|---|---|
| Model checks | `is_imac` in `linux/distro/omarchy/panelin5k-system.sh`, `preflight` and `check` in `linux/distro/omarchy/panelin5k-setup` | They accept `iMac18,3` only (DMI `product_name`) |
| 5K | `linux/hardware/imac-5k/5k/` | The patches are panel-generic, but they are tested on Polaris (DCE 11.2). Navi and Vega use other display code paths in `amdgpu`; check that the patches apply and that both tiles light up |
| Audio | `linux/hardware/imac-5k/audio/` | The CS8409 driver matches the codec's subsystem ID (`0x106b1000` on the 18,3 and 19,1). Speaker tuning can differ between models |
| Intel GPU, brightness | `linux/hardware/imac18-3/igpu/` | `set_os` writes the model name `iMac18,3`; the headless VBT and the `bcl100` ACPI override are built from this machine's firmware tables (`igpu/README.md`) |

### Porting to another model, step by step
1. **Read the machine:** `cat /sys/class/dmi/id/product_name`, `lspci -nn | grep -i vga`, the audio codec
   (`cat /proc/asound/card*/codec#* | head`), the kernel series.
2. **5K first, without installing:** `linux/tools/check-kernel-support.sh <version>` shows whether the patch set
   applies; then `linux/hardware/imac-5k/5k/patch-imac5k-amdgpu.sh --build-only`. Install the module only from a
   bootable snapshot. Success: one connected 5120×2880 output at 60 Hz (`hyprctl monitors`), both halves lit.
3. **If a patch does not apply:** port it as a new patch set (`KERNEL-UPDATE.md` §3; exact apply, never fuzz).
4. **Audio:** check the codec's subsystem ID against the driver; build and listen.
5. **Make the model known:** what all 27" 5K iMacs share lives in `linux/hardware/imac-5k/` (`5k/`, `audio/`);
   what only one model needs gets its own directory `linux/hardware/<model>/` (today only `imac18-3/igpu/`). Extend
   the model checks to accept the new model. A part moves into `imac-5k/` only when it is tested on two models.
6. **Measure and document:** a row in the table above, and the measurements (hardware, commit, method) in the pull
   request.

## Sender hardware
The sender needs no patches. Any machine works that has:
- a **Thunderbolt 3, 4 or 5, or USB4 port** (host-to-host Thunderbolt networking; USB-C without Thunderbolt does
  not work);
- **macOS 13 or newer** (the macOS app, `install/sender-macos.md`), or **Linux with Hyprland** (`install/sender-linux.md`).

Performance depends on the sender's CPU and GPU: 5120×2880 at 60 fps is up to 3.5 GB/s of raw pixels under full
motion. The Linux sender converts on the CPU with all cores; the macOS sender uses Metal. Measure with the receiver's
stats overlay (**O** on the iMac window).

### A sender for another desktop or OS
The only interface is the wire protocol (`../PROTOCOL.md`, golden vectors in `../protocol/vectors/`). A new sender needs:
a virtual output sized 5120×2880 (or 2560×1440 HiDPI), screen capture with damage regions, BGRA/NV12 conversion,
Thunderbolt discovery over mDNS, pairing and the channels. `linux/sender/` (Hyprland) and `macos/sender/` are the two
reference implementations. Test against the strict mock receiver (`macos/tools/mock-receiver`, Swift) or the Linux
receiver with `--backend sim --listen ADDR` before using a real iMac. `AGENT-PROMPT.md` is a ready-made brief for a coding agent.
