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
//! other online CPUs. Explicitly pinned user threads are never stolen.
//! Priorities are 0 (highest) .. 3 (lowest); idle is not queued.
//!
//! # Limits
//!
//! Work stealing only starts when the local queue is empty; there is no
//! periodic load balancer. A stolen thread migrates and later sleeps/wakes on
//! its new CPU. Timer-based blocking sleep is available (`STATE_BLOCKED` +
//! fixed sleep queue); there are no wait queues or condition variables.
//! Exiting threads are put on a zombie list and reclaimed by the idle thread
//! after the switch, because a thread must never free the stack it is
//! currently executing on.

use alloc::boxed::Box;
use alloc::vec::Vec;
use core::sync::atomic::{fence, AtomicBool, AtomicI32, AtomicU32, AtomicU64, AtomicU8, Ordering};

use crate::runqueue;
use crate::sync::SpinLock;
use crate::{apic, arch, cpu, interrupts, paging, smp};

pub const MAX_QUEUE: usize = runqueue::MAX_QUEUE;
const MAX_ZOMBIES: usize = 32;
const STACK_BYTES: usize = 64 * 1024;
const CONTEXT_QWORDS: usize = 20; // 15 GPRs + RIP/CS/RFLAGS + RSP/SS
const QUANTUM_TICKS: u32 = 2;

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

/// 16-byte aligned legacy FXSAVE area (x87 + MXCSR + XMM0-15).
#[repr(align(16))]
pub struct FpuState(pub [u8; 512]);

impl FpuState {
    const fn default_user() -> Self {
        let mut bytes = [0u8; 512];
        bytes[0] = 0x7f; // x87 control word 0x037f
        bytes[1] = 0x03;
        bytes[24] = 0x80; // MXCSR 0x1f80
        bytes[25] = 0x1f;
        bytes[28] = 0xff; // MXCSR_MASK
        bytes[29] = 0xff;
        Self(bytes)
    }
}

struct FpuSlot(core::cell::UnsafeCell<FpuState>);
// SAFETY: each slot is owned by exactly one live Thread and accessed only by
// that thread's CPU (entry/exit saves are serialized by context switches).
unsafe impl Sync for FpuSlot {}

static FPU_BUFFERS: [FpuSlot; MAX_TRACKED_THREADS] =
    [const { FpuSlot(core::cell::UnsafeCell::new(FpuState::default_user())) }; MAX_TRACKED_THREADS];
static FPU_SLOTS: SpinLock<[bool; MAX_TRACKED_THREADS]> =
    SpinLock::new([false; MAX_TRACKED_THREADS]);

fn alloc_fpu_slot() -> u8 {
    let flags = interrupts::irq_save();
    let mut slots = FPU_SLOTS.lock();
    let mut chosen = 0usize;
    for (index, used) in slots.iter_mut().enumerate() {
        if !*used {
            *used = true;
            chosen = index;
            break;
        }
    }
    drop(slots);
    interrupts::irq_restore(flags);
    // Reset to the architectural user default in case the slot was used before.
    unsafe {
        let ptr = FPU_BUFFERS[chosen].0.get() as *mut FpuState;
        *ptr = FpuState::default_user();
    }
    chosen as u8
}

fn free_fpu_slot(slot: u8) {
    let flags = interrupts::irq_save();
    let mut slots = FPU_SLOTS.lock();
    if (slot as usize) < MAX_TRACKED_THREADS {
        slots[slot as usize] = false;
    }
    drop(slots);
    interrupts::irq_restore(flags);
}

fn fpu_ptr(slot: u8) -> *mut u8 {
    let index = (slot as usize).min(MAX_TRACKED_THREADS - 1);
    FPU_BUFFERS[index].0.get() as *mut u8
}

pub struct Thread {
    pub id: u64,
    pub state: AtomicU8,
    rsp: AtomicU64,
    _stack: Vec<u128>,
    entry: extern "C" fn(u64) -> !,
    arg: u64,
    pub cpu: usize,
    /// Explicit CPU affinity. Pinned threads remain on their queue and are
    /// never selected by a thief.
    pub pinned: bool,
    /// True while this thread may still be executing on a CPU stack. A thief
    /// must never take such a thread, even if a preemption path has just put
    /// it back on a run queue. Cleared one scheduler tick after the switch.
    pub on_cpu: AtomicBool,
    /// Only kernel pool threads opt in to migration. The shell and all user
    /// threads stay CPU-affine until their per-CPU state is migration-safe.
    stealable: bool,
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
    /// Kernel-visible thread id (Linux gettid); the leader uses its pid.
    pub tid: u64,
    pub kill_requested: AtomicBool,
    pub kill_code: AtomicI32,
    /// Address-space root handed over by the last thread of a process.
    pub owned_root: AtomicU64,
    /// TSC deadline while [`STATE_BLOCKED`]; zero otherwise.
    wake_at: AtomicU64,
    /// User FS base (the Linux TLS pointer set through arch_prctl/clone).
    pub fs_base: AtomicU64,
    /// Address cleared and futex-woken when this thread exits.
    pub clear_child_tid: AtomicU64,
    pub fpu_slot: u8,
}

const MAX_TRACKED_THREADS: usize = 512;

struct Registry {
    threads: [u64; MAX_TRACKED_THREADS],
}

/// Lock around thread state transitions that involve blocking and waking, and
/// around the live-thread registry used to wake a process by thread id. It is
/// held only for short non-blocking sections; `switch_to` updates `current`
/// before the lock is released so a concurrent wake can never miss a switch.
static SCHED_WAKE_LOCK: SpinLock<Registry> = SpinLock::new(Registry {
    threads: [0; MAX_TRACKED_THREADS],
});

