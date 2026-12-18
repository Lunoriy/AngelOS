#!/usr/bin/env bash
# AngelFS test suite.
#
#   scripts/test-angelfs.sh
#
# Two parts:
#   1. the host suite in libs/angelfs/tests, which formats fresh RAM images and
#      fresh image files under target/ and never touches a real disk;
#   2. when QEMU and OVMF are available, a real boot that runs `angelfs test`,
#      the same self-test in kernel memory, format/mount/unmount/fsck on the
#      test image, the page-cache probes and a second boot to read synced data.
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
rm -f "$LOG"
(
    for _ in $(seq 1 240); do
        if grep -qF "New password:" "$LOG" 2>/dev/null; then
            break
        fi
        sleep 0.25
    done
    sleep 0.5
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
    printf 'cache\r'
    sleep 2
    printf 'cat /mnt/logs/boot\r'
    sleep 2
    printf 'cache\r'
    sleep 2
    printf 'cat /mnt/logs/boot\r'
    sleep 2
    printf 'cache\r'
    sleep 2
    printf 'linux-run /system/bin/linux-probe --sync /mnt/logs/sync-probe\r'
    sleep 4
    printf 'cache\r'
    sleep 2
    printf 'vfs unmount /mnt\r'
    sleep 2
    printf 'echo ANGELFS_DONE\r'
    sleep 2
) | timeout 190 "$ANGEL_QEMU" \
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
expect "[cache] pages     0 used / 64 | 0 dirty | 0 hits | 0 misses"
expect "[cache] pages     1 used / 64 | 0 dirty | 0 hits | 1 misses"
expect "[cache] pages     1 used / 64 | 0 dirty | 1 hits | 1 misses"
expect "linux-probe: sync fsync=0"
expect "linux-probe: sync read 25"
expect "linux-probe: sync PASS"
expect "[cache] pages     2 used / 64 | 0 dirty"

echo "[angelfs] booting QEMU for the fresh-boot persistence check"
VARS_B="$ROOT/build/OVMF_VARS-angelfs-boot.log"
LOG_B="$ROOT/build/angelfs-reboot.log"
CLEAN_B="$ROOT/build/angelfs-reboot-clean.log"
cp -f "$OVMF_VARS" "$VARS_B"
rm -f "$LOG_B"
(
    for _ in $(seq 1 240); do
        if grep -qF "angelos login:" "$LOG_B" 2>/dev/null; then
            break
        fi
        sleep 0.25
    done
    sleep 0.5
    angel_login
    sleep 2
    printf 'vfs mount /mnt\r'
    sleep 3
    printf 'cat /mnt/logs/sync-probe\r'
    sleep 2
    printf 'cache\r'
    sleep 2
    printf 'vfs unmount /mnt\r'
    sleep 2
    printf 'echo ANGELFS_REBOOT_DONE\r'
    sleep 2
) | timeout 70 "$ANGEL_QEMU" \
    -machine q35 -m 512M -cpu max -smp 2 -display none \
    -chardev stdio,id=con,mux=off \
    -device isa-serial,iobase=0x3f8,irq=4,chardev=con \
    -no-reboot \
    -drive if=pflash,format=raw,readonly=on,file="$OVMF_CODE" \
    -drive if=pflash,format=raw,file="$VARS_B" \
    -drive format=raw,file="$ROOT/build/AngelOS-baremetal.img" \
    -monitor none >"$LOG_B" 2>&1
sed 's/\x1b\[[0-9;]*m//g' "$LOG_B" >"$CLEAN_B"

expect_reboot() {
    if grep -qF -- "$1" "$CLEAN_B"; then
        echo "  ok    $1"
    else
        echo "  FAIL  missing: $1"
        FAILED=$((FAILED + 1))
    fi
}
expect_reboot "ANGELFS_REBOOT_DONE"
expect_reboot "linux-probe sync payload"
expect_reboot "[vfs] cat       /mnt/logs/sync-probe (25 bytes)"

if [ "$FAILED" -ne 0 ]; then
    echo "[angelfs] FAILED: $FAILED boot assertions; logs: $CLEAN $CLEAN_B" >&2
    exit 1
fi
echo "[angelfs] PASS: host suite and in-kernel self-test"
