#!/usr/bin/env bash
# Fetch the pinned gfxstream source and apply the Windows host patches.
# Prints the prepared source directory on stdout; progress goes to stderr.
set -euo pipefail

script_dir=$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")" && pwd)
root=$(cd -- "$script_dir/.." && pwd)
commit=ea1439df5e8bd079248d2e5eabf18db4010aa32b
patches=(
    gfxstream-android-async-acquire.patch
    gfxstream-buffer-device-address-memory.patch
    gfxstream-windows-async-resize.patch
    gfxstream-hidden-present-copy.patch
    gfxstream-ray-tracing.patch
    gfxstream-decoder-fast-paths.patch
)
cache=${REDROID_GFXSTREAM_CACHE:-$root/target/release-build/gfxstream-source}

fail() {
    printf '%s\n' "$*" >&2
    exit 1
}

mkdir -p "$cache"
exec 9>"$cache/source.lock"
flock 9

patch_id=$(
    for name in "${patches[@]}"; do
        printf '%s\n' "$name"
        cat "$script_dir/patches/$name"
    done | sha256sum | cut -c1-16
)
source="$cache/gfxstream-$commit-$patch_id"
if [[ -f $source/.redroid-patched ]]; then
    printf '%s\n' "$source"
    exit 0
fi

staging=$(mktemp -d "$cache/source.XXXXXXXX")
trap 'rm -rf -- "$staging"' EXIT
printf 'Fetching gfxstream %s\n' "$commit" >&2
git -c safe.directory="$staging" -C "$staging" init -q
git -c safe.directory="$staging" -C "$staging" remote add origin https://github.com/google/gfxstream.git
git -c safe.directory="$staging" -C "$staging" fetch -q --depth 1 --no-tags origin "$commit"
git -c safe.directory="$staging" -C "$staging" checkout -q FETCH_HEAD
git -c safe.directory="$staging" -C "$staging" config core.fileMode false
actual=$(git -c safe.directory="$staging" -C "$staging" rev-parse HEAD)
[[ $actual == "$commit" ]] || fail "gfxstream checkout mismatch: $actual"

for name in "${patches[@]}"; do
    patch_file="$script_dir/patches/$name"
    git -c safe.directory="$staging" -C "$staging" apply --check "$patch_file"
    git -c safe.directory="$staging" -C "$staging" apply "$patch_file"
done
printf '%s\n' "$patch_id" >"$staging/.redroid-patched"
rm -rf -- "$staging/.git"
rm -rf -- "$source"
mv -- "$staging" "$source"
trap - EXIT
printf '%s\n' "$source"
