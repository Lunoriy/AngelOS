//! Linux x86-64 system call layer, parts 1 and 2.
//!
//! A process marked with the Linux ABI uses this table instead of the native
//! AngelOS table. The register convention is the same (number in RAX, arguments
//! in RDI, RSI, RDX, R10, R8, R9), but a failure returns a negative errno in
//! the range -1..-4095, not the native `u64::MAX`.
//!
//! Implemented calls:
//!
//! * console and process: read(0), write(1), writev(20), getpid(39), exit(60), exit_group(231);
//! * memory: brk(12), mmap(9), munmap(11), mprotect(10), msync(26, a no-op
//!   that returns success); arch_prctl(158) returns -ENOSYS;
//! * files: open(2), close(3), fstat(5), lseek(8), pread64(17), pwrite64(18),
//!   mkdir(83), unlink(87), getdents64(217), openat(257), newfstatat(262);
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
pub const SYS_POLL: u64 = 7;
pub const SYS_LSEEK: u64 = 8;
pub const SYS_MMAP: u64 = 9;
pub const SYS_MPROTECT: u64 = 10;
pub const SYS_RT_SIGACTION: u64 = 13;
pub const SYS_RT_SIGPROCMASK: u64 = 14;
pub const SYS_MUNMAP: u64 = 11;
pub const SYS_BRK: u64 = 12;
pub const SYS_IOCTL: u64 = 16;
pub const SYS_FCHOWN: u64 = 93;
pub const SYS_PREAD64: u64 = 17;

