#!/usr/bin/env bash
# Build gfxstream_backend.dll for Windows from the pinned patched gfxstream source.
# Run inside WSL2 with Visual Studio C++ Build Tools and Windows CMake available.
set -euo pipefail

script_dir=$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")" && pwd)
root=$(cd -- "$script_dir/.." && pwd)
llvm_version=20261202
llvm_dir_name="llvm-mingw-$llvm_version-ucrt-x86_64"
llvm_zip_sha256=89853ceeae5863c9e69b13576d0da910b586aff5b250a3a4c2951cd71b497158
llvm_zip_url="https://github.com/mstorsjo/llvm-mingw/releases/download/$llvm_version/$llvm_dir_name.zip"
ninja_version=1.13.2
ninja_zip_sha256=07fc8261b42b20e71d1720b39068c2e14ffcee6396b76fb7a795fb460b78dc65
ninja_zip_url="https://github.com/ninja-build/ninja/releases/download/v$ninja_version/ninja-win.zip"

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

download_verified() {
    local url=$1 destination=$2 checksum=$3
    if [[ -f $destination ]]; then
        if printf '%s  %s\n' "$checksum" "$destination" | sha256sum --check --status; then
            return
        fi
        rm -f -- "$destination"
    fi
    mkdir -p -- "$(dirname -- "$destination")"
    printf 'Downloading %s\n' "${url##*/}" >&2
    curl --fail --location --silent --show-error --retry 3 --connect-timeout 15 \
        --output "$destination.part" "$url"
    if ! printf '%s  %s\n' "$checksum" "$destination.part" | sha256sum --check --status; then
        rm -f -- "$destination.part"
        fail "Checksum verification failed for $url"
    fi
    mv -- "$destination.part" "$destination"
}

cmd_exe=/mnt/c/Windows/System32/cmd.exe
if [[ ! -x $cmd_exe ]]; then
    cmd_exe=$(command -v cmd.exe || true)
fi
[[ -x $cmd_exe ]] || fail "Windows cmd.exe is not reachable from WSL."
[[ $(uname -m) == x86_64 ]] || fail "Windows host build from WSL requires x86_64 WSL2."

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

if [[ -n ${REDROID_GFXSTREAM_HOST_CACHE:-} ]]; then
    cache=$(to_wsl_path "$REDROID_GFXSTREAM_HOST_CACHE")
elif local_app_data=$(windows_local_appdata); then
    cache="$local_app_data/reDroid-Desktop/build/gfxstream-host"
else
    cache="$root/target/release-build/gfxstream-host"
fi

mkdir -p "$cache"

if [[ -n ${REDROID_GFXSTREAM_SOURCE:-} ]]; then
    source=$(to_wsl_path "$REDROID_GFXSTREAM_SOURCE")
else
    source=$(bash "$script_dir/prepare-gfxstream-source.sh")
fi
source=$(cd -- "$source" && pwd)
[[ -f $source/.redroid-patched || -f $source/host/vulkan/vk_decoder.cpp ]] ||
    fail "gfxstream source is not prepared: $source"

if [[ -n ${REDROID_LLVM_MINGW_DIR:-} ]]; then
    llvm_dir=$(to_wsl_path "$REDROID_LLVM_MINGW_DIR")
else
    llvm_dir="$cache/$llvm_dir_name"
    if [[ ! -x $llvm_dir/bin/clang-cl.exe ]]; then
        command -v unzip >/dev/null || fail "unzip is required to extract llvm-mingw."
        llvm_zip="$cache/llvm-mingw-$llvm_version.zip"
        download_verified "$llvm_zip_url" "$llvm_zip" "$llvm_zip_sha256"
        staging=$(mktemp -d "$cache/llvm.XXXXXXXX")
        trap 'rm -rf -- "$staging"' EXIT
        unzip -q "$llvm_zip" -d "$staging"
        [[ -x $staging/$llvm_dir_name/bin/clang.exe ]] ||
            fail "llvm-mingw archive did not contain $llvm_dir_name/bin/clang.exe"
        clang_bin=$(
            find "$staging/$llvm_dir_name/bin" -maxdepth 1 -type f \
                -regextype posix-extended -regex '.*/clang-[0-9]+\.exe' |
                sort -V | tail -n1
        )
        [[ -n $clang_bin ]] || fail "llvm-mingw archive did not contain a versioned clang binary."
        cp -- "$clang_bin" "$staging/$llvm_dir_name/bin/clang-cl.exe"
        rm -rf -- "$llvm_dir"
        mv -- "$staging/$llvm_dir_name" "$llvm_dir"
        rm -rf -- "$staging"
        trap - EXIT
    fi
fi
llvm_bin="$llvm_dir/bin"
[[ -x $llvm_bin/clang-cl.exe ]] || fail "Missing clang-cl.exe in $llvm_bin"

