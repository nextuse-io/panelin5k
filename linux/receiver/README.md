# panelin5k-receiver

The receiver daemon: everything in PROTOCOL.md except putting pixels on the glass.

- **Listeners** only on `thunderbolt*` interfaces (`SO_BINDTODEVICE`, one set per interface, started/stopped as interfaces appear). With no Thunderbolt interface it listens on nothing. `--listen ADDR` binds one explicit address for development and tests.
- **mDNS** `_panelin5k._tcp` (TXT per PROTOCOL.md §2) enabled on Thunderbolt interfaces with carrier only; the `busy` key follows the session.
- **Control**: hello, pairing (X25519 numeric comparison; the code is shown through `Ui::show_sas`, locked for 10 s after a bad confirm), auth (stored PSK in `~/.config/panelin5k/peers.json`, 0600), start, ping/pong, 3 s liveness, `error`/`bye`. One sender at a time (`busy`).
- **Channels**: video/audio connections must present a valid channel hello token; part `i` must arrive on stripe `i % stripes`.
- **Frames**: parts are reassembled per `seq` and applied to the `Canvas` strictly in order. Fatal protocol errors (bad header, rect out of bounds, skipped or repeated seq, first frame not FULL, wrong stripe) send `error` and tear the whole session down. `frame_applied` goes out per frame; `frame_presented`, `vblank` and a once-a-second `stats` come from the backend and reporter.
- **Teardown**: control close, 3 s silence, a fatal error, or carrier loss on the interface the session arrived on (polled every 100 ms from sysfs) closes every channel and frees the sender slot.

The display side is the `backend::Backend` trait (one `Canvas` per session plus an optional presenter). `SimBackend` validates every rectangle and simulates vblank, so the daemon runs and is tested without the renderer.

