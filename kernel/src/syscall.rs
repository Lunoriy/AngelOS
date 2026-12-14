//! ANGEL SYSCALL — the ring-3 ABI boundary.
//!
//! ABI (all values 64-bit):
//!   number in RAX, arguments in RDI, RSI, RDX, R10, R8, R9.
//!   return in RAX, negative values are errors.
//!
//! Descriptor and file syscalls (`open`, `read`, `write`, `close`, `lseek`,
//! `stat`, `fstat`) return the negated error number on failure: `EBADF` is -9,
//! `EMFILE` is -24, `EINVAL` is -22, `ENOENT` is -2. The older calls that do not
//! touch a file keep returning `-1` for a failure, as documented in
//! `docs/api/syscalls.md`.
//!
//! The CPU switches from the user stack to the current thread's kernel stack
//! before any Rust code runs. Every user pointer is checked against the current
//! process page table before it is dereferenced.
//!
//! SYSCALL clears IF via FMASK. Syscalls that wait use the timer interrupt to
//! schedule another thread and resume on the same kernel stack.

use core::sync::atomic::{AtomicU64, Ordering};

use crate::process::fd;
use crate::{arch, paging, process, sched, serial, vfs};

pub const SYS_WRITE: u64 = 0;
pub const SYS_READ: u64 = 1;
pub const SYS_EXIT: u64 = 2;
pub const SYS_GETPID: u64 = 3;
pub const SYS_YIELD: u64 = 4;
pub const SYS_SLEEP: u64 = 5;
pub const SYS_MMAP: u64 = 6;
pub const SYS_MUNMAP: u64 = 7;
pub const SYS_SPAWN: u64 = 8;
pub const SYS_WAIT: u64 = 9;
pub const SYS_CLOSE: u64 = 10;
pub const SYS_SPAWN_ARGS: u64 = 11;
pub const SYS_GETUID: u64 = 12;
pub const SYS_GETGID: u64 = 13;
pub const SYS_PROC_LIST: u64 = 14;
pub const SYS_OPEN: u64 = 15;
pub const SYS_LSEEK: u64 = 16;
pub const SYS_STAT: u64 = 17;
pub const SYS_FSTAT: u64 = 18;
pub const SYS_DUP2: u64 = 19;

const PROT_WRITE: u64 = 2;
const PROT_EXEC: u64 = 4;
const ERROR: u64 = u64::MAX;

const EFER_SCE: u64 = 1 << 0;
const MSR_EFER: u32 = 0xC000_0080;
const MSR_STAR: u32 = 0xC000_0081;
const MSR_LSTAR: u32 = 0xC000_0082;
const MSR_FMASK: u32 = 0xC000_0084;

static SYSCALL_COUNT: AtomicU64 = AtomicU64::new(0);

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

fn delay_ms(milliseconds: u64) {
    // Blocking sleep: the thread leaves the run queue until its TSC deadline.
    // Unlike a busy wait, this lets the interactive shell run while a service
    // supervisor or a long-lived service is sleeping.
    crate::sched::sleep_ms(milliseconds);
}

/// Negated error number, the return value of every descriptor syscall.
fn error(err: fd::Errno) -> u64 {
    err.error() as u64
}

/// Copy a `Stat` result into the user buffer. Returns the syscall value.
fn write_stat(root: u64, pointer: u64, info: &fd::Stat) -> u64 {
    let size = core::mem::size_of::<fd::Stat>();
    let Some(destination) = copy_user_bytes_mut(root, pointer, size as u64) else {
        return error(fd::Errno::Fault);
    };
    // SAFETY: `Stat` is `repr(C)` and `Copy`; the pointer stays inside the
    // kernel object for the duration of the copy.
    let source = unsafe { core::slice::from_raw_parts(info as *const fd::Stat as *const u8, size) };
    paging::user_access_begin();
    destination.copy_from_slice(source);
    paging::user_access_end();
    0
}

