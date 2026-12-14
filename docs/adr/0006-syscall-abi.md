# ADR-0006: One `SYSCALL` ABI, fifteen calls, `-1` on error

- Status: Accepted
- Date: 2026-12-13
- Read from commit `e091c09`

## Context

Ring 3 needs a way into ring 0. x86-64 offers two: `int n` through the IDT and
`syscall`/`sysret` through the `STAR`/`LSTAR`/`FMASK` MSRs. The second is faster
and does not need an IDT gate, but it does not switch stacks — the first
instructions run on the user stack until the kernel saves `RSP` itself.

## Decision

`syscall`, handled by a hand-written stub, with one calling convention.

| Element | Value | Where |
| --- | --- | --- |
| Number | `RAX` | `kernel/src/syscall.rs:18` |
| Arguments | `RDI`, `RSI`, `RDX`, `R10`, `R8`, `R9` | `kernel/src/syscall.rs:1` |
| Return | `RAX`, `u64::MAX` on error | `kernel/src/syscall.rs:36` |
| Entry | `angel_syscall_entry` via `LSTAR` | `kernel/src/syscall.rs:77` |
| Exit | `sysretq` | `kernel/src/syscall.rs:129` |
| Masks on entry | TF, IF, DF, AC cleared | `kernel/src/syscall.rs:178` |
| Calls | 15, numbers 0..14 | `kernel/src/syscall.rs:18` |

The stub saves the user `RSP` in the per-CPU area and immediately switches to the
thread's kernel stack, so no Rust code runs on a user stack
(`kernel/src/syscall.rs:81`). The user `RSP` is then pushed onto the frame,
because a blocked call can be preempted and the per-CPU slot would be reused
(`kernel/src/syscall.rs:41`).

There is no version field and no `errno`. One `-1` covers every failure.

## Alternatives rejected

| Alternative | Why not |
| --- | --- |
| `int 0x80` | needs an IDT gate, a privilege transition with an error code, and is slower |
| Linux numbering and error returns | implies compatibility that does not exist; a Linux program would still not run |
| `errno` in a per-thread slot | one more structure, and no caller needs the distinction yet |
| Named strings instead of numbers | slower dispatch and no compile-time check in assembly |

## Consequences

- Every call must validate its own pointers. The dispatcher does not do it
  centrally, though `copy_user_bytes` covers the common shape
  (`kernel/src/syscall.rs:191`).
- A caller cannot tell a bad pointer from a missing child from a timeout.
- `read` cannot block: interrupts are off on entry, so the "blocking" calls
  re-enable them through the scheduler instead of returning.
- The ABI is fixed by one file and one C header. A change breaks every image
  already built.
- Fifteen calls is small enough to document in a table and too small for a shell
  that needs files.

## Limits

- No ABI version is negotiated. `docs/wiki/Architecture.md` calls this "version
  1"; the tree has no such constant.
- No structure-passing convention beyond scalar registers, so `proc_list` copies a
  packed array into a user buffer.

## See also

- [Architecture: syscalls](../architecture/syscalls.md)
- [Architecture: processes](../architecture/process.md)
- [ADR-0005](0005-kernel-shell-owns-storage.md)
- [Decision index](README.md)
