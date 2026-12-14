//! ANGEL SCHED — kernel threads, per-CPU run queues and timer preemption.
//!
//! # Model
//!
//! A thread is a kernel stack plus a saved interrupt frame. The timer gate
//! saves the interrupted register state on the **current thread's** stack,
//! calls [`angel_sched_tick`], and restores either the same frame or the frame
//! of the thread selected by the per-CPU scheduler. A context switch is
//! therefore a real CPU stack switch, not a simulated coroutine.
//!
//! Each CPU owns a fixed run queue (no allocation in the timer path). Threads
//! are allocated from the SMP-safe heap. Local work is always preferred; when
//! a CPU has no local runnable thread it attempts bounded work stealing from
//! other online CPUs. Explicitly pinned threads are never stolen or balanced.
//! Priorities are 0 (highest) .. 3 (lowest); idle is not queued.
//!
//! # Migration and load balancing
//!
//! A thread is migratable when it was created unpinned (`migratable`).
//! Migration never rewrites a saved frame: the thief or the balancer
//! only moves the *queue entry*, and the switch path re-establishes everything
//! the thread needs on the new CPU (TSS.RSP0, the SYSCALL stack pointer and, for
//! ring-3 threads, the process CR3). Work stealing stays the reactive path;
//! the periodic balancer below it is the proactive path.
//!
//! The balancer runs on the BSP timer only, once every
//! [`BALANCE_INTERVAL_TICKS`] ticks. Cost model: a queue length is the backlog
//! a CPU cannot start now, so a thread moves only when the busiest queue is at
//! least [`BALANCE_MIN_DELTA`] longer than the idlest one. Limits: at most
//! [`BALANCE_MAX_MOVES`] thread per pass and a per-thread
//! [`MIGRATION_COOLDOWN_TICKS`] cooldown, so the balancer cannot thrash.
//!
//! # Limits
//!
//! Timer-based blocking sleep is available (`STATE_BLOCKED` + fixed sleep
//! queue); there are no wait queues or condition variables. Run queues are
//! fixed-size arrays, so a CPU with a full queue keeps its current thread
//! running instead of dropping work.
//! Exiting threads are put on a zombie list and reclaimed by the idle thread
//! after the switch, because a thread must never free the stack it is
//! currently executing on.

use alloc::boxed::Box;
use alloc::vec::Vec;
use core::sync::atomic::{
    fence, AtomicBool, AtomicI32, AtomicU32, AtomicU64, AtomicU8, AtomicUsize, Ordering,
};

use crate::sync::SpinLock;
use crate::{apic, arch, cpu, interrupts, paging, smp};

pub const MAX_QUEUE: usize = 32;
const MAX_ZOMBIES: usize = 32;
const STACK_BYTES: usize = 64 * 1024;
const CONTEXT_QWORDS: usize = 20; // 15 GPRs + RIP/CS/RFLAGS + RSP/SS
const QUANTUM_TICKS: u32 = 2;

/// BSP timer ticks between two balance passes. The tick runs at 250 Hz or
/// 1 kHz, so a pass happens every 16..64 ms. Balancing is deliberately slower
/// than the quantum: it corrects steady backlog, it does not follow jitter,
/// and a rarer pass keeps the timer path cheap.
const BALANCE_INTERVAL_TICKS: u32 = 16;
/// A pass does nothing unless the busiest queue is this many entries longer
/// than the idlest one. One entry of difference is normal jitter.
const BALANCE_MIN_DELTA: usize = 2;
/// Upper bound of thread moves per pass. One move per pass is enough to drain
/// a backlog and keeps the cost of the balancer constant.
const BALANCE_MAX_MOVES: usize = 1;
/// A thread is not balanced again for this many ticks after it moved. This is
/// the anti-thrash limit: a short burst cannot bounce a thread between CPUs.
const MIGRATION_COOLDOWN_TICKS: u32 = 16;
/// Sentinel for "this thread has never run on a CPU".
const NO_CPU: u32 = u32::MAX;

pub const STATE_READY: u8 = 0;
pub const STATE_RUNNING: u8 = 1;
pub const STATE_DEAD: u8 = 2;
pub const STATE_BLOCKED: u8 = 3;

/// Saved timer-interrupt frame. The field order matches the assembly push
/// order in `angel_sched_timer_stub`: rax is at the lowest address.
#[repr(C)]
pub struct Context {
    pub rax: u64,
    pub rcx: u64,
    pub rdx: u64,
    pub rbx: u64,
    pub rbp: u64,
    pub rsi: u64,
    pub rdi: u64,
    pub r8: u64,
    pub r9: u64,
    pub r10: u64,
    pub r11: u64,
    pub r12: u64,
    pub r13: u64,
    pub r14: u64,
    pub r15: u64,
    pub rip: u64,
    pub cs: u64,
    pub rflags: u64,
    /// Present when the interrupted context was ring 3 (5-word CPU frame).
    pub user_rsp: u64,
    pub user_ss: u64,
}

pub struct Thread {
    pub id: u64,
    pub state: AtomicU8,
    rsp: AtomicU64,
    _stack: Vec<u128>,
    entry: extern "C" fn(u64) -> !,
    arg: u64,
    /// CPU that owns the queue entry of this thread and the target of a later
    /// wake. Written by the switch path on the CPU that runs the thread and by
    /// the balancer while the thread sits in a queue, so it is atomic.
    pub cpu: AtomicUsize,
    /// Explicit CPU affinity. Pinned threads remain on their queue and are
    /// never selected by a thief or by the balancer.
    pub pinned: bool,
    /// True while this thread may still be executing on a CPU stack. A thief
    /// must never take such a thread, even if a preemption path has just put
    /// it back on a run queue. Cleared one scheduler tick after the switch.
    pub on_cpu: AtomicBool,
    /// True while this thread owns a run-queue slot. Exactly one queue holds a
    /// thread at a time, which makes enqueue idempotent and rules out a stale
    /// entry that outlives the thread.
    queued: AtomicBool,
    /// Migration opt-in, decided at creation: every thread that was not
    /// created with explicit affinity may move. Ring-3 threads qualify because
    /// the switch path reloads CR3, TSS.RSP0 and the SYSCALL stack per CPU.
    migratable: bool,
    /// Tick stamp of the last balance move, for the anti-thrash cooldown.
    last_move: AtomicU32,
    /// Number of times this thread continued on a different CPU.
    migrations: AtomicU32,
    /// Bitset of the CPUs this thread has run on (bit 63 is clamped).
    cpu_mask: AtomicU64,
    /// Last CPU that executed this thread; [`NO_CPU`] before the first run.
    run_cpu: AtomicU32,
    pub priority: u8,
    quantum: AtomicU32,
    pub name: &'static str,
    /// True for a ring-3 thread. Such a thread has a separate kernel stack and
    /// a private address space.
    pub user: bool,
    pub kernel_stack: u64,
    pub address_space: u64,
    /// Index in the process table, or `usize::MAX` for a kernel thread.
    pub process: usize,
    pub exit_code: AtomicI32,
    /// TSC deadline while [`STATE_BLOCKED`]; zero otherwise.
    wake_at: AtomicU64,
}

impl Thread {
    fn new(cpu: usize, priority: u8, entry: extern "C" fn(u64) -> !, arg: u64, name: &'static str) -> *mut Thread {
        let mut stack = Vec::with_capacity(STACK_BYTES / 16);
        stack.resize(STACK_BYTES / 16, 0u128);
        let top = unsafe { stack.as_mut_ptr().add(stack.len()) } as u64;
        let sp = top - (CONTEXT_QWORDS as u64 * 8);
        // SAFETY: the stack is owned by this thread, is at least 18 qwords
        // long, and is 16-byte aligned because Vec<u128> is.
        unsafe {
            let frame = sp as *mut u64;
            for slot in 0..15 {
                frame.add(slot).write(0);
            }
            frame.add(15).write(thread_bootstrap as *const () as usize as u64);
            frame.add(16).write(arch::KERNEL_CODE as u64);
            frame.add(17).write(0x202); // IF=1, reserved bit 1
            frame.add(18).write(top); // used only if iretq takes a 5-word frame
            frame.add(19).write(arch::KERNEL_DATA as u64);
        }
        Box::into_raw(Box::new(Thread {
            id: NEXT_ID.fetch_add(1, Ordering::Relaxed),
            state: AtomicU8::new(STATE_READY),
            rsp: AtomicU64::new(sp),
            _stack: stack,
            entry,
            arg,
            cpu: AtomicUsize::new(cpu),
            pinned: false,
            on_cpu: AtomicBool::new(false),
            queued: AtomicBool::new(false),
            // A thread built here owns per-CPU state: the idle thread is this
            // CPU's fallback, the shell and the AP worker must stay on their
            // CPU. `spawn` opts a pool thread in explicitly.
            migratable: false,
            last_move: AtomicU32::new(0),
            migrations: AtomicU32::new(0),
            cpu_mask: AtomicU64::new(0),
            run_cpu: AtomicU32::new(NO_CPU),
            priority,
            quantum: AtomicU32::new(QUANTUM_TICKS),
            name,
            user: false,
            kernel_stack: top,
            address_space: 0,
            process: usize::MAX,
            exit_code: AtomicI32::new(0),
            wake_at: AtomicU64::new(0),
        }))
    }

