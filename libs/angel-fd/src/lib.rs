//! ANGEL FD — the per-process file descriptor table.
//!
//! A table has `MAX_FDS` slots. A slot holds a reference-counted `OpenFile`,
//! which owns the path, the access flags and the file offset. Two descriptors
//! that point at the same `OpenFile` share one offset, the way a Unix `dup` or
//! a `fork` does; a second `open` on the same path creates an independent
//! description with its own offset.
//!
//! The table performs no I/O. It asks a `Files` implementation for the bytes, so
//! the kernel backs it with the VFS and the host tests back it with memory.

#![cfg_attr(not(test), no_std)]
#![deny(unsafe_code)]

extern crate alloc;

use alloc::string::{String, ToString};
use alloc::sync::Arc;
use alloc::vec::Vec;
use core::sync::atomic::{AtomicU64, Ordering};

/// Upper bound of descriptors per process. Slot 0, 1 and 2 are the console.
pub const MAX_FDS: usize = 64;

pub const O_RDONLY: u32 = 0o0;
pub const O_WRONLY: u32 = 0o1;
pub const O_RDWR: u32 = 0o2;
pub const O_ACCMODE: u32 = 0o3;
pub const O_CREAT: u32 = 0o100;
pub const O_TRUNC: u32 = 0o1000;
pub const O_APPEND: u32 = 0o2000;

/// Error values. The numbers are the Linux x86-64 values so userland can print
/// them next to a familiar name, and the syscall layer returns `-code`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Errno {
    NoEnt = 2,
    Io = 5,
    BadF = 9,
    NoMem = 12,
    Access = 13,
    Fault = 14,
    Exists = 17,
    NotDir = 20,
    IsDir = 21,
    Inval = 22,
    MFile = 24,
    NoSpc = 28,
    SPipe = 29,
    Range = 34,
}

impl Errno {
    /// Positive error number as defined above.
    pub const fn code(self) -> i64 {
        self as i64
    }

    /// Value a syscall returns: the negated error number.
    pub const fn error(self) -> i64 {
        -(self as i64)
    }
}

/// File type reported by `stat`/`fstat`.
pub const KIND_FILE: u32 = 0;
pub const KIND_DIR: u32 = 1;
pub const KIND_CONSOLE: u32 = 2;

/// Result of `stat`/`fstat`. The layout is part of the syscall ABI.
#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Stat {
    pub ino: u64,
    pub size: u64,
    pub mode: u32,
    pub uid: u32,
    pub gid: u32,
    pub kind: u32,
}

/// `seek` origin.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Whence {
    Set,
    Current,
    End,
}

impl Whence {
    pub fn from_raw(value: u64) -> Option<Self> {
        match value {
            0 => Some(Whence::Set),
            1 => Some(Whence::Current),
            2 => Some(Whence::End),
            _ => None,
        }
    }
}

/// True when every bit in `flags` is understood.
pub fn valid_flags(flags: u32) -> bool {
    let known = O_ACCMODE | O_CREAT | O_TRUNC | O_APPEND;
    flags & !known == 0 && flags & O_ACCMODE <= O_RDWR
}

/// One open file description: path (or the console), flags and offset.
///
/// The offset is an atomic so a descriptor can be read through a shared
/// reference. Concurrent read/write on one description from two CPUs is not
/// atomic as a whole: the kernel runs one thread per process, and the layer
/// documents that limit instead of hiding it.
pub struct OpenFile {
    path: Option<String>,
    flags: u32,
    offset: AtomicU64,
}

impl OpenFile {
    /// The serial console. `flags` selects the direction: `O_RDONLY` for
    /// stdin, `O_WRONLY` for stdout and stderr.
    pub fn console(flags: u32) -> Self {
        Self {
            path: None,
            flags: flags & O_ACCMODE,
            offset: AtomicU64::new(0),
        }
    }

    /// A regular file. `path` is resolved by the `Files` implementation on every
    /// operation; this kernel has no unlinked-but-open files yet.
    pub fn file(path: &str, flags: u32) -> Self {
        Self {
            path: Some(path.to_string()),
            flags: flags & (O_ACCMODE | O_APPEND),
            offset: AtomicU64::new(0),
        }
    }

