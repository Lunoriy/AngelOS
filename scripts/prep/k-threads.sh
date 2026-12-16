#!/usr/bin/env bash
# Resolve the threads merge: run the shared recipe and restore main's rtc.rs
# so no duplicate clock functions remain.
set -euo pipefail
bash scripts/prep/threads.sh
git show origin/main:kernel/src/rtc.rs > kernel/src/rtc.rs
rm -f scripts/prep/k-threads.sh
bash -n scripts/test.sh
bash -n scripts/build-user.sh
echo "prep-threads: ok"
