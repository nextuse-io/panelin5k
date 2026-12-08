# Troubleshooting

Start with `panelin5k-ctl status` (or the Panelin5K Control app) and `panelin5k-setup verify`. The receiver log is `~/.local/state/panelin5k/receiver.log`; the Mac app's log is `~/Library/Logs/Panelin5K/sender.log`.

| Symptom | Likely cause | Fix |
|---|---|---|
| The iMac is not listed on the Mac | No `thunderbolt*` interface, or the receiver is off | `ls /sys/class/net` on the iMac. `panelin5k-ctl status` should say "listening on thunderbolt0". Check "receiving" is on |
| Status shows **"Mac connected via USB, not Thunderbolt"** | After a cold boot with the cable plugged in, the link came up as USB (`05ac:1905`) | **Unplug and replug the cable** with the iMac at its desktop. There is no automatic fix yet |
| Status shows "5K rebuild running" | A kernel update is being prepared | Wait for the notification, do not reboot (`docs/updates.md`) |
| "5K is missing" notification, picture is not 5120×2880 | The running kernel has the stock `amdgpu` | `panelin5k-setup repair`, then reboot |
| Pairing code does not match or pairing fails | Wrong computer, or an old pairing | In the control app: paired computers, forget. Pair again |
| Works, but fps or latency is poor | Link or compositor | `panelin5k-ctl status` shows Gbit/s and recv→present ms. Expect about 10.6 Gbit/s at full motion, recv→present p50 about 17 ms |
| **White noise** on the iMac from a Linux sender (since Omarchy 4.6) | PipeWire 1.6 (Omarchy 4.6) makes `pw-record` write its output as a Sun AU file with big-endian samples; senders built before the fix send those bytes as s16le | Update the sender: `git pull`, then `linux/sender/install.sh install` (it rebuilds, restarts the service and checks the audio). `linux/sender/install.sh status` shows "old sender running without pw-record --raw" while an old build still runs |
| No sound on the iMac | Audio driver not loaded for this kernel | `panelin5k-setup status` (audio line), `dkms status`, reboot after a kernel update |
| Brightness/volume keys do not follow the Mac | Receiver not running, or autobright adjusting | Check the status; with `autobright` on, the value can drift after a slider change |
| Receiver unreachable from the Mac but listening | Firewall | `panelin5k-setup install firewall` |
| Black screen after a boot change | A boot module misbehaved | Pick the previous entry or snapshot in the Limine menu, then `panelin5k-setup remove boot|igpu` |
| Apple TV app (or Netflix, Disney+, Prime Video in Safari) goes **black** on the Mac when the iMac is connected | Copy protection (FairPlay/HDCP). macOS hides protected video from screen capture, and the iMac is a virtual display without HDCP | Not fixable, by design, and Panelin5K will not work around it. Play the video in a browser on the iMac itself (tv.apple.com in Chrome or Firefox), disconnect the iMac while watching, or use AirPlay |
| Dropped files do not arrive on the iMac | File exchange off, or no session | `panelin5k-ctl status` → `"files": {"on": …, "drop_folder": …}`; `panelin5k-ctl files on` (or the **Files** button in the panel). On a Linux sender the switch is `panelin5k-send ctl files on` and applies from the next connection. A session must be up (a picture session or a files-only session from the sender). Check the drop folder is the one you dropped into |
| A file arrived as `name (from …).ext` instead of replacing | Two computers created the same file name independently | By design: unrelated same-name files keep both copies. Rename and drop again to converge; an edit of a file that came over the link replaces in place |
| Files arrive on the iMac but not on the Linux sender (or only one way) | The sender's firewall blocks the receiver connecting back to TCP 47803 on the cable (`journalctl -k` shows `UFW BLOCK ... IN=thunderbolt0 ... DPT=47803`) | `linux/sender/install.sh install --only firewall` (asks for sudo), or `sudo ufw allow in on thunderbolt0 to any port 47803 proto tcp`. The receiver side is opened by `panelin5k-setup install firewall` (CachyOS: `panelin5k-cachyos firewall install`) |
| `files` port 47803 is already in use in the receiver log | A second Panelin5K receiver on this machine (file exchange is off in this one) | Normal. For tests: `--files-port 0` picks a free port |

## Debug mode (sender)

Normally the panel shows latency in **frames** of a 60 Hz display (1 frame = 16.7 ms, rounded to 0.1, e.g. "2,4 frames"), the lowest per-second median of the last 10 s. The milliseconds are still measured; debug mode shows them and writes a log you can send to support or to an AI agent.

| Sender | Turn it on | Log file |
|---|---|---|
| macOS | quit the app, then `PL_DEBUG=1 open /Applications/Panelin5K.app`, or `defaults write <app bundle id> debugMode -bool true` (permanent), or start with `--debug` | `~/Library/Logs/Panelin5K/sender-debug.log` (the normal `sender.log` stays) |
| Linux | `panelin5k-send --debug`, or `PANELIN5K_DEBUG=1` in the service environment | `~/.local/state/panelin5k/sender-debug.log` |

The log starts every session with a header (receiver, versions, OS, display mode, a legend of the columns), then one line per second (latency p50/p95/min in ms and frames, encode, applied, round trip, clock drift, refresh, frames sent/captured/merged/paced, in flight, link rate) and one rolling-minimum line (the figure the panel shows, over the last 10 s). Both files rotate at 5 MB. Attach the file when reporting a problem.
