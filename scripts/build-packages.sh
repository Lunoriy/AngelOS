#!/usr/bin/env bash
# Build the example packages and the index under build/packages.
#
#   bash scripts/build-packages.sh
#
# Output:
#   build/packages/index
#   build/packages/hello/                 manifest + hello program
#   build/packages/hello-1.0.0.tar        ustar archive
#   build/packages/hello-1.0.0.tar.sha256 checksum next to the archive
#   build/packages/id/                    manifest + id program
#   build/packages/id-1.0.0.tar
#   build/packages/id-1.0.0.tar.sha256
#   build/packages/broken/                manifest + broken program
#   build/packages/broken-1.0.0.tar       archive with one flipped byte
#   build/packages/broken-1.0.0.tar.sha256 checksum of the uncorrupted archive
#
# All three archives fit the VFS 4096-byte file limit, so they can live in
# /system/packages on the AngelData volume. The broken package is listed in the
# index with the checksum of the good archive; its byte was changed after the
# checksum was taken, so `pkg install broken` must refuse it.
set -euo pipefail

ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
OUT="$ROOT/build/packages"
WORK="$OUT/.work"
rm -rf "$OUT"
mkdir -p "$WORK" "$OUT"

CFLAGS=(
    -std=c11 -O2 -g0 -ffreestanding -fno-builtin -fno-stack-protector
    -fno-pic -fno-pie -fno-asynchronous-unwind-tables -mno-red-zone -mcmodel=large
    -Wall -Wextra -Werror
)
LDFLAGS=(
    -nostdlib -static -no-pie -Wl,-T,"$ROOT/user/pkg.ld"
    -Wl,-e,_start -Wl,--build-id=none -Wl,--nmagic
)

gcc "${CFLAGS[@]}" -c "$ROOT/user/runtime.c" -o "$WORK/runtime.o"
for app in hello id; do
    gcc "${CFLAGS[@]}" -c "$ROOT/user/$app.c" -o "$WORK/$app.o"
done

link_small() {
    local object="$1" output="$2"
    gcc "${LDFLAGS[@]}" "$WORK/runtime.o" "$WORK/$object.o" -o "$output"
    strip -s "$output"
    if ! objcopy --strip-section-headers "$output" 2>/dev/null; then
        python3 - "$output" <<'PY'
import struct, sys
path = sys.argv[1]
data = bytearray(open(path, "rb").read())
# ELF64 header: e_shoff at 40 (8 bytes), e_shnum at 60 (2), e_shstrndx at 62 (2).
shoff = struct.unpack_from("<Q", data, 40)[0]
if shoff:
    data = data[:shoff]
    struct.pack_into("<Q", data, 40, 0)
    struct.pack_into("<H", data, 60, 0)
    struct.pack_into("<H", data, 62, 0)
    open(path, "wb").write(data)
PY
    fi
}

write_manifest() {
    local dir="$1" name="$2" version="$3" files="$4"
    cat >"$dir/manifest" <<EOF
# AngelOS package manifest
name=$name
version=$version
files=$files
EOF
}

mkdir -p "$OUT/hello" "$OUT/id" "$OUT/broken"
link_small hello "$OUT/hello/hello"
link_small id "$OUT/id/id"
cp "$OUT/hello/hello" "$OUT/broken/broken"
chmod 755 "$OUT/hello/hello" "$OUT/id/id" "$OUT/broken/broken"
write_manifest "$OUT/hello" hello 1.0.0 hello
write_manifest "$OUT/id" id 1.0.0 id
write_manifest "$OUT/broken" broken 1.0.0 broken

python3 - "$OUT" <<'PY'
import hashlib
import pathlib
import sys

out = pathlib.Path(sys.argv[1])


def tar_header(name, data, mode):
    header = bytearray(512)
    encoded = name.encode()
    header[0:len(encoded)] = encoded
    header[100:108] = ("%07o\0" % mode).encode()
    header[108:116] = b"0000000\0"
    header[116:124] = b"0000000\0"
    header[124:136] = ("%011o\0" % len(data)).encode()
    header[136:148] = b"00000000000\0"
    header[148:156] = b"        "
    header[156:157] = b"0"
    header[257:263] = b"ustar\0"
    header[263:265] = b"00"
    checksum = sum(header)
    header[148:156] = ("%06o\0 " % checksum).encode()
    return bytes(header)


def make_tar(package, files):
    directory = out / package
    entries = [("manifest", (directory / "manifest").read_bytes(), 0o644)]
    for name in files:
        entries.append((name, (directory / name).read_bytes(), 0o755))
    archive = b""
    for name, data, mode in entries:
        archive += tar_header(name, data, mode)
        archive += data
        if len(data) % 512:
            archive += b"\0" * (512 - len(data) % 512)
    archive += b"\0" * 1024
    return archive


index_lines = [
    "# AngelOS package index",
    "# name version sha256 size",
]

for package, files in (("hello", ["hello"]), ("id", ["id"]), ("broken", ["broken"])):
    version = "1.0.0"
    archive_name = f"{package}-{version}.tar"
    archive = make_tar(package, files)
    if len(archive) > 4096:
        raise SystemExit(f"[packages] {archive_name} is {len(archive)} bytes, over the 4096-byte VFS limit")
    digest = hashlib.sha256(archive).hexdigest()
    (out / archive_name).write_bytes(archive if package != "broken" else archive)
    if package == "broken":
        damaged = bytearray(archive)
        damaged[len(damaged) // 2] ^= 0x01
        (out / archive_name).write_bytes(bytes(damaged))
    (out / f"{archive_name}.sha256").write_text(f"{digest}  {archive_name}\n")
    index_lines.append(f"{package} {version} {digest} {len(archive)}")

(out / "index").write_text("\n".join(index_lines) + "\n")
PY

rm -rf "$WORK"
echo "[packages] built hello, id and broken in $OUT"
ls -l "$OUT"/*.tar "$OUT"/index
