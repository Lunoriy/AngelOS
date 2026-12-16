#!/usr/bin/env bash
# Merge mai-pet onto main: apply the branch delta relative to its base, keep
# both helper scripts executable, and drop this helper before the prep commit.
set -euo pipefail
git checkout -q HEAD -- build/gates.txt
git fetch -q origin mai-pet
git diff dd8b58c4c1d70c9dc862e47ce37d68eb5264490a origin/mai-pet -- . ':(exclude)build/gates.txt' > /tmp/mai-pet.diff
git apply --3way /tmp/mai-pet.diff || true
unmerged="$(git diff --name-only --diff-filter=U | sort | tr '\n' ' ')"
if [ -n "$unmerged" ]; then
  echo "unexpected conflicts: $unmerged" >&2
  exit 1
fi
test -f kernel/src/gfx/desktop_pet.rs
grep -q '^desktop-pet = \[\]$' kernel/Cargo.toml
chmod +x scripts/build.sh scripts/run.sh
git add --chmod=+x scripts/build.sh scripts/run.sh
rm -f scripts/prep/k-mai-pet-r23.sh
