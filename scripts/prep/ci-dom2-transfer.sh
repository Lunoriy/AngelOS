#!/usr/bin/env bash
set -euo pipefail
mkdir -p /tmp/dom2-parts
cat build/dom2-parts/part*.b64 | tr -d '\r\n' | base64 -d > /tmp/dom2.bundle
test "$(sha256sum /tmp/dom2.bundle | cut -d' ' -f1)" = "$(cat build/dom2-parts/SHA256)"
git bundle verify /tmp/dom2.bundle
git fetch /tmp/dom2.bundle refs/heads/p7-browser-b4-dom2:refs/remotes/dom2/branch
sha=$(git rev-parse refs/remotes/dom2/branch)
test "$sha" = "36f169aa81137f836ef1916d8e74e3c2049bea6b"
git push --force origin "$sha:refs/heads/p7-browser-b4-dom2"
echo "pushed p7-browser-b4-dom2 at $sha"

exit 1
