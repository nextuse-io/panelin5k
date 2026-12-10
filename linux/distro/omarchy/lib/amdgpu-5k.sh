# SPDX-License-Identifier: GPL-3.0-only
# Omarchy adapter for the 5K amdgpu build.
#
# Sourced by linux/hardware/imac-5k/5k/patch-imac5k-amdgpu.sh, which is distro-neutral
# and calls these hooks in this order:
#   d5k_prepare              before the source tree is checked: decide which distro patches
#                            go under ours (sets BASE_ID, BASE_PATCHES)
#   d5k_fetch                make sure the pristine source tree "$SRC" exists in "$WORK" (cwd)
#   d5k_apply_base           in "$SRC": apply the distro's own kernel patches
#   d5k_boot_apply           after the module is installed: cmdline, initramfs, boot files
#   d5k_boot_restore         after --restore put the stock module back: initramfs
# and sets D5K_FLAVOUR (the kernel's source family in patches/stacks).
# Inputs from the caller: KREL KVER PKGBASE WORK SRC STAMPDIR EUID SUDO_USER, say(), die().
#
# Omarchy (and plain Arch on Limine, as before): source = kernel.org + linux-omarchy's own
# patch set at the omarchy-pkgs commit that built the installed package; boot = Limine with
# limine-mkinitcpio and Omarchy's UKI.

D5K_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
# Kernel source family, for the patch-set table (hardware/.../5k/patches/stacks).
D5K_FLAVOUR=omarchy

