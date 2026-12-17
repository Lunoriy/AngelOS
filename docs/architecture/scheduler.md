# Scheduler

Read from commit `e091c09`. Line numbers refer to that tree.

`kernel/src/sched.rs` is the whole scheduler. There is no separate timer policy
and no load balancer: a thread is a kernel stack plus a saved interrupt frame,
the LAPIC timer gate picks the next frame, and the CPU switches stacks with
`iretq`. The module comment states the model in `kernel/src/sched.rs:1`.

## What it does

| Job | Where |
| --- | --- |
| Own a kernel stack and the saved register frame per thread | `kernel/src/sched.rs:72` |
| Keep one fixed run queue per CPU | `kernel/src/sched.rs:333` |
| Choose the next thread on a timer tick | `kernel/src/sched.rs:584`, `kernel/src/sched.rs:705` |
| Switch stacks and, for ring-3 threads, address space | `kernel/src/sched.rs:638` |
| Block and wake a thread on a time deadline | `kernel/src/sched.rs:478` |
| Free the stack of a thread that exited | `kernel/src/sched.rs:791` |
| Start the BSP scheduler | `kernel/src/sched.rs:1067` |
| Start the scheduler on an AP | `kernel/src/sched.rs:1094` |

The boot thread does not survive. `sched::start_shell()` builds an idle thread
and a shell thread, installs the PIT and LAPIC gates, and jumps into the shell
frame; the boot stack is abandoned on purpose (`kernel/src/sched.rs:1067`,
called from `kernel/src/main.rs:698`).

## Threads and states

There are four states and they are plain `u8` constants, not an enum:

| Constant | Value | Meaning |
| --- | --- | --- |
| `STATE_READY` | 0 | on a run queue, or about to be put back on one |
| `STATE_RUNNING` | 1 | is the current thread of some CPU |
| `STATE_DEAD` | 2 | exited, waiting on the zombie list |
| `STATE_BLOCKED` | 3 | asleep until `wake_at` on the TSC |

Definitions: `kernel/src/sched.rs:40`. A new thread starts in `STATE_READY`
(`kernel/src/sched.rs:126`); `new_user` builds the same fields for a ring-3
thread (`kernel/src/sched.rs:148`). There is no `STATE_NEW`
and no `STATE_STOPPED`; nothing can suspend a thread that is not sleeping.

`Thread` (`kernel/src/sched.rs:72`) holds:

| Field | Type | Why it exists |
| --- | --- | --- |
| `id` | `u64` | monotonic, from `NEXT_ID` (`kernel/src/sched.rs:336`) |
| `state` | `AtomicU8` | the four states above |
| `rsp` | `AtomicU64` | pointer to the saved `Context` on this thread's stack |
| `_stack` | `Vec<u128>` | owns the 64 KiB stack, 16-byte aligned (`kernel/src/sched.rs:36`) |
| `entry`, `arg` | fn pointer, `u64` | first call, through `thread_bootstrap` (`kernel/src/sched.rs:885`) |
| `cpu` | `usize` | current home CPU; rewritten on migration |
| `pinned` | `bool` | explicit affinity (`kernel/src/sched.rs:82`) |
| `on_cpu` | `AtomicBool` | true while this thread may still run on a CPU stack (`kernel/src/sched.rs:86`) |
| `stealable` | `bool` | only kernel pool threads set it (`kernel/src/sched.rs:89`) |
| `priority` | `u8` | 0 highest, 3 lowest (`kernel/src/sched.rs:90`) |
| `quantum` | `AtomicU32` | ticks left in the slice, reset to 2 (`kernel/src/sched.rs:91`) |
| `name` | `&'static str` | shown by `sched info` |
| `user` | `bool` | ring-3 thread |
| `kernel_stack` | `u64` | top, loaded into TSS.RSP0 and `gs:0` |
| `address_space` | `u64` | user PML4, 0 for kernel threads |
| `process` | `usize` | index in the process table, `usize::MAX` for kernel threads |
| `exit_code` | `AtomicI32` | read by `wait` |
| `wake_at` | `AtomicU64` | TSC deadline while blocked (`kernel/src/sched.rs:102`) |

`Context` (`kernel/src/sched.rs:48`) is 20 qwords: 15 general registers, then
`rip`, `cs`, `rflags`, `user_rsp`, `user_ss`. The order matches the push order
of the timer stub and the pop order of `angel_jump_context`
(`kernel/src/sched.rs:393`). A kernel thread never consumes the last two words;
`iretq` reads them only for a ring-3 frame.

Priorities are 0 to 3 and both spawn paths clamp with `.min(3)`
(`kernel/src/sched.rs:1017`, `kernel/src/sched.rs:980`). The shell runs at 1
(`kernel/src/sched.rs:1071`), the AP worker at 2, idle at 3
(`kernel/src/sched.rs:1052`). Nothing raises or ages a priority, so a priority-1
thread that never blocks starves everything below it on that CPU.

## Run queues

