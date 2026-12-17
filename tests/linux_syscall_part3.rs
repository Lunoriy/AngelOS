// Part 3 host checks: ELF OSABI/marker detection, loader rejection cases for
// static Linux images, and checked argument/errno mapping.

#![allow(dead_code)]

use linux_syscall::{
    Abi, FdKind, FdTable, Outcome, Services, Stat, TimeSpec, UserBounds, CLONE_FILES, CLONE_FS,
    CLONE_PARENT_SETTID, CLONE_SETTLS, CLONE_THREAD, CLONE_VM, EAGAIN, EBADF, EFAULT, EINVAL,
    ENOSYS, ESPIPE, FUTEX_PRIVATE_FLAG, FUTEX_WAIT, FUTEX_WAKE, MAP_PRIVATE, PROT_READ, SEEK_SET,
    SYS_CLOCK_GETTIME, SYS_CLONE, SYS_FSTAT, SYS_FUTEX, SYS_GETTID, SYS_LSEEK, SYS_MMAP,
    SYS_READ, SYS_SCHED_YIELD, SYS_TGKILL, SYS_WRITE,
};

mod memmap {
    pub const PAGE_SIZE: u64 = 4096;

    pub fn alloc_zeroed_frame() -> Option<u64> {
        None
    }

    pub fn free_frames(_frame: u64, _count: u64) {}
}

mod paging {
    pub const USER_BASE: u64 = 0x0000_0080_0000_0000;
    pub const USER_LIMIT: u64 = USER_BASE + (1 << 30);

    pub fn map_user_page(
        _root: u64,
        _page: u64,
        _frame: u64,
        _writable: bool,
        _executable: bool,
    ) -> bool {
        false
    }

    pub fn translate_in(_root: u64, _address: u64) -> Option<u64> {
        None
    }

    pub fn user_range_ok(
        _root: u64,
        _address: u64,
        _length: u64,
        _writable: bool,
        _executable: bool,
    ) -> bool {
        false
    }
}

#[path = "../kernel/src/linux_syscall.rs"]
mod linux_syscall;

#[path = "../kernel/src/elf.rs"]
mod elf;

const USER_BASE: u64 = 0x0000_0080_0000_0000;
const USER_LIMIT: u64 = USER_BASE + (1 << 30);

struct Fake {
    bounds: UserBounds,
    base: u64,
    memory: Vec<u8>,
    fds: FdTable,
    gettid_value: u64,
    clone_tid: u64,
    clone_calls: Vec<(u64, u64, u64, u64, u64)>,
    tgkill_calls: Vec<(u64, u64, u64)>,
    futex_waits: Vec<(u64, u64, u64)>,
    futex_wakes: Vec<(u64, u64)>,
    futex_wake_result: u64,
    yield_calls: usize,
}

impl Fake {
    fn new() -> Self {
        Self {
            bounds: UserBounds {
                base: USER_BASE,
                limit: USER_LIMIT,
            },
            base: USER_BASE + 64,
            memory: vec![0u8; 4096],
            fds: FdTable::console(),
            gettid_value: 7,
            clone_tid: 100,
            clone_calls: Vec::new(),
            tgkill_calls: Vec::new(),
            futex_waits: Vec::new(),
            futex_wakes: Vec::new(),
            futex_wake_result: 0,
            yield_calls: 0,
        }
    }

    fn write_memory(&mut self, offset: usize, bytes: &[u8]) {
        self.memory[offset..offset + bytes.len()].copy_from_slice(bytes);
    }

    fn address(&self) -> u64 {
        self.base
    }

    fn call(&mut self, number: u64, args: [u64; 6]) -> Outcome {
        linux_syscall::dispatch(number, args, self.bounds, self)
    }
}

impl Services for Fake {
    fn mapped_user_range(&mut self, address: u64, length: u64, _writable: bool) -> bool {
        let Some(end) = address.checked_add(length) else {
            return false;
        };
        address >= self.base && end <= self.base + self.memory.len() as u64
    }

    fn read_user_bytes(&mut self, address: u64, out: &mut [u8]) -> bool {
        let Some(start) = address.checked_sub(self.base) else {
            return false;
        };
        let Ok(start) = usize::try_from(start) else {
            return false;
        };
        let Some(end) = start.checked_add(out.len()) else {
            return false;
        };
        let Some(source) = self.memory.get(start..end) else {
            return false;
        };
        out.copy_from_slice(source);
        true
    }