    pub fn path(&self) -> Option<&str> {
        self.path.as_deref()
    }

    pub fn flags(&self) -> u32 {
        self.flags
    }

    pub fn is_console(&self) -> bool {
        self.path.is_none()
    }

    pub fn readable(&self) -> bool {
        self.flags & O_ACCMODE != O_WRONLY
    }

    pub fn writable(&self) -> bool {
        self.flags & O_ACCMODE != O_RDONLY
    }

    pub fn append(&self) -> bool {
        self.flags & O_APPEND != 0
    }

    pub fn offset(&self) -> u64 {
        self.offset.load(Ordering::Acquire)
    }

    pub fn set_offset(&self, value: u64) {
        self.offset.store(value, Ordering::Release);
    }

    fn advance(&self, count: usize) {
        self.offset.fetch_add(count as u64, Ordering::AcqRel);
    }
}

/// Per-process descriptor table. `new()` is empty; `init_stdio()` creates the
/// three console descriptors a process starts with.
pub struct FdTable {
    slots: [Option<Arc<OpenFile>>; MAX_FDS],
}

impl Default for FdTable {
    fn default() -> Self {
        Self::new()
    }
}

impl FdTable {
    pub const fn new() -> Self {
        Self {
            slots: [const { None }; MAX_FDS],
        }
    }

    /// Create stdin, stdout and stderr. Later slots stay free.
    pub fn init_stdio(&mut self) {
        self.slots[0] = Some(Arc::new(OpenFile::console(O_RDONLY)));
        self.slots[1] = Some(Arc::new(OpenFile::console(O_WRONLY)));
        self.slots[2] = Some(Arc::new(OpenFile::console(O_WRONLY)));
    }

    /// Insert `file` in the lowest free slot. Returns `EMFILE` when the table is
    /// full; nothing is changed in that case.
    pub fn insert(&mut self, file: OpenFile) -> Result<u64, Errno> {
        let slot = self.free_slot().ok_or(Errno::MFile)?;
        self.slots[slot] = Some(Arc::new(file));
        Ok(slot as u64)
    }

    pub fn free_slot(&self) -> Option<usize> {
        self.slots.iter().position(|slot| slot.is_none())
    }

    pub fn has_free(&self) -> bool {
        self.free_slot().is_some()
    }

    /// Borrow the description behind `fd`. The clone keeps it alive after the
    /// table lock is dropped, which is how the kernel does its I/O.
    pub fn fd(&self, fd: u64) -> Result<Arc<OpenFile>, Errno> {
        let slot = self.slots.get(fd as usize).ok_or(Errno::BadF)?;
        slot.clone().ok_or(Errno::BadF)
    }

    /// Remove the descriptor and hand the description back so the caller can
    /// drop it outside its own lock.
    pub fn take(&mut self, fd: u64) -> Result<Arc<OpenFile>, Errno> {
        let slot = self.slots.get_mut(fd as usize).ok_or(Errno::BadF)?;
        slot.take().ok_or(Errno::BadF)
    }

    /// Close one descriptor. A second close of the same number is `EBADF`, and
    /// a description with another live descriptor survives.
    pub fn close(&mut self, fd: u64) -> Result<(), Errno> {
        self.take(fd).map(|_| ())
    }

    /// Duplicate `fd` into the lowest free slot. Both descriptors share one
    /// description, so they share the offset.
    pub fn dup(&mut self, fd: u64) -> Result<u64, Errno> {
        let file = self.fd(fd)?;
        if !self.has_free() {
            return Err(Errno::MFile);
        }
        let slot = self.free_slot().ok_or(Errno::MFile)?;
        self.slots[slot] = Some(file);
        Ok(slot as u64)
    }

    /// Duplicate `fd` onto an exact slot. `dup2` is what redirection uses: it
    /// replaces slot `target` even when another description lives there, and a
    /// target outside the table is `EBADF`. `fd == target` changes nothing and
    /// succeeds, as on Unix.
    pub fn dup2(&mut self, fd: u64, target: u64) -> Result<u64, Errno> {
        let file = self.fd(fd)?;
        if target as usize >= MAX_FDS {
            return Err(Errno::BadF);
        }
        if fd == target {
            return Ok(target);
        }
        self.slots[target as usize] = Some(file);
        Ok(target)
    }

