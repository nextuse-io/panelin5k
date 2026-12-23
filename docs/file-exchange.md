# File exchange between the iMac and the guest computer

Status: implemented on every side. Engine: the Rust crate `linux/files` (Linux receiver, Linux sender
`--files-only`, mock sender `--files`) and `Panelin5KFiles` in the Swift protocol package (macOS sender and receiver);
in the app's setup guide, the step "File exchange" creates the folder. Tested over loopback; not yet measured on
real hardware. Wire contract: `PROTOCOL.md`
§5.7. The Windows sender uses the same engine (`linux/files`).

## Goal

One easy-to-find drop folder on each side. A file the user drops into it
appears in the peer's drop folder over the Thunderbolt link — like handing
over a USB stick. It must work macOS sender ↔ Linux receiver,
Linux sender ↔ Linux/macOS receiver, and the Windows sender.

**Exchange, not sync:** files are copied once. Deleting on one side never
deletes on the other. Editing a file after it arrived sends it again as a new
version.

## The drop folder

| | Default | Configurable |
|---|---|---|
| macOS | `~/Desktop/Panelin5K Drop` | yes, any folder (Documents suggested) |
| Linux | `~/Desktop/Panelin5K Drop` (`XDG_DESKTOP_DIR`) | yes |
| Windows | `Desktop\Panelin5K Drop` | yes |

- Auto-created on first enable; opened via a "Show drop folder" action in the
  sender menu / receiver control panel and tray.
- Desktop over Documents: the most findable default. macOS will show the standard one-time "access Desktop folder"
  prompt on the sender — mentioned in the setup guide, not a wizard step.

## Behaviour

- While a session with file exchange is up, both sides watch their folder
  (FSEvents / inotify / ReadDirectoryChangesW) and queue new and changed
  files to the peer.
- Files **and** folders are transferred; folders go recursively, mtimes are
  preserved. v1 scope: everything under the folder, flat conflict handling.
- Arrivals: notification ("Mac mini sent 3 files"), file appears once fully
  copied — written as `.panelin5k-partial-<name>` and renamed atomically.
- Progress in the sender menu / receiver tray and control panel
  ("↑ 2 files · 45%").
- Name conflicts: same name, same size and mtime → skip; otherwise the
  incoming file gets `name (from <peer name>).ext` (slow path: SHA-256).
- Loop prevention: a file we just received is not re-sent; the arrival
  (path, mtime, hash) is remembered locally. Only a later genuine local edit
  sends it back.
- Free space is checked before a transfer starts; refusal is a notification.
- If more than one peer is connected (macOS receiver, multi-sender), files
  route into `<drop folder>/<peer name>/`; with one peer, straight into the
  folder.

## Transport (protocol)

Reuses the existing patterns, additive only — `proto` stays 1, unknown-field
tolerance makes old peers ignore it:

- New capability string `files` in `hello`/`hello_ack` `caps`.
- New default port **47803** (files, TCP). New channel byte **5** in the
  channel hello, token `HMAC(session_key, "files")` — same shape as mic (3)
  and camera (4).
- Either side may open the files connection when the capability is
  negotiated; the peer answers on the same connection, so it is
  bidirectional (the video channel is not).
- Framing sketch (exact bytes in the protocol PR): every record is
  `[u32 LE length][payload]`; a payload starting with `{` is a JSON control
  message (`offer`, `complete`, `error`, `progress`), otherwise a 24-byte
  binary data header (`file_id`, `offset`, `len`) + payload bytes.
- Flow control: credit/slid-window over unacked data (start 4 MiB), sender
  stops at the window, reader acks by offset. Interrupted transfers resume
  by offset after a reconnect (v2 may skip this).
- The session owns the channel: control closing tears down files like every
  other channel.
- Traffic stays unencrypted like the rest — the threat model is the cable,
  and the peer is paired.

**Files-only sessions.** A guest may want to hand over files without using
the display. The sender sets `"files_only":true` in `hello`; the receiver
accepts the session but does **not** go fullscreen — it shows a notification
and a tray/control-panel indicator ("Mac mini connected — files"). Without
the flag, sessions behave exactly as today.

