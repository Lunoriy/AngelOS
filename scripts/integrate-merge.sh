#!/usr/bin/env bash
# Build integrate/<branch> from origin/main and one branch, then record it.
#
# Called by .github/workflows/integrate.yml with BRANCH, MESSAGE and REAPPLY in
# the environment. Details go to build/gates.txt; annotations go to stdout,
# which is the only output of a step that I can read back.
#
# reapply=true first reverts 47a589a. That revert is staged with -n and then
# committed once, so the commit never changes a workflow file: a push that
# changes .github/workflows needs a scope that GITHUB_TOKEN has not.

set +e

branch=$BRANCH
message=$MESSAGE
gates=build/gates.txt

ann() { echo "::error title=$1::$(printf '%s' "$2" | sed 's/%/%25/g' | paste -sd'|' - | cut -c1-600)"; }

mkdir -p build
echo 0 > /tmp/merged
base=$(git rev-parse origin/main)
{
  echo "branch=$branch"
  echo "base=$base"
  echo "reapply=${REAPPLY:-false}"
} > "$gates"
git config user.name "Lunoriy"
git config user.email "297418407+Lunoriy@users.noreply.github.com"
git fetch origin "+refs/heads/*:refs/remotes/origin/*" >> "$gates" 2>&1
git checkout -B "integrate/$branch" origin/main >> "$gates" 2>&1
echo "checkout code=$?" >> "$gates"

# Revert of the revert: brings back what 47a589a removed.
if [ "${REAPPLY:-false}" = "true" ]; then
  git revert -n 47a589a >> "$gates" 2>&1
  rc=$?
  echo "revert code=$rc" >> "$gates"
  if [ "$rc" != "0" ]; then
    echo "revert conflict: $(git diff --name-only --diff-filter=U | paste -sd' ' -)" >> "$gates"
    other=$(git diff --name-only --diff-filter=U | grep -v '^kernel/src/main.rs$' | paste -sd' ' -)
    if [ -n "$other" ]; then
      git reset -q --hard origin/main
      git revert --quit >> "$gates" 2>&1
      echo "revert reset, nothing forced" >> "$gates"
      ann reapply-conflict "other=$other"
      exit 0
    fi
  fi
  # main's kernel/src/main.rs stays: only the mod and use lines of the reverted
  # tree are added, the same rule as for a merge. The reverted copy is in the
  # index; main's copy is still HEAD.
  git show ":0:kernel/src/main.rs" | grep -E '^[[:space:]]*(pub )?(mod|use) ' > /tmp/lines.txt
  git show "origin/main:kernel/src/main.rs" > /tmp/ours.rs
  python3 scripts/main-rs-merge.py /tmp/ours.rs /tmp/lines.txt kernel/src/main.rs >> "$gates" 2>&1
  git add kernel/src/main.rs >> "$gates" 2>&1
  # Keep main's workflows, and drop any workflow file main does not have.
  git checkout origin/main -- .github/workflows >> "$gates" 2>&1
  for f in $(git ls-files .github/workflows); do
    if ! git cat-file -e "origin/main:$f" 2>/dev/null; then
      git rm -q --cached "$f"
      rm -f "$f"
      echo "dropped workflow $f" >> "$gates"
    fi
  done
  git commit -q -m "reapply: undo the compositor revert" -m "47a589a removed the compositor after it had passed the gates once. This commit applies the reverse diff again on top of main. main's kernel/src/main.rs stays, only the module and use lines it needs are added." >> "$gates" 2>&1
  echo "reapply commit code=$?" >> "$gates"
  git revert --quit >> "$gates" 2>&1
  echo "reapply head=$(git rev-parse --short HEAD)" >> "$gates"
  echo "workflow files in this reapply commit: $(git diff --name-only origin/main HEAD -- .github/workflows | paste -sd, -)" >> "$gates"
  if [ "$(git rev-parse HEAD)" = "$base" ]; then
    ann reapply-failed "no reapply commit, see build/gates.txt"
    exit 0
  fi
fi

git merge --no-ff --no-commit "origin/$branch" >> "$gates" 2>&1
echo "merge code=$?" >> "$gates"
echo "unmerged: $(git diff --name-only --diff-filter=U | paste -sd' ' -)" >> "$gates"

# kernel/src/main.rs: main's file stays, only the mod and use lines the branch
# brings are added. A plain merge would drop main's list.
if git ls-files -u -- kernel/src/main.rs | grep -q .; then
  git show ":2:kernel/src/main.rs" > /tmp/ours.rs
  git diff "origin/main...origin/$branch" -- kernel/src/main.rs | grep -E '^[+][[:space:]]*(pub )?(mod|use) ' | sed 's/^[+]//' > /tmp/lines.txt
  python3 scripts/main-rs-merge.py /tmp/ours.rs /tmp/lines.txt kernel/src/main.rs >> "$gates" 2>&1
  echo "main.rs code=$?" >> "$gates"
  git add kernel/src/main.rs >> "$gates" 2>&1
else
  echo "main.rs: no conflict" >> "$gates"
fi

# Markdown: join both sections. Any other file: the branch's version.
for path in $(git diff --name-only --diff-filter=U); do
  case "$path" in
    *.md)
      git show ":2:$path" > /tmp/o.md
      git show ":1:$path" > /tmp/b.md
      git show ":3:$path" > /tmp/t.md
      git merge-file --union /tmp/o.md /tmp/b.md /tmp/t.md
      cp /tmp/o.md "$path"
      echo "md union $path code=$?" >> "$gates"
      ;;
    *)
      git checkout --theirs "$path" >> "$gates" 2>&1
      echo "theirs $path code=$?" >> "$gates"
      ;;
  esac
  git add "$path" >> "$gates" 2>&1
done

git commit -q -m "$message"
echo "commit code=$?" >> "$gates"
if [ "$(git rev-parse HEAD)" = "$base" ]; then
  echo "nothing to merge: origin/$branch is already in main" >> "$gates"
else
  echo "head is now $(git rev-parse --short HEAD)" >> "$gates"
  echo 1 > /tmp/merged
fi
git log --oneline -1 >> "$gates"
ann merge "branch=$branch head=$(git rev-parse --short HEAD) base=$(git rev-parse --short "$base")"
