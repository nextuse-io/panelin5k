#!/usr/bin/env bash
# SPDX-License-Identifier: MIT
#
# patch-imac5k-amdgpu.sh — build a patched amdgpu module for the running kernel
# (or --kernel <release>) and swap it in, WITHOUT installing a second kernel.
#
# What it does:
#   1. Fetches kernel source matching your running kernel version
#   2. Applies the patch stack: 5K (wake + stitch + genlock), then the
#      GPU-reset and VCE fixes
#   3. Builds ONLY the amdgpu module (against your kernel's own config +
#      Module.symvers, so it loads into the running kernel)
#   4. Backs up the stock amdgpu.ko and installs the patched one
#   5. Rebuilds the initramfs and adds `amdgpu.tiled_stitch=1`
#
# Steps 1 (which source) and 5 (boot) are distro-specific and live in a distro
# adapter, sourced below: linux/distro/<id>/lib/amdgpu-5k.sh. Everything
# else here is distro-neutral.
#
# Re-run it after a kernel update to rebuild for the new kernel.
#   Restore the stock module any time with:  sudo ./patch-imac5k-amdgpu.sh --restore
#
# ── HONEST LIMITS — READ THESE ─────────────────────────────────────────────
# * The patch is version-specific. It is verified for kernels 7.1.x-7.2.x. On a kernel
#   whose amdgpu source differs enough (e.g. a future 7.3+), the patch will
#   FAIL TO APPLY and this script aborts cleanly without touching anything.
#   That case needs a human to re-port the patch — it is not a "just re-run" fix.
# * This replaces a core GPU module on your real system. If the built module
#   fails to load, you get software rendering until you --restore (your desktop
#   still boots). Try a new build from its own boot entry first
#   (scripts/imac-alt-entry), never over your only working module.
# * Needs ~8 GB free and 20–40 min of compile time (amdgpu/display is large).
# ───────────────────────────────────────────────────────────────────────────
set -euo pipefail

SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
# The patch sets live in patches/<dir>/ (patches, `series` = apply order, SHA256SUMS);
# patches/stacks says which set goes with which kernel series and flavour.
# Each patch must apply cleanly to pristine source, in order, or nothing is installed.
# shellcheck source=lib/stacks.sh
. "${SCRIPT_DIR}/lib/stacks.sh"
WORK="${IMAC5K_WORK:-$(getent passwd "${SUDO_USER:-$USER}" | cut -d: -f6)/.cache/kernel-5k-build}"
RUNNING_KREL="$(uname -r)"                # e.g. 7.2.2-arch1-1

say()  { printf '\033[1;33m==>\033[0m %s\n' "$*"; }
die()  { printf '\033[1;31mERROR:\033[0m %s\n' "$*" >&2; exit 1; }

# The distro adapter (hooks d5k_prepare, d5k_fetch, d5k_apply_base, d5k_boot_apply,
# d5k_boot_restore, optional d5k_pre_install): linux/distro/<id>/lib/amdgpu-5k.sh, <id>
# from /etc/os-release (linux/distro/detect.sh: cachyos, else omarchy).
# PANELIN5K_DISTRO_5K_LIB overrides it.
# shellcheck source=../../../distro/detect.sh
. "${SCRIPT_DIR}/../../../distro/detect.sh"
DISTRO_5K_LIB="${PANELIN5K_DISTRO_5K_LIB:-${SCRIPT_DIR}/../../../distro/$(panelin5k_distro_id)/lib/amdgpu-5k.sh}"
# shellcheck source=../../../distro/omarchy/lib/amdgpu-5k.sh
. "$DISTRO_5K_LIB" || die "cannot load the distro adapter ${DISTRO_5K_LIB}"
PATCH_KVER_SUPPORTED="$(k5_supported_series "${D5K_FLAVOUR:?the distro adapter sets D5K_FLAVOUR}")"   # kernel series with a patch set

