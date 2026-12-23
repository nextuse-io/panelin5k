#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-only
# Panelin5K receiver desktop integration: the GUI control panels, applied as clearly marked,
# removable blocks and files. Nothing is changed outside the user's own config/data directories; no sudo.
#
#   desktop-integration.sh install   [options]   add what fits this desktop (see "Components")
#   desktop-integration.sh uninstall [options]   remove every block and file this script added
#   desktop-integration.sh status    [options]   show what is installed
#
# Components (each skipped when its target is not present):
#   app      Panelin5K Control .desktop entry + icon             $DATA/applications, $DATA/icons/hicolor
#   systemd  panelin5k-receiver.service user unit, and panelin5k-tray.service (tray icon, only when
#            $BINDIR/panelin5k-tray is installed)                $CONFIG/systemd/user (enable with --enable)
#   hypr     window rule (fullscreen from the first frame, own workspace) + a show/hide key
#            $CONFIG/hypr/panelin5k.lua + a block in hyprland.lua (Hyprland 0.56+ Lua config)
#   menu     "Panelin5K" in the Omarchy menu                     block in $CONFIG/omarchy/extensions/omarchy-menu.jsonc
#   plugin   Omarchy shell bar widget (panelin5k.control)        $CONFIG/omarchy/plugins/panelin5k.control
#   waybar   custom/panelin5k module + CSS                       blocks in $CONFIG/waybar/config(.jsonc) and style.css
#
# Options:
#   --config-home DIR   default $XDG_CONFIG_HOME or ~/.config (point it at a copy to test)
#   --data-home DIR     default $XDG_DATA_HOME or ~/.local/share
#   --bindir DIR        where panelin5k-receiver/-ctl/-control are installed (default ~/.local/bin)
#   --workspace WS      receiver window workspace: a number (default 9), or special / special:NAME (hidden until shown)
#   --key "MODS + KEY"  key to go to the workspace, or show/hide a special one (default "SUPER + ALT + M")
#   --only LIST         comma-separated components (default: all)
#   --system-sh PATH    panelin5k-system.sh for the menu's "Run verify" (default: next to this script)
#   --enable            also enable and start the systemd unit (install)
#   --no-reload         do not call systemctl/hyprctl/omarchy-shell (implied when --config-home is not ~/.config)
#   --dry-run           print what would change
set -euo pipefail

HERE=$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)
SRC=$(cd "$HERE/desktop" && pwd)              # Omarchy: hypr, omarchy shell plugin + menu, waybar
DIST=$(cd "$HERE/../../receiver/dist" && pwd) # distro-neutral: .desktop, icon, systemd unit
MARK="panelin5k"
BEGIN_NOTE="managed by Panelin5K desktop-integration.sh; 'desktop-integration.sh uninstall' removes it"

CONFIG=${XDG_CONFIG_HOME:-$HOME/.config}
DATA=${XDG_DATA_HOME:-$HOME/.local/share}
BINDIR=$HOME/.local/bin
WORKSPACE=9
KEY="SUPER + ALT + M"
ONLY="app,systemd,hypr,menu,plugin,waybar"
ENABLE=0
RELOAD=1
DRY=0
SYSTEM_SH_OPT=""

die() { echo "desktop-integration: $*" >&2; exit 1; }
say() { echo "  $*"; }

cmd=${1:-}; [[ -n $cmd ]] || die "usage: desktop-integration.sh install|uninstall|status [options] (see the header)"
shift
while (( $# )); do
  case $1 in
    --config-home) CONFIG=${2:?}; shift 2 ;;
    --data-home) DATA=${2:?}; shift 2 ;;
    --bindir) BINDIR=${2:?}; shift 2 ;;
    --workspace) WORKSPACE=${2:?}; shift 2 ;;
    --key) KEY=${2:?}; shift 2 ;;
    --only) ONLY=${2:?}; shift 2 ;;
    --system-sh) SYSTEM_SH_OPT=${2:?}; shift 2 ;;
    --enable) ENABLE=1; shift ;;
    --no-reload) RELOAD=0; shift ;;
    --dry-run) DRY=1; shift ;;
    -h|--help) sed -n '2,30p' "$0"; exit 0 ;;
    *) die "unknown option $1" ;;
  esac
