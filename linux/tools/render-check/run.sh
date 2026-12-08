#!/bin/sh
# SPDX-License-Identifier: GPL-3.0-only
# Renderer check on the iMac: the GL receiver plus mock-sender over loopback.
#   run.sh MODE SECS [mock-sender args...]      MODE = full | rects
# Env: OUT (default /tmp/panelin5k-render-check), DUMP_ARGS (extra receiver args, e.g. --dump-canvas ...).
# Pairs once (feeds the code the receiver shows/prints to mock-sender), then streams. Everything is
# started under `timeout`, so nothing outlives the run.
set -u
cd "$(dirname "$0")/../../.."
R=linux/receiver/target/release/panelin5k-receiver
S=linux/tools/mock-sender/target/release/mock-sender
OUT=${OUT:-/tmp/panelin5k-render-check}; mkdir -p "$OUT"
MODE=${1:-full}; SECS=${2:-20}; shift 2
export XDG_RUNTIME_DIR=${XDG_RUNTIME_DIR:-/run/user/$(id -u)} WAYLAND_DISPLAY=${WAYLAND_DISPLAY:-wayland-1}
RUST_LOG=${RUST_LOG:-info} timeout -s INT $((SECS + 15)) $R --listen 127.0.0.1 --no-mdns --backend gl \
  --state-dir "$OUT/rx" --overlay --dump-screens "$OUT/scr" ${DUMP_ARGS:-} > "$OUT/rx.log" 2>&1 &
RXPID=$!
sleep 2
if [ ! -f "$OUT/paired" ]; then
  (sleep 2; grep -o '[0-9]\{6\} ===' "$OUT/rx.log" | tail -1 | cut -c1-6) |
    timeout 20 $S --addr 127.0.0.1 --pair --secs 1 --mode rects --state-dir "$OUT/tx" --quiet > "$OUT/pair.log" 2>&1 && touch "$OUT/paired"
  tail -2 "$OUT/pair.log"
  sleep 2
fi
timeout $((SECS + 10)) $S --addr 127.0.0.1 --mode "$MODE" --secs "$SECS" --state-dir "$OUT/tx" "$@" > "$OUT/tx.log" 2>&1
sleep 1
kill -INT $RXPID 2>/dev/null; wait $RXPID
grep -E "render summary|dumped|WARN|ERROR|resized" "$OUT/rx.log"
tail -3 "$OUT/tx.log"
