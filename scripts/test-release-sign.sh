#!/usr/bin/env bash
# Host tests for release artifact naming, checksum and signature verification.
#
#   bash scripts/test-release-sign.sh
#
# Uses a throwaway minisign key generated under build/. It never touches the
# project private key and never signs a real release artifact.
set -euo pipefail

ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
cd "$ROOT"

if [ -f "$ROOT/.tools/env" ]; then
    # shellcheck disable=SC1091
    . "$ROOT/.tools/env"
fi

MINISIGN="${ANGELOS_MINISIGN:-}"
if [ -z "$MINISIGN" ]; then
    if command -v minisign >/dev/null 2>&1; then
        MINISIGN="$(command -v minisign)"
    elif [ -x "$ROOT/.tools/bin/minisign" ]; then
        MINISIGN="$ROOT/.tools/bin/minisign"
    else
        echo "[release-sign-test] minisign not found; install minisign or set ANGELOS_MINISIGN" >&2
        exit 1
    fi
fi
export ANGELOS_MINISIGN="$MINISIGN"

python3 "$ROOT/tests/release_sign.py"
