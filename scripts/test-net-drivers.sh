#!/usr/bin/env bash
# QEMU proof: e1000 and e1000e both bind, adopt DHCP and answer ping.
#
#   bash scripts/test-net-drivers.sh
#
# Two boots with QEMU user-mode networking (-netdev user):
#   1. -device e1000  (Intel 82540EM, 8086:100e)
#   2. -device e1000e (Intel 82574L,  8086:10d3)
# Each boot logs in over the serial console, waits for the background DHCP
# lease, runs `ip` and `ping 10.0.2.2`, and asserts three echo replies. The
# ping and lease come from QEMU's slirp stack, not from real hardware.
set -uo pipefail

ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
# shellcheck source=scripts/emulator-env.sh
. "$ROOT/scripts/emulator-env.sh"

LOG="$ROOT/build/net-drivers-proof.log"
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
        echo "[net-drivers] build failed" >&2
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
CASES = [
    ("e1000", "52:54:00:12:34:56", "Intel 8086:100e (e1000)"),
    ("e1000e", "52:54:00:12:34:57", "Intel 8086:10d3 (e1000e)"),
]
LIMIT = 35.0
all_logs = []


def clean(text):
    return re.sub(r"\x1b\[[0-9;?]*[A-Za-z]", "", text)


def run_case(device, mac, banner):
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
        "-device", f"{device},netdev=net0,mac={mac}",
        "-no-reboot",
        "-drive", f"if=pflash,format=raw,readonly=on,file={ovmf_code}",
        "-drive", f"if=pflash,format=raw,file={ovmf_vars}",
        "-drive", f"format=raw,file=fat:rw:{esp}",
    ]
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
        all_logs.append(text)
        print(f"  FAIL  [{device}] {message}")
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

        # Adapter binding and link state from the boot log.
        wait_for(re.escape(banner), "adapter banner")
        wait_for(r"\[ net \] link\s+mac " + re.escape(mac) + r" \| link yes", "link line")
        boot = clean(raw.decode("utf-8", "replace"))
        adapter_line = next(l for l in boot.splitlines() if l.startswith("[ net ] adapter"))
        link_line = next(l for l in boot.splitlines() if l.startswith("[ net ] link"))
        print(f"  ok    [{device}] {adapter_line.strip()}")
        print(f"  ok    [{device}] {link_line.strip()}")

        # DHCP lease adopted in the background.
        wait_for(r"\[dhcp\] lease\s+10\.0\.2\.15/24 gw 10\.0\.2\.2 dns 10\.0\.2\.3", "DHCP lease line")
        lease = re.search(r"\[dhcp\] lease[^\n]*", clean(raw.decode("utf-8", "replace"))).group(0)
        print(f"  ok    [{device}] {lease.strip()}")

        # The lease line can arrive between the prompt and the init service
        # start. Send a bare Enter first and wait for the fresh prompt, so a
        # character dropped during the window switch cannot eat a command.
        wait_for(r"root@angelos", "shell prompt after lease")
        time.sleep(0.4)
        send("\r")
        wait_for(r"root@angelos", "fresh shell prompt")
        time.sleep(0.3)
        send("ip\r")
        wait_for(r"\[ip\] address\s+10\.0\.2\.15/24", "ip address")
        wait_for(r"\[ip\] gateway\s+10\.0\.2\.2", "ip gateway")
        print(f"  ok    [{device}] ip 10.0.2.15/24 gateway 10.0.2.2")
        wait_for(r"root@angelos", "shell prompt after ip")
        send("\r")
        wait_for(r"root@angelos", "fresh shell prompt after ip")
        time.sleep(0.3)

        send("ping 10.0.2.2\r")
        wait_for(r"\[ping\] 10\.0\.2\.2 \| mac ([0-9a-f:]+) \| ([0-9]+)/([0-9]+) replies", "ping reply line")
        match = re.search(
            r"\[ping\] 10\.0\.2\.2 \| mac ([0-9a-f:]+) \| ([0-9]+)/([0-9]+) replies[^\n]*",
            clean(raw.decode("utf-8", "replace")),
        )
        if match.group(2) != match.group(3) or int(match.group(2)) == 0:
            fail(f"ping replies incomplete: {match.group(0)}")
        print(f"  ok    [{device}] {match.group(0).strip()}")
        text = clean(raw.decode("utf-8", "replace"))
        for line in text.splitlines():
            if "FAIL" in line or "[dhcp] fallback" in line:
                fail(f"unexpected line: {line}")
        elapsed = time.monotonic() - started
        print(f"  ok    [{device}] QEMU run {elapsed:.1f} s (limit {LIMIT:.0f} s)")
    finally:
        text = clean(raw.decode("utf-8", "replace"))
        all_logs.append(f"=== {device} ({mac}) ===\n{text}")
        try:
            proc.terminate()
            proc.wait(timeout=2)
        except Exception:
            try:
                proc.kill()
            except Exception:
                pass


try:
    for device, mac, banner in CASES:
        print(f"[net-drivers] booting {device} ({mac})")
        run_case(device, mac, banner)
finally:
    with open(log_path, "w", encoding="utf-8") as out:
        out.write("\n".join(all_logs))
PY
STATUS=$?
if [ "$STATUS" -ne 0 ]; then
    echo "[net-drivers] FAIL - log: $LOG" >&2
    exit "$STATUS"
fi
echo "[net-drivers] PASS - e1000 and e1000e: adapter bound, DHCP lease and ping replies in QEMU"
