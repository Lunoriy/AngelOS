//! ANGEL PROCESS — process identity, parent/child links and exit state.
//!
//! A process owns one address space and currently one user thread. The
//! scheduler owns threads; this table owns the externally visible process
//! lifecycle. Slots are released only after a parent has waited (or after a
//! dedicated reaper in a later slice).

use alloc::string::String;
use core::sync::atomic::{fence, AtomicBool, AtomicI32, AtomicU32, AtomicU64, AtomicU8, Ordering};

use crate::interrupts;
use crate::syscall::linux_mmap::{self, FileBacking, Memory, MmapTable};
use crate::linux_syscall::{self, FdKind, FdTable, MAX_FDS};
use crate::permissions::{self, Credentials, MAX_GROUPS, UMASK_DEFAULT};
use crate::sync::SpinLock;
use crate::{memmap, paging};

pub const MAX_PROCESSES: usize = 16;
pub const MAX_THREADS_PER_PROCESS: u32 = 256;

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
pub const USER_MEMORY_QUOTA: u64 = 16 * 1024 * 1024;
/// Anonymous mapping budget for processes running under the Linux ABI.
pub const LINUX_MEMORY_QUOTA: u64 = 512 * 1024 * 1024;
/// Largest single file-backed mapping accepted by Linux mmap(2).
const MAX_FILE_MAPPING: u64 = 512 * 1024 * 1024;

pub const FREE: u8 = 0;
pub const RUNNING: u8 = 1;
pub const ZOMBIE: u8 = 2;
pub const NOT_RESPONDING: u8 = crate::fault::NOT_RESPONDING_STATE;
pub const STOPPED: u8 = 4;

#[repr(C)]
pub struct Process {
    pub pid: u32,
    pub parent: u32,
    pub state: AtomicU8,
    pub exit_code: AtomicI32,
    /// Set by the parent through SYS_KILL; the child exits at its next
    /// syscall boundary (or as soon as its sleep is interrupted).
    pub kill: AtomicBool,
    pub term_signal: AtomicU32,
    pub pending: AtomicU64,
    pub blocked: AtomicU64,
    pub ignored: AtomicU64,
    pub root: AtomicU64,
    pub uid: AtomicU32,
    pub gid: AtomicU32,
    pub euid: AtomicU32,
    pub egid: AtomicU32,
    pub groups: [AtomicU32; MAX_GROUPS],
    pub group_count: AtomicU8,
    pub umask: AtomicU32,
    pub thread_id: AtomicU64,
    /// Live threads in this process. The process dies when the last one exits.
    pub threads: AtomicU32,
    /// True when exit_group initiated the teardown; the group exit code wins.
    pub group_exit: AtomicBool,
    pub cwd: SpinLock<ProcessCwd>,
    pub next_mmap: AtomicU64,
    pub fds: AtomicU32,
    /// Faults counted in this process slot. Kept across slot reuse until a
    /// clean exit, so a repeated crash in the same slot becomes not responding.
    pub faults: AtomicU32,
    faulted: AtomicBool,
    /// 0 for the native AngelOS ABI, 1 for the Linux x86-64 ABI.
    pub linux: AtomicU8,
    /// Linux descriptors: 0/1/2 console, other slots VFS files.
    pub linux_fds: FdTable,
    /// Current program break of the Linux heap window.
    pub brk: AtomicU64,
    pub name: [u8; 16],
    /// True between vfork clone and the child's execve or exit.
    pub vfork_active: AtomicBool,
}

impl Process {
    const fn empty() -> Self {
        Self {
            pid: 0,
            parent: 0,
            state: AtomicU8::new(FREE),
            exit_code: AtomicI32::new(0),
            kill: AtomicBool::new(false),
            term_signal: AtomicU32::new(0),
            pending: AtomicU64::new(0),
            blocked: AtomicU64::new(0),
            ignored: AtomicU64::new(0),
            root: AtomicU64::new(0),
            uid: AtomicU32::new(0),
            gid: AtomicU32::new(0),
            euid: AtomicU32::new(0),
            egid: AtomicU32::new(0),
            groups: [const { AtomicU32::new(0) }; MAX_GROUPS],
            group_count: AtomicU8::new(0),
            umask: AtomicU32::new(UMASK_DEFAULT as u32),
            thread_id: AtomicU64::new(0),
            threads: AtomicU32::new(0),
            group_exit: AtomicBool::new(false),
            cwd: SpinLock::new(ProcessCwd::root()),
            next_mmap: AtomicU64::new(MMAP_BASE),
            fds: AtomicU32::new(0b111),
            faults: AtomicU32::new(0),
            faulted: AtomicBool::new(false),
            linux: AtomicU8::new(0),
            linux_fds: FdTable::console(),
            brk: AtomicU64::new(BRK_BASE),
            name: [0; 16],
            vfork_active: AtomicBool::new(false),
        }
    }

    pub fn name_str(&self) -> &str {
        let end = self.name.iter().position(|byte| *byte == 0).unwrap_or(self.name.len());
        core::str::from_utf8(&self.name[..end]).unwrap_or("?")
    }
}

static PROCESSES: [Process; MAX_PROCESSES] = [const { Process::empty() }; MAX_PROCESSES];
static WAIT_LOCK: SpinLock<()> = SpinLock::new(());

/// One open VFS file or directory behind a Linux descriptor.
struct OpenFile {
    path: String,
    is_dir: bool,
}

static LINUX_OPEN: SpinLock<[Option<OpenFile>; MAX_PROCESSES * MAX_FDS]> =
    SpinLock::new([const { None }; MAX_PROCESSES * MAX_FDS]);

/// Native Ring-3 file descriptors: open flags, current offset and, for a
/// directory, the sorted entry names captured at open time.
pub const NATIVE_O_RDONLY: u32 = 0;
pub const NATIVE_O_WRONLY: u32 = 1;
pub const NATIVE_O_RDWR: u32 = 2;
pub const NATIVE_O_CREAT: u32 = 0o100;
pub const NATIVE_O_TRUNC: u32 = 0o1000;
pub const NATIVE_O_APPEND: u32 = 0o2000;
pub const NATIVE_O_DIRECTORY: u32 = 0o200000;
const NATIVE_O_ALLOWED: u32 = 3
    | NATIVE_O_CREAT
    | NATIVE_O_TRUNC
    | NATIVE_O_APPEND
    | NATIVE_O_DIRECTORY;
const NATIVE_FILE_MAX_READ: u64 = 1 << 16;
const NATIVE_EFAULT: i64 = -14;

struct NativeFile {
    path: String,
    flags: u32,
    offset: usize,
    is_dir: bool,
    entries: alloc::vec::Vec<String>,
    next_entry: usize,
}

static NATIVE_OPEN: SpinLock<[Option<NativeFile>; MAX_PROCESSES * MAX_FDS]> =
    SpinLock::new([const { None }; MAX_PROCESSES * MAX_FDS]);

fn native_slot(index: usize, fd: usize) -> Option<usize> {
    if index < MAX_PROCESSES && fd < MAX_FDS {
        Some(index * MAX_FDS + fd)
    } else {
        None
    }
}

fn clear_native_open(index: usize) {
    if index >= MAX_PROCESSES {
        return;
    }
    let base = index * MAX_FDS;
    let mut open = NATIVE_OPEN.lock();
    for slot in &mut open[base..base + MAX_FDS] {
        *slot = None;
    }
}

/// Per-process console termios flags changed through ioctl(TCSETS).
static LINUX_TERMIOS: SpinLock<[linux_syscall::Termios; MAX_PROCESSES]> =
    SpinLock::new([const { linux_syscall::Termios::console() }; MAX_PROCESSES]);

/// Linux mappings per process: anonymous entries plus file-backed mappings
/// with lazy page-in, copy-on-write and shared writeback. The anonymous mmap
/// allocation path still uses `process::mmap`; the table records its ranges
/// for mprotect and munmap.
static LINUX_MAPS: SpinLock<[MmapTable; MAX_PROCESSES]> =
    SpinLock::new([const { MmapTable::new() }; MAX_PROCESSES]);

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
    if index < MAX_PROCESSES {
        LINUX_MAPS.lock()[index].clear();
    }
}