    /// Number of descriptors that point at `fd`'s description, including `fd`.
    /// Counted in place: cloning the description first would add one.
    pub fn strong_count(&self, fd: u64) -> Result<usize, Errno> {
        let slot = self.slots.get(fd as usize).ok_or(Errno::BadF)?;
        let file = slot.as_ref().ok_or(Errno::BadF)?;
        Ok(Arc::strong_count(file))
    }

    /// Copy every descriptor into `self`, keeping the parent's descriptions.
    /// The child shares the parent's offsets; stdin, stdout and stderr are
    /// created when the parent had closed them, because a process always starts
    /// with the three console descriptors.
    pub fn inherit_from(&mut self, parent: &FdTable) {
        for (index, slot) in parent.slots.iter().enumerate() {
            self.slots[index] = slot.clone();
        }
        for index in 0..3 {
            if self.slots[index].is_none() {
                self.slots[index] = Some(Arc::new(OpenFile::console(if index == 0 {
                    O_RDONLY
                } else {
                    O_WRONLY
                })));
            }
        }
    }

    /// Remove every descriptor and return the descriptions. The caller drops
    /// the vector after it released its table lock, so no allocation or free
    /// happens under that lock.
    pub fn drain(&mut self) -> Vec<Arc<OpenFile>> {
        let mut taken = Vec::new();
        for slot in self.slots.iter_mut() {
            if let Some(file) = slot.take() {
                taken.push(file);
            }
        }
        taken
    }

    pub fn count(&self) -> usize {
        self.slots.iter().filter(|slot| slot.is_some()).count()
    }

    pub fn is_open(&self, fd: u64) -> bool {
        self.slots
            .get(fd as usize)
            .map(|slot| slot.is_some())
            .unwrap_or(false)
    }
}

/// Storage behind the table. The kernel implements it on the VFS; the tests
/// implement it on a map.
pub trait Files {
    fn stat(&mut self, path: &str) -> Result<Stat, Errno>;
    fn read_at(&mut self, path: &str, offset: u64, buffer: &mut [u8]) -> Result<usize, Errno>;
    fn write_at(&mut self, path: &str, offset: u64, data: &[u8]) -> Result<usize, Errno>;
    fn create(&mut self, path: &str) -> Result<(), Errno>;
    fn truncate(&mut self, path: &str) -> Result<(), Errno>;
}

/// Open `path` and insert a descriptor. `O_CREAT` creates a missing file,
/// `O_TRUNC` empties an existing one, `O_APPEND` starts the offset at the end.
/// A full table is `EMFILE` and leaves the file as it was.
pub fn open<F: Files>(
    files: &mut F,
    table: &mut FdTable,
    path: &str,
    flags: u32,
) -> Result<u64, Errno> {
    if !valid_flags(flags) {
        return Err(Errno::Inval);
    }
    if path.is_empty() {
        return Err(Errno::Inval);
    }
    if !table.has_free() {
        return Err(Errno::MFile);
    }
    let writable = flags & O_ACCMODE != O_RDONLY;
    match files.stat(path) {
        Ok(info) => {
            if info.kind == KIND_DIR {
                return Err(Errno::IsDir);
            }
            if flags & O_TRUNC != 0 {
                if !writable {
                    return Err(Errno::Access);
                }
                files.truncate(path)?;
            }
        }
        Err(Errno::NoEnt) if flags & O_CREAT != 0 => {
            if !writable {
                return Err(Errno::Access);
            }
            files.create(path)?;
        }
        Err(error) => return Err(error),
    }
    let file = OpenFile::file(path, flags);
    if flags & O_APPEND != 0 {
        file.set_offset(files.stat(path)?.size);
    }
    table.insert(file)
}

/// Read from the file offset and advance it. A read at or past EOF returns 0
/// bytes; a read that crosses EOF returns the bytes that exist, which is the
/// short read userland must handle.
pub fn read<F: Files>(
    files: &mut F,
    file: &OpenFile,
    buffer: &mut [u8],
) -> Result<usize, Errno> {
    if !file.readable() {
        return Err(Errno::BadF);
    }
    let Some(path) = file.path() else {
        return Err(Errno::Inval);
    };
    if buffer.is_empty() {
        return Ok(0);
    }
    let offset = file.offset();
    let count = files.read_at(path, offset, buffer)?;
    file.advance(count);
    Ok(count)
}

