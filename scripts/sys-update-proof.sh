#!/usr/bin/env bash
# End-to-end system update proof under QEMU/OVMF.
#
#   1. builds a kernel with the proof-only `local-update-key` feature and a
#      throwaway Ed25519 minisign key (never the project release key),
#   2. writes a GPT/FAT32 disk image with the normal loader and kernel,
#   3. serves the built kernel and its `.minisig` from a local HTTP server,
#   4. boots, tries a tampered image (must be refused), applies the valid
#      signed image, stages it as KERNEL.NEW and writes the pending marker,
#   5. reboots the same disk: the loader tries KERNEL.NEW, the kernel confirms
#      the marker and `update check` reports the confirmed update.
#
# Log: docs/images/latest/sys-update.log
set -euo pipefail

ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
cd "$ROOT"
# shellcheck source=scripts/emulator-env.sh
. "$ROOT/scripts/emulator-env.sh"
# shellcheck source=scripts/login-input.sh
. "$ROOT/scripts/login-input.sh"

PORT="${ANGEL_UPDATE_PORT:-18080}"
KEY="$ROOT/build/local_update_proof.key"
PUB="$ROOT/build/local_update_key.pub"
SRV="$ROOT/build/update-proof"
IMAGE="$ROOT/build/sys-update.img"
VARS="$ROOT/build/OVMF_VARS-sys-update.fd"
LOG1="$ROOT/build/sys-update-boot1.log"
LOG2="$ROOT/build/sys-update-boot2.log"
OUT_LOG="$ROOT/docs/images/latest/sys-update.log"

mkdir -p "$ROOT/build" "$ROOT/docs/images/latest"
rm -rf "$SRV"
mkdir -p "$SRV"

# 1. Throwaway proof key: raw Ed25519 key from openssl, wrapped as a minisign
#    public key so the kernel's existing parser reads it.
if [ ! -f "$KEY" ]; then
    openssl genpkey -algorithm ed25519 -out "$KEY" >/dev/null 2>&1
fi
if [ ! -f "$PUB" ] || [ "$KEY" -nt "$PUB" ]; then
    python3 - "$KEY" "$PUB" <<'PY'
import base64, subprocess, sys
key, pub_path = sys.argv[1:]
der = subprocess.run(
    ["openssl", "pkey", "-in", key, "-pubout", "-outform", "DER"],
    check=True, capture_output=True,
).stdout
raw = der[-32:]
key_id = bytes([0x41, 0x4e, 0x47, 0x4c, 0x4f, 0x53, 0x21, 0x37])
line = base64.b64encode(b"Ed" + key_id + raw).decode()
with open(pub_path, "w", encoding="utf-8") as fh:
    fh.write("untrusted comment: angelos local update proof key\n")
    fh.write(line + "\n")
PY
fi

# 2. Build with the proof key compiled into this image, then make the disk.
# make-image.sh calls build.sh, so this builds once with the proof key and
# also writes the GPT/FAT32 disk image.
if [ -d "$ROOT/build/tools/root/usr/lib/x86_64-linux-gnu" ]; then
    export LD_LIBRARY_PATH="$ROOT/build/tools/root/usr/lib/x86_64-linux-gnu:$ROOT/build/tools/root/lib/x86_64-linux-gnu${LD_LIBRARY_PATH:+:$LD_LIBRARY_PATH}"
fi
ANGEL_UPDATE_TEST_KEY=1 ANGEL_IMAGE_MB=128 bash "$ROOT/scripts/make-image.sh" >/dev/null

