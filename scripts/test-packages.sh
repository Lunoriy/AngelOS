#!/usr/bin/env bash
# Package host tests: build the example packages, then run tests/packages.rs
# against an in-memory fake volume and against the real build/packages files,
# and tests/pkg_net.rs against recorded mirror responses.
#
#   bash scripts/test-packages.sh
set -uo pipefail

ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
export PATH="$ROOT/build/tools/root/usr/bin:$HOME/.cargo/bin:$PATH"
mkdir -p "$ROOT/build"

bash "$ROOT/scripts/build-packages.sh" || {
    echo "[packages-test] build-packages failed" >&2
    exit 1
}

if ! command -v rustc >/dev/null 2>&1; then
    echo "[packages-test] rustc is required for tests/packages.rs" >&2
    exit 1
fi

BIN="$ROOT/build/packages-test"
rustc --edition 2021 --test "$ROOT/tests/packages.rs" -o "$BIN" || {
    echo "[packages-test] compile failed" >&2
    exit 1
}
ANGEL_PACKAGE_DIR="$ROOT/build/packages" "$BIN" || exit 1

NET_BIN="$ROOT/build/pkg-net-test"
rustc --edition 2021 --test "$ROOT/tests/pkg_net.rs" -o "$NET_BIN" || {
    echo "[packages-test] mirror test compile failed" >&2
    exit 1
}
"$NET_BIN"
