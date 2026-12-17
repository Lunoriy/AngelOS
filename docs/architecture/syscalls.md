# System calls

Read from commit `e091c09`. Line numbers refer to that tree.

The ring-3 ABI is one entry point: `syscall` in, `sysretq` out, a register
convention, and fifteen calls. There is no version field in the code and no
`errno`; one return value carries both data and failure.

## Entry and exit

| Step | What happens | Where |
| --- | --- | --- |
| Install | `EFER.SCE` set, `STAR`, `LSTAR`, `FMASK` written, once per CPU | `kernel/src/syscall.rs:170` |
| Entry | `angel_syscall_entry`, the `LSTAR` target | `kernel/src/syscall.rs:77` |
| Stack | user `RSP` saved to `gs:8`, `RSP` loaded from `gs:0` (current thread kernel stack) | `kernel/src/syscall.rs:81` |
| Frame | 15 registers plus the user `RSP` pushed, `RDI` = frame, call the Rust dispatcher | `kernel/src/syscall.rs:88` |
| Return | result stored over the saved `RAX`, registers popped, `sysretq` | `kernel/src/syscall.rs:111` |
| Exit | `sysretq`, which takes `RIP` from `RCX` and `RFLAGS` from `R11` | `kernel/src/syscall.rs:129` |

`FMASK` is set to `0x1C0000` — TF, IF, DF and AC are cleared on entry
(`kernel/src/syscall.rs:178`). A syscall therefore runs with interrupts off. A
call that must wait (`sleep`, `wait`) re-enables them through the timer path
instead of returning to user mode first.

`STAR` is built from the GDT selectors: kernel code `0x08`, user data `0x2B`,
user code `0x33` (`kernel/src/arch.rs:23`). `STAR[47:32] = 0x08` and
`STAR[63:48] = 0x23`, so `SYSRET` lands with `CS = 0x33` and `SS = 0x2B`
(`kernel/src/syscall.rs:174`).

If `gs:0` is zero — no thread mounted on this CPU — the stub clears interrupts
and halts (`kernel/src/syscall.rs:84`). There is no recovery path.

## Registers

| Role | Register |
| --- | --- |
| Call number | `RAX` |
| Arguments, in order | `RDI`, `RSI`, `RDX`, `R10`, `R8`, `R9` |
| Return value | `RAX` |
| Clobbered by the CPU | `RCX` (user `RIP`), `R11` (user `RFLAGS`) |

The frame the dispatcher sees is `SyscallFrame` (`kernel/src/syscall.rs:47`):
`number`, `rbx`, `rip`, `rdx`, `rsi`, `rdi`, `rbp`, `r8`, `r9`, `r10`,
`rflags`, `r12`–`r15`, `user_rsp`. `number` is the saved user `RAX`; `rip` is
the saved `RCX`; `rflags` is the saved `R11`.

## Calls

Error is `u64::MAX`, that is `-1` when read as `i64`
(`kernel/src/syscall.rs:36`). Success values are listed below. There is no
separate error code, so a caller cannot tell a bad pointer from a missing
child.

| No. | Name | Arguments | Returns | Source |
| --- | --- | --- | --- | --- |
| 0 | `write` | `fd`, `buf`, `len` | bytes written | `kernel/src/syscall.rs:299` |
| 1 | `read` | `fd`, `buf`, `len` | bytes read, `-1` if none | `kernel/src/syscall.rs:321` |
| 2 | `exit` | `code` | does not return | `kernel/src/syscall.rs:356` |
| 3 | `getpid` | — | pid | `kernel/src/syscall.rs:359` |
| 4 | `yield` | — | 0 | `kernel/src/syscall.rs:396` |
| 5 | `sleep` | `ms` | 0 | `kernel/src/syscall.rs:400` |
| 6 | `mmap` | `len`, `prot` | start address or `-1` | `kernel/src/syscall.rs:404` |
| 7 | `munmap` | `addr`, `len` | 0 or `-1` | `kernel/src/syscall.rs:413` |
| 8 | `spawn` | `name` | pid or `-1` | `kernel/src/syscall.rs:419` |
| 9 | `wait` | `pid` | exit code or `-1` | `kernel/src/syscall.rs:488` |
| 10 | `close` | `fd` | 0 or `-1` | `kernel/src/syscall.rs:493` |
| 11 | `spawn_args` | `name`, `argv`, `argc`, `envp`, `envc` | pid or `-1` | `kernel/src/syscall.rs:440` |
| 12 | `getuid` | — | uid | `kernel/src/syscall.rs:360` |
| 13 | `getgid` | — | gid | `kernel/src/syscall.rs:361` |
| 14 | `proc_list` | `buf`, `max` | entries written | `kernel/src/syscall.rs:362` |