    /// Build a ring-3 thread. The 20-word context frame lives on the thread's
    /// kernel stack; `RSP` after IRET is the user stack from the frame, so the
    /// kernel never runs on user memory.
    fn new_user(
        cpu: usize,
        priority: u8,
        entry: u64,
        user_rsp: u64,
        address_space: u64,
        process: usize,
        name: &'static str,
        pinned: bool,
    ) -> *mut Thread {
        let mut stack = Vec::with_capacity(STACK_BYTES / 16);
        stack.resize(STACK_BYTES / 16, 0u128);
        let top = unsafe { stack.as_mut_ptr().add(stack.len()) } as u64;
        let sp = top - (CONTEXT_QWORDS as u64 * 8);
        // SAFETY: the kernel stack owns this frame; IRET consumes all 20 words.
        unsafe {
            let frame = sp as *mut u64;
            for slot in 0..15 {
                frame.add(slot).write(0);
            }
            frame.add(15).write(entry);
            frame.add(16).write(arch::USER_CODE as u64);
            frame.add(17).write(0x202);
            frame.add(18).write(user_rsp);
            frame.add(19).write(arch::USER_DATA as u64);
        }
        Box::into_raw(Box::new(Thread {
            id: NEXT_ID.fetch_add(1, Ordering::Relaxed),
            state: AtomicU8::new(STATE_READY),
            rsp: AtomicU64::new(sp),
            _stack: stack,
            entry: user_thread_placeholder,
            arg: 0,
            cpu: AtomicUsize::new(cpu),
            pinned,
            on_cpu: AtomicBool::new(false),
            queued: AtomicBool::new(false),
            migratable: !pinned,
            last_move: AtomicU32::new(0),
            migrations: AtomicU32::new(0),
            cpu_mask: AtomicU64::new(0),
            run_cpu: AtomicU32::new(NO_CPU),
            priority,
            quantum: AtomicU32::new(QUANTUM_TICKS),
            name,
            user: true,
            kernel_stack: top,
            address_space,
            process,
            exit_code: AtomicI32::new(0),
            wake_at: AtomicU64::new(0),
        }))
    }
}

#[derive(Clone, Copy)]
struct Queue {
    entries: [u64; MAX_QUEUE],
    len: usize,
}

impl Queue {
    const fn new() -> Self {
        Self {
            entries: [0; MAX_QUEUE],
            len: 0,
        }
    }

    fn push(&mut self, thread: u64) -> bool {
        if self.len >= self.entries.len() {
            return false;
        }
        self.entries[self.len] = thread;
        self.len += 1;
        true
    }

    fn len(&self) -> usize {
        self.len
    }

    fn normalize(&mut self) {
        if self.len > self.entries.len() {
            // The run queue must never grow past its fixed storage. Keep the
            // scheduler alive and make the invariant violation visible rather
            // than indexing past the array; the root cause is tracked in
            // BLOCKERS.md.
            crate::kprintln!(
                "[sched] queue      invariant len={} > capacity={}",
                self.len,
                self.entries.len()
            );
            self.len = self.entries.len();
        }
    }

    fn pop_best(&mut self) -> Option<u64> {
        self.pop_matching(true)
    }

    /// True when the entry at `index` may leave this CPU: a thief and the
    /// periodic balancer use the same rule.
    fn may_migrate(&self, index: usize) -> bool {
        // SAFETY: a queue slot only holds a live `Thread` pointer. A thread is
        // removed from the queue before it can exit, so the pointer stays valid
        // for as long as the slot exists.
        let thread = unsafe { &*(self.entries[index] as *const Thread) };
        !thread.pinned && thread.migratable && !thread.on_cpu.load(Ordering::Acquire)
    }

    fn best_priority(&self, include_pinned: bool) -> Option<u8> {
        let mut best = None;
        for index in 0..self.len {
            if !include_pinned && !self.may_migrate(index) {
                continue;
            }
            // SAFETY: see `may_migrate`.
            let thread = unsafe { &*(self.entries[index] as *const Thread) };
            if best.is_none() || Some(thread.priority) < best {
                best = Some(thread.priority);
            }
        }
        best
    }

    /// Select the highest-priority thread that may migrate to another CPU.
    fn pop_stealable(&mut self) -> Option<u64> {
        self.pop_matching(false)
    }

    /// Remove a specific thread. Returns true when the thread was queued here.
    fn remove(&mut self, thread: u64) -> bool {
        let mut index = 0;
        while index < self.len {
            if self.entries[index] == thread {
                for slot in index..self.len - 1 {
                    self.entries[slot] = self.entries[slot + 1];
                }
                self.len -= 1;
                return true;
            }
            index += 1;
        }
        false
    }

    /// Take the best thread the periodic balancer may move now. The queue entry
    /// is transferred to another queue by the caller, so the `queued` flag of
    /// the thread deliberately stays set.
    fn pop_migratable(&mut self, now: u32) -> Option<u64> {
        self.normalize();
        let mut best = usize::MAX;
        let mut best_priority = u8::MAX;
        for index in 0..self.len {
            if !self.may_migrate(index) {
                continue;
            }
            // SAFETY: see `may_migrate`.
            let thread = unsafe { &*(self.entries[index] as *const Thread) };
            if thread.state.load(Ordering::Acquire) != STATE_READY {
                continue;
            }
            // Anti-thrash: a thread that just moved stays where it is.
            if now.wrapping_sub(thread.last_move.load(Ordering::Acquire)) < MIGRATION_COOLDOWN_TICKS {
                continue;
            }
            if best == usize::MAX || thread.priority < best_priority {
                best = index;
                best_priority = thread.priority;
            }
        }
        if best == usize::MAX {
            return None;
        }
        let value = self.entries[best];
        for index in best..self.len - 1 {
            self.entries[index] = self.entries[index + 1];
        }
        self.len -= 1;
        Some(value)
    }

    fn pop_matching(&mut self, include_pinned: bool) -> Option<u64> {
        self.normalize();
        let mut best = usize::MAX;
        let mut best_priority = u8::MAX;
        for index in 0..self.len {
            if !include_pinned && !self.may_migrate(index) {
                continue;
            }
            // SAFETY: see `may_migrate`.
            let priority = unsafe { (*(self.entries[index] as *const Thread)).priority };
            if best == usize::MAX || priority < best_priority {
                best = index;
                best_priority = priority;
            }
        }
        if best == usize::MAX {
            return None;
        }
        let value = self.entries[best];
        for index in best..self.len - 1 {
            self.entries[index] = self.entries[index + 1];
        }
        self.len -= 1;
        // The thread is no longer queued, so a later wake or exit may enqueue
        // it again without creating a second entry.
        // SAFETY: the slot held a live thread; the queue is the only owner of
        // the entry, and the thread cannot exit while it is queued.
        unsafe { (*(value as *const Thread)).queued.store(false, Ordering::Release) };
        Some(value)
    }
}

#[derive(Clone, Copy)]
struct Zombies {
    entries: [u64; MAX_ZOMBIES],
    len: usize,
}

impl Zombies {
    const fn new() -> Self {
        Self {
            entries: [0; MAX_ZOMBIES],
            len: 0,
        }
    }

    fn push(&mut self, thread: u64) -> bool {
        if self.len >= self.entries.len() {
            return false;
        }
        self.entries[self.len] = thread;
        self.len += 1;
        true
    }

    fn pop(&mut self) -> Option<u64> {
        if self.len == 0 {
            return None;
        }
        self.len -= 1;
        Some(self.entries[self.len])
    }
}

static QUEUES: [SpinLock<Queue>; smp::MAX_CPUS] =
    [const { SpinLock::new(Queue::new()) }; smp::MAX_CPUS];
/// Lock-free mirror of the queue lengths for the balancer. The authoritative
/// length stays inside the lock; this mirror only decides whether a balance
/// pass is worth taking the queue locks at all, so a drift is harmless.
static QUEUE_LEN: [AtomicUsize; smp::MAX_CPUS] =
    [const { AtomicUsize::new(0) }; smp::MAX_CPUS];

fn queue_push(cpu: usize, thread: *mut Thread) -> bool {
    let pushed = QUEUES[cpu].lock().push(thread as u64);
    if pushed {
        QUEUE_LEN[cpu].fetch_add(1, Ordering::Relaxed);
    }
    pushed
}

fn queue_remove(cpu: usize, thread: *mut Thread) -> bool {
    let removed = QUEUES[cpu].lock().remove(thread as u64);
    if removed {
        QUEUE_LEN[cpu].fetch_sub(1, Ordering::Relaxed);
    }
    removed
}

fn queue_pop_best(cpu: usize) -> Option<*mut Thread> {
    let value = QUEUES[cpu].lock().pop_best();
    if value.is_some() {
        QUEUE_LEN[cpu].fetch_sub(1, Ordering::Relaxed);
    }
    value.map(|raw| raw as *mut Thread)
}

fn queue_pop_stealable(cpu: usize) -> Option<*mut Thread> {
    let value = QUEUES[cpu].lock().pop_stealable();
    if value.is_some() {
        QUEUE_LEN[cpu].fetch_sub(1, Ordering::Relaxed);
    }
    value.map(|raw| raw as *mut Thread)
}

fn queue_pop_migratable(cpu: usize, now: u32) -> Option<*mut Thread> {
    let value = QUEUES[cpu].lock().pop_migratable(now);
    if value.is_some() {
        QUEUE_LEN[cpu].fetch_sub(1, Ordering::Relaxed);
    }
    value.map(|raw| raw as *mut Thread)
}

fn queue_len(cpu: usize) -> usize {
    QUEUE_LEN[cpu].load(Ordering::Relaxed)
}

