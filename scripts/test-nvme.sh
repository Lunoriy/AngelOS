#!/usr/bin/env bash
# NVMe proof: host protocol tests plus a real QEMU/OVMF run.
#
#   bash scripts/test-nvme.sh
#
# The QEMU run has a hard 30 s timeout. QEMU 7.2 has no `sectors=` property on
# the nvme controller, so the controller is attached to a 1 MiB raw image
# (2048 x 512-byte sectors) with serial `angel`:
#   -drive file=build/nvme-angel.img,if=none,format=raw,id=nvme0
#   -device nvme,drive=nvme0,serial=angel
#
# The guest must print the Identify data, read LBA 0, write ANGEL-BLOCK-WRITE
# plus a byte pattern to scratch LBA 1, flush, read it back and compare. The
# host then checks the same pattern in the backing image.
set -uo pipefail

ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
export PATH="$HOME/.cargo/bin:$PATH"
mkdir -p "$ROOT/build"

FAILED=0
pass() { echo "  ok    $1"; }
fail() {
    echo "  FAIL  $1"
    FAILED=$((FAILED + 1))
}

# ---- 1. host unit test of the protocol arithmetic --------------------------
echo "[nvme] host unit test: tests/nvme_logic.rs"
HOST_BIN="$ROOT/build/nvme_logic_test"
HOST_LOG="$ROOT/build/nvme_logic_test.log"
if command -v rustc >/dev/null 2>&1; then
    if timeout 60 rustc --edition 2021 --test "$ROOT/tests/nvme_logic.rs" \
        -o "$HOST_BIN" >"$ROOT/build/nvme_logic_build.log" 2>&1 \
        && timeout 20 "$HOST_BIN" >"$HOST_LOG" 2>&1; then
        RESULT="$(grep -E '^test result:' "$HOST_LOG" | tail -n 1)"
        DECLARED="$(grep -c '^#\[test\]' "$ROOT/tests/nvme_logic.rs")"
        PASSED="$(sed -n 's/^test result: ok\. \([0-9]\+\) passed; 0 failed;.*/\1/p' "$HOST_LOG" | tail -n 1)"
        echo "[nvme] $RESULT"
        if [ -n "$PASSED" ] && [ "$PASSED" -eq "$DECLARED" ]; then
            pass "host protocol test: $PASSED/$DECLARED passed"
        else
            fail "host protocol test: ran $PASSED of $DECLARED declared tests"
        fi
    else
        cat "$ROOT/build/nvme_logic_build.log" "$HOST_LOG" 2>/dev/null
        fail "host protocol test did not compile or failed"
    fi
else
    fail "rustc not found; host protocol test cannot run"
fi

# ---- 2. build and boot with an emulated NVMe namespace ---------------------
# shellcheck source=scripts/emulator-env.sh
if ! . "$ROOT/scripts/emulator-env.sh"; then
    fail "QEMU/OVMF not found; the NVMe boot proof cannot run"
    exit 1
fi

echo "[nvme] build"
if ! timeout 240 bash "$ROOT/scripts/build.sh" >/dev/null; then
    fail "build failed"
    exit 1
fi

NVME_IMG="$ROOT/build/nvme-angel.img"
python3 - "$NVME_IMG" <<'PY'
import sys
with open(sys.argv[1], "wb") as image:
    image.write(bytes(2048 * 512))
PY

VARS="$ROOT/build/OVMF_VARS.fd"
cp -f "$OVMF_VARS" "$VARS"
LOG="$ROOT/build/nvme-serial.log"
CLEAN="$ROOT/build/nvme-clean.log"
MON="$ROOT/build/nvme-monitor.sock"
rm -f "$LOG" "$CLEAN" "$MON"

