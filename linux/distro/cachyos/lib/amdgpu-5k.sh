# SPDX-License-Identifier: GPL-3.0-only
# CachyOS adapter for the 5K amdgpu build; see ../README.md.
# Hooks and inputs: see linux/distro/omarchy/lib/amdgpu-5k.sh (same contract).
#
# Source: the exact source of the installed linux-cachyos* package. CachyOS builds each
# kernel from a pre-patched tarball (github.com/CachyOS/linux releases, cachyos-<ver>-<tagrel>)
# plus the .patch entries of the PKGBUILD's source array (e.g. dkms-clang.patch on LTO
# kernels, the scheduler patch on -bore), applied in prepare() with `patch -Np1`.
# We find the linux-cachyos PKGBUILD commit that built the installed package, check the
# tarball against that commit's b2sum, and apply the same patches. The core's header
# check then proves the result matches the installed kernel's headers.
# Boot: Limine (/etc/default/limine, same format as Omarchy) + limine-mkinitcpio; a
# snapper snapshot before the module is replaced, when snapper is set up.

D5K_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
D5K_FLAVOUR=cachyos
CACHYOS_PKGBUILDS_REPO=https://github.com/CachyOS/linux-cachyos
CACHYOS_SOURCE_RELEASES=https://github.com/CachyOS/linux/releases/download
BASE_ID=""
BASE_PATCHES=()
D5K_TARBALL=""
D5K_TARBALL_B2=""

# run as the invoking user when we are root via sudo (the checkout lives in their cache)
_d5k_user() { if [[ $EUID -eq 0 && -n ${SUDO_USER:-} ]]; then sudo -u "$SUDO_USER" "$@"; else "$@"; fi; }

