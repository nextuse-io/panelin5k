#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-only
# licence and advisory gate for the Linux crates.
#   licenses.sh check     cargo-deny: licences, advisories, sources (fails on copyleft or unknown)
#   licenses.sh notices   regenerate THIRD_PARTY_RUST.md with cargo-about
# Install the tools once: cargo install --locked cargo-deny cargo-about
set -euo pipefail
LINUX="$(cd "$(dirname "$0")/.." && pwd)"
case "${1:-}" in
  check)
    for c in control receiver tray tools/mock-sender; do
      echo "== cargo deny: $c"
      (cd "$LINUX/$c" && cargo deny --config "$LINUX/deny.toml" check licenses sources advisories)
    done ;;
  notices)
    (cd "$LINUX/control" && cargo about generate --config "$LINUX/about.toml" "$LINUX/about.hbs") > "$LINUX/../THIRD_PARTY_RUST.md"
    echo "wrote THIRD_PARTY_RUST.md" ;;
  *) sed -n '2,5p' "$0" | sed 's/^# \{0,1\}//'; exit 2 ;;
esac
