#!/usr/bin/env bash
# Build the RT-enabled Mesa gfxstream guest Vulkan driver (libvulkan_gfxstream.so)
# for the Windows/WHPX Android guest. Run inside WSL2 as a regular x86-64 user.
set -euo pipefail

script_dir=$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")" && pwd)
gfxstream=${GFXSTREAM_SOURCE:-}
if [[ -z $gfxstream ]]; then
    printf 'Usage: GFXSTREAM_SOURCE=/path/to/gfxstream %s\n' "$0" >&2
    exit 2
fi
gfxstream=$(cd -- "$gfxstream" && pwd)
for required in \
    guest/renderControl_enc/GfxStreamRenderControl.h \
    guest/gralloc_cb/include/gralloc_cb_bp.h \
    guest/qemupipe/include/qemu_pipe_bp.h \
    guest/android-emu/aemu/base/Process.cpp \
    guest/OpenglCodecCommon/ChecksumCalculator.cpp; do
    if [[ ! -f $gfxstream/$required ]]; then
        printf 'Missing %s in GFXSTREAM_SOURCE=%s\n' "$required" "$gfxstream" >&2
        exit 1
    fi
done

if [[ $(uname -m) != x86_64 ]]; then
    printf 'This guest driver build targets x86-64 Android on WSL2.\n' >&2
    exit 1
fi

mesa=26.3.0
meson_version=1.9.2
drm=2.4.125
ndk=android-ndk-r27c
gpu_cache=${REDROID_WSL_GPU_CACHE:-$HOME/.cache/redroid-wsl-gpu}
dozen_cache=${REDROID_WSL_DOZEN_CACHE:-$HOME/.cache/redroid-wsl-dozen}
cache=${REDROID_GFXSTREAM_RT_CACHE:-$HOME/.cache/redroid-wsl-gfxstream-rt}
output=${REDROID_GFXSTREAM_RT_OUTPUT:-$HOME/.local/share/redroid-gfxstream-rt}
patch_files=(
    "$script_dir/patches/mesa-gfxstream-ray-tracing.patch"
    "$script_dir/patches/mesa-gfxstream-descriptor-fast-paths.patch"
)

mkdir -p "$gpu_cache" "$dozen_cache" "$cache" "$(dirname -- "$output")"
exec 9>"$cache/build.lock"
flock 9

