#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-only
# Panelin5K sender on an Omarchy (Hyprland) or CachyOS/Noctalia desktop: build, install and integrate;
# everything removable. Nothing outside the user's own directories is touched, except the one ufw rule below (sudo).
#
#   linux/sender/install.sh install   [options]   build + install what fits this desktop
#   linux/sender/install.sh uninstall [options]   stop the sender and remove every file and block added
#   linux/sender/install.sh status                show what is installed
#
# Components (each skipped when its target is missing):
#   bin      panelin5k-send                                   ~/.local/bin (built with cargo first)
#   systemd  panelin5k-sender.service user unit               ~/.config/systemd/user (enabled + started, see --no-enable)
#   app      "Panelin5K Sender" launcher entry + icon         ~/.local/share/applications, icons/hicolor
#   plugin   Omarchy shell bar widget (panelin5k.sender)      ~/.config/omarchy/plugins/panelin5k.sender
#   menu     "Panelin5K Sender" in the Omarchy menu           block in ~/.config/omarchy/extensions/omarchy-menu.jsonc
#   firewall ufw rule: TCP 47803 in on thunderbolt0/1 (the iMac copies files back to this sender); sudo, skipped
#            without ufw. Without it files go only from this desktop to the iMac.
#   noctalia Noctalia bar widget, panel and /p5k menu         ~/.local/share/noctalia/plugins/panelin5k-sender
#                                                             + [widget.panelin5k] in ~/.config/noctalia/config.toml
#
# After installing (and in status) the audio check reports the PipeWire version and warns when a sender built
# before the PipeWire 1.6 fix (Omarchy 4.6: pw-record needs --raw) is still running; it changes nothing.
#
# Options:
#   --only LIST    comma-separated components (default: all)
#   --no-enable    install the unit but do not enable/start it
#   --no-build     use the already built target/release/panelin5k-send
#   --dry-run      print what would change
set -euo pipefail

HERE=$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)
DIST=$HERE/dist
ICON_SRC=$HERE/../receiver/dist/icons/panelin5k.svg
CONFIG=${XDG_CONFIG_HOME:-$HOME/.config}
DATA=${XDG_DATA_HOME:-$HOME/.local/share}
BINDIR=$HOME/.local/bin
BIN=$BINDIR/panelin5k-send
STATE=$DATA/panelin5k-sender          # list of files this script created
MARK="Panelin5K sender"               # differs from the receiver's "panelin5k" blocks
NOTE="managed by linux/sender/install.sh; 'install.sh uninstall' removes it"
MENU=$CONFIG/omarchy/extensions/omarchy-menu.jsonc
PLUGIN_ID=panelin5k.sender
PLUGIN=$CONFIG/omarchy/plugins/$PLUGIN_ID
NOCTALIA_ID=panelin5k/sender
NOCTALIA_WIDGET=panelin5k
NOCTALIA_CONFIG=$CONFIG/noctalia/config.toml
NOCTALIA_PLUGIN=$DATA/noctalia/plugins/panelin5k-sender
UNIT=panelin5k-sender.service
ONLY="bin,systemd,app,plugin,menu,firewall,noctalia"
ENABLE=1 BUILD=1 DRY=0

die() { echo "install.sh: $*" >&2; exit 1; }
say() { echo "  $*"; }
run() { if (( DRY )); then say "would run: $*"; else "$@"; fi; }

cmd=${1:-}; [[ -n $cmd ]] || die "usage: install.sh install|uninstall|status [options] (see the header)"
shift
while (( $# )); do
  case $1 in
    --only) ONLY=${2:?}; shift 2 ;;
    --no-enable) ENABLE=0; shift ;;
    --no-build) BUILD=0; shift ;;
    --dry-run) DRY=1; shift ;;
    *) die "unknown option $1" ;;
  esac
done
want() { [[ ",$ONLY," == *",$1,"* ]]; }
FW=$HERE/../distro/panelin5k-firewall
fw() { local a=(); (( DRY )) && a=(--dry-run); "$FW" "${a[@]}" "$@"; }
subst() { sed -e "s|@BIN@|$BIN|g" -e "s|@BINDIR@|$BINDIR|g" -e "s|@DOCDIR@|$HERE|g" "$1"; }
record() { (( DRY )) || { mkdir -p "$STATE"; grep -qxF "$1" "$STATE/files" 2>/dev/null || echo "$1" >> "$STATE/files"; }; }
put() { # SRC DEST [subst]: copy (with substitution) and remember it
  if (( DRY )); then say "would write $2"; return; fi
  mkdir -p "$(dirname "$2")"
  if [[ ${3:-} == subst ]]; then subst "$1" > "$2"; else cp "$1" "$2"; fi
  record "$2"; say "wrote $2"
}
has_shell() { command -v omarchy-shell >/dev/null; }
has_noctalia() { command -v noctalia >/dev/null; }

