//! ANGEL PROCESS — process identity, parent/child links and exit state.
//!
//! A process owns one address space and currently one user thread. The
//! scheduler owns threads; this table owns the externally visible process
//! lifecycle. Slots are released only after a parent has waited (or after a
//! dedicated reaper in a later slice).

use alloc::string::String;
use core::sync::atomic::{fence, AtomicBool, AtomicI32, AtomicU32, AtomicU64, AtomicU8, Ordering};

use crate::linux_syscall::{self, FdKind, FdTable, MAX_FDS};
use crate::sync::SpinLock;
use crate::{memmap, paging};

pub const MAX_PROCESSES: usize = 16;
pub const MAX_THREADS_PER_PROCESS: u32 = 16;

/// Per-process working directory. Cloned threads share the process state, so
/// they see the same path and a future chdir changes it for the whole group.
pub struct ProcessCwd {
    len: u8,
    bytes: [u8; 128],
}

impl ProcessCwd {
    pub const fn root() -> Self {
        let mut bytes = [0u8; 128];
        bytes[0] = b'/';
        Self { len: 1, bytes }
    }

    pub fn set(&mut self, path: &str) {
        let copy = path.as_bytes();
        let count = copy.len().min(self.bytes.len());
        self.bytes[..count].copy_from_slice(&copy[..count]);
        self.len = count as u8;
    }

    pub fn as_str(&self) -> &str {
        let end = (self.len as usize).min(self.bytes.len());
        core::str::from_utf8(&self.bytes[..end]).unwrap_or("/")
    }
}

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
    pub thread_id: AtomicU64,
    /// Live threads in this process. The process dies when the last one exits.
    pub threads: AtomicU32,
    /// Set by tgkill(SIGKILL), exit_group or a sibling thread fault.
    pub kill_requested: AtomicBool,
    /// True when exit_group initiated the teardown; the group exit code wins.
    pub group_exit: AtomicBool,
    pub cwd: SpinLock<ProcessCwd>,
    pub next_mmap: AtomicU64,
    pub fds: AtomicU32,
    /// 0 for the native AngelOS ABI, 1 for the Linux x86-64 ABI.
    pub linux: AtomicU8,
    /// Linux descriptors: 0/1/2 console, other slots VFS files.
    pub linux_fds: FdTable,
    /// Current program break of the Linux heap window.
    pub brk: AtomicU64,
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
            thread_id: AtomicU64::new(0),
            threads: AtomicU32::new(0),
            kill_requested: AtomicBool::new(false),
            group_exit: AtomicBool::new(false),
            cwd: SpinLock::new(ProcessCwd::root()),
            next_mmap: AtomicU64::new(MMAP_BASE),
            fds: AtomicU32::new(0b111),
            linux: AtomicU8::new(0),
            linux_fds: FdTable::console(),
            brk: AtomicU64::new(BRK_BASE),
            name: [0; 16],
        }
    }

    pub fn name_str(&self) -> &str {
        let end = self.name.iter().position(|byte| *byte == 0).unwrap_or(self.name.len());
        core::str::from_utf8(&self.name[..end]).unwrap_or("?")
    }
}

static PROCESSES: [Process; MAX_PROCESSES] = [const { Process::empty() }; MAX_PROCESSES];

/// One open VFS file or directory behind a Linux descriptor.
struct OpenFile {
    path: String,
    is_dir: bool,
}

static LINUX_OPEN: SpinLock<[Option<OpenFile>; MAX_PROCESSES * MAX_FDS]> =
    SpinLock::new([const { None }; MAX_PROCESSES * MAX_FDS]);

/// Anonymous private mappings created through Linux mmap. munmap accepts only
/// a range that matches one complete entry.
const MAX_LINUX_MAPS: usize = 32;
static LINUX_MAPS: SpinLock<[Option<(u64, u64)>; MAX_PROCESSES * MAX_LINUX_MAPS]> =
    SpinLock::new([None; MAX_PROCESSES * MAX_LINUX_MAPS]);

