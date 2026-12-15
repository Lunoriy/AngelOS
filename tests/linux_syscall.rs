//! Host tests for the Linux x86-64 syscall layer in
//! `kernel/src/linux_syscall.rs`.
//!
//! The kernel is `no_std` and bare metal, so `cargo test` cannot run its
//! modules. This file compiles the Linux syscall module into a host binary and
//! plugs a fake machine into its `Services` trait:
//!
//!   rustc --edition 2021 --test tests/linux_syscall.rs -o build/linux_syscall_test
//!   ./build/linux_syscall_test
//!
//! Covered here:
//!
//! - dispatch of read, write, brk, getpid, exit and exit_group, with the
//!   Linux x86-64 numbers and argument order;
//! - negative errno results: EBADF, EAGAIN, EFAULT, EINVAL and ENOSYS;
//! - pointer validation rejects kernel addresses, low addresses, overflowed
//!   ranges and unmapped user pages before any service sees the buffer;
//! - unsupported numbers and arch_prctl return -ENOSYS;
//! - the per-process fd table maps 0 to console input and 1/2 to console output;
//! - ABI selection keeps native processes on the native dispatcher.

#![allow(dead_code)]

use std::collections::VecDeque;

#[path = "../kernel/src/linux_syscall.rs"]
mod linux_syscall;

use linux_syscall::{
    Abi, FdKind, FdTable, Outcome, Services, UserBounds, EAGAIN, EBADF, EFAULT, EINVAL, ENOSYS,
    MAX_IO_BYTES, SYS_ARCH_PRCTL, SYS_BRK, SYS_EXIT, SYS_EXIT_GROUP, SYS_GETPID, SYS_READ,
    SYS_WRITE,
};

/// The user window constants from `kernel/src/paging.rs`; the kernel passes its
/// own `USER_BASE` and `USER_LIMIT` to the dispatcher.
const USER_BASE: u64 = 0x0000_0080_0000_0000;
const USER_LIMIT: u64 = USER_BASE + (1 << 30);

const HEAP_BASE: u64 = USER_BASE + 0x1100_0000;
const HEAP_LIMIT: u64 = USER_BASE + 0x1200_0000;

/// Fake kernel: one page of simulated user memory, console queues, an fd table
/// and a simple brk cursor. Every method records what the dispatcher asked for.
struct Fake {
    bounds: UserBounds,
    memory_base: u64,
    memory: Vec<u8>,
    console_out: Vec<u8>,
    console_in: VecDeque<u8>,
    fds: FdTable,
    pid: u64,
    brk: u64,
    mapped_calls: usize,
    writable_flags: Vec<bool>,
}

impl Fake {
    fn new() -> Self {
        Self {
            bounds: UserBounds {
                base: USER_BASE,
                limit: USER_LIMIT,
            },
            memory_base: USER_BASE,
            memory: vec![0u8; 4096],
            console_out: Vec::new(),
            console_in: VecDeque::new(),
            fds: FdTable::console(),
            pid: 7,
            brk: HEAP_BASE,
            mapped_calls: 0,
            writable_flags: Vec::new(),
        }
    }

    fn write_memory(&mut self, offset: usize, bytes: &[u8]) {
        self.memory[offset..offset + bytes.len()].copy_from_slice(bytes);
    }

    fn memory(&self, offset: usize, length: usize) -> &[u8] {
        &self.memory[offset..offset + length]
    }

    fn buffer_address(&self) -> u64 {
        self.memory_base + 64
    }

    fn call(&mut self, number: u64, args: [u64; 6]) -> Outcome {
        linux_syscall::dispatch(number, args, self.bounds, self)
    }
}

impl Services for Fake {
    fn mapped_user_range(&mut self, address: u64, length: u64, writable: bool) -> bool {
        self.mapped_calls += 1;
        self.writable_flags.push(writable);
        let Some(end) = address.checked_add(length) else {
            return false;
        };
        let memory_end = self.memory_base + self.memory.len() as u64;
        address >= self.memory_base && end <= memory_end
    }

