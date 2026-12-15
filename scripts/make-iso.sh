#!/usr/bin/env bash
# Build the distributable hybrid UEFI ISO from the GPT/FAT image.
#
#   bash scripts/make-iso.sh
#
# Output:
#   dist/AngelOS-<version>-x86_64.iso          hybrid UEFI ISO
#   dist/AngelOS-<version>-x86_64.iso.sha256   its checksum (digest only)
#   dist/SHA256SUMS                            sha256sum -c format
#   dist/iso-layout.txt                        GPT and El Torito report
#
# The source is build/AngelOS-baremetal.img, the GPT image made by
# scripts/make-image.sh. Its ESP (FAT32, label ANGELOS, files
# EFI/BOOT/BOOTX64.EFI, EFI/BOOT/KERNEL.ELF and WALL.BMP) is read out with
# mcopy. The same three files are copied into a 16 MiB FAT16 image, which fits
# the 16-bit sector count of an El Torito boot entry. xorriso appends that image
# as a GPT EFI System Partition and also points the El Torito EFI boot entry at
# the same bytes, so one file boots from a CD-ROM and from a USB stick written
# with dd.
#
# Requirements: the tools of scripts/make-image.sh (parted, dosfstools,
# mtools) plus xorriso, util-linux fdisk and a normal dd.
# Secure Boot must be off: the loader is not signed.
set -euo pipefail

ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
cd "$ROOT"

export PATH="$ROOT/build/tools/root/usr/bin:$ROOT/build/tools/root/usr/sbin:$PATH"

for tool in parted mkfs.fat mmd mcopy mdir xorriso fsck.fat dd fdisk; do
    if ! command -v "$tool" >/dev/null 2>&1; then
        echo "[iso] missing tool: $tool" >&2
        echo "[iso] install parted dosfstools mtools xorriso util-linux" >&2
        exit 1
    fi
done

VERSION="$(sed -n 's/^version = "\(.*\)"/\1/p' "$ROOT/kernel/Cargo.toml" | head -n 1)"
if [ -z "$VERSION" ]; then
    echo "[iso] cannot read the version from kernel/Cargo.toml" >&2
    exit 1
fi

# Build the kernel, loader and ESP, then the GPT image with its FAT32 ESP and
# AngelData partition. Keep using that image as the only source for the ISO.
bash "$ROOT/scripts/make-image.sh"

SOURCE_IMG="$ROOT/build/AngelOS-baremetal.img"
if [ ! -s "$SOURCE_IMG" ]; then
    echo "[iso] missing GPT image: $SOURCE_IMG" >&2
    exit 1
fi

# Same layout as scripts/make-image.sh: the ESP starts at 1 MiB (sector 2048)
# and ends at 64 MiB, so it covers 129024 512-byte sectors (63 MiB).
START_SECTOR=2048
ESP_END_MIB=64
ESP_SECTORS=$((ESP_END_MIB * 2048 - START_SECTOR))

ISO_WORK="$ROOT/build/iso"
ISO_ROOT="$ROOT/build/iso-root"
FILES="$ISO_WORK/files"
ESP_IMG="$ISO_WORK/esp.img"
EFI_IMG="$ISO_WORK/efiboot.img"
DIST="$ROOT/dist"
NAME="AngelOS-${VERSION}-x86_64.iso"
ISO="$DIST/$NAME"

rm -rf "$ISO_WORK" "$ISO_ROOT"
mkdir -p "$FILES" "$ISO_ROOT" "$DIST"
rm -f "$ISO" "$DIST/$NAME.sha256" "$DIST/SHA256SUMS" "$DIST/iso-layout.txt"

# Read the ESP out of the GPT image and check it before copying anything.
dd if="$SOURCE_IMG" of="$ESP_IMG" bs=512 skip="$START_SECTOR" \
    count="$ESP_SECTORS" status=none
if [ "$(stat -c%s "$ESP_IMG")" -ne "$((ESP_SECTORS * 512))" ]; then
    echo "[iso] extracted ESP has the wrong size" >&2
    exit 1
fi
fsck.fat -n "$ESP_IMG"
mcopy -o -i "$ESP_IMG" ::/EFI/BOOT/BOOTX64.EFI "$FILES/BOOTX64.EFI"
mcopy -o -i "$ESP_IMG" ::/EFI/BOOT/KERNEL.ELF "$FILES/KERNEL.ELF"
mcopy -o -i "$ESP_IMG" ::/WALL.BMP "$FILES/WALL.BMP"

