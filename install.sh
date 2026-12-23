#!/usr/bin/env bash
# Panelin5K receiver installer for an iMac18,3 or iMac19,1 running Omarchy.
#   git clone <repo> && ./install.sh [panelin5k-setup options]
#   curl -fsSL <raw url>/install.sh | bash -s -- [options]     (fetches the pinned release, then runs the same thing)
# All the work is in linux/distro/omarchy/panelin5k-setup (preflight, system modules, receiver, integration, firewall).
#
# The curl route installs the release named below and refuses the download unless its tag points at exactly this
# commit (a moved or replaced tag is refused). PANELIN5K_REF=<branch|tag> installs that instead, unchecked (testing).
# Everything runs inside main(), called on the last line: a half-downloaded script does nothing.
RELEASE_TAG="v0.3.0"        # e.g. v0.3.0; updated by the maintainers for every release
RELEASE_COMMIT="fc041477c85f635b8b7c07506617441e245f41e9"     # the full commit hash RELEASE_TAG points at

main() {
    set -euo pipefail
    local repo="${PANELIN5K_REPO:-https://github.com/nextuse-io/panelin5k.git}"
    local self="${BASH_SOURCE[0]:-}" root ref="${PANELIN5K_REF:-$RELEASE_TAG}" want=""
    if [[ -n $self && -f $self && -x "$(dirname "$self")/linux/distro/omarchy/panelin5k-setup" ]]; then
        root="$(cd "$(dirname "$self")" && pwd)"
    else
        [[ $EUID -ne 0 ]] || { echo "run this as your normal user, not as root (it uses sudo where needed)" >&2; exit 1; }
        command -v git >/dev/null || { echo "git is required (sudo pacman -S git)" >&2; exit 1; }
        [[ -n $ref ]] || { echo "no Panelin5K release yet; set PANELIN5K_REF=main to install the development version" >&2; exit 1; }
        [[ -z ${PANELIN5K_REF:-} ]] && want="$RELEASE_COMMIT"
        root="${PANELIN5K_SRC:-$HOME/.local/share/panelin5k/src}"
        [[ -d $root/.git ]] || git clone --quiet --no-checkout "$repo" "$root"
        git -C "$root" fetch --quiet --force --tags origin "$ref"
        git -C "$root" checkout --quiet --force FETCH_HEAD
        if [[ -n $want && $(git -C "$root" rev-parse HEAD) != "$want" ]]; then
            echo "refusing: $ref is $(git -C "$root" rev-parse HEAD), expected $want. The download does not match the release." >&2
            exit 1
        fi
        echo "Panelin5K $ref ($(git -C "$root" rev-parse --short HEAD))${want:+, commit verified}"
    fi
    exec "$root/linux/distro/omarchy/panelin5k-setup" "${@:-install}"
}
main "$@"