    fn console_write(&mut self, address: u64, length: u64) -> Result<u64, i64> {
        let offset = address.checked_sub(self.memory_base).ok_or(EFAULT)? as usize;
        let end = offset.checked_add(length as usize).ok_or(EFAULT)?;
        let bytes = self.memory.get(offset..end).ok_or(EFAULT)?.to_vec();
        self.console_out.extend_from_slice(&bytes);
        Ok(bytes.len() as u64)
    }

    fn console_read(&mut self, address: u64, length: u64) -> Result<u64, i64> {
        let offset = address.checked_sub(self.memory_base).ok_or(EFAULT)? as usize;
        let end = offset.checked_add(length as usize).ok_or(EFAULT)?;
        if end > self.memory.len() {
            return Err(EFAULT);
        }
        if self.console_in.is_empty() {
            return Err(EAGAIN);
        }
        let mut count = 0usize;
        while count < length as usize {
            let Some(byte) = self.console_in.pop_front() else {
                break;
            };
            self.memory[offset + count] = byte;
            count += 1;
        }
        Ok(count as u64)
    }

    fn fd_kind(&mut self, fd: u64) -> FdKind {
        self.fds.kind(fd)
    }

    fn getpid(&mut self) -> u64 {
        self.pid
    }

    fn brk(&mut self, requested: u64) -> u64 {
        let old = self.brk;
        if requested == 0 || requested == old {
            return old;
        }
        if requested < HEAP_BASE || requested > HEAP_LIMIT {
            return old;
        }
        self.brk = requested;
        requested
    }
}

// ---------------------------------------------------------------------------
// Dispatch and argument conversion
// ---------------------------------------------------------------------------

/// write is Linux number 1 with (fd, buffer, count) in RDI, RSI, RDX. A newline
/// is passed through unchanged to the console sink; the kernel sink adds CR.
#[test]
fn write_maps_descriptor_buffer_and_count_in_linux_order() {
    let mut fake = Fake::new();
    fake.write_memory(64, b"hello linux\n");
    let address = fake.buffer_address();

    let result = fake.call(SYS_WRITE, [1, address, 12, 0, 0, 0]);
    assert_eq!(result, Outcome::Return(12));
    assert_eq!(fake.console_out, b"hello linux\n");

    // stderr (fd 2) writes to the same console output path.
    fake.write_memory(64, b"err");
    assert_eq!(
        fake.call(SYS_WRITE, [2, address, 3, 0, 0, 0]),
        Outcome::Return(3)
    );
    assert_eq!(fake.console_out, b"hello linux\nerr");
}

/// read is Linux number 0, not the native number 1, and writes into the
/// writable user buffer. An empty input queue reports -EAGAIN.
#[test]
fn read_uses_linux_number_zero_and_fills_the_user_buffer() {
    let mut fake = Fake::new();
    let address = fake.buffer_address();
    fake.console_in.extend(b"abc");

    let result = fake.call(SYS_READ, [0, address, 3, 0, 0, 0]);
    assert_eq!(result, Outcome::Return(3));
    assert_eq!(fake.memory(64, 3), b"abc");
    // The dispatcher asked for a writable range for read, not for write.
    assert_eq!(fake.writable_flags.last().copied(), Some(true));

    // The input queue is empty now: read reports EAGAIN instead of blocking.
    assert_eq!(
        fake.call(SYS_READ, [0, address, 8, 0, 0, 0]),
        Outcome::Return(-EAGAIN)
    );

    fake.write_memory(64, b"test");
    assert_eq!(
        fake.call(SYS_WRITE, [1, address, 4, 0, 0, 0]),
        Outcome::Return(4)
    );
    assert_eq!(fake.writable_flags.last().copied(), Some(false));
}

/// getpid is Linux number 39; the result is the process id from the kernel.
#[test]
fn getpid_returns_the_process_id() {
    let mut fake = Fake::new();
    fake.pid = 12;
    assert_eq!(
        fake.call(SYS_GETPID, [0; 6]),
        Outcome::Return(12)
    );
}