pub const SYS_PWRITE64: u64 = 18;
pub const SYS_WRITEV: u64 = 20;
pub const SYS_ACCESS: u64 = 21;
pub const SYS_PIPE: u64 = 22;
pub const SYS_SCHED_YIELD: u64 = 24;
pub const SYS_MREMAP: u64 = 25;
pub const SYS_MSYNC: u64 = 26;
pub const SYS_MADVISE: u64 = 28;
pub const SYS_DUP: u64 = 32;
pub const SYS_DUP2: u64 = 33;
pub const SYS_NANOSLEEP: u64 = 35;
pub const SYS_GETPID: u64 = 39;
pub const SYS_SOCKET: u64 = 41;
pub const SYS_CONNECT: u64 = 42;
pub const SYS_ACCEPT: u64 = 43;
pub const SYS_SENDTO: u64 = 44;
pub const SYS_RECVFROM: u64 = 45;
pub const SYS_SENDMSG: u64 = 46;
pub const SYS_RECVMSG: u64 = 47;
pub const SYS_BIND: u64 = 49;
pub const SYS_LISTEN: u64 = 50;
pub const SYS_SOCKETPAIR: u64 = 53;
pub const SYS_SETSOCKOPT: u64 = 54;
pub const SYS_GETSOCKOPT: u64 = 55;
pub const SYS_CLONE: u64 = 56;
pub const SYS_FORK: u64 = 57;
pub const SYS_VFORK: u64 = 58;
pub const SYS_EXECVE: u64 = 59;
pub const SYS_EXIT: u64 = 60;
pub const SYS_KILL: u64 = 62;
pub const SYS_UNAME: u64 = 63;
pub const SYS_FCNTL: u64 = 72;
pub const SYS_FSYNC: u64 = 74;
pub const SYS_FDATASYNC: u64 = 75;
pub const SYS_TRUNCATE: u64 = 76;
pub const SYS_FTRUNCATE: u64 = 77;
pub const SYS_GETCWD: u64 = 79;
pub const SYS_CHDIR: u64 = 80;
pub const SYS_RENAME: u64 = 82;
pub const SYS_LINK: u64 = 86;
pub const SYS_MKDIR: u64 = 83;
pub const SYS_RMDIR: u64 = 84;
pub const SYS_UNLINK: u64 = 87;
pub const SYS_SYMLINK: u64 = 88;
pub const SYS_READLINK: u64 = 89;
pub const SYS_READLINKAT: u64 = 267;
pub const SYS_CHMOD: u64 = 90;
pub const SYS_FCHMOD: u64 = 91;
pub const SYS_CHOWN: u64 = 92;
pub const SYS_UMASK: u64 = 95;
pub const SYS_TIME: u64 = 201;
pub const SYS_GETTIMEOFDAY: u64 = 96;
pub const SYS_GETRLIMIT: u64 = 97;
pub const SYS_GETRUSAGE: u64 = 98;
pub const SYS_SYSINFO: u64 = 99;
pub const SYS_SETRESUID: u64 = 117;
pub const SYS_GETRESUID: u64 = 118;
pub const SYS_SETRESGID: u64 = 119;
pub const SYS_GETRESGID: u64 = 120;
pub const SYS_GETUID: u64 = 102;
pub const SYS_GETGID: u64 = 104;
pub const SYS_SETUID: u64 = 105;
pub const SYS_SETGID: u64 = 106;
pub const SYS_GETEUID: u64 = 107;
pub const SYS_GETEGID: u64 = 108;
pub const SYS_GETPPID: u64 = 110;
pub const SYS_GETPGRP: u64 = 111;
pub const SYS_SETSID: u64 = 112;
pub const SYS_GETPGID: u64 = 121;
pub const SYS_GETSID: u64 = 124;
pub const SYS_CAPGET: u64 = 125;
pub const SYS_CAPSET: u64 = 126;
pub const SYS_RT_SIGPENDING: u64 = 127;
pub const SYS_SIGALTSTACK: u64 = 131;
pub const SYS_STATFS: u64 = 137;
pub const SYS_FSTATFS: u64 = 138;
pub const SYS_PRCTL: u64 = 157;
pub const SYS_ARCH_PRCTL: u64 = 158;
pub const SYS_SETRLIMIT: u64 = 160;
pub const SYS_GETTID: u64 = 186;
pub const SYS_SCHED_SETATTR: u64 = 314;
pub const SYS_SCHED_GETATTR: u64 = 315;
pub const SYS_READAHEAD: u64 = 187;
pub const SYS_FUTEX: u64 = 202;
pub const SYS_CLOCK_NANOSLEEP: u64 = 230;
pub const SYS_SCHED_SETAFFINITY: u64 = 203;
pub const SYS_SCHED_GETAFFINITY: u64 = 204;
pub const SYS_GETDENTS64: u64 = 217;
pub const SYS_SET_TID_ADDRESS: u64 = 218;
pub const SYS_FADVISE64: u64 = 221;
pub const SYS_CLOCK_GETTIME: u64 = 228;
pub const SYS_CLOCK_GETRES: u64 = 229;
pub const SYS_WAIT4: u64 = 61;
pub const SYS_WAITID: u64 = 247;
pub const SYS_EXIT_GROUP: u64 = 231;
pub const SYS_EPOLL_WAIT: u64 = 232;
pub const SYS_EPOLL_CTL: u64 = 233;
pub const SYS_TGKILL: u64 = 234;
pub const SYS_OPENAT: u64 = 257;
pub const SYS_NEWFSTATAT: u64 = 262;
pub const SYS_RENAMEAT: u64 = 264;
pub const SYS_PPOLL: u64 = 271;
pub const SYS_FALLOCATE: u64 = 285;
pub const SYS_GETPRIORITY: u64 = 140;
pub const SYS_SETPRIORITY: u64 = 141;
pub const SYS_SET_ROBUST_LIST: u64 = 273;
pub const SYS_EPOLL_PWAIT: u64 = 281;
pub const SYS_EVENTFD: u64 = 284;
pub const SYS_EVENTFD2: u64 = 290;
pub const SYS_EPOLL_CREATE1: u64 = 291;
pub const SYS_DUP3: u64 = 292;
pub const SYS_PIPE2: u64 = 293;
pub const SYS_PRLIMIT64: u64 = 302;
pub const SYS_RENAMEAT2: u64 = 316;
pub const SYS_GETRANDOM: u64 = 318;
pub const SYS_MEMFD_CREATE: u64 = 319;
pub const SYS_STATX: u64 = 332;
pub const SYS_RSEQ: u64 = 334;
pub const SYS_CLONE3: u64 = 435;

