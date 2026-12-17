//! ANGEL PIPES — anonymous byte pipes, file descriptor table and blocking I/O.
//!
//! Each pipe owns a 4096-byte ring buffer and two reference counts: one for
//! read ends and one for write ends. `dup` and spawned children add references;
//! `close` and process exit drop them. The slot is freed only when both counts
//! reach zero. A reader on an empty pipe with live writers blocks in the
//! scheduler; a writer on a full pipe blocks the same way. A close wakes the
//! opposite side: readers get EOF once the last writer is gone, and writers
//! get -EPIPE once the last reader is gone.

#[path = "ring3.rs"]
pub mod ring3;

use crate::interrupts;
use crate::paging;
use crate::process::{self, MAX_PROCESSES};
use crate::sched;
use crate::sync::SpinLock;

pub const PIPE_CAPACITY: usize = 4096;
pub const MAX_PIPES: usize = 16;
pub const MAX_FDS: usize = 16;

pub const EBADF: i64 = -9;
pub const EFAULT: i64 = -14;
pub const EMFILE: i64 = -24;
pub const ENFILE: i64 = -23;
pub const EPIPE: i64 = -32;
pub const EINTR: i64 = -4;

const FD_FREE: u8 = 0;
const FD_STDIN: u8 = 1;
const FD_STDOUT: u8 = 2;
const FD_STDERR: u8 = 3;
const FD_PIPE_READ: u8 = 4;
const FD_PIPE_WRITE: u8 = 5;
const FD_FILE: u8 = 6;

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum FdType {
    Stdin,
    Stdout,
    Stderr,
    PipeRead(usize),
    PipeWrite(usize),
    File,
}

#[derive(Clone, Copy)]
struct Fd {
    kind: u8,
    pipe: u8,
}

impl Fd {
    const fn free() -> Self {
        Self { kind: FD_FREE, pipe: 0 }
    }
}

#[derive(Clone, Copy)]
struct Pipe {
    used: bool,
    buf: [u8; PIPE_CAPACITY],
    head: usize,
    len: usize,
    readers: u32,
    writers: u32,
    read_waiters: [u64; MAX_PROCESSES],
    write_waiters: [u64; MAX_PROCESSES],
}

impl Pipe {
    const fn empty() -> Self {
        Self {
            used: false,
            buf: [0; PIPE_CAPACITY],
            head: 0,
            len: 0,
            readers: 0,
            writers: 0,
            read_waiters: [0; MAX_PROCESSES],
            write_waiters: [0; MAX_PROCESSES],
        }
    }
}

struct Table {
    pipes: [Pipe; MAX_PIPES],
    fds: [[Fd; MAX_FDS]; MAX_PROCESSES],
}

const fn new_table() -> Table {
    Table {
        pipes: [const { Pipe::empty() }; MAX_PIPES],
        fds: [[const { Fd::free() }; MAX_FDS]; MAX_PROCESSES],
    }
}

static TABLE: SpinLock<Table> = SpinLock::new(new_table());

#[derive(Clone, Copy)]
struct WakeList {
    ids: [u64; MAX_PROCESSES],
    len: usize,
}

impl WakeList {
    const fn new() -> Self {
        Self { ids: [0; MAX_PROCESSES], len: 0 }
    }

    fn push(&mut self, id: u64) {
        if id == 0 || self.len >= self.ids.len() {
            return;
        }
        for index in 0..self.len {
            if self.ids[index] == id {
                return;
            }
        }
        self.ids[self.len] = id;
        self.len += 1;
    }

    fn wake(self) {
        for index in 0..self.len {
            sched::wake_by_id(self.ids[index]);
        }
    }
}

fn add_waiter(list: &mut [u64; MAX_PROCESSES], thread: u64) {
    if thread == 0 {
        return;
    }
    for slot in list.iter_mut() {
        if *slot == thread {
            return;
        }
    }
    for slot in list.iter_mut() {
        if *slot == 0 {
            *slot = thread;
            return;
        }
    }
}

fn take_waiters(list: &mut [u64; MAX_PROCESSES], wake: &mut WakeList) {
    for slot in list.iter_mut() {
        if *slot != 0 {
            wake.push(*slot);
            *slot = 0;
        }
    }
}