/// brk is Linux number 12. It returns the new break, returns the old break for
/// a request outside the heap window, and brk(0) reads the current break.
#[test]
fn brk_moves_and_reports_the_user_heap_break() {
    let mut fake = Fake::new();
    assert_eq!(fake.call(SYS_BRK, [0, 0, 0, 0, 0, 0]), Outcome::Return(HEAP_BASE as i64));

    let grown = HEAP_BASE + 0x3000;
    assert_eq!(
        fake.call(SYS_BRK, [grown, 0, 0, 0, 0, 0]),
        Outcome::Return(grown as i64)
    );
    assert_eq!(
        fake.call(SYS_BRK, [0, 0, 0, 0, 0, 0]),
        Outcome::Return(grown as i64)
    );

    // Out-of-range requests leave the break untouched (no errno for brk).
    assert_eq!(
        fake.call(SYS_BRK, [HEAP_BASE - 1, 0, 0, 0, 0, 0]),
        Outcome::Return(grown as i64)
    );
    assert_eq!(
        fake.call(SYS_BRK, [HEAP_LIMIT + 1, 0, 0, 0, 0, 0]),
        Outcome::Return(grown as i64)
    );

    let shrunk = HEAP_BASE + 0x1000;
    assert_eq!(
        fake.call(SYS_BRK, [shrunk, 0, 0, 0, 0, 0]),
        Outcome::Return(shrunk as i64)
    );
}

/// exit (60) and exit_group (231) both terminate the process with the status
/// passed in RDI. They do not return a value through RAX.
#[test]
fn exit_and_exit_group_report_the_process_status() {
    let mut fake = Fake::new();
    assert_eq!(
        fake.call(SYS_EXIT, [42, 0, 0, 0, 0, 0]),
        Outcome::Exit(42)
    );
    assert_eq!(
        fake.call(SYS_EXIT_GROUP, [7, 0, 0, 0, 0, 0]),
        Outcome::Exit(7)
    );
    assert!(fake.console_out.is_empty());
}

// ---------------------------------------------------------------------------
// Errno conversion
// ---------------------------------------------------------------------------

/// Failures are negative errno values in -1..-4095, never `u64::MAX`.
#[test]
fn failures_are_negative_errno_values_in_the_linux_error_window() {
    let mut fake = Fake::new();
    let address = fake.buffer_address();

    let bad_fd = fake.call(SYS_WRITE, [9, address, 1, 0, 0, 0]);
    assert_eq!(bad_fd, Outcome::Return(-EBADF));
    assert!(linux_syscall::is_error(bad_fd.value()));
    assert_eq!(bad_fd.value(), -9);

    let read_stdout = fake.call(SYS_READ, [1, address, 1, 0, 0, 0]);
    assert_eq!(read_stdout, Outcome::Return(-EBADF));

    let write_stdin = fake.call(SYS_WRITE, [0, address, 1, 0, 0, 0]);
    assert_eq!(write_stdin, Outcome::Return(-EBADF));

    // A closed descriptor is EBADF too.
    assert!(fake.fds.close(1));
    assert_eq!(
        fake.call(SYS_WRITE, [1, address, 1, 0, 0, 0]),
        Outcome::Return(-EBADF)
    );

    // Buffer counts over the cap are refused without touching the buffer.
    let huge = fake.call(SYS_WRITE, [2, address, MAX_IO_BYTES + 1, 0, 0, 0]);
    assert_eq!(huge, Outcome::Return(-EINVAL));

    assert!(linux_syscall::is_error(-EFAULT));
    assert!(linux_syscall::is_error(-1));
    assert!(linux_syscall::is_error(-4095));
    assert!(!linux_syscall::is_error(0));
    assert!(!linux_syscall::is_error(-4096));
    assert!(!linux_syscall::is_error(1));
}

/// A zero-length read or write succeeds without a buffer check, as on Linux.
#[test]
fn zero_length_io_returns_zero_without_touching_the_buffer() {
    let mut fake = Fake::new();
    assert_eq!(
        fake.call(SYS_WRITE, [1, 0, 0, 0, 0, 0]),
        Outcome::Return(0)
    );
    assert_eq!(
        fake.call(SYS_READ, [0, 0xFFFF_8000_0000_0000, 0, 0, 0, 0]),
        Outcome::Return(0)
    );
    assert_eq!(fake.mapped_calls, 0);
    assert!(fake.console_out.is_empty());
}

