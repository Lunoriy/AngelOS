#!/usr/bin/env bash
set -euo pipefail
curl -fsSL https://paste.rs/DMaFo -o /tmp/p1.patch
curl -fsSL https://paste.rs/Xqwmq -o /tmp/p2.patch
curl -fsSL https://paste.rs/Ti0di -o /tmp/p3.patch
sha256sum -c <<'EOF'
64025e33825910dc2a41f270803c1bbf86234e6817497812cad167f6669dfe32  /tmp/p1.patch
314a2e9fa867684ab3629e31a95d6610f00c512ed56deff216aae666b7c408a2  /tmp/p2.patch
2816b5c9fe10f8982fcec12ce1843a1d00aa3b45e14676e8a1c74695bbc673ea  /tmp/p3.patch
EOF
git apply --index /tmp/p1.patch
git apply --index /tmp/p2.patch
git apply --index /tmp/p3.patch
git add -f docs/images/latest/https-download.log
