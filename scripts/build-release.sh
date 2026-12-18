#!/usr/bin/env bash
# One-command release build: rebuild WHPX host/guest C/C++ artifacts from the
# pinned sources in this repo, collect payload/, run tests, and build the
# distributable Windows executable into dist/.
set -euo pipefail

script_dir=$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")" && pwd)
root=$(cd -- "$script_dir/.." && pwd)
cmd_exe=/mnt/c/Windows/System32/cmd.exe
if [[ ! -x $cmd_exe ]]; then
    cmd_exe=$(command -v cmd.exe || true)
fi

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

windows_where() {
    local name=$1 output
    output=$("$cmd_exe" /d /c "where $name" 2>/dev/null | tr -d '\r' | head -n1 || true)
    [[ -n $output ]] || return 1
    wslpath -u -- "$output"
}

[[ $(uname -m) == x86_64 ]] || fail "Release build must run in x86_64 WSL2."
[[ -x $cmd_exe ]] || fail "Windows cmd.exe is not reachable from WSL."

gfxstream_source=${REDROID_GFXSTREAM_SOURCE:-}
if [[ -z $gfxstream_source ]]; then
    gfxstream_source=$(bash "$script_dir/prepare-gfxstream-source.sh")
else
    gfxstream_source=$(to_wsl_path "$gfxstream_source")
fi
gfxstream_source=$(cd -- "$gfxstream_source" && pwd)
[[ -d $gfxstream_source/host && -d $gfxstream_source/guest ]] ||
    fail "Invalid gfxstream source directory: $gfxstream_source"

host_output=$(to_wsl_path "${REDROID_GFXSTREAM_HOST_OUTPUT:-$HOME/.local/share/redroid-windows-gfxstream}")
guest_output=$(to_wsl_path "${REDROID_GFXSTREAM_RT_OUTPUT:-$HOME/.local/share/redroid-gfxstream-rt}")

printf '==> Building Windows gfxstream host DLL\n'
REDROID_GFXSTREAM_SOURCE="$gfxstream_source" \
REDROID_GFXSTREAM_HOST_OUTPUT="$host_output" \
    bash "$script_dir/build-gfxstream-rt-host.sh"

printf '==> Building Mesa gfxstream RT guest driver and probe\n'
GFXSTREAM_SOURCE="$gfxstream_source" \
REDROID_GFXSTREAM_RT_OUTPUT="$guest_output" \
    bash "$script_dir/build-gfxstream-rt-guest.sh"

printf '==> Collecting embedded runtime payload\n'
REDROID_GFXSTREAM_HOST_DIR="$host_output" \
REDROID_GFXSTREAM_GUEST_DIR="$guest_output" \
    bash "$script_dir/build-runtime-payload.sh"

cargo_exe=${REDROID_CARGO:-}
if [[ -z $cargo_exe ]]; then
    cargo_exe=$(windows_where cargo.exe) ||
        fail "Windows cargo.exe was not found in PATH."
else
    cargo_exe=$(to_wsl_path "$cargo_exe")
fi
[[ -x $cargo_exe ]] || fail "Missing Windows cargo.exe at $cargo_exe"

if [[ ${REDROID_RELEASE_SKIP_TESTS:-0} != 1 ]]; then
    printf '==> Running Rust tests\n'
    (
        cd "$root"
        "$cargo_exe" test --locked
    )
fi

printf '==> Building Windows release executable\n'
(
    cd "$root"
    "$cargo_exe" build --locked --release
)

dist_dir=${REDROID_DIST_DIR:-$root/dist}
dist_dir=$(to_wsl_path "$dist_dir")
install -d -m 0755 "$dist_dir"
install -m 0755 "$root/target/release/redroid-desktop.exe" "$dist_dir/redroid-desktop.exe"

if [[ -n ${REDROID_SIGN_PFX:-} ]]; then
    signtool=${REDROID_SIGNTOOL:-}
    if [[ -z $signtool ]]; then
        signtool=$(find '/mnt/c/Program Files (x86)/Windows Kits/10/bin' \
            -type f -name signtool.exe -path '*/x64/*' 2>/dev/null | sort -V | tail -n1 || true)
    fi
    [[ -n $signtool && -x $signtool ]] ||
        fail "找不到 Windows signtool.exe；請安裝 Windows SDK 或設定 REDROID_SIGNTOOL。"
    [[ -n ${REDROID_SIGN_PASSWORD:-} ]] ||
        fail "設定 REDROID_SIGN_PFX 時也需要 REDROID_SIGN_PASSWORD。"
    sign_pfx=$(to_wsl_path "$REDROID_SIGN_PFX")
    [[ -f $sign_pfx ]] || fail "找不到簽章憑證檔：$sign_pfx"
    sign_pfx_win=$(wslpath -w -- "$sign_pfx")
    exe_win=$(wslpath -w -- "$dist_dir/redroid-desktop.exe")
    sign_args=(sign /fd SHA256 /f "$sign_pfx_win" /p "$REDROID_SIGN_PASSWORD")
    if [[ -n ${REDROID_SIGN_TIMESTAMP_URL:-} ]]; then
        sign_args+=(/tr "$REDROID_SIGN_TIMESTAMP_URL" /td SHA256)
    fi
    printf '==> Signing Windows executable\n'
    "$signtool" "${sign_args[@]}" "$exe_win"
fi

(
    cd "$dist_dir"
    sha256sum redroid-desktop.exe >redroid-desktop.exe.sha256
)

version=$(sed -n 's/^version = "\(.*\)"/\1/p' "$root/Cargo.toml" | head -n1)
[[ -n $version ]] || fail "無法從 Cargo.toml 讀取版本。"
archive="reDroid-Desktop-$version-windows-x64.zip"
python3 - "$dist_dir" "$archive" <<'PY'
import pathlib
import sys
import zipfile

dist = pathlib.Path(sys.argv[1])
archive = dist / sys.argv[2]
with zipfile.ZipFile(archive, "w", compression=zipfile.ZIP_DEFLATED) as output:
    for name in ("redroid-desktop.exe", "redroid-desktop.exe.sha256"):
        output.write(dist / name, arcname=name)
PY

if [[ -n ${REDROID_WHPX_SIDECAR_DIR:-} ]]; then
    printf '==> Packaging WHPX sidecar bundle and manifest\n'
    sidecar_output=${REDROID_WHPX_SIDECAR_OUTPUT:-$dist_dir/sidecars}
    bash "$script_dir/package-whpx-sidecars.sh" \
        "$REDROID_WHPX_SIDECAR_DIR" "$sidecar_output"
fi

printf 'Release executable: %s\n' "$dist_dir/redroid-desktop.exe"
printf 'Release archive: %s\n' "$dist_dir/$archive"
printf 'SHA-256: '
cut -d' ' -f1 "$dist_dir/redroid-desktop.exe.sha256"
