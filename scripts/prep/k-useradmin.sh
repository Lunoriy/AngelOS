#!/usr/bin/env bash
# Resolve the feat/useradmin merge: keep main's split shell, port the account
# commands and skeleton-home helpers, and squash the account work to one commit.
set -euo pipefail
python3 - <<'PY'
import subprocess
BRANCH = 'feat/useradmin'
RECIPES = {
    'kernel/src/shell.rs': [
        ('E', 0, 27),
    ],
    'kernel/src/shell/part01.rs': [
        ('E', 0, 4),
        ('S', 9, 12),
        ('E', 5, 151),
        ('S', 145, 149),
        ('E', 153, 155),
        ("L", "    /// keyboard produced; with `echo` true each code point is masked by one\n    /// `*` and removed as a whole character on Backspace.\n    fn read_secret(&mut self, echo: bool) -> Option<usize> {\n"),
        ('E', 158, 165),
        ('S', 172, 175),
        ('E', 166, 186),
        ('S', 172, 175),
        ('E', 187, 342),
        ('S', 295, 315),
        ('E', 343, 352),
    ],
    'kernel/src/shell/part02.rs': [
        ('E', 0, 28),
        ('S', 354, 355),
        ('E', 29, 51),
        ('S', 369, 372),
        ('E', 54, 161),
    ],
    'kernel/src/shell/part04.rs': [
        ('E', 0, 196),
        ('S', 873, 874),
        ('E', 216, 293),
    ],
    'kernel/src/shell/part06.rs': [
        ('E', 0, 154),
        ('S', 1345, 1422),
        ('E', 154, 159),
        ('S', 1427, 1429),
        ('E', 185, 193),
        ('S', 1437, 1438),
        ('E', 201, 219),
        ('S', 1456, 1463),
        ('E', 219, 265),
        ('E', 295, 296),
    ],
    'kernel/src/users.rs': [
        ('E', 0, 24),
        ('B', 23, 27),
        ('E', 24, 129),
        ('B', 129, 131),
        ('E', 129, 130),
        ('B', 132, 153),
        ("L", "    let _ = vfs::create_file(\n"),
        ('B', 154, 159),
        ('E', 135, 262),
        ('B', 286, 287),
        ('E', 262, 532),
        ('B', 550, 556),
        ('E', 536, 557),
        ('B', 577, 579),
        ('E', 559, 570),
        ('B', 590, 592),
        ('E', 570, 594),
        ('B', 616, 636),
        ("L", "        threads: 0,\n"),
        ('B', 636, 643),
        ('E', 594, 716),
    ],
    'kernel/src/vfs.rs': [
        ('E', 0, 1797),
        ("L", "/// Directory whose regular files seed every new home.\npub const SKEL: &str = \"/etc/skel\";\n"),
        ('B', 15, 16),
        ("L", "/// Create `/home/<name>` and copy the regular files from `/etc/skel` into it,\n/// owned by the new account. Directories inside the skeleton are skipped.\npub fn populate_home(name: &str, uid: u32, gid: u32) {\n    if create_home(name, uid, gid).is_err() {\n        return;\n"),
        ('B', 56, 57),
        ("L", "    let home = alloc::format!(\"/home/{}\", name);\n    let root = Credentials::root();\n    let entries = match list_as(SKEL, root) {\n"),
        ('B', 940, 941),
        ("L", "        Err(_) => return,\n"),
        ('B', 131, 132),
        ("L", "    for item in entries {\n        if item.is_dir {\n"),
        ('B', 142, 144),
        ("L", "        let source = alloc::format!(\"{}/{}\", SKEL, item.name);\n        let Ok(bytes) = read_file_as(&source, root) else {\n"),
        ('B', 424, 426),
        ("L", "        let target = alloc::format!(\"{}/{}\", home, item.name);\n        if stat(&target).is_some() {\n"),
        ('B', 142, 144),
        ("L", "        if create_file_mode_as(&target, &bytes, root, item.mode & 0o777).is_ok() {\n            let _ = chown_as(&target, root, Some(uid), Some(gid));\n"),
        ('B', 88, 92),
        ('E', 1797, 2219),
    ],
}

def git_show(rev, path):
    try:
        return subprocess.check_output(["git", "show", f"{rev}:{path}"], text=True)
    except subprocess.CalledProcessError:
        return ""

BRANCH_SHELL = git_show("origin/feat/useradmin", "kernel/src/shell.rs").splitlines(keepends=True)

for path, ops in RECIPES.items():
    main = git_show("origin/main", path).splitlines(keepends=True)
    branch = git_show(f"origin/{BRANCH}", path).splitlines(keepends=True)
    pieces = []
    for op in ops:
        if op[0] == "E":
            pieces.extend(main[op[1]:op[2]])
        elif op[0] == "B":
            pieces.extend(branch[op[1]:op[2]])
        elif op[0] == "S":
            pieces.extend(BRANCH_SHELL[op[1]:op[2]])
        else:
            pieces.append(op[1])
    text = "".join(pieces)
    if "<<<<<<<" in text or ">>>>>>>" in text:
        raise SystemExit("conflict markers remain in " + path)
    open(path, "w", encoding="utf-8").write(text)
PY
git reset --soft origin/main
rm -f scripts/prep/k-useradmin.sh
bash -n scripts/test.sh
echo "prep-useradmin: ok"
