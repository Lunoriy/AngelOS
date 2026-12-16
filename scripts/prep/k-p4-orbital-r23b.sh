#!/usr/bin/env bash
# Merge p4-orbital onto main: apply the branch commit, resolve the conflicts by
# content, and drop this helper before the prep commit.
set -euo pipefail
git checkout -q HEAD -- build/gates.txt
git fetch -q origin p4-orbital
git cherry-pick -n 423de1fc1542924903fff09a055bf127a2d647f5 || true
unmerged="$(git diff --name-only --diff-filter=U | sort | tr '\n' ' ')"
if [ "$unmerged" != "CHANGELOG.md build/gates.txt kernel/src/main.rs kernel/src/wallpaper/boot.rs " ]; then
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
resolve('CHANGELOG.md', lambda ours, theirs: theirs + ours)
def main_rs(ours, theirs):
    call = ''.join(l for l in theirs.splitlines(keepends=True) if 'splash::panic_takeover' in l)
    return call + ours
resolve('kernel/src/main.rs', main_rs)
def boot_rs(ours, theirs):
    kept = ''.join(l for l in ours.splitlines(keepends=True) if l.strip() != 'compositor.frame();')
    return kept + theirs
resolve('kernel/src/wallpaper/boot.rs', boot_rs)
p = pathlib.Path('build/gates.txt')
s = p.read_text()
s2, n = pat.subn(lambda m: m.group(1), s)
if n != 1:
    raise SystemExit('expected one gates conflict')
p.write_text(s2)
PY
git checkout origin/p4-orbital -- scripts/test-orbital-boot.py
rm -f scripts/prep/k-p4-orbital-r23b.sh
