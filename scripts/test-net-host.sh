#!/usr/bin/env bash
# Host tests for the network modules that need no hardware.
#
#   scripts/test-net-host.sh            run every host test
#   scripts/test-net-host.sh udp_       run the tests whose name contains "udp_"
#
# The kernel crate builds for x86_64-unknown-none; this crate builds the same
# source files for the host, so the target is passed explicitly to override
# .cargo/config.toml.
set -euo pipefail

ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
HOST_TARGET="${ANGEL_HOST_TARGET:-$(rustc -vV | sed -n 's/^host: //p')}"

cd "$ROOT"
cargo test --manifest-path host-tests/Cargo.toml --target "$HOST_TARGET" -- "$@"
