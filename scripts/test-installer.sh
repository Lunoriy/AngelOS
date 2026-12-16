#!/usr/bin/env bash
# End-to-end installer test:
#   1. build the installer image and a blank 128 MiB target,
#   2. boot the installer, refuse the boot disk, install to disk 1,
#   3. detach the installer and boot the installed target.
#
#   bash scripts/test-installer.sh
set -euo pipefail

ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
cd "$ROOT"
# shellcheck source=scripts/emulator-env.sh
. "$ROOT/scripts/emulator-env.sh"
# shellcheck source=scripts/login-input.sh
. "$ROOT/scripts/login-input.sh"

INSTALL_LOG="$ROOT/build/installer-test-install.log"
BOOT_LOG="$ROOT/build/installer-test-boot.log"
TARGET="$ROOT/build/installer-target.img"
BOOT2_LOG="$ROOT/build/installer-test-boot2.log"
FAILURES=0

check() {
    if grep -Fq "$1" "$2"; then
        printf '  ok    %s\n' "$1"
    else
        printf '  FAIL  %s\n' "$1"
        FAILURES=$((FAILURES + 1))
    fi
}

bash "$ROOT/scripts/make-installer.sh" >/dev/null
rm -f "$TARGET"
truncate -s 128M "$TARGET"
rm -f "$INSTALL_LOG" "$BOOT_LOG" "$BOOT2_LOG"

# The installer is disk 0, the blank target is disk 1. The explicit install 0
# must be refused because that is the installer's own boot media.
(
    sleep 8
    printf 'list\r'
    sleep 2
    printf 'install 0\r'
    sleep 2
    printf 'install 1\r'
    sleep 2
    printf 'ERASE\r'
    sleep 12
) | timeout 38 "$ANGEL_QEMU" \
    -machine q35 -m 512M -cpu max -smp 2 \
    -display none -serial stdio -monitor none -no-reboot \
    -drive if=pflash,format=raw,readonly=on,file="$OVMF_CODE" \
    -drive if=pflash,format=raw,file="$ROOT/build/OVMF_VARS.fd" \
    -drive if=ide,index=0,format=raw,file="$ROOT/build/AngelOS-installer.img" \
    -drive if=ide,index=1,format=raw,file="$TARGET" \
    >"$INSTALL_LOG" 2>&1 || true

tr -d '\r' <"$INSTALL_LOG" >"$INSTALL_LOG.clean"
check "[installer] disk 0      64 MiB | 131072 sectors | fixed | writable | BOOT DISK" "$INSTALL_LOG.clean"
check "[installer] disk 1      128 MiB | 262144 sectors | fixed | writable | target candidate" "$INSTALL_LOG.clean"
check "[installer] error       disk 0 is not a writable 128+ MiB target" "$INSTALL_LOG.clean"
check "[installer] verify      GPT primary+backup, FAT32, BOOTX64.EFI" "$INSTALL_LOG.clean"
check "KERNEL.ELF" "$INSTALL_LOG.clean"
check "[installer] install     disk 1: PASS" "$INSTALL_LOG.clean"

# Boot the installed disk alone: there is no installer and no host image.
(
    sleep 14
    # A fresh install has no root password: the first boot sets it, then logs in.
    angel_set_root_password
    angel_login
    printf 'mkdir /home/angel/keep\r'
    sleep 2
    printf 'useradd bob\r'
    sleep 1
    # useradd asks for the new password twice, with no echo.
    printf 'secret\r'
    sleep 1
    printf 'secret\r'
    sleep 2
    printf 'shutdown\r'
    sleep 3
) | timeout 35 "$ANGEL_QEMU" \
    -machine q35 -m 512M -cpu max -smp 2 \
    -display none -serial stdio -monitor none -no-reboot \
    -drive if=pflash,format=raw,readonly=on,file="$OVMF_CODE" \
    -drive if=pflash,format=raw,file="$ROOT/build/OVMF_VARS.fd" \
    -drive if=ide,index=0,format=raw,file="$TARGET" \
    >"$BOOT_LOG" 2>&1 || true

sed 's/\x1b\[[0-9;]*m//g' "$BOOT_LOG" >"$BOOT_LOG.clean"
check "[loader] file       KERNEL.ELF" "$BOOT_LOG.clean"
check "[loader] handoff    ExitBootServices" "$BOOT_LOG.clean"
check "[ boot ] ready" "$BOOT_LOG.clean"
check "root@angelos:/root#" "$BOOT_LOG.clean"
check "[ vfs ] store      AngelData" "$BOOT_LOG.clean"
check "[vfs] mkdir     /home/angel/keep" "$BOOT_LOG.clean"
check "[users] useradd   bob" "$BOOT_LOG.clean"

# A second boot of the installed target proves the directory is on the disk,
# not merely in the first boot's RAM.
(
    sleep 14
    angel_login
    printf 'ls /home/angel\r'
    sleep 2
    printf 'vfs info\r'
    sleep 1
    printf 'users\r'
    sleep 1
    printf 'shutdown\r'
    sleep 3
) | timeout 30 "$ANGEL_QEMU" \
    -machine q35 -m 512M -cpu max -smp 2 \
    -display none -serial stdio -monitor none -no-reboot \
    -drive if=pflash,format=raw,readonly=on,file="$OVMF_CODE" \
    -drive if=pflash,format=raw,file="$ROOT/build/OVMF_VARS.fd" \
    -drive if=ide,index=0,format=raw,file="$TARGET" \
    >"$BOOT2_LOG" 2>&1 || true
sed 's/\x1b\[[0-9;]*m//g' "$BOOT2_LOG" >"$BOOT2_LOG.clean"
check "[vfs] entry     keep" "$BOOT2_LOG.clean"
check "[users] account   bob" "$BOOT2_LOG.clean"
check "persistent on AngelData" "$BOOT2_LOG.clean"

if [ "$FAILURES" -ne 0 ]; then
    printf '[installer-test] %d check(s) failed\n' "$FAILURES" >&2
    printf '[installer-test] install log: %s\n' "$INSTALL_LOG" >&2
    printf '[installer-test] boot log: %s\n' "$BOOT_LOG" >&2
    exit 1
fi
printf '[installer-test] PASS - install, readback, detach and boot\n'