fn linux_slot(index: usize, fd: u64) -> Option<usize> {
    if index < MAX_PROCESSES && fd < MAX_FDS as u64 {
        Some(index * MAX_FDS + fd as usize)
    } else {
        None
    }
}

fn clear_linux_open(index: usize) {
    let base = index * MAX_FDS;
    let mut open = LINUX_OPEN.lock();
    for slot in &mut open[base..base + MAX_FDS] {
        *slot = None;
    }
}

fn clear_linux_maps(index: usize) {
    let base = index * MAX_LINUX_MAPS;
    let mut maps = LINUX_MAPS.lock();
    for slot in &mut maps[base..base + MAX_LINUX_MAPS] {
        *slot = None;
    }
}

fn clear_linux_state(index: usize) {
    clear_linux_open(index);
    clear_linux_maps(index);
}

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
                (*slot).thread_id.store(0, Ordering::Release);
                (*slot).threads.store(1, Ordering::Release);
                (*slot).kill_requested.store(false, Ordering::Release);
                (*slot).group_exit.store(false, Ordering::Release);
                (*slot).cwd.lock().set("/");
                (*slot).next_mmap.store(MMAP_BASE, Ordering::Release);
                (*slot).fds.store(0b111, Ordering::Release);
                (*slot).linux.store(0, Ordering::Release);
                (*slot).linux_fds.reset_console();
                (*slot).brk.store(BRK_BASE, Ordering::Release);
                (*slot).name = [0; 16];
                let bytes = name.as_bytes();
                let count = bytes.len().min(15);
                for offset in 0..count {
                    (*slot).name[offset] = bytes[offset];
                }
            }
            clear_linux_state(index);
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

/// Select the Linux x86-64 system call table for this process.
pub fn set_linux_abi(index: usize, enabled: bool) {
    if index < MAX_PROCESSES {
        PROCESSES[index]
            .linux
            .store(enabled as u8, Ordering::Release);
    }
}

pub fn uses_linux(index: usize) -> bool {
    index < MAX_PROCESSES && PROCESSES[index].linux.load(Ordering::Acquire) != 0
}

/// Descriptor kind in the Linux table: 0 is console input, 1 and 2 are console
/// output, other open slots are files. Unknown or closed descriptors report
/// `FdKind::Closed`.
pub fn linux_fd(index: usize, fd: u64) -> FdKind {
    if index >= MAX_PROCESSES {
        FdKind::Closed
    } else {
        PROCESSES[index].linux_fds.kind(fd)
    }
}

pub fn linux_fd_flags(index: usize, fd: u64) -> u32 {
    if index >= MAX_PROCESSES {
        0
    } else {
        PROCESSES[index].linux_fds.flags(fd)
    }
}

pub fn linux_fd_offset(index: usize, fd: u64) -> u64 {
    if index >= MAX_PROCESSES {
        0
    } else {
        PROCESSES[index].linux_fds.offset(fd)
    }
}

pub fn linux_fd_set_offset(index: usize, fd: u64, offset: u64) -> bool {
    index < MAX_PROCESSES && PROCESSES[index].linux_fds.set_offset(fd, offset)
}

/// Allocate the lowest closed Linux descriptor to a file.
pub fn linux_fd_alloc(index: usize, flags: u32) -> Option<u64> {
    if index >= MAX_PROCESSES {
        None
    } else {
        PROCESSES[index].linux_fds.allocate(flags)
    }
}

/// Close a Linux descriptor and drop its open file, if any.
pub fn linux_fd_close(index: usize, fd: u64) -> bool {
    if index >= MAX_PROCESSES {
        return false;
    }
    let closed = PROCESSES[index].linux_fds.close(fd);
    if closed {
        if let Some(slot) = linux_slot(index, fd) {
            LINUX_OPEN.lock()[slot] = None;
        }
    }
    closed
}