    fn write_user_bytes(&mut self, address: u64, input: &[u8]) -> bool {
        let Some(start) = address.checked_sub(self.base) else {
            return false;
        };
        let Ok(start) = usize::try_from(start) else {
            return false;
        };
        let Some(end) = start.checked_add(input.len()) else {
            return false;
        };
        let Some(target) = self.memory.get_mut(start..end) else {
            return false;
        };
        target.copy_from_slice(input);
        true
    }

    fn console_write(&mut self, _address: u64, length: u64) -> Result<u64, i64> {
        Ok(length)
    }

    fn console_read(&mut self, _address: u64, _length: u64) -> Result<u64, i64> {
        Err(EAGAIN)
    }

    fn fd_kind(&mut self, fd: u64) -> FdKind {
        self.fds.kind(fd)
    }

    fn fd_flags(&mut self, fd: u64) -> u32 {
        self.fds.flags(fd)
    }

    fn fd_offset(&mut self, fd: u64) -> u64 {
        self.fds.offset(fd)
    }

    fn fd_set_offset(&mut self, fd: u64, offset: u64) -> bool {
        self.fds.set_offset(fd, offset)
    }

    fn open_file(&mut self, _path: &str, _flags: u32, _mode: u32) -> Result<u64, i64> {
        Err(ENOSYS)
    }

    fn close_fd(&mut self, _fd: u64) -> bool {
        false
    }

    fn file_read(
        &mut self,
        _fd: u64,
        _offset: u64,
        _address: u64,
        _count: u64,
    ) -> Result<u64, i64> {
        Err(EBADF)
    }

    fn file_write(
        &mut self,
        _fd: u64,
        _offset: u64,
        _address: u64,
        _count: u64,
    ) -> Result<u64, i64> {
        Err(EBADF)
    }

    fn file_size(&mut self, _fd: u64) -> Result<u64, i64> {
        Err(EBADF)
    }

    fn fstat(&mut self, _fd: u64) -> Result<Stat, i64> {
        Err(EBADF)
    }

    fn stat_at(&mut self, _dirfd: u64, _path: &str, _flags: u32) -> Result<Stat, i64> {
        Err(ENOSYS)
    }

    fn unlink_path(&mut self, _path: &str) -> Result<(), i64> {
        Err(ENOSYS)
    }

    fn mkdir_path(&mut self, _path: &str, _mode: u32) -> Result<(), i64> {
        Err(ENOSYS)
    }

    fn getdents64(&mut self, _fd: u64, _address: u64, _count: u64) -> Result<u64, i64> {
        Err(EINVAL)
    }

    fn mmap(&mut self, _length: u64, _prot: u64) -> Result<u64, i64> {
        Err(ENOSYS)
    }

    fn munmap(&mut self, _address: u64, _length: u64) -> Result<(), i64> {
        Err(EINVAL)
    }

    fn clock_gettime(&mut self, _clock: u8) -> Result<TimeSpec, i64> {
        Ok(TimeSpec::default())
    }

    fn nanosleep(&mut self, _seconds: u64, _nanoseconds: u64) -> Result<(), i64> {
        Ok(())
    }

    fn getpid(&mut self) -> u64 {
        7
    }

    fn brk(&mut self, requested: u64) -> u64 {
        requested
    }

    fn gettid(&mut self) -> u64 {
        self.gettid_value
    }

    fn clone_thread(
        &mut self,
        flags: u64,
        child_stack: u64,
        parent_tid: u64,
        child_tid: u64,
        tls: u64,
    ) -> Result<u64, i64> {
        self.clone_calls
            .push((flags, child_stack, parent_tid, child_tid, tls));
        Ok(self.clone_tid)
    }

    fn tgkill(&mut self, tgid: u64, tid: u64, signal: u64) -> Result<(), i64> {
        self.tgkill_calls.push((tgid, tid, signal));
        Ok(())
    }

    fn futex_wait(&mut self, address: u64, expected: u64, timeout: u64) -> Result<(), i64> {
        self.futex_waits.push((address, expected, timeout));
        Ok(())
    }

    fn futex_wake(&mut self, address: u64, count: u64) -> Result<u64, i64> {
        self.futex_wakes.push((address, count));
        Ok(self.futex_wake_result)
    }

    fn yield_thread(&mut self) -> Result<(), i64> {
        self.yield_calls += 1;
        Ok(())
    }
}

fn put_u16(bytes: &mut [u8], offset: usize, value: u16) {
    bytes[offset..offset + 2].copy_from_slice(&value.to_le_bytes());
}

fn put_u32(bytes: &mut [u8], offset: usize, value: u32) {
    bytes[offset..offset + 4].copy_from_slice(&value.to_le_bytes());
}

