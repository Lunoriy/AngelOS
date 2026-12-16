import os
import re
import subprocess


def show(ref, path):
    out = subprocess.run(["git", "show", ref + ":" + path], capture_output=True)
    if out.returncode != 0:
        raise SystemExit("missing blob " + ref + ":" + path)
    return out.stdout.decode()


def merge3(path, union=False):
    base = subprocess.run(
        ["git", "merge-base", "origin/main", "origin/pipes-signals"],
        capture_output=True,
        check=True,
    ).stdout.decode().strip()
    names = []
    for name, ref in (("main", "origin/main"), ("base", base), ("branch", "origin/pipes-signals")):
        tmp = "/tmp/prep-pipes-" + path.replace("/", "_") + "-" + name
        open(tmp, "w", encoding="utf-8").write(show(ref, path))
        names.append(tmp)
    args = ["git", "merge-file", "-L", "HEAD", "-L", "base", "-L", "origin/pipes-signals"]
    if union:
        args.append("--union")
    args += ["-p"] + names
    result = subprocess.run(args, capture_output=True)
    if result.returncode < 0 or result.returncode > 127 or (union and result.returncode != 0):
        raise SystemExit(result.stderr.decode())
    return result.stdout.decode()


for path in (
    "CHANGELOG.md",
    "kernel/src/elf.rs",
    "kernel/src/main.rs",
    "kernel/src/shell/part02.rs",
    "kernel/src/shell/part12.rs",
    "kernel/src/syscall.rs",
    "kernel/src/user.rs",
    "scripts/build-user.sh",
    "user/ps.c",
    "user/runtime.h",
):
    open(path, "w", encoding="utf-8").write(merge3(path))


def read(path):
    return open(path, encoding="utf-8").read()


def write(path, text):
    open(path, "w", encoding="utf-8").write(text)


def sub(text, old, new, count=1):
    found = text.count(old)
    if found != count:
        raise SystemExit(f"expected {count} got {found} for {old[:80]!r}")
    return text.replace(old, new, count)


# ---- process.rs from main + ported pipe/signal fields and functions
os.makedirs("/tmp/pipes", exist_ok=True)
main_pp = show("origin/main", "kernel/src/process.rs")
open("/tmp/pipes/pp_origin_main.rs", "w", encoding="utf-8").write(main_pp)
ns = {"__name__": "__main__"}
exec(compile(open("scripts/prep/pipes-pp.py", encoding="utf-8").read(), "pipes-pp.py", "exec"), ns)
write("kernel/src/process.rs", open("/tmp/pipes/pp_final.rs", encoding="utf-8").read())

# ---- CHANGELOG.md: keep every new entry
p = "CHANGELOG.md"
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

# ---- elf.rs: keep both test ELF constants
p = "kernel/src/elf.rs"
t = read(p)
t = sub(
    t,
    """<<<<<<< HEAD
pub const PERMTEST: &[u8] = include_bytes!("../../build/user/permtest.elf");
=======
pub const IPC_TEST: &[u8] = include_bytes!("../../build/user/ipc_test.elf");
>>>>>>> origin/pipes-signals
""",
    """pub const PERMTEST: &[u8] = include_bytes!("../../build/user/permtest.elf");
pub const IPC_TEST: &[u8] = include_bytes!("../../build/user/ipc_test.elf");
""",
)
write(p, t)

# ---- main.rs: add both modules
p = "kernel/src/main.rs"
t = read(p)
t = sub(
    t,
    """<<<<<<< HEAD
mod permissions;
=======
mod pipes;
>>>>>>> origin/pipes-signals
""",
    """mod permissions;
mod pipes;
""",
)
write(p, t)

# ---- user.rs: keep both image names
p = "kernel/src/user.rs"
t = read(p)
t = sub(
    t,
    """<<<<<<< HEAD
        "permtest" => Some(elf::PERMTEST),
=======
        "ipc_test" => Some(elf::IPC_TEST),
>>>>>>> origin/pipes-signals
""",
    """        "permtest" => Some(elf::PERMTEST),
        "ipc_test" => Some(elf::IPC_TEST),
""",
)
write(p, t)