usage() {
	cat <<EOF
usage: sudo $0 [--kernel <release>|latest] [--build-only] [--restore]

  --kernel <release>  build for an installed kernel other than the running one,
                      e.g. --kernel 7.2.3-arch1-3.  "latest" picks the newest
                      installed kernel.  Use this right after a distro kernel
                      upgrade, BEFORE rebooting: the new kernel's modules are
                      already on disk while you are still running the old one,
                      so pre-building means 5K works on its first boot instead
                      of coming up broken.
  --build-only        build as a normal user and stop before installing.
  --restore           put the stock amdgpu module back.
EOF
}

# ── arguments ──────────────────────────────────────────────────────────────
ARGS_GIVEN="$*"
BUILD_ONLY=0
RESTORE=0
TARGET_KREL="${IMAC5K_KREL:-}"
while [[ $# -gt 0 ]]; do
	case "$1" in
	--build-only) BUILD_ONLY=1 ;;
	--restore)    RESTORE=1 ;;
	--kernel)     TARGET_KREL="${2:-}"; shift
	              [[ -n "$TARGET_KREL" ]] || die "--kernel needs a kernel release, e.g. --kernel ${RUNNING_KREL}" ;;
	--kernel=*)   TARGET_KREL="${1#*=}" ;;
	-h|--help)    usage; exit 0 ;;
	*)            usage >&2; die "unknown argument: $1" ;;
	esac
	shift
done
[[ $EUID -eq 0 || $BUILD_ONLY -eq 1 ]] || die "run with sudo: sudo $0 ${ARGS_GIVEN}"

