# Panelin5K Wire Protocol, version 1

Status: **draft v1**. Shared contract between the macOS sender (`macos/sender`), the Linux sender (`linux/sender`) and the receiver (`linux/receiver`).

**Changing this file:**
- Open a PR that updates this file, `protocol/c/panelin5k_proto.h`, `protocol/gen_vectors.py` and the regenerated `protocol/vectors/*` **together**.
- Bump `PROTO_VERSION` for any incompatible change.

**Conventions:**
- MUST, SHOULD and MAY are used as in RFC 2119.
- **All binary integers are little-endian.** Both hosts are little-endian, so no byte swapping is needed in the hot path.
- `ns` means nanoseconds on the *local* monotonic clock:
  - macOS: `clock_gettime_nsec_np(CLOCK_UPTIME_RAW)`, the same base as `mach_absolute_time` converted to ns.
  - Linux: `CLOCK_MONOTONIC`.
- Clocks are reconciled with ping/pong (§5.3).

---

## 1. Roles and topology
- **Receiver**: the iMac running the receiver (`linux/receiver`). It owns one display canvas the size of the panel, 5120×2880, and **serves at most one sender at a time**.
- **Sender**: the macOS or the Linux sender. It creates a virtual display the size of the receiver's canvas, captures it, and streams it.
- **Link**: a direct Thunderbolt cable carrying IP networking.
  - macOS uses `bridge0` (Thunderbolt Bridge).
  - Linux uses `thunderbolt0` (`thunderbolt_net`), or any other `thunderbolt*` interface.
  - **Addressing is IPv6 link-local** with scope ID. IPv4 169.254/16 MAY be used as a fallback.
- **Binding:**
  - The receiver MUST bind its listeners only to addresses of Thunderbolt interfaces (`SO_BINDTODEVICE` on Linux). It MUST NOT listen on `0.0.0.0` or on `::` across all interfaces.
  - The sender MUST scope its connections to the Thunderbolt interface (`IP_BOUND_IF` / `NWParameters.requiredInterface`).

## 2. Discovery
The receiver advertises mDNS/DNS-SD service type `_panelin5k._tcp` on the control port, **on Thunderbolt interfaces only**. For one release after the rename it also advertises the old type `_omarclink._tcp`, and senders browse both. The same receiver can therefore appear twice, so senders MUST de-duplicate by the TXT `id`.

TXT keys (all strings):

| key | example | meaning |
|---|---|---|
| `v` | `1` | protocol version |
| `id` | `6f1c…` (UUID, lowercase, hyphenated) | stable receiver ID |
| `name` | `iMac 5K` | display name |
| `w`, `h` | `5120`, `2880` | canvas size in pixels |
| `hz` | `60` | native refresh rate |
| `fmt` | `nv12,bgra,hevc` | supported payload formats (§6.3, §6.4) |
| `vp` | `47801` | video port |
| `ap` | `47802` | audio port |
| `fp` | `47803` | files port (§5.7) |
| `busy` | `0` / `1` | set while a sender is connected |

Default ports:

| Port | Channel |
|---|---|
| 47800 | control (TCP) |
| 47801 | video (TCP, one or more stripe connections) |
| 47802 | audio (TCP) |
| 47803 | files (TCP, §5.7) |

## 3. Connections and channel order
1. The sender opens the **control** connection and runs the handshake (§4): hello, then pairing or auth.
2. After `auth_ok`, the sender opens `stripes` video connections and one audio connection. Each one starts with a **channel hello** (§3.1).
3. Video and audio connections whose token doesn't verify MUST be closed immediately.
4. **Socket options**, every connection:
   - `TCP_NODELAY` on.
   - Send and receive buffers of at least 8 MiB on video.
   - Keepalive: 2 s idle, 1 s interval, 3 probes.
5. If the control connection closes, the receiver MUST tear down all of that session's channels.

### 3.1 Channel hello: 64 bytes, first bytes on every video and audio connection