for file in BOOTX64.EFI KERNEL.ELF WALL.BMP; do
    if [ ! -s "$FILES/$file" ]; then
        echo "[iso] missing $file in the extracted ESP" >&2
        exit 1
    fi
done

# The El Torito boot entry stores its load size in a 16-bit count of 512-byte
# sectors, so it can describe at most about 32 MiB. The 63 MiB ESP does not fit;
# this 16 MiB FAT16 image holds the same three files and does.
truncate -s 16M "$EFI_IMG"
mkfs.fat -F 16 -n ANGELOS "$EFI_IMG"
mmd -i "$EFI_IMG" ::/EFI
mmd -i "$EFI_IMG" ::/EFI/BOOT
mcopy -i "$EFI_IMG" "$FILES/BOOTX64.EFI" ::/EFI/BOOT/BOOTX64.EFI
mcopy -i "$EFI_IMG" "$FILES/KERNEL.ELF" ::/EFI/BOOT/KERNEL.ELF
mcopy -i "$EFI_IMG" "$FILES/WALL.BMP" ::/WALL.BMP
fsck.fat -n "$EFI_IMG"
mdir -i "$EFI_IMG" ::/EFI/BOOT/BOOTX64.EFI >/dev/null
mdir -i "$EFI_IMG" ::/EFI/BOOT/KERNEL.ELF >/dev/null
mdir -i "$EFI_IMG" ::/WALL.BMP >/dev/null

cat >"$ISO_ROOT/README.TXT" <<EOF
AngelOS! $VERSION x86_64 hybrid UEFI ISO

Write the .iso file to a USB stick with dd, or attach it as a CD-ROM.
The FAT16 EFI boot image is appended to the image and exposed as both a GPT
EFI System Partition and an El Torito EFI boot image.
Secure Boot must be off. The loader and kernel are not signed.
The AngelData partition is not present in this ISO, so the persistent store is
not available when the machine boots from it.
EOF

# One FAT image, two views of it:
#   -append_partition 2 0xef  puts it in the GPT as an EFI System Partition
#   -e --interval:...         points the El Torito EFI entry at those bytes
# The resulting ISO boots from a CD-ROM and after dd to a USB stick.
xorriso -as mkisofs \
    -V ANGELOS \
    -R -J \
    -append_partition 2 0xef "$EFI_IMG" \
    -appended_part_as_gpt \
    -e --interval:appended_partition_2:all:: \
    -no-emul-boot \
    -o "$ISO" \
    "$ISO_ROOT"

if [ ! -s "$ISO" ]; then
    echo "[iso] xorriso did not write $ISO" >&2
    exit 1
fi

# Keep the layout report in the artifact so the GPT EFI partition entry and the
# El Torito EFI boot entry can be checked without mounting the image.
{
    echo "== GPT partition table =="
    fdisk -l "$ISO" 2>&1 || true
    echo
    echo "== system area and El Torito =="
    xorriso -indev "$ISO" -report_el_torito plain -report_system_area plain 2>&1 || true
} >"$DIST/iso-layout.txt"

HASH="$(sha256sum "$ISO" | awk '{print $1}')"
printf '%s\n' "$HASH" >"$DIST/$NAME.sha256"
(
    cd "$DIST"
    sha256sum "$NAME" >SHA256SUMS
    sha256sum -c SHA256SUMS
)
BYTES="$(stat -c%s "$ISO")"
MIB="$(awk -v b="$BYTES" 'BEGIN { printf "%.1f", b / 1048576 }')"

# These two directories are temporary copies of the ESP files, the FAT image
# and the ISO tree.
rm -rf "$ISO_WORK" "$ISO_ROOT"

if [ -n "${GITHUB_OUTPUT:-}" ]; then
    {
        echo "version=$VERSION"
        echo "iso=dist/$NAME"
    } >>"$GITHUB_OUTPUT"
fi

echo "[iso] version $VERSION"
echo "[iso] output  $ISO"
echo "[iso] bytes   $BYTES ($MIB MiB)"
echo "[iso] sha256  $HASH"
echo "[iso] layout  $DIST/iso-layout.txt"
echo "[iso] signed  no: no release signing key is available to this workflow"
echo "[iso] write   sudo dd if=$ISO of=/dev/sdX bs=4M status=progress oflag=sync"
echo "[iso] note    Secure Boot must be off; the loader is not signed."