fn register_thread(thread: *mut Thread) {
    let flags = interrupts::irq_save();
    {
        let mut registry = SCHED_WAKE_LOCK.lock();
        for slot in registry.threads.iter_mut() {
            if *slot == 0 {
                *slot = thread as u64;
                break;
            }
        }
    }
    interrupts::irq_restore(flags);
}

fn unregister_thread(thread: *mut Thread) {
    let flags = interrupts::irq_save();
    {
        let mut registry = SCHED_WAKE_LOCK.lock();
        for slot in registry.threads.iter_mut() {
            if *slot == thread as u64 {
                *slot = 0;
                break;
            }
        }
    }
    interrupts::irq_restore(flags);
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
        let thread = Box::into_raw(Box::new(Thread {
            id: NEXT_ID.fetch_add(1, Ordering::Relaxed),
            state: AtomicU8::new(STATE_READY),
            rsp: AtomicU64::new(sp),
            _stack: stack,
            entry,
            arg,
            cpu,
            pinned: false,
            on_cpu: AtomicBool::new(false),
            stealable: false,
            priority,
            quantum: AtomicU32::new(QUANTUM_TICKS),
            name,
            user: false,
            kernel_stack: top,
            address_space: 0,
            process: usize::MAX,
            exit_code: AtomicI32::new(0),
            tid: 0,
            kill_requested: AtomicBool::new(false),
            kill_code: AtomicI32::new(0),
            owned_root: AtomicU64::new(0),
            wake_at: AtomicU64::new(0),
            fs_base: AtomicU64::new(0),
            clear_child_tid: AtomicU64::new(0),
            fpu_slot: alloc_fpu_slot(),
        }));
        register_thread(thread);
        thread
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
        let thread = Box::into_raw(Box::new(Thread {
            id: NEXT_ID.fetch_add(1, Ordering::Relaxed),
            state: AtomicU8::new(STATE_READY),
            rsp: AtomicU64::new(sp),
            _stack: stack,
            entry: user_thread_placeholder,
            arg: 0,
            cpu,
            pinned,
            on_cpu: AtomicBool::new(false),
            stealable: false,
            priority,
            quantum: AtomicU32::new(QUANTUM_TICKS),
            name,
            user: true,
            kernel_stack: top,
            address_space,
            process,
            exit_code: AtomicI32::new(0),
            tid: 0,
            kill_requested: AtomicBool::new(false),
            kill_code: AtomicI32::new(0),
            owned_root: AtomicU64::new(0),
            wake_at: AtomicU64::new(0),
            fs_base: AtomicU64::new(0),
            clear_child_tid: AtomicU64::new(0),
            fpu_slot: alloc_fpu_slot(),
        }));
        register_thread(thread);
        thread
    }

    /// Build a cloned ring-3 thread from an explicit register context. The
    /// frame is copied onto the child's own kernel stack, so the child has a
    /// private saved register set and stack pointer.
    fn new_user_from_context(
        cpu: usize,
        priority: u8,
        context: &Context,
        address_space: u64,
        process: usize,
        name: &'static str,
        pinned: bool,
    ) -> *mut Thread {
        let mut stack = Vec::with_capacity(STACK_BYTES / 16);
        stack.resize(STACK_BYTES / 16, 0u128);
        let top = unsafe { stack.as_mut_ptr().add(stack.len()) } as u64;
        let sp = top - (CONTEXT_QWORDS as u64 * 8);
        // SAFETY: the new kernel stack owns this frame; IRET consumes 20 words.
        unsafe {
            let frame = sp as *mut u64;
            frame.add(0).write(context.rax);
            frame.add(1).write(context.rcx);
            frame.add(2).write(context.rdx);
            frame.add(3).write(context.rbx);
            frame.add(4).write(context.rbp);
            frame.add(5).write(context.rsi);
            frame.add(6).write(context.rdi);
            frame.add(7).write(context.r8);
            frame.add(8).write(context.r9);
            frame.add(9).write(context.r10);
            frame.add(10).write(context.r11);
            frame.add(11).write(context.r12);
            frame.add(12).write(context.r13);
            frame.add(13).write(context.r14);
            frame.add(14).write(context.r15);
            frame.add(15).write(context.rip);
            frame.add(16).write(context.cs);
            frame.add(17).write(context.rflags);
            frame.add(18).write(context.user_rsp);
            frame.add(19).write(context.user_ss);
        }
        let thread = Box::into_raw(Box::new(Thread {
            id: NEXT_ID.fetch_add(1, Ordering::Relaxed),
            state: AtomicU8::new(STATE_READY),
            rsp: AtomicU64::new(sp),
            _stack: stack,
            entry: user_thread_placeholder,
            arg: 0,
            cpu,
            pinned,
            on_cpu: AtomicBool::new(false),
            stealable: false,
            priority,
            quantum: AtomicU32::new(QUANTUM_TICKS),
            name,
            user: true,
            kernel_stack: top,
            address_space,
            process,
            exit_code: AtomicI32::new(0),
            tid: 0,
            kill_requested: AtomicBool::new(false),
            kill_code: AtomicI32::new(0),
            owned_root: AtomicU64::new(0),
            wake_at: AtomicU64::new(0),
            fs_base: AtomicU64::new(0),
            clear_child_tid: AtomicU64::new(0),
            fpu_slot: alloc_fpu_slot(),
        }));
        register_thread(thread);
        thread
    }
}

impl Drop for Thread {
    fn drop(&mut self) {
        free_fpu_slot(self.fpu_slot);
    }
}

struct Queue {
    inner: runqueue::Queue<u64>,
}

impl Queue {
    const fn new() -> Self {
        Self {
            inner: runqueue::Queue::new(),
        }
    }

    fn push(&mut self, thread: u64) -> bool {
        self.inner.push(thread)
    }