| off | size | field | value |
|---|---|---|---|
| 0 | 8 | magic | ASCII `PLCHAN01` |
| 8 | 1 | channel | 1 = video, 2 = audio, 3 = mic, 4 = camera (§5.6; sent to the audio port), 5 = files (§5.7; sent to the files port) |
| 9 | 1 | stripe_index | 0..stripe_count-1 (0 for audio and files) |
| 10 | 1 | stripe_count | as negotiated (1 for audio) |
| 11 | 5 | reserved | 0 |
| 16 | 16 | session_id | from `auth_ok` |
| 32 | 32 | token | §4.4 |

## 4. Control channel: framing, handshake, security

### 4.1 Framing
Each message is `[u32 LE length][UTF-8 JSON object]`.
- `length` counts only the JSON bytes and MUST be at most 1 MiB.
- Every object has a string field `"t"`, the message type.
- Unknown types MUST be ignored. Unknown fields MUST be ignored.
- Binary values use **standard base64 with padding**.
- 16-byte IDs are UUID strings in JSON.

### 4.2 Hello
```
S→R {"t":"hello","proto":1,"sender_id":"<uuid>","name":"Mac mini","os":"macos",
     "caps":["nv12","bgra","hevc"],"max_stripes":4}
R→S {"t":"hello_ack","proto":1,"receiver_id":"<uuid>","name":"iMac 5K",
     "display":{"w":5120,"h":2880,"hz":60,"bits":8,"colorspace":"display-p3","ppi":218},
     "caps":["nv12","bgra","hevc"],"stripes":2,"max_inflight":2,
     "paired":true,"receiver_nonce":"<b64 16B>"}
```
- `stripes` is the receiver's choice, from 1 to `max_stripes`.
- If the receiver is busy, it replies `{"t":"error","code":"busy"}` and closes.
- If `proto` doesn't match, it replies `{"t":"error","code":"proto"}`.
- The hello MAY carry `"files_only":true` (§5.7): the session is used only for
  file exchange. The receiver then answers `hello_ack` as usual; the sender MUST
  NOT send `start`, MUST NOT open video or audio connections, and the receiver
  does not show the display canvas. The session still occupies the one-sender
  slot. A receiver that does not know the field ignores it (and then waits for
  `start`, which the sender must not skip on a normal session).

### 4.3 Pairing (when `paired` is false)
This is numeric-comparison pairing over X25519: the sender's user types the code the iMac displays. A man-in-the-middle would produce different codes, so the comparison fails.

```
S→R {"t":"pair_begin","sender_pub":"<b64 32B>","sender_nonce":"<b64 16B>"}
R→S {"t":"pair_offer","receiver_pub":"<b64 32B>","pair_nonce":"<b64 16B>"}
     receiver shows the 6-digit SAS full-screen
     (user types the digits on the sender; sender compares with its own SAS)
S→R {"t":"pair_confirm","mac":"<b64 32B>"}
R→S {"t":"pair_done","mac":"<b64 32B>"}   or   {"t":"error","code":"pair_failed"}
```

Both sides compute:
```
shared     = X25519(own_priv, peer_pub)                                    (32B)
transcript = SHA256("PanelLink pair v1" || sender_id[16] || receiver_id[16]
                    || sender_pub[32] || receiver_pub[32]
                    || sender_nonce[16] || pair_nonce[16])
sas        = (u32_BE(HMAC_SHA256(shared, "sas" || transcript)[0..4]) mod 1000000)
             as a 6-digit, zero-padded decimal string
psk        = HKDF_SHA256(ikm=shared, salt=transcript, info="PanelLink psk v1", L=32)
pair_confirm.mac = HMAC_SHA256(psk, "sender-confirm"   || transcript)
pair_done.mac    = HMAC_SHA256(psk, "receiver-confirm" || transcript)
```

Rules:
- `sender_id` and `receiver_id` are the 16 raw UUID bytes. String literals are ASCII bytes with no terminator.
- **If the typed code doesn't match its own SAS**, the sender sends `{"t":"pair_cancel"}` and closes.
- **The receiver aborts after one bad `pair_confirm`.** It MUST then refuse pairing for 10 s.
- On success, both sides store `psk` keyed by the peer ID:
  - receiver: `~/.config/panelin5k/peers.json`, mode 0600;
  - sender: the Keychain on macOS, or a file with mode 0600 on Linux.
