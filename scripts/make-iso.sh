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

for tool in parted mkfs.fat mmd mcopy mdir xorriso fsck.fat dd fdisk python3 cargo; do
    if ! command -v "$tool" >/dev/null 2>&1; then
        echo "[iso] missing tool: $tool" >&2
        echo "[iso] install parted dosfstools mtools xorriso util-linux python3 rust" >&2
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
ANGELDATA_IMG="$ISO_WORK/angeldata.img"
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

# The AngelData partition carries an empty, formatted AngelFS v2 volume (root
# inode only), so the kernel finds a ready persistent store on first boot
# instead of formatting the stick itself. 17 MiB holds a useful number of
# 256 KiB files and leaves room for the growing metadata snapshots.
ANGELDATA_MIB=17
ANGELDATA_SECTORS=$((ANGELDATA_MIB * 2048))
# The kernel reserves the first 1 MiB (2048 sectors) of AngelData for the legacy
# store and mounts AngelFS in the next 16 MiB (4096 blocks of 4 KiB).
ANGELDATA_VOLUME_OFFSET=2048
ANGELDATA_BLOCKS=$(((ANGELDATA_SECTORS - ANGELDATA_VOLUME_OFFSET) / 8))
cargo build --release --quiet --target x86_64-unknown-linux-gnu \
    -p angelfs --bin angelfs-format --features host-tool
"$ROOT/target/x86_64-unknown-linux-gnu/release/angelfs-format" \
    "$ANGELDATA_IMG" "$ANGELDATA_BLOCKS" "$ANGELDATA_VOLUME_OFFSET"
if [ "$(stat -c%s "$ANGELDATA_IMG")" -ne "$((ANGELDATA_SECTORS * 512))" ]; then
    echo "[iso] AngelData image has the wrong size" >&2
    exit 1
fi

cat >"$ISO_ROOT/README.TXT" <<EOF
AngelOS! $VERSION x86_64 hybrid UEFI ISO

Write the .iso file to a USB stick with dd, or attach it as a CD-ROM.
The FAT16 EFI boot image is appended to the image and exposed as both a GPT
EFI System Partition and an El Torito EFI boot image.
The AngelData partition is appended to the image. On a CD-ROM it is read-only;
a USB stick written with dd keeps files across reboots.
Secure Boot must be off: the loader and kernel are not signed by UEFI tools.
An ISO release signature covers the .iso file, not Secure Boot.
EOF
for doc in README.md LICENSE; do
    if [ -f "$ROOT/$doc" ]; then
        cp "$ROOT/$doc" "$ISO_ROOT/$doc"
    fi
done

# One FAT image, two views of it:
#   -append_partition 2 0xef  puts it in the GPT as an EFI System Partition
#   -e --interval:...         points the El Torito EFI entry at those bytes
# The resulting ISO boots from a CD-ROM and after dd to a USB stick.
xorriso -as mkisofs \
    -V ANGELOS \
    -R -J \
    -append_partition 2 0xef "$EFI_IMG" \
    -append_partition 3 0fc63daf-8483-4772-8e79-3d69d8477de4 "$ANGELDATA_IMG" \
    -appended_part_as_gpt \
    -e --interval:appended_partition_2:all:: \
    -no-emul-boot \
    -o "$ISO" \
    "$ISO_ROOT"

if [ ! -s "$ISO" ]; then
    echo "[iso] xorriso did not write $ISO" >&2
    exit 1
fi

# xorriso names appended entries Appended2/Appended3. The kernel looks for the
# fixed GPT name `AngelData`, so patch the entry name in both primary and backup
# GPT copies and recompute the entry-array and header CRC32 values.
python3 - "$ISO" "$ANGELDATA_SECTORS" <<'PY'
import struct
import sys
import zlib
from pathlib import Path

iso = Path(sys.argv[1])
expected_sectors = int(sys.argv[2])
data = bytearray(iso.read_bytes())


def u32(offset):
    return struct.unpack_from("<I", data, offset)[0]


def u64(offset):
    return struct.unpack_from("<Q", data, offset)[0]


def crc32(payload):
    return zlib.crc32(payload) & 0xFFFFFFFF


def find_entry(array, count, entry_size, name):
    for index in range(count):
        entry = array[index * entry_size:(index + 1) * entry_size]
        if entry[:16] == b"\0" * 16:
            continue
        raw = entry[56:128].decode("utf-16le", "ignore").split("\0")[0]
        if raw == name:
            return index
    return None


