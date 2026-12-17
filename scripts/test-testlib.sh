#!/usr/bin/env bash
# Self test for scripts/testlib.sh. Grows a log in the background, shows one
# wait that succeeds and one that times out. No QEMU is needed.
set -uo pipefail

ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
mkdir -p "$ROOT/build"

TEST_LOG="$ROOT/build/testlib-serial.log"
TEST_CLEAN="$ROOT/build/testlib-serial-clean.log"
TEST_WINDOW="$ROOT/build/testlib-serial-window.log"
: >"$TEST_LOG"
# shellcheck source=scripts/testlib.sh
. "$ROOT/scripts/testlib.sh"

FAILED=0

(
    sleep 0.5
    printf 'AngelOS! ready\n'
    sleep 0.5
    printf 'root@angelos:/# '
    sleep 1
    printf 'answer: 42\nroot@angelos:/# '
) >>"$TEST_LOG" &
GROW_PID=$!

printf '[test-testlib] success case: wait for the shell prompt\n'
if wait_for_prompt; then
    echo '  ok    wait_for_prompt found the prompt'
else
    echo '  FAIL  wait_for_prompt missed the prompt'
    FAILED=$((FAILED + 1))
fi

printf '[test-testlib] success case: wait for the answer\n'
if wait_for 'answer: 42' 5; then
    echo '  ok    wait_for found the answer'
else
    echo '  FAIL  wait_for missed the answer'
    FAILED=$((FAILED + 1))
fi

printf '[test-testlib] timeout case: wait for text that never appears\n'
TEST_STEP="test-testlib timeout"
START=$(date +%s)
if wait_for 'never printed' 1; then
    echo '  FAIL  wait_for returned success for a missing pattern'
    FAILED=$((FAILED + 1))
else
    echo "  ok    wait_for returned 1 after $(( $(date +%s) - START ))s"
fi

# Two lines printed together: the first wait must consume only its own match,
# so the second wait still sees the prompt that followed in the same window.
printf 'Password set for root.\r\nangelos login: ' >>"$TEST_LOG"
if wait_for 'Password set for root\.' 2 && wait_for 'angelos login: ' 2; then
    echo '  ok    wait_for kept later output in the same window'
else
    echo '  FAIL  wait_for skipped output after its match'
    FAILED=$((FAILED + 1))
fi

wait "$GROW_PID" 2>/dev/null || true

if [ "$FAILED" -ne 0 ]; then
    echo "[test-testlib] $FAILED check(s) failed" >&2
    exit 1
fi

echo "[test-testlib] PASS - waiting works and a timeout fails"