has_block() { [[ -f $1 ]] && grep -qF ">>> $MARK" "$1"; }
insert_block() { # FILE CONTENT-FILE: before the last closing brace of a JSONC object
  local f=$1 content=$2
  has_block "$f" && remove_block "$f"
  if (( DRY )); then say "would add the block to $f"; return; fi
  [[ -f $f.panelin5k-sender-backup ]] || cp "$f" "$f.panelin5k-sender-backup"
  python3 - "$f" "$content" "$MARK" "$NOTE" <<'PY'
import sys
f, content, mark, note = sys.argv[1:]
body = open(content).read()
if not body.endswith("\n"): body += "\n"
block = f"// >>> {mark} ({note})\n" + body + f"// <<< {mark}\n"
s = open(f).read()
i = s.rstrip().rfind("}")
if i < 0: sys.exit(f"{f}: no closing brace")
lines = s[:i].rstrip().splitlines()
j = len(lines) - 1
while j >= 0 and (not lines[j].strip() or lines[j].strip().startswith("//")): j -= 1
if j >= 0 and not lines[j].rstrip().endswith(("{", ",")): lines[j] = lines[j].rstrip() + ","
open(f, "w").write("\n".join(lines) + "\n" + block + s[i:])
PY
  say "added the block to $f"
}
remove_block() {
  local f=$1
  has_block "$f" || return 0
  if (( DRY )); then say "would remove the block from $f"; return; fi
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
  say "removed the block from $f"
}

# Noctalia stores its bar layout and widget instances in ~/.config/noctalia/config.toml. The plugin
# itself is discovered from ~/.local/share/noctalia/plugins; only the bar entry is config.
noctalia_config_write() { # add|remove
  python3 - "$NOCTALIA_CONFIG" "$1" "$NOCTALIA_WIDGET" <<'PY'
import os, re, sys, tomllib

path, action, widget = sys.argv[1:]
START = "# >>> Panelin5K sender (managed by linux/sender/install.sh)"
END = "# <<< Panelin5K sender"
TABLE = f"[widget.{widget}]"
NAME = f'"{widget}"'
s = open(path).read() if os.path.exists(path) else ""


def bar_end_line(lines):
    in_bar = False
    for i, line in enumerate(lines):
        stripped = line.strip()
        if stripped.startswith("[") and not stripped.startswith("[["):
            in_bar = stripped == "[bar.default]"
        if in_bar and re.match(r"end\s*=\s*\[", line):
            return i
    return None


def add_widget_name(text):
    lines = text.splitlines(keepends=True)
    i = bar_end_line(lines)
    if i is None:
        for k, line in enumerate(lines):
            if line.strip() == "[bar.default]":
                lines.insert(k + 1, f'end = [ {NAME} ]\n')
                return "".join(lines)
        return f'[bar.default]\nend = [ {NAME} ]\n\n' + text
    j = i
    while j < len(lines) and "]" not in lines[j]:
        j += 1
    if j >= len(lines):
        raise SystemExit(f"{path}: unterminated end = [ ... ]")
    if i == j:
        if NAME in lines[i]:
            return text
        if '"session"' in lines[i]:
            lines[i] = re.sub(r'("session")', NAME + r", \1", lines[i], count=1)
        else:
            head, tail = lines[i].rsplit("]", 1)
            head = head.rstrip()
            if not head.endswith("["):
                head += ","
            lines[i] = head + " " + NAME + "]" + tail
        return "".join(lines)
    span = "".join(lines[i:j + 1])
    if NAME in span:
        return text
    for k in range(i + 1, j + 1):
        if '"session"' in lines[k]:
            indent = lines[k][:len(lines[k]) - len(lines[k].lstrip())]
            lines.insert(k, f'{indent}{NAME},\n')
            return "".join(lines)
    indent = lines[j][:len(lines[j]) - len(lines[j].lstrip())]
    lines.insert(j, f'{indent}{NAME},\n')
    return "".join(lines)


def remove_widget_name(text):
    lines = text.splitlines(keepends=True)
    i = bar_end_line(lines)
    if i is None:
        return text
    j = i
    while j < len(lines) and "]" not in lines[j]:
        j += 1
    if j >= len(lines):
        return text
    if i == j:
        if NAME not in lines[i]:
            return text
        line = re.sub(rf'{re.escape(NAME)}\s*,\s*', "", lines[i])
        line = re.sub(rf',\s*{re.escape(NAME)}', "", line)
        line = line.replace(NAME, "")
        lines[i] = line
        return "".join(lines)
    out = []
    for k, line in enumerate(lines):
        if i < k < j and line.strip() in (NAME + ",", NAME):
            continue
        out.append(line)
    return "".join(out)


def add_widget_block(text):
    if TABLE in text:
        return text
    if not text.endswith("\n"):
        text += "\n"
    return text + f"\n{START}\n{TABLE}\ntype = \"panelin5k/sender:widget\"\n{END}\n"


def remove_widget_block(text):
    text = re.sub(rf"(?ms)^{re.escape(START)}.*?^{re.escape(END)}\n?", "", text)
    lines = text.splitlines(keepends=True)
    out, skip = [], False
    for line in lines:
        stripped = line.strip()
        if stripped.startswith("[") and not stripped.startswith("[["):
            skip = stripped == TABLE
        if not skip:
            out.append(line)
    return "".join(out)


if action == "add":
    s = add_widget_block(add_widget_name(s))
elif action == "remove":
    s = remove_widget_block(remove_widget_name(s))
else:
    raise SystemExit(f"{path}: unknown action {action}")

try:
    tomllib.loads(s)
except Exception as exc:
    raise SystemExit(f"{path}: refusing to write invalid TOML: {exc}")
open(path, "w").write(s)
PY
}

