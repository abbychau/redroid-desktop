#!/usr/bin/env bash
# Install the RT-enabled gfxstream Vulkan guest driver into a WHPX guest.
# Run inside the Debian guest with root privileges.
set -euo pipefail

if (( $# != 2 )); then
    printf 'Usage: sudo %s <vulkan.ranchu.so> <guest-gfxstream-vendor-directory>\n' "$0" >&2
    exit 2
fi

driver=$1
vendor=$2
target="$vendor/hal-compat/vulkan.ranchu.so"

if [[ ! -f $driver ]]; then
    printf 'Driver file not found: %s\n' "$driver" >&2
    exit 1
fi
if [[ ! -d $vendor ]]; then
    printf 'Guest gfxstream vendor directory not found: %s\n' "$vendor" >&2
    exit 1
fi

install -d -m 0755 "$vendor/hal-compat"
if [[ -f $target && ! -e $target.orig ]]; then
    cp -a -- "$target" "$target.orig"
fi
install -m 0644 -- "$driver" "$target"
printf 'Installed %s\n' "$target"
printf 'Restart the reDroid container or reboot the WHPX guest to load the new driver.\n'
