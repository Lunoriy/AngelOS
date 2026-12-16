#!/usr/bin/env bash
# Merge p2-tiling onto main: apply the branch commit on top of main and drop
# this helper before the prep commit.
set -euo pipefail
git fetch -q origin p2-tiling
git cherry-pick -n 4dbf598ea8052f5fd09add337b0d66eb44f86411
rm -f scripts/prep/k-p2-tiling-r23.sh