#[test]
fn elf_osabi_detection_and_none_marker_are_explicit() {
    let mut native = vec![0u8; 64];
    native[0..4].copy_from_slice(b"\x7fELF");
    native[4] = 2;
    native[5] = 1;
    native[7] = elf::ELFOSABI_NONE;

    let mut linux = native.clone();
    linux[7] = elf::ELF_OSABI_LINUX;

    let mut other = native.clone();
    other[7] = 1;

    assert_eq!(Abi::from_elf(&native), Abi::Native);
    assert_eq!(Abi::from_elf(&linux), Abi::Linux);
    assert_eq!(Abi::from_elf(&other), Abi::Native);
    assert_eq!(elf::abi_from_elf(&native, false), Abi::Native);
    assert_eq!(elf::abi_from_elf(&native, true), Abi::Linux);
    assert_eq!(elf::abi_from_elf(&linux, false), Abi::Linux);
    assert_eq!(elf::abi_from_elf(&linux, true), Abi::Linux);
    assert_eq!(
        elf::abi_from_elf(&other, true),
        Abi::Native,
        "the marker must not bless a foreign OSABI"
    );
    assert_eq!(elf::abi_from_elf(b"", true), Abi::Native);
    assert_eq!(elf::OSABI_NONE_LINUX_MARKER, "--osabi-none-linux");
}

#[test]
fn linux_probe_elf_is_static_osabi3_and_rejections_are_clean() {
    let probe = elf::LINUX_PROBE;
    assert_eq!(probe[7], elf::ELF_OSABI_LINUX);
    assert!(elf::validate(probe).is_ok());

    let mut osabi_none = probe.to_vec();
    osabi_none[7] = elf::ELFOSABI_NONE;
    assert!(elf::validate(&osabi_none).is_ok());
    assert_eq!(elf::abi_from_elf(&osabi_none, false), Abi::Native);
    assert_eq!(elf::abi_from_elf(&osabi_none, true), Abi::Linux);

    let mut bad_osabi = probe.to_vec();
    bad_osabi[7] = 1;
    assert_eq!(
        elf::validate(&bad_osabi),
        Err(elf::Error::UnsupportedOsabi)
    );

    let mut wrong_machine = probe.to_vec();
    put_u16(&mut wrong_machine, 18, 183);
    assert_eq!(elf::validate(&wrong_machine), Err(elf::Error::WrongMachine));

    let mut dynamic = probe.to_vec();
    put_u16(&mut dynamic, 16, 3);
    assert_eq!(elf::validate(&dynamic), Err(elf::Error::NotStatic));

    let phoff = u64::from_le_bytes(probe[32..40].try_into().unwrap()) as usize;
    let mut interpreter = probe.to_vec();
    put_u32(&mut interpreter, phoff, 3);
    assert_eq!(elf::validate(&interpreter), Err(elf::Error::Interpreter));

    let mut linker = probe.to_vec();
    put_u32(&mut linker, phoff, 2);
    assert_eq!(elf::validate(&linker), Err(elf::Error::Dynamic));

    assert_eq!(elf::validate(&probe[..20]), Err(elf::Error::TooShort));
    let mut bad_magic = probe.to_vec();
    bad_magic[0] = 0;
    assert_eq!(elf::validate(&bad_magic), Err(elf::Error::BadMagic));
    let mut not_64 = probe.to_vec();
    not_64[4] = 1;
    assert_eq!(elf::validate(&not_64), Err(elf::Error::Not64Bit));
    let mut big_endian = probe.to_vec();
    big_endian[5] = 2;
    assert_eq!(elf::validate(&big_endian), Err(elf::Error::NotLittleEndian));

    let mut writable_code = probe.to_vec();
    put_u32(&mut writable_code, phoff + 4, 7);
    assert_eq!(
        elf::validate(&writable_code),
        Err(elf::Error::WriteExecute)
    );
}