- After `pair_done`, the sender continues with auth (§4.4), using `receiver_nonce` from `hello_ack`.

### 4.4 Auth (every session)
```
S→R {"t":"auth","sender_nonce":"<b64 16B>",
     "mac":"<b64 HMAC_SHA256(psk, "auth-sender" || receiver_nonce || sender_nonce)>"}
R→S {"t":"auth_ok","session_id":"<uuid>",
     "mac":"<b64 HMAC_SHA256(psk, "auth-receiver" || sender_nonce || receiver_nonce)>"}
     or {"t":"error","code":"auth_failed"}  (receiver forgets nothing; sender may re-pair)

session_key  = HKDF_SHA256(ikm=psk, salt=receiver_nonce || sender_nonce,
                           info="PanelLink session v1", L=32)
video_token(i) = HMAC_SHA256(session_key, "video" || u8(i))
audio_token    = HMAC_SHA256(session_key, "audio")
files_token    = HMAC_SHA256(session_key, "files")
```
- The sender MUST verify the `auth_ok` MAC.
- Video and audio payloads are **not encrypted**. The threat model is other devices on any network, not someone tapping the cable. Control messages are also unencrypted; they carry nothing secret.

## 5. Control messages after auth

### 5.1 Session
| t | dir | fields |
|---|---|---|
| `start` | S→R | `w`,`h` (canvas size the sender will send, MUST equal `display.w/h` in v1), `hz` |
| `started` | R→S | (none). The receiver is ready for frames. |
| `bye` | both | `reason` (string) |
| `error` | both | `code`, `msg` |

### 5.2 Frame feedback, used for flow control and pacing
| t | dir | fields |
|---|---|---|
| `frame_applied` | R→S | `seq`, `rx_ns` (receiver clock, last byte received), `applied_ns` |
| `frame_presented` | R→S | `seq`, `present_ns` (receiver clock; flip completion / `wp_presentation` timestamp) |
| `vblank` | R→S | `period_ns`, `last_ns` (receiver clock). Sent at least once a second. |

**Flow control:** the sender MUST NOT have more than `max_inflight` frames sent but not yet `frame_applied`.

**Pacing:** the sender SHOULD time each capture or send so frames are applied ahead of the receiver's next vblank: **about 6–9 ms** on the iMac/Hyprland receiver (measured), since the compositor needs the commit about 4.5 ms early. That needs the clock offset (§5.3). Guidance only; the wire format is unchanged.

Not every applied frame is presented: the receiver presents the newest applied frame at each vblank, so intermediate ones are skipped.

### 5.3 Clock sync
```
S→R {"t":"ping","t1":<sender ns>}
R→S {"t":"pong","t1":..,"t2":<receiver ns at receive>,"t3":<receiver ns at send>}
sender: t4 = now; offset = ((t2 - t1) + (t3 - t4)) / 2   (receiver - sender)
        rtt = (t4 - t1) - (t3 - t2)
```
- Send a ping every 1 s, and 8 in a row at session start.
- Use the offset from the sample with the **minimum RTT** in a sliding window of 16.
- The two clocks drift apart (measured −39 ppm between a Mac mini M6 and an iMac19,1; tens to hundreds of ppm are normal), so that offset is up to 16 s stale. Senders SHOULD correct for drift, e.g. a line fitted through the low-RTT samples of the last minute, and use the offset at the frame's capture time (the macOS sender does this). Guidance only; the messages are unchanged.
- **End-to-end latency** of frame `seq` = `present_ns - (capture_ts_ns + offset)`.

### 5.4 Display controls
| t | dir | fields |
|---|---|---|
| `set_brightness` | S→R | `value` 0.0–1.0 |
| `brightness` | R→S | `value` (sent on change and after `started`) |
| `set_volume` | S→R | `value` 0.0–1.0, `muted` bool |
| `volume` | R→S | `value`, `muted` |
| `stats` | R→S | free-form object, about every 1 s (fps, drops, latency p50/p95, Gbit/s), for the sender UI |

