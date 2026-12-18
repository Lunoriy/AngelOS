#!/usr/bin/env bash
# Build a raw GPT/UEFI disk image for real hardware (USB stick or disk).
#
#   scripts/make-image.sh
#   ANGEL_IMAGE_MB=128 scripts/make-image.sh
#
# Output: build/AngelOS-baremetal.img
#
# Requirements: parted, dosfstools (mkfs.fat), mtools (mmd, mcopy, mdir).
# The image contains an EFI System Partition with:
#   /EFI/BOOT/BOOTX64.EFI  (loader)
#   /EFI/BOOT/KERNEL.ELF   (separate kernel ELF)
# and an `AngelData` partition used by the kernel's persistent metadata store.
# UEFI firmware finds that fallback path without a boot entry. Secure Boot must
# be disabled: AngelOS! is not signed.
set -euo pipefail

ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
cd "$ROOT"

# Tools fetched into the workspace by the development environment are preferred
# over nothing, but a normal system install works too.
export PATH="$ROOT/build/tools/root/usr/bin:$ROOT/build/tools/root/usr/sbin:$ROOT/build/tools/root/sbin:$PATH"

for tool in parted mkfs.fat mmd mcopy mdir; do
    if ! command -v "$tool" >/dev/null 2>&1; then
        echo "[image] missing tool: $tool" >&2
        echo "[image] install parted dosfstools mtools" >&2
        exit 1
    fi
done

SIZE_MB="${ANGEL_IMAGE_MB:-96}"
case "$SIZE_MB" in
    '' | *[!0-9]*)
        echo "[image] ANGEL_IMAGE_MB must be an integer (got '$SIZE_MB')" >&2
        exit 1
        ;;
esac
if [ "$SIZE_MB" -lt 64 ]; then
    echo "[image] ANGEL_IMAGE_MB must be at least 64 for FAT32" >&2
    exit 1
fi
# The ESP ends at 64 MiB; leave at least a small, valid AngelData partition.
if [ "$((SIZE_MB * 95 / 100))" -le 64 ]; then
    echo "[image] ANGEL_IMAGE_MB must be at least 69 to leave room for AngelData" >&2
    exit 1
fi

bash "$ROOT/scripts/build.sh"

IMG="$ROOT/build/AngelOS-baremetal.img"
EFI="$ROOT/build/esp/EFI/BOOT/BOOTX64.EFI"
KERNEL="$ROOT/build/esp/EFI/BOOT/KERNEL.ELF"
WALLPAPER="$ROOT/build/esp/WALL.BMP"
R3HELLO="$ROOT/build/esp/R3HELLO.ELF"
R3FAULT="$ROOT/build/esp/R3FAULT.ELF"
R3PRIV="$ROOT/build/esp/R3PRIV.ELF"
R3CAT="$ROOT/build/esp/R3CAT.ELF"
R3HEAP="$ROOT/build/esp/R3HEAP.ELF"
if [ ! -f "$EFI" ] || [ ! -f "$KERNEL" ]; then
    echo "[image] missing loader or kernel file in build/esp/EFI/BOOT" >&2
    exit 1
fi
if [ ! -f "$WALLPAPER" ]; then
    echo "[image] missing desktop image in build/esp/WALL.BMP" >&2
    exit 1
fi
for bootuser in "$R3HELLO" "$R3FAULT" "$R3PRIV" "$R3CAT" "$R3HEAP"; do
    if [ ! -f "$bootuser" ]; then
        echo "[image] missing Ring-3 boot-volume program $bootuser" >&2
        exit 1
    fi
done

# Keep the FAT filesystem strictly inside the partition.  The last 33 sectors
# are the GPT backup; the partition ends at 95% of a 96 MiB image.
START_SECTOR=2048
PART_END_MIB=$((SIZE_MB * 95 / 100))
ESP_END_MIB=64
ESP_END_SECTOR=$((ESP_END_MIB * 2048))
PART_SECTORS=$((ESP_END_SECTOR - START_SECTOR))
FAT_BLOCKS=$((PART_SECTORS / 2)) # mkfs.fat BLOCKS are 1024-byte units

rm -f "$IMG"
truncate -s "${SIZE_MB}M" "$IMG"
parted -s "$IMG" mklabel gpt \
    mkpart ESP fat32 1MiB "${ESP_END_MIB}MiB" \
    set 1 esp on \
    mkpart AngelData "${ESP_END_MIB}MiB" "${PART_END_MIB}MiB" \
    name 2 AngelData
parted -s "$IMG" unit s print

mkfs.fat -F 32 --offset="$START_SECTOR" -n ANGELOS "$IMG" "$FAT_BLOCKS"
OFFSET_BYTES=$((START_SECTOR * 512))
mmd -i "$IMG@@$OFFSET_BYTES" ::/EFI
mmd -i "$IMG@@$OFFSET_BYTES" ::/EFI/BOOT
mcopy -i "$IMG@@$OFFSET_BYTES" "$EFI" ::/EFI/BOOT/BOOTX64.EFI
mcopy -i "$IMG@@$OFFSET_BYTES" "$KERNEL" ::/EFI/BOOT/KERNEL.ELF
# The desktop image sits in the ESP root, where the kernel looks for it.
mcopy -i "$IMG@@$OFFSET_BYTES" "$WALLPAPER" ::/WALL.BMP
# Ring-3 demo programs loaded from the boot volume by the shell `run` command.
mcopy -i "$IMG@@$OFFSET_BYTES" "$R3HELLO" ::/R3HELLO.ELF
mcopy -i "$IMG@@$OFFSET_BYTES" "$R3FAULT" ::/R3FAULT.ELF
mcopy -i "$IMG@@$OFFSET_BYTES" "$R3PRIV" ::/R3PRIV.ELF
mcopy -i "$IMG@@$OFFSET_BYTES" "$R3CAT" ::/R3CAT.ELF
mcopy -i "$IMG@@$OFFSET_BYTES" "$R3HEAP" ::/R3HEAP.ELF
mdir -i "$IMG@@$OFFSET_BYTES" ::/EFI/BOOT
mdir -i "$IMG@@$OFFSET_BYTES" ::/WALL.BMP
mdir -i "$IMG@@$OFFSET_BYTES" ::/R3HELLO.ELF

SHA="$(sha256sum "$IMG" | cut -d' ' -f1)"
SIZE="$(stat -c%s "$IMG")"
echo "[image] output  $IMG"
echo "[image] bytes   $SIZE"
echo "[image] sha256  $SHA"
echo "[image] write   sudo dd if=$IMG of=/dev/sdX bs=4M status=progress oflag=sync"
echo "[image] note    Secure Boot must be off; no signature is installed."