# 3. Sign the built kernel (minisign prehashed BLAKE2b-512 mode) with the
#    throwaway key. Also stage a tampered image with the same signature.
python3 - "$KEY" "$ROOT/build/kernel.elf" "$SRV/kernel.elf.minisig" <<'PY'
import base64, hashlib, pathlib, subprocess, sys, tempfile
key, kernel_path, sig_path = sys.argv[1:]
data = pathlib.Path(kernel_path).read_bytes()
key_id = bytes([0x41, 0x4e, 0x47, 0x4c, 0x4f, 0x53, 0x21, 0x37])
def sign(message: bytes) -> bytes:
    with tempfile.NamedTemporaryFile() as handle:
        handle.write(message)
        handle.flush()
        return subprocess.run(
            ["openssl", "pkeyutl", "-sign", "-inkey", key, "-rawin", "-in", handle.name],
            check=True, capture_output=True,
        ).stdout
digest = hashlib.blake2b(data, digest_size=64).digest()
signature = sign(digest)
trusted = "angelos system update proof"
global_signature = sign(signature + trusted.encode())
lines = [
    "untrusted comment: angelos system update proof signature",
    base64.b64encode(b"ED" + key_id + signature).decode(),
    "trusted comment: " + trusted,
    base64.b64encode(global_signature).decode(),
]
pathlib.Path(sig_path).write_text("\n".join(lines) + "\n", encoding="utf-8")
PY
cp "$ROOT/build/kernel.elf" "$SRV/kernel.elf"
head -c 2048 "$ROOT/build/kernel.elf" > "$SRV/bad.elf"
cp "$SRV/kernel.elf.minisig" "$SRV/bad.elf.minisig"

# 4. Serve the payload locally. QEMU user networking reaches the host at 10.0.2.2.
# The handler paces writes a little so the guest's small e1000 RX ring is not
# overrun by a multi-megabyte burst from the host socket.
python3 - "$SRV" "$PORT" >"$ROOT/build/sys-update-http.log" 2>&1 <<'PY' &
import http.server, os, sys, time, urllib.parse
root, port = sys.argv[1], int(sys.argv[2])
class Handler(http.server.BaseHTTPRequestHandler):
    protocol_version = "HTTP/1.0"
    def log_message(self, fmt, *args):
        sys.stderr.write("%s %s\n" % (self.address_string(), fmt % args))
    def do_GET(self):
        relative = urllib.parse.unquote(self.path.split("?", 1)[0]).lstrip("/")
        path = os.path.realpath(os.path.join(root, relative))
        if not path.startswith(os.path.realpath(root) + os.sep) or not os.path.isfile(path):
            self.send_error(404)
            return
        try:
            with open(path, "rb") as handle:
                self.send_response(200)
                self.send_header("Content-Type", "application/octet-stream")
                self.send_header("Content-Length", str(os.fstat(handle.fileno()).st_size))
                self.end_headers()
                while True:
                    chunk = handle.read(8192)
                    if not chunk:
                        break
                    self.wfile.write(chunk)
                    self.wfile.flush()
                    time.sleep(0.003)
        except (BrokenPipeError, ConnectionResetError):
            pass
class Server(http.server.ThreadingHTTPServer):
    allow_reuse_address = True
    daemon_threads = True
Server(("0.0.0.0", port), Handler).serve_forever()
PY
SERVER_PID=$!
trap 'kill "$SERVER_PID" 2>/dev/null || true; wait "$SERVER_PID" 2>/dev/null || true' EXIT INT TERM
sleep 1

cp -f "$ROOT/build/AngelOS-baremetal.img" "$IMAGE"
cp -f "$OVMF_VARS" "$VARS"
rm -f "$LOG1" "$LOG2"

run_qemu() {
    local log="$1" timeout_s="$2" actions="$3"
    (
        eval "$actions"
    ) | timeout "$timeout_s" "$ANGEL_QEMU" \
        -machine q35 -m 512M -cpu max -smp 2 -display none \
        -chardev stdio,id=con \
        -device isa-serial,iobase=0x3f8,irq=4,chardev=con \
        -no-reboot \
        -netdev user,id=net0 \
        -device e1000,netdev=net0,mac=52:54:00:12:34:56 \
        -drive if=pflash,format=raw,readonly=on,file="$OVMF_CODE" \
        -drive if=pflash,format=raw,file="$VARS" \
        -drive if=ide,index=0,format=raw,file="$IMAGE" \
        -monitor none >"$log" 2>&1 || true
}

