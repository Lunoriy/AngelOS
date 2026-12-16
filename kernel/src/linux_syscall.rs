//! Linux x86-64 system call layer, parts 1 and 2.
//!
//! A process marked with the Linux ABI uses this table instead of the native
//! AngelOS table. The register convention is the same (number in RAX, arguments
//! in RDI, RSI, RDX, R10, R8, R9), but a failure returns a negative errno in
//! the range -1..-4095, not the native `u64::MAX`.
//!
//! Implemented calls:
//!
//! * console and process: read(0), write(1), getpid(39), exit(60), exit_group(231);
//! * memory: brk(12), mmap(9), munmap(11), mprotect(10), msync(26, a no-op
//!   that returns success); arch_prctl(158) returns -ENOSYS;
//! * files: open(2), close(3), fstat(5), lseek(8), pread64(17), pwrite64(18),
//!   mkdir(83), unlink(87), getdents64(217), newfstatat(262);
//! * time: nanosleep(35), clock_gettime(228);
//! * process start: execve(59), closing close-on-exec descriptors;
//! * console control: ioctl(16) TCGETS and TCSETS;
//! * network: socket(41), connect(42), accept(43), sendto(44), recvfrom(45),
//!   bind(49) and listen(50) for AF_INET SOCK_STREAM.
//!
//! Every other number returns -ENOSYS.
//!
//! This module only holds the ABI rules. The kernel services (console I/O,
//! page-table checks, VFS, clock, scheduler) are reached through [`Services`],
//! so the same code runs on the host in `tests/linux_syscall.rs`.

use core::sync::atomic::{AtomicU32, AtomicU64, AtomicU8, Ordering};

pub const SYS_READ: u64 = 0;
pub const SYS_WRITE: u64 = 1;
pub const SYS_OPEN: u64 = 2;
pub const SYS_CLOSE: u64 = 3;
pub const SYS_FSTAT: u64 = 5;
pub const SYS_LSEEK: u64 = 8;
pub const SYS_MMAP: u64 = 9;
pub const SYS_MPROTECT: u64 = 10;
pub const SYS_MUNMAP: u64 = 11;
pub const SYS_BRK: u64 = 12;
pub const SYS_IOCTL: u64 = 16;
pub const SYS_PREAD64: u64 = 17;
pub const SYS_PWRITE64: u64 = 18;
pub const SYS_SCHED_YIELD: u64 = 24;
pub const SYS_MSYNC: u64 = 26;
pub const SYS_NANOSLEEP: u64 = 35;
pub const SYS_GETPID: u64 = 39;
pub const SYS_CLONE: u64 = 56;
pub const SYS_SOCKET: u64 = 41;
pub const SYS_CONNECT: u64 = 42;
pub const SYS_ACCEPT: u64 = 43;
pub const SYS_SENDTO: u64 = 44;
pub const SYS_RECVFROM: u64 = 45;
pub const SYS_BIND: u64 = 49;
pub const SYS_LISTEN: u64 = 50;
pub const SYS_EXECVE: u64 = 59;
pub const SYS_EXIT: u64 = 60;
pub const SYS_MKDIR: u64 = 83;
pub const SYS_UNLINK: u64 = 87;
pub const SYS_ARCH_PRCTL: u64 = 158;
pub const SYS_GETTID: u64 = 186;
pub const SYS_FUTEX: u64 = 202;
pub const SYS_GETDENTS64: u64 = 217;
pub const SYS_CLOCK_GETTIME: u64 = 228;
pub const SYS_EXIT_GROUP: u64 = 231;
pub const SYS_TGKILL: u64 = 234;
pub const SYS_NEWFSTATAT: u64 = 262;

/// Linux clone(2) flags supported by the shared-memory thread model.
pub const CLONE_VM: u64 = 0x0000_0100;
pub const CLONE_FS: u64 = 0x0000_0200;
pub const CLONE_FILES: u64 = 0x0000_0400;
pub const CLONE_THREAD: u64 = 0x0001_0000;
pub const CLONE_SETTLS: u64 = 0x0008_0000;
pub const CLONE_PARENT_SETTID: u64 = 0x0010_0000;
pub const CLONE_THREAD_REQUIRED: u64 = CLONE_VM | CLONE_FS | CLONE_FILES | CLONE_THREAD;
pub const CLONE_ALLOWED: u64 = CLONE_THREAD_REQUIRED | CLONE_PARENT_SETTID;

/// futex(2) operations supported for the common wait/wake case.
pub const FUTEX_WAIT: u64 = 0;
pub const FUTEX_WAKE: u64 = 1;
pub const FUTEX_PRIVATE_FLAG: u64 = 128;

/// Positive errno values. A syscall returns them negated.
pub const EPERM: i64 = 1;
pub const ENOENT: i64 = 2;
pub const ESRCH: i64 = 3;
pub const EINTR: i64 = 4;
pub const EIO: i64 = 5;
pub const E2BIG: i64 = 7;
pub const ENOEXEC: i64 = 8;
pub const EBADF: i64 = 9;
pub const ECHILD: i64 = 10;
pub const EAGAIN: i64 = 11;
pub const ENOMEM: i64 = 12;
pub const EACCES: i64 = 13;
pub const EFAULT: i64 = 14;
pub const EBUSY: i64 = 16;
pub const EEXIST: i64 = 17;
pub const ENOTDIR: i64 = 20;
pub const EISDIR: i64 = 21;
pub const EINVAL: i64 = 22;
pub const ENOTTY: i64 = 25;
pub const EMFILE: i64 = 24;
pub const EFBIG: i64 = 27;
pub const ENOSPC: i64 = 28;
pub const ESPIPE: i64 = 29;
pub const EROFS: i64 = 30;
pub const ENAMETOOLONG: i64 = 36;
pub const ENOSYS: i64 = 38;
pub const ENOTEMPTY: i64 = 39;
pub const EOVERFLOW: i64 = 75;
pub const ENOTSOCK: i64 = 88;
pub const EDESTADDRREQ: i64 = 89;
pub const EPROTONOSUPPORT: i64 = 93;
pub const EOPNOTSUPP: i64 = 95;
pub const EAFNOSUPPORT: i64 = 97;
pub const EADDRINUSE: i64 = 98;
pub const EADDRNOTAVAIL: i64 = 99;
pub const ECONNRESET: i64 = 104;
pub const EISCONN: i64 = 106;
pub const ENOTCONN: i64 = 107;
pub const ETIMEDOUT: i64 = 110;
pub const ECONNREFUSED: i64 = 111;
pub const EINPROGRESS: i64 = 115;

/// The Linux error window: a signed return in -4095..-1 is an error.
pub const MAX_ERRNO: i64 = 4095;

/// Largest single read or write buffer. The native path uses the same cap.
pub const MAX_IO_BYTES: u64 = 1 << 20;

/// Longest path accepted from user space, without the terminating NUL.
pub const PATH_MAX: usize = 240;

/// ELF `e_ident[EI_OSABI]` value that selects the Linux syscall table.
pub const ELF_OSABI_LINUX: u8 = 3;

pub const MAX_FDS: usize = 32;

const FD_CLOSED: u8 = 0;
pub const FD_CONSOLE_IN: u8 = 1;
pub const FD_CONSOLE_OUT: u8 = 2;
pub const FD_FILE: u8 = 3;
pub const FD_SOCKET: u8 = 4;

/// Linux x86-64 open flags accepted by open(2).
pub const O_RDONLY: u32 = 0;
pub const O_WRONLY: u32 = 1;
pub const O_CREAT: u32 = 0o100;
pub const O_TRUNC: u32 = 0o1000;
pub const O_APPEND: u32 = 0o2000;
pub const O_NONBLOCK: u32 = 0o4000;
pub const O_CLOEXEC: u32 = 0o2000000;
/// Everything open(2) accepts. O_RDWR (2) and every other flag is -EINVAL;
/// O_NONBLOCK is only accepted by socket(2), not by open(2).
pub const O_ALLOWED: u32 = O_WRONLY | O_CREAT | O_TRUNC | O_APPEND | O_CLOEXEC;

