//! ANGEL SYSCALL — the ring-3 ABI boundary.
//!
//! ABI (all values 64-bit):
//!   number in RAX, arguments in RDI, RSI, RDX, R10, R8, R9.
//!   return in RAX, negative values are errors.
//!
//! The CPU switches from the user stack to the current thread's kernel stack
//! before any Rust code runs. Every user pointer is checked against the current
//! process page table before it is dereferenced.
//!
//! SYSCALL clears IF via FMASK. Syscalls that wait use the timer interrupt to
//! schedule another thread and resume on the same kernel stack.

use core::sync::atomic::{AtomicBool, AtomicU64, Ordering};

#[path = "linux_mmap.rs"]
pub mod linux_mmap;

use crate::permissions::{self, EINVAL, STAT_SIZE};
use crate::vfs::VfsError;
use crate::{arch, linux_syscall, paging, pipes, process, sched, serial, signals};
use crate::sync::SpinLock;

pub const SYS_WRITE: u64 = 0;
pub const SYS_READ: u64 = 1;
pub const SYS_EXIT: u64 = 2;
pub const SYS_GETPID: u64 = 3;
pub const SYS_STAT: u64 = 4;
pub const SYS_SLEEP: u64 = 5;
pub const SYS_LSTAT: u64 = 6;
pub const SYS_MUNMAP: u64 = 7;
pub const SYS_SPAWN: u64 = 8;
pub const SYS_WAIT: u64 = 9;
pub const SYS_CLOSE: u64 = 10;
pub const SYS_SPAWN_ARGS: u64 = 11;
pub const SYS_GETUID: u64 = 12;
pub const SYS_GETGID: u64 = 13;
pub const SYS_PROC_LIST: u64 = 14;
pub const SYS_READ_FILE: u64 = 15;
pub const SYS_KILL: u64 = 16;
pub const SYS_INIT_CTL: u64 = 17;
pub const SYS_YIELD: u64 = 18;
pub const SYS_MMAP: u64 = 19;
pub const SYS_PIPE: u64 = 20;
pub const SYS_DUP: u64 = 21;
pub const SYS_DUP2: u64 = 23;
pub const SYS_WAIT4: u64 = 24;
pub const SYS_SIGMASK: u64 = 25;
pub const SYS_SIGNAL: u64 = 26;
pub const SYS_THREAD_LIST: u64 = 27;
pub const SYS_IPC: u64 = 28;
pub const SYS_VIDEO_FRAME: u64 = 29;
pub const SYS_VIDEO_FAIL: u64 = 30;
pub const SYS_CHMOD: u64 = 90;
pub const SYS_CHOWN: u64 = 92;
pub const SYS_UMASK: u64 = 95;

// Linux x86-64 numbers for the same calls, so a Linux-style program can use
// this kernel without the native numbers.
const LINUX_PIPE: u64 = 22;
const LINUX_DUP: u64 = 32;
const LINUX_DUP2: u64 = 33;
const LINUX_WAIT4: u64 = 61;
const LINUX_KILL: u64 = 62;

const EBADF: u64 = (-9i64) as u64;
const EFAULT: u64 = (-14i64) as u64;
const EINVAL_RET: u64 = (-22i64) as u64;

const PROT_WRITE: u64 = 2;
const PROT_EXEC: u64 = 4;
const ERROR: u64 = u64::MAX;

const EFER_SCE: u64 = 1 << 0;
const MSR_EFER: u32 = 0xC000_0080;
const MSR_STAR: u32 = 0xC000_0081;
const MSR_LSTAR: u32 = 0xC000_0082;
const MSR_FMASK: u32 = 0xC000_0084;

static SYSCALL_COUNT: AtomicU64 = AtomicU64::new(0);

const INIT_STATUS_CAP: usize = 512;

struct InitStatus {
    bytes: [u8; INIT_STATUS_CAP],
    len: usize,
}

static INIT_STATUS: SpinLock<InitStatus> = SpinLock::new(InitStatus {
    bytes: [0; INIT_STATUS_CAP],
    len: 0,
});
static INIT_SHUTDOWN_REQUESTED: AtomicBool = AtomicBool::new(false);
static INIT_SHUTDOWN_DONE: AtomicBool = AtomicBool::new(false);

/// Copy the last status text published by init into `out`.
pub fn init_status(out: &mut [u8]) -> usize {
    let status = INIT_STATUS.lock();
    let count = status.len.min(out.len());
    out[..count].copy_from_slice(&status.bytes[..count]);
    count
}

pub fn request_init_shutdown() {
    INIT_SHUTDOWN_REQUESTED.store(true, Ordering::Release);
}

pub fn init_shutdown_requested() -> bool {
    INIT_SHUTDOWN_REQUESTED.load(Ordering::Acquire)
}

pub fn init_shutdown_done() -> bool {
    INIT_SHUTDOWN_DONE.load(Ordering::Acquire)
}

#[repr(C)]
pub struct SyscallFrame {
    pub number: u64,
    pub rbx: u64,
    pub rip: u64,
    pub rdx: u64,
    pub rsi: u64,
    pub rdi: u64,
    pub rbp: u64,
    pub r8: u64,
    pub r9: u64,
    pub r10: u64,
    pub rflags: u64,
    pub r12: u64,
    pub r13: u64,
    pub r14: u64,
    pub r15: u64,
    /// User RSP saved on the kernel frame, not in a per-CPU scratch slot: a
    /// blocked syscall can be preempted while another thread runs and would
    /// otherwise overwrite the scratch slot.
    pub user_rsp: u64,
}

extern "C" {
    fn angel_syscall_entry();
}

core::arch::global_asm!(
    r#"
    .section .text
    .globl angel_syscall_entry
angel_syscall_entry:
    # The user stack is still active. Save it in PerCpu, then switch to the
    # current thread's kernel stack. PerCpu.syscall_rsp is at gs:0,
    # PerCpu.syscall_user_rsp at gs:8 (both first fields, repr(C)).
    mov qword ptr gs:8, rsp
    mov rsp, qword ptr gs:0
    test rsp, rsp
    jz .Lbad_syscall_stack

    # The user RSP must live on this kernel frame: another syscall on this CPU
    # may overwrite gs:8 while this one is blocked.
    push qword ptr gs:8
    push r15
    push r14
    push r13
    push r12
    push r11
    push r10
    push r9
    push r8
    push rbp
    push rdi
    push rsi
    push rdx
    push rcx
    push rbx
    push rax

    mov rbp, rsp
    sub rsp, 40
    and rsp, -16
    mov rdi, rbp
    call angel_syscall_dispatch
    mov rsp, rbp
    mov qword ptr [rbp], rax

    pop rax
    pop rbx
    pop rcx
    pop rdx
    pop rsi
    pop rdi
    pop rbp
    pop r8
    pop r9
    pop r10
    pop r11
    pop r12
    pop r13
    pop r14
    pop r15
    pop rsp
    sysretq

.Lbad_syscall_stack:
    cli
1:
    hlt
    jmp 1b
"#
);

