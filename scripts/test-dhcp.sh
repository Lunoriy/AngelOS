#!/usr/bin/env bash
# QEMU proof: background DHCP boot, lease application and DNS lookup.
#
#   bash scripts/test-dhcp.sh
#
# One boot with QEMU user-mode networking (-netdev user) and an Intel e1000.
# QEMU's slirp DHCP server hands out 10.0.2.15/24 with gateway 10.0.2.2 and DNS
# 10.0.2.3. The driver logs in over the serial console, runs `ip` and
# `dns example.com`, and asserts the boot lease line, the address, netmask,
# gateway and a resolved IPv4 answer. The QEMU run is capped at 30 seconds.
set -uo pipefail

ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
# shellcheck source=scripts/emulator-env.sh
. "$ROOT/scripts/emulator-env.sh"

LOG="$ROOT/build/dhcp-proof.log"
mkdir -p "$ROOT/build"

KERNEL="$ROOT/build/esp/EFI/BOOT/KERNEL.ELF"
NEED_BUILD=0
if [ ! -f "$KERNEL" ]; then
    NEED_BUILD=1
elif find "$ROOT/kernel" "$ROOT/libs" "$ROOT/boot" "$ROOT/user" \
        "$ROOT/Cargo.toml" "$ROOT/Cargo.lock" -type f -newer "$KERNEL" \
        -print -quit 2>/dev/null | grep -q .; then
    NEED_BUILD=1
fi
if [ "$NEED_BUILD" -eq 1 ]; then
    "$ROOT/scripts/build.sh" >/dev/null || {
        echo "[dhcp-proof] build failed" >&2
        exit 1
    }
fi

VARS="$ROOT/build/OVMF_VARS.fd"
cp -f "$OVMF_VARS" "$VARS"

python3 - "$ANGEL_QEMU" "$OVMF_CODE" "$VARS" "$ROOT/build/esp" "$LOG" <<'PY'
import os
import re
import select
import subprocess
import sys
import time

qemu, ovmf_code, ovmf_vars, esp, log_path = sys.argv[1:6]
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
LIMIT = 30.0
started = time.monotonic()
deadline = started + LIMIT
proc = subprocess.Popen(
    args,
    stdin=subprocess.PIPE,
    stdout=subprocess.PIPE,
    stderr=subprocess.STDOUT,
    bufsize=0,
)
raw = bytearray()
checks = 0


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


def fail(message):
    text = clean(raw.decode("utf-8", "replace"))
    with open(log_path, "w", encoding="utf-8") as out:
        out.write(text)
    print(f"  FAIL  {message}")
    raise SystemExit(1)


def wait_for(pattern, label, timeout=None):
    end = deadline if timeout is None else min(deadline, time.monotonic() + timeout)
    regex = re.compile(pattern) if isinstance(pattern, str) else pattern
    while True:
        if regex.search(raw.decode("utf-8", "replace")):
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


def ok(label):
    global checks
    checks += 1
    print(f"  ok    {label}")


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
    # The Files window takes the screen after login; Escape closes it and
    # hands the console back to the shell.
    send("\x1b")
    wait_for(r"root@angelos", "shell prompt")
    wait_for(r"\[dhcp\] lease\s+10\.0\.2\.15/24 gw 10\.0\.2\.2 dns 10\.0\.2\.3", "DHCP lease line")
    ok("boot lease 10.0.2.15/24 gw 10.0.2.2 dns 10.0.2.3")

    # Absorb a character dropped during the window switch with a bare Enter.
    send("\r")
    import time as _time
    _time.sleep(0.5)
    send("ip\r")
    wait_for(r"\[ip\] lease\s+\d+ s .*source dhcp", "ip output")
    text = clean(raw.decode("utf-8", "replace"))
    if not re.search(r"\[ip\] address\s+10\.0\.2\.15/24", text):
        fail("ip did not show 10.0.2.15/24")
    if not re.search(r"\[ip\] netmask\s+255\.255\.255\.0\s+\(/24\)", text):
        fail("ip did not show netmask 255.255.255.0")
    if not re.search(r"\[ip\] gateway\s+10\.0\.2\.2", text):
        fail("ip did not show gateway 10.0.2.2")
    if not re.search(r"\[ip\] lease\s+\d+ s .*source dhcp", text):
        fail("ip did not show the DHCP lease time")
    ok("ip shows address 10.0.2.15/24, netmask 255.255.255.0, gateway 10.0.2.2 and lease time")

    import time as _time
    _time.sleep(0.5)
    send("dns\r")
    wait_for(r"\[dns\] servers\s+10\.0\.2\.3", "dns server list")
    ok("dns shows server 10.0.2.3")

    _time.sleep(0.5)
    send("dns example.com\r")
    wait_for(r"\[dns\] example\.com\s+\d+\.\d+\.\d+\.\d+ \|", "DNS answer")
    match = re.search(r"\[dns\] example\.com\s+(\d+\.\d+\.\d+\.\d+) \|", clean(raw.decode("utf-8", "replace")))
    if not match:
        fail("DNS lookup did not return an address")
    ok(f"dns example.com -> {match.group(1)}")
    elapsed = time.monotonic() - started
    if elapsed > LIMIT:
        fail(f"QEMU proof took {elapsed:.1f} s, limit is {LIMIT:.0f} s")
    print(f"  ok    QEMU run {elapsed:.1f} s (limit {LIMIT:.0f} s)")
finally:
    text = clean(raw.decode("utf-8", "replace"))
    with open(log_path, "w", encoding="utf-8") as out:
        out.write(text)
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
    echo "[dhcp-proof] FAIL - log: $LOG" >&2
    exit "$STATUS"
fi
echo "[dhcp-proof] PASS - DHCP lease and DNS lookup in QEMU user-mode networking"
