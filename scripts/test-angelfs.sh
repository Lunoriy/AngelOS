#!/usr/bin/env bash
# AngelFS test suite.
#
#   scripts/test-angelfs.sh
#
# Two parts:
#   1. the host suite in libs/angelfs/tests, which formats fresh RAM images and
#      fresh image files under target/ and never touches a real disk;
#   2. when QEMU and OVMF are available, a real boot that runs `angelfs test`,
#      the same self-test in kernel memory, plus format/mount/unmount/fsck on
#      the freshly built test image.
set -uo pipefail

ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
export PATH="$HOME/.cargo/bin:$PATH"
cd "$ROOT"

echo "[angelfs] host image tests"
if ! cargo test -p angelfs --target x86_64-unknown-linux-gnu; then
    echo "[angelfs] FAIL: host image tests" >&2
    exit 1
fi

# shellcheck source=scripts/login-input.sh
. "$ROOT/scripts/login-input.sh"

# shellcheck source=scripts/emulator-env.sh
if ! . "$ROOT/scripts/emulator-env.sh" 2>/dev/null; then
    echo "[angelfs] QEMU/OVMF not available: in-kernel boot test skipped"
    exit 0
fi

if ! command -v parted >/dev/null 2>&1 || ! command -v mkfs.fat >/dev/null 2>&1 \
    || ! command -v mcopy >/dev/null 2>&1; then
    echo "[angelfs] parted/dosfstools/mtools not available: in-kernel boot test skipped"
    exit 0
fi

bash "$ROOT/scripts/build.sh" >/dev/null || exit 1
bash "$ROOT/scripts/make-image.sh" >/dev/null || exit 1

VARS="$ROOT/build/OVMF_VARS-angelfs.fd"
cp -f "$OVMF_VARS" "$VARS"
LOG="$ROOT/build/angelfs-boot.log"

echo "[angelfs] booting QEMU for the in-kernel self-test"
(
    sleep 9
    angel_first_boot
    sleep 2
    printf 'angelfs test\r'
    sleep 30
    printf 'angelfs format\r'
    sleep 5
    printf 'vfs mount /mnt\r'
    sleep 3
    printf 'mkdir /mnt/logs\r'
    sleep 2
    printf 'write /mnt/logs/boot ok\r'
    sleep 2
    printf 'cat /mnt/logs/boot\r'
    sleep 2
    printf 'angelfs fsck\r'
    sleep 3
    printf 'vfs unmount /mnt\r'
    sleep 3
    printf 'vfs mount /mnt\r'
    sleep 3
    printf 'cat /mnt/logs/boot\r'
    sleep 2
    printf 'vfs unmount /mnt\r'
    sleep 2
    printf 'echo ANGELFS_DONE\r'
    sleep 2
) | timeout 150 "$ANGEL_QEMU" \
    -machine q35 -m 512M -cpu max -smp 2 -display none \
    -chardev stdio,id=con,mux=off \
    -device isa-serial,iobase=0x3f8,irq=4,chardev=con \
    -no-reboot \
    -drive if=pflash,format=raw,readonly=on,file="$OVMF_CODE" \
    -drive if=pflash,format=raw,file="$VARS" \
    -drive format=raw,file="$ROOT/build/AngelOS-baremetal.img" \
    -monitor none >"$LOG" 2>&1

CLEAN="$ROOT/build/angelfs-boot-clean.log"
sed 's/\x1b\[[0-9;]*m//g' "$LOG" >"$CLEAN"

FAILED=0
expect() {
    if grep -qF -- "$1" "$CLEAN"; then
        echo "  ok    $1"
    else
        echo "  FAIL  missing: $1"
        FAILED=$((FAILED + 1))
    fi
}

expect "ANGELFS_DONE"
expect "[angelfs] test"
expect "checks, 0 failures: PASS"
expect "[angelfs] format"
expect "[angelfs] mount     /mnt"
expect "[angelfs] fsck      result: PASS (0 issues)"
expect "[angelfs] unmount   /mnt"
expect "[vfs] cat       /mnt/logs/boot (2 bytes)"

if [ "$FAILED" -ne 0 ]; then
    echo "[angelfs] FAILED: $FAILED boot assertions; log: $CLEAN" >&2
    exit 1
fi
echo "[angelfs] PASS: host suite and in-kernel self-test"