done
[[ $(realpath -m "$CONFIG") == "$(realpath -m "$HOME/.config")" ]] || RELOAD=0
want() { [[ ",$ONLY," == *",$1,"* ]]; }

# Workspace for the rule: special -> special:panelin5k (silent: it does not steal the screen at start).
case $WORKSPACE in
  special) WS="special:panelin5k" ;;
  special:*) WS=$WORKSPACE ;;
  [1-9]|[1-9][0-9]) WS=$WORKSPACE ;;
  *) die "--workspace: special, special:NAME or a number" ;;
esac
[[ $WS =~ ^(special:[A-Za-z0-9_-]+|[0-9]+)$ ]] || die "bad workspace $WS"
if [[ $WS == special:* ]]; then
  WS_RULE="$WS silent"
  BIND_LINE="o.bind(\"$KEY\", \"Panelin5K: show/hide the Mac's screen\", hl.dsp.workspace.toggle_special(\"${WS#special:}\"))"
  BIND_PLAIN="hl.bind(\"$KEY\", hl.dsp.workspace.toggle_special(\"${WS#special:}\"))"
else
  # silent here too: the window lives on its workspace from login on without pulling the user there;
  # the receiver focuses the workspace itself when a pairing code or a new Mac session appears.
  WS_RULE="$WS silent"
  BIND_LINE="o.bind(\"$KEY\", \"Panelin5K: go to the Mac's screen\", hl.dsp.focus({ workspace = \"$WS\" }))"
  BIND_PLAIN="hl.bind(\"$KEY\", hl.dsp.focus({ workspace = \"$WS\" }))"
fi
SYSTEM_SH=${SYSTEM_SH_OPT:-$HERE/panelin5k-system.sh}

subst() {
  sed -e "s|@BINDIR@|$BINDIR|g" -e "s|@KEY@|$KEY|g" -e "s|@WORKSPACE_RULE@|$WS_RULE|g" -e "s|@SYSTEM_SH@|$SYSTEM_SH|g" \
      -e "s|@BIND_LINE@|${BIND_LINE//|/\\|}|g" -e "s|@BIND_PLAIN@|${BIND_PLAIN//|/\\|}|g" "$1"
}

# --- helpers: files and marked blocks --------------------------------------------------------------
put_file() { # SRC-CONTENT-FILE DEST
  if (( DRY )); then say "would write $2"; return; fi
  mkdir -p "$(dirname "$2")"
  cp "$1" "$2"
  say "wrote $2"
}
del_file() {
  [[ -e $1 || -L $1 ]] || return 0
  if (( DRY )); then say "would remove $1"; return; fi
  rm -rf "$1"; say "removed $1"
}
has_block() { [[ -f $1 ]] && grep -q ">>> $MARK" "$1"; }

