# Processes

> **Ring-3 userland note.** The shell command `run <name>` starts a Ring-3 ELF
> from the boot volume, the built-in set or the VFS, waits for it and prints
> its exit status. A ring-3 page fault, general protection fault or other
> handled exception terminates only that process (`[user] fault ... reason=...`)
> and the shell continues; `R3FAULT.ELF` and `R3PRIV.ELF` prove this in QEMU
> with `scripts/ring3-proof.sh`. The pure page-table flags, kernel-PDPT clone
> and user-pointer range rules live in `kernel/src/ring3.rs` with host tests in
> `tests/ring3_userland.rs`. The line-by-line notes below read from commit
> `e091c09`.

A process is an identity, a page root, credentials and an exit code. It is not a
scheduled object: the scheduler owns the thread, and one user process has
exactly one user thread. The process table exists so the kernel shell, `ps` and
a parent can see a lifetime that outlives the thread's last instruction.

## The table

| Field | Type | Meaning | Source |
| --- | --- | --- | --- |
| `pid` | `u32` | slot index + 1 | `kernel/src/process.rs:20` |
| `parent` | `u32` | pid of the spawner, 0 for the kernel shell | `kernel/src/process.rs:21` |
| `state` | `AtomicU8` | `FREE` 0, `RUNNING` 1, `ZOMBIE` 2 | `kernel/src/process.rs:22` |
| `exit_code` | `AtomicI32` | last code passed to `exit` | `kernel/src/process.rs:23` |
| `root` | `AtomicU64` | user PML4 physical address | `kernel/src/process.rs:24` |
| `uid`, `gid` | `AtomicU32` | credentials at spawn | `kernel/src/process.rs:25` |
| `thread_id` | `AtomicU64` | scheduler thread id | `kernel/src/process.rs:27` |
| `next_mmap` | `AtomicU64` | bump cursor, starts at `MMAP_BASE` | `kernel/src/process.rs:28` |
| `fds` | `AtomicU32` | open descriptor bitmask, starts `0b111` | `kernel/src/process.rs:29` |
| `name` | `[u8; 16]` | image name, at most 15 bytes | `kernel/src/process.rs:30` |

`MAX_PROCESSES` is 16 (`kernel/src/process.rs:12`). The table is a static array
of 16 slots, not a heap list (`kernel/src/process.rs:56`). A slot is claimed
with a `FREE` → `RUNNING` compare-and-exchange, so two CPUs cannot take the same
one (`kernel/src/process.rs:62`). Pid 0 is reserved: it means "no process" and
is the parent of anything the kernel shell starts (`kernel/src/process.rs:190`).

## Creating a process

`user::spawn_as_priority_affinity` is the single construction path
(`kernel/src/user.rs:235`). The order matters, because every failure before the
last step leaves nothing behind:

| Step | Action | Failure |
| --- | --- | --- |
| 1 | look the name up in the image table | `None` |
| 2 | `elf::validate` the whole image | `None`, no frames taken |
| 3 | `paging::create_user_root` | `None` |
| 4 | `elf::load` into the new root | destroy the root, `None` |
| 5 | `build_stack` with argv and envp | destroy the root, `None` |
| 6 | `process::allocate` | destroy the root, `None` |
| 7 | `sched::spawn_user_affinity` | release the slot, `None` |
| 8 | `process::set_thread` | — |

The image table maps a name to an embedded ELF: 27 names over 27
`include_bytes!` images, from `hello` to `argspawn`
(`kernel/src/user.rs:16`, `kernel/src/elf.rs:21`). Three more images
(`bad.elf`, `badmagic.elf`, `badwx.elf`) exist only for the rejection test
(`kernel/src/elf.rs:47`).

Credentials are passed in, not inherited by the spawn function itself. The
kernel shell passes 0/0 (`kernel/src/user.rs:330`); the `spawn` syscall passes
the caller's uid and gid (`kernel/src/syscall.rs:434`). A process cannot raise
its own credentials: there is no `setuid`.

## Address space

| Region | Range | Notes |
| --- | --- | --- |
| User window | `0x0000_0080_0000_0000`–`0x0000_0080_4000_0000` | one GiB at `USER_BASE` (`kernel/src/paging.rs:54`) |
| Image | first `PT_LOAD` at `0x0000_0080_0000_0000` | `user/user.ld:7` |
| Stack | `0x0000_0080_0FFF_1000`–`0x0000_0080_1000_0000` | 15 mapped pages below `STACK_TOP` (`kernel/src/user.rs:12`) |
| Guard page | `0x0000_0080_0FFF_0000` | one unmapped page under the stack (`kernel/src/user.rs:77`) |
| Heap | from `0x0000_0080_1100_0000` | `MMAP_BASE`, `USER_STACK_TOP + 16 MiB` (`kernel/src/process.rs:229`) |

