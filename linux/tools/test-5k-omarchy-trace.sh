#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-only
#
# test-5k-omarchy-trace.sh -- pin what the 5K module script does on Omarchy.
#
# Runs patch-imac5k-amdgpu.sh in a bubblewrap sandbox: /usr/lib/modules, /boot and
# /etc/default are fake trees, and every external tool that would build, download or
# touch the system (make, patch, git, pacman, curl, modinfo, depmod, zstd, strip,
# objcopy, mkinitcpio, limine-mkinitcpio, uname) is a stub that logs its arguments.
# For each scenario it records the exit code, the script's output, the command trace
# and the resulting files, and compares them with the golden files in
# testdata/5k-omarchy-trace/. Any refactor of the 5K code (Phase K) must keep them
# identical; it guards that adding other distros does not change the Omarchy path.
#
# Needs Linux with bwrap (unprivileged user namespaces). Nothing outside a temp dir
# is written; no network.
#
#   linux/tools/test-5k-omarchy-trace.sh            # compare, exit 1 on any difference
#   linux/tools/test-5k-omarchy-trace.sh --update   # rewrite the golden files
#   PANELIN5K_5K_SCRIPT=/path/to/script ...         # test another entry point
set -euo pipefail

HERE="$(cd "$(dirname "$0")" && pwd)"
REPO="$(cd "$HERE/../.." && pwd)"
HW="$REPO/linux/hardware/imac-5k"
SCRIPT="${PANELIN5K_5K_SCRIPT:-$HW/5k/patch-imac5k-amdgpu.sh}"
GOLDEN="$HERE/testdata/5k-omarchy-trace"
UPDATE=0; [[ ${1:-} == --update ]] && UPDATE=1

command -v bwrap >/dev/null || { echo "SKIP: bwrap not installed (Linux only)"; exit 77; }

T="$(mktemp -d)"; trap 'rm -rf "$T"' EXIT
STUBS="$T/stubs"; FIX="$T/fixtures"; mkdir -p "$STUBS" "$FIX"

# ── stubs ──────────────────────────────────────────────────────────────────
stub() { # stub <name> <body>; every stub logs "name args" first
	{ printf '#!/usr/bin/env bash\nprintf "%%s\\n" "%s $*" >>"$FAKE_TRACE"\n' "$1"; printf '%s\n' "$2"; } >"$STUBS/$1"
	chmod +x "$STUBS/$1"
}
stub uname 'echo "$FAKE_RUNNING"'
stub gcc ':'
for t in clang ld.lld llvm-ar llvm-nm llvm-objcopy bc cpio pahole; do stub "$t" ':'; done
stub depmod ':'
stub strip ':'
stub mkinitcpio ':'
stub limine-mkinitcpio ':'
stub curl 'out=""; url=""; while [[ $# -gt 0 ]]; do case $1 in -o) out=$2; shift;; http*) url=$1;; esac; shift; done
cp "$FAKE_FIX/${url##*/}" "$out"'
# patch: content-addressed (stdin), so the trace shows which patch file was used.
# A reverse dry-run succeeds only for patches listed in FAKE_UPSTREAM (already in the kernel).
stub patch 'id=$(sha256sum | cut -c1-12); printf "%s\n" "  stdin=$id" >>"$FAKE_TRACE"
case " $* " in *" -R "*) [[ " ${FAKE_UPSTREAM:-} " == *" $id "* ]]; exit;; esac; exit 0'
stub make 'case " $* " in
*" kernelrelease "*) printf "%s%s\n" "${PWD##*/linux-}" "$(cat localversion 2>/dev/null)";;
*" modules "*) mkdir -p drivers/gpu/drm/amd/amdgpu; printf "built-for=%s%s\n" "${PWD##*/linux-}" "$(cat localversion)" >drivers/gpu/drm/amd/amdgpu/amdgpu.ko;;
esac'
stub modinfo 'f=${@: -1}; k=$(sed -n "s/^built-for=//p" "$f"); case "$2" in vermagic) echo "$k SMP preempt mod_unload";; srcversion) echo SRCVER0;; esac'
stub zstd 'in=""; out=""; while [[ $# -gt 0 ]]; do case $1 in -o) out=$2; shift;; -*) ;; *) in=$1;; esac; shift; done
{ printf "zstd("; cat "$in"; printf ")"; } >"$out"'
# zstd -dcq sits at the end of a pipe (git show … | zstd -dcq): it logs only after reading all its input, i.e. after
# the command before it has logged and finished. Otherwise the two lines land in the trace in random order.
{ printf '#!/usr/bin/env bash\n'
  printf '%s\n' 'if [[ ${1:-} == -dcq ]]; then t=$(mktemp); cat >"$t"; printf "%s\n" "zstd $*" >>"$FAKE_TRACE"; cat "$t"; rm -f "$t"; exit; fi'
  tail -n +2 "$STUBS/zstd"; } >"$STUBS/zstd.new" && mv "$STUBS/zstd.new" "$STUBS/zstd" && chmod +x "$STUBS/zstd"