/// Linux socket constants for the AF_INET SOCK_STREAM subset.
pub const AF_UNIX: u16 = 1;
pub const AF_INET: u16 = 2;
pub const AF_INET6: u16 = 10;
pub const SOCK_STREAM: u32 = 1;
pub const SOCK_DGRAM: u32 = 2;
pub const SOCK_NONBLOCK: u32 = 0o4000;
pub const SOCK_CLOEXEC: u32 = 0o2000000;
pub const IPPROTO_TCP: u16 = 6;
pub const SOCKADDR_IN_SIZE: usize = 16;

/// Linux ioctl requests for the console termios state and flags.
pub const TCGETS: u64 = 0x5401;
pub const TCSETS: u64 = 0x5402;
pub const TCSETSW: u64 = 0x5403;
pub const TCSETSF: u64 = 0x5404;
pub const OPOST: u32 = 0o1;
pub const ONLCR: u32 = 0o4;
pub const TERMIOS_SIZE: usize = 36;

/// Largest argv/envp copied by execve, and the longest single string.
pub const MAX_EXEC_ARGS: usize = 16;
pub const MAX_EXEC_ARG_BYTES: usize = 256;

pub const SEEK_SET: u32 = 0;
pub const SEEK_CUR: u32 = 1;
pub const SEEK_END: u32 = 2;

pub const AT_FDCWD: u64 = (-100i64) as u64;
pub const AT_SYMLINK_NOFOLLOW: u32 = 0x100;

pub const PAGE_SIZE: u64 = 4096;
pub const PROT_READ: u64 = 1;
pub const PROT_WRITE: u64 = 2;
pub const PROT_EXEC: u64 = 4;
pub const MAP_SHARED: u64 = 0x01;
pub const MAP_PRIVATE: u64 = 0x02;
pub const MAP_FIXED: u64 = 0x10;
pub const MAP_ANONYMOUS: u64 = 0x20;

pub const CLOCK_REALTIME: u8 = 0;
pub const CLOCK_MONOTONIC: u8 = 1;

/// File type bits of `st_mode`, and d_type values of getdents64.
pub const S_IFMT: u32 = 0o170000;
pub const S_IFDIR: u32 = 0o040000;
pub const S_IFCHR: u32 = 0o020000;
pub const S_IFREG: u32 = 0o100000;

pub const DT_UNKNOWN: u8 = 0;
pub const DT_DIR: u8 = 4;
pub const DT_REG: u8 = 8;

/// Size of the Linux x86-64 `struct stat` in bytes.
pub const STAT_SIZE: usize = 144;
/// Size of `struct timespec` in bytes.
pub const TIMESPEC_SIZE: usize = 16;
/// Fixed header of `struct linux_dirent64`: d_ino, d_off, d_reclen, d_type.
pub const DIRENT64_HEADER: usize = 19;

/// The ring-3 system call ABI of a process. Native is the default, so every
/// existing AngelOS image keeps its own numbers and error value.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Abi {
    Native,
    Linux,
}

impl Abi {
    /// Only an ELF64 image with `EI_OSABI = ELFOSABI_LINUX` (3) opts in to the
    /// Linux table. Native images and System V images stay native.
    pub fn from_elf(bytes: &[u8]) -> Self {
        if bytes.len() >= 8
            && bytes[0..4] == [0x7f, b'E', b'L', b'F']
            && bytes[7] == ELF_OSABI_LINUX
        {
            Abi::Linux
        } else {
            Abi::Native
        }
    }

    pub fn is_linux(self) -> bool {
        matches!(self, Abi::Linux)
    }
}

/// Run the dispatcher chosen by the process ABI. Native processes never enter
/// the Linux table; their dispatcher runs unchanged.
pub fn route<N, L, R>(abi: Abi, native: N, linux: L) -> R
where
    N: FnOnce() -> R,
    L: FnOnce() -> R,
{
    match abi {
        Abi::Native => native(),
        Abi::Linux => linux(),
    }
}

/// Which kernel endpoint a Linux descriptor names.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum FdKind {
    Closed,
    ConsoleIn,
    ConsoleOut,
    File,
    Socket,
}

impl FdKind {
    pub const fn from_code(code: u8) -> Self {
        match code {
            FD_CONSOLE_IN => FdKind::ConsoleIn,
            FD_CONSOLE_OUT => FdKind::ConsoleOut,
            FD_FILE => FdKind::File,
            FD_SOCKET => FdKind::Socket,
            _ => FdKind::Closed,
        }
    }
}

struct FdSlot {
    kind: AtomicU8,
    flags: AtomicU32,
    offset: AtomicU64,
}

impl FdSlot {
    const fn new(kind: u8) -> Self {
        Self {
            kind: AtomicU8::new(kind),
            flags: AtomicU32::new(0),
            offset: AtomicU64::new(0),
        }
    }
}

/// Per-process Linux descriptor table with 32 slots. 0 reads console input,
/// 1 and 2 write console output. Other slots hold VFS files and directories,
/// and allocation always picks the lowest closed slot.
pub struct FdTable {
    slots: [FdSlot; MAX_FDS],
}

impl FdTable {
    pub const fn console() -> Self {
        let mut slots = [const { FdSlot::new(FD_CLOSED) }; MAX_FDS];
        slots[0] = FdSlot::new(FD_CONSOLE_IN);
        slots[1] = FdSlot::new(FD_CONSOLE_OUT);
        slots[2] = FdSlot::new(FD_CONSOLE_OUT);
        Self { slots }
    }

    /// Reset every slot: close all files and restore descriptors 0, 1 and 2.
    pub fn reset_console(&self) {
        for (index, slot) in self.slots.iter().enumerate() {
            let kind = match index {
                0 => FD_CONSOLE_IN,
                1 | 2 => FD_CONSOLE_OUT,
                _ => FD_CLOSED,
            };
            slot.kind.store(kind, Ordering::Release);
            slot.flags.store(0, Ordering::Release);
            slot.offset.store(0, Ordering::Release);
        }
    }

    pub fn kind(&self, fd: u64) -> FdKind {
        if fd >= MAX_FDS as u64 {
            return FdKind::Closed;
        }
        FdKind::from_code(self.slots[fd as usize].kind.load(Ordering::Acquire))
    }

    pub fn flags(&self, fd: u64) -> u32 {
        if fd >= MAX_FDS as u64 {
            return 0;
        }
        self.slots[fd as usize].flags.load(Ordering::Acquire)
    }

    pub fn offset(&self, fd: u64) -> u64 {
        if fd >= MAX_FDS as u64 {
            return 0;
        }
        self.slots[fd as usize].offset.load(Ordering::Acquire)
    }

    /// Move the file offset of an open descriptor. Closed and out-of-range
    /// descriptors fail.
    pub fn set_offset(&self, fd: u64, offset: u64) -> bool {
        if fd >= MAX_FDS as u64 {
            return false;
        }
        let slot = &self.slots[fd as usize];
        if slot.kind.load(Ordering::Acquire) == FD_CLOSED {
            return false;
        }
        slot.offset.store(offset, Ordering::Release);
        true
    }

    /// Allocate the lowest closed descriptor to a file with `flags`.
    pub fn allocate(&self, flags: u32) -> Option<u64> {
        self.allocate_kind(FD_FILE, flags, 0)
    }

    /// Allocate the lowest closed descriptor to a socket whose kernel socket
    /// id is stored in the descriptor's offset field.
    pub fn allocate_socket(&self, flags: u32, socket_id: usize) -> Option<u64> {
        self.allocate_kind(FD_SOCKET, flags, socket_id as u64)
    }

    fn allocate_kind(&self, kind: u8, flags: u32, offset: u64) -> Option<u64> {
        for (index, slot) in self.slots.iter().enumerate() {
            if slot
                .kind
                .compare_exchange(FD_CLOSED, kind, Ordering::AcqRel, Ordering::Acquire)
                .is_ok()
            {
                slot.flags.store(flags, Ordering::Release);
                slot.offset.store(offset, Ordering::Release);
                return Some(index as u64);
            }
        }
        None
    }

    /// Kernel socket id behind a socket descriptor, if it is open.
    pub fn socket_id(&self, fd: u64) -> Option<usize> {
        if fd >= MAX_FDS as u64 || self.kind(fd) != FdKind::Socket {
            return None;
        }
        usize::try_from(self.slots[fd as usize].offset.load(Ordering::Acquire)).ok()
    }