### 5.5 Input: the receiver's keyboard and mouse drive the sender (optional capability `input`)
Both sides list `input` in `caps` (`hello`, `hello_ack`) before it is used. All messages travel on the control connection, are optional, and an unknown `t` is ignored as always. Coordinates and codes are layout-independent: the sender applies its own keyboard layout.

| t | dir | fields |
|---|---|---|
| `input_state` | S→R | `on` (the sender will inject input), `why` (when `on` is false: `accessibility`, `disabled`, `secure`, …), `rel` (optional, default false: the sender understands `input_rel`). Sent after `started` and on every change. |
| `input_active` | R→S | `on`: the receiver starts or stops forwarding. Lets the sender show an indicator. |
| `input_ptr` | R→S | `x`,`y`: absolute pointer position, 0..65535 across the sender's display (the canvas). |
| `input_rel` | R→S | `dx`,`dy`: relative motion in 1/65535 of the sender display's width and height. Sent instead of `input_ptr` (after one initial `input_ptr`) when `input_state` had `rel: true`; the sender moves the cursor from where it is, across all of its screens. |
| `input_btn` | R→S | `b` (1 left, 2 right, 3 middle, 4 back, 5 forward), `d` (pressed). |
| `input_scroll` | R→S | `dx`,`dy`: 1/120 of a wheel notch; positive `dy` scrolls down, positive `dx` right. |
| `input_key` | R→S | `u` USB HID usage, `p` usage page (7 keyboard, 12 consumer; default 7), `d` pressed. Modifiers are ordinary keys (0xE0..0xE7). |
| `input_release` | R→S | Release every key and button now. |

- The receiver sends nothing until `input_state` with `on: true` has arrived, and stops with `input_release` followed by `input_active` with `on: false` when the user switches control off, the window loses focus, or the session ends.
- The sender MUST also release everything it has pressed when the control connection closes, and MUST drop input that arrives while it has refused (`on: false`).
- Moves are coalesced by the receiver (at most one `input_ptr` per 4 ms; `input_rel` deltas are summed in the same window).
- Only an authenticated, paired session can send input (all control messages after `auth_ok`).

### 5.6 Microphone and camera: the receiver's devices become virtual devices on the sender (optional capabilities `mic`, `camera`)
The receiver lists `mic` and/or `camera` in `hello_ack` `caps` when it has the hardware. The sender (which exposes a virtual microphone or camera) uses a device only when the receiver lists it. Data flows **receiver to sender**, but the sender still opens every connection.

| t | dir | fields |
|---|---|---|
| `capture_request` | S→R | `kind` (`mic` or `camera`); camera: `w`,`h`,`fps` (hints, default 1280x720@30); mic: `rate` (48000), `ch` (1 or 2). Sent when an app opens the virtual device. |
| `capture_state` | R→S | `kind`, `on` (the receiver captures), `why` when not (`disabled`, `no_device`, `busy`). Sent in answer to each request and whenever it changes (for example the user turns the toggle off). |
| `capture_stop` | S→R | `kind`: the last app closed the virtual device. |

Flow: the sender sends `capture_request`; the receiver answers `capture_state`. When `on` is true the sender opens a **capture channel**: a connection to the audio port that starts with a channel hello (§3.1) with `channel` 3 (mic) or 4 (camera), `stripe_index` 0, `stripe_count` 1 and token `HMAC(session_key, "mic")` or `HMAC(session_key, "camera")`. The receiver then writes packets on that connection; the sender only reads. `capture_stop`, or closing the connection, ends the capture. Without a request the receiver captures nothing: both are **off by default** on the receiver and enabled per sender by the user, and the receiver shows an indicator while capturing. The sender MUST close both capture channels when the session ends.

- Mic packets use the audio header and PCM of §7 (`s16le`, 5 ms), timestamped with the receiver's clock.
- Camera frames use §7.1. Timestamps (`capture_ts_ns`) are in the receiver's clock; the sender converts with the offset from §5.3.

