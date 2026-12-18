//! Host tests for `kernel/src/linux_mmap.rs`: lazy file page-in, private
//! copy-on-write, shared writeback, mprotect and munmap range reuse.
//!
//!   rustc --edition 2021 --test tests/linux_mmap.rs -o build/linux_mmap_test
//!   ./build/linux_mmap_test

#![allow(dead_code)]

extern crate alloc;

use alloc::string::String;
use alloc::vec;
use alloc::vec::Vec;

#[path = "../kernel/src/linux_syscall.rs"]
mod linux_syscall;

#[path = "../kernel/src/linux_mmap.rs"]
mod linux_mmap;

use linux_mmap::{FileBacking, MmapTable, Memory, PAGE_SIZE};
use linux_syscall::{
    FdKind, FdTable, Outcome, Services, Stat, TimeSpec, UserBounds, EACCES, EBADF, EINVAL, EIO,
    ENOMEM, ENOSYS, MAP_ANONYMOUS, MAP_PRIVATE, MAP_SHARED, O_RDONLY, O_WRONLY, PROT_EXEC,
    PROT_READ, PROT_WRITE, SYS_MMAP, SYS_MPROTECT, SYS_MSYNC, SYS_MUNMAP,
};

#[derive(Clone)]
struct FakePage {
    va: u64,
    frame: u64,
    writable: bool,
    executable: bool,
}

struct FakeFile {
    path: String,
    data: Vec<u8>,
}

struct FakeMemory {
    next_frame: u64,
    frames: Vec<(u64, Vec<u8>)>,
    pages: Vec<FakePage>,
    files: Vec<FakeFile>,
    allocs: usize,
    frees: usize,
    fills: usize,
    flushes: usize,
}

impl FakeMemory {
    fn new() -> Self {
        Self {
            next_frame: 0x1000,
            frames: Vec::new(),
            pages: Vec::new(),
            files: Vec::new(),
            allocs: 0,
            frees: 0,
            fills: 0,
            flushes: 0,
        }
    }

    fn add_file(&mut self, path: &str, data: &[u8]) {
        self.files.push(FakeFile {
            path: String::from(path),
            data: data.to_vec(),
        });
    }

    fn file_data(&self, path: &str) -> &[u8] {
        &self
            .files
            .iter()
            .find(|file| file.path == path)
            .expect("fake file exists")
            .data
    }

    fn page(&self, va: u64) -> Option<&FakePage> {
        self.pages.iter().find(|page| page.va == va)
    }

    fn write_user(&mut self, va: u64, bytes: &[u8]) {
        let page_va = va & !(PAGE_SIZE - 1);
        let frame = self
            .pages
            .iter()
            .find(|page| page.va == page_va)
            .expect("page is mapped")
            .frame;
        let offset = (va - page_va) as usize;
        let frame = self
            .frames
            .iter_mut()
            .find(|(id, _)| *id == frame)
            .expect("frame exists");
        frame.1[offset..offset + bytes.len()].copy_from_slice(bytes);
    }

    fn read_user(&self, va: u64, length: usize) -> Vec<u8> {
        let page_va = va & !(PAGE_SIZE - 1);
        let frame_id = self
            .pages
            .iter()
            .find(|page| page.va == page_va)
            .expect("page is mapped")
            .frame;
        let frame = self
            .frames
            .iter()
            .find(|(id, _)| *id == frame_id)
            .expect("frame exists");
        let offset = (va - page_va) as usize;
        frame.1[offset..offset + length].to_vec()
    }
}

impl Memory for FakeMemory {
    fn alloc_zeroed_frame(&mut self) -> Option<u64> {
        let frame = self.next_frame;
        self.next_frame += PAGE_SIZE;
        self.frames.push((frame, vec![0u8; PAGE_SIZE as usize]));
        self.allocs += 1;
        Some(frame)
    }

    fn free_frame(&mut self, frame: u64) {
        let index = self
            .frames
            .iter()
            .position(|(id, _)| *id == frame)
            .expect("frame was allocated");
        self.frames.remove(index);
        self.frees += 1;
    }

    fn translate(&mut self, page: u64) -> Option<u64> {
        self.pages
            .iter()
            .find(|entry| entry.va == page)
            .map(|entry| entry.frame)
    }

