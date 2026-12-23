# Panelin5K: instructions for coding agents


Panelin5K turns a 27-inch 5K iMac (iMac18,3, iMac19,1) into a 5120×2880 @ 60 Hz external display over Thunderbolt, while the iMac stays a full computer. A **sender** (macOS, Linux with Hyprland, or Windows 11) captures a virtual screen and sends it; a **receiver** (Linux or macOS on the iMac) shows it. They meet only at the wire protocol.

## Read first
| What | Where |
|---|---|
| What it is, install (table "Which path fits your machine"), layout | `README.md` |
| The wire contract (the only interface between sender and receiver) | `PROTOCOL.md`, `protocol/c/panelin5k_proto.h`, `protocol/vectors/` |
| A new sender or receiver (other OS, distro, hardware) | `docs/AGENT-PROMPT.md` |
| A new kernel version for the 5K patches | `docs/KERNEL-UPDATE.md`, `docs/KERNEL-SUPPORT.md`, `linux/hardware/imac-5k/5k/patches/README.md` |
| Another Linux distribution | `docs/other-distros.md`, `linux/distro/*/README.md` |
| Another iMac model or sender hardware | `docs/other-hardware.md` |
| User install guides | `docs/install/` (receiver Omarchy and CachyOS, sender Linux and macOS) |
| Linux code | `linux/CLAUDE.md`, `linux/receiver/README.md`, `linux/sender/README.md` |
| macOS code, building the app yourself | `macos/CLAUDE.md`, `macos/BUILDING.md` |
| Windows code (sender app, IddCx driver), building it yourself | `windows/CLAUDE.md`, `windows/README.md`, `windows/BUILDING.md` |
| File exchange (Drop folder) design | `docs/file-exchange.md` |

## Build and test
```sh
python3 protocol/gen_vectors.py --check                        # golden vectors are current
cargo test --locked --manifest-path linux/protocol/Cargo.toml  # likewise linux/receiver, linux/sender, linux/files
for t in linux/tools/test-*.sh; do bash "$t"; done             # installer and hook tests, no root needed
cd macos/sender/Panelin5KSender && swift test                  # on a Mac; see macos/CLAUDE.md
cd windows && cargo test --locked                               # on Windows 11; see windows/CLAUDE.md
```

## Rules
- **Protocol changes** update together, in one change: `PROTOCOL.md`, `protocol/c/panelin5k_proto.h`, `protocol/gen_vectors.py` and the regenerated `protocol/vectors/`. Bump `PL_PROTO_VERSION` if the change is incompatible. Every implementation passes every golden vector.
- **Test against the mocks** (`linux/tools/mock-sender`, `macos/tools/mock-receiver`) before needing the real other side.
- **Kernel patches:** never commit or publish compiled kernel modules (`.ko`) or kernel binaries; the GPL-2.0 patches are built on the user's machine. Apply patches exactly (no fuzz); a new kernel series gets a new patch directory (`docs/KERNEL-UPDATE.md` §3).
- **Receiver:** listen only on Thunderbolt interfaces; run as the user, not root; apply frames strictly in `seq` order.
- **Installers:** every change they make is recorded and removable; ask before anything that touches the boot setup or kernel modules, and take a snapshot first where the system supports it.
- **Editions:** the Mac and Windows apps in this repository are the open-source editions. Code that is not in this repository is reached through neutral hooks, never named here (`macos/CLAUDE.md`, `windows/CLAUDE.md`).
- **Third-party code** needs attribution in `THIRD_PARTY_NOTICES.md` and its licence in `LICENSES/`.

## Quality bar
- 5120×2880 at a steady 60 fps under full motion.
- End-to-end latency below 30 ms.
- Pixel-exact text when the picture is static.
- Measure, don't guess: state hardware, commit and method with any performance claim.
