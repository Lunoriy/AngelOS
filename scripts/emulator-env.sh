#!/usr/bin/env bash
# Resolve QEMU + OVMF. Source this from run/test scripts.
#
# On a machine without root, scripts/fetch-emulator.py extracts both into
# ~/.angel-tools and writes ~/.angel-tools/env.sh, which is picked up here.

if [ -f "$HOME/.angel-tools/env.sh" ]; then
    # shellcheck disable=SC1091
    . "$HOME/.angel-tools/env.sh"
fi

# A Debian merged-usr layout keeps some runtime libraries under
# /lib/x86_64-linux-gnu.  env.sh exports only /usr/lib/x86_64-linux-gnu, so add
# the sibling directory next to it; QEMU needs both (libfuse3, libnl).
if [ -n "${ANGEL_OVMF_DIR:-}" ] && [ -n "${LD_LIBRARY_PATH:-}" ]; then
    prefix="${ANGEL_OVMF_DIR%/usr/share/OVMF}"
    if [ -d "$prefix/lib/x86_64-linux-gnu" ]; then
        LD_LIBRARY_PATH="$LD_LIBRARY_PATH:$prefix/lib/x86_64-linux-gnu"
        export LD_LIBRARY_PATH
    fi
fi

ANGEL_QEMU="${ANGEL_QEMU:-$(command -v qemu-system-x86_64 || true)}"
if [ -z "$ANGEL_QEMU" ] || [ ! -x "$ANGEL_QEMU" ]; then
    echo "[env] qemu-system-x86_64 not found." >&2
    echo "[env] install qemu-system-x86 + ovmf, or run: python3 scripts/fetch-emulator.py" >&2
    return 1 2>/dev/null || exit 1
fi

OVMF_DIR=""
for candidate in "${ANGEL_OVMF_DIR:-}" /usr/share/OVMF /usr/share/ovmf /usr/share/edk2/x64 /usr/share/edk2-ovmf; do
    if [ -n "$candidate" ] && [ -d "$candidate" ]; then
        OVMF_DIR="$candidate"
        break
    fi
done
if [ -z "$OVMF_DIR" ]; then
    echo "[env] OVMF firmware not found (looked in /usr/share/OVMF and friends)." >&2
    return 1 2>/dev/null || exit 1
fi

OVMF_CODE=""
OVMF_VARS=""
for candidate in OVMF_CODE.fd OVMF_CODE.2m.fd OVMF_CODE_4M.fd OVMF_CODE.secboot.fd; do
    if [ -f "$OVMF_DIR/$candidate" ]; then
        OVMF_CODE="$OVMF_DIR/$candidate"
        break
    fi
done

case "$OVMF_CODE" in
    *_4M.fd) VARS_CANDIDATES="OVMF_VARS_4M.fd OVMF_VARS.fd" ;;
    *) VARS_CANDIDATES="OVMF_VARS.fd OVMF_VARS.2m.fd OVMF_VARS_4M.fd" ;;
esac
for candidate in $VARS_CANDIDATES; do
    if [ -f "$OVMF_DIR/$candidate" ]; then
        OVMF_VARS="$OVMF_DIR/$candidate"
        break
    fi
done

if [ -z "$OVMF_CODE" ] || [ -z "$OVMF_VARS" ]; then
    echo "[env] OVMF code/vars pair not found in $OVMF_DIR" >&2
    return 1 2>/dev/null || exit 1
fi

export ANGEL_QEMU OVMF_DIR OVMF_CODE OVMF_VARS
