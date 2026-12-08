# SPDX-License-Identifier: GPL-3.0-only
# Which 5K patch set goes with which kernel. Source this file; it defines functions only.
# The table is ../patches/stacks; each set is a directory with the patches, `series` and `SHA256SUMS`.

K5_PATCHES="${K5_PATCHES:-$(cd "$(dirname "${BASH_SOURCE[0]}")/../patches" && pwd)}"

# k5_stack_dir <series> <flavour>: the patch set's directory; status 1 if the series is unsupported.
k5_stack_dir() {
	local s f d best=""
	while read -r s f d; do
		[[ -z $s || $s == \#* || $s != "$1" ]] && continue
		if [[ $f == "$2" ]]; then best="$d"; break; fi
		[[ $f == any && -z $best ]] && best="$d"
	done <"$K5_PATCHES/stacks"
	[[ -n $best ]] || return 1
	printf '%s\n' "$K5_PATCHES/$best"
}

# k5_supported_series <flavour>: the supported series, space-separated, in table order.
k5_supported_series() {
	local s f d out=()
	while read -r s f d; do
		[[ -z $s || $s == \#* ]] && continue
		[[ $f == "$1" || $f == any ]] || continue
		[[ " ${out[*]} " == *" $s "* ]] || out+=("$s")
	done <"$K5_PATCHES/stacks"
	printf '%s\n' "${out[*]}"
}

# k5_stack_files <dir>: the patch files in apply order, one path per line.
k5_stack_files() {
	local p
	while read -r p; do
		[[ -z $p || $p == \#* ]] && continue
		printf '%s\n' "$1/$p"
	done <"$1/series"
}

# k5_verify_stack <dir>: every patch in `series` is listed in SHA256SUMS and matches it.
k5_verify_stack() {
	local p
	while read -r p; do
		[[ -z $p || $p == \#* ]] && continue
		grep -q "  $p\$" "$1/SHA256SUMS" || { echo "$1: $p is not in SHA256SUMS" >&2; return 1; }
	done <"$1/series"
	(cd "$1" && sha256sum --quiet -c SHA256SUMS) >&2
}
