# panelin5k-send: the Linux sender

Extends an Omarchy (Hyprland) or CachyOS/Noctalia desktop onto a Panelin5K receiver: the iMac with `linux/receiver`, or any Mac running the macOS receiver. It speaks PROTOCOL.md v1 with **no wire change**, like the macOS sender.

Developed and tested on a laptop with a Core Ultra 9 185H (Intel Arc + RTX 4000 Ada Laptop GPU), Omarchy, Hyprland 0.56.2.

## Install (Omarchy)
```sh
linux/sender/install.sh install      # build, ~/.local/bin/panelin5k-send, user service (starts with the desktop),
                                     # "Panelin5K Sender" launcher entry, bar widget (right side), Omarchy menu entry
linux/sender/install.sh install --only firewall   # the one ufw rule (sudo): TCP 47803 in on thunderbolt0/1, so the iMac can copy files back; part of a normal install
linux/sender/install.sh status
linux/sender/install.sh uninstall    # stops it and removes every file and block it added (keys stay)
```
It needs a working `cargo`. On a machine without a rustup default, prefix the command with `RUSTUP_TOOLCHAIN=<installed toolchain>`.

On **CachyOS Hyprland** the shell is Noctalia, so the same installer detects it and installs a native Noctalia plugin instead of the Omarchy widget and menu: the bar widget, the popup panel and a `/p5k` launcher provider with the same actions. It also adds `[widget.panelin5k]` to `~/.config/noctalia/config.toml` (with a backup). See [dist/cachyos/README.md](dist/cachyos/README.md).

The service runs all the time and does nothing until the Thunderbolt cable is connected. Then:
1. It finds the iMac and connects.
2. The first time, a floating terminal asks for the code shown on the iMac.

The bar icon 󰍹 (Noctalia: a display-with-arrow, `device-desktop-share`) shows the state:

| Input | Action |
|---|---|
| Click | Opens the panel: numbers, sliders, Connect/Disconnect, Start/Stop sender |
| Middle-click | Pairing code |
| Scroll | The iMac's brightness |

The menu entry has the same actions, plus "Start at login", "Forget paired iMacs…" and the log. On Noctalia, type `/p5k` in the launcher, or search for "Panelin5K" in the global search.

`panelin5k-send ctl status|subscribe|connect|disconnect|autoconnect [on|off|toggle]|input [on|off|toggle]|pair [CODE]|brightness V|volume V [mute]|peers|forget ID|all|quit` talks to the running sender over `$XDG_RUNTIME_DIR/panelin5k-sender.sock`, with the same style of commands as the receiver's `panelin5k-ctl`. `ctl is running|connected|sending|pairing` answers with the exit code, for scripts and menus. **Auto-connect** (tick box in the panel, default on, kept in `settings.json` next to the pairing keys): when off, the sender starts idle (`off`) and waits for Connect. **Keyboard and mouse** (`ctl input`, switch in the panel, default on, kept in `settings.json`, takes effect at once): whether the receiver's keyboard and mouse may control this desktop; when off the receiver is told `disabled` and shows its switch as unavailable.

## Use by hand
```sh
cargo build --release
./target/release/panelin5k-send                 # finds the receiver over Thunderbolt (mDNS), runs until Ctrl-C
./target/release/panelin5k-send --pair          # pair again: type the 6 digits the receiver shows
./target/release/panelin5k-send --list          # receivers on the Thunderbolt link
./target/release/panelin5k-send --addr 192.168.1.156 --audio off   # development: a receiver on the LAN
```
What it does:
1. A headless Hyprland output `PANELIN5K` appears, sized like the receiver (scale 2). It is removed again when the sender stops.
2. Move windows or workspaces onto it as with any monitor.
3. Desktop audio goes to an "Panelin5K" output while streaming (`--audio sink`). The old default output comes back at exit.
4. If the receiver crashes or the cable is unplugged, the sender cleans up and reconnects (backoff 0.25/0.5/1/2 s). A `bye` from the receiver is respected: the sender exits, like the macOS sender. Pairing and protocol errors also end the run.

