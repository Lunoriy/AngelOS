#!/usr/bin/env bash
# Boot AngelOS! under OVMF/QEMU with a QEMU user-network NIC, run
# `linux-run /system/bin/socket-probe` over the serial console, and save the
# proof transcript. The guest probe talks to host echo servers on 10.0.2.2 and
# to a host client through QEMU hostfwd; it needs no public internet.
#
# The probe itself has a 30 second limit from the moment the command is typed.
#
#   timeout 180 bash scripts/socket-probe-proof.sh
#
# Output: build/socket-probe-proof/serial.log (raw serial output)
#         build/socket-probe-proof/serial-clean.log (ANSI stripped)
#         build/socket-probe-proof/helper.log (host echo server log)
set -euo pipefail

ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"

# shellcheck source=scripts/emulator-env.sh
if ! . "$ROOT/scripts/emulator-env.sh"; then
    echo "[socket-probe-proof] QEMU/OVMF not available in this environment; proof not run." >&2
    echo "[socket-probe-proof] install qemu-system-x86 and ovmf, or run: python3 scripts/fetch-emulator.py" >&2
    exit 1
fi

OUT="$ROOT/build/socket-probe-proof"
LOG="$OUT/serial.log"
CLEAN="$OUT/serial-clean.log"
HELPER_LOG="$OUT/helper.log"
MON="$OUT/monitor.sock"
VARS="$OUT/OVMF_VARS.fd"
mkdir -p "$OUT"

if [ "${ANGEL_SKIP_BUILD:-0}" != "1" ]; then
    if ! bash "$ROOT/scripts/build.sh" >"$OUT/build.log" 2>&1; then
        echo "[socket-probe-proof] build failed; see $OUT/build.log" >&2
        tail -n 20 "$OUT/build.log" >&2 || true
        exit 1
    fi
fi
if [ ! -f "$ROOT/build/esp/EFI/BOOT/KERNEL.ELF" ]; then
    echo "[socket-probe-proof] missing build/esp/EFI/BOOT/KERNEL.ELF; run scripts/build.sh first" >&2
    exit 1
fi

rm -f "$MON" "$VARS" "$LOG" "$CLEAN" "$HELPER_LOG"
cp -f "$OVMF_VARS" "$VARS"

python3 "$ROOT/scripts/socket-echo-server.py" --guest-wait 120 >"$HELPER_LOG" 2>&1 &
HELPER_PID=$!
cleanup_helper() {
    if [ -n "${HELPER_PID:-}" ]; then
        kill "$HELPER_PID" 2>/dev/null || true
        wait "$HELPER_PID" 2>/dev/null || true
        HELPER_PID=""
    fi
}
trap cleanup_helper EXIT INT TERM
for _ in $(seq 1 30); do
    grep -qF "socket-echo: ready" "$HELPER_LOG" 2>/dev/null && break
    sleep 0.1
done
if ! grep -qF "socket-echo: ready" "$HELPER_LOG" 2>/dev/null; then
    echo "[socket-probe-proof] host echo helper did not become ready" >&2
    cat "$HELPER_LOG" >&2 || true
    exit 1
fi

set +e
python3 - "$ROOT" "$LOG" "$MON" "$VARS" "$ANGEL_QEMU" "$OVMF_CODE" <<'PY'
import pathlib
import re
import socket
import subprocess
import sys
import time

root, log_path, mon_path, vars_fd, qemu, ovmf_code = sys.argv[1:7]
boot_wait = 120.0
probe_limit = 90.0
log_file = open(log_path, "wb")
command = [
    qemu,
    "-machine", "q35",
    "-m", "512M",
    "-cpu", "max",
    "-smp", "1",
    "-vga", "std",
    "-display", "none",
    "-chardev", "stdio,id=con,mux=off",
    "-device", "isa-serial,iobase=0x3f8,irq=4,chardev=con",
    "-netdev", "user,id=net0,hostfwd=tcp:127.0.0.1:47203-:47203",
    "-device", "e1000,netdev=net0,mac=52:54:00:12:34:56",
    "-no-reboot",
    "-drive", "if=pflash,format=raw,readonly=on,file=" + ovmf_code,
    "-drive", "if=pflash,format=raw,file=" + vars_fd,
    "-drive", "format=raw,file=fat:rw:" + root + "/build/esp",
    "-monitor", "unix:" + mon_path + ",server=on,wait=off",
]
vm = subprocess.Popen(
    command,
    stdin=subprocess.PIPE,
    stdout=log_file,
    stderr=subprocess.STDOUT,
)