    fn len(&self) -> usize {
        self.inner.len()
    }

    fn pop_best(&mut self) -> Option<u64> {
        self.pop_matching(true)
    }

    fn best_priority(&self, include_pinned: bool) -> Option<u8> {
        runqueue::best_score(&self.inner, |entry| queue_score(*entry, include_pinned))
    }

    /// Select the highest-priority thread that may migrate to another CPU.
    fn pop_stealable(&mut self) -> Option<u64> {
        self.pop_matching(false)
    }

    fn pop_matching(&mut self, include_pinned: bool) -> Option<u64> {
        let index = runqueue::select_best(&self.inner, |entry| {
            queue_score(*entry, include_pinned)
        })?;
        self.inner.remove(index)
    }
}

/// Priority metadata for one queued thread pointer. `None` filters entries
/// that may not be picked for this selection (pinned, not stealable, or still
/// marked `on_cpu` when stealing).
fn queue_score(pointer: u64, include_pinned: bool) -> Option<u8> {
    // SAFETY: run-queue entries are live Thread allocations until removed.
    let thread = unsafe { &*(pointer as *const Thread) };
    if !include_pinned
        && (thread.pinned || !thread.stealable || thread.on_cpu.load(Ordering::Acquire))
    {
        return None;
    }
    Some(thread.priority)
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

fn retire_pointer(retired: u64) {
    if retired == 0 {
        return;
    }
    // SAFETY: the pointer was current on this CPU before the preceding switch;
    // the live registry keeps its allocation alive until it is reaped.
    unsafe {
        let thread = retired as *mut Thread;
        (*thread).on_cpu.store(false, Ordering::Release);
        if (*thread).state.load(Ordering::Acquire) == STATE_DEAD {
            let _ = ZOMBIES.lock().push(retired);
        }
    }
}

fn retire_retired(cpu: usize) {
    let retired = RETIRED[cpu].swap(0, Ordering::AcqRel);
    retire_pointer(retired);
}
static STEAL_STOP: AtomicBool = AtomicBool::new(false);
static STEAL_STARTED: AtomicU64 = AtomicU64::new(0);
static STEAL_DONE: AtomicU64 = AtomicU64::new(0);
static STEAL_STOLEN: AtomicU64 = AtomicU64::new(0);
static USER_CPUS: AtomicU64 = AtomicU64::new(0);
static USER_MAX: AtomicU32 = AtomicU32::new(0);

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
    # Restore the target thread's SSE/x87 state when it returns to ring 3.
    test byte ptr [rdi + 128], 3
    jz .Ljump_nofpu
    mov rax, qword ptr gs:88
    test rax, rax
    jz .Ljump_nofpu
    fxrstor64 [rax]
.Ljump_nofpu:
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
    let pcpu = smp::current();
    pcpu.current.store(pointer as u64, Ordering::Release);
    if !pointer.is_null() {
        // SAFETY: the pointer names a live Thread.
        unsafe { pcpu.fpu_ptr.store(fpu_ptr((*pointer).fpu_slot) as u64, Ordering::Release) };
    }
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

    /// Remove a sleeper whose process has a pending kill request so its
    /// blocked sleep returns without waiting for the deadline.
    fn pop_killed(&mut self) -> Option<Sleeper> {
        let mut index = 0;
        while index < self.len {
            let thread = self.entries[index].thread as *mut Thread;
            let killed = !thread.is_null()
                && unsafe {
                    (*thread).user && crate::process::kill_requested((*thread).process)
                };
            if killed {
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

    fn remove(&mut self, thread: u64) {
        let mut index = 0;
        while index < self.len {
            if self.entries[index].thread == thread {
                for slot in index..self.len - 1 {
                    self.entries[slot] = self.entries[slot + 1];
                }
                self.len -= 1;
            } else {
                index += 1;
            }
        }
    }
}

static SLEEPERS: SpinLock<SleepQueue> = SpinLock::new(SleepQueue::new());

const MAX_FUTEX_WAITERS: usize = 64;

#[derive(Clone, Copy)]
struct FutexWaiter {
    process: usize,
    address: u64,
    thread: u64,
}

struct FutexQueue {
    entries: [FutexWaiter; MAX_FUTEX_WAITERS],
    len: usize,
}

impl FutexQueue {
    const fn new() -> Self {
        Self {
            entries: [FutexWaiter {
                process: usize::MAX,
                address: 0,
                thread: 0,
            }; MAX_FUTEX_WAITERS],
            len: 0,
        }
    }

    fn push(&mut self, waiter: FutexWaiter) -> bool {
        if self.len >= MAX_FUTEX_WAITERS {
            return false;
        }
        self.entries[self.len] = waiter;
        self.len += 1;
        true
    }

    fn remove_thread(&mut self, thread: u64) {
        let mut index = 0;
        while index < self.len {
            if self.entries[index].thread == thread {
                for slot in index..self.len - 1 {
                    self.entries[slot] = self.entries[slot + 1];
                }
                self.len -= 1;
            } else {
                index += 1;
            }
        }
    }

    fn contains(&self, thread: u64) -> bool {
        self.entries[..self.len].iter().any(|entry| entry.thread == thread)
    }

    /// Remove up to `count` waiters for one virtual address in FIFO order.
    fn wake(&mut self, process: usize, address: u64, count: usize, out: &mut [u64]) -> usize {
        let mut woken = 0usize;
        let mut index = 0usize;
        while index < self.len && woken < count && woken < out.len() {
            let entry = self.entries[index];
            if entry.process == process && entry.address == address {
                out[woken] = entry.thread;
                woken += 1;
                for slot in index..self.len - 1 {
                    self.entries[slot] = self.entries[slot + 1];
                }
                self.len -= 1;
            } else {
                index += 1;
            }
        }
        woken
    }
}

static FUTEX: SpinLock<FutexQueue> = SpinLock::new(FutexQueue::new());

fn read_user_u32(root: u64, address: u64) -> Option<u32> {
    if address % 4 != 0 || !paging::user_range_ok(root, address, 4, false, false) {
        return None;
    }
    let mut value = 0u32;
    for offset in 0..4 {
        let physical = paging::translate_in(root, address + offset as u64)?;
        paging::user_access_begin();
        let byte = unsafe { core::ptr::read_volatile(physical as *const u8) };
        paging::user_access_end();
        value |= (byte as u32) << (offset * 8);
    }
    Some(value)
}

/// Return a pending kill status for the current user thread, if any. A killed
/// process has no user-visible continuation, so syscall and scheduler paths
/// turn this into a thread exit.
pub fn current_kill_code() -> Option<i32> {
    let current = current_ptr();
    if current.is_null() {
        return None;
    }
    unsafe {
        if !(*current).user {
            return None;
        }
        let index = (*current).process;
        if (*current).kill_requested.load(Ordering::Acquire) || crate::process::kill_requested(index) {
            let code = (*current).kill_code.load(Ordering::Acquire);
            if code != 0 {
                Some(code)
            } else {
                Some(crate::process::exit_code(index))
            }
        } else {
            None
        }
    }
}

/// Block on a futex word until woken by [`futex_wake`], killed, or the
/// optional relative timeout (`u64::MAX` = infinite) expires.
pub fn futex_wait(root: u64, address: u64, expected: u32, timeout: u64) -> Result<(), i64> {
    const EFAULT: i64 = 14;
    const EAGAIN: i64 = 11;
    const EINVAL: i64 = 22;
    const ETIMEDOUT: i64 = 110;
    if address % 4 != 0 {
        return Err(EINVAL);
    }
    let current = current_ptr();
    if current.is_null() || unsafe { !(*current).user } {
        return Err(EINVAL);
    }
    if let Some(code) = current_kill_code() {
        exit_code(code);
    }
    let flags = interrupts::irq_save();
    let mut queue = FUTEX.lock();
    let Some(value) = read_user_u32(root, address) else {
        drop(queue);
        interrupts::irq_restore(flags);
        return Err(EFAULT);
    };
    if value != expected {
        drop(queue);
        interrupts::irq_restore(flags);
        return Err(EAGAIN);
    }
    let process = unsafe { (*current).process };
    if !queue.push(FutexWaiter {
        process,
        address,
        thread: current as u64,
    }) {
        drop(queue);
        interrupts::irq_restore(flags);
        return Err(EAGAIN);
    }
    let deadline = if timeout == u64::MAX {
        None
    } else {
        let hz = cpu::info().tsc_hz.max(1);
        let cycles = (hz as u128).saturating_mul(timeout as u128) / 1000;
        let cycles = cycles.min(u64::MAX as u128) as u64;
        Some(unsafe { core::arch::x86_64::_rdtsc() }.saturating_add(cycles))
    };
    let mut queued_sleeper = false;
    unsafe {
        (*current).wake_at.store(0, Ordering::Release);
        (*current).state.store(STATE_BLOCKED, Ordering::Release);
    }
    drop(queue);
    if let Some(deadline) = deadline {
        queued_sleeper = SLEEPERS.lock().push(current as u64, deadline);
    }
    interrupts::irq_restore(flags);
    loop {
        if let Some(code) = current_kill_code() {
            FUTEX.lock().remove_thread(current as u64);
            SLEEPERS.lock().remove(current as u64);
            exit_code(code);
        }
        let state = unsafe { (*current).state.load(Ordering::Acquire) };
        if state != STATE_BLOCKED {
            break;
        }
        if let Some(deadline) = deadline {
            if unsafe { core::arch::x86_64::_rdtsc() } >= deadline {
                break;
            }
        }
        interrupts::idle();
    }
    if let Some(code) = current_kill_code() {
        FUTEX.lock().remove_thread(current as u64);
        SLEEPERS.lock().remove(current as u64);
        exit_code(code);
    }
    let still_queued = {
        let flags = interrupts::irq_save();
        let queued = FUTEX.lock().contains(current as u64);
        if queued {
            FUTEX.lock().remove_thread(current as u64);
        }
        if queued_sleeper {
            SLEEPERS.lock().remove(current as u64);
        }
        interrupts::irq_restore(flags);
        queued
    };
    unsafe {
        (*current).wake_at.store(0, Ordering::Release);
        (*current).state.store(STATE_RUNNING, Ordering::Release);
    }
    if still_queued && deadline.is_some() {
        return Err(ETIMEDOUT);
    }
    Ok(())
}

fn wake_futex_thread(thread: *mut Thread) {
    if thread.is_null() {
        return;
    }
    unsafe {
        let cpu = (*thread).cpu;
        if smp::cpu_state(cpu).current.load(Ordering::Acquire) == thread as u64 {
            (*thread).state.store(STATE_READY, Ordering::Release);
            return;
        }
        if (*thread).state.load(Ordering::Acquire) != STATE_BLOCKED {
            return;
        }
        (*thread).state.store(STATE_READY, Ordering::Release);
        if !enqueue(cpu, thread) {
            (*thread).state.store(STATE_BLOCKED, Ordering::Release);
        }
    }
}

/// Wake up to `count` waiters on one virtual address in this process. The
/// waiters are selected in FIFO order and enqueued in that same order.
pub fn futex_wake(process: usize, address: u64, count: u64) -> Result<u64, i64> {
    const EINVAL: i64 = 22;
    if address % 4 != 0 {
        return Err(EINVAL);
    }
    let limit = (count as usize).min(MAX_FUTEX_WAITERS);
    if limit == 0 {
        return Ok(0);
    }
    let mut woken = [0u64; MAX_FUTEX_WAITERS];
    let total = {
        let flags = interrupts::irq_save();
        let mut queue = FUTEX.lock();
        let total = queue.wake(process, address, limit, &mut woken);
        drop(queue);
        interrupts::irq_restore(flags);
        total
    };
    for slot in woken.iter().take(total) {
        wake_futex_thread(*slot as *mut Thread);
    }
    Ok(total as u64)
}

fn remove_blocked_queues(thread: u64) {
    SLEEPERS.lock().remove(thread);
    FUTEX.lock().remove_thread(thread);
}

/// Kill every thread of a process. Blocked siblings leave the sleep/futex
/// queues and become runnable so they can observe the kill flag and exit.
pub fn kill_process(index: usize, code: i32) {
    let flags = interrupts::irq_save();
    {
        let registry = SCHED_WAKE_LOCK.lock();
        for slot in registry.threads.iter() {
            let pointer = *slot;
            if pointer == 0 {
                continue;
            }
            let thread = pointer as *mut Thread;
            unsafe {
                if !(*thread).user || (*thread).process != index {
                    continue;
                }
                (*thread).kill_requested.store(true, Ordering::Release);
                (*thread).kill_code.store(code, Ordering::Release);
            }
        }
        for slot in registry.threads.iter() {
            let pointer = *slot;
            if pointer == 0 {
                continue;
            }
            let thread = pointer as *mut Thread;
            unsafe {
                if !(*thread).user || (*thread).process != index {
                    continue;
                }
                if (*thread).state.load(Ordering::Acquire) != STATE_BLOCKED {
                    continue;
                }
                let cpu = (*thread).cpu;
                if smp::cpu_state(cpu).current.load(Ordering::Acquire) == pointer {
                    continue;
                }
                remove_blocked_queues(pointer);
                (*thread).wake_at.store(0, Ordering::Release);
                if (*thread)
                    .state
                    .compare_exchange(STATE_BLOCKED, STATE_READY, Ordering::AcqRel, Ordering::Acquire)
                    .is_ok()
                {
                    if !enqueue(cpu, thread) {
                        (*thread).state.store(STATE_BLOCKED, Ordering::Release);
                    }
                }
            }
        }
    }
    interrupts::irq_restore(flags);
}

/// Process-wide exit through exit_group(231) or the fault path. The caller's
/// thread exits last; siblings observe the kill flag and exit as well.
pub fn exit_group(code: i32) -> ! {
    if let Some(index) = crate::process::current_index() {
        crate::process::request_kill(index, code);
        kill_process(index, code);
    }
    exit_code(code)
}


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
            if let Some(code) = current_kill_code() {
                exit_code(code);
            }
            interrupts::idle();
        }
        if let Some(code) = current_kill_code() {
            exit_code(code);
        }
        return;
    }

    while unsafe { (*current).state.load(Ordering::Acquire) } == STATE_BLOCKED {
        if let Some(code) = current_kill_code() {
            exit_code(code);
        }
        interrupts::idle();
    }
    unsafe { (*current).wake_at.store(0, Ordering::Release) };
    if let Some(code) = current_kill_code() {
        exit_code(code);
    }
}