/// Write at the file offset and advance it. In append mode every write starts
/// at the current end of file. A write that does not fit into the file's space
/// limit is short and returns the bytes that were stored.
pub fn write<F: Files>(files: &mut F, file: &OpenFile, data: &[u8]) -> Result<usize, Errno> {
    if !file.writable() {
        return Err(Errno::BadF);
    }
    let Some(path) = file.path() else {
        return Err(Errno::Inval);
    };
    if data.is_empty() {
        return Ok(0);
    }
    let offset = if file.append() {
        files.stat(path)?.size
    } else {
        file.offset()
    };
    let count = files.write_at(path, offset, data)?;
    file.set_offset(offset + count as u64);
    Ok(count)
}

/// Move the offset. `Whence::End` uses the current file size, so seeking past
/// EOF is allowed and a later write fills the gap with zeros.
pub fn seek<F: Files>(
    files: &mut F,
    file: &OpenFile,
    offset: i64,
    whence: Whence,
) -> Result<u64, Errno> {
    if file.is_console() {
        return Err(Errno::SPipe);
    }
    let Some(path) = file.path() else {
        return Err(Errno::Inval);
    };
    let base = match whence {
        Whence::Set => 0i64,
        Whence::Current => {
            let current = file.offset();
            i64::try_from(current).map_err(|_| Errno::Range)?
        }
        Whence::End => {
            let size = files.stat(path)?.size;
            i64::try_from(size).map_err(|_| Errno::Range)?
        }
    };
    let target = base.checked_add(offset).ok_or(Errno::Inval)?;
    if target < 0 {
        return Err(Errno::Inval);
    }
    let target = target as u64;
    file.set_offset(target);
    Ok(target)
}

/// `fstat`: metadata for the description behind a descriptor. The console is
/// reported as a character device with mode 0o620 and no size.
pub fn fstat<F: Files>(files: &mut F, file: &OpenFile) -> Result<Stat, Errno> {
    let Some(path) = file.path() else {
        return Ok(Stat {
            ino: 0,
            size: 0,
            mode: 0o620,
            uid: 0,
            gid: 0,
            kind: KIND_CONSOLE,
        });
    };
    files.stat(path)
}

#[cfg(test)]
mod tests {
    use super::*;
    use alloc::collections::BTreeMap;

    const FILE_LIMIT: u64 = 4096;

    /// In-memory `Files` with the same rules as the kernel VFS: files only,
    /// 4096-byte limit, zero-filled gaps.
    #[derive(Default)]
    struct Memory {
        files: BTreeMap<String, Vec<u8>>,
        inodes: BTreeMap<String, u64>,
    }

    impl Memory {
        fn with(path: &str, content: &[u8]) -> Self {
            let mut memory = Memory::default();
            memory.files.insert(path.to_string(), content.to_vec());
            memory.inodes.insert(path.to_string(), 7);
            memory
        }
    }

    impl Files for Memory {
        fn stat(&mut self, path: &str) -> Result<Stat, Errno> {
            let content = self.files.get(path).ok_or(Errno::NoEnt)?;
            Ok(Stat {
                ino: *self.inodes.get(path).unwrap_or(&1),
                size: content.len() as u64,
                mode: 0o644,
                uid: 0,
                gid: 0,
                kind: KIND_FILE,
            })
        }

        fn read_at(&mut self, path: &str, offset: u64, buffer: &mut [u8]) -> Result<usize, Errno> {
            let content = self.files.get(path).ok_or(Errno::NoEnt)?;
            let start = usize::try_from(offset).unwrap_or(usize::MAX);
            if start >= content.len() {
                return Ok(0);
            }
            let count = (content.len() - start).min(buffer.len());
            buffer[..count].copy_from_slice(&content[start..start + count]);
            Ok(count)
        }