fn release_fd(table: &mut Table, index: usize, fd: usize, wake: &mut WakeList) {
    let slot = table.fds[index][fd];
    if slot.kind == FD_FREE {
        return;
    }
    if slot.kind == FD_PIPE_READ || slot.kind == FD_PIPE_WRITE {
        let pipe_index = slot.pipe as usize;
        if pipe_index < MAX_PIPES {
            let pipe = &mut table.pipes[pipe_index];
            if slot.kind == FD_PIPE_READ {
                if pipe.readers > 0 {
                    pipe.readers -= 1;
                }
                if pipe.readers == 0 {
                    take_waiters(&mut pipe.write_waiters, wake);
                }
            } else {
                if pipe.writers > 0 {
                    pipe.writers -= 1;
                }
                if pipe.writers == 0 {
                    take_waiters(&mut pipe.read_waiters, wake);
                }
            }
            if pipe.readers == 0 && pipe.writers == 0 {
                *pipe = Pipe::empty();
            }
        }
    }
    table.fds[index][fd] = Fd::free();
}

/// Initialize the descriptor table for a new process. A child inherits the
/// parent's descriptors, including both ends of every open pipe, and each
/// inherited pipe end adds one reference to that pipe.
pub fn init_process_fds(index: usize, parent_pid: u32) {
    if index >= MAX_PROCESSES {
        return;
    }
    let parent_index = if parent_pid != 0 {
        process::index_for_pid(parent_pid)
    } else {
        None
    };
    let flags = interrupts::irq_save();
    let mut table = TABLE.lock();
    for fd in 0..MAX_FDS {
        table.fds[index][fd] = Fd::free();
    }
    table.fds[index][0] = Fd { kind: FD_STDIN, pipe: 0 };
    table.fds[index][1] = Fd { kind: FD_STDOUT, pipe: 0 };
    table.fds[index][2] = Fd { kind: FD_STDERR, pipe: 0 };
    if let Some(parent) = parent_index {
        for fd in 0..MAX_FDS {
            let source = table.fds[parent][fd];
            if source.kind == FD_FREE {
                continue;
            }
            if source.kind == FD_FILE {
                continue;
            }
            let mut copy = source;
            if source.kind == FD_PIPE_READ || source.kind == FD_PIPE_WRITE {
                let pipe_index = source.pipe as usize;
                if pipe_index >= MAX_PIPES || !table.pipes[pipe_index].used {
                    continue;
                }
                if source.kind == FD_PIPE_READ {
                    table.pipes[pipe_index].readers += 1;
                } else {
                    table.pipes[pipe_index].writers += 1;
                }
                copy.pipe = source.pipe;
            }
            table.fds[index][fd] = copy;
        }
    }
    drop(table);
    interrupts::irq_restore(flags);
}

pub fn fd_type(index: usize, fd: u64) -> Option<FdType> {
    if index >= MAX_PROCESSES || fd >= MAX_FDS as u64 {
        return None;
    }
    let flags = interrupts::irq_save();
    let table = TABLE.lock();
    let slot = table.fds[index][fd as usize];
    let result = match slot.kind {
        FD_STDIN => Some(FdType::Stdin),
        FD_STDOUT => Some(FdType::Stdout),
        FD_STDERR => Some(FdType::Stderr),
        FD_PIPE_READ => Some(FdType::PipeRead(slot.pipe as usize)),
        FD_PIPE_WRITE => Some(FdType::PipeWrite(slot.pipe as usize)),
        FD_FILE => Some(FdType::File),
        _ => None,
    };
    drop(table);
    interrupts::irq_restore(flags);
    result
}

/// Allocate the lowest free descriptor slot to a native VFS file. The file
/// metadata itself lives in `process::NATIVE_OPEN`; this table only owns the
/// descriptor number so pipes, stdio and files share one namespace.
pub fn file_fd_alloc(index: usize) -> Result<u64, i64> {
    if index >= MAX_PROCESSES {
        return Err(EMFILE);
    }
    let flags = interrupts::irq_save();
    let mut table = TABLE.lock();
    let Some(fd) = (0..MAX_FDS).find(|fd| table.fds[index][*fd].kind == FD_FREE) else {
        drop(table);
        interrupts::irq_restore(flags);
        return Err(EMFILE);
    };
    table.fds[index][fd] = Fd { kind: FD_FILE, pipe: 0 };
    drop(table);
    interrupts::irq_restore(flags);
    Ok(fd as u64)
}

pub fn close_fd(index: usize, fd: u64) -> bool {
    if index >= MAX_PROCESSES || fd >= MAX_FDS as u64 {
        return false;
    }
    let flags = interrupts::irq_save();
    let mut table = TABLE.lock();
    let open = table.fds[index][fd as usize].kind != FD_FREE;
    let mut wake = WakeList::new();
    if open {
        release_fd(&mut table, index, fd as usize, &mut wake);
    }
    drop(table);
    interrupts::irq_restore(flags);
    wake.wake();
    open
}

