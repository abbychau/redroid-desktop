#!/usr/bin/env bash
# Collect prebuilt WHPX runtime artifacts into payload/ so build.rs can embed them.
# Run this inside WSL2 after building the Windows gfxstream host DLL and the
# RT-enabled gfxstream guest driver. Large VM images (crosvm, kernel, initrd,
# raw disk) are intentionally not embedded.
set -euo pipefail

script_dir=$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")" && pwd)
root=$(cd -- "$script_dir/.." && pwd)
dest=${REDROID_PAYLOAD_OUT:-$root/payload}

host_dir=${REDROID_GFXSTREAM_HOST_DIR:-}
guest_dir=${REDROID_GFXSTREAM_GUEST_DIR:-$HOME/.local/share/redroid-gfxstream-rt}

fail() {
    printf '%s\n' "$*" >&2
    exit 1
}

to_wsl_path() {
    local path=$1
    if [[ $path =~ ^[A-Za-z]:[\\/] ]] && command -v wslpath >/dev/null 2>&1; then
        wslpath -u -- "$path"
    else
        printf '%s\n' "$path"
    fi
}

if [[ -z $host_dir ]]; then
    fail "Set REDROID_GFXSTREAM_HOST_DIR to the directory containing gfxstream_backend.dll."
fi
host_dir=$(to_wsl_path "$host_dir")
guest_dir=$(to_wsl_path "$guest_dir")

[[ -f $host_dir/gfxstream_backend.dll ]] ||
    fail "Missing $host_dir/gfxstream_backend.dll. Build the Windows gfxstream backend first."
for file in vulkan.ranchu.so gfxstream-rt-probe; do
    [[ -f $guest_dir/$file ]] ||
        fail "Missing $guest_dir/$file. Build it with scripts/build-gfxstream-rt-guest.sh."
done

if [[ $dest != /* ]]; then
    dest="$root/$dest"
fi
case $dest in
    /|"$root"|"$root/"*) ;;
    *) fail "Refusing to replace unsafe payload output directory: $dest" ;;
esac

staging="$root/.payload.tmp.$$"
trap 'rm -rf -- "$staging"' EXIT
rm -rf -- "$staging"
install -d -m 0755 "$staging/host" "$staging/guest"

install -m 0644 "$host_dir/gfxstream_backend.dll" "$staging/host/"
for file in libslirp-0.dll r8Brain.dll ucrtbased.dll vcruntime140d.dll; do
    if [[ -f $host_dir/$file ]]; then
        install -m 0644 "$host_dir/$file" "$staging/host/"
    fi
done

install -m 0644 "$guest_dir/vulkan.ranchu.so" "$staging/guest/"
install -m 0755 "$guest_dir/gfxstream-rt-probe" "$staging/guest/"

rm -rf -- "$dest"
mv -- "$staging" "$dest"
trap - EXIT
printf 'Runtime payload artifacts collected at %s\n' "$dest"
du -sh -- "$dest"