driver() {
    python3 - "$LOG" "$MON" <<'PY'
import re
import socket
import sys
import time

log_path, monitor_path = sys.argv[1], sys.argv[2]
deadline = time.monotonic() + 25.0
PROMPT = re.compile(rb"[A-Za-z0-9_.-]+@angelos:\S*[#$] ")


def log_bytes():
    try:
        with open(log_path, "rb") as fh:
            return fh.read()
    except OSError:
        return b""


def send(text):
    if isinstance(text, str):
        text = text.encode()
    sys.stdout.buffer.write(text)
    sys.stdout.buffer.flush()


def wait_for(predicate, what, after=0):
    while time.monotonic() < deadline:
        data = log_bytes()
        if predicate(data, data[after:]):
            return data
        time.sleep(0.1)
    tail = log_bytes()[-2500:].decode("utf-8", "replace")
    raise SystemExit(f"[nvme-driver] timeout waiting for {what}; log tail:\n{tail}")


def wait_prompt_and(text, after):
    return b"[" in text and PROMPT.search(text) is not None


wait_for(lambda d, w: b"New password:" in w, "new password")
send("angelos\r")
wait_for(lambda d, w: b"Retype new password:" in w, "retype password")
send("angelos\r")
wait_for(lambda d, w: b"angelos login:" in w, "login prompt")
send("root\r")
wait_for(lambda d, w: b"Password:" in w, "password prompt")
send("angelos\r")
wait_for(lambda d, w: b"Welcome, root." in w, "welcome")
time.sleep(0.3)
send(b"\x1b")  # close the Files window and hand the console to the shell
wait_for(lambda d, w: PROMPT.search(d) is not None, "shell prompt")

base = len(log_bytes())
send("nvme\r")
wait_for(lambda d, w: wait_prompt_and(d, w), "nvme info prompt", base)

base = len(log_bytes())
send("nvme test\r")
wait_for(
    lambda d, w: b"[block] nvme read" in w and wait_prompt_and(d, w),
    "nvme test prompt",
    base,
)

base = len(log_bytes())
send("nvme write\r")
wait_for(
    lambda d, w: b"[block] nvme write" in w and wait_prompt_and(d, w),
    "nvme write prompt",
    base,
)

base = len(log_bytes())
send("block info\r")
wait_for(
    lambda d, w: b"[block] device    nvme" in w and wait_prompt_and(d, w),
    "block info prompt",
    base,
)

for _ in range(50):
    try:
        monitor = socket.socket(socket.AF_UNIX)
        monitor.settimeout(1)
        monitor.connect(monitor_path)
        try:
            monitor.recv(4096)
        except OSError:
            pass
        monitor.sendall(b"quit\r\n")
        time.sleep(0.3)
        monitor.close()
        break
    except OSError:
        time.sleep(0.1)
PY
}

echo "[nvme] booting AngelOS! with -device nvme,drive=nvme0,serial=angel (2048 sectors, 30 s timeout)"
START=$(date +%s)
driver | timeout 30 "$ANGEL_QEMU" \
    -machine q35 \
    -m 512M \
    -cpu max \
    -smp 2 \
    -display none \
    -chardev stdio,id=con \
    -device isa-serial,iobase=0x3f8,irq=4,chardev=con \
    -no-reboot \
    -drive if=pflash,format=raw,readonly=on,file="$OVMF_CODE" \
    -drive if=pflash,format=raw,file="$VARS" \
    -drive format=raw,file=fat:rw:"$ROOT/build/esp" \
    -drive file="$NVME_IMG",if=none,format=raw,id=nvme0 \
    -device nvme,drive=nvme0,serial=angel \
    -monitor unix:"$MON",server=on,wait=off \
    >"$LOG" 2>&1
STATUS=$?
ELAPSED=$(( $(date +%s) - START ))
if [ "$STATUS" -ne 0 ]; then
    fail "QEMU exited with status $STATUS after ${ELAPSED}s"
fi

sed 's/\x1b\[[0-9;]*m//g' "$LOG" >"$CLEAN"

expect() {
    if grep -aqF -- "$1" "$CLEAN"; then
        pass "$1"
    else
        fail "missing: $1"
    fi
}

echo "[nvme] assertions"
expect "[ nvme ] controller  BAR0="
expect "[nvme] model       'QEMU NVMe Ctrl' | serial 'angel'"
expect "[nvme] namespace   2048 blocks x 512 B | 1 MiB"
expect "[nvme] read        LBA 0 | 512 bytes | status 0x0000"
expect "[nvme] self-test  read-only LBA-0 path: PASS"
expect "[block] nvme read  LBA 0 | 512 bytes"
expect "[nvme] write      LBA 1 | 512 bytes | write 0x0000 flush 0x0000 read 0x0000 | mismatches 0"
expect "[nvme] self-test  write/readback LBA 1: PASS (ok)"
expect "[block] nvme write LBA 1 | 512 bytes | readback PASS"
expect "[block] device    nvme | available yes | sector 512 B | sectors 2048 | ok"

echo "[nvme] host readback of scratch LBA 1"
if python3 - "$NVME_IMG" <<'PY'
import sys

data = open(sys.argv[1], "rb").read()
pattern = b"ANGEL-BLOCK-WRITE"
lba1 = data[512:1024]
ok = lba1.startswith(pattern) and all(
    lba1[i] == ((i & 0xFF) ^ 0xA5) for i in range(len(pattern), 512)
)
print("  ok    LBA 1 pattern matches ANGEL-BLOCK-WRITE and the byte pattern")
if not ok:
    raise SystemExit(1)
PY
then
    pass "host readback: LBA 1 pattern matches"
else
    fail "host readback: LBA 1 pattern missing"
fi

if [ "$FAILED" -ne 0 ]; then
    echo "[nvme] $FAILED assertion(s) failed; log: $CLEAN" >&2
    exit 1
fi

echo "[nvme] PASS - identify, read, write/readback and block layer agree (${ELAPSED}s QEMU)"
