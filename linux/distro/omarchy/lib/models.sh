# SPDX-License-Identifier: GPL-3.0-only
# Which iMacs the Omarchy installer handles, and what differs between them. Source this file.
# PANELIN5K_MODEL overrides the DMI product name (tests, dry runs).
P5K_MODEL="${PANELIN5K_MODEL:-$(cat /sys/class/dmi/id/product_name 2>/dev/null)}"

model_supported() { [[ $P5K_MODEL == iMac18,3 || $P5K_MODEL == iMac19,1 ]]; }

# Kernel series verified for this model. Narrower than patches/stacks, which says what a set applies to:
# a series is listed here only once the picture has been checked on that model.
model_series() {
    case $P5K_MODEL in
        iMac19,1) echo "7.3" ;;
        *)        echo "7.1 7.2 7.3" ;;
    esac
}

# System modules applied when --modules is not given. igpu is built for the iMac18,3 only. boot has not
# been run on an iMac19,1 yet; add it with --modules if the ESP needs the cleanup.
model_modules() {
    case $P5K_MODEL in
        iMac19,1) echo "5k,audio,thunderbolt" ;;
        *)        echo "boot,5k,igpu,audio,thunderbolt" ;;
    esac
}