static ZOMBIES: SpinLock<Zombies> = SpinLock::new(Zombies::new());
static NEXT_ID: AtomicU64 = AtomicU64::new(1);
static REAPED: AtomicU64 = AtomicU64::new(0);
static SCHED_GATE: AtomicBool = AtomicBool::new(false);
static TEST_STOP: AtomicBool = AtomicBool::new(false);
static TEST_DONE: AtomicU64 = AtomicU64::new(0);
static TEST_STARTED: AtomicU64 = AtomicU64::new(0);
static BENCH_STOP: AtomicBool = AtomicBool::new(false);
static BENCH_STARTED: AtomicU64 = AtomicU64::new(0);
static BENCH_DONE: AtomicU64 = AtomicU64::new(0);
static BENCH_COUNTS: [AtomicU64; smp::MAX_CPUS] =
    [const { AtomicU64::new(0) }; smp::MAX_CPUS];
static TEST_COUNTERS: [AtomicU64; smp::MAX_CPUS] =
    [const { AtomicU64::new(0) }; smp::MAX_CPUS];
static STEAL_ATTEMPTS: [AtomicU64; smp::MAX_CPUS] =
    [const { AtomicU64::new(0) }; smp::MAX_CPUS];
static STEALS: [AtomicU64; smp::MAX_CPUS] =
    [const { AtomicU64::new(0) }; smp::MAX_CPUS];
static STOLEN: [AtomicU64; smp::MAX_CPUS] =
    [const { AtomicU64::new(0) }; smp::MAX_CPUS];
static RETIRED: [AtomicU64; smp::MAX_CPUS] =
    [const { AtomicU64::new(0) }; smp::MAX_CPUS];
static STEAL_STOP: AtomicBool = AtomicBool::new(false);
static STEAL_STARTED: AtomicU64 = AtomicU64::new(0);
static STEAL_DONE: AtomicU64 = AtomicU64::new(0);
static STEAL_STOLEN: AtomicU64 = AtomicU64::new(0);
static USER_CPUS: AtomicU64 = AtomicU64::new(0);
static USER_MAX: AtomicU32 = AtomicU32::new(0);

/// Balance passes that actually had work to do, and threads moved by them.
static BALANCE_PASSES: AtomicU64 = AtomicU64::new(0);
static BALANCE_MOVES: AtomicU64 = AtomicU64::new(0);
/// Monotonic tick stamp used for the balance interval and the cooldown.
static BALANCE_TICK: AtomicU32 = AtomicU32::new(0);
/// Threads that demonstrably continued on a CPU other than their first one.
static MIGRATED: AtomicU64 = AtomicU64::new(0);

fn note_user_active(cpu: usize, active: bool) {
    if cpu >= 64 {
        return;
    }
    let bit = 1u64 << cpu;
    if active {
        USER_CPUS.fetch_or(bit, Ordering::AcqRel);
    } else {
        USER_CPUS.fetch_and(!bit, Ordering::AcqRel);
    }
    let count = USER_CPUS.load(Ordering::Acquire).count_ones();
    USER_MAX.fetch_max(count, Ordering::Relaxed);
}

/// Peak number of CPUs that had a ring-3 thread active at the same time since
/// boot. Used by the user-parallel self-test; this is not a scheduling policy.
pub fn user_parallelism() -> u32 {
    USER_MAX.load(Ordering::Acquire)
}

pub fn reset_user_parallelism() {
    USER_MAX.store(0, Ordering::Release);
    USER_CPUS.store(0, Ordering::Release);
}

extern "C" {
    fn angel_jump_context(context: *mut Context) -> !;
}

core::arch::global_asm!(
    r#"
    .section .text
    .globl angel_jump_context
angel_jump_context:
    mov rsp, rdi
    pop rax
    pop rcx
    pop rdx
    pop rbx
    pop rbp
    pop rsi
    pop rdi
    pop r8
    pop r9
    pop r10
    pop r11
    pop r12
    pop r13
    pop r14
    pop r15
    iretq
"#
);

fn current_ptr() -> *mut Thread {
    smp::current().current.load(Ordering::Acquire) as *mut Thread
}

fn set_current(pointer: *mut Thread) {
    smp::current().current.store(pointer as u64, Ordering::Release);
}

const MAX_SLEEPERS: usize = 32;

#[derive(Clone, Copy)]
struct Sleeper {
    thread: u64,
    deadline: u64,
}

struct SleepQueue {
    entries: [Sleeper; MAX_SLEEPERS],
    len: usize,
}

impl SleepQueue {
    const fn new() -> Self {
        Self {
            entries: [Sleeper { thread: 0, deadline: 0 }; MAX_SLEEPERS],
            len: 0,
        }
    }

    fn push(&mut self, thread: u64, deadline: u64) -> bool {
        if self.len >= MAX_SLEEPERS {
            return false;
        }
        self.entries[self.len] = Sleeper { thread, deadline };
        self.len += 1;
        true
    }

    fn pop_due(&mut self, now: u64) -> Option<Sleeper> {
        let mut index = 0;
        while index < self.len {
            if self.entries[index].deadline <= now {
                let sleeper = self.entries[index];
                for slot in index..self.len - 1 {
                    self.entries[slot] = self.entries[slot + 1];
                }
                self.len -= 1;
                return Some(sleeper);
            }
            index += 1;
        }
        None
    }
}

static SLEEPERS: SpinLock<SleepQueue> = SpinLock::new(SleepQueue::new());

/// Block the current thread until `milliseconds` have elapsed on the TSC.
/// The thread leaves every run queue while blocked, so a persistent user-space
/// service cannot starve the interactive shell sharing its CPU.
pub fn sleep_ms(milliseconds: u64) {
    if milliseconds == 0 {
        yield_now();
        return;
    }
    let current = current_ptr();
    let idle = smp::current().idle.load(Ordering::Acquire) as *mut Thread;
    if current.is_null() || current == idle {
        // Kernel early boot / idle context: there is nothing to block.
        let hz = cpu::info().tsc_hz.max(1);
        let start = unsafe { core::arch::x86_64::_rdtsc() };
        let cycles = hz.saturating_mul(milliseconds) / 1000;
        while unsafe { core::arch::x86_64::_rdtsc() }.saturating_sub(start) < cycles {
            interrupts::idle();
        }
        return;
    }

    let hz = cpu::info().tsc_hz.max(1);
    let cycles = hz.saturating_mul(milliseconds) / 1000;
    let deadline = unsafe { core::arch::x86_64::_rdtsc() }.saturating_add(cycles);
    let flags = interrupts::irq_save();
    // Mark blocked before publishing the sleeper: another CPU's timer must
    // never observe a deadline for a thread that still looks runnable.
    unsafe {
        (*current).wake_at.store(deadline, Ordering::Release);
        (*current).state.store(STATE_BLOCKED, Ordering::Release);
    }
    let queued = SLEEPERS.lock().push(current as u64, deadline);
    interrupts::irq_restore(flags);

    if !queued {
        // Sleep queue full: keep the old cooperative behavior as a fallback so
        // the caller is delayed rather than silently resumed early.
        unsafe { (*current).state.store(STATE_RUNNING, Ordering::Release) };
        while unsafe { core::arch::x86_64::_rdtsc() } < deadline {
            interrupts::idle();
        }
        return;
    }

    while unsafe { (*current).state.load(Ordering::Acquire) } == STATE_BLOCKED {
        interrupts::idle();
    }
    unsafe { (*current).wake_at.store(0, Ordering::Release) };
}

fn wake_sleepers() {
    let now = unsafe { core::arch::x86_64::_rdtsc() };
    loop {
        let Some(sleeper) = SLEEPERS.lock().pop_due(now) else {
            return;
        };
        let thread = sleeper.thread as *mut Thread;
        if thread.is_null() {
            continue;
        }
        // SAFETY: sleepers are live thread allocations and are removed from
        // the sleep queue before they can be freed by the idle reaper.
        let cpu = unsafe { (*thread).cpu.load(Ordering::Acquire) };
        // The CAS gives the wake to exactly one CPU. A sleeper that is still
        // current on its own CPU resumes its `sleep_ms` loop; enqueueing it is
        // then harmless because `enqueue` is idempotent per thread and the run
        // path clears the entry before the thread can run again. This closes
        // the old lost-wakeup window where the waker skipped the enqueue and
        // the timer tick then switched the blocked thread away for good.
        let woke = unsafe {
            (*thread)
                .state
                .compare_exchange(
                    STATE_BLOCKED,
                    STATE_READY,
                    Ordering::AcqRel,
                    Ordering::Acquire,
                )
                .is_ok()
        };
        if !woke {
            continue;
        }
        if !enqueue(cpu, thread) {
            // Run queue full: put the sleeper back and retry on the next tick.
            unsafe { (*thread).state.store(STATE_BLOCKED, Ordering::Release) };
            let requeued = SLEEPERS.lock().push(thread as u64, now.saturating_add(1));
            if !requeued {
                // Cannot happen with MAX_SLEEPERS equal to the run-queue bound;
                // keep the scheduler alive instead of dropping the thread.
                unsafe { (*thread).state.store(STATE_READY, Ordering::Release) };
            }
            return;
        }
    }
}