class Monitor:
    def __init__(self, path):
        self.path = path

    def _connect(self, deadline):
        while True:
            try:
                sock = socket.socket(socket.AF_UNIX)
                sock.settimeout(1.0)
                sock.connect(self.path)
                return sock
            except OSError:
                if time.monotonic() > deadline:
                    return None
                time.sleep(0.05)

    def run(self, text):
        deadline = time.monotonic() + 10
        sock = self._connect(deadline)
        if sock is None:
            raise SystemExit("the QEMU monitor socket never came up: " + self.path)
        answer = b""
        try:
            sock.settimeout(0.5)
            time.sleep(0.05)
            try:
                sock.recv(4096)
            except OSError:
                pass
            sock.sendall(text.encode() + b"\n")
            start = time.monotonic()
            while b"(qemu)" not in answer and time.monotonic() - start < 8:
                try:
                    chunk = sock.recv(4096)
                except socket.timeout:
                    continue
                if not chunk:
                    break
                answer += chunk
        finally:
            sock.close()
        if b"(qemu)" not in answer:
            raise SystemExit("monitor did not answer %r: %s" % (text, answer[:200]))
        return answer.decode("utf-8", "replace")


ansi_re = re.compile(r"\x1b\[[0-9;?]*[ -/]*[@-~]")
prompt_re = re.compile(r"root@angelos:[^ \r\n]*#")


def serial():
    try:
        raw = pathlib.Path(log_path).read_text(errors="replace")
    except OSError:
        return ""
    return ansi_re.sub("", raw).replace("\r", "")


pass_lines = [
    "tcp_nonblocking_connect_names",
    "tcp_blocking_connect_echo",
    "tcp_sendmsg_recvmsg",
    "tcp_poll_select_timeout",
    "udp_sendto_recvfrom",
    "udp_connected_echo",
    "udp_errors_nonblocking",
    "nonblocking_accept_eagain",
    "tcp_server_two_connections",
    "socketpair_exchange",
    "options_and_error_codes",
]
required = ["socket-probe: PASS " + name for name in pass_lines] + [
    "socket-probe: 11 passed, 0 failed",
    "socket-probe: exit 0",
    "[linux] /system/bin/socket-probe PASS",
]

monitor = Monitor(mon_path)
started = time.monotonic()
marker_at = None
escape_sent = False
login_step = 0
serial_offset = 0
command_sent = False
command_at = None
reason = ""

test_password = b"angelos\r"
login_steps = (
    ("New password: ", test_password),
    ("Retype new password: ", test_password),
    ("angelos login: ", b"root\r"),
    ("Password: ", test_password),
    ("Welcome, root.", None),
)