fn read_msr(msr: u32) -> u64 {
    let low: u32;
    let high: u32;
    // SAFETY: ring-0 architectural MSR read.
    unsafe {
        core::arch::asm!(
            "rdmsr",
            in("ecx") msr,
            out("eax") low,
            out("edx") high,
            options(nomem, nostack)
        );
    }
    ((high as u64) << 32) | low as u64
}

fn write_msr(msr: u32, value: u64) {
    // SAFETY: ring-0 architectural MSR write with a value assembled here.
    unsafe {
        core::arch::asm!(
            "wrmsr",
            in("ecx") msr,
            in("eax") value as u32,
            in("edx") (value >> 32) as u32,
            options(nomem, nostack)
        );
    }
}

/// Enable SYSCALL/SYSRET for the current CPU. STAR[47:32] = kernel CS 0x08;
/// STAR[63:48] = 0x23, so SYSRET uses CS 0x33 and SS 0x2B.
pub fn install() {
    let efer = read_msr(MSR_EFER) | EFER_SCE;
    write_msr(MSR_EFER, efer);
    let star = ((arch::USER_CODE - 0x10) as u64) << 48 | (arch::KERNEL_CODE as u64) << 32;
    write_msr(MSR_STAR, star);
    write_msr(MSR_LSTAR, angel_syscall_entry as *const () as usize as u64);
    // Clear TF, IF, DF and AC on entry. The kernel re-enables interrupts only
    // through explicit wait/yield paths.
    write_msr(MSR_FMASK, (1 << 8) | (1 << 9) | (1 << 10) | (1 << 18));
}

pub fn count() -> u64 {
    SYSCALL_COUNT.load(Ordering::Relaxed)
}

fn current_root() -> Option<u64> {
    let index = process::current_index()?;
    let root = process::root(index);
    (root != 0).then_some(root)
}

fn copy_user_bytes(root: u64, pointer: u64, length: u64, writable: bool) -> Option<&'static [u8]> {
    if length > 1 << 20 || !paging::user_range_ok(root, pointer, length, writable, false) {
        return None;
    }
    // SAFETY: every page in the range was validated as user-accessible in the
    // current root; the kernel has the same low-half mapping and is allowed to
    // read supervisor-side user pages. Length is bounded above.
    Some(unsafe { core::slice::from_raw_parts(pointer as *const u8, length as usize) })
}

fn copy_user_bytes_mut(root: u64, pointer: u64, length: u64) -> Option<&'static mut [u8]> {
    if length > 1 << 20 || !paging::user_range_ok(root, pointer, length, true, false) {
        return None;
    }
    // SAFETY: writable user pages validated above; the syscall holds the
    // process's user context and no other thread maps this address space at the
    // same time (one thread per process in this slice).
    Some(unsafe { core::slice::from_raw_parts_mut(pointer as *mut u8, length as usize) })
}

fn copy_user_string_array(
    root: u64,
    pointer: u64,
    count: u64,
    strings: &mut [[u8; 128]; 8],
    lengths: &mut [usize; 8],
) -> bool {
    if count as usize > strings.len() {
        return false;
    }
    if count == 0 {
        return true;
    }
    if pointer == 0 {
        return false;
    }
    let Some(table) = copy_user_bytes(root, pointer, count * 8, false) else {
        return false;
    };
    for index in 0..count as usize {
        let offset = index * 8;
        let element = u64::from_le_bytes([
            table[offset],
            table[offset + 1],
            table[offset + 2],
            table[offset + 3],
            table[offset + 4],
            table[offset + 5],
            table[offset + 6],
            table[offset + 7],
        ]);
        let Some(length) = copy_user_string(root, element, &mut strings[index]) else {
            return false;
        };
        lengths[index] = length;
    }
    true
}

fn copy_user_string(root: u64, pointer: u64, buffer: &mut [u8]) -> Option<usize> {
    if buffer.is_empty() {
        return None;
    }
    for index in 0..buffer.len() - 1 {
        let byte = *copy_user_bytes(root, pointer + index as u64, 1, false)?.first()?;
        buffer[index] = byte;
        if byte == 0 {
            return Some(index);
        }
    }
    None
}

fn copy_path(root: u64, pointer: u64, buffer: &mut [u8; 256]) -> Option<usize> {
    paging::user_access_begin();
    let length = copy_user_string(root, pointer, buffer);
    paging::user_access_end();
    length
}

fn syscall_return(result: Result<(), VfsError>) -> u64 {
    match result {
        Ok(()) => 0,
        Err(error) => error.code as u64,
    }
}

fn delay_ms(milliseconds: u64) {
    // Blocking sleep: the thread leaves the run queue until its TSC deadline.
    // Unlike a busy wait, this lets the interactive shell run while a service
    // supervisor or a long-lived service is sleeping.
    crate::sched::sleep_ms(milliseconds);
}

fn write_serial(bytes: &[u8]) -> u64 {
    for byte in bytes {
        if *byte == b'\n' {
            serial::write_byte(b'\r');
        }
        serial::write_byte(*byte);
    }
    bytes.len() as u64
}

/// Turn a VFS reason string into the matching Linux errno.
fn vfs_errno(message: &'static str) -> i64 {
    match message {
        "file does not exist"
        | "directory does not exist"
        | "parent directory does not exist"
        | "source does not exist"
        | "file is gone" => linux_syscall::ENOENT,
        "name already exists" | "destination already exists" => linux_syscall::EEXIST,
        "permission denied" => linux_syscall::EACCES,
        "not a regular file" | "not a directory" => linux_syscall::EISDIR,
        "parent is not a directory"
        | "source parent is not a directory"
        | "destination parent is not a directory" => linux_syscall::ENOTDIR,
        "directory is not empty" => linux_syscall::ENOTEMPTY,
        "directory table full" | "file table full" | "VFS node table full" => {
            linux_syscall::ENOSPC
        }
        "file content exceeds 262144 bytes" => linux_syscall::EFBIG,
        "directory contains the current working directory" => linux_syscall::EBUSY,
        _ => linux_syscall::EIO,
    }
}

/// Kernel services behind the Linux syscall table.
struct LinuxServices {
    index: usize,
    root: u64,
    frame: *mut SyscallFrame,
}

impl LinuxServices {
    fn credentials(&self) -> (u32, u32) {
        process::credentials(self.index).unwrap_or((0, 0))
    }

    fn open_path(&self, fd: u64) -> Result<(alloc::string::String, bool), i64> {
        process::linux_open_get(self.index, fd).ok_or(linux_syscall::EBADF)
    }