    fn map_page(&mut self, va: u64, frame: u64, writable: bool, executable: bool) -> bool {
        if writable && executable {
            return false;
        }
        if let Some(entry) = self.pages.iter_mut().find(|entry| entry.va == va) {
            entry.frame = frame;
            entry.writable = writable;
            entry.executable = executable;
        } else {
            self.pages.push(FakePage {
                va,
                frame,
                writable,
                executable,
            });
        }
        true
    }

    fn unmap_page(&mut self, va: u64) -> bool {
        let Some(index) = self.pages.iter().position(|entry| entry.va == va) else {
            return false;
        };
        self.pages.remove(index);
        true
    }

    fn protect_page(&mut self, va: u64, writable: bool, executable: bool) -> bool {
        if writable && executable {
            return false;
        }
        let Some(entry) = self.pages.iter_mut().find(|entry| entry.va == va) else {
            return false;
        };
        entry.writable = writable;
        entry.executable = executable;
        true
    }

    fn fill_frame(&mut self, file: &FileBacking, offset: u64, frame: u64) -> Result<(), i64> {
        self.fills += 1;
        let Some(file) = self.files.iter().find(|entry| entry.path == file.path) else {
            return Err(EIO);
        };
        let mut page = vec![0u8; PAGE_SIZE as usize];
        let offset = offset as usize;
        if offset < file.data.len() {
            let amount = (file.data.len() - offset).min(PAGE_SIZE as usize);
            page[..amount].copy_from_slice(&file.data[offset..offset + amount]);
        }
        let Some(target) = self.frames.iter_mut().find(|(id, _)| *id == frame) else {
            return Err(EIO);
        };
        target.1 = page;
        Ok(())
    }

    fn copy_frame(&mut self, from: u64, to: u64) {
        let source = self
            .frames
            .iter()
            .find(|(id, _)| *id == from)
            .expect("source frame exists")
            .1
            .clone();
        let target = self
            .frames
            .iter_mut()
            .find(|(id, _)| *id == to)
            .expect("target frame exists");
        target.1.copy_from_slice(&source);
    }

    fn flush_frame(
        &mut self,
        file: &FileBacking,
        offset: u64,
        frame: u64,
        length: usize,
    ) -> Result<(), i64> {
        self.flushes += 1;
        let source = self
            .frames
            .iter()
            .find(|(id, _)| *id == frame)
            .expect("frame exists")
            .1
            .clone();
        let Some(target) = self.files.iter_mut().find(|entry| entry.path == file.path) else {
            return Err(EIO);
        };
        let offset = offset as usize;
        if target.data.len() < offset + length {
            target.data.resize(offset + length, 0);
        }
        target.data[offset..offset + length].copy_from_slice(&source[..length]);
        Ok(())
    }
}

fn backing(
    path: &str,
    size: u64,
    shared: bool,
    readable: bool,
    writable: bool,
    offset: u64,
) -> FileBacking {
    FileBacking {
        path: String::from(path),
        size,
        offset,
        shared,
        readable_fd: readable,
        writable_fd: writable,
        uid: 0,
        gid: 0,
    }
}

