#!/usr/bin/env bash
# Fast headless boot test.
#
#   make smoke            or: bash scripts/smoke.sh
#
# Boots the kernel in QEMU, types a few commands over the serial console, and
# asserts on the serial log. It needs QEMU + OVMF and nothing else, so it works
# on a machine without parted, mtools or dosfstools. The run is bounded at
# about 30 seconds.
set -uo pipefail

ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
# shellcheck source=scripts/emulator-env.sh
. "$ROOT/scripts/emulator-env.sh"

LOG="$ROOT/build/smoke-serial.log"
MON="$ROOT/build/smoke-monitor.sock"
mkdir -p "$ROOT/build"

"$ROOT/scripts/build.sh" >/dev/null || {
    echo "[smoke] build failed" >&2
    exit 1
}

VARS="$ROOT/build/OVMF_VARS.fd"
cp -f "$OVMF_VARS" "$VARS"
rm -f "$MON"

# The driver types into QEMU stdin and quits the VM when the session is done.
driver() {
    python3 - "$MON" <<'PY'
import socket, sys, time

monitor_path = sys.argv[1]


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


# The first boot asks for a root password on the one-time setup screen, then
# for the login. `angelos` is the test value, not a shipped default.
for wait, command in ((20, "angelos"), (2, "angelos"), (2, "root"),
                      (2, "angelos"), (3, "version"), (2, "vfs test"),
                      (2, "heap test"), (2, "ls /tmp"), (2, "user run ipc_probe"),
                      (2, "user run ipc_crash"), (2, "user run ipc_probe"),
                      (2, "version"), (2, "user run ush"),
                      (3, "hello"), (2, "exit")):
    time.sleep(wait)
    sys.stdout.write(command + "\r")
    sys.stdout.flush()
time.sleep(2)
monitor("quit")
PY
}

echo "[smoke] booting AngelOS! (headless, -smp 1)"
driver | timeout 60 "$ANGEL_QEMU" \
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

CLEAN="$ROOT/build/smoke-clean.log"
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

# Some kernel lines pad their columns with several spaces, so match them as
# regular expressions with flexible whitespace.
expect_re() {
    if grep -qE -- "$1" "$CLEAN"; then
        echo "  ok    $1"
    else
        echo "  FAIL  missing: $1"
        FAILED=$((FAILED + 1))
    fi
}

echo "[smoke] assertions"
expect "firmware released"
expect "Kernel initialization successful."
expect "to shell prompt"
expect "AngelOS! 0.1.0"
expect "[ipc] handle protocol, malformed input, mmap quota: PASS"
expect "[ipc] crash probe has open PTY handle"
expect "Password set for root."
expect "Welcome, root."
expect "angelos login: "
expect_re "\\[vfs\\] self-test +85 checks, 0 failures: PASS"
expect_re "\\[heap\\] self-test +50 checks: PASS"
expect_re "\\[vfs\\] list +/tmp"
expect "ush [US] root@angelos:"
expect "Hello AngelOS! from Ring 3"

if [ "$FAILED" -ne 0 ]; then
    echo "[smoke] $FAILED assertion(s) failed; log: $CLEAN" >&2
    exit 1
fi

echo "[smoke] PASS - the kernel booted, answered the shell and passed its self-tests"