/// Block the current thread in the scheduler. The caller normally holds a
/// condition lock so a waker cannot observe a missing waiter; the thread stays
/// on its stack and is switched out by the next timer tick.
pub fn block_current() {
    let current = current_ptr();
    if current.is_null() {
        return;
    }
    let flags = interrupts::irq_save();
    {
        let _guard = SCHED_WAKE_LOCK.lock();
        // SAFETY: current is the live thread executing on this CPU.
        unsafe { (*current).state.store(STATE_BLOCKED, Ordering::Release) };
    }
    interrupts::irq_restore(flags);
}

/// Wait until the scheduler marks the current thread runnable again. `idle`
/// enables interrupts and halts; the timer gate switches to another thread.
pub fn wait_blocked() {
    let current = current_ptr();
    if current.is_null() {
        return;
    }
    loop {
        // SAFETY: current is the live thread on this CPU.
        if unsafe { (*current).state.load(Ordering::Acquire) } != STATE_BLOCKED {
            return;
        }
        interrupts::idle();
    }
}

/// Wake a blocked thread by its scheduler id. Used by pipes, signals and
/// wait4. A wake that races with the timer switch is ordered by the scheduler
/// wake lock: either the thread is still current and resumes its wait loop,
/// or it is already switched out and is enqueued for its CPU.
pub fn wake_by_id(id: u64) {
    if id == 0 {
        return;
    }
    let flags = interrupts::irq_save();
    {
        let registry = SCHED_WAKE_LOCK.lock();
        for slot in registry.threads.iter() {
            if *slot == 0 {
                continue;
            }
            let thread = *slot as *mut Thread;
            // SAFETY: registered threads are live until the reaper unregisters
            // them under this same lock.
            if unsafe { (*thread).id } != id {
                continue;
            }
            if unsafe { (*thread).state.load(Ordering::Acquire) } == STATE_BLOCKED {
                let cpu = unsafe { (*thread).cpu };
                unsafe { (*thread).state.store(STATE_READY, Ordering::Release) };
                let current = smp::cpu_state(cpu).current.load(Ordering::Acquire);
                if current != *slot && !enqueue(cpu, thread) {
                    unsafe { (*thread).state.store(STATE_BLOCKED, Ordering::Release) };
                }
            }
            break;
        }
    }
    interrupts::irq_restore(flags);
}