Several iMacs: run one instance per iMac. `panelin5k-send --instance a --receiver NAME` connects only to the receiver whose id or name contains NAME. It creates its own output `PANELIN5K-a`, audio sink `panelin5k-a` and control socket (`PANELIN5K_INSTANCE=a panelin5k-send ctl status`). With systemd: `systemctl --user enable --now panelin5k-sender@NAME` (options in `~/.config/panelin5k/sender-NAME.env`). If a monitor daemon such as hyprmoncfgd resets the new output to 1920×1080, the sender re-applies the mode and waits until it holds for 1.5 s. Tested on the Dell with one iMac (2026-11-29); the Omarchy bar widget follows the default instance only.

`--help` lists every option (`--output NAME` captures an existing monitor, `--keep-display`, `--no-cursor`, `--audio monitor|off`, `--secs`, `--once`, `--forget`, `--peers`, ...). Identity and keys are stored in `~/.config/panelin5k/sender.json` (0600).

## How it works
| Stage | File | Notes |
|---|---|---|
| Virtual display | `vdisplay.rs` | `hyprctl output create headless`, then `hyprctl eval 'hl.monitor{...}'` (Lua config, Hyprland ≥ 0.55) or `keyword monitor` (legacy). Waits until the output really has the receiver's size. |
| Capture | `capture.rs` | `ext-image-copy-capture-v1` into 4 wl_shm buffers, cursor painted in. Each buffer is handed over with the damage it still lacks, so the compositor copies only changed regions. The compositor's damage becomes the diff candidates. A static screen costs nothing (the compositor holds the capture). |
| Diff and conversion (CPU v1) | `convert.rs` | 64×64 tile diff against the previous capture (candidate tiles only). BGRA rects. NV12 with exactly the macOS `FrameEncoder` maths (BT.709 full range, 2×2 average chroma, rint). Threaded by rows. |
| Plan | `planner.rs` | 1:1 port of `RectPlanner.swift`: BGRA under 4 MiB, NV12 rects, NV12 FULL at ≥ 50 % of tiles, REFINE of lossy tiles after 50 ms quiet. |
| Pacing | `pacer.rs` | Port of `VBlankPacer.swift`: at most one frame per receiver vblank, applied 7 ms before it (`--pace-lead`, `--no-pacing`). |
| Control | `ctl.rs` | The socket, `panelin5k-send ctl`, the pairing prompt (notification + floating terminal) when there is no terminal. |
| Send | `stream.rs` | Newest capture wins (damage merged), at most `max_inflight` frames unapplied, payload buffers pooled. FULL frames become one band per stripe; other rects go largest-first onto the least-loaded part (as in `Streamer.swift`). |
| Link | `link.rs`, `discover.rs` | Adapted from `linux/tools/mock-sender`. mDNS on `thunderbolt*` (both service names, de-duplicated by id), scoped link-local, `SO_BINDTODEVICE`, pairing, auth, ping clock sync. |
| Audio | `audio.rs` | `pw-record --raw` s16 stereo 48 kHz → 240-frame packets (`--raw` is required: PipeWire 1.6 otherwise writes a big-endian AU file to the pipe, white noise on the receiver). Uses a null sink `panelin5k` set as the default (restored at exit), or the monitor of the current output. |

## Tested
- `cargo test`: 10 unit tests (planner cases, NV12 known colours, swizzle, parallel vs single conversion, tile diff).
- **Dell → macOS receiver on this repo's dev Mac, over Wi-Fi** (3456×2234, 2 stripes):
  - pairing, auth, channels, start;
  - FULL, BGRA and REFINE frames all applied;
  - the receiver's canvas showed the Dell's virtual monitor correctly (wallpaper, Waybar, cursor);
  - brightness and volume came back from the receiver;
  - the virtual display was removed at exit;
  - reconnect after a hard receiver kill worked, and a receiver `bye` was respected.

  Latency over Wi-Fi is meaningless: 11 MB full frames.
- CPU cost at 5K on the Core Ultra 9 185H (`cargo run --release --example bench`, 16 threads, powersave governor):

  | Stage | Time |
  |---|---|
  | full tile diff | 1.7 ms |
  | full NV12 frame | 11.3 ms, **4.4 ms** after a rewrite (byte-unit maths, no per-pixel divisions, no zero-fill) |
  | half band | 6.0 ms, then 2.3 ms |
  | 4 MiB BGRA rect | 0.16 ms |

  The 16.7 ms budget now has room to spare.