    fn stat_entry(entry: &crate::vfs::Entry) -> linux_syscall::Stat {
        let kind = if entry.is_dir {
            linux_syscall::S_IFDIR
        } else {
            linux_syscall::S_IFREG
        };
        let mode = kind | (entry.mode as u32 & 0o7777);
        let blocks = ((entry.size as i64) + 511) / 512;
        linux_syscall::Stat {
            dev: 0,
            ino: entry.ino,
            nlink: if entry.is_dir { 2 } else { 1 },
            mode,
            uid: entry.uid,
            gid: entry.gid,
            rdev: 0,
            size: entry.size as i64,
            blksize: 4096,
            blocks,
            atime_sec: entry.accessed as i64,
            atime_nsec: 0,
            mtime_sec: entry.modified as i64,
            mtime_nsec: 0,
            ctime_sec: entry.created as i64,
            ctime_nsec: 0,
        }
    }

    fn console_stat() -> linux_syscall::Stat {
        let now = crate::clock::now().unix();
        linux_syscall::Stat {
            nlink: 1,
            mode: linux_syscall::S_IFCHR | 0o600,
            blksize: 4096,
            atime_sec: now,
            mtime_sec: now,
            ctime_sec: now,
            ..linux_syscall::Stat::default()
        }
    }
}

impl linux_syscall::Services for LinuxServices {
    fn mapped_user_range(&mut self, address: u64, length: u64, writable: bool) -> bool {
        process::prepare_user_range(self.index, address, length, writable, false)
    }

    fn read_user_bytes(&mut self, address: u64, out: &mut [u8]) -> bool {
        let Some(bytes) = copy_user_bytes(self.root, address, out.len() as u64, false) else {
            return false;
        };
        paging::user_access_begin();
        out.copy_from_slice(bytes);
        paging::user_access_end();
        true
    }

    fn write_user_bytes(&mut self, address: u64, input: &[u8]) -> bool {
        let Some(destination) = copy_user_bytes_mut(self.root, address, input.len() as u64) else {
            return false;
        };
        paging::user_access_begin();
        destination.copy_from_slice(input);
        paging::user_access_end();
        true
    }

    fn console_write(&mut self, address: u64, length: u64) -> Result<u64, i64> {
        let Some(bytes) = copy_user_bytes(self.root, address, length, false) else {
            return Err(linux_syscall::EFAULT);
        };
        let onlcr = process::linux_onlcr(self.index);
        paging::user_access_begin();
        for byte in bytes {
            if *byte == b'\n' && onlcr {
                serial::write_byte(b'\r');
            }
            serial::write_byte(*byte);
        }
        paging::user_access_end();
        Ok(length)
    }

    fn console_read(&mut self, address: u64, length: u64) -> Result<u64, i64> {
        let Some(buffer) = copy_user_bytes_mut(self.root, address, length) else {
            return Err(linux_syscall::EFAULT);
        };
        let mut count = 0usize;
        paging::user_access_begin();
        while count < buffer.len() {
            match serial::try_read() {
                Some(byte) => {
                    buffer[count] = byte;
                    count += 1;
                }
                None => break,
            }
        }
        paging::user_access_end();
        if count == 0 {
            Err(linux_syscall::EAGAIN)
        } else {
            Ok(count as u64)
        }
    }

    fn fd_kind(&mut self, fd: u64) -> linux_syscall::FdKind {
        process::linux_fd(self.index, fd)
    }

    fn fd_flags(&mut self, fd: u64) -> u32 {
        process::linux_fd_flags(self.index, fd)
    }

    fn fd_offset(&mut self, fd: u64) -> u64 {
        process::linux_fd_offset(self.index, fd)
    }

    fn fd_set_offset(&mut self, fd: u64, offset: u64) -> bool {
        process::linux_fd_set_offset(self.index, fd, offset)
    }

    fn open_file(&mut self, path: &str, flags: u32, mode: u32) -> Result<u64, i64> {
        let (uid, gid) = self.credentials();
        let existing = crate::vfs::stat(path);
        let mut is_dir = false;
        match existing {
            Some(entry) => {
                if entry.is_dir {
                    if flags & (linux_syscall::O_WRONLY | linux_syscall::O_TRUNC | linux_syscall::O_APPEND | linux_syscall::O_CREAT) != 0 {
                        return Err(linux_syscall::EISDIR);
                    }
                    is_dir = true;
                } else if flags & linux_syscall::O_TRUNC != 0 && flags & linux_syscall::O_WRONLY != 0 {
                    if let Err(reason) = crate::vfs::truncate(path, 0, uid, gid) {
                        return Err(vfs_errno(reason));
                    }
                }
            }
            None => {
                if flags & linux_syscall::O_CREAT == 0 {
                    return Err(linux_syscall::ENOENT);
                }
                let fd = process::linux_fd_alloc(self.index, flags).ok_or(linux_syscall::EMFILE)?;
                if let Err(reason) = crate::vfs::create_file_mode(path, &[], uid, gid, mode as u16) {
                    process::linux_fd_close(self.index, fd);
                    return Err(vfs_errno(reason));
                }
                if !process::linux_open_store(self.index, fd, path, false) {
                    process::linux_fd_close(self.index, fd);
                    return Err(linux_syscall::EMFILE);
                }
                return Ok(fd);
            }
        }
        let fd = process::linux_fd_alloc(self.index, flags).ok_or(linux_syscall::EMFILE)?;
        if !process::linux_open_store(self.index, fd, path, is_dir) {
            process::linux_fd_close(self.index, fd);
            return Err(linux_syscall::EMFILE);
        }
        Ok(fd)
    }

    fn close_fd(&mut self, fd: u64) -> bool {
        process::linux_fd_close(self.index, fd)
    }

    fn file_read(
        &mut self,
        fd: u64,
        offset: u64,
        address: u64,
        count: u64,
    ) -> Result<u64, i64> {
        let (path, is_dir) = self.open_path(fd)?;
        if is_dir {
            return Err(linux_syscall::EISDIR);
        }
        let Ok(offset) = usize::try_from(offset) else {
            return Ok(0);
        };
        let mut buffer = alloc::vec![0u8; count as usize];
        let (uid, gid) = self.credentials();
        let amount = crate::vfs::read_at(&path, offset, &mut buffer, uid, gid)
            .map_err(vfs_errno)?;
        if amount > 0 && !self.write_user_bytes(address, &buffer[..amount]) {
            return Err(linux_syscall::EFAULT);
        }
        Ok(amount as u64)
    }

    fn file_write(
        &mut self,
        fd: u64,
        offset: u64,
        address: u64,
        count: u64,
    ) -> Result<u64, i64> {
        let (path, is_dir) = self.open_path(fd)?;
        if is_dir {
            return Err(linux_syscall::EISDIR);
        }
        let Ok(offset) = usize::try_from(offset) else {
            return Err(linux_syscall::EFBIG);
        };
        let Some(source) = copy_user_bytes(self.root, address, count, false) else {
            return Err(linux_syscall::EFAULT);
        };
        let mut data = alloc::vec![0u8; count as usize];
        paging::user_access_begin();
        data.copy_from_slice(source);
        paging::user_access_end();
        let (uid, gid) = self.credentials();
        crate::vfs::write_at(&path, offset, &data, uid, gid).map_err(vfs_errno)?;
        Ok(data.len() as u64)
    }