`QUEUES` is `[SpinLock<Queue>; 64]`, one per CPU slot
(`smp::MAX_CPUS` at `kernel/src/acpi.rs:27`). Each `Queue` wraps
`runqueue::Queue<u64>`: a fixed 32-entry array of thread pointers plus a length
(`kernel/src/runqueue.rs`). There is no allocation in the timer path; a push on
a full queue fails and the caller decides what to do. `switch_to` increments
`PerCpu.proc_runs` for every ring-3 dispatch; the shell `cpus` command prints
that count per CPU.

Selection is by lowest priority number, not FIFO. `pop_matching` walks the array
and takes the first entry with the smallest `priority`
(`kernel/src/sched.rs:267`). Above 32 runnable threads on one CPU the enqueue
fails; the tick path then keeps the current thread running and resets its
quantum (`kernel/src/sched.rs:770`).

## Tick and preemption

Two gates call the same function:

| Gate | Entry | What it does before scheduling |
| --- | --- | --- |
| LAPIC timer, vector 0x40 | `angel_sched_tick` (`kernel/src/sched.rs:684`) | `apic::eoi()` |
| PIT, vector 0x20 | `angel_pit_sched_tick` (`kernel/src/sched.rs:692`) | writes the PIC EOI, returns the frame unchanged until `SCHED_GATE` is set |

`sched_tick` (`kernel/src/sched.rs:705`) runs with interrupts off:

1. Clear `on_cpu` on the thread retired by the previous switch
   (`RETIRED`, `kernel/src/sched.rs:355`).
2. Add one to the global tick counter, on the BSP only.
3. Return the frame if this CPU's `sched_ready` is false
   (`kernel/src/sched.rs:720`).
4. Save the interrupted frame pointer into the current thread's `rsp`.
5. Wake due sleepers (`kernel/src/sched.rs:525`).
6. If the current thread is blocked, switch to the next runnable thread, or to
   idle.
7. If a reschedule IPI arrived, zero the quantum — the next tick preempts.
8. From idle, switch as soon as anything is queued.
9. With quantum left, decrement and return the same frame.
10. Otherwise requeue the current thread, pop the best, and switch.

`QUANTUM_TICKS` is 2 (`kernel/src/sched.rs:38`), so a CPU-bound thread is
preempted after two ticks of the active clock source. `yield` does not switch by
itself: it stores quantum 0 and halts, and the next tick does the work
(`kernel/src/sched.rs:902`, syscall side in `kernel/src/syscall.rs`).

`switch_to` (`kernel/src/sched.rs:638`) is the only place a thread changes CPU.
It records the previous thread in `RETIRED`, sets `current`, writes the new
home CPU, sets `on_cpu`, `STATE_RUNNING` and a fresh quantum, and for a ring-3
thread loads TSS.RSP0, `gs:0` and the user CR3. For a kernel thread it clears
`gs:0` and switches back to the kernel root. `on_cpu` is not cleared here: the
code still runs on the old stack until `angel_jump_context`
(`kernel/src/sched.rs:646`).

## Work stealing and migration

`pop_best` (`kernel/src/sched.rs:584`) runs only on a CPU that needs work — the
current thread blocked, the CPU was idle, or the quantum ran out.

1. With no online AP (`smp::online_aps() == 0`) it pops from the local queue and
   stops.
2. Otherwise it peeks the best local priority, then scans the other 63 CPU
   slots and counts one steal attempt per online candidate.
3. A remote queue with a strictly better priority wins, and one thread is popped
   from that queue with `pop_stealable`.
4. If no remote queue wins, it pops locally.
5. If the local queue emptied between the peek and the pop, one bounded pass
   tries every online queue again.

A thief never takes a thread with `pinned`, `stealable == false`, or
`on_cpu == true` (`kernel/src/sched.rs:246`, `kernel/src/sched.rs:267`). Only
`spawn()` sets `stealable` (`kernel/src/sched.rs:1023`); the shell, `init`,
user threads and the AP worker keep their affinity. A stolen thread keeps its
`cpu` field updated, so its later sleep and wake happen on the thief.

Stealing happens only at a scheduling point. There is no periodic balancer and
no push migration, so an idle CPU cannot take work from a busy one until the
busy CPU enters `pop_best`.

## Blocking and sleep

`sleep_ms` (`kernel/src/sched.rs:478`) is the only blocking primitive:

| Step | Detail |
| --- | --- |
| Zero | `yield_now()` instead of blocking |
| Early boot or idle context | busy wait on the TSC, because there is no thread to block |
| Normal | store the TSC deadline in `wake_at`, store `STATE_BLOCKED`, then push into `SLEEPERS` |
| Queue full (32 entries, `kernel/src/sched.rs:426`) | revert to `STATE_RUNNING` and busy wait until the deadline |
| Wait | `interrupts::idle()` in a loop until another CPU clears the state |

Every timer tick calls `wake_sleepers` (`kernel/src/sched.rs:525`) on the CPU
that ticked. A sleeper whose CPU still has it as `current` is left alone: its
own `sleep_ms` loop resumes and enqueueing it would put a live duplicate on a
run queue. A sleeper that cannot be enqueued goes back on the sleep list with a
deadline one tick later.

