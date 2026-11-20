#!/usr/bin/env bash
# Build a bootable AngelOS! installer disk image.
#
#   scripts/make-installer.sh
#   ANGEL_INSTALLER_MB=96 scripts/make-installer.sh
#
# Output: build/AngelOS-installer.img
#
# The ESP contains the installer at /EFI/BOOT/BOOTX64.EFI. The installer
# embeds the real loader, so no kernel or loader file has to be present on the
# installer media at run time. Secure Boot must be disabled.
set -euo pipefail

ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
cd "$ROOT"

export PATH="$ROOT/build/tools/root/usr/bin:$ROOT/build/tools/root/usr/sbin:$PATH"

for tool in parted mkfs.fat mmd mcopy mdir; do
    if ! command -v "$tool" >/dev/null 2>&1; then
        echo "[installer-image] missing tool: $tool" >&2
        exit 1
    fi
done

SIZE_MB="${ANGEL_INSTALLER_MB:-64}"
case "$SIZE_MB" in
    '' | *[!0-9]*)
        echo "[installer-image] ANGEL_INSTALLER_MB must be an integer" >&2
        exit 1
        ;;
esac
if [ "$SIZE_MB" -lt 64 ]; then
    echo "[installer-image] ANGEL_INSTALLER_MB must be at least 64 for FAT32" >&2
    exit 1
fi

bash "$ROOT/scripts/build.sh"
INSTALLER="$ROOT/build/installer/BOOTX64.EFI"
if [ ! -f "$INSTALLER" ]; then
    echo "[installer-image] missing $INSTALLER" >&2
    exit 1
fi

IMG="$ROOT/build/AngelOS-installer.img"
START_SECTOR=2048
PART_END_MIB=$((SIZE_MB * 95 / 100))
PART_END_SECTOR=$((PART_END_MIB * 2048))
PART_SECTORS=$((PART_END_SECTOR - START_SECTOR))
FAT_BLOCKS=$((PART_SECTORS / 2))

rm -f "$IMG"
truncate -s "${SIZE_MB}M" "$IMG"
parted -s "$IMG" mklabel gpt \
    mkpart ESP fat32 1MiB "${PART_END_MIB}MiB" \
    set 1 esp on
mkfs.fat -F 32 --offset="$START_SECTOR" -n ANGELINST "$IMG" "$FAT_BLOCKS"
OFFSET_BYTES=$((START_SECTOR * 512))
mmd -i "$IMG@@$OFFSET_BYTES" ::/EFI
mmd -i "$IMG@@$OFFSET_BYTES" ::/EFI/BOOT
mcopy -i "$IMG@@$OFFSET_BYTES" "$INSTALLER" ::/EFI/BOOT/BOOTX64.EFI
mdir -i "$IMG@@$OFFSET_BYTES" ::/EFI/BOOT

SHA="$(sha256sum "$IMG" | cut -d' ' -f1)"
SIZE="$(stat -c%s "$IMG")"
echo "[installer-image] output  $IMG"
echo "[installer-image] bytes   $SIZE"
echo "[installer-image] sha256  $SHA"
echo "[installer-image] note    boot this image UEFI, select a target disk, type ERASE"