        fn write_at(&mut self, path: &str, offset: u64, data: &[u8]) -> Result<usize, Errno> {
            let content = self.files.get_mut(path).ok_or(Errno::NoEnt)?;
            let start = usize::try_from(offset).unwrap_or(usize::MAX) as u64;
            if start >= FILE_LIMIT {
                return Err(Errno::NoSpc);
            }
            let count = data.len().min((FILE_LIMIT - start) as usize);
            let end = (start as usize) + count;
            if content.len() < end {
                content.resize(end, 0);
            }
            content[start as usize..end].copy_from_slice(&data[..count]);
            Ok(count)
        }

        fn create(&mut self, path: &str) -> Result<(), Errno> {
            if self.files.contains_key(path) {
                return Err(Errno::Exists);
            }
            self.files.insert(path.to_string(), Vec::new());
            let ino = self.inodes.len() as u64 + 1;
            self.inodes.insert(path.to_string(), ino);
            Ok(())
        }

        fn truncate(&mut self, path: &str) -> Result<(), Errno> {
            let content = self.files.get_mut(path).ok_or(Errno::NoEnt)?;
            content.clear();
            Ok(())
        }
    }

    fn stdio_table() -> FdTable {
        let mut table = FdTable::new();
        table.init_stdio();
        table
    }

    fn text(buffer: &[u8]) -> &str {
        core::str::from_utf8(buffer).unwrap_or("?")
    }

    #[test]
    fn starts_with_three_console_descriptors() {
        let table = stdio_table();
        assert!(table.fd(0).unwrap().is_console());
        assert!(table.fd(0).unwrap().readable());
        assert!(table.fd(1).unwrap().writable());
        assert!(table.fd(2).unwrap().writable());
        assert_eq!(table.count(), 3);
        assert!(!table.is_open(3));
    }

    #[test]
    fn allocates_and_reuses_slots() {
        let mut files = Memory::with("/a", b"");
        let mut table = stdio_table();
        let fd = open(&mut files, &mut table, "/a", O_RDONLY).unwrap();
        assert_eq!(fd, 3);
        assert_eq!(table.count(), 4);
        table.close(fd).unwrap();
        assert_eq!(table.count(), 3);
        let again = open(&mut files, &mut table, "/a", O_RDONLY).unwrap();
        assert_eq!(again, 3);
    }

    #[test]
    fn exhausts_the_table_with_emfile() {
        let mut files = Memory::with("/a", b"");
        let mut table = stdio_table();
        for _ in 3..MAX_FDS {
            open(&mut files, &mut table, "/a", O_RDONLY).unwrap();
        }
        assert_eq!(table.count(), MAX_FDS);
        assert_eq!(
            open(&mut files, &mut table, "/a", O_RDONLY),
            Err(Errno::MFile)
        );
    }

    #[test]
    fn double_close_is_ebadf() {
        let mut files = Memory::with("/a", b"data");
        let mut table = stdio_table();
        let fd = open(&mut files, &mut table, "/a", O_RDONLY).unwrap();
        table.close(fd).unwrap();
        assert_eq!(table.close(fd), Err(Errno::BadF));
        assert_eq!(table.fd(fd).err(), Some(Errno::BadF));
    }

    #[test]
    fn close_keeps_a_shared_description_alive() {
        let mut files = Memory::with("/a", b"abcdef");
        let mut table = stdio_table();
        let first = open(&mut files, &mut table, "/a", O_RDONLY).unwrap();
        let second = table.dup(first).unwrap();
        assert_eq!(table.strong_count(first).unwrap(), 2);
        table.close(first).unwrap();
        assert_eq!(table.strong_count(second).unwrap(), 1);
        let file = table.fd(second).unwrap();
        let mut buffer = [0u8; 3];
        assert_eq!(read(&mut files, &file, &mut buffer).unwrap(), 3);
        assert_eq!(text(&buffer), "abc");
        table.close(second).unwrap();
        assert_eq!(table.count(), 3);
    }

