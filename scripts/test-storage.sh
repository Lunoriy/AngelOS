#!/usr/bin/env bash
# Storage test: AHCI descriptor plan and real sector I/O.
#
#   bash scripts/test-storage.sh
#
# Two parts, both bounded:
#   1. host unit test of the PRDT plan (tests/ahci_prdt.rs, needs rustc only);
#   2. QEMU run that boots the kernel, types `block test` at the shell and
#      asserts that one sector and a full DMA page of eight sectors read, write
#      and read back through the fixed descriptor path with PRDTL 1.
#
# The QEMU part needs QEMU + OVMF; scripts/emulator-env.sh finds them.
set -uo pipefail

ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
mkdir -p "$ROOT/build"

FAILED=0
pass() { echo "  ok    $1"; }
fail() {
    echo "  FAIL  $1"
    FAILED=$((FAILED + 1))
}

# ---- 1. host unit test of the descriptor builder -------------------------
HOST_BIN="$ROOT/build/ahci_prdt_test"
echo "[storage] host unit test: tests/ahci_prdt.rs"
if command -v rustc >/dev/null 2>&1; then
    if rustc --edition 2021 --test "$ROOT/tests/ahci_prdt.rs" -o "$HOST_BIN" 2>"$ROOT/build/ahci_prdt_build.log"; then
        if "$HOST_BIN" >"$ROOT/build/ahci_prdt_test.log" 2>&1; then
            RESULT="$(grep -E '^test result:' "$ROOT/build/ahci_prdt_test.log")"
            echo "[storage] ${RESULT}"
            pass "host descriptor test: ${RESULT}"
        else
            cat "$ROOT/build/ahci_prdt_test.log"
            fail "host descriptor test reported failures"
        fi
    else
        cat "$ROOT/build/ahci_prdt_build.log"
        fail "host descriptor test did not compile"
    fi
else
    echo "[storage] rustc not found; host unit test skipped"
fi

# The installer plan: disk picker, GPT and FAT32 bytes, checksum and bound.
INSTALLER_BIN="$ROOT/build/installer_test"
echo "[storage] host unit test: tests/installer.rs"
if command -v rustc >/dev/null 2>&1; then
    if rustc --edition 2021 --test "$ROOT/tests/installer.rs" -o "$INSTALLER_BIN" 2>"$ROOT/build/installer_build.log"; then
        if "$INSTALLER_BIN" >"$ROOT/build/installer_test.log" 2>&1; then
            RESULT="$(grep -E '^test result:' "$ROOT/build/installer_test.log")"
            echo "[storage] ${RESULT}"
            pass "host installer test: ${RESULT}"
        else
            cat "$ROOT/build/installer_test.log"
            fail "host installer test reported failures"
        fi
    else
        cat "$ROOT/build/installer_build.log"
        fail "host installer test did not compile"
    fi
else
    echo "[storage] rustc not found; host installer test skipped"
fi

# ---- 2. QEMU sector test -------------------------------------------------
# shellcheck source=scripts/emulator-env.sh
if ! . "$ROOT/scripts/emulator-env.sh"; then
    echo "[storage] no QEMU/OVMF; the sector test was not run"
    if [ "$FAILED" -ne 0 ]; then
        exit 1
    fi
    exit 0
fi

echo "[storage] build"
"$ROOT/scripts/build.sh" >/dev/null || {
    echo "[storage] build failed" >&2
    exit 1
}

# Same device set as scripts/test.sh: boot from the real GPT/FAT image so the
# AHCI write path runs on a raw disk, and give the block layer an NVMe
# namespace so its self-test counts the two NVMe checks as well. A vvfat ESP
# answers WRITE DMA EXT with ABRT, which made the write check fail for the
# emulator's sake instead of the driver's.
"$ROOT/scripts/make-image.sh" >/dev/null || {
    echo "[storage] make-image failed" >&2
    exit 1
}
NVME_IMG="$ROOT/build/nvme-storage.img"
python3 - "$NVME_IMG" <<'IMGEOF'
import sys

with open(sys.argv[1], "wb") as image:
    image.write(bytes(8 * 1024 * 1024))
IMGEOF

LOG="$ROOT/build/storage-serial.log"
rm -f "$LOG"
CLEAN="$ROOT/build/storage-clean.log"
MON="$ROOT/build/storage-monitor.sock"
VARS="$ROOT/build/OVMF_VARS.fd"
cp -f "$OVMF_VARS" "$VARS"
rm -f "$MON"

TEST_LOG="$LOG"
TEST_CLEAN="$ROOT/build/storage-live.log"
# shellcheck source=scripts/testlib.sh
. "$ROOT/scripts/testlib.sh"

step() {
    TEST_STEP="$1"
    send_keys "$2"
    wait_for_prompt || {
        quit_qemu "$MON"
        exit 1
    }
}

driver() {
    # The image is fresh, so the one-time root password screen comes first and
    # the login prompt after it. Only then does the shell answer.
    TEST_STEP="root password and login"
    first_boot_login || {
        quit_qemu "$MON"
        exit 1
    }
    step "block info" "block info"
    step "block test" "block test"
    quit_qemu "$MON"
}

echo "[storage] booting AngelOS! (headless, -smp 1)"
driver | timeout 120 "$ANGEL_QEMU" \
    -machine q35 \
    -m 512M \
    -cpu max \
    -smp 1 \
    -display none \
    -chardev stdio,id=con \
    -device isa-serial,iobase=0x3f8,irq=4,chardev=con \
    -no-reboot \
    -drive if=pflash,format=raw,readonly=on,file="$OVMF_CODE" \
    -drive if=pflash,format=raw,file="$VARS" \
    -drive format=raw,file="$ROOT/build/AngelOS-baremetal.img" \
    -drive file="$NVME_IMG",if=none,format=raw,id=nvme0 \
    -device nvme,drive=nvme0,serial=ANGELNVME \
    -monitor unix:"$MON",server=on,wait=off \
    >"$LOG" 2>&1

sed 's/\x1b\[[0-9;]*m//g' "$LOG" >"$CLEAN"

echo "[storage] assertions"
expect() {
    if grep -qF -- "$1" "$CLEAN"; then
        pass "$1"
    else
        fail "missing: $1"
    fi
}

expect "Kernel initialization successful."
expect "to shell prompt"
# One sector and a whole DMA page through the fixed descriptor path: the entry
# count is 1 and the HBA reports all 4096 bytes for the eight-sector transfer.
expect "[ahci] transfer    8 sectors | prdtl 1 | prdbc 4096 | readback ok | refused 0 | plan rejects 0"
# Six block checks, eight DMA-pool checks and the two NVMe checks of the
# namespace above: the full set, not the reduced one a missing device leaves.
expect "[block] self-test  16 checks, 0 failures: PASS"

if [ "$FAILED" -ne 0 ]; then
    echo "[storage] $FAILED assertion(s) failed; log: $CLEAN" >&2
    exit 1
fi

echo "[storage] PASS - descriptor plan and real sector I/O agree"