The numbers are `SYS_*` constants in `kernel/src/syscall.rs:18` and are
repeated as macros in `user/runtime.h:8`. An unknown number returns `-1`, from
the final `_` arm of the dispatch match.

### write

File descriptor 1 or 2 only; 0 is rejected (`kernel/src/syscall.rs:307`). The
descriptor must still be open in the process bitmask
(`kernel/src/process.rs:93`). Bytes go to COM1 through
`serial::write_byte`, and a `LF` becomes `CR LF`
(`kernel/src/syscall.rs:271`). The screen does not receive them from here; the
kernel shell mirrors its own output, not user writes. The length limit is 1 MiB
(`kernel/src/syscall.rs:192`).

### read

File descriptor 0 only (`kernel/src/syscall.rs:329`). It drains what the serial
receive path already holds and returns at once: no blocking, no waiting for a
newline. A call that finds nothing returns `-1`
(`kernel/src/syscall.rs:350`). Callers poll, usually with `sleep`.

### exit

Stores the code in the thread, marks the process a zombie when it is a user
thread, queues the thread for the idle reaper, switches to the kernel root and
jumps to idle (`kernel/src/sched.rs:910`). The return value of the call is never
used.

### sleep

Clamped to 60 000 ms (`kernel/src/syscall.rs:401`). The thread leaves the run
queue until a TSC deadline (`kernel/src/syscall.rs:264`). Granularity is the
tick of the active profile, so a 1 ms request wakes on the next tick.

### mmap and munmap

`prot` bits: `PROT_WRITE = 2`, `PROT_EXEC = 4` (`kernel/src/syscall.rs:34`).
`PROT_WRITE | PROT_EXEC` is refused (`kernel/src/process.rs:239`). One call maps
at most 64 MiB (`kernel/src/process.rs:234`). Pages are zero-filled and
page-aligned; the address is a bump cursor that starts at `MMAP_BASE`,
`USER_STACK_TOP + 16 MiB` = `0x0000_0080_1100_0000` (`kernel/src/process.rs:229`),
and must stay inside the one GiB window at
`0x0000_0080_0000_0000`–`0x0000_0080_4000_0000` (`kernel/src/paging.rs:54`). Partial failure rolls
back every page mapped by that call (`kernel/src/process.rs:260`).

`munmap` needs a page-aligned start (`kernel/src/process.rs:290`) and frees
frame by frame; an unmapped page in the middle aborts with `-1` and leaves the
earlier pages unmapped (`kernel/src/process.rs:306`).

### spawn and spawn_args

`spawn` copies a NUL-terminated name from user memory into a 32-byte buffer
(`kernel/src/syscall.rs:423`), so at most 31 bytes. The child inherits the
parent pid, the parent UID and GID, and the current CPU
(`kernel/src/syscall.rs:434`). `spawn_args` takes at most 8 arguments and 8
environment strings, each at most 127 bytes
(`kernel/src/syscall.rs:211`, `kernel/src/user.rs:49`).

### wait

Waits only for a direct child (`kernel/src/process.rs`). The kernel shell pumps
`interrupts::idle()` until the child becomes a zombie or not responding, and a
ring-3 parent blocks in the scheduler until the child exit wakes it. On success
it releases the child slot, so the pid can be reused. A foreign pid returns
`-1`.

