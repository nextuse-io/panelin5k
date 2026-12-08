#!/usr/bin/env bash
# SPDX-License-Identifier: MIT
set -eu
T=$(mktemp -d); trap 'rm -rf $T' EXIT
source "$(dirname "$(readlink -f "$0")")/limine-cmdline.sh"
LC_SUDO="" ; LIMINE_DEFAULT=$T/limine
for form in '=' '+='; do
  printf 'ESP_PATH="/boot"\n\nKERNEL_CMDLINE[default]%s"root=/dev/x rw quiet"\nFIND_BOOTLOADERS=no\n' "$form" >$LIMINE_DEFAULT
  lc_has quiet; ! lc_has i915.foo=1
  lc_set_block igpu a=1 i915.foo=1 b=/x/y
  lc_set_block igpu a=1 i915.foo=1 b=/x/y         # idempotent
  [ "$(grep -c '>>> panelin5k:igpu' $LIMINE_DEFAULT)" = 1 ]
  lc_has i915.foo=1; lc_has root=/dev/x; lc_has_key b
  echo "[$form] effective: $(lc_effective)"
  lc_remove_block igpu
  ! lc_has i915.foo=1; lc_has root=/dev/x
  grep -q '^FIND_BOOTLOADERS=no' $LIMINE_DEFAULT
done
# legacy inline strip
printf 'KERNEL_CMDLINE[default]="root=/dev/x snd.a=0 i915.b=1 rw"\n' >$LIMINE_DEFAULT
lc_strip_legacy "snd.a=0 i915.b=1"; [ "$(lc_effective)" = "root=/dev/x rw" ]
echo ALL OK
