#!/usr/bin/env bash
# Build a slim WHPX base raw disk from a working WHPX raw disk image.
# Run as root in WSL2 with losetup, sfdisk, mkfs.ext4, rsync, and Python 3.
set -euo pipefail

usage() {
    printf 'Usage: %s <source-redroid.raw> <output-slim.raw>\n' "$0"
    printf 'Environment: REDROID_WHPX_SLIM_BASE_GIB (default 8)\n'
}

fail() {
    printf '%s\n' "$*" >&2
    exit 1
}

[[ $# -eq 2 ]] || { usage; exit 2; }
source_raw=$1
output_raw=$2
base_gib=${REDROID_WHPX_SLIM_BASE_GIB:-8}
[[ $EUID -eq 0 ]] || fail 'Run this script as root inside WSL2.'
[[ -f $source_raw ]] || fail "Source disk not found: $source_raw"
[[ $base_gib =~ ^[0-9]+$ && $base_gib -ge 4 && $base_gib -le 512 ]] ||
    fail 'REDROID_WHPX_SLIM_BASE_GIB must be between 4 and 512.'

for tool in losetup sfdisk mkfs.ext4 rsync python3 mount findmnt growpart; do
    command -v "$tool" >/dev/null || fail "Required tool not found: $tool"
done
script_dir=$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")" && pwd)
repo_dir=$(cd -- "$script_dir/.." && pwd)
provision_script="$repo_dir/scripts/whpx-guest-boot/redroid-desktop-provision"
provision_unit="$repo_dir/scripts/whpx-guest-boot/redroid-desktop-provision.service"
[[ -f $provision_script && -f $provision_unit ]] ||
    fail 'Missing first-boot provisioning templates in scripts/whpx-guest-boot/.'

work=$(mktemp -d /tmp/redroid-slim.XXXXXXXX)
loop_src=''
loop_out=''
cleanup() {
    set +e
    mountpoint -q "$work/src" && umount "$work/src"
    mountpoint -q "$work/dst" && umount "$work/dst"
    [[ -n $loop_out ]] && losetup -d "$loop_out" 2>/dev/null
    [[ -n $loop_src ]] && losetup -d "$loop_src" 2>/dev/null
    rm -rf -- "$work"
}
trap cleanup EXIT

mkdir -p "$work/src" "$work/dst"
loop_src=$(losetup -r -fP --show "$source_raw")
mount -o ro "${loop_src}p1" "$work/src"

base_bytes=$((base_gib * 1024 * 1024 * 1024))
tmp_raw="$work/slim.raw"
truncate -s "$base_bytes" "$tmp_raw"

# Preserve the BIOS boot and EFI system partitions (first 128 MiB) and their
# contents; only the root partition is shrunk to fit the slim base image.
dd if="$source_raw" of="$tmp_raw" bs=1M count=128 conv=notrunc status=none

python3 - "$source_raw" "$tmp_raw" "$base_gib" <<'PY' >"$work/layout.sfdisk"
import os
import re
import subprocess
import sys

source, output, base_gib = sys.argv[1], sys.argv[2], int(sys.argv[3])
text = subprocess.check_output(['sfdisk', '-d', source], text=True)
lines = text.splitlines()
label_id = next((line.split(':', 1)[1].strip() for line in lines if line.startswith('label-id:')), '')
sector_size = next((line.split(':', 1)[1].strip() for line in lines if line.startswith('sector-size:')), '512')
first_lba = next((line.split(':', 1)[1].strip() for line in lines if line.startswith('first-lba:')), '2048')
parts = []
for line in lines:
    if ' : ' not in line:
        continue
    rest = line.split(' : ', 1)[1].strip()
    fields = [field.strip() for field in rest.split(',')]
    start = int(re.search(r'start=\s*(\d+)', rest).group(1))
    size = int(re.search(r'size=\s*(\d+)', rest).group(1))
    parts.append((start, size, fields))
if not parts:
    raise SystemExit('No partitions found in source disk.')
root_index = max(range(len(parts)), key=lambda index: parts[index][1])
total_sectors = base_gib * 1024 * 1024 * 1024 // int(sector_size)
last_lba = total_sectors - 34
root_start = parts[root_index][0]
root_size = last_lba - root_start + 1
if root_size <= 0:
    raise SystemExit('Slim base disk is too small for the root partition start.')
print('label: gpt')
if label_id:
    print(f'label-id: {label_id}')
print('unit: sectors')
print(f'first-lba: {first_lba}')
print(f'last-lba: {last_lba}')
print(f'sector-size: {sector_size}')
print()
for index, (start, size, fields) in enumerate(parts):
    new_size = root_size if index == root_index else size
    updated = []
    for field in fields:
        if field.startswith('start='):
            updated.append(f'start= {start}')
        elif field.startswith('size='):
            updated.append(f'size= {new_size}')
        else:
            updated.append(field)
    print(', '.join(updated))
PY

sfdisk --force --no-reread --wipe=never "$tmp_raw" <"$work/layout.sfdisk" >/dev/null
loop_out=$(losetup -fP --show "$tmp_raw")
mkfs.ext4 -q -F -m 1 "${loop_out}p1"
mount "${loop_out}p1" "$work/dst"

rsync -aHAX --numeric-ids \
    --exclude='/proc/*' \
    --exclude='/sys/*' \
    --exclude='/dev/*' \
    --exclude='/run/*' \
    --exclude='/tmp/*' \
    --exclude='/lost+found/*' \
    --exclude='/var/lib/docker/volumes/redroid-venus-validation/_data/*' \
    --exclude='/home/redroidlab/mesa-android-venus/*' \
    --exclude='/home/redroidlab/crosvm-export/*' \
    --exclude='/var/cache/apt/*' \
    --exclude='/var/lib/apt/lists/*' \
    --exclude='/var/log/journal/*' \
    --exclude='/root/redroid-desktop-boot-backup-*.tar' \
    "$work/src/" "$work/dst/"

install -d -m 0755 "$work/dst/usr/local/sbin"
install -m 0755 "$provision_script" "$work/dst/usr/local/sbin/redroid-desktop-provision"
install -m 0644 "$provision_unit" "$work/dst/etc/systemd/system/redroid-desktop-provision.service"
install -d -m 0755 "$work/dst/etc/systemd/system/multi-user.target.wants"
ln -sfn /etc/systemd/system/redroid-desktop-provision.service \
    "$work/dst/etc/systemd/system/multi-user.target.wants/redroid-desktop-provision.service"

sync
umount "$work/dst"
umount "$work/src"
losetup -d "$loop_out"; loop_out=''
losetup -d "$loop_src"; loop_src=''
rm -f -- "$output_raw"
cp --sparse=always "$tmp_raw" "$output_raw"
used=$(du -h "$output_raw" | cut -f1)
printf 'Wrote slim WHPX base disk: %s (%s allocated, %s GiB virtual)\n' "$output_raw" "$used" "$base_gib"