fn clear_linux_state(index: usize) {
    clear_linux_open(index);
    clear_native_open(index);
    clear_linux_maps(index);
    if index < MAX_PROCESSES {
        LINUX_TERMIOS.lock()[index] = linux_syscall::Termios::console();
    }
    crate::net::socket::release_owner(index);
}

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
                (*slot).kill.store(false, Ordering::Release);
                (*slot).term_signal.store(0, Ordering::Release);
                (*slot).pending.store(0, Ordering::Release);
                (*slot).blocked.store(0, Ordering::Release);
                (*slot).ignored.store(0, Ordering::Release);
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
                (*slot).threads.store(1, Ordering::Release);
                (*slot).group_exit.store(false, Ordering::Release);
                (*slot).cwd.lock().set("/");
                (*slot).next_mmap.store(MMAP_BASE, Ordering::Release);
                (*slot).fds.store(0b111, Ordering::Release);
                (*slot).faulted.store(false, Ordering::Release);
                (*slot).linux.store(0, Ordering::Release);
                (*slot).linux_fds.reset_console();
                (*slot).brk.store(BRK_BASE, Ordering::Release);
                (*slot).name = [0; 16];
                (*slot).vfork_active.store(false, Ordering::Release);
                let bytes = name.as_bytes();
                let count = bytes.len().min(15);
                for offset in 0..count {
                    (*slot).name[offset] = bytes[offset];
                }
            }
            clear_linux_state(index);
            crate::pipes::init_process_fds(index, parent);
            fence(Ordering::SeqCst);
            return Some(index);
        }
    }
    None
}

/// Shared address-space reference table. Roots created by `create_user_root`
/// are private until a vfork child shares them. Then each holder releases its
/// reference through `root_release`; only the final release destroys pages.
struct RootShare {
    root: u64,
    holders: u32,
}

static ROOT_SHARES: SpinLock<[RootShare; MAX_PROCESSES]> =
    SpinLock::new([const { RootShare { root: 0, holders: 0 } }; MAX_PROCESSES]);

/// Add one holder for a root that another process already owns.
pub fn root_share(root: u64) -> bool {
    if root == 0 {
        return false;
    }
    let mut shares = ROOT_SHARES.lock();
    for entry in shares.iter_mut() {
        if entry.root == root {
            entry.holders = entry.holders.saturating_add(1);
            return true;
        }
    }
    for entry in shares.iter_mut() {
        if entry.root == 0 {
            entry.root = root;
            entry.holders = 2;
            return true;
        }
    }
    false
}

/// Drop one holder reference. Returns true when the caller must destroy the
/// root immediately because no holder remains.
pub fn root_release(root: u64) -> bool {
    if root == 0 {
        return false;
    }
    let mut shares = ROOT_SHARES.lock();
    for entry in shares.iter_mut() {
        if entry.root != root {
            continue;
        }
        if entry.holders > 1 {
            entry.holders -= 1;
            return false;
        }
        entry.root = 0;
        entry.holders = 0;
        return true;
    }
    true
}

/// Copy Linux descriptors from a parent into a fresh vfork child table.
fn linux_fds_clone(parent: usize, child: usize) -> bool {
    let parent_table = &PROCESSES[parent].linux_fds;
    let child_table = &PROCESSES[child].linux_fds;
    for fd in 0..MAX_FDS as u64 {
        child_table.close(fd);
    }
    let mut failed = false;
    for fd in 0..MAX_FDS as u64 {
        let kind = parent_table.kind(fd);
        if kind == FdKind::Closed {
            continue;
        }
        let flags = parent_table.flags(fd);
        let offset = parent_table.offset(fd);
        let aux = parent_table.aux(fd);
        let mut open_entry = None;
        match kind {
            FdKind::PipeRead => {
                if !crate::linux_ipc::pipe_retain(aux, true) {
                    failed = true;
                    break;
                }
            }
            FdKind::PipeWrite => {
                if !crate::linux_ipc::pipe_retain(aux, false) {
                    failed = true;
                    break;
                }
            }
            FdKind::EventFd => {
                if !crate::linux_ipc::eventfd_retain(aux) {
                    failed = true;
                    break;
                }
            }
            FdKind::Epoll => {
                if !crate::linux_ipc::epoll_retain(aux) {
                    failed = true;
                    break;
                }
            }
            FdKind::UnixSocket => {
                if !crate::linux_ipc::socketpair_retain(aux) {
                    failed = true;
                    break;
                }
            }
            FdKind::Socket => continue,
            FdKind::File => {
                if let Some(slot) = linux_slot(parent, fd) {
                    let open = LINUX_OPEN.lock();
                    if let Some(entry) = open[slot].as_ref() {
                        open_entry = Some((String::from(entry.path.as_str()), entry.is_dir));
                    }
                }
                if open_entry.is_none() {
                    continue;
                }
            }
            _ => {}
        }
        if !child_table.install(fd, kind, flags, offset, aux) {
            failed = true;
            break;
        }
        if let Some((path, is_dir)) = open_entry {
            if let Some(slot) = linux_slot(child, fd) {
                LINUX_OPEN.lock()[slot] = Some(OpenFile { path, is_dir });
            }
        }
    }
    if failed {
        // Drop every descriptor copied so far and their shared object refs.
        for fd in 0..MAX_FDS as u64 {
            linux_fd_close(child, fd);
        }
        return false;
    }
    true
}

/// Inherit process-wide state from a parent into a fresh process slot.
fn inherit_child_state(parent: usize, child: usize) -> bool {
    if parent >= MAX_PROCESSES || child >= MAX_PROCESSES || parent == child {
        return false;
    }
    let p = &PROCESSES[parent];
    let c = &PROCESSES[child];
    c.uid.store(p.uid.load(Ordering::Acquire), Ordering::Release);
    c.gid.store(p.gid.load(Ordering::Acquire), Ordering::Release);
    c.euid.store(p.euid.load(Ordering::Acquire), Ordering::Release);
    c.egid.store(p.egid.load(Ordering::Acquire), Ordering::Release);
    let groups = p.group_count.load(Ordering::Acquire);
    c.group_count.store(groups, Ordering::Release);
    let mut group = 0usize;
    while group < MAX_GROUPS {
        c.groups[group].store(p.groups[group].load(Ordering::Acquire), Ordering::Release);
        group += 1;
    }
    c.umask.store(p.umask.load(Ordering::Acquire), Ordering::Release);
    c.blocked.store(p.blocked.load(Ordering::Acquire), Ordering::Release);
    c.ignored.store(p.ignored.load(Ordering::Acquire), Ordering::Release);
    c.pending.store(0, Ordering::Release);
    c.fds.store(p.fds.load(Ordering::Acquire), Ordering::Release);
    c.next_mmap.store(p.next_mmap.load(Ordering::Acquire), Ordering::Release);
    c.brk.store(p.brk.load(Ordering::Acquire), Ordering::Release);
    c.linux.store(1, Ordering::Release);
    {
        let cwd = String::from(p.cwd.lock().as_str());
        c.cwd.lock().set(&cwd);
    }
    {
        let mut termios = LINUX_TERMIOS.lock();
        termios[child] = termios[parent];
    }
    unsafe {
        let target = &PROCESSES[child] as *const Process as *mut Process;
        (*target).name = p.name;
    }
    if !linux_fds_clone(parent, child) {
        return false;
    }
    true
}

/// Finish a vfork child before its image is published: it shares the parent's
/// address-space root until execve or exit.
pub fn setup_vfork_child(parent: usize, child: usize) -> bool {
    if !inherit_child_state(parent, child) {
        return false;
    }
    PROCESSES[child].vfork_active.store(true, Ordering::Release);
    true
}

/// Finish a fork child: it has its own copied address-space root and inherits
/// the parent's Linux mapping metadata.
pub fn setup_fork_child(parent: usize, child: usize) -> bool {
    if !inherit_child_state(parent, child) {
        return false;
    }
    let mut tables = LINUX_MAPS.lock();
    let parent_maps = tables[parent].clone();
    tables[child] = parent_maps;
    true
}

