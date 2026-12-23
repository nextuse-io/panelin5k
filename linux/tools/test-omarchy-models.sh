#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-only
# Per-model choices of the Omarchy installer (distro/omarchy/lib/models.sh): kernel series and default modules,
# and that the iMac18,3-only igpu module is refused elsewhere. No root, changes nothing.
set -uo pipefail
O="$(cd "$(dirname "$0")/../distro/omarchy" && pwd)"
FAIL=0
t() { if [[ $2 == "$3" ]]; then echo "ok   $1"; else echo "FAIL $1: got '$2', want '$3'"; FAIL=1; fi; }
m() { PANELIN5K_MODEL="$1" bash -c '. "$0/lib/models.sh"; '"$2" "$O"; }
t "18,3 series"  "$(m iMac18,3 model_series)"  "7.1 7.2 7.3"
t "19,1 series"  "$(m iMac19,1 model_series)"  "7.3"
t "18,3 modules" "$(m iMac18,3 model_modules)" "boot,5k,igpu,audio,thunderbolt"
t "19,1 modules" "$(m iMac19,1 model_modules)" "5k,audio,thunderbolt"
t "other model refused" "$(m MacBookPro16,1 'model_supported && echo yes || echo no')" no
out="$(PANELIN5K_MODEL=iMac19,1 bash "$O/panelin5k-system.sh" apply --dry-run igpu 2>&1)"
t "19,1 refuses igpu" "$([[ $out == *"not an iMac18,3"* ]] && echo yes || echo no)" yes
out="$(PANELIN5K_MODEL=iMac19,1 bash "$O/panelin5k-system.sh" remove --dry-run igpu 2>&1)"
t "19,1 igpu remove does nothing" "$([[ $out == *"nothing to remove"* && $out != *"[dry-run]"* ]] && echo yes || echo no)" yes
out="$(PANELIN5K_MODEL=iMac20,1 bash "$O/panelin5k-system.sh" apply --dry-run 5k 2>&1)"
t "20,1 refused" "$([[ $out == *refusing* ]] && echo yes || echo no)" yes
((FAIL)) && exit 1; echo "ALL OK"