- **Thunderbolt to the iMac (5.5 min, before pacing):**
  - 17.5 updates/s average, 5637 applied, late 0.41 %, superseded 3.74 %;
  - recv→present p50 15.4 ms, p95 29.3 ms (commit→present p50 15.1 ms, i.e. waiting for the vblank);
  - audio 66,710 packets, 0 gaps.

  The pacer should bring commit→present down; that measurement is next.
- **Not tested yet:**
  - pacing on the real link;
  - full-motion 5K60;
  - the installer, bar widget and menu on the real desktop (validated: `omarchy-plugin-validate`, menu JSON round trip on a copy, dry run).

## Capture measurements (laptop, Hyprland 0.56.2, Intel Arc, 5120×2880 headless output, video playing)
`panelin5k-send ctl subscribe` and the per-second line now show where capture time goes: `cap_ready_ms` (request to ready: the compositor rendering and copying, plus waiting for new content), `cap_free_ms` (waiting for a free buffer), `cap_gap_ms` (our turnaround), `cap_damage_mpx` (the compositor always reports the whole 14.75 Mpx as damaged) and `age_ms_p50` (capture to hand-off).
- The sender side is not the limit: free wait 0.0 ms, turnaround 0.03 ms. Dropping the blocking round trip per frame took shared-memory capture from 37 to 41 fps.
- `examples/captest OUTPUT shm|dmabuf [secs]` captures one output with no network and reports fps and content-timestamp spacing. Same content, 8 s each: shared memory 35.3 fps (28.3 ms ready), LINEAR dma-buf 21.1–21.8 fps (46–47 ms ready). So **shared memory is the default**; `PANELIN5K_CAPTURE=dmabuf` opts in.
- Hyprland offers LINEAR, X-tiled, Tile4 and CCS-compressed modifiers (and implicit). **X-tiled dma-buf is the default capture now** (`PANELIN5K_CAPTURE=auto`, falls back to shared memory; `shm`, `xtiled`, `linear` force a mode). With the service alone and a 60 fps source it captured **60.0 fps** with 8.3-10 ms from timestamp to ready (shared memory: 45-58 fps, 16.7 ms); the probe saw 234 of 237 frame intervals at 12-20 ms. The compositor blits on the GPU instead of reading 59 MB back. The CPU reads the tiled buffer directly (`convert::Image { xtiled }`: 4 KiB tiles of 128 px x 8 rows; test `xtiled_reads_like_linear`, and a dumped frame matched a screenshot). No Vulkan was needed for this; Tile4 gave the same speed but its swizzle is much harder to read.
- **Blur was the cap.** With a 60 fps source and shared-memory capture, the service alone sent 38 fps (request to ready 26 ms). With Hyprland's blur off it captured 55 fps median (max 60, ready 18 ms); animations off alone changed nothing (37.8 fps). Not the cursor (painting it or not: same rate), not the request timing (`PANELIN5K_CAP_DELAY_US` only slowed it), not CPU (Hyprland 19 %, Firefox 10 %). A tiled X dma-buf (`PANELIN5K_DMABUF_MODIFIER=100000000000001`, probe only) was no faster than shm either.
- **`--no-blur`** turns blur off for the duration of a session and restores it at exit. Something on the Dell reloads the Hyprland config when the output appears (probably the monitor-profile tool) and turns blur back on, so a thread re-asserts it twice a second. The service takes extra options from `~/.config/panelin5k/sender.env` (`PANELIN5K_SEND_ARGS=--no-blur`). With it: 51 fps sent, 52 captured, 60 at best, e2e p50 45 ms.
- The 30.0 fps seen once was the LINEAR dma-buf build, where each frame took exactly two vblanks.

## Latency breakdown (laptop → iMac over Thunderbolt, 60 fps video, blur off, medians)
`ctl subscribe` has `seg_ms`: capture timestamp → ready (the compositor), ready → taken up, taken up → started, started → packed, packed → applied (wire plus receiver), applied → presented (waiting for the vblank). Live knobs without a restart: `panelin5k-send ctl tune pace_lead MS|pacing 0|1|inflight N`.

| Stage | Before | After pipelined bands + no diff when ≥90 % damaged |
|---|---|---|
| ts → ready (compositor) | 16.2 | 16.7 |
| ready → started (queueing) | 0.0 | 0.0 |
| started → packed | 8.0 | 6.8 |
| packed → applied | 9.2 | 6.6 |
| applied → presented | 15.0 | 12.2 |
| **end to end p50** | **46.1** | **42.0** |