/// Bind a path to an allocated descriptor slot.
pub fn linux_open_store(index: usize, fd: u64, path: &str, is_dir: bool) -> bool {
    let Some(slot) = linux_slot(index, fd) else {
        return false;
    };
    LINUX_OPEN.lock()[slot] = Some(OpenFile {
        path: String::from(path),
        is_dir,
    });
    true
}

/// Path and directory flag behind an open Linux descriptor.
pub fn linux_open_get(index: usize, fd: u64) -> Option<(String, bool)> {
    let slot = linux_slot(index, fd)?;
    LINUX_OPEN.lock()[slot]
        .as_ref()
        .map(|file| (file.path.clone(), file.is_dir))
}

/// Linux mmap(2): anonymous private memory only. The address comes from the
/// per-process bump cursor; the range is recorded so munmap can require a
/// complete mapping.
pub fn linux_mmap(index: usize, length: u64, prot: u64) -> Result<u64, i64> {
    if index >= MAX_PROCESSES {
        return Err(linux_syscall::ENOMEM);
    }
    if length == 0 || prot & !7 != 0 {
        return Err(linux_syscall::EINVAL);
    }
    let writable = prot & 2 != 0;
    let executable = prot & 4 != 0;
    if writable && executable {
        return Err(linux_syscall::EINVAL);
    }
    let slot = {
        let maps = LINUX_MAPS.lock();
        let base = index * MAX_LINUX_MAPS;
        (base..base + MAX_LINUX_MAPS)
            .find(|slot| maps[*slot].is_none())
            .ok_or(linux_syscall::ENOMEM)?
    };
    let Some(address) = mmap(index, length, prot) else {
        return Err(linux_syscall::ENOMEM);
    };
    let size = (length + memmap::PAGE_SIZE - 1) & !(memmap::PAGE_SIZE - 1);
    let end = address.checked_add(size).ok_or(linux_syscall::ENOMEM)?;
    LINUX_MAPS.lock()[slot] = Some((address, end));
    Ok(address)
}

/// Linux munmap(2): unmap one complete recorded mapping. A range that is only
/// part of a mapping, or no mapping at all, returns -EINVAL and changes nothing.
pub fn linux_munmap(index: usize, address: u64, length: u64) -> Result<(), i64> {
    if index >= MAX_PROCESSES || address % memmap::PAGE_SIZE != 0 || length == 0 {
        return Err(linux_syscall::EINVAL);
    }
    let Some(size) = length
        .checked_add(memmap::PAGE_SIZE - 1)
        .map(|value| value & !(memmap::PAGE_SIZE - 1))
    else {
        return Err(linux_syscall::EINVAL);
    };
    let Some(end) = address.checked_add(size) else {
        return Err(linux_syscall::EINVAL);
    };
    let root = root(index);
    if root == 0 {
        return Err(linux_syscall::EINVAL);
    }
    let mut maps = LINUX_MAPS.lock();
    let base = index * MAX_LINUX_MAPS;
    let slot = (base..base + MAX_LINUX_MAPS)
        .find(|slot| maps[*slot] == Some((address, end)))
        .ok_or(linux_syscall::EINVAL)?;
    let mut page = address;
    while page < end {
        if paging::translate_in(root, page).is_none() {
            return Err(linux_syscall::EINVAL);
        }
        page += memmap::PAGE_SIZE;
    }
    unmap_user_pages(root, address, end);
    maps[slot] = None;
    Ok(())
}

