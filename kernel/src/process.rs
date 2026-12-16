//! ANGEL PROCESS — process identity, parent/child links, signal state and exit.
//!
//! A process owns one address space and one user thread. The scheduler owns
//! threads; this table owns the externally visible process lifecycle. Slots
//! are released only after a parent has waited (or after a dedicated reaper in
//! a later slice).

use core::sync::atomic::{fence, AtomicI32, AtomicU32, AtomicU64, AtomicU8, Ordering};

use crate::interrupts;
use crate::sync::SpinLock;
use crate::{memmap, paging};

pub const MAX_PROCESSES: usize = 16;

pub const FREE: u8 = 0;
pub const RUNNING: u8 = 1;
pub const ZOMBIE: u8 = 2;
pub const STOPPED: u8 = 3;

#[repr(C)]
pub struct Process {
    pub pid: u32,
    pub parent: u32,
    pub state: AtomicU8,
    pub exit_code: AtomicI32,
    pub term_signal: AtomicU32,
    pub pending: AtomicU64,
    pub blocked: AtomicU64,
    pub ignored: AtomicU64,
    pub root: AtomicU64,
    pub uid: AtomicU32,
    pub gid: AtomicU32,
    pub thread_id: AtomicU64,
    pub next_mmap: AtomicU64,
    pub name: [u8; 16],
}

impl Process {
    const fn empty() -> Self {
        Self {
            pid: 0,
            parent: 0,
            state: AtomicU8::new(FREE),
            exit_code: AtomicI32::new(0),
            term_signal: AtomicU32::new(0),
            pending: AtomicU64::new(0),
            blocked: AtomicU64::new(0),
            ignored: AtomicU64::new(0),
            root: AtomicU64::new(0),
            uid: AtomicU32::new(0),
            gid: AtomicU32::new(0),
            thread_id: AtomicU64::new(0),
            next_mmap: AtomicU64::new(MMAP_BASE),
            name: [0; 16],
        }
    }

    pub fn name_str(&self) -> &str {
        let end = self.name.iter().position(|byte| *byte == 0).unwrap_or(self.name.len());
        core::str::from_utf8(&self.name[..end]).unwrap_or("?")
    }
}

static PROCESSES: [Process; MAX_PROCESSES] = [const { Process::empty() }; MAX_PROCESSES];
static WAIT_LOCK: SpinLock<()> = SpinLock::new(());

pub fn allocate(parent: u32, root: u64, name: &str, uid: u32, gid: u32) -> Option<usize> {
    for (index, process) in PROCESSES.iter().enumerate() {
        if process
            .state
            .compare_exchange(FREE, RUNNING, Ordering::AcqRel, Ordering::Acquire)
            .is_ok()
        {
            // SAFETY: this slot is exclusively reserved by the CAS above. The
            // process table is static; the fields are atomics or write-once
            // plain integers before publication to a thread.
            unsafe {
                let slot = process as *const Process as *mut Process;
                (*slot).pid = (index + 1) as u32;
                (*slot).parent = parent;
                (*slot).exit_code.store(0, Ordering::Release);
                (*slot).term_signal.store(0, Ordering::Release);
                (*slot).pending.store(0, Ordering::Release);
                (*slot).blocked.store(0, Ordering::Release);
                (*slot).ignored.store(0, Ordering::Release);
                (*slot).root.store(root, Ordering::Release);
                (*slot).uid.store(uid, Ordering::Release);
                (*slot).gid.store(gid, Ordering::Release);
                (*slot).thread_id.store(0, Ordering::Release);
                (*slot).next_mmap.store(MMAP_BASE, Ordering::Release);
                (*slot).name = [0; 16];
                let bytes = name.as_bytes();
                let count = bytes.len().min(15);
                for offset in 0..count {
                    (*slot).name[offset] = bytes[offset];
                }
            }
            crate::pipes::init_process_fds(index, parent);
            fence(Ordering::SeqCst);
            return Some(index);
        }
    }
    None
}

