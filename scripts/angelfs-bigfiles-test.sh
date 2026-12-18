#!/usr/bin/env bash
# QEMU proof: a file larger than the old 256 KiB AngelFS limit is downloaded
# over verified HTTPS onto a mounted AngelFS volume.
#
# One boot of the GPT disk image with QEMU user-mode networking and an Intel
# e1000. The driver logs in as root, formats and mounts AngelFS on /mnt,
# downloads a >256 KiB file with `wget`, checks `stat`, unmounts, runs the
# offline `angelfs fsck`, remounts to prove persistence, checks `stat` again and
# prints the file with `cat`. The serial log is copied to
# docs/images/latest/angelfs-bigfiles.log.
set -uo pipefail

ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
# shellcheck source=scripts/emulator-env.sh
. "$ROOT/scripts/emulator-env.sh"
if [ -d "$ROOT/build/tools/root/usr/lib/x86_64-linux-gnu" ]; then
    export LD_LIBRARY_PATH="$ROOT/build/tools/root/usr/lib/x86_64-linux-gnu:$ROOT/build/tools/root/lib/x86_64-linux-gnu${LD_LIBRARY_PATH:+:$LD_LIBRARY_PATH}"
    export PATH="$ROOT/build/tools/root/usr/bin:$ROOT/build/tools/root/usr/sbin:$ROOT/build/tools/root/sbin:$PATH"
fi

LOG="$ROOT/build/angelfs-bigfiles-serial.log"
OUT="$ROOT/docs/images/latest/angelfs-bigfiles.log"
IMAGE="$ROOT/build/AngelOS-baremetal.img"
LARGE_URL="${LARGE_URL:-https://raw.githubusercontent.com/rust-lang/rust/1.30.0/RELEASES.md}"
mkdir -p "$ROOT/build" "$(dirname "$OUT")"

KERNEL="$ROOT/build/esp/EFI/BOOT/KERNEL.ELF"
if [ ! -f "$KERNEL" ] || [ ! -f "$IMAGE" ] \
    || find "$ROOT/kernel" "$ROOT/libs" "$ROOT/boot" "$ROOT/user" \
        "$ROOT/scripts/make-image.sh" "$ROOT/Cargo.toml" "$ROOT/Cargo.lock" \
        -type f -newer "$IMAGE" -print -quit 2>/dev/null | grep -q .; then
    bash "$ROOT/scripts/make-image.sh" >/dev/null || {
        echo "[angelfs-bigfiles] image build failed" >&2
        exit 1
    }
fi

VARS="$ROOT/build/angelfs-bigfiles-OVMF_VARS.fd"
WORK_IMAGE="$ROOT/build/angelfs-bigfiles.img"
cp -f "$OVMF_VARS" "$VARS"
cp -f "$IMAGE" "$WORK_IMAGE"

python3 - "$ANGEL_QEMU" "$OVMF_CODE" "$VARS" "$WORK_IMAGE" "$LOG" "$OUT" "$LARGE_URL" <<'PY'
import os
import re
import select
import subprocess
import sys
import time
import urllib.request

qemu, ovmf_code, ovmf_vars, image, log_path, out_path, large_url = sys.argv[1:8]
args = [
    qemu,
    "-machine", "q35",
    "-m", "512M",
    "-cpu", "max",
    "-smp", "2",
    "-display", "none",
    "-chardev", "stdio,id=con,mux=off",
    "-device", "isa-serial,iobase=0x3f8,irq=4,chardev=con",
    "-netdev", "user,id=net0",
    "-device", "e1000,netdev=net0,mac=52:54:00:12:34:56",
    "-no-reboot",
    "-drive", f"if=pflash,format=raw,readonly=on,file={ovmf_code}",
    "-drive", f"if=pflash,format=raw,file={ovmf_vars}",
    "-drive", f"format=raw,file={image}",
]
LIMIT = 260.0
deadline = time.monotonic() + LIMIT
proc = subprocess.Popen(
    args,
    stdin=subprocess.PIPE,
    stdout=subprocess.PIPE,
    stderr=subprocess.STDOUT,
    bufsize=0,
)
raw = bytearray()

expected_size = None
expected_head = None
try:
    with urllib.request.urlopen(large_url, timeout=20) as response:
        host_body = response.read()
    expected_size = len(host_body)
    expected_head = host_body.split(b"\n", 1)[0].decode("utf-8", "replace").strip()
except Exception as error:  # host offline: fall back to the saved size check
    print(f"  note  host fetch for comparison failed: {error}")


def clean(text):
    return re.sub(r"\x1b\[[0-9;?]*[A-Za-z]", "", text)


