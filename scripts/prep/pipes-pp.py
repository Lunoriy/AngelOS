import sys

src = "/tmp/pipes/pp_origin_main.rs"
text = open(src, encoding="utf-8").read()


def sub(old, new, count=1):
    global text
    found = text.count(old)
    if found != count:
        raise SystemExit(f"expected {count} got {found} for: {old[:90]!r}")
    text = text.replace(old, new, count)


sub(
    "use crate::linux_syscall::{self, FdKind, FdTable, MAX_FDS};\n",
    "use crate::interrupts;\nuse crate::linux_syscall::{self, FdKind, FdTable, MAX_FDS};\n",
)

sub(
    "pub const NOT_RESPONDING: u8 = crate::fault::NOT_RESPONDING_STATE;\n",
    "pub const NOT_RESPONDING: u8 = crate::fault::NOT_RESPONDING_STATE;\npub const STOPPED: u8 = 4;\n",
)

sub(
    "    pub kill: AtomicBool,\n",
    "    pub kill: AtomicBool,\n    pub term_signal: AtomicU32,\n    pub pending: AtomicU64,\n    pub blocked: AtomicU64,\n    pub ignored: AtomicU64,\n",
)

sub(
    "            kill: AtomicBool::new(false),\n",
    "            kill: AtomicBool::new(false),\n            term_signal: AtomicU32::new(0),\n            pending: AtomicU64::new(0),\n            blocked: AtomicU64::new(0),\n            ignored: AtomicU64::new(0),\n",
)

sub(
    "static PROCESSES: [Process; MAX_PROCESSES] = [const { Process::empty() }; MAX_PROCESSES];\n",
    "static PROCESSES: [Process; MAX_PROCESSES] = [const { Process::empty() }; MAX_PROCESSES];\nstatic WAIT_LOCK: SpinLock<()> = SpinLock::new(());\n",
)

sub(
    "                (*slot).kill.store(false, Ordering::Release);\n",
    "                (*slot).kill.store(false, Ordering::Release);\n                (*slot).term_signal.store(0, Ordering::Release);\n                (*slot).pending.store(0, Ordering::Release);\n                (*slot).blocked.store(0, Ordering::Release);\n                (*slot).ignored.store(0, Ordering::Release);\n",
)

sub(
    "            clear_linux_state(index);\n            fence(Ordering::SeqCst);\n",
    "            clear_linux_state(index);\n            crate::pipes::init_process_fds(index, parent);\n            fence(Ordering::SeqCst);\n",
)

sub(
    """pub fn release(index: usize) {
    if index < MAX_PROCESSES {
        clear_linux_state(index);
        PROCESSES[index].state.store(FREE, Ordering::Release);
    }
}
""",
    """pub fn release(index: usize) {
    if index < MAX_PROCESSES {
        let flags = interrupts::irq_save();
        let guard = WAIT_LOCK.lock();
        clear_linux_state(index);
        PROCESSES[index].state.store(FREE, Ordering::Release);
        drop(guard);
        interrupts::irq_restore(flags);
    }
}
""",
)

sub(
    """pub fn mark_exit(index: usize, code: i32) {
    if index >= MAX_PROCESSES {
        return;
    }
    let process = &PROCESSES[index];
    if process.state.load(Ordering::Acquire) == RUNNING {
        process.exit_code.store(code, Ordering::Release);
        // Release open handles and surfaces before the slot can be observed.
        process.fds.store(0, Ordering::Release);
        release_surfaces(process.pid);
        let faulted = process.faulted.swap(false, Ordering::AcqRel);
        if faulted {
            let faults = process.faults.load(Ordering::Acquire);
            if crate::fault::fault_outcome(faults) == crate::fault::FaultOutcome::NotResponding {
                process.state.store(NOT_RESPONDING, Ordering::Release);
            } else {
                process.state.store(ZOMBIE, Ordering::Release);
            }
        } else {
            // Any non-fault exit ends a crash run in this slot.
            process.faults.store(0, Ordering::Release);
            process.state.store(ZOMBIE, Ordering::Release);
        }
    }
}
""",
    """pub fn mark_exit(index: usize, code: i32) {
    mark_exit_with_signal(index, code, 0);
}

pub fn mark_exit_with_signal(index: usize, code: i32, signal: u32) {
    if index >= MAX_PROCESSES {
        return;
    }
    let flags = interrupts::irq_save();
    let guard = WAIT_LOCK.lock();
    let process = &PROCESSES[index];
    let state = process.state.load(Ordering::Acquire);
    if state == RUNNING || state == STOPPED {
        process.exit_code.store(code, Ordering::Release);
        process.term_signal.store(signal, Ordering::Release);
        // Release open handles and surfaces before the slot can be observed.
        process.fds.store(0, Ordering::Release);
        release_surfaces(process.pid);
        let faulted = process.faulted.swap(false, Ordering::AcqRel);
        if faulted {
            let faults = process.faults.load(Ordering::Acquire);
            if crate::fault::fault_outcome(faults) == crate::fault::FaultOutcome::NotResponding {
                process.state.store(NOT_RESPONDING, Ordering::Release);
            } else {
                process.state.store(ZOMBIE, Ordering::Release);
            }
        } else {
            // Any non-fault exit ends a crash run in this slot.
            process.faults.store(0, Ordering::Release);
            process.state.store(ZOMBIE, Ordering::Release);
        }
    }
    drop(guard);
    interrupts::irq_restore(flags);
}
""",
)

