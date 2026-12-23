#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-only
# desktop-integration.sh, hypr component, in temporary config dirs (no Hyprland needed).
#   1. with Omarchy's require_optional.lua present, the output is the same as the Omarchy-only version (git HEAD~ copy given in OLD_SCRIPT, optional);
#   2. without it (CachyOS), the plain `hl` snippet is installed and loaded by absolute path;
#   3. uninstall removes everything and restores hyprland.lua.
set -uo pipefail
HERE="$(cd "$(dirname "$0")" && pwd)"; NEW="$HERE/../distro/omarchy/desktop-integration.sh"
T="$(mktemp -d "${TMPDIR:-/tmp}/p5k-di.XXXXXX")" || exit 1; trap 'rm -rf "$T"' EXIT
fail=0; ok() { echo "ok   $1"; }; ko() { echo "FAIL $1"; fail=1; }
mk() { mkdir -p "$1/hypr"; printf 'require("config.misc")\n' > "$1/hypr/hyprland.lua"; }
run() { # <script> <configdir> <omarchypath>
    OMARCHY_PATH="$3" "$1" install --only hypr --workspace 9 --config-home "$2" --data-home "$2/data" --bindir /x/bin --no-reload >/dev/null
}
mkdir -p "$T/omarchy/default/hypr"; echo 'return {}' > "$T/omarchy/default/hypr/require_optional.lua"

mk "$T/o_new"; run "$NEW" "$T/o_new" "$T/omarchy"
grep -q 'require_optional").module("hypr.panelin5k")' "$T/o_new/hypr/hyprland.lua" && grep -q '^o.window(' "$T/o_new/hypr/panelin5k.lua" && ok "Omarchy: o.window + require_optional" || ko "Omarchy output"
if [[ -n ${OLD_SCRIPT:-} ]]; then
    mk "$T/o_old"; run "$OLD_SCRIPT" "$T/o_old" "$T/omarchy"
    diff -r "$T/o_old" "$T/o_new" >/dev/null 2>&1 && ok "Omarchy output identical to the old script" \
        || { diff -r "$T/o_old" "$T/o_new" | head; ko "Omarchy output changed"; }
fi

mk "$T/c"; run "$NEW" "$T/c" "$T/nonexistent"
grep -q 'hl.window_rule({ match = { class = "^(panelin5k)$" }, fullscreen = true, workspace = "9 silent", immediate = true })' "$T/c/hypr/panelin5k.lua" && ok "plain: hl.window_rule" || ko "plain window rule"
grep -q '^hl.config({ general = { allow_tearing = true } })' "$T/c/hypr/panelin5k.lua" && grep -q '^hl.config({ general = { allow_tearing = true } })' "$T/o_new/hypr/panelin5k.lua" && grep -q 'immediate = true })$' "$T/o_new/hypr/panelin5k.lua" && ok "both: immediate present (allow_tearing + immediate)" || ko "immediate present"
grep -q '^hl.bind("SUPER + ALT + M", hl.dsp.focus({ workspace = "9" }))' "$T/c/hypr/panelin5k.lua" && ok "plain: hl.bind" || ko "plain bind"
grep -q "pcall(dofile, \"$T/c/hypr/panelin5k.lua\")" "$T/c/hypr/hyprland.lua" && ok "plain: loaded by absolute path" || ko "plain loader"
! grep -q '@[A-Z_]*@\|o\.window\|o\.bind' "$T/c/hypr/panelin5k.lua" && ok "plain: no placeholders, no Omarchy helpers" || ko "plain leftovers"
mk "$T/d"; OMARCHY_PATH="$T/omarchy" "$NEW" install --only hypr --config-home "$T/d" --data-home "$T/d/data" --bindir /x/bin --no-reload >/dev/null
grep -q 'workspace = "9 silent"' "$T/d/hypr/panelin5k.lua" && ok "default: workspace 9" || ko "default workspace"
OMARCHY_PATH="$T/nonexistent" "$NEW" uninstall --only hypr --config-home "$T/c" --data-home "$T/c/data" --no-reload >/dev/null
[[ ! -e $T/c/hypr/panelin5k.lua ]] && ! grep -q panelin5k "$T/c/hypr/hyprland.lua" && ok "uninstall removes file and block" || ko "uninstall"
((fail)) && { echo "SOME FAILED"; exit 1; }; echo "ALL OK"
