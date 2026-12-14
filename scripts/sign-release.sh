#!/usr/bin/env bash
# Sign a release artifact with the AngelOS project key.
#
#   ANGELOS_SIGN_KEY=~/.config/angelos/angelos-release.key \
#       bash scripts/sign-release.sh build/AngelOS-baremetal.img
#
# The key must be an Ed25519 minisign secret key and must live outside this
# repository. The script writes <artifact>.minisig and <artifact>.sha256 next
# to the artifact and prints the SHA-256. No key material is stored here.
set -euo pipefail

ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"

usage() {
    echo "usage: ANGELOS_SIGN_KEY=<private-key> $0 <artifact>" >&2
}

if [ "$#" -ne 1 ]; then
    usage
    exit 2
fi

ARTIFACT="$1"
if [ ! -f "$ARTIFACT" ]; then
    echo "[sign] not a regular file: $ARTIFACT" >&2
    exit 1
fi

KEY="${ANGELOS_SIGN_KEY:-}"
if [ -z "$KEY" ]; then
    echo "[sign] ANGELOS_SIGN_KEY is not set" >&2
    echo "[sign] point it at the private key file, for example ~/.config/angelos/angelos-release.key" >&2
    usage
    exit 1
fi
if [ ! -f "$KEY" ] || [ ! -r "$KEY" ]; then
    echo "[sign] cannot read private key: $KEY" >&2
    exit 1
fi

# A private key inside the checkout can be committed by accident.
KEY_ABS="$(cd "$(dirname "$KEY")" && pwd -P)/$(basename "$KEY")"
case "$KEY_ABS" in
    "$ROOT"/*)
        echo "[sign] refusing a private key inside the repository: $KEY_ABS" >&2
        echo "[sign] keep it outside the checkout, for example in ~/.config/angelos/" >&2
        exit 1
        ;;
esac

MINISIGN="${ANGELOS_MINISIGN:-minisign}"
if ! command -v "$MINISIGN" >/dev/null 2>&1; then
    echo "[sign] minisign not found; install minisign or set ANGELOS_MINISIGN" >&2
    exit 1
fi

sha256_file() {
    if command -v sha256sum >/dev/null 2>&1; then
        sha256sum "$1" | awk '{ print $1 }'
    elif command -v shasum >/dev/null 2>&1; then
        shasum -a 256 "$1" | awk '{ print $1 }'
    else
        openssl dgst -sha256 "$1" | awk '{ print $NF }'
    fi
}

SIG="$ARTIFACT.minisig"
SUMFILE="$ARTIFACT.sha256"
SIG_TMP="$SIG.tmp.$$"
SUM_TMP="$SUMFILE.tmp.$$"
cleanup() { rm -f "$SIG_TMP" "$SUM_TMP"; }
trap cleanup EXIT

# Write both outputs under temporary names, so a failed password prompt or a
# failed signature leaves any existing release files untouched.
"$MINISIGN" -S -s "$KEY" -x "$SIG_TMP" -m "$ARTIFACT"

HASH="$(sha256_file "$ARTIFACT")"
printf '%s  %s\n' "$HASH" "$(basename "$ARTIFACT")" > "$SUM_TMP"
mv -f "$SIG_TMP" "$SIG"
mv -f "$SUM_TMP" "$SUMFILE"
trap - EXIT

echo "[sign] artifact  $ARTIFACT"
echo "[sign] sha256    $HASH"
echo "[sign] signature $SIG"
echo "[sign] checksum  $SUMFILE"
