#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-only
# tests of linux/distro/panelin5k-firewall with a fake ufw and sudo (no root, no real firewall).
set -uo pipefail
HERE="$(cd "$(dirname "$0")" && pwd)"; FW="$HERE/../distro/panelin5k-firewall"
T="$(mktemp -d "${TMPDIR:-/tmp}/p5k-fw.XXXXXX")" || exit 1; trap 'rm -rf "$T"' EXIT
mkdir -p "$T/bin"; : > "$T/log"
printf '#!/bin/sh\nexec "$@"\n' > "$T/bin/sudo"
cat > "$T/bin/ufw" <<'U'
#!/bin/sh
echo "ufw $*" >> "$FAKE_LOG"
[ "$1" = status ] && { [ -n "$FAKE_STATUS" ] && cat "$FAKE_STATUS"; }
exit 0
U
chmod +x "$T/bin/sudo" "$T/bin/ufw"
export PATH="$T/bin:$PATH" FAKE_LOG="$T/log" PANELIN5K_FW_IFACES="thunderbolt0 thunderbolt1"
printf 'Status: active\n' > "$T/active"; printf 'Status: inactive\n' > "$T/inactive"
fail=0
check() { # name, expected-substring ("" = nothing), actual
    if [[ -z $2 ]]; then [[ -z $3 ]] && echo "ok   $1" || { echo "FAIL $1: expected nothing, got: $3"; fail=1; }
    else [[ $3 == *"$2"* ]] && echo "ok   $1" || { echo "FAIL $1: expected '$2', got: $3"; fail=1; }; fi
}
log() { cat "$T/log"; : > "$T/log"; }

export FAKE_STATUS="$T/active"
"$FW" install sender >/dev/null; rc=$?; l=$(log)
check "sender install exits 0" "0" "$rc"
check "sender: files port on thunderbolt0" "ufw allow in on thunderbolt0 to any port 47803 proto tcp comment Panelin5K sender" "$l"
check "sender: files port on thunderbolt1" "ufw allow in on thunderbolt1 to any port 47803 proto tcp" "$l"
check "sender: no udp rule" "" "$(grep -c 'proto udp' <<<"$l" | grep -v '^0$')"
"$FW" install receiver >/dev/null; l=$(log)
check "receiver: 47800:47803 tcp" "ufw allow in on thunderbolt0 to any port 47800:47803 proto tcp" "$l"
check "receiver: mdns udp" "ufw allow in on thunderbolt0 to any port 5353 proto udp" "$l"

export FAKE_STATUS="$T/inactive"
"$FW" install sender >/dev/null; l=$(log)
check "ufw inactive: no allow rule" "" "$(grep 'allow' <<<"$l")"
out=$("$FW" install sender); check "ufw inactive: says so" "ufw is not active" "$out"; log >/dev/null

export FAKE_STATUS="$T/active"
out=$("$FW" --dry-run install sender); rc=$?; l=$(log)
check "dry run exits 0" "0" "$rc"
check "dry run: prints the rule" "would run: as_root ufw allow in on thunderbolt0 to any port 47803" "$out"
check "dry run: runs no allow" "" "$(grep 'allow' <<<"$l")"

"$FW" remove sender >/dev/null; rc=$?; l=$(log)
check "remove sender exits 0" "0" "$rc"
check "remove sender" "ufw delete allow in on thunderbolt0 to any port 47803 proto tcp" "$l"
"$FW" remove receiver >/dev/null; l=$(log)
check "remove receiver also drops the old 47800:47802 rule" "ufw delete allow in on thunderbolt0 to any port 47800:47802 proto tcp" "$l"

# the layout `ufw status` prints for "allow in on IFACE to any port N"
printf 'Status: active\n\nTo                         Action      From\n--                         ------      ----\n47803/tcp on thunderbolt0  ALLOW       Anywhere\n47800:47803/tcp on thunderbolt0 ALLOW      Anywhere\n' > "$T/with"
printf 'Status: active\n\nTo                         Action      From\n--                         ------      ----\n47803/tcp on wlan0         ALLOW       Anywhere\n' > "$T/other"
export FAKE_STATUS="$T/active"; "$FW" status sender >/dev/null 2>&1; check "status: no rule is exit 1" "1" "$?"
export FAKE_STATUS="$T/other"; "$FW" status sender >/dev/null 2>&1; check "status: rule on another interface is exit 1" "1" "$?"
export FAKE_STATUS="$T/with"; "$FW" status sender >/dev/null 2>&1; check "status: sender rule present is exit 0" "0" "$?"
"$FW" status receiver >/dev/null 2>&1; check "status: receiver range present is exit 0" "0" "$?"
"$FW" bogus sender >/dev/null 2>&1; check "unknown action is exit 2" "2" "$?"
exit $fail