    /// Close every descriptor marked close-on-exec and return a bitmask of the
    /// closed slots. Called only after a successful execve.
    pub fn close_cloexec(&self) -> u32 {
        let mut closed = 0u32;
        for (index, slot) in self.slots.iter().enumerate() {
            if slot.kind.load(Ordering::Acquire) == FD_CLOSED {
                continue;
            }
            if slot.flags.load(Ordering::Acquire) & O_CLOEXEC == 0 {
                continue;
            }
            slot.kind.store(FD_CLOSED, Ordering::Release);
            slot.flags.store(0, Ordering::Release);
            slot.offset.store(0, Ordering::Release);
            closed |= 1 << index;
        }
        closed
    }

    /// Close one descriptor. Returns false for a closed or out-of-range slot.
    pub fn close(&self, fd: u64) -> bool {
        if fd >= MAX_FDS as u64 {
            return false;
        }
        let slot = &self.slots[fd as usize];
        let previous = slot.kind.swap(FD_CLOSED, Ordering::AcqRel);
        if previous == FD_CLOSED {
            return false;
        }
        slot.flags.store(0, Ordering::Release);
        slot.offset.store(0, Ordering::Release);
        true
    }
}

/// The user address window a pointer must fall inside.
#[derive(Clone, Copy)]
pub struct UserBounds {
    pub base: u64,
    pub limit: u64,
}

impl UserBounds {
    /// True when `[address, address + length)` fits in the user window. Kernel
    /// addresses, low addresses and overflowed ranges fail here before any
    /// page-table lookup or dereference.
    pub fn covers(&self, address: u64, length: u64) -> bool {
        if length == 0 {
            return true;
        }
        let Some(end) = address.checked_add(length) else {
            return false;
        };
        address >= self.base && end <= self.limit && end >= address
    }
}

/// What the dispatcher wants the entry stub to do next.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Outcome {
    /// Return this signed value in RAX. Negative values are -errno.
    Return(i64),
    /// Terminate the process with this status through the scheduler.
    Exit(i32),
    /// Replace the user context with the new image (execve succeeded).
    Exec(ExecImage),
}

impl Outcome {
    pub fn value(self) -> i64 {
        match self {
            Outcome::Return(value) => value,
            Outcome::Exit(_) => 0,
            Outcome::Exec(_) => 0,
        }
    }
}

/// Result of a successful execve: the new ELF entry point and initial stack.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct ExecImage {
    pub entry: u64,
    pub stack: u64,
}

/// Linux `struct termios` on x86-64: four flag words, the line discipline and
/// 19 control bytes (36 bytes total).
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct Termios {
    pub iflag: u32,
    pub oflag: u32,
    pub cflag: u32,
    pub lflag: u32,
    pub line: u8,
    pub cc: [u8; 19],
}

impl Termios {
    pub const fn console() -> Self {
        Self {
            iflag: 0,
            oflag: OPOST | ONLCR,
            cflag: 0,
            lflag: 0,
            line: 0,
            cc: [0; 19],
        }
    }

    pub fn onlcr(&self) -> bool {
        self.oflag & OPOST != 0 && self.oflag & ONLCR != 0
    }

    pub fn encode(&self) -> [u8; TERMIOS_SIZE] {
        let mut out = [0u8; TERMIOS_SIZE];
        put_u32(&mut out, 0, self.iflag);
        put_u32(&mut out, 4, self.oflag);
        put_u32(&mut out, 8, self.cflag);
        put_u32(&mut out, 12, self.lflag);
        out[16] = self.line;
        out[17..36].copy_from_slice(&self.cc);
        out
    }

    pub fn decode(bytes: &[u8; TERMIOS_SIZE]) -> Self {
        let mut cc = [0u8; 19];
        cc.copy_from_slice(&bytes[17..36]);
        Self {
            iflag: u32::from_le_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]),
            oflag: u32::from_le_bytes([bytes[4], bytes[5], bytes[6], bytes[7]]),
            cflag: u32::from_le_bytes([bytes[8], bytes[9], bytes[10], bytes[11]]),
            lflag: u32::from_le_bytes([bytes[12], bytes[13], bytes[14], bytes[15]]),
            line: bytes[16],
            cc,
        }
    }
}

/// IPv4 socket address in the Linux `sockaddr_in` layout: little-endian
/// family, big-endian port and four address bytes.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct SockAddrIn {
    pub port: u16,
    pub address: [u8; 4],
}

impl SockAddrIn {
    pub fn encode(&self) -> [u8; SOCKADDR_IN_SIZE] {
        let mut out = [0u8; SOCKADDR_IN_SIZE];
        out[0..2].copy_from_slice(&AF_INET.to_le_bytes());
        out[2..4].copy_from_slice(&self.port.to_be_bytes());
        out[4..8].copy_from_slice(&self.address);
        out
    }

    pub fn decode(bytes: &[u8; SOCKADDR_IN_SIZE]) -> Result<Self, i64> {
        let family = u16::from_le_bytes([bytes[0], bytes[1]]);
        if family != AF_INET {
            return Err(EAFNOSUPPORT);
        }
        Ok(Self {
            port: u16::from_be_bytes([bytes[2], bytes[3]]),
            address: [bytes[4], bytes[5], bytes[6], bytes[7]],
        })
    }
}

pub fn error(errno: i64) -> Outcome {
    debug_assert!(errno > 0 && errno <= MAX_ERRNO);
    Outcome::Return(-errno)
}

/// True when a signed syscall result is in the Linux error window.
pub fn is_error(value: i64) -> bool {
    (-MAX_ERRNO..=-1).contains(&value)
}

/// Linux `struct timespec`: seconds and nanoseconds since an epoch.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub struct TimeSpec {
    pub seconds: i64,
    pub nanoseconds: i64,
}

impl TimeSpec {
    pub fn to_bytes(&self) -> [u8; TIMESPEC_SIZE] {
        let mut out = [0u8; TIMESPEC_SIZE];
        out[0..8].copy_from_slice(&self.seconds.to_le_bytes());
        out[8..16].copy_from_slice(&self.nanoseconds.to_le_bytes());
        out
    }

    pub fn from_bytes(bytes: &[u8; TIMESPEC_SIZE]) -> Self {
        let mut seconds = [0u8; 8];
        let mut nanoseconds = [0u8; 8];
        seconds.copy_from_slice(&bytes[0..8]);
        nanoseconds.copy_from_slice(&bytes[8..16]);
        Self {
            seconds: i64::from_le_bytes(seconds),
            nanoseconds: i64::from_le_bytes(nanoseconds),
        }
    }
}

/// Linux x86-64 `struct stat` fields with the exact kernel layout:
/// 0 dev, 8 ino, 16 nlink, 24 mode, 28 uid, 32 gid, 36 pad, 40 rdev,
/// 48 size, 56 blksize, 64 blocks, 72/80 atime, 88/96 mtime, 104/112 ctime,
/// 120/128/136 reserved. Total 144 bytes.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub struct Stat {
    pub dev: u64,
    pub ino: u64,
    pub nlink: u64,
    pub mode: u32,
    pub uid: u32,
    pub gid: u32,
    pub rdev: u64,
    pub size: i64,
    pub blksize: i64,
    pub blocks: i64,
    pub atime_sec: i64,
    pub atime_nsec: i64,
    pub mtime_sec: i64,
    pub mtime_nsec: i64,
    pub ctime_sec: i64,
    pub ctime_nsec: i64,
}

fn put_u32(out: &mut [u8], offset: usize, value: u32) {
    out[offset..offset + 4].copy_from_slice(&value.to_le_bytes());
}

fn put_u64(out: &mut [u8], offset: usize, value: u64) {
    out[offset..offset + 8].copy_from_slice(&value.to_le_bytes());
}

fn put_i64(out: &mut [u8], offset: usize, value: i64) {
    out[offset..offset + 8].copy_from_slice(&value.to_le_bytes());
}

