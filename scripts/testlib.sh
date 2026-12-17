#!/usr/bin/env bash
# Helpers for the boot tests: wait for what the guest printed instead of
# sleeping for a fixed time. Source this file after setting TEST_LOG to the
# serial log. TEST_CLEAN, TEST_WINDOW and TEST_PROMPT_TIMEOUT may be set first.

: "${TEST_LOG:?TEST_LOG must name the serial log}"

# Byte offset in the cleaned log where the next wait starts.
TEST_WAIT_CURSOR="${TEST_WAIT_CURSOR:-0}"

# Seconds a single prompt wait may take before the step fails.
TEST_PROMPT_TIMEOUT="${TEST_PROMPT_TIMEOUT:-120}"

# Cleaned copy of the log that the helpers read.
TEST_CLEAN="${TEST_CLEAN:-${TEST_LOG}.clean}"

# Slice of the cleaned log after TEST_WAIT_CURSOR.
TEST_WINDOW="${TEST_WINDOW:-${TEST_CLEAN}.window}"

# The kernel shell prompt after the colour codes are gone: user@angelos:cwd# or $.
TEST_PROMPT_PATTERN='[[:alnum:]_.-]+@angelos:[^[:space:]]*[#$] '

# Print the timeout message for the step and the last 20 lines of the log.
testlib_timeout() {
    printf '[test] timeout in step %s after %ss waiting for: %s\n' \
        "${TEST_STEP:-unknown}" "$2" "$1" >&2
    printf '[test] last 20 lines of %s:\n' "$TEST_LOG" >&2
    tail -n 20 "$TEST_CLEAN" >&2 || true
}

# Poll TEST_LOG until the pattern appears; return 1 after the timeout with the last 20 lines.
# The cursor advances only past the matched text, so later output that arrived
# in the same poll window (for example the login prompt right after a status
# line) stays in the next window instead of being skipped.
wait_for() {
    local pattern="$1" timeout="$2" deadline now hit offset text bytes
    deadline=$(( $(date +%s) + timeout ))
    while :; do
        if [ -f "$TEST_LOG" ]; then
            sed 's/\x1b\[[0-9;]*m//g' "$TEST_LOG" >"$TEST_CLEAN"
            tail -c "+$((TEST_WAIT_CURSOR + 1))" "$TEST_CLEAN" >"$TEST_WINDOW"
            hit="$(LC_ALL=C grep -aboE -m 1 -- "$pattern" "$TEST_WINDOW" 2>/dev/null | sed -n '1p')"
            if [ -n "$hit" ]; then
                offset="${hit%%:*}"
                text="${hit#*:}"
                bytes="$(printf '%s' "$text" | wc -c)"
                TEST_WAIT_CURSOR=$((TEST_WAIT_CURSOR + offset + bytes))
                return 0
            fi
        fi
        now=$(date +%s)
        if [ "$now" -ge "$deadline" ]; then
            testlib_timeout "$pattern" "$timeout"
            return 1
        fi
        sleep 0.1
    done
}

# Wait for the next shell prompt the kernel prints; return 1 on timeout.
wait_for_prompt() {
    wait_for "$TEST_PROMPT_PATTERN" "$TEST_PROMPT_TIMEOUT"
}

# Seconds to wait for the login screen; the first boot does a password hash.
TEST_LOGIN_TIMEOUT="${TEST_LOGIN_TIMEOUT:-180}"

# Wait for the login prompt the kernel prints in front of the shell.
wait_for_login() {
    wait_for 'angelos login: ' "$TEST_LOGIN_TIMEOUT"
}

# Type the user name and the password at the login prompt, then wait for the
# shell prompt. The value is the test password from scripts/login-input.sh.
login_root() {
    wait_for_login || return 1
    send_keys "root"
    wait_for 'Password: ' 60 || return 1
    send_keys "angelos"
    wait_for_prompt
}

# A fresh image has no root password, so it prints the one-time setup screen
# before the login. Set the password there, then log in with it.
first_boot_login() {
    wait_for 'New password: ' "$TEST_LOGIN_TIMEOUT" || return 1
    send_keys "angelos"
    wait_for 'Retype new password: ' 60 || return 1
    send_keys "angelos"
    wait_for 'Password set for root.' 120 || return 1
    login_root
}

# Type one line at the serial console; the carriage return is added here.
send_keys() {
    printf '%s\r' "$1"
}

# Report whether the cleaned log holds the answer to a previous send_keys.
expect_output() {
    if grep -qF -- "$1" "$TEST_CLEAN"; then
        echo "  ok    $1"
    else
        echo "  FAIL  missing: $1"
        FAILED=$((FAILED + 1))
    fi
}

# Ask the QEMU monitor at this socket to quit; give up after about five seconds.
quit_qemu() {
    python3 - "$1" <<'PY'
import socket, sys, time

for _ in range(50):
    try:
        monitor = socket.socket(socket.AF_UNIX)
        monitor.settimeout(1)
        monitor.connect(sys.argv[1])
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
PY
}
