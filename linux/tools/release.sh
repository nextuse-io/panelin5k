#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-only
# build a release tarball of the Linux receiver, with SHA256SUMS and (optionally) a detached GPG signature.
#   release.sh [VERSION]            build ./dist-release/panelin5k-receiver-VERSION-x86_64.tar.gz + .sha256 (+ .sig if signing)
# Environment:
#   PANELIN5K_SIGN_KEY=<key id>     sign SHA256SUMS with this GPG key (detached, armored: SHA256SUMS.asc)
#   PANELIN5K_GNUPGHOME=<dir>       use this GnuPG home (tests)
# The tarball holds only the binaries and distro-neutral files. Kernel modules and firmware are never included.
set -euo pipefail
LINUX="$(cd "$(dirname "$0")/.." && pwd)"; ROOT="$(cd "$LINUX/.." && pwd)"
VER="${1:-$(git -C "$ROOT" describe --tags --always 2>/dev/null || echo dev)}"
OUT="$ROOT/dist-release"; NAME="panelin5k-receiver-$VER-x86_64"; STAGE="$(mktemp -d)/$NAME"
for c in receiver control; do cargo build --release --locked --manifest-path "$LINUX/$c/Cargo.toml"; done
install -d "$STAGE/bin" "$STAGE/share"
install -m755 "$LINUX/receiver/target/release/panelin5k-receiver" "$LINUX/receiver/target/release/panelin5k-ctl" "$LINUX/control/target/release/panelin5k-control" "$STAGE/bin/"
cp -a "$LINUX/receiver/dist" "$STAGE/share/dist"
install -m644 "$ROOT/LICENSE" "$ROOT/THIRD_PARTY_NOTICES.md" "$ROOT/THIRD_PARTY_RUST.md" "$STAGE/"
echo "$VER" >"$STAGE/VERSION"
if find "$STAGE" \( -name '*.ko' -o -name '*.ko.*' \) | grep -q .; then echo "refusing: kernel modules in the release" >&2; exit 1; fi
mkdir -p "$OUT"
tar -C "$(dirname "$STAGE")" -czf "$OUT/$NAME.tar.gz" "$NAME"
(cd "$OUT" && sha256sum "$NAME.tar.gz" >"$NAME.tar.gz.sha256")
if [[ -n ${PANELIN5K_SIGN_KEY:-} ]]; then
    G=(gpg --batch --yes); [[ -n ${PANELIN5K_GNUPGHOME:-} ]] && G+=(--homedir "$PANELIN5K_GNUPGHOME")
    "${G[@]}" --local-user "$PANELIN5K_SIGN_KEY" --armor --detach-sign -o "$OUT/$NAME.tar.gz.sha256.asc" "$OUT/$NAME.tar.gz.sha256"
    echo "signed: $OUT/$NAME.tar.gz.sha256.asc"
else
    echo "not signed (set PANELIN5K_SIGN_KEY); an unsigned release is for testing only"
fi
echo "built: $OUT/$NAME.tar.gz"; cat "$OUT/$NAME.tar.gz.sha256"