// ---------------------------------------------------------------------------
// Pointer validation
// ---------------------------------------------------------------------------

/// Every user pointer is checked against the user window before any
/// dereference. Kernel addresses, low addresses, overflowed ranges and
/// unmapped user pages fail with -EFAULT and never reach the console.
#[test]
fn pointer_validation_rejects_kernel_low_overflowed_and_unmapped_ranges() {
    let mut fake = Fake::new();
    let kernel_high = 0xFFFF_8000_0000_0000u64;
    let bad_addresses = [
        kernel_high,
        0xFFFF_FFFF_8000_0000u64,
        0,
        0x1000,
        USER_BASE - 1,
        USER_LIMIT,
        u64::MAX - 3,
        // Inside the window but outside the mapped page in the fake machine.
        USER_BASE + 0x2000,
    ];

    for address in bad_addresses {
        let before = fake.console_out.len();
        let write = fake.call(SYS_WRITE, [1, address, 8, 0, 0, 0]);
        assert_eq!(
            write,
            Outcome::Return(-EFAULT),
            "write from {:#x} must fail with EFAULT",
            address
        );
        let read = fake.call(SYS_READ, [0, address, 8, 0, 0, 0]);
        assert_eq!(
            read,
            Outcome::Return(-EFAULT),
            "read into {:#x} must fail with EFAULT",
            address
        );
        assert_eq!(fake.console_out.len(), before, "no bytes reached the console");
    }

    // The same fake services were not asked to validate kernel, low or
    // overflowed addresses: the window check rejects them first. Only the
    // unmapped in-window address reached the page check, once for write and
    // once for read.
    assert_eq!(fake.mapped_calls, 2, "only the unmapped in-window address reached the page check");
}

/// A valid buffer that reaches the edge of the user window is accepted when
/// the page check accepts it; a range that crosses the limit is refused.
#[test]
fn pointer_range_must_fit_inside_the_user_window() {
    let bounds = linux_syscall::UserBounds {
        base: USER_BASE,
        limit: USER_LIMIT,
    };
    assert!(bounds.covers(USER_BASE, 16));
    assert!(bounds.covers(USER_LIMIT - 16, 16));
    assert!(!bounds.covers(USER_LIMIT - 16, 17));
    assert!(!bounds.covers(USER_BASE - 1, 1));
    assert!(!bounds.covers(0xFFFF_8000_0000_0000, 1));
    assert!(!bounds.covers(u64::MAX, 2));
    assert!(!bounds.covers(USER_LIMIT, 1));
    assert!(bounds.covers(u64::MAX, 0));
}

// ---------------------------------------------------------------------------
// Unsupported calls
// ---------------------------------------------------------------------------

/// Everything not implemented yet returns -ENOSYS, including arch_prctl: the
/// kernel has no per-process FS base storage, so setting FS is not supported.
#[test]
fn unsupported_syscalls_and_arch_prctl_return_enosys() {
    let mut fake = Fake::new();
    let address = fake.buffer_address();
    let unsupported = [
        2,   // open
        3,   // close
        9,   // mmap
        16,  // ioctl
        21,  // access
        59,  // execve
        63,  // uname
        102, // getuid
        202, // futex
        318, // getrandom
        SYS_ARCH_PRCTL,
        0x1002, // ARCH_SET_FS passed as a call number would still be unknown
        0x7FFF_FFFF,
    ];
    for number in unsupported {
        let result = fake.call(number, [address, 4096, 0, 0, 0, 0]);
        assert_eq!(result, Outcome::Return(-ENOSYS), "number {}", number);
        assert_eq!(result.value(), -38);
        assert!(linux_syscall::is_error(result.value()));
    }
}

/// arch_prctl returns -ENOSYS for both known op codes because AngelOS has no
/// place to store an FS base yet.
#[test]
fn arch_prctl_is_recognised_but_not_supported() {
    let mut fake = Fake::new();
    for op in [0x1001u64, 0x1002u64, 0x1003u64] {
        assert_eq!(
            fake.call(SYS_ARCH_PRCTL, [op, USER_BASE, 0, 0, 0, 0]),
            Outcome::Return(-ENOSYS)
        );
    }
}