impl Stat {
    /// Serialize to the 144-byte Linux x86-64 layout.
    pub fn encode(&self) -> [u8; STAT_SIZE] {
        let mut out = [0u8; STAT_SIZE];
        put_u64(&mut out, 0, self.dev);
        put_u64(&mut out, 8, self.ino);
        put_u64(&mut out, 16, self.nlink);
        put_u32(&mut out, 24, self.mode);
        put_u32(&mut out, 28, self.uid);
        put_u32(&mut out, 32, self.gid);
        // 36: __pad0 stays zero.
        put_u64(&mut out, 40, self.rdev);
        put_i64(&mut out, 48, self.size);
        put_i64(&mut out, 56, self.blksize);
        put_i64(&mut out, 64, self.blocks);
        put_i64(&mut out, 72, self.atime_sec);
        put_i64(&mut out, 80, self.atime_nsec);
        put_i64(&mut out, 88, self.mtime_sec);
        put_i64(&mut out, 96, self.mtime_nsec);
        put_i64(&mut out, 104, self.ctime_sec);
        put_i64(&mut out, 112, self.ctime_nsec);
        out
    }
}

/// Padded `d_reclen` for a `linux_dirent64` entry with `name_len` bytes:
/// 19-byte fixed header, NUL terminator, rounded up to 8 bytes.
pub const fn dirent64_len(name_len: usize) -> usize {
    (DIRENT64_HEADER + name_len + 1 + 7) & !7
}

/// Write one `struct linux_dirent64` record at the start of `out`.
/// Layout: d_ino u64 at 0, d_off u64 at 8, d_reclen u16 at 16, d_type u8 at
/// 18, NUL-terminated name at 19, zero padding to the 8-byte record length.
/// Returns the record length, or None when `out` is too small.
pub fn write_dirent64(
    out: &mut [u8],
    ino: u64,
    off: u64,
    kind: u8,
    name: &str,
) -> Option<usize> {
    let length = dirent64_len(name.len());
    if out.len() < length || name.as_bytes().contains(&0) {
        return None;
    }
    out[..length].fill(0);
    out[0..8].copy_from_slice(&ino.to_le_bytes());
    out[8..16].copy_from_slice(&off.to_le_bytes());
    out[16..18].copy_from_slice(&(length as u16).to_le_bytes());
    out[18] = kind;
    out[19..19 + name.len()].copy_from_slice(name.as_bytes());
    // out[19 + name.len()] is the NUL terminator; the rest is padding.
    Some(length)
}

/// Kernel services behind the Linux syscalls.
pub trait Services {
    /// Page-table check for a range that `UserBounds` already accepted.
    fn mapped_user_range(&mut self, address: u64, length: u64, writable: bool) -> bool;
    /// Copy validated user bytes into kernel memory.
    fn read_user_bytes(&mut self, address: u64, out: &mut [u8]) -> bool;
    /// Copy kernel bytes into a validated writable user buffer.
    fn write_user_bytes(&mut self, address: u64, input: &[u8]) -> bool;
    /// Copy a validated user buffer to the console output.
    fn console_write(&mut self, address: u64, length: u64) -> Result<u64, i64>;
    /// Copy console input into a validated writable user buffer. `EAGAIN` when
    /// no input is waiting (the kernel read does not block).
    fn console_read(&mut self, address: u64, length: u64) -> Result<u64, i64>;
    /// The descriptor table of the calling process.
    fn fd_kind(&mut self, fd: u64) -> FdKind;
    fn fd_flags(&mut self, fd: u64) -> u32;
    fn fd_offset(&mut self, fd: u64) -> u64;
    fn fd_set_offset(&mut self, fd: u64, offset: u64) -> bool;
    /// Open or create a VFS path and allocate the lowest free fd.
    fn open_file(&mut self, path: &str, flags: u32, mode: u32) -> Result<u64, i64>;
    /// Close a descriptor and release its open file. False for a bad fd.
    fn close_fd(&mut self, fd: u64) -> bool;
    /// Read from an open file at `offset` into a validated user buffer.
    fn file_read(
        &mut self,
        fd: u64,
        offset: u64,
        address: u64,
        count: u64,
    ) -> Result<u64, i64>;
    /// Write to an open file at `offset` from a validated user buffer.
    fn file_write(
        &mut self,
        fd: u64,
        offset: u64,
        address: u64,
        count: u64,
    ) -> Result<u64, i64>;
    /// Current size of an open file in bytes (for SEEK_END and O_APPEND).
    fn file_size(&mut self, fd: u64) -> Result<u64, i64>;
    fn fstat(&mut self, fd: u64) -> Result<Stat, i64>;
    fn stat_at(&mut self, dirfd: u64, path: &str, flags: u32) -> Result<Stat, i64>;
    fn unlink_path(&mut self, path: &str) -> Result<(), i64>;
    fn mkdir_path(&mut self, path: &str, mode: u32) -> Result<(), i64>;
    /// Fill up to `count` bytes at `address` with linux_dirent64 records and
    /// advance the directory cursor. Returns bytes written, 0 at end of dir.
    fn getdents64(&mut self, fd: u64, address: u64, count: u64) -> Result<u64, i64>;
    /// Anonymous private mapping. Must return a page-aligned address or
    /// -ENOMEM/-EINVAL.
    fn mmap(&mut self, length: u64, prot: u64) -> Result<u64, i64>;
    /// File-backed mapping of `fd` at page-aligned `offset`. `shared` selects
    /// MAP_SHARED writeback instead of MAP_PRIVATE copy-on-write.
    fn mmap_file(
        &mut self,
        _fd: u64,
        _length: u64,
        _prot: u64,
        _shared: bool,
        _offset: u64,
    ) -> Result<u64, i64> {
        Err(ENOSYS)
    }
    /// Change permissions of every mapped page in the range.
    fn mprotect(&mut self, _address: u64, _length: u64, _prot: u64) -> Result<(), i64> {
        Err(ENOSYS)
    }
    /// Unmap one complete mapping, or fail with -EINVAL without changing it.
    fn munmap(&mut self, address: u64, length: u64) -> Result<(), i64>;
    fn clock_gettime(&mut self, clock: u8) -> Result<TimeSpec, i64>;
    /// Sleep for the requested duration without busy-waiting.
    fn nanosleep(&mut self, seconds: u64, nanoseconds: u64) -> Result<(), i64>;
    fn getpid(&mut self) -> u64;
    /// Set the process break. Returns the new break, or the old break when the
    /// request is out of range or memory is exhausted (Linux brk convention).
    fn brk(&mut self, requested: u64) -> u64;
    /// Thread id of the calling thread. Kernel process ids and thread ids
    /// share the same namespace; the leader's tid equals its pid.
    fn gettid(&mut self) -> u64 {
        self.getpid()
    }
    /// Create a thread that shares address space, descriptors and process
    /// state. Returns the new tid or a negative errno.
    fn clone_thread(
        &mut self,
        _flags: u64,
        _child_stack: u64,
        _parent_tid: u64,
        _child_tid: u64,
        _tls: u64,
    ) -> Result<u64, i64> {
        Err(ENOSYS)
    }
    /// Send a signal to a thread selected by (tgid, tid). SIGKILL terminates
    /// the whole process; other signals are recorded as process-wide pending.
    fn tgkill(&mut self, _tgid: u64, _tid: u64, _signal: u64) -> Result<(), i64> {
        Err(ENOSYS)
    }
    /// Sleep on a user futex word until woken, killed or the value differs.
    fn futex_wait(&mut self, _address: u64, _expected: u64, _timeout: u64) -> Result<(), i64> {
        Err(ENOSYS)
    }
    /// Wake up to `count` waiters on a futex word in FIFO order.
    fn futex_wake(&mut self, _address: u64, _count: u64) -> Result<u64, i64> {
        Err(ENOSYS)
    }
    /// Yield the calling thread to the scheduler.
    fn yield_thread(&mut self) -> Result<(), i64> {
        Ok(())
    }
    /// Current console termios state for ioctl(TCGETS).
    fn termios(&mut self) -> Result<Termios, i64> {
        Err(ENOTTY)
    }
    /// Install new console termios flags for ioctl(TCSETS).
    fn set_termios(&mut self, _termios: Termios) -> Result<(), i64> {
        Err(ENOTTY)
    }
    /// Close every close-on-exec descriptor after a successful execve.
    fn close_cloexec_fds(&mut self) -> usize {
        0
    }
    /// Validate and load a Linux ELF, replace the address space and build the
    /// Linux argc/argv/envp stack. On error the old program stays in place.
    fn execve(
        &mut self,
        _path: &str,
        _argv: &[&[u8]],
        _envp: &[&[u8]],
    ) -> Result<ExecImage, i64> {
        Err(ENOSYS)
    }
    /// Allocate a new AF_INET SOCK_STREAM socket and return its descriptor.
    fn socket(&mut self, _nonblocking: bool, _cloexec: bool) -> Result<u64, i64> {
        Err(ENOSYS)
    }
    fn socket_bind(&mut self, _fd: u64, _address: [u8; 4], _port: u16) -> Result<(), i64> {
        Err(ENOSYS)
    }
    fn socket_listen(&mut self, _fd: u64, _backlog: u32) -> Result<(), i64> {
        Err(ENOSYS)
    }
    fn socket_connect(
        &mut self,
        _fd: u64,
        _address: [u8; 4],
        _port: u16,
    ) -> Result<(), i64> {
        Err(ENOSYS)
    }
    fn socket_accept(&mut self, _fd: u64) -> Result<(u64, Option<SockAddrIn>), i64> {
        Err(ENOSYS)
    }
    fn socket_sendto(
        &mut self,
        _fd: u64,
        _address: u64,
        _count: u64,
        _flags: u32,
        _destination: Option<SockAddrIn>,
    ) -> Result<u64, i64> {
        Err(ENOSYS)
    }
    fn socket_recvfrom(
        &mut self,
        _fd: u64,
        _address: u64,
        _count: u64,
        _flags: u32,
    ) -> Result<(u64, Option<SockAddrIn>), i64> {
        Err(ENOSYS)
    }
}

