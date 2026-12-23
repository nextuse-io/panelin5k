#!/usr/bin/env bash
# SPDX-License-Identifier: MIT
# panelin5k-system: one installer for the iMac18,3 and iMac19,1 receiver's system prerequisites.
#
#   panelin5k-system.sh status
#   panelin5k-system.sh apply  [--dry-run] [--yes] <boot|5k|igpu|audio|thunderbolt|all>...
#   panelin5k-system.sh remove [--dry-run] [--yes] <boot|5k|igpu|audio|thunderbolt|all>...
#   panelin5k-system.sh preflight        read-only checks
#   panelin5k-system.sh current MODULE   exit 0 if applying it would change nothing (only thunderbolt can tell)
#
# Modules (vendored and corrected from omarchy-imac18-3, MIT; see THIRD_PARTY_NOTICES.md):
#   boot   remove shadowing limine.conf copies, keep the EFI fallback sane, install a post.d hook
#   5k     patched amdgpu (stitched 5120x2880 output) + amdgpu.tiled_stitch=1
#   igpu   "macOS mode": set_os so the Intel HD 630 is visible (VAAPI), headless i915, brightness
#   audio  CS8409 speaker/microphone driver (DKMS, pinned upstream commit + our patch)
#   thunderbolt  thunderbolt_net loaded at every boot
# `all` applies in the order boot, 5k, igpu, audio, thunderbolt (boot first, so a broken ESP is fixed before any
# boot-image rebuild) and removes in the reverse order.
#
# Differences from imac-patcher: kernel options are written as a managed block that works with
# both `KERNEL_CMDLINE[default]=` and `+=` (the upstream sed silently did nothing on `+=`),
# every change is verified against the embedded UKI cmdline, and the UKI is found by glob.
# Everything here changes boot files and needs sudo; --dry-run prints what would run.
set -uo pipefail

HERE="$(cd "$(dirname "$(readlink -f "${BASH_SOURCE[0]}")")" && pwd)"
# Hardware layer: linux/hardware/ (PANELIN5K_HW_DIR overrides it): imac-5k/{5k,audio} is shared by the 27" 5K iMacs,
# imac18-3/igpu is for the iMac18,3 only. Distro glue (boot/, lib/) sits next to this script.
HW_ROOT="${PANELIN5K_HW_DIR:-$HERE/../../hardware}"
HW="$HW_ROOT/imac-5k"
IG="$HW_ROOT/imac18-3/igpu"
# shellcheck source=lib/limine-cmdline.sh
. "$HERE/lib/limine-cmdline.sh"
# shellcheck source=lib/models.sh
. "$HERE/lib/models.sh"

DRY=0; YES=0
KREL="$(uname -r)"
say()  { printf '\033[1;33m==>\033[0m %s\n' "$*"; }
warn() { printf '\033[1;31m!!\033[0m %s\n' "$*" >&2; }
ok()   { printf '  \033[1;32m✓\033[0m %s\n' "$*"; }
bad()  { printf '  \033[1;31m✗\033[0m %s\n' "$*"; }
note() { printf '  \033[0;37m·\033[0m %s\n' "$*"; }
# Run a mutating command (or print it in --dry-run).
run()  { if ((DRY)); then printf '  [dry-run] %s\n' "$*"; else "$@"; fi; }
confirm() { ((YES || DRY)) && return 0; local a; read -rp "$1 [y/N] " a </dev/tty; [[ $a == [yY]* ]]; }