/// Put a thread on a run queue. Idempotent per thread: the `queued` flag makes
/// sure one thread never owns two queue entries, which the old code could
/// produce from a wake that raced a preemption. Returns false only when the
/// target queue is full and the thread was not queued anywhere yet.
fn enqueue(cpu: usize, thread: *mut Thread) -> bool {
    if cpu >= smp::MAX_CPUS {
        return false;
    }
    let flags = interrupts::irq_save();
    // SAFETY: run-queue callers always pass a live thread they own.
    let already = unsafe { (*thread).queued.swap(true, Ordering::AcqRel) };
    let pushed = if already {
        true
    } else {
        queue_push(cpu, thread)
    };
    if !already && !pushed {
        // SAFETY: the thread was not published anywhere.
        unsafe { (*thread).queued.store(false, Ordering::Release) };
    }
    interrupts::irq_restore(flags);
    if !already && pushed && cpu != smp::current_index() {
        // Wake an idle AP immediately instead of waiting for its next timer.
        // BSP self-IPIs are not available through send_ipi; its timer fallback
        // remains in place.
        let _ = smp::request_reschedule(cpu);
    }
    pushed
}

/// Remove a thread from every run queue. The exit path calls this so a queue
/// can never hold a pointer to a stack that is about to be freed.
fn dequeue_everywhere(thread: *mut Thread) -> bool {
    // SAFETY: the caller owns the thread (it is the current thread on this CPU).
    if !unsafe { (*thread).queued.swap(false, Ordering::AcqRel) } {
        return false;
    }
    let mut found = false;
    for index in 0..smp::MAX_CPUS {
        if queue_remove(index, thread) {
            found = true;
        }
    }
    found
}

/// Periodic load balancer, called from the BSP timer only.
///
/// Cost model: a run-queue length is the backlog a CPU cannot start now. One
/// thread moves from the busiest queue to the idlest queue when the difference
/// is at least [`BALANCE_MIN_DELTA`], at most [`BALANCE_MAX_MOVES`] per pass,
/// and never for a thread that moved within [`MIGRATION_COOLDOWN_TICKS`].
fn maybe_balance(cpu: usize) {
    if cpu != 0 || smp::online_aps() == 0 {
        return;
    }
    let phase = BALANCE_TICK.load(Ordering::Relaxed).wrapping_add(1);
    BALANCE_TICK.store(phase, Ordering::Relaxed);
    if phase % BALANCE_INTERVAL_TICKS != 0 {
        return;
    }
    if balance_once(phase) > 0 {
        BALANCE_PASSES.fetch_add(1, Ordering::Relaxed);
    }
}

fn balance_once(now: u32) -> usize {
    let mut cpus = [0usize; smp::MAX_CPUS];
    let mut count = 0usize;
    for index in 0..smp::MAX_CPUS {
        let state = smp::state_of(index);
        if state != smp::STATE_BSP && state != smp::STATE_ONLINE {
            continue;
        }
        if !smp::cpu_state(index).sched_ready.load(Ordering::Acquire) {
            continue;
        }
        cpus[count] = index;
        count += 1;
    }
    if count < 2 {
        return 0;
    }
    let mut busiest = 0usize;
    let mut idlest = 0usize;
    let mut maximum = 0usize;
    let mut minimum = usize::MAX;
    for slot in 0..count {
        // Lock-free mirror: the pass only takes queue locks when it really
        // moves a thread, so an idle tick pays four atomic loads at most.
        let length = queue_len(cpus[slot]);
        if length > maximum {
            maximum = length;
            busiest = cpus[slot];
        }
        if length < minimum {
            minimum = length;
            idlest = cpus[slot];
        }
    }
    if busiest == idlest || maximum.saturating_sub(minimum) < BALANCE_MIN_DELTA {
        return 0;
    }
    let mut moved = 0usize;
    for _ in 0..BALANCE_MAX_MOVES {
        let Some(thread) = queue_pop_migratable(busiest, now) else {
            break;
        };
        // One queue lock at a time: a lock chain between two run queues would
        // be a lock-order hazard on the timer path.
        if queue_push(idlest, thread) {
            // SAFETY: the entry points at a live thread that is queued here and
            // not running anywhere (`may_migrate` rejected `on_cpu` threads).
            unsafe {
                (*thread).last_move.store(now, Ordering::Release);
                // The new queue is the wake target and the steal source until
                // the switch path runs the thread on this CPU.
                (*thread).cpu.store(idlest, Ordering::Release);
            }
            moved += 1;
            BALANCE_MOVES.fetch_add(1, Ordering::Relaxed);
            let _ = smp::request_reschedule(idlest);
        } else {
            // Target queue full: put the thread back where it came from.
            queue_push(busiest, thread);
            break;
        }
    }
    moved
}

fn pop_best(cpu: usize) -> Option<*mut Thread> {
    if cpu >= smp::MAX_CPUS {
        return None;
    }
    let local_priority = QUEUES[cpu].lock().best_priority(true);
    if smp::online_aps() == 0 {
        return queue_pop_best(cpu);
    }
    // Peek priorities first, then pop only the winning queue. This keeps local
    // work preferred, while a strictly higher-priority remote thread can be
    // stolen instead of running the lower-priority current/local candidate.
    let mut best_priority = local_priority.unwrap_or(u8::MAX);
    let mut victim = usize::MAX;
    for offset in 1..smp::MAX_CPUS {
        let candidate = (cpu + offset) % smp::MAX_CPUS;
        let state = smp::state_of(candidate);
        if state != smp::STATE_BSP && state != smp::STATE_ONLINE {
            continue;
        }
        STEAL_ATTEMPTS[cpu].fetch_add(1, Ordering::Relaxed);
        if let Some(priority) = QUEUES[candidate].lock().best_priority(false) {
            if priority < best_priority {
                best_priority = priority;
                victim = candidate;
            }
        }
    }
    if victim != usize::MAX {
        if let Some(thread) = queue_pop_stealable(victim) {
            STEALS[cpu].fetch_add(1, Ordering::Relaxed);
            STOLEN[victim].fetch_add(1, Ordering::Relaxed);
            return Some(thread);
        }
    }
    if let Some(thread) = queue_pop_best(cpu) {
        return Some(thread);
    }
    // The local queue changed between the priority peek and pop. Fall back to
    // one bounded steal pass without introducing a lock chain.
    for offset in 1..smp::MAX_CPUS {
        let candidate = (cpu + offset) % smp::MAX_CPUS;
        let state = smp::state_of(candidate);
        if state != smp::STATE_BSP && state != smp::STATE_ONLINE {
            continue;
        }
        if let Some(thread) = queue_pop_stealable(candidate) {
            STEALS[cpu].fetch_add(1, Ordering::Relaxed);
            STOLEN[candidate].fetch_add(1, Ordering::Relaxed);
            return Some(thread);
        }
    }
    None
}

fn switch_to(cpu: usize, next: *mut Thread) -> *mut Context {
    let pcpu = smp::current();
    let previous = pcpu.current.load(Ordering::Acquire) as *mut Thread;
    if !previous.is_null() && unsafe { (*previous).user } {
        note_user_active(cpu, false);
    }
    if !previous.is_null() {
        // Do not clear `previous.on_cpu` here: this function still runs on the
        // old stack until `angel_jump_context` switches RSP. The next timer
        // tick on this CPU retires it, after the stack switch is complete.
        RETIRED[cpu].store(previous as u64, Ordering::Release);
    }
    pcpu.current.store(next as u64, Ordering::Release);
    // SAFETY: run-queue pointers are live `Thread` allocations. A thread is
    // removed from the queue before it can exit, so this pointer is valid.
    unsafe {
        // A stolen or balanced thread continues here. Record where it actually
        // ran: the migration test reads these fields, and `cpu` is the queue
        // and wake target from now on. For a ring-3 thread the address space,
        // RSP0 and SYSCALL stack are reprogrammed below, so the thread keeps
        // its memory and its kernel stack across the move.
        let previous_cpu = (*next).run_cpu.swap(cpu as u32, Ordering::AcqRel);
        if previous_cpu != NO_CPU && previous_cpu as usize != cpu {
            (*next).migrations.fetch_add(1, Ordering::Relaxed);
            MIGRATED.fetch_add(1, Ordering::Relaxed);
        }
        (*next)
            .cpu_mask
            .fetch_or(1u64 << (cpu.min(63) as u32), Ordering::Relaxed);
        (*next).cpu.store(cpu, Ordering::Release);
        (*next).on_cpu.store(true, Ordering::Release);
        (*next).state.store(STATE_RUNNING, Ordering::Release);
        (*next).quantum.store(QUANTUM_TICKS, Ordering::Relaxed);
        if (*next).user {
            note_user_active(cpu, true);
            arch::set_rsp0((*next).kernel_stack);
            smp::set_syscall_rsp((*next).kernel_stack);
            if (*next).address_space != 0 {
                paging::switch_user_root((*next).address_space);
            }
        } else {
            // Ring-0 interrupts do not use RSP0. Leave this CPU's TSS.RSP0
            // untouched when switching to a kernel thread; another CPU may
            // still be running its own user thread.
            smp::set_syscall_rsp(0);
            paging::switch_kernel_root();
        }
    }
    pcpu.switches.fetch_add(1, Ordering::Relaxed);
    let _ = cpu;
    unsafe { (*next).rsp.load(Ordering::Acquire) as *mut Context }
}

/// Timer gate entry. Called with interrupts disabled from the assembly stub.
/// Saves the interrupted thread's frame, chooses a runnable thread for this
/// CPU, and returns the frame pointer the stub must restore.
#[no_mangle]
pub extern "C" fn angel_sched_tick(frame: *mut Context) -> *mut Context {
    apic::eoi();
    sched_tick(frame)
}