    #[test]
    fn seek_then_read_reads_from_the_new_offset() {
        let mut files = Memory::with("/a", b"hello world");
        let mut table = stdio_table();
        let fd = open(&mut files, &mut table, "/a", O_RDONLY).unwrap();
        let file = table.fd(fd).unwrap();
        assert_eq!(seek(&mut files, &file, 6, Whence::Set).unwrap(), 6);
        let mut buffer = [0u8; 5];
        assert_eq!(read(&mut files, &file, &mut buffer).unwrap(), 5);
        assert_eq!(text(&buffer), "world");
        assert_eq!(file.offset(), 11);
        assert_eq!(read(&mut files, &file, &mut buffer).unwrap(), 0);
        assert_eq!(seek(&mut files, &file, -5, Whence::End).unwrap(), 6);
        assert_eq!(seek(&mut files, &file, -1, Whence::Set), Err(Errno::Inval));
    }

    #[test]
    fn append_mode_writes_at_the_end() {
        let mut files = Memory::with("/log", b"start");
        let mut table = stdio_table();
        let fd = open(&mut files, &mut table, "/log", O_WRONLY | O_APPEND).unwrap();
        let file = table.fd(fd).unwrap();
        assert_eq!(file.offset(), 5);
        assert_eq!(write(&mut files, &file, b"-one").unwrap(), 4);
        assert_eq!(file.offset(), 9);
        assert_eq!(write(&mut files, &file, b"-two").unwrap(), 4);
        assert_eq!(file.offset(), 13);
        assert_eq!(files.files.get("/log").unwrap().as_slice(), b"start-one-two");
    }

    #[test]
    fn descriptors_on_one_description_share_the_offset() {
        let mut files = Memory::with("/a", b"0123456789");
        let mut table = stdio_table();
        let first = open(&mut files, &mut table, "/a", O_RDONLY).unwrap();
        let second = table.dup(first).unwrap();
        let a = table.fd(first).unwrap();
        let b = table.fd(second).unwrap();
        let mut buffer = [0u8; 4];
        assert_eq!(read(&mut files, &a, &mut buffer).unwrap(), 4);
        assert_eq!(a.offset(), 4);
        assert_eq!(b.offset(), 4);
        assert_eq!(read(&mut files, &b, &mut buffer).unwrap(), 4);
        assert_eq!(text(&buffer), "4567");
        assert_eq!(a.offset(), 8);
    }

    #[test]
    fn separate_opens_have_independent_offsets() {
        let mut files = Memory::with("/a", b"0123456789");
        let mut table = stdio_table();
        let first = open(&mut files, &mut table, "/a", O_RDONLY).unwrap();
        let second = open(&mut files, &mut table, "/a", O_RDONLY).unwrap();
        let a = table.fd(first).unwrap();
        let mut buffer = [0u8; 2];
        assert_eq!(read(&mut files, &a, &mut buffer).unwrap(), 2);
        let b = table.fd(second).unwrap();
        assert_eq!(b.offset(), 0);
    }

    #[test]
    fn inherit_shares_descriptions_and_restores_stdio() {
        let mut files = Memory::with("/a", b"0123456789");
        let mut parent = stdio_table();
        let fd = open(&mut files, &mut parent, "/a", O_RDONLY).unwrap();
        let file = parent.fd(fd).unwrap();
        let mut buffer = [0u8; 3];
        assert_eq!(read(&mut files, &file, &mut buffer).unwrap(), 3);
        parent.close(1).unwrap();

        let mut child = FdTable::new();
        child.inherit_from(&parent);
        assert!(child.is_open(1));
        assert_eq!(child.fd(fd).unwrap().offset(), 3);

        let shared = child.fd(fd).unwrap();
        assert_eq!(read(&mut files, &shared, &mut buffer).unwrap(), 3);
        assert_eq!(file.offset(), 6);
    }

    #[test]
    fn short_read_at_end_of_file() {
        let mut files = Memory::with("/a", b"abc");
        let mut table = stdio_table();
        let fd = open(&mut files, &mut table, "/a", O_RDONLY).unwrap();
        let file = table.fd(fd).unwrap();
        let mut buffer = [0u8; 8];
        assert_eq!(read(&mut files, &file, &mut buffer).unwrap(), 3);
        assert_eq!(read(&mut files, &file, &mut buffer).unwrap(), 0);
    }