### proc_list

Copies up to 16 `process::Info` records into a validated user buffer
(`kernel/src/syscall.rs:366`). Each record is 36 bytes: `pid`, `parent`,
`state`, `uid`, `gid`, `name[16]` (`kernel/src/process.rs:341`). Returns the
number of records written, not bytes. `user/ps.c` is the client.

## Pointer validation

Every user pointer goes through `paging::user_range_ok` against the process's
own root, not the active one (`kernel/src/paging.rs:759`). The write is wrapped
in `user_access_begin`/`user_access_end`, which toggle `CR4.SMAP`
(`kernel/src/paging.rs:335`). A range that is not entirely user-accessible,
writable when it must be, or longer than 1 MiB is rejected before any
dereference (`kernel/src/syscall.rs:192`).

Strings are copied byte by byte with a one-byte range check each time
(`kernel/src/syscall.rs:250`). That is slow and deliberately simple: no
`rep movs`, no exception-table fixup.

## The C side

`user/runtime.c:66` holds `_start` in inline assembly: it reads `argc` from
`[rsp]`, `argv` from `[rsp+8]`, `envp` from `[rsp+16]`, calls `main`, then makes
call 2 with `main`'s return value. `user/runtime.h:28` to `:110` are the inline
wrappers: `syscall0`, `syscall1`, `syscall2`, `syscall3`, `syscall4`,
`syscall5`, `user_write`, `user_read`, `user_getpid`, `user_getuid`,
`user_getgid`, `user_yield`, `user_sleep`, `user_mmap`, `user_munmap`,
`user_spawn`, `user_spawn_args`, `user_wait`, `user_close`.

No libc is linked. `user/runtime.c:11` provides `strlen`, `puts`, `memcpy`,
`memset`, `put_u64`, `put_i64`.

## Invariants

- The kernel switches to the thread kernel stack before any Rust code runs.
  `gs:0` must be non-zero whenever a user thread can execute `syscall`
  (`kernel/src/syscall.rs:58`).
- The user `RSP` is saved on the syscall frame, not in the per-CPU scratch slot,
  because a blocked call can be preempted by another thread that would overwrite
  the slot (`kernel/src/syscall.rs:41`).
- A user pointer is validated against the caller's root on every call; the
  kernel never trusts a pointer from the frame (`kernel/src/syscall.rs:185`).
- `mmap` never returns a writable and executable mapping (`kernel/src/paging.rs:715`).
- A syscall holds no lock across a blocking wait; `wait` and `sleep` hand the
  CPU back through the scheduler.

## Limits

- **No file calls.** There is no `open`, no `close` on a file, no `seek`, no
  `stat`, no `readdir`. Descriptors 0–2 are a bitmask in the process record,
  not a file table (`kernel/src/process.rs:93`). User programs cannot touch
  AngelFS.
- **No `errno`.** One `-1` for every failure.
- **No ABI version.** `docs/wiki/Architecture.md` calls this "ABI version 1".
  No constant, header field or gate for it exists in the tree.
- **Write goes to COM1 only.** On a machine with no serial port the output is
  lost, even when the framebuffer console works.
- **`read` cannot block.** A shell in ring 3 polls with `sleep`, which costs a
  tick per poll.
- **16 processes.** `process::MAX_PROCESSES` is 16
  (`kernel/src/process.rs:12`), and the same table bounds `proc_list`.
- **No `exec`, no `fork`.** A child is always a whole new process from an
  embedded image (`kernel/src/user.rs:16`).
- **No signals, no per-process kill.** A fault ends the process from inside the
  kernel (`kernel/src/user.rs:400`).

## See also

- [Processes](process.md)
- [Userland](userland.md)
- [Memory](memory.md)
- [Scheduler](scheduler.md)
- [Security](security.md)
- [Documentation index](../README.md)
- [Build guide](../guides/build.md)
- [Test guide](../guides/test.md)