/// PIT fallback entry. The legacy PIC needs its own EOI; scheduling and tick
/// accounting are identical to the LAPIC gate.
#[no_mangle]
pub extern "C" fn angel_pit_sched_tick(frame: *mut Context) -> *mut Context {
    unsafe {
        crate::serial::outb(0x20, 0x20); // PIC1 EOI for IRQ0
    }
    // The PIT is active during early boot, before the BSP PerCpu/scheduler is
    // ready. In that window there is no current thread to save; ack and return
    // the interrupted frame unchanged.
    if !SCHED_GATE.load(Ordering::Acquire) {
        return frame;
    }
    sched_tick(frame)
}

fn sched_tick(frame: *mut Context) -> *mut Context {
    // Timing probe for the scheduling latency report: this covers the whole
    // gate (EOI, wake scan, selection, switch preparation) but not the thread
    // that runs after it. It is a few atomic adds per tick.
    let start = unsafe { core::arch::x86_64::_rdtsc() };
    let next = sched_tick_inner(frame);
    note_latency(start);
    next
}

fn sched_tick_inner(frame: *mut Context) -> *mut Context {
    let cpu = smp::current_index();
    let retired = RETIRED[cpu].swap(0, Ordering::AcqRel);
    if retired != 0 {
        // SAFETY: the pointer was current on this CPU before the preceding
        // context switch. A full timer tick has since elapsed on the new stack,
        // so the old stack can no longer be executing. The allocation is kept
        // alive by the run queue or by the blocked/exiting path.
        unsafe { (*(retired as *mut Thread)).on_cpu.store(false, Ordering::Release) };
    }
    if cpu == 0 {
        // Global tick accounting is the BSP's clock; AP ticks are local.
        interrupts::TICKS.fetch_add(1, Ordering::Relaxed);
    }
    let pcpu = smp::current();
    if !pcpu.sched_ready.load(Ordering::Acquire) {
        return frame;
    }
    let current = pcpu.current.load(Ordering::Acquire) as *mut Thread;
    if current.is_null() {
        return frame;
    }
    let idle = pcpu.idle.load(Ordering::Acquire) as *mut Thread;
    // SAFETY: `current` points at the thread currently executing on this CPU.
    unsafe {
        (*current).rsp.store(frame as u64, Ordering::Release);
    }

    wake_sleepers();

    // Proactive load balancing. BSP only, so two CPUs never balance at once.
    maybe_balance(cpu);

    // A blocked thread is not runnable; never put it back on the run queue.
    if unsafe { (*current).state.load(Ordering::Acquire) } == STATE_BLOCKED {
        if let Some(next) = pop_best(cpu) {
            return switch_to(cpu, next);
        }
        if current != idle {
            return switch_to(cpu, idle);
        }
        return frame;
    }

    if smp::take_resched() {
        // A reschedule IPI makes the next tick a preemption point even when the
        // interrupted thread still has quantum left.
        unsafe { (*current).quantum.store(0, Ordering::Relaxed) };
    }

    if current == idle {
        let Some(next) = pop_best(cpu) else {
            return frame;
        };
        if next == current {
            return frame;
        }
        return switch_to(cpu, next);
    }

    // SAFETY: current is the running thread, not a freed pointer.
    let quantum = unsafe { (*current).quantum.load(Ordering::Relaxed) };
    if quantum > 0 {
        unsafe { (*current).quantum.store(quantum - 1, Ordering::Relaxed) };
        return frame;
    }

    unsafe {
        (*current).state.store(STATE_READY, Ordering::Release);
    }
    if !enqueue(cpu, current) {
        // Queue full: keep running rather than losing the thread.
        unsafe {
            (*current).state.store(STATE_RUNNING, Ordering::Release);
            (*current).quantum.store(QUANTUM_TICKS, Ordering::Relaxed);
        }
        return frame;
    }
    let next = pop_best(cpu).unwrap_or(idle);
    if next == current {
        unsafe {
            (*current).state.store(STATE_RUNNING, Ordering::Release);
            (*current).quantum.store(QUANTUM_TICKS, Ordering::Relaxed);
        }
        return frame;
    }
    switch_to(cpu, next)
}

fn reap_zombies() {
    loop {
        let pointer = {
            let mut zombies = ZOMBIES.lock();
            zombies.pop()
        };
        let Some(pointer) = pointer else {
            return;
        };
        // SAFETY: a thread is put on this list only after it has switched away
        // from its own stack; it is no longer current or queued.
        unsafe {
            let thread = Box::from_raw(pointer as *mut Thread);
            if thread.user && thread.address_space != 0 {
                crate::paging::destroy_user_root(thread.address_space);
            }
            drop(thread);
        }
        REAPED.fetch_add(1, Ordering::Relaxed);
    }
}

extern "C" fn idle_entry(_argument: u64) -> ! {
    loop {
        reap_zombies();
        let cpu = smp::current_index();
        // A wake IPI wakes hlt, but the interrupted idle context must be able
        // to pick the runnable thread immediately rather than waiting for the
        // next periodic timer tick.
        if let Some(next) = pop_best(cpu) {
            let context = switch_to(cpu, next);
            unsafe { angel_jump_context(context) }
        }
        interrupts::idle();
    }
}

extern "C" fn shell_entry(_argument: u64) -> ! {
    crate::shell::run()
}

extern "C" fn ap_worker_entry(argument: u64) -> ! {
    let index = argument as usize;
    loop {
        crate::smp::ap_step(index);
        core::hint::spin_loop();
    }
}

extern "C" fn test_worker_entry(argument: u64) -> ! {
    let cpu = argument as usize;
    TEST_STARTED.fetch_add(1, Ordering::SeqCst);
    while !TEST_STOP.load(Ordering::Relaxed) {
        if cpu < smp::MAX_CPUS {
            TEST_COUNTERS[cpu].fetch_add(1, Ordering::Relaxed);
        }
    }
    TEST_DONE.fetch_add(1, Ordering::Relaxed);
    exit()
}

extern "C" fn bench_worker_entry(argument: u64) -> ! {
    let cpu = argument as usize;
    BENCH_STARTED.fetch_add(1, Ordering::SeqCst);
    while !BENCH_STOP.load(Ordering::Relaxed) {
        if cpu < smp::MAX_CPUS {
            BENCH_COUNTS[cpu].fetch_add(1, Ordering::Relaxed);
        }
    }
    BENCH_DONE.fetch_add(1, Ordering::SeqCst);
    exit()
}

extern "C" fn steal_worker_entry(origin: u64) -> ! {
    let origin = origin as usize;
    STEAL_STARTED.fetch_add(1, Ordering::SeqCst);
    let mut counted = false;
    while !STEAL_STOP.load(Ordering::Relaxed) {
        if !counted && smp::current_index() != origin {
            counted = true;
            STEAL_STOLEN.fetch_add(1, Ordering::SeqCst);
        }
        core::hint::spin_loop();
    }
    STEAL_DONE.fetch_add(1, Ordering::SeqCst);
    exit()
}

// ---- scheduling latency probe -------------------------------------------------

/// Log2 cycle histogram of the scheduler gate, one sample per timer tick.
const LAT_BUCKETS: usize = 24;
static LAT_COUNT: AtomicU64 = AtomicU64::new(0);
static LAT_SUM: AtomicU64 = AtomicU64::new(0);
static LAT_MAX: AtomicU64 = AtomicU64::new(0);
static LAT_HIST: [AtomicU64; LAT_BUCKETS] = [const { AtomicU64::new(0) }; LAT_BUCKETS];

fn note_latency(start: u64) {
    let cycles = unsafe { core::arch::x86_64::_rdtsc() }.saturating_sub(start);
    LAT_COUNT.fetch_add(1, Ordering::Relaxed);
    LAT_SUM.fetch_add(cycles, Ordering::Relaxed);
    LAT_MAX.fetch_max(cycles, Ordering::Relaxed);
    // Bucket b covers [2^(b-1), 2^b) cycles. A log2 histogram keeps the timer
    // path to a single atomic increment.
    let bucket = (64 - cycles.max(1).leading_zeros() as usize).min(LAT_BUCKETS - 1);
    LAT_HIST[bucket].fetch_add(1, Ordering::Relaxed);
}

pub struct LatencyReport {
    pub samples: u64,
    pub mean_cycles: u64,
    pub p50_cycles: u64,
    pub p99_cycles: u64,
    pub max_cycles: u64,
    pub tsc_hz: u64,
}

/// Percentiles are histogram bucket lower bounds; the mean and the maximum are
/// exact cycle counts. Both are hardware TSC cycles on the measured machine.
pub fn latency_report() -> LatencyReport {
    let samples = LAT_COUNT.load(Ordering::Acquire);
    let sum = LAT_SUM.load(Ordering::Acquire);
    let max = LAT_MAX.load(Ordering::Acquire);
    let mut p50 = 0u64;
    let mut p99 = 0u64;
    if samples > 0 {
        let half = (samples / 2).max(1);
        let almost = (samples.saturating_mul(99) / 100).max(1);
        let mut running = 0u64;
        for bucket in 0..LAT_BUCKETS {
            running = running.saturating_add(LAT_HIST[bucket].load(Ordering::Acquire));
            let low = 1u64 << (bucket.saturating_sub(1) as u32);
            if p50 == 0 && running >= half {
                p50 = low;
            }
            if p99 == 0 && running >= almost {
                p99 = low;
            }
        }
        if p50 == 0 {
            p50 = max;
        }
        if p99 == 0 {
            p99 = max;
        }
    }
    LatencyReport {
        samples,
        mean_cycles: if samples == 0 { 0 } else { sum / samples },
        p50_cycles: p50,
        p99_cycles: p99,
        max_cycles: max,
        tsc_hz: cpu::info().tsc_hz.max(1),
    }
}