d5k_prepare() {
	# Only Limine is implemented so far; refuse before anything changes.
	if [[ ${BUILD_ONLY:-0} -ne 1 && ! -f /etc/default/limine ]]; then
		die "this CachyOS install does not boot with Limine (/etc/default/limine missing). Only Limine is supported so far. Nothing was changed."
	fi
	# 7.3.7-2-cachyos -> pkgver 7.3.7, pkgrel 2
	local rel="${KREL#"$KVER"-}"; rel="${rel%%-*}"
	local major="${KVER%.*}" minor="${KVER##*.}"
	[[ $rel =~ ^[0-9]+$ && $major =~ ^[0-9]+\.[0-9]+$ && $minor =~ ^[0-9]+$ ]] \
		|| die "cannot read a CachyOS version from kernel release ${KREL}"
	# The PKGBUILD directory: the package base, or for the -gcc/-lto builds of the main
	# kernel the linux-cachyos directory itself.
	local repo="$WORK/linux-cachyos" dir="$PKGBASE"
	local git=(_d5k_user git -c safe.directory='*' -C "$repo")
	if [[ -d $repo/.git ]]; then
		"${git[@]}" fetch --quiet origin || die "could not update ${repo}"
	else
		_d5k_user mkdir -p "$WORK"
		_d5k_user git clone --quiet --filter=blob:none "$CACHYOS_PKGBUILDS_REPO" "$repo" \
			|| die "could not clone ${CACHYOS_PKGBUILDS_REPO}"
	fi
	if ! "${git[@]}" cat-file -e "origin/HEAD:$dir/PKGBUILD" 2>/dev/null; then
		case "$dir" in *-gcc|*-lto) dir="${dir%-*}" ;; esac
		"${git[@]}" cat-file -e "origin/HEAD:$dir/PKGBUILD" 2>/dev/null \
			|| die "no PKGBUILD for ${PKGBASE} in ${CACHYOS_PKGBUILDS_REPO}. Nothing installed."
	fi
	# The newest commit with this version that is not newer than the package's build date.
	local built c="" x ct pb
	built="$(LC_ALL=C pacman -Qi "$PKGBASE" 2>/dev/null | sed -n 's/^Build Date *: //p')"
	built="$(date -d "$built" +%s 2>/dev/null || echo 0)"
	(( built > 0 )) || die "cannot read ${PKGBASE}'s build date from pacman -- cannot pick its source revision"
	while read -r x ct; do
		(( ct <= built )) || continue
		pb="$("${git[@]}" show "$x:$dir/PKGBUILD")"
		grep -qx "_major=$major" <<<"$pb" && grep -qx "_minor=$minor" <<<"$pb" && grep -qx "pkgrel=$rel" <<<"$pb" || continue
		c="$x"; break
	done < <("${git[@]}" log --format='%H %ct' origin/HEAD -- "$dir/PKGBUILD")
	[[ -n $c ]] || die "${PKGBASE} ${KVER}-${rel} is not in ${CACHYOS_PKGBUILDS_REPO} -- cannot reproduce ${KREL}'s source. Nothing installed."

	local tagrel
	tagrel="$("${git[@]}" show "$c:$dir/PKGBUILD" | sed -n 's/^_tagrel=//p')"
	[[ -n $tagrel ]] || tagrel="$rel"
	D5K_TARBALL="cachyos-${major}.${minor}-${tagrel}"
	# .SRCINFO lists the tarball first, so its checksum is the first b2sums line.
	D5K_TARBALL_B2="$("${git[@]}" show "$c:$dir/.SRCINFO" | sed -n 's/^[[:space:]]*b2sums = //p' | head -1)"
	[[ ${#D5K_TARBALL_B2} -eq 128 ]] || die "no tarball checksum in ${dir}/.SRCINFO at ${c:0:12}"

	# The .patch sources, as makepkg would compute them: evaluate the PKGBUILD in a clean
	# shell as the normal user (no network, no makepkg), print its source array.
	local pdir="$WORK/cachyos-patches-${c:0:12}" src name
	_d5k_user mkdir -p "$pdir"
	"${git[@]}" show "$c:$dir/PKGBUILD" | _d5k_user tee "$pdir/PKGBUILD" >/dev/null
	while read -r src; do
		src="${src%%::*}"; name="${src##*/}"; name="${name%.zst}"
		[[ $name == *.patch ]] || continue
		case "$src" in */misc/nvidia/*|*/misc/nvidia-580xx/*) continue ;; esac   # applied to the NVIDIA sources, not the kernel
		[[ -s $pdir/$name ]] || _d5k_user curl -fsSL --retry 3 -o "$pdir/$name" "$src" \
			|| die "could not download ${src}"
		BASE_PATCHES+=("$pdir/$name")
	done < <(_d5k_user env -i HOME=/nonexistent PATH=/usr/bin bash -c '
		error() { :; }; msg() { :; }; warning() { :; }; CARCH=x86_64
		cd "$1" && source ./PKGBUILD >/dev/null 2>&1 && printf "%s\n" "${source[@]}"' _ "$pdir")
	BASE_ID="cachyos.${D5K_TARBALL}.${c:0:12}"
	say "${PKGBASE} ${KVER}-${rel}: source = ${D5K_TARBALL} + ${#BASE_PATCHES[@]} PKGBUILD patch(es) (linux-cachyos ${c:0:12})"
}

d5k_fetch() {
	[[ -d "$SRC" ]] && return 0
	local tar="${D5K_TARBALL}.tar.gz"
	if ! echo "${D5K_TARBALL_B2}  ${tar}" | b2sum -c --quiet >/dev/null 2>&1; then
		say "downloading ${D5K_TARBALL}"
		curl -fL --retry 3 -o "${tar}.part" "${CACHYOS_SOURCE_RELEASES}/${D5K_TARBALL}/${tar}" \
			|| die "could not download ${tar}"
		mv "${tar}.part" "$tar"
		echo "${D5K_TARBALL_B2}  ${tar}" | b2sum -c --quiet \
			|| die "${tar} does not match the checksum in the linux-cachyos PKGBUILD. Nothing installed."
	fi
	say "extracting"
	mkdir -p "$SRC"
	tar -xzf "$tar" -C "$SRC" --strip-components=1
}

d5k_apply_base() {
	[[ -n $BASE_ID && ! -e "$STAMPDIR/$BASE_ID" ]] || return 0
	local p
	for p in "${BASE_PATCHES[@]}"; do
		say "applying $(basename "$p") (from the ${PKGBASE} PKGBUILD)"
		# exactly as the PKGBUILD's prepare(): patch -Np1
		patch -Np1 --quiet < "$p" || die "$(basename "$p") from the ${PKGBASE} PKGBUILD did not apply. Nothing installed."
	done
	mkdir -p "$STAMPDIR"; touch "$STAMPDIR/$BASE_ID"
}

# ── boot ───────────────────────────────────────────────────────────────────
d5k_initramfs() { if command -v limine-mkinitcpio >/dev/null; then limine-mkinitcpio; else mkinitcpio -P; fi; }

# Before the stock module is replaced: a snapshot that limine-snapper-sync makes bootable.
d5k_pre_install() {
	command -v snapper >/dev/null || return 0
	snapper list-configs 2>/dev/null | awk '{print $1}' | grep -qx root || return 0
	[[ -n ${PANELIN5K_NO_SNAPSHOT:-} ]] && { say "PANELIN5K_NO_SNAPSHOT set: no snapshot"; return 0; }
	say "taking a snapper snapshot (bootable from the Limine menu if the new module misbehaves)"
	snapper -c root create -t single -c number -d "panelin5k: before the 5K amdgpu module for ${KREL}" \
		|| die "snapper could not take a snapshot. Nothing installed. (PANELIN5K_NO_SNAPSHOT=1 skips it.)"
}

d5k_boot_restore() { d5k_initramfs; }

d5k_boot_apply() {
	# The same managed block as on Omarchy: /etc/default/limine has the same format.
	# shellcheck source=../../omarchy/lib/limine-cmdline.sh
	. "${PANELIN5K_LIMINE_LIB:-${D5K_DIR}/../../omarchy/lib/limine-cmdline.sh}"; LC_SUDO=""
	if ! lc_has amdgpu.tiled_stitch=1; then
		say "adding amdgpu.tiled_stitch=1 to the default cmdline"
		lc_set_block 5k amdgpu.tiled_stitch=1 || die "could not edit ${LIMINE_DEFAULT}"
		lc_has amdgpu.tiled_stitch=1 || die "amdgpu.tiled_stitch=1 is still not in the effective cmdline"
	fi
	say "rebuilding initramfs and boot entries"
	d5k_initramfs
}
