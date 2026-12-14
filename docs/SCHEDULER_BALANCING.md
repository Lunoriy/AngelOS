# Scheduler: user-thread migration and periodic load balancing (M3.5)

Scope: `kernel/src/sched.rs` only. Shell, syscall, process and user code are not
touched by this slice.

## 1. What existed before

One run queue per CPU (`static QUEUES: [SpinLock<Queue>; MAX_CPUS]`), a fixed
64 KiB kernel stack per thread, and a 20-word interrupt frame per thread. A
switch is a real stack switch: the timer gate saves the frame of the running
thread and `angel_jump_context` restores the frame of the next one. Priorities
are 0..3 with a two-tick quantum. Idle is a thread, not a special case.

Work stealing was the only way a thread could leave its CPU: when a CPU found a
strictly higher-priority migratable thread on another queue, it took it. Two
classes existed: "pool" threads (`spawn`) that were stealable and everything
else (`Thread::new` callers: shell, AP worker, idle, and every user thread)
that was not.

Every ring-3 thread is created with `spawn_user_affinity(..., pinned)` and
`user.rs` passes `pinned = true` for every process it builds, so no user thread
was migratable in practice.

## 2. User-thread migration

Migration is a move of the *queue entry*, never of a saved frame:

* `Thread::migratable` is fixed at creation: true for `spawn` (pool threads) and
  for `spawn_user`/`spawn_user_affinity(pinned = false)` (ring-3 threads), false
  for `Thread::new` (shell, idle, AP worker, probe hogs).
* A thread may only be moved while it is parked in a run queue: `state ==
  READY`, `on_cpu == false`, not pinned, and past its cooldown.
* The switch path already does everything a migrating ring-3 thread needs on
  the new CPU, and it does it for every switch, not only for migrations:
  `TSS.RSP0` (`arch::set_rsp0`), the SYSCALL kernel stack
  (`smp::set_syscall_rsp`), and the process CR3
  (`paging::switch_user_root(address_space)`). The kernel stack and the address
  space belong to the *thread*, not to the CPU, so they survive the move.

`spawn_user()` is the migration-capable constructor and is unpinned by
default. `user.rs` still calls `spawn_user_affinity(..., true)`, so user
threads stay CPU-affine until that call site opts in. The scheduler side is
ready; flipping the flag is a one-line change in a file this slice does not own.

### Why this is safe against the obvious races

* **Thread in a syscall.** A thread in a syscall is `current` on its CPU, so
  `on_cpu` is set and it is not in any run queue. Thief and balancer both
  require `!on_cpu`, so they cannot touch it. `on_cpu` is cleared only on the
  next timer tick of the CPU that switched away, which is after the stack
  switch completed.
* **Thread being woken.** The waker gets the wake right through
  `compare_exchange(BLOCKED, READY)`, and `enqueue` is idempotent per thread
  (`queued` flag). A wake can no longer produce a second queue entry, and a
  wake can no longer be lost when the tick switches the blocked thread away in
  the same instant (see §4, finding 1).
* **Thread exiting.** `exit_code` sets `STATE_DEAD`, removes the thread from
  every run queue (`dequeue_everywhere`) and only then puts it on the zombie
  list. A queue can therefore never hold a pointer to a thread whose stack is
  about to be freed. `dequeue_everywhere` is needed because a wake may have
  queued a thread that its own CPU had not switched away from yet.

## 3. Periodic load balancing

* **Trigger.** BSP timer only, every `BALANCE_INTERVAL_TICKS = 16` ticks
  (64 ms at 250 Hz, 16 ms at 1 kHz). One balancer means no two CPUs rebalance
  concurrently.
* **Cost model.** A run-queue length is the backlog a CPU cannot start now.
  The pass reads the lengths from a lock-free mirror (`QUEUE_LEN`, updated by
  `queue_push`/`queue_pop_*`/`queue_remove`) and takes queue locks only when it
  really moves a thread. The authoritative length stays inside the queue lock;
  a drift in the mirror can only cost a wasted pass, never a wrong pop.
* **Decision.** Move one thread from the longest queue to the shortest one when
  the difference is at least `BALANCE_MIN_DELTA = 2`.
* **Limits (anti-thrash).** At most `BALANCE_MAX_MOVES = 1` thread per pass,
  and a moved thread is not moved again for `MIGRATION_COOLDOWN_TICKS = 16`
  ticks. Both limits are per thread and per pass, so a short burst cannot bounce
  a thread between CPUs.
* **Failure handling.** The two queue locks are never held at the same time: pop
  under the source lock, release, push under the target lock. If the target
  queue is full the thread is pushed back where it came from and the pass ends.
* **Stealing is unchanged.** `pop_best` still prefers local work and still
  steals the best migratable thread of another queue. Stealing is the reactive
  path (an idle CPU), balancing is the proactive path (every CPU busy, backlog
  uneven). The balance probe in §5 makes exactly that case: one pinned hog per
  CPU plus all migratable workers on one CPU, where stealing has nothing to do.