# ── source ─────────────────────────────────────────────────────────────────
# linux-omarchy: reproduce the package's own source -- kernel.org ${KVER} plus
# the patch set at the omarchy-pkgs commit that built this exact pkgrel, applied
# in PKGBUILD order with --fuzz=0 exactly as its prepare() does.
OMARCHY_PKGS_REPO=https://github.com/omacom/omarchy-pkgs
BASE_ID=""
BASE_PATCHES=()
d5k_prepare() {
	[[ $PKGBASE == linux-omarchy ]] || return 0
	local rel="${KREL#"$KVER"-}"; rel="${rel%%-*}"          # 7.2.5-3-omarchy -> 3
	local repo="$WORK/omarchy-pkgs" pb=pkgbuilds/linux-omarchy/PKGBUILD c="" x ver pr dir name built
	# run git as the invoking user: the checkout lives in their cache, and a
	# root-owned blobless clone cannot fetch blobs later for a normal user
	local run=(); [[ $EUID -eq 0 && -n ${SUDO_USER:-} ]] && run=(sudo -u "$SUDO_USER")
	local git=("${run[@]}" git -c safe.directory='*' -C "$repo")
	if [[ -d $repo/.git ]]; then
		"${git[@]}" fetch --quiet origin || die "could not update ${repo}"
	else
		"${run[@]}" mkdir -p "$WORK"
		"${run[@]}" git clone --quiet --filter=blob:none "$OMARCHY_PKGS_REPO" "$repo" \
			|| die "could not clone ${OMARCHY_PKGS_REPO}"
	fi
	# Several commits can carry the same pkgver/pkgrel: patches land first and
	# the release number is bumped later. The installed package was built from
	# the newest such commit that is not newer than its own build date.
	built="$(LC_ALL=C pacman -Qi "$PKGBASE" 2>/dev/null | sed -n 's/^Build Date *: //p')"
	built="$(date -d "$built" +%s 2>/dev/null || echo 0)"
	(( built > 0 )) || die "cannot read ${PKGBASE}'s build date from pacman -- cannot pick its source revision"
	while read -r x ct; do
		(( ct <= built )) || continue
		ver="$("${git[@]}" show "$x:$pb" | sed -n 's/^pkgver=//p')"
		pr="$("${git[@]}" show "$x:$pb" | sed -n 's/^pkgrel=//p')"
		if [[ $ver == "$KVER" && $pr == "$rel" ]]; then c="$x"; break; fi
	done < <("${git[@]}" log --format='%H %ct' origin/HEAD -- "$pb")
	# A rebased recipe commit can be stamped shortly after the package it built:
	# accept the oldest matching one from the following day.
	if [[ -z $c ]]; then
		while read -r x ct; do
			(( ct > built && ct <= built + 86400 )) || continue
			ver="$("${git[@]}" show "$x:$pb" | sed -n 's/^pkgver=//p')"
			pr="$("${git[@]}" show "$x:$pb" | sed -n 's/^pkgrel=//p')"
			[[ $ver == "$KVER" && $pr == "$rel" ]] && c="$x"
		done < <("${git[@]}" log --format='%H %ct' origin/HEAD -- "$pb")
	fi
	[[ -n $c ]] || die "linux-omarchy ${KVER}-${rel} (built $(date -d "@$built" '+%F %T')) is not in ${OMARCHY_PKGS_REPO} -- cannot reproduce ${KREL}'s source. Nothing installed."
	dir="$WORK/omarchy-patches-${c:0:12}"; mkdir -p "$dir"
	while read -r name; do
		if [[ ! -s $dir/${name%.zst} ]]; then
			if [[ $name == *.zst ]]; then
				"${git[@]}" show "$c:pkgbuilds/linux-omarchy/$name" | zstd -dcq > "$dir/${name%.zst}"
			else
				"${git[@]}" show "$c:pkgbuilds/linux-omarchy/$name" > "$dir/$name"
			fi || die "could not read ${name} at omarchy-pkgs ${c:0:12}"
		fi
		BASE_PATCHES+=("$dir/${name%.zst}")
	done < <("${git[@]}" show "$c:$pb" | awk '/^source=\(/{f=1;next} f&&/^\)/{exit} f' \
		| sed 's/#.*//; s/{[^}]*}//g; s/[[:space:]]//g' | grep -E '\.patch(\.zst)?$' | grep -vE '^(nvidia[0-9]*|ipu7)-')   # those patch other source trees
	(( ${#BASE_PATCHES[@]} )) || die "found no patches in linux-omarchy's PKGBUILD at ${c:0:12}"
	BASE_ID="omarchy-pkgs.${c:0:12}"
	say "${PKGBASE} ${KVER}-${rel}: source = kernel.org ${KVER} + omarchy-pkgs ${c:0:12} (${#BASE_PATCHES[@]} patches)"
}

d5k_fetch() { k5_fetch_kernel_org; }

d5k_apply_base() {
	[[ -n $BASE_ID && ! -e "$STAMPDIR/$BASE_ID" ]] || return 0
	say "applying the ${PKGBASE} patch set under ours (${#BASE_PATCHES[@]} patches)"
	local p
	for p in "${BASE_PATCHES[@]}"; do
		patch -Np1 --fuzz=0 --quiet < "$p" || die "$(basename "$p") from ${BASE_ID} did not apply to ${KVER}. Nothing installed."
	done
	mkdir -p "$STAMPDIR"; touch "$STAMPDIR/$BASE_ID"
}

# ── boot ───────────────────────────────────────────────────────────────────
d5k_initramfs() { if command -v limine-mkinitcpio >/dev/null; then limine-mkinitcpio; else mkinitcpio -P; fi; }

d5k_boot_restore() { d5k_initramfs; }

d5k_boot_apply() {
	# ── add the boot parameter (Limine) ────────────────────────────────────
	# panelin5k: the original sed only matched `KERNEL_CMDLINE[default]="..."` and silently did
	# nothing on Omarchy's `+=` form. Use the managed-block helper (works with both).
	# shellcheck source=limine-cmdline.sh
	. "${PANELIN5K_LIMINE_LIB:-${D5K_DIR}/limine-cmdline.sh}"; LC_SUDO=""
	if ! lc_has amdgpu.tiled_stitch=1; then
		say "adding amdgpu.tiled_stitch=1 to the default cmdline"
		lc_set_block 5k amdgpu.tiled_stitch=1 || die "could not edit ${LIMINE_DEFAULT}"
		lc_has amdgpu.tiled_stitch=1 || die "amdgpu.tiled_stitch=1 is still not in the effective cmdline"
	fi

	say "rebuilding initramfs (bakes the patched module in)"
	d5k_initramfs

	# Remove shadowing limine.conf copies. Limine >= 10.3.0 loads the FIRST config
	# in its search order, so a copy at EFI/limine/ or EFI/BOOT/ overrides
	# /boot/limine.conf -- the file limine-mkinitcpio actually maintains. Earlier
	# versions of this script created them; `limine-install` flags them as
	# conflicts and says to delete them.
	local shadow
	for shadow in /boot/EFI/limine/limine.conf /boot/EFI/BOOT/limine.conf \
		/boot/boot/limine/limine.conf /boot/limine/limine.conf; do
		[[ -f $shadow ]] || continue
		say "removing shadowing config $shadow"
		rm -f "$shadow"
	done

	# Refresh the fallback boot path too. On machines still using the old bypass,
	# \EFI\BOOT\BOOTX64.EFI is a COPY of the UKI (an earlier bypass of Limine), not the Limine binary — so if
	# the firmware takes the fallback path it boots whatever UKI was current when
	# that copy was made. Leaving it stale means booting the previous initramfs,
	# with the previous amdgpu module baked in, and wondering why nothing changed.
	# Only refresh it when it really is a UKI copy; never clobber a Limine binary.
	# panelin5k: Omarchy names the UKI after the kernel package (omarchy_linux-omarchy.efi).
	local UKI FALLBACK probe
	UKI="$(ls -t /boot/EFI/Linux/omarchy_*.efi 2>/dev/null | head -1)"
	FALLBACK=/boot/EFI/BOOT/BOOTX64.EFI
	# NB: `objcopy --only-section=X` exits 0 even when section X is absent -- it
	# writes nothing. Testing its exit status classifies every PE binary as a UKI,
	# which on a stock ESP means overwriting Limine with a kernel image.
	if [[ -f "$UKI" && -f "$FALLBACK" ]]; then
		probe="$(mktemp)"
		objcopy -O binary --only-section=.cmdline "$FALLBACK" "$probe" 2>/dev/null || true
		if [[ -s $probe ]] && ! cmp -s "$UKI" "$FALLBACK"; then
			say "refreshing UKI-bypass fallback $FALLBACK from the new UKI"
			cp -f "$UKI" "$FALLBACK"
		fi
		rm -f "$probe"
	fi
}