## GL renderer (`src/render/`, feature `gl`, default on; `--backend gl|sim|auto`)
- **Window**: fullscreen xdg-shell toplevel on the 5K output (buffer 5120×2880 at scale 2), opaque, cursor hidden. EGL/GLES 3.2 on the Radeon (radeonsi); `wayland-client` with the system libwayland, EGL/GLES/wayland-egl bound by hand (`gles.rs`).
- **Canvas**: persistent RGBA8 5120×2880 texture + FBO, row 0 = top. NV12 rects are uploaded to R8/RG8 staging textures and drawn into the canvas with the BT.709 full-range shader (luma `texelFetch`, chroma bilinear at the centre-sited position, clamped to the rect). BGRA rects go through an RGBA8 staging texture and a swizzle draw (alpha ignored). No colour-space conversion (the canvas holds P3-encoded RGB).
- **Receive path**: each video reader asks the backend to `lend` ring space for the part's payload and `recv`s straight into the 128 MiB persistently mapped, coherent PBO (`GL_EXT_buffer_storage`). No per-part allocation, no zeroing, and no copy in `apply`. The ring is a FIFO of `Lease`s: allocations go at the tail, frees may come in any order (different stripe threads; parts dropped at teardown), and space returns once the head is free. `lend` never blocks. If the ring is full, the reader falls back to a recycled heap buffer from a `BufPool` (`Payload::Heap`, also the sim backend's path), and `apply` copies that one into the ring, waiting at most 200 ms before uploading from client memory instead, so a slow stripe cannot deadlock the ring. Apply order is unchanged: parts are still reassembled and applied strictly by `seq`.
- **Thread hand-off**: `Canvas::apply` runs on the daemon's frame thread, strictly in order. It validates the frame, points every rect at its bytes in the ring (copying only heap fallbacks), then sends the render thread a small `Upload` (offsets + rect list) over a channel and pokes an eventfd. The render thread polls the Wayland fd and the eventfd, applies every upload in order as it arrives (`glTexSubImage2D` from the PBO + draw), fences it, and frees ring space when the fence signals. Without `GL_EXT_buffer_storage` it falls back to owned copies uploaded from client memory.
- **Presenting**: the newest applied canvas is committed as soon as it is applied (not at the next frame callback: Hyprland sends that right after compositing, so waiting costs a refresh); idle screens refresh on frame callbacks, at least every 100 ms during a session. Each commit carries a `wp_presentation` feedback; presented feedback (clock converted to CLOCK_MONOTONIC if the compositor's clock differs) becomes `frame_presented {seq, present_ns}`, updates the session `Stats`, and a `vblank {period_ns, last_ns}` goes out once a second. Superseded commits come back `discarded`. Frames that were applied but never shown are split into **superseded** and **late** (see "Stats" below).
- **Screens**: idle ("waiting for sender"), full-screen pairing code (`Ui::show_sas`, 6 digits ~720 px tall), and the stats overlay (`DISPLAY 59.98 HZ  UPDATES 60.0/S  APPLIED 61.0/S`; applied/presented/superseded/late; recv-to-present p50/p95; Gbit/s and the share received straight into the PBO; copy/submit/GPU ms). The overlay is **off by default**; toggle it from a control panel (below), with **O** on the display window, or start with `--overlay` (debugging). Text is a built-in 5×7 bitmap font.
- **Control strip**: hidden; it slides in when the pointer reaches the top edge (and stays while the pointer is on it, 2.5 s after) or with **F1** (until F1, Esc or Hide). Status on the left, buttons Overlay / Disconnect / Hide on the right; the cursor is shown only while the strip is.
- **Window**: app id `panelin5k` (Hyprland class), so a window rule can make it fullscreen from the first map and put it on its own workspace (`../distro/omarchy/desktop-integration.sh`). While a Mac is connected the window holds a `zwp_idle_inhibitor_v1`, so the iMac does not blank or lock over the Mac's screen.
- **Debug**: `--dump-canvas SEQ:PATH[:X,Y,W,H]` writes the canvas as PNG after frame SEQ; `--dump-screens PREFIX` writes the idle/SAS/session window (1/4 scale). Each session logs a `render summary` line. `examples/render_bench.rs` drives the renderer in-process (no network); `linux/tools/render-check/run.sh` pairs and streams the mock sender against the GL daemon on loopback.

### Measured on the iMac18,3 (Radeon Pro 575, Hyprland 0.56, Mesa 26.2.5), 2026-11-22
| Run | fps presented | dropped | recv→present p50/p95 | per frame |
|---|---|---|---|---|
| `render_bench full 20` (in-process, free-running 60.000 Hz) | 58.5 (1200 applied in 20.5 s incl. tail) | 8 (0.67 %) | 25.1 / 27.9 ms | frame-thread copy 3.04 ms p50, render submit 0.04 ms, GPU done 1.52 ms p50 / 2.24 p99 |
| `render_bench full 20 60 paced` (apply 9 ms before vblank) | 58.4 (60/s while streaming) | 1 (0.08 %) at lead 6 ms | 23.1 / 23.3 ms at lead 9 ms | same |
| `render_bench rects 20` (BGRA box deltas) | 58.6 | 8 (0.67 %) | 21.4 / 34.6 ms | copy 0.15 ms, GPU 0.51 ms |
| daemon + mock-sender `rects 20 --pace-lead 6` (loopback) | 58.9 (60/s steady) | 5 (0.42 %), all in the first 3 s, 0 after | 21.5 / 21.5 ms; mock e2e 22.7 / 22.7 ms | copy 0.15 ms, GPU 0.43 ms |
| daemon + mock-sender `full 20` (loopback) | 51.0 (sender-bound, see below) | 3 (0.29 %) | 16.8 / 24.1 ms; mock e2e 46.6 / 55.0 ms | copy 3.46 ms, GPU 1.63 ms, 9.05 Gbit/s |

- Full frames over loopback cannot reach 60 fps on this 4-core machine even with `--backend sim` (37–40 fps): mock-sender rendering plus 2×22 MB loopback copies are the limit, not the renderer. The in-process bench shows the renderer sustains 60 fps full-frame NV12.
- Composited (before the immediate present below): Hyprland takes a commit at its next composite and flips one refresh later; a frame must be committed with its GPU work done about 4.5 ms before a vblank to make that vblank (bench lead 7 ms: 37.8 ms, lead 8–9 ms: 22–23 ms). Drops come from an unpaced 60.000 Hz source beating against the 59.98 Hz panel (two frames in one composite); vblank pacing removes them.
- NV12→RGB checked on a full-canvas dump of mock frame 120: 118,771 sampled pixels away from bar edges within ±1 of the reference formula; chroma edges are bilinear (two-pixel 3/4–1/4 blend), the frame counter reads 00000120.
- `ZERO_COPY` is never reported (composited).

```sh
cargo build --release
./target/release/panelin5k-receiver --listen 127.0.0.1 --no-mdns        # dev: then run mock-sender against it
./target/release/panelin5k-receiver                                      # production: Thunderbolt interfaces only
cargo test                                                               # unit tests + 11 integration tests with the real mock-sender (audio/controls off there)
```

Threads, not tokio: a handful of long-lived connections and a hot receive path that wants plain blocking reads. Link watching polls sysfs instead of rtnetlink.

## Stats
- **superseded**: applied, then replaced by a newer frame before any refresh could show it. This is harmless. It happens when the sender produces more frames than the panel refreshes (61–63 fps capture against 59.98 Hz, REFINE bursts).
- **late**: arrived in time to be shown, but the refresh repeated an older frame and the next refresh already showed a newer one. This is a visible stutter.
- **How late is computed** (`stats::SkipClassifier`):
  - P is presented at `t_P`, the next presented frame S at `t_S`, `n = round((t_S - t_P) / refresh)`.
  - If `n == 1`, every skipped frame P<k<S is superseded.
  - Otherwise k is late if `applied_k + min_latency <= t_S - refresh`, where `min_latency` is the session's fastest apply→present. At most `n - 1` frames are late; the rest are superseded.
  - The sim backend presents the newest frame at every tick, so it never reports late frames.
- **Display refresh** comes from `wp_presentation` (59.98 Hz on the iMac). **Updates/s** counts new frames presented per second. A static screen shows 59.98 Hz with few updates/s, which is not low fps.
- **Active time** is the reporter seconds in which at least one frame was applied. Averages over the session use active time only.
- **Log lines**:
  - Each session logs `session summary: <sender>: Ts total, As active, Is idle; U updates/s over active time, display refresh H Hz; applied/presented/superseded/late`.
  - The GL backend also logs a `render summary` with the same fields plus timings.
- **`stats` message**: one per second (PROTOCOL.md §5.4, free-form). Fields:

| Field | Meaning |
|---|---|
| `refresh_hz` | display refresh (0 until known) |
| `updates_per_s` | new frames presented per second in this interval (`presented_fps` is kept as an alias) |
| `applied_fps` | frames applied per second |
| `superseded`, `late` | counts in this interval (`dropped` = their sum, kept for compatibility) |
| `active` | true if any frame was applied in this interval |
| `gbit_s`, `recv_to_present_ms_p50`, `recv_to_present_ms_p95` | as before |
| `session_s`, `active_s`, `idle_s` | session time so far, and the active and idle parts of it |
| `active_updates_per_s` | presented frames per active second, over the session |
| `total_applied`, `total_presented`, `total_superseded`, `total_late` | session totals |

## Control socket and panels (`src/ctlsock.rs`, `src/panel.rs`)
The receiver always has a GUI control panel; all of them use one local socket, `$XDG_RUNTIME_DIR/panelin5k.sock` (mode 0600; `--control-socket PATH`, `PANELIN5K_SOCK`, `--no-control-socket`). Newline-delimited JSON: a request is words (`overlay toggle`) or `{"cmd":"overlay","arg":"toggle"}`; every answer is one line `{"ok":true,...}` / `{"ok":false,"error":...}`.

| Command | Effect |
|---|---|
| `status` | `state` (`off`/`idle`/`pairing`/`connected`), `receiving`, `overlay`, `sender {id,name}`, `pairing {sender,code}`, `refresh_hz`, `updates_per_s`, `recv_to_present_ms_p50/p95`, `gbit_s`, `late`, `session_s`, `audio {playing,delay_ms,packets,underruns,drops,gaps}`, `brightness`, `volume {value,muted}`, `workspace` (saved), `workspace_now`, `peers`, `backend`, `listen`, `log_file`, `pid`, `version` |
| `subscribe` | a status line at once, on every change (polled every 100 ms) and at least once a second |
| `overlay on\|off\|toggle` | the stats overlay |
| `receiving on\|off\|toggle` | off: ends the session with `bye`, refuses new senders (`busy`), withdraws mDNS; the daemon keeps running |
| `disconnect` | ends the session; the sender gets `bye` before its channels close |
| `workspace [WS]` | `3`, `special`, `special:NAME`, `NAME`: moves the window (`hyprctl dispatch 'hl.dsp.window.move(...)'`) and saves it in `settings.json`; applied again at the next start |
| `brightness [V]`, `volume [V] [mute\|unmute\|toggle-mute]` | `0.4`, `40%`, `+5%`, `-0.05`; the same logind/wpctl paths as `set_brightness`/`set_volume`, so a connected Mac's sliders follow (polling) |
| `peers`, `forget ID\|all` | paired senders (names and last seen from `peer-info.json`); forgetting the connected one disconnects it |
| `quit`, `ping`, `help` | |

The installers put the window on workspace 9 by default. A hidden special workspace is shown by the receiver itself when a pairing code or a new session needs to be seen (`hypr::reveal`).

Frontends (all optional except the GTK app, which works on any desktop):
- `panelin5k-ctl` (this crate): every command, `--json`, `is running|receiving|overlay|connected|pairing` (exit status for menu conditions), `waybar [--follow]` (Waybar / Omarchy-shell module JSON: `text`, `tooltip` with sender/Hz/latency/levels, `class` = state). Brightness/volume work without a running receiver too.
- **Panelin5K Control** (`../control`, GTK4): live status, receiving and overlay switches, workspace, brightness/volume sliders, paired computers with Forget, Disconnect, Open log, Run verify, Start/Stop receiver (the `panelin5k-receiver.service` user unit, else the binary).
- In-window control strip (above), the Omarchy shell plugin, the Omarchy menu entry and the Waybar module (`dist/` and `../distro/omarchy/desktop`, installed by `../distro/omarchy/desktop-integration.sh`).
- `linux/tools/control-check/run.sh` drives a GL receiver + mock-sender through the socket and takes screenshots.

## Display controls (`src/controls.rs`)
- **Brightness**: `set_brightness {value}` maps 0..1 linearly onto 0..`max_brightness` of `--backlight DEV` (default `acpi_video0`, else the first `/sys/class/backlight` entry; with the omarchy-imac18-3 `macos` module that is the full 500-nit range, max 100). A value above 0 never rounds to 0. It is applied without root through logind, `Session.SetBrightness("backlight", DEV, raw)` via `busctl`, on the user's graphical session (`User.Display`, so it also works when the daemon was started over SSH, where `brightnessctl` fails because the SSH session has no seat); `brightnessctl` is the fallback.
- **Volume**: `set_volume {value, muted}` runs `wpctl set-volume @DEFAULT_AUDIO_SINK@ <v>` (clamped to 0..1) and `wpctl set-mute` when the mute state changes.
- **Coalescing**: requests only replace a pending value; the worker applies the newest at most every 50 ms per control (a 100/s ramp of 20 values applies 5). The control loop never blocks on it.
- **Reporting, both ways**: `brightness {value}` and `volume {value, muted}` go out right after `started` (current levels) and after each applied change. Changes made on the iMac itself (Omarchy's brightness/volume keys, the `autobright`/wluma module, other apps) are picked up by polling every 400 ms (sysfs `actual_brightness`, `wpctl get-volume`) and sent too. No echo loops: a control is not polled for 1 s after the sender changed it, and differences below a dead-band (brightness 0.015, volume 0.006, which also absorbs raw/2-decimal rounding) are not reported.
- wluma is running on this iMac and adjusts the backlight after a change (a set to 0.50 settled at 0.47 a moment later); that change is reported to the sender like any other.
- `--no-controls` ignores `set_*` and reports nothing.

## Audio playback (`src/audio.rs`)
- The audio reader pushes each packet (s16le or f32le converted to s16, the stream's rate/channels) into a jitter buffer. A writer thread feeds a long-lived `pw-cat --playback --raw --format s16 --latency 10ms` child (node `panelin5k-audio`, default sink) through its stdin pipe. The writer is clocked by the sound card: it keeps about 10 ms in the pipe (measured with `FIONREAD`, pipe size 16 KiB) and pulls a 5 ms chunk from the jitter buffer whenever the pipe runs below that.
- **Jitter buffer** (`--audio-buffer T,M`, default 12,80 ms): playback starts, and restarts after an underrun, once T ms are queued. An underrun (queue ran dry while playing) pads with silence and rebuffers. Above M ms the oldest audio is dropped back to T. If the queue never fell below T + 8 ms for a whole second (sender clock fast, backlog), the surplus is dropped once. `seq` gaps are counted and filled with the same length of silence; late or duplicate packets are dropped. This is simple drift handling; a resampler can replace it later.
- pw-cat starts with the first packet (the backlog that builds while it starts is trimmed to T), stops after 3 s without packets and at session end. If it cannot start, the daemon retries every 5 s and keeps receiving.
- `--no-audio`: audio is received and counted, not played.
- **Delay**: `audio_delay_ms` is an estimate, jitter buffer + pipe + 2 × the 10 ms pw-cat quantum (pw-top shows the node at quantum 480, the ALSA sink driver at 256). Measured on loopback with a 440 Hz tone: queue 10–20 ms, pipe 10 ms, so about **40–50 ms** from packet arrival to the speaker, 0 ERR in pw-top. It is not measured acoustically.
- **Stats** (added to the `stats` message; session totals except the gauges):

| Field | Meaning |
|---|---|
| `audio_playing` | pw-cat is running |
| `audio_packets`, `audio_gaps` | packets received; packets missing from the `seq` sequence |
| `audio_underruns`, `audio_silence_ms` | times the queue ran dry while playing, and the silence inserted |
| `audio_drops`, `audio_dropped_ms` | overflow/trim drops plus late/duplicate packets, and the audio dropped |
| `audio_queue_ms`, `audio_pipe_ms`, `audio_delay_ms` | jitter-buffer level, pw-cat pipe level, delay estimate (gauges) |

- The overlay shows `AUDIO DELAY ~N MS (QUEUE Q)  UNDERRUNS  DROPS  GAPS`, and each session logs an `audio summary` line.

## Log file
`--log-file PATH` appends the log to PATH (creating parent directories; `~/` is expanded) and still writes to stderr. Suggested default for runs started from a terminal:
```sh
panelin5k-receiver --backend gl --overlay --log-file ~/.local/state/panelin5k/receiver.log
# later, over SSH:
grep -E "session summary|render summary|WARN|ERROR" ~/.local/state/panelin5k/receiver.log
```

## Measured on the iMac (Hyprland 0.56.2)
| Run | Before (heap payload, copy in apply) | After (recv into PBO) |
|---|---|---|
| frame-thread copy per full NV12 frame | 3.04–3.3 ms | 0.00 ms (100 % of bytes received into the PBO) |
| rx→commit p50 | 3.3–3.7 ms | 0.25–0.36 ms |
| `render_bench full 10 60 paced`, `LEAD_MS=6`: recv→present p50/p95 | 37.4 / 37.5 ms (misses the vblank by one refresh) | **19.4 / 19.6 ms** |
| Smallest apply lead that still makes the vblank | about 8 ms (lead 8: 22.1 ms, lead 7: 37.7 ms) | about 5.5 ms (lead 6: 19.4 ms, lead 5: 35.1 ms) |
| Daemon + mock-sender `full 12 --pace-lead 6` (loopback) | 52.5 fps (frame thread was the limit), mock apply p50 24.1 ms | **58.1 fps (60/s steady)**, mock apply p50 15.9 ms |
| Daemon + mock-sender `full 12` (unpaced) | recv→present p50 25.0–26.4 ms, mock apply p50 16.5–23.1 ms | 23.8–31.1 ms (phase-dependent, see below), mock apply p50 15.0–15.2 ms |

- **Unpaced latency depends on phase.** A free-running 60.000 Hz source beats against the 59.98 Hz panel, so commit→present lands at about 20 ms or about 33 ms depending on phase. The paced bench is the like-for-like comparison: about 3 ms off the path.
- **Stats check** (mock-sender `rects --fps 75`): 751 applied, 597 presented, 153 superseded, 1 late. With `full` at 60 fps: 10 superseded (the 60.000 against 59.98 Hz beat), 0 late.

## Immediate (tearing) present (default since 2026-12-22)
The integration's window rule asks Hyprland to flip each new receiver frame as soon as it is committed: `allow_tearing = true` plus `immediate = true` on the `panelin5k` rule (`linux/distro/omarchy/desktop/hypr/panelin5k.lua`, `panelin5k-plain.lua`). Composited, a commit waited for the next composite and was shown one refresh later, which cost one full refresh (about 16.4 ms) plus a phase wait that sweeps 0 to 16.7 ms as a 60.000 Hz source beats against the 59.98 Hz panel.

Measured on an iMac19,1 (Radeon RX 470, Hyprland 0.57.2), receiver binary unchanged (configuration change only), a sender streaming 60 fps full-screen video as full NV12 frames over Thunderbolt (MTU 60000), 100 s per run:

| | Composited | Immediate |
|---|---|---|
| recv→present p50 / p95 | 22.6 / 33.4 ms | 2.34 / 2.46 ms |
| End to end p50 (per second) | 30 to 52 ms, saw-tooth | 23.0 to 24.0 ms, flat |
| End to end p50 (whole run) | 41 to 44 ms | 23.2 ms |
| Superseded / late | 27 / 0 of 5476 | 0 / 0 of 5464 |

- No tear line was visible by eye in moving full-screen video, including across the stitched panel's two halves.
- Tearing only engages while the receiver window is fullscreen and visible (`hyprctl monitors` shows `tearingBlockedBy:` empty). Static pictures cannot tear visibly: an unchanged frame flips to the same pixels.
- `allow_tearing` is Hyprland's master switch. Only windows that ask for tearing tear (this rule, or a game's `wp_tearing_control` hint), so a game that asks will tear too. To go back to composited presentation, drop `immediate = true` from the rule.
- To try it at runtime without the integration: `hyprctl eval 'hl.config({ general = { allow_tearing = true } })'` and `hyprctl eval 'hl.window_rule({ name = "p5k-immediate", match = { class = "^(panelin5k)$" }, immediate = true })'`.
- Not yet measured: the iMac18,3 (Radeon Pro 575), CachyOS, and a Mac sender with immediate present.

## Direct scanout (experiment, runtime only, restored afterwards)
- **Setting it**: Hyprland 0.56.2 uses the Lua config, so `hyprctl keyword` is refused. Set it with `hyprctl eval 'hl.config({ render = { direct_scanout = N } })'`. The original value is 0.
- **Results**:

| `render:direct_scanout` | `hyprctl monitors` | Bench result |
|---|---|---|
| 0 (default) | `directScanoutBlockedBy: user settings` | paced lead 6: 19.4 / 19.6 ms, about 57 updates/s |
| 1 | blocked by nothing, but `directScanoutTo: 0`; ZERO_COPY never reported | Hyprland logs `Modesetting eDP-1` 30–50 times a second, switching its primary swapchain between XR30 (its 10-bit composite) and XR24. `drmModeAddFB2` fails on the client buffer ("Buffer failed to import to KMS"). With a 10-bit (XRGB2101010) window buffer: 29 updates/s, 24 % late, recv→present 70–78 ms. With an 8-bit buffer: about 57 updates/s, unpaced 33 ms against 23 ms at 0 (one run each, phase-dependent, so not conclusive). Never faster. |
| 2 | `directScanoutBlockedBy: content type` (needs a `wp_content_type` hint) | same as 0 |

- **Why it fails**: the iMac's stitched 5K connector (`amdgpu.tiled_stitch`) runs on buffers aquamarine allocates modifier-less ("GBM: Using modifier-less allocation"). The renderer's Mesa EGL window buffers are not importable to KMS there, so scanout is attempted and abandoned every frame.
- **What engaging it would need** (not small):
  - Our own swapchain of GBM buffers (linear/modifier-less, XRGB8888 5120×2880), attached via `zwp_linux_dmabuf_v1` and rendered through EGLImage FBOs.
  - Possibly a matching bit depth or colour-management state (the output runs `bitdepth = 10`, `cm = dp3`).
  - For mode 2, a content-type hint.
- **Recommendation**: keep `render:direct_scanout = 0`. Do not set it in `hyprland.conf`/`hyprland.lua`, because 1 makes things worse on this machine. If the receiver ever owns a dmabuf swapchain, try it again.
- `PANELIN5K_EGL_BITS=10` (experiment) picks a 10-bit window config. The default is now an exact 8-bit RGB, no-alpha match, chosen deterministically; until now the first `eglChooseConfig` result was taken. At `direct_scanout = 0` the two are identical in latency and GPU time.

**Not done / not verified:** the 1 h soak and the unplug/replug recovery in under 2 s need the real cable; tearing with the immediate present was checked by eye on the iMac19,1 only (none seen); the overlay key toggle was not pressed (only `--overlay` was exercised over SSH); 60 fps full-frame end to end needs the real sender over Thunderbolt; `set_brightness`/`set_volume` and audio playback (sections above), tested with mock-sender on loopback only; HEVC is refused (`caps` are `nv12,bgra`).