## 4. Race and lock audit of the scheduler path

Fixed in this slice:

1. **Lost wakeup (was real).** `wake_sleepers` set the sleeper to `READY`,
   then skipped the enqueue when the sleeper was still `current` on its CPU. If
   the timer tick on that CPU had already read `STATE_BLOCKED` and switched to
   idle, the thread stayed `READY`, unqueued and never current again: it slept
   forever. Now the waker wins the transition with a CAS and always enqueues;
   `queued` makes the enqueue idempotent and `pop_matching` clears the flag.
2. **Duplicate queue entry / use-after-free (was real).** The old code could
   leave a live duplicate of a running thread in a run queue, and `exit_code`
   never removed a thread from a queue before freeing it. A stale entry could
   later be popped and run on a freed stack. Fixed by the `queued` flag,
   `dequeue_everywhere` on exit, and `remove()` on the queue.
3. **Data race on `Thread::cpu` (was real, benign on x86).** Written by the
   switch path on one CPU and read by the waker on another as a plain `usize`.
   Now `AtomicUsize` with explicit orderings.
4. **`stealable` was a `bool` next to `pinned`** with two different meanings for
   user threads; replaced by one `migratable` decision plus the `pinned`
   affinity flag, and one shared predicate (`Queue::may_migrate`) used by
   stealing and balancing.

Checked and left as is:

5. **Lock order.** `SLEEPERS` is taken and released before `QUEUES`;
   `ZOMBIES` is taken after the thread has left every queue and before
   `paging::destroy_user_root`. No path holds two queue locks, so the scheduler
   has no lock chain at all. Documented order: `SLEEPERS -> QUEUES`,
   `ZOMBIES -> heap/paging`.
6. **Timer-path reentrancy.** `enqueue` saves and restores the interrupt flag
   even when called from the tick, where interrupts are already off. This is
   intentional and harmless; the restricted state is restored exactly.
7. **Priority peek then pop.** `pop_best` peeks priorities and then pops; the
   queue can change between the two. The bounded fallback steal pass covers it,
   and a wrong pick can only cost one extra pass, never correctness.
8. **Full run queue.** `Queue::normalize` clamps a length that cannot exceed
   capacity and reports it; `enqueue` reports failure and the caller keeps the
   current thread running. No thread is dropped.
9. **Sleep queue full.** `sleep_ms` falls back to a bounded busy wait with
   interrupts enabled, as before. It is reported in `BLOCKERS.md`, not changed
   here.
10. **Zombie reaping.** Still on the idle thread and still safe: a thread is
    only freed after it switched away and left every queue.