echo "[sys-update] boot 1: check, refuse tampered image, apply signed image"
run_qemu "$LOG1" 190 '
sleep 16
angel_first_boot
sleep 2
printf "\r"
sleep 1
printf "angel\r"
sleep 1
printf "angelpass\r"
sleep 1
printf "angelpass\r"
sleep 1
printf "\r"
sleep 1
printf "\r"
sleep 1
printf "\r"
sleep 3
# The setup wizard switches the shell to the new daily account; elevate back to root.
printf "su root\r"
sleep 1
printf "angelos\r"
sleep 2
printf "update check\r"
sleep 3
printf "update apply http://10.0.2.2:%s/bad.elf\r" "'"$PORT"'"
sleep 6
printf "update apply http://10.0.2.2:%s/kernel.elf\r" "'"$PORT"'"
sleep 50
printf "update check\r"
sleep 3
printf "shutdown -y\r"
sleep 3
'

echo "[sys-update] boot 2: loader starts KERNEL.NEW and the kernel confirms it"
run_qemu "$LOG2" 95 '
sleep 16
angel_login
sleep 3
printf "update check\r"
sleep 3
printf "shutdown -y\r"
sleep 3
'

sed 's/\x1b\[[0-9;]*m//g' "$LOG1" | tr -d '\r' >"$ROOT/build/sys-update-boot1-clean.log"
sed 's/\x1b\[[0-9;]*m//g' "$LOG2" | tr -d '\r' >"$ROOT/build/sys-update-boot2-clean.log"
{
    echo "== AngelOS system update proof =="
    echo "port: $PORT"
    echo "key: throwaway proof key (local-update-key feature)"
    echo
    echo "== boot 1: update check / tampered apply / signed apply / check / shutdown =="
    cat "$ROOT/build/sys-update-boot1-clean.log"
    echo
    echo "== boot 2: restart from the same disk after the staged update =="
    cat "$ROOT/build/sys-update-boot2-clean.log"
} >"$OUT_LOG"

FAILED=0
expect() {
    if grep -qF -- "$2" "$1"; then
        echo "  ok    $2"
    else
        echo "  FAIL  missing in $(basename "$1"): $2"
        FAILED=$((FAILED + 1))
    fi
}

B1="$ROOT/build/sys-update-boot1-clean.log"
B2="$ROOT/build/sys-update-boot2-clean.log"
expect "$B1" "[loader] update     no update marker"
expect "$B1" "[update] key        Ed25519 minisign release key"
expect "$B1" "[update] refused    the update signature was refused"
expect "$B1" "Setup complete. Welcome to AngelOS!"
expect "$B1" "[users] switch    angel -> root"
expect "$B1" "[update] marker     none"
expect "$B1" "[update] verified   http://10.0.2.2:$PORT/kernel.elf"
expect "$B1" "[update] staged     EFI/BOOT/KERNEL.NEW"
expect "$B1" "[update] marker     pending"
if grep -qF "[update] marker     pending" "$B1"; then
    echo "  ok    marker is pending after valid apply"
else
    echo "  FAIL  pending marker missing"
    FAILED=$((FAILED + 1))
fi
expect "$B2" "[loader] update     pending update; trying KERNEL.NEW"
expect "$B2" "[loader] update     marker pending | attempts 1/2"
expect "$B2" "[loader] file       KERNEL.NEW"
expect "$B2" "[update] boot confirmed  KERNEL.NEW started and confirmed"
expect "$B2" "[update] marker     confirmed"
expect "$B2" "[update] state      updated image confirmed and active"

if [ "$FAILED" -ne 0 ]; then
    echo "[sys-update] FAILED: $FAILED checks; logs: $LOG1 $LOG2" >&2
    exit 1
fi
echo "[sys-update] PASS - signed image staged, tampered image refused, restart confirmed"
echo "[sys-update] log: $OUT_LOG"
