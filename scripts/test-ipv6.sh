#!/usr/bin/env bash
# IPv6 proof: host tests, then one headless QEMU boot with user-mode networking.
#
#   scripts/test-ipv6.sh
#
# The QEMU boot uses `restrict=on`, so the guest cannot reach the public
# internet. It proves the link-local address after DAD, a global address from a
# router advertisement, Neighbor Solicitation/Advertisement to the fixed
# host-side address fec0::2 and three ICMPv6 echo replies from that address.
# This is emulator evidence, not hardware.
set -uo pipefail

ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
export PATH="$HOME/.cargo/bin:$PATH"
mkdir -p "$ROOT/build"

HOST_FAILED=0

echo "[test] building host DNS tests"
rustc --edition 2021 --crate-name angeldns --crate-type rlib \
    "$ROOT/libs/angeldns/src/lib.rs" -o "$ROOT/build/libangeldns.rlib" || exit 1
rustc --edition 2021 --test "$ROOT/tests/dns.rs" \
    --extern angeldns="$ROOT/build/libangeldns.rlib" \
    -o "$ROOT/build/dns_test" || exit 1
echo "[test] host DNS tests"
"$ROOT/build/dns_test" || HOST_FAILED=1

echo "[test] building host IPv6 tests"
rustc --edition 2021 --test "$ROOT/tests/ipv6.rs" \
    -o "$ROOT/build/ipv6_test" || exit 1
echo "[test] host IPv6 tests"
"$ROOT/build/ipv6_test" || HOST_FAILED=1

if [ "$HOST_FAILED" -ne 0 ]; then
    echo "[test] host tests failed" >&2
    exit 1
fi

echo "[test] building kernel and loader"
"$ROOT/scripts/build.sh" >"$ROOT/build/ipv6-build.log" 2>&1 || {
    echo "[test] build failed; see $ROOT/build/ipv6-build.log" >&2
    exit 1
}

# shellcheck source=scripts/emulator-env.sh
. "$ROOT/scripts/emulator-env.sh"

LOG="$ROOT/build/ipv6-serial.log"
CLEAN="$ROOT/build/ipv6-serial-clean.log"
VARS="$ROOT/build/OVMF_VARS_ipv6.fd"
cp -f "$OVMF_VARS" "$VARS"
CPUS="${ANGEL_TEST_CPUS:-2}"

echo "[test] IPv6 boot with an Intel e1000 (QEMU user-mode network, restrict=on, 30 s cap)"
timeout 30 "$ANGEL_QEMU" \
    -machine q35 \
    -m 512M \
    -cpu max \
    -smp "$CPUS" \
    -display none \
    -serial file:"$LOG" \
    -netdev user,id=net0,restrict=on \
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

sed 's/\x1b\[[0-9;]*m//g' "$LOG" >"$CLEAN"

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

expect_pattern() {
    if grep -Eq -- "$2" "$1"; then
        echo "  ok    matches: $2"
        PASSED=$((PASSED + 1))
    else
        echo "  FAIL  no match: $2"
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

echo "[test] IPv6 boot assertions"
expect "$CLEAN" "Kernel initialization successful."
expect_pattern "$CLEAN" '\[net\] self-test  [0-9]+ checks, 0 failures: PASS'
expect "$CLEAN" "[net6] dad        fe80::5054:ff:fe12:3456/64 | passed"
expect "$CLEAN" "[net6] global     fec0::5054:ff:fe12:3456/64 | router advertisement"
expect "$CLEAN" "[net6] router     fe80::2 | router advertisement"
expect_pattern "$CLEAN" '\[net6\] ndp        fec0::2 -> 52:56:00:00:00:02 \| resolved \| ns [1-9][0-9]* na [1-9][0-9]*'
expect_pattern "$CLEAN" '\[net6\] ping6      fec0::2 \| 3/3 replies \| rtt [0-9]+ us \| 0 timeouts'
expect_absent "$CLEAN" "FAIL"

echo "[test] $PASSED assertions passed, $FAILED failed"
if [ "$FAILED" -ne 0 ]; then
    echo "[test] log: $CLEAN" >&2
    exit 1
fi
echo "[test] PASS - DAD, RA, neighbor discovery and three ICMPv6 echoes over IPv6"
