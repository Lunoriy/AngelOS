#!/usr/bin/env bash
# Sign a release artifact with the AngelOS project key (minisign/Ed25519).
#
#   bash scripts/sign-release.sh dist/AngelOS-0.1.0-x86_64.iso
#   ANGELOS_SIGN_KEY=~/.config/angelos/angelos-release.key \
#       bash scripts/sign-release.sh dist/AngelOS-0.1.0-x86_64.iso
#
# The key is resolved in this order:
#   1. ANGELOS_SIGN_KEY
#   2. keys/angelos/angelos-release.key or keys/angelos/minisign.key
#   3. the only *.key file in keys/angelos/
#
# keys/ is ignored by git. A key inside the checkout is accepted only when git
# confirms it is ignored, so a private key can never be committed by accident.
# The script writes <artifact>.minisig and <artifact>.sha256 next to the
# artifact and prints the SHA-256. Key material is never printed or stored.
set -euo pipefail

ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
cd "$ROOT"

usage() {
    echo "usage: ANGELOS_SIGN_KEY=<private-key> $0 <artifact>" >&2
}

resolve_minisign() {
    local candidate="${ANGELOS_MINISIGN:-}"
    if [ -n "$candidate" ]; then
        if [ -x "$candidate" ] || command -v "$candidate" >/dev/null 2>&1; then
            printf '%s\n' "$candidate"
            return 0
        fi
        echo "[sign] ANGELOS_MINISIGN is not executable: $candidate" >&2
        return 1
    fi
    if command -v minisign >/dev/null 2>&1; then
        command -v minisign
        return 0
    fi
    if [ -x "$ROOT/.tools/bin/minisign" ]; then
        printf '%s\n' "$ROOT/.tools/bin/minisign"
        return 0
    fi
    echo "[sign] minisign not found; install minisign or set ANGELOS_MINISIGN" >&2
    return 1
}

resolve_key() {
    local key="${ANGELOS_SIGN_KEY:-}"
    if [ -z "$key" ]; then
        local candidates=()
        for candidate in \
            "$ROOT/keys/angelos/angelos-release.key" \
            "$ROOT/keys/angelos/minisign.key"; do
            if [ -f "$candidate" ]; then
                candidates+=("$candidate")
                break
            fi
        done
        if [ "${#candidates[@]}" -eq 0 ] && [ -d "$ROOT/keys/angelos" ]; then
            while IFS= read -r candidate; do
                candidates+=("$candidate")
            done < <(find "$ROOT/keys/angelos" -maxdepth 1 -type f -name '*.key' | sort)
        fi
        if [ "${#candidates[@]}" -eq 1 ]; then
            key="${candidates[0]}"
        elif [ "${#candidates[@]}" -gt 1 ]; then
            echo "[sign] more than one key under keys/angelos; set ANGELOS_SIGN_KEY" >&2
            return 1
        fi
    fi
    if [ -z "$key" ]; then
        echo "[sign] no private key: set ANGELOS_SIGN_KEY or put the key at keys/angelos/angelos-release.key" >&2
        return 1
    fi
    if [ ! -f "$key" ] || [ ! -r "$key" ]; then
        echo "[sign] cannot read private key: $key" >&2
        return 1
    fi

    local key_abs
    key_abs="$(realpath "$key")"
    case "$key_abs" in
        "$ROOT"/*)
            local rel="${key_abs#"$ROOT"/}"
            if git -C "$ROOT" rev-parse --is-inside-work-tree >/dev/null 2>&1; then
                if git -C "$ROOT" ls-files --error-unmatch -- "$rel" >/dev/null 2>&1; then
                    echo "[sign] refusing a private key tracked by git: $rel" >&2
                    return 1
                fi
                if ! git -C "$ROOT" check-ignore -q -- "$rel"; then
                    echo "[sign] refusing a private key inside the repository that is not ignored: $rel" >&2
                    echo "[sign] keep it under keys/angelos/ or outside the checkout" >&2
                    return 1
                fi
            else
                case "$rel" in
                    keys/angelos/* | .tools/*) ;;
                    *)
                        echo "[sign] refusing a private key inside the repository: $rel" >&2
                        return 1
                        ;;
                esac
            fi
            ;;
    esac
    printf '%s\n' "$key_abs"
}

# Path probe used by scripts/release-iso.sh before it starts a long build.
if [ "${1:-}" = "--key-path" ]; then
    resolve_key
    exit 0
fi

if [ "$#" -ne 1 ]; then
    usage
    exit 2
fi

ARTIFACT="$1"
if [ ! -f "$ARTIFACT" ]; then
    echo "[sign] not a regular file: $ARTIFACT" >&2
    exit 1
fi

KEY="$(resolve_key)"
MINISIGN="$(resolve_minisign)"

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
printf '%s  %s\n' "$HASH" "$(basename "$ARTIFACT")" >"$SUM_TMP"
mv -f "$SIG_TMP" "$SIG"
mv -f "$SUM_TMP" "$SUMFILE"
trap - EXIT

echo "[sign] artifact  $ARTIFACT"
echo "[sign] sha256    $HASH"
echo "[sign] signature $SIG"
echo "[sign] checksum  $SUMFILE"