/// Read a NUL-terminated path from user space into a kernel buffer.
fn copy_user_path(root: u64, pointer: u64) -> Option<alloc::string::String> {
    let mut path = [0u8; vfs::PATH_MAX];
    paging::user_access_begin();
    let length = copy_user_string(root, pointer, &mut path);
    paging::user_access_end();
    let length = length?;
    let text = core::str::from_utf8(&path[..length]).ok()?;
    Some(alloc::string::String::from(text))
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

/// Rust syscall dispatcher. The assembly stub has already switched stacks and
/// saved the complete user register frame.
#[no_mangle]
pub extern "C" fn angel_syscall_dispatch(frame: *mut SyscallFrame) -> u64 {
    SYSCALL_COUNT.fetch_add(1, Ordering::Relaxed);
    if frame.is_null() {
        return ERROR;
    }
    // SAFETY: the assembly stub points RCX at its own live kernel-stack frame.
    let number = unsafe { (*frame).number };
    let rdi = unsafe { (*frame).rdi };
    let rsi = unsafe { (*frame).rsi };
    let rdx = unsafe { (*frame).rdx };
    let r10 = unsafe { (*frame).r10 };
    let r8 = unsafe { (*frame).r8 };
    let r9 = unsafe { (*frame).r9 };

    match number {
        SYS_WRITE => {
            let Some(root) = current_root() else {
                return error(fd::Errno::BadF);
            };
            let Some(index) = process::current_index() else {
                return error(fd::Errno::BadF);
            };
            let descriptor = rdi;
            let Ok(file) = fd::descriptor(index, descriptor) else {
                return error(fd::Errno::BadF);
            };
            let Some(bytes) = copy_user_bytes(root, rsi, rdx, false) else {
                return error(fd::Errno::Fault);
            };
            if !file.writable() {
                return error(fd::Errno::BadF);
            }
            // Both branches read the user buffer, so the AC flag has to stay
            // set until the copy into the console or the VFS is done.
            paging::user_access_begin();
            let result = if file.is_console() {
                Some(write_serial(bytes))
            } else {
                match fd::write(index, descriptor, bytes) {
                    Ok(count) => Some(count as u64),
                    Err(err) => {
                        paging::user_access_end();
                        return error(err);
                    }
                }
            };
            paging::user_access_end();
            result.unwrap_or(0)
        }
        SYS_READ => {
            let Some(root) = current_root() else {
                return error(fd::Errno::BadF);
            };
            let Some(index) = process::current_index() else {
                return error(fd::Errno::BadF);
            };
            let descriptor = rdi;
            let Ok(file) = fd::descriptor(index, descriptor) else {
                return error(fd::Errno::BadF);
            };
            let Some(buffer) = copy_user_bytes_mut(root, rsi, rdx) else {
                return error(fd::Errno::Fault);
            };
            if !file.readable() {
                return error(fd::Errno::BadF);
            }
            // The console fill and the VFS copy both write into the user
            // buffer, so they run with AC set.
            paging::user_access_begin();
            if file.is_console() {
                // The console never blocks yet: with no byte buffered the call
                // returns 0 and userland yields instead of spinning in ring 0.
                let mut count = 0usize;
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
                return count as u64;
            }
            let result = fd::read(index, descriptor, buffer);
            paging::user_access_end();
            match result {
                Ok(count) => count as u64,
                Err(err) => error(err),
            }
        }
        SYS_EXIT => {
            sched::exit_code(rdi as i32);
        }
        SYS_GETPID => process::current_pid() as u64,
        SYS_GETUID => process::current_credentials().0 as u64,
        SYS_GETGID => process::current_credentials().1 as u64,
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
        SYS_YIELD => {
            sched::yield_now();
            0
        }
        SYS_SLEEP => {
            delay_ms(rdi.min(60_000));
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
            let (uid, gid) = process::current_credentials();
            match crate::user::spawn_as(name, parent, crate::smp::current_index(), uid, gid, &[], &[]) {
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
            let (uid, gid) = process::current_credentials();
            match crate::user::spawn_as(
                name,
                parent,
                crate::smp::current_index(),
                uid,
                gid,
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
                return error(fd::Errno::BadF);
            };
            match fd::close(index, rdi) {
                Ok(()) => 0,
                Err(err) => error(err),
            }
        }
        SYS_OPEN => {
            let Some(root) = current_root() else {
                return error(fd::Errno::BadF);
            };
            let Some(index) = process::current_index() else {
                return error(fd::Errno::BadF);
            };
            let Some(path) = copy_user_path(root, rdi) else {
                return error(fd::Errno::Inval);
            };
            let flags = u32::try_from(rsi).unwrap_or(u32::MAX);
            match fd::open(index, &path, flags) {
                Ok(descriptor) => descriptor,
                Err(err) => error(err),
            }
        }
        SYS_LSEEK => {
            let Some(index) = process::current_index() else {
                return error(fd::Errno::BadF);
            };
            let Some(whence) = fd::Whence::from_raw(rdx) else {
                return error(fd::Errno::Inval);
            };
            match fd::seek(index, rdi, rsi as i64, whence) {
                Ok(offset) => offset,
                Err(err) => error(err),
            }
        }
        SYS_STAT => {
            let Some(root) = current_root() else {
                return error(fd::Errno::BadF);
            };
            let Some(index) = process::current_index() else {
                return error(fd::Errno::BadF);
            };
            let Some(path) = copy_user_path(root, rdi) else {
                return error(fd::Errno::Inval);
            };
            match fd::stat_path(index, &path) {
                Ok(info) => write_stat(root, rsi, &info),
                Err(err) => error(err),
            }
        }
        SYS_FSTAT => {
            let Some(root) = current_root() else {
                return error(fd::Errno::BadF);
            };
            let Some(index) = process::current_index() else {
                return error(fd::Errno::BadF);
            };
            match fd::fstat(index, rdi) {
                Ok(info) => write_stat(root, rsi, &info),
                Err(err) => error(err),
            }
        }
        SYS_DUP2 => {
            let Some(index) = process::current_index() else {
                return error(fd::Errno::BadF);
            };
            match fd::dup2(index, rdi, rsi) {
                Ok(target) => target,
                Err(err) => error(err),
            }
        }
        _ => ERROR,
    }
}