noctalia_config_add() {
  local f=$NOCTALIA_CONFIG
  if (( DRY )); then say "would add [widget.$NOCTALIA_WIDGET] and \"$NOCTALIA_WIDGET\" to $f"; return; fi
  mkdir -p "$(dirname "$f")"
  [[ -f $f ]] || : > "$f"
  [[ -f $f.panelin5k-sender-backup ]] || cp "$f" "$f.panelin5k-sender-backup"
  noctalia_config_write add || die "could not update $f"
  say "added the bar widget to $f"
}

noctalia_config_remove() {
  local f=$NOCTALIA_CONFIG
  [[ -f $f ]] || return 0
  if (( DRY )); then say "would remove [widget.$NOCTALIA_WIDGET] and \"$NOCTALIA_WIDGET\" from $f"; return; fi
  noctalia_config_write remove || die "could not update $f"
  say "removed the bar widget from $f"
}

noctalia_reload() {
  (( DRY )) && return 0
  has_noctalia && { noctalia msg config-reload >/dev/null 2>&1 || true; }
}

noctalia_plugin_enable() {
  has_noctalia || return 0
  if noctalia msg plugins enable "$NOCTALIA_ID" >/dev/null 2>&1; then
    say "enabled the Noctalia plugin"
  else
    say "start Noctalia, then enable $NOCTALIA_ID in Settings → Plugins"
  fi
}