    fn file_size(&mut self, fd: u64) -> Result<u64, i64> {
        let (path, _) = self.open_path(fd)?;
        let entry = crate::vfs::stat(&path).ok_or(linux_syscall::ENOENT)?;
        Ok(entry.size as u64)
    }

    fn fstat(&mut self, fd: u64) -> Result<linux_syscall::Stat, i64> {
        match process::linux_fd(self.index, fd) {
            linux_syscall::FdKind::Closed => Err(linux_syscall::EBADF),
            linux_syscall::FdKind::ConsoleIn | linux_syscall::FdKind::ConsoleOut => {
                Ok(Self::console_stat())
            }
            linux_syscall::FdKind::File => {
                let (path, _) = self.open_path(fd)?;
                let entry = crate::vfs::stat(&path).ok_or(linux_syscall::ENOENT)?;
                Ok(Self::stat_entry(&entry))
            }
            linux_syscall::FdKind::Socket => {
                let now = crate::clock::now().unix();
                Ok(linux_syscall::Stat {
                    nlink: 1,
                    mode: 0o140000 | 0o600,
                    blksize: 4096,
                    atime_sec: now,
                    mtime_sec: now,
                    ctime_sec: now,
                    ..linux_syscall::Stat::default()
                })
            }
        }
    }

    fn stat_at(&mut self, dirfd: u64, path: &str, _flags: u32) -> Result<linux_syscall::Stat, i64> {
        let entry = if path.starts_with('/') || dirfd == linux_syscall::AT_FDCWD {
            crate::vfs::stat(path).ok_or(linux_syscall::ENOENT)?
        } else {
            let (base, is_dir) = self.open_path(dirfd)?;
            if !is_dir {
                return Err(linux_syscall::ENOTDIR);
            }
            if path.is_empty() {
                return Err(linux_syscall::ENOENT);
            }
            let joined = alloc::format!("{}/{}", base.trim_end_matches('/'), path);
            if joined.len() > linux_syscall::PATH_MAX {
                return Err(linux_syscall::ENAMETOOLONG);
            }
            crate::vfs::stat(&joined).ok_or(linux_syscall::ENOENT)?
        };
        Ok(Self::stat_entry(&entry))
    }

    fn unlink_path(&mut self, path: &str) -> Result<(), i64> {
        let (uid, gid) = self.credentials();
        crate::vfs::unlink(path, uid, gid).map_err(|reason| {
            if reason == "not a regular file" {
                linux_syscall::EISDIR
            } else {
                vfs_errno(reason)
            }
        })
    }

    fn mkdir_path(&mut self, path: &str, mode: u32) -> Result<(), i64> {
        let (uid, gid) = self.credentials();
        crate::vfs::mkdir_mode(path, uid, gid, mode as u16)
            .map(|_| ())
            .map_err(vfs_errno)
    }

    fn getdents64(&mut self, fd: u64, address: u64, count: u64) -> Result<u64, i64> {
        let (path, is_dir) = self.open_path(fd)?;
        if !is_dir {
            return Err(linux_syscall::ENOTDIR);
        }
        let directory = crate::vfs::stat(&path).ok_or(linux_syscall::ENOENT)?;
        if !directory.is_dir {
            return Err(linux_syscall::ENOTDIR);
        }
        let (uid, gid) = self.credentials();
        let children = crate::vfs::list(&path, uid, gid).map_err(vfs_errno)?;
        let total = children.len() + 2;
        let start = process::linux_fd_offset(self.index, fd);
        let mut index = usize::try_from(start).unwrap_or(usize::MAX);
        if index >= total {
            return Ok(0);
        }
        let mut written = 0u64;
        let mut record = [0u8; 64];
        while index < total {
            let (ino, kind, name, next): (u64, u8, &str, u64) = match index {
                0 => (directory.ino, linux_syscall::DT_DIR, ".", 1),
                1 => (directory.parent, linux_syscall::DT_DIR, "..", 2),
                _ => {
                    let child = &children[index - 2];
                    (
                        child.ino,
                        if child.is_dir {
                            linux_syscall::DT_DIR
                        } else {
                            linux_syscall::DT_REG
                        },
                        child.name.as_str(),
                        (index + 1) as u64,
                    )
                }
            };
            let length = linux_syscall::dirent64_len(name.len());
            if written + length as u64 > count {
                if written == 0 {
                    return Err(linux_syscall::EINVAL);
                }
                break;
            }
            let Some(amount) = linux_syscall::write_dirent64(&mut record, ino, next, kind, name)
            else {
                return Err(linux_syscall::EIO);
            };
            if !self.write_user_bytes(address + written, &record[..amount]) {
                process::linux_fd_set_offset(self.index, fd, index as u64);
                if written == 0 {
                    return Err(linux_syscall::EFAULT);
                }
                return Ok(written);
            }
            written += amount as u64;
            index += 1;
        }
        process::linux_fd_set_offset(self.index, fd, index as u64);
        Ok(written)
    }

    fn mmap(&mut self, length: u64, prot: u64) -> Result<u64, i64> {
        process::linux_mmap(self.index, length, prot)
    }

    fn mmap_file(
        &mut self,
        fd: u64,
        length: u64,
        prot: u64,
        shared: bool,
        offset: u64,
    ) -> Result<u64, i64> {
        if process::linux_fd(self.index, fd) != linux_syscall::FdKind::File {
            return Err(linux_syscall::EBADF);
        }
        let (path, is_dir) = self.open_path(fd)?;
        if is_dir {
            return Err(linux_syscall::EACCES);
        }
        let entry = crate::vfs::stat(&path).ok_or(linux_syscall::ENOENT)?;
        if entry.is_dir() {
            return Err(linux_syscall::EACCES);
        }
        let fd_flags = process::linux_fd_flags(self.index, fd);
        let writable_fd = fd_flags & linux_syscall::O_WRONLY != 0;
        let readable_fd = !writable_fd;
        let (uid, gid) = self.credentials();
        let backing = linux_mmap::FileBacking {
            path,
            size: entry.size as u64,
            offset,
            shared,
            readable_fd,
            writable_fd,
            uid,
            gid,
        };
        process::linux_mmap_file(self.index, length, prot, backing)
    }

    fn mprotect(&mut self, address: u64, length: u64, prot: u64) -> Result<(), i64> {
        process::linux_mprotect(self.index, address, length, prot)
    }

    fn munmap(&mut self, address: u64, length: u64) -> Result<(), i64> {
        process::linux_munmap(self.index, address, length)
    }

    fn clock_gettime(&mut self, clock: u8) -> Result<linux_syscall::TimeSpec, i64> {
        let (seconds, nanoseconds) = match clock {
            linux_syscall::CLOCK_REALTIME => crate::clock::realtime_timespec(),
            linux_syscall::CLOCK_MONOTONIC => crate::clock::monotonic_timespec(),
            _ => return Err(linux_syscall::EINVAL),
        };
        Ok(linux_syscall::TimeSpec {
            seconds,
            nanoseconds,
        })
    }

