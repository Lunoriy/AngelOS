# Host test for the boot log ring.
#
#   bash scripts/test-bootlog.sh
#
# The kernel is `no_std`, so `cargo test` cannot run its modules. This compiles
# `kernel/src/log.rs` into a host binary through `tests/boot_log.rs`, which
# plugs an in-memory volume into the `Store` trait. No QEMU, no disk, no target.
set -uo pipefail

ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
BIN="$ROOT/build/boot_log_test"
mkdir -p "$ROOT/build"

if ! command -v rustc >/dev/null 2>&1; then
    echo "[bootlog] rustc not found; host test skipped"
    exit 0
fi

echo "[bootlog] host test: tests/boot_log.rs"
if ! rustc --edition 2021 --test "$ROOT/tests/boot_log.rs" -o "$BIN" 2>"$ROOT/build/boot_log_build.log"; then
    cat "$ROOT/build/boot_log_build.log"
    echo "[bootlog] FAIL: the host test did not compile" >&2
    exit 1
fi

if ! "$BIN" >"$ROOT/build/boot_log_test.log" 2>&1; then
    cat "$ROOT/build/boot_log_test.log"
    echo "[bootlog] FAIL: the host test reported failures" >&2
    exit 1
fi

grep -E '^test result:' "$ROOT/build/boot_log_test.log"
echo "[bootlog] PASS - ring, marker, cap and failure rules hold"
