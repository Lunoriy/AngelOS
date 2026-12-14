//! ANGEL FD — the kernel side of the per-process descriptor table.
//!
//! `libs/angel-fd` owns the slots, the reference counting and the offset
//! rules; this module owns one table per process and backs every file
//! operation with the VFS. A descriptor holds a reference-counted open file
//! description, so a child that inherits a descriptor shares its offset, and a
//! close only releases the description when the last descriptor is gone.
//!
//! Slot 0, 1 and 2 are always the serial console (stdin, stdout, stderr).
//! Closing them is allowed; the slot then stays closed until the process exits.

use alloc::sync::Arc;
use alloc::vec::Vec;

use crate::process;
use crate::sync::SpinLock;
use crate::vfs;

pub use angel_fd::{Errno, FdTable, OpenFile, Stat, Whence, KIND_DIR, KIND_FILE};

use angel_fd::Files;

/// One table per process slot. The process table owns the lifetime: `init`
/// fills a table when the process is created, `close_all` empties it when the
/// process exits.
static TABLES: SpinLock<[FdTable; process::MAX_PROCESSES]> =
    SpinLock::new([const { FdTable::new() }; process::MAX_PROCESSES]);

/// VFS-backed storage for one process, so the permissions of an `open` are the
/// credentials of the process that called it.
///
/// The VFS keeps its path API and reports failures as messages; the descriptor
/// layer is the one place that translates them into error numbers. The tree is
/// capped at 4096 bytes per file, so a read copies the whole file and the
/// offset is applied here. That keeps the descriptor layer on top of the
/// existing VFS instead of duplicating its node table.
pub struct VfsFiles {
    pub uid: u32,
    pub gid: u32,
}

impl VfsFiles {
    fn for_process(index: usize) -> Self {
        let (uid, gid) = process::credentials(index).unwrap_or((0, 0));
        Self { uid, gid }
    }

    /// A backend with the credentials of a caller that is not a process, such
    /// as the kernel shell. The shell commands run against the same rules as a
    /// ring-3 `open`.
    pub fn for_credentials(uid: u32, gid: u32) -> Self {
        Self { uid, gid }
    }
}

fn map(message: &'static str) -> Errno {
    match message {
        "file does not exist"
        | "file is gone"
        | "parent directory does not exist"
        | "directory does not exist" => Errno::NoEnt,
        "permission denied" => Errno::Access,
        "not a regular file" => Errno::IsDir,
        "parent is not a directory" => Errno::NotDir,
        "name already exists" => Errno::Exists,
        "file content exceeds 4096 bytes" | "file table full" | "VFS node table full" => {
            Errno::NoSpc
        }
        _ => Errno::Inval,
    }
}

impl Files for VfsFiles {
    fn stat(&mut self, path: &str) -> Result<Stat, Errno> {
        let entry = vfs::stat(path).ok_or(Errno::NoEnt)?;
        Ok(Stat {
            ino: entry.ino,
            size: entry.size as u64,
            mode: entry.mode as u32,
            uid: entry.uid,
            gid: entry.gid,
            kind: if entry.is_dir() { KIND_DIR } else { KIND_FILE },
        })
    }

    fn read_at(&mut self, path: &str, offset: u64, buffer: &mut [u8]) -> Result<usize, Errno> {
        let content = vfs::read_file(path, self.uid, self.gid).map_err(map)?;
        let start = usize::try_from(offset).unwrap_or(usize::MAX);
        if start >= content.len() {
            return Ok(0);
        }
        let count = (content.len() - start).min(buffer.len());
        buffer[..count].copy_from_slice(&content[start..start + count]);
        Ok(count)
    }

    fn write_at(&mut self, path: &str, offset: u64, data: &[u8]) -> Result<usize, Errno> {
        let mut content = vfs::read_file(path, self.uid, self.gid).map_err(map)?;
        let start = usize::try_from(offset).unwrap_or(usize::MAX);
        if start >= vfs::FILE_CONTENT_MAX {
            return Err(Errno::NoSpc);
        }
        let count = data.len().min(vfs::FILE_CONTENT_MAX - start);
        let end = start + count;
        if content.len() < end {
            content.resize(end, 0);
        }
        content[start..end].copy_from_slice(&data[..count]);
        vfs::write_file(path, &content, self.uid, self.gid).map_err(map)?;
        Ok(count)
    }

    fn create(&mut self, path: &str) -> Result<(), Errno> {
        vfs::create_file(path, &[], self.uid, self.gid)
            .map(|_| ())
            .map_err(map)
    }

    fn truncate(&mut self, path: &str) -> Result<(), Errno> {
        vfs::write_file(path, &[], self.uid, self.gid)
            .map(|_| ())
            .map_err(map)
    }
}

fn check(index: usize) -> Result<(), Errno> {
    if index >= process::MAX_PROCESSES {
        return Err(Errno::BadF);
    }
    Ok(())
}