    #[test]
    fn write_respects_access_mode() {
        let mut files = Memory::with("/a", b"");
        let mut table = stdio_table();
        let read_only = open(&mut files, &mut table, "/a", O_RDONLY).unwrap();
        let file = table.fd(read_only).unwrap();
        assert_eq!(write(&mut files, &file, b"x"), Err(Errno::BadF));

        let write_only = open(&mut files, &mut table, "/a", O_WRONLY).unwrap();
        let file = table.fd(write_only).unwrap();
        let mut buffer = [0u8; 4];
        assert_eq!(read(&mut files, &file, &mut buffer), Err(Errno::BadF));
    }

    #[test]
    fn open_errors_are_typed() {
        let mut files = Memory::with("/a", b"");
        let mut table = stdio_table();
        assert_eq!(
            open(&mut files, &mut table, "/missing", O_RDONLY),
            Err(Errno::NoEnt)
        );
        assert_eq!(
            open(&mut files, &mut table, "/a", 0o4000),
            Err(Errno::Inval)
        );
        assert_eq!(open(&mut files, &mut table, "", O_RDONLY), Err(Errno::Inval));
        let fd = open(&mut files, &mut table, "/new", O_RDWR | O_CREAT).unwrap();
        assert_eq!(files.files.get("/new").unwrap().len(), 0);
        table.close(fd).unwrap();
        assert_eq!(
            open(&mut files, &mut table, "/new", O_RDONLY | O_CREAT),
            Ok(3)
        );
    }

    #[test]
    fn create_and_truncate_are_visible() {
        let mut files = Memory::default();
        let mut table = stdio_table();
        let fd = open(&mut files, &mut table, "/t", O_RDWR | O_CREAT | O_TRUNC).unwrap();
        let file = table.fd(fd).unwrap();
        assert_eq!(write(&mut files, &file, b"first").unwrap(), 5);
        assert_eq!(fstat(&mut files, &file).unwrap().size, 5);
        table.close(fd).unwrap();
        let fd = open(&mut files, &mut table, "/t", O_RDWR | O_TRUNC).unwrap();
        assert_eq!(fstat(&mut files, &table.fd(fd).unwrap()).unwrap().size, 0);
    }

    #[test]
    fn console_has_no_seek() {
        let mut files = Memory::default();
        let table = stdio_table();
        let stdin = table.fd(0).unwrap();
        assert_eq!(seek(&mut files, &stdin, 0, Whence::Set), Err(Errno::SPipe));
        assert_eq!(fstat(&mut files, &stdin).unwrap().kind, KIND_CONSOLE);
        let mut buffer = [0u8; 4];
        assert_eq!(read(&mut files, &stdin, &mut buffer), Err(Errno::Inval));
    }

    #[test]
    fn dup2_replaces_an_exact_slot_and_shares_the_offset() {
        let mut files = Memory::with("/a", b"0123456789");
        let mut table = stdio_table();
        let fd = open(&mut files, &mut table, "/a", O_RDONLY).unwrap();
        let target = table.dup2(fd, 1).unwrap();
        assert_eq!(target, 1);
        {
            let replaced = table.fd(1).unwrap();
            assert!(!replaced.is_console(), "slot 1 now holds the file");
        }
        assert_eq!(table.strong_count(fd).unwrap(), 2);

        let a = table.fd(fd).unwrap();
        let mut buffer = [0u8; 4];
        assert_eq!(read(&mut files, &a, &mut buffer).unwrap(), 4);
        let b = table.fd(1).unwrap();
        assert_eq!(a.offset(), 4);
        assert_eq!(b.offset(), 4);

        assert_eq!(table.dup2(fd, fd), Ok(fd));
        assert_eq!(table.dup2(fd, MAX_FDS as u64), Err(Errno::BadF));
        assert_eq!(table.dup2(MAX_FDS as u64, 1), Err(Errno::BadF));
    }

    #[test]
    fn drain_empties_the_table_and_returns_descriptions() {
        let mut files = Memory::with("/a", b"");
        let mut table = stdio_table();
        open(&mut files, &mut table, "/a", O_RDONLY).unwrap();
        let taken = table.drain();
        assert_eq!(taken.len(), 4);
        assert_eq!(table.count(), 0);
        for file in taken {
            assert_eq!(Arc::strong_count(&file), 1);
        }
        assert_eq!(table.close(0), Err(Errno::BadF));
    }
}
