#!/usr/bin/env bash
set -euo pipefail
base=$(git rev-parse origin/main)
cat patches/install-disk2.patch.gz.b64.* | base64 -d | gzip -dc > /tmp/install-disk.patch
git reset --hard "$base"
git apply --index /tmp/install-disk.patch
tree=$(git write-tree)
export GIT_AUTHOR_NAME="Lunoriy"
export GIT_AUTHOR_EMAIL="297418407+Lunoriy@users.noreply.github.com"
export GIT_COMMITTER_NAME="Lunoriy"
export GIT_COMMITTER_EMAIL="297418407+Lunoriy@users.noreply.github.com"
branch_commit=$(printf '%s\n' "install: add ISO shell disk installer" | git commit-tree "$tree" -p "$base")
merge_commit=$(printf '%s\n' "Merge branch 'feat/install-disk' into main" | git commit-tree "$tree" -p "$base" -p "$branch_commit")
git push origin "$branch_commit:refs/heads/feat/install-disk"
git reset --hard "$merge_commit"
mkdir -p build
printf 'stage prep\n' >> build/gates.txt
