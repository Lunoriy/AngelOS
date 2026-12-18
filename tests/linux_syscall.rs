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
//! - part 1: read, write, brk, getpid, exit, exit_group, negative errno,
//!   pointer validation, -ENOSYS for unsupported numbers and arch_prctl, the
//!   console descriptor table and ABI selection;
//! - part 2: open flags and creation, close and fd reuse in the 32-entry table,
//!   pread64/pwrite64, lseek, fstat byte layout, newfstatat, unlink, mkdir,
//!   getdents64 record parsing, path copying and length limit, mmap flags,
//!   alignment and exhaustion, munmap full/partial ranges, clock_gettime and
//!   nanosleep.

#![allow(dead_code)]

use std::collections::{HashMap, VecDeque};

#[path = "../kernel/src/linux_syscall.rs"]
mod linux_syscall;

use linux_syscall::{
    Abi, FdKind, FdTable, Outcome, Services, Stat, TimeSpec, UserBounds, AT_FDCWD,
    AT_SYMLINK_NOFOLLOW, CLOCK_MONOTONIC, CLOCK_REALTIME, DIRENT64_HEADER, DT_DIR, DT_REG,
    EAGAIN, EBADF, EEXIST, EFAULT, EFBIG, EINVAL, EISDIR, EMFILE, ENAMETOOLONG, ENOMEM,
    ENOENT, ENOSYS, ENOTDIR, ESPIPE, MAP_ANONYMOUS, MAP_FIXED, MAP_PRIVATE, MAP_SHARED,
    MAX_FDS, MAX_IO_BYTES, O_APPEND, O_CREAT, O_RDONLY, O_TRUNC, O_WRONLY, PATH_MAX,
    PROT_EXEC, PROT_READ, PROT_WRITE, SEEK_CUR, SEEK_END, SEEK_SET, S_IFCHR, S_IFDIR, S_IFMT,
    S_IFREG, STAT_SIZE, SYS_ARCH_PRCTL, SYS_BRK, SYS_CLOCK_GETTIME, SYS_CLOSE, SYS_EXIT,
    SYS_EXIT_GROUP, SYS_FSTAT, SYS_GETDENTS64, SYS_GETPID, SYS_LSEEK, SYS_MKDIR, SYS_MMAP,
    SYS_ANGEL_HTTPS_GET, SYS_MPROTECT, SYS_MUNMAP, SYS_NANOSLEEP, SYS_NEWFSTATAT, SYS_OPEN,
    SYS_PREAD64, SYS_PWRITE64, SYS_READ, SYS_UNLINK, SYS_WRITE,
};

/// The user window constants from `kernel/src/paging.rs`; the kernel passes its
/// own `USER_BASE` and `USER_LIMIT` to the dispatcher.
const USER_BASE: u64 = 0x0000_0080_0000_0000;
const USER_LIMIT: u64 = USER_BASE + (1 << 30);

const HEAP_BASE: u64 = USER_BASE + 0x1100_0000;
const HEAP_LIMIT: u64 = USER_BASE + 0x1200_0000;
const MMAP_BASE: u64 = USER_BASE + 0x2000_0000;

const PATH_OFFSET: usize = 64;
const STAT_OFFSET: usize = 512;
const DATA_OFFSET: usize = 1024;
const DIRENTS_OFFSET: usize = 512;
const DIRENTS_COUNT: usize = 1024;

#[derive(Clone)]
struct FakeNode {
    data: Vec<u8>,
    mode: u32,
    ino: u64,
    is_dir: bool,
    parent: u64,
    atime: i64,
    mtime: i64,
    ctime: i64,
}

/// Fake kernel: one page of simulated user memory, console queues, an fd table,
/// an in-memory VFS, a simple brk cursor, a small mmap region and a fake clock.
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
    files: HashMap<String, FakeNode>,
    open_paths: HashMap<u64, (String, bool)>,
    next_ino: u64,
    realtime: TimeSpec,
    monotonic: TimeSpec,
    sleeps: Vec<(u64, u64)>,
    mmap_next: u64,
    mmap_limit: u64,
    mappings: Vec<(u64, u64)>,
    https_body: Vec<u8>,
    https_url: Option<String>,
}