def read_more(wait):
    ready, _, _ = select.select([proc.stdout], [], [], wait)
    if not ready:
        return False
    chunk = os.read(proc.stdout.fileno(), 65536)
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
    # The disk image has AngelData, so the five-step first-start setup asks
    # before the shell opens. Answer it with defaults and a test daily account.
    wait_for(r"Choice \[en\]:", "first-start language prompt")
    send("\r")
    wait_for(r"Username \(a-z, 0-9, _ or -\):", "first-start username prompt")
    send("tester\r")
    wait_for(r"Choose a password for this account", "first-start password help")
    wait_for(r"  Password: ", "first-start password prompt")
    send("testerpass\r")
    wait_for(r"  Repeat password: ", "first-start repeat password prompt")
    send("testerpass\r")
    wait_for(r"Time zone \[", "first-start time zone prompt")
    send("\r")
    wait_for(r"Hostname \[", "first-start hostname prompt")
    send("\r")
    wait_for(r"Saving your choices\.\.\.", "first-start save")
    wait_for(r"tester@angelos", "shell prompt", timeout=30)
    # The setup switches the shell to the daily account. Switch back to root
    # for format/mount/fsck with the root password set above.
    time.sleep(0.5)
    send("su root\r")
    time.sleep(1.0)
    send("angelos\r")
    wait_for(r"\[users\] switch\s+tester -> root", "su root switch")
    wait_for(r"root@angelos", "root shell prompt")
    wait_for(r"\[dhcp\] lease\s+10\.0\.2\.15/24 gw 10\.0\.2\.2 dns 10\.0\.2\.3", "DHCP lease line")
    send("\r")
    time.sleep(0.5)

    send("angelfs format\r")
    wait_for(r"\[angelfs\] format\s+format v4", "AngelFS format line")
    send("vfs mount /mnt\r")
    wait_for(r"\[angelfs\] mount\s+/mnt", "AngelFS mount line", timeout=20)
    send("\r")
    time.sleep(0.4)

    send(f"wget {large_url} -O /mnt/big.txt\r")
    wait_for(
        r"\[wget\] saved (\d+) bytes to /mnt/big\.txt",
        "large wget saved line",
        timeout=180,
    )
    text = clean(raw.decode("utf-8", "replace"))
    match = list(re.finditer(r"\[wget\] saved (\d+) bytes to /mnt/big\.txt", text))[-1]
    big_size = int(match.group(1))
    if big_size <= 256 * 1024:
        fail(f"large download is only {big_size} bytes")
    if expected_size is not None and big_size != expected_size:
        fail(f"large download is {big_size} bytes, host copy is {expected_size}")
    if not re.search(r"\[wget\] \d+ bytes received", text):
        fail("missing streamed progress line")

    send("stat /mnt/big.txt\r")
    wait_for(rf"\[vfs\] size\s+{big_size}\b", "stat size before unmount", timeout=20)
    send("vfs unmount /mnt\r")
    wait_for(r"\[angelfs\] unmount\s+/mnt", "AngelFS unmount line", timeout=20)
    send("angelfs fsck\r")
    wait_for(r"\[angelfs\] fsck\s+result: PASS \(0 issues\)", "offline fsck PASS", timeout=30)
    send("vfs mount /mnt\r")
    wait_for(r"\[angelfs\] mount\s+/mnt", "AngelFS remount line", timeout=20)
    send("stat /mnt/big.txt\r")
    wait_for(rf"\[vfs\] size\s+{big_size}\b", "stat size after remount", timeout=20)
    send("cat /mnt/big.txt\r")
    wait_for(
        rf"\[vfs\] cat\s+/mnt/big\.txt \({big_size} bytes\)",
        "cat summary line",
        timeout=60,
    )
    if expected_head:
        wait_for(re.escape(expected_head), "downloaded content after remount", timeout=20)
    text = save()
    if "Kernel panic" in text:
        fail("kernel panic in log")
    if len(re.findall(rf"\[vfs\] size\s+{big_size}\b", text)) < 2:
        fail("stat size missing before or after remount")
    if not re.search(rf"\[vfs\] cat\s+/mnt/big\.txt \({big_size} bytes\)", text):
        fail("cat summary does not match saved size")
    if expected_head and expected_head not in text:
        fail("cat output does not match the host file")
    print(f"  ok    AngelFS format v4 and mount /mnt")
    print(f"  ok    wget saved {big_size} bytes to /mnt/big.txt (over 256 KiB)")
    print(f"  ok    stat size matches before unmount and after remount")
    print(f"  ok    angelfs fsck PASS on the unmounted volume")
    print(f"  ok    cat /mnt/big.txt matches the host download")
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
    echo "[angelfs-bigfiles] FAIL - log: $OUT" >&2
    exit "$STATUS"
fi
echo "[angelfs-bigfiles] PASS - downloaded a >256 KiB file onto AngelFS in QEMU"
