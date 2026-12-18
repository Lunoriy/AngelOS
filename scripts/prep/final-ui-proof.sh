#!/usr/bin/env bash
set -euo pipefail
d=scripts/prep/final-ui-proof
git apply "$d/change.patch"
cat "$d"/desk.{0,1,2,3} | base64 -d > docs/images/latest/gpu-virgl-1920x1080.png
cat "$d"/boot.{0,1,2,3} | base64 -d > docs/images/latest/boot-menu.png
printf '%s  %s\n' '91e78a106a29bb57bfc476526054920daae408bb94b9b35a48597a6398a46098' 'docs/images/latest/gpu-virgl-1920x1080.png' | sha256sum -c -
printf '%s  %s\n' '8d7e54e690e400b46de899e73aead40924d9a654bf6c4a3a9b11636785b18f60' 'docs/images/latest/boot-menu.png' | sha256sum -c -
rm -rf "$d"
rm -f scripts/prep/final-ui-proof.sh
