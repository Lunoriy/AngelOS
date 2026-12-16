import re


def read(path):
    return open(path, encoding="utf-8").read()


def write(path, text):
    open(path, "w", encoding="utf-8").write(text)


def sub(text, old, new, count=1):
    found = text.count(old)
    if found != count:
        raise SystemExit(f"expected {count} got {found} for {old[:80]!r}")
    return text.replace(old, new, count)


root = "./"

p = root + "libs/angelfs/src/body_a.rs"
t = read(p)
t = sub(
    t,
    """<<<<<<< HEAD
/// On-disk format version written by [`Volume::format`].
pub const VERSION: u32 = 3;
/// Version 2 layout: same geometry as version 3, no inode timestamps.
=======
/// On-disk format version written by [`Volume::format`]. Version 3 adds the
/// permission fields (mode, owner uid, group gid) for files and directories.
pub const VERSION: u32 = 3;
/// Version 2 kept the same geometry without enforced permission defaults.
>>>>>>> origin/fs-permissions
""",
    """/// On-disk format version written by [`Volume::format`]. Version 3 adds the
/// permission fields (mode, owner uid, group gid) for files and directories,
/// and the inode timestamps (created, modified, accessed).
pub const VERSION: u32 = 3;
/// Version 2 kept the same geometry without the version 3 permission defaults
/// or the inode timestamps.
""",
)
t = re.sub(
    r"<<<<<<< HEAD\nconst GEO_V2: Geometry = Geometry \{.*?=======\n(const fn modern_geometry.*?)>>>>>>> origin/fs-permissions\n",
    r"\1",
    t,
    count=1,
    flags=re.S,
)
if "<<<<<<<" in t:
    raise SystemExit("body_a markers remain")
write(p, t)

# ---- body_b.rs
p = root + "libs/angelfs/src/body_b.rs"
t = read(p)
t = sub(
    t,
    """<<<<<<< HEAD
            node.mode = mode;
            node.created = now;
            node.modified = now;
            node.accessed = now;
=======
            node.mode = mode & 0o777;
>>>>>>> origin/fs-permissions
""",
    """            node.mode = mode & 0o777;
            node.created = now;
            node.modified = now;
            node.accessed = now;
""",
)
write(p, t)

# ---- process.rs imports
p = root + "kernel/src/process.rs"
t = read(p)
t = sub(
    t,
    """<<<<<<< HEAD
use crate::linux_syscall::{self, FdKind, FdTable, MAX_FDS};
use crate::sync::SpinLock;
=======
use crate::permissions::{Credentials, MAX_GROUPS, UMASK_DEFAULT};
>>>>>>> origin/fs-permissions
""",
    """use crate::linux_syscall::{self, FdKind, FdTable, MAX_FDS};
use crate::permissions::{Credentials, MAX_GROUPS, UMASK_DEFAULT};
use crate::sync::SpinLock;
""",
)
write(p, t)

# ---- shell/part02.rs
p = root + "kernel/src/shell/part02.rs"
t = read(p)
t = sub(
    t,
    """<<<<<<< HEAD
    CommandHelp { name: "git", argument: Some("<init|status|add|commit|log|diff|checkout|branch|rev-parse>"), description: "native Git repository in the current VFS directory" },
    CommandHelp { name: "ls", argument: Some("[path]"), description: "list a directory in the VFS" },
=======
    CommandHelp { name: "ls", argument: Some("[-l] [path]"), description: "list a directory in the VFS (long: mode, owner, group)" },
    CommandHelp { name: "chmod", argument: Some("<mode> <path>"), description: "change permission bits (owner or root)" },
    CommandHelp { name: "chown", argument: Some("<owner>[:<group>] <path>"), description: "change owner and group (root only)" },
    CommandHelp { name: "umask", argument: Some("[mode]"), description: "show or set the shell creation mask" },
>>>>>>> origin/fs-permissions
""",
    """    CommandHelp { name: "git", argument: Some("<init|status|add|commit|log|diff|checkout|branch|rev-parse>"), description: "native Git repository in the current VFS directory" },
    CommandHelp { name: "ls", argument: Some("[-l] [path]"), description: "list a directory in the VFS (long: mode, owner, group)" },
    CommandHelp { name: "chmod", argument: Some("<mode> <path>"), description: "change permission bits (owner or root)" },
    CommandHelp { name: "chown", argument: Some("<owner>[:<group>] <path>"), description: "change owner and group (root only)" },
    CommandHelp { name: "umask", argument: Some("[mode]"), description: "show or set the shell creation mask" },
""",
)
write(p, t)

