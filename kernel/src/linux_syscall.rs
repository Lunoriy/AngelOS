//! Linux x86-64 system call layer, part 1.
//!
//! A process marked with the Linux ABI uses this table instead of the native
//! AngelOS table. The register convention is the same (number in RAX, arguments
//! in RDI, RSI, RDX, R10, R8, R9), but a failure returns a negative errno in
//! the range -1..-4095, not the native `u64::MAX`.
//!
//! Implemented calls: read(0), write(1), brk(12), getpid(39), exit(60),
//! arch_prctl(158), exit_group(231). Every other number returns -ENOSYS.
//!
//! This module only holds the ABI rules. The kernel services (console I/O,
//! page-table checks, heap mapping, process exit) are reached through
//! [`Services`], so the same code runs on the host in `tests/linux_syscall.rs`.

use core::sync::atomic::{AtomicU8, Ordering};

pub const SYS_READ: u64 = 0;
pub const SYS_WRITE: u64 = 1;
pub const SYS_BRK: u64 = 12;
pub const SYS_GETPID: u64 = 39;
pub const SYS_EXIT: u64 = 60;
pub const SYS_ARCH_PRCTL: u64 = 158;
pub const SYS_EXIT_GROUP: u64 = 231;

/// Positive errno values. A syscall returns them negated.
pub const EBADF: i64 = 9;
pub const EAGAIN: i64 = 11;
pub const EINVAL: i64 = 22;
pub const EFAULT: i64 = 14;
pub const ENOSYS: i64 = 38;

/// The Linux error window: a signed return in -4095..-1 is an error.
pub const MAX_ERRNO: i64 = 4095;

/// Largest single read or write buffer. The native path uses the same cap.
pub const MAX_IO_BYTES: u64 = 1 << 20;

/// ELF `e_ident[EI_OSABI]` value that selects the Linux syscall table.
pub const ELF_OSABI_LINUX: u8 = 3;

const FD_CLOSED: u8 = 0;
pub const FD_CONSOLE_IN: u8 = 1;
pub const FD_CONSOLE_OUT: u8 = 2;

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
}

impl FdKind {
    pub const fn from_code(code: u8) -> Self {
        match code {
            FD_CONSOLE_IN => FdKind::ConsoleIn,
            FD_CONSOLE_OUT => FdKind::ConsoleOut,
            _ => FdKind::Closed,
        }
    }
}

/// Per-process Linux descriptor table for descriptors 0, 1 and 2. They map to
/// the existing terminal: 0 reads console input, 1 and 2 write console output.
pub struct FdTable {
    slots: [AtomicU8; 3],
}

impl FdTable {
    pub const fn console() -> Self {
        Self {
            slots: [
                AtomicU8::new(FD_CONSOLE_IN),
                AtomicU8::new(FD_CONSOLE_OUT),
                AtomicU8::new(FD_CONSOLE_OUT),
            ],
        }
    }

    pub fn reset_console(&self) {
        self.slots[0].store(FD_CONSOLE_IN, Ordering::Release);
        self.slots[1].store(FD_CONSOLE_OUT, Ordering::Release);
        self.slots[2].store(FD_CONSOLE_OUT, Ordering::Release);
    }

    pub fn kind(&self, fd: u64) -> FdKind {
        if fd > 2 {
            return FdKind::Closed;
        }
        FdKind::from_code(self.slots[fd as usize].load(Ordering::Acquire))
    }

    pub fn close(&self, fd: u64) -> bool {
        if fd > 2 {
            return false;
        }
        let slot = &self.slots[fd as usize];
        slot.compare_exchange(FD_CONSOLE_IN, FD_CLOSED, Ordering::AcqRel, Ordering::Acquire)
            .is_ok()
            || slot
                .compare_exchange(FD_CONSOLE_OUT, FD_CLOSED, Ordering::AcqRel, Ordering::Acquire)
                .is_ok()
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
}

impl Outcome {
    pub fn value(self) -> i64 {
        match self {
            Outcome::Return(value) => value,
            Outcome::Exit(_) => 0,
        }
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

/// Kernel services behind the Linux syscalls.
pub trait Services {
    /// Page-table check for a range that `UserBounds` already accepted.
    fn mapped_user_range(&mut self, address: u64, length: u64, writable: bool) -> bool;
    /// Copy a validated user buffer to the console output.
    fn console_write(&mut self, address: u64, length: u64) -> Result<u64, i64>;
    /// Copy console input into a validated writable user buffer. `EAGAIN` when
    /// no input is waiting (the kernel read does not block).
    fn console_read(&mut self, address: u64, length: u64) -> Result<u64, i64>;
    /// The descriptor table of the calling process.
    fn fd_kind(&mut self, fd: u64) -> FdKind;
    fn getpid(&mut self) -> u64;
    /// Set the process break. Returns the new break, or the old break when the
    /// request is out of range or memory is exhausted (Linux brk convention).
    fn brk(&mut self, requested: u64) -> u64;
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
            if services.fd_kind(fd) != FdKind::ConsoleIn {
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
            match services.console_read(address, count) {
                Ok(bytes) => Outcome::Return(bytes as i64),
                Err(errno) => error(errno),
            }
        }
        SYS_WRITE => {
            let fd = args[0];
            let address = args[1];
            let count = args[2];
            if services.fd_kind(fd) != FdKind::ConsoleOut {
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
            match services.console_write(address, count) {
                Ok(bytes) => Outcome::Return(bytes as i64),
                Err(errno) => error(errno),
            }
        }
        SYS_BRK => Outcome::Return(services.brk(args[0]) as i64),
        SYS_GETPID => Outcome::Return(services.getpid() as i64),
        SYS_EXIT | SYS_EXIT_GROUP => Outcome::Exit(args[0] as i32),
        SYS_ARCH_PRCTL => {
            // AngelOS keeps no per-process FS base, so FS cannot be set here.
            error(ENOSYS)
        }
        _ => error(ENOSYS),
    }
}
