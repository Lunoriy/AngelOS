#!/usr/bin/env bash
# End-to-end HTTPS system update proof under QEMU/OVMF.
#
#   1. generates a throwaway local test CA, intermediate and server certificate
#      for 10.0.2.2 (the QEMU user-network host alias),
#   2. builds a kernel with the proof-only `local-update-key` and
#      `local-fixture-root` features. The release trust store and release
#      update key are untouched; both test anchors exist only in this build,
#   3. writes a GPT/FAT32 disk image with the normal loader and kernel,
#   4. signs the built kernel with the throwaway Ed25519 minisign key and serves
#      the image and its signature from a local TLS 1.3 server,
#   5. boots, runs `update apply https://10.0.2.2:<port>/kernel.elf` (download
#      through the kernel HTTPS stack), stages KERNEL.NEW and the pending marker,
#   6. reboots the same disk: the loader tries KERNEL.NEW and the kernel
#      confirms the update.
#
# Log: docs/images/latest/sys-update-https.log
set -euo pipefail

ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
cd "$ROOT"
# shellcheck source=scripts/emulator-env.sh
. "$ROOT/scripts/emulator-env.sh"
# shellcheck source=scripts/login-input.sh
. "$ROOT/scripts/login-input.sh"

PORT="${ANGEL_UPDATE_HTTPS_PORT:-18443}"
KEY="$ROOT/build/local_update_proof.key"
PUB="$ROOT/build/local_update_key.pub"
SRV="$ROOT/build/update-https-proof"
CERTDIR="$ROOT/build/sys-update-https-certs"
IMAGE="$ROOT/build/sys-update-https.img"
VARS="$ROOT/build/OVMF_VARS-sys-update-https.fd"
LOG1="$ROOT/build/sys-update-https-boot1.log"
LOG2="$ROOT/build/sys-update-https-boot2.log"
SRVLOG="$ROOT/build/sys-update-https-server.log"
OUT_LOG="$ROOT/docs/images/latest/sys-update-https.log"

mkdir -p "$ROOT/build" "$ROOT/docs/images/latest"
rm -rf "$SRV" "$CERTDIR"
mkdir -p "$SRV" "$CERTDIR"

# 1. Throwaway TLS chain. The root is compiled into this proof image only when
#    `local-fixture-root` is enabled via ANGEL_LOCAL_FIXTURE=1.
openssl req -x509 -newkey rsa:2048 -nodes \
    -keyout "$CERTDIR/root.key" -out "$CERTDIR/root.pem" -days 3650 -sha256 \
    -subj "/CN=AngelOS Local Update Proof Root" \
    -addext "basicConstraints=critical,CA:TRUE,pathlen:1" \
    -addext "keyUsage=critical,keyCertSign,cRLSign" >/dev/null 2>&1
cat >"$CERTDIR/int.ext" <<'EOF'
basicConstraints=critical,CA:TRUE,pathlen:0
keyUsage=critical,keyCertSign,cRLSign
subjectKeyIdentifier=hash
authorityKeyIdentifier=keyid,issuer
EOF
openssl req -newkey rsa:2048 -nodes \
    -keyout "$CERTDIR/int.key" -out "$CERTDIR/int.csr" \
    -subj "/CN=AngelOS Local Update Proof Intermediate" >/dev/null 2>&1
openssl x509 -req -in "$CERTDIR/int.csr" \
    -CA "$CERTDIR/root.pem" -CAkey "$CERTDIR/root.key" -CAcreateserial \
    -out "$CERTDIR/int.pem" -days 3650 -sha256 \
    -extfile "$CERTDIR/int.ext" >/dev/null 2>&1