pub fn release(index: usize) {
    if index >= MAX_PROCESSES {
        return;
    }
    if PROCESSES[index].state.load(Ordering::Acquire) == FREE {
        return;
    }
    clear_linux_state(index);
    PROCESSES[index].threads.store(0, Ordering::Release);
    PROCESSES[index].kill_requested.store(false, Ordering::Release);
    PROCESSES[index].group_exit.store(false, Ordering::Release);
    let root = PROCESSES[index].root.swap(0, Ordering::AcqRel);
    PROCESSES[index].state.store(FREE, Ordering::Release);
    if root != 0 {
        paging::destroy_user_root(root);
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

/// Reserve a thread slot in a live process. Fails once the process is leaving
/// or the per-process thread limit is reached.
pub fn add_thread(index: usize) -> bool {
    if index >= MAX_PROCESSES || PROCESSES[index].state.load(Ordering::Acquire) != RUNNING {
        return false;
    }
    let process = &PROCESSES[index];
    loop {
        let count = process.threads.load(Ordering::Acquire);
        if count == 0 || count >= MAX_THREADS_PER_PROCESS {
            return false;
        }
        if process
            .threads
            .compare_exchange(count, count + 1, Ordering::AcqRel, Ordering::Acquire)
            .is_ok()
        {
            return true;
        }
    }
}

/// Undo a reservation when the scheduler could not publish the child thread.
pub fn cancel_thread(index: usize) {
    if index >= MAX_PROCESSES {
        return;
    }
    let process = &PROCESSES[index];
    loop {
        let count = process.threads.load(Ordering::Acquire);
        if count == 0 {
            return;
        }
        if process
            .threads
            .compare_exchange(count, count - 1, Ordering::AcqRel, Ordering::Acquire)
            .is_ok()
        {
            return;
        }
    }
}

/// Mark a thread's exit. The last thread turns the process into a zombie and
/// transfers the address-space root to the caller for deferred destruction.
pub fn thread_exit(index: usize, thread_code: i32) -> u64 {
    if index >= MAX_PROCESSES {
        return 0;
    }
    let process = &PROCESSES[index];
    let last = loop {
        let count = process.threads.load(Ordering::Acquire);
        if count == 0 {
            return 0;
        }
        if count == 1 {
            if process
                .threads
                .compare_exchange(1, 0, Ordering::AcqRel, Ordering::Acquire)
                .is_ok()
            {
                break true;
            }
        } else if process
            .threads
            .compare_exchange(count, count - 1, Ordering::AcqRel, Ordering::Acquire)
            .is_ok()
        {
            break false;
        }
    };
    if !last {
        return 0;
    }
    let code = if process.group_exit.load(Ordering::Acquire) {
        process.exit_code.load(Ordering::Acquire)
    } else {
        process.exit_code.store(thread_code, Ordering::Release);
        thread_code
    };
    let _ = code;
    if process.state.load(Ordering::Acquire) == RUNNING {
        process.state.store(ZOMBIE, Ordering::Release);
    }
    process.root.swap(0, Ordering::AcqRel)
}

pub fn thread_count(index: usize) -> u32 {
    if index >= MAX_PROCESSES {
        0
    } else {
        PROCESSES[index].threads.load(Ordering::Acquire)
    }
}

pub fn request_kill(index: usize, code: i32) {
    if index < MAX_PROCESSES {
        let process = &PROCESSES[index];
        process.exit_code.store(code, Ordering::Release);
        process.group_exit.store(true, Ordering::Release);
        process.kill_requested.store(true, Ordering::Release);
    }
}

pub fn kill_requested(index: usize) -> bool {
    index < MAX_PROCESSES && PROCESSES[index].kill_requested.load(Ordering::Acquire)
}

pub fn is_group_exit(index: usize) -> bool {
    index < MAX_PROCESSES && PROCESSES[index].group_exit.load(Ordering::Acquire)
}

static NEXT_TID: AtomicU64 = AtomicU64::new(100);

pub fn allocate_tid() -> u64 {
    NEXT_TID.fetch_add(1, Ordering::AcqRel)
}

pub fn set_cwd(index: usize, path: &str) {
    if index < MAX_PROCESSES {
        PROCESSES[index].cwd.lock().set(path);
    }
}

pub fn cwd(index: usize) -> String {
    if index >= MAX_PROCESSES {
        return String::from("/");
    }
    String::from(PROCESSES[index].cwd.lock().as_str())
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
    // The scheduler's idle reaper owns the last thread's stack and address
    // space. The process slot can be released now; the parent cannot observe
    // the pid after this. On a spawn failure the root is still here, so
    // release also covers that cleanup path.
    release(index);
    code
}

/// First address the per-process mmap cursor hands out. It must sit inside the
/// user window and above the user stack (paging::USER_STACK_TOP). The old fixed
/// value 0x6000_0000 was inside the previous 1 GiB window; it is now derived
/// from the window constants so the two cannot drift apart again.
const MMAP_BASE: u64 = paging::USER_STACK_TOP + 0x0100_0000;

/// Simple Linux heap window: 8 MiB directly above the user stack and below
/// the first mmap cursor, so the two mappings can never overlap.
const BRK_BASE: u64 = paging::USER_STACK_TOP + 0x0080_0000;
const BRK_LIMIT: u64 = MMAP_BASE;

fn page_end(address: u64) -> u64 {
    (address + memmap::PAGE_SIZE - 1) & !(memmap::PAGE_SIZE - 1)
}

fn unmap_user_pages(root: u64, start: u64, end: u64) {
    let mut page = start;
    while page < end {
        if let Some(physical) = paging::translate_in(root, page) {
            if paging::unmap_user_page(root, page) {
                memmap::free_frames(physical & !(memmap::PAGE_SIZE - 1), 1);
            }
        }
        page += memmap::PAGE_SIZE;
    }
}

/// Linux brk(2): move the program break inside the fixed heap window. Returns
/// the requested break on success and the old break on an invalid request or
/// when a frame cannot be mapped (the Linux convention; brk does not return an
/// errno). Pages a failed call mapped are rolled back.
pub fn brk(index: usize, requested: u64) -> u64 {
    if index >= MAX_PROCESSES {
        return 0;
    }
    let root = root(index);
    if root == 0 {
        return BRK_BASE;
    }
    let old = PROCESSES[index].brk.load(Ordering::Acquire);
    if requested == 0 || requested == old {
        return old;
    }
    if requested < BRK_BASE || requested > BRK_LIMIT {
        return old;
    }
    let old_end = page_end(old);
    let new_end = page_end(requested);
    if new_end > old_end {
        let mut page = old_end;
        while page < new_end {
            let Some(frame) = memmap::alloc_zeroed_frame() else {
                unmap_user_pages(root, old_end, page);
                return old;
            };
            if !paging::map_user_page(root, page, frame, true, false) {
                memmap::free_frames(frame, 1);
                unmap_user_pages(root, old_end, page);
                return old;
            }
            page += memmap::PAGE_SIZE;
        }
    } else if new_end < old_end {
        unmap_user_pages(root, new_end, old_end);
    }
    PROCESSES[index].brk.store(requested, Ordering::Release);
    requested
}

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

pub fn current_tid() -> u64 {
    let tid = crate::sched::current_tid();
    if tid != 0 {
        tid
    } else {
        current_pid() as u64
    }
}

/// Return the pid of a live thread's process, or None when `tid` is not a
/// live thread. Used by tgkill to validate the target pair.
pub fn thread_process(tgid: u32, tid: u64) -> Option<usize> {
    let index = index_for_pid(tgid)?;
    crate::sched::thread_exists(index, tid).then_some(index)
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
    pub threads: u32,
}

/// One live thread row for the grouped `ps` output.
#[repr(C)]
#[derive(Clone, Copy)]
pub struct ThreadInfo {
    pub pid: u32,
    pub tid: u32,
    pub state: u32,
    pub cpu: u32,
}

pub fn thread_snapshot(out: &mut [ThreadInfo]) -> usize {
    crate::sched::thread_snapshot(out)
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
            threads: process.threads.load(Ordering::Acquire),
        };
        count += 1;
    }
    count
}
