#!/usr/bin/env bash
set -euo pipefail
bundle=/tmp/b4.bundle
cat build/b4-bundle-parts/part*.b64 | tr -d '\r\n' | base64 -d > "$bundle"
echo "bundle sha256 $(sha256sum "$bundle" | cut -d' ' -f1)"
test "$(sha256sum "$bundle" | cut -d' ' -f1)" = "fd97c1fa16f91b61041ef81fd254ba88facdd7fb3fc780ee5bb8055a93f53705"
git bundle verify "$bundle"
git fetch "$bundle" refs/heads/p7-browser-b4-js3:refs/remotes/b4branch/branch
ours=$(git rev-parse refs/remotes/b4branch/branch)
echo "pushing branch to $ours"
test "$ours" = "c111581a441eb468291509004ba8c1663fd592bd"
git push --force origin "$ours:refs/heads/p7-browser-b4-js3"
echo "branch pushed; stopping before merge so integrate.yml can merge it cleanly"
exit 1