if [[ -n ${REDROID_NINJA_EXE:-} ]]; then
    ninja_exe=$(to_wsl_path "$REDROID_NINJA_EXE")
else
    ninja_dir="$cache/ninja-v$ninja_version"
    ninja_exe="$ninja_dir/ninja.exe"
    if [[ ! -x $ninja_exe ]]; then
        command -v unzip >/dev/null || fail "unzip is required to extract ninja."
        ninja_zip="$cache/ninja-win-$ninja_version.zip"
        download_verified "$ninja_zip_url" "$ninja_zip" "$ninja_zip_sha256"
        staging=$(mktemp -d "$cache/ninja.XXXXXXXX")
        trap 'rm -rf -- "$staging"' EXIT
        unzip -q "$ninja_zip" -d "$staging"
        [[ -f $staging/ninja.exe ]] || fail "ninja archive did not contain ninja.exe"
        install -d -m 0755 "$ninja_dir"
        install -m 0755 "$staging/ninja.exe" "$ninja_exe"
        rm -rf -- "$staging"
        trap - EXIT
    fi
fi
[[ -x $ninja_exe ]] || fail "Missing ninja.exe at $ninja_exe"

if [[ -n ${REDROID_CMAKE:-} ]]; then
    cmake_exe=$(to_wsl_path "$REDROID_CMAKE")
else
    cmake_exe=$(windows_where cmake.exe) ||
        fail "Windows cmake.exe was not found in PATH."
fi
[[ -x $cmake_exe ]] || fail "Missing Windows cmake.exe at $cmake_exe"

vswhere='/mnt/c/Program Files (x86)/Microsoft Visual Studio/Installer/vswhere.exe'
[[ -x $vswhere ]] || fail "Visual Studio Installer vswhere.exe was not found."
vs_install=$(
    "$vswhere" -latest -products '*' \
        -requires Microsoft.VisualStudio.Component.VC.Tools.x86.x64 \
        -property installationPath | tr -d '\r' | head -n1
)
[[ -n $vs_install ]] || fail "Visual Studio C++ Build Tools were not found."
vs_wsl=$(wslpath -u -- "$vs_install")
vcvars="$vs_wsl/VC/Auxiliary/Build/vcvars64.bat"
[[ -f $vcvars ]] || fail "vcvars64.bat was not found at $vcvars"

source_win=$(wslpath -w -- "$source")
cmake_win=$(wslpath -w -- "$cmake_exe")
vcvars_win=$(wslpath -w -- "$vcvars")
llvm_bin_win=$(wslpath -w -- "$llvm_bin")
ninja_dir_win=$(wslpath -w -- "$(dirname -- "$ninja_exe")")
build="$cache/build-$(basename -- "$source")"
mkdir -p "$build"
build_win=$(wslpath -w -- "$build")
jobs=${REDROID_GFXSTREAM_HOST_JOBS:-$(nproc)}

cmd_file="$cache/build-gfxstream.cmd"
{
    printf '@echo off\r\n'
    printf 'setlocal\r\n'
    printf 'call "%%~1" >nul\r\n'
    printf 'if errorlevel 1 exit /b 1\r\n'
    printf 'set "PATH=%%~2;%%~3;%%PATH%%"\r\n'
    printf 'set "CC=clang-cl.exe"\r\n'
    printf 'set "CXX=clang-cl.exe"\r\n'
    printf '"%%~4" -S "%%~5" -B "%%~6" -G Ninja -DCMAKE_BUILD_TYPE=Release ^\r\n'
    printf '  -DCMAKE_C_COMPILER=clang-cl.exe -DCMAKE_CXX_COMPILER=clang-cl.exe ^\r\n'
    printf '  -DCMAKE_C_COMPILER_TARGET=x86_64-pc-windows-msvc ^\r\n'
    printf '  -DCMAKE_CXX_COMPILER_TARGET=x86_64-pc-windows-msvc -DBUILD_STANDALONE=ON\r\n'
    printf 'if errorlevel 1 exit /b 1\r\n'
    printf 'ninja -C "%%~6" -j %s gfxstream_backend\r\n' "$jobs"
    printf 'exit /b %%errorlevel%%\r\n'
} >"$cmd_file"

"$cmd_exe" /d /c "$(wslpath -w -- "$cmd_file")" \
    "$vcvars_win" "$llvm_bin_win" "$ninja_dir_win" \
    "$cmake_win" "$source_win" "$build_win"

dll="$build/gfxstream_backend.dll"
[[ -f $dll ]] || fail "Host build did not produce $dll"
output=${REDROID_GFXSTREAM_HOST_OUTPUT:-${XDG_DATA_HOME:-$HOME/.local/share}/redroid-windows-gfxstream}
output=$(to_wsl_path "$output")
install -d -m 0755 "$output"
install -m 0644 "$dll" "$output/gfxstream_backend.dll"
printf 'Windows gfxstream host DLL is ready at %s\n' "$output/gfxstream_backend.dll"
