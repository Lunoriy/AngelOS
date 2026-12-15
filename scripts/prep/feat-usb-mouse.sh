#!/bin/bash
# The merge of feat/usb-mouse takes the branch's kernel/src/input.rs, because
# git sees a conflict and scripts/integrate-merge.sh takes "theirs" for every
# file that is not markdown. That drops what feat/files-2 added to the same file:
# the PS/2 mouse (Mouse, init_mouse, poll_mouse, unread). The branch adds the USB
# pointer (Pointer, pump_pointer) at the same two places, so both blocks are
# needed and the file is merged again with --union: main's block first, then the
# branch's.

set -euo pipefail

file=kernel/src/input.rs
branch=origin/feat/usb-mouse
base=$(git merge-base origin/main "$branch")
dir=$(mktemp -d)

git show "origin/main:$file" > "$dir/ours"
git show "$base:$file" > "$dir/base"
git show "$branch:$file" > "$dir/theirs"
git merge-file -p --union "$dir/ours" "$dir/base" "$dir/theirs" > "$file"
rm -rf "$dir"

# Both sides have to be in the file, or the build is wrong.
grep -q "fn unread" "$file"
grep -q "pub struct Mouse" "$file"
grep -q "fn pump_pointer" "$file"
if grep -q '^<<<<<<<' "$file"; then
    echo "input.rs still has conflict markers" >&2
    exit 1
fi
echo "input.rs: main's PS/2 mouse and the branch's USB pointer are both in"
