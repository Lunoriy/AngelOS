#!/usr/bin/env bash
set -euo pipefail
cat patches/p8fix/input.gz.00 | gzip -dc > /tmp/p8-input.patch
cat patches/p8fix/desktop.gz.00 patches/p8fix/desktop.gz.01 | gzip -dc > /tmp/p8-desktop.patch
cat patches/p8fix/ui.gz.00 patches/p8fix/ui.gz.01 | gzip -dc > /tmp/p8-ui.patch
git apply /tmp/p8-input.patch
git apply /tmp/p8-desktop.patch
git apply /tmp/p8-ui.patch
rm -rf patches/p8fix scripts/prep/p8-display-merge.sh