try:
    while True:
        now = time.monotonic()
        if vm.poll() is not None:
            reason = "QEMU exited with status %d before the proof completed" % vm.returncode
            break
        text = serial()
        after = text[serial_offset:]
        if marker_at is None and "to shell prompt" in text:
            marker_at = now
        if marker_at is not None and login_step < len(login_steps):
            if login_step == 0 and "New password: " not in text and "angelos login: " in text:
                login_step = 2
            expected, keys = login_steps[login_step]
            found = text.find(expected, serial_offset)
            if found != -1:
                serial_offset = found + len(expected)
                if keys is not None:
                    vm.stdin.write(keys)
                    vm.stdin.flush()
                login_step += 1
        if login_step == len(login_steps) and not command_sent:
            # The boot DHCP lease can finish after the first prompt; the probe
            # needs a configured address before its first TCP connect.
            match = prompt_re.search(text, serial_offset) if "[dhcp] lease" in text else None
            if match:
                serial_offset = match.end()
                try:
                    vm.stdin.write(b"linux-run /system/bin/socket-probe\r")
                    vm.stdin.flush()
                except (BrokenPipeError, ValueError) as error:
                    reason = "could not type the proof command: %s" % error
                    break
                command_sent = True
                command_at = now
        if command_sent:
            failure = re.search(r"socket-probe: FAIL [^\n]*", after)
            if failure:
                reason = "socket probe reported failure: " + failure.group(0)
                break
            if all(item in after for item in required):
                break
            if now - command_at > probe_limit:
                missing = [item for item in required if item not in after]
                reason = "socket probe did not finish within %.0fs; missing: %s" % (
                    probe_limit,
                    missing,
                )
                break
        if now - started > boot_wait:
            if marker_at is None:
                reason = "the serial log did not print `to shell prompt` within %.0fs" % boot_wait
            elif login_step < len(login_steps):
                expected, _ = login_steps[login_step]
                reason = "login did not reach %r within %.0fs" % (expected.strip(), boot_wait)
            elif not command_sent:
                reason = "the shell prompt did not appear within %.0fs" % boot_wait
            else:
                missing = [item for item in required if item not in after]
                reason = "socket proof markers missing after %.0fs: %s" % (boot_wait, missing)
            break
        time.sleep(0.1)
finally:
    try:
        monitor.run("quit")
    except (SystemExit, OSError):
        pass
    try:
        vm.stdin.close()
    except (OSError, ValueError):
        pass
    try:
        vm.wait(timeout=20)
    except subprocess.TimeoutExpired:
        vm.kill()
        vm.wait(timeout=10)
    log_file.close()

if reason:
    tail = "\n".join(serial().splitlines()[-20:])
    raise SystemExit(reason + "\nserial log tail:\n" + tail)

text = serial()
missing = [item for item in required if item not in text]
if missing:
    raise SystemExit("serial proof is missing:\n  " + "\n  ".join(missing))
print("[socket-probe-proof] command output and %d proof markers present" % len(required))
PY
STATUS=$?
set -e

if [ -s "$LOG" ]; then
    sed 's/\x1b\[[0-9;]*m//g' "$LOG" | tr -d '\r' >"$CLEAN" || true
fi
if [ "$STATUS" -ne 0 ]; then
    echo "[socket-probe-proof] FAIL (qemu driver status $STATUS); serial log: $LOG" >&2
    if [ -s "$CLEAN" ]; then
        tail -n 30 "$CLEAN" >&2 || true
    fi
    cat "$HELPER_LOG" >&2 || true
    exit "$STATUS"
fi
for marker in \
    "socket-probe: PASS tcp_nonblocking_connect_names" \
    "socket-probe: PASS tcp_blocking_connect_echo" \
    "socket-probe: PASS tcp_sendmsg_recvmsg" \
    "socket-probe: PASS tcp_poll_select_timeout" \
    "socket-probe: PASS udp_sendto_recvfrom" \
    "socket-probe: PASS udp_connected_echo" \
    "socket-probe: PASS udp_errors_nonblocking" \
    "socket-probe: PASS nonblocking_accept_eagain" \
    "socket-probe: PASS tcp_server_two_connections" \
    "socket-probe: PASS socketpair_exchange" \
    "socket-probe: PASS options_and_error_codes" \
    "socket-probe: 11 passed, 0 failed" \
    "socket-probe: exit 0" \
    "[linux] /system/bin/socket-probe PASS"; do
    if ! grep -qF -- "$marker" "$CLEAN"; then
        echo "[socket-probe-proof] FAIL: missing serial marker: $marker" >&2
        exit 1
    fi
done
for marker in \
    "echo tcp connection" \
    "echo udp" \
    "control signal" \
    "guest server connection 1 ok" \
    "guest server connection 2 ok" \
    "guest server two connections ok"; do
    if ! grep -qF -- "$marker" "$HELPER_LOG"; then
        echo "[socket-probe-proof] FAIL: missing host helper marker: $marker" >&2
        cat "$HELPER_LOG" >&2 || true
        exit 1
    fi
done
echo "[socket-probe-proof] serial log: $LOG"
echo "[socket-probe-proof] helper log: $HELPER_LOG"
echo "[socket-probe-proof] PASS"