**Rejected alternative:** a sidecar SFTP service with its own auth (no
protocol change, works without a session), but it needs mounting or a file
browser UI instead of a drop folder, has a second security surface and a
second auth path. The drop-folder UX plus reuse of pairing wins.

## Off/on and privacy

- Global toggle on each side ("File exchange", plus "Show drop folder"),
  default **on** for paired peers, easy to find in both UIs. The peer is
  already trusted by pairing; arrivals are always announced with a
  notification.
- Only reachable over the Thunderbolt link (mDNS and the port stay scoped to
  the bridge/thunderbolt interfaces; the Linux firewall rule gains 47803).

## Platform notes

- **macOS sender:** non-sandboxed menu bar app; Desktop access is a one-time
  TCC prompt on first transfer. Watcher: FSEvents.
- **Linux receiver/sender:** inotify; notifications via the desktop
  integration; the folder is chosen with `--files-root`.
  - **Receiver:** `panelin5k-ctl files [on|off|toggle|open|path]` (the switch
    is remembered per sender). The same switch and an "Open the drop folder"
    button are in the Omarchy bar panel and menu, in `panelin5k-control` and
    in the tray icon menu.
  - **Sender:** `panelin5k-send ctl files [on|off|toggle|open|path]`; the
    switch is kept in `settings.json` next to the keys and applies **from the
    next connection** (the capability is offered in the hello). `--no-files`
    locks it off. The Omarchy panel and menu and the Noctalia panel and menu
    have the same "Files" switch and "Drop folder" button.
  - **Changing the folder:** `panelin5k-ctl files folder [PATH|default]`
    on the receiver (takes effect at once, kept across restarts) and
    `panelin5k-send ctl files folder [PATH|default]` on the sender (kept in
    `settings.json`, used from the next connection). `--files-root` wins and
    locks it. The panels have a **Folder…** button: a terminal prompt
    (`files folder --ask`) in the Omarchy and Noctalia panels and menus, a
    folder dialog in `panelin5k-control`, zenity or kdialog from the tray menu.
    The new folder starts empty to the engine: files already in it are offered
    to the other side, which skips identical ones.
  - **Senders and new sessions:** a sender's file engine lives only while a
    session is up, so each session starts with an empty ledger and offers what
    is in the folder (dropped while disconnected). To keep a file that arrived
    from going back after a reconnect or a restart, a sender also keeps a small
    memory file next to its settings (`files-exchanged`: path, mtime and size of
    every file received or sent, for that folder). Files still matching it are
    not offered again; an edited file no longer matches and goes across. The
    receiver's skip check tolerates an mtime difference under 1 us (NTFS keeps
    100 ns). The memory is merged: it keeps every entry that still matches a file
    on disk plus what the session received or sent. A conflict copy that turns out
    byte-identical to the file next to it is deleted again (nothing new arrived).
  - **Never exchanged, in either direction:** OS and editor bookkeeping files:
    `desktop.ini`, `Thumbs.db`, `.DS_Store`, `.localized`, `._*`, `~$*` and
    `*.tmp` (any folder depth, any case). An offer for one is answered with skip.
- **Windows sender:** `windows/core/src/files.rs` drives the shared `linux/files` engine; nothing in the wire design is
  platform-specific.

## Acceptance and measurement

- Golden vectors for the new messages; mocks extended (mock-sender
  `--files`, mock-receiver) — protocol change lands as one shared-file PR
  (PROTOCOL.md, `panelin5k_proto.h`, `gen_vectors.py`, regenerated vectors).
- Drop a 1 GB file both ways: video stays at ~60 fps on the iMac (the link
  has ~9 Gbit/s headroom over the ~11 Gbit/s video path, but a default
  transfer cap — e.g. 4 Gbit/s, configurable — guards the latency budget).
- Sleep, cable unplug/replug and receiver restart mid-transfer resume or
  restart cleanly; no partial files left visible.