fn buffer_ok(
    bounds: UserBounds,
    services: &mut impl Services,
    address: u64,
    length: u64,
    writable: bool,
) -> bool {
    bounds.covers(address, length) && services.mapped_user_range(address, length, writable)
}

/// Copy a NUL-terminated path from user space, checking every byte against the
/// user window and page tables. At most `PATH_MAX` bytes are accepted; a path
/// without a NUL inside that limit returns `ENAMETOOLONG`.
fn copy_user_path(
    bounds: UserBounds,
    services: &mut impl Services,
    address: u64,
    out: &mut [u8; PATH_MAX + 1],
) -> Result<usize, i64> {
    for index in 0..=PATH_MAX {
        let Some(byte_address) = address.checked_add(index as u64) else {
            return Err(EFAULT);
        };
        if !buffer_ok(bounds, services, byte_address, 1, false) {
            return Err(EFAULT);
        }
        let mut byte = [0u8; 1];
        if !services.read_user_bytes(byte_address, &mut byte) {
            return Err(EFAULT);
        }
        if byte[0] == 0 {
            return Ok(index);
        }
        out[index] = byte[0];
    }
    Err(ENAMETOOLONG)
}

/// Copy a Linux argv/envp pointer table and every NUL-terminated string. A
/// zero table pointer or a NULL entry ends the list. Every pointer and byte is
/// checked against `bounds` and the page tables before it is read.
fn copy_user_string_table(
    bounds: UserBounds,
    services: &mut impl Services,
    table: u64,
    buffers: &mut [[u8; MAX_EXEC_ARG_BYTES]; MAX_EXEC_ARGS],
    lengths: &mut [usize; MAX_EXEC_ARGS],
) -> Result<usize, i64> {
    if table == 0 {
        return Ok(0);
    }
    for index in 0..MAX_EXEC_ARGS {
        let Some(entry_address) = table.checked_add((index * 8) as u64) else {
            return Err(EFAULT);
        };
        if !buffer_ok(bounds, services, entry_address, 8, false) {
            return Err(EFAULT);
        }
        let mut raw = [0u8; 8];
        if !services.read_user_bytes(entry_address, &mut raw) {
            return Err(EFAULT);
        }
        let pointer = u64::from_le_bytes(raw);
        if pointer == 0 {
            return Ok(index);
        }
        let mut length = 0usize;
        loop {
            if length >= MAX_EXEC_ARG_BYTES {
                return Err(E2BIG);
            }
            let Some(byte_address) = pointer.checked_add(length as u64) else {
                return Err(EFAULT);
            };
            if !buffer_ok(bounds, services, byte_address, 1, false) {
                return Err(EFAULT);
            }
            let mut byte = [0u8; 1];
            if !services.read_user_bytes(byte_address, &mut byte) {
                return Err(EFAULT);
            }
            if byte[0] == 0 {
                lengths[index] = length;
                break;
            }
            buffers[index][length] = byte[0];
            length += 1;
        }
    }
    // No NULL terminator was found within the argument limit.
    Err(E2BIG)
}

fn copy_user_sockaddr(
    bounds: UserBounds,
    services: &mut impl Services,
    address: u64,
    length: u64,
) -> Result<SockAddrIn, i64> {
    if length < SOCKADDR_IN_SIZE as u64 {
        return Err(EINVAL);
    }
    if !buffer_ok(bounds, services, address, SOCKADDR_IN_SIZE as u64, false) {
        return Err(EFAULT);
    }
    let mut raw = [0u8; SOCKADDR_IN_SIZE];
    if !services.read_user_bytes(address, &mut raw) {
        return Err(EFAULT);
    }
    SockAddrIn::decode(&raw)
}

fn copy_user_timespec(
    bounds: UserBounds,
    services: &mut impl Services,
    address: u64,
) -> Result<TimeSpec, i64> {
    if !buffer_ok(bounds, services, address, TIMESPEC_SIZE as u64, false) {
        return Err(EFAULT);
    }
    let mut bytes = [0u8; TIMESPEC_SIZE];
    if !services.read_user_bytes(address, &mut bytes) {
        return Err(EFAULT);
    }
    Ok(TimeSpec::from_bytes(&bytes))
}

fn write_stat(
    bounds: UserBounds,
    services: &mut impl Services,
    address: u64,
    stat: &Stat,
) -> Outcome {
    if !buffer_ok(bounds, services, address, STAT_SIZE as u64, true) {
        return error(EFAULT);
    }
    let bytes = stat.encode();
    if !services.write_user_bytes(address, &bytes) {
        return error(EFAULT);
    }
    Outcome::Return(0)
}

fn open_flags_allowed(flags: u64) -> Option<u32> {
    if flags > u32::MAX as u64 {
        return None;
    }
    let flags = flags as u32;
    // O_RDONLY is zero, O_WRONLY is one. O_RDWR (2) and every flag outside
    // O_ALLOWED are refused with -EINVAL.
    if flags & !O_ALLOWED != 0 {
        return None;
    }
    Some(flags)
}