# ── common facts ──────────────────────────────────────────────────────────────
is_imac() { model_supported; }
is_183() { [[ $P5K_MODEL == iMac18,3 ]]; }   # parts built for that model only (igpu)
newest_kernel() { local d; for d in /usr/lib/modules/*/kernel; do basename "$(dirname "$d")"; done | sort -V | tail -1; }
TARGET_KREL="${PANELIN5K_KREL:-$(newest_kernel)}"; TARGET_KREL="${TARGET_KREL:-$KREL}"
uki_for() { local pb; pb="$(cat "/usr/lib/modules/$1/pkgbase" 2>/dev/null || echo linux)"; echo "/boot/EFI/Linux/omarchy_${pb}.efi"; }
UKI_PATH="$(uki_for "$TARGET_KREL")"
FALLBACK=/boot/EFI/BOOT/BOOTX64.EFI
SHADOWS=(/boot/EFI/limine/limine.conf /boot/EFI/BOOT/limine.conf /boot/boot/limine/limine.conf /boot/limine/limine.conf)
HYGIENE_HOOK=/etc/boot/hooks/post.d/95-limine-esp-hygiene

# Embedded cmdline of the UKI on the ESP (root-only). Empty if unreadable.
uki_cmdline() {
    sudo bash -c 'tmp=$(mktemp); trap "rm -f $tmp" EXIT; objcopy -O binary --only-section=.cmdline "$1" "$tmp" 2>/dev/null; tr -d "\0" <"$tmp"' _ "${1:-$UKI_PATH}" 2>/dev/null
}
# verify_uki <must-contain...>: every token must be in the embedded cmdline.
verify_uki() {
    ((DRY)) && return 0
    local line t; line="$(uki_cmdline)"
    [[ -n $line ]] || { warn "could not read the embedded cmdline of $UKI_PATH"; return 1; }
    for t in "$@"; do grep -qF -- "$t" <<<"$line" || { warn "UKI cmdline is missing '$t' -- do NOT reboot; see $UKI_PATH"; return 1; }; done
    say "embedded UKI cmdline verified"
}
rebuild_uki() { say "rebuilding the UKI (limine-mkinitcpio)"; run sudo limine-mkinitcpio; }
fallback_is_uki() {
    sudo bash -c 'p=$(mktemp); trap "rm -f $p" EXIT; objcopy -O binary --only-section=.cmdline "$1" "$p" 2>/dev/null; [[ -s $p ]]' _ "$FALLBACK" 2>/dev/null
}

# ── module: boot ──────────────────────────────────────────────────────────────
boot_state() {
    sudo -n true 2>/dev/null || { echo "n/a (needs sudo)"; return; }
    local s=0 f; for f in "${SHADOWS[@]}"; do sudo test -f "$f" && ((s++)); done
    local uki=no; fallback_is_uki && uki=yes
    local hook=no; [[ -x $HYGIENE_HOOK ]] && hook=yes
    if ((s == 0)) && [[ $uki == no && $hook == yes ]]; then echo applied
    elif ((s == 0)) && [[ $uki == no ]]; then echo "partial (hook missing)"
    else echo "not-applied (shadow configs: $s, fallback is UKI: $uki)"; fi
}
boot_apply() {
    cat <<'TXT'

boot: deletes stray limine.conf copies under /boot/EFI (archived first); if the EFI fallback is a
UKI copy, restores the Limine binary there (UKI kept as BOOTX64.UKI-bypass.backup); installs a
post.d hook. /boot/limine.conf itself is untouched.
TXT
    confirm "Repair the boot configuration?" || return 1
    run sudo mkdir -p /boot/limine-conf-shadow-backup
    local f
    for f in "${SHADOWS[@]}"; do
        sudo test -f "$f" || continue
        run sudo cp -f "$f" "/boot/limine-conf-shadow-backup/$(printf '%s' "${f#/boot/}" | tr / _)"
        run sudo rm -f "$f" && say "removed shadowing config $f"
    done
    if fallback_is_uki; then
        local src=/usr/share/limine/BOOTX64.EFI
        sudo test -f "$src" || { warn "no Limine binary at $src; install the limine package"; return 1; }
        say "restoring Limine at the EFI fallback (was a UKI copy)"
        run sudo cp -f "$FALLBACK" /boot/EFI/BOOT/BOOTX64.UKI-bypass.backup
        run sudo cp -f "$src" "$FALLBACK"
    fi
    run sudo install -Dm755 "$HERE/boot/95-limine-esp-hygiene" "$HYGIENE_HOOK"
    run sudo sync
    say "boot: done"
}
boot_remove() { run sudo rm -f "$HYGIENE_HOOK"; say "hygiene hook removed (ESP layout stays as stock Omarchy)"; }

# ── module: 5k ────────────────────────────────────────────────────────────────
amdgpu_patched_for() { [[ -n "$(find "/usr/lib/modules/$1/kernel/drivers/gpu/drm/amd" -name 'amdgpu.ko*.stock-backup' 2>/dev/null | head -1)" ]]; }
k5_state() {
    local mod=no par=no res=no opt=no
    amdgpu_patched_for "$KREL" && mod=yes
    [[ -e /sys/module/amdgpu/parameters/tiled_stitch ]] && par=yes
    command -v hyprctl >/dev/null && hyprctl monitors 2>/dev/null | grep -q 5120x2880 && res=yes
    lc_has amdgpu.tiled_stitch=1 && opt=yes
    if [[ $mod == yes && $par == yes && $res == yes ]]; then
        echo "applied (patched amdgpu, 5120x2880 active; explicit tiled_stitch=1 option: $opt)"
    elif [[ $mod == yes ]]; then echo "partial (module patched: $mod, param: $par, 5K active: $res)"
    else echo not-applied; fi
}
k5_apply() {
    [[ $TARGET_KREL != "$KREL" ]] && say "kernel $TARGET_KREL is installed but $KREL is running: building for $TARGET_KREL"
    if amdgpu_patched_for "$TARGET_KREL"; then
        note "amdgpu already patched for $TARGET_KREL; skipping the 20-40 min build"
        lc_has amdgpu.tiled_stitch=1 || { confirm "Add amdgpu.tiled_stitch=1 explicitly?" && run lc_set_block 5k amdgpu.tiled_stitch=1; }
    else
        local t missing=(); for t in gcc make ld bc pahole flex bison zstd curl tar git; do command -v "$t" >/dev/null || missing+=("$t"); done
        ((${#missing[@]})) && { warn "missing build tools: ${missing[*]} (sudo pacman -S --needed base-devel bc pahole zstd curl git)"; return 1; }
        [[ -e /usr/lib/modules/$TARGET_KREL/build/Module.symvers ]] || { warn "linux-headers missing for $TARGET_KREL (sudo pacman -S linux-omarchy-headers)"; return 1; }
        confirm "Build and install the patched amdgpu module (20-40 min, needs ~8 GB in ~/.cache)?" || return 1
        run sudo "$HW/5k/patch-imac5k-amdgpu.sh" --kernel "$TARGET_KREL" || return 1
    fi
    rebuild_uki
    verify_uki amdgpu.tiled_stitch=1 && say "5k: reboot to activate"
}
k5_remove() {
    local k; for k in "$KREL" "$TARGET_KREL"; do amdgpu_patched_for "$k" && run sudo "$HW/5k/patch-imac5k-amdgpu.sh" --restore --kernel "$k"; done
    run lc_remove_block 5k
    rebuild_uki
    say "5k: reboot to return to the stock amdgpu"
}

# ── module: igpu ("macOS mode") ───────────────────────────────────────────────
IGPU_OPTS=(snd_hda_core.gpu_bind=0 i915.disable_display=1 i915.vbt_firmware=imac18-3/headless-vbt.bin module_blacklist=i2c_i801)
IGPU_RULES=(61-imac-dri-names.rules 62-imac-smbus-acpi.rules)
igpu_state() {
    is_183 || { echo "n/a (not an iMac18,3)"; return; }
    local have=0 total=8 c
    [[ -f /usr/lib/firmware/imac18-3/headless-vbt.bin ]] && ((have++))
    [[ -f /etc/udev/rules.d/${IGPU_RULES[1]} ]] && ((have++))
    [[ -f /etc/mkinitcpio.conf.d/zz-imac-igpu.conf && -f /etc/initcpio/acpi_override/imac-bcl100.aml ]] && ((have++))
    lc_has i915.vbt_firmware=imac18-3/headless-vbt.bin && ((have++))
    systemctl is-enabled -q imac-backlight-nvram.service 2>/dev/null && ((have++))
    [[ -x /etc/initcpio/post/imac-setos ]] && ((have++))
    [[ -e /sys/bus/pci/devices/0000:00:02.0 ]] && ((have++))
    [[ -e /dev/dri/intel-render ]] && ((have++))
    if ((have == total)); then echo applied; elif ((have == 0)); then echo not-applied
    else echo "partial ($have/$total; reboot needed if set_os/i915 items are the missing ones)"; fi
}
igpu_apply() {
    is_183 || { warn "not an iMac18,3"; return 1; }
    if ! command -v iasl >/dev/null || ! pacman -Q intel-media-driver >/dev/null 2>&1; then
        say "installing acpica and intel-media-driver"
        run sudo pacman -S --needed --noconfirm acpica intel-media-driver || return 1
    fi
    cat <<TXT

igpu: boots in "macOS mode" (kernel tells the firmware via set_os) so the Intel HD 630 appears.
Headless i915 (no outputs), Radeon keeps the display. Undo: $0 remove igpu
TXT
    confirm "Boot in macOS mode from now on?" || return 1
    local c
    run sudo install -Dm755 "$IG/mkinitcpio/imac-setos" /etc/initcpio/post/imac-setos || return 1
    run sudo install -Dm644 "$IG/vbt/headless-vbt.bin" /usr/lib/firmware/imac18-3/headless-vbt.bin || return 1
    for c in "${IGPU_RULES[@]}"; do run sudo install -Dm644 "$IG/udev/$c" "/etc/udev/rules.d/$c" || return 1; done
    run sudo udevadm control --reload
    run sudo udevadm trigger -s drm -s pci
    run sudo "$IG/acpi/make-bcl100" /etc/initcpio/acpi_override/imac-bcl100.aml || return 1
    run sudo install -Dm644 "$IG/mkinitcpio/zz-imac-igpu.conf" /etc/mkinitcpio.conf.d/zz-imac-igpu.conf || return 1
    # Kernel options: managed block (works for `=` and `+=`); drop any inline copy an old imac-patcher left.
    local o; for o in "${IGPU_OPTS[@]}"; do lc_has "$o" && ! grep -q 'panelin5k:igpu' "$LIMINE_DEFAULT" && run lc_strip_legacy "$o"; done
    run lc_set_block igpu "${IGPU_OPTS[@]}" || return 1
    run sudo install -Dm755 "$IG/bin/imac-backlight-nvram" /usr/local/bin/imac-backlight-nvram || return 1
    run sudo install -Dm644 "$IG/systemd/imac-backlight-nvram.service" /etc/systemd/system/imac-backlight-nvram.service || return 1
    run sudo systemctl daemon-reload
    run sudo systemctl enable --now imac-backlight-nvram.service
    # Hyprland stays on the Radeon by name (card numbers shift once i915 loads).
    local hl="$HOME/.config/hypr/hyprland.lua"
    run install -Dm644 "$IG/hypr/imac-gpu.lua" "$HOME/.config/hypr/imac-gpu.lua"
    grep -q 'hypr.imac-gpu' "$hl" 2>/dev/null || ((DRY)) || \
        sed -i 's|^require("hypr.monitors")|require("hypr.imac-gpu") -- Radeon stays the desktop GPU when the Intel iGPU is exposed\nrequire("hypr.monitors")|' "$hl"
    rebuild_uki || return 1
    # Never leave the machine in the half-applied state imac-patcher did: the options MUST be in the UKI.
    verify_uki "${IGPU_OPTS[@]}" || return 1
    ((DRY)) || sudo grep -qa 'iMac18,3' "$UKI_PATH" || { warn "the UKI does not list iMac18,3 (imac-setos hook did not run)"; return 1; }
    say "igpu: done. Reboot, then check:  $IG/scripts/igpu-check"
}
igpu_remove() {
    is_183 || { note "igpu is for the iMac18,3 only: nothing to remove"; return 0; }
    local c o
    run sudo rm -f /etc/initcpio/post/imac-setos /usr/local/bin/imac-backlight-nvram /etc/systemd/system/imac-backlight-nvram.service \
        /etc/mkinitcpio.conf.d/zz-imac-igpu.conf /etc/initcpio/acpi_override/imac-bcl100.aml /usr/lib/firmware/imac18-3/headless-vbt.bin
    run sudo systemctl disable --now imac-backlight-nvram.service 2>/dev/null
    for c in "${IGPU_RULES[@]}"; do run sudo rm -f "/etc/udev/rules.d/$c"; done
    run sudo udevadm control --reload; run sudo systemctl daemon-reload
    run lc_remove_block igpu
    for o in "${IGPU_OPTS[@]}"; do run lc_strip_legacy "$o"; done
    ((DRY)) || { sed -i '/require("hypr.imac-gpu")/d' "$HOME/.config/hypr/hyprland.lua" 2>/dev/null; rm -f "$HOME/.config/hypr/imac-gpu.lua"; }
    rebuild_uki
    say "igpu: reboot to return to the plain boot (iGPU hidden)"
}

# ── module: audio ──────────────────────────────────────────────────────
# The in-kernel CS8409 driver finds no speaker output on this board. Upstream driver (GPL-2.0), fetched at a
# pinned commit and never vendored; our headset-capture patch (GPL-2.0) sits in hardware/imac-5k/audio/.
AUDIO_REPO=https://github.com/jackdanyell/imac18-3-cs8409-linux-audio
AUDIO_PIN=be90113
AUDIO_SRC="${PANELIN5K_CACHE:-${XDG_CACHE_HOME:-$HOME/.cache}/panelin5k}/imac18-3-cs8409-linux-audio"
AUDIO_PATCH="$HW/audio/cs8409-headset-capture.patch"
AUDIO_PATCH_73="$HW/audio/cs8409-jacktbl-7.3.patch"   # applied after AUDIO_PATCH, only for kernels 7.3 and later
AUDIO_DKMS=snd_hda_macbookpro; AUDIO_DKMS_VER=0.2
AUDIO_SRCROOT="${AUDIO_SRCROOT:-/usr/src}"
WP_NAMES_SRC="$HW/audio/51-imac-audio-names.conf"
WP_NAMES="$HOME/.config/wireplumber/wireplumber.conf.d/51-imac-audio-names.conf"
audio_ours_for() { # <kernelrelease>: the installed cs8409 module is the patched DKMS build
    local ko; ko="$(find "/usr/lib/modules/$1/updates" -name 'snd-hda-codec-cs8409.ko*' 2>/dev/null | head -1)"
    [[ -n $ko ]] && modinfo "$ko" 2>/dev/null | grep -q headset_buttons
}
audio_rival() { # other DKMS packages that build snd-hda-codec-cs8409 and would fight ours on a kernel update
    local d name ver
    for d in "$AUDIO_SRCROOT"/*/dkms.conf; do
        [[ -f $d ]] || continue
        grep -qi 'BUILT_MODULE_NAME.*cs8409' "$d" || continue
        name="$(sed -n 's/^PACKAGE_NAME="\{0,1\}\([^"]*\)"\{0,1\}$/\1/p' "$d" | head -1)"
        ver="$(sed -n 's/^PACKAGE_VERSION="\{0,1\}\([^"]*\)"\{0,1\}$/\1/p' "$d" | head -1)"
        [[ $name == "$AUDIO_DKMS" && $ver == "$AUDIO_DKMS_VER" ]] || echo "$name/$ver"
    done
}
audio_state() {
    is_imac || { echo "n/a (not a supported iMac)"; return; }
    local dk=no loaded=no ours=no mods dkms_out
    dkms_out="$(dkms status 2>/dev/null)"; mods="$(lsmod 2>/dev/null)"
    [[ $dkms_out == *"$AUDIO_DKMS"*"$TARGET_KREL"*installed* ]] && dk=yes
    [[ $'\n'$mods == *$'\n'snd_hda_codec_cs8409* ]] && loaded=yes
    audio_ours_for "$TARGET_KREL" && ours=yes
    if [[ $dk == yes && $loaded == yes && $ours == yes && -z $(audio_rival) ]]; then echo applied
    elif [[ $loaded == yes || $ours == yes ]]; then echo "partial (dkms registered for $TARGET_KREL: $dk, patched module: $ours, loaded: $loaded$([[ -n $(audio_rival) ]] && echo ', rival DKMS present'))"
    else echo not-applied; fi
}
audio_apply() {
    is_imac || { warn "not a supported iMac"; return 1; }
    local t missing=() pkgs=()
    for t in dkms patch git gcc make wget tar; do command -v "$t" >/dev/null || missing+=("$t"); done
    for t in "${missing[@]}"; do case $t in gcc|make) pkgs+=(base-devel) ;; *) pkgs+=("$t") ;; esac; done
    if ((${#pkgs[@]})); then
        say "missing tools: ${missing[*]}"
        run sudo pacman -S --needed --noconfirm $(printf '%s\n' "${pkgs[@]}" | sort -u) || return 1
    fi
    [[ -e /usr/lib/modules/$TARGET_KREL/build/Module.symvers ]] || { warn "linux-headers missing for $TARGET_KREL (sudo pacman -S linux-omarchy-headers)"; return 1; }
    [[ -f $AUDIO_PATCH ]] || { warn "audio patch missing: $AUDIO_PATCH"; return 1; }
    local r; r="$(audio_rival)"
    [[ -n $r ]] && { warn "another DKMS module builds snd-hda-codec-cs8409 and would replace ours on a kernel update: $(tr '\n' ' ' <<<"$r")"
                     warn "remove it first (for example: sudo pacman -R snd_hda_macbookpro-dkms), then run this again"; return 1; }
    cat <<TXT

audio: builds the CS8409 speaker/microphone driver with DKMS from $AUDIO_REPO
at the pinned commit $AUDIO_PIN, plus our headset-capture patch. DKMS rebuilds it on kernel updates.
Undo: $0 remove audio
TXT
    confirm "Install the iMac audio driver?" || return 1
    dkms status 2>/dev/null | grep -q "$AUDIO_DKMS.*broken" && { say "removing a broken DKMS registration"; run sudo dkms remove "$AUDIO_DKMS/$AUDIO_DKMS_VER" --all; }
    if ((DRY)); then
        printf '  [dry-run] clone/fetch %s into %s, checkout %s, apply %s, run the upstream installer as root\n' "$AUDIO_REPO" "$AUDIO_SRC" "$AUDIO_PIN" "$AUDIO_PATCH"
    else
        mkdir -p "$(dirname "$AUDIO_SRC")"
        if [[ -d $AUDIO_SRC/.git ]]; then git -C "$AUDIO_SRC" fetch --quiet origin || return 1
        else git clone --quiet "$AUDIO_REPO" "$AUDIO_SRC" || return 1; fi
        git -C "$AUDIO_SRC" checkout -f --quiet "$AUDIO_PIN" 2>/dev/null || { warn "upstream commit $AUDIO_PIN not found: the upstream history changed; re-pin AUDIO_PIN"; return 1; }
        git -C "$AUDIO_SRC" clean -fdq
        patch -d "$AUDIO_SRC" -p1 --dry-run --force <"$AUDIO_PATCH" >/dev/null 2>&1 || { warn "the audio patch does not apply to $AUDIO_PIN: it needs re-porting"; return 1; }
        patch -d "$AUDIO_SRC" -p1 --force <"$AUDIO_PATCH" >/dev/null || return 1
        if [[ $(printf '%s\n7.3\n' "${TARGET_KREL%%-*}" | sort -V | head -1) == 7.3 ]]; then   # kernel >= 7.3: jack table is a linked list
            [[ -f $AUDIO_PATCH_73 ]] || { warn "audio patch missing: $AUDIO_PATCH_73"; return 1; }
            patch -d "$AUDIO_SRC" -p1 --force <"$AUDIO_PATCH_73" >/dev/null || { warn "the 7.3 audio patch does not apply: it needs re-porting"; return 1; }
        fi
        # Upstream's wrapper refuses every model but the 18,3; the iMac19,1 has the same codec, so call the
        # driver script it wraps.
        local installer=(./install-imac18-3.sh); is_183 || installer=(bash ./install.cirrus.driver.sh -i)
        (cd "$AUDIO_SRC" && sudo "${installer[@]}") || { warn "the DKMS build failed (most often missing linux-headers for $KREL)"; return 1; }
        if [[ $TARGET_KREL != "$KREL" ]]; then
            say "also building for the pending kernel $TARGET_KREL"
            sudo dkms install "$AUDIO_DKMS/$AUDIO_DKMS_VER" -k "$TARGET_KREL" >/dev/null || warn "build for $TARGET_KREL failed: audio would be silent on its first boot"
        fi
        local k; for k in "$KREL" "$TARGET_KREL"; do audio_ours_for "$k" || { warn "the installed cs8409 module for $k is not our patched build (dkms status)"; return 1; }; done
    fi
    run install -Dm644 "$WP_NAMES_SRC" "$WP_NAMES"
    run systemctl --user restart wireplumber
    say "audio: done. Reboot to load the module"
}
audio_remove() {
    run sudo dkms remove "$AUDIO_DKMS/$AUDIO_DKMS_VER" --all
    run rm -f "$WP_NAMES"; run systemctl --user restart wireplumber
    say "audio: stock module restored; reboot to load it"
}

# ── module: thunderbolt ────────────────────────────────────────────────
# Mac-to-iMac links are host-to-host (XDomain): bolt needs no authorisation for them, only thunderbolt_net.
# A udev rule raises the MTU of every thunderbolt* interface to 60000 when it appears: with the default 1500
# a 60 fps full 5K stream stalls (pipe 20-40 ms instead of 10). The interface is created anew on every
# reconnect, so a one-off `ip link set` does not last. The peer's TCP MSS still applies (a Mac at 1500 is fine).
TB_CONF="${PANELIN5K_TB_CONF:-/etc/modules-load.d/panelin5k-thunderbolt.conf}"   # overrides: tests only
TB_MTU_RULE="${PANELIN5K_TB_MTU_RULE:-/etc/udev/rules.d/70-panelin5k-thunderbolt-mtu.rules}"
TB_SYS_NET="${PANELIN5K_SYS_NET:-/sys/class/net}"
TB_MTU=60000
TB_RULE_LINE="ACTION==\"add\", SUBSYSTEM==\"net\", KERNEL==\"thunderbolt*\", RUN+=\"/usr/bin/ip link set dev %k mtu $TB_MTU\""
thunderbolt_current() { # both files as we write them, module loaded, every present interface at TB_MTU
    [[ $(cat "$TB_CONF" 2>/dev/null) == thunderbolt_net && $(cat "$TB_MTU_RULE" 2>/dev/null) == "$TB_RULE_LINE" ]] || return 1
    [[ $'\n'$(lsmod 2>/dev/null) == *$'\n'thunderbolt_net* ]] || return 1
    local i; for i in "$TB_SYS_NET"/thunderbolt*; do
        [[ ! -e $i ]] || [[ $(cat "$i/mtu" 2>/dev/null) == "$TB_MTU" ]] || return 1
    done
}
thunderbolt_state() {
    local conf=no mod=no iface=no mtu=no
    [[ -f $TB_CONF ]] && conf=yes
    [[ -f $TB_MTU_RULE ]] && mtu=yes
    lsmod | grep -q '^thunderbolt_net' && mod=yes
    ls /sys/class/net 2>/dev/null | grep -q '^thunderbolt' && iface=yes
    if [[ $conf == yes && $mtu == yes ]]; then echo "applied (loaded at boot, MTU $TB_MTU rule; module now: $mod, interface now: $iface)"
    elif [[ $conf == yes || $mtu == yes || $mod == yes ]]; then echo "partial (boot load: $conf, MTU rule: $mtu, module now: $mod, interface: $iface)"
    else echo not-applied; fi
}
thunderbolt_apply() {
    thunderbolt_current && { say "thunderbolt: already in place (boot load, MTU $TB_MTU rule): nothing to change"; return 0; }
    run sudo install -Dm644 /dev/stdin "$TB_CONF" <<<"thunderbolt_net"
    run sudo install -Dm644 /dev/stdin "$TB_MTU_RULE" <<<"$TB_RULE_LINE"
    run sudo udevadm control --reload
    run sudo modprobe thunderbolt_net
    local i; for i in "$TB_SYS_NET"/thunderbolt*; do [[ -e $i ]] && run sudo ip link set dev "${i##*/}" mtu "$TB_MTU"; done
    say "thunderbolt: thunderbolt_net loads at every boot; thunderbolt* interfaces get MTU $TB_MTU"
}
thunderbolt_remove() {
    run sudo rm -f "$TB_CONF" "$TB_MTU_RULE"; run sudo udevadm control --reload
    say "thunderbolt: boot-time load and MTU rule removed (the MTU returns to 1500 at the next reconnect)"
}

# ── preflight (read-only) ──────────────────────────────────────────────
preflight() {
    local rc=0
    say "preflight"
    is_imac && ok "$P5K_MODEL" || { bad "not an iMac18,3 or iMac19,1"; rc=1; }
    hyprctl monitors 2>/dev/null | grep -q 5120x2880 && ok "5120x2880 output present" || { bad "no 5120x2880 output (5k module?)"; rc=1; }
    local r; r="$(ls /dev/dri/by-path/*render 2>/dev/null | tr '\n' ' ')"; note "render nodes: ${r:-none}"
    if is_183; then [[ -e /sys/bus/pci/devices/0000:00:02.0 ]] && ok "Intel HD 630 visible" || { bad "Intel iGPU hidden (igpu module + reboot) -- needed for HEVC decode only"; }; fi
    command -v vainfo >/dev/null && vainfo 2>&1 | grep -qi 'iHD' && ok "VA-API iHD driver" || note "no iHD VA-API driver yet"
    ls /sys/class/net | grep -q '^thunderbolt' && ok "thunderbolt interface present" || note "no thunderbolt* interface (cable not connected / not enrolled)"
    local ks; ks="$(uname -r | cut -d. -f1-2)"; [[ " $(model_series) " == *" $ks "* ]] && ok "kernel series $ks is supported by the 5K patch" || { bad "kernel series $ks is not verified for the 5K patch"; rc=1; }
    [[ $TARGET_KREL != "$KREL" ]] && { amdgpu_patched_for "$TARGET_KREL" && ok "next kernel $TARGET_KREL already has the patched amdgpu" || { bad "next kernel $TARGET_KREL has NO patched amdgpu: run 'apply 5k' before rebooting"; rc=1; }; }
    return $rc
}

status() {
    printf '%-12s %s\n' boot "$(boot_state)" 5k "$(k5_state)" igpu "$(igpu_state)" audio "$(audio_state)" thunderbolt "$(thunderbolt_state)"
    note "effective cmdline: $(lc_effective)"
}

# ── driver ────────────────────────────────────────────────────────────────────
usage() { sed -n '2,13p' "$0" | sed 's/^# \{0,1\}//'; exit 2; }
cmd="${1:-}"; shift || true
mods=()
for a in "$@"; do case $a in --dry-run) DRY=1 ;; --yes|-y) YES=1 ;; boot|5k|igpu|audio|thunderbolt) mods+=("$a") ;; all) mods+=(boot 5k igpu audio thunderbolt) ;; *) usage ;; esac; done
case $cmd in
    status) status ;;
    preflight) preflight ;;
    current) [[ ${mods[*]} == thunderbolt ]] && thunderbolt_current ;;
    apply|remove)
        ((${#mods[@]})) || usage
        is_imac || { warn "this is not an iMac18,3 or iMac19,1; refusing"; exit 1; }
        [[ $cmd == remove ]] && mapfile -t mods < <(printf '%s\n' "${mods[@]}" | tac)
        for m in "${mods[@]}"; do hdr=$([[ $m == 5k ]] && echo k5 || echo "$m"); say "$cmd $m"; "${hdr}_${cmd}" || { warn "$m: $cmd failed; stopping"; exit 1; }; done ;;
    *) usage ;;
esac