# ── which kernel are we building for ───────────────────────────────────────
installed_kernels() { local d; for d in /usr/lib/modules/*/kernel; do d="${d%/kernel}"; basename "$d"; done | sort -V; }
[[ "$TARGET_KREL" == latest ]] && TARGET_KREL="$(installed_kernels | tail -1)"
KREL="${TARGET_KREL:-$RUNNING_KREL}"
KVER="${KREL%%-*}"                        # e.g. 7.2.2
KSERIES="${KVER%.*}"                      # e.g. 7.2
MODDIR="/usr/lib/modules/${KREL}/kernel/drivers/gpu/drm/amd/amdgpu"
BUILDLINK="/usr/lib/modules/${KREL}/build"
[[ -d "/usr/lib/modules/${KREL}/kernel" ]] \
	|| die "kernel ${KREL} is not installed. Installed: $(installed_kernels | tr '\n' ' ')"
# Which package the kernel comes from. linux-omarchy is not plain kernel.org
# source: it carries its own patch set, and some of those patches change the
# layout of core DRM structs amdgpu shares with the kernel. A module built from
# plain source still loads (vermagic matches, MODVERSIONS is off) and then reads
# those structs at the wrong offsets -- a silent hang before the LUKS prompt.
PKGBASE="$(cat "/usr/lib/modules/${KREL}/pkgbase" 2>/dev/null || echo linux)"

# ── restore mode ───────────────────────────────────────────────────────────
find_amdgpu() { find "$(dirname "$MODDIR")" -maxdepth 2 -name 'amdgpu.ko*' ! -name '*.stock-backup' 2>/dev/null | head -1; }
if [[ $RESTORE -eq 1 ]]; then
	AMDKO="$(find_amdgpu)" || true
	BAK="${AMDKO}.stock-backup"
	[[ -f "$BAK" ]] || die "no backup found at ${BAK} — nothing to restore"
	say "restoring stock amdgpu module"
	cp -v "$BAK" "$AMDKO"
	depmod "$KREL"
	say "rebuilding initramfs"
	d5k_boot_restore
	say "done — reboot to run the stock module. (You may also want to remove amdgpu.tiled_stitch from your cmdline.)"
	exit 0
fi

# ── sanity / version gate ──────────────────────────────────────────────────
if [[ "$KREL" == "$RUNNING_KREL" ]]; then
	say "target kernel: ${KREL} (running)  — source ${KVER}, series ${KSERIES}"
else
	say "target kernel: ${KREL} (NOT running; you are on ${RUNNING_KREL})  — source ${KVER}, series ${KSERIES}"
	say "pre-building: the module is installed for ${KREL} and takes effect when you boot it"
fi
if [[ " ${PATCH_KVER_SUPPORTED} " != *" ${KSERIES} "* ]]; then
	cat >&2 <<EOF
$(printf '\033[1;31mABORT:\033[0m') this patch is verified for kernel series ${PATCH_KVER_SUPPORTED} but the target kernel is ${KVER}.
It will not apply to a different amdgpu source and would produce a broken module.
This needs the patch re-ported to ${KSERIES}.x first (a human step, not a re-run).
Nothing was changed.
EOF
	exit 1
fi

STACK_DIR="$(k5_stack_dir "$KSERIES" "$D5K_FLAVOUR")" || die "no patch set for ${KSERIES} (${D5K_FLAVOUR}) in ${K5_PATCHES}/stacks"
k5_verify_stack "$STACK_DIR" || die "the patches in ${STACK_DIR} do not match their SHA256SUMS. Nothing was changed."
mapfile -t STACK < <(k5_stack_files "$STACK_DIR")
PATCH_FILE="${STACK[0]}"
EXTRA_PATCHES=("${STACK[@]:1}")

# ── compiler: the one the target kernel was built with ──────────────
# A module must be built by the same compiler as its kernel: clang-built kernels
# (CachyOS, with ThinLTO) refuse gcc-built modules. Read it from the kernel's own
# config, never from the distro name. gcc kernels keep the plain make command line.
KMAKE=()
if grep -qx 'CONFIG_CC_IS_CLANG=y' "$BUILDLINK/.config" 2>/dev/null; then
	KMAKE=(LLVM=1 LLVM_IAS=1)
	for t in clang ld.lld llvm-ar llvm-nm llvm-objcopy; do
		command -v "$t" >/dev/null || die "${KREL} was built with clang; install the LLVM toolchain first:  pacman -S --needed base-devel bc cpio pahole clang lld llvm"
	done
	say "${KREL} was built with clang$(grep -q '^CONFIG_LTO_CLANG=y' "$BUILDLINK/.config" && echo ' (LTO)'): building with ${KMAKE[*]}"
else
	command -v gcc >/dev/null || die "install build tools first:  pacman -S --needed base-devel bc cpio pahole"
fi
# The kernel build itself needs these too (bc: timeconst.h); stock CachyOS lacks bc.
for t in make bc cpio pahole; do
	command -v "$t" >/dev/null || die "install build tools first:  pacman -S --needed base-devel bc cpio pahole${KMAKE[*]:+ clang lld llvm}  (${t} is missing)"
done
[[ -e "$BUILDLINK/Module.symvers" ]] || die "install kernel headers first:  pacman -S linux-headers  (needed so the module matches this kernel)"

# ── fetch matching kernel source (for the driver .c files) ─────────────────
mkdir -p "$WORK"; cd "$WORK"
SRC="linux-${KVER}"
STAMPDIR=".imac5k-applied"

# A tree left by an earlier run is reusable only if exactly our patch set is
# stamped on it. Anything else (a different stack, a tree patched by hand, an
# older script without stamps) is discarded and extracted fresh -- a minute,
# versus a failed apply.
# The distro decides which of its own patches go under ours (BASE_ID, BASE_PATCHES).
d5k_prepare

expected_stamps() {
	local f
	for f in "$PATCH_FILE" "${EXTRA_PATCHES[@]}"; do
		printf '%s.%s\n' "$(basename "$f")" "$(sha256sum "$f" | cut -c1-16)"
	done
	[[ -z $BASE_ID ]] || printf '%s\n' "$BASE_ID"
} 
sorted_expected_stamps() { expected_stamps | sort; }
if [[ -d "$SRC" ]]; then
	if [[ "$(ls "$SRC/$STAMPDIR" 2>/dev/null | sort)" != "$(sorted_expected_stamps)" ]]; then
		say "existing ${SRC} tree does not carry this patch set — extracting fresh"
		rm -rf "$SRC"
	fi
fi
# Pristine kernel.org source, for adapters whose kernels build from it.
k5_fetch_kernel_org() {
	[[ -d "$SRC" ]] && return 0
	local MAJ="${KVER%%.*}"
	if [[ ! -f "${SRC}.tar.xz" ]]; then
		say "downloading kernel ${KVER} source"
		curl -fL --retry 3 -o "${SRC}.tar.xz" \
			"https://cdn.kernel.org/pub/linux/kernel/v${MAJ}.x/${SRC}.tar.xz" \
			|| die "could not download ${SRC}.tar.xz from kernel.org"
	fi
	say "extracting"
	tar -xf "${SRC}.tar.xz"
}
d5k_fetch
cd "$SRC"

d5k_apply_base

# ── configure to match the target kernel exactly (vermagic + symbols) ──────
say "configuring to match kernel ${KREL}"
cp "$BUILDLINK/.config" .config
cp "$BUILDLINK/Module.symvers" Module.symvers 2>/dev/null || true
# Arch's kernel release is e.g. 7.2.2-arch1-1 while kernel.org source builds
# as plain 7.2.2 -- write the suffix into a localversion file so the built
# module's vermagic matches `uname -r` exactly (else it refuses to load).
KSUFFIX="${KREL#"$KVER"}"                 # e.g. -arch1-1
printf '%s' "$KSUFFIX" > localversion
scripts/config --disable LOCALVERSION_AUTO 2>/dev/null || true
scripts/config --set-str LOCALVERSION "" 2>/dev/null || true
make ${KMAKE[@]+"${KMAKE[@]}"} olddefconfig >/dev/null
BUILTREL="$(make ${KMAKE[@]+"${KMAKE[@]}"} -s kernelrelease)"
[[ "$BUILTREL" == "$KREL" ]] || die "computed kernelrelease '$BUILTREL' != target '$KREL' — refusing to build a module that won't load"
say "kernelrelease matches target kernel: $BUILTREL"

# ── apply the 5K patch stack (idempotent: skip if already applied) ─────────
# Idempotency is tracked with a stamp per patch rather than a reverse-apply
# dry-run: once two patches touch the same context, reversing the first one no
# longer matches and a correctly-patched tree looks unpatched. The stamp records
# the patch content hash, so editing a patch re-applies it on the next run.
apply_patch() {          # apply_patch <file> <label>
	local f="$1" label="$2" sum stamp
	[[ -f "$f" ]] || die "patch not found: $f"
	sum="$(sha256sum "$f" | cut -c1-16)"
	stamp="${STAMPDIR}/$(basename "$f").${sum}"
	mkdir -p "$STAMPDIR"

	if [[ -f "$stamp" ]]; then
		say "${label} already applied — reusing"
		return
	fi
	# Already in this kernel (a backport landed in a stable release): reversing
	# it applies cleanly. Applying it again could only land somewhere else.
	if patch -p1 -R --dry-run --force --fuzz=0 < "$f" >/dev/null 2>&1; then
		say "${label}: already in ${KVER} -- skipping"
		touch "$stamp"
		return
	fi
	# No fuzz, like the distro's own patches. With fuzz, a hunk whose context
	# moved can be accepted in a different function and still report success
	# (7.2.15: the latch clear landed in link_set_dpms_on, the VCE fix in the
	# phys ring). An exact miss stops the build instead.
	if patch -p1 --dry-run --force --fuzz=0 < "$f" >/dev/null 2>&1; then
		say "applying ${label}"
		patch -p1 --fuzz=0 < "$f"
		touch "$stamp"
		return
	fi
	die "${label} did not apply cleanly to pristine ${KVER} source. It needs re-porting for this kernel. Nothing installed."
}

apply_patch "$PATCH_FILE" "iMac 5K patch stack"
for extra in "${EXTRA_PATCHES[@]}"; do
	apply_patch "$extra" "$(basename "$extra")"
done

# ── the source must carry exactly the target kernel's headers ──────────────
# vermagic only proves the version string matches. A kernel built from patched
# source (linux-omarchy, or any distro kernel that changes include/) has other
# struct layouts; a module compiled against different headers loads fine and
# corrupts memory. Our own patches touch nothing under include/ or arch/.
say "checking the source headers against ${KREL}'s installed headers"
hdrdiff="$(for d in include arch/x86/include; do
	diff -rq --exclude=generated --exclude=config "$d" "$BUILDLINK/$d"
done 2>&1)" || true
if [[ -n $hdrdiff ]]; then
	printf '%s\n' "$hdrdiff" | head -12 >&2
	die "${KREL} (${PKGBASE}) was built from source whose headers differ from ours ($(printf '%s\n' "$hdrdiff" | wc -l) files). A module built this way loads, then hangs the boot. Nothing installed."
fi
say "headers match ${KREL} exactly"

# ── build just the amdgpu module ───────────────────────────────────────────
say "preparing build (fast)"
make ${KMAKE[@]+"${KMAKE[@]}"} modules_prepare >/dev/null
say "building amdgpu module — this is the slow part (~20-40 min)"
make ${KMAKE[@]+"${KMAKE[@]}"} -j"$(nproc)" M=drivers/gpu/drm/amd/amdgpu modules \
	|| make ${KMAKE[@]+"${KMAKE[@]}"} -j"$(nproc)" drivers/gpu/drm/amd/amdgpu/amdgpu.ko \
	|| die "module build failed"

BUILT="$(find drivers/gpu/drm/amd/amdgpu -name amdgpu.ko | head -1)"
[[ -f "$BUILT" ]] || die "built amdgpu.ko not found"

# quick sanity: vermagic must match the target kernel or it won't load
VM="$(modinfo -F vermagic "$BUILT" 2>/dev/null | awk '{print $1}')"
[[ "$VM" == "$KREL" ]] || die "built vermagic '$VM' != target '$KREL' — this module would not load. Nothing installed."

if [[ $BUILD_ONLY -eq 1 ]]; then
	say "build-only: nothing installed. Module: $PWD/$BUILT"
	say "srcversion $(modinfo -F srcversion "$BUILT")  vermagic $(modinfo -F vermagic "$BUILT")"
	exit 0
fi

# ── install (compressed to match Arch's .ko.zst) with a stock backup ───────
AMDKO="$(find_amdgpu)" || die "stock amdgpu module not found under $MODDIR"
if declare -F d5k_pre_install >/dev/null; then d5k_pre_install; fi
BAK="${AMDKO}.stock-backup"
[[ -f "$BAK" ]] || { say "backing up stock module -> $BAK"; cp "$AMDKO" "$BAK"; }

say "stripping debug info (matches stock packaging)"
strip --strip-debug "$BUILT"

say "installing patched amdgpu module"
case "$AMDKO" in
	*.zst) zstd -q -f -19 "$BUILT" -o "$AMDKO" ;;
	*.xz)  xz  -c "$BUILT" > "$AMDKO" ;;
	*)     cp "$BUILT" "$AMDKO" ;;
esac
depmod "$KREL"

# ── boot: cmdline, initramfs, boot files (distro adapter) ──────────────────
d5k_boot_apply
sync

RESTORE_HINT=""
[[ "$KREL" == "$RUNNING_KREL" ]] || RESTORE_HINT=" --kernel ${KREL}"

cat <<EOF

$(printf '\033[1;32mDONE.\033[0m') Patched amdgpu built for ${KREL} and installed.
Stock module backed up at: ${BAK}
Reboot to load it. Your compositor (Hyprland) must run for the single 5K output.

If anything looks wrong after reboot:  sudo $0 --restore${RESTORE_HINT}
After a kernel update, run it once with --kernel latest BEFORE rebooting, so the
new kernel boots straight into 5K (it refuses cleanly if the patch no longer
applies to that version).
EOF