/// Linux clone(2) flags supported by the shared-memory thread model.
pub const CLONE_VM: u64 = 0x0000_0100;
pub const CLONE_VFORK: u64 = 0x0000_4000;
pub const CLONE_FS: u64 = 0x0000_0200;
pub const CLONE_FILES: u64 = 0x0000_0400;
pub const CLONE_SIGHAND: u64 = 0x0000_0800;
pub const CLONE_THREAD: u64 = 0x0001_0000;
pub const CLONE_SYSVSEM: u64 = 0x0004_0000;
pub const CLONE_SETTLS: u64 = 0x0008_0000;
pub const CLONE_PARENT_SETTID: u64 = 0x0010_0000;
pub const CLONE_CHILD_CLEARTID: u64 = 0x0020_0000;
pub const CLONE_CHILD_SETTID: u64 = 0x0100_0000;
pub const CLONE_THREAD_REQUIRED: u64 = CLONE_VM | CLONE_FS | CLONE_FILES | CLONE_THREAD;
pub const CLONE_ALLOWED: u64 = CLONE_THREAD_REQUIRED
    | CLONE_SIGHAND
    | CLONE_SYSVSEM
    | CLONE_SETTLS
    | CLONE_PARENT_SETTID
    | CLONE_CHILD_CLEARTID
    | CLONE_CHILD_SETTID;

/// futex(2) operations supported for the common wait/wake case.
pub const FUTEX_WAIT: u64 = 0;
pub const FUTEX_WAKE: u64 = 1;
pub const FUTEX_WAIT_BITSET: u64 = 9;
pub const FUTEX_WAKE_BITSET: u64 = 10;
pub const FUTEX_PRIVATE_FLAG: u64 = 128;
pub const FUTEX_CLOCK_REALTIME: u64 = 256;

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
pub const EPIPE: i64 = 32;
pub const ERANGE: i64 = 34;
pub const ENAMETOOLONG: i64 = 36;
pub const ENOSYS: i64 = 38;
pub const ENOTEMPTY: i64 = 39;
pub const EOVERFLOW: i64 = 75;
pub const ENOTSOCK: i64 = 88;
pub const EDESTADDRREQ: i64 = 89;
pub const EMSGSIZE: i64 = 90;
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

pub const MAX_FDS: usize = 256;

const FD_CLOSED: u8 = 0;
pub const FD_CONSOLE_IN: u8 = 1;
pub const FD_CONSOLE_OUT: u8 = 2;
pub const FD_FILE: u8 = 3;
pub const FD_SOCKET: u8 = 4;
const FD_PIPE_READ: u8 = 5;
const FD_PIPE_WRITE: u8 = 6;
const FD_NULL: u8 = 7;
const FD_RANDOM: u8 = 8;
const FD_EVENTFD: u8 = 9;
const FD_EPOLL: u8 = 10;
const FD_TIMERFD: u8 = 11;
const FD_SIGNALFD: u8 = 12;
const FD_MEMFD: u8 = 13;
const FD_UNIX_SOCKET: u8 = 14;

/// Linux x86-64 open flags accepted by open(2).
pub const O_RDONLY: u32 = 0;
pub const O_WRONLY: u32 = 1;
pub const O_RDWR: u32 = 2;
pub const O_CREAT: u32 = 0o100;
pub const O_EXCL: u32 = 0o200;
pub const O_TRUNC: u32 = 0o1000;
pub const O_APPEND: u32 = 0o2000;
pub const O_NONBLOCK: u32 = 0o4000;
pub const O_DIRECTORY: u32 = 0o200000;
pub const O_NOFOLLOW: u32 = 0o400000;
pub const O_CLOEXEC: u32 = 0o2000000;
pub const O_LARGEFILE: u32 = 0o100000;
/// Everything open(2) accepts as an access-mode or common flag bit.
pub const O_ALLOWED: u32 = 0o3
    | O_CREAT
    | O_EXCL
    | O_TRUNC
    | O_APPEND
    | O_NONBLOCK
    | O_DIRECTORY
    | O_NOFOLLOW
    | O_CLOEXEC
    | O_LARGEFILE;

/// fcntl(2) commands and descriptor flag values.
pub const F_DUPFD: u64 = 0;
pub const F_GETFD: u64 = 1;
pub const F_SETFD: u64 = 2;
pub const F_GETFL: u64 = 3;
pub const F_SETFL: u64 = 4;
pub const F_GETLK: u64 = 5;
pub const F_SETLK: u64 = 6;
pub const F_SETLKW: u64 = 7;
pub const F_SETPIPE_SZ: u64 = 1031;
pub const F_GETPIPE_SZ: u64 = 1032;
pub const F_DUPFD_CLOEXEC: u64 = 1030;
pub const FD_CLOEXEC: u32 = 1;

