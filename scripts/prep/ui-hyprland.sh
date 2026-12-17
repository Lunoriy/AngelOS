#!/usr/bin/env bash
# Merge ui-hyprland onto main: apply the branch delta and drop this helper.
set -euo pipefail
cat scripts/prep/ui-hyprland.part* | base64 -d | gzip -d > /tmp/ui-hyprland.diff
git apply --index /tmp/ui-hyprland.diff
rm -f scripts/prep/ui-hyprland.sh scripts/prep/ui-hyprland.part*
