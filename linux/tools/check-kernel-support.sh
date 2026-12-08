#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-only
# does the 5K patch stack still apply to a kernel version? No root, no build, nothing installed.
#   check-kernel-support.sh [--flavour omarchy|cachyos|...] 7.2.15 [7.3.1 ...]
# The patch set per series comes from linux/hardware/imac-5k/5k/patches/stacks; default flavour: omarchy.
# Downloads the amdgpu/display part of the kernel.org source for each version (only the needed directories are
# extracted) and applies the stack in order with fuzz 0, exactly like patch-imac5k-amdgpu.sh. linux-omarchy adds its
# own patches on top of kernel.org, so a pass here is necessary, not sufficient: the real check is `panelin5k-setup repair`.
set -uo pipefail
HERE="$(cd "$(dirname "$0")" && pwd)"
# shellcheck source=../hardware/imac-5k/5k/lib/stacks.sh
. "$HERE/../hardware/imac-5k/5k/lib/stacks.sh"
FLAVOUR=omarchy; [[ ${1:-} == --flavour ]] && { FLAVOUR="$2"; shift 2; }
CACHE="${XDG_CACHE_HOME:-$HOME/.cache}/panelin5k/kernel-check"; mkdir -p "$CACHE"
rc=0
for v in "$@"; do
    maj="${v%%.*}"; tb="$CACHE/linux-$v.tar.xz"; dir="$(mktemp -d)"
    [[ -s $tb ]] || curl -fsSL -o "$tb" "https://cdn.kernel.org/pub/linux/kernel/v$maj.x/linux-$v.tar.xz" || { echo "$v: download failed"; rc=1; continue; }
    tar -xf "$tb" -C "$dir" --strip-components=1 "linux-$v/drivers/gpu/drm/amd" "linux-$v/drivers/gpu/drm/display" 2>/dev/null \
        || tar -xf "$tb" -C "$dir" --strip-components=1 "linux-$v/drivers/gpu/drm/amd"
    res="ok"
    s="${v%.*}"; s="${s%%-*}"
    if ! P="$(k5_stack_dir "$s" "$FLAVOUR")"; then echo "$v: no patch set for $s ($FLAVOUR) in patches/stacks"; rc=1; rm -rf "$dir"; continue; fi
    k5_verify_stack "$P" || { echo "$v: $P does not match its SHA256SUMS"; rc=1; rm -rf "$dir"; continue; }
    while read -r f; do
        p="$(basename "$f" .patch)"
        if (cd "$dir" && patch -p1 -R --dry-run --force --fuzz=0 <"$f" >/dev/null 2>&1); then echo "  $p: already in $v"; continue; fi
        if (cd "$dir" && patch -p1 --fuzz=0 --quiet <"$f" >/dev/null 2>&1); then echo "  $p: applies"
        else echo "  $p: DOES NOT APPLY"; res="FAIL"; break; fi
    done < <(k5_stack_files "$P")
    echo "$v: $res"; [[ $res == ok ]] || rc=1
    rm -rf "$dir"
done
exit $rc