/// epoll constants and poll event bits.
pub const EPOLL_CTL_ADD: u64 = 1;
pub const EPOLL_CTL_DEL: u64 = 2;
pub const EPOLL_CTL_MOD: u64 = 3;
pub const EPOLLIN: u32 = 0x001;
pub const EPOLLOUT: u32 = 0x004;
pub const EPOLLERR: u32 = 0x008;
pub const EPOLLHUP: u32 = 0x010;
pub const EPOLLNVAL: u32 = 0x020;
pub const EPOLLRDHUP: u32 = 0x2000;
pub const EPOLLET: u32 = 0x8000_0000;
pub const EPOLLONESHOT: u32 = 0x4000_0000;
pub const EPOLL_CLOEXEC: u32 = O_CLOEXEC;
pub const EPOLL_EVENT_SIZE: usize = 12;
pub const POLLIN: i16 = 0x001;
pub const POLLOUT: i16 = 0x004;
pub const POLLERR: i16 = 0x008;
pub const POLLHUP: i16 = 0x010;
pub const POLLNVAL: i16 = 0x020;
pub const POLLRDHUP: i16 = 0x2000;
pub const POLLFD_SIZE: usize = 8;

/// eventfd(2) flags.
pub const EFD_SEMAPHORE: u32 = 1;
pub const EFD_NONBLOCK: u32 = O_NONBLOCK;
pub const EFD_CLOEXEC: u32 = O_CLOEXEC;

/// statx(2) result mask bits.
pub const STATX_BASIC_STATS: u32 = 0x7ff;
pub const STATX_SIZE: usize = 256;
/// struct statfs on x86-64.
pub const STATFS_SIZE: usize = 120;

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
pub const MAX_EXEC_ARGS: usize = 128;
pub const MAX_EXEC_ARG_BYTES: usize = 2048;

pub const SEEK_SET: u32 = 0;
pub const SEEK_CUR: u32 = 1;
pub const SEEK_END: u32 = 2;

pub const AT_FDCWD: u64 = (-100i64) as u64;
pub const AT_EMPTY_PATH: u32 = 0x1000;
pub const AT_SYMLINK_NOFOLLOW: u32 = 0x100;

pub const PAGE_SIZE: u64 = 4096;
pub const PROT_READ: u64 = 1;
pub const PROT_WRITE: u64 = 2;
pub const PROT_EXEC: u64 = 4;
pub const MAP_SHARED: u64 = 0x01;
pub const MAP_PRIVATE: u64 = 0x02;
pub const MAP_FIXED: u64 = 0x10;
pub const MAP_ANONYMOUS: u64 = 0x20;
pub const MAP_GROWSDOWN: u64 = 0x0100;
pub const MAP_DENYWRITE: u64 = 0x0800;
pub const MAP_NORESERVE: u64 = 0x4000;
pub const MAP_POPULATE: u64 = 0x8000;
pub const MAP_STACK: u64 = 0x20000;
pub const MAP_FIXED_NOREPLACE: u64 = 0x100000;

pub const ARCH_SET_FS: u64 = 0x1002;
pub const ARCH_GET_FS: u64 = 0x1003;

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

/// Result of a recvmsg(2) call on a UNIX socketpair.
pub struct UnixRecvResult {
    pub data: alloc::vec::Vec<u8>,
    pub fds: alloc::vec::Vec<u64>,
    pub truncated: bool,
}

/// Which kernel endpoint a Linux descriptor names.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum FdKind {
    Closed,
    ConsoleIn,
    ConsoleOut,
    File,
    Socket,
    Null,
    Random,
    PipeRead,
    PipeWrite,
    EventFd,
    Epoll,
    TimerFd,
    SignalFd,
    MemFd,
    UnixSocket,
}

impl FdKind {
    pub const fn from_code(code: u8) -> Self {
        match code {
            FD_CONSOLE_IN => FdKind::ConsoleIn,
            FD_CONSOLE_OUT => FdKind::ConsoleOut,
            FD_FILE => FdKind::File,
            FD_SOCKET => FdKind::Socket,
            FD_NULL => FdKind::Null,
            FD_RANDOM => FdKind::Random,
            FD_PIPE_READ => FdKind::PipeRead,
            FD_PIPE_WRITE => FdKind::PipeWrite,
            FD_EVENTFD => FdKind::EventFd,
            FD_EPOLL => FdKind::Epoll,
            FD_TIMERFD => FdKind::TimerFd,
            FD_SIGNALFD => FdKind::SignalFd,
            FD_MEMFD => FdKind::MemFd,
            FD_UNIX_SOCKET => FdKind::UnixSocket,
            _ => FdKind::Closed,
        }
    }