    fn nanosleep(&mut self, seconds: u64, nanoseconds: u64) -> Result<(), i64> {
        let millis = seconds
            .saturating_mul(1000)
            .saturating_add((nanoseconds + 999_999) / 1_000_000);
        if millis == 0 {
            sched::yield_now();
        } else {
            // The scheduler blocks this thread and keeps the timer tick
            // running, so other threads run while it sleeps.
            sched::sleep_ms(millis.min(60_000));
        }
        Ok(())
    }

    fn getpid(&mut self) -> u64 {
        process::current_pid() as u64
    }

    fn brk(&mut self, requested: u64) -> u64 {
        process::brk(self.index, requested)
    }

    fn gettid(&mut self) -> u64 {
        process::current_tid()
    }

    fn clone_thread(
        &mut self,
        flags: u64,
        child_stack: u64,
        parent_tid: u64,
        child_tid: u64,
        tls: u64,
    ) -> Result<u64, i64> {
        crate::user::clone_thread(
            self.index,
            self.frame,
            flags,
            child_stack,
            parent_tid,
            child_tid,
            tls,
        )
    }

    fn tgkill(&mut self, tgid: u64, tid: u64, signal: u64) -> Result<(), i64> {
        if signal > 64 {
            return Err(linux_syscall::EINVAL);
        }
        let Some(index) = process::thread_process(tgid as u32, tid) else {
            return Err(linux_syscall::ESRCH);
        };
        if signal == 0 {
            return Ok(());
        }
        if signal == 9 {
            process::request_kill(index, -9);
            sched::kill_process(index, -9);
            return Ok(());
        }
        // No signal handlers yet: signals are process-wide state and a
        // non-fatal signal is accepted without changing execution.
        Ok(())
    }

    fn futex_wait(&mut self, address: u64, expected: u64, timeout: u64) -> Result<(), i64> {
        sched::futex_wait(self.root, address, expected as u32, timeout)
    }

    fn futex_wake(&mut self, address: u64, count: u64) -> Result<u64, i64> {
        sched::futex_wake(self.index, address, count)
    }

    fn yield_thread(&mut self) -> Result<(), i64> {
        sched::yield_now();
        Ok(())
    }

    fn termios(&mut self) -> Result<linux_syscall::Termios, i64> {
        process::linux_termios(self.index).ok_or(linux_syscall::ENOTTY)
    }

    fn set_termios(&mut self, termios: linux_syscall::Termios) -> Result<(), i64> {
        if process::linux_set_termios(self.index, termios) {
            Ok(())
        } else {
            Err(linux_syscall::ENOTTY)
        }
    }

    fn close_cloexec_fds(&mut self) -> usize {
        process::linux_close_cloexec(self.index)
    }

    fn execve(
        &mut self,
        path: &str,
        argv: &[&[u8]],
        envp: &[&[u8]],
    ) -> Result<linux_syscall::ExecImage, i64> {
        crate::user::exec_linux_path(self.index, path, argv, envp)
    }

    fn socket(&mut self, nonblocking: bool, cloexec: bool) -> Result<u64, i64> {
        let id = crate::net::socket::create(self.index, nonblocking)?;
        let flags = (if nonblocking { linux_syscall::O_NONBLOCK } else { 0 })
            | (if cloexec { linux_syscall::O_CLOEXEC } else { 0 });
        match process::linux_fd_alloc_socket(self.index, flags, id) {
            Some(fd) => Ok(fd),
            None => {
                crate::net::socket::release(id);
                Err(linux_syscall::EMFILE)
            }
        }
    }

    fn socket_bind(&mut self, fd: u64, address: [u8; 4], port: u16) -> Result<(), i64> {
        let id = self.socket_id(fd)?;
        crate::net::socket::bind(id, address, port)
    }

    fn socket_listen(&mut self, fd: u64, backlog: u32) -> Result<(), i64> {
        let id = self.socket_id(fd)?;
        crate::net::socket::listen(id, backlog)
    }

    fn socket_connect(&mut self, fd: u64, address: [u8; 4], port: u16) -> Result<(), i64> {
        let id = self.socket_id(fd)?;
        crate::net::socket::connect(id, address, port)
    }

    fn socket_accept(&mut self, fd: u64) -> Result<(u64, Option<linux_syscall::SockAddrIn>), i64> {
        let id = self.socket_id(fd)?;
        let (child, peer) = crate::net::socket::accept(id)?;
        match process::linux_fd_alloc_socket(self.index, 0, child) {
            Some(new_fd) => Ok((new_fd, peer)),
            None => {
                crate::net::socket::release(child);
                Err(linux_syscall::EMFILE)
            }
        }
    }

    fn socket_sendto(
        &mut self,
        fd: u64,
        address: u64,
        count: u64,
        _flags: u32,
        _destination: Option<linux_syscall::SockAddrIn>,
    ) -> Result<u64, i64> {
        let id = self.socket_id(fd)?;
        if count == 0 {
            return Ok(0);
        }
        let Some(source) = copy_user_bytes(self.root, address, count, false) else {
            return Err(linux_syscall::EFAULT);
        };
        let mut data = alloc::vec![0u8; count as usize];
        paging::user_access_begin();
        data.copy_from_slice(source);
        paging::user_access_end();
        match crate::net::socket::send(id, &data) {
            Ok(bytes) => Ok(bytes as u64),
            Err(errno) => Err(errno),
        }
    }

    fn socket_recvfrom(
        &mut self,
        fd: u64,
        address: u64,
        count: u64,
        _flags: u32,
    ) -> Result<(u64, Option<linux_syscall::SockAddrIn>), i64> {
        let id = self.socket_id(fd)?;
        if count == 0 {
            return Ok((0, crate::net::socket::peer(id)));
        }
        let mut buffer = alloc::vec![0u8; count as usize];
        let amount = crate::net::socket::recv(id, &mut buffer)?;
        if amount > 0 && !self.write_user_bytes(address, &buffer[..amount]) {
            return Err(linux_syscall::EFAULT);
        }
        Ok((amount as u64, crate::net::socket::peer(id)))
    }
}

impl LinuxServices {
    fn socket_id(&self, fd: u64) -> Result<usize, i64> {
        match process::linux_fd(self.index, fd) {
            linux_syscall::FdKind::Closed => Err(linux_syscall::EBADF),
            linux_syscall::FdKind::Socket => {
                process::linux_fd_socket(self.index, fd).ok_or(linux_syscall::EBADF)
            }
            _ => Err(linux_syscall::ENOTSOCK),
        }
    }
}

