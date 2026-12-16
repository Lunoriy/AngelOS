#!/usr/bin/env bash
# Boot AngelOS! in QEMU + OVMF with the ANGEL console on the terminal.
#
#   scripts/run.sh              interactive
#   ANGEL_CPUS=4 ANGEL_MEM=1G scripts/run.sh
#
# Exit with Ctrl+A X (QEMU monitor) or the shell's `shutdown` command.
set -euo pipefail

ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
# shellcheck source=scripts/emulator-env.sh
. "$ROOT/scripts/emulator-env.sh"

CPUS="${ANGEL_CPUS:-4}"
MEM="${ANGEL_MEM:-512M}"
CPU_MODEL="${ANGEL_CPU:-max}"

"$ROOT/scripts/build.sh" >/dev/null
echo "[run] qemu     $ANGEL_QEMU"
echo "[run] firmware $OVMF_CODE"
echo "[run] cpu      $CPU_MODEL x$CPUS, $MEM"
echo "[run] console  serial (ANGEL TERMINAL, stage 1)"
echo

# Keep a writable vars copy: OVMF rewrites it on every boot.
VARS="$ROOT/build/OVMF_VARS.fd"
mkdir -p "$ROOT/build"
if [ ! -f "$VARS" ] || [ "$(stat -c%s "$VARS")" != "$(stat -c%s "$OVMF_VARS")" ]; then
    cp "$OVMF_VARS" "$VARS"
fi

exec "$ANGEL_QEMU" \
    -machine q35 \
    -m "$MEM" \
    -cpu "$CPU_MODEL" \
    -smp "$CPUS" \
    -display "${ANGEL_DISPLAY:-none}" \
    -serial stdio \
    -no-reboot \
    -drive if=pflash,format=raw,readonly=on,file="$OVMF_CODE" \
    -drive if=pflash,format=raw,file="$VARS" \
    -drive format=raw,file=fat:rw:"$ROOT/build/esp"
