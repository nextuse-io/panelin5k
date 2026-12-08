#!/bin/sh
# SPDX-License-Identifier: GPL-3.0-only
# Control-panel check on the iMac: GL receiver + mock-sender over loopback, driven through the control socket
# (panelin5k-ctl), with screenshots (grim, 1/4 scale) of: no overlay, overlay on, control strip.
#   run.sh [SECS]       Env: OUT (default /tmp/panelin5k-control-check), PORTS (default 48800,48801,48802)
# Uses its own socket ($OUT/ctl.sock) and state dir; everything runs under `timeout`.
set -u
cd "$(dirname "$0")/../../.."
R=linux/receiver/target/release
S=linux/tools/mock-sender/target/release/mock-sender
OUT=${OUT:-/tmp/panelin5k-control-check}; mkdir -p "$OUT"
SECS=${1:-25}; PORTS=${PORTS:-48800,48801,48802}
CP=$(echo "$PORTS" | cut -d, -f1); VP=$(echo "$PORTS" | cut -d, -f2); AP=$(echo "$PORTS" | cut -d, -f3)
export XDG_RUNTIME_DIR=${XDG_RUNTIME_DIR:-/run/user/$(id -u)} WAYLAND_DISPLAY=${WAYLAND_DISPLAY:-wayland-1}
[ -n "${HYPRLAND_INSTANCE_SIGNATURE:-}" ] || export HYPRLAND_INSTANCE_SIGNATURE=$(ls "$XDG_RUNTIME_DIR/hypr" | head -1)
export PANELIN5K_SOCK="$OUT/ctl.sock"
CTL="$R/panelin5k-ctl"
shot() { grim -s 0.25 "$OUT/$1.png" && echo "screenshot $OUT/$1.png"; }
RUST_LOG=info timeout -s INT $((SECS + 20)) $R/panelin5k-receiver --listen 127.0.0.1 --ports "$PORTS" --no-mdns --backend gl \
  --state-dir "$OUT/rx" --log-file "$OUT/rx.log" > "$OUT/rx.out" 2>/dev/null &
RXPID=$!
sleep 2
echo "--- status (idle)"; $CTL status
echo "--- waybar"; $CTL waybar
if [ ! -f "$OUT/paired" ]; then
  (sleep 2; grep -o "[0-9]\{6\} ===" "$OUT/rx.out" | tail -1 | cut -c1-6) |
    timeout 20 $S --addr 127.0.0.1 --control-port "$CP" --video-port "$VP" --audio-port "$AP" --pair --secs 1 --mode rects --state-dir "$OUT/tx" --quiet > "$OUT/pair.log" 2>&1 && touch "$OUT/paired"
  tail -1 "$OUT/pair.log"; sleep 2
fi
timeout $((SECS + 10)) $S --addr 127.0.0.1 --control-port "$CP" --video-port "$VP" --audio-port "$AP" --mode rects --secs "$SECS" --state-dir "$OUT/tx" --no-audio > "$OUT/tx.log" 2>&1 &
TXPID=$!
sleep 4
shot 1-session
echo "--- overlay toggle"; $CTL overlay toggle; sleep 1.5; shot 2-overlay
echo "--- control strip (pointer to the top edge)"
hyprctl dispatch 'hl.dsp.cursor.move({ x = 1280, y = 0 })' > /dev/null; sleep 0.2
hyprctl dispatch 'hl.dsp.cursor.move({ x = 1300, y = 1 })' > /dev/null; sleep 0.8; shot 3-strip; grim -g "1800,0 760x64" "$OUT/4-strip-crop.png"
hyprctl dispatch 'hl.dsp.cursor.move({ x = 1280, y = 720 })' > /dev/null
echo "--- status (connected)"; $CTL status
echo "--- waybar"; $CTL waybar
echo "--- peers"; $CTL peers
echo "--- workspace"; $CTL workspace
echo "--- overlay off"; $CTL overlay off
echo "--- receiving off"; $CTL receiving off; sleep 1; $CTL status | head -1
wait $TXPID; echo "mock-sender: $(tail -1 "$OUT/tx.log")"
echo "--- receiving on"; $CTL receiving on; $CTL waybar
echo "--- quit"; $CTL quit
wait $RXPID
grep -E "control socket|receiving|render summary|WARN|ERROR" "$OUT/rx.log" | tail -12
