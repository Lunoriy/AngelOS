#!/usr/bin/env bash
# Boot a real Firefox PIE and its glibc interpreter from a disposable GPT disk.
# Usage: bash scripts/firefox-proof.sh <firefox-esr> <ld-linux-x86-64.so.2>
set -euo pipefail

if [ "$#" -ne 2 ] || [ ! -f "$1" ] || [ ! -f "$2" ]; then
    echo "usage: $0 <firefox-esr> <ld-linux-x86-64.so.2>" >&2
    exit 2
fi
FIREFOX="$(realpath "$1")"
INTERPRETER="$(realpath "$2")"
ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
OUT="$ROOT/build/firefox-proof"
DISK="$OUT/firefox.img"
ESP="$ROOT/build/esp"
mkdir -p "$OUT"

for tool in parted mkfs.fat mcopy; do
    command -v "$tool" >/dev/null || { echo "missing required tool: $tool" >&2; exit 1; }
done
if [ "${ANGEL_SKIP_BUILD:-0}" != 1 ]; then
    bash "$ROOT/scripts/build.sh"
fi

rm -f "$DISK"
truncate -s 68M "$DISK"
parted -s "$DISK" mklabel gpt mkpart ESP fat32 1MiB 65MiB set 1 esp on
mkfs.fat -F 32 --offset=2048 "$DISK" 65536
mcopy -i "$DISK@@1048576" -s "$ESP/EFI" "$ESP/WALL.BMP" ::/
mcopy -i "$DISK@@1048576" "$FIREFOX" ::/FIREFOX.ELF
mcopy -i "$DISK@@1048576" "$INTERPRETER" ::/LDLINUX.ELF

echo "[firefox-proof] fixture SHA-256:"
sha256sum "$FIREFOX" "$INTERPRETER"
ANGEL_SKIP_BUILD=1 bash "$ROOT/scripts/linux-probe-proof.sh" "$DISK"
echo "[firefox-proof] serial and screenshot: $OUT/serial-clean.log $OUT/firefox-loader.png"