sub(
    """pub fn index_for_pid(pid: u32) -> Option<usize> {
    if pid == 0 {
        return None;
    }
    let index = pid as usize - 1;
    (index < MAX_PROCESSES && PROCESSES[index].pid == pid && PROCESSES[index].state.load(Ordering::Acquire) != FREE)
        .then_some(index)
}

/// Wait for a direct child to become a zombie. Returns the child exit code, or
/// -1 for an invalid/foreign pid or a timeout. The slot is released only by
/// the parent, so a child never waits forever on a reused pid by accident.
pub fn wait(parent_pid: u32, child_pid: u32) -> i32 {
    let Some(index) = index_for_pid(child_pid) else {
        return -1;
    };
    if parent(index) != parent_pid {
        return -1;
    }
    let deadline = unsafe { core::arch::x86_64::_rdtsc() }
        + crate::cpu::info().tsc_hz.max(1) * 5; // 5 s
    while state(index) != ZOMBIE && state(index) != NOT_RESPONDING {
        if unsafe { core::arch::x86_64::_rdtsc() } > deadline {
            return -1;
        }
        // The syscall entered with IF=0. `idle` enables interrupts and halts
        // until the next timer, which lets the scheduler run the child.
        crate::interrupts::idle();
    }
    let code = exit_code(index);
    // The scheduler's idle reaper owns the address space. The process slot can
    // be released now; the pid cannot be observed by the parent after this.
    PROCESSES[index].state.store(FREE, Ordering::Release);
    code
}
""",
    """pub fn index_for_pid(pid: u32) -> Option<usize> {
    if pid == 0 {
        return None;
    }
    let index = pid as usize - 1;
    (index < MAX_PROCESSES && PROCESSES[index].pid == pid && PROCESSES[index].state.load(Ordering::Acquire) != FREE)
        .then_some(index)
}

pub fn set_state(index: usize, state: u8) {
    if index < MAX_PROCESSES {
        PROCESSES[index].state.store(state, Ordering::Release);
    }
}

pub fn thread_id(index: usize) -> u64 {
    if index >= MAX_PROCESSES {
        0
    } else {
        PROCESSES[index].thread_id.load(Ordering::Acquire)
    }
}

pub fn set_pending(index: usize, bits: u64) {
    if index < MAX_PROCESSES {
        PROCESSES[index].pending.fetch_or(bits, Ordering::AcqRel);
    }
}

pub fn clear_pending(index: usize, bits: u64) {
    if index < MAX_PROCESSES {
        PROCESSES[index].pending.fetch_and(!bits, Ordering::AcqRel);
    }
}

pub fn pending_mask(index: usize) -> u64 {
    if index >= MAX_PROCESSES {
        0
    } else {
        PROCESSES[index].pending.load(Ordering::Acquire)
    }
}

pub fn blocked_mask(index: usize) -> u64 {
    if index >= MAX_PROCESSES {
        0
    } else {
        PROCESSES[index].blocked.load(Ordering::Acquire)
    }
}

pub fn set_blocked_mask(index: usize, mask: u64) {
    if index < MAX_PROCESSES {
        PROCESSES[index].blocked.store(mask, Ordering::Release);
    }
}

pub fn ignored_mask(index: usize) -> u64 {
    if index >= MAX_PROCESSES {
        0
    } else {
        PROCESSES[index].ignored.load(Ordering::Acquire)
    }
}

pub fn set_ignored_mask(index: usize, mask: u64) {
    if index < MAX_PROCESSES {
        PROCESSES[index].ignored.store(mask, Ordering::Release);
    }
}

pub fn term_signal(index: usize) -> u32 {
    if index >= MAX_PROCESSES {
        0
    } else {
        PROCESSES[index].term_signal.load(Ordering::Acquire)
    }
}

fn find_child(parent_pid: u32, child_pid: i64) -> Option<usize> {
    for index in 0..MAX_PROCESSES {
        let process = &PROCESSES[index];
        if process.state.load(Ordering::Acquire) == FREE || process.parent != parent_pid {
            continue;
        }
        if child_pid > 0 && process.pid != child_pid as u32 {
            continue;
        }
        if child_pid < -1 {
            continue;
        }
        return Some(index);
    }
    None
}

/// Wait for a direct child to become a zombie. Returns the child exit code, or
/// -1 for an invalid/foreign pid or a timeout. The kernel-shell caller uses
/// pid 0 and keeps the bounded idle poll; a ring-3 parent blocks in the
/// scheduler and is woken by the child exit path.
pub fn wait(parent_pid: u32, child_pid: u32) -> i32 {
    if parent_pid == 0 {
        let Some(index) = index_for_pid(child_pid) else {
            return -1;
        };
        if parent(index) != parent_pid {
            return -1;
        }
        let deadline = unsafe { core::arch::x86_64::_rdtsc() }
            + crate::cpu::info().tsc_hz.max(1) * 5; // 5 s
        while state(index) != ZOMBIE && state(index) != NOT_RESPONDING {
            if unsafe { core::arch::x86_64::_rdtsc() } > deadline {
                return -1;
            }
            // The syscall entered with IF=0. `idle` enables interrupts and halts
            // until the next timer, which lets the scheduler run the child.
            crate::interrupts::idle();
        }
        let code = exit_code(index);
        PROCESSES[index].state.store(FREE, Ordering::Release);
        return code;
    }
    let child = child_pid as i64;
    loop {
        let flags = interrupts::irq_save();
        let guard = WAIT_LOCK.lock();
        let Some(index) = find_child(parent_pid, child) else {
            drop(guard);
            interrupts::irq_restore(flags);
            return -1;
        };
        let current = state(index);
        if current == ZOMBIE || current == NOT_RESPONDING {
            let code = exit_code(index);
            PROCESSES[index].state.store(FREE, Ordering::Release);
            drop(guard);
            interrupts::irq_restore(flags);
            return code;
        }
        if crate::signals::interrupt_pending() {
            drop(guard);
            interrupts::irq_restore(flags);
            return -1;
        }
        crate::sched::block_current();
        drop(guard);
        interrupts::irq_restore(flags);
        crate::sched::wait_blocked();
    }
}

/// `wait4(2)` for a ring-3 parent. Returns `(pid, wstatus)` on success, `(0, 0)`
/// for WNOHANG with a running child, or a negative errno in the first tuple
/// field. The status uses the Linux encoding: exit code in bits 8..15, or the
/// terminating signal in bits 0..6.
pub fn wait4_call(parent_pid: u32, child_pid: i64, options: u64) -> (i64, u32) {
    if options & !1 != 0 || child_pid < -1 {
        return (-22, 0);
    }
    loop {
        let flags = interrupts::irq_save();
        let guard = WAIT_LOCK.lock();
        let Some(index) = find_child(parent_pid, child_pid) else {
            drop(guard);
            interrupts::irq_restore(flags);
            return (-10, 0);
        };
        let current = state(index);
        if current == ZOMBIE || current == NOT_RESPONDING {
            let pid = PROCESSES[index].pid;
            let code = exit_code(index);
            let signal = term_signal(index);
            PROCESSES[index].state.store(FREE, Ordering::Release);
            drop(guard);
            interrupts::irq_restore(flags);
            let status = if signal != 0 {
                signal & 0x7f
            } else {
                ((code as u32) & 0xff) << 8
            };
            return (pid as i64, status);
        }
        if options & 1 != 0 {
            drop(guard);
            interrupts::irq_restore(flags);
            return (0, 0);
        }
        if crate::signals::interrupt_pending() {
            drop(guard);
            interrupts::irq_restore(flags);
            return (-4, 0);
        }
        crate::sched::block_current();
        drop(guard);
        interrupts::irq_restore(flags);
        crate::sched::wait_blocked();
    }
}
""",
)

if "<<<<<<<" in text or ">>>>>>>" in text:
    raise SystemExit("markers in output")
open("/tmp/pipes/pp_final.rs", "w", encoding="utf-8").write(text)
print("process.rs lines:", len(text.splitlines()))