/// Release every descriptor owned by a process. Called on the exit path so a
/// killed or faulting process gives EOF or -EPIPE to the other side of its
/// pipes before its parent is woken.
pub fn close_all(index: usize) {
    if index >= MAX_PROCESSES {
        return;
    }
    let flags = interrupts::irq_save();
    let mut wake = WakeList::new();
    {
        let mut table = TABLE.lock();
        for fd in 0..MAX_FDS {
            if table.fds[index][fd].kind != FD_FREE {
                release_fd(&mut table, index, fd, &mut wake);
            }
        }
    }
    interrupts::irq_restore(flags);
    wake.wake();
}

/// `pipe(2)`: return the two lowest free descriptor numbers.
pub fn create(index: usize) -> Result<(u32, u32), i64> {
    if index >= MAX_PROCESSES {
        return Err(EMFILE);
    }
    let flags = interrupts::irq_save();
    let mut table = TABLE.lock();
    let Some(pipe_index) = (0..MAX_PIPES).find(|slot| !table.pipes[*slot].used) else {
        drop(table);
        interrupts::irq_restore(flags);
        return Err(ENFILE);
    };
    let mut read_fd = None;
    let mut write_fd = None;
    for fd in 0..MAX_FDS {
        if table.fds[index][fd].kind == FD_FREE {
            if read_fd.is_none() {
                read_fd = Some(fd);
            } else {
                write_fd = Some(fd);
                break;
            }
        }
    }
    let (Some(read_fd), Some(write_fd)) = (read_fd, write_fd) else {
        drop(table);
        interrupts::irq_restore(flags);
        return Err(EMFILE);
    };
    table.pipes[pipe_index] = Pipe::empty();
    table.pipes[pipe_index].used = true;
    table.pipes[pipe_index].readers = 1;
    table.pipes[pipe_index].writers = 1;
    table.fds[index][read_fd] = Fd { kind: FD_PIPE_READ, pipe: pipe_index as u8 };
    table.fds[index][write_fd] = Fd { kind: FD_PIPE_WRITE, pipe: pipe_index as u8 };
    drop(table);
    interrupts::irq_restore(flags);
    Ok((read_fd as u32, write_fd as u32))
}

fn copy_fd(table: &mut Table, index: usize, target: usize, source: Fd) {
    table.fds[index][target] = source;
    if source.kind == FD_PIPE_READ {
        let pipe = &mut table.pipes[source.pipe as usize];
        pipe.readers += 1;
    } else if source.kind == FD_PIPE_WRITE {
        let pipe = &mut table.pipes[source.pipe as usize];
        pipe.writers += 1;
    }
}

pub fn dup(index: usize, oldfd: u64) -> i64 {
    if index >= MAX_PROCESSES || oldfd >= MAX_FDS as u64 {
        return EBADF;
    }
    let flags = interrupts::irq_save();
    let mut table = TABLE.lock();
    let source = table.fds[index][oldfd as usize];
    if source.kind == FD_FREE || source.kind == FD_FILE {
        drop(table);
        interrupts::irq_restore(flags);
        return EBADF;
    }
    let Some(target) = (0..MAX_FDS).find(|fd| table.fds[index][*fd].kind == FD_FREE) else {
        drop(table);
        interrupts::irq_restore(flags);
        return EMFILE;
    };
    copy_fd(&mut table, index, target, source);
    drop(table);
    interrupts::irq_restore(flags);
    target as i64
}

pub fn dup2(index: usize, oldfd: u64, newfd: u64) -> i64 {
    if index >= MAX_PROCESSES || oldfd >= MAX_FDS as u64 || newfd >= MAX_FDS as u64 {
        return EBADF;
    }
    let flags = interrupts::irq_save();
    let mut table = TABLE.lock();
    let source = table.fds[index][oldfd as usize];
    if source.kind == FD_FREE || source.kind == FD_FILE {
        drop(table);
        interrupts::irq_restore(flags);
        return EBADF;
    }
    if oldfd == newfd {
        drop(table);
        interrupts::irq_restore(flags);
        return newfd as i64;
    }
    let mut wake = WakeList::new();
    if table.fds[index][newfd as usize].kind != FD_FREE {
        release_fd(&mut table, index, newfd as usize, &mut wake);
    }
    copy_fd(&mut table, index, newfd as usize, source);
    drop(table);
    interrupts::irq_restore(flags);
    wake.wake();
    newfd as i64
}

