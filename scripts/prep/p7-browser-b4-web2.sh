#!/usr/bin/env bash
set -euo pipefail
bundle=/tmp/b4web.bundle
curl -fsSL --retry 5 -X POST -o "$bundle" https://temp.sh/stfEH/b4web.bundle
echo "bundle sha256 $(sha256sum "$bundle" | cut -d' ' -f1)"
test "$(sha256sum "$bundle" | cut -d' ' -f1)" = "dc1400b13a2ea1ea29ab4a000e42ed95e57ef2f530a0ca38441cd95a05dec1b9"
git bundle verify "$bundle"
git fetch "$bundle" refs/heads/p7-browser-b4-web2:refs/remotes/b4branch/branch
ours=$(git rev-parse refs/remotes/b4branch/branch)
echo "pushing branch to $ours"
test "$ours" = "77bf9eac8c9affa0b7339e70a614ee371827e51b"
git push --force origin "$ours:refs/heads/p7-browser-b4-web2"
echo "branch pushed; stopping before merge so integrate.yml can merge it cleanly"
exit 1
