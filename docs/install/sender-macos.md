# Panelin5K on the Mac: install, first run, update

Panelin5K makes a 27″ 5K iMac (2017 iMac18,3 or 2019 iMac19,1) running the Panelin5K receiver into a 5K Retina display for your Mac, over a Thunderbolt cable. This page is for the **Mac side**. A Linux iMac is set up with `install.sh` in the repository root ([receiver guide](receiver-omarchy.md)); an iMac on macOS runs the same app in the receiver role ([macOS receiver](../macos-receiver.md)).

**Needs:** macOS 14 or later as a sender (Apple silicon; Intel Macs are untested as senders), and a Thunderbolt cable (a USB-C charging cable is not enough).

## Get the app
- **Ready-made:** the signed and notarized Panelin5K app from the author's website (see `COMMERCIAL-LICENSE.md`). Open the `.dmg`, drag **Panelin5K** into **Applications**, open it.
- **Build it yourself** from this repository: [`macos/BUILDING.md`](../../macos/BUILDING.md) (Xcode, `swift build`, bundle, sign). A coding agent can do this for you from that file.
- **Nothing else.** Do not install a ready-built free version from someone else or another site: the app sees your whole screen and can control keyboard and mouse, and a changed copy could record everything. Please do not pass on builds you made yourself.

A display icon appears in the menu bar and the **setup guide** opens.

## The setup guide
It opens on first launch, and again whenever Screen Recording is missing, the app runs from the disk image, or macOS is blocking the Thunderbolt cable. You can always reopen it from the menu bar icon → **Setup guide…**. Each step shows a tick when it is done. When a step sends you to System Settings, the guide comes back to the front by itself once the step is done and moves on to the next one.

| Step | What to do |
|---|---|
| Move to Applications | Only shown if the app runs from the disk image. Permissions don't stick otherwise. |
| Screen Recording | **Allow…** brings up macOS's own prompt: choose **Open System Settings**, turn Panelin5K on in the list, then **Quit & Reopen**. macOS applies the permission only after a relaunch. If no prompt appears, use **Open Screen Recording Settings…**. |
| Allow accessories to connect | Mac laptops only. Checked live while the cable is connected. If macOS holds the cable back (USB only, no Thunderbolt), open **Privacy & Security…**, set **Allow accessories to connect** to **Always**, then unplug and replug the cable. The step ticks as soon as macOS lets Thunderbolt through on the cable (the iMac does not need to be ready yet). Greyed out means your organisation manages the setting. |
| Connect the iMac | Plug in the cable, start Panelin5K on the iMac, and click **Allow** when macOS asks about the local network. The step ticks once the iMac is found. Click it in the menu bar and, the first time, type the 6-digit code that the iMac shows. |
| Start at login | Optional switch. If macOS asks for approval, use **Approve in Login Items…**. |
| Where the iMac appears | As a 5K Retina display to the right of the Mac. Change the side or resolution in the menu bar while connected. |

## Exchanging files
While the iMac is connected, the **Panelin5K Drop** folder on your Desktop is shared with the iMac's folder of the same name: a file you drop in appears there over the Thunderbolt cable, and the other way round. It is an exchange, not a sync: deleting a file on one side deletes nothing on the other, and editing a file after it arrived sends the new version across.
- **Show drop folder** in the menu opens it. **Change…** picks another folder (the Desktop folder is the default because it is easy to find). The first transfer makes macOS ask once whether Panelin5K may access your Desktop folder: click **Allow**.
- The menu shows progress while files move ("↑ 2 files · 45%") and a notification tells you when files arrive.
- The **File exchange** switch turns it off for the next session.
- **Files only** (next to **Connect**) hands files over without using the iMac as a display: the iMac keeps its own screen and only shows that the Mac is connected.
- Same name but different content on both sides: both are kept, the incoming one as `name (from iMac).ext`.
- Large transfers are capped at about 4 Gbit/s so the picture stays smooth.

## Using a MacBook
You can close the lid while streaming: the iMac keeps working as the only display. **Keep the MacBook connected to power** — on battery, macOS will not keep a closed lid awake reliably and the picture dies.

## Troubleshooting
| Symptom | Fix |
|---|---|
| "No iMac found" after both machines started with the cable plugged in | The iMac sometimes sees the Mac as a USB device after a cold boot. Unplug and replug the cable. The iMac's control panel says so too ("Mac connected via USB, not Thunderbolt"). |
| Black screen on the iMac, menu says connected | Screen Recording is off or was reset: open the setup guide. |
| macOS asks for Screen Recording again after an update | The update was signed differently from the previous version (for example an ad-hoc build). Allow it once more. |
| The iMac is not listed at all | System Settings → Privacy & Security → **Local Network**: turn Panelin5K on. |
| Files do not arrive, or the menu has no file progress | The iMac must run a version with file exchange, and **File exchange** must be on in the menu (and on the iMac). Check `~/Library/Logs/Panelin5K/sender.log` for lines starting with `files:`. |
| macOS asked about the Desktop folder and you clicked Don't Allow | System Settings → Privacy & Security → Files & Folders → Panelin5K → Desktop Folder, or choose another drop folder with **Change…**. |
| Mac laptop: Thunderbolt Bridge never becomes active when the cable is plugged in | macOS accessory security holds the cable back. System Settings → Privacy & Security → **Allow accessories to connect** → **Always**, then replug. |

## Update
Quit Panelin5K, drag the new version into Applications (or build the new version yourself), and replace the old one. Pairings and settings are kept. Panelin5K does not check for updates by itself.

## Uninstall
Open **Settings** from the menu bar icon and click **Remove Panelin5K…** (also on the first page of the setup guide). It lists what Panelin5K and earlier versions left on this Mac and removes it in one go: the app (to the Bin), start at login, the privacy permissions (macOS asks for your password; with the official app's camera a second time), logs, caches, settings and the pairing keys. Files in the drop folder stay; the folder goes only when it is empty. Turn on **Keep settings and pairings** if you plan to install again. Afterwards it looks again and lists anything that could not be removed, then Panelin5K quits.

To unpair for good, also forget this Mac on the iMac (Panelin5K Control → paired senders).