Open (not fixed, out of this file's scope):

11. **`SLEEPERS` is a fixed array of 32** shared by all CPUs; a CPU with many
    short sleeps can make another CPU fall back to the busy wait.
12. **`pop_best` re-scans all online CPUs on every preemption point**, including
    a `STEAL_ATTEMPTS` increment per candidate. Cheap, but it runs on every tick.
13. **No per-thread run-time accounting**, so the balancer sizes by queue length
    only, not by measured CPU demand. The cost model is a proxy, not a fact.

## 5. Test

`scripts/test.sh` (M3.5 section, added, all previous assertions kept):

* default `ANGEL_TEST_CPUS=4`, `SCHED_STRESS_ROUNDS=3`.
* After the existing `sched` block, every round sends `sched test` and
  `sched steal` again, then the script counts real result lines:
  `[sched] threads ... : PASS`, `[sched] steal ... : PASS`,
  `[sched] balance ... : PASS` must each appear at least `SCHED_STRESS_ROUNDS + 1`
  times, and no `[sched] ...: FAIL` line may exist. A missing line or a FAIL
  fails the run.
* `sched steal` now also runs the balance probe and prints its own verdict:
  `[sched] balance  <cpus> CPUs, 16 threads + <cpus> pinned hogs, 20/20 done,
  <n> balance moves, <m> thread moves, min <k> iterations/CPU, starved 0: PASS`.
* PASS criterion of the probe: more than one CPU, every worker and hog run to
  completion, at least one *balancer* move (not a steal), at least one thread
  observed on a second CPU, no starved CPU, and every CPU above zero worker
  iterations.
* `sched bench` prints the scheduler-gate latency line
  (`[sched] latency ... mean/p50/p99/max`).

## 6. Measured results

Machine: QEMU 7.2.22 (Debian build), TCG (`-cpu max`, no KVM), `-smp 4`,
512 MiB, OVMF (ed25519 4 MiB image), q35, host AMD Ryzen 7 3800X, container with
2 host vCPUs. Guest TSC measured at 3.7–4.6 GHz. These are emulation numbers,
not hardware. Three runs per build, median reported.

| Metric (4 vCPU, `sched bench`) | main + latency probe | this branch |
| --- | --- | --- |
| Scheduler gate, mean | 10 850 cycles (2.8 µs) | 13 120 cycles (3.4 µs) |
| Scheduler gate, p50 | <= 0 µs | <= 1 µs |
| Scheduler gate, p99 | <= 4 µs | <= 8 µs |
| Scheduler gate, max | 887 / 4 273 / 6 355 µs | 2 717 / 3 020 / 5 301 µs |
| Context switches/s, median | 79 | 79 |
| `sched test` | PASS (36, 39 switches) | PASS (36, 37, 35 switches) |
| `sched steal` | PASS (3–6 stolen) | PASS (6 stolen) |

The "before" column is the unmodified scheduler from `main` with only the
latency probe added, because `main` has no latency counter. The probe is the
same code in both builds, so the difference is the scheduler change itself.

Cost of this slice: +2 270 cycles of mean gate time (+21 %, about +0.6 µs at
3.9 GHz) and one histogram bucket at p99. Sources: `queued` CAS plus the queue
length atomics on every enqueue/pop, and the balance pass every 16 ticks.
Context-switch throughput did not change. The p99 figures are histogram bucket
bounds (powers of two), not exact percentiles.

Balance stress (`sched steal`, 4 vCPU, three runs):

| Run | balance moves | thread moves | min iterations/CPU | starved | verdict |
| --- | --- | --- | --- | --- | --- |
| 1 | 11 | 11 | 1 952 003 | 0 | PASS |
| 2 | 12 | 8 | 3 272 592 | 0 | PASS |
| 3 | 12 | 10 | 2 739 052 | 0 | PASS |

Before the probe forced an imbalance (all migratable workers on one CPU with a
pinned hog on every CPU), the balancer moved nothing in 2 of 3 runs, because
work stealing had already spread the threads: `balance moves 0` and verdict
FAIL. That is why the probe now creates the backlog the balancer is for.

## 7. Limits of this slice

* User threads are migratable only when a caller creates them unpinned. Every
  process spawn in `user.rs` still passes `pinned = true`. The runtime track
  (multiple threads per process) should spawn unpinned threads and then get
  migration for free; nothing in the scheduler blocks that, and the process
  table already stores a per-thread id.
* One balance move per pass and a 16-tick cooldown are conservative. They were
  chosen to make thrashing impossible, not to maximise throughput.
* The stress test runs in one boot. It is long enough to expose the races above
  (each run does thousands of context switches), but it is not a formal proof.

## 8. Fault: general protection in the timer return path (fixed)

Symptom: the guest stopped on vector 13 in ring 0 with error 0, and the fault
report placed RIP at the end of `angel_lapic_timer_stub`, on the `iretq`
(`0x040049fd`; a second sample showed `0x04004a00` with error `0x200`). The
register dump of the rejected return frame was `cs=0x0`, `rflags=0x0`,
`rsp=0x4024f1b` and `ss=0x2e780`: no segment selector and no flag value the CPU
can return to. The `iretq` frame came from a stack that was still in use.

Cause: `Thread::new` initialised every thread with `migratable = true`. That
constructor creates the per-CPU idle thread, the shell, the AP worker and the
probe hogs, and three places in `sched.rs` state that these threads keep their
CPU. Because the flag said otherwise, `Queue::may_migrate` admitted them, and a
thief or the balancer could take a CPU's idle thread. The idle thread is also
that CPU's fallback (`PerCpu::idle`), so CPU 0 went on selecting its own idle
while another CPU was running it. Two CPUs then used one 64 KiB stack: the
saved frame of the migrating copy was overwritten by the frames of the other
CPU, and the timer return sequence restored a context that never existed.

The same defect explains the balance probe failures seen before the fix
(`0 balance moves`, `starved 4`): a moved hog or idle thread removed the
deliberate imbalance the probe builds.

Fix: `Thread::new` leaves `migratable` false. The pool threads that must be
movable are opted in by `spawn`, which already set the flag. Ring-3 threads
keep the decision from `spawn_user_affinity`.

### Rules for anyone touching migration

1. A thread is migratable only if it has no per-CPU state and no per-CPU
   fallback role. Idle, the shell and the AP worker have both.
2. The idle thread of a CPU belongs to that CPU. `PerCpu::idle` is selected as
   a fallback without a queue check, so it must never be reachable by a thief
   or by the balancer.
3. `migratable` is fixed at creation. Change it only in the constructor that
   owns the decision.
4. A migration moves a queue entry of a thread with `state == READY`,
   `on_cpu == false`, `pinned == false` and an expired cooldown. Anything else
   is a running thread, and moving it duplicates a live stack.
5. The saved frame must lie inside the thread's own stack. If a return frame is
   outside `[kernel_stack - STACK_BYTES, kernel_stack]`, the pointer is stale
   and the guest is about to fault on `iretq`.