fn cycles_to_us(cycles: u64, hz: u64) -> u64 {
    cycles.saturating_mul(1_000_000) / hz.max(1)
}

/// Print the scheduler-gate latency. Called by `sched bench` so the value is
/// measured in the same run as the context-switch throughput.
pub fn print_latency() {
    let report = latency_report();
    if report.samples == 0 {
        crate::kprintln!("[sched] latency  no samples yet");
        return;
    }
    let hz = report.tsc_hz;
    crate::kprintln!(
        "[sched] latency  {} ticks | mean {} cycles ({} us) | p50 <= {} us | p99 <= {} us | max {} us | TSC {} MHz",
        report.samples,
        report.mean_cycles,
        cycles_to_us(report.mean_cycles, hz),
        cycles_to_us(report.p50_cycles, hz),
        cycles_to_us(report.p99_cycles, hz),
        cycles_to_us(report.max_cycles, hz),
        hz / 1_000_000
    );
}

// ---- periodic balance stress probe --------------------------------------------

const BAL_MAX_WORKERS: usize = 16;
static BAL_STOP: AtomicBool = AtomicBool::new(false);
static BAL_STARTED: AtomicU64 = AtomicU64::new(0);
static BAL_DONE: AtomicU64 = AtomicU64::new(0);
static BAL_MOVED: AtomicU64 = AtomicU64::new(0);
static BAL_WORK: [AtomicU64; smp::MAX_CPUS] = [const { AtomicU64::new(0) }; smp::MAX_CPUS];
static BAL_HOG: [AtomicU64; smp::MAX_CPUS] = [const { AtomicU64::new(0) }; smp::MAX_CPUS];
static BAL_THREADS: [AtomicU64; BAL_MAX_WORKERS] =
    [const { AtomicU64::new(0) }; BAL_MAX_WORKERS];

/// A pinned CPU hog. It keeps its CPU busy so that an idle CPU cannot simply
/// steal the backlog away: this is the situation the periodic balancer exists
/// for. Created through `Thread::new`, so it is not migratable.
extern "C" fn balance_hog_entry(argument: u64) -> ! {
    let cpu = argument as usize;
    BAL_STARTED.fetch_add(1, Ordering::SeqCst);
    while !BAL_STOP.load(Ordering::Relaxed) {
        if cpu < smp::MAX_CPUS {
            BAL_HOG[cpu].fetch_add(1, Ordering::Relaxed);
        }
        core::hint::spin_loop();
    }
    BAL_DONE.fetch_add(1, Ordering::SeqCst);
    exit()
}

extern "C" fn balance_worker_entry(argument: u64) -> ! {
    let slot = argument as usize;
    BAL_STARTED.fetch_add(1, Ordering::SeqCst);
    let mut seen = smp::current_index();
    let mut iterations = 0u64;
    while !BAL_STOP.load(Ordering::Relaxed) {
        let cpu = smp::current_index();
        if cpu != seen {
            seen = cpu;
            BAL_MOVED.fetch_add(1, Ordering::Relaxed);
        }
        if cpu < smp::MAX_CPUS {
            BAL_WORK[cpu].fetch_add(1, Ordering::Relaxed);
        }
        iterations = iterations.wrapping_add(1);
        if iterations & 0x3FF == 0 {
            core::hint::spin_loop();
        }
    }
    if slot < BAL_MAX_WORKERS {
        BAL_THREADS[slot].store(iterations, Ordering::Relaxed);
    }
    BAL_DONE.fetch_add(1, Ordering::SeqCst);
    exit()
}

pub struct BalanceReport {
    pub cpus: usize,
    pub threads: usize,
    pub hogs: usize,
    pub spawned: usize,
    pub done: u64,
    pub moves: u64,
    pub moved: u64,
    pub minimum: u64,
    pub starved: usize,
}

/// Spawn several unpinned pool threads per online CPU and let the periodic
/// balancer work for a bounded window. The assertion is about observable
/// execution, not bookkeeping: every thread must finish, every CPU must have
/// run work, no CPU may be starved, and the balancer must have moved threads.
pub fn balance_probe() -> BalanceReport {
    let mut cpus = [0usize; smp::MAX_CPUS];
    let mut count = 0usize;
    for index in 0..smp::MAX_CPUS {
        let state = smp::state_of(index);
        if state != smp::STATE_BSP && state != smp::STATE_ONLINE {
            continue;
        }
        if !smp::cpu_state(index).sched_ready.load(Ordering::Acquire) {
            continue;
        }
        cpus[count] = index;
        count += 1;
    }
    let threads = (count * 4).min(BAL_MAX_WORKERS);
    BAL_STOP.store(false, Ordering::SeqCst);
    BAL_STARTED.store(0, Ordering::SeqCst);
    BAL_DONE.store(0, Ordering::SeqCst);
    BAL_MOVED.store(0, Ordering::SeqCst);
    for index in 0..smp::MAX_CPUS {
        BAL_WORK[index].store(0, Ordering::SeqCst);
        BAL_HOG[index].store(0, Ordering::SeqCst);
    }
    for index in 0..BAL_MAX_WORKERS {
        BAL_THREADS[index].store(0, Ordering::SeqCst);
    }
    let moves_before = BALANCE_MOVES.load(Ordering::Acquire);
    fence(Ordering::SeqCst);

    let mut spawned = 0usize;
    let mut hogs = 0usize;
    if count > 1 {
        // One pinned hog per CPU: every CPU is busy, so stealing has nothing
        // to do and only the periodic balancer can spread the backlog.
        for slot in 0..count {
            if spawn_affine(cpus[slot], 1, balance_hog_entry, cpus[slot] as u64).is_some() {
                hogs += 1;
            }
        }
        // All migratable workers start on one CPU: a deliberate imbalance.
        for slot in 0..threads {
            if spawn(cpus[0], 1, balance_worker_entry, slot as u64).is_some() {
                spawned += 1;
            }
        }
    }

    let total = spawned + hogs;
    let hz = cpu::info().tsc_hz.max(1);
    let start_deadline = unsafe { core::arch::x86_64::_rdtsc() } + hz;
    while BAL_STARTED.load(Ordering::SeqCst) < total as u64
        && unsafe { core::arch::x86_64::_rdtsc() } < start_deadline
    {
        core::hint::spin_loop();
    }
    // Bounded window. Interrupts stay enabled, so the BSP timer runs the
    // balancer while this loop spins.
    delay_us(600_000);
    BAL_STOP.store(true, Ordering::SeqCst);
    let deadline = unsafe { core::arch::x86_64::_rdtsc() } + hz;
    while BAL_DONE.load(Ordering::SeqCst) < total as u64
        && unsafe { core::arch::x86_64::_rdtsc() } < deadline
    {
        core::hint::spin_loop();
    }

    let mut minimum = u64::MAX;
    let mut starved = 0usize;
    for slot in 0..count {
        let work = BAL_WORK[cpus[slot]].load(Ordering::SeqCst);
        if work < minimum {
            minimum = work;
        }
        if work == 0 {
            starved += 1;
        }
    }
    BalanceReport {
        cpus: count,
        threads,
        hogs,
        spawned,
        done: BAL_DONE.load(Ordering::SeqCst),
        moves: BALANCE_MOVES.load(Ordering::Relaxed).saturating_sub(moves_before),
        moved: BAL_MOVED.load(Ordering::SeqCst),
        minimum: if minimum == u64::MAX { 0 } else { minimum },
        starved,
    }
}

pub fn balance_passed(report: &BalanceReport) -> bool {
    report.cpus > 1
        && report.spawned > 0
        && report.done == (report.spawned + report.hogs) as u64
        && report.moves > 0
        && report.moved > 0
        && report.starved == 0
        && report.minimum > 0
}

/// Print the balance result. Kept in this module because the shell command
/// table is owned by another slice; `sched steal` runs the probe and prints it.
pub fn print_balance(report: &BalanceReport) {
    crate::kprintln!(
        "[sched] balance  {} CPUs, {} threads + {} pinned hogs, {}/{} done, {} balance moves, {} thread moves, min {} iterations/CPU, starved {}: {}",
        report.cpus,
        report.threads,
        report.hogs,
        report.done,
        report.spawned + report.hogs,
        report.moves,
        report.moved,
        report.minimum,
        report.starved,
        if balance_passed(report) { "PASS" } else { "FAIL" }
    );
}

extern "C" fn user_thread_placeholder(_argument: u64) -> ! {
    // A user thread starts directly through its IRETQ frame; this function is
    // never called. Keeping a valid fn pointer makes the Thread layout uniform.
    interrupts::halt()
}

extern "C" fn thread_bootstrap() -> ! {
    let thread = current_ptr();
    if thread.is_null() {
        interrupts::halt();
    }
    // SAFETY: the initial frame points at a live Thread.
    let (entry, argument) = unsafe { ((*thread).entry, (*thread).arg) };
    entry(argument)
}

/// Terminate the current thread and switch to this CPU's idle context.
pub fn exit() -> ! {
    exit_code(0)
}

/// Give up the CPU at the next timer opportunity. Called from the yield
/// syscall or a kernel thread that cooperatively wants to reschedule.
pub fn yield_now() {
    let current = current_ptr();
    if !current.is_null() {
        unsafe { (*current).quantum.store(0, Ordering::Relaxed) };
    }
    interrupts::idle();
}

