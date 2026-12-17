#!/usr/bin/env bash
# Verify a signed AngelOS release artifact without network access.
#
#   bash scripts/verify-release.sh dist/AngelOS-0.1.0-x86_64.iso
#   bash scripts/verify-release.sh AngelOS-0.1.0-x86_64.iso \
#       AngelOS-0.1.0-x86_64.iso.minisig docs/keys/angelos-release.pub
#
# Checks <artifact>.sha256, then the Ed25519 minisign signature. Exits non-zero
# when a check fails or a required file is missing.
set -euo pipefail

ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"

usage() {
    echo "usage: $0 <artifact> [signature] [public-key]" >&2
}

if [ "$#" -lt 1 ] || [ "$#" -gt 3 ]; then
    usage
    exit 2
fi

ARTIFACT="$1"
SIG="${2:-$ARTIFACT.minisig}"
PUB="${3:-$ROOT/docs/keys/angelos-release.pub}"
SUMFILE="$ARTIFACT.sha256"

for file in "$ARTIFACT" "$SIG" "$PUB"; do
    if [ ! -f "$file" ]; then
        echo "[verify] missing file: $file" >&2
        exit 1
    fi
done

if grep -qi 'placeholder' "$PUB"; then
    echo "[verify] $PUB is a placeholder, not a release key" >&2
    echo "[verify] use the project key as described in docs/keys/README.md" >&2
    exit 1
fi

if [ ! -f "$SUMFILE" ]; then
    echo "[verify] missing checksum file: $SUMFILE" >&2
    echo "[verify] a release publishes <artifact>.sha256 next to the signature" >&2
    exit 1
fi

MINISIGN="${ANGELOS_MINISIGN:-}"
if [ -z "$MINISIGN" ]; then
    if command -v minisign >/dev/null 2>&1; then
        MINISIGN="$(command -v minisign)"
    elif [ -x "$ROOT/.tools/bin/minisign" ]; then
        MINISIGN="$ROOT/.tools/bin/minisign"
    else
        echo "[verify] minisign not found; install minisign or set ANGELOS_MINISIGN" >&2
        exit 1
    fi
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

SUM_LINE="$(awk 'NF { print; exit }' "$SUMFILE" | tr -d '\r')"
EXPECTED="$(printf '%s' "$SUM_LINE" | awk '{ print $1 }' | tr 'A-F' 'a-f')"
case "$EXPECTED" in
    '' | *[!0-9a-f]*)
        echo "[verify] malformed SHA-256 in $SUMFILE" >&2
        exit 1
        ;;
esac
if [ "${#EXPECTED}" -ne 64 ]; then
    echo "[verify] malformed SHA-256 in $SUMFILE" >&2
    exit 1
fi

LISTED_NAME="$(printf '%s' "$SUM_LINE" | awk '{ if (NF >= 2) print $2 }')"
LISTED_NAME="${LISTED_NAME#\*}"
if [ -n "$LISTED_NAME" ] && [ "$LISTED_NAME" != "$(basename "$ARTIFACT")" ]; then
    echo "[verify] checksum file names $LISTED_NAME, not $(basename "$ARTIFACT")" >&2
    exit 1
fi

ACTUAL="$(sha256_file "$ARTIFACT")"
if [ "$ACTUAL" != "$EXPECTED" ]; then
    echo "[verify] SHA-256 mismatch for $ARTIFACT" >&2
    echo "[verify] expected $EXPECTED" >&2
    echo "[verify] actual   $ACTUAL" >&2
    exit 1
fi
echo "[verify] sha256    $ACTUAL (matches $SUMFILE)"

if ! "$MINISIGN" -V -p "$PUB" -x "$SIG" -m "$ARTIFACT"; then
    echo "[verify] signature check failed for $ARTIFACT" >&2
    exit 1
fi

echo "[verify] signature ok for $ARTIFACT"
