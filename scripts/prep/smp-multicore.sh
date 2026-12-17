#!/usr/bin/env bash
set -euo pipefail
cat scripts/prep/smp.b64.* | base64 -d | gunzip | git apply --index -
rm -f scripts/prep/smp.b64.* scripts/prep/smp-multicore.sh