#[test]
fn checked_argument_and_errno_mapping_stays_negative() {
    assert_eq!(
        linux_syscall::error(EFAULT),
        Outcome::Return(-EFAULT),
        "positive errno constants map to negative Linux returns"
    );
    assert_eq!(linux_syscall::error(EINVAL).value(), -EINVAL);
    assert!(linux_syscall::is_error(-1));
    assert!(linux_syscall::is_error(-linux_syscall::MAX_ERRNO));
    assert!(!linux_syscall::is_error(0));
    assert!(!linux_syscall::is_error(-linux_syscall::MAX_ERRNO - 1));

    let mut fake = Fake::new();
    let address = fake.address();
    fake.write_memory(0, b"x");

    // rdi=fd, rsi=buffer, rdx=count: the wrong fd is rejected before the buffer.
    assert_eq!(
        fake.call(SYS_READ, [1, address, 1, 0, 0, 0]),
        Outcome::Return(-EBADF)
    );
    assert_eq!(
        fake.call(SYS_WRITE, [0, address, 1, 0, 0, 0]),
        Outcome::Return(-EBADF)
    );
    assert_eq!(
        fake.call(SYS_WRITE, [1, USER_BASE - 1, 1, 0, 0, 0]),
        Outcome::Return(-EFAULT)
    );
    assert_eq!(
        fake.call(SYS_READ, [0, USER_BASE - 1, 1, 0, 0, 0]),
        Outcome::Return(-EFAULT)
    );
    assert_eq!(
        fake.call(SYS_READ, [0, address, 1, 0, 0, 0]),
        Outcome::Return(-EAGAIN)
    );
    assert_eq!(
        fake.call(SYS_WRITE, [1, address, 1, 0, 0, 0]),
        Outcome::Return(1)
    );
    assert_eq!(
        fake.call(SYS_LSEEK, [1, 0, SEEK_SET as u64, 0, 0, 0]),
        Outcome::Return(-ESPIPE)
    );
    assert_eq!(
        fake.call(SYS_FSTAT, [9, address, 0, 0, 0, 0]),
        Outcome::Return(-EBADF)
    );
    assert_eq!(
        fake.call(SYS_CLOCK_GETTIME, [99, address, 0, 0, 0, 0]),
        Outcome::Return(-EINVAL)
    );
    assert_eq!(
        fake.call(
            SYS_MMAP,
            [0, 4096, PROT_READ as u64, MAP_PRIVATE as u64, 0, 0]
        ),
        Outcome::Return(-EINVAL)
    );
    assert_eq!(
        fake.call(9999, [0, 0, 0, 0, 0, 0]),
        Outcome::Return(-ENOSYS)
    );
}

#[test]
fn clone_flags_tid_and_errors_are_validated() {
    let mut fake = Fake::new();
    let stack = USER_BASE + 0x1000;
    let parent_tid = fake.address();
    let valid = CLONE_VM | CLONE_FS | CLONE_FILES | CLONE_THREAD | CLONE_PARENT_SETTID;
    fake.clone_tid = 100;
    assert_eq!(
        fake.call(SYS_CLONE, [valid, stack, parent_tid, 0, 0, 0]),
        Outcome::Return(100)
    );
    assert_eq!(fake.clone_calls.len(), 1);
    assert_eq!(fake.clone_calls[0].0, valid);
    assert_eq!(fake.clone_calls[0].1, stack);
    assert_eq!(fake.clone_calls[0].2, parent_tid);
    let written = u32::from_le_bytes(fake.memory[0..4].try_into().unwrap());
    assert_eq!(written, 100);

    let base = CLONE_VM | CLONE_FS | CLONE_FILES | CLONE_THREAD;
    let bad_flags = [
        CLONE_VM,
        CLONE_VM | CLONE_FS | CLONE_FILES,
        base | CLONE_SETTLS,
        base | (1 << 30),
        base | CLONE_PARENT_SETTID | 0x8000,
    ];
    for flags in bad_flags {
        let before = fake.clone_calls.len();
        assert_eq!(
            fake.call(SYS_CLONE, [flags, stack, parent_tid, 0, 0, 0]),
            Outcome::Return(-EINVAL),
            "flags {:#x}",
            flags
        );
        assert_eq!(fake.clone_calls.len(), before, "service must not run");
    }
    assert_eq!(
        fake.call(SYS_CLONE, [base, 0, 0, 0, 0, 0]),
        Outcome::Return(-EINVAL)
    );
    assert_eq!(
        fake.call(SYS_CLONE, [base, stack + 1, 0, 0, 0, 0]),
        Outcome::Return(-EINVAL)
    );
    let before = fake.clone_calls.len();
    assert_eq!(
        fake.call(SYS_CLONE, [base | CLONE_PARENT_SETTID, stack, 0, 0, 0, 0]),
        Outcome::Return(-EFAULT)
    );
    assert_eq!(fake.clone_calls.len(), before);
}