download() {
    local url=$1 checksum=$2 tool=$3 file=${1##*/}
    if [[ ! -f $file ]]; then
        curl -fsSL --retry 3 "$url" -o "$file.part"
        printf '%s  %s\n' "$checksum" "$file.part" | "$tool" --check
        mv -- "$file.part" "$file"
    fi
    printf '%s  %s\n' "$checksum" "$file" | "$tool" --check
}

cd "$dozen_cache"
download "https://archive.mesa3d.org/mesa-$mesa.tar.xz" \
    91d729aa68bb89e4ec857841300bbe922bcb3e52b1f97566ca83930d3b28343a sha256sum
download "https://github.com/mesonbuild/meson/releases/download/$meson_version/meson-$meson_version.tar.gz" \
    3499b59bb23982496e01e57b4103ac2f826f9c3a3f59e507a0a832487fe55e3d sha256sum
if [[ ! -f meson-$meson_version/meson.py ]]; then
    tar -xf "meson-$meson_version.tar.gz"
fi

cd "$gpu_cache"
download "https://dl.google.com/android/repository/$ndk-linux.zip" \
    090e8083a715fdb1a3e402d0763c388abb03fb4e sha1sum
download "https://dri.freedesktop.org/libdrm/libdrm-$drm.tar.xz" \
    d4bae92797a50f81a93524762e0410a49cd84cfa0f997795bc0172ac8fb1d96a sha256sum
tools="$gpu_cache/$ndk/toolchains/llvm/prebuilt/linux-x86_64/bin"
if [[ ! -x $tools/x86_64-linux-android35-clang ]]; then
    unzip -q -o "$ndk-linux.zip"
fi
if [[ ! -f libdrm-$drm/meson.build ]]; then
    tar -xf "libdrm-$drm.tar.xz"
fi

meson=(python3 "$dozen_cache/meson-$meson_version/meson.py")
prefix="$gpu_cache/ndk-deps"
ndk_cross="$gpu_cache/android-x86_64.ini"
mkdir -p "$prefix/lib/pkgconfig"
cat >"$ndk_cross" <<EOF
[binaries]
c = '$tools/x86_64-linux-android35-clang'
cpp = ['$tools/x86_64-linux-android35-clang++', '-static-libstdc++']
ar = '$tools/llvm-ar'
strip = '$tools/llvm-strip'
pkg-config = ['env', 'PKG_CONFIG_PATH=', 'PKG_CONFIG_LIBDIR=$prefix/lib/pkgconfig', '/usr/bin/pkg-config']
[host_machine]
system = 'android'
cpu_family = 'x86_64'
cpu = 'x86_64'
endian = 'little'
[properties]
needs_exe_wrapper = true
EOF
if [[ ! -f $prefix/lib/libdrm.a ]]; then
    if [[ ! -f libdrm-build/build.ninja ]]; then
        "${meson[@]}" setup libdrm-build "libdrm-$drm" --cross-file "$ndk_cross" \
            --prefix "$prefix" --libdir lib --default-library static --buildtype release \
            --auto-features disabled -Dtests=false -Dman-pages=disabled
    fi
    ninja -C libdrm-build install
fi

patch_id=$(
    for patch_file in "${patch_files[@]}"; do
        cat "$patch_file"
    done | sha256sum | cut -c1-16
)
source="$cache/mesa-$mesa-rt-$patch_id"
build="$cache/build-$source"
if [[ ! -f $source/.patched ]]; then
    mkdir -p "$source"
    tar -xf "$dozen_cache/mesa-$mesa.tar.xz" --strip-components 1 -C "$source"
    for patch_file in "${patch_files[@]}"; do
        patch --batch --forward -p1 -d "$source" <"$patch_file"
    done
    touch "$source/.patched"
fi

deps="$cache/deps"
rm -rf "$deps"
mkdir -p "$deps/include/cros_gralloc" "$deps/include/android-base" \
    "$deps/include/cutils" "$deps/lib/pkgconfig" "$deps/rcenc"
curl -fsSL --retry 3 \
    'https://android.googlesource.com/platform/external/minigbm/+/refs/heads/main/cros_gralloc/cros_gralloc_handle.h?format=TEXT' |
    base64 -d >"$deps/include/cros_gralloc/cros_gralloc_handle.h"
cp "$gfxstream/guest/gralloc_cb/include/gralloc_cb_bp.h" "$deps/include/"
cp "$gfxstream/guest/qemupipe/include/qemu_pipe_bp.h" "$deps/include/"
python3 - "$deps/include/qemu_pipe_bp.h" <<'PY'
import pathlib, sys
p = pathlib.Path(sys.argv[1])
t = p.read_text()
needle = '#ifdef __cplusplus\n}  // extern "C"\n#endif'
if needle in t:
    t = t.replace(needle, 'int qemu_pipe_valid(QEMU_PIPE_HANDLE pipe);\n\n' + needle, 1)
else:
    t += '\nint qemu_pipe_valid(QEMU_PIPE_HANDLE pipe);\n'
p.write_text(t)
PY
printf 'typedef int QEMU_PIPE_HANDLE;\n' >"$deps/include/qemu_pipe_types_bp.h"
cat >"$deps/include/android-base/properties.h" <<'EOF'
#pragma once
#include <string>
#include <sys/system_properties.h>
namespace android::base {
inline std::string GetProperty(const std::string& key, const std::string& default_value) {
    char value[PROP_VALUE_MAX] = {};
    int len = __system_property_get(key.c_str(), value);
    return len > 0 ? std::string(value, len) : default_value;
}
}  // namespace android::base
EOF
cat >"$deps/include/cutils/properties.h" <<'EOF'
#pragma once
#include <string.h>
#include <sys/system_properties.h>
#ifndef PROPERTY_VALUE_MAX
#define PROPERTY_VALUE_MAX 92
#endif
static inline int property_get(const char* key, char* value, const char* default_value) {
    int len = __system_property_get(key, value);
    if (len > 0) return len;
    if (default_value) {
        size_t d = strlen(default_value);
        if (d >= PROPERTY_VALUE_MAX) d = PROPERTY_VALUE_MAX - 1;
        memcpy(value, default_value, d);
        value[d] = '\0';
        return (int)d;
    }
    if (value) value[0] = '\0';
    return 0;
}
EOF
cat >"$deps/include/cutils/log.h" <<'EOF'
#pragma once
#include <android/log.h>
EOF
cat >"$deps/include/android-base/file.h" <<'EOF'
#pragma once
#include <string>
namespace android::base {
inline bool ReadFileToString(const std::string& path, std::string* content) {
    (void)path; (void)content; return false;
}
}  // namespace android::base
EOF
cat >"$deps/include/android_window_extra.h" <<'EOF'
#pragma once
#include <android/native_window.h>
#include <stdint.h>
#ifdef __cplusplus
extern "C" {
#endif
struct ANativeWindowBuffer;
int ANativeWindow_setUsage(ANativeWindow* window, uint64_t usage);
int ANativeWindow_queueBuffer(ANativeWindow* window, struct ANativeWindowBuffer* buffer, int fence);
int ANativeWindow_dequeueBuffer(ANativeWindow* window, struct ANativeWindowBuffer** buffer, int* fence);
int ANativeWindow_cancelBuffer(ANativeWindow* window, struct ANativeWindowBuffer* buffer, int fence);
#ifdef __cplusplus
}
#endif
EOF
cat >"$deps/stubs.c" <<'EOF'
#include <stddef.h>
#include <stdint.h>
#include <qemu_pipe_types_bp.h>
QEMU_PIPE_HANDLE qemu_pipe_open_ns(const char* ns, const char* pipeName, int flags) { (void)ns; (void)pipeName; (void)flags; return -1; }
QEMU_PIPE_HANDLE qemu_pipe_open(const char* pipeName) { (void)pipeName; return -1; }
void qemu_pipe_close(QEMU_PIPE_HANDLE pipe) { (void)pipe; }
int qemu_pipe_read_fully(QEMU_PIPE_HANDLE pipe, void* buffer, int size) { (void)pipe; (void)buffer; (void)size; return -1; }
int qemu_pipe_write_fully(QEMU_PIPE_HANDLE pipe, const void* buffer, int size) { (void)pipe; (void)buffer; (void)size; return -1; }
int qemu_pipe_read(QEMU_PIPE_HANDLE pipe, void* buffer, int size) { (void)pipe; (void)buffer; (void)size; return -1; }
int qemu_pipe_write(QEMU_PIPE_HANDLE pipe, const void* buffer, int size) { (void)pipe; (void)buffer; (void)size; return -1; }
int qemu_pipe_try_again(int ret) { (void)ret; return 0; }
void qemu_pipe_print_error(QEMU_PIPE_HANDLE pipe) { (void)pipe; }
int qemu_pipe_valid(QEMU_PIPE_HANDLE pipe) { return pipe >= 0; }
EOF
"$tools/x86_64-linux-android35-clang" -I"$deps/include" -c "$deps/stubs.c" -o "$deps/stubs.o"

cat >"$deps/rcenc/logging_stub.cpp" <<'EOF'
#include "gfxstream/common/logging.h"
#include <cstdarg>
#include <cstdio>
#include <string>
namespace gfxstream { namespace host {
namespace impl {
void GfxstreamLog(LogLevel type, const char* file, int line, const char* function, const char* format, ...) {
    (void)type; (void)file; (void)line; (void)function;
    va_list ap; va_start(ap, format); vfprintf(stderr, format, ap); va_end(ap);
}
}
std::string GetDefaultFormattedLog(LogLevel, const char*, int, const char*, const char* message) { return message ? message : ""; }
void SetGfxstreamLogCallback(GfxstreamLogCallback) {}
void SetGfxstreamLogLevel(LogLevel) {}
LogLevel GetGfxstreamLogLevel() { return LogLevel::kInfo; }
}}
EOF
cat >"$deps/rcenc/tracing_stub.cpp" <<'EOF'
#include "aemu/base/Tracing.h"
namespace gfxstream { namespace guest {
bool isTracingEnabled() { return false; }
void ScopedTraceGuest::beginTraceImpl(const char*) {}
void ScopedTraceGuest::endTraceImpl(const char*) {}
}}
EOF
cat >"$deps/rcenc/glutils_pixelbitsize.cpp" <<'EOF'
#include <GLES2/gl2.h>
#include <GLES2/gl2ext.h>
#ifndef GL_RGBA16F
#define GL_RGBA16F 0x881A
#endif
#ifndef GL_UNSIGNED_INT_2_10_10_10_REV
#define GL_UNSIGNED_INT_2_10_10_10_REV 0x8368
#endif
#ifndef GL_RGB565_OES
#define GL_RGB565_OES 0x8D62
#endif
#ifndef GL_RGB5_A1_OES
#define GL_RGB5_A1_OES 0x8057
#endif
#ifndef GL_RGBA4_OES
#define GL_RGBA4_OES 0x8056
#endif
#ifndef GL_UNSIGNED_INT_24_8_OES
#define GL_UNSIGNED_INT_24_8_OES 0x84FA
#endif
#ifndef GL_DEPTH24_STENCIL8_OES
#define GL_DEPTH24_STENCIL8_OES 0x88F0
#endif
#ifndef GL_DEPTH_STENCIL_OES
#define GL_DEPTH_STENCIL_OES 0x84F9
#endif
extern "C" int glUtilsPixelBitSize(GLenum format, GLenum type) {
    int components = 0;
    int componentsize = 0;
    int pixelsize = 0;
    switch (type) {
        case GL_BYTE:
        case GL_UNSIGNED_BYTE: componentsize = 8; break;
        case GL_SHORT:
        case GL_HALF_FLOAT_OES:
        case GL_UNSIGNED_SHORT: componentsize = 16; break;
        case GL_INT:
        case GL_UNSIGNED_INT:
        case GL_FLOAT:
        case GL_FIXED: componentsize = 32; break;
        case GL_UNSIGNED_SHORT_5_6_5:
        case GL_UNSIGNED_SHORT_4_4_4_4:
        case GL_UNSIGNED_SHORT_5_5_5_1:
        case GL_RGB565_OES:
        case GL_RGB5_A1_OES:
        case GL_RGBA4_OES: pixelsize = 16; break;
        case GL_UNSIGNED_INT_2_10_10_10_REV:
        case GL_UNSIGNED_INT_24_8_OES: pixelsize = 32; break;
        default: componentsize = 0;
    }
    if (pixelsize == 0) {
        switch (format) {
            case GL_ALPHA:
            case GL_LUMINANCE:
            case GL_DEPTH_COMPONENT:
            case GL_DEPTH_STENCIL_OES: components = 1; break;
            case GL_LUMINANCE_ALPHA: components = 2; break;
            case GL_RGB: components = 3; break;
            case GL_RGBA:
            case GL_BGRA_EXT: components = 4; break;
            case GL_RGBA16F: pixelsize = 64; break;
            default: components = 0;
        }
        if (pixelsize == 0) pixelsize = components * componentsize;
    }
    return pixelsize;
}
EOF

rc_includes=(
    "-I$gfxstream/guest/renderControl_enc"
    "-I$gfxstream/guest/OpenglCodecCommon"
    "-I$gfxstream/guest/OpenglCodecCommon/include"
    "-I$gfxstream/guest/android-emu"
    "-I$gfxstream/guest/include"
    "-I$gfxstream/common/logging/include"
    "-I$source/src/gfxstream/guest/connection-manager"
    "-I$source/src/gfxstream/guest/iostream/include"
    "-I$source/src/gfxstream/aemu/include"
    "-I$source/src/gfxstream/guest/platform/include"
    "-I$source/src/gfxstream/guest/GoldfishAddressSpace/include"
    "-I$source/src/gfxstream/guest/vulkan_enc"
    "-I$source/include"
    "-I$source/src"
)
rc_sources=(
    "$gfxstream/guest/renderControl_enc/renderControl_client_context.cpp"
    "$gfxstream/guest/renderControl_enc/renderControl_enc.cpp"
    "$gfxstream/guest/renderControl_enc/renderControl_entry.cpp"
    "$gfxstream/guest/renderControl_enc/ExtendedRenderControl.cpp"
    "$gfxstream/guest/renderControl_enc/GfxStreamRenderControl.cpp"
    "$gfxstream/guest/renderControl_enc/GfxStreamRenderControlConnection.cpp"
    "$gfxstream/guest/android-emu/aemu/base/Process.cpp"
    "$gfxstream/guest/OpenglCodecCommon/ChecksumCalculator.cpp"
    "$gfxstream/guest/OpenglCodecCommon/EncoderDebug.cpp"
)
objs=()
for f in "${rc_sources[@]}" "$deps/rcenc/logging_stub.cpp" \
    "$deps/rcenc/tracing_stub.cpp" "$deps/rcenc/glutils_pixelbitsize.cpp"; do
    base=$(basename "$f" .cpp)
    "$tools/x86_64-linux-android35-clang++" -std=c++17 -fPIC -O2 -DANDROID=1 \
        -I"$deps/include" -include "$deps/include/android_window_extra.h" \
        "${rc_includes[@]}" -c "$f" -o "$deps/rcenc/$base.o"
    objs+=("$deps/rcenc/$base.o")
done
"$tools/llvm-ar" rcs "$deps/lib/libandroid-aemu-rc-encoder.a" "${objs[@]}"
"$tools/llvm-ar" rcs "$deps/lib/libshims.a" "$deps/stubs.o" "${objs[@]}"
cp "$gfxstream/guest/renderControl_enc/GfxStreamRenderControl.h" "$deps/include/"
for n in android-base android-arect android-aemu-base android-aemu-gl-codec \
    android-aemu-qemupipe android-aemu-ringbuffer android-aemu-rc-encoder \
    android-utils android-minigbm-headers android-nativebase-headers \
    android-aemu-gralloc-headers; do
    "$tools/llvm-ar" rcs "$deps/lib/lib$n.a"
    cat >"$deps/lib/pkgconfig/$n.pc" <<EOF
Name: $n
Description: local build shim for $n
Version: 1.0
Cflags: -I$deps/include
Libs: -L$deps/lib -l$n -lshims
EOF
done

cross="$deps/android-x86_64.ini"
cat >"$cross" <<EOF
[binaries]
c = '$tools/x86_64-linux-android35-clang'
cpp = ['$tools/x86_64-linux-android35-clang++', '-static-libstdc++']
ar = '$tools/llvm-ar'
strip = '$tools/llvm-strip'
pkg-config = ['env', 'PKG_CONFIG_PATH=', 'PKG_CONFIG_LIBDIR=$prefix/lib/pkgconfig:$deps/lib/pkgconfig', '/usr/bin/pkg-config']
[host_machine]
system = 'android'
cpu_family = 'x86_64'
cpu = 'x86_64'
endian = 'little'
[properties]
needs_exe_wrapper = true
[built-in options]
cpp_args = ['-I$deps/include', '-DANDROID=1', '-include', '$deps/include/android_window_extra.h']
c_args = ['-I$deps/include', '-DANDROID=1']
EOF

if [[ ! -f $build/build.ninja ]]; then
    "${meson[@]}" setup "$build" "$source" --cross-file "$cross" \
        --buildtype release --auto-features disabled -Dplatforms=android -Dgallium-drivers= \
        -Dandroid-stub=true -Dandroid-libbacktrace=disabled -Dplatform-sdk-version=35 \
        -Dvulkan-drivers=gfxstream -Dglx=disabled -Degl=disabled -Dgbm=disabled -Dllvm=disabled \
        -Dopengl=false -Dvulkan-layers= -Dvideo-codecs=
fi
if ! ninja -C "$build" -j "$(nproc)" src/gfxstream/guest/vulkan/libvulkan_gfxstream.so \
    >"$cache/build.log" 2>&1; then
    tail -80 "$cache/build.log" >&2
    exit 1
fi

artifacts=$(mktemp -d "$cache/artifacts.XXXXXXXX")
install -m 0644 "$build/src/gfxstream/guest/vulkan/libvulkan_gfxstream.so" \
    "$artifacts/vulkan.ranchu.so"
"$tools/x86_64-linux-android35-clang" -O2 -DANDROID=1 -I"$script_dir" \
    "$script_dir/gfxstream-rt-probe.c" -o "$artifacts/gfxstream-rt-probe" -lvulkan
if [[ -L $output || ! -e $output ]]; then
    ln -s -- "$artifacts" "$artifacts.link"
    mv -Tf -- "$artifacts.link" "$output"
else
    printf 'Move the existing directory %s before publishing artifacts.\n' "$output" >&2
    exit 1
fi
printf 'RT gfxstream guest driver is ready at %s/vulkan.ranchu.so\n' "$output"
