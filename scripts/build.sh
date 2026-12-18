#!/usr/bin/env bash
# Build AngelOS! and lay out a UEFI-visible ESP directory.
#
#   scripts/build.sh              release build
#   ANGEL_PROFILE=dev scripts/build.sh
#
# Output: build/esp/EFI/BOOT/BOOTX64.EFI and build/esp/EFI/BOOT/KERNEL.ELF
set -euo pipefail

ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
export PATH="$HOME/.cargo/bin:$PATH"

# Date the About page reports. A build without it says "not recorded" there.
export ANGEL_BUILD_DATE="${ANGEL_BUILD_DATE:-$(date -u +%Y-%m-%d)}"

PROFILE="${ANGEL_PROFILE:-release}"
case "$PROFILE" in
    release | dev) ;;
    *)
        echo "[build] unknown ANGEL_PROFILE='$PROFILE' (use dev or release)" >&2
        exit 1
        ;;
esac

cd "$ROOT"
python3 "$ROOT/scripts/build-splash.py"
python3 "$ROOT/scripts/gen-font-hd.py"
python3 "$ROOT/scripts/build-orbital-mask.py"
bash "$ROOT/scripts/build-user.sh"
bash "$ROOT/scripts/build-packages.sh"
FEATURES=()
if [[ "${ANGEL_DESKTOP_PET:-0}" == 1 ]]; then
    FEATURES+=(desktop-pet)
fi
if [[ "${ANGEL_LOCAL_FIXTURE:-0}" == 1 ]]; then
    FEATURES+=(local-fixture-root)
fi
if [[ "${ANGEL_UPDATE_TEST_KEY:-0}" == 1 ]]; then
    FEATURES+=(local-update-key)
fi
KERNEL_FEATURES=()
if [ "${#FEATURES[@]}" -gt 0 ]; then
    KERNEL_FEATURES+=(--features "$(IFS=,; echo "${FEATURES[*]}")")
fi
cargo build --target x86_64-unknown-none --profile "$PROFILE" -p angelos-kernel "${KERNEL_FEATURES[@]}"
cp "$ROOT/target/x86_64-unknown-none/$PROFILE/angelos" "$ROOT/build/kernel.elf"
cargo build --target x86_64-unknown-uefi --profile "$PROFILE" -p angel-boot

BIN="$ROOT/target/x86_64-unknown-uefi/$PROFILE/angel-boot.efi"
ESP="$ROOT/build/esp"

if [ ! -f "$BIN" ]; then
    echo "[build] expected binary missing: $BIN" >&2
    exit 1
fi

mkdir -p "$ESP/EFI/BOOT"
cp "$BIN" "$ESP/EFI/BOOT/BOOTX64.EFI"
# The loader reads this file through EFI_SIMPLE_FILE_SYSTEM_PROTOCOL. Keeping it
# as a separate ESP file is what makes the boot split observable at runtime.
cp "$ROOT/build/kernel.elf" "$ESP/EFI/BOOT/KERNEL.ELF"
# The desktop image, generated like the splash: a 24-bit BMP in the ESP root,
# where the kernel opens it at boot. A missing file at runtime is only a log
# line, but a broken generator is a build error, so it runs here.
python3 "$ROOT/scripts/gen-wallpaper.py"
# Tiny ring-3 demo programs read from the boot volume by the shell `run`
# command. They are not embedded in the kernel image: the FAT reader opens
# these 8.3 names on the ESP, then the normal ELF loader maps them.
cp "$ROOT/build/user/r3hello.elf" "$ESP/R3HELLO.ELF"
cp "$ROOT/build/user/r3fault.elf" "$ESP/R3FAULT.ELF"
cp "$ROOT/build/user/r3priv.elf" "$ESP/R3PRIV.ELF"
cp "$ROOT/build/user/r3cat.elf" "$ESP/R3CAT.ELF"
cp "$ROOT/build/user/r3heap.elf" "$ESP/R3HEAP.ELF"

# The installer embeds the real loader and kernel above, so it must be built
# after both files have been copied into build/esp.
cargo build --target x86_64-unknown-uefi --profile "$PROFILE" -p angel-installer
INSTALLER="$ROOT/target/x86_64-unknown-uefi/$PROFILE/angel-installer.efi"
if [ ! -f "$INSTALLER" ]; then
    echo "[build] expected installer missing: $INSTALLER" >&2
    exit 1
fi
mkdir -p "$ROOT/build/installer"
cp "$INSTALLER" "$ROOT/build/installer/BOOTX64.EFI"

echo "[build] profile  $PROFILE"
echo "[build] kernel   $ROOT/build/kernel.elf ($(stat -c%s "$ROOT/build/kernel.elf") bytes)"
echo "[build] loader   $BIN ($(stat -c%s "$BIN") bytes)"
echo "[build] installer $INSTALLER ($(stat -c%s "$INSTALLER") bytes)"
echo "[build] wallpaper $ESP/WALL.BMP ($(stat -c%s "$ESP/WALL.BMP") bytes)"
echo "[build] bootuser  $ESP/R3HELLO.ELF $ESP/R3FAULT.ELF $ESP/R3PRIV.ELF $ESP/R3CAT.ELF $ESP/R3HEAP.ELF"
echo "[build] esp      $ESP"
