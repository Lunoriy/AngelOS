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

    # Save the caller's XMM/x87 state before Rust kernel code can clobber it.
    mov rax, qword ptr gs:88
    test rax, rax
    jz .Lsys_save_done
    fxsave64 [rax]
.Lsys_save_done:
    mov rbp, rsp
    sub rsp, 40
    and rsp, -16
    mov rdi, rbp
    call angel_syscall_dispatch
    mov rsp, rbp
    mov qword ptr [rbp], rax
    mov rax, qword ptr gs:88
    test rax, rax
    jz .Lsys_restore_done
    fxrstor64 [rax]
.Lsys_restore_done:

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

/// Program the ring-3 FS base (IA32_FS_BASE, MSR 0xC000_0100).
pub fn set_fs_base(base: u64) {
    write_msr(0xC000_0100, base);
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

    fn device_stat(rdev: u64) -> linux_syscall::Stat {
        let now = crate::clock::now().unix();
        linux_syscall::Stat {
            nlink: 1,
            mode: linux_syscall::S_IFCHR | 0o666,
            rdev,
            blksize: 4096,
            atime_sec: now,
            mtime_sec: now,
            ctime_sec: now,
            ..linux_syscall::Stat::default()
        }
    }

    fn linux_stat(path: &str) -> Result<linux_syscall::Stat, i64> {
        if crate::linux_shm::is_dir(path) {
            let now = crate::clock::now().unix();
            return Ok(linux_syscall::Stat {
                nlink: 2,
                mode: linux_syscall::S_IFDIR | 0o1777,
                blksize: 4096,
                atime_sec: now,
                mtime_sec: now,
                ctime_sec: now,
                ..linux_syscall::Stat::default()
            });
        }
        if let Some(size) = crate::linux_shm::size(path) {
            let now = crate::clock::now().unix();
            return Ok(linux_syscall::Stat {
                nlink: 1,
                mode: linux_syscall::S_IFREG | 0o600,
                size: size as i64,
                blocks: ((size as i64) + 511) / 512,
                blksize: 4096,
                atime_sec: now,
                mtime_sec: now,
                ctime_sec: now,
                ..linux_syscall::Stat::default()
            });
        }
        if is_proc_maps(path) {
            let now = crate::clock::now().unix();
            return Ok(linux_syscall::Stat {
                nlink: 1,
                mode: linux_syscall::S_IFREG | 0o444,
                blksize: 4096,
                atime_sec: now,
                mtime_sec: now,
                ctime_sec: now,
                ..linux_syscall::Stat::default()
            });
        }
        match path {
            "/dev/null" => return Ok(Self::device_stat((1 << 8) | 3)),
            "/dev/zero" => return Ok(Self::device_stat((1 << 8) | 5)),
            "/dev/random" => return Ok(Self::device_stat((1 << 8) | 8)),
            "/dev/urandom" => return Ok(Self::device_stat((1 << 8) | 9)),
            "/dev" => {
                let now = crate::clock::now().unix();
                return Ok(linux_syscall::Stat {
                    dev: 1,
                    ino: 1,
                    nlink: 2,
                    mode: linux_syscall::S_IFDIR | 0o755,
                    blksize: 4096,
                    atime_sec: now,
                    mtime_sec: now,
                    ctime_sec: now,
                    ..linux_syscall::Stat::default()
                });
            }
            _ => {}
        }
        if crate::linux_runtime::owns_path(path) {
            return crate::linux_runtime::stat(path);
        }
        let entry = crate::vfs::stat(path).ok_or(linux_syscall::ENOENT)?;
        Ok(Self::stat_entry(&entry))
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

fn is_proc_maps(path: &str) -> bool {
    matches!(
        path,
        "/proc/self/maps" | "/proc/thread-self/maps" | "/proc/self/smaps" | "/proc/thread-self/smaps"
    )
}

/// Render a small Linux-style `/proc/self/maps` view from the live page tables
/// and recorded file mappings.
fn render_proc_maps(index: usize, out: &mut [u8], offset: usize) -> usize {
    use core::fmt::Write as _;
    let root = process::root(index);
    if root == 0 {
        return 0;
    }
    let mut runs: alloc::vec::Vec<(u64, u64, bool, bool)> = alloc::vec::Vec::new();
    let mut page = paging::next_user_page(root, paging::USER_BASE, paging::USER_LIMIT);
    while let Some(found) = page {
        let Some(perm) = paging::permissions_in(root, found) else {
            break;
        };
        let writable = perm.writable;
        let executable = perm.executable;
        if let Some(last) = runs.last_mut() {
            if last.1 == found && last.2 == writable && last.3 == executable {
                last.1 = found + 4096;
            } else {
                runs.push((found, found + 4096, writable, executable));
            }
        } else {
            runs.push((found, found + 4096, writable, executable));
        }
        page = paging::next_user_page(root, found + 4096, paging::USER_LIMIT);
    }
    let mut text = alloc::string::String::new();
    for (start, end, writable, executable) in runs {
        let perms = match (writable, executable) {
            (true, true) => "rwxp",
            (true, false) => "rw-p",
            (false, true) => "r-xp",
            (false, false) => "r--p",
        };
        let (path, file_offset) = process::linux_mapping_file(index, start)
            .unwrap_or_else(|| (alloc::string::String::new(), 0));
        let _ = writeln!(
            text,
            "{:x}-{:x} {} {:08x} 00:00 0 {}",
            start, end, perms, file_offset, path
        );
    }
    let bytes = text.as_bytes();
    if offset >= bytes.len() {
        return 0;
    }
    let amount = (bytes.len() - offset).min(out.len());
    out[..amount].copy_from_slice(&bytes[offset..offset + amount]);
    amount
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

    fn open_at(&mut self, dirfd: u64, path: &str, flags: u32, mode: u32) -> Result<u64, i64> {
        if path.is_empty() {
            return Err(linux_syscall::ENOENT);
        }
        if path.starts_with('/') || dirfd == linux_syscall::AT_FDCWD {
            return self.open_file(path, flags, mode);
        }
        let (base, is_dir) = self.open_path(dirfd)?;
        if !is_dir {
            return Err(linux_syscall::ENOTDIR);
        }
        let joined = alloc::format!("{}/{}", base.trim_end_matches('/'), path);
        if joined.len() > linux_syscall::PATH_MAX {
            return Err(linux_syscall::ENAMETOOLONG);
        }
        self.open_file(&joined, flags, mode)
    }

    fn open_file(&mut self, path: &str, flags: u32, mode: u32) -> Result<u64, i64> {
        match path {
            "/dev/null" | "/dev/zero" => {
                let stored = flags & (linux_syscall::O_NONBLOCK | linux_syscall::O_CLOEXEC);
                // /dev/zero reads infinite zeros; reuse the random device kind
                // only for /dev/urandom. /dev/zero behaves as a readable null
                // source of zero bytes, which no early Firefox path needs.
                return process::linux_fd_alloc_object(self.index, linux_syscall::FdKind::Null, stored, 0)
                    .ok_or(linux_syscall::EMFILE);
            }
            "/dev/random" | "/dev/urandom" => {
                let stored = flags & (linux_syscall::O_NONBLOCK | linux_syscall::O_CLOEXEC);
                return process::linux_fd_alloc_object(self.index, linux_syscall::FdKind::Random, stored, 0)
                    .ok_or(linux_syscall::EMFILE);
            }
            _ => {}
        }
        if crate::linux_shm::is_dir(path) {
            if flags & linux_syscall::O_DIRECTORY == 0 {
                return Err(linux_syscall::EISDIR);
            }
            let fd = process::linux_fd_alloc(self.index, flags).ok_or(linux_syscall::EMFILE)?;
            if !process::linux_open_store(self.index, fd, path, true) {
                process::linux_fd_close(self.index, fd);
                return Err(linux_syscall::EMFILE);
            }
            return Ok(fd);
        }
        if crate::linux_shm::is_path(path) {
            if flags & linux_syscall::O_DIRECTORY != 0 {
                return Err(linux_syscall::ENOTDIR);
            }
            crate::linux_shm::open(
                path,
                flags & linux_syscall::O_CREAT != 0,
                flags & linux_syscall::O_EXCL != 0,
                flags & linux_syscall::O_TRUNC != 0,
            )?;
            let fd = process::linux_fd_alloc(self.index, flags).ok_or(linux_syscall::EMFILE)?;
            if !process::linux_open_store(self.index, fd, path, false) {
                process::linux_fd_close(self.index, fd);
                return Err(linux_syscall::EMFILE);
            }
            return Ok(fd);
        }
        if is_proc_maps(path) {
            let stored = flags & (linux_syscall::O_NONBLOCK | linux_syscall::O_CLOEXEC);
            let fd = process::linux_fd_alloc_object(
                self.index,
                linux_syscall::FdKind::File,
                stored,
                0,
            )
            .ok_or(linux_syscall::EMFILE)?;
            if !process::linux_open_store(self.index, fd, path, false) {
                process::linux_fd_close(self.index, fd);
                return Err(linux_syscall::EMFILE);
            }
            return Ok(fd);
        }
        if crate::linux_runtime::owns_path(path) {
            let stat = Self::linux_stat(path)?;
            if linux_syscall::writable_flags(flags)
                || flags & (linux_syscall::O_TRUNC | linux_syscall::O_CREAT | linux_syscall::O_APPEND) != 0
            {
                return Err(linux_syscall::EROFS);
            }
            let fd = process::linux_fd_alloc(self.index, flags).ok_or(linux_syscall::EMFILE)?;
            let is_dir = stat.mode & linux_syscall::S_IFMT == linux_syscall::S_IFDIR;
            if flags & linux_syscall::O_DIRECTORY != 0 && !is_dir {
                process::linux_fd_close(self.index, fd);
                return Err(linux_syscall::ENOTDIR);
            }
            if !process::linux_open_store(self.index, fd, path, is_dir) {
                process::linux_fd_close(self.index, fd);
                return Err(linux_syscall::EMFILE);
            }
            return Ok(fd);
        }
        let (uid, gid) = self.credentials();
        let existing = crate::vfs::stat(path);
        let mut is_dir = false;
        match existing {
            Some(entry) => {
                if flags & linux_syscall::O_CREAT != 0 && flags & linux_syscall::O_EXCL != 0 {
                    return Err(linux_syscall::EEXIST);
                }
                if entry.is_dir {
                    if flags & 3 != linux_syscall::O_RDONLY
                        || flags & (linux_syscall::O_TRUNC | linux_syscall::O_APPEND) != 0
                    {
                        return Err(linux_syscall::EISDIR);
                    }
                    is_dir = true;
                } else if flags & linux_syscall::O_DIRECTORY != 0 {
                    return Err(linux_syscall::ENOTDIR);
                } else if flags & linux_syscall::O_TRUNC != 0
                    && linux_syscall::writable_flags(flags)
                {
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
        let amount = if is_proc_maps(&path) {
            render_proc_maps(self.index, &mut buffer, offset)
        } else if crate::linux_shm::is_path(&path) {
            crate::linux_shm::read_at(&path, offset as u64, &mut buffer)?
        } else if crate::linux_runtime::owns_path(&path) {
            crate::linux_runtime::read_at(&path, offset as u64, &mut buffer)?
        } else {
            crate::vfs::read_at(&path, offset, &mut buffer, uid, gid).map_err(vfs_errno)?
        };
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
        if crate::linux_shm::is_path(&path) {
            let amount = crate::linux_shm::write_at(&path, offset as u64, &data)?;
            return Ok(amount as u64);
        }
        let (uid, gid) = self.credentials();
        crate::vfs::write_at(&path, offset, &data, uid, gid).map_err(vfs_errno)?;
        Ok(data.len() as u64)
    }

    fn file_size(&mut self, fd: u64) -> Result<u64, i64> {
        let (path, _) = self.open_path(fd)?;
        Ok(Self::linux_stat(&path)?.size as u64)
    }

    fn fstat(&mut self, fd: u64) -> Result<linux_syscall::Stat, i64> {
        match process::linux_fd(self.index, fd) {
            linux_syscall::FdKind::Closed => Err(linux_syscall::EBADF),
            linux_syscall::FdKind::ConsoleIn | linux_syscall::FdKind::ConsoleOut => {
                Ok(Self::console_stat())
            }
            linux_syscall::FdKind::File => {
                let (path, _) = self.open_path(fd)?;
                Self::linux_stat(&path)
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
            linux_syscall::FdKind::Null | linux_syscall::FdKind::Random => {
                Ok(Self::device_stat((1 << 8) | 3))
            }
            linux_syscall::FdKind::PipeRead | linux_syscall::FdKind::PipeWrite => {
                let now = crate::clock::now().unix();
                Ok(linux_syscall::Stat {
                    nlink: 1,
                    mode: 0o010000 | 0o600,
                    blksize: 4096,
                    atime_sec: now,
                    mtime_sec: now,
                    ctime_sec: now,
                    ..linux_syscall::Stat::default()
                })
            }
            linux_syscall::FdKind::UnixSocket => {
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
            linux_syscall::FdKind::EventFd
            | linux_syscall::FdKind::Epoll
            | linux_syscall::FdKind::TimerFd
            | linux_syscall::FdKind::SignalFd
            | linux_syscall::FdKind::MemFd => {
                let now = crate::clock::now().unix();
                Ok(linux_syscall::Stat {
                    nlink: 1,
                    mode: 0o100000 | 0o600,
                    blksize: 4096,
                    atime_sec: now,
                    mtime_sec: now,
                    ctime_sec: now,
                    ..linux_syscall::Stat::default()
                })
            }
        }
    }

    fn stat_at(&mut self, dirfd: u64, path: &str, flags: u32) -> Result<linux_syscall::Stat, i64> {
        if path.is_empty() {
            return if flags & linux_syscall::AT_EMPTY_PATH != 0 {
                if dirfd == linux_syscall::AT_FDCWD { Self::linux_stat(".") } else { self.fstat(dirfd) }
            } else {
                Err(linux_syscall::ENOENT)
            };
        }
        if path.starts_with('/') || dirfd == linux_syscall::AT_FDCWD {
            return Self::linux_stat(path);
        }
        let (base, is_dir) = self.open_path(dirfd)?;
        if !is_dir {
            return Err(linux_syscall::ENOTDIR);
        }
        let joined = alloc::format!("{}/{}", base.trim_end_matches('/'), path);
        if joined.len() > linux_syscall::PATH_MAX {
            return Err(linux_syscall::ENAMETOOLONG);
        }
        Self::linux_stat(&joined)
    }

    fn unlink_path(&mut self, path: &str) -> Result<(), i64> {
        if crate::linux_shm::is_path(path) {
            return crate::linux_shm::unlink(path);
        }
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
        let (directory_ino, directory_parent, children): (u64, u64, alloc::vec::Vec<(u64, bool, alloc::string::String)>) =
            if crate::linux_runtime::owns_path(&path) {
                let stat = crate::linux_runtime::stat(&path)?;
                if stat.mode & linux_syscall::S_IFMT != linux_syscall::S_IFDIR {
                    return Err(linux_syscall::ENOTDIR);
                }
                (stat.ino, stat.ino, crate::linux_runtime::list(&path)?)
            } else {
                let directory = crate::vfs::stat(&path).ok_or(linux_syscall::ENOENT)?;
                if !directory.is_dir {
                    return Err(linux_syscall::ENOTDIR);
                }
                let (uid, gid) = self.credentials();
                let entries = crate::vfs::list(&path, uid, gid).map_err(vfs_errno)?;
                (
                    directory.ino,
                    directory.parent,
                    entries.into_iter().map(|c| (c.ino, c.is_dir, c.name)).collect(),
                )
            };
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
                0 => (directory_ino, linux_syscall::DT_DIR, ".", 1),
                1 => (directory_parent, linux_syscall::DT_DIR, "..", 2),
                _ => {
                    let child = &children[index - 2];
                    (
                        child.0,
                        if child.1 {
                            linux_syscall::DT_DIR
                        } else {
                            linux_syscall::DT_REG
                        },
                        child.2.as_str(),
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

    fn mmap_at(
        &mut self,
        address: u64,
        length: u64,
        prot: u64,
        fixed: bool,
    ) -> Result<u64, i64> {
        process::linux_mmap_at(self.index, address, length, prot, fixed)
    }

    fn mmap_file(
        &mut self,
        fd: u64,
        length: u64,
        prot: u64,
        shared: bool,
        offset: u64,
    ) -> Result<u64, i64> {
        self.mmap_file_at(fd, 0, length, prot, shared, offset, false)
    }

    #[allow(clippy::too_many_arguments)]
    fn mmap_file_at(
        &mut self,
        fd: u64,
        address: u64,
        length: u64,
        prot: u64,
        shared: bool,
        offset: u64,
        fixed: bool,
    ) -> Result<u64, i64> {
        if process::linux_fd(self.index, fd) != linux_syscall::FdKind::File {
            return Err(linux_syscall::EBADF);
        }
        let (path, is_dir) = self.open_path(fd)?;
        if is_dir {
            return Err(linux_syscall::EACCES);
        }
        let stat = Self::linux_stat(&path)?;
        let fd_flags = process::linux_fd_flags(self.index, fd);
        let access = fd_flags & 3;
        let writable_fd = access != linux_syscall::O_RDONLY;
        let readable_fd = access != linux_syscall::O_WRONLY;
        let (uid, gid) = self.credentials();
        let backing = linux_mmap::FileBacking {
            path,
            size: stat.size as u64,
            offset,
            shared,
            readable_fd,
            writable_fd,
            uid,
            gid,
        };
        process::linux_mmap_file_at(self.index, address, length, prot, backing, fixed)
    }

    fn arch_prctl(&mut self, code: u64, address: u64) -> Result<u64, i64> {
        match code {
            linux_syscall::ARCH_SET_FS => {
                if address < paging::USER_BASE || address >= paging::USER_LIMIT {
                    return Err(linux_syscall::EINVAL);
                }
                sched::set_current_fs_base(address);
                Ok(0)
            }
            linux_syscall::ARCH_GET_FS => {
                let base = sched::current_fs_base();
                if !self.write_user_bytes(address, &base.to_le_bytes()) {
                    return Err(linux_syscall::EFAULT);
                }
                Ok(0)
            }
            _ => Err(linux_syscall::EINVAL),
        }
    }

    fn read_link(&mut self, path: &str, out: &mut [u8]) -> Result<usize, i64> {
        let target: &[u8] = match path {
            "/proc/self/exe" | "/proc/thread-self/exe" => crate::linux_runtime::FIREFOX.as_bytes(),
            "/proc/self/cwd" => b"/",
            _ => {
                return if Self::linux_stat(path).is_ok() {
                    Err(linux_syscall::EINVAL)
                } else {
                    Err(linux_syscall::ENOENT)
                };
            }
        };
        let amount = target.len().min(out.len());
        out[..amount].copy_from_slice(&target[..amount]);
        Ok(amount)
    }

    fn read_link_at(&mut self, dirfd: u64, path: &str, out: &mut [u8]) -> Result<usize, i64> {
        if path.starts_with('/') || dirfd == linux_syscall::AT_FDCWD {
            return self.read_link(path, out);
        }
        if path.is_empty() {
            return Err(linux_syscall::ENOENT);
        }
        let (base, is_dir) = self.open_path(dirfd)?;
        if !is_dir {
            return Err(linux_syscall::ENOTDIR);
        }
        let joined = alloc::format!("{}/{}", base.trim_end_matches('/'), path);
        if joined.len() > linux_syscall::PATH_MAX {
            return Err(linux_syscall::ENAMETOOLONG);
        }
        self.read_link(&joined, out)
    }

    fn get_random(&mut self, out: &mut [u8]) -> Result<(), i64> {
        static STATE: AtomicU64 = AtomicU64::new(0);
        let mut state = STATE.load(Ordering::Relaxed);
        if state == 0 {
            // Seed from the TSC and monotonic clock once; xorshift64 below is
            // enough for ASLR, hash seeds and protocol nonces in this VM.
            let tsc = unsafe { core::arch::x86_64::_rdtsc() };
            let (seconds, nanoseconds) = crate::clock::monotonic_timespec();
            state = tsc ^ ((seconds as u64) << 32) ^ nanoseconds as u64 ^ 0x9e37_79b9_7f4a_7c15;
            if state == 0 {
                state = 0x2545_f491_4f6c_dd1d;
            }
        }
        let mut index = 0usize;
        while index < out.len() {
            state ^= state << 13;
            state ^= state >> 7;
            state ^= state << 17;
            let bytes = state.to_le_bytes();
            let take = (out.len() - index).min(8);
            out[index..index + take].copy_from_slice(&bytes[..take]);
            index += take;
        }
        STATE.store(state, Ordering::Relaxed);
        Ok(())
    }

    fn unknown_syscall(&mut self, number: u64) {
        static LOGGED: core::sync::atomic::AtomicU32 = core::sync::atomic::AtomicU32::new(0);
        if LOGGED.fetch_add(1, Ordering::Relaxed) < 64 {
            crate::kprintln!(
                "[linux] syscall {} not implemented (pid {})",
                number,
                process::pid(self.index)
            );
        }
    }

    fn mprotect(&mut self, address: u64, length: u64, prot: u64) -> Result<(), i64> {
        process::linux_mprotect(self.index, address, length, prot)
    }

    fn munmap(&mut self, address: u64, length: u64) -> Result<(), i64> {
        process::linux_munmap(self.index, address, length)
    }

    fn clock_gettime(&mut self, clock: u8) -> Result<linux_syscall::TimeSpec, i64> {
        let (seconds, nanoseconds) = match clock {
            0 | 5 => crate::clock::realtime_timespec(),
            1 | 4 | 6 | 7 => crate::clock::monotonic_timespec(),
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

    fn clone_fork(
        &mut self,
        flags: u64,
        child_stack: u64,
        parent_tid: u64,
        child_tid: u64,
    ) -> Result<u64, i64> {
        crate::user::clone_fork(
            self.index,
            self.frame,
            flags,
            child_stack,
            parent_tid,
            child_tid,
        )
    }

    fn clone_vfork(
        &mut self,
        flags: u64,
        child_stack: u64,
        tls: u64,
    ) -> Result<u64, i64> {
        crate::user::clone_vfork(self.index, self.frame, flags, child_stack, tls)
    }

    fn wait_child(&mut self, pid: i64, options: u64) -> Result<(u64, u32), i64> {
        let parent = process::pid(self.index);
        let (result, status) = process::wait4_call(parent, pid, options);
        if result < 0 {
            Err(-result)
        } else {
            Ok((result as u64, status))
        }
    }

    fn waitid_child(
        &mut self,
        idtype: u64,
        id: u64,
        options: u64,
    ) -> Result<(u64, u32), i64> {
        let parent = process::pid(self.index);
        let (result, status) = process::waitid_call(parent, idtype, id, options);
        if result < 0 {
            Err(-result)
        } else {
            Ok((result as u64, status))
        }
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

    fn futex_wait(&mut self, address: u64, expected: u64, timeout_ms: u64) -> Result<(), i64> {
        sched::futex_wait(self.root, address, expected as u32, timeout_ms)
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

    fn credentials(&mut self) -> (u32, u32) {
        LinuxServices::credentials(self)
    }

    fn parent_pid(&mut self) -> u64 {
        1
    }

    fn fd_aux(&mut self, fd: u64) -> u64 {
        process::linux_fd_aux(self.index, fd)
    }

    fn fd_set_flags(&mut self, fd: u64, flags: u32) -> bool {
        process::linux_fd_set_flags(self.index, fd, flags)
    }

    fn fd_duplicate(
        &mut self,
        old: u64,
        target: Option<u64>,
        min: u64,
        cloexec: bool,
    ) -> Result<u64, i64> {
        process::linux_fd_duplicate(self.index, old, target, min, cloexec)
    }

    fn symlink_path(&mut self, target: &str, link: &str) -> Result<(), i64> {
        if crate::linux_runtime::owns_path(link) {
            return Err(linux_syscall::EROFS);
        }
        let (uid, gid) = self.credentials();
        crate::vfs::create_file_mode(link, target.as_bytes(), uid, gid, 0o777)
            .map(|_| ())
            .map_err(vfs_errno)
    }

    fn socketpair(&mut self, flags: u32) -> Result<(u64, u64), i64> {
        let (first_id, second_id) =
            crate::linux_ipc::socketpair_create().ok_or(linux_syscall::ENOSPC)?;
        let stored = flags & (linux_syscall::O_NONBLOCK | linux_syscall::O_CLOEXEC);
        let Some(first_fd) = process::linux_fd_alloc_object(
            self.index,
            linux_syscall::FdKind::UnixSocket,
            stored,
            first_id,
        ) else {
            crate::linux_ipc::socketpair_release(first_id);
            crate::linux_ipc::socketpair_release(second_id);
            return Err(linux_syscall::EMFILE);
        };
        let Some(second_fd) = process::linux_fd_alloc_object(
            self.index,
            linux_syscall::FdKind::UnixSocket,
            stored,
            second_id,
        ) else {
            process::linux_fd_close(self.index, first_fd);
            crate::linux_ipc::socketpair_release(second_id);
            return Err(linux_syscall::EMFILE);
        };
        Ok((first_fd, second_fd))
    }

    fn unix_read(&mut self, fd: u64, address: u64, count: u64) -> Result<u64, i64> {
        static R: core::sync::atomic::AtomicU32 = core::sync::atomic::AtomicU32::new(0);
        if R.fetch_add(1, core::sync::atomic::Ordering::Relaxed) < 200 {
        }
        let id = process::linux_fd_aux(self.index, fd);
        let nonblock = process::linux_fd_flags(self.index, fd) & linux_syscall::O_NONBLOCK != 0;
        let limit = count.min(crate::linux_ipc::SOCKET_CAPACITY as u64) as usize;
        let mut buffer = alloc::vec![0u8; limit];
        loop {
            let state = crate::linux_ipc::socketpair_state(id).ok_or(linux_syscall::EBADF)?;
            if state.own_ready || !state.peer_open {
                let amount = crate::linux_ipc::socketpair_pop(id, &mut buffer);
                if amount > 0 && !self.write_user_bytes(address, &buffer[..amount]) {
                    return Err(linux_syscall::EFAULT);
                }
                return Ok(amount as u64);
            }
            if nonblock {
                return Err(linux_syscall::EAGAIN);
            }
            sched::sleep_ms(1);
        }
    }

    fn unix_write(&mut self, fd: u64, address: u64, count: u64) -> Result<u64, i64> {
        static W: core::sync::atomic::AtomicU32 = core::sync::atomic::AtomicU32::new(0);
        if W.fetch_add(1, core::sync::atomic::Ordering::Relaxed) < 200 {
        }
        let id = process::linux_fd_aux(self.index, fd);
        let nonblock = process::linux_fd_flags(self.index, fd) & linux_syscall::O_NONBLOCK != 0;
        let mut buffer = alloc::vec![0u8; count.min(4096) as usize];
        let mut written = 0u64;
        while written < count {
            let state = crate::linux_ipc::socketpair_state(id).ok_or(linux_syscall::EBADF)?;
            if !state.peer_open {
                if written > 0 {
                    return Ok(written);
                }
                return Err(linux_syscall::EPIPE);
            }
            let room = crate::linux_ipc::SOCKET_CAPACITY - state.peer_len;
            if room > 0 {
                let chunk = ((count - written) as usize).min(room).min(buffer.len());
                if !self.read_user_bytes(address + written, &mut buffer[..chunk]) {
                    return Err(linux_syscall::EFAULT);
                }
                match crate::linux_ipc::socketpair_push(id, &buffer[..chunk]) {
                    Ok(amount) => written += amount as u64,
                    Err(linux_syscall::EAGAIN) => {}
                    Err(errno) => return Err(errno),
                }
                continue;
            }
            if nonblock {
                return if written > 0 {
                    Ok(written)
                } else {
                    Err(linux_syscall::EAGAIN)
                };
            }
            sched::sleep_ms(1);
        }
        Ok(written)
    }

    fn unix_sendmsg(
        &mut self,
        fd: u64,
        data: &[u8],
        fds: &[u64],
        nonblock: bool,
    ) -> Result<u64, i64> {
        if data.len() > crate::linux_ipc::SOCKET_CAPACITY {
            return Err(linux_syscall::EMSGSIZE);
        }
        let id = process::linux_fd_aux(self.index, fd);
        let nonblock =
            nonblock || process::linux_fd_flags(self.index, fd) & linux_syscall::O_NONBLOCK != 0;
        let mut payloads: alloc::vec::Vec<crate::linux_ipc::FdPayload> =
            alloc::vec::Vec::new();
        for &item in fds {
            match process::linux_fd_capture_payload(self.index, item) {
                Ok(payload) => payloads.push(payload),
                Err(errno) => {
                    for payload in payloads.drain(..) {
                        crate::linux_ipc::release_payload(&payload);
                    }
                    return Err(errno);
                }
            }
        }
        loop {
            let Some(state) = crate::linux_ipc::socketpair_state(id) else {
                for payload in payloads.drain(..) {
                    crate::linux_ipc::release_payload(&payload);
                }
                return Err(linux_syscall::EBADF);
            };
            if !state.peer_open {
                for payload in payloads.drain(..) {
                    crate::linux_ipc::release_payload(&payload);
                }
                return Err(linux_syscall::EPIPE);
            }
            if data.len() <= crate::linux_ipc::SOCKET_CAPACITY - state.peer_len {
                match crate::linux_ipc::socketpair_push_fds(id, data, &mut payloads) {
                    Ok(amount) => {
                        return Ok(amount as u64)
                    },
                    Err(linux_syscall::EAGAIN) => {}
                    Err(errno) => {
                        for payload in payloads.drain(..) {
                            crate::linux_ipc::release_payload(&payload);
                        }
                        return Err(errno);
                    }
                }
            }
            if nonblock {
                for payload in payloads.drain(..) {
                    crate::linux_ipc::release_payload(&payload);
                }
                return Err(linux_syscall::EAGAIN);
            }
            sched::sleep_ms(1);
        }
    }

    fn unix_recvmsg(
        &mut self,
        fd: u64,
        max: u64,
        max_fds: usize,
        nonblock: bool,
        cloexec: bool,
    ) -> Result<linux_syscall::UnixRecvResult, i64> {
        let id = process::linux_fd_aux(self.index, fd);
        let nonblock =
            nonblock || process::linux_fd_flags(self.index, fd) & linux_syscall::O_NONBLOCK != 0;
        let limit = max.min(crate::linux_ipc::SOCKET_CAPACITY as u64) as usize;
        let mut buffer = alloc::vec![0u8; limit];
        loop {
            let Some(state) = crate::linux_ipc::socketpair_state(id) else {
                return Err(linux_syscall::EBADF);
            };
            if state.own_ready || !state.peer_open {
                let (amount, payloads) =
                    crate::linux_ipc::socketpair_pop_with_rights(id, &mut buffer);
                buffer.truncate(amount);
                let mut installed = alloc::vec::Vec::new();
                let mut truncated = false;
                for (index, payload) in payloads.into_iter().enumerate() {
                    if index < max_fds {
                        match process::linux_fd_install_payload(self.index, payload, cloexec) {
                            Ok(new_fd) => installed.push(new_fd),
                            Err(_) => truncated = true,
                        }
                    } else {
                        crate::linux_ipc::release_payload(&payload);
                        truncated = true;
                    }
                }
                return Ok(linux_syscall::UnixRecvResult {
                    data: buffer,
                    fds: installed,
                    truncated,
                });
            }
            if nonblock {
                return Err(linux_syscall::EAGAIN);
            }
            sched::sleep_ms(1);
        }
    }

    fn pipe_create(&mut self, flags: u32) -> Result<(u64, u64), i64> {
        let id = crate::linux_ipc::pipe_create().ok_or(linux_syscall::ENOSPC)?;
        let stored = flags & (linux_syscall::O_NONBLOCK | linux_syscall::O_CLOEXEC);
        let Some(read_fd) = process::linux_fd_alloc_object(
            self.index,
            linux_syscall::FdKind::PipeRead,
            stored,
            id,
        ) else {
            crate::linux_ipc::pipe_release(id, true);
            crate::linux_ipc::pipe_release(id, false);
            return Err(linux_syscall::EMFILE);
        };
        let Some(write_fd) = process::linux_fd_alloc_object(
            self.index,
            linux_syscall::FdKind::PipeWrite,
            stored,
            id,
        ) else {
            process::linux_fd_close(self.index, read_fd);
            return Err(linux_syscall::EMFILE);
        };
        Ok((read_fd, write_fd))
    }

    fn pipe_read(&mut self, fd: u64, address: u64, count: u64) -> Result<u64, i64> {
        let id = process::linux_fd_aux(self.index, fd);
        let nonblock = process::linux_fd_flags(self.index, fd) & linux_syscall::O_NONBLOCK != 0;
        let mut buffer = alloc::vec![0u8; count as usize];
        loop {
            let state = crate::linux_ipc::pipe_state(id).ok_or(linux_syscall::EBADF)?;
            if state.len > 0 {
                let amount = crate::linux_ipc::pipe_read_into(id, &mut buffer);
                if amount == 0 {
                    return Err(linux_syscall::EAGAIN);
                }
                if !self.write_user_bytes(address, &buffer[..amount]) {
                    return Err(linux_syscall::EFAULT);
                }
                return Ok(amount as u64);
            }
            if state.writers == 0 {
                return Ok(0);
            }
            if nonblock {
                return Err(linux_syscall::EAGAIN);
            }
            sched::sleep_ms(1);
        }
    }

    fn pipe_write(&mut self, fd: u64, address: u64, count: u64) -> Result<u64, i64> {
        let id = process::linux_fd_aux(self.index, fd);
        let nonblock = process::linux_fd_flags(self.index, fd) & linux_syscall::O_NONBLOCK != 0;
        let mut buffer = alloc::vec![0u8; count.min(4096) as usize];
        let mut written = 0u64;
        while written < count {
            let state = crate::linux_ipc::pipe_state(id).ok_or(linux_syscall::EBADF)?;
            if state.readers == 0 {
                return Err(linux_syscall::EPIPE);
            }
            let space = crate::linux_ipc::PIPE_CAPACITY - state.len;
            if space > 0 {
                let chunk = ((count - written) as usize).min(space).min(buffer.len());
                if !self.read_user_bytes(address + written, &mut buffer[..chunk]) {
                    return Err(linux_syscall::EFAULT);
                }
                let amount = crate::linux_ipc::pipe_write_from(id, &buffer[..chunk]);
                written += amount as u64;
                continue;
            }
            if nonblock {
                if written > 0 {
                    return Ok(written);
                }
                return Err(linux_syscall::EAGAIN);
            }
            sched::sleep_ms(1);
        }
        Ok(written)
    }

    fn eventfd_create(&mut self, initial: u32, flags: u32) -> Result<u64, i64> {
        let semaphore = flags & linux_syscall::EFD_SEMAPHORE != 0;
        let id = crate::linux_ipc::eventfd_create(initial, semaphore)
            .ok_or(linux_syscall::ENOSPC)?;
        let stored = flags & (linux_syscall::O_NONBLOCK | linux_syscall::O_CLOEXEC);
        match process::linux_fd_alloc_object(
            self.index,
            linux_syscall::FdKind::EventFd,
            stored,
            id,
        ) {
            Some(fd) => Ok(fd),
            None => {
                crate::linux_ipc::eventfd_release(id);
                Err(linux_syscall::EMFILE)
            }
        }
    }

    fn eventfd_read(&mut self, fd: u64, address: u64, _count: u64) -> Result<u64, i64> {
        let id = process::linux_fd_aux(self.index, fd);
        let nonblock = process::linux_fd_flags(self.index, fd) & linux_syscall::O_NONBLOCK != 0;
        loop {
            let counter = crate::linux_ipc::eventfd_counter(id).ok_or(linux_syscall::EBADF)?;
            if counter > 0 {
                let value = crate::linux_ipc::eventfd_take(id).ok_or(linux_syscall::EBADF)?;
                if !self.write_user_bytes(address, &value.to_le_bytes()) {
                    return Err(linux_syscall::EFAULT);
                }
                return Ok(8);
            }
            if nonblock {
                return Err(linux_syscall::EAGAIN);
            }
            sched::sleep_ms(1);
        }
    }

    fn eventfd_write(&mut self, fd: u64, value: u64) -> Result<u64, i64> {
        let id = process::linux_fd_aux(self.index, fd);
        crate::linux_ipc::eventfd_add(id, value)?;
        Ok(8)
    }

    fn epoll_create(&mut self, _flags: u32) -> Result<u64, i64> {
        let id = crate::linux_ipc::epoll_create().ok_or(linux_syscall::ENOSPC)?;
        match process::linux_fd_alloc_object(
            self.index,
            linux_syscall::FdKind::Epoll,
            linux_syscall::O_CLOEXEC,
            id,
        ) {
            Some(fd) => Ok(fd),
            None => {
                crate::linux_ipc::epoll_release(id);
                Err(linux_syscall::EMFILE)
            }
        }
    }

    fn epoll_ctl(
        &mut self,
        epfd: u64,
        op: u64,
        fd: u64,
        events: u32,
        data: u64,
    ) -> Result<(), i64> {
        let id = process::linux_fd_aux(self.index, epfd);
        crate::linux_ipc::epoll_control(id, op, fd as i32, events, data)
    }

    fn epoll_wait(
        &mut self,
        epfd: u64,
        address: u64,
        maxevents: u64,
        timeout_ms: i64,
    ) -> Result<u64, i64> {
        let id = process::linux_fd_aux(self.index, epfd);
        let mut entries = [crate::linux_ipc::EpollEntry {
            fd: 0,
            events: 0,
            data: 0,
        }; crate::linux_ipc::MAX_EPOLL_ENTRIES];
        let mut remaining = timeout_ms;
        loop {
            let count = crate::linux_ipc::epoll_entries(id, &mut entries)
                .ok_or(linux_syscall::EBADF)?;
            let mut ready = 0u64;
            for entry in entries.iter().take(count) {
                if ready >= maxevents {
                    break;
                }
                let available = self.poll_ready(entry.fd, entry.events as i16) as u32;
                let revents = available
                    & (entry.events
                        | linux_syscall::EPOLLERR
                        | linux_syscall::EPOLLHUP
                        | linux_syscall::EPOLLNVAL);
                if revents != 0 {
                    let mut raw = [0u8; linux_syscall::EPOLL_EVENT_SIZE];
                    raw[0..4].copy_from_slice(&revents.to_le_bytes());
                    raw[4..12].copy_from_slice(&entry.data.to_le_bytes());
                    if !self.write_user_bytes(
                        address + ready * linux_syscall::EPOLL_EVENT_SIZE as u64,
                        &raw,
                    ) {
                        return Err(linux_syscall::EFAULT);
                    }
                    ready += 1;
                }
            }
            if ready > 0 {
                return Ok(ready);
            }
            if timeout_ms == 0 || remaining == 0 {
                return Ok(0);
            }
            sched::sleep_ms(1);
            if remaining > 0 {
                remaining -= 1;
            }
        }
    }

    fn poll_ready(&mut self, fd: i32, _events: i16) -> i16 {
        let kind = process::linux_fd(self.index, fd as u64);
        match kind {
            linux_syscall::FdKind::Closed => linux_syscall::POLLNVAL,
            linux_syscall::FdKind::ConsoleIn => {
                if crate::serial::ready() {
                    linux_syscall::POLLIN
                } else {
                    0
                }
            }
            linux_syscall::FdKind::ConsoleOut => linux_syscall::POLLOUT,
            linux_syscall::FdKind::File
            | linux_syscall::FdKind::Socket
            | linux_syscall::FdKind::Null
            | linux_syscall::FdKind::Random
            | linux_syscall::FdKind::MemFd => linux_syscall::POLLIN | linux_syscall::POLLOUT,
            linux_syscall::FdKind::PipeRead => {
                let id = process::linux_fd_aux(self.index, fd as u64);
                match crate::linux_ipc::pipe_state(id) {
                    Some(state) if state.len > 0 => {
                        if state.writers == 0 {
                            linux_syscall::POLLIN | linux_syscall::POLLHUP
                        } else {
                            linux_syscall::POLLIN
                        }
                    }
                    Some(state) if state.writers == 0 => linux_syscall::POLLHUP,
                    _ => 0,
                }
            }
            linux_syscall::FdKind::PipeWrite => {
                let id = process::linux_fd_aux(self.index, fd as u64);
                match crate::linux_ipc::pipe_state(id) {
                    Some(state) if state.readers == 0 => linux_syscall::POLLERR,
                    Some(state) if state.len < crate::linux_ipc::PIPE_CAPACITY => {
                        linux_syscall::POLLOUT
                    }
                    _ => 0,
                }
            }
            linux_syscall::FdKind::EventFd => {
                let id = process::linux_fd_aux(self.index, fd as u64);
                let mut ready = linux_syscall::POLLOUT;
                if crate::linux_ipc::eventfd_counter(id).unwrap_or(0) > 0 {
                    ready |= linux_syscall::POLLIN;
                }
                ready
            }
            linux_syscall::FdKind::UnixSocket => {
                let id = process::linux_fd_aux(self.index, fd as u64);
                match crate::linux_ipc::socketpair_state(id) {
                    Some(state) => {
                        let mut ready = 0;
                        if state.own_ready || !state.peer_open {
                            ready |= linux_syscall::POLLIN;
                        }
                        if !state.peer_open {
                            ready |= linux_syscall::POLLHUP;
                        } else if state.peer_len < crate::linux_ipc::SOCKET_CAPACITY {
                            ready |= linux_syscall::POLLOUT;
                        }
                        ready
                    }
                    None => linux_syscall::POLLNVAL,
                }
            }
            linux_syscall::FdKind::Epoll
            | linux_syscall::FdKind::TimerFd
            | linux_syscall::FdKind::SignalFd => linux_syscall::POLLIN,
        }
    }

    fn cwd(&mut self, out: &mut [u8; 256]) -> Result<usize, i64> {
        if let Some(length) = crate::vfs::cwd_into(out) {
            return Ok(length);
        }
        out[0] = b'/';
        Ok(1)
    }

    fn chdir_path(&mut self, path: &str) -> Result<(), i64> {
        let (uid, gid) = self.credentials();
        crate::vfs::chdir(path, uid, gid)
            .map(|_| ())
            .map_err(vfs_errno)
    }

    fn truncate_path(&mut self, path: &str, length: u64) -> Result<(), i64> {
        if crate::linux_shm::is_path(path) {
            return crate::linux_shm::truncate(path, length);
        }
        if crate::linux_runtime::owns_path(path) {
            return Err(linux_syscall::EROFS);
        }
        let (uid, gid) = self.credentials();
        let Ok(length) = usize::try_from(length) else {
            return Err(linux_syscall::EFBIG);
        };
        crate::vfs::truncate(path, length, uid, gid).map_err(vfs_errno)
    }

    fn ftruncate_fd(&mut self, fd: u64, length: u64) -> Result<(), i64> {
        if process::linux_fd(self.index, fd) != linux_syscall::FdKind::File {
            return Err(linux_syscall::EBADF);
        }
        let (path, is_dir) = self.open_path(fd)?;
        if is_dir {
            return Err(linux_syscall::EISDIR);
        }
        self.truncate_path(&path, length)
    }

    fn rename_path(&mut self, from: &str, to: &str) -> Result<(), i64> {
        let (uid, gid) = self.credentials();
        crate::vfs::rename(from, to, uid, gid).map_err(vfs_errno)
    }

    fn rmdir_path(&mut self, path: &str) -> Result<(), i64> {
        let (uid, gid) = self.credentials();
        crate::vfs::rmdir(path, uid, gid).map_err(vfs_errno)
    }

    fn statfs_path(&mut self, path: &str, out: &mut [u8; linux_syscall::STATFS_SIZE]) -> Result<(), i64> {
        Self::linux_stat(path)?;
        let info = linux_syscall::StatFs {
            kind: 0xEF53,
            block_size: 4096,
            blocks: 131072,
            blocks_free: 98304,
            blocks_available: 98304,
            files: 65536,
            files_free: 60000,
            namelen: 255,
            frsize: 4096,
        };
        *out = info.encode();
        Ok(())
    }

    fn fstatfs_fd(&mut self, fd: u64, out: &mut [u8; linux_syscall::STATFS_SIZE]) -> Result<(), i64> {
        if process::linux_fd(self.index, fd) == linux_syscall::FdKind::Closed {
            return Err(linux_syscall::EBADF);
        }
        let info = linux_syscall::StatFs {
            kind: 0xEF53,
            block_size: 4096,
            blocks: 131072,
            blocks_free: 98304,
            blocks_available: 98304,
            files: 65536,
            files_free: 60000,
            namelen: 255,
            frsize: 4096,
        };
        *out = info.encode();
        Ok(())
    }

    fn umask_value(&mut self, mask: Option<u32>) -> u32 {
        static UMASK: AtomicU64 = AtomicU64::new(0o022);
        if let Some(mask) = mask {
            UMASK.swap(mask as u64, Ordering::AcqRel) as u32
        } else {
            UMASK.load(Ordering::Acquire) as u32
        }
    }

    fn rlimit(&mut self, resource: u64) -> (u64, u64) {
        let limit = match resource {
            3 => 8 * 1024 * 1024,
            7 => 1024,
            4 => 1024 * 1024,
            _ => u64::MAX,
        };
        (limit, limit)
    }

    fn set_rlimit(&mut self, _resource: u64, soft: u64, hard: u64) -> Result<(), i64> {
        if soft > hard {
            return Err(linux_syscall::EINVAL);
        }
        Ok(())
    }

    fn get_affinity(&mut self, pid: u64) -> Result<u64, i64> {
        let own = process::current_pid() as u64;
        let own_tid = process::current_tid() as u64;
        if pid != 0
            && pid != own
            && pid != own_tid
            && process::thread_process(own as u32, pid).is_none()
        {
            return Err(linux_syscall::ESRCH);
        }
        Ok(1)
    }

    fn set_affinity(&mut self, pid: u64, mask: u64) -> Result<(), i64> {
        let own = process::current_pid() as u64;
        let own_tid = process::current_tid() as u64;
        if pid != 0
            && pid != own
            && pid != own_tid
            && process::thread_process(own as u32, pid).is_none()
        {
            return Err(linux_syscall::ESRCH);
        }
        if mask & 1 == 0 {
            return Err(linux_syscall::EINVAL);
        }
        Ok(())
    }

    fn kill_signal(&mut self, pid: u64, signal: u64) -> Result<(), i64> {
        if signal == 0 {
            return Ok(());
        }
        let pid = pid as u32;
        let index = if pid == 0 || pid == process::current_pid() {
            self.index
        } else {
            process::thread_process(pid, pid as u64).ok_or(linux_syscall::ESRCH)?
        };
        if signal == 9 {
            process::request_kill(index, -9);
            sched::kill_process(index, -9);
        }
        Ok(())
    }

    fn sysinfo(&mut self, out: &mut [u8; 88]) {
        let (seconds, nanoseconds) = crate::clock::monotonic_timespec();
        let uptime = seconds.saturating_add(nanoseconds / 1_000_000_000);
        out[0..8].copy_from_slice(&uptime.to_le_bytes());
        let total_ram: u64 = 1536 * 1024 * 1024;
        let free_ram: u64 = 1024 * 1024 * 1024;
        out[32..40].copy_from_slice(&total_ram.to_le_bytes());
        out[40..48].copy_from_slice(&free_ram.to_le_bytes());
        out[80..82].copy_from_slice(&(4u16).to_le_bytes());
        out[84..88].copy_from_slice(&(1u32).to_le_bytes());
    }

    fn sigpending(&mut self, out: &mut [u8; 8]) {
        for byte in out.iter_mut() {
            *byte = 0;
        }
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
    let result = dispatch::dispatch_inner(frame);
    // A pending unblocked signal is handled at this return to ring 3. Fatal
    // signals exit here; SIGSTOP blocks the thread until SIGCONT.
    signals::deliver_current();
    result
}

mod dispatch;