`elf::load` maps every page of every `PT_LOAD` segment as user, with write and
execute taken separately from `PF_W` and `PF_X` (`kernel/src/elf.rs:202`). A
segment that is both is rejected before any page exists
(`kernel/src/elf.rs:103`). Pages are allocated zeroed, so `.bss` needs no copy
(`kernel/src/elf.rs:228`). After mapping, the entry point is checked to be
executable in the finished root (`kernel/src/elf.rs:260`).

The stack is built by `build_stack` (`kernel/src/user.rs:73`): 15 pages mapped
read-write, one guard page left unmapped, then strings, then the `envp` and
`argv` pointer arrays, then three bootstrap words at `STACK_TOP - 32`: `argc`,
`argv`, `envp` (`kernel/src/user.rs:90`). `_start` reads exactly those words
(`user/runtime.c:66`). The string area is placed at the bottom of the stack and
must end 1024 bytes below the bootstrap words
(`kernel/src/user.rs:117`), so the first real stack frame cannot overwrite the
arguments.

## Exit and wait

`exit` from ring 3 calls `sched::exit_code` (`kernel/src/sched.rs:910`). For a
user thread that does three things in order: store the code in the thread, call
`process::mark_exit` which moves `RUNNING` to `ZOMBIE` and keeps the code
(`kernel/src/process.rs:121`), then push the thread onto the zombie queue and
switch to idle. The queue holds 32 entries (`kernel/src/sched.rs:35`). The address space is destroyed by the idle reaper after the switch, never while
`CR3` still points at it (`kernel/src/sched.rs:938`).

`wait` is the only thing that frees the process slot
(`kernel/src/process.rs:201`). A parent asks for a direct child by pid; that is
the parent field check at `kernel/src/process.rs:205`, and the
kernel spins on `interrupts::idle()` until the child is a zombie or five
seconds pass (`kernel/src/process.rs:209`). On success it returns the exit code
and stores `FREE` (`kernel/src/process.rs:221`).

A process with no parent that waits — anything the kernel shell starts — has its
slot released by the wait inside `user::run_*`; nothing else reaps it. A user
process that spawns a child and never waits until the pid is reused is a leak of
one of the 16 slots.

## Faults

A ring-3 exception does not stop the kernel. `interrupts` routes it to
`user::handle_user_fault` (`kernel/src/user.rs:400`), which prints vector,
error, `RIP`, `CR2` and pid, then calls `sched::exit_code(-1)`. The shell then
sees `wait` return `-1`. `user::security()` depends on exactly that
(`kernel/src/user.rs:350`): `fault`, `stackoverflow`, `kernelaccess` and
`codewrite` must each die without taking the kernel with them.

The `-1` is not a status code, it is the timeout/failure value of `wait`. So a
process that exits with code 1 and a process that was killed look the same to
the shell.

## Listing

`process::snapshot` copies up to 16 records, skipping free slots
(`kernel/src/process.rs:350`). `syscall 14` validates the user buffer and copies
the array (`kernel/src/syscall.rs:362`). `user/ps.c` prints it; the kernel shell
has its own `ps` over the same table.

## Invariants

- One user thread per process. `thread_id` records it and nothing changes it
  after spawn (`kernel/src/user.rs:286`).
- A slot is only freed by `wait` or by a spawn that failed after allocation
  (`kernel/src/process.rs:109`).
- `root` is written before any thread can run in the address space
  (`kernel/src/user.rs:265`).
- A process can never map write plus execute memory, through the ELF loader or
  through `mmap` (`kernel/src/elf.rs:170`, `kernel/src/process.rs:239`).

## Limits

- **16 processes, fixed.** `MAX_PROCESSES` is a constant and the table is
  static; there is no growth and no reuse of a pid until `wait` frees it.
- **No `kill`.** A process ends itself, faults, or is never ended. The only way
  to stop a runaway user program is to wait for it.
- **No threads per process.** `clone` does not exist.
- **No priority from the process side.** `spawn_as_priority` exists for the
  kernel (`kernel/src/user.rs:222`); ring 3 always gets priority 0.
- **No `cwd`, no `chdir`.** There is no working-directory syscall; the VFS has
  one working directory for the shell.
- **Pinned threads.** `spawn_as` passes `pinned = true`, so the scheduler will
  not steal a user thread (`kernel/src/user.rs:194`).
- **Exit status is an `i32` narrowed through `u64`.** A negative code survives,
  but the caller cannot tell it from `wait` failing.

## See also

- [System calls](syscalls.md)
- [Userland](userland.md)
- [Scheduler](scheduler.md)
- [Memory](memory.md)
- [Security](security.md)
- [VFS](vfs.md)
- [Documentation index](../README.md)
- [Test guide](../guides/test.md)