There are no wait queues, no condition variables, no mutexes and no semaphores.
The only synchronisation primitive is the spinlock in `kernel/src/sync.rs`, and
`read` on a syscall does not block.

## Exit and reaping

`exit_code` (`kernel/src/sched.rs:910`) marks the current thread `STATE_DEAD`,
pushes it on `ZOMBIES` (32 slots, `kernel/src/sched.rs:302`), points `current`
at idle, restores the kernel CR3 and jumps into a freshly built idle frame.
A thread must not free the stack it is executing on, so the idle loop calls
`reap_zombies` (`kernel/src/sched.rs:791`): it drops the `Thread`, which frees
the `Vec<u128>` stack, and destroys the user address space if the thread owned
one. There is no reaper thread and no reaper timer; an idle CPU does it.

## Starting a CPU

| CPU | Function | Creates |
| --- | --- | --- |
| BSP | `start_shell` (`kernel/src/sched.rs:1067`) | idle thread, shell thread, jumps to shell |
| AP | `ap_main` (`kernel/src/sched.rs:1094`) | idle thread, `ap-worker` at priority 2, jumps to idle |

`ap_main` also loads the shared IDT, installs the LAPIC scheduler gate,
installs the syscall entry and reprograms the timer for this CPU
(`kernel/src/sched.rs:1114`).

## Measurement and self-tests

| Command | Function | What it asserts |
| --- | --- | --- |
| `sched info` | `info` (`kernel/src/sched.rs:1136`) | prints CPU, current id, switches, reaped, APs, steal attempts |
| `sched stats` | `steal_stats` (`kernel/src/sched.rs:1161`) | prints the queue length of every online CPU |
| `sched test` | `self_test` (`kernel/src/sched.rs:1188`) | one worker per online CPU, all exit, all advanced, switches > 0 |
| `sched steal` | `steal_test` (`kernel/src/sched.rs:1260`) | 8 unpinned kernel threads must run on a CPU other than their origin |
| `sched bench` | `bench` (`kernel/src/sched.rs:1325`) | three 250 ms windows of context switches per second, median reported |
| `user parallel` | `user_parallelism` (`kernel/src/sched.rs:380`) | peak number of CPUs that had a ring-3 thread at the same time |

`test_passed` (`kernel/src/sched.rs:1392`) needs at least one CPU, one worker
per CPU, every worker exited, a non-zero switch count and a non-zero minimum
iteration count. `steal_passed` (`kernel/src/sched.rs:1308`) needs more than one
CPU and at least one thread observed on a foreign CPU. On `-smp 1` the
scheduler test passes with one worker on the BSP; the steal test and `smp test`
fail because there is no AP to migrate to, which is the intended result.

`bench` reads `switches` from the per-CPU state and divides by elapsed TSC
cycles; it prints emulation numbers when the kernel runs under QEMU/TCG. The
worker loop it measures is an atomic increment, not a memory-touching workload.

## Invariants

- A thread is on at most one run queue and is never stolen while `on_cpu`.
- A thread is removed from every queue before it can be reaped.
- A blocked thread is never enqueued; only `wake_sleepers` moves it back.
- A queue never grows past 32 entries; the cap is enforced at push and printed
  as an invariant violation in `normalize` (`kernel/src/sched.rs:228`).
- `current` is never null after `start_shell` or `ap_main` ran.
- A thread that changes CPU has its `cpu` field rewritten in the same critical
  section as the queue pop.
- Idle is never enqueued and is re-entered with a rebuilt frame
  (`kernel/src/sched.rs:1034`).

## Limits

- 32 runnable threads per CPU. Pushing the 33rd fails and the caller keeps
  running; there is no overflow queue.
- 32 sleepers and 32 zombies, system-wide. A full sleep queue becomes a busy
  wait until the deadline.
- No load balancer. Stealing starts only when the CPU is choosing a new thread;
  an idle CPU cannot pull work from a CPU that never schedules again.
- User threads never migrate (`stealable` is false for them), so one busy AP can
  hold several of them.
- No priority inheritance, no aging, no deadlines, no CPU accounting per thread.
  The only per-thread counter is `switches` per CPU.
- No wait queues or mutexes. A caller that needs to wait polls `sleep_ms`.
- The module comment at `kernel/src/sched.rs:12` says stealing starts only when
  the local queue is empty. `pop_best` also steals a strictly higher-priority
  remote thread while local work exists (`kernel/src/sched.rs:584`). The code is
  the behaviour; the comment is out of date.
- `current_index()` walks up to 64 per-CPU records on every call
  (`kernel/src/smp.rs:134`), and the scheduler calls it on every tick.
- No measurement exists on physical hardware. Every number printed by
  `sched bench` came from QEMU.

## See also

- [SMP](smp.md) — AP bring-up, per-CPU data and IPIs.
- [Interrupts](interrupts.md) — the gates that call the scheduler.
- [Process](process.md) — the process table behind `process` and `exit_code`.
- [System calls](syscalls.md) — `sleep`, `yield`, `spawn` and `wait`.
- [Performance baseline](../performance/baseline.md) — how a measurement is taken.
- [Documentation index](../README.md)