// ---------------------------------------------------------------------------
// Per-process ABI and descriptor table
// ---------------------------------------------------------------------------

/// The fd table maps 0 to console input, 1 and 2 to console output, and
/// rejects descriptors above 2.
#[test]
fn fd_table_maps_the_three_standard_descriptors_to_the_console() {
    let fds = FdTable::console();
    assert_eq!(fds.kind(0), FdKind::ConsoleIn);
    assert_eq!(fds.kind(1), FdKind::ConsoleOut);
    assert_eq!(fds.kind(2), FdKind::ConsoleOut);
    assert_eq!(fds.kind(3), FdKind::Closed);
    assert_eq!(fds.kind(u64::MAX), FdKind::Closed);

    assert!(fds.close(2));
    assert_eq!(fds.kind(2), FdKind::Closed);
    assert!(!fds.close(2), "closing twice is refused");
    assert_eq!(fds.kind(1), FdKind::ConsoleOut, "other descriptors are untouched");

    fds.reset_console();
    assert_eq!(fds.kind(2), FdKind::ConsoleOut);
}

/// Native is the default ABI: native ELF images (OSABI 0) stay on the existing
/// native dispatcher, and only an ELF with OSABI 3 selects the Linux table.
#[test]
fn native_processes_keep_the_native_dispatcher() {
    let mut native_elf = vec![0u8; 64];
    native_elf[0..4].copy_from_slice(b"\x7fELF");
    native_elf[4] = 2;
    native_elf[5] = 1;
    native_elf[7] = 0; // System V, the OSABI of every native AngelOS image

    let mut linux_elf = native_elf.clone();
    linux_elf[7] = 3; // ELFOSABI_LINUX

    assert_eq!(Abi::from_elf(&native_elf), Abi::Native);
    assert_eq!(Abi::from_elf(&linux_elf), Abi::Linux);
    assert_eq!(Abi::from_elf(b""), Abi::Native);
    assert_eq!(Abi::from_elf(b"not an elf"), Abi::Native);
    assert!(!Abi::from_elf(&native_elf).is_linux());
    assert!(Abi::from_elf(&linux_elf).is_linux());

    // Routing keeps the native closure in charge for a native process and
    // never runs the Linux closure there.
    let (result, ran) = linux_syscall::route(
        Abi::from_elf(&native_elf),
        || (0xFFFF_FFFF_FFFF_FFFFu64, "native"),
        || (60u64, "linux"),
    );
    assert_eq!(ran, "native");
    assert_eq!(result, 0xFFFF_FFFF_FFFF_FFFF, "native error value is unchanged");

    let (result, ran) = linux_syscall::route(
        Abi::from_elf(&linux_elf),
        || (0xFFFF_FFFF_FFFF_FFFFu64, "native"),
        || ((-9i64) as u64, "linux"),
    );
    assert_eq!(ran, "linux");
    assert_eq!(result as i64, -9);
}

/// Linux number 0 means read, while native number 0 means write: the two
/// tables must not share a dispatch arm. The Linux dispatcher turns number 0
/// with fd 1 into EBADF (read only accepts stdin), never into a console write.
#[test]
fn linux_number_zero_does_not_run_the_native_write_call() {
    let mut fake = Fake::new();
    let address = fake.buffer_address();
    fake.write_memory(64, b"native");
    let result = fake.call(SYS_READ, [1, address, 6, 0, 0, 0]);
    assert_eq!(result, Outcome::Return(-EBADF));
    assert!(fake.console_out.is_empty(), "no byte was written by number 0");
}

/// The six argument slots are in Linux register order rdi, rsi, rdx, r10, r8,
/// r9. The current calls only read the first three, so a wrong value in a later
/// register must not change the result.
#[test]
fn unused_argument_registers_do_not_change_the_result() {
    let mut fake = Fake::new();
    let address = fake.buffer_address();
    fake.write_memory(64, b"ok");
    assert_eq!(
        fake.call(SYS_WRITE, [1, address, 2, 0xDEAD, 0xBEEF, 0xCAFE]),
        Outcome::Return(2)
    );
    assert_eq!(fake.console_out, b"ok");
}
