#!/usr/bin/env bash
# QEMU proof: shell `wget https://example.com` over verified TLS 1.3.
# One boot with QEMU user-mode networking and an Intel e1000. The driver logs
# in, waits for the DHCP lease, runs `wget https://example.com`, shows the file
# and copies the serial log to docs/images/latest/https-wget.log.
set -uo pipefail

ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
# shellcheck source=scripts/emulator-env.sh
. "$ROOT/scripts/emulator-env.sh"

LOG="$ROOT/build/https-wget-serial.log"
OUT="$ROOT/docs/images/latest/https-wget.log"
mkdir -p "$ROOT/build" "$(dirname "$OUT")"

KERNEL="$ROOT/build/esp/EFI/BOOT/KERNEL.ELF"
if [ ! -f "$KERNEL" ] || find "$ROOT/kernel" "$ROOT/libs" "$ROOT/boot" "$ROOT/user" \
        "$ROOT/Cargo.toml" "$ROOT/Cargo.lock" -type f -newer "$KERNEL" \
        -print -quit 2>/dev/null | grep -q .; then
    "$ROOT/scripts/build.sh" >/dev/null || {
        echo "[https-wget] build failed" >&2
        exit 1
    }
fi

VARS="$ROOT/build/https-wget-OVMF_VARS.fd"
cp -f "$OVMF_VARS" "$VARS"

python3 - "$ANGEL_QEMU" "$OVMF_CODE" "$VARS" "$ROOT/build/esp" "$LOG" "$OUT" <<'PY'
import os
import re
import select
import subprocess
import sys
import time

qemu, ovmf_code, ovmf_vars, esp, log_path, out_path = sys.argv[1:7]
args = [
    qemu,
    "-machine", "q35",
    "-m", "512M",
    "-cpu", "max",
    "-smp", "2",
    "-display", "none",
    "-chardev", "stdio,id=con",
    "-device", "isa-serial,iobase=0x3f8,irq=4,chardev=con",
    "-netdev", "user,id=net0",
    "-device", "e1000,netdev=net0,mac=52:54:00:12:34:56",
    "-no-reboot",
    "-drive", f"if=pflash,format=raw,readonly=on,file={ovmf_code}",
    "-drive", f"if=pflash,format=raw,file={ovmf_vars}",
    "-drive", f"format=raw,file=fat:rw:{esp}",
]
LIMIT = 90.0
deadline = time.monotonic() + LIMIT
proc = subprocess.Popen(args, stdin=subprocess.PIPE, stdout=subprocess.PIPE,
                        stderr=subprocess.STDOUT, bufsize=0)
raw = bytearray()


def clean(text):
    return re.sub(r"\x1b\[[0-9;?]*[A-Za-z]", "", text)


def read_more(wait):
    ready, _, _ = select.select([proc.stdout], [], [], wait)
    if not ready:
        return False
    chunk = os.read(proc.stdout.fileno(), 4096)
    if not chunk:
        return False
    raw.extend(chunk)
    return True


def save():
    text = clean(raw.decode("utf-8", "replace"))
    with open(log_path, "w", encoding="utf-8") as out:
        out.write(text)
    with open(out_path, "w", encoding="utf-8") as out:
        out.write(text)
    return text


def fail(message):
    save()
    print(f"  FAIL  {message}")
    raise SystemExit(1)


def wait_for(pattern, label, timeout=None):
    end = deadline if timeout is None else min(deadline, time.monotonic() + timeout)
    regex = re.compile(pattern) if isinstance(pattern, str) else pattern
    while True:
        if regex.search(clean(raw.decode("utf-8", "replace"))):
            return
        remaining = end - time.monotonic()
        if remaining <= 0:
            fail(f"timeout waiting for {label}")
        if not read_more(min(0.2, remaining)):
            if proc.poll() is not None:
                fail(f"QEMU exited while waiting for {label}")


def send(data):
    proc.stdin.write(data.encode() if isinstance(data, str) else data)
    proc.stdin.flush()


try:
    wait_for(r"New password:\s*", "first-boot password prompt")
    send("angelos\r")
    wait_for(r"Retype new password:\s*", "password confirmation prompt")
    send("angelos\r")
    wait_for(r"angelos login:\s*", "login prompt")
    send("root\r")
    wait_for(r"Password:\s*", "password prompt")
    send("angelos\r")
    wait_for(r"Welcome, root\.", "login success")
    send("\x1b")
    wait_for(r"root@angelos", "shell prompt")
    wait_for(r"\[dhcp\] lease\s+10\.0\.2\.15/24 gw 10\.0\.2\.2 dns 10\.0\.2\.3", "DHCP lease line")
    send("\r")
    time.sleep(0.5)
    send("wget https://example.com\r")
    wait_for(r"\[wget\] saved \d+ bytes to index\.html", "wget saved line", timeout=45)
    send("cat index.html\r")
    wait_for(r"Example Domain", "downloaded page content")
    send("\r")
    time.sleep(1)
    text = save()
    if "Kernel panic" in text:
        fail("kernel panic in log")
    if not re.search(r"\[wget\] saved \d+ bytes to index\.html", text):
        fail("missing wget saved line")
    if "Example Domain" not in text:
        fail("downloaded page does not contain Example Domain")
    print("  ok    wget https://example.com saved index.html")
    print("  ok    cat index.html contains Example Domain")
    print(f"  ok    log saved to {out_path}")
finally:
    save()
    try:
        proc.terminate()
        proc.wait(timeout=2)
    except Exception:
        try:
            proc.kill()
        except Exception:
            pass
PY
STATUS=$?
if [ "$STATUS" -ne 0 ]; then
    echo "[https-wget] FAIL - log: $OUT" >&2
    exit "$STATUS"
fi
echo "[https-wget] PASS - verified HTTPS download of example.com in QEMU"
