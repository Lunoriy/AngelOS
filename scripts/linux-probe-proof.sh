#!/usr/bin/env bash
# Boot AngelOS! under OVMF/QEMU, run `linux-run /system/bin/linux-probe` and
# `linux-run /system/bin/linux-probe mmap` over the serial console, and save
# the proof transcript.
#
#   timeout 180 bash scripts/linux-probe-proof.sh
#
# Output: build/linux-probe-proof/serial.log (raw serial output)
#         build/linux-probe-proof/serial-clean.log (ANSI stripped)
#
# Requires QEMU with OVMF (scripts/emulator-env.sh). If either is missing the
# script exits with a clear message instead of starting a broken VM.
set -euo pipefail

ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"

# shellcheck source=scripts/emulator-env.sh
if ! . "$ROOT/scripts/emulator-env.sh"; then
    echo "[linux-probe-proof] QEMU/OVMF not available in this environment; proof not run." >&2
    echo "[linux-probe-proof] install qemu-system-x86 and ovmf, or run: python3 scripts/fetch-emulator.py" >&2
    exit 1
fi

OUT="$ROOT/build/linux-probe-proof"
LOG="$OUT/serial.log"
CLEAN="$OUT/serial-clean.log"
MON="$OUT/monitor.sock"
VARS="$OUT/OVMF_VARS.fd"
mkdir -p "$OUT"

if [ "${ANGEL_SKIP_BUILD:-0}" != "1" ]; then
    if ! bash "$ROOT/scripts/build.sh" >"$OUT/build.log" 2>&1; then
        echo "[linux-probe-proof] build failed; see $OUT/build.log" >&2
        tail -n 20 "$OUT/build.log" >&2 || true
        exit 1
    fi
fi
if [ ! -f "$ROOT/build/esp/EFI/BOOT/KERNEL.ELF" ]; then
    echo "[linux-probe-proof] missing build/esp/EFI/BOOT/KERNEL.ELF; run scripts/build.sh first" >&2
    exit 1
fi

rm -f "$MON" "$VARS" "$LOG" "$CLEAN"
cp -f "$OVMF_VARS" "$VARS"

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
log_file = open(log_path, "wb")
command = [
    qemu,
    "-machine", "q35",
    "-m", "512M",
    "-cpu", "max",
    "-smp", "1",
    "-vga", "std",
    "-display", "none",
    "-nic", "none",
    "-chardev", "stdio,id=con,mux=off",
    "-device", "isa-serial,iobase=0x3f8,irq=4,chardev=con",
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


monitor = Monitor(mon_path)
started = time.monotonic()
marker_at = None
files_closed = False
login_step = 0
serial_offset = 0
command_sent = False
command_at = None
command_index = 0
reason = ""

# Fresh FAT boot: one-time root password setup, then login and shell prompt.
# Same disposable value as scripts/login-input.sh, not a shipped default.
test_password = b"angelos\r"
login_steps = (
    ("New password: ", test_password),
    ("Retype new password: ", test_password),
    ("angelos login: ", b"root\r"),
    ("Password: ", test_password),
    ("Welcome, root.", None),
)
base_required = (
    "linux-probe: hello",
    "linux-probe: pid=",
    "linux-probe: clock_gettime CLOCK_MONOTONIC",
    "linux-probe: write 20",
    "linux-probe: read 20",
    "linux-probe: lseek 0",
    "linux-probe: fstat size=20",
    "linux-probe: getdents64 / bytes=",
    "linux-probe: exit 0",
    "[linux] /system/bin/linux-probe PASS",
)
mmap_required = (
    "linux-probe: mmap private read ",
    "linux-probe: mmap private write 1",
    "linux-probe: mmap file unchanged",
    "linux-probe: mmap shared write 1",
    "linux-probe: mmap file updated",
    "linux-probe: mmap exit 0",
)
commands = (
    ("linux-run /system/bin/linux-probe", base_required),
    ("linux-run /system/bin/linux-probe mmap", mmap_required),
)
all_required = base_required + mmap_required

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
        if login_step == len(login_steps) and not files_closed:
            # The Files window opens after login and waits for Escape; close
            # it so the shell can print its prompt.
            try:
                vm.stdin.write(b"\x1b")
                vm.stdin.flush()
            except (BrokenPipeError, ValueError) as error:
                reason = "could not close the Files window: %s" % error
                break
            files_closed = True
        if login_step == len(login_steps) and not command_sent:
            match = prompt_re.search(text, serial_offset)
            if match:
                serial_offset = match.end()
                command = commands[command_index][0]
                try:
                    vm.stdin.write((command + "\r").encode())
                    vm.stdin.flush()
                except (BrokenPipeError, ValueError) as error:
                    reason = "could not type the proof command: %s" % error
                    break
                command_sent = True
                command_at = now
        if command_sent and all(item in text[serial_offset:] for item in commands[command_index][1]):
            if command_index + 1 < len(commands):
                command_index += 1
                command_sent = False
            else:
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
                missing = [item for item in commands[command_index][1] if item not in text[serial_offset:]]
                reason = "linux-run proof markers missing after %.0fs: %s" % (boot_wait, missing)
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
    tail = "\n".join(serial().splitlines()[-15:])
    raise SystemExit(reason + "\nserial log tail:\n" + tail)

text = serial()
missing = [item for item in all_required if item not in text]
if missing:
    raise SystemExit("serial proof is missing:\n  " + "\n  ".join(missing))
print("[linux-probe-proof] command output and %d proof markers present" % len(all_required))
PY
STATUS=$?
set -e

if [ -s "$LOG" ]; then
    sed 's/\x1b\[[0-9;]*m//g' "$LOG" | tr -d '\r' >"$CLEAN" || true
fi
if [ "$STATUS" -ne 0 ]; then
    echo "[linux-probe-proof] FAIL (qemu driver status $STATUS); serial log: $LOG" >&2
    if [ -s "$CLEAN" ]; then
        tail -n 20 "$CLEAN" >&2 || true
    fi
    exit "$STATUS"
fi
for marker in \
    "linux-probe: hello" \
    "linux-probe: pid=" \
    "linux-probe: clock_gettime CLOCK_MONOTONIC" \
    "linux-probe: write 20" \
    "linux-probe: read 20" \
    "linux-probe: lseek 0" \
    "linux-probe: fstat size=20" \
    "linux-probe: getdents64 / bytes=" \
    "linux-probe: exit 0" \
    "linux-probe: mmap private read " \
    "linux-probe: mmap private write 1" \
    "linux-probe: mmap file unchanged" \
    "linux-probe: mmap shared write 1" \
    "linux-probe: mmap file updated" \
    "linux-probe: mmap exit 0" \
    "[linux] /system/bin/linux-probe PASS"; do
    if ! grep -qF -- "$marker" "$CLEAN"; then
        echo "[linux-probe-proof] FAIL: missing serial marker: $marker" >&2
        exit 1
    fi
done
echo "[linux-probe-proof] serial log: $LOG"
echo "[linux-probe-proof] PASS"
