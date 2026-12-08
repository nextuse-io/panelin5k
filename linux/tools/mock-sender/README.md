# mock-sender

A Rust CLI that speaks Panelin5K protocol v1 as a **sender**, with synthetic content, so the receiver can be driven without a Mac.

```sh
cargo build --release
./target/release/mock-sender --addr fe80::1c2b:...%thunderbolt0 --secs 30        # full NV12 canvas every frame
./target/release/mock-sender --addr 10.0.0.2 --mode rects --secs 30              # grey canvas + bouncing BGRA box deltas
./target/release/mock-sender --addr ... --pair                                    # first run: prints the code, type the iMac's digits
```

What it does: hello, pairing (X25519 numeric comparison, key stored 0600 in `~/.config/panelin5k/mock-sender.json`), auth, `stripes` video connections (frame parts sent round-robin per PROTOCOL.md §6.5) plus an audio channel (240-frame s16 stereo 48 kHz packets paced on absolute time: silence, or `--tone HZ [--tone-gain G]` for a sine capped at 0.2; `--no-audio` to skip), `start`, then frames paced at `--fps` with `max_inflight` flow control. Clock sync uses 8 pings at start and 1/s after (min-RTT of 16). It prints a line per second (sent/applied/presented rate, Gbit/s, end-to-end and apply latency from `frame_presented`/`frame_applied`) and a summary.

`--pace-lead MS` paces sends from the receiver's `vblank` messages (each frame starts MS ms before the vblank it targets, PROTOCOL.md §5.2) instead of free-running at `--fps`. Pong receive times are taken in the reader thread, so the clock offset is not skewed by the pacing sleep.

Content: `full` renders scrolling colour bars (full-range BT.709) plus an 8-digit frame counter into a 5120×2880 NV12 canvas, split into `--parts` bands. `rects` sends one FULL grey frame, then a BGRA rectangle covering the old and new position of a 512×512 box each frame.

Tests: `cargo test` runs the sender against an in-test receiver stub that implements the receiver side (pairing, auth, channel tokens, stripe reassembly, strict in-order apply, feedback): pairing then reconnect with the stored key, full 5K striped frames with flow control, and rejection of a bad `auth_ok` MAC. `--sas any` skips the code comparison (tests only).

Not covered yet: HEVC frames, `set_brightness`/`set_volume`, reconnect backoff, running against the real receiver.

Display controls: `--set-brightness V` and `--set-volume V[:mute]` send a 100/s ramp (20 steps from 0.5 s in, ending at V) so the receiver's coalescing is exercised. Received `brightness`/`volume` messages and the receiver's audio stats are printed (unless `--quiet`).