pub fn current_thread_id() -> u64 {
    let thread = current_ptr();
    if thread.is_null() {
        0
    } else {
        // SAFETY: current is the live thread on this CPU.
        unsafe { (*thread).id }
    }
}

fn wake_sleepers() {
    let now = unsafe { core::arch::x86_64::_rdtsc() };
    loop {
        let sleeper = {
            let mut queue = SLEEPERS.lock();
            match queue.pop_due(now) {
                Some(sleeper) => sleeper,
                None => match queue.pop_killed() {
                    Some(sleeper) => sleeper,
                    None => return,
                },
            }
        };
        let thread = sleeper.thread as *mut Thread;
        if thread.is_null() {
            continue;
        }
        // SAFETY: sleepers are live thread allocations and are removed from
        // the sleep queue before they can be freed by the idle reaper.
        let (cpu, is_blocked) = unsafe {
            (
                (*thread).cpu,
                (*thread).state.load(Ordering::Acquire) == STATE_BLOCKED,
            )
        };
        if !is_blocked {
            continue;
        }
        unsafe { (*thread).state.store(STATE_READY, Ordering::Release) };
        // A sleeper that is still the current thread on its CPU has not
        // switched away yet: its `sleep_ms` loop resumes directly. Enqueueing
        // it here would leave a live duplicate in the run queue (and an AP
        // worker that sleeps frequently would fill its own queue).
        if smp::cpu_state(cpu).current.load(Ordering::Acquire) == thread as u64 {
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

fn enqueue(cpu: usize, thread: *mut Thread) -> bool {
    if cpu >= smp::MAX_CPUS {
        return false;
    }
    let flags = interrupts::irq_save();
    let pushed = QUEUES[cpu].lock().push(thread as u64);
    interrupts::irq_restore(flags);
    if pushed && cpu != smp::current_index() {
        // Wake an idle AP immediately instead of waiting for its next timer.
        // BSP self-IPIs are not available through send_ipi; its timer fallback
        // remains in place.
        let _ = smp::request_reschedule(cpu);
    }
    pushed
}

fn pop_best(cpu: usize) -> Option<*mut Thread> {
    if cpu >= smp::MAX_CPUS {
        return None;
    }
    let local_priority = QUEUES[cpu].lock().best_priority(true);
    if smp::online_aps() == 0 {
        return QUEUES[cpu].lock().pop_best().map(|value| value as *mut Thread);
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
        if let Some(value) = QUEUES[victim].lock().pop_stealable() {
            STEALS[cpu].fetch_add(1, Ordering::Relaxed);
            STOLEN[victim].fetch_add(1, Ordering::Relaxed);
            return Some(value as *mut Thread);
        }
    }
    if let Some(value) = QUEUES[cpu].lock().pop_best() {
        return Some(value as *mut Thread);
    }
    // The local queue changed between the priority peek and pop. Fall back to
    // one bounded steal pass without introducing a lock chain.
    for offset in 1..smp::MAX_CPUS {
        let candidate = (cpu + offset) % smp::MAX_CPUS;
        let state = smp::state_of(candidate);
        if state != smp::STATE_BSP && state != smp::STATE_ONLINE {
            continue;
        }
        if let Some(value) = QUEUES[candidate].lock().pop_stealable() {
            STEALS[cpu].fetch_add(1, Ordering::Relaxed);
            STOLEN[candidate].fetch_add(1, Ordering::Relaxed);
            return Some(value as *mut Thread);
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
        // A stolen thread migrates to the thief. A later sleep/wake therefore
        // targets the CPU that actually ran it, not its original home CPU.
        (*next).cpu = cpu;
        (*next).on_cpu.store(true, Ordering::Release);
        (*next).state.store(STATE_RUNNING, Ordering::Release);
        (*next).quantum.store(QUANTUM_TICKS, Ordering::Relaxed);
        crate::syscall::set_fs_base((*next).fs_base.load(Ordering::Acquire));
        pcpu.fpu_ptr.store(fpu_ptr((*next).fpu_slot) as u64, Ordering::Release);
        if (*next).user {
            note_user_active(cpu, true);
            pcpu.proc_runs.fetch_add(1, Ordering::Relaxed);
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
    let cpu = smp::current_index();
    retire_retired(cpu);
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

    // A kill (SIGKILL, exit_group, sibling fault) terminates this thread even
    // if it is currently blocked or still has quantum left.
    if let Some(code) = current_kill_code() {
        return terminate_current(cpu, current, code);
    }

    // A pending signal is handled at the next return to ring 3, which includes
    // the timer return to an interrupted user frame.
    if unsafe { (*current).user } && unsafe { (*frame).cs & 3 == 3 } {
        match crate::signals::poll_tick() {
            crate::signals::TickAction::Exit(signal) => exit_signal(signal),
            crate::signals::TickAction::Stopped => {}
            crate::signals::TickAction::None => {}
        }
    }

    // A blocked thread is not runnable; never put it back on the run queue.
    if unsafe { (*current).state.load(Ordering::Acquire) } == STATE_BLOCKED {
        let guard = SCHED_WAKE_LOCK.lock();
        if unsafe { (*current).state.load(Ordering::Acquire) } == STATE_BLOCKED {
            let next = if let Some(next) = pop_best(cpu) {
                next
            } else if current != idle {
                idle
            } else {
                current
            };
            if next != current {
                let context = switch_to(cpu, next);
                drop(guard);
                return context;
            }
        }
        drop(guard);
        if current == idle {
            return frame;
        }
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

/// Clear the thread's CLONE_CHILD_CLEARTID word and wake one futex waiter.
fn clear_child_tid(thread: *mut Thread) {
    // SAFETY: the scheduler owns the live Thread being retired.
    let address = unsafe { (*thread).clear_child_tid.swap(0, Ordering::AcqRel) };
    if address == 0 || address % 4 != 0 {
        return;
    }
    // SAFETY: the thread belongs to this process.
    let index = unsafe { (*thread).process };
    let root = crate::process::root(index);
    if root == 0 || !paging::user_range_ok(root, address, 4, true, false) {
        return;
    }
    for offset in 0..4u64 {
        if let Some(physical) = paging::translate_in(root, address + offset) {
            paging::user_access_begin();
            // SAFETY: physical is the identity-mapped frame behind a validated
            // writable user page.
            unsafe { core::ptr::write_volatile(physical as *mut u8, 0) };
            paging::user_access_end();
        }
    }
    let _ = futex_wake(index, address, 1);
}

fn terminate_current(cpu: usize, current: *mut Thread, code: i32) -> *mut Context {
    let idle = smp::current().idle.load(Ordering::Acquire) as *mut Thread;
    if current.is_null() {
        return unsafe { (*idle).rsp.load(Ordering::Acquire) as *mut Context };
    }
    unsafe {
        (*current).exit_code.store(code, Ordering::Release);
        if (*current).user {
            note_user_active(cpu, false);
            clear_child_tid(current);
            let index = (*current).process;
            let owned = crate::process::thread_exit(index, code);
            if owned != 0 {
                (*current).owned_root.store(owned, Ordering::Release);
                (*current).exit_code.store(crate::process::exit_code(index), Ordering::Release);
                let parent = crate::process::parent(index);
                if parent != 0 {
                    crate::signals::notify_child_exit(parent);
                }
            }
        }
        (*current).state.store(STATE_DEAD, Ordering::Release);
    }
    // Switch through idle so the dead thread's stack is retired and reaped at
    // the next idle entry, never while this frame still runs on it.
    switch_to(cpu, idle)
}

fn reap_zombies() {
    retire_retired(smp::current_index());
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
        unregister_thread(pointer as *mut Thread);
        unsafe {
            let thread = Box::from_raw(pointer as *mut Thread);
            let owned = thread.owned_root.load(Ordering::Acquire);
            if owned != 0 {
                crate::paging::destroy_user_root(owned);
            }
            drop(thread);
        }
        REAPED.fetch_add(1, Ordering::Relaxed);
    }
}

extern "C" fn idle_entry(_argument: u64) -> ! {
    loop {
        // Keep interrupts off while the zombie queue is touched. Only the
        // timer interrupt switches away from idle: that path saves idle's
        // current timer frame, while a direct jump here would leave the
        // stale initial frame to be overwritten by normal stack use.
        interrupts::disable();
        reap_zombies();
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
    if let Some(code) = current_kill_code() {
        exit_code(code);
    }
}

pub fn exit_code(code: i32) -> ! {
    exit_inner(code, 0)
}

/// Terminate the current process through the default action of a signal. The
/// exit status carries the signal and `wait4` reports WIFSIGNALED with that
/// signal number. Sibling threads observe the group kill flag and exit too.
pub fn exit_signal(signal: u32) -> ! {
    let code = 128 + signal as i32;
    if let Some(index) = crate::process::current_index() {
        crate::process::request_kill(index, code);
        kill_process(index, code);
    }
    exit_inner(code, signal)
}

fn exit_inner(code: i32, term_signal: u32) -> ! {
    interrupts::disable();
    let cpu = smp::current_index();
    let current = current_ptr();
    let mut parent_pid = 0u32;
    let mut last = false;
    if !current.is_null() {
        unsafe {
            (*current).exit_code.store(code, Ordering::Release);
        }
        if unsafe { (*current).user } {
            note_user_active(cpu, false);
            clear_child_tid(current);
            let index = unsafe { (*current).process };
            parent_pid = crate::process::parent(index);
            // thread_exit_with_signal releases pipe ends before it marks the
            // last-thread exit; only the last thread notifies the parent.
            let owned = crate::process::thread_exit_with_signal(index, code, term_signal);
            if owned != 0 {
                last = true;
                unsafe {
                    (*current).owned_root.store(owned, Ordering::Release);
                    (*current).exit_code.store(crate::process::exit_code(index), Ordering::Release);
                }
            }
        }
    }
    if last && parent_pid != 0 {
        crate::signals::notify_child_exit(parent_pid);
    }
    let pcpu = smp::current();
    let current = pcpu.current.load(Ordering::Acquire) as *mut Thread;
    let idle = pcpu.idle.load(Ordering::Acquire) as *mut Thread;
    if current.is_null() || idle.is_null() || current == idle {
        interrupts::halt();
    }
    unsafe {
        (*current).state.store(STATE_DEAD, Ordering::Release);
    }
    // Publish the dead thread through RETIRED; idle_entry retires and reaps it
    // after the stack switch, so freeing never happens on the exiting stack.
    RETIRED[cpu].store(current as u64, Ordering::Release);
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

/// Store the FS base of the running thread and program the CPU MSR.
pub fn set_current_fs_base(base: u64) {
    let thread = current_ptr();
    if !thread.is_null() {
        // SAFETY: the scheduler owns the live Thread for the running CPU.
        unsafe { (*thread).fs_base.store(base, Ordering::Release) };
    }
    crate::syscall::set_fs_base(base);
}

/// FS base saved for the running thread.
pub fn current_fs_base() -> u64 {
    let thread = current_ptr();
    if thread.is_null() {
        0
    } else {
        // SAFETY: the scheduler owns the live Thread for the running CPU.
        unsafe { (*thread).fs_base.load(Ordering::Acquire) }
    }
}

pub fn current_thread() -> *mut Thread {
    current_ptr()
}

pub fn current_tid() -> u64 {
    let current = current_ptr();
    if current.is_null() {
        return 0;
    }
    unsafe {
        if (*current).user {
            (*current).tid
        } else {
            0
        }
    }
}

pub fn current_priority() -> u8 {
    let current = current_ptr();
    if current.is_null() {
        0
    } else {
        unsafe { (*current).priority }
    }
}

/// Scheduler id of the live user thread with Linux tid `tid` in `process`.
/// Used to map a leader tid (its pid) to the scheduler wake id.
pub fn thread_scheduler_id(process: usize, tid: u64) -> u64 {
    if tid == 0 || process >= crate::process::MAX_PROCESSES {
        return 0;
    }
    let flags = interrupts::irq_save();
    let registry = SCHED_WAKE_LOCK.lock();
    let mut found = 0u64;
    for slot in registry.threads.iter() {
        if *slot == 0 {
            continue;
        }
        let thread = *slot as *mut Thread;
        unsafe {
            if (*thread).user
                && (*thread).process == process
                && (*thread).tid == tid
                && (*thread).state.load(Ordering::Acquire) != STATE_DEAD
            {
                found = (*thread).id;
                break;
            }
        }
    }
    drop(registry);
    interrupts::irq_restore(flags);
    found
}

/// True when `tid` is a live thread in process table slot `process`.
pub fn thread_exists(process: usize, tid: u64) -> bool {
    if tid == 0 || process >= crate::process::MAX_PROCESSES {
        return false;
    }
    let flags = interrupts::irq_save();
    let registry = SCHED_WAKE_LOCK.lock();
    let mut found = false;
    for slot in registry.threads.iter() {
        if *slot == 0 {
            continue;
        }
        let thread = *slot as *mut Thread;
        unsafe {
            if (*thread).user
                && (*thread).process == process
                && (*thread).tid == tid
                && (*thread).state.load(Ordering::Acquire) != STATE_DEAD
            {
                found = true;
                break;
            }
        }
    }
    drop(registry);
    interrupts::irq_restore(flags);
    found
}

/// Copy live user-thread rows for the grouped `ps` output.
pub fn thread_snapshot(out: &mut [crate::process::ThreadInfo]) -> usize {
    let flags = interrupts::irq_save();
    let registry = SCHED_WAKE_LOCK.lock();
    let mut count = 0usize;
    for slot in registry.threads.iter() {
        if count == out.len() {
            break;
        }
        if *slot == 0 {
            continue;
        }
        let thread = *slot as *mut Thread;
        unsafe {
            let state = (*thread).state.load(Ordering::Acquire);
            if !(*thread).user
                || (*thread).process >= crate::process::MAX_PROCESSES
                || state == STATE_DEAD
            {
                continue;
            }
            out[count] = crate::process::ThreadInfo {
                pid: crate::process::pid((*thread).process),
                tid: (*thread).tid as u32,
                state: state as u32,
                cpu: (*thread).cpu as u32,
            };
            count += 1;
        }
    }
    drop(registry);
    interrupts::irq_restore(flags);
    count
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
    unsafe {
        (*thread).tid = crate::process::pid(process) as u64;
    }
    let id = unsafe { (*thread).id };
    if enqueue(cpu, thread) {
        Some(id)
    } else {
        // SAFETY: the thread was never published. The process owns the root;
        // its caller releases the process slot (and root) on failure.
        unregister_thread(thread);
        unsafe { drop(Box::from_raw(thread)) };
        None
    }
}


/// Create and enqueue a thread that shares the parent's address space and
/// process state. `context` is the parent's saved user register frame with
/// RAX=0 and `user_rsp` set to the child stack.
pub fn spawn_user_clone(
    cpu: usize,
    priority: u8,
    context: &Context,
    address_space: u64,
    process: usize,
    tid: u64,
    name: &'static str,
    pinned: bool,
    fs_base: u64,
    clear_child_tid: u64,
) -> Option<u64> {
    let cpu = if cpu < smp::MAX_CPUS { cpu } else { 0 };
    if context.rip == 0 || context.user_rsp == 0 || address_space == 0 || tid == 0 {
        return None;
    }
    let thread = Thread::new_user_from_context(
        cpu,
        priority.min(3),
        context,
        address_space,
        process,
        name,
        pinned,
    );
    unsafe {
        (*thread).tid = tid;
        (*thread).fs_base.store(fs_base, Ordering::Release);
        (*thread).clear_child_tid.store(clear_child_tid, Ordering::Release);
        let parent = current_ptr();
        if !parent.is_null() {
            let dst = core::slice::from_raw_parts_mut(fpu_ptr((*thread).fpu_slot), 512);
            let src = core::slice::from_raw_parts(fpu_ptr((*parent).fpu_slot), 512);
            dst.copy_from_slice(src);
        }
    }
    if enqueue(cpu, thread) {
        Some(tid)
    } else {
        unregister_thread(thread);
        unsafe { drop(Box::from_raw(thread)) };
        None
    }
}

pub fn spawn(cpu: usize, priority: u8, entry: extern "C" fn(u64) -> !, argument: u64) -> Option<u64> {
    let cpu = if cpu < smp::MAX_CPUS { cpu } else { 0 };
    let thread = Thread::new(cpu, priority.min(3), entry, argument, "thread");
    // Kernel pool threads are the migration-safe class: they have no private
    // per-CPU hardware state. The shell and user threads are created through
    // other constructors and keep their affinity.
    unsafe { (*thread).stealable = true };
    let id = unsafe { (*thread).id };
    if enqueue(cpu, thread) {
        Some(id)
    } else {
        // SAFETY: the thread was never published.
        unregister_thread(thread);
        unsafe { drop(Box::from_raw(thread)) };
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
    StealReport {
        cpus: cpu_count,
        spawned,
        done: STEAL_DONE.load(Ordering::SeqCst),
        stolen: STEAL_STOLEN.load(Ordering::SeqCst),
        attempts: after.attempts.saturating_sub(before.attempts),
    }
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