    pub const fn code(self) -> u8 {
        match self {
            FdKind::Closed => FD_CLOSED,
            FdKind::ConsoleIn => FD_CONSOLE_IN,
            FdKind::ConsoleOut => FD_CONSOLE_OUT,
            FdKind::File => FD_FILE,
            FdKind::Socket => FD_SOCKET,
            FdKind::Null => FD_NULL,
            FdKind::Random => FD_RANDOM,
            FdKind::PipeRead => FD_PIPE_READ,
            FdKind::PipeWrite => FD_PIPE_WRITE,
            FdKind::EventFd => FD_EVENTFD,
            FdKind::Epoll => FD_EPOLL,
            FdKind::TimerFd => FD_TIMERFD,
            FdKind::SignalFd => FD_SIGNALFD,
            FdKind::MemFd => FD_MEMFD,
            FdKind::UnixSocket => FD_UNIX_SOCKET,
        }
    }
}

struct FdSlot {
    kind: AtomicU8,
    flags: AtomicU32,
    offset: AtomicU64,
    aux: AtomicU64,
}

impl FdSlot {
    const fn new(kind: u8) -> Self {
        Self {
            kind: AtomicU8::new(kind),
            flags: AtomicU32::new(0),
            offset: AtomicU64::new(0),
            aux: AtomicU64::new(0),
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
            slot.aux.store(0, Ordering::Release);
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

    pub fn aux(&self, fd: u64) -> u64 {
        if fd >= MAX_FDS as u64 {
            return 0;
        }
        self.slots[fd as usize].aux.load(Ordering::Acquire)
    }

    /// Copy the descriptor state of `old` into the lowest closed slot at or
    /// above `min`. The caller owns any object reference the new slot shares.
    pub fn duplicate(&self, old: u64, min: u64) -> Option<u64> {
        if old >= MAX_FDS as u64 || min >= MAX_FDS as u64 {
            return None;
        }
        let source = &self.slots[old as usize];
        let kind = source.kind.load(Ordering::Acquire);
        if kind == FD_CLOSED {
            return None;
        }
        let flags = source.flags.load(Ordering::Acquire);
        let offset = source.offset.load(Ordering::Acquire);
        let aux = source.aux.load(Ordering::Acquire);
        for (index, slot) in self.slots.iter().enumerate().skip(min as usize) {
            if slot
                .kind
                .compare_exchange(FD_CLOSED, kind, Ordering::AcqRel, Ordering::Acquire)
                .is_ok()
            {
                slot.flags.store(flags, Ordering::Release);
                slot.offset.store(offset, Ordering::Release);
                slot.aux.store(aux, Ordering::Release);
                return Some(index as u64);
            }
        }
        None
    }

    /// Replace one slot with an explicit kind and object reference.
    pub fn install(&self, fd: u64, kind: FdKind, flags: u32, offset: u64, aux: u64) -> bool {
        if fd >= MAX_FDS as u64 || kind == FdKind::Closed {
            return false;
        }
        let slot = &self.slots[fd as usize];
        slot.kind.store(kind.code(), Ordering::Release);
        slot.flags.store(flags, Ordering::Release);
        slot.offset.store(offset, Ordering::Release);
        slot.aux.store(aux, Ordering::Release);
        true
    }

    pub fn set_flags(&self, fd: u64, flags: u32) -> bool {
        if fd >= MAX_FDS as u64 || self.kind(fd) == FdKind::Closed {
            return false;
        }
        self.slots[fd as usize].flags.store(flags, Ordering::Release);
        true
    }

    pub fn set_aux(&self, fd: u64, aux: u64) -> bool {
        if fd >= MAX_FDS as u64 || self.kind(fd) == FdKind::Closed {
            return false;
        }
        self.slots[fd as usize].aux.store(aux, Ordering::Release);
        true
    }

    pub fn offset_slot(&self, fd: u64) -> u64 {
        self.offset(fd)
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

    /// Allocate the lowest closed descriptor for a kernel object named by
    /// `kind` with its object id in the auxiliary field.
    pub fn allocate_object(&self, kind: FdKind, flags: u32, aux: u64) -> Option<u64> {
        for (index, slot) in self.slots.iter().enumerate() {
            if slot
                .kind
                .compare_exchange(FD_CLOSED, kind.code(), Ordering::AcqRel, Ordering::Acquire)
                .is_ok()
            {
                slot.flags.store(flags, Ordering::Release);
                slot.offset.store(0, Ordering::Release);
                slot.aux.store(aux, Ordering::Release);
                return Some(index as u64);
            }
        }
        None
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
                slot.aux.store(0, Ordering::Release);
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
            slot.aux.store(0, Ordering::Release);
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
        slot.aux.store(0, Ordering::Release);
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

/// Linux `struct statfs` on x86-64 (120 bytes).
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct StatFs {
    pub kind: u64,
    pub block_size: i64,
    pub blocks: u64,
    pub blocks_free: u64,
    pub blocks_available: u64,
    pub files: u64,
    pub files_free: u64,
    pub namelen: i64,
    pub frsize: i64,
}

impl StatFs {
    pub fn encode(&self) -> [u8; STATFS_SIZE] {
        let mut out = [0u8; STATFS_SIZE];
        put_u64(&mut out, 0, self.kind);
        put_i64(&mut out, 8, self.block_size);
        put_u64(&mut out, 16, self.blocks);
        put_u64(&mut out, 24, self.blocks_free);
        put_u64(&mut out, 32, self.blocks_available);
        put_u64(&mut out, 40, self.files);
        put_u64(&mut out, 48, self.files_free);
        // f_fsid is two 32-bit words at offset 56, left zero.
        put_i64(&mut out, 64, self.namelen);
        put_i64(&mut out, 72, self.frsize);
        // f_flags at 80 and f_spare at 88..120 stay zero.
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
    fn open_at(&mut self, dirfd: u64, path: &str, flags: u32, mode: u32) -> Result<u64, i64> {
        if path.is_empty() {
            return Err(ENOENT);
        }
        if path.starts_with('/') || dirfd == AT_FDCWD {
            self.open_file(path, flags, mode)
        } else {
            Err(EBADF)
        }
    }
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
    /// Anonymous mapping with an address hint; `fixed` selects MAP_FIXED.
    fn mmap_at(
        &mut self,
        _address: u64,
        length: u64,
        prot: u64,
        _fixed: bool,
    ) -> Result<u64, i64> {
        self.mmap(length, prot)
    }
    /// File-backed mapping with an address hint; `fixed` selects MAP_FIXED.
    fn mmap_file_at(
        &mut self,
        fd: u64,
        _address: u64,
        length: u64,
        prot: u64,
        shared: bool,
        offset: u64,
        _fixed: bool,
    ) -> Result<u64, i64> {
        self.mmap_file(fd, length, prot, shared, offset)
    }
    /// Change permissions of every mapped page in the range.
    fn mprotect(&mut self, _address: u64, _length: u64, _prot: u64) -> Result<(), i64> {
        Err(ENOSYS)
    }
    /// arch_prctl(2): set or read the calling thread's FS base.
    fn arch_prctl(&mut self, _code: u64, _address: u64) -> Result<u64, i64> {
        Err(ENOSYS)
    }
    /// Read the target of a symbolic link such as `/proc/self/exe`.
    fn read_link(&mut self, _path: &str, _out: &mut [u8]) -> Result<usize, i64> {
        Err(ENOSYS)
    }
    fn read_link_at(&mut self, dirfd: u64, path: &str, out: &mut [u8]) -> Result<usize, i64> {
        if path.starts_with('/') || dirfd == AT_FDCWD {
            self.read_link(path, out)
        } else {
            Err(EBADF)
        }
    }
    /// Fill `out` with random bytes for getrandom(2).
    fn get_random(&mut self, _out: &mut [u8]) -> Result<(), i64> {
        Err(ENOSYS)
    }
    /// Diagnostic hook for syscall numbers that have no handler.
    fn unknown_syscall(&mut self, _number: u64) {}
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
    /// Create a fork child with a copied address space and descriptor table.
    fn clone_fork(
        &mut self,
        _flags: u64,
        _child_stack: u64,
        _parent_tid: u64,
        _child_tid: u64,
    ) -> Result<u64, i64> {
        Err(ENOSYS)
    }
    /// Create a vfork child: it shares the parent address space and the
    /// parent blocks until the child calls execve or exits.
    fn clone_vfork(
        &mut self,
        _flags: u64,
        _child_stack: u64,
        _tls: u64,
    ) -> Result<u64, i64> {
        Err(ENOSYS)
    }
    /// Wait for one child process and return its Linux wait status.
    fn wait_child(&mut self, _pid: i64, _options: u64) -> Result<(u64, u32), i64> {
        Err(ENOSYS)
    }
    /// waitid(2): return `(pid, wait_status)`; `pid == 0` means WNOHANG found
    /// no ready child. WNOWAIT leaves the zombie in the table.
    fn waitid_child(
        &mut self,
        _idtype: u64,
        _id: u64,
        _options: u64,
    ) -> Result<(u64, u32), i64> {
        Err(ENOSYS)
    }
    /// Send a signal to a thread selected by (tgid, tid). SIGKILL terminates
    /// the whole process; other signals are recorded as process-wide pending.
    fn tgkill(&mut self, _tgid: u64, _tid: u64, _signal: u64) -> Result<(), i64> {
        Err(ENOSYS)
    }
    /// Sleep on a user futex word until woken, killed or the value differs.
    fn futex_wait(&mut self, _address: u64, _expected: u64, _timeout_ms: u64) -> Result<(), i64> {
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
    /// Real/effective user and group ids of the calling process.
    fn credentials(&mut self) -> (u32, u32) {
        (0, 0)
    }
    fn parent_pid(&mut self) -> u64 {
        1
    }
    /// Object id stored in a descriptor's auxiliary slot.
    fn fd_aux(&mut self, _fd: u64) -> u64 {
        0
    }
    fn fd_set_flags(&mut self, _fd: u64, _flags: u32) -> bool {
        false
    }
    /// Duplicate a descriptor. `target` selects dup2/dup3 placement; `min`
    /// selects F_DUPFD/F_DUPFD_CLOEXEC placement. `cloexec` sets FD_CLOEXEC.
    fn fd_duplicate(
        &mut self,
        _old: u64,
        _target: Option<u64>,
        _min: u64,
        _cloexec: bool,
    ) -> Result<u64, i64> {
        Err(ENOSYS)
    }
    /// Create a symbolic link (or a stand-in file when the VFS has no link
    /// nodes) at `link` pointing to `target`.
    fn symlink_path(&mut self, _target: &str, _link: &str) -> Result<(), i64> {
        Err(ENOSYS)
    }
    /// Create an AF_UNIX socketpair and return both fds.
    fn socketpair(&mut self, _flags: u32) -> Result<(u64, u64), i64> {
        Err(ENOSYS)
    }
    fn unix_read(&mut self, _fd: u64, _address: u64, _count: u64) -> Result<u64, i64> {
        Err(ENOSYS)
    }
    fn unix_write(&mut self, _fd: u64, _address: u64, _count: u64) -> Result<u64, i64> {
        Err(ENOSYS)
    }
    /// sendmsg(2) on an AF_UNIX socketpair, with optional SCM_RIGHTS fds.
    fn unix_sendmsg(
        &mut self,
        _fd: u64,
        _data: &[u8],
        _fds: &[u64],
        _nonblock: bool,
    ) -> Result<u64, i64> {
        Err(ENOSYS)
    }
    /// recvmsg(2) on an AF_UNIX socketpair. Returned fds are already installed.
    fn unix_recvmsg(
        &mut self,
        _fd: u64,
        _max: u64,
        _max_fds: usize,
        _nonblock: bool,
        _cloexec: bool,
    ) -> Result<UnixRecvResult, i64> {
        Err(ENOSYS)
    }
    /// Create an anonymous pipe and return (read fd, write fd).
    fn pipe_create(&mut self, _flags: u32) -> Result<(u64, u64), i64> {
        Err(ENOSYS)
    }
    fn pipe_read(&mut self, _fd: u64, _address: u64, _count: u64) -> Result<u64, i64> {
        Err(ENOSYS)
    }
    fn pipe_write(&mut self, _fd: u64, _address: u64, _count: u64) -> Result<u64, i64> {
        Err(ENOSYS)
    }
    fn eventfd_create(&mut self, _initial: u32, _flags: u32) -> Result<u64, i64> {
        Err(ENOSYS)
    }
    fn eventfd_read(&mut self, _fd: u64, _address: u64, _count: u64) -> Result<u64, i64> {
        Err(ENOSYS)
    }
    fn eventfd_write(&mut self, _fd: u64, _value: u64) -> Result<u64, i64> {
        Err(ENOSYS)
    }
    fn epoll_create(&mut self, _flags: u32) -> Result<u64, i64> {
        Err(ENOSYS)
    }
    fn epoll_ctl(
        &mut self,
        _epfd: u64,
        _op: u64,
        _fd: u64,
        _events: u32,
        _data: u64,
    ) -> Result<(), i64> {
        Err(ENOSYS)
    }
    fn epoll_wait(
        &mut self,
        _epfd: u64,
        _address: u64,
        _maxevents: u64,
        _timeout_ms: i64,
    ) -> Result<u64, i64> {
        Err(ENOSYS)
    }
    /// Readiness bits for poll/epoll on one descriptor.
    fn poll_ready(&mut self, _fd: i32, _events: i16) -> i16 {
        POLLIN | POLLOUT
    }
    fn uname_info(&mut self) -> [u8; 390] {
        let mut out = [0u8; 390];
        let fields: [&[u8]; 6] = [
            b"Linux",
            b"angelos",
            b"6.6.0-angelos",
            b"#1 AngelOS",
            b"x86_64",
            b"(none)",
        ];
        for (index, text) in fields.iter().enumerate() {
            let start = index * 65;
            out[start..start + text.len()].copy_from_slice(text);
        }
        out
    }
    fn clock_getres(&mut self, _clock: u8) -> Result<TimeSpec, i64> {
        Ok(TimeSpec {
            seconds: 0,
            nanoseconds: 1_000_000,
        })
    }
    fn cwd(&mut self, out: &mut [u8; 256]) -> Result<usize, i64> {
        out[0] = b'/';
        Ok(1)
    }
    fn chdir_path(&mut self, _path: &str) -> Result<(), i64> {
        Ok(())
    }
    fn truncate_path(&mut self, _path: &str, _length: u64) -> Result<(), i64> {
        Err(ENOSYS)
    }
    fn ftruncate_fd(&mut self, _fd: u64, _length: u64) -> Result<(), i64> {
        Err(ENOSYS)
    }
    fn rename_path(&mut self, _from: &str, _to: &str) -> Result<(), i64> {
        Err(ENOSYS)
    }
    fn rmdir_path(&mut self, _path: &str) -> Result<(), i64> {
        Err(ENOSYS)
    }
    fn statfs_path(&mut self, _path: &str, out: &mut [u8; STATFS_SIZE]) -> Result<(), i64> {
        for byte in out.iter_mut() {
            *byte = 0;
        }
        Ok(())
    }
    fn fstatfs_fd(&mut self, _fd: u64, out: &mut [u8; STATFS_SIZE]) -> Result<(), i64> {
        for byte in out.iter_mut() {
            *byte = 0;
        }
        Ok(())
    }
    fn umask_value(&mut self, _mask: Option<u32>) -> u32 {
        0o022
    }
    fn rlimit(&mut self, _resource: u64) -> (u64, u64) {
        (u64::MAX, u64::MAX)
    }
    fn set_rlimit(&mut self, _resource: u64, _soft: u64, _hard: u64) -> Result<(), i64> {
        Ok(())
    }
    fn get_affinity(&mut self, _pid: u64) -> Result<u64, i64> {
        Ok(1)
    }
    fn set_affinity(&mut self, _pid: u64, _mask: u64) -> Result<(), i64> {
        Ok(())
    }
    fn kill_signal(&mut self, _pid: u64, _signal: u64) -> Result<(), i64> {
        Err(ESRCH)
    }
    fn sysinfo(&mut self, out: &mut [u8; 88]) {
        for byte in out.iter_mut() {
            *byte = 0;
        }
    }
    fn sigpending(&mut self, out: &mut [u8; 8]) {
        for byte in out.iter_mut() {
            *byte = 0;
        }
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
    out: &mut alloc::vec::Vec<alloc::vec::Vec<u8>>,
) -> Result<usize, i64> {
    out.clear();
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
        let mut string: alloc::vec::Vec<u8> = alloc::vec::Vec::new();
        loop {
            if string.len() >= MAX_EXEC_ARG_BYTES {
                return Err(E2BIG);
            }
            let Some(byte_address) = pointer.checked_add(string.len() as u64) else {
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
                out.push(string);
                break;
            }
            string.push(byte[0]);
        }
    }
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
    // Access mode is two bits; every other bit must be in O_ALLOWED.
    if flags & !O_ALLOWED != 0 {
        return None;
    }
    Some(flags)
}

/// True when the open flags allow reading.
pub fn readable_flags(flags: u32) -> bool {
    flags & 3 != O_WRONLY
}

/// True when the open flags allow writing.
pub fn writable_flags(flags: u32) -> bool {
    flags & 3 != O_RDONLY
}

include!("linux_syscall/dispatch.rs");
