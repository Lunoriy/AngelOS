#!/bin/bash
# feat/editor moves the body of kernel/src/shell.rs into kernel/src/shell/
# part01.rs .. part12.rs. Branches merged before it change shell.rs, so the
# parts of the branch are stale. scripts/prep-editor.py takes only the four real
# changes of the branch from those parts, puts them on the merged shell.rs, and
# splits the result at the same boundaries the branch uses.

set -euo pipefail

python3 scripts/prep-editor.py

# The module head has to include twelve parts, no more and no fewer.
test "$(ls kernel/src/shell/part*.rs | wc -l)" = "12"