#[test]
fn lazy_private_file_mapping_copies_on_write_and_unmaps() {
    let mut memory = FakeMemory::new();
    let data: Vec<u8> = (0..5000u32).map(|index| (index % 251) as u8).collect();
    memory.add_file("/lib.so", &data);
    let mut table = MmapTable::new();
    let start = 0x1000_0000u64;
    let end = start + 2 * PAGE_SIZE;
    table
        .add_file(
            start,
            end,
            PROT_READ | PROT_WRITE,
            backing("/lib.so", data.len() as u64, false, true, false, 0),
        )
        .unwrap();

    assert_eq!(memory.allocs, 0, "mmap must not copy the file up front");
    assert!(memory.pages.is_empty());

    // Reading the second page faults in only that page.
    assert!(table.fault(&mut memory, start + PAGE_SIZE + 17, false, false));
    assert_eq!(memory.fills, 1);
    assert_eq!(memory.allocs, 1);
    assert_eq!(memory.pages.len(), 1);
    assert_eq!(memory.page(start + PAGE_SIZE).unwrap().va, start + PAGE_SIZE);
    assert!(!memory.page(start + PAGE_SIZE).unwrap().writable);
    let second = memory.read_user(start + PAGE_SIZE, PAGE_SIZE as usize);
    assert_eq!(&second[..904], &data[PAGE_SIZE as usize..]);
    assert!(second[904..].iter().all(|byte| *byte == 0));

    assert!(table.fault(&mut memory, start, false, false));
    assert_eq!(memory.fills, 2);
    assert_eq!(memory.pages.len(), 2);

    // A write fault on the read-only private page makes a private copy.
    let old_frame = memory.translate(start + PAGE_SIZE).unwrap();
    assert!(table.fault(&mut memory, start + PAGE_SIZE + 17, true, false));
    let new_frame = memory.translate(start + PAGE_SIZE).unwrap();
    assert_ne!(old_frame, new_frame);
    assert_eq!(memory.allocs, 3);
    assert_eq!(memory.frees, 1);
    assert!(memory.page(start + PAGE_SIZE).unwrap().writable);
    assert_eq!(
        memory.read_user(start + PAGE_SIZE, PAGE_SIZE as usize),
        second,
        "copy-on-write keeps the page contents"
    );
    memory.write_user(start + PAGE_SIZE + 17, &[b'Z']);
    assert_eq!(memory.read_user(start + PAGE_SIZE + 17, 1), b"Z");
    assert_eq!(memory.file_data("/lib.so"), data.as_slice());
    assert_eq!(memory.flushes, 0, "private writes never flush to the file");

    // munmap drops every page and frame, and returns the address range.
    assert_eq!(table.munmap(&mut memory, start, end), Ok(()));
    assert!(table.maps().is_empty());
    assert!(memory.pages.is_empty());
    assert!(memory.frames.is_empty());
    assert_eq!(memory.allocs, 3);
    assert_eq!(memory.frees, 3);
    assert_eq!(table.free_ranges(), &[(start, end)]);
    assert_eq!(table.take_free_range(PAGE_SIZE), Some((start, start + PAGE_SIZE)));
    assert_eq!(
        table.take_free_range(PAGE_SIZE),
        Some((start + PAGE_SIZE, end))
    );
    assert_eq!(table.take_free_range(PAGE_SIZE), None);
}

#[test]
fn shared_file_mapping_writes_back_on_munmap() {
    let mut memory = FakeMemory::new();
    let data = b"shared-file-data".to_vec();
    memory.add_file("/data", &data);
    let mut table = MmapTable::new();
    let start = 0x2000_0000u64;
    table
        .add_file(
            start,
            start + PAGE_SIZE,
            PROT_READ | PROT_WRITE,
            backing("/data", data.len() as u64, true, true, true, 0),
        )
        .unwrap();

    assert!(table.fault(&mut memory, start + 2, true, false));
    assert_eq!(memory.allocs, 1);
    assert_eq!(memory.fills, 1);
    assert!(memory.page(start).unwrap().writable);
    memory.write_user(start + 2, &[b'X']);
    assert_eq!(
        memory.file_data("/data"),
        data.as_slice(),
        "writeback happens on munmap, not on the store"
    );
    assert_eq!(memory.flushes, 0);

    assert_eq!(table.munmap(&mut memory, start, start + PAGE_SIZE), Ok(()));
    assert_eq!(memory.flushes, 1);
    let mut expected = data.clone();
    expected[2] = b'X';
    assert_eq!(memory.file_data("/data"), expected.as_slice());
    assert_eq!(memory.file_data("/data").len(), data.len());
    assert!(memory.pages.is_empty());
    assert!(memory.frames.is_empty());
}

#[test]
fn file_offset_and_pages_past_eof_are_handled() {
    let mut memory = FakeMemory::new();
    let data: Vec<u8> = (0..(PAGE_SIZE as usize + 32))
        .map(|index| (index % 251) as u8)
        .collect();
    memory.add_file("/offset", &data);
    let mut table = MmapTable::new();
    let start = 0x3000_0000u64;
    table
        .add_file(
            start,
            start + 2 * PAGE_SIZE,
            PROT_READ,
            backing("/offset", data.len() as u64, false, true, false, PAGE_SIZE),
        )
        .unwrap();

    assert!(table.fault(&mut memory, start, false, false));
    assert_eq!(
        memory.read_user(start, 32),
        data[PAGE_SIZE as usize..],
        "backing starts at the mmap offset"
    );
    assert!(table.fault(&mut memory, start + PAGE_SIZE, false, false));
    assert!(memory
        .read_user(start + PAGE_SIZE, PAGE_SIZE as usize)
        .iter()
        .all(|byte| *byte == 0));
    assert_eq!(memory.file_data("/offset"), data.as_slice());
}