#[test]
fn gettid_tgkill_futex_and_sched_yield_dispatch() {
    let mut fake = Fake::new();
    fake.gettid_value = 1234;
    assert_eq!(
        fake.call(SYS_GETTID, [0, 0, 0, 0, 0, 0]),
        Outcome::Return(1234)
    );
    assert_eq!(
        fake.call(SYS_SCHED_YIELD, [0, 0, 0, 0, 0, 0]),
        Outcome::Return(0)
    );
    assert_eq!(fake.yield_calls, 1);

    assert_eq!(
        fake.call(SYS_TGKILL, [7, 1234, 9, 0, 0, 0]),
        Outcome::Return(0)
    );
    assert_eq!(fake.tgkill_calls, vec![(7, 1234, 9)]);
    assert_eq!(
        fake.call(SYS_TGKILL, [7, 1234, 65, 0, 0, 0]),
        Outcome::Return(-EINVAL)
    );
    assert_eq!(fake.tgkill_calls.len(), 1);

    let address = fake.address();
    fake.futex_wake_result = 2;
    assert_eq!(
        fake.call(SYS_FUTEX, [address, FUTEX_WAKE, 2, 0, 0, 0]),
        Outcome::Return(2)
    );
    assert_eq!(fake.futex_wakes, vec![(address, 2)]);
    assert_eq!(
        fake.call(
            SYS_FUTEX,
            [address, FUTEX_WAIT | FUTEX_PRIVATE_FLAG, 0, 0, 0, 0]
        ),
        Outcome::Return(0)
    );
    assert_eq!(fake.futex_waits, vec![(address, 0, 0)]);
    assert_eq!(
        fake.call(SYS_FUTEX, [address, 4096, 0, 0, 0, 0]),
        Outcome::Return(-ENOSYS)
    );
    assert_eq!(
        fake.call(SYS_FUTEX, [address + 1, FUTEX_WAKE, 1, 0, 0, 0]),
        Outcome::Return(-EINVAL)
    );
    assert_eq!(
        fake.call(SYS_FUTEX, [USER_LIMIT, FUTEX_WAIT, 0, 0, 0, 0]),
        Outcome::Return(-EFAULT)
    );
}

fn pie_fixture(interpreter_path: Option<&str>) -> Vec<u8> {
    let mut image = vec![0; 512];
    image[..7].copy_from_slice(b"\x7fELF\x02\x01\x01");
    image[16..18].copy_from_slice(&3u16.to_le_bytes());
    image[18..20].copy_from_slice(&62u16.to_le_bytes());
    image[24..32].copy_from_slice(&400u64.to_le_bytes());
    image[32..40].copy_from_slice(&64u64.to_le_bytes());
    image[52..54].copy_from_slice(&64u16.to_le_bytes());
    image[54..56].copy_from_slice(&56u16.to_le_bytes());
    image[56..58].copy_from_slice(&(2 + u16::from(interpreter_path.is_some())).to_le_bytes());
    image[64..68].copy_from_slice(&1u32.to_le_bytes()); // PT_LOAD
    image[68..72].copy_from_slice(&5u32.to_le_bytes()); // PF_R | PF_X
    image[96..104].copy_from_slice(&512u64.to_le_bytes()); // p_filesz
    image[104..112].copy_from_slice(&512u64.to_le_bytes()); // p_memsz
    image[112..120].copy_from_slice(&4096u64.to_le_bytes()); // p_align
    image[120..124].copy_from_slice(&2u32.to_le_bytes()); // PT_DYNAMIC
    if let Some(path) = interpreter_path {
        image[176..180].copy_from_slice(&3u32.to_le_bytes()); // PT_INTERP
        image[184..192].copy_from_slice(&256u64.to_le_bytes()); // p_offset
        image[208..216].copy_from_slice(&(path.len() as u64 + 1).to_le_bytes());
        image[256..256 + path.len()].copy_from_slice(path.as_bytes());
    }
    image
}

#[test]
fn explicit_pie_launch_validates_both_images_before_mapping() {
    let executable = pie_fixture(Some(elf::LINUX_INTERPRETER_PATH));
    let linker = pie_fixture(None);
    assert_eq!(elf::validate(&executable), Err(elf::Error::NotStatic));
    // This host test deliberately has no page allocator.
    assert_eq!(elf::load_linux_pie(0, &executable, &linker).err(), Some(elf::Error::OutOfMemory));
    assert_eq!(
        elf::load_linux_pie(0, &executable, &executable).err(),
        Some(elf::Error::Interpreter)
    );
    let unknown_loader = pie_fixture(Some("/lib/other-ld.so"));
    assert_eq!(elf::load_linux_pie(0, &unknown_loader, &linker).err(), Some(elf::Error::Interpreter));

    let mut out_of_range = executable;
    out_of_range[104..112].copy_from_slice(&(1u64 << 30).to_le_bytes());
    assert_eq!(elf::load_linux_pie(0, &out_of_range, &linker).err(), Some(elf::Error::BadAddress));
}
