#!/usr/bin/env bash
# Resolve the pipes-signals merge: keep main's Linux layer, permissions, init
# and timestamps, add pipes, signals, wait4, shell kill and ipc_test.
set -euo pipefail
python3 scripts/prep/pipes-resolve.py
bash -n scripts/test.sh
bash -n scripts/build-user.sh
echo "prep-pipes: ok"