# ---- shell/part12.rs
p = root + "kernel/src/shell/part12.rs"
t = read(p)
t = sub(
    t,
    """<<<<<<< HEAD
        "stat" => command_stat(args),
=======
        "chmod" => command_chmod(args),
        "chown" => command_chown(args),
        "umask" => command_umask(args),
>>>>>>> origin/fs-permissions
""",
    """        "stat" => command_stat(args),
        "chmod" => command_chmod(args),
        "chown" => command_chown(args),
        "umask" => command_umask(args),
""",
)
write(p, t)

# ---- user/runtime.h
p = root + "user/runtime.h"
t = read(p)
i = t.index("<<<<<<< HEAD")
j = t.index(">>>>>>> origin/fs-permissions\n", i) + len(">>>>>>> origin/fs-permissions\n")
block = t[i:j]
branch_part = block.split("=======\n", 1)[1].rsplit(">>>>>>> origin/fs-permissions\n", 1)[0]
branch_part = branch_part.replace("#define SYS_YIELD 15\n#define SYS_MMAP 16\n", "#define SYS_YIELD 18\n#define SYS_MMAP 19\n")
head_part = block.split("=======\n", 1)[0].split("<<<<<<< HEAD\n", 1)[1]
t = t[:i] + head_part + branch_part + t[j:]
write(p, t)

# ---- scripts/build-user.sh loop
p = root + "scripts/build-user.sh"
t = read(p)
t = sub(
    t,
    """<<<<<<< HEAD
for app in hello info id memtest syscall_test spawn_test multi ush ps fault stackoverflow isolation_child isolation sysbench ring kernelaccess codewrite sleepyield exitcode exitstatus args argspawn python; do
=======
for app in hello info id memtest syscall_test spawn_test multi ush init ps fault stackoverflow isolation_child isolation sysbench ring kernelaccess codewrite sleepyield exitcode exitstatus args argspawn python permtest; do
>>>>>>> origin/fs-permissions
""",
    """for app in hello info id memtest syscall_test spawn_test multi ush ps fault stackoverflow isolation_child isolation sysbench ring kernelaccess codewrite sleepyield exitcode exitstatus args argspawn python permtest; do
""",
)
write(p, t)

# ---- CHANGELOG.md
p = root + "CHANGELOG.md"
t = read(p)
lines = t.splitlines(keepends=True)
out, i = [], 0
while i < len(lines):
    if lines[i].startswith("<<<<<<< "):
        a, b = [], []
        i += 1
        while not lines[i].startswith("======="):
            a.append(lines[i]); i += 1
        i += 1
        while not lines[i].startswith(">>>>>>> "):
            b.append(lines[i]); i += 1
        i += 1
        out.append("".join(a) + "".join(b))
    else:
        out.append(lines[i]); i += 1
write(p, "".join(out))

