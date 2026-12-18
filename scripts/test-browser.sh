#!/usr/bin/env bash
set -euo pipefail
cd "$(dirname "$0")/.."
mkdir -p build
rustc --edition 2021 --test user/browser/document.rs -o build/document-test
build/document-test
for suite in browser browser_local browser_b3 browser_b3_js browser_b4_js browser_b4_web tls13 revocation x509 https_stream https_url; do
    rustc --edition 2021 --test "tests/$suite.rs" -o "build/$suite-test"
    "build/$suite-test"
done
