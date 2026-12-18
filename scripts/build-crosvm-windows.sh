#!/usr/bin/env bash
# Build Windows crosvm (WHPX + gfxstream display) from the pinned source and
# repo patches. Run inside x86_64 WSL2 with Windows Rust/cargo.exe available.
set -euo pipefail

script_dir=$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")" && pwd)
root=$(cd -- "$script_dir/.." && pwd)

crosvm_commit=9596d8cb7e254e9b1925679a473fc914825bebbd
minijail_commit=7845d89927a82dbdcdee6276837cd0978f69ba19
crosvm_archive_url="https://chromium.googlesource.com/crosvm/crosvm/+archive/$crosvm_commit.tar.gz"
minijail_archive_url="https://chromium.googlesource.com/chromiumos/platform/minijail/+archive/$minijail_commit.tar.gz"
profile=${REDROID_CROSVM_PROFILE:-lto}
features=${REDROID_CROSVM_FEATURES:-balloon,gpu,gfxstream,gfxstream_display,whpx,net,slirp,qcow}
cache=${REDROID_CROSVM_CACHE:-$root/target/release-build/crosvm-source}
output=${REDROID_CROSVM_OUTPUT:-${XDG_DATA_HOME:-$HOME/.local/share}/redroid-crosvm-windows}

fail() {
    printf '%s\n' "$*" >&2
    exit 1
}

to_wsl_path() {
    local path=$1
    if [[ $path =~ ^[A-Za-z]:[\\/] ]]; then
        wslpath -u -- "$path"
    else
        printf '%s\n' "$path"
    fi
}

cmd_exe=/mnt/c/Windows/System32/cmd.exe
if [[ ! -x $cmd_exe ]]; then
    cmd_exe=$(command -v cmd.exe || true)
fi
[[ -x $cmd_exe ]] || fail "Windows cmd.exe is not reachable from WSL."
[[ $(uname -m) == x86_64 ]] || fail "Windows crosvm build from WSL requires x86_64 WSL2."

windows_where() {
    local name=$1 output
    output=$("$cmd_exe" /d /c "where $name" 2>/dev/null | tr -d '\r' | head -n1 || true)
    [[ -n $output ]] || return 1
    wslpath -u -- "$output"
}

windows_local_appdata() {
    local output
    output=$("$cmd_exe" /d /c "echo %LOCALAPPDATA%" 2>/dev/null | tr -d '\r' | head -n1 || true)
    [[ -n $output ]] || return 1
    wslpath -u -- "$output"
}

cargo_exe=${REDROID_CARGO:-}
if [[ -z $cargo_exe ]]; then
    cargo_exe=$(windows_where cargo.exe) ||
        fail "Windows cargo.exe was not found in PATH."
else
    cargo_exe=$(to_wsl_path "$cargo_exe")
fi
[[ -x $cargo_exe ]] || fail "Missing Windows cargo.exe at $cargo_exe"

if [[ -n ${REDROID_GFXSTREAM_IMPORT_DIR:-} ]]; then
    import_dir=$(to_wsl_path "$REDROID_GFXSTREAM_IMPORT_DIR")
elif [[ -n ${GFXSTREAM_PATH:-} ]]; then
    import_dir=$(to_wsl_path "$GFXSTREAM_PATH")
else
    import_dir=
    search_bases=()
    if local_app_data=$(windows_local_appdata); then
        search_bases+=("$local_app_data/reDroid-Desktop/build/gfxstream-host")
    fi
    search_bases+=("$root/target/release-build/gfxstream-host")
    for base in "${search_bases[@]}"; do
        [[ -d $base ]] || continue
        candidate=$(
            find "$base" -maxdepth 3 -type f -path '*/host/gfxstream_backend.lib' -printf '%T@ %h\n' 2>/dev/null |
                sort -nr | head -n1 | cut -d' ' -f2-
        )
        if [[ -n $candidate ]]; then
            import_dir=$candidate
            break
        fi
    done
fi
[[ -n $import_dir && -f $import_dir/gfxstream_backend.lib ]] ||
    fail "找不到 gfxstream_backend.lib；請先建置 gfxstream host DLL，或設定 REDROID_GFXSTREAM_IMPORT_DIR。"

mkdir -p "$cache" "$output"
exec 9>"$cache/build.lock"
flock 9

patch_hash=$(
    for patch_file in "$script_dir"/patches/crosvm-windows-*.patch; do
        cat "$patch_file"
    done | sha256sum | cut -c1-16
)
source="$cache/crosvm-$crosvm_commit-$patch_hash"
if [[ ! -f $source/.redroid-patched ]]; then
    staging=$(mktemp -d "$cache/source.XXXXXXXX")
    trap 'rm -rf -- "$staging"' EXIT
    printf 'Fetching crosvm %s\n' "$crosvm_commit" >&2
    curl -fsSL --retry 3 --connect-timeout 15 "$crosvm_archive_url" |
        tar -xzf - -C "$staging"
    mkdir -p "$staging/third_party/minijail"
    printf 'Fetching minijail %s\n' "$minijail_commit" >&2
    curl -fsSL --retry 3 --connect-timeout 15 "$minijail_archive_url" |
        tar -xzf - -C "$staging/third_party/minijail"
    for patch_file in "$script_dir"/patches/crosvm-windows-*.patch; do
        printf 'Applying %s\n' "$(basename -- "$patch_file")" >&2
        patch --batch --forward -p1 -d "$staging" <"$patch_file"
    done
    touch "$staging/.redroid-patched"
    rm -rf -- "$source"
    mv -- "$staging" "$source"
    trap - EXIT
fi

source_win=$(wslpath -w -- "$source")
import_dir_win=$(wslpath -w -- "$import_dir")
cargo_win=$(wslpath -w -- "$cargo_exe")
case $profile in
    release) profile_arg="--release" ;;
    lto) profile_arg="--profile lto" ;;
    *) fail "Unsupported REDROID_CROSVM_PROFILE=$profile (expected release or lto)" ;;
esac

cmd_file="$cache/build-crosvm-$profile.cmd"
{
    printf '@echo off\r\n'
    printf 'setlocal\r\n'
    printf 'set "GFXSTREAM_PATH=%%~1"\r\n'
    printf 'cd /d "%%~2"\r\n'
    printf 'if errorlevel 1 exit /b 1\r\n'
    printf '"%%~3" build %s --locked --no-default-features --features %s\r\n' \
        "$profile_arg" "$features"
    printf 'exit /b %%errorlevel%%\r\n'
} >"$cmd_file"

"$cmd_exe" /d /c "$(wslpath -w -- "$cmd_file")" \
    "$import_dir_win" "$source_win" "$cargo_win"

bin="$source/target/$profile/crosvm.exe"
[[ -f $bin ]] || fail "crosvm build did not produce $bin"
install -m 0755 "$bin" "$output/crosvm.exe"
printf 'Windows crosvm (%s) is ready at %s/crosvm.exe\n' "$profile" "$output"
printf 'SHA-256: '
sha256sum "$output/crosvm.exe" | cut -d' ' -f1
