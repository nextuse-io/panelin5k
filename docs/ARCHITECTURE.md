# Architecture

Panelin5K has three layers that only meet at defined interfaces: **senders** and **receivers** talk only through the
wire protocol (`PROTOCOL.md`), and the Linux receiver depends on the **5K kernel layer** only through one stitched
5120×2880 display output. Each can be replaced or ported without touching the others.

```
SENDER (macOS: Swift · Linux: Rust)                   RECEIVER (Linux: Rust + GLES · macOS: Swift + Metal)
───────────────────────────────────                   ────────────────────────────────────────────────────
virtual 5K display (2560×1440 HiDPI logical)          fullscreen window on the 5K output
screen capture + damage (dirty) rectangles            video readers → ring buffer → in-order apply → canvas
per-frame planner:                                    present the newest canvas at vblank
  small changes → lossless BGRA rects                 audio → jitter buffer → speakers
  large/motion  → raw NV12 rects or full frames       brightness / volume of the iMac
  idle          → lossy tiles refined to lossless     keyboard + mouse → sender (optional)
audio capture → PCM packets                           Drop folder ⇄ Drop folder (optional)
        ══ Thunderbolt cable: IPv6 link-local network, one TCP connection per channel ══
```

## The link
- **Network:** the Thunderbolt cable is a point-to-point IP network (`thunderbolt0` on Linux, Thunderbolt Bridge on
  macOS). Everything uses link-local IPv6 on that interface only; nothing listens on Wi-Fi or Ethernet.
- **Discovery:** the receiver announces `_panelin5k._tcp` over mDNS on the Thunderbolt interface (`PROTOCOL.md` §2).
- **Security:** pairing once by numeric comparison over X25519 (the iMac shows a 6-digit code that the sender's user
  types), then every session authenticates with the stored key (§4). Only one sender is served at a time.
- **Channels** (§3): one **control** connection (JSON messages: session, frame feedback, clock sync, display controls,
  input, file exchange), 1–4 **video** stripes (binary frame parts, part `i` on stripe `i % stripes`), one **audio**
  connection; optional **input**, **mic**/**camera** and **files** channels when both sides offer the capability.

## Video
- **No video codec on the main path.** Frames are raw pixels: lossless **BGRA** rectangles for small changes (text,
  cursor), **NV12** (4:2:0, BT.709 full range) rectangles or full frames for large changes and motion. A static screen
  is refined back to lossless BGRA, so still text is pixel-exact. A full 5K frame in NV12 is 22 MB; 60 per second is
  about 10.6 Gbit/s, which Thunderbolt 3 carries.
- **Ordering:** frames have a sequence number and are applied strictly in order; the receiver presents only the newest
  applied canvas (§6.5). Any protocol violation ends the session instead of showing a wrong picture.
- **Pacing:** the receiver reports frame applied/presented times and its vblank; the sender times capture so frames
  arrive a few milliseconds before the receiver's next vblank (§5.2, §5.3).
- **Receiver rendering (Linux):** EGL/GLES 3.2 on the iMac's Radeon, a persistent 5120×2880 canvas texture, uploads
  from a persistently mapped buffer the network readers receive into directly. Details: `linux/receiver/README.md`.

## Audio, controls, input, files
- **Audio:** 48 kHz PCM in 5 ms packets; the receiver keeps a small jitter buffer and corrects clock drift (§7).
- **Brightness and volume:** set from either side and kept in sync both ways (§5.4). The Windows sender does not link the volume: the iMac's and the PC's are independent.
- **Keyboard and mouse:** the receiver can forward its keyboard and mouse to the sender as USB HID usages and
  normalised pointer positions; a fixed release chord always gives them back (§5.5).
- **File exchange:** a Drop folder on each side; files move over the same cable (§5.7, `docs/file-exchange.md`).

## Linux receiver on the iMac: the system layers
| Layer | Where | What it does |
|---|---|---|
| 5K kernel patches | `linux/hardware/imac-5k/5k/` | The iMac's panel is two tiles; patched `amdgpu` drives both and, for Hyprland, stitches them into one 5120×2880 output (`amdgpu.tiled_stitch=1`). Built on the user's machine for the exact kernel; patch sets per kernel series in `patches/stacks`. |
| Audio | `linux/hardware/imac-5k/audio/` | Patches and speaker names for the CS8409 speaker driver (DKMS, fetched from upstream). Shared by the 27" 5K iMacs, like `5k/`. |
| iGPU and brightness | `linux/hardware/imac18-3/igpu/` | Intel iGPU as a render node and full-range brightness. iMac18,3 only. |
| Distro adapters | `linux/distro/<distro>/` | Bootloader (Limine), kernel source and compiler for the 5K build, Thunderbolt networking at boot, desktop integration, pacman hooks that rebuild the 5K module after kernel updates. |
| Receiver | `linux/receiver`, `linux/control`, `linux/tray` | Daemon and renderer; GTK control app; tray icon. Distro- and hardware-neutral. |
| Installer | `install.sh`, `linux/distro/omarchy/panelin5k-setup` | Stages: preflight, system modules, receiver, desktop integration, firewall, update hooks; `verify`, `repair`, `remove`. |

## Senders
- **macOS** (`macos/`): `CGVirtualDisplay` for the virtual 5K screen, ScreenCaptureKit for capture, Metal compute for
  tile diff and pixel packing, Network.framework bound to the Thunderbolt interface. One app for sender and receiver.
- **Linux** (`linux/sender`): a headless Hyprland output as the virtual screen, capture with
  `ext-image-copy-capture-v1` (only damaged regions are copied), the same planner as the macOS sender. Details: `linux/sender/README.md`.
- **Windows 11** (`windows/`): a virtual 5K monitor from an IddCx driver (our own, or the signed Virtual Display Driver),
  Desktop Duplication capture, GPU tile diff and NV12 conversion, the Linux sender's frame loop (compiled from
  `linux/sender/src`), a tray app, a display service and its own setup program. Details: `windows/README.md`.

## Extending it
New senders and receivers implement `PROTOCOL.md` and pass the golden vectors (`protocol/vectors/`), then test against
the mocks (`linux/tools/mock-sender`, `macos/tools/mock-receiver`). New kernels: `docs/KERNEL-UPDATE.md`. Other
distributions: `docs/other-distros.md`. With a coding agent: `docs/AGENT-PROMPT.md`.