# ---- shell/part02.rs: keep main's ps and init help, add kill help
p = "kernel/src/shell/part02.rs"
t = read(p)
t = sub(
    t,
    """<<<<<<< HEAD
    CommandHelp { name: "ps", argument: None, description: "user-space process listing (M5 coreutil)" },
    CommandHelp { name: "init", argument: Some("[status]"), description: "service supervisor state from /etc/init.conf" },
=======
    CommandHelp { name: "ps", argument: None, description: "user-space process listing with state column" },
    CommandHelp { name: "kill", argument: Some("<pid> <sig>"), description: "send a signal to a process (15 TERM, 9 KILL, 19 STOP, 18 CONT)" },
>>>>>>> origin/pipes-signals
""",
    """    CommandHelp { name: "ps", argument: None, description: "user-space process listing (M5 coreutil)" },
    CommandHelp { name: "init", argument: Some("[status]"), description: "service supervisor state from /etc/init.conf" },
    CommandHelp { name: "kill", argument: Some("<pid> <sig>"), description: "send a signal to a process (15 TERM, 9 KILL, 19 STOP, 18 CONT)" },
""",
)
write(p, t)

# ---- shell/part12.rs: keep both dispatch arms
p = "kernel/src/shell/part12.rs"
t = read(p)
t = sub(
    t,
    """<<<<<<< HEAD
        "init" => command_init(args),
=======
        "kill" => command_kill(args),
>>>>>>> origin/pipes-signals
""",
    """        "init" => command_init(args),
        "kill" => command_kill(args),
""",
)
write(p, t)

# ---- scripts/build-user.sh: keep all tests including ipc_test
p = "scripts/build-user.sh"
t = read(p)
t = sub(
    t,
    """<<<<<<< HEAD
for app in hello info id memtest syscall_test spawn_test multi ush ps fault stackoverflow isolation_child isolation sysbench ring kernelaccess codewrite sleepyield exitcode exitstatus args argspawn python permtest; do
=======
for app in hello info id memtest syscall_test spawn_test multi ush init ps fault stackoverflow isolation_child isolation sysbench ring kernelaccess codewrite sleepyield exitcode exitstatus args argspawn python ipc_test; do
>>>>>>> origin/pipes-signals
""",
    """for app in hello info id memtest syscall_test spawn_test multi ush ps fault stackoverflow isolation_child isolation sysbench ring kernelaccess codewrite sleepyield exitcode exitstatus args argspawn python permtest ipc_test; do
""",
)
write(p, t)

# ---- user/ps.c: separate not-responding (3) from stopped (4)
p = "user/ps.c"
t = read(p)
t = sub(
    t,
    """<<<<<<< HEAD
        puts(info->state == 2 ? " state=zombie" : (info->state == 3 ? " state=not-responding" : " state=run"));
=======
        if (info->state == 2) {
            puts(" state=zombie");
        } else if (info->state == 3) {
            puts(" state=stopped");
        } else {
            puts(" state=run");
        }
>>>>>>> origin/pipes-signals
""",
    """        if (info->state == 2) {
            puts(" state=zombie");
        } else if (info->state == 3) {
            puts(" state=not-responding");
        } else if (info->state == 4) {
            puts(" state=stopped");
        } else {
            puts(" state=run");
        }
""",
)
write(p, t)

