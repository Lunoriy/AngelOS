#!/usr/bin/env bash
# Fault-safety test: a machine with more than 1 GiB of RAM and 4 vCPUs.
#
#   scripts/test-fault.sh
#   ANGEL_FAULT_MEM=2G ANGEL_FAULT_CPUS=4 scripts/test-fault.sh
#
# Proves three things on real emulated hardware:
#   1. the kernel maps and touches RAM above 1 GiB,
#   2. a process address space can be built while that RAM exists,
#   3. a deliberate page fault prints cpu, vector, error, RIP, RSP and CR2 on
#      that CPU's own IST stack.
# The last step halts the kernel by design, so QEMU is stopped from the monitor
# once the fatal line is on the serial log.
set -uo pipefail

ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
# shellcheck source=scripts/emulator-env.sh
. "$ROOT/scripts/emulator-env.sh"
# shellcheck source=scripts/login-input.sh
. "$ROOT/scripts/login-input.sh"

LOG="$ROOT/build/fault.log"
CLEAN="$ROOT/build/fault-clean.log"
mkdir -p "$ROOT/build"

MEM="${ANGEL_FAULT_MEM:-1536M}"
CPUS="${ANGEL_FAULT_CPUS:-4}"

"$ROOT/scripts/build.sh" >/dev/null || exit 1

VARS="$ROOT/build/OVMF_VARS.fd"
cp -f "$OVMF_VARS" "$VARS"
MON="$ROOT/build/fault-monitor.sock"
rm -f "$MON"

echo "[fault] booting AngelOS! (headless, $CPUS vCPUs, $MEM)"

(
    sleep 25
    angel_set_root_password
    angel_login
    printf 'arch\r'
    sleep 3
    printf 'user run fault\r'
    sleep 6
    printf 'vm fault\r'
    sleep 6
    python3 - "$MON" "$LOG" <<'PY'
import socket, sys, time
path, log_path = sys.argv[1], sys.argv[2]
found = False
for _ in range(600):
    try:
        data = open(log_path, "rb").read()
    except OSError:
        data = b""
    if b"fatal: stage 2 has no fault recovery" in data:
        found = True
        break
    time.sleep(0.1)
for _ in range(50):
    try:
        monitor = socket.socket(socket.AF_UNIX)
        monitor.settimeout(1)
        monitor.connect(path)
        try:
            monitor.recv(4096)
        except OSError:
            pass
        monitor.sendall(b"quit\r\n")
        time.sleep(0.5)
        monitor.close()
        break
    except OSError:
        time.sleep(0.1)
sys.exit(0 if found else 1)
PY
) | timeout 420 "$ANGEL_QEMU" \
    -machine q35 \
    -m "$MEM" \
    -cpu max \
    -smp "$CPUS" \
    -display none \
    -serial stdio \
    -no-reboot \
    -drive if=pflash,format=raw,readonly=on,file="$OVMF_CODE" \
    -drive if=pflash,format=raw,file="$VARS" \
    -drive format=raw,file=fat:rw:"$ROOT/build/esp" \
    -monitor unix:"$MON",server=on,wait=off \
    >"$LOG" 2>&1

sed 's/\x1b\[[0-9;]*m//g' "$LOG" >"$CLEAN"

FAILED=0
expect() {
    if ! grep -qF -- "$1" "$CLEAN"; then
        echo "  FAIL  missing: $1"
        FAILED=$((FAILED + 1))
    else
        echo "  ok    $1"
    fi
}

expect_absent() {
    if grep -qF -- "$1" "$CLEAN"; then
        echo "  FAIL  unexpected: $1"
        FAILED=$((FAILED + 1))
    else
        echo "  ok    absent: $1"
    fi
}

echo "[fault] assertions"
# The machine really has more than 1 GiB and the kernel sees it.
expect "[ mem  ] allocator"
expect "393216 frames (1536 MiB)"
# The boot-time self test: a frame above 1 GiB is identity-mapped, written and
# read back, and a process address space exists while that RAM is present.
expect "[vm ] self test   RAM 1536 MiB"
expect "above 1 GiB: write/read PASS"
expect "[vm ] user space   root 0x"
expect "mapped in the user window"
# Per-CPU exception stacks: both CPUs print their own stack tops and the checks
# include "no IST stack is shared between cpu 0 and cpu 1".
expect "[vm ] ist stacks  cpu 0 df 0x"
expect "[vm ] high memory test 7 checks: PASS"
# The classic view from the shell still shows the double-fault stack.
expect "double-fault stack, active"
# Ring-3 fault: reports the CPU that ran the process, then kills only it. The
# RIP proves that ring-3 code built for the 512 GiB window really ran.
expect "[user] fault     cpu=0 vector 14 error=0x7 rip=0x8000000"
expect "[user] fault FAIL"
# Kernel page fault: full report with CR2 on that CPU's IST4 stack.
expect "[fault] exception 14 (page fault)"
expect "[fault] cpu=0 vector=14 error=0x0 ist=4"
expect "[fault] rip=0x000000"
expect "rsp=0x000000"
expect "[fault] cr2=0xffff900000000000"
expect "cpu 0 IST4 stack"
expect "fatal: stage 2 has no fault recovery"
expect_absent "kernel panic"
expect_absent "double fault"

if [ "$FAILED" -ne 0 ]; then
    echo "[fault] $FAILED assertion(s) failed; log: $CLEAN" >&2
    exit 1
fi

echo "[fault] PASS - RAM above 1 GiB usable, per-CPU IST stacks, full fault report"
