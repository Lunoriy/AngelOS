#!/usr/bin/env bash
set -euo pipefail
d=scripts/prep/final-ui-proof
git apply "$d/change.patch"
python3 - <<'PY'
from pathlib import Path
p = Path('scripts/prep/final-ui-proof')
s = (p / 'b00').read_text().strip()
assert len(s) == 664, len(s)
(p / 'b00').write_text(s[:339] + s[403:])
s = (p / 'b28').read_text().strip()
assert len(s) == 662, len(s)
(p / 'b28').write_text(s[:600])
PY
cat "$d"/d?? | base64 -d > docs/images/latest/gpu-virgl-1920x1080.png
cat "$d"/b?? | base64 -d > docs/images/latest/boot-menu.png
printf '%s  %s\n' '91e78a106a29bb57bfc476526054920daae408bb94b9b35a48597a6398a46098' 'docs/images/latest/gpu-virgl-1920x1080.png' | sha256sum -c -
printf '%s  %s\n' '8d7e54e690e400b46de899e73aead40924d9a654bf6c4a3a9b11636785b18f60' 'docs/images/latest/boot-menu.png' | sha256sum -c -
rm -rf "$d"
rm -f scripts/prep/final-ui-proof.sh