fn dispatch_linux(number: u64, args: [u64; 6], frame: *mut SyscallFrame) -> u64 {
    let Some(index) = process::current_index() else {
        return (-linux_syscall::ENOSYS) as u64;
    };
    let Some(root) = current_root() else {
        return (-linux_syscall::EFAULT) as u64;
    };
    let bounds = linux_syscall::UserBounds {
        base: paging::USER_BASE,
        limit: paging::USER_LIMIT,
    };
    let mut services = LinuxServices { index, root, frame };
    match linux_syscall::dispatch(number, args, bounds, &mut services) {
        linux_syscall::Outcome::Return(value) => value as u64,
        linux_syscall::Outcome::Exit(code) => {
            if number == linux_syscall::SYS_EXIT_GROUP {
                sched::exit_group(code)
            } else {
                sched::exit_code(code)
            }
        }
        linux_syscall::Outcome::Exec(image) => {
            if !frame.is_null() {
                // SAFETY: the assembly stub owns this live frame on the current
                // kernel stack and reads it back before sysretq.
                unsafe {
                    let frame = &mut *frame;
                    frame.rip = image.entry;
                    frame.user_rsp = image.stack;
                    frame.rbx = 0;
                    frame.rdx = 0;
                    frame.rsi = 0;
                    frame.rdi = 0;
                    frame.rbp = 0;
                    frame.r8 = 0;
                    frame.r9 = 0;
                    frame.r10 = 0;
                    frame.r12 = 0;
                    frame.r13 = 0;
                    frame.r14 = 0;
                    frame.r15 = 0;
                }
            }
            0
        }
    }
}

/// Rust syscall dispatcher. The assembly stub has already switched stacks and
/// saved the complete user register frame.
#[no_mangle]
pub extern "C" fn angel_syscall_dispatch(frame: *mut SyscallFrame) -> u64 {
    SYSCALL_COUNT.fetch_add(1, Ordering::Relaxed);
    let result = dispatch_inner(frame);
    // A pending unblocked signal is handled at this return to ring 3. Fatal
    // signals exit here; SIGSTOP blocks the thread until SIGCONT.
    signals::deliver_current();
    result
}