### 5.7 File exchange (optional capability `files`, files port)
Both sides list `files` in `caps` (`hello`, `hello_ack`) before it is used. Each side watches its
**drop folder** and copies new and changed files into the peer's drop folder. It is an **exchange,
not a sync**: files are copied once, deletes are never propagated, and a file that arrives is not
sent back unless the local copy is edited afterwards. The exact folder is a local choice
(default `~/Desktop/Panelin5K Drop`); only the wire behaviour is specified here.

**Connections.** After `auth_ok`, either side MAY open a **files connection** to the peer's files
port (default 47803, TXT `fp`), starting with a channel hello (§3.1) with `channel` 5 (files),
`stripe_index` 0, `stripe_count` 1 and token `files_token` (§4.4). Unlike video, a files connection
is bidirectional: the side that opened it sends its files and the peer answers on the same
connection. A side that only has files to receive does not open a connection. Both directions are
independent: each side opens at most one files connection per session. A bad hello or token closes
the connection at once. When the session ends, both files connections close (§3.5).

**Records.** After the channel hello, the connection carries **records**:

| off | size | field |
|---|---|---|
| 0 | 4 | length (u32 LE; counts only the payload bytes below, MUST be ≥ 1 and ≤ 4 MiB + 17) |
| 4 | 1 | kind: 0 = JSON control message, 1 = file data |
| 5.. | | payload |

- **kind 0**: the rest is one JSON object as in §4.1 (UTF-8, ≤ 1 MiB, `t` field, unknown `t` and
  unknown fields ignored).
- **kind 1**: the rest is a **data header** (16 bytes) followed by data bytes:

  | off | size | field |
  |---|---|---|
  | 0 | 4 | file_id (u32, unique per connection, starts at 1) |
  | 4 | 8 | offset (u64, byte offset in the file) |
  | 12 | 4 | data_len (u32, 1..4 MiB) |

  payload length = `1 + 16 + data_len`.

**JSON messages** (every one on a kind-0 record; both sides may send where marked):