#[test]
fn mprotect_updates_anonymous_and_file_mappings() {
    let mut memory = FakeMemory::new();
    let mut table = MmapTable::new();
    let anon = 0x4000_0000u64;
    let frame = memory.alloc_zeroed_frame().unwrap();
    assert!(memory.map_page(anon, frame, true, false));
    table
        .add_anon(anon, anon + 2 * PAGE_SIZE, PROT_READ | PROT_WRITE)
        .unwrap();

    assert_eq!(
        table.mprotect(&mut memory, anon + 1, PAGE_SIZE, PROT_READ),
        Err(EINVAL)
    );
    assert_eq!(
        table.mprotect(&mut memory, anon, PAGE_SIZE, 8),
        Err(EINVAL)
    );
    assert_eq!(
        table.mprotect(&mut memory, anon, PAGE_SIZE, PROT_WRITE | PROT_EXEC),
        Err(EINVAL)
    );
    assert_eq!(
        table.mprotect(&mut memory, anon, 0, PROT_READ),
        Ok(())
    );

    // Partial mprotect splits the mapping at the page boundary.
    assert_eq!(
        table.mprotect(&mut memory, anon + PAGE_SIZE, PAGE_SIZE, PROT_READ),
        Ok(())
    );
    assert_eq!(table.maps().len(), 2);
    assert_eq!(table.maps()[0].prot, PROT_READ | PROT_WRITE);
    assert_eq!(table.maps()[1].prot, PROT_READ);

    assert_eq!(
        table.mprotect(&mut memory, anon, PAGE_SIZE, PROT_READ),
        Ok(())
    );
    assert!(!memory.page(anon).unwrap().writable);
    assert_eq!(
        table.fault(&mut memory, anon, true, false),
        false,
        "a write to an mprotected read-only page is refused, not retried"
    );
    assert!(!memory.page(anon).unwrap().writable);

    let before = table.maps().to_vec();
    assert_eq!(
        table.mprotect(&mut memory, anon + 2 * PAGE_SIZE, PAGE_SIZE, PROT_READ),
        Err(ENOMEM)
    );
    assert_eq!(table.maps(), before.as_slice());

    let data = vec![0xABu8; PAGE_SIZE as usize];
    memory.add_file("/code", &data);
    let file_start = 0x5000_0000u64;
    table
        .add_file(
            file_start,
            file_start + PAGE_SIZE,
            PROT_READ | PROT_WRITE,
            backing("/code", data.len() as u64, false, true, false, 0),
        )
        .unwrap();
    assert!(table.fault(&mut memory, file_start, false, false));
    assert_eq!(
        table.mprotect(
            &mut memory,
            file_start,
            PAGE_SIZE,
            PROT_READ | PROT_EXEC
        ),
        Ok(())
    );
    let page = memory.page(file_start).unwrap();
    assert!(!page.writable && page.executable);
    assert_eq!(
        table.mprotect(
            &mut memory,
            file_start,
            PAGE_SIZE,
            PROT_READ | PROT_WRITE
        ),
        Ok(())
    );
    let page = memory.page(file_start).unwrap();
    assert!(page.writable && !page.executable);

    // A shared mapping on a read-only descriptor refuses PROT_WRITE.
    let shared_start = 0x6000_0000u64;
    table
        .add_file(
            shared_start,
            shared_start + PAGE_SIZE,
            PROT_READ,
            backing("/code", data.len() as u64, true, true, false, 0),
        )
        .unwrap();
    assert!(table.fault(&mut memory, shared_start, false, false));
    assert_eq!(
        table.mprotect(
            &mut memory,
            shared_start,
            PAGE_SIZE,
            PROT_READ | PROT_WRITE
        ),
        Err(EACCES)
    );
    assert_eq!(table.mapping_at(shared_start).unwrap().prot, PROT_READ);
    assert!(!memory.page(shared_start).unwrap().writable);
    assert_eq!(memory.file_data("/code"), data.as_slice());
    assert_eq!(
        table.mprotect(&mut memory, shared_start, PAGE_SIZE, PROT_READ),
        Ok(())
    );

    // A write-only shared mapping cannot be granted PROT_READ.
    let write_only = 0x7000_0000u64;
    table
        .add_file(
            write_only,
            write_only + PAGE_SIZE,
            PROT_WRITE,
            backing("/code", data.len() as u64, true, false, true, 0),
        )
        .unwrap();
    assert_eq!(
        table.mprotect(
            &mut memory,
            write_only,
            PAGE_SIZE,
            PROT_READ | PROT_WRITE
        ),
        Err(EACCES)
    );
}