pub fn release(index: usize) {
    if index < MAX_PROCESSES {
        let flags = interrupts::irq_save();
        let guard = WAIT_LOCK.lock();
        PROCESSES[index].state.store(FREE, Ordering::Release);
        drop(guard);
        interrupts::irq_restore(flags);
    }
}

pub fn set_thread(index: usize, thread_id: u64) {
    if index < MAX_PROCESSES {
        PROCESSES[index].thread_id.store(thread_id, Ordering::Release);
    }
}

pub fn thread_id(index: usize) -> u64 {
    if index >= MAX_PROCESSES {
        0
    } else {
        PROCESSES[index].thread_id.load(Ordering::Acquire)
    }
}

pub fn set_state(index: usize, state: u8) {
    if index < MAX_PROCESSES {
        PROCESSES[index].state.store(state, Ordering::Release);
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

pub fn mark_exit(index: usize, code: i32) {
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
        process.state.store(ZOMBIE, Ordering::Release);
    }
    drop(guard);
    interrupts::irq_restore(flags);
}

pub fn pid(index: usize) -> u32 {
    if index >= MAX_PROCESSES {
        0
    } else {
        PROCESSES[index].pid
    }
}

pub fn parent(index: usize) -> u32 {
    if index >= MAX_PROCESSES {
        0
    } else {
        PROCESSES[index].parent
    }
}

pub fn root(index: usize) -> u64 {
    if index >= MAX_PROCESSES {
        0
    } else {
        PROCESSES[index].root.load(Ordering::Acquire)
    }
}

pub fn credentials(index: usize) -> Option<(u32, u32)> {
    if index >= MAX_PROCESSES {
        None
    } else {
        Some((
            PROCESSES[index].uid.load(Ordering::Acquire),
            PROCESSES[index].gid.load(Ordering::Acquire),
        ))
    }
}

pub fn current_credentials() -> (u32, u32) {
    current_index()
        .and_then(credentials)
        .unwrap_or((0, 0))
}

pub fn state(index: usize) -> u8 {
    if index >= MAX_PROCESSES {
        FREE
    } else {
        PROCESSES[index].state.load(Ordering::Acquire)
    }
}

pub fn exit_code(index: usize) -> i32 {
    if index >= MAX_PROCESSES {
        -1
    } else {
        PROCESSES[index].exit_code.load(Ordering::Acquire)
    }
}

pub fn index_for_pid(pid: u32) -> Option<usize> {
    if pid == 0 {
        return None;
    }
    let index = pid as usize - 1;
    (index < MAX_PROCESSES
        && PROCESSES[index].pid == pid
        && PROCESSES[index].state.load(Ordering::Acquire) != FREE)
        .then_some(index)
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
        while state(index) != ZOMBIE {
            if unsafe { core::arch::x86_64::_rdtsc() } > deadline {
                return -1;
            }
            // The syscall entered with IF=0. `idle` enables interrupts and
            // halts until the next timer, which lets the scheduler run the child.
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
        if state(index) == ZOMBIE {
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
        if state(index) == ZOMBIE {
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

/// First address the per-process mmap cursor hands out. It must sit inside the
/// user window and above the user stack (paging::USER_STACK_TOP). The old fixed
/// value 0x6000_0000 was inside the previous 1 GiB window; it is now derived
/// from the window constants so the two cannot drift apart again.
const MMAP_BASE: u64 = paging::USER_STACK_TOP + 0x0100_0000;

/// Anonymous private mapping. The process's bump cursor starts above the ELF
/// image and user stack; mappings are page-aligned, zero-filled and never W+X.
pub fn mmap(index: usize, length: u64, protection: u64) -> Option<u64> {
    if index >= MAX_PROCESSES || length == 0 || length > 64 * 1024 * 1024 {
        return None;
    }
    let writable = protection & 2 != 0;
    let executable = protection & 4 != 0;
    if writable && executable {
        return None;
    }
    let root = root(index);
    if root == 0 {
        return None;
    }
    let size = (length + memmap::PAGE_SIZE - 1) & !(memmap::PAGE_SIZE - 1);
    let start = {
        let cursor = PROCESSES[index].next_mmap.load(Ordering::Acquire);
        (cursor + memmap::PAGE_SIZE - 1) & !(memmap::PAGE_SIZE - 1)
    };
    let Some(end) = start.checked_add(size) else {
        return None;
    };
    if start < paging::USER_BASE || end > paging::USER_LIMIT {
        return None;
    }
    let mut page = start;
    while page < end {
        let Some(frame) = memmap::alloc_zeroed_frame() else {
            // Roll back every page already mapped in this call.
            let mut undo = start;
            while undo < page {
                if let Some(physical) = paging::translate_in(root, undo) {
                    let _ = paging::unmap_user_page(root, undo);
                    memmap::free_frames(physical & !(memmap::PAGE_SIZE - 1), 1);
                }
                undo += memmap::PAGE_SIZE;
            }
            return None;
        };
        if !paging::map_user_page(root, page, frame, writable, executable) {
            memmap::free_frames(frame, 1);
            let mut undo = start;
            while undo < page {
                if let Some(physical) = paging::translate_in(root, undo) {
                    let _ = paging::unmap_user_page(root, undo);
                    memmap::free_frames(physical & !(memmap::PAGE_SIZE - 1), 1);
                }
                undo += memmap::PAGE_SIZE;
            }
            return None;
        }
        page += memmap::PAGE_SIZE;
    }
    PROCESSES[index].next_mmap.store(end, Ordering::Release);
    Some(start)
}

pub fn munmap(index: usize, address: u64, length: u64) -> u64 {
    if index >= MAX_PROCESSES || address % memmap::PAGE_SIZE != 0 || length == 0 {
        return u64::MAX;
    }
    let root = root(index);
    if root == 0 {
        return u64::MAX;
    }
    let size = (length + memmap::PAGE_SIZE - 1) & !(memmap::PAGE_SIZE - 1);
    let Some(end) = address.checked_add(size) else {
        return u64::MAX;
    };
    if address < paging::USER_BASE || end > paging::USER_LIMIT {
        return u64::MAX;
    }
    let mut page = address;
    while page < end {
        let Some(physical) = paging::translate_in(root, page) else {
            return u64::MAX;
        };
        if !paging::unmap_user_page(root, page) {
            return u64::MAX;
        }
        memmap::free_frames(physical & !(memmap::PAGE_SIZE - 1), 1);
        page += memmap::PAGE_SIZE;
    }
    0
}

pub fn current_pid() -> u32 {
    let thread = crate::sched::current_thread();
    if thread.is_null() {
        return 0;
    }
    // SAFETY: the scheduler owns the live Thread pointer for the current CPU.
    unsafe { pid((*thread).process) }
}

pub fn current_index() -> Option<usize> {
    let thread = crate::sched::current_thread();
    if thread.is_null() {
        return None;
    }
    let index = unsafe { (*thread).process };
    (index < MAX_PROCESSES).then_some(index)
}

/// Stable, C-compatible process snapshot used by the user-space `ps` command.
/// The kernel copies this array into a validated user buffer; it never hands
/// out pointers into the process table.
#[repr(C)]
#[derive(Clone, Copy)]
pub struct Info {
    pub pid: u32,
    pub parent: u32,
    pub state: u32,
    pub uid: u32,
    pub gid: u32,
    pub name: [u8; 16],
}

pub fn snapshot(out: &mut [Info]) -> usize {
    let mut count = 0usize;
    for index in 0..MAX_PROCESSES {
        if count == out.len() {
            break;
        }
        let process = &PROCESSES[index];
        let state = process.state.load(Ordering::Acquire);
        if state == FREE {
            continue;
        }
        out[count] = Info {
            pid: process.pid,
            parent: process.parent,
            state: state as u32,
            uid: process.uid.load(Ordering::Acquire),
            gid: process.gid.load(Ordering::Acquire),
            name: process.name,
        };
        count += 1;
    }
    count
}
