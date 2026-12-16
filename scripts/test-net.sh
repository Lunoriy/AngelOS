#!/usr/bin/env bash
# Headless network test: QEMU user-mode networking, one Intel e1000, DHCP lease.
#
#   scripts/test-net.sh
#
# Two boots, both without shell input — the network slice reports from the boot
# log, like the other subsystem self-tests:
#   1. with `-netdev user` and `-device e1000`: parser suite and the background
#      DHCP client, which adopts 10.0.2.15/24 gw 10.0.2.2 from QEMU's slirp.
#   2. with `-nic none`: the boot log must report the absent adapter and an
#      unavailable stack, and nothing may fail.
#
# The lease comes from QEMU's user-mode network stack, not from a real server.
# This is emulator evidence, not hardware. `scripts/test-dhcp.sh` adds the
# shell `ip` and DNS lookup proof in 30 seconds.
set -uo pipefail

ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
# shellcheck source=scripts/emulator-env.sh
. "$ROOT/scripts/emulator-env.sh"

LOG="$ROOT/build/net-serial.log"
CLEAN="$ROOT/build/net-serial-clean.log"
NONIC_LOG="$ROOT/build/net-nonic-serial.log"
NONIC_CLEAN="$ROOT/build/net-nonic-serial-clean.log"
mkdir -p "$ROOT/build"

"$ROOT/scripts/build.sh" >/dev/null || exit 1

VARS="$ROOT/build/OVMF_VARS.fd"
cp -f "$OVMF_VARS" "$VARS"
CPUS="${ANGEL_TEST_CPUS:-2}"

echo "[test] network boot with an Intel e1000 (QEMU user-mode network)"
timeout 40 "$ANGEL_QEMU" \
    -machine q35 \
    -m 512M \
    -cpu max \
    -smp "$CPUS" \
    -display none \
    -serial file:"$LOG" \
    -netdev user,id=net0 \
    -device e1000,netdev=net0,mac=52:54:00:12:34:56 \
    -no-reboot \
    -drive if=pflash,format=raw,readonly=on,file="$OVMF_CODE" \
    -drive if=pflash,format=raw,file="$VARS" \
    -drive format=raw,file=fat:rw:"$ROOT/build/esp" \
    </dev/null >/dev/null 2>&1
STATUS=$?
# The guest stays in the shell, so the timeout is the normal end of the run.
if [ "$STATUS" -ne 124 ]; then
    echo "[test] qemu exited with status $STATUS" >&2
fi

# `-nic none` suppresses QEMU's default user-mode NIC, so this boot really has
# no network device.
echo "[test] second boot without a NIC"
timeout 30 "$ANGEL_QEMU" \
    -machine q35 \
    -m 512M \
    -cpu max \
    -smp "$CPUS" \
    -display none \
    -serial file:"$NONIC_LOG" \
    -nic none \
    -no-reboot \
    -drive if=pflash,format=raw,readonly=on,file="$OVMF_CODE" \
    -drive if=pflash,format=raw,file="$VARS" \
    -drive format=raw,file=fat:rw:"$ROOT/build/esp" \
    </dev/null >/dev/null 2>&1

sed 's/\x1b\[[0-9;]*m//g' "$LOG" >"$CLEAN"
sed 's/\x1b\[[0-9;]*m//g' "$NONIC_LOG" >"$NONIC_CLEAN"

PASSED=0
FAILED=0

expect() {
    if grep -qF -- "$2" "$1"; then
        echo "  ok    $2"
        PASSED=$((PASSED + 1))
    else
        echo "  FAIL  missing: $2"
        FAILED=$((FAILED + 1))
    fi
}

expect_absent() {
    if grep -qF -- "$2" "$1"; then
        echo "  FAIL  unexpected: $2"
        FAILED=$((FAILED + 1))
    else
        echo "  ok    absent: $2"
        PASSED=$((PASSED + 1))
    fi
}

expect_pattern() {
    if grep -Eq -- "$2" "$1"; then
        echo "  ok    matches: $2"
        PASSED=$((PASSED + 1))
    else
        echo "  FAIL  no match: $2"
        FAILED=$((FAILED + 1))
    fi
}

echo "[test] NIC boot assertions"
expect "$CLEAN" "Kernel initialization successful."
expect "$CLEAN" "[ net ] adapter    Intel 8086:100e"
expect "$CLEAN" "[ net ] link       mac 52:54:00:12:34:56 | link yes"
expect "$CLEAN" "interrupts masked, receive polled"
expect "$CLEAN" "[ net ] config     0.0.0.0/0 gw 0.0.0.0 (default)"
expect "$CLEAN" "[ net ] stack      ethernet + arp + ipv4 + icmp echo | ready"
expect "$CLEAN" "[dhcp] start      DISCOVER"
expect_pattern "$CLEAN" '\[dhcp\] lease +10\.0\.2\.15/24 gw 10\.0\.2\.2 dns 10\.0\.2\.3 \| server 10\.0\.2\.2 \| lease 86400 s'
expect_pattern "$CLEAN" '\[net\] self-test  [0-9]+ checks, 0 failures: PASS'
expect_absent "$CLEAN" "[dhcp] fallback"
expect_absent "$CLEAN" "FAIL"
expect_absent "$CLEAN" "[ net ] stack      unavailable"

echo "[test] no-NIC boot assertions"
expect "$NONIC_CLEAN" "[ net ] adapter    none | no supported NIC (Intel e1000) in the PCI table"
expect "$NONIC_CLEAN" "[ net ] stack      unavailable: no supported NIC"
expect_pattern "$NONIC_CLEAN" '\[net\] self-test  [0-9]+ checks, 0 failures: PASS'
expect_absent "$NONIC_CLEAN" "[net] live"
expect_absent "$NONIC_CLEAN" "[dhcp] start"
expect "$NONIC_CLEAN" "Kernel initialization successful."

echo "[test] $PASSED assertions passed, $FAILED failed"
if [ "$FAILED" -ne 0 ]; then
    echo "[test] logs: $CLEAN $NONIC_CLEAN" >&2
    exit 1
fi
echo "[test] PASS - e1000 brought up and the background DHCP lease was adopted"