#[test]
fn partial_munmap_splits_file_mapping_and_reuses_range() {
    let mut memory = FakeMemory::new();
    let data = vec![0x11u8; 2 * PAGE_SIZE as usize];
    memory.add_file("/part", &data);
    let mut table = MmapTable::new();
    let start = 0x8000_0000u64;
    let end = start + 2 * PAGE_SIZE;
    table
        .add_file(
            start,
            end,
            PROT_READ,
            backing("/part", data.len() as u64, false, true, false, 0),
        )
        .unwrap();
    assert!(table.fault(&mut memory, start, false, false));
    assert!(table.fault(&mut memory, start + PAGE_SIZE, false, false));
    assert_eq!(memory.pages.len(), 2);

    assert_eq!(
        table.munmap(&mut memory, start + PAGE_SIZE, end),
        Ok(())
    );
    assert_eq!(table.maps().len(), 1);
    assert_eq!(table.maps()[0].start, start);
    assert_eq!(table.maps()[0].end, start + PAGE_SIZE);
    assert_eq!(memory.pages.len(), 1);
    assert_eq!(memory.frames.len(), 1);
    assert_eq!(table.free_ranges(), &[(start + PAGE_SIZE, end)]);
    assert_eq!(
        table.take_free_range(PAGE_SIZE),
        Some((start + PAGE_SIZE, end))
    );

    // A range that reaches outside the remaining mapping changes nothing.
    assert_eq!(table.munmap(&mut memory, start, end), Err(EINVAL));
    assert_eq!(table.maps().len(), 1);
    assert_eq!(memory.pages.len(), 1);
    assert_eq!(memory.frames.len(), 1);
    assert_eq!(table.munmap(&mut memory, start, start + PAGE_SIZE), Ok(()));
    assert!(table.maps().is_empty());
    assert!(memory.pages.is_empty());
    assert!(memory.frames.is_empty());
}


// ---------------------------------------------------------------------------
// Syscall dispatch: file-backed mmap, mprotect, munmap and msync.
// ---------------------------------------------------------------------------

struct SyscallFake {
    fds: FdTable,
    mmap_calls: Vec<(u64, u64, u64, bool, u64)>,
    mprotect_calls: Vec<(u64, u64, u64)>,
    munmap_calls: Vec<(u64, u64)>,
    deny_mprotect: bool,
}

impl SyscallFake {
    fn new() -> Self {
        Self {
            fds: FdTable::console(),
            mmap_calls: Vec::new(),
            mprotect_calls: Vec::new(),
            munmap_calls: Vec::new(),
            deny_mprotect: false,
        }
    }

    fn call(&mut self, number: u64, args: [u64; 6]) -> Outcome {
        let bounds = UserBounds {
            base: 0x1000,
            limit: 0x7000_0000_0000,
        };
        linux_syscall::dispatch(number, args, bounds, self)
    }
}

impl Services for SyscallFake {
    fn mapped_user_range(&mut self, _address: u64, _length: u64, _writable: bool) -> bool {
        false
    }

    fn read_user_bytes(&mut self, _address: u64, _out: &mut [u8]) -> bool {
        false
    }

    fn write_user_bytes(&mut self, _address: u64, _input: &[u8]) -> bool {
        false
    }

    fn console_write(&mut self, _address: u64, _length: u64) -> Result<u64, i64> {
        Err(ENOSYS)
    }

