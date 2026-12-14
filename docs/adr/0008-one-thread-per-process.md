# ADR-0008: One user thread per process, sixteen slots

- Status: Accepted
- Date: 2026-12-13
- Read from commit `e091c09`

## Context

A process needs an identity that outlives its last instruction: a pid, an exit
code, a parent that can wait. The scheduler needs runnable objects. Making the
process the scheduled object — as most kernels do — means the process record and
the thread record are the same structure, and address-space switching is part of
the context switch.

## Decision

Split them, with one user thread per process.

| Object | Owner | Size |
| --- | --- | --- |
| process | `kernel/src/process.rs` | 16 static slots, fields at `:19` |
| thread | `kernel/src/sched.rs` | heap-allocated, per-CPU queues |
| link | `Process.thread_id` | set once at spawn (`kernel/src/user.rs:286`) |

States are `FREE`, `RUNNING`, `ZOMBIE` (`kernel/src/process.rs:14`). A slot is
freed only by `wait` (`kernel/src/process.rs:201`) or by a spawn that failed
after allocation. The address space is destroyed by the idle reaper after the
switch to the kernel root (`kernel/src/sched.rs:938`).

## Alternatives rejected

| Alternative | Why not |
| --- | --- |
| Process = thread | `wait` would need the run queue to keep a corpse, or the exit code would be lost |
| Threads per process now | needs `clone`, shared address spaces and a thread-group exit rule |
| A heap-allocated process table | a fixed table is one static and needs no allocator at spawn failure time |
| Reuse a pid immediately | the parent may still be waiting; `wait` releases the slot instead |

## Consequences

- Two tables to keep in sync. `process::allocate` runs before the thread exists,
  and a scheduler failure releases the slot again.
- A program cannot be parallel: `ush` is one thread, and `user parallel` spawns
  processes rather than threads.
- Sixteen processes is the whole system budget, including `init` and its
  service.
- A process that spawns a child and never waits leaks a slot until reboot.
- `mmap` needs no locking across threads because there is only one.

## Limits

- Not decided here: how a future `clone` would share an address space, and
  whether `wait` would then wait for a thread group.
- The table size is a constant, not a tunable. A bigger table costs static
  memory for 16 records only.

## See also

- [Architecture: processes](../architecture/process.md)
- [Architecture: scheduler](../architecture/scheduler.md)
- [Architecture: syscalls](../architecture/syscalls.md)
- [Decision index](README.md)