pub fn vfork_active(index: usize) -> bool {
    index < MAX_PROCESSES && PROCESSES[index].vfork_active.load(Ordering::Acquire)
}

/// Wake a blocked parent after its vfork child execs or exits.
pub fn finish_vfork(index: usize) {
    if index >= MAX_PROCESSES {
        return;
    }
    if !PROCESSES[index].vfork_active.swap(false, Ordering::AcqRel) {
        return;
    }
    let parent_pid = PROCESSES[index].parent;
    if let Some(parent) = index_for_pid(parent_pid) {
        let thread = PROCESSES[parent].thread_id.load(Ordering::Acquire);
        if thread != 0 {
            crate::sched::wake_by_id(thread);
        }
    }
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

/// Auxiliary object id behind a Linux descriptor (pipe, eventfd, epoll).
pub fn linux_fd_aux(index: usize, fd: u64) -> u64 {
    if index >= MAX_PROCESSES {
        0
    } else {
        PROCESSES[index].linux_fds.aux(fd)
    }
}

/// Replace a Linux descriptor slot with an explicit kind and object id.
pub fn linux_fd_install(index: usize, fd: u64, kind: FdKind, flags: u32, aux: u64) -> bool {
    index < MAX_PROCESSES && PROCESSES[index].linux_fds.install(fd, kind, flags, 0, aux)
}

pub fn linux_fd_set_flags(index: usize, fd: u64, flags: u32) -> bool {
    index < MAX_PROCESSES && PROCESSES[index].linux_fds.set_flags(fd, flags)
}

/// Allocate the lowest closed descriptor for a kernel object.
pub fn linux_fd_alloc_object(
    index: usize,
    kind: FdKind,
    flags: u32,
    aux: u64,
) -> Option<u64> {
    if index >= MAX_PROCESSES {
        None
    } else {
        PROCESSES[index].linux_fds.allocate_object(kind, flags, aux)
    }
}

/// Duplicate a Linux descriptor, sharing its file position or object refs.
/// `target` is the exact dup2/dup3 slot, or `min` the lowest slot for dup.
pub fn linux_fd_duplicate(
    index: usize,
    old: u64,
    target: Option<u64>,
    min: u64,
    cloexec: bool,
) -> Result<u64, i64> {
    if index >= MAX_PROCESSES {
        return Err(linux_syscall::EBADF);
    }
    let kind = PROCESSES[index].linux_fds.kind(old);
    if kind == FdKind::Closed {
        return Err(linux_syscall::EBADF);
    }
    if kind == FdKind::Socket {
        return Err(linux_syscall::EINVAL);
    }
    let open_entry = if kind == FdKind::File {
        linux_open_get(index, old)
    } else {
        None
    };
    let existing_flags = PROCESSES[index].linux_fds.flags(old);
    let new_flags = if cloexec {
        existing_flags | linux_syscall::O_CLOEXEC
    } else {
        existing_flags & !linux_syscall::O_CLOEXEC
    };
    let aux = PROCESSES[index].linux_fds.aux(old);
    // Hold one more reference on the shared object before publishing the slot.
    match kind {
        FdKind::PipeRead => {
            if !crate::linux_ipc::pipe_retain(aux, true) {
                return Err(linux_syscall::EBADF);
            }
        }
        FdKind::PipeWrite => {
            if !crate::linux_ipc::pipe_retain(aux, false) {
                return Err(linux_syscall::EBADF);
            }
        }
        FdKind::EventFd => {
            if !crate::linux_ipc::eventfd_retain(aux) {
                return Err(linux_syscall::EBADF);
            }
        }
        FdKind::Epoll => {
            if !crate::linux_ipc::epoll_retain(aux) {
                return Err(linux_syscall::EBADF);
            }
        }
        FdKind::UnixSocket => {
            if !crate::linux_ipc::socketpair_retain(aux) {
                return Err(linux_syscall::EBADF);
            }
        }
        _ => {}
    }
    let new_fd = if let Some(target) = target {
        if target >= linux_syscall::MAX_FDS as u64 {
            return Err(linux_syscall::EBADF);
        }
        if PROCESSES[index].linux_fds.kind(target) != FdKind::Closed {
            linux_fd_close(index, target);
        }
        if !PROCESSES[index]
            .linux_fds
            .install(target, kind, new_flags, PROCESSES[index].linux_fds.offset(old), aux)
        {
            return Err(linux_syscall::EBADF);
        }
        target
    } else {
        match PROCESSES[index].linux_fds.duplicate(old, min) {
            Some(fd) => {
                PROCESSES[index].linux_fds.set_flags(fd, new_flags);
                fd
            }
            None => return Err(linux_syscall::EMFILE),
        }
    };
    if let Some((path, is_dir)) = open_entry {
        linux_open_store(index, new_fd, &path, is_dir);
    }
    Ok(new_fd)
}

/// Capture a Linux descriptor for an SCM_RIGHTS send. Shared objects get one
/// extra reference; the payload owns it until installed or released.
pub fn linux_fd_capture_payload(
    index: usize,
    fd: u64,
) -> Result<crate::linux_ipc::FdPayload, i64> {
    if index >= MAX_PROCESSES {
        return Err(linux_syscall::EBADF);
    }
    let kind = PROCESSES[index].linux_fds.kind(fd);
    if kind == FdKind::Closed {
        return Err(linux_syscall::EBADF);
    }
    let flags = PROCESSES[index].linux_fds.flags(fd);
    let offset = PROCESSES[index].linux_fds.offset(fd);
    let aux = PROCESSES[index].linux_fds.aux(fd);
    let mut file_path = None;
    match kind {
        FdKind::File => {
            file_path = Some(linux_open_get(index, fd).ok_or(linux_syscall::EBADF)?);
        }
        FdKind::PipeRead => {
            if !crate::linux_ipc::pipe_retain(aux, true) {
                return Err(linux_syscall::EBADF);
            }
        }
        FdKind::PipeWrite => {
            if !crate::linux_ipc::pipe_retain(aux, false) {
                return Err(linux_syscall::EBADF);
            }
        }
        FdKind::EventFd => {
            if !crate::linux_ipc::eventfd_retain(aux) {
                return Err(linux_syscall::EBADF);
            }
        }
        FdKind::Epoll => {
            if !crate::linux_ipc::epoll_retain(aux) {
                return Err(linux_syscall::EBADF);
            }
        }
        FdKind::UnixSocket => {
            if !crate::linux_ipc::socketpair_retain(aux) {
                return Err(linux_syscall::EBADF);
            }
        }
        FdKind::Socket | FdKind::TimerFd | FdKind::SignalFd | FdKind::MemFd => {
            return Err(linux_syscall::EINVAL);
        }
        _ => {}
    }
    Ok(crate::linux_ipc::FdPayload {
        kind,
        flags,
        offset,
        aux,
        file_path,
    })
}

/// Install a received SCM_RIGHTS payload as a new descriptor in `index`.
/// The payload's retained object reference moves into the descriptor table.
pub fn linux_fd_install_payload(
    index: usize,
    payload: crate::linux_ipc::FdPayload,
    cloexec: bool,
) -> Result<u64, i64> {
    if index >= MAX_PROCESSES {
        crate::linux_ipc::release_payload(&payload);
        return Err(linux_syscall::EBADF);
    }
    let flags = (payload.flags & !linux_syscall::O_CLOEXEC)
        | if cloexec { linux_syscall::O_CLOEXEC } else { 0 };
    let Some(fd) = linux_fd_alloc_object(index, payload.kind, flags, payload.aux) else {
        crate::linux_ipc::release_payload(&payload);
        return Err(linux_syscall::EMFILE);
    };
    PROCESSES[index].linux_fds.set_offset(fd, payload.offset);
    if let Some((path, is_dir)) = payload.file_path {
        linux_open_store(index, fd, &path, is_dir);
    }
    Ok(fd)
}

/// Allocate the lowest closed Linux descriptor to a file.
pub fn linux_fd_alloc(index: usize, flags: u32) -> Option<u64> {
    if index >= MAX_PROCESSES {
        None
    } else {
        PROCESSES[index].linux_fds.allocate(flags)
    }
}

/// Allocate the lowest closed Linux descriptor to a socket.
pub fn linux_fd_alloc_socket(index: usize, flags: u32, socket_id: usize) -> Option<u64> {
    if index >= MAX_PROCESSES {
        None
    } else {
        PROCESSES[index]
            .linux_fds
            .allocate_socket(flags, socket_id)
    }
}

/// Kernel socket id behind a Linux socket descriptor.
pub fn linux_fd_socket(index: usize, fd: u64) -> Option<usize> {
    if index >= MAX_PROCESSES {
        None
    } else {
        PROCESSES[index].linux_fds.socket_id(fd)
    }
}

/// Close every open Linux descriptor when a process exits.
pub fn linux_close_all(index: usize) {
    if index >= MAX_PROCESSES {
        return;
    }
    for fd in 0..MAX_FDS as u64 {
        if PROCESSES[index].linux_fds.kind(fd) != FdKind::Closed {
            linux_fd_close(index, fd);
        }
    }
}

/// Close a Linux descriptor and drop its open file or socket, if any.
pub fn linux_fd_close(index: usize, fd: u64) -> bool {
    if index >= MAX_PROCESSES {
        return false;
    }
    let kind = PROCESSES[index].linux_fds.kind(fd);
    let aux = PROCESSES[index].linux_fds.aux(fd);
    let socket_id = PROCESSES[index].linux_fds.socket_id(fd);
    let closed = PROCESSES[index].linux_fds.close(fd);
    if closed {
        if let Some(slot) = linux_slot(index, fd) {
            LINUX_OPEN.lock()[slot] = None;
        }
        match kind {
            FdKind::Socket => {
                if let Some(id) = socket_id {
                    crate::net::socket::release(id);
                }
            }
            FdKind::PipeRead => crate::linux_ipc::pipe_release(aux, true),
            FdKind::PipeWrite => crate::linux_ipc::pipe_release(aux, false),
            FdKind::EventFd => crate::linux_ipc::eventfd_release(aux),
            FdKind::Epoll => crate::linux_ipc::epoll_release(aux),
            FdKind::UnixSocket => crate::linux_ipc::socketpair_release(aux),
            _ => {}
        }
    }
    closed
}

/// Close every descriptor marked close-on-exec after a successful execve and
/// release the resources behind it. Returns the number of closed slots.
pub fn linux_close_cloexec(index: usize) -> usize {
    if index >= MAX_PROCESSES {
        return 0;
    }
    let mut candidates = [0u64; MAX_FDS];
    let mut count = 0usize;
    for fd in 0..MAX_FDS {
        let fd = fd as u64;
        if PROCESSES[index].linux_fds.kind(fd) == FdKind::Closed {
            continue;
        }
        if PROCESSES[index].linux_fds.flags(fd) & linux_syscall::O_CLOEXEC != 0 {
            candidates[count] = fd;
            count += 1;
        }
    }
    let mut closed = 0usize;
    for fd in &candidates[..count] {
        if linux_fd_close(index, *fd) {
            closed += 1;
        }
    }
    closed
}

/// Console termios flags of one Linux process.
pub fn linux_termios(index: usize) -> Option<linux_syscall::Termios> {
    if index >= MAX_PROCESSES {
        None
    } else {
        Some(LINUX_TERMIOS.lock()[index])
    }
}

pub fn linux_set_termios(index: usize, termios: linux_syscall::Termios) -> bool {
    if index >= MAX_PROCESSES {
        false
    } else {
        LINUX_TERMIOS.lock()[index] = termios;
        true
    }
}

/// True when the process console translates `\n` to `\r\n` on output.
pub fn linux_onlcr(index: usize) -> bool {
    if index >= MAX_PROCESSES {
        true
    } else {
        LINUX_TERMIOS.lock()[index].onlcr()
    }
}

/// Open a VFS file or directory for a native Ring-3 process. Permissions are
/// checked against the process credentials before a descriptor is allocated;
/// the shared descriptor table caps each process at `pipes::MAX_FDS` slots,
/// including stdio.
pub fn native_open(index: usize, path: &str, flags: u32, mode: u16) -> Result<u64, i64> {
    if index >= MAX_PROCESSES {
        return Err(permissions::EINVAL);
    }
    if flags & !NATIVE_O_ALLOWED != 0 || flags & 3 == 3 {
        return Err(permissions::EINVAL);
    }
    if path.is_empty() || path.len() > 255 {
        return Err(permissions::ENAMETOOLONG);
    }
    let creds = effective_credentials(index).unwrap_or_else(Credentials::root);
    let access = flags & 3;
    let writable = access == NATIVE_O_WRONLY || access == NATIVE_O_RDWR;
    let readable = access == NATIVE_O_RDONLY || access == NATIVE_O_RDWR;
    let mut is_dir = false;
    let mut entries = alloc::vec::Vec::new();
    match crate::vfs::stat_as(path, creds) {
        Ok(entry) => {
            if entry.is_dir {
                if writable || flags & (NATIVE_O_TRUNC | NATIVE_O_CREAT) != 0 {
                    return Err(permissions::EISDIR);
                }
                if let Err(error) = permissions::check_list(entry.mode, entry.uid, entry.gid, &creds) {
                    return Err(error);
                }
                let listing = crate::vfs::list_as(path, creds).map_err(|error| error.code)?;
                for item in listing {
                    entries.push(item.name);
                }
                is_dir = true;
            } else {
                if flags & NATIVE_O_DIRECTORY != 0 {
                    return Err(permissions::ENOTDIR);
                }
                if readable {
                    permissions::check_read(entry.mode, entry.uid, entry.gid, &creds)?;
                }
                if writable {
                    permissions::check_write(entry.mode, entry.uid, entry.gid, &creds)?;
                }
                if writable && flags & NATIVE_O_TRUNC != 0 {
                    crate::vfs::truncate_as(path, 0, creds).map_err(|error| error.code)?;
                }
            }
        }
        Err(error) => {
            if error.code != permissions::ENOENT {
                return Err(error.code);
            }
            if flags & NATIVE_O_CREAT == 0 || !writable {
                return Err(error.code);
            }
            if flags & NATIVE_O_DIRECTORY != 0 {
                return Err(permissions::ENOTDIR);
            }
            crate::vfs::create_file_mode_as(path, &[], creds, mode & 0o777)
                .map_err(|failure| failure.code)?;
        }
    }
    let fd = crate::pipes::file_fd_alloc(index)? as usize;
    let Some(slot) = native_slot(index, fd) else {
        crate::pipes::close_fd(index, fd as u64);
        return Err(permissions::EBADF);
    };
    NATIVE_OPEN.lock()[slot] = Some(NativeFile {
        path: String::from(path),
        flags,
        offset: 0,
        is_dir,
        entries,
        next_entry: 0,
    });
    Ok(fd as u64)
}

/// Drop native file metadata when a descriptor closes. The shared descriptor
/// table clears the slot itself; this frees the path and cached listing.
pub fn native_file_close(index: usize, fd: usize) {
    if let Some(slot) = native_slot(index, fd) {
        NATIVE_OPEN.lock()[slot] = None;
    }
}

fn native_file_state(index: usize, fd: u64) -> Option<(String, u32, usize, bool)> {
    let fd = usize::try_from(fd).ok()?;
    let slot = native_slot(index, fd)?;
    let open = NATIVE_OPEN.lock();
    let file = open[slot].as_ref()?;
    Some((file.path.clone(), file.flags, file.offset, file.is_dir))
}

/// Read from a native file descriptor into a validated user buffer. Returns
/// bytes copied, 0 at EOF, or a negative errno.
pub fn native_file_read(
    root: u64,
    index: usize,
    fd: u64,
    pointer: u64,
    length: u64,
) -> i64 {
    if length == 0 {
        return 0;
    }
    if length > crate::pipes::ring3::USER_COPY_MAX
        || !paging::user_range_ok(root, pointer, length, true, false)
    {
        return NATIVE_EFAULT;
    }
    let Some((path, flags, offset, is_dir)) = native_file_state(index, fd) else {
        return permissions::EBADF;
    };
    if is_dir {
        return permissions::EISDIR;
    }
    if flags & 3 == NATIVE_O_WRONLY {
        return permissions::EBADF;
    }
    let creds = effective_credentials(index).unwrap_or_else(Credentials::root);
    let want = (length as usize).min(NATIVE_FILE_MAX_READ as usize);
    let mut buffer = alloc::vec![0u8; want];
    let amount = match crate::vfs::read_at_as(&path, offset, &mut buffer, creds) {
        Ok(amount) => amount,
        Err(error) => return error.code,
    };
    if amount > 0 {
        paging::user_access_begin();
        // SAFETY: the user range was validated above and is at least `amount`
        // bytes long; the copy stays inside it.
        unsafe {
            core::ptr::copy_nonoverlapping(buffer.as_ptr(), pointer as *mut u8, amount);
        }
        paging::user_access_end();
        if let Some(slot) = usize::try_from(fd).ok().and_then(|fd| native_slot(index, fd)) {
            if let Some(file) = NATIVE_OPEN.lock()[slot].as_mut() {
                file.offset = file.offset.saturating_add(amount);
            }
        }
    }
    amount as i64
}

/// Write from a validated user buffer to a native file descriptor, honouring
/// O_APPEND and the filesystem permission checks on every call. Returns bytes
/// written or a negative errno.
pub fn native_file_write(
    root: u64,
    index: usize,
    fd: u64,
    pointer: u64,
    length: u64,
) -> i64 {
    if length == 0 {
        return 0;
    }
    if length > crate::pipes::ring3::USER_COPY_MAX
        || !paging::user_range_ok(root, pointer, length, false, false)
    {
        return NATIVE_EFAULT;
    }
    let Some((path, flags, mut offset, is_dir)) = native_file_state(index, fd) else {
        return permissions::EBADF;
    };
    if is_dir {
        return permissions::EISDIR;
    }
    if flags & 3 == NATIVE_O_RDONLY {
        return permissions::EBADF;
    }
    let creds = effective_credentials(index).unwrap_or_else(Credentials::root);
    if flags & NATIVE_O_APPEND != 0 {
        if let Ok(entry) = crate::vfs::stat_as(&path, creds) {
            offset = entry.size;
        }
    }
    let amount = length as usize;
    let mut data = alloc::vec![0u8; amount];
    paging::user_access_begin();
    // SAFETY: the user range was validated above; the temporary buffer has
    // exactly `amount` bytes.
    unsafe {
        core::ptr::copy_nonoverlapping(pointer as *const u8, data.as_mut_ptr(), amount);
    }
    paging::user_access_end();
    let written = match crate::vfs::write_at_as(&path, offset, &data, creds) {
        Ok(written) => written,
        Err(error) => return error.code,
    };
    if let Some(slot) = usize::try_from(fd).ok().and_then(|fd| native_slot(index, fd)) {
        if let Some(file) = NATIVE_OPEN.lock()[slot].as_mut() {
            file.offset = offset.saturating_add(written);
        }
    }
    written as i64
}

/// Return the next directory entry name (NUL-terminated) in a native open
/// directory. Returns the name length, 0 at end of directory, or a negative
/// errno when the descriptor is not a directory or the buffer is too small.
pub fn native_file_readdir(
    root: u64,
    index: usize,
    fd: u64,
    pointer: u64,
    length: u64,
) -> i64 {
    if length == 0 || length > crate::pipes::ring3::USER_COPY_MAX {
        return permissions::EINVAL;
    }
    if !paging::user_range_ok(root, pointer, length, true, false) {
        return NATIVE_EFAULT;
    }
    let Ok(fd) = usize::try_from(fd) else {
        return permissions::EBADF;
    };
    let Some(slot) = native_slot(index, fd) else {
        return permissions::EBADF;
    };
    let (name, is_dir) = {
        let open = NATIVE_OPEN.lock();
        let Some(file) = open[slot].as_ref() else {
            return permissions::EBADF;
        };
        if !file.is_dir {
            return permissions::ENOTDIR;
        }
        (file.entries.get(file.next_entry).cloned(), true)
    };
    if !is_dir {
        return permissions::ENOTDIR;
    }
    let Some(name) = name else {
        return 0;
    };
    if name.len() + 1 > length as usize {
        return permissions::ERANGE;
    }
    paging::user_access_begin();
    // SAFETY: buffer size was validated above for the whole name plus NUL.
    unsafe {
        core::ptr::copy_nonoverlapping(name.as_ptr(), pointer as *mut u8, name.len());
        core::ptr::write_volatile((pointer as *mut u8).add(name.len()), 0);
    }
    paging::user_access_end();
    if let Some(file) = NATIVE_OPEN.lock()[slot].as_mut() {
        file.next_entry = file.next_entry.saturating_add(1);
    }
    name.len() as i64
}

/// Swap in a new address space after execve and reset the Linux per-process
/// image state (brk and mmap records). Credentials, descriptors, sockets and
/// termios stay as they are. Returns the old root so the caller can free it.
pub fn linux_replace_root(index: usize, new_root: u64, name: &str) -> Option<u64> {
    if index >= MAX_PROCESSES || new_root == 0 {
        return None;
    }
    let old = PROCESSES[index].root.swap(new_root, Ordering::AcqRel);
    PROCESSES[index].next_mmap.store(MMAP_BASE, Ordering::Release);
    PROCESSES[index].brk.store(BRK_BASE, Ordering::Release);
    LINUX_MAPS.lock()[index].clear();
    // SAFETY: only this process's own thread is running execve; the name bytes
    // are written before the syscall returns to ring 3.
    unsafe {
        let slot = &PROCESSES[index] as *const Process as *mut Process;
        (*slot).name = [0; 16];
        let bytes = name.as_bytes();
        let count = bytes.len().min(15);
        for offset in 0..count {
            (*slot).name[offset] = bytes[offset];
        }
    }
    fence(Ordering::SeqCst);
    Some(old)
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

fn backing_errno(reason: &'static str) -> i64 {
    match reason {
        "file does not exist" | "file is gone" => linux_syscall::ENOENT,
        "permission denied" => linux_syscall::EACCES,
        "file content exceeds 262144 bytes" => linux_syscall::EFBIG,
        _ => linux_syscall::EIO,
    }
}

/// Page-table and VFS adapter for the generic mapping table. Frames are
/// identity-mapped low RAM, so a frame number is also a writable kernel pointer.
struct ProcessMemory {
    root: u64,
}

impl Memory for ProcessMemory {
    fn alloc_zeroed_frame(&mut self) -> Option<u64> {
        memmap::alloc_zeroed_frame()
    }

    fn free_frame(&mut self, frame: u64) {
        memmap::free_frames(frame, 1);
    }

    fn translate(&mut self, page: u64) -> Option<u64> {
        paging::translate_in(self.root, page).map(|physical| physical & !(linux_mmap::PAGE_SIZE - 1))
    }

    fn map_page(&mut self, va: u64, frame: u64, writable: bool, executable: bool) -> bool {
        paging::map_user_page_rwx(self.root, va, frame, writable, executable)
    }

    fn unmap_page(&mut self, va: u64) -> bool {
        paging::unmap_user_page(self.root, va)
    }

    fn protect_page(&mut self, va: u64, writable: bool, executable: bool) -> bool {
        let Some(physical) = paging::translate_in(self.root, va) else {
            return false;
        };
        paging::map_user_page_rwx(
            self.root,
            va,
            physical & !(linux_mmap::PAGE_SIZE - 1),
            writable,
            executable,
        )
    }

    fn fill_frame(&mut self, file: &FileBacking, offset: u64, frame: u64) -> Result<(), i64> {
        let pointer = frame as *mut u8;
        let length = linux_mmap::PAGE_SIZE as usize;
        // SAFETY: frame is a freshly allocated, identity-mapped RAM frame.
        unsafe {
            core::ptr::write_bytes(pointer, 0, length);
        }
        if offset >= file.size {
            return Ok(());
        }
        let want = ((file.size - offset) as usize).min(length);
        let offset = usize::try_from(offset).map_err(|_| linux_syscall::EFBIG)?;
        // SAFETY: `want` is within the 4096-byte frame and vfs::read_at writes
        // only the requested range. On a mounted volume it reads just this
        // AngelFS inode block, not the whole file.
        let out = unsafe { core::slice::from_raw_parts_mut(pointer, want) };
        if crate::linux_shm::is_path(&file.path) {
            let mut temp = alloc::vec![0u8; want];
            crate::linux_shm::read_at(&file.path, offset as u64, &mut temp)?;
            out.copy_from_slice(&temp);
        } else if crate::linux_runtime::owns_path(&file.path) {
            crate::linux_runtime::read_at(&file.path, offset as u64, out)?;
        } else {
            crate::vfs::read_at(&file.path, offset, out, file.uid, file.gid).map_err(backing_errno)?;
        }
        Ok(())
    }

    fn copy_frame(&mut self, from: u64, to: u64) {
        // SAFETY: both are distinct private RAM frames from the buddy allocator.
        unsafe {
            core::ptr::copy_nonoverlapping(
                from as *const u8,
                to as *mut u8,
                linux_mmap::PAGE_SIZE as usize,
            );
        }
    }

    fn flush_frame(
        &mut self,
        file: &FileBacking,
        offset: u64,
        frame: u64,
        length: usize,
    ) -> Result<(), i64> {
        if length == 0 {
            return Ok(());
        }
        let offset = usize::try_from(offset).map_err(|_| linux_syscall::EFBIG)?;
        // SAFETY: length was clamped to the 4096-byte frame and file size.
        let data = unsafe { core::slice::from_raw_parts(frame as *const u8, length) };
        if crate::linux_shm::is_path(&file.path) {
            crate::linux_shm::write_at(&file.path, offset as u64, data)?;
            return Ok(());
        }
        crate::vfs::write_at(&file.path, offset, data, file.uid, file.gid)
            .map(|_| ())
            .map_err(backing_errno)
    }

    fn map_shared_frame(
        &mut self,
        file: &FileBacking,
        offset: u64,
        page: u64,
        writable: bool,
        executable: bool,
    ) -> bool {
        if !crate::linux_shm::is_path(&file.path) {
            return false;
        }
        let Ok(frame) = crate::linux_shm::shared_frame(&file.path, offset) else {
            return false;
        };
        paging::map_user_page(self.root, page, frame, writable, executable)
    }

    fn release_shared_frame(&mut self, file: &FileBacking, frame: u64) {
        if crate::linux_shm::is_path(&file.path) {
            return;
        }
        self.free_frame(frame);
    }
}

fn map_anon_pages(root: u64, start: u64, end: u64, writable: bool, executable: bool) -> bool {
    let mut page = start;
    while page < end {
        let Some(frame) = memmap::alloc_zeroed_frame() else {
            unmap_user_pages(root, start, page);
            return false;
        };
        if !paging::map_user_page(root, page, frame, writable, executable) {
            memmap::free_frames(frame, 1);
            unmap_user_pages(root, start, page);
            return false;
        }
        page += memmap::PAGE_SIZE;
    }
    true
}

/// Linux mmap(2) for anonymous private memory. Kept on the existing
/// `process::mmap` path; the table only records the range for mprotect/munmap.
pub fn linux_mmap(index: usize, length: u64, prot: u64) -> Result<u64, i64> {
    linux_mmap_at(index, 0, length, prot, false)
}

/// Linux anonymous mmap(2) with an address hint. Only MAP_FIXED (`fixed`)
/// replaces an existing range; a plain hint is ignored as Linux permits.
pub fn linux_mmap_at(
    index: usize,
    address: u64,
    length: u64,
    prot: u64,
    fixed: bool,
) -> Result<u64, i64> {
    if index >= MAX_PROCESSES {
        return Err(linux_syscall::ENOMEM);
    }
    if length == 0 || prot & !7 != 0 {
        return Err(linux_syscall::EINVAL);
    }
    if prot & !7 != 0 {
        return Err(linux_syscall::EINVAL);
    }
    if fixed {
        if address % memmap::PAGE_SIZE != 0 {
            return Err(linux_syscall::EINVAL);
        }
        let Some(size) = length
            .checked_add(memmap::PAGE_SIZE - 1)
            .map(|value| value & !(memmap::PAGE_SIZE - 1))
        else {
            return Err(linux_syscall::ENOMEM);
        };
        let Some(end) = address.checked_add(size) else {
            return Err(linux_syscall::ENOMEM);
        };
        if address < paging::USER_BASE || end > paging::USER_LIMIT {
            return Err(linux_syscall::ENOMEM);
        }
        let root = root(index);
        if root == 0 {
            return Err(linux_syscall::ENOMEM);
        }
        let mut tables = LINUX_MAPS.lock();
        let table = &mut tables[index];
        if table.len() >= linux_mmap::MAX_MAPS {
            return Err(linux_syscall::ENOMEM);
        }
        unmap_user_pages(root, address, end);
        table.remove_range(address, end);
        if let Err(errno) = table.add_anon(address, end, prot) {
            return Err(errno);
        }
        let cursor = PROCESSES[index].next_mmap.load(Ordering::Acquire);
        if end > cursor {
            PROCESSES[index].next_mmap.store(end, Ordering::Release);
        }
        return Ok(address);
    }
    let Some(size) = length
        .checked_add(memmap::PAGE_SIZE - 1)
        .map(|value| value & !(memmap::PAGE_SIZE - 1))
    else {
        return Err(linux_syscall::ENOMEM);
    };
    let cursor = PROCESSES[index].next_mmap.load(Ordering::Acquire);
    let address = (cursor + memmap::PAGE_SIZE - 1) & !(memmap::PAGE_SIZE - 1);
    let Some(end) = address.checked_add(size) else {
        return Err(linux_syscall::ENOMEM);
    };
    if address < paging::USER_BASE || end > paging::USER_LIMIT {
        return Err(linux_syscall::ENOMEM);
    }
    let mut tables = LINUX_MAPS.lock();
    if tables[index].len() >= linux_mmap::MAX_MAPS {
        return Err(linux_syscall::ENOMEM);
    }
    if let Err(errno) = tables[index].add_anon(address, end, prot) {
        return Err(errno);
    }
    drop(tables);
    PROCESSES[index].next_mmap.store(end, Ordering::Release);
    Ok(address)
}

/// Linux mmap(2) for a real file descriptor. Registers a lazy mapping tied to
/// the backing snapshot, so closing the descriptor later keeps it valid.
pub fn linux_mmap_file(
    index: usize,
    length: u64,
    prot: u64,
    backing: FileBacking,
) -> Result<u64, i64> {
    linux_mmap_file_at(index, 0, length, prot, backing, false)
}

/// File-backed mmap(2) with MAP_FIXED placement. The loader maps a whole DSO
/// first and then re-maps the BSS tail with MAP_FIXED anonymous pages.
pub fn linux_mmap_file_at(
    index: usize,
    address: u64,
    length: u64,
    prot: u64,
    backing: FileBacking,
    fixed: bool,
) -> Result<u64, i64> {
    if index >= MAX_PROCESSES || root(index) == 0 {
        return Err(linux_syscall::ENOMEM);
    }

    if length == 0 || !linux_mmap::valid_prot(prot) {
        return Err(linux_syscall::EINVAL);
    }
    if length > MAX_FILE_MAPPING {
        return Err(linux_syscall::ENOMEM);
    }
    let Some(size) = length
        .checked_add(memmap::PAGE_SIZE - 1)
        .map(|value| value & !(memmap::PAGE_SIZE - 1))
    else {
        return Err(linux_syscall::ENOMEM);
    };
    if backing.offset.checked_add(size).is_none() {
        return Err(linux_syscall::EINVAL);
    }
    let root = root(index);
    let mut tables = LINUX_MAPS.lock();
    let table = &mut tables[index];
    if fixed {
        if address % memmap::PAGE_SIZE != 0 {
            return Err(linux_syscall::EINVAL);
        }
        let Some(end) = address.checked_add(size) else {
            return Err(linux_syscall::ENOMEM);
        };
        if address < paging::USER_BASE || end > paging::USER_LIMIT {
            return Err(linux_syscall::ENOMEM);
        }
        if table.len() >= linux_mmap::MAX_MAPS {
            return Err(linux_syscall::ENOMEM);
        }
        unmap_user_pages(root, address, end);
        table.remove_range(address, end);
        if let Err(errno) = table.add_file(address, end, prot, backing) {
            return Err(errno);
        }
        let cursor = PROCESSES[index].next_mmap.load(Ordering::Acquire);
        if end > cursor {
            PROCESSES[index].next_mmap.store(end, Ordering::Release);
        }
        return Ok(address);
    }
    if table.len() >= linux_mmap::MAX_MAPS {
        return Err(linux_syscall::ENOMEM);
    }
    let (start, end) = match table.take_free_range(size) {
        Some(range) => range,
        None => {
            let cursor = PROCESSES[index].next_mmap.load(Ordering::Acquire);
            let start = (cursor + memmap::PAGE_SIZE - 1) & !(memmap::PAGE_SIZE - 1);
            let Some(end) = start.checked_add(size) else {
                return Err(linux_syscall::ENOMEM);
            };
            if start < paging::USER_BASE || end > paging::USER_LIMIT {
                return Err(linux_syscall::ENOMEM);
            }
            PROCESSES[index].next_mmap.store(end, Ordering::Release);
            (start, end)
        }
    };
    if let Err(errno) = table.add_file(start, end, prot, backing) {
        table.release_range(start, end);
        return Err(errno);
    }
    Ok(start)
}

/// File path and file offset behind a Linux mapping containing `address`.
pub fn linux_mapping_file(index: usize, address: u64) -> Option<(String, u64)> {
    if index >= MAX_PROCESSES {
        return None;
    }
    let tables = LINUX_MAPS.lock();
    let mapping = tables[index].mapping_at(address)?;
    let file = mapping.file.as_ref()?;
    Some((
        String::from(file.path.as_str()),
        file.offset.saturating_add(address.saturating_sub(mapping.start)),
    ))
}

/// Linux mprotect(2): works on anonymous and file-backed mappings. A
/// shared file mapping on a read-only descriptor refuses PROT_WRITE with
/// -EACCES before changing any page.
pub fn linux_mprotect(
    index: usize,
    address: u64,
    length: u64,
    prot: u64,
) -> Result<(), i64> {

    if index >= MAX_PROCESSES {
        return Err(linux_syscall::EINVAL);
    }
    let root = root(index);
    if root == 0 {
        return Err(linux_syscall::ENOMEM);
    }
    let mut tables = LINUX_MAPS.lock();
    let mut memory = ProcessMemory { root };
    let res = tables[index].mprotect(&mut memory, address, length, prot);
    match res {
        Ok(()) => Ok(()),
        Err(linux_syscall::ENOMEM) => {
            // The kernel-loaded PIE and its interpreter are not in the Linux
            // mapping table, but glibc still applies RELRO protection to
            // them. Accept the call when every page is already mapped and
            // apply the page permissions directly.
            if address % memmap::PAGE_SIZE != 0 || prot & !7 != 0 {
                return Err(linux_syscall::EINVAL);
            }
            let Some(size) = length
                .checked_add(memmap::PAGE_SIZE - 1)
                .map(|value| value & !(memmap::PAGE_SIZE - 1))
            else {
                return Err(linux_syscall::ENOMEM);
            };
            let Some(end) = address.checked_add(size) else {
                return Err(linux_syscall::ENOMEM);
            };
            let writable = prot & 2 != 0;
            let executable = prot & 4 != 0;
            let mut page = address;
            while page < end {
                if paging::translate_in(root, page).is_none() {
                    return Err(linux_syscall::ENOMEM);
                }
                if !memory.protect_page(page, writable, executable) {
                    return Err(linux_syscall::ENOMEM);
                }
                page += memmap::PAGE_SIZE;
            }
            Ok(())
        }
        Err(errno) => Err(errno),
    }
}

/// Resolve a ring-3 page fault against the Linux mappings. Returns true when
/// the page was paged in or copied and the faulting instruction can retry.
pub fn linux_page_fault(
    index: usize,
    address: u64,
    write: bool,
    executable: bool,
) -> bool {
    if index >= MAX_PROCESSES {
        return false;
    }
    if !uses_linux(index) {
        return native_page_fault(index, address, write, executable);
    }
    let root = root(index);
    if root == 0 {
        return false;
    }
    let mut tables = LINUX_MAPS.lock();
    let mut memory = ProcessMemory { root };
    tables[index].fault(&mut memory, address, write, executable)
}

/// Resolve a ring-3 page fault in the native brk heap by allocating one zeroed
/// page lazily. Only addresses below the current program break, inside the
/// fixed heap window and on non-executable pages are accepted.
pub fn native_page_fault(
    index: usize,
    address: u64,
    _write: bool,
    executable: bool,
) -> bool {
    if index >= MAX_PROCESSES || uses_linux(index) || executable {
        return false;
    }
    let root = root(index);
    if root == 0 {
        return false;
    }
    let page = address & !(memmap::PAGE_SIZE - 1);
    let brk = PROCESSES[index].brk.load(Ordering::Acquire);
    if brk <= BRK_BASE || page < BRK_BASE || page >= page_end(brk) {
        return false;
    }
    if paging::translate_in(root, page).is_some() {
        return false;
    }
    let Some(frame) = memmap::alloc_zeroed_frame() else {
        return false;
    };
    if !paging::map_user_page(root, page, frame, true, false) {
        memmap::free_frames(frame, 1);
        return false;
    }
    true
}

/// Make a user range resident and permission-checked for a Linux syscall.
/// Missing file pages are paged in lazily; a private COW page is copied when
/// the syscall needs to write it.
pub fn prepare_user_range(
    index: usize,
    address: u64,
    length: u64,
    writable: bool,
    executable: bool,
) -> bool {
    if length == 0 {
        return true;
    }
    if index >= MAX_PROCESSES {
        return false;
    }
    let root = root(index);
    if root == 0 {
        return false;
    }
    if paging::user_range_ok(root, address, length, writable, executable) {
        return true;
    }
    let Some(end) = address.checked_add(length) else {
        return false;
    };
    let mut tables = LINUX_MAPS.lock();
    let mut memory = ProcessMemory { root };
    let mut page = address & !(memmap::PAGE_SIZE - 1);
    while page < end {
        let chunk_end = (page + memmap::PAGE_SIZE).min(end);
        let chunk = chunk_end - page;
        if !paging::user_range_ok(root, page, chunk, writable, executable)
            && !tables[index].fault(&mut memory, page, writable, executable)
        {
            return false;
        }
        page += memmap::PAGE_SIZE;
    }
    paging::user_range_ok(root, address, length, writable, executable)
}

/// Linux munmap(2): anonymous mappings still require one complete recorded
/// entry; file-backed mappings also accept partial ranges, drop pages, flush
/// shared pages and return the address range to the allocator.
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
    let mut tables = LINUX_MAPS.lock();
    let table = &mut tables[index];
    let mut memory = ProcessMemory { root };
    // Anonymous mappings support partial unmap too: glibc and jemalloc trim
    // over-allocated mappings to align them. The table splits the record and
    // frees only the pages in the requested range.
    table.munmap(&mut memory, address, end)
}

pub fn release(index: usize) {
    if index >= MAX_PROCESSES {
        return;
    }
    if PROCESSES[index].state.load(Ordering::Acquire) == FREE {
        return;
    }
    let flags = interrupts::irq_save();
    let guard = WAIT_LOCK.lock();
    crate::ipc::release_owner(pid(index));
    clear_linux_state(index);
    PROCESSES[index].threads.store(0, Ordering::Release);
    PROCESSES[index].kill.store(false, Ordering::Release);
    PROCESSES[index].group_exit.store(false, Ordering::Release);
    let root = PROCESSES[index].root.swap(0, Ordering::AcqRel);
    PROCESSES[index].vfork_active.store(false, Ordering::Release);
    PROCESSES[index].state.store(FREE, Ordering::Release);
    drop(guard);
    interrupts::irq_restore(flags);
    if root != 0 && root_release(root) {
        paging::destroy_user_root(root);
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
        let pid = PROCESSES[index].pid as u64;
        let stored = if thread_id == pid {
            let mapped = crate::sched::thread_scheduler_id(index, pid);
            if mapped != 0 { mapped } else { thread_id }
        } else {
            thread_id
        };
        PROCESSES[index].thread_id.store(stored, Ordering::Release);
    }
}

/// Stable identity for a process instance, even if its numeric PID slot is
/// later reused. Capability checks must compare both values.
pub fn thread_identity(pid: u32) -> Option<u64> {
    let index = index_for_pid(pid)?;
    let id = PROCESSES[index].thread_id.load(Ordering::Acquire);
    (id != 0).then_some(id)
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
        crate::ipc::release_owner(process.pid);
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
    thread_exit_with_signal(index, thread_code, 0)
}

pub fn thread_exit_with_signal(index: usize, thread_code: i32, signal: u32) -> u64 {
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
    // The group exit code wins when exit_group requested the teardown.
    let _ = &process;
    let code = if process.group_exit.load(Ordering::Acquire) {
        process.exit_code.load(Ordering::Acquire)
    } else {
        process.exit_code.store(thread_code, Ordering::Release);
        thread_code
    };
    // Release pipe ends, Linux descriptors and native file metadata before the
    // parent can observe the process as done.
    crate::pipes::close_all(index);
    linux_close_all(index);
    clear_native_open(index);
    let flags = interrupts::irq_save();
    let guard = WAIT_LOCK.lock();
    process.exit_code.store(code, Ordering::Release);
    if signal != 0 || !process.group_exit.load(Ordering::Acquire) {
        process.term_signal.store(signal, Ordering::Release);
    }
    process.fds.store(0, Ordering::Release);
    release_surfaces(process.pid);
    let faulted = process.faulted.swap(false, Ordering::AcqRel);
    let state = process.state.load(Ordering::Acquire);
    if state == RUNNING || state == STOPPED {
        if faulted {
            let faults = process.faults.load(Ordering::Acquire);
            if crate::fault::fault_outcome(faults) == crate::fault::FaultOutcome::NotResponding {
                process.state.store(NOT_RESPONDING, Ordering::Release);
            } else {
                process.state.store(ZOMBIE, Ordering::Release);
            }
        } else {
            process.faults.store(0, Ordering::Release);
            process.state.store(ZOMBIE, Ordering::Release);
        }
    }
    drop(guard);
    interrupts::irq_restore(flags);
    finish_vfork(index);
    let root = process.root.swap(0, Ordering::AcqRel);
    if root != 0 && root_release(root) {
        root
    } else {
        0
    }
}

pub fn thread_count(index: usize) -> u32 {
    if index >= MAX_PROCESSES {
        0
    } else {
        PROCESSES[index].threads.load(Ordering::Acquire)
    }
}

/// Process-wide kill request used by tgkill(SIGKILL), exit_group and the
/// sibling-fault path. The group exit code is preserved for the last thread.
pub fn request_kill(index: usize, code: i32) {
    if index < MAX_PROCESSES {
        let process = &PROCESSES[index];
        process.exit_code.store(code, Ordering::Release);
        process.group_exit.store(true, Ordering::Release);
        process.kill.store(true, Ordering::Release);
        let term = if code > 128 { (code - 128) as u32 } else { 0 };
        process.term_signal.store(term, Ordering::Release);
    }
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

pub fn current_tid() -> u64 {
    let tid = crate::sched::current_tid();
    if tid != 0 {
        tid
    } else {
        current_pid() as u64
    }
}

/// Return the process table slot when `tid` is a live thread of `tgid`.
/// Used by tgkill to validate the target pair.
pub fn thread_process(tgid: u32, tid: u64) -> Option<usize> {
    let index = index_for_pid(tgid)?;
    crate::sched::thread_exists(index, tid).then_some(index)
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

/// True once a kill (SIGKILL, exit_group, sibling fault) was requested for
/// this process. Main's parent-kill path and the thread group exit share it.
pub fn kill_requested(index: usize) -> bool {
    index < MAX_PROCESSES && PROCESSES[index].kill.load(Ordering::Acquire)
}

pub fn kill_requested_current() -> bool {
    match current_index() {
        Some(index) => {
            PROCESSES[index].kill.load(Ordering::Acquire)
                && !PROCESSES[index].group_exit.load(Ordering::Acquire)
        }
        None => false,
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
/// -1 for an invalid/foreign pid. The kernel-shell caller uses pid 0 and idles
/// until the child exits; a ring-3 parent blocks in the scheduler and is woken
/// by the child exit path. A fixed deadline would report -1 for a child that is
/// still running a slow self-test, while that test keeps printing to the log.
pub fn wait(parent_pid: u32, child_pid: u32) -> i32 {
    if parent_pid == 0 {
        let Some(index) = index_for_pid(child_pid) else {
            return -1;
        };
        if parent(index) != parent_pid {
            return -1;
        }
        loop {
            let current = state(index);
            if current == ZOMBIE || current == NOT_RESPONDING {
                let code = exit_code(index);
                release(index);
                return code;
            }
            // The syscall entered with IF=0. `idle` enables interrupts and halts
            // until the next timer, which lets the scheduler run the child.
            crate::interrupts::idle();
        }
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
            drop(guard);
            interrupts::irq_restore(flags);
            release(index);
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
            drop(guard);
            interrupts::irq_restore(flags);
            release(index);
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

/// waitid(2): peek or reap one child without encoding a wait4 status. Only
/// P_ALL and P_PID are meaningful for Firefox's process watcher; WNOWAIT
/// keeps the zombie in the process table for a later wait4/waitid.
pub fn waitid_call(parent_pid: u32, idtype: u64, id: u64, options: u64) -> (i64, u32) {
    const WNOHANG: u64 = 1;
    const WNOWAIT: u64 = 0x0100_0000;
    const ALLOWED: u64 = WNOHANG | 2 | 4 | 8 | WNOWAIT | 0x2000_0000 | 0x4000_0000;
    if options & !ALLOWED != 0 {
        return (-22, 0);
    }
    let child_pid = match idtype {
        0 => -1,
        1 => id as u32 as i64,
        _ => return (-22, 0),
    };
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
            if options & WNOWAIT == 0 {
                drop(guard);
                interrupts::irq_restore(flags);
                release(index);
            } else {
                drop(guard);
                interrupts::irq_restore(flags);
            }
            let status = if signal != 0 {
                signal & 0x7f
            } else {
                ((code as u32) & 0xff) << 8
            };
            return (pid as i64, status);
        }
        if options & WNOHANG != 0 {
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
pub fn native_brk(index: usize, requested: u64) -> u64 {
    if index >= MAX_PROCESSES {
        return 0;
    }
    let old = PROCESSES[index].brk.load(Ordering::Acquire);
    if requested == 0 || requested == old {
        return old;
    }
    if requested < BRK_BASE || requested > BRK_LIMIT {
        return old;
    }
    let root = root(index);
    if root == 0 {
        return old;
    }
    let old_end = page_end(old);
    let new_end = page_end(requested);
    if new_end < old_end {
        unmap_user_pages(root, new_end, old_end);
    }
    PROCESSES[index].brk.store(requested, Ordering::Release);
    requested
}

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
    let used = PROCESSES[index].next_mmap.load(Ordering::Acquire).saturating_sub(MMAP_BASE);
    let quota = if uses_linux(index) { LINUX_MEMORY_QUOTA } else { USER_MEMORY_QUOTA };
    if size > quota.saturating_sub(used) { return None; }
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
    pub threads: u32,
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
            threads: process.threads.load(Ordering::Acquire),
        };
        count += 1;
    }
    count
}
