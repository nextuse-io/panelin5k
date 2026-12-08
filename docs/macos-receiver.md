# Panelin5K Receiver for macOS

A receiver that runs on **macOS** instead of Linux, so any Mac can act as the display (tested on the 2017 iMac18,3 and the 2019 iMac19,1): an Intel iMac on its last supported macOS (the iMac18,3 stops at macOS 13 Ventura), an Apple silicon iMac, or a MacBook. It speaks the same protocol as `linux/receiver` (PROTOCOL.md v1, **no wire change**), so the existing macOS sender connects to it unchanged.

Code: `macos/receiver/Panelin5KReceiver`. Users get it as the receiver role of the one Panelin5K app (`macos/app/Panelin5K`).

## Layout
| Part | Contents |
|---|---|
| `Panelin5KReceiverCore` (library, display-free) | `ReceiverServer` (listeners, Bonjour, session, channels, liveness, teardown), `Frames` (rect parsing, in-order assembly, validation), `Stats` (ported `SkipClassifier`, `stats` message), `Audio` (jitter buffer + AVAudioEngine), `Controls` (brightness, volume), `Store` (paired senders, log) |
| `Panelin5KReceiverUI` (library) | `MetalCanvas` (canvas, kernels, presenting, vblank), `DisplayWindow` (full-screen window, idle/pairing screens, overlay, control strip), `ReceiverUI` (`ReceiverModel`, menu bar `ControlPanel`, settings, sleep prevention) |
| `Panelin5KReceiverApp` (`Panelin5KReceiver` executable) | Thin development host with command-line settings (`-bindHost ::1` for loopback tests). Users get the receiver as a role of the one `Panelin5K.app` (`macos/app/Panelin5K`) |
| Tests | `swift test`: assembler, parser, skip classifier (same cases as `linux/receiver/src/stats.rs`), stats fields |

It depends on the shared Swift protocol package (`macos/sender/Panelin5KProtocol`, golden-vector tested). That package's minimum is now macOS 13 for this reason; the sender itself stays at 14.

## Parity with linux/receiver
| Linux receiver | macOS receiver | State |
|---|---|---|
| Listeners only on `thunderbolt*` (`SO_BINDTODEVICE`), follow the interface | `requiredInterface` = Thunderbolt Bridge (`bridge0`, setting `interface`), follows it with `NWPathMonitor`; `-bindHost ::1` for development | built; **cable untested** |
| mDNS `_panelin5k._tcp`, TXT per §2, `busy` follows the session | `NWListener.service`, same TXT keys, re-registered on busy changes | built; **untested over Bonjour** |
| hello, pairing with full-screen code, 10 s lockout, auth, start, ping/pong, 3 s liveness, error/bye, one sender | same | **tested** (loopback, real sender) |
| Channel tokens, part `i` on stripe `i % stripes`, strict in-order apply, fatal violations | same; payload received once into a shared-storage `MTLBuffer` | **tested** (unit + loopback) |
| `frame_applied`, `frame_presented` (wp_presentation), `vblank`, `stats` once a second | same; presented time from `MTLDrawable.presentedTime` (already CLOCK_UPTIME_RAW), vblank from `CVDisplayLink`; identical `stats` fields | **tested** |
| superseded vs late (`SkipClassifier`), session/render/audio summary log lines | ported 1:1, same unit cases | **tested** |
| GL canvas, NV12 BT.709 full range, bilinear centre-sited chroma, BGRA swizzle | Metal compute kernel, same maths; canvas drawn to a `CAMetalLayer` (Display P3) and presented at once (newest wins) | **tested** (canvas snapshot checked) |
| Idle screen, full-screen pairing code, stats overlay (O), control strip (top edge / F1) | SwiftUI on top of the Metal layer, same keys | built; **not checked by eye** |
| Window on its own workspace, reveal on pairing/session, idle inhibitor | own full-screen Space (or "cover the screen"), display picker, reveal on pairing/session, `IOPMAssertion` against display sleep while connected | built; **not checked by eye** |
| Brightness (logind backlight), volume (wpctl), two-way sync with dead-band and hold-off | brightness of a **built-in** panel (DisplayServices), default-output volume and mute (CoreAudio); same dead-band/hold-off; external monitors report no brightness, so the sender hides that slider | built; **untested** |
| Audio: jitter buffer 12/80 ms, gap fill, drift drop, stats | same algorithm, AVAudioEngine on the default output | packets tested (0 gaps); **not checked by ear** |
| GTK "Panelin5K Control" | menu bar panel: status, receiving, overlay, display, cover mode, show/hide, brightness/volume, paired computers + Forget, Disconnect, login item, log | built |
| File exchange: drop folder, `files` capability, files-only session, `panelin5k-ctl files` | same engine as the macOS sender (`Panelin5KFiles` in the protocol package): panel switch "File exchange", Show drop folder / Change… / Default, progress, arrival notification, files-only sessions keep the screen as it is; the switch and folder are the app-wide `FilesSettings`; setup step "File exchange" creates the folder (Desktop prompt) | loopback **tested**, real cable **untested** |
| Control socket + `panelin5k-ctl` (status JSON, subscribe, commands) | — | **todo** |
| Log file, `--dump-canvas` | `~/Library/Logs/Panelin5K/receiver.log` (rotated at 5 MB), `-dumpCanvas PATH -dumpAfter S` | built |
| Installer (`panelin5k-setup`), hardware/distro layers | not needed: an app bundle; universal build for Intel Macs (`macos/BUILDING.md`) | built |

## Use it
Install the app (signed build from the author, or your own build: `macos/BUILDING.md`, universal for an Intel iMac) and choose **Receiver** in the setup guide. The menu bar icon appears and the screen shows "Waiting for a Mac". Settings in the menu can switch the role later (the app restarts).
On the sending Mac, connect the Thunderbolt cable; the receiver appears in Panelin5K's list like a Linux iMac does. The first time, the receiver shows a 6-digit code to type on the sender.

Development: run the `Panelin5KReceiver` development binary with `-bindHost ::1` and connect `panelin5k-send --host ::1` to it, like the mock-receiver test in `macos/BUILDING.md` §4.

## Known gaps
- Not yet tested over a real Thunderbolt cable between two Macs (Bonjour, `bridge0` binding, unplug and replug, full-screen Space, brightness and volume, audio by ear).
- Not yet tested on an Intel iMac with macOS 13.
- No control socket or `panelin5k-ctl`-compatible CLI yet.
- Latency on the real link: presenting with `CAMetalDisplayLink` (macOS 14+) or direct-to-display in full screen is still to be tried.