/// Read from a pipe descriptor. Returns immediately with available bytes, 0 on
/// EOF after the last writer closed, or blocks in the scheduler until data or
/// EOF appears.
pub fn pipe_read(root: u64, index: usize, fd: u64, pointer: u64, length: u64) -> i64 {
    if length == 0 {
        return 0;
    }
    if length > 1 << 20 || !paging::user_range_ok(root, pointer, length, true, false) {
        return EFAULT;
    }
    let Some(kind) = fd_type(index, fd) else {
        return EBADF;
    };
    let FdType::PipeRead(pipe_index) = kind else {
        return EBADF;
    };
    if pipe_index >= MAX_PIPES {
        return EBADF;
    }
    let thread = sched::current_thread_id();
    loop {
        let flags = interrupts::irq_save();
        let mut table = TABLE.lock();
        let pipe = &mut table.pipes[pipe_index];
        if !pipe.used {
            drop(table);
            interrupts::irq_restore(flags);
            return EBADF;
        }
        if pipe.len == 0 {
            if pipe.writers == 0 {
                drop(table);
                interrupts::irq_restore(flags);
                return 0;
            }
            if crate::signals::interrupt_pending() {
                drop(table);
                interrupts::irq_restore(flags);
                return EINTR;
            }
            add_waiter(&mut pipe.read_waiters, thread);
            sched::block_current();
            drop(table);
            interrupts::irq_restore(flags);
            sched::wait_blocked();
            continue;
        }
        let want = (length as usize).min(pipe.len);
        let start = pipe.head;
        let first = want.min(PIPE_CAPACITY - start);
        paging::user_access_begin();
        // SAFETY: the user range was validated above and the pointer is only
        // touched while the SMAP override is active.
        unsafe {
            core::ptr::copy_nonoverlapping(
                pipe.buf.as_ptr().add(start),
                (pointer as *mut u8).add(0),
                first,
            );
            if first < want {
                core::ptr::copy_nonoverlapping(
                    pipe.buf.as_ptr(),
                    (pointer as *mut u8).add(first),
                    want - first,
                );
            }
        }
        paging::user_access_end();
        pipe.head = (start + want) % PIPE_CAPACITY;
        pipe.len -= want;
        let mut wake = WakeList::new();
        take_waiters(&mut pipe.write_waiters, &mut wake);
        drop(table);
        interrupts::irq_restore(flags);
        wake.wake();
        return want as i64;
    }
}

/// Write to a pipe descriptor. Blocks in the scheduler while the ring buffer is
/// full and wakes as soon as the reader frees space. A closed reader yields
/// -EPIPE.
pub fn pipe_write(root: u64, index: usize, fd: u64, pointer: u64, length: u64) -> i64 {
    if length == 0 {
        return 0;
    }
    if length > 1 << 20 || !paging::user_range_ok(root, pointer, length, false, false) {
        return EFAULT;
    }
    let Some(kind) = fd_type(index, fd) else {
        return EBADF;
    };
    let FdType::PipeWrite(pipe_index) = kind else {
        return EBADF;
    };
    if pipe_index >= MAX_PIPES {
        return EBADF;
    }
    let thread = sched::current_thread_id();
    let mut total = 0usize;
    while total < length as usize {
        let flags = interrupts::irq_save();
        let mut table = TABLE.lock();
        let pipe = &mut table.pipes[pipe_index];
        if !pipe.used {
            drop(table);
            interrupts::irq_restore(flags);
            return EPIPE;
        }
        if pipe.readers == 0 {
            drop(table);
            interrupts::irq_restore(flags);
            return EPIPE;
        }
        if pipe.len == PIPE_CAPACITY {
            if crate::signals::interrupt_pending() {
                drop(table);
                interrupts::irq_restore(flags);
                return if total > 0 { total as i64 } else { EINTR };
            }
            add_waiter(&mut pipe.write_waiters, thread);
            sched::block_current();
            drop(table);
            interrupts::irq_restore(flags);
            sched::wait_blocked();
            continue;
        }
        let space = PIPE_CAPACITY - pipe.len;
        let take = (length as usize - total).min(space);
        let tail = (pipe.head + pipe.len) % PIPE_CAPACITY;
        let first = take.min(PIPE_CAPACITY - tail);
        paging::user_access_begin();
        // SAFETY: the user range was validated above; the SMAP override covers
        // the copy out of user memory into the kernel ring buffer.
        unsafe {
            core::ptr::copy_nonoverlapping(
                (pointer as *const u8).add(total),
                pipe.buf.as_mut_ptr().add(tail),
                first,
            );
            if first < take {
                core::ptr::copy_nonoverlapping(
                    (pointer as *const u8).add(total + first),
                    pipe.buf.as_mut_ptr(),
                    take - first,
                );
            }
        }
        paging::user_access_end();
        pipe.len += take;
        total += take;
        let mut wake = WakeList::new();
        take_waiters(&mut pipe.read_waiters, &mut wake);
        drop(table);
        interrupts::irq_restore(flags);
        wake.wake();
    }
    total as i64
}