Second round (same test): the NV12 conversion got an AVX2 path (bit-identical to the scalar one, test `avx2_matches_scalar`; full 5K frame 5.5 -> 2.3 ms under load), threads take small row chunks from a shared queue instead of one equal slice each (hybrid P/E cores), and a FULL frame goes out as two bands per stripe. started -> packed 6.8 -> 3.4 ms, packed -> applied 7.2 ms, **end to end p50 39.8-40.1 ms**, stalls 6-8. What is left is the compositor (ts -> ready 16.7 ms) and the receiver (applied -> presented 12.5 ms).

The pacer (when the capture rate is below 60 fps) is not a lever: lead 4, 7, 10 ms and pacing off all gave 46 ms and the same applied → presented time (that wait is the receiver's). A FULL frame is now sent band by band: band 0 is on the wire while band 1 is converted.

### X-tiled capture at 60 fps (same test, final default build)
| Stage | ms |
|---|---|
| ts → ready (compositor) | 9-10 |
| started → packed | 3.7-4.0 |
| packed → applied | 6.4-6.9 |
| applied → presented | 18.5-23.4 |
| **end to end p50, pacing off** | **41.2, 38.3, 46.6** (mean 42.0) |
| end to end p50, pacing on | 43.8, 56.6, 50.8 (mean 50.4) |

Sent 59.9-60.0 fps (min 48-51), captured 60.0. **Pacing is now off by default** (`--pace-lead MS` turns it on, `ctl tune pacing 1` live): with evenly spaced 60 fps frames the pacer held frames 4-11 ms and the receiver's applied → presented wait did not shrink. The run-to-run spread comes from the phase between the Dell's 60 Hz capture ticks and the iMac's vblank. At 60 full frames per second the receiver is the busy side (applied → presented 18-23 ms, stalls rise slowly). `ctl tune pace_lead|pacing|inflight` and `seg_ms` in `ctl subscribe` are the tools for more of this.

### What the receiver contributes (read from `linux/receiver/src/render/mod.rs` and the live lead sweep)
With the sender's frames arriving at 60 fps, applied -> presented followed the pacer lead one for one: lead 3 / 7 / 11 / 15 ms gave 19.4 / 23.4 / 27.4 / 31.2 ms, that is **lead + about 16.4 ms**. The receiver commits on arrival; Hyprland composites the newest buffer at the start of its next refresh and the flip is one refresh later (measured commit -> present 21.8-27 ms with the Mac sender). So the receiver costs one fixed refresh (~16.4 ms) plus however long the frame waited for the next composite, which depends on the phase between the Dell's 60 Hz capture tick and the iMac's vblank. That phase drifts slowly, which is why end to end moves between about 38 and 47 ms from one run to the next with identical settings. Pacing cannot help here (it only moves the wait from the receiver to the sender and applies frames `lead` ms older); a lead of 0, which is what sending on arrival gives, is the best case.

Update 2026-12-22: the receiver now presents immediately (tearing window rule, `linux/receiver/README.md`), which removes the fixed refresh and the phase wait: received → presented about 2.3 ms, end to end 23 ms flat with a 60 fps full-frame sender on the iMac19,1. The rest of this paragraph describes the composited path. What was left on that side before: (1) direct scanout does not engage on the iMac, so there was no async/tearing present; (2) phase alignment: shift the virtual display's tick against the iMac's vblank (a slow control loop on the headless output's refresh rate) to hold the best phase. Estimated gain: about 4 ms on average (best run 38.3 ms against a 42.0 ms mean), with a live mode change on the output as the cost; not built.

## Not done yet
- A Thunderbolt test of the Linux sender against the iMac (capture → present over the real link).
- A GPU path: dma-buf capture plus a Vulkan compute diff/NV12, with the CPU path as the fallback. Until then: reuse the payload buffers (no 22 MB allocation per full frame), and use LUTs for the float maths.
- Pacing is built; it still needs measuring on the link and tuning of the lead.
- A Waybar module for setups without the Omarchy or Noctalia shell.
- A `wlr-screencopy` fallback for compositors without ext-image-copy-capture; HEVC/NVENC only if the Linux↔Linux link is slower than raw needs.
- A PKGBUILD for the sender.
