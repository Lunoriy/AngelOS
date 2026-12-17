#!/usr/bin/env bash
set -euo pipefail
base=1a3d2db027bf7cae2fe948d92fd37c74769f40f4
cat patches/install-disk2.patch.gz.b64.* | base64 -d | gzip -dc > /tmp/install-disk.patch
git fetch origin main
git reset --hard "$base"
git apply --3way /tmp/install-disk.patch
git add -A
tree=$(git write-tree)
export GIT_AUTHOR_NAME="Lunoriy"
export GIT_AUTHOR_EMAIL="297418407+Lunoriy@users.noreply.github.com"
export GIT_COMMITTER_NAME="Lunoriy"
export GIT_COMMITTER_EMAIL="297418407+Lunoriy@users.noreply.github.com"
branch_commit=$(printf '%s\n' "install: add ISO shell disk installer" | git commit-tree "$tree" -p "$base")
git push origin "$branch_commit:refs/heads/feat/install-disk"
current=$(git rev-parse origin/main)
if [ "$current" = "$base" ]; then
  merge_commit=$(printf '%s\n' "Merge branch 'feat/install-disk' into main" | git commit-tree "$tree" -p "$current" -p "$branch_commit")
else
  git reset --hard "$current"
  git merge --no-ff --no-commit "$branch_commit" || true
  if git ls-files -u | grep -q .; then
    for path in $(git diff --name-only --diff-filter=U); do
      case "$path" in
        *.md)
          git show ":2:$path" > /tmp/o.md
          git show ":1:$path" > /tmp/b.md
          git show ":3:$path" > /tmp/t.md
          git merge-file --union /tmp/o.md /tmp/b.md /tmp/t.md
          cp /tmp/o.md "$path"
          ;;
        *)
          echo "unresolved overlap: $path" >&2
          git merge --abort || true
          exit 1
          ;;
      esac
      git add "$path"
    done
  fi
  mt=$(git write-tree)
  merge_commit=$(printf '%s\n' "Merge branch 'feat/install-disk' into main" | git commit-tree "$mt" -p "$current" -p "$branch_commit")
  git merge --quit || true
fi
git reset --hard "$merge_commit"
mkdir -p build
printf 'stage prep\n' >> build/gates.txt
