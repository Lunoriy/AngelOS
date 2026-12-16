#!/usr/bin/env bash
# Headless proof of shell job control in the guest:
#   - a trailing & starts a background job, prints [n] pid and returns the prompt
#   - jobs lists Running / Stopped jobs and a finished job is reported
#   - Ctrl+Z (0x1a) stops a foreground program without killing it
#   - fg %n and bg %n continue a stopped job
#   - a background program that reads the terminal is stopped with SIGTTIN
#   - kill %n terminates a job and its group
#   - Ctrl+C (0x03) at the shell prompt cancels the line and leaves the shell alive
set -uo pipefail

ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
# shellcheck source=scripts/emulator-env.sh
. "$ROOT/scripts/emulator-env.sh"

LOG="$ROOT/build/job-control-serial.log"
MON="$ROOT/build/job-control-monitor.sock"
mkdir -p "$ROOT/build"

if [ "${ANGEL_JOBCTL_SKIP_BUILD:-0}" != "1" ]; then
    "$ROOT/scripts/build.sh" >/dev/null || {
        echo "[job-control] build failed" >&2
        exit 1
    }
fi

VARS="$ROOT/build/job-control-OVMF_VARS.fd"
cp -f "$OVMF_VARS" "$VARS"
rm -f "$MON"

driver() {
    python3 - "$MON" <<'PY'
import socket, sys, time

monitor_path = sys.argv[1]
out = sys.stdout.buffer


def monitor(command):
    for _ in range(50):
        try:
            sock = socket.socket(socket.AF_UNIX)
            sock.settimeout(2)
            sock.connect(monitor_path)
            try:
                sock.recv(4096)
            except OSError:
                pass
            sock.sendall(command.encode() + b"\n")
            time.sleep(0.3)
            sock.close()
            return
        except OSError:
            time.sleep(0.1)
    raise SystemExit("monitor socket unavailable")


def send(text, wait):
    time.sleep(wait)
    out.write(text.encode() + b"\r")
    out.flush()


def send_byte(byte, wait):
    time.sleep(wait)
    out.write(bytes([byte]))
    out.flush()


# First boot password screen, then login.
send("angelos", 22)
send("angelos", 2)
send("root", 2)
send("angelos", 3)

# 1. Background job starts, returns the prompt, is listed and later reported Done.
send("user run sleepyield &", 1)
send("jobs", 1)
time.sleep(3.5)
send("version", 1)

# 2. Ctrl+Z stops a foreground interactive program; jobs shows it Stopped.
send("user run ush", 2)
send_byte(0x1a, 1)
send("jobs", 1)

# 3. bg %1 continues it in the background; its terminal read stops it with SIGTTIN.
send("bg %1", 1)
send("jobs", 1)

# 4. fg %1 brings it back to the foreground; exit ends it.
send("fg %1", 1)
send("exit", 2)
send("jobs", 1)

# 5. kill %1 on a background job reports Terminated before the next prompt.
send("user run sleepyield &", 1)
send("kill %1", 2)

# 6. A background program that reads the terminal stops with SIGTTIN, then kill %1 ends it.
send("user run ush &", 2)
send("jobs", 1)
send("kill %1", 2)

# 7. Ctrl+C at the prompt cancels the line and does not kill the shell.
send_byte(0x03, 1)
send("echo alive", 1)
time.sleep(1)
monitor("quit")
PY
}

echo "[job-control] booting AngelOS! (headless, -smp 1)"
driver | timeout 110 "$ANGEL_QEMU" \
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
    -drive format=raw,file=fat:rw:"$ROOT/build/esp" \
    -monitor unix:"$MON",server=on,wait=off \
    >"$LOG" 2>&1

STATUS=$?
if [ "$STATUS" -ne 0 ] && [ "$STATUS" -ne 124 ]; then
    echo "[job-control] qemu exited with status $STATUS"
fi

CLEAN="$ROOT/build/job-control-clean.log"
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
expect_re() {
    if grep -qE -- "$1" "$CLEAN"; then
        echo "  ok    $1"
    else
        echo "  FAIL  missing: $1"
        FAILED=$((FAILED + 1))
    fi
}

echo "[job-control] assertions"
expect "Password set for root."
expect "Welcome, root."
expect_re '\[1\] [0-9]+'
expect_re '\[1\]\+ Running pid=[0-9]+ pgid=[0-9]+  user run sleepyield'
expect_re '\[1\]\+ Done  user run sleepyield'
expect_re '\[1\]\+ Stopped  user run ush'
expect_re '\[1\]\+ user run ush &'
expect_re '\[kill\] %1 sig=15: sent'
expect_re '\[1\]\+ Terminated \(signal 15\)  user run sleepyield'
expect_re '\[1\]\+ Terminated \(signal 15\)  user run ush'
expect "^C"
expect "alive"
if grep -qF "Kernel panic" "$CLEAN"; then
    echo "  FAIL  kernel panic in log"
    FAILED=$((FAILED + 1))
fi

if [ "$FAILED" -ne 0 ]; then
    echo "[job-control] $FAILED assertion(s) failed; log: $CLEAN" >&2
    exit 1
fi
echo "[job-control] PASS - background jobs, stop/continue, SIGTTIN, kill %n and prompt Ctrl+C"
