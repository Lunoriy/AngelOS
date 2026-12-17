#!/usr/bin/env bash
set -euo pipefail
cat scripts/prep/nrd.b64.* | base64 -d | gunzip | git apply --index -
rm -f scripts/prep/nrd.b64.* scripts/prep/net-real-drivers.sh