    fn console_read(&mut self, _address: u64, _length: u64) -> Result<u64, i64> {
        Err(ENOSYS)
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

    fn close_fd(&mut self, fd: u64) -> bool {
        self.fds.close(fd)
    }

    fn file_read(
        &mut self,
        _fd: u64,
        _offset: u64,
        _address: u64,
        _count: u64,
    ) -> Result<u64, i64> {
        Err(ENOSYS)
    }

    fn file_write(
        &mut self,
        _fd: u64,
        _offset: u64,
        _address: u64,
        _count: u64,
    ) -> Result<u64, i64> {
        Err(ENOSYS)
    }

    fn file_size(&mut self, _fd: u64) -> Result<u64, i64> {
        Err(ENOSYS)
    }

    fn fstat(&mut self, _fd: u64) -> Result<Stat, i64> {
        Err(ENOSYS)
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
        Err(ENOSYS)
    }

    fn mmap(&mut self, _length: u64, _prot: u64) -> Result<u64, i64> {
        Ok(0x2000_0000)
    }

    fn mmap_file(
        &mut self,
        fd: u64,
        length: u64,
        prot: u64,
        shared: bool,
        offset: u64,
    ) -> Result<u64, i64> {
        self.mmap_calls.push((fd, length, prot, shared, offset));
        Ok(0x4000_0000)
    }

    fn mprotect(&mut self, address: u64, length: u64, prot: u64) -> Result<(), i64> {
        if self.deny_mprotect {
            return Err(EACCES);
        }
        self.mprotect_calls.push((address, length, prot));
        Ok(())
    }

    fn munmap(&mut self, address: u64, length: u64) -> Result<(), i64> {
        self.munmap_calls.push((address, length));
        Ok(())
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
}

#[test]
fn syscall_dispatch_file_mmap_checks_flags_fd_and_forwards() {
    let mut fake = SyscallFake::new();
    let read_only = fake.fds.allocate(O_RDONLY).unwrap();
    let write_only = fake.fds.allocate(O_WRONLY).unwrap();
    assert_eq!(read_only, 3);
    assert_eq!(write_only, 4);
    let prot = (PROT_READ | PROT_WRITE) as u64;

    // Private file mapping: descriptor, offset, protection and shared flag
    // reach the file-backed path, not the anonymous bump allocator.
    assert_eq!(
        fake.call(
            SYS_MMAP,
            [0, 2 * PAGE_SIZE, prot, MAP_PRIVATE, read_only, PAGE_SIZE]
        ),
        Outcome::Return(0x4000_0000)
    );
    assert_eq!(
        fake.mmap_calls,
        vec![(read_only, 2 * PAGE_SIZE, prot, false, PAGE_SIZE)]
    );

    // Shared mapping of a writable descriptor selects writeback.
    assert_eq!(
        fake.call(
            SYS_MMAP,
            [0, PAGE_SIZE, PROT_WRITE as u64, MAP_SHARED, write_only, 0]
        ),
        Outcome::Return(0x4000_0000)
    );
    assert_eq!(
        fake.mmap_calls[1],
        (write_only, PAGE_SIZE, PROT_WRITE as u64, true, 0)
    );

    // Anonymous mappings keep using the existing path and never call
    // mmap_file.
    assert_eq!(
        fake.call(
            SYS_MMAP,
            [0, PAGE_SIZE, PROT_READ as u64, MAP_PRIVATE | MAP_ANONYMOUS, u64::MAX, 0]
        ),
        Outcome::Return(0x2000_0000)
    );
    assert_eq!(fake.mmap_calls.len(), 2);

    // Flag, length, offset and protection validation happens before the
    // service call.
    let bad = [
        [0, PAGE_SIZE, PROT_READ as u64, 0, read_only, 0],
        [0, PAGE_SIZE, PROT_READ as u64, MAP_PRIVATE | MAP_SHARED, read_only, 0],
        [0, PAGE_SIZE, PROT_READ as u64, MAP_PRIVATE | 0x40, read_only, 0],
        [0, 0, PROT_READ as u64, MAP_PRIVATE, read_only, 0],
        [0, PAGE_SIZE, PROT_READ as u64, MAP_PRIVATE, read_only, 128],
        [0, PAGE_SIZE, (PROT_WRITE | PROT_EXEC) as u64, MAP_PRIVATE, read_only, 0],
        [0, PAGE_SIZE, 8, MAP_PRIVATE, read_only, 0],
        [0, PAGE_SIZE, PROT_READ as u64, MAP_PRIVATE, 0, 0],
        [0, PAGE_SIZE, PROT_READ as u64, MAP_PRIVATE, u64::MAX, 0],
    ];
    for args in bad {
        assert_eq!(fake.call(SYS_MMAP, args), Outcome::Return(-EINVAL), "{:?}", args);
    }

    // A closed in-range descriptor is EBADF, matching Linux.
    let closed = fake.fds.allocate(O_RDONLY).unwrap();
    assert!(fake.fds.close(closed));
    assert_eq!(
        fake.call(
            SYS_MMAP,
            [0, PAGE_SIZE, PROT_READ as u64, MAP_PRIVATE, closed, 0]
        ),
        Outcome::Return(-EBADF)
    );
    assert_eq!(fake.mmap_calls.len(), 2);
}

#[test]
fn syscall_dispatch_mprotect_munmap_and_msync() {
    let mut fake = SyscallFake::new();
    let start = 0x4000_0000u64;

    assert_eq!(
        fake.call(
            SYS_MPROTECT,
            [start, PAGE_SIZE, PROT_READ as u64, 0, 0, 0]
        ),
        Outcome::Return(0)
    );
    assert_eq!(
        fake.mprotect_calls,
        vec![(start, PAGE_SIZE, PROT_READ as u64)]
    );

    // A refused write propagates the Linux errno without panicking.
    fake.deny_mprotect = true;
    assert_eq!(
        fake.call(
            SYS_MPROTECT,
            [start, PAGE_SIZE, PROT_WRITE as u64, 0, 0, 0]
        ),
        Outcome::Return(-EACCES)
    );
    fake.deny_mprotect = false;

    for args in [
        [start + 1, PAGE_SIZE, PROT_READ as u64, 0, 0, 0],
        [start, PAGE_SIZE, 8, 0, 0, 0],
        [
            start,
            PAGE_SIZE,
            (PROT_WRITE | PROT_EXEC) as u64,
            0,
            0,
            0,
        ],
    ] {
        assert_eq!(
            fake.call(SYS_MPROTECT, args),
            Outcome::Return(-EINVAL),
            "{:?}",
            args
        );
    }
    assert_eq!(fake.mprotect_calls.len(), 1);

    assert_eq!(
        fake.call(SYS_MUNMAP, [start, 2 * PAGE_SIZE, 0, 0, 0, 0]),
        Outcome::Return(0)
    );
    assert_eq!(fake.munmap_calls, vec![(start, 2 * PAGE_SIZE)]);
    for args in [
        [start + 1, PAGE_SIZE, 0, 0, 0, 0],
        [start, 0, 0, 0, 0, 0],
        [start, u64::MAX, 0, 0, 0, 0],
    ] {
        assert_eq!(
            fake.call(SYS_MUNMAP, args),
            Outcome::Return(-EINVAL),
            "{:?}",
            args
        );
    }
    assert_eq!(fake.munmap_calls.len(), 1);

    // msync is a no-op that returns success and has no side effects.
    assert_eq!(
        fake.call(SYS_MSYNC, [start, 2 * PAGE_SIZE, 0, 0, 0, 0]),
        Outcome::Return(0)
    );
    assert_eq!(fake.mprotect_calls.len(), 1);
    assert_eq!(fake.munmap_calls.len(), 1);
}

#[test]
fn large_file_mapping_faults_pages_past_256_kib() {
    let mut memory = FakeMemory::new();
    let size = 1024 * 1024 + 123usize;
    let data: Vec<u8> = (0..size).map(|index| (index % 251) as u8).collect();
    memory.add_file("/large", &data);
    let mut table = MmapTable::new();
    let start = 0x9000_0000u64;
    let mapped = ((size as u64 + PAGE_SIZE - 1) / PAGE_SIZE) * PAGE_SIZE;
    let end = start + mapped;
    table
        .add_file(
            start,
            end,
            PROT_READ,
            backing("/large", size as u64, false, true, false, 0),
        )
        .unwrap();
    assert_eq!(memory.allocs, 0, "a large mapping is still lazy");

    let offset = 300 * 1024u64;
    assert!(table.fault(&mut memory, start + offset + 5, false, false));
    let page = memory.read_user(start + offset, 64);
    assert_eq!(
        &page[..],
        &data[offset as usize..offset as usize + 64],
        "page beyond the old 256 KiB limit comes from the file"
    );

    let last = end - PAGE_SIZE;
    assert!(table.fault(&mut memory, last, false, false));
    let page = memory.read_user(last, PAGE_SIZE as usize);
    let remaining = size - (last - start) as usize;
    assert_eq!(&page[..remaining], &data[last as usize - start as usize..]);
    assert!(page[remaining..].iter().all(|byte| *byte == 0));
    assert_eq!(table.munmap(&mut memory, start, end), Ok(()));
    assert!(memory.frames.is_empty());
}
