# SPDX-License-Identifier: GPL-3.0-only
# Which linux/distro/<id>/ adapter fits this system. Source it; defines functions only.
# PANELIN5K_OS_RELEASE overrides /etc/os-release (tests).

# panelin5k_distro_id: prints the adapter directory name.
#   cachyos  ID=cachyos
#   omarchy  everything else: Omarchy (ID=arch) and plain Arch keep the behaviour they always had.
panelin5k_distro_id() {
	local id
	id="$(. "${PANELIN5K_OS_RELEASE:-/etc/os-release}" 2>/dev/null && printf '%s' "${ID:-}")"
	case "$id" in
		cachyos) echo cachyos ;;
		*)       echo omarchy ;;
	esac
}
