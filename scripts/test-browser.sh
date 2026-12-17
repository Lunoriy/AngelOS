#!/usr/bin/env bash
set -euo pipefail
cd "$(dirname "$0")/.."
mkdir -p build
rustc --edition 2021 --test user/browser/document.rs -o build/document-test
build/document-test
for suite in browser browser_local tls13 revocation x509; do
    rustc --edition 2021 --test "tests/$suite.rs" -o "build/$suite-test"
    "build/$suite-test"
done
