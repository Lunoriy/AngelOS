//! ANGEL PROCESS — process identity, parent/child links and exit state.
//!
//! A process owns one address space and currently one user thread. The
//! scheduler owns threads; this table owns the externally visible process
//! lifecycle. Slots are released only after a parent has waited (or after a
//! dedicated reaper in a later slice).

use core::sync::atomic::{fence, AtomicBool, AtomicI32, AtomicU32, AtomicU64, AtomicU8, Ordering};

use crate::procenv::{Credentials, CwdPath, EnvBlock, ENV_ENTRY_MAX, ENV_MAX};
use crate::sync::SpinLock;
use crate::{memmap, paging};

pub const MAX_PROCESSES: usize = 16;

pub const FREE: u8 = 0;
pub const RUNNING: u8 = 1;
pub const ZOMBIE: u8 = 2;
pub const NOT_RESPONDING: u8 = crate::fault::NOT_RESPONDING_STATE;

#[repr(C)]
pub struct Process {
    pub pid: u32,
    pub parent: u32,
    pub state: AtomicU8,
    pub exit_code: AtomicI32,
    pub root: AtomicU64,
    pub uid: AtomicU32,
    pub gid: AtomicU32,
    pub euid: AtomicU32,
    pub egid: AtomicU32,
    pub cwd: SpinLock<CwdPath>,
    pub env: SpinLock<EnvBlock>,
    pub thread_id: AtomicU64,
    pub next_mmap: AtomicU64,
    pub fds: AtomicU32,
    /// Faults counted in this process slot. Kept across slot reuse until a
    /// clean exit, so a repeated crash in the same slot becomes not responding.
    pub faults: AtomicU32,
    faulted: AtomicBool,
    pub name: [u8; 16],
}

impl Process {
    const fn empty() -> Self {
        Self {
            pid: 0,
            parent: 0,
            state: AtomicU8::new(FREE),
            exit_code: AtomicI32::new(0),
            root: AtomicU64::new(0),
            uid: AtomicU32::new(0),
            gid: AtomicU32::new(0),
            euid: AtomicU32::new(0),
            egid: AtomicU32::new(0),
            cwd: SpinLock::new(CwdPath::root()),
            env: SpinLock::new(EnvBlock::new()),
            thread_id: AtomicU64::new(0),
            next_mmap: AtomicU64::new(MMAP_BASE),
            fds: AtomicU32::new(0b111),
            faults: AtomicU32::new(0),
            faulted: AtomicBool::new(false),
            name: [0; 16],
        }
    }

    pub fn name_str(&self) -> &str {
        let end = self.name.iter().position(|byte| *byte == 0).unwrap_or(self.name.len());
        core::str::from_utf8(&self.name[..end]).unwrap_or("?")
    }
}

static PROCESSES: [Process; MAX_PROCESSES] = [const { Process::empty() }; MAX_PROCESSES];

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
                (*slot).root.store(root, Ordering::Release);
                (*slot).uid.store(uid, Ordering::Release);
                (*slot).gid.store(gid, Ordering::Release);
                (*slot).euid.store(uid, Ordering::Release);
                (*slot).egid.store(gid, Ordering::Release);
                (*slot).cwd.lock().reset_root();
                (*slot).env.lock().clear();
                (*slot).thread_id.store(0, Ordering::Release);
                (*slot).next_mmap.store(MMAP_BASE, Ordering::Release);
                (*slot).fds.store(0b111, Ordering::Release);
                (*slot).faulted.store(false, Ordering::Release);
                (*slot).name = [0; 16];
                let bytes = name.as_bytes();
                let count = bytes.len().min(15);
                for offset in 0..count {
                    (*slot).name[offset] = bytes[offset];
                }
            }
            fence(Ordering::SeqCst);
            return Some(index);
        }
    }
    None
}

pub fn fd_open(index: usize, fd: u64) -> bool {
    if index >= MAX_PROCESSES || fd > 2 {
        return false;
    }
    PROCESSES[index].fds.load(Ordering::Acquire) & (1 << fd) != 0
}

pub fn close_fd(index: usize, fd: u64) -> bool {
    if index >= MAX_PROCESSES || fd > 2 {
        return false;
    }
    let bit = 1u32 << fd;
    let previous = PROCESSES[index].fds.fetch_and(!bit, Ordering::AcqRel);
    previous & bit != 0
}