# Panelin5K was called oMarcLink before: stop and remove the old units, widget, menu block and files
# (the pairing keys in ~/.config/omarclink move to ~/.config/panelin5k, also done by the sender itself).
migrate_old_names() {
  local old_unit=omarclink-sender.service old_plugin=$CONFIG/omarchy/plugins/omarclink.sender
  if command -v systemctl >/dev/null && [[ -f $CONFIG/systemd/user/$old_unit ]]; then
    run systemctl --user disable --now "$old_unit" >/dev/null 2>&1 || true
    run rm -f "$CONFIG/systemd/user/$old_unit"; say "removed the old $old_unit"
  fi
  [[ -x $BINDIR/omarclink-send ]] && { "$BINDIR/omarclink-send" ctl quit >/dev/null 2>&1 || true; run rm -f "$BINDIR/omarclink-send"; }
  if [[ -d $old_plugin ]]; then
    has_shell && { omarchy-plugin-disable omarclink.sender >/dev/null 2>&1 || true; }
    run rm -rf "$old_plugin"; say "removed the old bar widget"
  fi
  local OLD_MARK="oMarcLink sender"
  if [[ -f $MENU ]] && grep -qF ">>> $OLD_MARK" "$MENU"; then MARK_SAVE=$MARK; MARK=$OLD_MARK; remove_block "$MENU"; MARK=$MARK_SAVE; fi
  run rm -f "$DATA/applications/app.omarclink.Sender.desktop"
  if [[ -d $CONFIG/omarclink && ! -e $CONFIG/panelin5k ]]; then run mv "$CONFIG/omarclink" "$CONFIG/panelin5k"; say "moved ~/.config/omarclink to ~/.config/panelin5k"; fi
  # The virtual output is now called PANELIN5K. Saved monitor profiles (hyprmoncfg) and Hyprland rules that still
  # name OMARCLINK no longer match it, and every config reload then resets it to 1920x1080 (capture fails in a loop).
  local f
  for f in "$CONFIG/panelin5k/sender.env" "$CONFIG"/hyprmoncfg/profiles/*.{conf,json,lua} "$CONFIG/hypr/monitors.lua"; do
    [[ -f $f ]] && grep -qi omarclink "$f" || continue
    run sed -i 's/OMARCLINK/PANELIN5K/g; s/omarclink/panelin5k/g' "$f"; say "renamed omarclink to panelin5k in $f"
  done
}

# cargo missing or rustup without a default toolchain: set one up (rustup from pacman if absent, then stable)
ensure_cargo() {
  if cargo --version >/dev/null 2>&1; then return; fi
  if (( DRY )); then say "would set up a Rust toolchain"; return; fi
  if ! command -v rustup >/dev/null; then
    say "no Rust toolchain: installing rustup (sudo pacman -S rustup)"
    sudo pacman -S --needed --noconfirm rustup || die "could not install rustup; run: sudo pacman -S rustup"
  fi
  say "installing the stable Rust toolchain (rustup default stable)"
  rustup default stable >/dev/null || die "rustup default stable failed"
  cargo --version >/dev/null 2>&1 || die "cargo still not usable"
}

install_bin() {
  if (( BUILD )); then
    ensure_cargo
    say "building (cargo build --release)…"
    (( DRY )) || (cd "$HERE" && cargo build --release --quiet)
  fi
  [[ -x $HERE/target/release/panelin5k-send || $DRY == 1 ]] || die "no build at $HERE/target/release/panelin5k-send"
  # A running sender keeps its old binary; restart it afterwards (systemd component).
  if (( DRY )); then say "would install $BIN"; return; fi
  mkdir -p "$BINDIR"
  install -m 0755 "$HERE/target/release/panelin5k-send" "$BIN.new" && mv -f "$BIN.new" "$BIN"
  record "$BIN"; say "installed $BIN"
}
install_systemd() {
  command -v systemctl >/dev/null || { say "systemd: not available, skipped"; return; }
  put "$DIST/systemd/$UNIT" "$CONFIG/systemd/user/$UNIT" subst
  put "$DIST/systemd/panelin5k-sender@.service" "$CONFIG/systemd/user/panelin5k-sender@.service" subst   # several iMacs: see README
  run systemctl --user daemon-reload
  if (( ENABLE )) && ! systemctl --user -q is-active "$UNIT" && [[ -x $BIN ]] && "$BIN" ctl is running; then
    say "a sender started by hand is running: stop it (Ctrl-C), then: systemctl --user enable --now $UNIT"
    run systemctl --user enable "$UNIT" >/dev/null 2>&1 || true
  elif (( ENABLE )); then
    run systemctl --user enable "$UNIT" >/dev/null 2>&1 || true
    run systemctl --user restart "$UNIT"
    (( DRY )) || say "enabled and (re)started $UNIT (starts with the desktop from now on)"
  fi
}
install_app() {
  put "$DIST/applications/app.panelin5k.Sender.desktop" "$DATA/applications/app.panelin5k.Sender.desktop" subst
  local icon=$DATA/icons/hicolor/scalable/apps/panelin5k.svg
  if [[ -f $icon ]]; then say "icon already present ($icon)"; else put "$ICON_SRC" "$icon"; fi
  command -v update-desktop-database >/dev/null && run update-desktop-database -q "$DATA/applications" || true
}
install_plugin() {
  [[ -d $CONFIG/omarchy ]] || { say "plugin: no Omarchy config, skipped"; return; }
  if (( DRY )); then say "would copy the bar widget to $PLUGIN"; return; fi
  mkdir -p "$PLUGIN"
  for f in "$DIST/omarchy/plugin/$PLUGIN_ID"/*; do subst "$f" > "$PLUGIN/$(basename "$f")"; done
  touch "$PLUGIN/.panelin5k-sender-managed"
  if command -v omarchy-plugin-validate >/dev/null; then omarchy-plugin-validate "$PLUGIN" >/dev/null || die "the bar widget does not validate (omarchy-plugin-validate $PLUGIN)"; fi
  say "copied the bar widget to $PLUGIN"
  if has_shell; then
    omarchy-shell shell rescanPlugins >/dev/null 2>&1 || true
    omarchy-plugin-enable "$PLUGIN_ID" --section right >/dev/null 2>&1 && say "enabled it in the bar (right side)" || say "enable it in the bar settings (Panelin5K Sender)"
  fi
}
install_menu() {
  [[ -d $CONFIG/omarchy ]] || { say "menu: no Omarchy config, skipped"; return; }
  [[ -f $MENU ]] || { (( DRY )) || { mkdir -p "$(dirname "$MENU")"; echo "{" > "$MENU"; echo "}" >> "$MENU"; record "$MENU"; }; }
  local tmp; tmp=$(mktemp); subst "$DIST/omarchy/menu/panelin5k-sender-menu.jsonc" > "$tmp"
  insert_block "$MENU" "$tmp"; rm -f "$tmp"
}
install_noctalia() {
  has_noctalia || { say "noctalia: Noctalia is not installed, skipped"; return; }
  if (( DRY )); then
    say "would copy the Noctalia plugin to $NOCTALIA_PLUGIN"
    say "would enable $NOCTALIA_ID and add the bar widget to $NOCTALIA_CONFIG"
    return
  fi
  mkdir -p "$NOCTALIA_PLUGIN"
  local f
  for f in "$DIST/cachyos/noctalia/panelin5k.sender"/*; do
    subst "$f" > "$NOCTALIA_PLUGIN/$(basename "$f")"
    record "$NOCTALIA_PLUGIN/$(basename "$f")"
  done
  touch "$NOCTALIA_PLUGIN/.panelin5k-sender-managed"
  record "$NOCTALIA_PLUGIN/.panelin5k-sender-managed"
  if noctalia plugins lint "$NOCTALIA_PLUGIN" >/dev/null 2>&1; then
    say "copied the Noctalia plugin to $NOCTALIA_PLUGIN"
  else
    die "the Noctalia plugin does not validate (noctalia plugins lint $NOCTALIA_PLUGIN)"
  fi
  noctalia_plugin_enable
  noctalia_config_add
  noctalia_reload
  say "Noctalia: bar widget, panel and /p5k menu installed"
}
install_firewall() {
  [[ -x $FW ]] || { say "firewall: $FW is missing, skipped"; return 0; }
  fw install sender || say "firewall: not set. Files from the iMac to this desktop need: sudo ufw allow in on thunderbolt0 to any port 47803 proto tcp"
}

# PipeWire 1.6 (shipped with Omarchy 4.6) writes pw-record's stdout as a Sun AU file (big-endian samples) unless
# --raw is given, so a sender built before that fix streams white noise to the iMac. The build here passes --raw
# (src/audio.rs); this only reports the version and catches an old sender that is still running.
pipewire_version() { pw-record --version 2>/dev/null | sed -n 's/^Linked with libpipewire //p' | head -n 1; }
version_ge() { [[ "$(printf '%s\n%s\n' "$1" "$2" | sort -V | head -n 1)" == "$2" ]]; }   # $1 >= $2
old_audio_capture() { # pw-record processes (by name, not a command-line search) of a sender, without --raw
  pgrep -a -x pw-record 2>/dev/null | grep -F 'node.name = panelin5k-sender' | grep -v -- ' --raw ' || true
}
check_audio() {
  command -v pw-record >/dev/null || { say "audio: pw-record (pipewire) not found: the iMac gets no sound"; return 0; }
  local v; v=$(pipewire_version)
  if [[ -n $v ]] && version_ge "$v" 1.6; then
    say "audio: PipeWire $v (Omarchy 4.6 or newer): recording with pw-record --raw"
  fi
  if [[ -n $(old_audio_capture) ]]; then
    say "audio: a sender built before the PipeWire 1.6 fix is still running (white noise on the iMac)."
    say "       restart it: systemctl --user restart $UNIT (or quit the one started by hand)"
  fi
}

uninstall_noctalia() {
  if has_noctalia; then
    (( DRY )) || noctalia msg plugins disable "$NOCTALIA_ID" >/dev/null 2>&1 || true
  fi
  noctalia_config_remove
  if [[ -f $NOCTALIA_PLUGIN/.panelin5k-sender-managed ]]; then
    if (( DRY )); then
      say "would remove $NOCTALIA_PLUGIN"
    else
      rm -rf "$NOCTALIA_PLUGIN"
      say "removed $NOCTALIA_PLUGIN"
    fi
  fi
  noctalia_reload
}

uninstall_all() {
  if want systemd && command -v systemctl >/dev/null; then
    run systemctl --user disable --now "$UNIT" >/dev/null 2>&1 || true
  fi
  if want bin || want systemd; then [[ -x $BIN ]] && { "$BIN" ctl quit >/dev/null 2>&1 || true; }; fi   # a sender started by hand
  want menu && remove_block "$MENU"
  want noctalia && uninstall_noctalia
  want firewall && [[ -x $FW ]] && { fw remove sender || true; }
  if want plugin && [[ -f $PLUGIN/.panelin5k-sender-managed ]]; then
    has_shell && { omarchy-plugin-disable "$PLUGIN_ID" >/dev/null 2>&1 || true; }
    run rm -rf "$PLUGIN"; say "removed $PLUGIN"
    has_shell && { omarchy-shell shell rescanPlugins >/dev/null 2>&1 || true; }
  fi
  if [[ -f $STATE/files ]]; then
    while read -r f; do
      case $f in
        */systemd/user/*) want systemd || continue ;;
        */applications/*|*/icons/*) want app || continue ;;
        */noctalia/plugins/*) want noctalia || continue ;;
        "$BIN") want bin || continue ;;
        "$MENU") continue ;;
      esac
      [[ -e $f ]] && { if (( DRY )); then say "would remove $f"; else rm -f "$f"; say "removed $f"; fi; }
    done < "$STATE/files"
    (( DRY )) || [[ $ONLY != "bin,systemd,app,plugin,menu,firewall,noctalia" ]] || rm -rf "$STATE"
  fi
  command -v systemctl >/dev/null && run systemctl --user daemon-reload || true
  say "your pairing keys stay in ~/.config/panelin5k/sender.json (delete it to forget everything)"
}

status_all() {
  st() { printf "  %-8s %s\n" "$1" "$2"; }
  [[ -x $BIN ]] && st bin "installed ($BIN)" || st bin "not installed"
  if command -v systemctl >/dev/null; then
    st systemd "$(systemctl --user is-enabled $UNIT 2>/dev/null || echo not installed), $(systemctl --user is-active $UNIT 2>/dev/null || true)"
  fi
  [[ -f $DATA/applications/app.panelin5k.Sender.desktop ]] && st app installed || st app "not installed"
  [[ -f $PLUGIN/.panelin5k-sender-managed ]] && st plugin installed || st plugin "not installed"
  has_block "$MENU" && st menu installed || st menu "not installed"
  if command -v pw-record >/dev/null; then
    if [[ -n $(old_audio_capture) ]]; then st audio "old sender running without pw-record --raw: white noise on the iMac, restart it"
    else st audio "PipeWire $(pipewire_version || true)"; fi
  else st audio "pw-record missing (no sound)"; fi
  [[ -x $FW ]] && st firewall "$("$FW" status sender 2>&1 | sed 's/^ *firewall: //' | head -1)" || st firewall "not available"
  if has_noctalia; then
    local noctalia_plugins
    noctalia_plugins=$(noctalia msg plugins list 2>/dev/null || true)
    if [[ $noctalia_plugins == *"$NOCTALIA_ID "*" enabled"* ]]; then
      if [[ -f $NOCTALIA_CONFIG ]] && grep -q "^\[widget\.$NOCTALIA_WIDGET\]" "$NOCTALIA_CONFIG"; then
        st noctalia "plugin enabled, bar widget configured"
      else
        st noctalia "plugin enabled, bar widget not configured"
      fi
    else
      st noctalia "not installed"
    fi
  else
    st noctalia "not installed"
  fi
  [[ -x $BIN ]] && { echo; "$BIN" ctl status 2>/dev/null | sed 's/^/  /' || echo "  the sender is not running"; }
}

case $cmd in
  install)
    echo "Panelin5K sender: install"
    migrate_old_names
    for c in bin systemd app plugin menu firewall noctalia; do want "$c" && "install_$c"; done
    (( DRY )) || check_audio
    echo "done. The iMac display appears when the Thunderbolt cable is connected; click the Panelin5K bar icon to open the panel (Connect/Disconnect)." ;;
  uninstall) echo "Panelin5K sender: uninstall"; uninstall_all ;;
  status) echo "Panelin5K sender:"; status_all ;;
  *) die "unknown command $cmd" ;;
esac
