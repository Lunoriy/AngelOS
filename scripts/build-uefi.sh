#!/usr/bin/env bash
# Build the versioned UEFI boot artifacts.
#
#   scripts/build-uefi.sh                    release build, 96 MiB disk image
#   ANGEL_PROFILE=dev scripts/build-uefi.sh
#   ANGEL_IMAGE_MB=256 scripts/build-uefi.sh
#
# Output, all names carry the kernel version from kernel/src/main.rs:
#   build/artifacts/AngelOS-<version>-BOOTX64.EFI     UEFI loader, PE/COFF
#   build/artifacts/AngelOS-<version>-x86_64-uefi.img GPT disk image, FAT32 ESP
#   build/artifacts/AngelOS-<version>-x86_64-uefi.iso El Torito EFI ISO
#
# The ISO embeds a FAT image in EFI/BOOT/EFIBOOT.IMG. The loader reads
# \EFI\BOOT\KERNEL.ELF from the volume it was started from, so the kernel must
# live in the same FAT image as BOOTX64.EFI.
#
# Requirements for the image and the ISO: parted, dosfstools (mkfs.fat),
# mtools (mmd, mcopy), xorriso. The loader and the ESP directory alone need
# only cargo, rustup and the two targets.
set -euo pipefail

ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
cd "$ROOT"

# Tools extracted without root by scripts/fetch-emulator.py, then a normal
# system install, then the developer toolchain in the home directory.
TOOL_DIRS=(
    "$ROOT/build/tools/root/usr/bin"
    "$ROOT/build/tools/root/usr/sbin"
    "$ROOT/build/tools/root/sbin"
    "$HOME/.angel-tools/root/usr/bin"
    "$HOME/.angel-tools/root/usr/sbin"
    "$HOME/.angel-tools/root/sbin"
)
for dir in "${TOOL_DIRS[@]}"; do
    if [ -d "$dir" ]; then
        PATH="$dir:$PATH"
    fi
done
export PATH="$HOME/.cargo/bin:$PATH"

PROFILE="${ANGEL_PROFILE:-release}"
case "$PROFILE" in
    release | dev) ;;
    *)
        echo "[uefi] unknown ANGEL_PROFILE='$PROFILE' (use dev or release)" >&2
        exit 1
        ;;
esac

VERSION="$(sed -n 's/^pub const VERSION: &str = "\(.*\)";$/\1/p' kernel/src/main.rs)"
if [ -z "$VERSION" ]; then
    echo "[uefi] cannot read VERSION from kernel/src/main.rs" >&2
    exit 1
fi

OUT="$ROOT/build/artifacts"
mkdir -p "$OUT"

echo "[uefi] version    $VERSION"
echo "[uefi] profile    $PROFILE"

# Builds the kernel, the loader, the installer and build/esp/EFI/BOOT.
bash "$ROOT/scripts/build.sh"

EFI="$ROOT/build/esp/EFI/BOOT/BOOTX64.EFI"
KERNEL="$ROOT/build/esp/EFI/BOOT/KERNEL.ELF"
if [ ! -f "$EFI" ] || [ ! -f "$KERNEL" ]; then
    echo "[uefi] build/esp/EFI/BOOT is incomplete" >&2
    exit 1
fi

# (a) The loader as a standalone, versioned file.
LOADER_OUT="$OUT/AngelOS-$VERSION-BOOTX64.EFI"
cp "$EFI" "$LOADER_OUT"

# (b) GPT disk image with a real FAT32 ESP plus the AngelData partition.
bash "$ROOT/scripts/make-image.sh"
IMAGE_OUT="$OUT/AngelOS-$VERSION-x86_64-uefi.img"
cp "$ROOT/build/AngelOS-baremetal.img" "$IMAGE_OUT"

# (c) El Torito EFI ISO. The boot image is a small FAT volume that carries both
# the loader and the kernel, because the loader resolves KERNEL.ELF on its own
# device handle.
for tool in mkfs.fat mmd mcopy xorriso; do
    if ! command -v "$tool" >/dev/null 2>&1; then
        echo "[uefi] missing tool: $tool" >&2
        echo "[uefi] install dosfstools mtools xorriso to build the ISO" >&2
        exit 1
    fi
done

ISO_ROOT="$ROOT/build/iso"
rm -rf "$ISO_ROOT"
mkdir -p "$ISO_ROOT/EFI/BOOT"
BOOT_IMG="$ISO_ROOT/EFI/BOOT/EFIBOOT.IMG"

# 16 MiB FAT16: enough for the loader and the kernel, small enough to load fast,
# and above the ~4085 cluster minimum a FAT16 volume needs.
rm -f "$BOOT_IMG"
truncate -s 16M "$BOOT_IMG"
mkfs.fat -F 16 -n ANGELBOOT "$BOOT_IMG" >/dev/null
mmd -i "$BOOT_IMG" ::/EFI
mmd -i "$BOOT_IMG" ::/EFI/BOOT
mcopy -i "$BOOT_IMG" "$EFI" ::/EFI/BOOT/BOOTX64.EFI
mcopy -i "$BOOT_IMG" "$KERNEL" ::/EFI/BOOT/KERNEL.ELF
mdir -i "$BOOT_IMG" ::/EFI/BOOT

ISO_OUT="$OUT/AngelOS-$VERSION-x86_64-uefi.iso"
rm -f "$ISO_OUT"
xorriso -as mkisofs \
    -V "ANGELOS_UEFI" \
    -e EFI/BOOT/EFIBOOT.IMG \
    -no-emul-boot \
    -isohybrid-gpt-basdat \
    -o "$ISO_OUT" \
    "$ISO_ROOT" 2>&1 | tail -3

# Report what was produced. The hashes make two builds comparable and let a
# stick be verified before it is used.
echo
for artifact in "$LOADER_OUT" "$IMAGE_OUT" "$ISO_OUT"; do
    if [ ! -f "$artifact" ]; then
        echo "[uefi] missing artifact: $artifact" >&2
        exit 1
    fi
    printf '[uefi] %-52s %10s bytes  sha256 %s\n' \
        "${artifact#"$ROOT"/}" \
        "$(stat -c%s "$artifact")" \
        "$(sha256sum "$artifact" | cut -d' ' -f1)"
done