pub fn release(index: usize) {
    if index < MAX_PROCESSES {
        PROCESSES[index].state.store(FREE, Ordering::Release);
    }
}

const MAX_PROCESS_SURFACES: usize = 32;
static PROCESS_SURFACES: [AtomicU64; MAX_PROCESS_SURFACES] =
    [const { AtomicU64::new(0) }; MAX_PROCESS_SURFACES];

/// Record a compositor surface id for a process so exit or a fault can remove
/// every surface that process left behind.
pub fn register_surface(pid: u32, surface: u32) -> bool {
    if pid == 0 || surface == 0 {
        return false;
    }
    let packed = ((pid as u64) << 32) | surface as u64;
    for slot in PROCESS_SURFACES.iter() {
        if slot
            .compare_exchange(0, packed, Ordering::AcqRel, Ordering::Acquire)
            .is_ok()
        {
            return true;
        }
    }
    false
}

/// Release all compositor surfaces owned by `pid`. Called by the existing exit
/// cleanup path for both normal exits and ring-3 faults.
pub fn release_surfaces(pid: u32) -> usize {
    if pid == 0 {
        return 0;
    }
    let mut removed = 0usize;
    let mut compositor = crate::gfx::platform::compositor();
    for slot in PROCESS_SURFACES.iter() {
        let packed = slot.load(Ordering::Acquire);
        if packed == 0 || (packed >> 32) as u32 != pid {
            continue;
        }
        let surface = packed as u32;
        slot.store(0, Ordering::Release);
        if let Some(compositor) = compositor.as_mut() {
            if compositor.remove_surface(surface) {
                removed += 1;
            }
        }
    }
    removed
}

pub fn set_thread(index: usize, thread_id: u64) {
    if index < MAX_PROCESSES {
        PROCESSES[index].thread_id.store(thread_id, Ordering::Release);
    }
}

/// Count a ring-3 fault for this process slot and return the new total.
pub fn record_fault(index: usize) -> u32 {
    if index >= MAX_PROCESSES {
        return 1;
    }
    let process = &PROCESSES[index];
    process.faulted.store(true, Ordering::Release);
    process.faults.fetch_add(1, Ordering::AcqRel) + 1
}

pub fn fault_count(index: usize) -> u32 {
    if index >= MAX_PROCESSES {
        0
    } else {
        PROCESSES[index].faults.load(Ordering::Acquire)
    }
}

pub fn mark_exit(index: usize, code: i32) {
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

pub fn current_credentials_all() -> Credentials {
    let Some(index) = current_index() else {
        return Credentials::root();
    };
    let process = &PROCESSES[index];
    Credentials {
        uid: process.uid.load(Ordering::Acquire),
        euid: process.euid.load(Ordering::Acquire),
        gid: process.gid.load(Ordering::Acquire),
        egid: process.egid.load(Ordering::Acquire),
    }
}

pub fn set_environment(index: usize, entries: &[&[u8]]) -> bool {
    if index >= MAX_PROCESSES {
        return false;
    }
    let mut env = PROCESSES[index].env.lock();
    env.clear();
    for entry in entries {
        if !env.set_bytes(entry) {
            env.clear();
            return false;
        }
    }
    true
}

pub fn environment_for_pid(
    pid: u32,
    out: &mut [[u8; ENV_ENTRY_MAX]; ENV_MAX],
) -> usize {
    match index_for_pid(pid) {
        Some(index) => PROCESSES[index].env.lock().snapshot(out),
        None => 0,
    }
}

pub fn inherit_cwd(parent_pid: u32, child_index: usize) {
    if child_index >= MAX_PROCESSES {
        return;
    }
    if let Some(parent_index) = index_for_pid(parent_pid) {
        let cwd = *PROCESSES[parent_index].cwd.lock();
        *PROCESSES[child_index].cwd.lock() = cwd;
    }
}

pub fn current_cwd() -> CwdPath {
    match current_index() {
        Some(index) => *PROCESSES[index].cwd.lock(),
        None => CwdPath::root(),
    }
}

pub fn set_current_cwd(cwd: &CwdPath) -> bool {
    match current_index() {
        Some(index) => {
            *PROCESSES[index].cwd.lock() = *cwd;
            true
        }
        None => false,
    }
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