pub fn exit_code(code: i32) -> ! {
    let current = current_ptr();
    if !current.is_null() {
        unsafe {
            (*current).exit_code.store(code, Ordering::Release);
        }
        if unsafe { (*current).user } {
            note_user_active(smp::current_index(), false);
            crate::process::mark_exit(unsafe { (*current).process }, code);
        }
    }
    interrupts::disable();
    let pcpu = smp::current();
    let current = pcpu.current.load(Ordering::Acquire) as *mut Thread;
    let idle = pcpu.idle.load(Ordering::Acquire) as *mut Thread;
    if current.is_null() || idle.is_null() || current == idle {
        interrupts::halt();
    }
    unsafe {
        (*current).state.store(STATE_DEAD, Ordering::Release);
    }
    // A queued entry may still exist (a wake can enqueue a thread that its own
    // CPU has not switched away from yet). Drop it before the thread becomes a
    // zombie: a stale run-queue pointer would survive the stack being freed.
    dequeue_everywhere(current);
    {
        let mut zombies = ZOMBIES.lock();
        let _ = zombies.push(current as u64);
    }
    pcpu.current.store(idle as u64, Ordering::Release);
    // The exiting user address space may be reclaimed by the idle thread. Leave
    // it before switching so CR3 never points at freed page tables.
    paging::switch_kernel_root();
    unsafe {
        (*idle).on_cpu.store(true, Ordering::Release);
        (*idle).state.store(STATE_RUNNING, Ordering::Release);
        (*idle).quantum.store(QUANTUM_TICKS, Ordering::Relaxed);
    }
    // Do not reuse a stale idle context. The idle kernel stack grows down from
    // the top and can overwrite its original bootstrap frame; rebuild a clean
    // frame before every direct switch to idle.
    let context = reset_idle_context(idle);
    unsafe { angel_jump_context(context) }
}

pub fn current_thread() -> *mut Thread {
    current_ptr()
}

/// Create and enqueue a ring-3 thread. `address_space` must be a live PML4
/// returned by `paging::create_user_root`; ownership transfers to the thread.
pub fn spawn_user(
    cpu: usize,
    priority: u8,
    entry: u64,
    user_rsp: u64,
    address_space: u64,
    process: usize,
    name: &'static str,
) -> Option<u64> {
    spawn_user_affinity(
        cpu,
        priority,
        entry,
        user_rsp,
        address_space,
        process,
        name,
        false,
    )
}

/// Spawn a ring-3 thread with an explicit affinity decision. A pinned thread
/// stays on `cpu`; an unpinned one may later be stolen by an idle CPU.
pub fn spawn_user_affinity(
    cpu: usize,
    priority: u8,
    entry: u64,
    user_rsp: u64,
    address_space: u64,
    process: usize,
    name: &'static str,
    pinned: bool,
) -> Option<u64> {
    let cpu = if cpu < smp::MAX_CPUS { cpu } else { 0 };
    if entry == 0 || address_space == 0 {
        return None;
    }
    let thread = Thread::new_user(
        cpu,
        priority.min(3),
        entry,
        user_rsp,
        address_space,
        process,
        name,
        pinned,
    );
    let id = unsafe { (*thread).id };
    if enqueue(cpu, thread) {
        Some(id)
    } else {
        // SAFETY: the thread was never published.
        unsafe {
            crate::paging::destroy_user_root(address_space);
            drop(Box::from_raw(thread));
        }
        None
    }
}

/// Create a thread that must stay on its CPU. Used by the balance probe for the
/// per-CPU hogs: `Thread::new` leaves `migratable` false, exactly like the AP
/// workers and the shell.
fn spawn_affine(
    cpu: usize,
    priority: u8,
    entry: extern "C" fn(u64) -> !,
    argument: u64,
) -> Option<u64> {
    let cpu = if cpu < smp::MAX_CPUS { cpu } else { 0 };
    let thread = Thread::new(cpu, priority.min(3), entry, argument, "pinned");
    let id = unsafe { (*thread).id };
    if enqueue(cpu, thread) {
        Some(id)
    } else {
        // SAFETY: the thread was never published.
        unsafe { drop(Box::from_raw(thread)) }
        None
    }
}

pub fn spawn(cpu: usize, priority: u8, entry: extern "C" fn(u64) -> !, argument: u64) -> Option<u64> {
    let cpu = if cpu < smp::MAX_CPUS { cpu } else { 0 };
    let thread = Thread::new(cpu, priority.min(3), entry, argument, "thread");
    // Kernel pool threads are the migration-safe class: they have no private
    // per-CPU hardware state. The shell and the per-CPU workers are created
    // through `Thread::new` and keep their affinity.
    unsafe { (*thread).migratable = true };
    let id = unsafe { (*thread).id };
    if enqueue(cpu, thread) {
        Some(id)
    } else {
        // SAFETY: the thread was never published.
        unsafe { drop(Box::from_raw(thread)) }
        None
    }
}

fn reset_idle_context(idle: *mut Thread) -> *mut Context {
    unsafe {
        let top = (*idle).kernel_stack;
        let sp = top - (CONTEXT_QWORDS as u64 * 8);
        let frame = sp as *mut u64;
        for slot in 0..CONTEXT_QWORDS {
            frame.add(slot).write(0);
        }
        frame.add(15).write(thread_bootstrap as *const () as usize as u64);
        frame.add(16).write(arch::KERNEL_CODE as u64);
        frame.add(17).write(0x202);
        frame.add(18).write(top);
        frame.add(19).write(arch::KERNEL_DATA as u64);
        (*idle).rsp.store(sp, Ordering::Release);
        sp as *mut Context
    }
}

fn new_idle(cpu: usize) -> *mut Thread {
    Thread::new(cpu, 3, idle_entry, 0, "idle")
}

fn delay_us(us: u64) {
    let hz = cpu::info().tsc_hz.max(1_000_000);
    let start = unsafe { core::arch::x86_64::_rdtsc() };
    let cycles = hz / 1_000_000 * us;
    while unsafe { core::arch::x86_64::_rdtsc() }.saturating_sub(start) < cycles {
        core::hint::spin_loop();
    }
}

/// Start the BSP scheduler. The boot context is intentionally abandoned; the
/// shell continues as a real kernel thread with its own stack.
pub fn start_shell() -> ! {
    let cpu = smp::current_index();
    let pcpu = smp::current();
    let idle = new_idle(cpu);
    let shell = Thread::new(cpu, 1, shell_entry, 0, "shell");
    let idle_ptr = idle;
    let shell_ptr = shell;
    interrupts::disable();
    pcpu.idle.store(idle_ptr as u64, Ordering::Release);
    pcpu.current.store(shell_ptr as u64, Ordering::Release);
    unsafe {
        (*idle_ptr).state.store(STATE_READY, Ordering::Release);
        (*shell_ptr).on_cpu.store(true, Ordering::Release);
        (*shell_ptr).state.store(STATE_RUNNING, Ordering::Release);
        (*shell_ptr).quantum.store(QUANTUM_TICKS, Ordering::Relaxed);
    }
    pcpu.sched_ready.store(true, Ordering::Release);
    SCHED_GATE.store(true, Ordering::Release);
    interrupts::install_pit_scheduler();
    interrupts::install_lapic_scheduler();
    unsafe {
        angel_jump_context((*shell_ptr).rsp.load(Ordering::Acquire) as *mut Context)
    }
}

/// Start scheduling on an AP. Called by `angel_ap_entry` after the AP has
/// installed its own GS base and enabled its LAPIC.
pub fn ap_main(index: usize) -> ! {
    interrupts::disable();
    let pcpu = smp::current();
    let idle_ptr = new_idle(index);
    let worker_ptr = Thread::new(index, 2, ap_worker_entry, index as u64, "ap-worker");
    pcpu.syscall_rsp.store(0, Ordering::Release);
    pcpu.idle.store(idle_ptr as u64, Ordering::Release);
    pcpu.current.store(idle_ptr as u64, Ordering::Release);
    // Queue the background worker before interrupts are enabled. It is not
    // stealable; it provides the AP's work while the scheduler migrates pool
    // threads at preemption points.
    let _ = enqueue(index, worker_ptr);
    unsafe {
        (*idle_ptr).on_cpu.store(true, Ordering::Release);
        (*idle_ptr).state.store(STATE_RUNNING, Ordering::Release);
        (*idle_ptr).quantum.store(QUANTUM_TICKS, Ordering::Relaxed);
    }
    pcpu.sched_ready.store(true, Ordering::Release);

    // Reuse the shared IDT. The AP installed its own GDT/TSS/IST in
    // `angel_ap_entry`; ring-3 entry on this CPU now uses this CPU's RSP0.
    interrupts::load_idt();
    // The AP must use the scheduler gate too; otherwise its timer would only
    // account ticks and the queued worker would never run.
    interrupts::install_lapic_scheduler();
    crate::syscall::install();
    let _ = apic::set_timer_hz(interrupts::tick_hz());
    unsafe {
        angel_jump_context((*idle_ptr).rsp.load(Ordering::Acquire) as *mut Context)
    }
}

pub struct Info {
    pub cpu: usize,
    pub current_id: u64,
    pub switches: u64,
    pub reaped: u64,
    pub online: usize,
    pub steal_attempts: u64,
    pub steals: u64,
}

pub fn info() -> Info {
    let pcpu = smp::current();
    let current = pcpu.current.load(Ordering::Acquire) as *const Thread;
    Info {
        cpu: smp::current_index(),
        current_id: if current.is_null() {
            0
        } else {
            unsafe { (*current).id }
        },
        switches: pcpu.switches.load(Ordering::Relaxed),
        reaped: REAPED.load(Ordering::Relaxed),
        online: smp::online_aps(),
        steal_attempts: STEAL_ATTEMPTS[smp::current_index()].load(Ordering::Relaxed),
        steals: STEALS[smp::current_index()].load(Ordering::Relaxed),
    }
}

