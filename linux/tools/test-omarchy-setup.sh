#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-only
# panelin5k-setup preflight and update in a sandbox: a copy of the installer, a temporary HOME and fakes for
# every command that would touch the system (sudo, snapper, systemctl, hyprctl, cargo, ...). No root.
set -uo pipefail
[[ $EUID -ne 0 ]] || { echo "run as a normal user"; exit 1; }
LINUX="$(cd "$(dirname "$0")/.." && pwd)"
T="$(mktemp -d "${TMPDIR:-/tmp}/p5k-setup.XXXXXX")" || exit 1; trap 'rm -rf "$T"' EXIT
FAIL=0
ok() { echo "ok   $1"; }; ko() { echo "FAIL $1"; FAIL=1; }
has() { [[ $3 == *"$2"* ]] && ok "$1" || ko "$1: expected '$2' in: $3"; }
hasnt() { [[ $3 != *"$2"* ]] && ok "$1" || ko "$1: unexpected '$2' in: $3"; }

# ── sandbox ──
S="$T/src/linux"; mkdir -p "$S/distro" "$S/receiver" "$S/control" "$S/tray" "$T/bin" "$T/home/.config/hypr" "$T/state" "$T/etc" "$T/net/thunderbolt0"
cp -r "$LINUX/distro/omarchy" "$S/distro/"; cp -r "$LINUX/receiver/dist" "$S/receiver/"
touch "$S/receiver/Cargo.toml" "$S/control/Cargo.toml" "$S/tray/Cargo.toml" "$T/etc/arch-release" "$T/etc/limine"
printf 'require("config.misc")\n' >"$T/home/.config/hypr/hyprland.lua"
echo 1500 >"$T/net/thunderbolt0/mtu"
fake() { { echo '#!/usr/bin/env bash'; echo "echo \"$1 \$*\" >>\"$T/log\""; cat; } >"$T/bin/$1"; chmod +x "$T/bin/$1"; }
for c in udevadm modprobe ip notify-send omarchy-shell omarchy-plugin-enable omarchy-plugin-validate curl gcc make; do fake $c </dev/null; done
fake sudo <<<'"$@"'
fake hyprctl </dev/null
fake systemctl </dev/null                       # is-active succeeds: a running receiver
fake lsmod <<<'echo "thunderbolt_net 1 0"'
fake getent <<<'exit 0'
fake ufw <<<'[[ $1 == status ]] && echo "Status: active"; exit 0'
fake snapper <<<'[[ $1 == list-configs ]] && { echo "Config | Subvolume"; echo "root   | /"; exit 0; }; [[ -z ${FAKE_SNAP_FAIL:-} ]] || exit 1; echo 42'
fake uname <<<'[[ $1 == -r ]] && { echo 7.4.1-1-omarchy; exit; }; exec /usr/bin/uname "$@"'
fake df <<<'printf "h\nx 1 1 ${FAKE_FREE_KB:-1048576} 1%% /\n"'
fake cargo <<'F'
[[ -n ${FAKE_NO_CARGO:-} ]] && { echo "No version is set for shim: cargo" >&2; exit 1; }
[[ $1 == --version ]] && exit 0
while (($#)); do [[ $1 == --manifest-path ]] && m=$2; shift; done
d="$(dirname "$m")"; mkdir -p "$d/target/release"
case ${d##*/} in receiver) b=(receiver ctl) ;; *) b=("${d##*/}") ;; esac
for n in "${b[@]}"; do printf '#!/bin/sh\n# %s\n' "${FAKE_VER:-v1}" >"$d/target/release/panelin5k-$n"; done
F
fake mise <<'F'
[[ $1 == ls ]] && { [[ -n ${FAKE_MISE_RUST:-} ]] && echo "rust  $FAKE_MISE_RUST (symlink)"; exit 0; }
[[ $1 == exec ]] && { shift 3; shift; FAKE_NO_CARGO= exec "$(dirname "$0")/cargo" "$@"; }
exit 1
F
export HOME="$T/home" PATH="$T/bin:$PATH" PANELIN5K_MODEL=iMac18,3 PANELIN5K_STATE_DIR="$T/state" \
    PANELIN5K_ARCH_RELEASE="$T/etc/arch-release" PANELIN5K_LIMINE_DEFAULT="$T/etc/limine" \
    PANELIN5K_TB_CONF="$T/etc/tb.conf" PANELIN5K_TB_MTU_RULE="$T/etc/tb.rules" PANELIN5K_SYS_NET="$T/net" \
    PANELIN5K_NO_NOTIFY=1 OMARCHY_PATH="$T/nonexistent"
unset XDG_CONFIG_HOME XDG_DATA_HOME XDG_CACHE_HOME HYPRLAND_INSTANCE_SIGNATURE
SETUP="$S/distro/omarchy/panelin5k-setup"; BIN="$HOME/.local/bin"; BAK="$HOME/.local/share/panelin5k/backup"
log() { cat "$T/log" 2>/dev/null; : >"$T/log"; }

# ── preflight ──
out="$("$SETUP" preflight 2>&1)"; rc=$?
has "full preflight: 7.4 refused on the 18,3" "kernel series 7.4 is not verified" "$out"
[[ $rc != 0 ]] && ok "full preflight fails" || ko "full preflight rc"
out="$(FAKE_FREE_KB=1000 "$SETUP" preflight receiver integration firewall hooks 2>&1)"; rc=$?
[[ $rc == 0 ]] && ok "non-kernel stages: unsupported kernel and full disk do not block" || ko "non-kernel preflight: $out"
hasnt "non-kernel stages: no kernel check" "kernel series" "$out"
out="$("$SETUP" preflight system --modules thunderbolt 2>&1)"; rc=$?
[[ $rc == 0 ]] && ok "system --modules thunderbolt passes on 7.4" || ko "thunderbolt preflight: $out"
out="$(FAKE_FREE_KB=1000 "$SETUP" preflight system --modules 5k 2>&1)"
has "system 5k: disk checked" "the 5K build needs about 8" "$out"
log >/dev/null
out="$("$SETUP" install --yes 2>&1)"; rc=$?; l="$(log)"
[[ $rc != 0 && ! -e $BIN && $l != *sudo* ]] && ok "full install on 7.4: refused, nothing changed" || ko "full install: $out"
has "full install on 7.4: points to update" "panelin5k-setup update" "$out"

# ── cargo ──
out="$(FAKE_NO_CARGO=1 FAKE_MISE_RUST=1.100.1 "$SETUP" preflight receiver 2>&1)"
has "shim without toolchain: mise Rust used" "mise exec rust@1.100.1 -- cargo" "$out"
out="$(FAKE_NO_CARGO=1 "$SETUP" preflight receiver 2>&1)"; rc=$?
has "no cargo, no mise Rust: clear message" "cargo missing (sudo pacman -S --needed rust" "$out"
[[ $rc != 0 ]] && ok "no cargo: preflight fails" || ko "no cargo rc"
log >/dev/null

# ── dry run of an update over an existing install ──
mkdir -p "$BIN"; for n in receiver ctl control tray; do printf 'old\n' >"$BIN/panelin5k-$n"; chmod +x "$BIN/panelin5k-$n"; done
printf -- '-- old snippet\n' >"$HOME/.config/hypr/panelin5k.lua"
snap() { (cd "$T" && find home etc state src -type f -exec cksum {} + | sort); }
before="$(snap)"; out="$("$SETUP" update --dry-run 2>&1)"; rc=$?; l="$(log)"
[[ $rc == 0 && $(snap) == "$before" ]] && ok "update --dry-run changes no file" || ko "dry run: $out"
hasnt "dry run: no sudo except the read-only ufw status" "sudo snapper" "$l"
has "dry run: snapshot" "snapper -c root create" "$out"
has "dry run: restart" "systemctl --user restart panelin5k-receiver.service" "$out"
has "dry run: hypr reload" "would run hyprctl reload" "$out"

# ── snapshot failure stops before any change ──
out="$(FAKE_SNAP_FAIL=1 "$SETUP" update --yes 2>&1)"; rc=$?; log >/dev/null
[[ $rc != 0 && ! -e $T/etc/tb.rules && $(cat "$BIN/panelin5k-ctl") == old ]] && ok "failed snapshot: nothing changed" || ko "snapshot failure: $out"

# ── update ──
out="$(FAKE_NO_CARGO=1 FAKE_MISE_RUST=1.100.1 "$SETUP" update --yes 2>&1)"; rc=$?; l="$(log)"
[[ $rc == 0 ]] && ok "update succeeds" || ko "update: $out"
has "snapshot taken" "snapper -c root create --print-number" "$l"
[[ $(grep -nm1 'snapper -c root create' <<<"$l" | cut -d: -f1) -lt $(grep -nm1 'sudo install' <<<"$l" | cut -d: -f1) ]] && ok "snapshot comes first" || ko "snapshot order"
[[ $(cat "$T/etc/tb.conf") == thunderbolt_net ]] && grep -q 'mtu 60000' "$T/etc/tb.rules" && ok "MTU rule and modules-load written" || ko "thunderbolt files"
grep -q v1 "$BIN/panelin5k-receiver" && grep -q v1 "$BIN/panelin5k-tray" && ok "binaries and tray updated" || ko "binaries"
[[ $(cat "$BAK/panelin5k-receiver") == old && $(cat "$BAK/panelin5k-tray") == old ]] && ok "old binaries kept" || ko "binary backup"
[[ $(cat "$BAK/panelin5k.lua") == "-- old snippet" ]] && grep -q 'immediate = true' "$HOME/.config/hypr/panelin5k.lua" && ok "snippet updated, old one kept" || ko "snippet"
has "hyprland reloaded" "hyprctl -i 0 reload" "$l"
has "receiver restarted" "systemctl --user restart panelin5k-receiver.service" "$l"
grep -q '"backup"' "$T/state/state.json" && grep -q '"snapshot"' "$T/state/state.json" && grep -q '"module_thunderbolt"' "$T/state/state.json" && ok "recorded in the state file" || ko "state: $(cat "$T/state/state.json")"

# ── a second run changes nothing and leaves the running receiver alone ──
echo 60000 >"$T/net/thunderbolt0/mtu"
out="$("$SETUP" update --yes 2>&1)"; rc=$?; l="$(log)"
[[ $rc == 0 ]] && ok "second update succeeds" || ko "second update: $out"
hasnt "no new snapshot" "snapper -c root create" "$l"
hasnt "no restart" "systemctl --user restart panelin5k-receiver" "$l"
hasnt "no hypr reload" "reload" "$(grep hyprctl <<<"$l")"
[[ $(cat "$BAK/panelin5k-receiver") == old ]] && ok "backup not overwritten by an identical build" || ko "backup overwritten"

# ── remove ──
"$SETUP" remove --yes integration receiver >/dev/null 2>&1; log >/dev/null
[[ ! -e $BIN/panelin5k-receiver && ! -e $BAK/panelin5k-receiver && ! -e $BAK/panelin5k.lua ]] && ok "remove deletes binaries and backups" || ko "remove"

((FAIL)) && { echo "SOME FAILED"; exit 1; }; echo "ALL OK"
