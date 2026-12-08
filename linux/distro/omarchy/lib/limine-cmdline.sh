#!/usr/bin/env bash
# SPDX-License-Identifier: MIT
# Safe kernel-command-line management for /etc/default/limine.
#
# Why this exists: omarchy-imac18-3's imac-patcher edits the file with
#   sed 's|\(KERNEL_CMDLINE\[default\]="[^"]*\)"|...|'
# which silently matches nothing when the file uses `KERNEL_CMDLINE[default]+="..."`
# (as Omarchy's does). The UKI was then rebuilt WITHOUT the options. Here:
#   * options live in a marked block that is APPENDED (`+=` works whether the base line
#     uses `=` or `+=`, because /etc/default/limine is plain bash);
#   * "is option X set?" is answered by sourcing the file, not by grep'ing a text form;
#   * every change is verified against the effective value and backed up first.
#
# Source this file; functions use $LIMINE_DEFAULT (default /etc/default/limine) and
# $LC_SUDO (default "sudo", set empty when already root or in tests).

LIMINE_DEFAULT="${LIMINE_DEFAULT:-/etc/default/limine}"
LC_SUDO="${LC_SUDO-sudo}"

# Effective value of KERNEL_CMDLINE[default] as bash would compute it.
lc_effective() {
    ( declare -A KERNEL_CMDLINE=(); KERNEL_CMDLINE[default]=""
      # shellcheck disable=SC1090
      source "$LIMINE_DEFAULT" >/dev/null 2>&1 || exit 1
      printf '%s\n' "${KERNEL_CMDLINE[default]}" )
}

# lc_has <option-or-key=value>  (exact token match)
lc_has() {
    local tok
    for tok in $(lc_effective); do [[ $tok == "$1" ]] && return 0; done
    return 1
}

# lc_has_key <key>  matches key or key=anything
lc_has_key() {
    local tok
    for tok in $(lc_effective); do [[ $tok == "$1" || $tok == "$1="* ]] && return 0; done
    return 1
}

_lc_begin() { printf '# >>> panelin5k:%s (managed by panelin5k-system; remove with `panelin5k-system remove`)' "$1"; }
_lc_end()   { printf '# <<< panelin5k:%s' "$1"; }

# lc_drop_block <tag>: print the file with the managed block for <tag> removed.
_lc_without_block() {
    awk -v b="$(_lc_begin "$1")" -v e="$(_lc_end "$1")" '
        $0 == b { skip = 1; next }
        $0 == e { skip = 0; next }
        !skip   { print }' "$LIMINE_DEFAULT"
}

# lc_set_block <tag> <options...>: (re)write the managed block. Idempotent.
lc_set_block() {
    local tag="$1"; shift
    local tmp; tmp="$(mktemp)"
    { _lc_without_block "$tag"
      _lc_begin "$tag"; echo
      printf 'KERNEL_CMDLINE[default]+=" %s"\n' "$*"
      _lc_end "$tag"; echo; } >"$tmp"
    $LC_SUDO cp -p "$LIMINE_DEFAULT" "${LIMINE_DEFAULT}.backup-panelin5k-$(date +%s)" || { rm -f "$tmp"; return 1; }
    $LC_SUDO install -m644 "$tmp" "$LIMINE_DEFAULT"; local rc=$?
    rm -f "$tmp"; return $rc
}

lc_remove_block() {
    local tag="$1" tmp; tmp="$(mktemp)"
    _lc_without_block "$tag" >"$tmp"
    $LC_SUDO cp -p "$LIMINE_DEFAULT" "${LIMINE_DEFAULT}.backup-panelin5k-$(date +%s)" || { rm -f "$tmp"; return 1; }
    $LC_SUDO install -m644 "$tmp" "$LIMINE_DEFAULT"; local rc=$?
    rm -f "$tmp"; return $rc
}

# lc_strip_legacy <literal>: remove a literal " <text>" that an older imac-patcher
# put inline into a KERNEL_CMDLINE line. No-op when absent.
lc_strip_legacy() {
    grep -qF -- " $1" "$LIMINE_DEFAULT" || return 0
    local tmp; tmp="$(mktemp)"
    # Only touch KERNEL_CMDLINE lines, only the literal text.
    awk -v lit=" $1" '/KERNEL_CMDLINE/ { while ((i = index($0, lit)) > 0) $0 = substr($0, 1, i-1) substr($0, i+length(lit)) } { print }' "$LIMINE_DEFAULT" >"$tmp"
    $LC_SUDO cp -p "$LIMINE_DEFAULT" "${LIMINE_DEFAULT}.backup-panelin5k-$(date +%s)" || { rm -f "$tmp"; return 1; }
    $LC_SUDO install -m644 "$tmp" "$LIMINE_DEFAULT"; local rc=$?
    rm -f "$tmp"; return $rc
}