# insert_block FILE COMMENT(//|--|/*) MODE(end|before-last-brace|after-first-brace) CONTENT-FILE
insert_block() {
  local f=$1 c=$2 mode=$3 content=$4
  if has_block "$f"; then remove_block "$f" quiet; fi
  if (( DRY )); then say "would add the $MARK block to $f"; return; fi
  [[ -f $f.panelin5k-backup ]] || cp "$f" "$f.panelin5k-backup"
  python3 - "$f" "$c" "$mode" "$content" "$MARK" "$BEGIN_NOTE" <<'PY'
import sys
f, c, mode, content, mark, note = sys.argv[1:]
end = " */" if c == "/*" else ""
begin = f"{c} >>> {mark} ({note}){end}\n"
stop = f"{c} <<< {mark}{end}\n"
body = open(content).read()
if not body.endswith("\n"): body += "\n"
block = begin + body + stop
s = open(f).read()
if mode == "end":
    if s and not s.endswith("\n"): s += "\n"
    s += block
elif mode == "before-last-brace":
    i = s.rstrip().rfind("}")
    if i < 0: sys.exit(f"{f}: no closing brace")
    lines = s[:i].rstrip().splitlines()
    # The last entry before ours needs a comma (JSONC allows the trailing one we leave).
    j = len(lines) - 1
    while j >= 0 and (not lines[j].strip() or lines[j].strip().startswith("//")): j -= 1
    if j >= 0 and not lines[j].rstrip().endswith(("{", ",")): lines[j] = lines[j].rstrip() + ","
    s = "\n".join(lines) + "\n" + block + s[i:]
elif mode == "after-first-brace":
    i = s.find("{")
    if i < 0: sys.exit(f"{f}: no opening brace")
    j = s.find("\n", i)
    if j < 0: s += "\n"; j = len(s) - 1
    s = s[:j + 1] + block + s[j + 1:]
open(f, "w").write(s)
PY
  say "added the $MARK block to $f"
}

remove_block() { # FILE [quiet]
  local f=$1
  has_block "$f" || return 0
  if (( DRY )); then say "would remove the $MARK block from $f"; return; fi
  python3 - "$f" "$MARK" <<'PY'
import sys
f, mark = sys.argv[1:]
out, skip = [], False
for l in open(f).read().splitlines(keepends=True):
    if f">>> {mark}" in l: skip = True; continue
    if f"<<< {mark}" in l: skip = False; continue
    if not skip: out.append(l)
open(f, "w").write("".join(out))
PY
  [[ ${2:-} == quiet ]] || say "removed the $MARK block from $f"
}

reload_systemd() { (( RELOAD && ! DRY )) && command -v systemctl >/dev/null && systemctl --user daemon-reload || true; }
shell_ipc() { (( RELOAD && ! DRY )) && command -v omarchy-shell >/dev/null && "$@" || true; }

reload_hypr() { # a changed window rule only takes effect after a reload
  (( RELOAD )) && command -v hyprctl >/dev/null || return 0
  if (( DRY )); then say "would run hyprctl reload"; return; fi
  local inst=(); [[ -n ${HYPRLAND_INSTANCE_SIGNATURE:-} ]] || inst=(-i 0)   # over SSH: the first instance
  if hyprctl "${inst[@]}" reload >/dev/null 2>&1; then say "reloaded Hyprland"
  else say "hypr: no reload (run 'hyprctl reload' in the session)"; fi
}

# --- components ------------------------------------------------------------------------------------
HYPR_PREV="$DATA/panelin5k/backup/panelin5k.lua"   # the snippet an update replaced
APP_DESKTOP="$DATA/applications/org.panelin5k.Control.desktop"
APP_ICON="$DATA/icons/hicolor/scalable/apps/panelin5k.svg"
UNIT="$CONFIG/systemd/user/panelin5k-receiver.service"
TRAY_UNIT="$CONFIG/systemd/user/panelin5k-tray.service"
HYPR_LUA="$CONFIG/hypr/hyprland.lua"
HYPR_OURS="$CONFIG/hypr/panelin5k.lua"
MENU="$CONFIG/omarchy/extensions/omarchy-menu.jsonc"
PLUGIN_ID="panelin5k.control"
PLUGIN="$CONFIG/omarchy/plugins/$PLUGIN_ID"
waybar_config() { for f in "$CONFIG/waybar/config.jsonc" "$CONFIG/waybar/config"; do [[ -f $f ]] && { echo "$f"; return; }; done; }
WAYBAR_CSS="$CONFIG/waybar/style.css"

TMP=$(mktemp -d); trap 'rm -rf "$TMP"' EXIT

