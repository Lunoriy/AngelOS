#!/usr/bin/env bash
# Build, sign and verify the release AngelOS UEFI ISO in one command.
#
#   bash scripts/release-iso.sh
#   ANGELOS_SIGN_KEY=~/.config/angelos/angelos-release.key \
#       bash scripts/release-iso.sh
#   bash scripts/release-iso.sh --name-only
#
# The private key is resolved by scripts/sign-release.sh: ANGELOS_SIGN_KEY,
# keys/angelos/angelos-release.key, keys/angelos/minisign.key, or the only
# *.key file in keys/angelos/. The public key defaults to
# docs/keys/angelos-release.pub and can be overridden with ANGELOS_SIGN_PUB.
#
# Output in dist/:
#   AngelOS-<version>-x86_64.iso           hybrid UEFI ISO
#   AngelOS-<version>-x86_64.iso.minisig   detached Ed25519 minisign signature
#   AngelOS-<version>-x86_64.iso.sha256    sha256sum -c format checksum
#   SHA256SUMS                             same checksum in a shared file
#   angelos-release.pub                    public key used for verification
#   iso-layout.txt                         GPT and El Torito report
set -euo pipefail

ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
cd "$ROOT"

if [ -f "$ROOT/.tools/env" ]; then
    # shellcheck disable=SC1091
    . "$ROOT/.tools/env"
fi

VERSION="$(sed -n 's/^version = "\(.*\)"/\1/p' "$ROOT/kernel/Cargo.toml" | head -n 1)"
if [ -z "$VERSION" ]; then
    echo "[release-iso] cannot read the version from kernel/Cargo.toml" >&2
    exit 1
fi
NAME="AngelOS-${VERSION}-x86_64.iso"
ISO="$ROOT/dist/$NAME"
SIG="$ISO.minisig"
PUB="${ANGELOS_SIGN_PUB:-$ROOT/docs/keys/angelos-release.pub}"

if [ "${1:-}" = "--help" ] || [ "${1:-}" = "-h" ]; then
    sed -n '2,20p' "${BASH_SOURCE[0]}" | sed 's/^# \{0,1\}//'
    exit 0
fi
if [ "${1:-}" = "--name-only" ]; then
    printf '%s\n' "$NAME"
    exit 0
fi
if [ "$#" -gt 0 ]; then
    echo "[release-iso] unknown argument: $1" >&2
    exit 2
fi

if [ ! -f "$PUB" ]; then
    echo "[release-iso] missing public key: $PUB" >&2
    exit 1
fi
if ! bash "$ROOT/scripts/sign-release.sh" --key-path >/dev/null; then
    echo "[release-iso] no signing key available; ISO was not built" >&2
    exit 1
fi

COMMIT="$(git -C "$ROOT" rev-parse --short HEAD 2>/dev/null || echo unknown)"
echo "[release-iso] version $VERSION (commit $COMMIT)"
echo "[release-iso] build, checksum and unsigned ISO layout"
bash "$ROOT/scripts/make-iso.sh"

if [ ! -s "$ISO" ]; then
    echo "[release-iso] make-iso.sh did not produce $ISO" >&2
    exit 1
fi

echo "[release-iso] sign"
bash "$ROOT/scripts/sign-release.sh" "$ISO"

cp -f "$PUB" "$ROOT/dist/angelos-release.pub"

echo "[release-iso] verify"
bash "$ROOT/scripts/verify-release.sh" "$ISO" "$SIG" "$ROOT/dist/angelos-release.pub"

HASH="$(awk 'NR == 1 { print $1 }' "$ISO.sha256")"
BYTES="$(stat -c%s "$ISO")"
MIB="$(awk -v b="$BYTES" 'BEGIN { printf "%.1f", b / 1048576 }')"

echo
echo "[release-iso] artifact  dist/$NAME"
echo "[release-iso] bytes     $BYTES ($MIB MiB)"
echo "[release-iso] sha256    $HASH"
echo "[release-iso] signature dist/$NAME.minisig"
echo "[release-iso] checksum  dist/$NAME.sha256"
echo "[release-iso] public    dist/angelos-release.pub"
echo "[release-iso] verify    bash scripts/verify-release.sh dist/$NAME"
echo "[release-iso] note      Secure Boot must be off; the loader is not signed."
