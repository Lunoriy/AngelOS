# System calls

The native ring-3 ABI is one entry point: `syscall` in, `sysretq` out, a register convention, and a table of calls in `kernel/src/syscall.rs` and `kernel/src/syscall/dispatch.rs`.

## Entry and exit

| Step | What happens | Where |
| --- | --- | --- |
| Install | `EFER.SCE` set, `STAR`, `LSTAR`, `FMASK` written, once per CPU | `kernel/src/syscall.rs` |
| Entry | `angel_syscall_entry`, the `LSTAR` target | `kernel/src/syscall.rs` |
| Stack | user `RSP` saved to `gs:8`, `RSP` loaded from `gs:0` (current thread kernel stack) | `kernel/src/syscall.rs` |
| Frame | user registers saved, `RDI` = frame, call the Rust dispatcher | `kernel/src/syscall.rs` |
| Return | result stored over the saved `RAX`, registers popped, `sysretq` | `kernel/src/syscall.rs` |
| Exit | `sysretq`, which takes `RIP` from `RCX` and `RFLAGS` from `R11` | `kernel/src/syscall.rs` |

`FMASK` clears TF, IF, DF and AC on entry. A call that must wait (`sleep`, `wait`) re-enables interrupts through the timer path instead of returning to user mode first.

If `gs:0` is zero — no thread mounted on this CPU — the stub clears interrupts and halts.

## Registers

| Role | Register |
| --- | --- |
| Call number | `RAX` |
| Arguments, in order | `RDI`, `RSI`, `RDX`, `R10`, `R8`, `R9` |
| Return value | `RAX` |
| Clobbered by the CPU | `RCX` (user `RIP`), `R11` (user `RFLAGS`) |

Native failures return a negative errno value. The Linux ABI layer in `kernel/src/linux_syscall.rs` uses the same registers with Linux call numbers and returns negative errno values in the range -1..-4095.

## Native calls

| No. | Call | No. | Call |
| --- | --- | --- | --- |
| 0 | `write` | 16 | `kill` |
| 1 | `read` | 17 | `init_ctl` |
| 2 | `exit` | 18 | `yield` |
| 3 | `getpid` | 19 | `mmap` |
| 4 | `stat` | 20 | `pipe` |
| 5 | `sleep` | 21 | `dup` |
| 6 | `lstat` | 23 | `dup2` |
| 7 | `munmap` | 24 | `wait4` |
| 8 | `spawn` | 25 | `sigmask` |
| 9 | `wait` | 26 | `signal` |
| 10 | `close` | 27 | `thread_list` |
| 11 | `spawn_args` | 28 | `ipc` |
| 12 | `getuid` | 29 | `video_frame` |
| 13 | `getgid` | 30 | `video_fail` |
| 14 | `proc_list` | 31 | `open` |
| 15 | `read_file` | 34 | `brk` |
| 35 | `readdir` | 90 | `chmod` |
| 92 | `chown` | 95 | `umask` |

Numbers not in the table return `-ENOSYS`. Files are shared through the 16-slot per-process descriptor table; `open` supports read, write, create, truncate, append and directory flags, and `readdir` writes one NUL-terminated name per call. Directory listings and the full call details are in [Ring 3](../RING3.md).

## Linux ABI layer

`kernel/src/linux_syscall.rs` implements a subset of the Linux x86-64 ABI for `linux-run`: console `read(0)`/`write(1)`, `getpid`, `exit`, `exit_group`, `brk`, `mmap`, `munmap`, `mprotect`, `msync`, `open`, `close`, `fstat`, `lseek`, `pread64`, `pwrite64`, `mkdir`, `unlink`, `getdents64`, `newfstatat`, `nanosleep`, `clock_gettime`, `execve`, `ioctl` for terminal settings, and `socket`/`connect`/`accept`/`sendto`/`recvfrom`/`bind`/`listen` for IPv4 TCP. Other numbers return `-ENOSYS`. The ABI rules are host-tested by `tests/linux_syscall*.rs`; this is not a full Linux userland.

## Pointer validation

Every user pointer goes through `paging::user_range_ok` against the process's own root, not the active one (`kernel/src/paging.rs`). Copies are wrapped in `user_access_begin`/`user_access_end`, which toggle `CR4.SMAP`, and a range longer than 1 MiB is rejected before any dereference.

## Invariants

- The kernel switches to the thread kernel stack before any Rust code runs. `gs:0` must be non-zero whenever a user thread can execute `syscall`.
- The user `RSP` is saved on the syscall frame, not in the per-CPU scratch slot, because a blocked call can be preempted by another thread that would overwrite the slot.
- A user pointer is validated against the caller's root on every call; the kernel never trusts a pointer from the frame.
- `mmap` never returns a writable and executable mapping.
- A syscall holds no lock across a blocking wait; `wait` and `sleep` hand the CPU back through the scheduler.

## Limits

- **No ABI version field in the code.** The numbers above are the `SYS_*` constants and the dispatch match.
- **No native socket call.** The browser and package client use their own TCP/TLS path; `linux-run` has a partial Linux socket ABI.
- **No native `exec` or `fork`.** A child is a whole new process from an image on the boot volume, the VFS or the built-in set.
- **16 processes.** `process::MAX_PROCESSES` is a fixed table.
- **`read` cannot block.** Callers poll, usually with `sleep`.