# ---- user/runtime.h: native numbers after fs-permissions, signals appended
p = "user/runtime.h"
t = read(p)
t = sub(
    t,
    """<<<<<<< HEAD
#define SYS_READ_FILE 15
#define SYS_KILL 16
#define SYS_INIT_CTL 17

#define INIT_CTL_STATUS 0
#define INIT_CTL_POLL 1
#define INIT_CTL_DONE 2
#define SYS_YIELD 18
#define SYS_MMAP 19
#define SYS_CHMOD 90
#define SYS_CHOWN 92
#define SYS_UMASK 95

#define ANGEL_S_IFDIR 040000
#define ANGEL_S_IFREG 0100000

struct angel_stat {
    unsigned long st_dev;
    unsigned long st_ino;
    unsigned long st_nlink;
    unsigned int st_mode;
    unsigned int st_uid;
    unsigned int st_gid;
    unsigned int __pad0;
    unsigned long st_rdev;
    long st_size;
    long st_blksize;
    long st_blocks;
    long __unused[9];
};
=======
#define SYS_PIPE 15
#define SYS_DUP 16
#define SYS_DUP2 17
#define SYS_KILL 18
#define SYS_WAIT4 19
#define SYS_SIGMASK 20
#define SYS_SIGNAL 21

#define SIGINT 2
#define SIGKILL 9
#define SIGTERM 15
#define SIGCHLD 17
#define SIGCONT 18
#define SIGSTOP 19
#define EPIPE (-32)
>>>>>>> origin/pipes-signals
""",
    """#define SYS_READ_FILE 15
#define SYS_KILL 16
#define SYS_INIT_CTL 17

#define INIT_CTL_STATUS 0
#define INIT_CTL_POLL 1
#define INIT_CTL_DONE 2
#define SYS_YIELD 18
#define SYS_MMAP 19
#define SYS_CHMOD 90
#define SYS_CHOWN 92
#define SYS_UMASK 95

#define ANGEL_S_IFDIR 040000
#define ANGEL_S_IFREG 0100000

struct angel_stat {
    unsigned long st_dev;
    unsigned long st_ino;
    unsigned long st_nlink;
    unsigned int st_mode;
    unsigned int st_uid;
    unsigned int st_gid;
    unsigned int __pad0;
    unsigned long st_rdev;
    long st_size;
    long st_blksize;
    long st_blocks;
    long __unused[9];
};

#define SYS_PIPE 20
#define SYS_DUP 21
#define SYS_DUP2 23
#define SYS_WAIT4 24
#define SYS_SIGMASK 25
#define SYS_SIGNAL 26

#define SIGINT 2
#define SIGKILL 9
#define SIGTERM 15
#define SIGCHLD 17
#define SIGCONT 18
#define SIGSTOP 19
#define EPIPE (-32)
""",
)
t = sub(t, "static inline i64 user_kill(i64 pid) { return syscall1(SYS_KILL, pid); }\n", "")
write(p, t)

# ---- init.c: use the signal-aware kill with SIGTERM
p = "user/init.c"
t = read(p)
t = sub(t, "if (user_kill(pid) < 0) {", "if (user_kill(pid, SIGTERM) < 0) {")
write(p, t)

# ---- kernel/src/syscall.rs
p = "kernel/src/syscall.rs"
t = read(p)

t = sub(
    t,
    """<<<<<<< HEAD
use crate::permissions::{self, EINVAL, STAT_SIZE};
use crate::vfs::VfsError;
use crate::{arch, linux_syscall, paging, process, sched, serial};
use crate::sync::SpinLock;
=======
use crate::{arch, paging, pipes, process, sched, serial, signals};
>>>>>>> origin/pipes-signals
""",
    """use crate::permissions::{self, EINVAL, STAT_SIZE};
use crate::vfs::VfsError;
use crate::{arch, linux_syscall, paging, pipes, process, sched, serial, signals};
use crate::sync::SpinLock;
""",
)