stub objcopy 'in=${@: -2:1}; out=${@: -1}; if grep -q "^uki" "$in"; then echo cmdline >"$out"; else : >"$out"; fi'
stub pacman 'echo "Build Date      : Wed 15 Nov 2023 10:00:00 UTC"'
# git: just enough of omarchy-pkgs for prepare_base_patches(). Two commits: one newer
# than the package build date (must be skipped), one matching pkgver/pkgrel.
stub git 'args=(); while [[ $# -gt 0 ]]; do case $1 in -c|-C) shift;; *) args+=("$1");; esac; shift; done
set -- "${args[@]}"
case $1 in
clone) mkdir -p "${@: -1}/.git";;
fetch) ;;
log) printf "%s 1900000000\n%s 1700000000\n" 2222222222222222222222222222222222222222 1111111111111111111111111111111111111111;;
show) path=${2#*:}; rev=${2%%:*}
  if [[ $path == *PKGBUILD ]]; then
    rel=$FAKE_PKGREL; [[ $rev == 2222* ]] && rel=$((FAKE_PKGREL + 1))
    printf "pkgbase=linux-omarchy\npkgver=%s\npkgrel=%s\nsource=(\n  https://cdn.kernel.org/linux-%s.tar.xz # upstream\n  config\n  0001-omarchy-one.patch\n  0002-omarchy-two.patch.zst\n  nvidia-0001-a.patch\n  nvidia580-0001-b.patch\n  ipu7-0001-c.patch\n)\n" "$FAKE_KVER" "$rel" "$FAKE_KVER"
  elif [[ $path == *.zst ]]; then echo "omarchy patch ${path##*/}"
  else echo "omarchy patch ${path##*/}"; fi;;
esac'

# ── fixtures ───────────────────────────────────────────────────────────────
make_tarball() { # make_tarball <kver>
	local d="$T/tar/linux-$1"
	mkdir -p "$d/scripts" "$d/include/linux" "$d/arch/x86/include/asm" "$d/drivers/gpu/drm/amd/amdgpu"
	printf '#!/bin/sh\nexit 0\n' >"$d/scripts/config"; chmod +x "$d/scripts/config"
	echo "header a" >"$d/include/linux/a.h"; echo "header b" >"$d/arch/x86/include/asm/b.h"
	echo "VERSION = ${1%%.*}" >"$d/Makefile"
	tar -C "$T/tar" --owner=0 --group=0 --numeric-owner -cJf "$FIX/linux-$1.tar.xz" "linux-$1"
}
add_kernel() { # add_kernel <root> <krel> <pkgbase>
	local m="$1/modules/$2"
	mkdir -p "$m/kernel/drivers/gpu/drm/amd/amdgpu" "$m/build/include/linux" "$m/build/arch/x86/include/asm"
	echo "stock amdgpu $2" >"$m/kernel/drivers/gpu/drm/amd/amdgpu/amdgpu.ko.zst"
	echo "$3" >"$m/pkgbase"
	echo "CONFIG_X=y" >"$m/build/.config"; echo "symvers" >"$m/build/Module.symvers"
	echo "header a" >"$m/build/include/linux/a.h"; echo "header b" >"$m/build/arch/x86/include/asm/b.h"
}
new_root() { # new_root <dir>: a fresh Omarchy-like system
	local r="$1"
	mkdir -p "$r/modules" "$r/boot/EFI/Linux" "$r/boot/EFI/BOOT" "$r/boot/limine" "$r/default" "$r/work"
	printf 'ESP_PATH="/boot"\nKERNEL_CMDLINE[default]+="quiet splash rw root=UUID=1234"\n' >"$r/default/limine"
	echo "uki new" >"$r/boot/EFI/Linux/omarchy_linux-omarchy.efi"
	echo "uki old" >"$r/boot/EFI/BOOT/BOOTX64.EFI"
	echo "shadow" >"$r/boot/limine/limine.conf"
}
for v in 7.2.15 7.2.14 7.3.1 7.4.1; do make_tarball "$v"; done
printf 'NAME="Arch Linux"\nID=arch\n' >"$FIX/os-release-arch"   # Omarchy's os-release ID

# ── runner ─────────────────────────────────────────────────────────────────
declare -A NAMES   # patch content id -> file name, for readable traces
for f in "$HW"/5k/patches/*/*.patch; do NAMES[$(sha256sum <"$f" | cut -c1-12)]="$(basename "$f")"; done
for n in 0001-omarchy-one.patch 0002-omarchy-two.patch; do NAMES[$(echo "omarchy patch ${n}$([[ $n == 0002* ]] && echo .zst)" | sha256sum | cut -c1-12)]="omarchy-pkgs/$n"; done
idof() { sha256sum <"$HW/5k/patches/7.2/$1" | cut -c1-12; }

normalize() { # stdin -> stdout, with sandbox-specific bits replaced
	local s=(-e "s#$T/hwc/linux/hardware/imac-5k#<HW-COPY>#g" -e "s#$T#<T>#g" -e "s#$REPO#<REPO>#g" -e 's/-j[0-9][0-9]*/-jN/g' -e 's/backup-panelin5k-[0-9]*/backup-panelin5k-<time>/g' -e 's#/tmp/tmp\.[A-Za-z0-9]*#<tmp>#g')
	local id; for id in "${!NAMES[@]}"; do s+=(-e "s#stdin=$id#stdin=${NAMES[$id]}#g"); done
	sed "${s[@]}"
}