# ---- kernel/src/syscall.rs imports + consts
p = root + "kernel/src/syscall.rs"
t = read(p)
t = sub(
    t,
    """<<<<<<< HEAD
use crate::{arch, linux_syscall, paging, process, sched, serial};
use crate::sync::SpinLock;
=======
use crate::permissions::{self, EINVAL, STAT_SIZE};
use crate::vfs::VfsError;
use crate::{arch, paging, process, sched, serial};
>>>>>>> origin/fs-permissions
""",
    """use crate::permissions::{self, EINVAL, STAT_SIZE};
use crate::vfs::VfsError;
use crate::{arch, linux_syscall, paging, process, sched, serial};
use crate::sync::SpinLock;
""",
)
t = sub(
    t,
    """<<<<<<< HEAD
pub const SYS_READ_FILE: u64 = 15;
pub const SYS_KILL: u64 = 16;
pub const SYS_INIT_CTL: u64 = 17;
=======
pub const SYS_YIELD: u64 = 15;
pub const SYS_MMAP: u64 = 16;
pub const SYS_CHMOD: u64 = 90;
pub const SYS_CHOWN: u64 = 92;
pub const SYS_UMASK: u64 = 95;
>>>>>>> origin/fs-permissions
""",
    """pub const SYS_READ_FILE: u64 = 15;
pub const SYS_KILL: u64 = 16;
pub const SYS_INIT_CTL: u64 = 17;
pub const SYS_YIELD: u64 = 18;
pub const SYS_MMAP: u64 = 19;
pub const SYS_CHMOD: u64 = 90;
pub const SYS_CHOWN: u64 = 92;
pub const SYS_UMASK: u64 = 95;
""",
)
if "<<<<<<<" in t:
    raise SystemExit("syscall markers remain")
write(p, t)

# ---- kernel/src/user.rs
p = root + "kernel/src/user.rs"
t = read(p)
t = sub(
    t,
    """<<<<<<< HEAD
    osabi_none_linux_marker: bool,
    require_linux: bool,
) -> Result<u32, SpawnError> {
=======
) -> Option<u32> {
    spawn_bytes_credentials_affinity(
        bytes,
        name,
        parent_pid,
        cpu,
        crate::permissions::Credentials::from_uid_gid(uid, gid)
            .with_umask(crate::users::shell_umask()),
        argv,
        envp,
        priority,
        pinned,
    )
}

fn spawn_bytes_credentials_affinity(
    bytes: &[u8],
    name: &str,
    parent_pid: u32,
    cpu: usize,
    creds: crate::permissions::Credentials,
    argv: &[&[u8]],
    envp: &[&[u8]],
    priority: u8,
    pinned: bool,
) -> Option<u32> {
>>>>>>> origin/fs-permissions
""",
    """    osabi_none_linux_marker: bool,
    require_linux: bool,
) -> Result<u32, SpawnError> {
    let creds = crate::permissions::Credentials::from_uid_gid(uid, gid)
        .with_umask(crate::users::shell_umask());
    spawn_bytes_credentials_affinity(
        bytes,
        name,
        parent_pid,
        cpu,
        creds,
        argv,
        envp,
        priority,
        pinned,
        osabi_none_linux_marker,
        require_linux,
    )
}

fn spawn_bytes_credentials_affinity(
    bytes: &[u8],
    name: &str,
    parent_pid: u32,
    cpu: usize,
    creds: crate::permissions::Credentials,
    argv: &[&[u8]],
    envp: &[&[u8]],
    priority: u8,
    pinned: bool,
    osabi_none_linux_marker: bool,
    require_linux: bool,
) -> Result<u32, SpawnError> {
""",
)
t = sub(
    t,
    """    let bytes = image(name)?;
    spawn_bytes_credentials_affinity(bytes, name, parent_pid, cpu, creds, argv, envp, 0, true)
}""",
    """    let bytes = image(name)?;
    spawn_bytes_credentials_affinity(
        bytes, name, parent_pid, cpu, creds, argv, envp, 0, true, false, false,
    )
    .ok()
}""",
)
t = sub(
    t,
    """<<<<<<< HEAD
    let pid = match spawn_bytes_priority_affinity(
=======
    let Some(pid) = spawn_bytes_credentials_affinity(
>>>>>>> origin/fs-permissions
""",
    """    let pid = match spawn_bytes_credentials_affinity(
""",
)
if "<<<<<<<" in t:
    raise SystemExit("user markers remain")
write(p, t)

print("patch1 ok")
