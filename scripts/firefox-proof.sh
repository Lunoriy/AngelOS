#!/usr/bin/env bash
# Boot real Firefox ESR on AngelOS from a GPT disk with two partitions:
#   1. ESP          (FAT32, loader + kernel + wallpaper)
#   2. LinuxRuntime (read-only ANGRLNX1 archive with Firefox, glibc and DSOs)
# Usage: bash scripts/firefox-proof.sh
set -euo pipefail

ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
OUT="$ROOT/build/firefox-proof"
DISK="$OUT/firefox.img"
ESP="$ROOT/build/esp"
RUNTIME="$ROOT/build/firefox-runtime"
mkdir -p "$OUT"

for tool in parted mkfs.fat mcopy dd; do
    command -v "$tool" >/dev/null || { echo "missing required tool: $tool" >&2; exit 1; }
done
if [ ! -d "$RUNTIME/firefox/usr/lib/firefox-esr" ] || [ ! -d "$RUNTIME/sysroot/usr" ]; then
    echo "[firefox-proof] missing $RUNTIME; run scripts/fetch-firefox-runtime.py first" >&2
    exit 1
fi
if [ "${ANGEL_SKIP_BUILD:-0}" != 1 ]; then
    bash "$ROOT/scripts/build.sh"
fi

python3 "$ROOT/scripts/build-linux-runtime.py" \
    --root "$ROOT" --output "$OUT/linux-runtime.img"
RUNTIME_IMAGE="$OUT/linux-runtime.img"
RUNTIME_BYTES="$(stat -c%s "$RUNTIME_IMAGE")"
RUNTIME_MIB=$(( (RUNTIME_BYTES + 1048575) / 1048576 ))
ESP_END_MIB=65
PART_END_MIB=$(( ESP_END_MIB + RUNTIME_MIB ))

rm -f "$DISK"
truncate -s "$((PART_END_MIB + 2))M" "$DISK"
parted -s "$DISK" mklabel gpt \
    mkpart ESP fat32 1MiB "${ESP_END_MIB}MiB" \
    set 1 esp on \
    mkpart LinuxRuntime "${ESP_END_MIB}MiB" "${PART_END_MIB}MiB" \
    name 2 LinuxRuntime
# Build the 64 MiB ESP in its own file: mkfs.fat derives its layout from the
# file size, so a partition slice inside a larger image gets a bad FAT size.
ESP_IMAGE="$OUT/esp.img"
rm -f "$ESP_IMAGE"
truncate -s 64M "$ESP_IMAGE"
mkfs.fat -F 32 "$ESP_IMAGE" >/dev/null
mcopy -i "$ESP_IMAGE" -s "$ESP/EFI" "$ESP/WALL.BMP" ::/
dd if="$ESP_IMAGE" of="$DISK" bs=1M seek=1 conv=notrunc status=none
dd if="$RUNTIME_IMAGE" of="$DISK" bs=1M seek="$ESP_END_MIB" conv=notrunc status=none

echo "[firefox-proof] runtime partition ${RUNTIME_MIB} MiB, disk ${PART_END_MIB} MiB"
ANGEL_SKIP_BUILD=1 bash "$ROOT/scripts/linux-probe-proof.sh" "$DISK"
echo "[firefox-proof] serial and screenshot: $OUT/serial-clean.log $OUT/firefox-loader.png"