# run <root> <running-krel> <uid> <args...>; appends a report to $OUT
run() {
	local r="$1" running="$2" uid="$3"; shift 3
	local trace="$T/trace.$$"; : >"$trace"
	local rc=0
	bwrap --dev-bind / / \
		--bind "$r/modules" /usr/lib/modules --bind "$r/boot" /boot --bind "$r/default" /etc/default \
		--unshare-user --uid "$uid" --gid "$uid" \
		--setenv LC_ALL C --setenv PANELIN5K_OS_RELEASE "$FIX/os-release-arch" --setenv PATH "$STUBS:$PATH" --setenv FAKE_TRACE "$trace" --setenv FAKE_FIX "$FIX" \
		--setenv FAKE_RUNNING "$running" --setenv FAKE_KVER "${FAKE_KVER:-7.2.15}" --setenv FAKE_PKGREL "${FAKE_PKGREL:-1}" \
		--setenv FAKE_UPSTREAM "${FAKE_UPSTREAM:-}" --setenv IMAC5K_WORK "$r/work" \
		${PANELIN5K_DISTRO_5K_LIB:+--setenv PANELIN5K_DISTRO_5K_LIB "$PANELIN5K_DISTRO_5K_LIB"} --unsetenv SUDO_USER --unsetenv IMAC5K_KREL \
		--chdir "$r" bash "$SCRIPT" "$@" >"$T/out" 2>&1 || rc=$?
	{
		echo "### run: $(basename "$SCRIPT") $* (uid $uid, running $running)"
		echo "exit: $rc"
		echo "--- output"; cat "$T/out"
		echo "--- trace"; cat "$trace"
		echo "--- files"
		(cd "$r" && find modules boot default -type f | LC_ALL=C sort | while read -r f; do
			printf '%s %s | %s\n' "$f" "$(sha256sum <"$f" | cut -c1-12)" "$(head -1 "$f" | cut -c1-60)"; done)
		echo "--- /etc/default/limine"; cat "$r/default/limine"
	} | normalize >>"$OUT"
}

FAIL=0
scenario() { # scenario <name> <body...>
	local name="$1"; shift
	OUT="$T/$name.txt"; : >"$OUT"
	"$@"
	if [[ $UPDATE -eq 1 ]]; then
		mkdir -p "$GOLDEN"; cp "$OUT" "$GOLDEN/$name.txt"; echo "updated $name"
	elif diff -u "$GOLDEN/$name.txt" "$OUT" >"$T/diff"; then
		echo "ok   $name"
	else
		echo "FAIL $name"; head -60 "$T/diff"; FAIL=1
	fi
}

