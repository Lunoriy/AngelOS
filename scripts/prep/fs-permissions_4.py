import re

p = "./kernel/src/shell/part05.rs"
t = open(p, encoding="utf-8").read()

i = t.index("<<<<<<< HEAD\nfn format_stamp")
j = t.index(">>>>>>> origin/fs-permissions\n", i) + len(">>>>>>> origin/fs-permissions\n")
block = t[i:j]
main_part = block.split("=======\n", 1)[0].split("<<<<<<< HEAD\n", 1)[1]
branch_part = block.split("=======\n", 1)[1].rsplit(">>>>>>> origin/fs-permissions\n", 1)[0]
# main part: keep only format_stamp function
fmt_end = main_part.index("fn vfs_list_path")
format_stamp = main_part[:fmt_end]
# branch part: insert timestamps into long_entry
old_long = '''    alloc::format!(
        "{} owner={} group={} size={} {}",
        mode_text,
        account_label(entry.uid),
        group_label(entry.gid),
        entry.size,
        entry.name
    )'''
new_long = '''    alloc::format!(
        "{} owner={} group={} size={} modified={} accessed={} {}",
        mode_text,
        account_label(entry.uid),
        group_label(entry.gid),
        entry.size,
        format_stamp(entry.modified),
        format_stamp(entry.accessed),
        entry.name
    )'''
if branch_part.count(old_long) != 1:
    raise SystemExit("long_entry body not found")
branch_part = branch_part.replace(old_long, new_long, 1)
t = t[:i] + format_stamp + branch_part + t[j:]

t = t.replace(
    """<<<<<<< HEAD
                    crate::kprintln!(
                        "[vfs] entry     {:<16} uid={} gid={} mode={:#o} {} size={} modified={} accessed={}",
                        entry.name,
                        entry.uid,
                        entry.gid,
                        entry.mode,
                        if entry.is_dir() { "dir" } else { "file" },
                        entry.size,
                        format_stamp(entry.modified),
                        format_stamp(entry.accessed)
                    );
=======
                    crate::kprintln!("[vfs] long      {}", long_entry(&entry));
>>>>>>> origin/fs-permissions
""",
    """                    crate::kprintln!("[vfs] long      {}", long_entry(&entry));
""",
    1,
)

# drop the leftover main vfs_list / vfs_list_path / command_ls before command_stat
start = t.index("fn vfs_list(args: &[&str]) {\n    let path = args.first().copied().unwrap_or(\".\");")
end = t.index("fn command_stat(args: &[&str]) {", start)
t = t[:start] + "fn command_ls(args: &[&str]) {\n    vfs_list(args);\n}\n\n" + t[end:]

if "<<<<<<<" in t or ">>>>>>>" in t:
    raise SystemExit("markers remain in part05")
open(p, "w", encoding="utf-8").write(t)
print("part05 ok")


for path in ("kernel/src/vfs.rs", "kernel/src/syscall.rs", "kernel/src/user.rs", "kernel/src/process.rs",
             "kernel/src/shell/part02.rs", "kernel/src/shell/part05.rs", "kernel/src/shell/part12.rs",
             "libs/angelfs/src/body_a.rs", "libs/angelfs/src/body_b.rs", "user/runtime.h",
             "scripts/build-user.sh", "CHANGELOG.md"):
    body = open(path, encoding="utf-8").read()
    if "<<<<<<<" in body or ">>>>>>>" in body:
        raise SystemExit("conflict markers remain in " + path)
print("prep-fsperm: resolved")