fn dispatch_inner(frame: *mut SyscallFrame) -> u64 {
    if frame.is_null() {
        return ERROR;
    }
    if process::kill_requested_current() {
        sched::exit_code(-2);
    }
    // SAFETY: the assembly stub points RCX at its own live kernel-stack frame.
    let number = unsafe { (*frame).number };
    let rdi = unsafe { (*frame).rdi };
    let rsi = unsafe { (*frame).rsi };
    let rdx = unsafe { (*frame).rdx };
    let r10 = unsafe { (*frame).r10 };
    let r8 = unsafe { (*frame).r8 };
    let r9 = unsafe { (*frame).r9 };

    let abi = match process::current_index() {
        Some(index) if process::uses_linux(index) => linux_syscall::Abi::Linux,
        _ => linux_syscall::Abi::Native,
    };
    let result = linux_syscall::route(
        abi,
        || match number {
        SYS_WRITE => {
            let Some(root) = current_root() else {
                return ERROR;
            };
            let Some(index) = process::current_index() else {
                return ERROR;
            };
            let fd = rdi;
            match pipes::fd_type(index, fd) {
                Some(pipes::FdType::PipeWrite(_)) => {
                    return pipes::pipe_write(root, index, fd, rsi, rdx) as u64;
                }
                Some(pipes::FdType::Stdout) | Some(pipes::FdType::Stderr) => {
                    let Some(bytes) = copy_user_bytes(root, rsi, rdx, false) else {
                        return EFAULT;
                    };
                    paging::user_access_begin();
                    let written = write_serial(bytes);
                    paging::user_access_end();
                    return written;
                }
                _ => return EBADF,
            }
        }
        SYS_READ => {
            let Some(root) = current_root() else {
                return ERROR;
            };
            let Some(index) = process::current_index() else {
                return ERROR;
            };
            let fd = rdi;
            match pipes::fd_type(index, fd) {
                Some(pipes::FdType::PipeRead(_)) => {
                    return pipes::pipe_read(root, index, fd, rsi, rdx) as u64;
                }
                Some(pipes::FdType::Stdin) => {
                    let Some(buffer) = copy_user_bytes_mut(root, rsi, rdx) else {
                        return EFAULT;
                    };
                    let mut count = 0usize;
                    paging::user_access_begin();
                    while count < buffer.len() {
                        match serial::try_read() {
                            Some(byte) => {
                                buffer[count] = byte;
                                count += 1;
                            }
                            None => break,
                        }
                    }
                    paging::user_access_end();
                    return if count == 0 {
                        ERROR
                    } else {
                        count as u64
                    };
                }
                _ => return EBADF,
            }
        }
        SYS_EXIT => {
            sched::exit_code(rdi as i32);
        }
        SYS_GETPID => process::current_pid() as u64,
        SYS_GETUID => process::current_credentials().0 as u64,
        SYS_GETGID => process::current_credentials().1 as u64,
        SYS_STAT | SYS_LSTAT => {
            let Some(root) = current_root() else {
                return ERROR;
            };
            let mut path_bytes = [0u8; 256];
            let Some(length) = copy_path(root, rdi, &mut path_bytes) else {
                return EINVAL as u64;
            };
            let Ok(path) = core::str::from_utf8(&path_bytes[..length]) else {
                return EINVAL as u64;
            };
            let creds = process::current_credentials_full();
            match crate::vfs::stat_as(path, creds) {
                Ok(item) => {
                    let encoded = permissions::encode_stat(
                        item.ino,
                        item.is_dir,
                        item.size as u32,
                        item.mode,
                        item.uid,
                        item.gid,
                    );
                    let Some(destination) = copy_user_bytes_mut(root, rsi, STAT_SIZE as u64) else {
                        return EINVAL as u64;
                    };
                    paging::user_access_begin();
                    destination.copy_from_slice(&encoded);
                    paging::user_access_end();
                    0
                }
                Err(error) => error.code as u64,
            }
        }
        SYS_CHMOD => {
            let Some(root) = current_root() else {
                return ERROR;
            };
            let mut path_bytes = [0u8; 256];
            let Some(length) = copy_path(root, rdi, &mut path_bytes) else {
                return EINVAL as u64;
            };
            let Ok(path) = core::str::from_utf8(&path_bytes[..length]) else {
                return EINVAL as u64;
            };
            let creds = process::current_credentials_full();
            let mode = (rsi & 0o777) as u16;
            match crate::vfs::chmod_as(path, creds, mode) {
                Ok(_) => 0,
                Err(error) => error.code as u64,
            }
        }
        SYS_CHOWN => {
            let Some(root) = current_root() else {
                return ERROR;
            };
            let mut path_bytes = [0u8; 256];
            let Some(length) = copy_path(root, rdi, &mut path_bytes) else {
                return EINVAL as u64;
            };
            let Ok(path) = core::str::from_utf8(&path_bytes[..length]) else {
                return EINVAL as u64;
            };
            let creds = process::current_credentials_full();
            let owner = rsi as u32;
            let group = rdx as u32;
            let uid = if owner == u32::MAX { None } else { Some(owner) };
            let gid = if group == u32::MAX { None } else { Some(group) };
            match crate::vfs::chown_as(path, creds, uid, gid) {
                Ok(_) => 0,
                Err(error) => error.code as u64,
            }
        }
        SYS_UMASK => {
            let Some(index) = process::current_index() else {
                return ERROR;
            };
            let previous = process::set_umask(index, (rdi & 0o777) as u16);
            previous as u64
        }
        SYS_PROC_LIST => {
            let Some(root) = current_root() else {
                return ERROR;
            };
            if rdi == 0 || rsi == 0 || rsi > process::MAX_PROCESSES as u64 {
                return ERROR;
            }
            let entry_size = core::mem::size_of::<process::Info>();
            let Some(bytes) = (rsi as usize).checked_mul(entry_size) else {
                return ERROR;
            };
            if bytes > 1 << 20 || !paging::user_range_ok(root, rdi, bytes as u64, true, false) {
                return ERROR;
            }
            let mut infos = [process::Info {
                pid: 0,
                parent: 0,
                state: 0,
                uid: 0,
                gid: 0,
                name: [0; 16],
                threads: 0,
            }; process::MAX_PROCESSES];
            let count = process::snapshot(&mut infos[..rsi as usize]);
            let source = unsafe {
                core::slice::from_raw_parts(infos.as_ptr() as *const u8, count * entry_size)
            };
            let Some(destination) = copy_user_bytes_mut(root, rdi, source.len() as u64) else {
                return ERROR;
            };
            paging::user_access_begin();
            destination.copy_from_slice(source);
            paging::user_access_end();
            count as u64
        }
        SYS_THREAD_LIST => {
            let Some(root) = current_root() else {
                return ERROR;
            };
            if rdi == 0 || rsi == 0 || rsi > 64 {
                return ERROR;
            }
            let entry_size = core::mem::size_of::<process::ThreadInfo>();
            let Some(bytes) = (rsi as usize).checked_mul(entry_size) else {
                return ERROR;
            };
            if bytes > 1 << 20 || !paging::user_range_ok(root, rdi, bytes as u64, true, false) {
                return ERROR;
            }
            let mut rows = [process::ThreadInfo {
                pid: 0,
                tid: 0,
                state: 0,
                cpu: 0,
            }; 64];
            let count = process::thread_snapshot(&mut rows[..rsi as usize]);
            let source = unsafe {
                core::slice::from_raw_parts(rows.as_ptr() as *const u8, count * entry_size)
            };
            let Some(destination) = copy_user_bytes_mut(root, rdi, source.len() as u64) else {
                return ERROR;
            };
            paging::user_access_begin();
            destination.copy_from_slice(source);
            paging::user_access_end();
            count as u64
        }
        SYS_YIELD => {
            sched::yield_now();
            0
        }
        SYS_SLEEP => {
            delay_ms(rdi.min(60_000));
            if process::kill_requested_current() {
                sched::exit_code(-2);
            }
            0
        }
        SYS_MMAP => {
            let Some(index) = process::current_index() else {
                return ERROR;
            };
            match process::mmap(index, rdi, rsi) {
                Some(address) => address,
                None => ERROR,
            }
        }
        SYS_IPC => {
            let Some(root) = current_root() else { return ERROR; };
            let Some(index) = process::current_index() else { return ERROR; };
            if rsi < crate::ipc::HEADER as u64 || rsi > crate::ipc::MAX_MESSAGE as u64
                || r10 < crate::ipc::HEADER as u64 || r10 > crate::ipc::MAX_MESSAGE as u64 {
                return ERROR;
            }
            let mut request = [0u8; crate::ipc::MAX_MESSAGE];
            let mut response = [0u8; crate::ipc::MAX_MESSAGE];
            let Some(source) = copy_user_bytes(root, rdi, rsi, false) else { return ERROR; };
            if !paging::user_range_ok(root, rdx, r10, true, false) { return ERROR; }
            paging::user_access_begin();
            request[..rsi as usize].copy_from_slice(source);
            paging::user_access_end();
            let result = crate::ipc::TABLE.lock().transact(
                process::pid(index), &request[..rsi as usize], &mut response[..r10 as usize], &crate::ipc::KernelServices
            );
            let Ok(length) = result else { return ERROR; };
            let Some(destination) = copy_user_bytes_mut(root, rdx, length as u64) else { return ERROR; };
            paging::user_access_begin();
            destination.copy_from_slice(&response[..length]);
            paging::user_access_end();
            length as u64
        }
        SYS_MUNMAP => {
            let Some(index) = process::current_index() else {
                return ERROR;
            };
            process::munmap(index, rdi, rsi)
        }
        SYS_SPAWN => {
            let Some(root) = current_root() else {
                return ERROR;
            };
            let mut name = [0u8; 32];
            paging::user_access_begin();
            let length = copy_user_string(root, rdi, &mut name);
            paging::user_access_end();
            let Some(length) = length else {
                return ERROR;
            };
            let Ok(name) = core::str::from_utf8(&name[..length]) else {
                return ERROR;
            };
            let parent = process::current_pid();
            let creds = process::current_credentials_full();
            match crate::user::spawn_with_credentials(
                name,
                parent,
                crate::smp::current_index(),
                creds,
                &[],
                &[],
            ) {
                Some(pid) => pid as u64,
                None => ERROR,
            }
        }
        SYS_SPAWN_ARGS => {
            let Some(root) = current_root() else {
                return ERROR;
            };
            let mut name = [0u8; 32];
            let mut arg_bytes = [[0u8; 128]; 8];
            let mut env_bytes = [[0u8; 128]; 8];
            let mut arg_lengths = [0usize; 8];
            let mut env_lengths = [0usize; 8];
            paging::user_access_begin();
            let copied = copy_user_string(root, rdi, &mut name).is_some()
                && copy_user_string_array(root, rsi, r10, &mut arg_bytes, &mut arg_lengths)
                && copy_user_string_array(root, r8, r9, &mut env_bytes, &mut env_lengths);
            paging::user_access_end();
            if !copied {
                crate::kprintln!("[args] copy failed rdi={:#x} rsi={:#x} argc={} r8={:#x} envc={}", rdi, rsi, r10, r8, r9);
                return ERROR;
            }
            let name_length = name.iter().position(|byte| *byte == 0).unwrap_or(0);
            let Ok(name) = core::str::from_utf8(&name[..name_length]) else {
                return ERROR;
            };
            let mut argv: [&[u8]; 8] = [&[]; 8];
            let mut envp: [&[u8]; 8] = [&[]; 8];
            for index in 0..r10 as usize {
                argv[index] = &arg_bytes[index][..arg_lengths[index]];
            }
            for index in 0..r9 as usize {
                envp[index] = &env_bytes[index][..env_lengths[index]];
            }
            let parent = process::current_pid();
            let creds = process::current_credentials_full();
            match crate::user::spawn_with_credentials(
                name,
                parent,
                crate::smp::current_index(),
                creds,
                &argv[..r10 as usize],
                &envp[..r9 as usize],
            ) {
                Some(pid) => pid as u64,
                None => {
                    crate::kprintln!("[args] spawn failed name={} argc={} envc={}", name, r10, r9);
                    ERROR
                }
            }
        }
        SYS_WAIT => {
            let parent = process::current_pid();
            let code = process::wait(parent, rdi as u32);
            code as u64
        }
        SYS_CLOSE => {
            let Some(index) = process::current_index() else {
                return ERROR;
            };
            if pipes::close_fd(index, rdi) {
                0
            } else {
                EBADF
            }
        }
        SYS_PIPE | LINUX_PIPE => {
            let Some(root) = current_root() else {
                return ERROR;
            };
            let Some(index) = process::current_index() else {
                return ERROR;
            };
            if rdi == 0 || !paging::user_range_ok(root, rdi, 8, true, false) {
                return EFAULT;
            }
            match pipes::create(index) {
                Ok((read_fd, write_fd)) => {
                    let Some(destination) = copy_user_bytes_mut(root, rdi, 8) else {
                        return EFAULT;
                    };
                    paging::user_access_begin();
                    destination[0..4].copy_from_slice(&read_fd.to_le_bytes());
                    destination[4..8].copy_from_slice(&write_fd.to_le_bytes());
                    paging::user_access_end();
                    0
                }
                Err(error) => error as u64,
            }
        }
        SYS_DUP | LINUX_DUP => {
            let Some(index) = process::current_index() else {
                return ERROR;
            };
            pipes::dup(index, rdi) as u64
        }
        SYS_DUP2 | LINUX_DUP2 => {
            let Some(index) = process::current_index() else {
                return ERROR;
            };
            pipes::dup2(index, rdi, rsi) as u64
        }
        SYS_KILL | LINUX_KILL => {
            let (uid, _) = process::current_credentials();
            if rdi == 0 || rdi > u32::MAX as u64 {
                return (-3i64) as u64;
            }
            signals::send_signal(uid, rdi as u32, rsi as i64) as u64
        }
        SYS_WAIT4 | LINUX_WAIT4 => {
            let Some(root) = current_root() else {
                return ERROR;
            };
            let parent_pid = process::current_pid();
            if rdx & !1 != 0 {
                return EINVAL_RET;
            }
            if rsi != 0 && !paging::user_range_ok(root, rsi, 4, true, false) {
                return EFAULT;
            }
            let (result, status) = process::wait4_call(parent_pid, rdi as i64, rdx);
            if result > 0 && rsi != 0 {
                let Some(destination) = copy_user_bytes_mut(root, rsi, 4) else {
                    return EFAULT;
                };
                paging::user_access_begin();
                destination.copy_from_slice(&status.to_le_bytes());
                paging::user_access_end();
            }
            result as u64
        }
        SYS_READ_FILE => {
            let Some(root) = current_root() else {
                return ERROR;
            };
            let mut path = [0u8; 128];
            paging::user_access_begin();
            let length = copy_user_string(root, rdi, &mut path);
            paging::user_access_end();
            let Some(length) = length else {
                return ERROR;
            };
            let Ok(path) = core::str::from_utf8(&path[..length]) else {
                return ERROR;
            };
            let (uid, gid) = process::current_credentials();
            let data = match crate::vfs::read_file(path, uid, gid) {
                Ok(data) => data,
                Err("file does not exist") => return ERROR - 1,
                Err("permission denied") => return ERROR - 2,
                Err(_) => return ERROR - 4,
            };
            if data.len() as u64 > rdx {
                return ERROR - 3;
            }
            if data.is_empty() {
                return 0;
            }
            let Some(destination) = copy_user_bytes_mut(root, rsi, data.len() as u64) else {
                return ERROR;
            };
            paging::user_access_begin();
            destination.copy_from_slice(&data);
            paging::user_access_end();
            data.len() as u64
        }
        SYS_VIDEO_FRAME => {
            let pid = process::current_pid();
            if !crate::wallpaper::runtime::authorized(pid) { return ERROR; }
            let (width, height) = (rsi as u32, rdx as u32);
            let count = match width.checked_mul(height) {
                Some(value) if width > 0 && height > 0
                    && width <= crate::wallpaper::video::MAX_WIDTH
                    && height <= crate::wallpaper::video::MAX_HEIGHT => value as usize,
                _ => return ERROR,
            };
            let bytes = count * 4;
            if r8 != bytes as u64 || rdi & 3 != 0 { return ERROR; }
            let Some(root) = current_root() else { return ERROR; };
            if !paging::user_range_ok(root, rdi, bytes as u64, false, false) { return ERROR; }
            let mut copy = alloc::vec::Vec::<u32>::new();
            if copy.try_reserve_exact(count).is_err() { return ERROR; }
            copy.resize(count, 0);
            paging::user_access_begin();
            // SAFETY: the full user range was validated above, and the private
            // address space remains mapped for this process's syscall.
            unsafe { core::ptr::copy_nonoverlapping(rdi as *const u32, copy.as_mut_ptr(), count); }
            paging::user_access_end();
            match crate::wallpaper::runtime::submit(pid, width, height, r10, &copy) {
                Ok(()) => 0,
                Err(_) => ERROR,
            }
        }
        SYS_VIDEO_FAIL => {
            let reason = match rdi {
                1 => "unsupported codec",
                2 => "malformed video file",
                3 => "low video memory",
                _ => return ERROR,
            };
            if crate::wallpaper::runtime::fail(process::current_pid(), reason) { 0 } else { ERROR }
        }
        SYS_INIT_CTL => {
            if process::current_credentials().0 != 0 {
                return ERROR;
            }
            match rdi {
                0 => {
                    let Some(root) = current_root() else {
                        return ERROR;
                    };
                    if rsi == 0 || rdx > INIT_STATUS_CAP as u64 {
                        return ERROR;
                    }
                    let Some(bytes) = copy_user_bytes(root, rsi, rdx, false) else {
                        return ERROR;
                    };
                    let mut status = INIT_STATUS.lock();
                    let count = bytes.len().min(INIT_STATUS_CAP);
                    paging::user_access_begin();
                    status.bytes[..count].copy_from_slice(&bytes[..count]);
                    paging::user_access_end();
                    status.len = count;
                    count as u64
                }
                1 => init_shutdown_requested() as u64,
                2 => {
                    INIT_SHUTDOWN_DONE.store(true, Ordering::Release);
                    0
                }
                _ => ERROR,
            }
        }
        SYS_SIGMASK => signals::set_blocked_mask(rdi) as u64,
        SYS_SIGNAL => signals::set_ignore(rdi as i64, rsi != 0) as u64,
        _ => ERROR,
    },
        || dispatch_linux(number, [rdi, rsi, rdx, r10, r8, r9], frame),
    );
    // A signal, exit_group or sibling fault may have marked this thread for
    // termination while the syscall was executing. Do not return to user mode.
    if let Some(code) = sched::current_kill_code() {
        sched::exit_code(code);
    }
    result
}