cat >"$CERTDIR/leaf.ext" <<'EOF'
basicConstraints=critical,CA:FALSE
keyUsage=critical,digitalSignature,keyEncipherment
extendedKeyUsage=serverAuth
subjectAltName=IP:10.0.2.2,DNS:10.0.2.2
subjectKeyIdentifier=hash
authorityKeyIdentifier=keyid,issuer
EOF
openssl req -newkey rsa:2048 -nodes \
    -keyout "$CERTDIR/leaf.key" -out "$CERTDIR/leaf.csr" \
    -subj "/CN=10.0.2.2" >/dev/null 2>&1
openssl x509 -req -in "$CERTDIR/leaf.csr" \
    -CA "$CERTDIR/int.pem" -CAkey "$CERTDIR/int.key" -CAcreateserial \
    -out "$CERTDIR/leaf.pem" -days 3650 -sha256 \
    -extfile "$CERTDIR/leaf.ext" >/dev/null 2>&1
cat "$CERTDIR/leaf.pem" "$CERTDIR/int.pem" >"$CERTDIR/chain.pem"
openssl x509 -in "$CERTDIR/root.pem" -outform DER -out "$ROOT/build/local_fixture_root.der"

# 2. Throwaway update signing key, wrapped as a minisign public key.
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

# 3. Build with both proof-only features and make the disk image.
if [ -d "$ROOT/build/tools/root/usr/lib/x86_64-linux-gnu" ]; then
    export LD_LIBRARY_PATH="$ROOT/build/tools/root/usr/lib/x86_64-linux-gnu:$ROOT/build/tools/root/lib/x86_64-linux-gnu${LD_LIBRARY_PATH:+:$LD_LIBRARY_PATH}"
fi
ANGEL_UPDATE_TEST_KEY=1 ANGEL_LOCAL_FIXTURE=1 ANGEL_IMAGE_MB=128 \
    bash "$ROOT/scripts/make-image.sh" >/dev/null

# 4. Sign the built kernel (minisign prehashed BLAKE2b-512 mode) and stage it.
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

# 5. Local TLS 1.3 HTTP server. Writes are paced a little so the guest's small
#    e1000 RX ring is not overrun by a multi-megabyte burst.
python3 - "$SRV" "$PORT" "$CERTDIR/chain.pem" "$CERTDIR/leaf.key" >"$SRVLOG" 2>&1 <<'PY' &
import http.server, os, ssl, sys, time, urllib.parse
root, port, certfile, keyfile = sys.argv[1], int(sys.argv[2]), sys.argv[3], sys.argv[4]
ctx = ssl.SSLContext(ssl.PROTOCOL_TLS_SERVER)
ctx.minimum_version = ssl.TLSVersion.TLSv1_3
ctx.load_cert_chain(certfile, keyfile)
class Handler(http.server.BaseHTTPRequestHandler):
    protocol_version = "HTTP/1.1"
    def log_message(self, fmt, *args):
        pass
    def do_GET(self):
        tls = self.request
        try:
            version = tls.version() or "?"
            cipher = tls.cipher()[0] if tls.cipher() else "?"
        except Exception:
            version, cipher = "?", "?"
        sys.stderr.write("GET %s | TLS %s %s\n" % (self.path, version, cipher))
        sys.stderr.flush()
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
                self.send_header("Connection", "close")
                self.end_headers()
                while True:
                    chunk = handle.read(8192)
                    if not chunk:
                        break
                    self.wfile.write(chunk)
                    self.wfile.flush()
                    time.sleep(0.003)
        except (BrokenPipeError, ConnectionResetError, ssl.SSLError):
            pass
        self.close_connection = True
class Server(http.server.ThreadingHTTPServer):
    allow_reuse_address = True
    daemon_threads = True
    def finish_request(self, request, client_address):
        try:
            tls = ctx.wrap_socket(request, server_side=True)
        except Exception as error:
            sys.stderr.write("TLS handshake failed: %r\n" % (error,))
            sys.stderr.flush()
            return
        try:
            self.RequestHandlerClass(tls, client_address, self)
        finally:
            try:
                tls.close()
            except Exception:
                pass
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

