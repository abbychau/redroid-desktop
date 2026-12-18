#!/usr/bin/env bash
set -euo pipefail

container=${1:-redroid}
interface=${2:-}
if [[ -z $interface ]]; then
    for candidate in /sys/class/net/*; do
        if [[ $(basename -- "$(readlink -f -- "$candidate/device/driver" 2>/dev/null || true)") == virtio_net ]]; then
            interface=${candidate##*/}
            break
        fi
    done
fi
if [[ -z $interface ]]; then
    printf '%s\n' 'No VirtIO network interface found.' >&2
    exit 1
fi

# The crosvm loopback forwarding patch routes both SSH and ADB to this address.
ip link set "$interface" up
ip addr replace 10.0.2.15/24 dev "$interface"
ip route replace default via 10.0.2.2 dev "$interface"
if command -v resolvectl >/dev/null; then
    resolvectl dns "$interface" 10.0.2.3
    resolvectl domain "$interface" '~.'
fi

# reDroid normally runs on Docker's default bridge inside this VM.
address=$(docker inspect --format '{{(index .NetworkSettings.Networks "bridge").IPAddress}}' "$container")
if [[ -z $address ]]; then
    printf '%s\n' "Container '$container' has no address on Docker's bridge." >&2
    exit 1
fi
exec socat TCP-LISTEN:5555,bind=10.0.2.15,reuseaddr,fork "TCP:$address:5555"
