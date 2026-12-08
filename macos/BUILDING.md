# Building the macOS app from source

The macOS part of Panelin5K is plain Swift Package Manager code. Everything needed to build it is in this
repository. There are no build scripts: the steps below are short, and a coding agent can follow them as written.
(Ready-made, signed and notarized builds are available from the author; see `COMMERCIAL-LICENSE.md`.)

## What you need
- A Mac with **macOS 14 or newer** to build (the app runs on macOS 13 and newer).
- **Xcode** or the Xcode Command Line Tools (`xcode-select --install`), Swift 6 or newer.
- For a universal app (Apple silicon and Intel, e.g. to copy it to an Intel iMac): the full Xcode.

## Packages
| Package | What it is | Test |
|---|---|---|
| `sender/Panelin5KProtocol` | Wire format, control messages, crypto (golden vectors in `../protocol/vectors`) | `swift test` |
| `sender/Panelin5KSender` | Sender core (virtual display, capture, Metal encoder, planner, session), sender menu UI, `panelin5k-send` CLI | `swift test` |
| `receiver/Panelin5KReceiver` | macOS receiver core and UI, plus a receiver-only development binary | `swift test` |
| `app/Panelin5K` | **The app**: one menu-bar app for both roles (sender or receiver, chosen on first run), setup guide, settings | `swift test` |
| `tools/mock-receiver` | Strict protocol-checking receiver for testing senders without an iMac | — |

## 1. Build the executable
```sh
cd macos/app/Panelin5K
swift build -c release --product Panelin5K                              # this Mac's architecture
swift build -c release --product Panelin5K --arch arm64 --arch x86_64   # universal
BIN="$(swift build -c release --product Panelin5K --show-bin-path)/Panelin5K"   # add the same --arch flags if used
```

## 2. Make the app bundle
macOS needs a real `.app` bundle (Screen Recording, Local Network and Accessibility permissions are tied to it):
```
Panelin5K.app/Contents/
  Info.plist              copy of app/Panelin5K/Packaging/Info.plist
  MacOS/Panelin5K         the executable from step 1
  Resources/AppIcon.icns  optional: render app/Panelin5K/Packaging/AppIcon.svg to PNG sizes 16…1024, then iconutil -c icns
  Resources/License.txt          copy of ../LICENSE            (shown under Settings > About)
  Resources/Acknowledgements.txt copy of ../THIRD_PARTY_NOTICES.md
```
In the copied `Info.plist`, add the key `P5KEdition` (string) with the value `free`. It turns on the free edition's
behaviour (e.g. the donation link). You may also change `CFBundleName` and `CFBundleDisplayName`; keep
`CFBundleIdentifier` (`app.panelin5k.sender`): stored pairings and permissions are keyed to it.
```sh
/usr/libexec/PlistBuddy -c "Add :P5KEdition string free" Panelin5K.app/Contents/Info.plist
```

## 3. Sign it
Unsigned apps cannot keep the Screen Recording permission. Choose one:
- **Ad-hoc** (simplest): `codesign --force --sign - Panelin5K.app`. macOS ties the permission to the signature, and an
  ad-hoc signature changes with every build, so after each rebuild reset the stale entry and grant it again:
  `tccutil reset ScreenCapture app.panelin5k.sender`.
- **A stable local identity** (recommended if you rebuild often): create a self-signed code-signing certificate once in
  Keychain Access (Certificate Assistant > Create a Certificate…, type *Code Signing*), then
  `codesign --force --sign "<certificate name>" --timestamp=none Panelin5K.app`. The permission then survives rebuilds.
- **On another of your own Macs** (a second iMac, a MacBook): build it there, or copy your build over and sign it on
  that Mac in one of the two ways above (`codesign` is part of macOS). If you copied it with AirDrop or a download,
  clear the quarantine flag first: `xattr -dr com.apple.quarantine Panelin5K.app`. Developer ID signing and
  notarization are not needed for your own Macs.

Check with `codesign --verify --strict Panelin5K.app`, then move the app to `/Applications` and open it. Grant
**Screen Recording** (sender) and **Local Network** when macOS asks; **Accessibility** only if the iMac's keyboard and
mouse should control this Mac. On Mac laptops, allow the Thunderbolt cable under System Settings > Privacy &
Security > "Allow accessories to connect", or macOS uses the cable for USB only.

## Build for yourself, and do not share builds
Build the app for your own Macs only, and please do not pass on compiled copies. Panelin5K sees the whole screen and
can control keyboard and mouse, so whoever receives a ready-built app cannot tell whether it was changed to record
what they see and type. Point others to this repository and let them build their own. The signed app from the
author is the only ready-built version.

The licence (GPL-3.0) does allow sharing builds as long as the source comes with them, so this is a request, not a
licence term. The name and icon are not licensed with the code: a changed or redistributed build must not present
itself as the official Panelin5K app.

## 4. Test without an iMac
The mock receiver checks every message the sender sends against `PROTOCOL.md`:
```sh
(cd macos/tools/mock-receiver && swift build -c release)
(cd macos/sender/Panelin5KSender && swift build -c release)
macos/tools/mock-receiver/.build/release/panelin5k-mock-receiver --seconds 16 --sas-file /tmp/sas --peers /tmp/peers.json &
macos/sender/Panelin5KSender/.build/release/panelin5k-send --host ::1 --pair-code-file /tmp/sas --workload scroll --seconds 10
```
The receiver exits with status 3 if it saw protocol violations. Workloads: `none`, `typing`, `scroll`, `video`,
`mixed`. The terminal running the sender needs the Screen Recording permission.

## With a coding agent
Point the agent at this file, `macos/CLAUDE.md` and `PROTOCOL.md`, and ask it to build, bundle and sign the app as
above for your Mac. For changes, `macos/CLAUDE.md` lists the key APIs and the rules the code follows.
