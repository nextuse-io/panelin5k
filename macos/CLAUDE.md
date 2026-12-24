# macos/: the macOS app (sender and receiver)

One menu-bar app for macOS 13 and newer that acts as a **sender** (this Mac sends its picture to the iMac) or a
**receiver** (this Mac, e.g. an iMac on its last supported macOS, shows a sender's picture). How to build, bundle and
sign it: `BUILDING.md`.

## Layout
| Path | Contents |
|---|---|
| `sender/Panelin5KProtocol` | SwiftPM library: wire, control and crypto. Passes the golden vectors. |
| `sender/Panelin5KSender` | `Panelin5KSenderCore` (virtual display, capture, Metal encoder, planner, session, streamer), `Panelin5KSenderUI` (menu: `AppModel`, `MenuView` on `SenderController`), `panelin5k-send` CLI |
| `receiver/Panelin5KReceiver` | macOS receiver (`../docs/macos-receiver.md`): `Panelin5KReceiverCore`, `Panelin5KReceiverUI`, a receiver-only development binary |
| `app/Panelin5K` | The app: role choice, setup guide and Settings (`Panelin5KSetup`, unit-tested); library `Panelin5KApp` links both UIs; thin executable `Panelin5K`; `Packaging/` holds `Info.plist` and the icon |
| `tools/mock-receiver` | Strict protocol-checking receiver for testing senders over loopback (`BUILDING.md` §4) |

## Build and test
```sh
cd macos/sender/Panelin5KProtocol && swift test
cd macos/sender/Panelin5KSender && swift test && swift build -c release
cd macos/receiver/Panelin5KReceiver && swift test
cd macos/app/Panelin5K && swift test
```
End to end without an iMac: sender against the mock receiver on `::1` (`BUILDING.md` §4). File exchange: the same
with `panelin5k-send --files-only`.

## Key APIs and rules
- **Virtual display**: `CGVirtualDisplay`, a private API. Keep it behind one type (`VirtualDisplay`). Register a
  **logical** mode (2560×1440, `hiDPI=1`) and create it inside a running NSApplication; otherwise newer macOS versions
  give no usable 5K mode.
- **Capture**: ScreenCaptureKit, BGRA, **`minimumFrameInterval` 1/120** (1/60 drops frames), `queueDepth` 3, own
  pacing. Dirty rects come from `SCStreamFrameInfo.dirtyRects`.
- **Encode**: Metal compute for the tile diff, BGRA/NV12 packing and 2×2 average chroma. Use `CVMetalTextureCache`
  for zero-copy and completion handlers, not `waitUntilCompleted`.
- **Transport**: Network.framework, `requiredInterface` = the Thunderbolt Bridge interface, `noDelay`,
  `serviceClass = .interactiveVideo`.
- **Keys**: pairing keys go to the data-protection Keychain, falling back to
  `~/Library/Application Support/Panelin5K/peers.json` for unsigned builds. Never use the legacy Keychain: its ACL
  dialogs block unsigned binaries after a rebuild.
- **Editions**: the code reads `P5KEdition` from `Info.plist`; builds from this repository use `free`. Code that is
  not in this repository must be reached through neutral hooks, never named here.
- **Complete removal** (Settings → "Remove Panelin5K…", `Panelin5KSetup/Removal.swift`) finds things by the names
  Panelin5K uses. Whenever a version leaves something new on a Mac (a file or folder, a Keychain service, a preferences
  domain, a new app name), add it to `Leftovers` too; a build's own parts go in through the `SetupAddOn` removal hooks.
  It must never delete the user's files (the drop folder only when empty) or what an add-on keeps.
- **Setup guide**: a step's button asks macOS once (its own prompt) or opens System Settings, never both at once; set
  `awaiting` for steps that send the user away, so the window comes back and the guide moves on when they are done.
- Protocol changes follow the rules in `../CLAUDE.md`.
