#!/usr/bin/env bash
# Boot AngelOS! paused and expose a GDB stub on :1234.
#
#   scripts/debug.sh
#
# In a second terminal:
#   gdb -ex 'target remote :1234' \
#       -ex 'break efi_main' \
#       -ex 'continue'
#
# The image is relocated by the firmware, so the link addresses in the .efi are
# not the runtime addresses. Find the load base from the boot log (the addresses
# of `[ arch ] gdt ...` map to the linked statics) and use `add-symbol-file`
# with that offset if symbolic debugging is needed.
set -euo pipefail

ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
# shellcheck source=scripts/emulator-env.sh
. "$ROOT/scripts/emulator-env.sh"

"$ROOT/scripts/build.sh" >/dev/null

VARS="$ROOT/build/OVMF_VARS.fd"
mkdir -p "$ROOT/build"
cp -f "$OVMF_VARS" "$VARS"

echo "[debug] QEMU starts halted; GDB stub on tcp::1234"
echo "[debug] attach:  gdb -ex 'target remote :1234' -ex 'break efi_main' -ex 'continue'"
echo "[debug] note:    gdb is not installed by this project; install it separately"
echo

exec "$ANGEL_QEMU" \
    -machine q35 \
    -m 512M \
    -cpu max \
    -smp 2 \
    -display none \
    -serial stdio \
    -no-reboot \
    -s -S \
    -drive if=pflash,format=raw,readonly=on,file="$OVMF_CODE" \
    -drive if=pflash,format=raw,file="$VARS" \
    -drive format=raw,file=fat:rw:"$ROOT/build/esp"
