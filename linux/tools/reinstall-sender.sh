#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-only
# Panelin5K sender, fresh from this checkout: stops the running sender and its bar widget's helper, removes the
# installed bar widget (Omarchy), rebuilds and installs everything again (binary, unit, widget/panel, menu) and
# restarts the sender. For testing a new build; same effect as uninstalling and installing, without losing the pairing.
#
#   linux/tools/reinstall-sender.sh [--no-shell-restart] [install.sh options]     e.g. --no-build, --only bin,systemd,plugin
#
# The Omarchy shell is restarted at the end (a second or two without the bar): it keeps the old panel QML in
# memory otherwise. --no-shell-restart skips that.
#
# Pairing keys and settings (~/.local/share/panelin5k-sender) are kept. The ufw step asks for sudo once if the rule
# is missing; add `--only bin,systemd,app,plugin,menu,noctalia` to skip it.
set -euo pipefail

HERE=$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)
SENDER=$HERE/../sender
CONFIG=${XDG_CONFIG_HOME:-$HOME/.config}
UNIT=panelin5k-sender.service
say() { echo "==> $*"; }

# Our own option; everything else goes to install.sh.
SHELL_RESTART=1
args=()
for a in "$@"; do if [[ $a == --no-shell-restart ]]; then SHELL_RESTART=0; else args+=("$a"); fi; done
set -- "${args[@]+"${args[@]}"}"

# A rustup "stable" that was never completed ("missing manifest in toolchain") breaks cargo: use an installed one.
if ! rustc -vV >/dev/null 2>&1 && command -v rustup >/dev/null; then
  tc=$(rustup toolchain list 2>/dev/null | awk '{print $1}' | grep -v '^stable' | head -n1 || true)
  if [[ -n $tc ]]; then export RUSTUP_TOOLCHAIN=$tc; say "the default Rust toolchain is broken; building with $tc"; fi
fi

say "stopping the sender"
systemctl --user stop "$UNIT" 2>/dev/null || true
# A sender started by hand, and the bar widget's `ctl subscribe` helper (the widget starts it again by itself).
pkill -x panelin5k-send 2>/dev/null || true
sleep 0.5
pkill -9 -x panelin5k-send 2>/dev/null || true

say "removing the installed bar widget"
rm -rf "$CONFIG/omarchy/plugins/panelin5k.sender"
if command -v omarchy-shell >/dev/null; then omarchy-shell shell rescanPlugins >/dev/null 2>&1 || true; fi

say "installing"
"$SENDER/install.sh" install "$@"

# The shell needs a moment to see the new widget before it can be enabled in the bar.
if command -v omarchy-plugin-enable >/dev/null && [[ -d $CONFIG/omarchy/plugins/panelin5k.sender ]]; then
  sleep 1; omarchy-shell shell rescanPlugins >/dev/null 2>&1 || true; sleep 1
  omarchy-plugin-enable panelin5k.sender --section right >/dev/null 2>&1 && say "bar widget enabled" || say "enable the bar widget in the bar settings (Panelin5K Sender)"
fi

# The running shell keeps the widget's old QML in memory (reloading or re-enabling the plugin does not clear it),
# so a changed panel only shows after the shell restarts. This blanks the bar for a second or two.
if (( SHELL_RESTART )) && command -v omarchy-restart-shell >/dev/null && omarchy-shell shell ping >/dev/null 2>&1; then
  say "restarting the Omarchy shell so the new panel shows (--no-shell-restart skips this)"
  omarchy-restart-shell >/dev/null 2>&1 || say "could not restart the shell; run: omarchy-restart-shell"
  sleep 4
fi

say "state"
sleep 2
systemctl --user is-active "$UNIT" || true
"$HOME/.local/bin/panelin5k-send" ctl status 2>&1 | head -c 600 || true
echo