pub struct StealStats {
    pub attempts: u64,
    pub steals: u64,
    pub stolen: u64,
    pub queues: [usize; smp::MAX_CPUS],
}

pub fn steal_stats() -> StealStats {
    let mut attempts = 0u64;
    let mut steals = 0u64;
    let mut stolen = 0u64;
    let mut queues = [0usize; smp::MAX_CPUS];
    for index in 0..smp::MAX_CPUS {
        attempts = attempts.saturating_add(STEAL_ATTEMPTS[index].load(Ordering::Relaxed));
        steals = steals.saturating_add(STEALS[index].load(Ordering::Relaxed));
        stolen = stolen.saturating_add(STOLEN[index].load(Ordering::Relaxed));
        queues[index] = QUEUES[index].lock().len();
    }
    StealStats {
        attempts,
        steals,
        stolen,
        queues,
    }
}

pub struct TestReport {
    pub cpus: usize,
    pub spawned: usize,
    pub done: u64,
    pub switches: u64,
    pub minimum: u64,
}

pub fn self_test() -> TestReport {
    let mut cpus = [0usize; smp::MAX_CPUS];
    let mut cpu_count = 0usize;
    for index in 0..smp::MAX_CPUS {
        let state = smp::state_of(index);
        if state == smp::STATE_BSP || state == smp::STATE_ONLINE {
            cpus[cpu_count] = index;
            cpu_count += 1;
        }
    }

    TEST_STOP.store(false, Ordering::SeqCst);
    TEST_DONE.store(0, Ordering::SeqCst);
    TEST_STARTED.store(0, Ordering::SeqCst);
    for index in 0..smp::MAX_CPUS {
        TEST_COUNTERS[index].store(0, Ordering::SeqCst);
    }
    fence(Ordering::SeqCst);

    let mut spawned = 0usize;
    for slot in 0..cpu_count {
        if spawn(cpus[slot], 1, test_worker_entry, cpus[slot] as u64).is_some() {
            spawned += 1;
        }
    }

    // Do not stop before every worker has actually been scheduled once;
    // otherwise a slow AP would report a zero count for timing reasons.
    let start_deadline = unsafe { core::arch::x86_64::_rdtsc() } + cpu::info().tsc_hz.max(1);
    while TEST_STARTED.load(Ordering::SeqCst) < spawned as u64
        && unsafe { core::arch::x86_64::_rdtsc() } < start_deadline
    {
        core::hint::spin_loop();
    }
    delay_us(300_000);
    TEST_STOP.store(true, Ordering::SeqCst);
    let deadline = unsafe { core::arch::x86_64::_rdtsc() } + cpu::info().tsc_hz.max(1);
    while TEST_DONE.load(Ordering::SeqCst) < spawned as u64
        && unsafe { core::arch::x86_64::_rdtsc() } < deadline
    {
        core::hint::spin_loop();
    }

    let mut switches = 0u64;
    let mut minimum = u64::MAX;
    for slot in 0..cpu_count {
        switches = switches.saturating_add(smp::cpu_state(cpus[slot]).switches.load(Ordering::Relaxed));
        let count = TEST_COUNTERS[cpus[slot]].load(Ordering::SeqCst);
        if count < minimum {
            minimum = count;
        }
    }
    TestReport {
        cpus: cpu_count,
        spawned,
        done: TEST_DONE.load(Ordering::SeqCst),
        switches,
        minimum: if minimum == u64::MAX { 0 } else { minimum },
    }
}

pub struct StealReport {
    pub cpus: usize,
    pub spawned: usize,
    pub done: u64,
    pub stolen: u64,
    pub attempts: u64,
}

/// Spawn a batch of unpinned kernel threads on this CPU, then let other CPUs
/// steal them. The assertion is intentionally about actual CPUs, not queue
/// bookkeeping: a worker must execute on a CPU different from its origin.
pub fn steal_test() -> StealReport {
    let mut cpu_count = 0usize;
    for index in 0..smp::MAX_CPUS {
        let state = smp::state_of(index);
        if state == smp::STATE_BSP || state == smp::STATE_ONLINE {
            cpu_count += 1;
        }
    }
    let origin = smp::current_index();
    STEAL_STOP.store(false, Ordering::SeqCst);
    STEAL_STARTED.store(0, Ordering::SeqCst);
    STEAL_DONE.store(0, Ordering::SeqCst);
    STEAL_STOLEN.store(0, Ordering::SeqCst);
    let before = steal_stats();

    let mut spawned = 0usize;
    if cpu_count > 1 {
        for _ in 0..8 {
            if spawn(origin, 1, steal_worker_entry, origin as u64).is_some() {
                spawned += 1;
            }
        }
    }

    let start_deadline = unsafe { core::arch::x86_64::_rdtsc() } + cpu::info().tsc_hz.max(1);
    while STEAL_STARTED.load(Ordering::SeqCst) < spawned as u64
        && unsafe { core::arch::x86_64::_rdtsc() } < start_deadline
    {
        core::hint::spin_loop();
    }
    delay_us(250_000);
    STEAL_STOP.store(true, Ordering::SeqCst);
    let deadline = unsafe { core::arch::x86_64::_rdtsc() } + cpu::info().tsc_hz.max(1);
    while STEAL_DONE.load(Ordering::SeqCst) < spawned as u64
        && unsafe { core::arch::x86_64::_rdtsc() } < deadline
    {
        core::hint::spin_loop();
    }
    let after = steal_stats();
    let report = StealReport {
        cpus: cpu_count,
        spawned,
        done: STEAL_DONE.load(Ordering::SeqCst),
        stolen: STEAL_STOLEN.load(Ordering::SeqCst),
        attempts: after.attempts.saturating_sub(before.attempts),
    };
    // Second, independent phase of `sched steal`: the proactive balancer. It is
    // reachable from here because the shell command table belongs to another
    // slice; the probe prints its own PASS/FAIL line.
    let balance = balance_probe();
    print_balance(&balance);
    report
}

pub fn steal_passed(report: &StealReport) -> bool {
    report.cpus > 1
        && report.spawned > 0
        && report.done == report.spawned as u64
        && report.stolen > 0
}

pub struct BenchReport {
    pub cpus: usize,
    pub samples: [u64; 3],
    pub median: u64,
    pub iterations: u64,
}

/// Measure real context switches per second under timer preemption. Three
/// fixed 250 ms windows are taken; QEMU/TCG numbers are emulation measurements,
/// not bare-metal claims.
pub fn bench() -> BenchReport {
    let mut cpus = [0usize; smp::MAX_CPUS];
    let mut cpu_count = 0usize;
    for index in 0..smp::MAX_CPUS {
        let state = smp::state_of(index);
        if state == smp::STATE_BSP || state == smp::STATE_ONLINE {
            cpus[cpu_count] = index;
            cpu_count += 1;
        }
    }
    BENCH_STOP.store(false, Ordering::SeqCst);
    BENCH_STARTED.store(0, Ordering::SeqCst);
    BENCH_DONE.store(0, Ordering::SeqCst);
    for index in 0..smp::MAX_CPUS {
        BENCH_COUNTS[index].store(0, Ordering::SeqCst);
    }
    let mut spawned = 0usize;
    for slot in 0..cpu_count {
        if spawn(cpus[slot], 1, bench_worker_entry, cpus[slot] as u64).is_some() {
            spawned += 1;
        }
    }
    let start_deadline = unsafe { core::arch::x86_64::_rdtsc() } + cpu::info().tsc_hz.max(1);
    while BENCH_STARTED.load(Ordering::SeqCst) < spawned as u64
        && unsafe { core::arch::x86_64::_rdtsc() } < start_deadline
    {
        core::hint::spin_loop();
    }

    let mut samples = [0u64; 3];
    for sample in &mut samples {
        let before: u64 = (0..cpu_count)
            .map(|slot| smp::cpu_state(cpus[slot]).switches.load(Ordering::Relaxed))
            .sum();
        let start = unsafe { core::arch::x86_64::_rdtsc() };
        delay_us(250_000);
        let elapsed = unsafe { core::arch::x86_64::_rdtsc() }.saturating_sub(start);
        let after: u64 = (0..cpu_count)
            .map(|slot| smp::cpu_state(cpus[slot]).switches.load(Ordering::Relaxed))
            .sum();
        *sample = if elapsed == 0 {
            0
        } else {
            after.saturating_sub(before).saturating_mul(cpu::info().tsc_hz.max(1)) / elapsed
        };
    }

    BENCH_STOP.store(true, Ordering::SeqCst);
    let deadline = unsafe { core::arch::x86_64::_rdtsc() } + cpu::info().tsc_hz.max(1);
    while BENCH_DONE.load(Ordering::SeqCst) < spawned as u64
        && unsafe { core::arch::x86_64::_rdtsc() } < deadline
    {
        core::hint::spin_loop();
    }
    let mut sorted = samples;
    sorted.sort_unstable();
    let iterations = (0..cpu_count)
        .map(|slot| BENCH_COUNTS[cpus[slot]].load(Ordering::Relaxed))
        .sum();
    print_latency();
    BenchReport {
        cpus: cpu_count,
        samples,
        median: sorted[1],
        iterations,
    }
}

pub fn test_passed(report: &TestReport) -> bool {
    report.cpus > 0
        && report.spawned == report.cpus
        && report.done == report.spawned as u64
        && report.switches > 0
        && report.minimum > 0
}
