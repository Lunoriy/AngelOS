#!/usr/bin/env bash
set -euo pipefail
out=/tmp/fix-release-hardening.patch
cat scripts/prep/fix-release-hardening.patch.b64.* | base64 -d | gzip -dc > "$out"
trap 'rm -f "$out"' EXIT
echo "1429fcffa94b684f1453faccb8a264023f63e0edc04d30f39f2bb5c07338966d  $out" | sha256sum -c -
git apply --index "$out"
rm -f scripts/prep/fix-release-hardening.sh scripts/prep/fix-release-hardening.patch.b64.*
rm -f "$out"
trap - EXIT