/// Dispatch one Linux x86-64 system call. `args` is in register order:
/// `[rdi, rsi, rdx, r10, r8, r9]`.
pub fn dispatch(
    number: u64,
    args: [u64; 6],
    bounds: UserBounds,
    services: &mut impl Services,
) -> Outcome {
    match number {
        SYS_READ => {
            let fd = args[0];
            let address = args[1];
            let count = args[2];
            match services.fd_kind(fd) {
                FdKind::Closed => return error(EBADF),
                FdKind::ConsoleOut => return error(EBADF),
                FdKind::ConsoleIn => {
                    if count > MAX_IO_BYTES {
                        return error(EINVAL);
                    }
                    if count == 0 {
                        return Outcome::Return(0);
                    }
                    if !buffer_ok(bounds, services, address, count, true) {
                        return error(EFAULT);
                    }
                    return match services.console_read(address, count) {
                        Ok(bytes) => Outcome::Return(bytes as i64),
                        Err(errno) => error(errno),
                    };
                }
                FdKind::File => {
                    if services.fd_flags(fd) & O_WRONLY != 0 {
                        return error(EBADF);
                    }
                    if count > MAX_IO_BYTES {
                        return error(EINVAL);
                    }
                    if count == 0 {
                        return Outcome::Return(0);
                    }
                    if !buffer_ok(bounds, services, address, count, true) {
                        return error(EFAULT);
                    }
                    let offset = services.fd_offset(fd);
                    match services.file_read(fd, offset, address, count) {
                        Ok(bytes) => {
                            let next = offset.saturating_add(bytes);
                            if !services.fd_set_offset(fd, next) {
                                return error(EBADF);
                            }
                            Outcome::Return(bytes as i64)
                        }
                        Err(errno) => error(errno),
                    }
                }
                FdKind::Socket => {
                    if count > MAX_IO_BYTES {
                        return error(EINVAL);
                    }
                    if count == 0 {
                        return Outcome::Return(0);
                    }
                    if !buffer_ok(bounds, services, address, count, true) {
                        return error(EFAULT);
                    }
                    match services.socket_recvfrom(fd, address, count, 0) {
                        Ok((bytes, _)) => Outcome::Return(bytes as i64),
                        Err(errno) => error(errno),
                    }
                }
            }
        }
        SYS_WRITE => {
            let fd = args[0];
            let address = args[1];
            let count = args[2];
            match services.fd_kind(fd) {
                FdKind::Closed => return error(EBADF),
                FdKind::ConsoleIn => return error(EBADF),
                FdKind::ConsoleOut => {
                    if count > MAX_IO_BYTES {
                        return error(EINVAL);
                    }
                    if count == 0 {
                        return Outcome::Return(0);
                    }
                    if !buffer_ok(bounds, services, address, count, false) {
                        return error(EFAULT);
                    }
                    return match services.console_write(address, count) {
                        Ok(bytes) => Outcome::Return(bytes as i64),
                        Err(errno) => error(errno),
                    };
                }
                FdKind::File => {
                    let flags = services.fd_flags(fd);
                    if flags & O_WRONLY == 0 {
                        return error(EBADF);
                    }
                    if count > MAX_IO_BYTES {
                        return error(EINVAL);
                    }
                    if count == 0 {
                        return Outcome::Return(0);
                    }
                    if !buffer_ok(bounds, services, address, count, false) {
                        return error(EFAULT);
                    }
                    let offset = if flags & O_APPEND != 0 {
                        match services.file_size(fd) {
                            Ok(size) => size,
                            Err(errno) => return error(errno),
                        }
                    } else {
                        services.fd_offset(fd)
                    };
                    let written = match services.file_write(fd, offset, address, count) {
                        Ok(bytes) => bytes,
                        Err(errno) => return error(errno),
                    };
                    let next = offset.saturating_add(written);
                    if !services.fd_set_offset(fd, next) {
                        return error(EBADF);
                    }
                    Outcome::Return(written as i64)
                }
                FdKind::Socket => {
                    if count > MAX_IO_BYTES {
                        return error(EINVAL);
                    }
                    if count == 0 {
                        return Outcome::Return(0);
                    }
                    if !buffer_ok(bounds, services, address, count, false) {
                        return error(EFAULT);
                    }
                    match services.socket_sendto(fd, address, count, 0, None) {
                        Ok(written) => Outcome::Return(written as i64),
                        Err(errno) => error(errno),
                    }
                }
            }
        }
        SYS_OPEN => {
            let Some(flags) = open_flags_allowed(args[1]) else {
                return error(EINVAL);
            };
            let mut path_buffer = [0u8; PATH_MAX + 1];
            let length = match copy_user_path(bounds, services, args[0], &mut path_buffer) {
                Ok(length) => length,
                Err(errno) => return error(errno),
            };
            let Ok(path) = core::str::from_utf8(&path_buffer[..length]) else {
                return error(EINVAL);
            };
            let mode = (args[2] as u32) & 0o777;
            match services.open_file(path, flags, mode) {
                Ok(fd) => Outcome::Return(fd as i64),
                Err(errno) => error(errno),
            }
        }
        SYS_CLOSE => {
            if services.close_fd(args[0]) {
                Outcome::Return(0)
            } else {
                error(EBADF)
            }
        }
        SYS_FSTAT => {
            let fd = args[0];
            if services.fd_kind(fd) == FdKind::Closed {
                return error(EBADF);
            }
            match services.fstat(fd) {
                Ok(stat) => write_stat(bounds, services, args[1], &stat),
                Err(errno) => error(errno),
            }
        }
        SYS_NEWFSTATAT => {
            let dirfd = args[0];
            let flags = args[3];
            if flags > u32::MAX as u64 || (flags as u32) & !AT_SYMLINK_NOFOLLOW != 0 {
                return error(EINVAL);
            }
            let mut path_buffer = [0u8; PATH_MAX + 1];
            let length = match copy_user_path(bounds, services, args[1], &mut path_buffer) {
                Ok(length) => length,
                Err(errno) => return error(errno),
            };
            let Ok(path) = core::str::from_utf8(&path_buffer[..length]) else {
                return error(EINVAL);
            };
            match services.stat_at(dirfd, path, flags as u32) {
                Ok(stat) => write_stat(bounds, services, args[2], &stat),
                Err(errno) => error(errno),
            }
        }
        SYS_LSEEK => {
            let fd = args[0];
            let offset = args[1] as i64;
            let whence = args[2];
            let base = match services.fd_kind(fd) {
                FdKind::Closed => return error(EBADF),
                FdKind::ConsoleIn | FdKind::ConsoleOut | FdKind::Socket => {
                    return error(ESPIPE)
                }
                FdKind::File => match whence {
                    w if w == SEEK_SET as u64 => 0i128,
                    w if w == SEEK_CUR as u64 => services.fd_offset(fd) as i128,
                    w if w == SEEK_END as u64 => match services.file_size(fd) {
                        Ok(size) => size as i128,
                        Err(errno) => return error(errno),
                    },
                    _ => return error(EINVAL),
                },
            };
            let target = base + offset as i128;
            if target < 0 || target > i64::MAX as i128 {
                return error(EINVAL);
            }
            let target = target as u64;
            if !services.fd_set_offset(fd, target) {
                return error(EBADF);
            }
            Outcome::Return(target as i64)
        }
        SYS_PREAD64 | SYS_PWRITE64 => {
            let fd = args[0];
            let address = args[1];
            let count = args[2];
            let offset = args[3] as i64;
            if services.fd_kind(fd) != FdKind::File {
                return error(EBADF);
            }
            let writing = number == SYS_PWRITE64;
            let flags = services.fd_flags(fd);
            if writing {
                if flags & O_WRONLY == 0 {
                    return error(EBADF);
                }
            } else if flags & O_WRONLY != 0 {
                return error(EBADF);
            }
            if offset < 0 {
                return error(EINVAL);
            }
            if count > MAX_IO_BYTES {
                return error(EINVAL);
            }
            if count == 0 {
                return Outcome::Return(0);
            }
            if !buffer_ok(bounds, services, address, count, !writing) {
                return error(EFAULT);
            }
            let result = if writing {
                services.file_write(fd, offset as u64, address, count)
            } else {
                services.file_read(fd, offset as u64, address, count)
            };
            match result {
                Ok(bytes) => Outcome::Return(bytes as i64),
                Err(errno) => error(errno),
            }
        }
        SYS_MKDIR => {
            let mut path_buffer = [0u8; PATH_MAX + 1];
            let length = match copy_user_path(bounds, services, args[0], &mut path_buffer) {
                Ok(length) => length,
                Err(errno) => return error(errno),
            };
            let Ok(path) = core::str::from_utf8(&path_buffer[..length]) else {
                return error(EINVAL);
            };
            let mode = (args[1] as u32) & 0o777;
            match services.mkdir_path(path, mode) {
                Ok(()) => Outcome::Return(0),
                Err(errno) => error(errno),
            }
        }
        SYS_UNLINK => {
            let mut path_buffer = [0u8; PATH_MAX + 1];
            let length = match copy_user_path(bounds, services, args[0], &mut path_buffer) {
                Ok(length) => length,
                Err(errno) => return error(errno),
            };
            let Ok(path) = core::str::from_utf8(&path_buffer[..length]) else {
                return error(EINVAL);
            };
            match services.unlink_path(path) {
                Ok(()) => Outcome::Return(0),
                Err(errno) => error(errno),
            }
        }
        SYS_GETDENTS64 => {
            let fd = args[0];
            let address = args[1];
            let count = args[2];
            match services.fd_kind(fd) {
                FdKind::Closed => return error(EBADF),
                FdKind::ConsoleIn | FdKind::ConsoleOut | FdKind::Socket => {
                    return error(ENOTDIR)
                }
                FdKind::File => {}
            }
            if count == 0 {
                return error(EINVAL);
            }
            if count > MAX_IO_BYTES {
                return error(EINVAL);
            }
            if !buffer_ok(bounds, services, address, count, true) {
                return error(EFAULT);
            }
            match services.getdents64(fd, address, count) {
                Ok(bytes) => Outcome::Return(bytes as i64),
                Err(errno) => error(errno),
            }
        }
        SYS_MMAP => {
            let length = args[1];
            let prot = args[2];
            let flags = args[3];
            let offset = args[5];
            if prot & !(PROT_READ | PROT_WRITE | PROT_EXEC) != 0
                || (prot & PROT_WRITE != 0 && prot & PROT_EXEC != 0)
            {
                return error(EINVAL);
            }
            if length == 0 {
                return error(EINVAL);
            }
            if offset % PAGE_SIZE != 0 {
                return error(EINVAL);
            }
            if flags & MAP_ANONYMOUS != 0 {
                if flags & MAP_PRIVATE == 0 {
                    return error(EINVAL);
                }
                if flags & !(MAP_PRIVATE | MAP_ANONYMOUS) != 0 {
                    return error(EINVAL);
                }
                match services.mmap(length, prot) {
                    Ok(address) => Outcome::Return(address as i64),
                    Err(errno) => error(errno),
                }
            } else {
                let private = flags & MAP_PRIVATE != 0;
                let shared = flags & MAP_SHARED != 0;
                if private == shared || flags & !(MAP_PRIVATE | MAP_SHARED) != 0 {
                    return error(EINVAL);
                }
                let fd = args[4];
                match services.fd_kind(fd) {
                    FdKind::File => {}
                    FdKind::Closed if fd < MAX_FDS as u64 => return error(EBADF),
                    _ => return error(EINVAL),
                }
                match services.mmap_file(fd, length, prot, shared, offset) {
                    Ok(address) => Outcome::Return(address as i64),
                    Err(errno) => error(errno),
                }
            }
        }
        SYS_MUNMAP => {
            let address = args[0];
            let length = args[1];
            if address % PAGE_SIZE != 0 || length == 0 {
                return error(EINVAL);
            }
            let Some(size) = length
                .checked_add(PAGE_SIZE - 1)
                .map(|value| value & !(PAGE_SIZE - 1))
            else {
                return error(EINVAL);
            };
            if address.checked_add(size).is_none() {
                return error(EINVAL);
            }
            match services.munmap(address, length) {
                Ok(()) => Outcome::Return(0),
                Err(errno) => error(errno),
            }
        }
        SYS_MPROTECT => {
            let address = args[0];
            let length = args[1];
            let prot = args[2];
            if address % PAGE_SIZE != 0
                || prot & !(PROT_READ | PROT_WRITE | PROT_EXEC) != 0
                || (prot & PROT_WRITE != 0 && prot & PROT_EXEC != 0)
            {
                return error(EINVAL);
            }
            match services.mprotect(address, length, prot) {
                Ok(()) => Outcome::Return(0),
                Err(errno) => error(errno),
            }
        }
        SYS_MSYNC => Outcome::Return(0),
        SYS_ARCH_PRCTL => {
            // arch_prctl needs an FS base store that AngelOS does not have.
            error(ENOSYS)
        }
        SYS_NANOSLEEP => {
            let request = match copy_user_timespec(bounds, services, args[0]) {
                Ok(timespec) => timespec,
                Err(errno) => return error(errno),
            };
            if request.seconds < 0
                || request.nanoseconds < 0
                || request.nanoseconds >= 1_000_000_000
            {
                return error(EINVAL);
            }
            // args[1] (remaining time) is only written after an interruption;
            // this sleep completes, so it is not touched.
            match services.nanosleep(request.seconds as u64, request.nanoseconds as u64) {
                Ok(()) => Outcome::Return(0),
                Err(errno) => error(errno),
            }
        }
        SYS_CLOCK_GETTIME => {
            let clock = args[0];
            if clock != CLOCK_REALTIME as u64 && clock != CLOCK_MONOTONIC as u64 {
                return error(EINVAL);
            }
            if !buffer_ok(bounds, services, args[1], TIMESPEC_SIZE as u64, true) {
                return error(EFAULT);
            }
            match services.clock_gettime(clock as u8) {
                Ok(timespec) => {
                    if timespec.nanoseconds < 0 || timespec.nanoseconds >= 1_000_000_000 {
                        return error(EIO);
                    }
                    let bytes = timespec.to_bytes();
                    if !services.write_user_bytes(args[1], &bytes) {
                        return error(EFAULT);
                    }
                    Outcome::Return(0)
                }
                Err(errno) => error(errno),
            }
        }
        SYS_IOCTL => {
            let fd = args[0];
            let request = args[1];
            let argument = args[2];
            match services.fd_kind(fd) {
                FdKind::Closed => return error(EBADF),
                FdKind::Socket => return error(ENOTTY),
                FdKind::File => return error(ENOTTY),
                FdKind::ConsoleIn | FdKind::ConsoleOut => {}
            }
            match request {
                TCGETS => {
                    let termios = match services.termios() {
                        Ok(termios) => termios,
                        Err(errno) => return error(errno),
                    };
                    if !buffer_ok(bounds, services, argument, TERMIOS_SIZE as u64, true) {
                        return error(EFAULT);
                    }
                    let bytes = termios.encode();
                    if !services.write_user_bytes(argument, &bytes) {
                        return error(EFAULT);
                    }
                    Outcome::Return(0)
                }
                TCSETS | TCSETSW | TCSETSF => {
                    if !buffer_ok(bounds, services, argument, TERMIOS_SIZE as u64, false) {
                        return error(EFAULT);
                    }
                    let mut bytes = [0u8; TERMIOS_SIZE];
                    if !services.read_user_bytes(argument, &mut bytes) {
                        return error(EFAULT);
                    }
                    match services.set_termios(Termios::decode(&bytes)) {
                        Ok(()) => Outcome::Return(0),
                        Err(errno) => error(errno),
                    }
                }
                _ => error(ENOTTY),
            }
        }
        SYS_EXECVE => {
            let mut path_buffer = [0u8; PATH_MAX + 1];
            let length = match copy_user_path(bounds, services, args[0], &mut path_buffer) {
                Ok(length) => length,
                Err(errno) => return error(errno),
            };
            let Ok(path) = core::str::from_utf8(&path_buffer[..length]) else {
                return error(EINVAL);
            };
            let mut arg_buffers = [[0u8; MAX_EXEC_ARG_BYTES]; MAX_EXEC_ARGS];
            let mut arg_lengths = [0usize; MAX_EXEC_ARGS];
            let mut env_buffers = [[0u8; MAX_EXEC_ARG_BYTES]; MAX_EXEC_ARGS];
            let mut env_lengths = [0usize; MAX_EXEC_ARGS];
            let argc = match copy_user_string_table(
                bounds,
                services,
                args[1],
                &mut arg_buffers,
                &mut arg_lengths,
            ) {
                Ok(count) => count,
                Err(errno) => return error(errno),
            };
            let envc = match copy_user_string_table(
                bounds,
                services,
                args[2],
                &mut env_buffers,
                &mut env_lengths,
            ) {
                Ok(count) => count,
                Err(errno) => return error(errno),
            };
            let mut argv: [&[u8]; MAX_EXEC_ARGS] = [&[]; MAX_EXEC_ARGS];
            let mut envp: [&[u8]; MAX_EXEC_ARGS] = [&[]; MAX_EXEC_ARGS];
            for index in 0..argc {
                argv[index] = &arg_buffers[index][..arg_lengths[index]];
            }
            for index in 0..envc {
                envp[index] = &env_buffers[index][..env_lengths[index]];
            }
            match services.execve(path, &argv[..argc], &envp[..envc]) {
                Ok(image) => {
                    let _ = services.close_cloexec_fds();
                    Outcome::Exec(image)
                }
                Err(errno) => error(errno),
            }
        }
        SYS_SOCKET => {
            let domain = args[0];
            let kind = args[1];
            let protocol = args[2];
            if domain != AF_INET as u64 || kind > u32::MAX as u64 {
                return error(EAFNOSUPPORT);
            }
            let kind = kind as u32;
            // AF_UNIX, AF_INET6 and SOCK_DGRAM are explicitly unsupported.
            if kind & 0xFF != SOCK_STREAM {
                return error(EAFNOSUPPORT);
            }
            if kind & !(SOCK_STREAM | SOCK_NONBLOCK | SOCK_CLOEXEC) != 0 {
                return error(EINVAL);
            }
            if protocol != 0 && protocol != IPPROTO_TCP as u64 {
                return error(EPROTONOSUPPORT);
            }
            let nonblocking = kind & SOCK_NONBLOCK != 0;
            let cloexec = kind & SOCK_CLOEXEC != 0;
            match services.socket(nonblocking, cloexec) {
                Ok(fd) => Outcome::Return(fd as i64),
                Err(errno) => error(errno),
            }
        }
        SYS_BIND => {
            let fd = args[0];
            if services.fd_kind(fd) != FdKind::Socket {
                return error(if services.fd_kind(fd) == FdKind::Closed { EBADF } else { ENOTSOCK });
            }
            let address = match copy_user_sockaddr(bounds, services, args[1], args[2]) {
                Ok(address) => address,
                Err(errno) => return error(errno),
            };
            match services.socket_bind(fd, address.address, address.port) {
                Ok(()) => Outcome::Return(0),
                Err(errno) => error(errno),
            }
        }
        SYS_LISTEN => {
            let fd = args[0];
            if services.fd_kind(fd) != FdKind::Socket {
                return error(if services.fd_kind(fd) == FdKind::Closed { EBADF } else { ENOTSOCK });
            }
            match services.socket_listen(fd, args[1] as u32) {
                Ok(()) => Outcome::Return(0),
                Err(errno) => error(errno),
            }
        }
        SYS_CONNECT => {
            let fd = args[0];
            if services.fd_kind(fd) != FdKind::Socket {
                return error(if services.fd_kind(fd) == FdKind::Closed { EBADF } else { ENOTSOCK });
            }
            let address = match copy_user_sockaddr(bounds, services, args[1], args[2]) {
                Ok(address) => address,
                Err(errno) => return error(errno),
            };
            match services.socket_connect(fd, address.address, address.port) {
                Ok(()) => Outcome::Return(0),
                Err(errno) => error(errno),
            }
        }
        SYS_ACCEPT => {
            let fd = args[0];
            if services.fd_kind(fd) != FdKind::Socket {
                return error(if services.fd_kind(fd) == FdKind::Closed { EBADF } else { ENOTSOCK });
            }
            let result = match services.socket_accept(fd) {
                Ok(result) => result,
                Err(errno) => return error(errno),
            };
            let (new_fd, peer) = result;
            if args[1] != 0 {
                if let Some(peer) = peer {
                    let raw = peer.encode();
                    if !buffer_ok(bounds, services, args[1], SOCKADDR_IN_SIZE as u64, true) {
                        return error(EFAULT);
                    }
                    if !services.write_user_bytes(args[1], &raw) {
                        return error(EFAULT);
                    }
                }
            }
            if args[2] != 0 {
                if !buffer_ok(bounds, services, args[2], 4, true) {
                    return error(EFAULT);
                }
                if !services.write_user_bytes(args[2], &(SOCKADDR_IN_SIZE as u32).to_le_bytes()) {
                    return error(EFAULT);
                }
            }
            Outcome::Return(new_fd as i64)
        }
        SYS_SENDTO => {
            let fd = args[0];
            let address = args[1];
            let count = args[2];
            let flags = args[3];
            if services.fd_kind(fd) != FdKind::Socket {
                return error(if services.fd_kind(fd) == FdKind::Closed { EBADF } else { ENOTSOCK });
            }
            if flags != 0 {
                return error(EINVAL);
            }
            if count > MAX_IO_BYTES {
                return error(EINVAL);
            }
            if count > 0 && !buffer_ok(bounds, services, address, count, false) {
                return error(EFAULT);
            }
            let destination = if args[4] != 0 {
                match copy_user_sockaddr(bounds, services, args[4], args[5]) {
                    Ok(address) => Some(address),
                    Err(errno) => return error(errno),
                }
            } else {
                None
            };
            match services.socket_sendto(fd, address, count, flags as u32, destination) {
                Ok(bytes) => Outcome::Return(bytes as i64),
                Err(errno) => error(errno),
            }
        }
        SYS_RECVFROM => {
            let fd = args[0];
            let address = args[1];
            let count = args[2];
            let flags = args[3];
            if services.fd_kind(fd) != FdKind::Socket {
                return error(if services.fd_kind(fd) == FdKind::Closed { EBADF } else { ENOTSOCK });
            }
            if flags != 0 {
                return error(EINVAL);
            }
            if count > MAX_IO_BYTES {
                return error(EINVAL);
            }
            if count > 0 && !buffer_ok(bounds, services, address, count, true) {
                return error(EFAULT);
            }
            let (bytes, source) = match services.socket_recvfrom(fd, address, count, flags as u32) {
                Ok(result) => result,
                Err(errno) => return error(errno),
            };
            if args[4] != 0 {
                if let Some(source) = source {
                    let raw = source.encode();
                    if !buffer_ok(bounds, services, args[4], SOCKADDR_IN_SIZE as u64, true) {
                        return error(EFAULT);
                    }
                    if !services.write_user_bytes(args[4], &raw) {
                        return error(EFAULT);
                    }
                }
            }
            if args[5] != 0 {
                if !buffer_ok(bounds, services, args[5], 4, true) {
                    return error(EFAULT);
                }
                if !services.write_user_bytes(args[5], &(SOCKADDR_IN_SIZE as u32).to_le_bytes()) {
                    return error(EFAULT);
                }
            }
            Outcome::Return(bytes as i64)
        }
        SYS_BRK => Outcome::Return(services.brk(args[0]) as i64),
        SYS_GETPID => Outcome::Return(services.getpid() as i64),
        SYS_GETTID => Outcome::Return(services.gettid() as i64),
        SYS_SCHED_YIELD => match services.yield_thread() {
            Ok(()) => Outcome::Return(0),
            Err(errno) => error(errno),
        },
        SYS_CLONE => {
            let flags = args[0];
            let child_stack = args[1];
            let parent_tid = args[2];
            if flags & CLONE_SETTLS != 0
                || flags & CLONE_THREAD_REQUIRED != CLONE_THREAD_REQUIRED
                || flags & !CLONE_ALLOWED != 0
            {
                return error(EINVAL);
            }
            if child_stack == 0 || child_stack & 15 != 0 {
                return error(EINVAL);
            }
            if flags & CLONE_PARENT_SETTID != 0
                && !buffer_ok(bounds, services, parent_tid, 4, true)
            {
                return error(EFAULT);
            }
            let tid = match services.clone_thread(flags, child_stack, parent_tid, args[3], args[4]) {
                Ok(tid) => tid,
                Err(errno) => return error(errno),
            };
            if flags & CLONE_PARENT_SETTID != 0 {
                let bytes = (tid as u32).to_le_bytes();
                if !services.write_user_bytes(parent_tid, &bytes) {
                    return error(EFAULT);
                }
            }
            Outcome::Return(tid as i64)
        }
        SYS_TGKILL => {
            let signal = args[2];
            if signal > 64 {
                return error(EINVAL);
            }
            match services.tgkill(args[0], args[1], signal) {
                Ok(()) => Outcome::Return(0),
                Err(errno) => error(errno),
            }
        }
        SYS_FUTEX => {
            let address = args[0];
            let operation = args[1];
            let value = args[2];
            if address % 4 != 0 {
                return error(EINVAL);
            }
            if operation & !FUTEX_PRIVATE_FLAG == FUTEX_WAIT {
                if !buffer_ok(bounds, services, address, 4, false) {
                    return error(EFAULT);
                }
                match services.futex_wait(address, value, args[3]) {
                    Ok(()) => Outcome::Return(0),
                    Err(errno) => error(errno),
                }
            } else if operation & !FUTEX_PRIVATE_FLAG == FUTEX_WAKE {
                match services.futex_wake(address, value) {
                    Ok(count) => Outcome::Return(count as i64),
                    Err(errno) => error(errno),
                }
            } else {
                error(ENOSYS)
            }
        }
        SYS_EXIT | SYS_EXIT_GROUP => Outcome::Exit(args[0] as i32),
        _ => error(ENOSYS),
    }
}