fn normalized(path: &str) -> String {
    if path.is_empty() || path == "/" {
        return String::from("/");
    }
    let trimmed = path.trim_end_matches('/');
    if trimmed.is_empty() {
        String::from("/")
    } else {
        String::from(trimmed)
    }
}

fn parent_of(path: &str) -> String {
    let trimmed = path.trim_end_matches('/');
    match trimmed.rfind('/') {
        Some(0) | None => String::from("/"),
        Some(index) => String::from(&trimmed[..index]),
    }
}

impl Fake {
    fn new() -> Self {
        let stamp = 1_700_000_000i64;
        let mut files = HashMap::new();
        files.insert(
            String::from("/"),
            FakeNode {
                data: Vec::new(),
                mode: 0o755,
                ino: 1,
                is_dir: true,
                parent: 1,
                atime: stamp,
                mtime: stamp,
                ctime: stamp,
            },
        );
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
            files,
            open_paths: HashMap::new(),
            next_ino: 2,
            realtime: TimeSpec {
                seconds: 1_765_000_000,
                nanoseconds: 123_456_789,
            },
            monotonic: TimeSpec {
                seconds: 12,
                nanoseconds: 500_000_000,
            },
            sleeps: Vec::new(),
            mmap_next: MMAP_BASE,
            mmap_limit: MMAP_BASE + 0x1_0000,
            mappings: Vec::new(),
            https_body: Vec::new(),
            https_url: None,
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

    fn address(&self, offset: usize) -> u64 {
        self.memory_base + offset as u64
    }

    fn call(&mut self, number: u64, args: [u64; 6]) -> Outcome {
        linux_syscall::dispatch(number, args, self.bounds, self)
    }

    fn add_node(&mut self, path: &str, data: &[u8], mode: u32, is_dir: bool) -> u64 {
        let key = normalized(path);
        let parent_key = parent_of(&key);
        let parent = self
            .files
            .get(&parent_key)
            .map(|node| node.ino)
            .unwrap_or(1);
        let ino = self.next_ino;
        self.next_ino += 1;
        let stamp = self.realtime.seconds;
        self.files.insert(
            key,
            FakeNode {
                data: data.to_vec(),
                mode,
                ino,
                is_dir,
                parent,
                atime: stamp,
                mtime: stamp,
                ctime: stamp,
            },
        );
        ino
    }

    fn add_file(&mut self, path: &str, data: &[u8], mode: u32) -> u64 {
        self.add_node(path, data, mode, false)
    }

    fn add_dir(&mut self, path: &str, mode: u32) -> u64 {
        self.add_node(path, &[], mode, true)
    }

    fn open_entry(&self, fd: u64) -> Result<(String, bool), i64> {
        if self.fds.kind(fd) != FdKind::File {
            return Err(EBADF);
        }
        self.open_paths.get(&fd).cloned().ok_or(EBADF)
    }

    fn stat_node(&self, node: &FakeNode) -> Stat {
        let kind = if node.is_dir { S_IFDIR } else { S_IFREG };
        let size = if node.is_dir { 0 } else { node.data.len() as i64 };
        Stat {
            dev: 0,
            ino: node.ino,
            nlink: if node.is_dir { 2 } else { 1 },
            mode: kind | (node.mode & 0o7777),
            uid: 0,
            gid: 0,
            rdev: 0,
            size,
            blksize: 4096,
            blocks: (size + 511) / 512,
            atime_sec: node.atime,
            atime_nsec: 0,
            mtime_sec: node.mtime,
            mtime_nsec: 0,
            ctime_sec: node.ctime,
            ctime_nsec: 0,
        }
    }

    fn stat_key(&self, key: &str) -> Result<Stat, i64> {
        let key = normalized(key);
        let node = self.files.get(&key).ok_or(ENOENT)?;
        Ok(self.stat_node(node))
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

    fn read_user_bytes(&mut self, address: u64, out: &mut [u8]) -> bool {
        let Some(offset) = address.checked_sub(self.memory_base) else {
            return false;
        };
        let offset = offset as usize;
        let Some(end) = offset.checked_add(out.len()) else {
            return false;
        };
        let Some(bytes) = self.memory.get(offset..end) else {
            return false;
        };
        out.copy_from_slice(bytes);
        true
    }

    fn write_user_bytes(&mut self, address: u64, input: &[u8]) -> bool {
        let Some(offset) = address.checked_sub(self.memory_base) else {
            return false;
        };
        let offset = offset as usize;
        let Some(end) = offset.checked_add(input.len()) else {
            return false;
        };
        if end > self.memory.len() {
            return false;
        }
        self.memory[offset..end].copy_from_slice(input);
        true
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

    fn fd_flags(&mut self, fd: u64) -> u32 {
        self.fds.flags(fd)
    }

    fn fd_offset(&mut self, fd: u64) -> u64 {
        self.fds.offset(fd)
    }

    fn fd_set_offset(&mut self, fd: u64, offset: u64) -> bool {
        self.fds.set_offset(fd, offset)
    }

    fn open_file(&mut self, path: &str, flags: u32, mode: u32) -> Result<u64, i64> {
        if path.is_empty() {
            return Err(ENOENT);
        }
        let key = normalized(path);
        let existing = self.files.get(&key).cloned();
        let mut is_dir = false;
        match &existing {
            Some(node) => {
                if node.is_dir {
                    if flags & (O_WRONLY | O_TRUNC | O_APPEND | O_CREAT) != 0 {
                        return Err(EISDIR);
                    }
                    is_dir = true;
                }
            }
            None => {
                if flags & O_CREAT == 0 {
                    return Err(ENOENT);
                }
                let parent = self.files.get(&parent_of(&key)).cloned();
                let Some(parent) = parent else {
                    return Err(ENOENT);
                };
                if !parent.is_dir {
                    return Err(ENOTDIR);
                }
            }
        }
        let fd = self.fds.allocate(flags).ok_or(EMFILE)?;
        if existing.is_some() {
            if !is_dir && flags & O_TRUNC != 0 && flags & O_WRONLY != 0 {
                let stamp = self.realtime.seconds;
                if let Some(node) = self.files.get_mut(&key) {
                    node.data.clear();
                    node.mtime = stamp;
                    node.ctime = stamp;
                }
            }
        } else {
            let parent = self.files.get(&parent_of(&key)).map(|node| node.ino).unwrap_or(1);
            let ino = self.next_ino;
            self.next_ino += 1;
            let stamp = self.realtime.seconds;
            self.files.insert(
                key.clone(),
                FakeNode {
                    data: Vec::new(),
                    mode: mode & 0o777,
                    ino,
                    is_dir: false,
                    parent,
                    atime: stamp,
                    mtime: stamp,
                    ctime: stamp,
                },
            );
        }
        self.open_paths.insert(fd, (key, is_dir));
        Ok(fd)
    }

    fn close_fd(&mut self, fd: u64) -> bool {
        if self.fds.close(fd) {
            self.open_paths.remove(&fd);
            true
        } else {
            false
        }
    }

    fn file_read(
        &mut self,
        fd: u64,
        offset: u64,
        address: u64,
        count: u64,
    ) -> Result<u64, i64> {
        let (path, is_dir) = self.open_entry(fd)?;
        if is_dir {
            return Err(EISDIR);
        }
        let offset = offset as usize;
        let data = {
            let Some(node) = self.files.get(&path) else {
                return Err(ENOENT);
            };
            if offset >= node.data.len() {
                return Ok(0);
            }
            let amount = node.data.len().saturating_sub(offset).min(count as usize);
            node.data[offset..offset + amount].to_vec()
        };
        if !self.write_user_bytes(address, &data) {
            return Err(EFAULT);
        }
        Ok(data.len() as u64)
    }

    fn file_write(
        &mut self,
        fd: u64,
        offset: u64,
        address: u64,
        count: u64,
    ) -> Result<u64, i64> {
        let (path, is_dir) = self.open_entry(fd)?;
        if is_dir {
            return Err(EISDIR);
        }
        let offset = offset as usize;
        let mut bytes = vec![0u8; count as usize];
        if !self.read_user_bytes(address, &mut bytes) {
            return Err(EFAULT);
        }
        let end = offset.checked_add(bytes.len()).ok_or(EFBIG)?;
        if end > 262_144 {
            return Err(EFBIG);
        }
        let stamp = self.realtime.seconds;
        let Some(node) = self.files.get_mut(&path) else {
            return Err(ENOENT);
        };
        if node.data.len() < offset {
            node.data.resize(offset, 0);
        }
        if node.data.len() < end {
            node.data.resize(end, 0);
        }
        node.data[offset..end].copy_from_slice(&bytes);
        node.mtime = stamp;
        node.ctime = stamp;
        Ok(bytes.len() as u64)
    }

    fn file_size(&mut self, fd: u64) -> Result<u64, i64> {
        let (path, _) = self.open_entry(fd)?;
        let node = self.files.get(&path).ok_or(ENOENT)?;
        Ok(node.data.len() as u64)
    }

    fn fstat(&mut self, fd: u64) -> Result<Stat, i64> {
        match self.fds.kind(fd) {
            FdKind::Closed => Err(EBADF),
            FdKind::ConsoleIn | FdKind::ConsoleOut => Ok(Stat {
                nlink: 1,
                mode: S_IFCHR | 0o600,
                blksize: 4096,
                atime_sec: self.realtime.seconds,
                mtime_sec: self.realtime.seconds,
                ctime_sec: self.realtime.seconds,
                ..Stat::default()
            }),
            FdKind::File => {
                let (path, _) = self.open_entry(fd)?;
                self.stat_key(&path)
            }
            FdKind::Socket => Err(EBADF),
        }
    }

    fn stat_at(&mut self, dirfd: u64, path: &str, _flags: u32) -> Result<Stat, i64> {
        let key = if path.starts_with('/') || dirfd == AT_FDCWD {
            if path.is_empty() {
                return Err(ENOENT);
            }
            if path.starts_with('/') {
                normalized(path)
            } else {
                normalized(&format!("/{}", path))
            }
        } else {
            let (base, is_dir) = self.open_entry(dirfd)?;
            if !is_dir {
                return Err(ENOTDIR);
            }
            if path.is_empty() {
                return Err(ENOENT);
            }
            let joined = format!("{}/{}", base.trim_end_matches('/'), path);
            if joined.len() > PATH_MAX {
                return Err(ENAMETOOLONG);
            }
            normalized(&joined)
        };
        self.stat_key(&key)
    }

    fn unlink_path(&mut self, path: &str) -> Result<(), i64> {
        let key = normalized(path);
        let Some(node) = self.files.get(&key) else {
            return Err(ENOENT);
        };
        if node.is_dir {
            return Err(EISDIR);
        }
        self.files.remove(&key);
        Ok(())
    }

    fn mkdir_path(&mut self, path: &str, mode: u32) -> Result<(), i64> {
        if path.is_empty() {
            return Err(ENOENT);
        }
        let key = normalized(path);
        if key == "/" || self.files.contains_key(&key) {
            return Err(EEXIST);
        }
        let parent_key = parent_of(&key);
        let Some(parent) = self.files.get(&parent_key) else {
            return Err(ENOENT);
        };
        if !parent.is_dir {
            return Err(ENOTDIR);
        }
        let parent_ino = parent.ino;
        let ino = self.next_ino;
        self.next_ino += 1;
        let stamp = self.realtime.seconds;
        self.files.insert(
            key,
            FakeNode {
                data: Vec::new(),
                mode: mode & 0o777,
                ino,
                is_dir: true,
                parent: parent_ino,
                atime: stamp,
                mtime: stamp,
                ctime: stamp,
            },
        );
        Ok(())
    }

    fn getdents64(&mut self, fd: u64, address: u64, count: u64) -> Result<u64, i64> {
        let (path, is_dir) = self.open_entry(fd)?;
        if !is_dir {
            return Err(ENOTDIR);
        }
        let directory = self.files.get(&path).cloned().ok_or(ENOENT)?;
        if !directory.is_dir {
            return Err(ENOTDIR);
        }
        let mut children: Vec<(String, u64, bool)> = self
            .files
            .iter()
            .filter(|(key, node)| node.parent == directory.ino && key.as_str() != path)
            .map(|(key, node)| {
                let name = key
                    .trim_end_matches('/')
                    .rsplit('/')
                    .next()
                    .unwrap_or(key.as_str())
                    .to_string();
                (name, node.ino, node.is_dir)
            })
            .collect();
        children.sort_by(|left, right| left.0.cmp(&right.0));
        let mut entries: Vec<(u64, u8, String, u64)> = vec![
            (directory.ino, DT_DIR, String::from("."), 1),
            (directory.parent, DT_DIR, String::from(".."), 2),
        ];
        for (index, (name, ino, child_dir)) in children.into_iter().enumerate() {
            entries.push((
                ino,
                if child_dir { DT_DIR } else { DT_REG },
                name,
                (index + 3) as u64,
            ));
        }
        let mut index = self.fds.offset(fd) as usize;
        if index >= entries.len() {
            return Ok(0);
        }
        let mut written = 0u64;
        let mut record = [0u8; 64];
        while index < entries.len() {
            let (ino, kind, name, next) = &entries[index];
            let length = linux_syscall::dirent64_len(name.len());
            if written + length as u64 > count {
                self.fds.set_offset(fd, index as u64);
                if written == 0 {
                    return Err(EINVAL);
                }
                break;
            }
            let Some(amount) =
                linux_syscall::write_dirent64(&mut record, *ino, *next, *kind, name)
            else {
                return Err(EFBIG);
            };
            if !self.write_user_bytes(address + written, &record[..amount]) {
                self.fds.set_offset(fd, index as u64);
                if written == 0 {
                    return Err(EFAULT);
                }
                break;
            }
            written += amount as u64;
            index += 1;
        }
        self.fds.set_offset(fd, index as u64);
        Ok(written)
    }

    fn mmap(&mut self, length: u64, prot: u64) -> Result<u64, i64> {
        if prot & !(PROT_READ | PROT_WRITE | PROT_EXEC) != 0 {
            return Err(EINVAL);
        }
        if prot & PROT_WRITE != 0 && prot & PROT_EXEC != 0 {
            return Err(EINVAL);
        }
        if length == 0 {
            return Err(EINVAL);
        }
        let size = length
            .checked_add(linux_syscall::PAGE_SIZE - 1)
            .map(|value| value & !(linux_syscall::PAGE_SIZE - 1))
            .ok_or(ENOMEM)?;
        let start = self.mmap_next;
        let end = start.checked_add(size).ok_or(ENOMEM)?;
        if end > self.mmap_limit || end < start {
            return Err(ENOMEM);
        }
        self.mmap_next = end;
        self.mappings.push((start, end));
        Ok(start)
    }

    fn munmap(&mut self, address: u64, length: u64) -> Result<(), i64> {
        let Some(size) = length
            .checked_add(linux_syscall::PAGE_SIZE - 1)
            .map(|value| value & !(linux_syscall::PAGE_SIZE - 1))
        else {
            return Err(EINVAL);
        };
        let Some(end) = address.checked_add(size) else {
            return Err(EINVAL);
        };
        let Some(index) = self
            .mappings
            .iter()
            .position(|(start, map_end)| *start == address && *map_end == end)
        else {
            return Err(EINVAL);
        };
        self.mappings.remove(index);
        Ok(())
    }

    fn clock_gettime(&mut self, clock: u8) -> Result<TimeSpec, i64> {
        match clock {
            CLOCK_REALTIME => Ok(self.realtime),
            CLOCK_MONOTONIC => Ok(self.monotonic),
            _ => Err(EINVAL),
        }
    }

    fn nanosleep(&mut self, seconds: u64, nanoseconds: u64) -> Result<(), i64> {
        self.sleeps.push((seconds, nanoseconds));
        Ok(())
    }

    fn getpid(&mut self) -> u64 {
        self.pid
    }

    fn https_get(&mut self, url: &str, address: u64, count: u64) -> Result<u64, i64> {
        self.https_url = Some(url.to_string());
        if self.https_body.len() as u64 > count {
            return Err(EFBIG);
        }
        let body = self.https_body.clone();
        if !body.is_empty() && !self.write_user_bytes(address, &body) {
            return Err(EFAULT);
        }
        Ok(body.len() as u64)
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
// Test helpers
// ---------------------------------------------------------------------------

fn put_cstr(fake: &mut Fake, offset: usize, text: &str) {
    let mut bytes = text.as_bytes().to_vec();
    bytes.push(0);
    fake.write_memory(offset, &bytes);
}

fn open_call(fake: &mut Fake, path: &str, flags: u64, mode: u64) -> Outcome {
    put_cstr(fake, PATH_OFFSET, path);
    let path_address = fake.address(PATH_OFFSET);
    fake.call(SYS_OPEN, [path_address, flags, mode, 0, 0, 0])
}

fn close_call(fake: &mut Fake, fd: u64) -> Outcome {
    fake.call(SYS_CLOSE, [fd, 0, 0, 0, 0, 0])
}

fn lseek_call(fake: &mut Fake, fd: u64, offset: i64, whence: u32) -> Outcome {
    fake.call(SYS_LSEEK, [fd, offset as u64, whence as u64, 0, 0, 0])
}

fn read_u64(bytes: &[u8], offset: usize) -> u64 {
    let mut value = [0u8; 8];
    value.copy_from_slice(&bytes[offset..offset + 8]);
    u64::from_le_bytes(value)
}

fn read_i64(bytes: &[u8], offset: usize) -> i64 {
    read_u64(bytes, offset) as i64
}

fn read_u32(bytes: &[u8], offset: usize) -> u32 {
    let mut value = [0u8; 4];
    value.copy_from_slice(&bytes[offset..offset + 4]);
    u32::from_le_bytes(value)
}

fn parse_dirents(bytes: &[u8]) -> Vec<(u64, u64, u8, String)> {
    let mut result = Vec::new();
    let mut position = 0usize;
    while position < bytes.len() {
        assert!(position + DIRENT64_HEADER <= bytes.len(), "truncated header");
        let ino = read_u64(bytes, position);
        let off = read_u64(bytes, position + 8);
        let reclen = u16::from_le_bytes([bytes[position + 16], bytes[position + 17]]) as usize;
        let kind = bytes[position + 18];
        assert!(reclen >= DIRENT64_HEADER + 1, "record too short");
        assert_eq!(reclen % 8, 0, "record length must be 8-byte aligned");
        assert!(position + reclen <= bytes.len(), "record crosses buffer end");
        let name_start = position + 19;
        let nul = bytes[name_start..position + reclen]
            .iter()
            .position(|byte| *byte == 0)
            .expect("dirent name must be NUL-terminated");
        assert!(
            bytes[name_start + nul + 1..position + reclen]
                .iter()
                .all(|byte| *byte == 0),
            "padding after the name must be zero"
        );
        let name = String::from_utf8(bytes[name_start..name_start + nul].to_vec()).unwrap();
        result.push((ino, off, kind, name));
        position += reclen;
    }
    assert_eq!(position, bytes.len());
    result
}

// ---------------------------------------------------------------------------
// Part 1: dispatch, errno, pointer validation, ABI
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
    assert_eq!(fake.call(SYS_GETPID, [0; 6]), Outcome::Return(12));
}

/// brk is Linux number 12. It returns the new break, returns the old break for
/// a request outside the heap window, and brk(0) reads the current break.
#[test]
fn brk_moves_and_reports_the_user_heap_break() {
    let mut fake = Fake::new();
    assert_eq!(
        fake.call(SYS_BRK, [0, 0, 0, 0, 0, 0]),
        Outcome::Return(HEAP_BASE as i64)
    );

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
    assert_eq!(
        fake.mapped_calls, 2,
        "only the unmapped in-window address reached the page check"
    );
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

/// Everything not implemented returns -ENOSYS, including arch_prctl and
/// mprotect: the kernel has no per-process FS base store, and mprotect is
/// optional in this slice.
#[test]
fn unsupported_syscalls_and_arch_prctl_return_enosys() {
    let mut fake = Fake::new();
    let address = fake.buffer_address();
    let unsupported = [
        21,   // access
        63,   // uname
        102,  // getuid
        202,  // futex
        318,  // getrandom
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
    assert_eq!(
        fake.call(SYS_MPROTECT, [USER_BASE + 0x1000, 4096, PROT_READ, 0, 0, 0]),
        Outcome::Return(-ENOSYS)
    );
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

/// The fd table maps 0 to console input, 1 and 2 to console output, and
/// rejects descriptors above 2 until a file is opened.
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
    assert_eq!(fds.kind(3), FdKind::Closed);
}

/// `angel_https_get(url, buf, cap)` copies the URL, fetches through the
/// service with the same checks as shell wget, writes the body and returns its
/// length. Bad pointers, oversize bodies and short URLs map to Linux errors.
#[test]
fn angel_https_get_copies_url_writes_body_and_validates_buffers() {
    let mut fake = Fake::new();
    fake.https_body = (0..2000u32).map(|index| (index % 251) as u8).collect();
    let url = "https://example.com/page?q=1";
    put_cstr(&mut fake, PATH_OFFSET, url);
    let url_address = fake.address(PATH_OFFSET);
    let buffer = fake.address(DATA_OFFSET);
    assert_eq!(
        fake.call(SYS_ANGEL_HTTPS_GET, [url_address, buffer, 2048, 0, 0, 0]),
        Outcome::Return(2000)
    );
    assert_eq!(fake.https_url.as_deref(), Some(url));
    assert_eq!(fake.memory(DATA_OFFSET, 2000), &fake.https_body[..]);

    // A buffer smaller than the body fails with -EFBIG and writes nothing.
    fake.write_memory(DATA_OFFSET, &[0xAA; 2048]);
    assert_eq!(
        fake.call(SYS_ANGEL_HTTPS_GET, [url_address, buffer, 100, 0, 0, 0]),
        Outcome::Return(-EFBIG)
    );
    assert_eq!(fake.memory(DATA_OFFSET, 4), &[0xAA; 4]);

    // Unwritable or unmapped buffers fail before the service is called.
    fake.https_url = None;
    assert_eq!(
        fake.call(SYS_ANGEL_HTTPS_GET, [url_address, 0x1000, 2048, 0, 0, 0]),
        Outcome::Return(-EFAULT)
    );
    assert_eq!(fake.https_url, None);
    assert_eq!(
        fake.call(SYS_ANGEL_HTTPS_GET, [0x1000, buffer, 2048, 0, 0, 0]),
        Outcome::Return(-EFAULT)
    );
    // Zero capacity still validates the URL and asks the service.
    assert_eq!(
        fake.call(SYS_ANGEL_HTTPS_GET, [url_address, 0, 0, 0, 0, 0]),
        Outcome::Return(-EFBIG)
    );
    // A neighbouring number stays unsupported.
    assert_eq!(
        fake.call(SYS_ANGEL_HTTPS_GET + 1, [url_address, buffer, 2048, 0, 0, 0]),
        Outcome::Return(-ENOSYS)
    );
}

include!("linux_syscall_extra.rs");