| t | dir | fields |
|---|---|---|
| `file_offer` | sender of the file | `id` (u32), `path` (string), `size` (u64), `mtime_ns` (u64; the file's mtime), `base_mtime_ns` (optional u64) |
| `file_accept` | receiving side | `id`, `offset` (u64: continue here; 0 = from the start) |
| `file_skip` | receiving side | `id`: the peer already holds an identical file (`size` and `mtime_ns` match) |
| `file_done` | sender of the file | `id`: last byte sent |
| `file_ok` | receiving side | `id`: the file is complete in the drop folder |
| `file_ack` | receiving side | `id`, `offset`: everything below `offset` is written to disk |
| `file_error` | both | `id` (optional), `code` (`bad_path`, `no_space`, `io`, `aborted`), `msg` |

Flow, one file at a time per connection:
1. The sender sends `file_offer`. `path` is relative to the drop folder, `/`-separated, MUST NOT
   be empty, start with `/` or `..`, or contain control characters. `size` 0 is allowed (empty
   file, no data records).
2. The receiving side answers `file_accept` (with the resume offset, normally 0), `file_skip`, or
   `file_error` (`no_space`, `io`).
3. On `file_accept` the sender writes data records from `offset` on, in order. **Flow control:**
   the sender MUST NOT have more than 8 MiB of unacked data per connection; the receiving side
   sends `file_ack` as data lands on disk, at least every 4 MiB.
4. The sender sends `file_done` after the last byte. The receiving side finishes the file — it
   writes to `.<name>.panelin5k-partial` in the target folder and renames atomically — and answers
   `file_ok`, or `file_error` if something failed (the partial file is removed then).
5. Name conflicts: if the target file exists with the same `size` and `mtime_ns`, the receiving
   side may answer `file_skip` instead of accepting. If it exists with different content, the
   incoming file is stored as `<stem> (from <peer name>)<ext>` (the tag goes before the
   extension: `notes.txt` becomes `notes (from iMac).txt`) and still answered `file_ok` —
   **unless the incoming file is an edit of the receiver's copy**, in which case it replaces it:
   - `base_mtime_ns` present and equal to the `mtime_ns` the receiver last sent for `path`:
     the sender is editing a version that round-tripped through it (it received that file
     from the receiver earlier);
   - or the receiver has received `path` before (the sender re-edits a file it gave us).
   Both sides learn this locally, from their own arrival and push ledgers; nothing else about
   the file's history goes over the wire.

The receiver of files MUST resolve the path inside its drop folder only, MUST reject `bad_path`
paths, and MUST create missing subdirectories. Either side MAY send `file_error` with
`code: "aborted"` at any time; the sender then stops that file. A stalled transfer (no bytes and
no records for 30 s while a file is open) closes the files connection.

A **files-only session** (`hello` with `"files_only":true`) is only for file exchange: the sender
runs the handshake, then only pings to keep the session alive, and MAY open a files connection.
The receiver MUST NOT wait for `start` or video connections, does not show the canvas, and SHOULD
make the connection visible in its control panel.

Reserved for v2: `clipboard_*`, `mode_change`.

## 6. Video channel
After the channel hello, the sender writes **frame parts**. In v1 the receiver writes nothing on video connections; feedback goes over control.

### 6.1 Frame part header: 64 bytes
| off | size | field | notes |
|---|---|---|---|
| 0 | 4 | magic | ASCII `PLFR` |
| 4 | 1 | version | 1 |
| 5 | 1 | kind | 1 = RECTS, 2 = HEVC_PARAMS, 3 = HEVC_AU |
| 6 | 2 | flags | bit0 FULL (frame covers the whole canvas), bit1 REFINE (lossless refinement after motion), bit2 IDR |
| 8 | 8 | seq | frame sequence, u64 |
| 16 | 8 | capture_ts_ns | sender clock, the capture timestamp of the content |
| 24 | 8 | send_ts_ns | sender clock, when the part was handed to the socket |
| 32 | 2 | canvas_w | |
| 34 | 2 | canvas_h | |
| 36 | 2 | part_index | 0..part_count-1 |
| 38 | 2 | part_count | at least 1 |
| 40 | 2 | rect_count | rectangles in this part (0 for HEVC kinds) |
| 42 | 2 | reserved | 0 |
| 44 | 4 | payload_len | bytes after this header belonging to this part |
| 48 | 16 | reserved | 0 |

### 6.2 RECTS payload
The payload is `rect_count` times `[rect descriptor (16B)][data]`, with no padding between entries.

| off | size | field |
|---|---|---|
| 0 | 2 | x |
| 2 | 2 | y |
| 4 | 2 | w |
| 6 | 2 | h |
| 8 | 1 | format: 1 = NV12, 2 = BGRA8, 3 = P010 (reserved, v2) |
| 9 | 3 | reserved, 0 |
| 12 | 4 | data_len |

Rectangles MUST lie inside the canvas and MUST NOT overlap within one frame. The sum of `16 + data_len` over all rectangles MUST equal `payload_len`.

### 6.3 Pixel formats
**NV12, 8-bit 4:2:0:**
- `x`, `y`, `w` and `h` MUST be even.
- Data is the Y plane (`w*h` bytes, rows tightly packed, top to bottom), followed by the interleaved CbCr plane (`w*(h/2)` bytes: Cb,Cr pairs, `w/2` pairs per row, `h/2` rows).
- `data_len = w*h*3/2`.
- **Matrix: BT.709, full range** (Y 0–255, CbCr centred on 128), applied to the display's encoded (P3) RGB values.
- Sender chroma: the average of each 2×2 block (centre siting). Receiver: bilinear chroma upsampling (no nearest-neighbour).

**BGRA8:**
- Data is `w*h*4` bytes in B,G,R,A order, rows tightly packed. Alpha is ignored.
- Lossless. Use it for small rectangles such as text and the cursor.

**Bandwidth guide:** a full 5120×2880 NV12 frame is 22,118,400 bytes, which is 10.62 Gbit/s at 60 fps.

### 6.4 HEVC kinds (fallback path)
- **`HEVC_PARAMS`**: the payload is Annex-B VPS, SPS and PPS. It MUST be sent before the first `HEVC_AU` and before every IDR.
- **`HEVC_AU`**: the payload is one Annex-B access unit, Main profile, 8-bit 4:2:0, no B-frames. The decoded picture **replaces the whole canvas**.
- `HEVC_PARAMS` uses the `seq` of the AU that follows and counts as part of that frame. `part_count` covers both.

### 6.5 Frame semantics: these rules keep the canvas correct
1. **Sequence numbers**: `seq` starts at 1 each session and increases by exactly 1. The sender MUST NOT skip a number. If it drops a capture, it **merges that capture's damage** into the next frame it sends.
2. **First frame**: frame 1 MUST be FULL. So must any frame the receiver requests with `{"t":"request_full"}` (R→S), which the receiver may send at any time, for example after an error.
3. **Stripes**: part `i` of a frame is sent on stripe `i % stripes`. Parts can arrive out of order across stripes.
4. **Applying**: a frame is complete when all `part_count` parts have arrived. The receiver MUST apply frames to its canvas **strictly in `seq` order**, every frame, because rectangles are deltas.
5. **Presenting**: at each vblank, the receiver presents the newest fully applied canvas, then sends `frame_presented` for that frame.
6. **Switching paths**:
   - After an HEVC AU, the canvas holds the decoded picture, and further RECTS apply on top of it.
   - When motion stops, the sender SHOULD send REFINE frames (lossless rectangles) until the canvas matches the source exactly.
7. **Errors**: a malformed part (bad magic or version, `payload_len` over 64 MiB, a rectangle out of bounds) is fatal for the session. The receiver sends `error` and closes everything.

## 7. Audio channel
After the channel hello, the sender writes packets made of a 32-byte header and PCM data.

| off | size | field |
|---|---|---|
| 0 | 4 | magic ASCII `PLAU` |
| 4 | 1 | version 1 |
| 5 | 1 | format: 1 = s16le, 2 = f32le |
| 6 | 1 | channels (2) |
| 7 | 1 | reserved 0 |
| 8 | 4 | sample_rate (48000) |
| 12 | 4 | seq (u32, wraps) |
| 16 | 4 | frames (samples per channel in this packet) |
| 20 | 8 | capture_ts_ns (sender clock, the first sample) |
| 28 | 4 | payload_len (`frames * channels * bytes_per_sample`) |

- Samples are interleaved.
- Recommended packet size: 240 frames (5 ms).
- The receiver uses `capture_ts_ns + offset` for drift correction, with a target delay of about 20–40 ms.
- Video is **not** held back to match audio (lowest latency wins). Audio is played at its target delay.

### 7.1 Camera frame header: 32 bytes, followed by `payload_len` bytes

| off | size | field |
|---|---|---|
| 0 | 4 | magic ASCII `PLCM` |
| 4 | 1 | version 1 |
| 5 | 1 | codec: 1 = MJPEG (one complete, self-contained JPEG per frame; the Huffman tables are present) |
| 6 | 2 | reserved 0 |
| 8 | 2 | width (u16) |
| 10 | 2 | height (u16) |
| 12 | 4 | seq (u32, wraps) |
| 16 | 4 | reserved 0 |
| 20 | 8 | capture_ts_ns (receiver clock) |
| 28 | 4 | payload_len (1..16 MiB) |

The receiver drops a frame rather than let the connection back up: the newest frame always wins.

## 8. Timeouts and liveness
- **Control**: if either side receives nothing for 3 s, it treats the session as dead. Ping traffic keeps the channel alive.
- **Cable unplug**: the receiver sees `thunderbolt0` carrier loss and MUST tear down at once.
- **Reconnect**: the sender retries discovery and connection with backoff of 0.25 s, 0.5 s and 1 s, then 2 s maximum.

## 9. Golden vectors
- Golden vectors live in `protocol/vectors/`, generated by `python3 protocol/gen_vectors.py`, which uses the Python standard library only.
- `protocol/vectors/vectors.json` describes every vector: inputs and expected hex.
- **Every implementation MUST have unit tests** that:
  - encode the inputs and match the bytes exactly;
  - decode the bytes and match the inputs;
  - reproduce the crypto outputs (SAS, PSK, MACs, session key, tokens).