primary = 512
if data[primary:primary + 8] != b"EFI PART":
    raise SystemExit("[iso] GPT primary header missing")
entry_count = u32(primary + 80)
entry_size = u32(primary + 84)
backup_lba = u64(primary + 32)
backup = backup_lba * 512
if data[backup:backup + 8] != b"EFI PART":
    raise SystemExit("[iso] GPT backup header missing")

name_utf16 = "AngelData".encode("utf-16le").ljust(72, b"\0")
patched_index = None
for header_off, label in ((primary, "primary"), (backup, "backup")):
    table_lba = u64(header_off + 72)
    count = u32(header_off + 80)
    size = u32(header_off + 84)
    hsize = u32(header_off + 12)
    table_off = table_lba * 512
    array = bytearray(data[table_off:table_off + count * size])
    index = find_entry(array, count, size, "Appended3")
    if index is None:
        raise SystemExit("[iso] GPT Appended3 entry missing in %s table" % label)
    if patched_index is None:
        patched_index = index
    elif patched_index != index:
        raise SystemExit("[iso] GPT entry order differs between copies")
    entry_off = index * size
    array[entry_off + 56:entry_off + 128] = name_utf16
    data[table_off:table_off + count * size] = array
    struct.pack_into("<I", data, header_off + 88, crc32(array))
    struct.pack_into("<I", data, header_off + 16, 0)
    header = bytearray(data[header_off:header_off + hsize])
    struct.pack_into("<I", data, header_off + 16, crc32(header))

# Verify the AngelData entry size matches the image we appended.
table_lba = u64(primary + 72)
table_off = table_lba * 512
entry = data[table_off + patched_index * entry_size:table_off + (patched_index + 1) * entry_size]
first_lba, last_lba = struct.unpack_from("<QQ", entry, 32)
sectors = last_lba - first_lba + 1
if sectors != expected_sectors:
    raise SystemExit("[iso] AngelData sector count %d, expected %d" % (sectors, expected_sectors))
print("[iso] GPT entry %d renamed to AngelData (%d sectors)" % (patched_index + 1, sectors))
iso.write_bytes(data)
PY

# Keep the layout report in the artifact so the GPT EFI partition entry and the
# El Torito EFI boot entry can be checked without mounting the image.
{
    echo "== GPT partition table =="
    fdisk -l "$ISO" 2>&1 || true
    echo
    echo "== system area and El Torito =="
    xorriso -indev "$ISO" -report_el_torito plain -report_system_area plain 2>&1 || true
} >"$DIST/iso-layout.txt"

# Check that the layout report names the AngelData entry and shows its size.
python3 - "$DIST/iso-layout.txt" "$ANGELDATA_SECTORS" <<'PY'
import re
import sys
from pathlib import Path

report = Path(sys.argv[1]).read_text(errors="replace")
expected_sectors = int(sys.argv[2])
label = re.search(r"^GPT partname local :\s+(\d+)\s+AngelData\s*$", report, re.M)
if label is None:
    raise SystemExit("[iso] layout report has no GPT entry named AngelData")
index = label.group(1)
size = re.search(r"^GPT start and size :\s+%s\s+(\d+)\s+(\d+)\s*$" % index, report, re.M)
if size is None:
    raise SystemExit("[iso] layout report has no start/size for AngelData")
start_lba = int(size.group(1))
sectors = int(size.group(2))
if sectors != expected_sectors:
    raise SystemExit(
        "[iso] layout AngelData size %d sectors, expected %d" % (sectors, expected_sectors)
    )
summary = (
    "\n== AngelData partition ==\n"
    "label      AngelData\n"
    "type       Linux filesystem\n"
    "start_lba  %d\n"
    "sectors    %d\n"
    "size       %.1f MiB (%d sectors x 512 bytes)\n"
    % (start_lba, sectors, sectors * 512 / 1048576.0, sectors)
)
with Path(sys.argv[1]).open("a") as handle:
    handle.write(summary)
print(
    "[iso] layout  AngelData start=%d sectors=%d size=%.1f MiB"
    % (start_lba, sectors, sectors * 512 / 1048576.0)
)
PY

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
echo "[iso] signed  no: make-iso.sh builds unsigned; use scripts/release-iso.sh to sign and verify"
echo "[iso] write   sudo dd if=$ISO of=/dev/sdX bs=4M status=progress oflag=sync"
echo "[iso] note    Secure Boot must be off; the loader is not signed."
