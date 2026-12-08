#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-only
# tests of linux/distro/cachyos/panelin5k-cachyos hook-post in a fake /usr/lib/modules (dry-run, no root, no pacman).
set -uo pipefail
HERE="$(cd "$(dirname "$0")" && pwd)"; BIN="$HERE/../distro/cachyos/panelin5k-cachyos"
T="$(mktemp -d "${TMPDIR:-/tmp}/p5k-hook.XXXXXX")" || exit 1; trap 'rm -rf "$T"' EXIT
export PANELIN5K_MODULES_DIR="$T/modules" PANELIN5K_LIMINE_DEFAULT="$T/limine" PANELIN5K_STATE_DIR="$T/state" PANELIN5K_NO_NOTIFY=1
mkdir -p "$T/modules/7.3.9-1-cachyos/kernel" "$T/modules/6.18.70-1-cachyos-lts/kernel" "$T/modules/7.4.0-1-cachyos/kernel" "$T/modules/7.3.7-2-cachyos/kernel/drivers/gpu/drm/amd/amdgpu"
echo linux-cachyos > "$T/modules/7.3.9-1-cachyos/pkgbase"; echo linux-cachyos-lts > "$T/modules/6.18.70-1-cachyos-lts/pkgbase"
echo linux-cachyos-test > "$T/modules/7.4.0-1-cachyos/pkgbase"; echo linux-cachyos-v3 > "$T/modules/7.3.7-2-cachyos/pkgbase"
touch "$T/modules/7.3.7-2-cachyos/kernel/drivers/gpu/drm/amd/amdgpu/amdgpu.ko.zst.stock-backup"
fail=0
check() { # name, expected-substring ("" = no output at all), actual
    if [[ -z $2 ]]; then [[ -z $3 ]] && echo "ok   $1" || { echo "FAIL $1: expected no output, got: $3"; fail=1; }
    else [[ $3 == *"$2"* ]] && echo "ok   $1" || { echo "FAIL $1: expected '$2', got: $3"; fail=1; }; fi
}
hp() { printf '%s\n' "$@" | "$BIN" --dry-run hook-post 2>&1; }
check "5K not wanted: silent"                       ""                                  "$(hp linux-cachyos)"
echo 'KERNEL_CMDLINE[default]+=" amdgpu.tiled_stitch=1"' > "$T/limine"
check "supported 7.3: rebuild starts"               "systemctl start --no-block panelin5k-rebuild@7.3.9-1-cachyos.service" "$(hp linux-cachyos)"
check "headers package: silent"                     ""                                  "$(hp linux-cachyos-headers)"
check "unsupported series 6.18: warns, no rebuild"  "outside the verified 5K patch series" "$(hp linux-cachyos-lts)"
[[ $(hp linux-cachyos-lts) != *"systemctl start"* ]] && echo "ok   6.18: no rebuild started" || { echo "FAIL 6.18 started a rebuild"; fail=1; }
check "unsupported 7.4: warns"                      "7.4.0-1-cachyos"                   "$(hp linux-cachyos-test)"
[[ $(hp linux-cachyos-v3) != *"systemctl start"* ]] && echo "ok   already has the 5K module: no rebuild" || { echo "FAIL rebuilt a kernel that has the 5K module"; fail=1; }
check "two kernels in one transaction"              "panelin5k-rebuild@7.3.9-1-cachyos" "$(hp linux-cachyos linux-cachyos-lts)"
check "status runs"                                 "5k wanted:     yes"               "$("$BIN" status 2>&1)"
((fail)) && { echo "SOME FAILED"; exit 1; }; echo "ALL OK"
