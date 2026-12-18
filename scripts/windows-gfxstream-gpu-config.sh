#!/system/bin/sh
set -ef

node=$(getprop ro.boot.redroid_gpu_node /dev/dri/renderD128)
if [ ! -c "$node" ]; then
    echo "Missing gfxstream render node: $node" >&2
    exit 1
fi

# Android's container init may import boot properties only from its own arguments.
fps=30
render_engine=
for parameter in $(cat /proc/cmdline); do
    case "$parameter" in
        androidboot.redroid_fps=30|androidboot.redroid_fps=60) fps=${parameter#*=} ;;
        androidboot.redroid_render_engine=*) render_engine=${parameter#*=} ;;
    esac
done

chmod 0666 "$node"
setprop gralloc.gbm.device "$node"
setprop ro.hardware.egl emulation
setprop ro.hardware.gralloc minigbm
setprop ro.hardware.vulkan virtio
if [ -z "$(getprop ro.boot.hardware.gltransport)" ]; then
    setprop ro.boot.hardware.gltransport virtio-gpu-asg
fi
if [ -z "$(getprop ro.boot.redroid_fps)" ]; then
    setprop ro.boot.redroid_fps "$fps"
fi
case "$render_engine" in
    vulkan) setprop debug.renderengine.backend skiavkthreaded ;;
    gles) setprop debug.renderengine.backend gles ;;
esac