/// Give a new process its table: a copy of the parent's when there is one,
/// otherwise stdin/stdout/stderr only.
pub fn init(index: usize, parent: Option<usize>) {
    if check(index).is_err() {
        return;
    }
    let mut table = FdTable::new();
    match parent {
        Some(parent) if parent < process::MAX_PROCESSES && parent != index => {
            let tables = TABLES.lock();
            table.inherit_from(&tables[parent]);
        }
        _ => table.init_stdio(),
    }
    TABLES.lock()[index] = table;
}

/// Close every descriptor of a process. The descriptions are dropped after the
/// table lock is released, so a deallocation never runs under it.
pub fn close_all(index: usize) {
    if check(index).is_err() {
        return;
    }
    let taken: Vec<Arc<OpenFile>> = {
        let mut tables = TABLES.lock();
        tables[index].drain()
    };
    drop(taken);
}

/// `open(path, flags)`. Returns the descriptor number or a typed error.
pub fn open(index: usize, path: &str, flags: u32) -> Result<u64, Errno> {
    check(index)?;
    let mut files = VfsFiles::for_process(index);
    let mut tables = TABLES.lock();
    angel_fd::open(&mut files, &mut tables[index], path, flags)
}

/// `close(fd)`. A closed slot or a second close is `EBADF`.
pub fn close(index: usize, fd: u64) -> Result<(), Errno> {
    check(index)?;
    let file = {
        let mut tables = TABLES.lock();
        tables[index].take(fd)?
    };
    drop(file);
    Ok(())
}

/// `dup2(fd, target)`. Redirection replaces one exact slot instead of taking
/// the lowest free one, so a file can become descriptor 1. Returns `target`.
pub fn dup2(index: usize, fd: u64, target: u64) -> Result<u64, Errno> {
    check(index)?;
    let mut tables = TABLES.lock();
    tables[index].dup2(fd, target)
}

/// Read from the description's offset and advance it. The console is not
/// handled here; the syscall layer reads the serial port instead.
pub fn read(index: usize, fd: u64, buffer: &mut [u8]) -> Result<usize, Errno> {
    check(index)?;
    let file = {
        let tables = TABLES.lock();
        tables[index].fd(fd)?
    };
    let mut files = VfsFiles::for_process(index);
    angel_fd::read(&mut files, &file, buffer)
}

/// Write at the description's offset (or at EOF in append mode).
pub fn write(index: usize, fd: u64, data: &[u8]) -> Result<usize, Errno> {
    check(index)?;
    let file = {
        let tables = TABLES.lock();
        tables[index].fd(fd)?
    };
    let mut files = VfsFiles::for_process(index);
    angel_fd::write(&mut files, &file, data)
}

/// Move the offset of a descriptor.
pub fn seek(index: usize, fd: u64, offset: i64, whence: Whence) -> Result<u64, Errno> {
    check(index)?;
    let file = {
        let tables = TABLES.lock();
        tables[index].fd(fd)?
    };
    let mut files = VfsFiles::for_process(index);
    angel_fd::seek(&mut files, &file, offset, whence)
}

/// `fstat`: metadata for an open descriptor.
pub fn fstat(index: usize, fd: u64) -> Result<Stat, Errno> {
    check(index)?;
    let file = {
        let tables = TABLES.lock();
        tables[index].fd(fd)?
    };
    let mut files = VfsFiles::for_process(index);
    angel_fd::fstat(&mut files, &file)
}

/// `stat`: metadata for a path, checked against the process credentials.
pub fn stat_path(index: usize, path: &str) -> Result<Stat, Errno> {
    check(index)?;
    VfsFiles::for_process(index).stat(path)
}

/// Clone the open file description behind a descriptor. The syscall layer uses
/// it to tell the console from a file without copying the table.
pub fn descriptor(index: usize, fd: u64) -> Result<Arc<OpenFile>, Errno> {
    check(index)?;
    let tables = TABLES.lock();
    tables[index].fd(fd)
}

/// True when the descriptor is the serial console, which the syscall layer
/// serves directly instead of going through the VFS.
pub fn is_console(index: usize, fd: u64) -> Result<bool, Errno> {
    check(index)?;
    let tables = TABLES.lock();
    Ok(tables[index].fd(fd)?.is_console())
}

/// Live descriptors across all processes. Used by diagnostics and the tests.
pub fn open_descriptors() -> usize {
    let tables = TABLES.lock();
    tables.iter().map(|table| table.count()).sum()
}

/// Descriptors of one process, or `None` for an invalid slot.
pub fn descriptor_count(index: usize) -> Option<usize> {
    if check(index).is_err() {
        return None;
    }
    Some(TABLES.lock()[index].count())
}

/// Number of descriptors that share one description. A test uses this to prove
/// that a close releases only one reference.
pub fn strong_count(index: usize, fd: u64) -> Result<usize, Errno> {
    check(index)?;
    TABLES.lock()[index].strong_count(fd)
}