t = sub(
    t,
    """<<<<<<< HEAD
pub const SYS_READ_FILE: u64 = 15;
pub const SYS_KILL: u64 = 16;
pub const SYS_INIT_CTL: u64 = 17;
pub const SYS_YIELD: u64 = 18;
pub const SYS_MMAP: u64 = 19;
pub const SYS_CHMOD: u64 = 90;
pub const SYS_CHOWN: u64 = 92;
pub const SYS_UMASK: u64 = 95;
=======
pub const SYS_PIPE: u64 = 15;
pub const SYS_DUP: u64 = 16;
pub const SYS_DUP2: u64 = 17;
pub const SYS_KILL: u64 = 18;
pub const SYS_WAIT4: u64 = 19;
pub const SYS_SIGMASK: u64 = 20;
pub const SYS_SIGNAL: u64 = 21;

// Linux x86-64 numbers for the same calls, so a Linux-style program can use
// this kernel without the native numbers.
const LINUX_PIPE: u64 = 22;
const LINUX_DUP: u64 = 32;
const LINUX_DUP2: u64 = 33;
const LINUX_WAIT4: u64 = 61;
const LINUX_KILL: u64 = 62;

const EBADF: u64 = (-9i64) as u64;
const EFAULT: u64 = (-14i64) as u64;
const EINVAL: u64 = (-22i64) as u64;
>>>>>>> origin/pipes-signals
""",
    """pub const SYS_READ_FILE: u64 = 15;
pub const SYS_KILL: u64 = 16;
pub const SYS_INIT_CTL: u64 = 17;
pub const SYS_YIELD: u64 = 18;
pub const SYS_MMAP: u64 = 19;
pub const SYS_PIPE: u64 = 20;
pub const SYS_DUP: u64 = 21;
pub const SYS_DUP2: u64 = 23;
pub const SYS_WAIT4: u64 = 24;
pub const SYS_SIGMASK: u64 = 25;
pub const SYS_SIGNAL: u64 = 26;
pub const SYS_CHMOD: u64 = 90;
pub const SYS_CHOWN: u64 = 92;
pub const SYS_UMASK: u64 = 95;

// Linux x86-64 numbers for the same calls, so a Linux-style program can use
// this kernel without the native numbers.
const LINUX_PIPE: u64 = 22;
const LINUX_DUP: u64 = 32;
const LINUX_DUP2: u64 = 33;
const LINUX_WAIT4: u64 = 61;
const LINUX_KILL: u64 = 62;

const EBADF: u64 = (-9i64) as u64;
const EFAULT: u64 = (-14i64) as u64;
const EINVAL_RET: u64 = (-22i64) as u64;
""",
)

i = t.index("<<<<<<< HEAD\n        SYS_READ_FILE => {")
j = t.index(">>>>>>> origin/pipes-signals\n", i) + len(">>>>>>> origin/pipes-signals\n")
block = t[i:j]
mid = block.index("\n=======\n")
main_part = block[len("<<<<<<< HEAD\n"):mid + 1]
branch_part = block[mid + len("\n=======\n"):-len(">>>>>>> origin/pipes-signals\n")]
if branch_part.count("return EINVAL;") > 0:
    branch_part = branch_part.replace("return EINVAL;", "return EINVAL_RET;")
k = main_part.index("        SYS_KILL => {")
k_end = main_part.index("        SYS_INIT_CTL => {")
main_part = main_part[:k] + main_part[k_end:]
t = t[:i] + main_part + branch_part + t[j:]
t = sub(
    t,
    """            if rdx & !1 != 0 {
                return EINVAL;
            }""",
    """            if rdx & !1 != 0 {
                return EINVAL_RET;
            }""",
)

if "<<<<<<<" in t or ">>>>>>>" in t:
    raise SystemExit("markers remain in syscall.rs")
write(p, t)

for path in (
    "kernel/src/process.rs",
    "kernel/src/syscall.rs",
    "kernel/src/elf.rs",
    "kernel/src/main.rs",
    "kernel/src/user.rs",
    "kernel/src/shell/part02.rs",
    "kernel/src/shell/part12.rs",
    "scripts/build-user.sh",
    "user/ps.c",
    "user/runtime.h",
    "CHANGELOG.md",
):
    body = open(path, encoding="utf-8").read()
    if "<<<<<<<" in body or ">>>>>>>" in body:
        raise SystemExit("conflict markers remain in " + path)
print("prep-pipes: resolved")
