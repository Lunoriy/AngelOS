#!/usr/bin/env bash
# Merge p3-apps onto main: apply the branch commit, resolve the conflicts by
# content, and drop this helper before the prep commit.
set -euo pipefail
git checkout -q HEAD -- build/gates.txt
git fetch -q origin p3-apps
git cherry-pick -n 134e9c9700915f3ca2e4007cb8be57d62458d06b || true
unmerged="$(git diff --name-only --diff-filter=U | sort | tr '\n' ' ')"
if [ "$unmerged" != "build/gates.txt kernel/src/shell/part12.rs " ]; then
  echo "unexpected conflicts: $unmerged" >&2
  exit 1
fi
python3 - <<'PY'
import pathlib, re
pat = re.compile(r'^<<<<<<< [^\n]*\n(.*?)^=======\n(.*?)^>>>>>>> [^\n]*\n', re.S | re.M)
def resolve(path, fn):
    p = pathlib.Path(path)
    s = p.read_text()
    s2, n = pat.subn(lambda m: fn(m.group(1), m.group(2)), s)
    if n != 1:
        raise SystemExit(f'expected one conflict block in {path}, got {n}')
    p.write_text(s2)
resolve('kernel/src/shell/part12.rs', lambda ours, theirs: ours + theirs)
resolve('build/gates.txt', lambda ours, theirs: ours)
PY
rm -f scripts/prep/k-p3-apps-r23.sh