# 1. linux-omarchy, full install, then a second run on the same tree (stamps reused).
s_omarchy_install() {
	local r="$T/r1"; new_root "$r"; add_kernel "$r" 7.2.15-1-omarchy linux-omarchy
	run "$r" 7.2.15-1-omarchy 0
	run "$r" 7.2.15-1-omarchy 0
}
# 2. pre-build for a newer installed kernel (--kernel latest) while running an older one.
s_omarchy_latest() {
	local r="$T/r2"; new_root "$r"
	add_kernel "$r" 7.2.14-1-omarchy linux-omarchy; add_kernel "$r" 7.2.15-1-omarchy linux-omarchy
	run "$r" 7.2.14-1-omarchy 0 --kernel latest
}
# 3. build only, as a normal user.
s_omarchy_build_only() {
	local r="$T/r3"; new_root "$r"; add_kernel "$r" 7.2.15-1-omarchy linux-omarchy
	run "$r" 7.2.15-1-omarchy 1000 --build-only
}
# 4. restore the stock module.
s_omarchy_restore() {
	local r="$T/r4"; new_root "$r"; add_kernel "$r" 7.2.15-1-omarchy linux-omarchy
	local m="$r/modules/7.2.15-1-omarchy/kernel/drivers/gpu/drm/amd/amdgpu"
	mv "$m/amdgpu.ko.zst" "$m/amdgpu.ko.zst.stock-backup"; echo "patched" >"$m/amdgpu.ko.zst"
	run "$r" 7.2.15-1-omarchy 0 --restore
}
# 5. unsupported series: refuse, change nothing.
s_unsupported() {
	local r="$T/r5"; new_root "$r"; add_kernel "$r" 7.4.1-1-omarchy linux-omarchy
	FAKE_KVER=7.4.1 run "$r" 7.4.1-1-omarchy 0
}
# 5b. linux-omarchy 7.3: its own patch set (7.3-omarchy).
s_omarchy_73() {
	local r="$T/r5b"; new_root "$r"; add_kernel "$r" 7.3.1-1-omarchy linux-omarchy
	FAKE_KVER=7.3.1 run "$r" 7.3.1-1-omarchy 0
}
# 6. plain Arch kernel (pkgbase linux): kernel.org source only; the VCE3 fix is
#    already upstream there, and no Omarchy UKI fallback exists.
s_arch_linux() {
	local r="$T/r6"; new_root "$r"; add_kernel "$r" 7.2.15-arch1-1 linux
	rm -f "$r/boot/EFI/Linux/"*.efi
	FAKE_UPSTREAM="$(idof amdgpu-vce3-ring-align-mask.patch)" run "$r" 7.2.15-arch1-1 0
}
# 7. wrong argument and no root.
s_usage() {
	local r="$T/r7"; new_root "$r"; add_kernel "$r" 7.2.15-1-omarchy linux-omarchy
	run "$r" 7.2.15-1-omarchy 0 --bogus
	run "$r" 7.2.15-1-omarchy 1000
}

# 8. a patch file that does not match SHA256SUMS: refuse before touching anything.
#    Runs on a copy of the hardware tree so the repo stays clean.
s_tampered_patch() {
	local r="$T/r8"; new_root "$r"; add_kernel "$r" 7.2.15-1-omarchy linux-omarchy
	local hw="$T/hwc/linux/hardware/imac-5k"; mkdir -p "$(dirname "$hw")"; cp -a "$HW" "$hw"
	ln -s "$REPO/linux/distro" "$T/hwc/linux/distro"
	echo "# changed" >>"$hw/5k/patches/7.2/imac5k-stitch-hide-slave.patch"
	PANELIN5K_DISTRO_5K_LIB="$REPO/linux/distro/omarchy/lib/amdgpu-5k.sh" SCRIPT="$hw/5k/patch-imac5k-amdgpu.sh" run "$r" 7.2.15-1-omarchy 0
}

# 9. a clang-built kernel (CONFIG_CC_IS_CLANG, ThinLTO): every make call gets LLVM=1 LLVM_IAS=1.
s_clang_kernel() {
	local r="$T/r9"; new_root "$r"; add_kernel "$r" 7.2.15-arch1-1 linux
	printf 'CONFIG_X=y\nCONFIG_CC_IS_CLANG=y\nCONFIG_LTO_CLANG=y\nCONFIG_LTO_CLANG_THIN=y\n' >"$r/modules/7.2.15-arch1-1/build/.config"
	run "$r" 7.2.15-arch1-1 1000 --build-only
}

scenario omarchy-install s_omarchy_install
scenario omarchy-latest s_omarchy_latest
scenario omarchy-build-only s_omarchy_build_only
scenario omarchy-restore s_omarchy_restore
scenario unsupported-series s_unsupported
scenario omarchy-7.3 s_omarchy_73
scenario arch-linux s_arch_linux
scenario usage s_usage
scenario tampered-patch s_tampered_patch
scenario clang-kernel s_clang_kernel

[[ $UPDATE -eq 1 ]] && exit 0
[[ $FAIL -eq 0 ]] && echo "ALL OK" || { echo "DIFFERENCES FOUND"; exit 1; }