echo "[sys-update-https] boot 1: apply signed image over https://10.0.2.2:$PORT"
run_qemu "$LOG1" 220 '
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
printf "su root\r"
sleep 1
printf "angelos\r"
sleep 2
printf "update check\r"
sleep 3
printf "update apply https://10.0.2.2:%s/kernel.elf\r" "'"$PORT"'"
sleep 70
printf "update check\r"
sleep 3
printf "shutdown -y\r"
sleep 3
'

echo "[sys-update-https] boot 2: loader starts KERNEL.NEW and the kernel confirms it"
run_qemu "$LOG2" 95 '
sleep 16
angel_login
sleep 3
printf "update check\r"
sleep 3
printf "shutdown -y\r"
sleep 3
'

sed 's/\x1b\[[0-9;?]*[A-Za-z]//g' "$LOG1" | tr -d '\r' >"$ROOT/build/sys-update-https-boot1-clean.log"
sed 's/\x1b\[[0-9;?]*[A-Za-z]//g' "$LOG2" | tr -d '\r' >"$ROOT/build/sys-update-https-boot2-clean.log"
{
    echo "== AngelOS system update HTTPS proof =="
    echo "url: https://10.0.2.2:$PORT/kernel.elf"
    echo "tls: local test chain (root -> intermediate -> leaf for 10.0.2.2), TLS 1.3"
    echo "trust: proof-only local-fixture-root feature; release anchors unchanged"
    echo "key: throwaway proof key (local-update-key feature); release key unchanged"
    echo
    echo "== host TLS server log =="
    cat "$SRVLOG"
    echo
    echo "== boot 1: update check / update apply https://... / check / shutdown =="
    cat "$ROOT/build/sys-update-https-boot1-clean.log"
    echo
    echo "== boot 2: restart from the same disk after the staged update =="
    cat "$ROOT/build/sys-update-https-boot2-clean.log"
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
reject() {
    if grep -qF -- "$2" "$1"; then
        echo "  FAIL  unexpected in $(basename "$1"): $2"
        FAILED=$((FAILED + 1))
    else
        echo "  ok    absent: $2"
    fi
}

B1="$ROOT/build/sys-update-https-boot1-clean.log"
B2="$ROOT/build/sys-update-https-boot2-clean.log"
expect "$B1" "[loader] update     no update marker"
expect "$B1" "[update] key        Ed25519 minisign release key"
expect "$B1" "Setup complete. Welcome to AngelOS!"
expect "$B1" "[users] switch    angel -> root"
expect "$B1" "[update] marker     none"
expect "$B1" "[update] download   https://10.0.2.2:$PORT/kernel.elf"
expect "$B1" "[update] verified   https://10.0.2.2:$PORT/kernel.elf"
expect "$B1" "signature 3721534F4C474E41 verified"
expect "$B1" "[update] staged     EFI/BOOT/KERNEL.NEW"
expect "$B1" "[update] marker     pending"
expect "$B1" "[update] state      update staged for the next start; reboot to apply"
reject "$B1" "528903C2D3F6CC92"
expect "$SRVLOG" "GET /kernel.elf | TLS TLSv1.3"
expect "$SRVLOG" "GET /kernel.elf.minisig | TLS TLSv1.3"
expect "$B2" "[loader] update     pending update; trying KERNEL.NEW"
expect "$B2" "[loader] update     marker pending | attempts 1/2"
expect "$B2" "[loader] file       KERNEL.NEW"
expect "$B2" "[update] boot confirmed  KERNEL.NEW started and confirmed"
expect "$B2" "[update] marker     confirmed"
expect "$B2" "[update] state      updated image confirmed and active"

if [ "$FAILED" -ne 0 ]; then
    echo "[sys-update-https] FAILED: $FAILED checks; logs: $LOG1 $LOG2 $SRVLOG" >&2
    exit 1
fi
echo "[sys-update-https] PASS - signed image downloaded over HTTPS, staged and confirmed"
echo "[sys-update-https] log: $OUT_LOG"
