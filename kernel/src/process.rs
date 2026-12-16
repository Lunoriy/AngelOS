//! ANGEL PROCESS — process identity, parent/child links and exit state.
//!
//! A process owns one address space and currently one user thread. The
//! scheduler owns threads; this table owns the externally visible process
//! lifecycle. Slots are released only after a parent has waited (or after a
//! dedicated reaper in a later slice).

use core::sync::atomic::{fence, AtomicI32, AtomicU32, AtomicU64, AtomicU8, Ordering};

use crate::permissions::{Credentials, MAX_GROUPS, UMASK_DEFAULT};
use crate::{memmap, paging};

pub const MAX_PROCESSES: usize = 16;

pub const FREE: u8 = 0;
pub const RUNNING: u8 = 1;
pub const ZOMBIE: u8 = 2;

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
    pub groups: [AtomicU32; MAX_GROUPS],
    pub group_count: AtomicU8,
    pub umask: AtomicU32,
    pub thread_id: AtomicU64,
    pub next_mmap: AtomicU64,
    pub fds: AtomicU32,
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
            groups: [const { AtomicU32::new(0) }; MAX_GROUPS],
            group_count: AtomicU8::new(0),
            umask: AtomicU32::new(UMASK_DEFAULT as u32),
            thread_id: AtomicU64::new(0),
            next_mmap: AtomicU64::new(MMAP_BASE),
            fds: AtomicU32::new(0b111),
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
    allocate_credentials(parent, root, name, Credentials::from_uid_gid(uid, gid))
}

pub fn allocate_credentials(
    parent: u32,
    root: u64,
    name: &str,
    creds: Credentials,
) -> Option<usize> {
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
                (*slot).uid.store(creds.uid, Ordering::Release);
                (*slot).gid.store(creds.gid, Ordering::Release);
                (*slot).euid.store(creds.uid, Ordering::Release);
                (*slot).egid.store(creds.gid, Ordering::Release);
                let mut group = 0usize;
                while group < MAX_GROUPS {
                    (*slot).groups[group].store(0, Ordering::Release);
                    group += 1;
                }
                let limit = if creds.group_count > MAX_GROUPS {
                    MAX_GROUPS
                } else {
                    creds.group_count
                };
                group = 0usize;
                while group < limit {
                    (*slot).groups[group].store(creds.groups[group], Ordering::Release);
                    group += 1;
                }
                (*slot).group_count.store(limit as u8, Ordering::Release);
                (*slot).umask.store((creds.umask & 0o777) as u32, Ordering::Release);
                (*slot).thread_id.store(0, Ordering::Release);
                (*slot).next_mmap.store(MMAP_BASE, Ordering::Release);
                (*slot).fds.store(0b111, Ordering::Release);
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

pub fn set_thread(index: usize, thread_id: u64) {
    if index < MAX_PROCESSES {
        PROCESSES[index].thread_id.store(thread_id, Ordering::Release);
    }
}

pub fn mark_exit(index: usize, code: i32) {
    if index >= MAX_PROCESSES {
        return;
    }
    let process = &PROCESSES[index];
    if process.state.load(Ordering::Acquire) == RUNNING {
        process.exit_code.store(code, Ordering::Release);
        process.state.store(ZOMBIE, Ordering::Release);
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
            PROCESSES[index].euid.load(Ordering::Acquire),
            PROCESSES[index].egid.load(Ordering::Acquire),
        ))
    }
}

pub fn real_credentials(index: usize) -> Option<(u32, u32)> {
    if index >= MAX_PROCESSES {
        None
    } else {
        Some((
            PROCESSES[index].uid.load(Ordering::Acquire),
            PROCESSES[index].gid.load(Ordering::Acquire),
        ))
    }
}

fn read_credentials(index: usize, effective: bool) -> Option<Credentials> {
    let process = PROCESSES.get(index)?;
    let (uid, gid) = if effective {
        (
            process.euid.load(Ordering::Acquire),
            process.egid.load(Ordering::Acquire),
        )
    } else {
        (
            process.uid.load(Ordering::Acquire),
            process.gid.load(Ordering::Acquire),
        )
    };
    let mut groups = [0u32; MAX_GROUPS];
    let limit = (process.group_count.load(Ordering::Acquire) as usize).min(MAX_GROUPS);
    let mut index = 0usize;
    while index < limit {
        groups[index] = process.groups[index].load(Ordering::Acquire);
        index += 1;
    }
    Some(Credentials {
        uid,
        gid,
        groups,
        group_count: limit,
        umask: (process.umask.load(Ordering::Acquire) & 0o777) as u16,
    })
}

pub fn effective_credentials(index: usize) -> Option<Credentials> {
    read_credentials(index, true)
}

pub fn real_credentials_full(index: usize) -> Option<Credentials> {
    read_credentials(index, false)
}

pub fn current_credentials_full() -> Credentials {
    current_index()
        .and_then(effective_credentials)
        .unwrap_or_else(Credentials::root)
}

pub fn current_credentials() -> (u32, u32) {
    current_index()
        .and_then(credentials)
        .unwrap_or((0, 0))
}

pub fn set_groups(index: usize, groups: &[u32]) -> bool {
    if index >= MAX_PROCESSES {
        return false;
    }
    let process = &PROCESSES[index];
    let limit = groups.len().min(MAX_GROUPS);
    let mut position = 0usize;
    while position < limit {
        process.groups[position].store(groups[position], Ordering::Release);
        position += 1;
    }
    while position < MAX_GROUPS {
        process.groups[position].store(0, Ordering::Release);
        position += 1;
    }
    process
        .group_count
        .store(limit as u8, Ordering::Release);
    true
}

pub fn set_umask(index: usize, umask: u16) -> u16 {
    if index >= MAX_PROCESSES {
        return UMASK_DEFAULT;
    }
    let masked = (umask & 0o777) as u32;
    let previous = PROCESSES[index].umask.swap(masked, Ordering::AcqRel);
    (previous & 0o777) as u16
}

pub fn umask(index: usize) -> u16 {
    if index >= MAX_PROCESSES {
        return UMASK_DEFAULT;
    }
    (PROCESSES[index].umask.load(Ordering::Acquire) & 0o777) as u16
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
    while state(index) != ZOMBIE {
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
            uid: process.euid.load(Ordering::Acquire),
            gid: process.egid.load(Ordering::Acquire),
            name: process.name,
        };
        count += 1;
    }
    count
}