install_app() {
  subst "$DIST/applications/org.panelin5k.Control.desktop" > "$TMP/app.desktop"
  put_file "$TMP/app.desktop" "$APP_DESKTOP"
  put_file "$DIST/icons/panelin5k.svg" "$APP_ICON"
}
install_systemd() {
  subst "$DIST/systemd/panelin5k-receiver.service" > "$TMP/unit"
  put_file "$TMP/unit" "$UNIT"
  reload_systemd
  if (( ENABLE && RELOAD && ! DRY )); then systemctl --user enable --now panelin5k-receiver.service && say "enabled and started panelin5k-receiver.service"; fi
  # The tray icon (StatusNotifierItem) for bars that host tray icons; only when its binary is installed.
  if [[ -x $BINDIR/panelin5k-tray ]]; then
    subst "$DIST/systemd/panelin5k-tray.service" > "$TMP/tray-unit"
    put_file "$TMP/tray-unit" "$TRAY_UNIT"
    reload_systemd
    if (( ENABLE && RELOAD && ! DRY )); then systemctl --user enable --now panelin5k-tray.service && say "enabled and started panelin5k-tray.service"; fi
  fi
}
install_hypr() {
  [[ -f $HYPR_LUA ]] || { say "hypr: no $HYPR_LUA (Hyprland Lua config), skipped"; return; }
  if [[ -f ${OMARCHY_PATH:-/usr/share/omarchy}/default/hypr/require_optional.lua ]]; then
    subst "$SRC/hypr/panelin5k.lua" > "$TMP/panelin5k.lua"
    # Omarchy's optional require: a missing panelin5k.lua never breaks the Hyprland config.
    printf '%s\n' 'require("default.hypr.require_optional").module("hypr.panelin5k")' > "$TMP/hypr-block"
  else
    # No Omarchy helpers (CachyOS and other plain Lua configs): the plain `hl` snippet, loaded by absolute path,
    # because a config's own require() root differs from distro to distro. pcall: a broken file never breaks Hyprland.
    subst "$SRC/hypr/panelin5k-plain.lua" > "$TMP/panelin5k.lua"
    printf '%s\n' "pcall(dofile, \"$HYPR_OURS\")" > "$TMP/hypr-block"
  fi
  local changed=0
  cmp -s "$TMP/panelin5k.lua" "$HYPR_OURS" && has_block "$HYPR_LUA" && grep -qxF -- "$(cat "$TMP/hypr-block")" "$HYPR_LUA" || changed=1
  if [[ -f $HYPR_OURS ]] && ! cmp -s "$TMP/panelin5k.lua" "$HYPR_OURS"; then put_file "$HYPR_OURS" "$HYPR_PREV"; fi
  put_file "$TMP/panelin5k.lua" "$HYPR_OURS"
  insert_block "$HYPR_LUA" "--" end "$TMP/hypr-block"
  (( ! changed )) || reload_hypr
}
install_menu() {
  [[ -d $CONFIG/omarchy ]] || { say "menu: no Omarchy config, skipped"; return; }
  if [[ ! -f $MENU ]]; then
    if (( DRY )); then say "would create $MENU"; else mkdir -p "$(dirname "$MENU")"; printf '{\n}\n' > "$MENU"; fi
  fi
  subst "$SRC/omarchy/menu/panelin5k-menu.jsonc" > "$TMP/menu"
  insert_block "$MENU" "//" before-last-brace "$TMP/menu"
}
install_plugin() {
  [[ -d $CONFIG/omarchy ]] || { say "plugin: no Omarchy config, skipped"; return; }
  if command -v omarchy-plugin-validate >/dev/null; then omarchy-plugin-validate "$SRC/omarchy/plugin/$PLUGIN_ID" >/dev/null || die "plugin does not validate"; fi
  if (( DRY )); then say "would copy the plugin to $PLUGIN"; return; fi
  rm -rf "$PLUGIN"; mkdir -p "$PLUGIN"
  cp "$SRC/omarchy/plugin/$PLUGIN_ID"/* "$PLUGIN/"
  [[ $BINDIR == "$HOME/.local/bin" ]] || sed -i "s|readonly property string ctl: \"panelin5k-ctl\"|readonly property string ctl: \"$BINDIR/panelin5k-ctl\"|" "$PLUGIN/BarWidget.qml"
  echo "$BEGIN_NOTE" > "$PLUGIN/.panelin5k-managed"
  say "copied the plugin to $PLUGIN"
  shell_ipc omarchy-shell shell rescanPlugins >/dev/null
  shell_ipc omarchy-plugin-enable "$PLUGIN_ID" --section right
}
install_waybar() {
  local cfg; cfg=$(waybar_config) || true
  [[ -n $cfg ]] || { say "waybar: no Waybar config, skipped"; return; }
  # Module definition (inside the top-level object) and its place in modules-right.
  grep -v '^//' "$SRC/waybar/panelin5k.jsonc" | subst /dev/stdin | sed '$ s/$/,/' > "$TMP/wb"
  insert_block "$cfg" "//" after-first-brace "$TMP/wb"
  if (( ! DRY )) && ! grep -q '"custom/panelin5k",' "$cfg"; then
    sed -i '0,/"modules-right"[[:space:]]*:[[:space:]]*\[/s//&"custom\/panelin5k", /' "$cfg"
    grep -q '"custom/panelin5k",' "$cfg" && say "added custom/panelin5k to modules-right" || say "add \"custom/panelin5k\" to a modules-* list yourself"
  fi
  [[ -f $WAYBAR_CSS ]] && insert_block "$WAYBAR_CSS" "/*" end "$SRC/waybar/panelin5k.css"
}

# Panelin5K was called oMarcLink before: remove what the old installer put in the user's config.
migrate_old_names() {
  local old_unit="$CONFIG/systemd/user/omarclink-receiver.service" saved=$MARK
  if [[ -f $old_unit ]]; then
    (( RELOAD && ! DRY )) && systemctl --user disable --now omarclink-receiver.service 2>/dev/null || true
    del_file "$old_unit"; reload_systemd
  fi
  MARK=omarclink
  remove_block "$HYPR_LUA" quiet; remove_block "$MENU" quiet; remove_block "$WAYBAR_CSS" quiet
  local cfg; cfg=$(waybar_config) || true
  [[ -n $cfg ]] && { remove_block "$cfg" quiet; (( DRY )) || sed -i 's|"custom/omarclink", ||' "$cfg"; }
  MARK=$saved
  del_file "$CONFIG/hypr/omarclink.lua"
  if [[ -f $CONFIG/omarchy/plugins/omarclink.control/.omarclink-managed ]]; then
    shell_ipc omarchy-plugin-disable omarclink.control >/dev/null
    del_file "$CONFIG/omarchy/plugins/omarclink.control"
  fi
  del_file "$DATA/applications/org.omarclink.Control.desktop"; del_file "$DATA/icons/hicolor/scalable/apps/omarclink.svg"
}

uninstall_all() {
  want app && { del_file "$APP_DESKTOP"; del_file "$APP_ICON"; }
  if want systemd && [[ -f $UNIT ]]; then
    (( RELOAD && ! DRY )) && systemctl --user disable --now panelin5k-receiver.service 2>/dev/null || true
    del_file "$UNIT"; reload_systemd
    (( DRY )) || { rmdir "$(dirname "$UNIT")" 2>/dev/null && rmdir "$(dirname "$(dirname "$UNIT")")" 2>/dev/null; } || true
  fi
  if want systemd && [[ -f $TRAY_UNIT ]]; then
    (( RELOAD && ! DRY )) && systemctl --user disable --now panelin5k-tray.service 2>/dev/null || true
    del_file "$TRAY_UNIT"; reload_systemd
  fi
  if want hypr; then
    local had=0; [[ -e $HYPR_OURS ]] && had=1
    remove_block "$HYPR_LUA"; del_file "$HYPR_OURS"; del_file "$HYPR_PREV"
    (( ! had )) || reload_hypr
  fi
  want menu && remove_block "$MENU"
  if want plugin && [[ -f $PLUGIN/.panelin5k-managed ]]; then
    shell_ipc omarchy-plugin-disable "$PLUGIN_ID" >/dev/null
    del_file "$PLUGIN"
    (( DRY )) || rmdir --ignore-fail-on-non-empty "$(dirname "$PLUGIN")" 2>/dev/null || true
    shell_ipc omarchy-shell shell rescanPlugins >/dev/null
  fi
  if want waybar; then
    local cfg; cfg=$(waybar_config) || true
    if [[ -n $cfg ]]; then
      remove_block "$cfg"
      if (( ! DRY )) && grep -q '"custom/panelin5k", ' "$cfg"; then sed -i 's|"custom/panelin5k", ||' "$cfg"; say "removed custom/panelin5k from $cfg"; fi
    fi
    remove_block "$WAYBAR_CSS"
  fi
  # Backups taken at the first install stay next to the files (*.panelin5k-backup) for reference.
}

status_all() {
  local s
  st() { printf '  %-8s %s\n' "$1" "$2"; }
  [[ -f $APP_DESKTOP ]] && s="installed ($APP_DESKTOP)" || s="not installed"; st app "$s"
  if [[ -f $UNIT ]]; then s="installed"; (( RELOAD )) && command -v systemctl >/dev/null && s+=", $(systemctl --user is-enabled panelin5k-receiver.service 2>/dev/null || true), $(systemctl --user is-active panelin5k-receiver.service 2>/dev/null || true)"; else s="not installed"; fi; st systemd "$s"
  if [[ -f $TRAY_UNIT ]]; then s="installed"; (( RELOAD )) && command -v systemctl >/dev/null && s+=", $(systemctl --user is-enabled panelin5k-tray.service 2>/dev/null || true), $(systemctl --user is-active panelin5k-tray.service 2>/dev/null || true)"; else s="not installed"; fi; st tray "$s"
  if [[ ! -f $HYPR_LUA ]]; then s="n/a (no hyprland.lua)"; elif has_block "$HYPR_LUA" && [[ -f $HYPR_OURS ]]; then s="installed ($(grep -o 'workspace = "[^"]*"' "$HYPR_OURS"))"; else s="not installed"; fi; st hypr "$s"
  if [[ ! -d $CONFIG/omarchy ]]; then s="n/a (no Omarchy)"; elif has_block "$MENU"; then s="installed"; else s="not installed"; fi; st menu "$s"
  if [[ ! -d $CONFIG/omarchy ]]; then s="n/a (no Omarchy)"; elif [[ -f $PLUGIN/.panelin5k-managed ]]; then s="installed"; else s="not installed"; fi; st plugin "$s"
  local cfg; cfg=$(waybar_config) || true
  if [[ -z $cfg ]]; then s="n/a (no Waybar config)"; elif has_block "$cfg"; then s="installed"; else s="not installed"; fi; st waybar "$s"
}

case $cmd in
  install)
    echo "Panelin5K desktop integration: install into $CONFIG (data $DATA, binaries $BINDIR, workspace $WS)"
    migrate_old_names
    for c in app systemd hypr menu plugin waybar; do want "$c" && "install_$c"; done
    echo "done; 'desktop-integration.sh uninstall' removes all of it" ;;
  uninstall)
    echo "Panelin5K desktop integration: uninstall from $CONFIG"
    uninstall_all; echo "done" ;;
  status)
    echo "Panelin5K desktop integration in $CONFIG:"; status_all ;;
  *) die "unknown command $cmd (install, uninstall, status)" ;;
esac
